//! Saída de áudio (rodio/cpal) com desligamento automático quando ocioso.
//!
//! A fonte `Consumer` roda no callback do dispositivo e nunca bloqueia: puxa
//! blocos PCM do canal, reamostra com interpolação cúbica de Hermite e estado
//! contínuo para a taxa do dispositivo (v1.5; sem cliques entre blocos/faixas,
//! ver `resample.rs`), passa pelo equalizador, aplica volume logarítmico e um
//! fade curto em pausa/retomada.
//!
//! v1.6: a velocidade (0,5×–2,0×) multiplica o passo do reamostrador (lida a
//! cada ~10 ms, junto do equalizador); com o visualizador visível, cada frame
//! pós-EQ vai (mono) para o anel de `visualizer.rs` — uma escrita atômica.
//!
//! Dispositivo: o escolhido nas Configurações (por nome) ou o padrão do
//! sistema. Trocar reabre o stream na hora (o bloco em reprodução, ~90 ms, se
//! perde).
//!
//! Dispositivo que some no meio da música (v1.5): o WASAPI invalida o stream e o
//! cpal para de chamar o callback (o rodio 0.20 só imprime o erro). O callback
//! conta batidas em `Shared::out_beat`; sem batida por [`STALL`] com o stream
//! aberto, o stream está morto. Se o escolhido sumiu e a opção "pausar se o
//! dispositivo desconectar" está ligada, o player pausa e avisa
//! ([`AudioEvent::DeviceLost`]) em vez de tocar nos alto-falantes; senão o
//! stream reabre no padrão do sistema (antes ficava mudo até a próxima faixa).

use std::sync::atomic::Ordering::*;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, RecvTimeoutError, TryRecvError};
use rodio::{OutputStream, OutputStreamHandle, Source};
use tokio::sync::mpsc::UnboundedSender;

use super::engine::{AudioEvent, Chunk, PlaybackState, Shared};
use super::eq::Equalizer;
use super::resample::Hermite;
use super::stretch::Wsola;

/// Tempo pausado/parado antes de fechar o dispositivo (CPU ~0%).
const IDLE_RELEASE: Duration = Duration::from_secs(5);
/// Callback sem batida por este tempo com o stream aberto = stream morto
/// (dispositivo removido/invalidado). O callback do WASAPI roda a cada ~10 ms.
pub(crate) const STALL: Duration = Duration::from_millis(1500);
/// Frames entre batidas do callback (~5 ms a 48 kHz).
const BEAT_FRAMES: u32 = 256;

/// Batidas do callback paradas por mais de [`STALL`]?
pub(crate) struct Watchdog {
    beat: u64,
    since: Instant,
}

impl Watchdog {
    pub(crate) fn new(beat: u64, now: Instant) -> Self {
        Self { beat, since: now }
    }

    pub(crate) fn stalled(&mut self, beat: u64, now: Instant) -> bool {
        if beat != self.beat {
            self.beat = beat;
            self.since = now;
            return false;
        }
        now.duration_since(self.since) >= STALL
    }
}

/// O que fazer quando o stream morre ou o dispositivo escolhido não está lá.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DeviceAction {
    /// Reabre (no escolhido, se voltou, ou no padrão do sistema).
    Reopen,
    /// Pausa e avisa (escolhido sumiu com "pausar se desconectar" ligado).
    PauseLost,
}

/// Decisão pura (testada sem dispositivo): `wanted` vazio = "padrão do sistema",
/// que nunca "some" (o Windows elege outro).
pub(crate) fn device_action(wanted: &str, wanted_present: bool, pause_on_loss: bool) -> DeviceAction {
    if !wanted.is_empty() && !wanted_present && pause_on_loss {
        DeviceAction::PauseLost
    } else {
        DeviceAction::Reopen
    }
}

/// Pausa o player porque a saída escolhida sumiu (como `AudioEngine::pause`) e
/// avisa o controlador. Só avisa se havia algo tocando.
pub(crate) fn pause_for_lost_device(shared: &Shared, events: &UnboundedSender<AudioEvent>) {
    if matches!(shared.state(), PlaybackState::Playing | PlaybackState::Buffering | PlaybackState::Loading) {
        shared.paused.store(true, Release);
        shared.set_state(PlaybackState::Paused);
        let name = shared.device.lock().unwrap_or_else(|p| p.into_inner()).clone();
        tracing::info!("saída de áudio escolhida desconectada: reprodução pausada");
        let _ = events.send(AudioEvent::DeviceLost(name));
    }
}

/// O callback parou (stream morto): pausa e avisa se o escolhido sumiu com a
/// opção ligada; senão só registra (o laço reabre no escolhido ou no padrão).
/// `present`: o dispositivo com esse nome está conectado? (no app, a lista do
/// WASAPI; nos testes, um dispositivo simulado).
pub(crate) fn handle_stall(shared: &Shared, events: &UnboundedSender<AudioEvent>, present: impl Fn(&str) -> bool) -> DeviceAction {
    let wanted = shared.device.lock().unwrap_or_else(|p| p.into_inner()).clone();
    let is_present = wanted.is_empty() || present(&wanted);
    let action = device_action(&wanted, is_present, shared.pause_on_loss.load(Acquire));
    match action {
        DeviceAction::PauseLost => pause_for_lost_device(shared, events),
        DeviceAction::Reopen => tracing::warn!("saída de áudio parou de responder; reabrindo"),
    }
    action
}

/// Sem nenhuma saída por este tempo, pausa em vez de ficar tentando: um fone ligado
/// horas depois não começa a tocar sozinho.
const OPEN_GIVE_UP: Duration = Duration::from_secs(30);

/// v2.1.1: a saída não abre. Até a 2.1.0 isso virava `AudioEvent::Error` **da faixa**:
/// o controlador resolvia de novo, pulava três músicas boas (concluindo pedidos do
/// chat como "indisponíveis") e parava com "sem conexão com a internet".
#[derive(Default)]
struct OpenFailure {
    since: Option<Instant>,
}

impl OpenFailure {
    /// Mais uma tentativa falhou: avisa na 1ª e, depois de [`OPEN_GIVE_UP`], pausa.
    /// Entre elas o laço tenta de novo a cada ~1 s, com a faixa onde está.
    fn failed(&mut self, shared: &Shared, events: &UnboundedSender<AudioEvent>, err: &str, now: Instant) {
        match self.since {
            None => {
                self.since = Some(now);
                tracing::warn!("saída de áudio indisponível ({err}); tentando de novo");
                let _ = events.send(AudioEvent::OutputUnavailable(err.to_owned(), false));
            }
            Some(since) if now.duration_since(since) >= OPEN_GIVE_UP => {
                self.since = None;
                shared.paused.store(true, Release);
                shared.set_state(PlaybackState::Paused);
                tracing::warn!("saída de áudio indisponível há {} s: reprodução pausada", OPEN_GIVE_UP.as_secs());
                let _ = events.send(AudioEvent::OutputUnavailable(err.to_owned(), true));
            }
            Some(_) => {}
        }
    }
}

pub(crate) fn spawn(
    shared: Arc<Shared>,
    chunk_rx: Receiver<Chunk>,
    events: UnboundedSender<AudioEvent>,
    wake_rx: Receiver<()>,
) {
    std::thread::Builder::new()
        .name("ytm-output".into())
        .spawn(move || output_loop(shared, chunk_rx, events, wake_rx))
        .expect("falha ao criar a thread de saída de áudio");
}

fn output_loop(shared: Arc<Shared>, chunk_rx: Receiver<Chunk>, events: UnboundedSender<AudioEvent>, wake_rx: Receiver<()>) {
    // OutputStream não é Send: vive inteiro nesta thread.
    let mut stream: Option<(OutputStream, OutputStreamHandle)> = None;
    let mut idle_since: Option<Instant> = None;
    let mut failing = OpenFailure::default();
    let mut opened_gen = shared.device_gen.load(Acquire);
    let mut watchdog = Watchdog::new(shared.out_beat.load(Acquire), Instant::now());

    // Acorda a cada comando do motor ou, no máximo, a cada 1 s (0,5 s com o
    // stream aberto, para notar o dispositivo removido em ~2 s).
    loop {
        let wait = if stream.is_some() { Duration::from_millis(500) } else { Duration::from_millis(1000) };
        if matches!(wake_rx.recv_timeout(wait), Err(RecvTimeoutError::Disconnected)) {
            break;
        }
        let gen = shared.device_gen.load(Acquire);
        if gen != opened_gen {
            // Outro dispositivo escolhido: fecha já; reabre abaixo se estiver tocando.
            opened_gen = gen;
            if stream.take().is_some() {
                shared.out_rate.store(0, Release);
                tracing::info!("saída de áudio: trocando de dispositivo");
            }
        }
        if stream.is_some() && watchdog.stalled(shared.out_beat.load(Acquire), Instant::now()) {
            // O callback parou: dispositivo removido/invalidado.
            stream = None;
            shared.out_rate.store(0, Release);
            handle_stall(&shared, &events, |name| find_device(name).is_some());
        }
        if shared.wants_output() {
            idle_since = None;
            if stream.is_none() {
                match open_stream(&shared, &chunk_rx, &events) {
                    Ok(Some(s)) => {
                        tracing::debug!("saída de áudio aberta");
                        failing = OpenFailure::default();
                        watchdog = Watchdog::new(shared.out_beat.load(Acquire), Instant::now());
                        stream = Some(s);
                    }
                    Ok(None) => pause_for_lost_device(&shared, &events),
                    Err(e) => failing.failed(&shared, &events, &format!("{e:#}"), Instant::now()),
                }
            }
        } else if stream.is_none() {
            // Parado/pausado sem saída: a próxima tentativa conta do zero.
            failing = OpenFailure::default();
        } else {
            let since = *idle_since.get_or_insert_with(Instant::now);
            if since.elapsed() >= IDLE_RELEASE {
                tracing::debug!("saída de áudio liberada (ocioso)");
                stream = None;
                shared.out_rate.store(0, Release);
                idle_since = None;
            }
        }
    }
}

/// Nomes dos dispositivos de saída do Windows (WASAPI), na ordem do sistema.
pub fn output_devices() -> Vec<String> {
    use rodio::cpal::traits::{DeviceTrait, HostTrait};
    let mut names: Vec<String> = match rodio::cpal::default_host().output_devices() {
        Ok(devs) => devs.filter_map(|d| d.name().ok()).filter(|n| !n.trim().is_empty()).collect(),
        Err(e) => {
            tracing::warn!("listar dispositivos de áudio: {e}");
            Vec::new()
        }
    };
    names.dedup();
    names
}

fn find_device(name: &str) -> Option<rodio::cpal::Device> {
    use rodio::cpal::traits::{DeviceTrait, HostTrait};
    rodio::cpal::default_host().output_devices().ok()?.find(|d| d.name().is_ok_and(|n| n == name))
}

/// `Ok(None)`: o dispositivo escolhido não está conectado e a opção "pausar se
/// desconectar" pede para não cair nos alto-falantes.
fn open_stream(
    shared: &Arc<Shared>,
    chunk_rx: &Receiver<Chunk>,
    events: &UnboundedSender<AudioEvent>,
) -> anyhow::Result<Option<(OutputStream, OutputStreamHandle)>> {
    use rodio::cpal::traits::{DeviceTrait, HostTrait};
    super::trace::mark("saída.abrir");
    let wanted = shared.device.lock().unwrap_or_else(|p| p.into_inner()).clone();
    let device = match wanted.as_str() {
        "" => None,
        name => {
            let d = find_device(name);
            if d.is_none() {
                if device_action(name, false, shared.pause_on_loss.load(Acquire)) == DeviceAction::PauseLost {
                    return Ok(None);
                }
                tracing::warn!("dispositivo de áudio escolhido não encontrado; usando o padrão do sistema");
            }
            d
        }
    };
    let device = match device {
        Some(d) => d,
        None => rodio::cpal::default_host().default_output_device().ok_or_else(|| anyhow::anyhow!("nenhum dispositivo de saída"))?,
    };
    let device_rate = device.default_output_config().map(|c| c.sample_rate().0).unwrap_or(48_000);
    let (stream, handle) = OutputStream::try_from_device(&device)?;
    handle.play_raw(Consumer::new(chunk_rx.clone(), shared.clone(), events.clone(), device_rate))?;
    tracing::debug!("saída de áudio a {device_rate} Hz");
    // v2.0 (inspetor de áudio): o que de fato abriu (o escolhido ou o padrão do sistema).
    *shared.out_device.lock().unwrap_or_else(|p| p.into_inner()) = device.name().unwrap_or_default();
    shared.out_rate.store(device_rate, Release);
    super::trace::mark("saída.aberta");
    Ok(Some((stream, handle)))
}

/// Rampa linear de um ganho (o alvo pode mudar a cada frame).
#[derive(Clone, Copy)]
struct Ramp {
    cur: f32,
}

impl Ramp {
    #[inline]
    fn toward(&mut self, target: f32, step: f32) -> f32 {
        if self.cur < target {
            self.cur = (self.cur + step).min(target);
        } else if self.cur > target {
            self.cur = (self.cur - step).max(target);
        }
        self.cur
    }
}

/// Rampa do volume/pausa e da normalização entre duas faixas sem lacuna.
const GAIN_RAMP_SECS: f32 = 0.012;
/// v2.0: duração do fade-out do áudio que é cortado (seek, troca manual, Stop).
const DECLICK_SECS: f32 = 0.008;
/// v2.0: rampa do balanço/mono (arrastar o controle não estala).
const CHANNEL_RAMP_SECS: f32 = 0.02;
/// v2.0: rampa do "Modo Falar" (abaixar e voltar).
const DUCK_RAMP_SECS: f32 = 0.25;

struct Consumer {
    rx: Receiver<Chunk>,
    shared: Arc<Shared>,
    events: UnboundedSender<AudioEvent>,
    out_rate: u32,

    chunk: Option<Chunk>,
    idx: usize,
    frames_in_chunk: u64,
    frames_since_pos: u32,
    in_rate: u32,
    cur_track: u64,

    /// Reamostrador cúbico com estado entre blocos e faixas.
    resampler: Hermite,
    /// Frames desde a última batida em `Shared::out_beat`.
    beat_frames: u32,

    gain: f32,
    gain_step: f32,
    /// Normalização da faixa, aplicada na **entrada**: cada amostra leva o ganho da faixa
    /// dela pelo WSOLA e pelo reamostrador. Até a v2.1.1 ele entrava no ganho da saída, que
    /// ainda rampava por ~12 ms enquanto a mistura do crossfade já contava com o novo: um
    /// degrau em toda troca entre faixas de ganhos diferentes.
    track_gain: f32,
    track_ramp: Ramp,
    /// Geração do bloco anterior (bloco de outra = ganho novo na hora: nada a suavizar).
    track_gen: u64,
    pending_right: Option<f32>,

    eq: Equalizer,
    /// Geração do equalizador já aplicada (`u64::MAX` = nunca lida).
    eq_gen: u64,
    /// Frames até conferir de novo se o equalizador mudou.
    eq_check: u32,
    /// v1.6: velocidade lida de `Shared::speed_bits` (a cada ~10 ms).
    speed: f64,
    /// v1.6: visualizador visível (lido junto da velocidade) e contador de escrita.
    viz_on: bool,
    viz_idx: usize,

    /// v2.0: frames de saída que ainda faltam do fade-out do bloco cortado (seek,
    /// troca, Stop) e o total dele. Antes o corte era seco: um estalo a cada seek.
    declick: u32,
    declick_total: u32,
    /// v2.0: alvos lidos a cada ~10 ms (mono 0/1 e ganho de cada lado do balanço).
    mono_target: f32,
    bal_target: [f32; 2],
    mono: Ramp,
    bal: [Ramp; 2],
    chan_step: f32,
    /// v2.0: "Modo Falar" e fade do timer (ganhos à parte do volume).
    duck: Ramp,
    duck_step: f32,
    fade: Ramp,
    /// v2.0: preservação do tom (WSOLA) e a geração do áudio que está nele (seek/
    /// troca recomeçam o processador). Alocado aqui, nunca no callback.
    stretch: Wsola,
    preserve: bool,
    stretching: bool,
    /// Voltou para 1× (ou desligou a opção): o processador ainda devolve o que
    /// guardou antes de a entrada voltar a vir direto do bloco.
    draining: bool,
    /// Chegou o fim da fila: o que o processador guardou (~50 ms) ainda deve tocar
    /// (`Wsola::finish`).
    input_ended: bool,
    stretch_gen: u64,
}

/// Ganho de cada lado para o balanço `b` (−1…1): o lado oposto ao balanço desce
/// linearmente; no centro os dois ficam em 1 (nada muda de volume).
pub(crate) fn balance_gains(b: f32) -> [f32; 2] {
    let b = if b.is_finite() { b.clamp(-1.0, 1.0) } else { 0.0 };
    [if b > 0.0 { 1.0 - b } else { 1.0 }, if b < 0.0 { 1.0 + b } else { 1.0 }]
}

impl Consumer {
    fn new(rx: Receiver<Chunk>, shared: Arc<Shared>, events: UnboundedSender<AudioEvent>, out_rate: u32) -> Self {
        let rate = out_rate.max(1) as f32;
        let mono = if shared.mono.load(Relaxed) { 1.0 } else { 0.0 };
        let bal = balance_gains(f32::from_bits(shared.balance_bits.load(Relaxed)));
        let duck = shared.duck();
        let fade = shared.fade();
        Self {
            rx,
            shared,
            events,
            out_rate,
            chunk: None,
            idx: 0,
            frames_in_chunk: 0,
            frames_since_pos: 0,
            in_rate: out_rate,
            // IDs de faixa começam em 1: força o evento Started na primeira faixa.
            cur_track: u64::MAX,
            resampler: Hermite::new(),
            beat_frames: 0,
            gain: 0.0,
            gain_step: 1.0 / (rate * GAIN_RAMP_SECS),
            track_gain: 1.0,
            track_ramp: Ramp { cur: 1.0 },
            track_gen: u64::MAX,
            pending_right: None,
            eq: Equalizer::default(),
            eq_gen: u64::MAX,
            eq_check: 0,
            speed: 1.0,
            viz_on: false,
            viz_idx: 0,
            declick: 0,
            declick_total: 0,
            mono_target: mono,
            bal_target: bal,
            mono: Ramp { cur: mono },
            bal: [Ramp { cur: bal[0] }, Ramp { cur: bal[1] }],
            chan_step: 1.0 / (rate * CHANNEL_RAMP_SECS),
            duck: Ramp { cur: duck },
            duck_step: 1.0 / (rate * DUCK_RAMP_SECS),
            fade: Ramp { cur: fade },
            stretch: Wsola::new(out_rate),
            preserve: true,
            stretching: false,
            draining: false,
            input_ended: false,
            stretch_gen: u64::MAX,
        }
    }

    /// Lê o equalizador quando ele muda (a cada ~10 ms; nunca bloqueia o callback).
    #[inline]
    fn refresh_eq(&mut self) {
        if self.eq_check > 0 {
            self.eq_check -= 1;
            return;
        }
        self.eq_check = 512;
        // Velocidade e visualizador no mesmo ritmo (~10 ms): duas leituras atômicas.
        let speed = self.shared.speed() as f64;
        self.speed = if speed.is_finite() { speed.clamp(0.5, 2.0) } else { 1.0 };
        let viz = self.shared.viz_on.load(Relaxed);
        if viz && !self.viz_on {
            self.shared.viz.set_rate(self.out_rate);
        }
        self.viz_on = viz;
        self.preserve = self.shared.preserve_pitch.load(Relaxed);
        // v2.0: balanço e mono (mesmo ritmo; aplicados com rampa por frame).
        self.mono_target = if self.shared.mono.load(Relaxed) { 1.0 } else { 0.0 };
        self.shared.fade_level_bits.store(self.fade.cur.to_bits(), Relaxed);
        self.bal_target = balance_gains(f32::from_bits(self.shared.balance_bits.load(Relaxed)));
        let gen = self.shared.eq_gen.load(Acquire);
        if gen == self.eq_gen {
            return;
        }
        if let Ok(s) = self.shared.eq.try_lock() {
            self.eq.configure(*s, self.out_rate);
            self.eq_gen = gen;
        }
    }

    /// Recebeu um bloco da fila: a duração dele sai da conta do buffer (inspetor).
    #[inline]
    fn took(&self, c: &Chunk) {
        self.shared.queued_ms.fetch_sub(c.duration_ms() as i64, AcqRel);
    }

    fn pull_input(&mut self) -> Option<[f32; 2]> {
        loop {
            if let Some(c) = &self.chunk {
                // v2.0: bloco de uma geração antiga (seek/troca/Stop) só toca durante o
                // fade-out curto do corte; fora dele é descartado como antes.
                let stale = c.gen != self.shared.gen.load(Acquire);
                if stale && self.declick == 0 {
                    self.chunk = None;
                    continue;
                }
                let ch = c.channels.max(1) as usize;
                if self.idx + ch <= c.data.len() {
                    let l = c.data[self.idx];
                    let r = if ch > 1 { c.data[self.idx + 1] } else { l };
                    self.idx += ch;
                    if !stale {
                        self.frames_in_chunk += 1;
                        self.frames_since_pos += 1;
                        if self.frames_since_pos >= 1024 {
                            self.frames_since_pos = 0;
                            // Com o tom preservado, o que o WSOLA leu adiantado ainda
                            // não tocou: a posição não corre à frente do que se ouve.
                            let ahead = if self.stretching { self.stretch.lookahead() } else { 0 };
                            let pos = (c.start_frame + self.frames_in_chunk).saturating_sub(ahead).max(c.start_frame);
                            self.shared.pos_frames.store(pos, Release);
                        }
                    }
                    let g = self.track_ramp.toward(self.track_gain, 1.0 / (self.in_rate as f32 * GAIN_RAMP_SECS));
                    return Some([l * g, r * g]);
                }
                self.chunk = None;
                if stale {
                    return None; // o bloco cortado acabou antes do fim do fade-out
                }
            }
            if self.declick > 0 {
                return None; // durante o fade-out do corte, nada da geração nova
            }

            match self.rx.try_recv() {
                Ok(c) => {
                    self.took(&c);
                    if c.gen != self.shared.gen.load(Acquire) {
                        continue;
                    }
                    if c.end {
                        if self.shared.state() != PlaybackState::Paused {
                            self.shared.set_state(PlaybackState::Stopped);
                        }
                        let _ = self.events.send(AudioEvent::Finished(c.track));
                        self.input_ended = true;
                        continue;
                    }
                    self.input_ended = false;
                    if c.track != self.cur_track {
                        self.cur_track = c.track;
                        self.shared.track.store(c.track, Release);
                        super::trace::mark("som");
                        let _ = self.events.send(AudioEvent::Started(c.track));
                    }
                    if c.dur_ms > 0 {
                        self.shared.duration_ms.store(c.dur_ms, Release);
                    }
                    self.shared.rate.store(c.rate, Release);
                    self.shared.pos_frames.store(c.start_frame, Release);
                    if matches!(self.shared.state(), PlaybackState::Loading | PlaybackState::Buffering) {
                        self.shared.set_state(PlaybackState::Playing);
                    }
                    self.in_rate = c.rate.max(1);
                    self.track_gain = c.gain;
                    if c.mixed || c.gen != self.track_gen {
                        self.track_ramp.cur = c.gain;
                    }
                    self.track_gen = c.gen;
                    self.idx = 0;
                    self.frames_in_chunk = 0;
                    self.frames_since_pos = 0;
                    self.chunk = Some(c);
                }
                Err(TryRecvError::Empty) => {
                    if self.shared.state() == PlaybackState::Playing {
                        self.shared.set_state(PlaybackState::Buffering);
                    }
                    return None;
                }
                Err(TryRecvError::Disconnected) => return None,
            }
        }
    }

    fn resampled_frame(&mut self) -> Option<[f32; 2]> {
        // v2.0: com "preservar o tom" e velocidade ≠ 1, o WSOLA muda a duração e o
        // reamostrador só converte a taxa; senão (v1.6) a velocidade multiplica o
        // passo e o tom acompanha.
        // Em 1× (ou com a opção desligada) o áudio não passa pelo WSOLA: custo zero.
        let stretch = self.preserve && (self.speed - 1.0).abs() > 1e-3;
        if stretch != self.stretching {
            self.stretching = stretch;
            if !stretch {
                // Saída sem corte: o que o processador guardou volta primeiro.
                self.stretch.leave();
                self.draining = true;
            } else if !self.draining {
                self.stretch.reset();
            }
        }
        // Seek/troca: fora do fade-out do corte (que ainda toca o trecho antigo), o
        // processador recomeça já — nada do trecho anterior sobra no buffer dele.
        let gen = self.shared.gen.load(Acquire);
        if gen != self.stretch_gen && self.declick == 0 {
            self.stretch_gen = gen;
            self.draining = false;
            self.stretch.reset();
        }
        let step = self.in_rate as f64 / self.out_rate as f64 * if stretch { 1.0 } else { self.speed };
        while self.resampler.needs_input() {
            let f = if self.draining {
                match self.stretch.drain() {
                    Some(f) => f,
                    None => {
                        // Acabou o guardado; se a velocidade já saiu de 1× de novo,
                        // o processador recomeça daqui (contínuo).
                        self.draining = false;
                        if self.stretching {
                            self.stretch.reset();
                        }
                        continue;
                    }
                }
            } else if stretch {
                self.stretched_input()?
            } else {
                self.pull_input()?
            }; // underrun: estado preservado
            self.resampler.push(f);
        }
        Some(self.resampler.output(step))
    }

    /// Próximo frame do WSOLA, alimentando-o com a entrada quando pede.
    fn stretched_input(&mut self) -> Option<[f32; 2]> {
        let speed = self.speed as f32;
        loop {
            if let Some(f) = self.stretch.pull(speed) {
                return Some(f);
            }
            match self.pull_input() {
                Some(f) => self.stretch.push(f),
                None => {
                    // Fim da fila: o final da faixa guardado no processador ainda
                    // sai, na velocidade certa (senão os últimos ~50 ms sumiriam).
                    if std::mem::take(&mut self.input_ended) {
                        self.stretch.finish();
                    }
                    return self.stretch.pull_finishing(speed);
                }
            }
        }
    }

    /// v2.0: começa o fade-out do bloco em reprodução quando a geração mudou
    /// (seek, troca manual, Stop) e algo está soando. O fim do fade zera o ganho, e
    /// a rampa normal de ~12 ms faz o fade-in do áudio novo.
    #[inline]
    fn start_declick(&mut self) {
        if self.declick > 0 || self.gain <= 0.0 {
            return;
        }
        let Some(c) = &self.chunk else { return };
        if c.gen == self.shared.gen.load(Acquire) {
            return;
        }
        let left = (c.data.len().saturating_sub(self.idx) / c.channels.max(1) as usize) as f32;
        let ratio = (self.out_rate as f32 / self.in_rate.max(1) as f32) / self.speed as f32;
        let frames = (self.out_rate as f32 * DECLICK_SECS).min(left * ratio).max(1.0);
        self.declick = frames as u32;
        self.declick_total = self.declick;
    }

    /// Silêncio (pausado e já sem volume): rampas que voltam ao normal terminam
    /// na hora, para nada "subir" audivelmente depois do play.
    #[inline]
    fn settle(&mut self) {
        let duck = self.shared.duck();
        if duck > self.duck.cur {
            self.duck.cur = duck;
        }
        let fade = self.shared.fade();
        if fade > self.fade.cur {
            self.fade.cur = fade;
        }
    }

    fn next_frame(&mut self) -> [f32; 2] {
        // Batida do callback (mesmo pausado ou sem áudio): o supervisor da saída
        // sabe que o dispositivo continua vivo.
        self.beat_frames += 1;
        if self.beat_frames >= BEAT_FRAMES {
            self.beat_frames = 0;
            self.shared.out_beat.fetch_add(1, Relaxed);
        }
        let paused = self.shared.paused.load(Relaxed);
        let target = if paused { 0.0 } else { self.shared.volume() };
        if self.gain < target {
            self.gain = (self.gain + self.gain_step).min(target);
        } else if self.gain > target {
            self.gain = (self.gain - self.gain_step).max(target);
        }
        if paused && self.gain <= 0.0 && self.declick == 0 {
            self.settle();
            // Seek com o player pausado: o bloco antigo sai já, em silêncio (senão o
            // fade-out do corte tocaria ~8 ms do trecho antigo na retomada).
            if self.chunk.as_ref().is_some_and(|c| c.gen != self.shared.gen.load(Acquire)) {
                self.chunk = None;
            }
            return [0.0, 0.0]; // pausado: não consome o buffer
        }
        self.refresh_eq();
        self.start_declick();
        let declick = (self.declick > 0).then(|| self.declick as f32 / self.declick_total.max(1) as f32);
        let frame = self.resampled_frame();
        if let Some(k) = declick {
            // Desconta depois de ler: o último frame do fade ainda é do bloco cortado.
            self.declick = self.declick.saturating_sub(1);
            if frame.is_none() || self.declick == 0 {
                // Fim do fade-out: o resto do bloco cortado sai e o áudio novo entra
                // com a rampa de ~12 ms desde o zero.
                self.declick = 0;
                if self.chunk.as_ref().is_some_and(|c| c.gen != self.shared.gen.load(Acquire)) {
                    self.chunk = None;
                }
                self.gain = 0.0;
            }
            let Some(f) = frame else { return [0.0, 0.0] };
            return self.finish(f, k);
        }
        match frame {
            Some(f) => self.finish(f, 1.0),
            None => [0.0, 0.0],
        }
    }

    /// EQ → visualizador → mono/balanço → volume × Modo Falar × fade do timer →
    /// limitador (a normalização já veio nas amostras, [`Self::pull_input`]).
    #[inline]
    fn finish(&mut self, f: [f32; 2], extra: f32) -> [f32; 2] {
        let [mut l, mut r] = self.eq.process(f);
        if self.viz_on {
            self.shared.viz.write(self.viz_idx, (l + r) * 0.5);
            self.viz_idx = self.viz_idx.wrapping_add(1);
        }
        let mono = self.mono.toward(self.mono_target, self.chan_step);
        if mono > 0.0 {
            let m = (l + r) * 0.5;
            l += (m - l) * mono;
            r += (m - r) * mono;
        }
        let bl = self.bal[0].toward(self.bal_target[0], self.chan_step);
        let br = self.bal[1].toward(self.bal_target[1], self.chan_step);
        let duck = self.duck.toward(self.shared.duck(), self.duck_step);
        let fade_secs = f32::from_bits(self.shared.fade_secs_bits.load(Relaxed));
        let fade_step = 1.0 / (self.out_rate.max(1) as f32 * if fade_secs.is_finite() { fade_secs.max(0.01) } else { 0.5 });
        let fade = self.fade.toward(self.shared.fade(), fade_step);
        let g = self.gain * duck * fade * extra;
        [soft_limit(l * g * bl), soft_limit(r * g * br)]
    }
}

/// Limitador suave: transparente até 0,9 e comprime o excesso (o reforço da
/// normalização nunca vira clipping duro).
#[inline]
fn soft_limit(x: f32) -> f32 {
    const KNEE: f32 = 0.9;
    let a = x.abs();
    if a <= KNEE {
        x
    } else {
        let over = (a - KNEE) / (1.0 - KNEE);
        x.signum() * (KNEE + (1.0 - KNEE) * over.tanh())
    }
}

impl Iterator for Consumer {
    type Item = f32;

    #[inline]
    fn next(&mut self) -> Option<f32> {
        if let Some(r) = self.pending_right.take() {
            return Some(r);
        }
        let [l, r] = self.next_frame();
        self.pending_right = Some(r);
        Some(l)
    }
}

impl Source for Consumer {
    fn current_frame_len(&self) -> Option<usize> {
        None // formato fixo: estéreo na taxa do dispositivo
    }
    fn channels(&self) -> u16 {
        2
    }
    fn sample_rate(&self) -> u32 {
        self.out_rate
    }
    fn total_duration(&self) -> Option<Duration> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::soft_limit;

    /// O callback com o equalizador ligado: aplica a configuração nova sem travar
    /// e nunca devolve NaN, mesmo com o PCM e os ganhos no limite.
    #[test]
    fn consumer_applies_eq_and_stays_finite() {
        use super::super::engine::{Chunk, Shared};
        use super::super::eq::EqSettings;
        use super::Consumer;
        use std::sync::atomic::Ordering::*;
        use std::sync::Arc;

        let shared = Arc::new(Shared::for_tests());
        shared.volume_bits.store(1.0f32.to_bits(), Relaxed);
        shared.set_state(super::PlaybackState::Playing);
        *shared.eq.lock().unwrap() = EqSettings { enabled: true, preamp: 120, bands: [120; 10] };
        shared.eq_gen.store(1, Release);
        let (tx, rx) = crossbeam_channel::bounded(4);
        let (ev, _evr) = tokio::sync::mpsc::unbounded_channel();
        let mut c = Consumer::new(rx, shared.clone(), ev, 48_000);
        let data: Vec<f32> = (0..8192).map(|i| if i % 3 == 0 { 1.0 } else { -1.0 }).collect();
        tx.send(Chunk { gen: 0, track: 1, rate: 44_100, channels: 2, start_frame: 0, dur_ms: 0, end: false, gain: 1.585, mixed: false, data }).unwrap();
        let out: Vec<f32> = (&mut c).take(6000).collect();
        assert!(c.eq.is_active(), "configuração lida pelo callback");
        assert!(out.iter().all(|s| s.is_finite() && s.abs() <= 1.0), "limitador segura o reforço do EQ");
    }

    /// v1.5: dispositivo simulado. O callback bate enquanto o "fone" está ligado;
    /// desligado, o callback para (como o WASAPI invalidado), o supervisor percebe
    /// em [`STALL`] e: com a opção ligada pausa e avisa uma vez; desligada (ou
    /// "padrão do sistema"), reabre em vez de pausar.
    #[test]
    fn simulated_device_loss_pauses_or_reopens() {
        use super::super::engine::Shared;
        use super::{handle_stall, Consumer, DeviceAction, Watchdog, STALL};
        use crate::audio::engine::AudioEvent;
        use std::sync::atomic::Ordering::*;
        use std::sync::Arc;
        use std::time::{Duration, Instant};

        let shared = Arc::new(Shared::for_tests());
        *shared.device.lock().unwrap() = "Fone de ouvido (Bluetooth)".into();
        shared.pause_on_loss.store(true, Release);
        shared.set_state(super::PlaybackState::Playing);
        let (_tx, rx) = crossbeam_channel::bounded(4);
        let (ev, mut evr) = tokio::sync::mpsc::unbounded_channel();
        let mut c = Consumer::new(rx, shared.clone(), ev.clone(), 48_000);

        // Fone ligado: o callback roda e as batidas andam.
        let t0 = Instant::now();
        let mut dog = Watchdog::new(shared.out_beat.load(Acquire), t0);
        for k in 1..=4u32 {
            let _: Vec<f32> = (&mut c).take(2 * 480).collect(); // ~10 ms de callback
            assert!(!dog.stalled(shared.out_beat.load(Acquire), t0 + Duration::from_millis(500 * k as u64)), "vivo");
        }
        assert!(shared.out_beat.load(Acquire) >= 3, "o callback bate mesmo sem áudio na fila");

        // Fone desligado: o callback para de ser chamado.
        let last = t0 + Duration::from_millis(2000);
        assert!(!dog.stalled(shared.out_beat.load(Acquire), last + STALL / 2));
        assert!(dog.stalled(shared.out_beat.load(Acquire), last + STALL + Duration::from_millis(10)), "morto após STALL");

        let gone = |_: &str| false;
        assert_eq!(handle_stall(&shared, &ev, gone), DeviceAction::PauseLost);
        assert_eq!(shared.state(), super::PlaybackState::Paused);
        assert!(shared.paused.load(Acquire));
        assert!(matches!(evr.try_recv(), Ok(AudioEvent::DeviceLost(n)) if n == "Fone de ouvido (Bluetooth)"));
        // Já pausado: nada de aviso repetido.
        assert_eq!(handle_stall(&shared, &ev, gone), DeviceAction::PauseLost);
        assert!(evr.try_recv().is_err());

        // Opção desligada: reabre (som vai para o padrão do sistema), sem pausar.
        shared.set_state(super::PlaybackState::Playing);
        shared.paused.store(false, Release);
        shared.pause_on_loss.store(false, Release);
        assert_eq!(handle_stall(&shared, &ev, gone), DeviceAction::Reopen);
        assert_eq!(shared.state(), super::PlaybackState::Playing);
        // Opção ligada, mas o fone ainda está lá (stream travou por outro motivo): reabre.
        shared.pause_on_loss.store(true, Release);
        assert_eq!(handle_stall(&shared, &ev, |_| true), DeviceAction::Reopen);
        // "Padrão do sistema" nunca pausa: o Windows elege outro dispositivo.
        shared.device.lock().unwrap().clear();
        assert_eq!(handle_stall(&shared, &ev, gone), DeviceAction::Reopen);
        assert!(evr.try_recv().is_err());
    }

    /// v2.1.1: a saída que não abre avisa **uma** vez, não fala da faixa (nunca
    /// `Error`) e deixa o player esperando com a música onde está; depois de
    /// [`OPEN_GIVE_UP`](super::OPEN_GIVE_UP), pausa.
    #[test]
    fn v211_output_that_does_not_open_is_not_a_track_error() {
        use super::super::engine::{AudioEvent, Shared};
        use std::sync::atomic::Ordering::*;
        use std::time::{Duration, Instant};
        let shared = Shared::for_tests();
        shared.set_state(super::PlaybackState::Loading);
        let (ev, mut evr) = tokio::sync::mpsc::unbounded_channel();
        let mut f = super::OpenFailure::default();
        let t0 = Instant::now();
        for s in 0..30 {
            f.failed(&shared, &ev, "nenhum dispositivo de saída", t0 + Duration::from_secs(s));
        }
        assert!(matches!(evr.try_recv(), Ok(AudioEvent::OutputUnavailable(_, false))), "avisa na 1ª falha");
        assert!(evr.try_recv().is_err(), "e só nela");
        assert_eq!(shared.state(), super::PlaybackState::Loading, "segue querendo tocar: abre sozinha quando voltar");
        f.failed(&shared, &ev, "nenhum dispositivo de saída", t0 + super::OPEN_GIVE_UP);
        assert!(matches!(evr.try_recv(), Ok(AudioEvent::OutputUnavailable(_, true))));
        assert_eq!(shared.state(), super::PlaybackState::Paused);
        assert!(shared.paused.load(Acquire));
    }

    /// Consumer de teste a 48 kHz com volume 1 e um bloco DC de `level` na geração `gen`.
    fn dc_consumer(level: f32) -> (super::Consumer, std::sync::Arc<super::super::engine::Shared>, crossbeam_channel::Sender<super::super::engine::Chunk>) {
        use super::super::engine::{Chunk, Shared};
        use std::sync::atomic::Ordering::*;
        let shared = std::sync::Arc::new(Shared::for_tests());
        shared.volume_bits.store(1.0f32.to_bits(), Relaxed);
        shared.set_state(super::PlaybackState::Playing);
        let (tx, rx) = crossbeam_channel::bounded(8);
        let (ev, _evr) = tokio::sync::mpsc::unbounded_channel();
        let c = super::Consumer::new(rx, shared.clone(), ev, 48_000);
        tx.send(Chunk { gen: 0, track: 1, rate: 48_000, channels: 2, start_frame: 0, dur_ms: 0, end: false, gain: 1.0, mixed: false, data: vec![level; 768_000] })
            .unwrap();
        (c, shared, tx)
    }

    /// Seno de 440 Hz (0,5) em 10 s de bloco, na velocidade dada.
    fn sine_consumer(speed: f32) -> (super::Consumer, std::sync::Arc<super::super::engine::Shared>, crossbeam_channel::Sender<super::super::engine::Chunk>) {
        use super::super::engine::{Chunk, Shared};
        use std::sync::atomic::Ordering::*;
        let shared = std::sync::Arc::new(Shared::for_tests());
        shared.volume_bits.store(1.0f32.to_bits(), Relaxed);
        shared.speed_bits.store(speed.to_bits(), Relaxed);
        shared.set_state(super::PlaybackState::Playing);
        let (tx, rx) = crossbeam_channel::bounded(8);
        let (ev, _evr) = tokio::sync::mpsc::unbounded_channel();
        let c = super::Consumer::new(rx, shared.clone(), ev, 48_000);
        let data: Vec<f32> =
            (0..48_000 * 10).flat_map(|i| { let v = (2.0 * std::f32::consts::PI * 440.0 * i as f32 / 48_000.0).sin() * 0.5; [v, v] }).collect();
        tx.send(Chunk { gen: 0, track: 1, rate: 48_000, channels: 2, start_frame: 0, dur_ms: 0, end: false, gain: 1.0, mixed: false, data }).unwrap();
        (c, shared, tx)
    }

    fn frames(c: &mut super::Consumer, n: usize) -> Vec<[f32; 2]> {
        (0..n).map(|_| c.next_frame()).collect()
    }

    fn max_step(out: &[[f32; 2]]) -> f32 {
        out.windows(2).map(|w| (w[1][0] - w[0][0]).abs().max((w[1][1] - w[0][1]).abs())).fold(0.0, f32::max)
    }

    /// WAV de 16 bits, estéreo, 48 kHz, com o mesmo valor em todas as amostras.
    fn flat_wav(name: &str, level: f32, secs: f32) -> std::path::PathBuf {
        let n = (48_000.0 * secs) as u32;
        let mut w = b"RIFF".to_vec();
        w.extend_from_slice(&(36 + n * 4).to_le_bytes());
        w.extend_from_slice(b"WAVEfmt ");
        for v in [16u32, 2 << 16 | 1, 48_000, 48_000 * 4, 16 << 16 | 4] {
            w.extend_from_slice(&v.to_le_bytes());
        }
        w.extend_from_slice(b"data");
        w.extend_from_slice(&(n * 4).to_le_bytes());
        let v = ((level * 32_767.0) as i16).to_le_bytes();
        (0..n * 2).for_each(|_| w.extend_from_slice(&v));
        let p = std::env::temp_dir().join(format!("ytm-{name}-{}.wav", std::process::id()));
        std::fs::write(&p, w).unwrap();
        p
    }

    /// Duas faixas de nível constante com ganhos de normalização diferentes, pelo
    /// decodificador de verdade (crossfade de 800 ms) e pelo `Consumer` da saída.
    fn crossfade_output(tag: &str, gains: [f32; 2], speed: f32) -> Vec<f32> {
        use super::super::decoder::{spawn, DecoderCmd, DecoderCtx};
        use super::super::engine::{MediaSource, Shared};
        use std::sync::atomic::Ordering::*;
        use std::time::Duration;
        let files = [flat_wav(&format!("{tag}-a"), 0.5, 2.0), flat_wav(&format!("{tag}-b"), 0.5, 2.0)];
        let shared = std::sync::Arc::new(Shared::for_tests());
        shared.volume_bits.store(1.0f32.to_bits(), Relaxed);
        shared.speed_bits.store(speed.to_bits(), Relaxed);
        shared.set_state(super::PlaybackState::Playing);
        let (cmd, cmd_rx) = crossbeam_channel::unbounded();
        let (chunk_tx, chunk_rx) = crossbeam_channel::bounded(512);
        let (ev, _evr) = tokio::sync::mpsc::unbounded_channel();
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let load = |id: usize| MediaSource::File(files[id].clone());
        cmd.send(DecoderCmd::Load { id: 1, src: load(0), gen: 0, epoch: 0, duration_hint: None, gain: gains[0] }).unwrap();
        cmd.send(DecoderCmd::Preload { id: 2, src: load(1), epoch: 0, duration_hint: None, gain: gains[1], crossfade: Duration::from_millis(800) }).unwrap();
        let ctx = DecoderCtx { cmd_rx, chunk_tx, shared: shared.clone(), events: ev.clone(), rt: rt.handle().clone(), http: reqwest::Client::new(), tmp_dir: std::env::temp_dir() };
        spawn(ctx);
        // Espera o decodificador terminar as duas faixas: a saída nunca fica sem dados.
        let t0 = std::time::Instant::now();
        let mut seen = 0;
        loop {
            std::thread::sleep(Duration::from_millis(60));
            if seen > 0 && chunk_rx.len() == seen {
                break;
            }
            seen = chunk_rx.len();
            assert!(t0.elapsed() < Duration::from_secs(10), "o decodificador não terminou");
        }
        let mut c = super::Consumer::new(chunk_rx, shared, ev, 48_000);
        // 2 s + 2 s − 0,8 s de transição, sem o último trecho.
        let out = frames(&mut c, (3.1 / speed * 48_000.0) as usize).iter().map(|f| f[0]).collect();
        files.iter().for_each(|f| drop(std::fs::remove_file(f)));
        out
    }

    /// v2.1.2: crossfade entre faixas com ganhos de normalização diferentes é contínuo.
    /// A mistura compensava o ganho da que sai supondo que o da nova valia na hora, mas a
    /// saída ainda rampava de um para o outro por ~12 ms: queda (ou pico) súbita na troca.
    #[test]
    fn v212_crossfade_with_different_gains_has_no_step() {
        for (gains, speed) in [([0.3, 1.0], 1.0), ([1.0, 0.3], 1.0), ([0.3, 1.5], 1.0), ([0.3, 1.0], 1.5), ([1.0, 0.3], 0.75)] {
            let tag = format!("xf-{}-{}-{}", gains[0], gains[1], speed);
            let out = crossfade_output(&tag, gains, speed);
            let after_start = &out[4_800..];
            let (at, step) = after_start.windows(2).map(|w| (w[1] - w[0]).abs()).enumerate().max_by(|a, b| a.1.total_cmp(&b.1)).unwrap();
            assert!(step < 0.002, "{gains:?} a {speed}×: degrau de {step:.4} em {:.3} s", (4_800 + at) as f32 / 48_000.0);
            assert!((out[9_600] - 0.5 * gains[0]).abs() < 0.01 && (out.last().unwrap() - 0.5 * gains[1]).abs() < 0.01, "níveis de antes e depois");
            // Potência constante: nunca abaixo da mais baixa nem acima da soma das curvas.
            let (lo, hi) = (gains[0].min(gains[1]) * 0.5, (gains[0].powi(2) + gains[1].powi(2)).sqrt() * 0.5);
            assert!(after_start.iter().all(|v| *v > lo - 0.01 && *v < hi.max(0.5 * gains[1]) + 0.01), "{gains:?}: fora da curva");
        }
    }

    /// v2.0: seek/troca/Stop não cortam o áudio a seco. O bloco cortado sai em
    /// ~8 ms e o novo entra pela rampa de ~12 ms: de +0,5 para −0,5 (o pior caso de
    /// um seek) nenhum passo entre amostras passa de 0,005 — antes era 1,0 (estalo).
    #[test]
    fn v20_seek_cut_fades_out_and_in_without_a_click() {
        use super::super::engine::Chunk;
        use std::sync::atomic::Ordering::*;
        let (mut c, shared, tx) = dc_consumer(0.5);
        let warm = frames(&mut c, 2000);
        assert!((warm[1999][0] - 0.5).abs() < 1e-3, "rampa inicial terminou");
        // Seek: geração nova + bloco do ponto novo.
        let gen = shared.gen.fetch_add(1, AcqRel) + 1;
        shared.pos_frames.store(480_000, Release);
        tx.send(Chunk { gen, track: 1, rate: 48_000, channels: 2, start_frame: 480_000, dur_ms: 0, end: false, gain: 1.0, mixed: false, data: vec![-0.5; 96_000] })
            .unwrap();
        let mut out = vec![warm[1999]];
        out.extend(frames(&mut c, 2400));
        assert!(max_step(&out) < 0.005, "passo máximo {}", max_step(&out));
        assert!((out.last().unwrap()[0] + 0.5).abs() < 1e-3, "chegou ao áudio novo: {:?}", out.last());
        assert!(shared.pos_frames.load(Acquire) >= 480_000, "o fade do bloco antigo não reescreve a posição do seek");
    }

    /// v2.0: seek com o player pausado e depois play: nada do trecho antigo toca
    /// (o corte já aconteceu em silêncio) e o áudio novo entra pela rampa.
    #[test]
    fn v20_seek_while_paused_never_replays_the_old_audio() {
        use super::super::engine::Chunk;
        use std::sync::atomic::Ordering::*;
        let (mut c, shared, tx) = dc_consumer(0.5);
        frames(&mut c, 2000);
        shared.paused.store(true, Relaxed);
        frames(&mut c, 2000);
        let gen = shared.gen.fetch_add(1, AcqRel) + 1;
        tx.send(Chunk { gen, track: 1, rate: 48_000, channels: 2, start_frame: 480_000, dur_ms: 0, end: false, gain: 1.0, mixed: false, data: vec![-0.5; 96_000] })
            .unwrap();
        frames(&mut c, 500);
        shared.paused.store(false, Relaxed);
        let out = frames(&mut c, 2000);
        // Só o histórico de interpolação do Hermite (≤ 3 frames) atravessa, e dentro
        // do começo da rampa de ganho (≈ −50 dBFS); nenhum trecho do bloco antigo toca.
        assert!(out[..3].iter().all(|f| f[0] < 0.005), "histórico do reamostrador alto demais: {:?}", &out[..3]);
        assert!(out[3..].iter().all(|f| f[0] <= 1e-6), "trecho antigo na retomada: {:?}", out[3..].iter().find(|f| f[0] > 1e-6));
        assert!((out.last().unwrap()[0] + 0.5).abs() < 1e-3);
        assert!(max_step(&out) < 0.005);
    }

    /// v2.0: com o tom preservado (WSOLA) o seek também corta sem estalo e nada do
    /// trecho antigo sobra no buffer do processador depois do fade-out.
    #[test]
    fn v20_seek_with_preserved_pitch_drops_the_old_buffer() {
        use super::super::engine::Chunk;
        use std::sync::atomic::Ordering::*;
        let (mut c, shared, tx) = dc_consumer(0.5);
        shared.preserve_pitch.store(true, Relaxed);
        shared.speed_bits.store(1.5f32.to_bits(), Relaxed);
        let warm = frames(&mut c, 9600);
        assert!((warm[9599][0] - 0.5).abs() < 0.02, "DC passa pelo WSOLA: {:?}", warm[9599]);
        let gen = shared.gen.fetch_add(1, AcqRel) + 1;
        tx.send(Chunk { gen, track: 1, rate: 48_000, channels: 2, start_frame: 480_000, dur_ms: 0, end: false, gain: 1.0, mixed: false, data: vec![-0.5; 96_000] })
            .unwrap();
        let out = frames(&mut c, 9600);
        let cut = (48_000.0 * super::DECLICK_SECS) as usize + 2;
        assert!(out[cut..].iter().all(|f| f[0] <= 1e-4), "trecho antigo depois do corte: {:?}", out[cut..].iter().find(|f| f[0] > 1e-4));
        assert!((out.last().unwrap()[0] + 0.5).abs() < 0.02, "chegou ao áudio novo: {:?}", out.last());
        let mut all = vec![warm[9599]];
        all.extend(out);
        assert!(max_step(&all) < 0.01, "sem degrau: {}", max_step(&all));
    }

    /// v2.0: balanço baixa só o lado oposto (centro = nada muda) e mono soma os
    /// canais, os dois com rampa (sem degrau ao mudar no meio da música).
    #[test]
    fn v20_balance_and_mono_with_ramps() {
        use std::sync::atomic::Ordering::*;
        assert_eq!(super::balance_gains(0.0), [1.0, 1.0]);
        assert_eq!(super::balance_gains(-1.0), [1.0, 0.0]);
        assert_eq!(super::balance_gains(0.5), [0.5, 1.0]);
        assert_eq!(super::balance_gains(f32::NAN), [1.0, 1.0]);

        // Sinal só na esquerda (L=0,6, R=0).
        let (mut c, shared2, tx2) = {
            use super::super::engine::{Chunk, Shared};
            let shared = std::sync::Arc::new(Shared::for_tests());
            shared.volume_bits.store(1.0f32.to_bits(), Relaxed);
            shared.set_state(super::PlaybackState::Playing);
            let (tx, rx) = crossbeam_channel::bounded(8);
            let (ev, _evr) = tokio::sync::mpsc::unbounded_channel();
            let c = super::Consumer::new(rx, shared.clone(), ev, 48_000);
            let data: Vec<f32> = (0..96_000).map(|i| if i % 2 == 0 { 0.6 } else { 0.0 }).collect();
            tx.send(Chunk { gen: 0, track: 1, rate: 48_000, channels: 2, start_frame: 0, dur_ms: 0, end: false, gain: 1.0, mixed: false, data }).unwrap();
            (c, shared, tx)
        };
        let before = frames(&mut c, 2000);
        assert!((before[1999][0] - 0.6).abs() < 1e-3 && before[1999][1].abs() < 1e-6);
        shared2.mono.store(true, Relaxed);
        let mut out = vec![before[1999]];
        out.extend(frames(&mut c, 3000));
        let last = out.last().unwrap();
        assert!((last[0] - 0.3).abs() < 1e-3 && (last[1] - 0.3).abs() < 1e-3, "mono = média nos dois lados: {last:?}");
        assert!(max_step(&out) < 0.002, "mono entra com rampa: {}", max_step(&out));
        shared2.balance_bits.store(1.0f32.to_bits(), Relaxed); // tudo à direita
        let out = frames(&mut c, 3000);
        let last = out.last().unwrap();
        assert!(last[0].abs() < 1e-3 && (last[1] - 0.3).abs() < 1e-3, "balanço à direita cala a esquerda: {last:?}");
        assert!(max_step(&out) < 0.002);
        drop(tx2);
    }

    /// v2.0: Modo Falar desce em ~250 ms para o fator e volta sem degrau; o volume
    /// do usuário não muda. O fade do timer chega a 0 no tempo pedido e, com o
    /// player pausado (já em silêncio), a volta é imediata — o próximo play não
    /// começa abafado nem "sobe" devagar.
    #[test]
    fn v20_duck_and_sleep_fade_ramps() {
        use std::sync::atomic::Ordering::*;
        let (mut c, shared, _tx) = dc_consumer(0.5);
        frames(&mut c, 2000);
        shared.duck_bits.store(0.2f32.to_bits(), Relaxed);
        let mut out = frames(&mut c, 48_000 / 2);
        assert!((out.last().unwrap()[0] - 0.1).abs() < 1e-3, "20% de 0,5: {:?}", out.last());
        assert!(max_step(&out) < 0.5 / (48_000.0 * 0.25) + 1e-4, "rampa de ~250 ms");
        assert_eq!(shared.volume(), 1.0, "volume escolhido intacto");
        shared.duck_bits.store(1.0f32.to_bits(), Relaxed);
        out = frames(&mut c, 48_000 / 2);
        assert!((out.last().unwrap()[0] - 0.5).abs() < 1e-3, "voltou");

        // Fade do timer: 0,1 s até o silêncio.
        shared.fade_secs_bits.store(0.1f32.to_bits(), Relaxed);
        shared.fade_bits.store(0.0f32.to_bits(), Relaxed);
        out = frames(&mut c, 4800 + 10);
        assert!(out.last().unwrap()[0].abs() < 1e-4, "fade completo em 0,1 s");
        assert!(max_step(&out) < 0.5 / 4800.0 + 1e-4);
        // Timer cumprido: pausa; o fade volta a 1 em silêncio.
        shared.paused.store(true, Relaxed);
        shared.fade_secs_bits.store(0.6f32.to_bits(), Relaxed);
        shared.fade_bits.store(1.0f32.to_bits(), Relaxed);
        frames(&mut c, 2000);
        assert_eq!(c.fade.cur, 1.0, "pausado e mudo: volta imediata");
        shared.paused.store(false, Relaxed);
        out = frames(&mut c, 1000);
        assert!((out.last().unwrap()[0] - 0.5).abs() < 1e-3, "play seguinte no volume normal após 12 ms");
    }

    /// v2.0: "Preservar o tom" no callback real: a 1,5× um seno de 440 Hz continua
    /// em 440 Hz (WSOLA) e a entrada é consumida 1,5× mais rápido; desligado, sai
    /// em 660 Hz como na v1.6. Trocar a opção no meio não gera NaN nem estouro.
    #[test]
    fn v20_consumer_preserves_pitch_only_when_enabled() {
        use super::super::engine::{Chunk, Shared};
        use std::sync::atomic::Ordering::*;
        let run = |preserve: bool| {
            let shared = std::sync::Arc::new(Shared::for_tests());
            shared.volume_bits.store(1.0f32.to_bits(), Relaxed);
            shared.speed_bits.store(1.5f32.to_bits(), Relaxed);
            shared.preserve_pitch.store(preserve, Relaxed);
            shared.set_state(super::PlaybackState::Playing);
            let (tx, rx) = crossbeam_channel::bounded(8);
            let (ev, _evr) = tokio::sync::mpsc::unbounded_channel();
            let mut c = super::Consumer::new(rx, shared.clone(), ev, 48_000);
            let data: Vec<f32> =
                (0..48_000 * 4).flat_map(|i| { let v = (2.0 * std::f32::consts::PI * 440.0 * i as f32 / 48_000.0).sin() * 0.5; [v, v] }).collect();
            tx.send(Chunk { gen: 0, track: 1, rate: 48_000, channels: 2, start_frame: 0, dur_ms: 0, end: false, gain: 1.0, mixed: false, data }).unwrap();
            let out = frames(&mut c, 48_000);
            let s = &out[12_000..44_000];
            let ups = s.windows(2).filter(|w| w[0][0] <= 0.0 && w[1][0] > 0.0).count();
            assert!(out.iter().all(|f| f[0].is_finite() && f[0].abs() <= 1.0));
            (ups as f32 * 48_000.0 / s.len() as f32, shared.pos_frames.load(Acquire))
        };
        let (kept, pos) = run(true);
        assert!((kept - 440.0).abs() < 5.0, "tom preservado: {kept:.1} Hz");
        // 1 s a 1,5× consome ~1,5 s da faixa (a 1ª meia janela sai a 1×: 960 +
        // 47 040 × 1,5 = 71 520; o meio da emenda chega a 72 000). A posição informada
        // desconta o que o WSOLA leu adiantado (antes: +2 400 frames, ~50 ms à
        // frente) e fica no máximo ~1 janela atrás — a entrada vem em rajadas de uma
        // janela e a posição é gravada a cada 1024 frames lidos.
        assert!(pos <= 72_000 + 64 && pos + 2_048 >= 71_520, "posição = o que se ouve: {pos}");
        let (shifted, _) = run(false);
        assert!((shifted - 660.0).abs() < 7.0, "sem a opção o tom sobe (v1.6): {shifted:.1} Hz");
    }

    /// Fechamento da 2.0: o tom preservado é o padrão e não custa nada em 1× — o
    /// áudio nem passa pelo WSOLA e a saída é idêntica, bit a bit, à da opção
    /// desligada.
    #[test]
    fn v20_preserved_pitch_is_default_and_free_at_1x() {
        use super::super::engine::Shared;
        use std::sync::atomic::Ordering::*;
        assert!(Shared::for_tests().preserve_pitch.load(Relaxed), "motor nasce com o tom preservado");
        let run = |preserve: bool| {
            let (mut c, shared, _tx) = sine_consumer(1.0);
            shared.preserve_pitch.store(preserve, Relaxed);
            let out = frames(&mut c, 24_000);
            assert!(!c.stretching && !c.draining, "1× nunca liga o processador");
            out
        };
        let (on, off) = (run(true), run(false));
        assert!(on.iter().zip(&off).all(|(a, b)| a[0].to_bits() == b[0].to_bits() && a[1].to_bits() == b[1].to_bits()));
    }

    /// Fechamento da 2.0: mudar a velocidade com o tom preservado (1× → 1,5× → 1× →
    /// 0,75× → 1×, inclusive no meio de uma janela) não abre buraco nem estala: o
    /// envelope de um seno de 0,5 nunca cai abaixo de 0,45 e nenhum passo entre
    /// amostras passa de 1,5× o passo natural do seno.
    #[test]
    fn v20_speed_changes_with_preserved_pitch_are_seamless() {
        use std::sync::atomic::Ordering::*;
        let (mut c, shared, _tx) = sine_consumer(1.0);
        let mut out = frames(&mut c, 9_600);
        for (speed, n) in [(1.5f32, 14_123), (1.0, 7_001), (0.75, 12_345), (1.0, 9_600), (2.0, 4_321), (1.25, 5_000), (1.0, 9_600)] {
            shared.speed_bits.store(speed.to_bits(), Relaxed);
            out.extend(frames(&mut c, n));
        }
        let s = &out[2_000..];
        let natural = 2.0 * std::f32::consts::PI * 440.0 / 48_000.0 * 0.5;
        assert!(max_step(s) < natural * 1.5, "degrau {} (natural {natural})", max_step(s));
        let dip = s.as_chunks::<110>().0.iter().map(|w| w.iter().map(|f| f[0].abs()).fold(0.0, f32::max)).fold(1.0, f32::min);
        assert!(dip > 0.45, "envelope caiu para {dip} numa troca de velocidade");
    }

    /// Fechamento da 2.0: com o tom preservado a 1,5×, a troca gapless (e o
    /// crossfade, que chega do decodificador já mixado no mesmo fluxo) não abre
    /// buraco nem estala e anuncia a faixa nova; pausa e retomada fazem a rampa sem
    /// perder nem repetir áudio; Stop corta com o fade de ~8 ms e fica em silêncio.
    #[test]
    fn v20_preserved_pitch_survives_track_change_pause_resume_and_stop() {
        use super::super::engine::{AudioEvent, Chunk, Shared};
        use std::sync::atomic::Ordering::*;
        let shared = std::sync::Arc::new(Shared::for_tests());
        shared.volume_bits.store(1.0f32.to_bits(), Relaxed);
        shared.speed_bits.store(1.5f32.to_bits(), Relaxed);
        shared.set_state(super::PlaybackState::Playing);
        let (tx, rx) = crossbeam_channel::bounded(8);
        let (ev, mut evr) = tokio::sync::mpsc::unbounded_channel();
        let mut c = super::Consumer::new(rx, shared.clone(), ev, 48_000);
        let sine = |from: usize, n: usize| -> Vec<f32> {
            (from..from + n).flat_map(|i| { let v = (2.0 * std::f32::consts::PI * 440.0 * i as f32 / 48_000.0).sin() * 0.5; [v, v] }).collect()
        };
        // Faixa 1 (0,5 s) e faixa 2 (4 s) em sequência gapless, fase contínua.
        tx.send(Chunk { gen: 0, track: 1, rate: 48_000, channels: 2, start_frame: 0, dur_ms: 0, end: false, gain: 1.0, mixed: false, data: sine(0, 24_000) }).unwrap();
        tx.send(Chunk { gen: 0, track: 2, rate: 48_000, channels: 2, start_frame: 0, dur_ms: 0, end: false, gain: 1.0, mixed: false, data: sine(24_000, 192_000) }).unwrap();
        let natural = 2.0 * std::f32::consts::PI * 440.0 / 48_000.0 * 0.5;
        let mut out = frames(&mut c, 24_000);
        assert!(max_step(&out[1_000..]) < natural * 1.5, "troca gapless sem degrau: {}", max_step(&out[1_000..]));
        let env: Vec<f32> = out[1_000..].as_chunks::<110>().0.iter().map(|w| w.iter().map(|f| f[0].abs()).fold(0.0, f32::max)).collect();
        let worst = env.iter().enumerate().fold((0, 1.0f32), |a, (i, v)| if *v < a.1 { (i, *v) } else { a });
        assert!(worst.1 > 0.45, "sem buraco na troca: {worst:?} de {}", env.len());
        let mut started = Vec::new();
        while let Ok(e) = evr.try_recv() {
            if let AudioEvent::Started(t) = e {
                started.push(t);
            }
        }
        assert_eq!(started, vec![1, 2], "a faixa nova é anunciada");
        // Pausa: rampa até o silêncio, sem consumir a faixa.
        shared.paused.store(true, Relaxed);
        let paused = frames(&mut c, 4_800);
        let pos = shared.pos_frames.load(Acquire);
        assert!(paused[1_200..].iter().all(|f| f[0] == 0.0), "pausado = silêncio");
        assert!(max_step(&paused) < natural * 1.5);
        frames(&mut c, 4_800);
        assert_eq!(shared.pos_frames.load(Acquire), pos, "pausado não anda");
        // Retomada: rampa a partir do zero, o seno continua (nada pulado no WSOLA).
        shared.paused.store(false, Relaxed);
        out = frames(&mut c, 9_600);
        assert!(max_step(&out) < natural * 1.5, "retomada sem degrau: {}", max_step(&out));
        assert!(out[1_200..].as_chunks::<110>().0.iter().all(|w| w.iter().map(|f| f[0].abs()).fold(0.0, f32::max) > 0.45));
        // Stop: nova geração sem áudio — fade curto e silêncio.
        shared.gen.fetch_add(1, AcqRel);
        out = frames(&mut c, 4_800);
        assert!(max_step(&out) < natural * 1.5, "Stop sem estalo: {}", max_step(&out));
        assert!(out[1_000..].iter().all(|f| f[0].abs() < 1e-6), "depois do Stop, nada do trecho antigo");
        assert!(!c.draining);
    }

    /// Fechamento da 2.0: no fim da fila a 1,5× o final guardado no WSOLA ainda toca
    /// (nada dos últimos ~50 ms some) e depois a saída fica em silêncio.
    #[test]
    fn v20_end_of_queue_flushes_the_stretched_tail() {
        use super::super::engine::{Chunk, Shared};
        use std::sync::atomic::Ordering::*;
        let shared = std::sync::Arc::new(Shared::for_tests());
        shared.volume_bits.store(1.0f32.to_bits(), Relaxed);
        shared.speed_bits.store(1.5f32.to_bits(), Relaxed);
        shared.set_state(super::PlaybackState::Playing);
        let (tx, rx) = crossbeam_channel::bounded(8);
        let (ev, _evr) = tokio::sync::mpsc::unbounded_channel();
        let mut c = super::Consumer::new(rx, shared.clone(), ev, 48_000);
        tx.send(Chunk { gen: 0, track: 1, rate: 48_000, channels: 2, start_frame: 0, dur_ms: 0, end: false, gain: 1.0, mixed: false, data: vec![0.5; 96_000] }).unwrap();
        tx.send(Chunk { gen: 0, track: 1, rate: 48_000, channels: 2, start_frame: 48_000, dur_ms: 0, end: true, gain: 1.0, mixed: false, data: Vec::new() }).unwrap();
        let out = frames(&mut c, 48_000);
        let audible = out.iter().filter(|f| f[0] > 0.25).count();
        assert!(audible.abs_diff(32_000) < 400, "1 s a 1,5× = ~0,667 s de saída: {audible} frames");
        assert!(out[40_000..].iter().all(|f| f[0].abs() < 1e-6), "depois do fim, silêncio");
    }

    #[test]
    fn limiter_is_transparent_below_knee_and_bounded() {
        assert_eq!(soft_limit(0.5), 0.5);
        assert_eq!(soft_limit(-0.9), -0.9);
        assert!(soft_limit(1.5) <= 1.0 && soft_limit(1.5) > 0.9);
        assert!(soft_limit(-4.0) >= -1.0, "nunca passa de 0 dBFS");
        assert!(soft_limit(0.95) < soft_limit(1.2), "monotônico");
    }

    /// v1.6: a velocidade muda quanto da entrada cada frame de saída consome
    /// (2× = o dobro da faixa no mesmo tempo) e o visualizador só recebe PCM
    /// com `viz_on` ligado.
    #[test]
    fn v16_speed_scales_consumption_and_visualizer_is_opt_in() {
        use super::super::engine::{Chunk, Shared};
        use super::Consumer;
        use std::sync::atomic::Ordering::*;
        use std::sync::Arc;

        let consumed = |speed: f32, viz: bool| {
            let shared = Arc::new(Shared::for_tests());
            shared.volume_bits.store(1.0f32.to_bits(), Relaxed);
            shared.speed_bits.store(speed.to_bits(), Relaxed);
            // O modo da v1.6 (o tom acompanha a velocidade); o tom preservado, padrão
            // desde a 2.0, tem a posição conferida em `v20_consumer_preserves_pitch_…`.
            shared.preserve_pitch.store(false, Relaxed);
            shared.viz_on.store(viz, Relaxed);
            shared.set_state(super::PlaybackState::Playing);
            let (tx, rx) = crossbeam_channel::bounded(4);
            let (ev, _evr) = tokio::sync::mpsc::unbounded_channel();
            let mut c = Consumer::new(rx, shared.clone(), ev, 48_000);
            let data: Vec<f32> = (0..96_000).map(|i| ((i / 2) as f32 * 0.05).sin() * 0.5).collect();
            tx.send(Chunk { gen: 0, track: 1, rate: 48_000, channels: 2, start_frame: 0, dur_ms: 0, end: false, gain: 1.0, mixed: false, data }).unwrap();
            // 10 000 frames de saída (20 000 amostras intercaladas).
            let out: Vec<f32> = (&mut c).take(20_000).collect();
            assert!(out.iter().all(|s| s.is_finite()));
            let mut ring = vec![0.0; 512];
            shared.viz.snapshot(&mut ring);
            (shared.pos_frames.load(Acquire), ring.iter().any(|v| *v != 0.0))
        };
        let (normal, viz_off) = consumed(1.0, false);
        let (double, viz_on) = consumed(2.0, true);
        let (half, _) = consumed(0.5, false);
        assert!(normal.abs_diff(10_000) <= 1024, "1×: {normal}");
        assert!(double.abs_diff(20_000) <= 1024, "2×: {double}");
        assert!(half.abs_diff(5_000) <= 1024, "0,5×: {half}");
        assert!(!viz_off, "desligado: nada escrito no anel");
        assert!(viz_on, "ligado: PCM pós-EQ no anel");
    }
}

#[cfg(test)]
mod bench {
    /// v2.0: custo do callback de saída por segundo de áudio (estéreo, 44,1 → 48 kHz,
    /// EQ ligado): recursos novos desligados e ligados, tom preservado em 1× (não deve
    /// custar nada) e de 0,5× a 2×, e o modo tradicional. Em release:
    /// `cargo test --release live_consumer_cost -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_consumer_cost() {
        use super::super::engine::{Chunk, Shared};
        use super::super::eq::EqSettings;
        use super::Consumer;
        use std::sync::atomic::Ordering::*;
        use std::sync::Arc;
        let cases: &[(&str, bool, f32, bool)] = &[
            ("1×, recursos novos e tom preservado desligados (v1.8-equivalente)", false, 1.0, false),
            ("1×, tom preservado ligado (padrão da 2.0)", false, 1.0, true),
            ("1×, + balanço, mono, Modo Falar e fade", true, 1.0, true),
            ("1,5× tradicional (o tom sobe)", false, 1.5, false),
            ("0,5× com o tom preservado", false, 0.5, true),
            ("0,75× com o tom preservado", false, 0.75, true),
            ("1,25× com o tom preservado", false, 1.25, true),
            ("1,5× com o tom preservado", false, 1.5, true),
            ("1,75× com o tom preservado", false, 1.75, true),
            ("2× com o tom preservado", false, 2.0, true),
        ];
        for &(name, extras, speed, preserve) in cases {
            let shared = Arc::new(Shared::for_tests());
            shared.volume_bits.store(0.8f32.to_bits(), Relaxed);
            shared.set_state(super::PlaybackState::Playing);
            *shared.eq.lock().unwrap() = EqSettings { enabled: true, preamp: -20, bands: [30, 20, 10, 0, 0, 0, -10, 0, 20, 30] };
            shared.eq_gen.store(1, Release);
            if extras {
                shared.balance_bits.store((-0.3f32).to_bits(), Relaxed);
                shared.mono.store(true, Relaxed);
                shared.duck_bits.store(0.2f32.to_bits(), Relaxed);
                shared.fade_secs_bits.store(30.0f32.to_bits(), Relaxed);
                shared.fade_bits.store(0.5f32.to_bits(), Relaxed);
            }
            shared.speed_bits.store(speed.to_bits(), Relaxed);
            shared.preserve_pitch.store(preserve, Relaxed);
            let (tx, rx) = crossbeam_channel::bounded(64);
            let (ev, _evr) = tokio::sync::mpsc::unbounded_channel();
            let mut c = Consumer::new(rx, shared.clone(), ev, 48_000);
            let block: Vec<f32> = (0..4096 * 2).map(|i| ((i / 2) as f32 * 0.031).sin() * 0.4).collect();
            let secs = 60.0;
            let mut out = 0usize;
            let total = (48_000.0 * secs) as usize;
            let t0 = std::time::Instant::now();
            let mut start = 0u64;
            while out < total {
                while tx.len() < 32 {
                    tx.send(Chunk { gen: 0, track: 1, rate: 44_100, channels: 2, start_frame: start, dur_ms: 0, end: false, gain: 1.0, mixed: false, data: block.clone() })
                        .unwrap();
                    start += 4096;
                }
                for _ in 0..480 {
                    std::hint::black_box(c.next_frame());
                }
                out += 480;
            }
            let el = t0.elapsed().as_secs_f64();
            println!("{name}: {secs:.0} s de saída em {:.1} ms → {:.3}% de um núcleo", el * 1000.0, el / secs * 100.0);
        }
    }
}

#[cfg(test)]
mod live_tests {
    /// Abre/fecha o dispositivo de saída repetidamente medindo a memória privada.
    /// `cargo test live_output_reopen -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_output_reopen_memory() {
        use crate::util::sysinfo::process_memory;
        let mb = || process_memory().private as f64 / 1_048_576.0;
        let mut samples = Vec::new();
        for i in 0..60 {
            let (stream, handle) = rodio::OutputStream::try_default().expect("dispositivo");
            handle.play_raw(rodio::source::Zero::<f32>::new(2, 48_000)).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(50));
            drop(handle);
            drop(stream);
            if i % 10 == 9 {
                samples.push(mb());
            }
        }
        println!("privado a cada 10 aberturas: {:?}", samples.iter().map(|m| format!("{m:.1}")).collect::<Vec<_>>());
    }
}

/// Fechamento da 2.0: amostras para **ouvir** (não é teste automático). Gera WAVs
/// (48 kHz, 16 bits, estéreo) pelo código real — o `Consumer` da saída (fades,
/// Modo Falar, timer, tom preservado × tradicional), o ganho do ReplayGain e a
/// mixagem 5.1 do decodificador — com o "antes" (v1.8) ao lado quando há o que
/// comparar. Roteiro: `docs/v2/roteiro-audicao.md`.
///
/// `cargo test --release live_v20_listening_samples -- --ignored --nocapture`
/// (pasta: `YTMUSIC_LISTEN_DIR`, padrão `target\v20-audicao`). Com
/// `YTMUSIC_LISTEN_INPUT=<arquivo de áudio>` também gera o WSOLA × tradicional com
/// uma música sua (decodificada pelo app).
#[cfg(test)]
mod listening {
    use super::super::engine::{Chunk, Shared};
    use super::Consumer;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::Ordering::*;
    use std::sync::Arc;

    const RATE: u32 = 48_000;

    fn write_wav(path: &Path, frames: &[[f32; 2]]) {
        let mut b = Vec::with_capacity(44 + frames.len() * 4);
        let data_len = (frames.len() * 4) as u32;
        b.extend_from_slice(b"RIFF");
        b.extend_from_slice(&(36 + data_len).to_le_bytes());
        b.extend_from_slice(b"WAVEfmt ");
        b.extend_from_slice(&16u32.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&2u16.to_le_bytes());
        b.extend_from_slice(&RATE.to_le_bytes());
        b.extend_from_slice(&(RATE * 4).to_le_bytes());
        b.extend_from_slice(&4u16.to_le_bytes());
        b.extend_from_slice(&16u16.to_le_bytes());
        b.extend_from_slice(b"data");
        b.extend_from_slice(&data_len.to_le_bytes());
        for f in frames {
            for s in f {
                b.extend_from_slice(&((s.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes());
            }
        }
        std::fs::write(path, b).unwrap();
    }

    /// "Música" sintética: acorde com graves, caixa/bumbo a cada 500 ms e uma linha
    /// de voz (f0 com vibrato) — ataques e sustentação, onde estalos e ecos aparecem.
    fn music(secs: f32, key: f32) -> Vec<[f32; 2]> {
        let mut seed = 0x1234_5678u32;
        (0..(RATE as f32 * secs) as usize)
            .map(|i| {
                let t = i as f32 / RATE as f32;
                let tau = std::f32::consts::TAU;
                let chord: f32 = [1.0, 1.26, 1.5].iter().map(|r| (tau * 220.0 * key * r * t).sin()).sum::<f32>() * 0.08;
                let bass = (tau * 55.0 * key * t).sin() * 0.18;
                let beat = t % 0.5;
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                let noise = seed as f32 / u32::MAX as f32 * 2.0 - 1.0;
                let kick = (tau * 60.0 * beat).sin() * (-beat / 0.07).exp() * 0.35;
                let snare = if (t % 1.0) >= 0.5 { noise * (-beat / 0.04).exp() * 0.15 } else { 0.0 };
                let f0 = 160.0 * key * (1.0 + 0.01 * (tau * 5.0 * t).sin());
                let syll = (0.5 + 0.5 * (tau * 3.0 * t).sin()).powf(1.5);
                let voice: f32 = (1..=8).map(|h| (tau * f0 * h as f32 * t).sin() / h as f32).sum::<f32>() * syll * 0.12;
                let l = chord + bass + kick + snare * 0.8 + voice;
                let r = chord + bass + kick + snare + voice * 0.9;
                [l, r]
            })
            .collect()
    }

    fn consumer(shared: &Arc<Shared>) -> (Consumer, crossbeam_channel::Sender<Chunk>) {
        let (tx, rx) = crossbeam_channel::bounded(16);
        let (ev, _evr) = tokio::sync::mpsc::unbounded_channel();
        std::mem::forget(_evr);
        (Consumer::new(rx, shared.clone(), ev, RATE), tx)
    }

    fn shared() -> Arc<Shared> {
        let s = Arc::new(Shared::for_tests());
        s.volume_bits.store(0.9f32.to_bits(), Relaxed);
        s.set_state(super::PlaybackState::Playing);
        s
    }

    fn chunk(gen: u64, track: u64, frames: &[[f32; 2]], gain: f32) -> Chunk {
        Chunk { gen, track, rate: RATE, channels: 2, start_frame: 0, dur_ms: 0, end: false, gain, mixed: false, data: frames.iter().flat_map(|f| *f).collect() }
    }

    fn run(c: &mut Consumer, secs: f32) -> Vec<[f32; 2]> {
        (0..(RATE as f32 * secs) as usize).map(|_| c.next_frame()).collect()
    }

    fn dir() -> PathBuf {
        let d = std::env::var_os("YTMUSIC_LISTEN_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target").join("v20-audicao"));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    #[ignore]
    fn live_v20_listening_samples() {
        let out = dir();
        let a = music(6.0, 1.0);
        let b = music(6.0, 1.335); // outra "música" (tom diferente) para o corte
        // 1–3) Seek, troca manual e Stop: antes (corte seco) × 2.0 (fade curto).
        let cut = (RATE * 2) as usize;
        let mut before: Vec<[f32; 2]> = a[..cut].iter().map(|f| [f[0] * 0.9, f[1] * 0.9]).collect();
        before.extend(b[cut..].iter().map(|f| [f[0] * 0.9, f[1] * 0.9]));
        write_wav(&out.join("01-seek-antes-corte-seco.wav"), &before);
        for (name, track) in [("01-seek-2.0-fade.wav", 1u64), ("02-troca-manual-2.0-fade.wav", 2)] {
            let s = shared();
            let (mut c, tx) = consumer(&s);
            tx.send(chunk(0, 1, &a, 1.0)).unwrap();
            let mut o = run(&mut c, 2.0);
            let gen = s.gen.fetch_add(1, AcqRel) + 1;
            tx.send(chunk(gen, track, &b[cut..], 1.0)).unwrap();
            o.extend(run(&mut c, 3.0));
            write_wav(&out.join(name), &o);
        }
        let mut stop_before: Vec<[f32; 2]> = a[..cut].iter().map(|f| [f[0] * 0.9, f[1] * 0.9]).collect();
        stop_before.extend(std::iter::repeat_n([0.0; 2], RATE as usize));
        write_wav(&out.join("03-stop-antes-corte-seco.wav"), &stop_before);
        {
            let s = shared();
            let (mut c, tx) = consumer(&s);
            tx.send(chunk(0, 1, &a, 1.0)).unwrap();
            let mut o = run(&mut c, 2.0);
            s.gen.fetch_add(1, AcqRel);
            o.extend(run(&mut c, 1.0));
            write_wav(&out.join("03-stop-2.0-fade.wav"), &o);
        }
        // 4) Modo Falar: 2 s normal, 3 s abaixado (20%), volta.
        {
            let s = shared();
            let (mut c, tx) = consumer(&s);
            tx.send(chunk(0, 1, &music(8.0, 1.0), 1.0)).unwrap();
            let mut o = run(&mut c, 2.0);
            s.duck_bits.store(0.2f32.to_bits(), Relaxed);
            o.extend(run(&mut c, 3.0));
            s.duck_bits.store(1.0f32.to_bits(), Relaxed);
            o.extend(run(&mut c, 2.5));
            write_wav(&out.join("04-modo-falar-20pct.wav"), &o);
        }
        // 5) Fade do timer de desligamento (8 s até o silêncio).
        {
            let s = shared();
            let (mut c, tx) = consumer(&s);
            tx.send(chunk(0, 1, &music(12.0, 1.0), 1.0)).unwrap();
            let mut o = run(&mut c, 1.5);
            s.fade_secs_bits.store(8.0f32.to_bits(), Relaxed);
            s.fade_bits.store(0.0f32.to_bits(), Relaxed);
            o.extend(run(&mut c, 9.0));
            write_wav(&out.join("05-timer-fade-8s.wav"), &o);
        }
        // 6) Velocidade: tom preservado (padrão da 2.0) × tradicional (o tom sobe).
        let src = music(8.0, 1.0);
        for speed in [0.5f32, 0.75, 1.25, 1.5, 2.0] {
            for (preserve, tag) in [(true, "tom-preservado"), (false, "tradicional")] {
                let s = shared();
                s.speed_bits.store(speed.to_bits(), Relaxed);
                s.preserve_pitch.store(preserve, Relaxed);
                let (mut c, tx) = consumer(&s);
                tx.send(chunk(0, 1, &src, 1.0)).unwrap();
                let o = run(&mut c, (6.0 / speed).min(8.0));
                write_wav(&out.join(format!("06-velocidade-{speed:.2}x-{tag}.wav").replace('.', ",").replace(",wav", ".wav")), &o);
            }
        }
        // 7) ReplayGain: arquivo "alto" (~−8 LUFS) sem e com a tag (RG −10 dB).
        {
            use crate::audio::replaygain::{gain_for, FileLoudness, Scheme};
            let loud: Vec<[f32; 2]> = music(6.0, 1.0).iter().map(|f| [f[0] * 1.6, f[1] * 1.6]).collect();
            let g = gain_for(Some(FileLoudness { lufs: -8.0, peak: Some(0.98), scheme: Scheme::ReplayGainTrack }), true);
            for (name, gain) in [("07-replaygain-sem-tag.wav", 1.0f32), ("07-replaygain-com-tag.wav", g)] {
                let s = shared();
                let (mut c, tx) = consumer(&s);
                tx.send(chunk(0, 1, &loud, gain)).unwrap();
                write_wav(&out.join(name), &run(&mut c, 5.0));
            }
            println!("ReplayGain: −8 LUFS → ganho {:.2} ({:+.1} dB)", g, 20.0 * g.log10());
        }
        // 8) 5.1: voz no centro, música na frente, ambiente atrás; antes só FL/FR.
        {
            use symphonia::core::audio::{Channels, Position as P};
            let layout = Channels::Positioned(P::FRONT_LEFT | P::FRONT_RIGHT | P::FRONT_CENTER | P::LFE1 | P::REAR_LEFT | P::REAR_RIGHT);
            let m = crate::audio::decoder::downmix_matrix(&layout);
            let mus = music(6.0, 1.0);
            let voice = music(6.0, 1.5);
            let six: Vec<[f32; 6]> = mus
                .iter()
                .zip(&voice)
                .enumerate()
                .map(|(i, (f, v))| {
                    let amb = ((i as f32 * 0.37).sin() * 0.05, (i as f32 * 0.41).cos() * 0.05);
                    [f[0] * 0.5, f[1] * 0.5, (v[0] + v[1]) * 0.6, f[0] * 0.3, amb.0, amb.1]
                })
                .collect();
            let front: Vec<[f32; 2]> = six.iter().map(|c| [c[0], c[1]]).collect();
            write_wav(&out.join("08-5.1-antes-so-frente.wav"), &front);
            let mixed: Vec<[f32; 2]> =
                six.iter().map(|c| c.iter().zip(&m).fold([0.0f32; 2], |acc, (s, (l, r))| [acc[0] + s * l, acc[1] + s * r])).collect();
            write_wav(&out.join("08-5.1-2.0-mixado.wav"), &mixed);
        }
        // 9) Opcional: uma música sua (decodificada pelo app) em 1,5× e 0,75×.
        if let Some(input) = std::env::var_os("YTMUSIC_LISTEN_INPUT").map(PathBuf::from) {
            let sf = crate::audio::stream::StreamFile::local(input.clone()).expect("arquivo de entrada");
            let shared0 = shared();
            let mut at = crate::audio::decoder::tests::open_for_listening(sf, &shared0);
            let mut pcm: Vec<[f32; 2]> = Vec::new();
            let mut rate = RATE;
            while let Some(c) = crate::audio::decoder::tests::next_for_listening(&mut at) {
                rate = c.rate;
                let ch = c.channels as usize;
                pcm.extend(c.data.chunks(ch).map(|f| [f[0], *f.get(1).unwrap_or(&f[0])]));
                if pcm.len() > rate as usize * 40 {
                    break;
                }
            }
            for speed in [0.75f32, 1.5] {
                for (preserve, tag) in [(true, "tom-preservado"), (false, "tradicional")] {
                    let s = shared();
                    s.speed_bits.store(speed.to_bits(), Relaxed);
                    s.preserve_pitch.store(preserve, Relaxed);
                    let (mut c, tx) = consumer(&s);
                    let mut ch = chunk(0, 1, &pcm, 1.0);
                    ch.rate = rate;
                    tx.send(ch).unwrap();
                    let o = run(&mut c, 30.0 / speed);
                    write_wav(&out.join(format!("09-sua-musica-{}x-{tag}.wav", if speed > 1.0 { "1,5" } else { "0,75" })), &o);
                }
            }
        }
        println!("amostras em {}", out.display());
    }
}
