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
    let mut last_error_track = u64::MAX;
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
                tracing::info!("saída de áudio: trocando de dispositivo");
            }
        }
        if stream.is_some() && watchdog.stalled(shared.out_beat.load(Acquire), Instant::now()) {
            // O callback parou: dispositivo removido/invalidado.
            stream = None;
            handle_stall(&shared, &events, |name| find_device(name).is_some());
        }
        if shared.wants_output() {
            idle_since = None;
            if stream.is_none() {
                match open_stream(&shared, &chunk_rx, &events) {
                    Ok(Some(s)) => {
                        tracing::debug!("saída de áudio aberta");
                        watchdog = Watchdog::new(shared.out_beat.load(Acquire), Instant::now());
                        stream = Some(s);
                    }
                    Ok(None) => pause_for_lost_device(&shared, &events),
                    Err(e) => {
                        let track = shared.track.load(Acquire);
                        if track != last_error_track {
                            last_error_track = track;
                            let _ = events.send(AudioEvent::Error(track, format!("dispositivo de áudio: {e:#}")));
                        }
                    }
                }
            }
        } else if stream.is_some() {
            let since = *idle_since.get_or_insert_with(Instant::now);
            if since.elapsed() >= IDLE_RELEASE {
                tracing::debug!("saída de áudio liberada (ocioso)");
                stream = None;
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
    Ok(Some((stream, handle)))
}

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
    /// Normalização da faixa que está saindo agora (vem em cada bloco).
    track_gain: f32,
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
}

impl Consumer {
    fn new(rx: Receiver<Chunk>, shared: Arc<Shared>, events: UnboundedSender<AudioEvent>, out_rate: u32) -> Self {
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
            gain_step: 1.0 / (out_rate as f32 * 0.012), // fade de ~12 ms
            track_gain: 1.0,
            pending_right: None,
            eq: Equalizer::default(),
            eq_gen: u64::MAX,
            eq_check: 0,
            speed: 1.0,
            viz_on: false,
            viz_idx: 0,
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
        let gen = self.shared.eq_gen.load(Acquire);
        if gen == self.eq_gen {
            return;
        }
        if let Ok(s) = self.shared.eq.try_lock() {
            self.eq.configure(*s, self.out_rate);
            self.eq_gen = gen;
        }
    }

    fn pull_input(&mut self) -> Option<[f32; 2]> {
        loop {
            if let Some(c) = &self.chunk {
                if c.gen != self.shared.gen.load(Acquire) {
                    self.chunk = None;
                    continue;
                }
                let ch = c.channels.max(1) as usize;
                if self.idx + ch <= c.data.len() {
                    let l = c.data[self.idx];
                    let r = if ch > 1 { c.data[self.idx + 1] } else { l };
                    self.idx += ch;
                    self.frames_in_chunk += 1;
                    self.frames_since_pos += 1;
                    if self.frames_since_pos >= 1024 {
                        self.frames_since_pos = 0;
                        self.shared.pos_frames.store(c.start_frame + self.frames_in_chunk, Release);
                    }
                    return Some([l, r]);
                }
                self.chunk = None;
            }

            match self.rx.try_recv() {
                Ok(c) => {
                    if c.gen != self.shared.gen.load(Acquire) {
                        continue;
                    }
                    if c.end {
                        if self.shared.state() != PlaybackState::Paused {
                            self.shared.set_state(PlaybackState::Stopped);
                        }
                        let _ = self.events.send(AudioEvent::Finished(c.track));
                        continue;
                    }
                    if c.track != self.cur_track {
                        self.cur_track = c.track;
                        self.shared.track.store(c.track, Release);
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
        // Velocidade ≠ 1: consome a entrada mais rápido/devagar (o tom acompanha).
        let step = self.in_rate as f64 / self.out_rate as f64 * self.speed;
        while self.resampler.needs_input() {
            let f = self.pull_input()?; // underrun: estado preservado
            self.resampler.push(f);
        }
        Some(self.resampler.output(step))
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
        // A rampa de ganho também suaviza a troca de normalização entre faixas.
        let target = if paused { 0.0 } else { self.shared.volume() * self.track_gain };
        if self.gain < target {
            self.gain = (self.gain + self.gain_step).min(target);
        } else if self.gain > target {
            self.gain = (self.gain - self.gain_step).max(target);
        }
        if paused && self.gain <= 0.0 {
            return [0.0, 0.0]; // pausado: não consome o buffer
        }
        self.refresh_eq();
        match self.resampled_frame() {
            Some(f) => {
                let [l, r] = self.eq.process(f);
                if self.viz_on {
                    self.shared.viz.write(self.viz_idx, (l + r) * 0.5 * self.track_gain);
                    self.viz_idx = self.viz_idx.wrapping_add(1);
                }
                [soft_limit(l * self.gain), soft_limit(r * self.gain)]
            }
            None => [0.0, 0.0],
        }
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
        tx.send(Chunk { gen: 0, track: 1, rate: 44_100, channels: 2, start_frame: 0, dur_ms: 0, end: false, gain: 1.585, data }).unwrap();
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
            shared.viz_on.store(viz, Relaxed);
            shared.set_state(super::PlaybackState::Playing);
            let (tx, rx) = crossbeam_channel::bounded(4);
            let (ev, _evr) = tokio::sync::mpsc::unbounded_channel();
            let mut c = Consumer::new(rx, shared.clone(), ev, 48_000);
            let data: Vec<f32> = (0..96_000).map(|i| ((i / 2) as f32 * 0.05).sin() * 0.5).collect();
            tx.send(Chunk { gen: 0, track: 1, rate: 48_000, channels: 2, start_frame: 0, dur_ms: 0, end: false, gain: 1.0, data }).unwrap();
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
