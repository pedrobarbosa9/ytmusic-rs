use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, AtomicU8, Ordering::*};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crossbeam_channel::{bounded, unbounded, Sender};
use tokio::sync::mpsc::UnboundedSender;

use super::decoder::{self, DecoderCmd};
use super::output;

/// Eventos emitidos pelo motor para o controlador de fila.
#[derive(Debug, Clone)]
pub enum AudioEvent {
    /// A faixa começou a soar (inclusive em transição gapless).
    Started(u64),
    /// A faixa terminou e não havia próxima pré-carregada.
    Finished(u64),
    Error(u64, String),
    /// v1.5: a saída escolhida sumiu e o player foi pausado ("pausar se o
    /// dispositivo de saída desconectar"). Leva o nome do dispositivo.
    DeviceLost(String),
    /// v2.1.1: nenhuma saída de áudio abriu (Bluetooth reconectando, monitor HDMI
    /// dormindo, volta da suspensão). **Não é erro da faixa**: a saída segue tentando
    /// sozinha e o áudio continua de onde estava. `true` = desistiu por ora e pausou.
    OutputUnavailable(String, bool),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum PlaybackState {
    Stopped = 0,
    Loading = 1,
    Playing = 2,
    Paused = 3,
    Buffering = 4,
}

impl PlaybackState {
    fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Loading,
            2 => Self::Playing,
            3 => Self::Paused,
            4 => Self::Buffering,
            _ => Self::Stopped,
        }
    }
}

/// Origem do áudio: stream remoto (download progressivo) ou arquivo offline.
#[derive(Debug, Clone)]
pub enum MediaSource {
    /// v2.1.1: URL e, se houver, como conseguir outra do mesmo arquivo quando ela é
    /// recusada.
    Url(String, Option<super::stream::Renew>),
    File(PathBuf),
}

/// Bloco de PCM intercalado produzido pelo decodificador.
pub(crate) struct Chunk {
    pub gen: u64,
    pub track: u64,
    pub rate: u32,
    pub channels: u16,
    /// Posição (em frames) do primeiro frame deste bloco dentro da faixa.
    pub start_frame: u64,
    pub dur_ms: u64,
    pub end: bool,
    /// Ganho de normalização da faixa (linear; 1.0 = sem ajuste).
    pub gain: f32,
    /// v2.1.2: já leva a faixa que sai do crossfade, compensada para `gain`: ele vale desde
    /// a 1ª amostra, sem a rampa da troca gapless.
    pub mixed: bool,
    pub data: Vec<f32>,
}

impl Chunk {
    /// Duração do PCM do bloco (ms); 0 no bloco de fim.
    pub fn duration_ms(&self) -> u64 {
        let frames = (self.data.len() / self.channels.max(1) as usize) as u64;
        frames * 1000 / self.rate.max(1) as u64
    }
}

/// Estado compartilhado (lock-free) entre UI, decodificador e callback de áudio.
pub(crate) struct Shared {
    /// Incrementado a cada load/seek/stop: blocos antigos são descartados.
    pub gen: AtomicU64,
    /// Incrementado a cada load/stop: leituras de rede pendentes são canceladas.
    pub epoch: AtomicU64,
    pub paused: AtomicBool,
    pub volume_bits: AtomicU32,
    pub state: AtomicU8,
    pub track: AtomicU64,
    pub pos_frames: AtomicU64,
    pub rate: AtomicU32,
    pub duration_ms: AtomicU64,
    /// Dispositivo de saída pedido (vazio = padrão do sistema) e geração: a
    /// saída reabre o stream quando a geração muda.
    pub device: Mutex<String>,
    pub device_gen: AtomicU64,
    /// Equalizador (lido pelo callback só quando `eq_gen` muda, com `try_lock`).
    pub eq: Mutex<super::eq::EqSettings>,
    pub eq_gen: AtomicU64,
    /// Espera por reconexão do streaming (s) para os próximos downloads.
    pub reconnect_secs: AtomicU32,
    /// Batidas do callback de saída (a cada 256 frames): paradas = stream morto.
    pub out_beat: AtomicU64,
    /// Escolhido desconectado: pausa em vez de tocar no padrão do sistema.
    pub pause_on_loss: AtomicBool,
    /// v1.6: velocidade (bits de um `f32`, 0,5–2,0): multiplica o passo do reamostrador.
    pub speed_bits: AtomicU32,
    /// v1.6: o visualizador está visível (o callback só escreve no anel com isto ligado).
    pub viz_on: AtomicBool,
    /// v2.0: velocidade ≠ 1× preserva o tom (WSOLA, `stretch.rs`) em vez de mudar o passo.
    pub preserve_pitch: AtomicBool,
    /// v1.6: últimas amostras mono pós-EQ (lidas pela UI).
    pub viz: super::visualizer::Ring,
    /// v2.0: balanço L/R (bits de um `f32`, −1 = só a esquerda, 1 = só a direita)
    /// e saída mono; lidos pelo callback a cada ~10 ms e aplicados com rampa.
    pub balance_bits: AtomicU32,
    pub mono: AtomicBool,
    /// v2.0: "Modo Falar" — fator alvo do volume (bits de um `f32`; 1 = desligado).
    /// Não mexe no volume escolhido: é um ganho à parte, com rampa de ~250 ms.
    pub duck_bits: AtomicU32,
    /// v2.0: fade do timer de desligamento — fator alvo (bits de um `f32`) e a
    /// duração da rampa até ele (s, bits de um `f32`).
    pub fade_bits: AtomicU32,
    pub fade_secs_bits: AtomicU32,
    /// Nível atual do fade (bits de um `f32`), publicado pelo callback a cada ~10 ms.
    pub fade_level_bits: AtomicU32,
    /// v2.0: taxa do dispositivo aberto (0 = fechado) e o nome dele (inspetor de áudio).
    pub out_rate: AtomicU32,
    pub out_device: Mutex<String>,
    /// v2.0: duração (ms) do PCM na fila entre o decodificador e a saída.
    pub queued_ms: AtomicI64,
    /// v2.0: o que o decodificador abriu (codec, taxa, canais) por faixa; no
    /// máximo [`SOURCES_KEPT`] (atual, pré-carga, faixa que sai do crossfade).
    pub sources: Mutex<VecDeque<(u64, SourceInfo)>>,
}

/// Fontes abertas lembradas para o inspetor de áudio.
pub(crate) const SOURCES_KEPT: usize = 4;

/// v2.0: dados técnicos reais de uma faixa aberta pelo decodificador (inspetor de
/// áudio). Nada de URL nem caminho: só o que o symphonia leu do cabeçalho.
#[derive(Debug, Clone, Default)]
pub struct SourceInfo {
    /// Nome curto do codec no symphonia (`aac`, `opus`, `flac`, `mp3`…).
    pub codec: String,
    pub rate: u32,
    /// Canais do arquivo (a saída é sempre estéreo; > 2 canais = mixagem para estéreo).
    pub channels: u16,
    pub bits_per_sample: Option<u32>,
    /// Download do stream (bytes gravados, total); `None` para arquivos do disco.
    pub download: Option<std::sync::Weak<super::stream::StreamFile>>,
}

impl SourceInfo {
    /// (gravados, total, terminou) do download em andamento, se for stream.
    pub fn download_progress(&self) -> Option<(u64, Option<u64>, bool)> {
        self.download.as_ref()?.upgrade().map(|s| s.progress())
    }
}

impl Shared {
    pub(crate) fn new() -> Self {
        Shared {
            gen: AtomicU64::new(0),
            epoch: AtomicU64::new(0),
            paused: AtomicBool::new(false),
            volume_bits: AtomicU32::new(perceptual_gain(0.8).to_bits()),
            state: AtomicU8::new(PlaybackState::Stopped as u8),
            track: AtomicU64::new(0),
            pos_frames: AtomicU64::new(0),
            rate: AtomicU32::new(44_100),
            duration_ms: AtomicU64::new(0),
            device: Mutex::new(String::new()),
            device_gen: AtomicU64::new(0),
            eq: Mutex::new(Default::default()),
            eq_gen: AtomicU64::new(0),
            reconnect_secs: AtomicU32::new(crate::models::DEFAULT_RECONNECT_SECS as u32),
            out_beat: AtomicU64::new(0),
            pause_on_loss: AtomicBool::new(false),
            speed_bits: AtomicU32::new(1.0f32.to_bits()),
            viz_on: AtomicBool::new(false),
            preserve_pitch: AtomicBool::new(true),
            viz: super::visualizer::Ring::new(),
            balance_bits: AtomicU32::new(0.0f32.to_bits()),
            mono: AtomicBool::new(false),
            duck_bits: AtomicU32::new(1.0f32.to_bits()),
            fade_bits: AtomicU32::new(1.0f32.to_bits()),
            fade_secs_bits: AtomicU32::new(0.5f32.to_bits()),
            fade_level_bits: AtomicU32::new(1.0f32.to_bits()),
            out_rate: AtomicU32::new(0),
            out_device: Mutex::new(String::new()),
            queued_ms: AtomicI64::new(0),
            sources: Mutex::new(VecDeque::new()),
        }
    }

    /// Guarda o que o decodificador abriu para `id` (substitui a anterior do mesmo id).
    pub(crate) fn remember_source(&self, id: u64, info: SourceInfo) {
        let mut s = self.sources.lock().unwrap_or_else(|p| p.into_inner());
        s.retain(|(i, _)| *i != id);
        if s.len() >= SOURCES_KEPT {
            s.pop_front();
        }
        s.push_back((id, info));
    }

    pub fn duck(&self) -> f32 {
        f32::from_bits(self.duck_bits.load(Relaxed))
    }
    pub fn fade(&self) -> f32 {
        f32::from_bits(self.fade_bits.load(Relaxed))
    }

    #[cfg(test)]
    pub(crate) fn for_tests() -> Self {
        Self::new()
    }

    pub fn state(&self) -> PlaybackState {
        PlaybackState::from_u8(self.state.load(Acquire))
    }
    pub fn set_state(&self, s: PlaybackState) {
        self.state.store(s as u8, Release);
    }
    pub fn volume(&self) -> f32 {
        f32::from_bits(self.volume_bits.load(Relaxed))
    }
    pub fn speed(&self) -> f32 {
        f32::from_bits(self.speed_bits.load(Relaxed))
    }
    /// A saída de áudio precisa estar aberta?
    pub fn wants_output(&self) -> bool {
        matches!(self.state(), PlaybackState::Loading | PlaybackState::Playing | PlaybackState::Buffering)
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Status {
    pub state: PlaybackState,
    /// Id da faixa que o motor está tocando (slot do controlador).
    pub track: u64,
    pub position: Duration,
    pub duration: Option<Duration>,
}

pub struct AudioEngine {
    shared: Arc<Shared>,
    cmd_tx: Sender<DecoderCmd>,
    wake_tx: Sender<()>,
}

/// ~3 s de áudio com blocos de 4096 frames.
const CHUNK_QUEUE: usize = 32;

impl AudioEngine {
    pub fn new(
        rt: tokio::runtime::Handle,
        http: reqwest::Client,
        events: UnboundedSender<AudioEvent>,
        tmp_dir: PathBuf,
    ) -> Self {
        let shared = Arc::new(Shared::new());
        let (chunk_tx, chunk_rx) = bounded(CHUNK_QUEUE);
        let (cmd_tx, cmd_rx) = unbounded();
        let (wake_tx, wake_rx) = unbounded();

        decoder::spawn(decoder::DecoderCtx {
            cmd_rx,
            chunk_tx,
            shared: shared.clone(),
            events: events.clone(),
            rt,
            http,
            tmp_dir,
        });
        output::spawn(shared.clone(), chunk_rx, events, wake_rx);

        Self { shared, cmd_tx, wake_tx }
    }

    fn bump_gen(&self) -> u64 {
        self.shared.gen.fetch_add(1, AcqRel) + 1
    }

    fn wake_output(&self) {
        let _ = self.wake_tx.send(());
    }

    /// Começa a tocar imediatamente (descarta a faixa atual e a pré-carga).
    /// `gain`: normalização da faixa (linear).
    pub fn load(&self, id: u64, src: MediaSource, duration_hint: Option<Duration>, gain: f32) {
        let gen = self.bump_gen();
        let epoch = self.shared.epoch.fetch_add(1, AcqRel) + 1;
        self.shared.paused.store(false, Release);
        self.shared.pos_frames.store(0, Release);
        self.shared.duration_ms.store(duration_hint.map_or(0, |d| d.as_millis() as u64), Release);
        self.shared.track.store(id, Release);
        self.shared.set_state(PlaybackState::Loading);
        let _ = self.cmd_tx.send(DecoderCmd::Load { id, src, gen, epoch, duration_hint, gain });
        self.wake_output();
    }

    /// Pré-carrega a próxima faixa para transição sem lacuna. `crossfade` > 0:
    /// a próxima entra misturada nos últimos segundos da atual (aleatório/rádio).
    pub fn preload(&self, id: u64, src: MediaSource, duration_hint: Option<Duration>, gain: f32, crossfade: Duration) {
        let epoch = self.shared.epoch.load(Acquire);
        let _ = self.cmd_tx.send(DecoderCmd::Preload { id, src, epoch, duration_hint, gain, crossfade });
    }

    /// Troca o dispositivo de saída em tempo real (vazio = padrão do sistema).
    pub fn set_device(&self, name: &str) {
        {
            let mut d = self.shared.device.lock().unwrap_or_else(|p| p.into_inner());
            if *d == name {
                return;
            }
            *d = name.to_owned();
        }
        self.shared.device_gen.fetch_add(1, AcqRel);
        self.wake_output();
    }

    /// Saída escolhida desconectada: `true` pausa (e avisa), `false` toca no padrão.
    pub fn set_pause_on_device_loss(&self, on: bool) {
        self.shared.pause_on_loss.store(on, Release);
    }

    /// Quanto o streaming espera a rede voltar antes de falhar (vale para as
    /// próximas faixas abertas).
    pub fn set_reconnect(&self, secs: u8) {
        self.shared.reconnect_secs.store(secs.min(crate::models::MAX_RECONNECT_SECS) as u32, Release);
    }

    /// Equalizador aplicado na saída (próximo bloco de áudio).
    pub fn set_eq(&self, eq: super::eq::EqSettings) {
        *self.shared.eq.lock().unwrap_or_else(|p| p.into_inner()) = eq.clamped();
        self.shared.eq_gen.fetch_add(1, AcqRel);
    }

    /// Pula imediatamente para a faixa pré-carregada (download já em andamento).
    /// `duration_hint` = duração conhecida dela (2.0.0: como no [`Self::load`]; antes a
    /// da faixa anterior ficava até o decodificador abrir a nova).
    pub fn play_preloaded(&self, id: u64, duration_hint: Option<Duration>) {
        let gen = self.bump_gen();
        self.shared.paused.store(false, Release);
        self.shared.pos_frames.store(0, Release);
        self.shared.duration_ms.store(duration_hint.map_or(0, |d| d.as_millis() as u64), Release);
        self.shared.track.store(id, Release);
        self.shared.set_state(PlaybackState::Loading);
        let _ = self.cmd_tx.send(DecoderCmd::PlayPreloaded { gen, id });
        self.wake_output();
    }

    pub fn clear_preload(&self) {
        let _ = self.cmd_tx.send(DecoderCmd::ClearPreload);
    }

    pub fn stop(&self) {
        self.bump_gen();
        self.shared.epoch.fetch_add(1, AcqRel);
        self.shared.set_state(PlaybackState::Stopped);
        self.shared.pos_frames.store(0, Release);
        let _ = self.cmd_tx.send(DecoderCmd::Stop);
    }

    pub fn pause(&self) {
        if matches!(self.shared.state(), PlaybackState::Playing | PlaybackState::Buffering | PlaybackState::Loading) {
            self.shared.paused.store(true, Release);
            self.shared.set_state(PlaybackState::Paused);
        }
    }

    pub fn resume(&self) {
        if self.shared.state() == PlaybackState::Paused {
            self.shared.paused.store(false, Release);
            self.shared.set_state(PlaybackState::Buffering);
            self.wake_output();
        }
    }

    pub fn seek(&self, pos: Duration) {
        if self.shared.state() == PlaybackState::Stopped {
            return;
        }
        let gen = self.bump_gen();
        let rate = self.shared.rate.load(Acquire).max(1) as f64;
        self.shared.pos_frames.store((pos.as_secs_f64() * rate) as u64, Release);
        let _ = self.cmd_tx.send(DecoderCmd::Seek { gen, pos });
        self.wake_output();
    }

    /// `v` em 0..=1 (posição do slider); convertido para ganho logarítmico.
    pub fn set_volume(&self, v: f32) {
        self.shared.volume_bits.store(perceptual_gain(v).to_bits(), Relaxed);
    }

    /// v1.6: velocidade de reprodução (0,5–2,0; o tom acompanha). Vale na hora,
    /// para a faixa atual e as próximas, até mudar de novo (não é salva).
    pub fn set_speed(&self, v: f32) {
        self.shared.speed_bits.store(crate::models::clamp_speed(v).to_bits(), Relaxed);
    }

    pub fn speed(&self) -> f32 {
        self.shared.speed()
    }

    /// v2.0: velocidade com o tom preservado (WSOLA) em vez de "fita acelerada".
    pub fn set_preserve_pitch(&self, on: bool) {
        self.shared.preserve_pitch.store(on, Relaxed);
    }

    pub fn preserve_pitch(&self) -> bool {
        self.shared.preserve_pitch.load(Relaxed)
    }

    /// v1.6: liga/desliga a escrita do PCM pós-EQ no anel do visualizador.
    pub fn set_visualizer(&self, on: bool) {
        self.shared.viz_on.store(on, Relaxed);
    }

    /// Anel do visualizador (a UI lê as últimas amostras).
    pub fn visualizer(&self) -> &super::visualizer::Ring {
        &self.shared.viz
    }

    /// v2.0: balanço (−1 = só esquerda … 1 = só direita) e saída mono. Aplicados no
    /// callback com rampa curta (sem estalo ao arrastar o controle).
    pub fn set_channels(&self, balance: f32, mono: bool) {
        let b = if balance.is_finite() { balance.clamp(-1.0, 1.0) } else { 0.0 };
        self.shared.balance_bits.store(b.to_bits(), Relaxed);
        self.shared.mono.store(mono, Relaxed);
    }

    /// v2.0: (balanço, mono) em vigor no motor.
    pub fn channels(&self) -> (f32, bool) {
        (f32::from_bits(self.shared.balance_bits.load(Relaxed)), self.shared.mono.load(Relaxed))
    }

    /// v2.0: "Modo Falar". `Some(fator)` abaixa o volume para `fator` (0,05–0,5)
    /// com rampa de ~250 ms; `None` volta ao volume escolhido. O volume do usuário
    /// não muda: mexer no controle durante o modo ajusta a base, e o modo continua
    /// valendo por cima dela.
    pub fn set_duck(&self, factor: Option<f32>) {
        let f = factor.filter(|f| f.is_finite()).map_or(1.0, |f| f.clamp(crate::models::MIN_DUCK, crate::models::MAX_DUCK));
        self.shared.duck_bits.store(f.to_bits(), Relaxed);
    }

    /// O "Modo Falar" está ligado?
    pub fn ducked(&self) -> bool {
        self.shared.duck() < 1.0
    }

    /// Liga/desliga o "Modo Falar" com `factor` (da preferência); devolve o novo estado.
    /// UI, bandeja, atalho global e paleta passam todos por aqui: o estado é um só.
    pub fn toggle_duck(&self, factor: f32) -> bool {
        let on = !self.ducked();
        self.set_duck(on.then_some(factor));
        on
    }

    /// v2.0: fade do timer de desligamento — leva o ganho até `target` (0–1) em
    /// `secs` segundos. Parado ou pausado, a volta para 1 é imediata (nada soa).
    pub fn fade_to(&self, target: f32, secs: f32) {
        let t = if target.is_finite() { target.clamp(0.0, 1.0) } else { 1.0 };
        let s = if secs.is_finite() { secs.clamp(0.01, 60.0) } else { 0.5 };
        self.shared.fade_secs_bits.store(s.to_bits(), Relaxed);
        self.shared.fade_bits.store(t.to_bits(), Relaxed);
    }

    /// Alvo atual do fade do timer (1 = sem fade).
    #[cfg(test)]
    pub fn fade_target(&self) -> f32 {
        self.shared.fade()
    }

    /// Nível em que o fade do timer está agora (inspetor de áudio; 1 = sem fade).
    pub fn fade_level(&self) -> f32 {
        f32::from_bits(self.shared.fade_level_bits.load(Relaxed))
    }

    /// v2.0 (inspetor de áudio): o que o decodificador abriu para a faixa `id`.
    pub fn source_info(&self, id: u64) -> Option<SourceInfo> {
        let s = self.shared.sources.lock().unwrap_or_else(|p| p.into_inner());
        s.iter().find(|(i, _)| *i == id).map(|(_, info)| info.clone())
    }

    /// v2.0 (inspetor de áudio): (taxa, nome) do dispositivo aberto; taxa 0 = fechado.
    pub fn output_info(&self) -> (u32, String) {
        let name = self.shared.out_device.lock().unwrap_or_else(|p| p.into_inner()).clone();
        (self.shared.out_rate.load(Acquire), name)
    }

    /// v2.0 (inspetor de áudio): PCM decodificado esperando a saída.
    pub fn buffered(&self) -> Duration {
        Duration::from_millis(self.shared.queued_ms.load(Acquire).max(0) as u64)
    }

    pub fn status(&self) -> Status {
        let rate = self.shared.rate.load(Acquire).max(1) as f64;
        let dur = self.shared.duration_ms.load(Acquire);
        Status {
            state: self.shared.state(),
            track: self.shared.track.load(Acquire),
            position: Duration::from_secs_f64(self.shared.pos_frames.load(Acquire) as f64 / rate),
            duration: (dur > 0).then(|| Duration::from_millis(dur)),
        }
    }
}

impl Drop for AudioEngine {
    fn drop(&mut self) {
        let _ = self.cmd_tx.send(DecoderCmd::Shutdown);
    }
}

/// Referência de normalização (mesma do YouTube/Spotify).
pub const REFERENCE_LUFS: f32 = -14.0;
/// Reforço máximo para faixas baixas (acima disso, o limitador suave trabalharia demais).
const MAX_BOOST_DB: f32 = 4.0;
const MAX_CUT_DB: f32 = 15.0;

/// Ganho linear que leva a faixa (`lufs` integrado) à referência.
pub fn normalization_gain(lufs: Option<f32>, enabled: bool) -> f32 {
    match lufs {
        Some(l) if enabled && l.is_finite() => {
            let db = (REFERENCE_LUFS - l).clamp(-MAX_CUT_DB, MAX_BOOST_DB);
            10f32.powf(db / 20.0)
        }
        _ => 1.0,
    }
}

/// Curva de volume logarítmica: 0 = mudo, 1 = 0 dB, faixa útil de 50 dB.
pub fn perceptual_gain(v: f32) -> f32 {
    let v = v.clamp(0.0, 1.0);
    if v <= 0.001 {
        0.0
    } else {
        10f32.powf((v - 1.0) * 50.0 / 20.0)
    }
}

#[cfg(test)]
mod tests {
    use super::{normalization_gain, perceptual_gain};

    #[test]
    fn loudness_normalization() {
        assert_eq!(normalization_gain(Some(-8.0), false), 1.0, "desligada");
        assert_eq!(normalization_gain(None, true), 1.0, "sem metadados");
        // Master alto (-8 LUFS) desce 6 dB; master baixo (-16) sobe 2 dB.
        assert!((normalization_gain(Some(-8.0), true) - 0.501).abs() < 0.01);
        assert!((normalization_gain(Some(-16.0), true) - 1.259).abs() < 0.01);
        assert!((normalization_gain(Some(-40.0), true) - 1.585).abs() < 0.01, "reforço limitado a +4 dB");
    }

    #[test]
    fn volume_curve() {
        assert_eq!(perceptual_gain(0.0), 0.0);
        assert!((perceptual_gain(1.0) - 1.0).abs() < 1e-6);
        // metade do slider = -25 dB (~0.056), bem diferente de linear (0.5)
        assert!((perceptual_gain(0.5) - 0.0562).abs() < 0.001);
    }
}

#[cfg(test)]
mod live_tests {
    use super::*;
    use std::time::Instant;

    fn wait_for(engine: &AudioEngine, what: &str, timeout: Duration, cond: impl Fn(&Status) -> bool) -> Status {
        let t0 = Instant::now();
        loop {
            let s = engine.status();
            if cond(&s) {
                println!("{what}: {:?} pos={:.2}s em {:?}", s.state, s.position.as_secs_f32(), t0.elapsed());
                return s;
            }
            assert!(t0.elapsed() < timeout, "timeout esperando {what}: {s:?}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// v1.2: crossfade real entre duas faixas: a próxima começa (evento `Started`)
    /// com a atual ainda a ~N s do fim, sem erro, e segue sozinha depois.
    /// `cargo test live_engine_crossfade -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_engine_crossfade() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let resolver = crate::audio::resolver::Resolver::new(Arc::new(crate::cache::store::Store::in_memory(1).unwrap()));
        let a = rt.block_on(resolver.resolve("jNQXAC9IVRw", crate::models::AudioQuality::Medium, None)).unwrap(); // 19 s
        let b = rt.block_on(resolver.resolve("dQw4w9WgXcQ", crate::models::AudioQuality::Low, None)).unwrap(); // outra taxa/codec
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let engine = AudioEngine::new(rt.handle().clone(), crate::api::build_http_client().unwrap(), tx, std::env::temp_dir());
        engine.set_volume(0.0);
        engine.load(1, MediaSource::Url(a.url, None), a.duration, 1.0);
        wait_for(&engine, "tocando A", Duration::from_secs(15), |s| s.state == PlaybackState::Playing);
        engine.seek(Duration::from_secs(9));
        wait_for(&engine, "A em 9 s", Duration::from_secs(5), |s| s.position >= Duration::from_secs(9) && s.state == PlaybackState::Playing);
        let dur_a = engine.status().duration.expect("duração de A");
        engine.preload(2, MediaSource::Url(b.url, None), b.duration, 0.8, Duration::from_secs(4));
        let t0 = Instant::now();
        let mut at_start = None;
        let mut last_a = Duration::ZERO;
        while t0.elapsed() < Duration::from_secs(20) && at_start.is_none() {
            let s = engine.status();
            if s.track == 1 {
                last_a = s.position;
            }
            while let Ok(ev) = rx.try_recv() {
                assert!(!matches!(ev, AudioEvent::Error(..) | AudioEvent::Finished(1)), "transição deveria ser crossfade: {ev:?}");
                if matches!(ev, AudioEvent::Started(2)) {
                    at_start = Some(last_a);
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let pos_a = at_start.expect("B começou");
        let left = dur_a.saturating_sub(pos_a);
        println!("B entrou com A em {:.2} s de {:.2} s (faltando {:.2} s)", pos_a.as_secs_f32(), dur_a.as_secs_f32(), left.as_secs_f32());
        assert!(left > Duration::from_millis(2500) && left < Duration::from_millis(5500), "crossfade de ~4 s: faltavam {left:?}");
        let s = wait_for(&engine, "B sozinha", Duration::from_secs(8), |s| s.track == 2 && s.position > Duration::from_secs(5));
        assert_eq!(s.state, PlaybackState::Playing);
        engine.stop();
    }

    /// Toca de verdade no dispositivo padrão (volume baixo). `cargo test -- --ignored live_engine --nocapture`
    #[test]
    #[ignore]
    fn live_engine_play_seek_pause_gapless() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let resolver = crate::audio::resolver::Resolver::new(Arc::new(crate::cache::store::Store::in_memory(1).unwrap()));
        let a = rt.block_on(resolver.resolve("dQw4w9WgXcQ", crate::models::AudioQuality::Medium, None)).unwrap();
        let b = rt.block_on(resolver.resolve("jNQXAC9IVRw", crate::models::AudioQuality::Medium, None)).unwrap(); // 19 s
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let engine = AudioEngine::new(rt.handle().clone(), crate::api::build_http_client().unwrap(), tx, std::env::temp_dir());
        // Volume 0 como os outros testes ao vivo: o usuário usa o PC durante os testes
        // (nenhuma verificação depende do nível).
        engine.set_volume(0.0);

        engine.load(1, MediaSource::Url(a.url, None), a.duration, 1.0);
        wait_for(&engine, "tocando", Duration::from_secs(10), |s| s.state == PlaybackState::Playing && s.position > Duration::from_millis(300));
        std::thread::sleep(Duration::from_secs(1));
        let s = engine.status();
        assert!(s.position > Duration::from_millis(1200), "posição não avança: {s:?}");
        assert_eq!(s.duration.map(|d| d.as_secs()), Some(213));

        engine.seek(Duration::from_secs(200));
        wait_for(&engine, "após seek", Duration::from_secs(3), |s| s.position >= Duration::from_secs(200) && s.state == PlaybackState::Playing);

        engine.pause();
        std::thread::sleep(Duration::from_millis(300));
        let p1 = engine.status().position;
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(engine.status().position, p1, "posição andou pausado");
        engine.resume();
        wait_for(&engine, "retomado", Duration::from_secs(3), |s| s.position > p1 + Duration::from_millis(200));

        // Gapless: pré-carrega a próxima e espera a troca automática no fim (~13 s).
        engine.preload(2, MediaSource::Url(b.url, None), b.duration, 1.0, Duration::ZERO);
        let t0 = Instant::now();
        let mut started_2 = false;
        while t0.elapsed() < Duration::from_secs(25) {
            while let Ok(ev) = rx.try_recv() {
                println!("evento: {ev:?} em {:?}", t0.elapsed());
                if matches!(ev, AudioEvent::Started(2)) {
                    started_2 = true;
                }
                assert!(!matches!(ev, AudioEvent::Error(..)), "erro: {ev:?}");
            }
            if started_2 {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(started_2, "transição gapless não aconteceu");
        let s = wait_for(&engine, "faixa 2", Duration::from_secs(3), |s| s.state == PlaybackState::Playing);
        assert!(s.position < Duration::from_secs(3));
        assert_eq!(s.duration.map(|d| d.as_secs()), Some(19));
        engine.stop();
        std::thread::sleep(Duration::from_millis(200));
    }
}
