//! Thread de decodificação (symphonia). Produz blocos PCM para o canal de saída,
//! trata seek e encadeia a faixa pré-carregada sem lacuna (gapless).
//!
//! Crossfade (opcional, só quando o controlador pede na pré-carga): quando a
//! faixa atual entra nos últimos N segundos, a pré-carregada vira a ativa e a
//! anterior continua sendo decodificada por baixo ([`Fade`]), reamostrada para a
//! taxa da nova (Hermite cúbica desde a v1.5, como a saída) e misturada com
//! curvas de potência constante. Os blocos misturados já pertencem à faixa nova
//! (a UI troca no início da transição). v1.5: até 12 s, limitado à metade da
//! faixa que sai (uma faixa curta não vira só transição).

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::Ordering::*;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use crossbeam_channel::{Receiver, SendTimeoutError, Sender};
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{Decoder, DecoderOptions, CODEC_TYPE_NULL};
use symphonia::core::errors::Error as SymError;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;
use symphonia::core::units::{Time, TimeBase};
use tokio::sync::mpsc::UnboundedSender;

use super::engine::{AudioEvent, Chunk, MediaSource, PlaybackState, Shared};
use super::resample::{Frame, Hermite};
use super::stream::StreamFile;

/// Frames por bloco enviado à saída (~93 ms a 44,1 kHz).
const TARGET_FRAMES: usize = 4096;

pub(crate) enum DecoderCmd {
    Load { id: u64, src: MediaSource, gen: u64, epoch: u64, duration_hint: Option<Duration>, gain: f32 },
    Preload { id: u64, src: MediaSource, epoch: u64, duration_hint: Option<Duration>, gain: f32, crossfade: Duration },
    PlayPreloaded { gen: u64 },
    ClearPreload,
    Seek { gen: u64, pos: Duration },
    Stop,
    Shutdown,
}

pub(crate) struct DecoderCtx {
    pub cmd_rx: Receiver<DecoderCmd>,
    pub chunk_tx: Sender<Chunk>,
    pub shared: Arc<Shared>,
    pub events: UnboundedSender<AudioEvent>,
    pub rt: tokio::runtime::Handle,
    pub http: reqwest::Client,
    pub tmp_dir: PathBuf,
}

struct Pending {
    id: u64,
    stream: Arc<StreamFile>,
    epoch: u64,
    duration_hint: Option<Duration>,
    gain: f32,
    /// Zero = gapless puro.
    crossfade: Duration,
}

/// Abaixo disto o fim já está perto demais: a troca fica gapless.
const MIN_CROSSFADE_MS: u64 = 300;

/// Duração efetiva do crossfade (ms): o pedido, limitado à metade da faixa que
/// sai (v1.5, crossfade de até 12 s numa faixa curta).
pub(crate) fn crossfade_window_ms(requested: Duration, outgoing_ms: u64) -> u64 {
    (requested.as_millis() as u64).min(outgoing_ms / 2)
}

/// Faixa que sai durante o crossfade.
struct Fade {
    track: ActiveTrack,
    /// Frames (na taxa da faixa que entra) já misturados e o total da transição.
    done: u64,
    total: u64,
    /// Frames estéreo da faixa que sai, na taxa dela, ainda não usados.
    buf: VecDeque<Frame>,
    /// Reamostrador da faixa que sai (criado no 1º frame, já na amostra certa).
    rs: Option<Hermite>,
    eof: bool,
}

struct ActiveTrack {
    id: u64,
    stream: Arc<StreamFile>,
    epoch: u64,
    duration_hint: Option<Duration>,
    gain: f32,
    format: Box<dyn FormatReader>,
    decoder: Box<dyn Decoder>,
    track_id: u32,
    time_base: Option<TimeBase>,
    rate: u32,
    channels: u16,
    dur_ms: u64,
    /// Após um seek: descarta pacotes que terminam antes deste timestamp.
    skip_until: Option<u64>,
    sbuf: Option<SampleBuffer<f32>>,
    sbuf_frames: usize,
    sbuf_channels: usize,
    eof: bool,
}

struct DecoderThread {
    ctx: DecoderCtx,
    gen: u64,
    active: Option<ActiveTrack>,
    pending: Option<Pending>,
    fading: Option<Fade>,
}

pub(crate) fn spawn(ctx: DecoderCtx) {
    std::thread::Builder::new()
        .name("ytm-decoder".into())
        .spawn(move || DecoderThread { ctx, gen: 0, active: None, pending: None, fading: None }.run())
        .expect("falha ao criar a thread de decodificação");
}

enum Step {
    Chunk(Chunk),
    Eof,
}

impl DecoderThread {
    fn run(mut self) {
        loop {
            let cmd = if self.active.is_none() {
                match self.ctx.cmd_rx.recv() {
                    Ok(c) => Some(c),
                    Err(_) => return,
                }
            } else {
                self.ctx.cmd_rx.try_recv().ok()
            };
            if let Some(cmd) = cmd {
                if !self.handle(cmd) {
                    return;
                }
                continue;
            }

            let gen = self.gen;
            let Some(at) = self.active.as_mut() else { continue };
            match decode_chunk(at, gen) {
                Ok(Step::Chunk(mut chunk)) => {
                    if self.fading.is_some() {
                        self.mix_fade(&mut chunk);
                    } else {
                        self.maybe_crossfade(&chunk);
                    }
                    if !self.send_chunk(chunk) {
                        return;
                    }
                }
                Ok(Step::Eof) => self.on_eof(),
                Err(e) => {
                    let at = self.active.take().expect("faixa ativa");
                    if self.ctx.shared.epoch.load(Acquire) == at.epoch {
                        tracing::warn!("erro de decodificação: {e:#}");
                        self.ctx.shared.set_state(PlaybackState::Stopped);
                        let _ = self.ctx.events.send(AudioEvent::Error(at.id, format!("{e:#}")));
                    }
                }
            }
        }
    }

    /// Retorna `false` quando a thread deve terminar.
    fn handle(&mut self, cmd: DecoderCmd) -> bool {
        match cmd {
            DecoderCmd::Load { id, src, gen, epoch, duration_hint, gain } => {
                self.gen = gen;
                self.active = None;
                self.pending = None;
                self.fading = None;
                match self.open_source(src, id) {
                    Ok(stream) => self.activate(Pending { id, stream, epoch, duration_hint, gain, crossfade: Duration::ZERO }),
                    Err(e) => self.report(id, epoch, anyhow!(e).context("falha ao abrir o áudio")),
                }
            }
            DecoderCmd::Preload { id, src, epoch, duration_hint, gain, crossfade } => {
                if epoch == self.ctx.shared.epoch.load(Acquire) {
                    match self.open_source(src, id) {
                        Ok(stream) => self.pending = Some(Pending { id, stream, epoch, duration_hint, gain, crossfade }),
                        Err(e) => tracing::warn!("pré-carga falhou: {e}"),
                    }
                }
            }
            DecoderCmd::PlayPreloaded { gen } => {
                self.gen = gen;
                self.active = None;
                self.fading = None;
                if let Some(p) = self.pending.take() {
                    self.activate(p);
                } else {
                    self.ctx.shared.set_state(PlaybackState::Stopped);
                }
            }
            DecoderCmd::ClearPreload => self.pending = None,
            DecoderCmd::Seek { gen, pos } => {
                self.gen = gen;
                self.fading = None;
                if let Some(at) = self.active.as_mut() {
                    if let Err(e) = seek_track(at, &self.ctx.shared, pos) {
                        let id = at.id;
                        let epoch = at.epoch;
                        self.active = None;
                        self.report(id, epoch, e);
                    }
                }
            }
            DecoderCmd::Stop => {
                self.active = None;
                self.pending = None;
                self.fading = None;
            }
            DecoderCmd::Shutdown => return false,
        }
        true
    }

    fn open_source(&self, src: MediaSource, id: u64) -> std::io::Result<Arc<StreamFile>> {
        match src {
            MediaSource::Url(url) => {
                let reconnect = Duration::from_secs(self.ctx.shared.reconnect_secs.load(Acquire) as u64);
                StreamFile::start_with(&self.ctx.rt, &self.ctx.http, url, &self.ctx.tmp_dir, id, reconnect)
            }
            MediaSource::File(path) => StreamFile::local(path),
        }
    }

    fn activate(&mut self, p: Pending) {
        let (id, epoch) = (p.id, p.epoch);
        match open_track(id, p.stream, epoch, p.duration_hint, p.gain, &self.ctx.shared) {
            Ok(t) => {
                if t.dur_ms > 0 && self.ctx.shared.track.load(Acquire) == id {
                    self.ctx.shared.duration_ms.store(t.dur_ms, Release);
                }
                self.active = Some(t);
            }
            Err(e) => self.report(id, epoch, e),
        }
    }

    /// Começa o crossfade se a pré-carga pede e a faixa ativa entrou nos últimos
    /// segundos (`chunk` = bloco que acabou de sair dela).
    fn maybe_crossfade(&mut self, chunk: &Chunk) {
        let Some(p) = self.pending.as_ref() else { return };
        let Some(at) = self.active.as_ref() else { return };
        let xf = crossfade_window_ms(p.crossfade, at.dur_ms);
        if xf == 0 || at.dur_ms == 0 || chunk.rate == 0 {
            return;
        }
        let frames = (chunk.data.len() / chunk.channels.max(1) as usize) as u64;
        let end_ms = (chunk.start_frame + frames) * 1000 / chunk.rate as u64;
        let remaining = at.dur_ms.saturating_sub(end_ms);
        if remaining > xf || remaining < MIN_CROSSFADE_MS {
            return;
        }
        let p = self.pending.take().expect("pré-carga");
        match open_track(p.id, p.stream, p.epoch, p.duration_hint, p.gain, &self.ctx.shared) {
            Ok(incoming) => {
                let total = remaining * incoming.rate.max(1) as u64 / 1000;
                let outgoing = self.active.replace(incoming).expect("faixa ativa");
                tracing::debug!("crossfade de {remaining} ms");
                self.fading = Some(Fade { track: outgoing, done: 0, total, buf: VecDeque::new(), rs: None, eof: false });
            }
            // A atual segue até o fim; o controlador resolve a próxima de novo.
            Err(e) => tracing::warn!("crossfade: a próxima faixa não abriu ({e:#})"),
        }
    }

    /// Mistura a faixa que sai por baixo do bloco da que entra (sempre estéreo).
    fn mix_fade(&mut self, chunk: &mut Chunk) {
        let gen = self.gen;
        let Some(f) = self.fading.as_mut() else { return };
        let ch = chunk.channels.max(1) as usize;
        let frames = chunk.data.len() / ch;
        let step = f.track.rate.max(1) as f64 / chunk.rate.max(1) as f64;
        // O ganho da faixa nova vai no bloco (aplicado na saída): a antiga é
        // compensada aqui para manter a normalização dela durante a transição.
        let ratio = f.track.gain / chunk.gain.max(1e-6);
        let mut out = Vec::with_capacity(frames * 2);
        for i in 0..frames {
            let new = if ch == 1 { [chunk.data[i]; 2] } else { [chunk.data[i * ch], chunk.data[i * ch + 1]] };
            if f.done >= f.total {
                out.extend_from_slice(&new);
                continue;
            }
            // Entrada suficiente para a próxima saída (3 para começar; depois o que a
            // fase pedir — até 2 por frame de 48 para 44,1 kHz). Só o fim da faixa que
            // sai antes do fim da transição vira silêncio por baixo.
            let need = f.rs.as_ref().map_or(3, Hermite::pending_inputs);
            while f.buf.len() < need && !f.eof {
                match decode_chunk(&mut f.track, gen) {
                    Ok(Step::Chunk(c)) => {
                        let cc = c.channels.max(1) as usize;
                        f.buf.extend(c.data.chunks_exact(cc).map(|s| if cc == 1 { [s[0]; 2] } else { [s[0], s[1]] }));
                    }
                    Ok(Step::Eof) | Err(_) => f.eof = true,
                }
            }
            let mut next = || f.buf.pop_front().unwrap_or([0.0; 2]);
            let rs = match f.rs.as_mut() {
                Some(rs) => {
                    while rs.needs_input() {
                        rs.push(next());
                    }
                    rs
                }
                None => {
                    let (a, b, c) = (next(), next(), next());
                    f.rs.insert(Hermite::primed(a, b, c))
                }
            };
            let old = rs.output(step);
            let (gin, gout) = crossfade_gains(f.done, f.total);
            out.push(new[0] * gin + old[0] * ratio * gout);
            out.push(new[1] * gin + old[1] * ratio * gout);
            f.done += 1;
        }
        chunk.data = out;
        chunk.channels = 2;
        if f.done >= f.total {
            self.fading = None;
        }
    }

    fn report(&self, id: u64, epoch: u64, e: anyhow::Error) {
        // Cancelamentos (nova faixa escolhida) não são erros para o usuário.
        if self.ctx.shared.epoch.load(Acquire) != epoch {
            return;
        }
        tracing::warn!("faixa {id}: {e:#}");
        self.ctx.shared.set_state(PlaybackState::Stopped);
        let _ = self.ctx.events.send(AudioEvent::Error(id, format!("{e:#}")));
    }

    fn on_eof(&mut self) {
        let finished = self.active.take().expect("faixa ativa");
        if let Some(p) = self.pending.take() {
            // Gapless: a próxima faixa entra no mesmo fluxo, sem trocar a geração.
            self.activate(p);
            if self.active.is_some() {
                return;
            }
        }
        let end = Chunk {
            gen: self.gen,
            track: finished.id,
            rate: finished.rate,
            channels: finished.channels,
            start_frame: 0,
            dur_ms: finished.dur_ms,
            end: true,
            gain: finished.gain,
            data: Vec::new(),
        };
        self.send_chunk(end);
    }

    /// Envia com espera interrompível: comandos continuam sendo atendidos
    /// enquanto o canal está cheio (ex.: pausado). Retorna `false` no shutdown.
    fn send_chunk(&mut self, mut chunk: Chunk) -> bool {
        loop {
            match self.ctx.chunk_tx.send_timeout(chunk, Duration::from_millis(60)) {
                Ok(()) => return true,
                Err(SendTimeoutError::Timeout(c)) => {
                    chunk = c;
                    while let Ok(cmd) = self.ctx.cmd_rx.try_recv() {
                        if !self.handle(cmd) {
                            return false;
                        }
                    }
                    if chunk.gen != self.gen {
                        return true; // bloco obsoleto (seek/load/stop)
                    }
                }
                Err(SendTimeoutError::Disconnected(_)) => return false,
            }
        }
    }
}

/// Curvas de potência constante: (entrada, saída) no frame `done` de `total`.
pub(crate) fn crossfade_gains(done: u64, total: u64) -> (f32, f32) {
    let t = (done as f32 / total.max(1) as f32).clamp(0.0, 1.0) * std::f32::consts::FRAC_PI_2;
    (t.sin(), t.cos())
}

/// Início da mensagem quando a sondagem do symphonia recusa o arquivo (o controlador
/// tenta de novo com AAC-LC/M4A, itag 140).
pub const UNSUPPORTED_FORMAT: &str = "formato de áudio não suportado";

/// Codecs do symphonia + Opus (libopus estático, recurso `opus`).
pub(crate) fn codecs() -> &'static symphonia::core::codecs::CodecRegistry {
    static REG: std::sync::OnceLock<symphonia::core::codecs::CodecRegistry> = std::sync::OnceLock::new();
    REG.get_or_init(|| {
        let mut reg = symphonia::core::codecs::CodecRegistry::new();
        symphonia::default::register_enabled_codecs(&mut reg);
        #[cfg(feature = "opus")]
        reg.register_all::<symphonia_adapter_libopus::OpusDecoder>();
        reg
    })
}

fn open_track(
    id: u64,
    stream: Arc<StreamFile>,
    epoch: u64,
    duration_hint: Option<Duration>,
    gain: f32,
    shared: &Arc<Shared>,
) -> Result<ActiveTrack> {
    let reader = stream.reader(shared.clone(), epoch).context("abrindo cache de áudio")?;
    let mss = MediaSourceStream::new(Box::new(reader), Default::default());
    let mut hint = Hint::new();
    hint.with_extension("m4a");
    let probed = match symphonia::default::get_probe().format(
        &hint,
        mss,
        &FormatOptions { enable_gapless: true, ..Default::default() },
        &MetadataOptions::default(),
    ) {
        Ok(p) => p,
        // A sondagem para no primeiro erro de leitura e diz "formato não suportado":
        // um 403 do googlevideo no início do download apareceria como formato inválido.
        Err(e) => match stream.download_error() {
            Some(dl) => return Err(anyhow!("{dl}")),
            None => return Err(anyhow!(e).context(UNSUPPORTED_FORMAT)),
        },
    };
    let format = probed.format;
    let track = format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
        .ok_or_else(|| anyhow!("nenhuma trilha de áudio decodificável"))?;
    let params = track.codec_params.clone();
    let decoder = codecs()
        .make(&params, &DecoderOptions::default())
        .context("codec não suportado (AAC/M4A ou Opus/WebM)")?;

    let rate = params.sample_rate.unwrap_or(44_100);
    let channels = params.channels.map(|c| c.count() as u16).unwrap_or(2);
    let dur_ms = match (params.n_frames, params.time_base) {
        (Some(n), Some(tb)) => {
            let t = tb.calc_time(n);
            (t.seconds as f64 * 1000.0 + t.frac * 1000.0) as u64
        }
        (Some(n), None) => n * 1000 / rate as u64,
        _ => duration_hint.map_or(0, |d| d.as_millis() as u64),
    };

    Ok(ActiveTrack {
        id,
        stream,
        epoch,
        duration_hint,
        gain,
        track_id: track.id,
        time_base: params.time_base,
        format,
        decoder,
        rate,
        channels,
        dur_ms,
        skip_until: None,
        sbuf: None,
        sbuf_frames: 0,
        sbuf_channels: 0,
        eof: false,
    })
}

fn ts_to_frames(time_base: Option<TimeBase>, rate: u32, ts: u64) -> u64 {
    match time_base {
        Some(tb) => {
            let t = tb.calc_time(ts);
            ((t.seconds as f64 + t.frac) * rate as f64) as u64
        }
        None => ts,
    }
}

fn secs_to_ts(at: &ActiveTrack, secs: f64) -> u64 {
    match at.time_base {
        Some(tb) if tb.numer > 0 => (secs * tb.denom as f64 / tb.numer as f64) as u64,
        _ => (secs * at.rate as f64) as u64,
    }
}

fn seek_track(at: &mut ActiveTrack, shared: &Arc<Shared>, pos: Duration) -> Result<()> {
    let time = Time::new(pos.as_secs(), pos.subsec_nanos() as f64 / 1e9);
    match at.format.seek(SeekMode::Accurate, SeekTo::Time { time, track_id: Some(at.track_id) }) {
        Ok(seeked) => {
            at.decoder.reset();
            at.skip_until = Some(seeked.required_ts);
            at.eof = false;
            Ok(())
        }
        Err(e) => {
            // Fallback robusto (ex.: MP4 fragmentado sem índice): reabre do início
            // e pula pacotes pelo timestamp, sem decodificá-los (muito rápido).
            tracing::debug!("seek nativo falhou ({e}); usando varredura");
            let mut fresh = open_track(at.id, at.stream.clone(), at.epoch, at.duration_hint, at.gain, shared)?;
            fresh.skip_until = Some(secs_to_ts(&fresh, pos.as_secs_f64()));
            *at = fresh;
            Ok(())
        }
    }
}

fn decode_chunk(at: &mut ActiveTrack, gen: u64) -> Result<Step> {
    if at.eof {
        return Ok(Step::Eof);
    }
    let mut data: Vec<f32> = Vec::with_capacity(TARGET_FRAMES * at.channels.max(1) as usize);
    let mut start_frame: Option<u64> = None;
    let mut retries_left = 3;

    loop {
        let packet = match at.format.next_packet() {
            Ok(p) => p,
            Err(SymError::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                at.eof = true;
                break;
            }
            Err(SymError::ResetRequired) => {
                at.decoder.reset();
                continue;
            }
            Err(SymError::IoError(e)) => return Err(anyhow!(e).context("leitura do stream")),
            Err(e) => return Err(anyhow!(e).context("demux")),
        };
        if packet.track_id() != at.track_id {
            continue;
        }
        let ts = packet.ts();
        if let Some(skip) = at.skip_until {
            if ts + packet.dur() <= skip {
                continue;
            }
            at.skip_until = None;
        }

        let decoded = match at.decoder.decode(&packet) {
            Ok(d) => d,
            Err(SymError::DecodeError(e)) => {
                tracing::debug!("pacote corrompido ignorado: {e}");
                retries_left -= 1;
                if retries_left == 0 {
                    return Err(anyhow!("muitos pacotes corrompidos"));
                }
                continue;
            }
            Err(e) => return Err(anyhow!(e).context("decodificação")),
        };
        let spec = *decoded.spec();
        let frames = decoded.frames();
        if frames == 0 {
            continue;
        }
        let ch = spec.channels.count();
        if !data.is_empty() && (ch as u16 != at.channels || spec.rate != at.rate) {
            // Mudança de formato no meio do bloco (raro): termina o bloco aqui.
            // O pacote atual é perdido (~23 ms), aceitável nessa situação.
            at.channels = ch as u16;
            at.rate = spec.rate;
            break;
        }
        at.channels = ch as u16;
        at.rate = spec.rate;

        if at.sbuf.is_none() || decoded.capacity() > at.sbuf_frames || ch != at.sbuf_channels {
            at.sbuf = Some(SampleBuffer::<f32>::new(decoded.capacity() as u64, spec));
            at.sbuf_frames = decoded.capacity();
            at.sbuf_channels = ch;
        }
        if start_frame.is_none() {
            start_frame = Some(ts_to_frames(at.time_base, at.rate, ts));
        }
        let sbuf = at.sbuf.as_mut().expect("sample buffer");
        sbuf.copy_interleaved_ref(decoded);
        data.extend_from_slice(sbuf.samples());
        if data.len() / ch >= TARGET_FRAMES {
            break;
        }
    }

    if data.is_empty() {
        return Ok(Step::Eof);
    }
    Ok(Step::Chunk(Chunk {
        gen,
        track: at.id,
        rate: at.rate,
        channels: at.channels,
        start_frame: start_frame.unwrap_or(0),
        dur_ms: at.dur_ms,
        end: false,
        gain: at.gain,
        data,
    }))
}

#[cfg(test)]
mod live_tests {
    use super::*;
    use crate::audio::engine::PlaybackState;

    fn shared() -> Arc<Shared> {
        let s = Shared::for_tests();
        s.volume_bits.store(1f32.to_bits(), std::sync::atomic::Ordering::Relaxed);
        s.state.store(PlaybackState::Loading as u8, std::sync::atomic::Ordering::Relaxed);
        s.track.store(1, std::sync::atomic::Ordering::Relaxed);
        Arc::new(s)
    }

    /// Cada qualidade: itag escolhido, taxa/canais e se o tempo decodificado bate
    /// com os timestamps (detecta HE-AAC/SBR mal interpretado: áudio "acelerado").
    /// `cargo test live_quality_decode -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_quality_decode() {
        use crate::models::AudioQuality;
        let rt = tokio::runtime::Runtime::new().unwrap();
        let resolver = crate::audio::resolver::Resolver::new(Arc::new(crate::cache::store::Store::in_memory(1).unwrap()));
        let http = crate::api::build_http_client().unwrap();
        for q in AudioQuality::ALL {
            let r = rt.block_on(resolver.resolve("dQw4w9WgXcQ", q, None)).expect("resolve");
            let itag = r.url.split(['?', '&']).find_map(|kv| kv.strip_prefix("itag=")).unwrap_or("?").to_owned();
            let sf = StreamFile::start(rt.handle(), &http, r.url, &std::env::temp_dir(), 7).unwrap();
            let mut at = match open_track(7, sf, 0, r.duration, 1.0, &shared()) {
                Ok(a) => a,
                Err(e) => panic!("{}: itag {itag} não abre no symphonia: {e:#}", q.label()),
            };
            let (mut frames, mut peak, mut last_start, mut rate) = (0u64, 0f32, 0u64, at.rate);
            while frames < 30 * at.rate as u64 {
                match decode_chunk(&mut at, 0) {
                    Ok(Step::Chunk(c)) => {
                        frames += (c.data.len() / c.channels as usize) as u64;
                        peak = c.data.iter().fold(peak, |p, s| p.max(s.abs()));
                        last_start = c.start_frame;
                        rate = c.rate;
                    }
                    Ok(Step::Eof) => break,
                    Err(e) => panic!("{}: itag {itag} falha ao decodificar: {e:#}", q.label()),
                }
            }
            let decoded_s = frames as f64 / rate as f64;
            let ts_s = last_start as f64 / rate as f64;
            println!(
                "{:<8} itag {itag:>3}: {} Hz, {} ch, pico {peak:.2}, decodificado {decoded_s:.1} s vs timestamps {ts_s:.1} s",
                q.label(),
                rate,
                at.channels
            );
            assert!(peak > 0.05, "silencioso");
            assert!(rate >= 44_100, "{}: só AAC-LC de banda cheia (HE-AAC perderia o SBR)", q.label());
            assert!((decoded_s - ts_s).abs() < 1.0, "tempo decodificado diverge dos timestamps (SBR?)");
        }
    }

    /// v1.3: download offline real nos dois formatos (Média): AAC/M4A e
    /// Opus/WebM, tocado do disco como o controlador faz (sondagem + 10 s
    /// decodificados) e com o tamanho comparado.
    /// `cargo test live_offline_formats -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_offline_formats() {
        use crate::models::{AudioQuality, OfflineFormat, Settings, Track};
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = std::env::temp_dir().join(format!("ytm-live-offline-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = Arc::new(crate::cache::store::Store::in_memory(1).unwrap());
        let http = crate::api::build_http_client().unwrap();
        let api = Arc::new(crate::api::innertube::InnerTube::new(http, "pt", "BR"));
        rt.block_on(api.bootstrap()).expect("bootstrap");
        let resolver = Arc::new(crate::audio::resolver::Resolver::new(store.clone()));
        let off = crate::offline::Offline::new(store.clone(), dir.clone(), api, resolver, rt.handle().clone(), Arc::new(|| {}));
        let mut sizes = Vec::new();
        for (format, id) in [(OfflineFormat::Aac, "fJ9rUzIMcZQ"), (OfflineFormat::Opus, "fJ9rUzIMcZQ")] {
            off.remove(id);
            off.set_settings(Settings { quality: AudioQuality::Medium, offline_format: format, ..Default::default() });
            let t0 = std::time::Instant::now();
            off.download(vec![Track { video_id: id.into(), title: "Bohemian Rhapsody".into(), artist: "Queen".into(), ..Default::default() }], None);
            while off.status().queued > 0 && t0.elapsed() < Duration::from_secs(180) {
                std::thread::sleep(Duration::from_millis(200));
            }
            let notices = off.take_notices();
            let (path, lufs) = off.local_file(id).unwrap_or_else(|| panic!("{format:?}: não baixou: {notices:?}"));
            let size = std::fs::metadata(&path).unwrap().len();
            let sf = StreamFile::local(path.clone()).unwrap();
            let mut at = open_track(1, sf, 0, None, 1.0, &shared()).unwrap_or_else(|e| panic!("{format:?}: não abre: {e:#}"));
            let (mut frames, mut peak) = (0u64, 0f32);
            while frames < 10 * at.rate as u64 {
                match decode_chunk(&mut at, 0) {
                    Ok(Step::Chunk(c)) => {
                        frames += (c.data.len() / c.channels as usize) as u64;
                        peak = c.data.iter().fold(peak, |p, s| p.max(s.abs()));
                    }
                    Ok(Step::Eof) => break,
                    Err(e) => panic!("{format:?}: falha ao decodificar: {e:#}"),
                }
            }
            println!(
                "{format:?}: {} — {:.2} MB em {:.1} s, {} Hz, pico {peak:.2}, LUFS {lufs:?}",
                path.file_name().unwrap().to_string_lossy(),
                size as f64 / 1_048_576.0,
                t0.elapsed().as_secs_f32(),
                at.rate
            );
            assert!(peak > 0.05 && frames >= 10 * at.rate as u64 - at.rate as u64);
            let want = if format == OfflineFormat::Opus { "webm" } else { "m4a" };
            assert_eq!(path.extension().unwrap(), want);
            sizes.push(size);
        }
        let ratio = sizes[1] as f64 / sizes[0] as f64;
        println!("Opus/AAC = {:.0}% do tamanho", ratio * 100.0);
        assert!(ratio < 0.75, "Opus da Média deveria ser bem menor que o AAC ({ratio:.2})");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// v1.7 ao vivo: 2 downloads em paralelo (AAC e Opus), exportação da playlist com
    /// metadados e capa (`.m4a` + `.opus` que decodificam) e conversão para AAC.
    /// `cargo test live_offline_v17 -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_offline_v17_parallel_export_convert() {
        use crate::models::{AudioQuality, OfflineFormat, Settings, Track};
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = std::env::temp_dir().join(format!("ytm-live-v17-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let out = dir.join("export");
        std::fs::create_dir_all(&out).unwrap();
        let store = Arc::new(crate::cache::store::Store::in_memory(1).unwrap());
        let http = crate::api::build_http_client().unwrap();
        let api = Arc::new(crate::api::innertube::InnerTube::new(http, "pt", "BR"));
        rt.block_on(api.bootstrap()).expect("bootstrap");
        let resolver = Arc::new(crate::audio::resolver::Resolver::new(store.clone()));
        let off = crate::offline::Offline::new(store.clone(), dir.join("off"), api, resolver, rt.handle().clone(), Arc::new(|| {}));
        let track = |id: &str, title: &str, artist: &str| Track {
            video_id: id.into(),
            title: title.into(),
            artist: artist.into(),
            album: Some("Álbum de Teste".into()),
            thumbnail: Some(format!("https://i.ytimg.com/vi/{id}/hqdefault.jpg")),
            ..Default::default()
        };
        let wait = |what: &str| {
            let t0 = std::time::Instant::now();
            let mut peak = 0;
            while off.status().queued > 0 && t0.elapsed() < Duration::from_secs(240) {
                peak = peak.max(off.status().active_count);
                std::thread::sleep(Duration::from_millis(100));
            }
            println!("{what}: {:.1} s, até {peak} em paralelo, avisos {:?}", t0.elapsed().as_secs_f32(), off.take_notices());
            peak
        };
        let a = track("OPf0YbXqDm0", "Uptown Funk", "Mark Ronson");
        let b = track("kJQP7kiw5Fk", "Despacito", "Luis Fonsi");
        let c = track("9bZkp7q19f0", "Gangnam Style", "PSY");
        // AAC: duas faixas ao mesmo tempo (padrão 2).
        off.set_settings(Settings { quality: AudioQuality::Medium, offline_format: OfflineFormat::Aac, offline_parallel: 2, ..Default::default() });
        off.download(vec![a.clone(), c.clone()], Some(("PLv17".into(), "Lista: v1.7".into())));
        let peak = wait("AAC");
        assert_eq!(peak, 2, "dois downloads simultâneos");
        // Verificação anti-robô esporádica do YouTube (anônimo): uma nova tentativa.
        let missing: Vec<Track> = [&a, &c].into_iter().filter(|t| !off.is_downloaded(&t.video_id)).cloned().collect();
        if !missing.is_empty() {
            off.download(missing, None);
            wait("AAC (nova tentativa)");
        }
        off.set_settings(Settings { quality: AudioQuality::Medium, offline_format: OfflineFormat::Opus, offline_parallel: 2, ..Default::default() });
        off.download(vec![b.clone()], None);
        wait("Opus");
        store.offline_pin("PLv17", "Lista: v1.7", &[a.video_id.clone(), b.video_id.clone(), c.video_id.clone()]).unwrap();
        assert_eq!(off.convert_candidates(OfflineFormat::Opus).len(), 2);
        off.export(Some("PLv17".into()), "Lista: v1.7".into(), out.clone());
        let t0 = std::time::Instant::now();
        let notices = loop {
            let n = off.take_notices();
            if !n.is_empty() || t0.elapsed() > Duration::from_secs(60) {
                break n;
            }
            std::thread::sleep(Duration::from_millis(100));
        };
        println!("exportação: {notices:?}");
        assert!(notices.iter().any(|n| n.starts_with("3 faixas exportadas para \"Lista v1.7\"")), "{notices:?}");
        let folder = out.join("Lista v1.7");
        let mut names: Vec<String> = std::fs::read_dir(&folder).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        println!("{names:?}");
        assert_eq!(names, ["01 - Mark Ronson - Uptown Funk.m4a", "02 - Luis Fonsi - Despacito.opus", "03 - PSY - Gangnam Style.m4a"]);
        for n in &names {
            let p = folder.join(n);
            let bytes = std::fs::read(&p).unwrap();
            if n.ends_with(".m4a") {
                assert!(bytes.windows(4).any(|w| w == b"ilst") && bytes.windows(4).any(|w| w == b"covr"), "{n}: ilst com capa");
            } else {
                let s = String::from_utf8_lossy(&bytes[..bytes.len().min(400_000)]).into_owned();
                assert!(s.contains("TITLE=Despacito") && s.contains("ALBUM=Álbum de Teste") && s.contains("METADATA_BLOCK_PICTURE="), "{n}: OpusTags");
            }
            // Os tags são lidos pelo symphonia (o mesmo que tocaria o arquivo).
            let src = std::fs::File::open(&p).unwrap();
            let mss = MediaSourceStream::new(Box::new(src), Default::default());
            let mut probed = symphonia::default::get_probe().format(&Hint::new(), mss, &FormatOptions::default(), &MetadataOptions::default()).unwrap();
            let mut tags: Vec<String> = Vec::new();
            if let Some(m) = probed.metadata.get() {
                if let Some(r) = m.current() {
                    tags.extend(r.tags().iter().map(|t| format!("{:?}={}", t.std_key, t.value)));
                }
            }
            if let Some(r) = probed.format.metadata().current() {
                tags.extend(r.tags().iter().map(|t| format!("{:?}={}", t.std_key, t.value)));
                assert!(!r.visuals().is_empty(), "{n}: capa visível ao symphonia");
            }
            println!("{n}: {tags:?}");
            assert!(tags.iter().any(|t| t.contains("TrackTitle")), "{n}: título lido");
            let sf = StreamFile::local(p.clone()).unwrap();
            let mut at = open_track(1, sf, 0, None, 1.0, &shared()).unwrap_or_else(|e| panic!("{n}: não abre: {e:#}"));
            let (mut frames, mut peak) = (0u64, 0f32);
            while frames < 5 * at.rate as u64 {
                match decode_chunk(&mut at, 0) {
                    Ok(Step::Chunk(c)) => {
                        frames += (c.data.len() / c.channels as usize) as u64;
                        peak = c.data.iter().fold(peak, |p, s| p.max(s.abs()));
                    }
                    Ok(Step::Eof) => break,
                    Err(e) => panic!("{n}: falha ao decodificar: {e:#}"),
                }
            }
            assert!(peak > 0.05 && frames >= 4 * at.rate as u64, "{n}: áudio");
        }
        // Conversão: a Opus volta para AAC; fixação e índice ficam.
        off.set_settings(Settings { quality: AudioQuality::Medium, offline_format: OfflineFormat::Aac, offline_parallel: 3, ..Default::default() });
        assert_eq!(off.convert(OfflineFormat::Aac), 1);
        wait("conversão");
        let (p, _) = off.local_file(&b.video_id).expect("convertida");
        assert_eq!(p.extension().unwrap(), "m4a");
        assert!(!p.with_extension("webm").exists(), "arquivo antigo apagado");
        assert!(off.convert_candidates(OfflineFormat::Aac).is_empty());
        assert_eq!(off.playlist_tracks("PLv17").len(), 3, "fixação preservada");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Pipeline real completo como o app: faixas da Início -> yt-dlp (anônimo e, se houver
    /// sessão salva, com a conta) -> download progressivo -> sondagem e 3 s decodificados,
    /// nas 3 qualidades. `cargo test live_pipeline -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_pipeline_all_qualities() {
        use crate::models::AudioQuality;
        let rt = tokio::runtime::Runtime::new().unwrap();
        let store = Arc::new(crate::cache::store::Store::in_memory(1).unwrap());
        // `YTMUSIC_TEST_YTDLP`/`YTMUSIC_TEST_DENO` = layout do pacote da Release (deno ao lado do yt-dlp).
        let resolver = match (std::env::var("YTMUSIC_TEST_YTDLP"), std::env::var("YTMUSIC_TEST_DENO")) {
            (Ok(y), Ok(d)) => {
                println!("ferramentas do pacote: {y}");
                let tools = crate::audio::resolver::Tools { ytdlp: Some(y.into()), js_runtime: Some(format!("deno:{d}")), ..Default::default() };
                crate::audio::resolver::Resolver::with_tools(store, tools)
            }
            _ => crate::audio::resolver::Resolver::new(store),
        };
        let http = crate::api::build_http_client().unwrap();
        let api = crate::api::innertube::InnerTube::new(http.clone(), "pt", "BR");
        let ids: Vec<String> = rt.block_on(async {
            api.bootstrap().await.expect("bootstrap");
            let home = api.home(None).await.expect("início");
            let mut ids: Vec<String> = home.sections.iter().flat_map(|s| s.items.iter()).filter_map(|i| i.video_id.clone()).collect();
            // A Início anônima às vezes só traz playlists/álbuns: completa com a busca.
            for q in ["Queen Bohemian Rhapsody", "宇多田ヒカル First Love", "Anitta Envolver"] {
                if ids.len() >= 4 {
                    break;
                }
                if let Ok(r) = api.search(q, None).await {
                    ids.extend(r.items.iter().filter_map(|i| i.video_id.clone()).take(1));
                }
            }
            ids.dedup();
            ids.truncate(4);
            ids
        });
        assert!(!ids.is_empty(), "Início sem faixas");
        let session = crate::auth::session::load();
        println!("faixas da Início: {}; sessão salva: {}", ids.len(), session.is_some());
        // Abre e decodifica 3 s; erro = texto (como o controlador veria).
        let attempt = |url: &str, dur: Option<Duration>, tag: u64| -> std::result::Result<(u32, u16, u64), String> {
            let sf = StreamFile::start(rt.handle(), &http, url.to_owned(), &std::env::temp_dir(), tag).map_err(|e| e.to_string())?;
            let mut at = open_track(1, sf, 0, dur, 1.0, &shared()).map_err(|e| format!("{e:#}"))?;
            let mut frames = 0u64;
            while frames < 3 * at.rate as u64 {
                match decode_chunk(&mut at, 0) {
                    Ok(Step::Chunk(c)) => frames += (c.data.len() / c.channels as usize) as u64,
                    Ok(Step::Eof) => break,
                    Err(e) => return Err(format!("decodificação: {e:#}")),
                }
            }
            Ok((at.rate, at.channels, frames))
        };
        let itag = |u: &str| u.split(['?', '&']).find_map(|kv| kv.strip_prefix("itag=")).unwrap_or("?").to_owned();
        let mut failures = Vec::new();
        let mut first_try_failed = 0;
        let mut runs = 0;
        for (n, id) in ids.iter().enumerate() {
            for q in AudioQuality::ALL {
                for authed in [false, true] {
                    let s = if authed { match session.as_ref() { Some(s) => Some(s), None => continue } } else { None };
                    runs += 1;
                    let tag = format!("faixa {n} {:<8} {}", q.label(), if authed { "logado " } else { "anônimo" });
                    let first = rt
                        .block_on(resolver.run_for_test(id, q, s))
                        .map_err(|e| format!("yt-dlp: {e:#}"))
                        .and_then(|r| attempt(&r.url, r.duration, 900 + n as u64).map(|ok| (itag(&r.url), r.ext.clone(), ok)));
                    let result = match first {
                        Ok(ok) => Ok(ok),
                        Err(e) => {
                            // Mesma política do controlador: uma nova tentativa pelo plano B (AAC-LC 140).
                            first_try_failed += 1;
                            println!("{tag}: 1ª tentativa falhou ({e}); plano B");
                            resolver.invalidate(id);
                            rt.block_on(resolver.resolve_fallback(id, s))
                                .map_err(|e| format!("plano B yt-dlp: {e:#}"))
                                .and_then(|r| attempt(&r.url, r.duration, 950 + n as u64).map(|ok| (itag(&r.url), r.ext.clone(), ok)))
                        }
                    };
                    match result {
                        Ok((itag, ext, (rate, ch, frames))) => println!("{tag}: itag {itag:>3} ext {ext}: {rate} Hz {ch} ch, {frames} frames"),
                        Err(e) => {
                            println!("{tag}: FALHOU: {e}");
                            failures.push(format!("{tag}: {e}"));
                        }
                    }
                }
            }
        }
        println!("{runs} combinações; 1ª tentativa falhou em {first_try_failed} (recuperadas pelo plano B: {})", first_try_failed - failures.len().min(first_try_failed));
        assert!(failures.iter().all(|f| !f.contains(UNSUPPORTED_FORMAT)), "nenhum \"formato não suportado\"");
        assert!(failures.is_empty(), "falhas: {failures:#?}");
    }

    /// yt-dlp -> download progressivo -> symphonia -> seek. `cargo test -- --ignored live_`
    #[test]
    #[ignore]
    fn live_resolve_decode_seek() {
        // Média = AAC/M4A (seek nativo fMP4); Economia = Opus/WebM com o recurso `opus` (seek por Cues).
        for q in [crate::models::AudioQuality::Medium, crate::models::AudioQuality::Low] {
            resolve_decode_seek(q);
        }
    }

    fn resolve_decode_seek(q: crate::models::AudioQuality) {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let resolver = crate::audio::resolver::Resolver::new(Arc::new(crate::cache::store::Store::in_memory(1).unwrap()));
        let r = rt.block_on(resolver.resolve("dQw4w9WgXcQ", q, None)).expect("resolve");
        let itag = r.url.split(['?', '&']).find_map(|kv| kv.strip_prefix("itag=")).unwrap_or("?").to_owned();
        println!("{}: itag {itag} ext={} dur={:?}", q.label(), r.ext, r.duration);
        let shared = shared();
        let http = crate::api::build_http_client().unwrap();
        let t0 = std::time::Instant::now();
        let sf = StreamFile::start(rt.handle(), &http, r.url, &std::env::temp_dir(), 1).unwrap();
        let mut at = open_track(1, sf, 0, r.duration, 1.0, &shared).expect("open");
        println!("aberto em {:?}: {} Hz, {} ch, {} ms", t0.elapsed(), at.rate, at.channels, at.dur_ms);

        let mut frames = 0usize;
        let mut peak = 0f32;
        while frames < at.rate as usize * 5 {
            match decode_chunk(&mut at, 0).expect("decode") {
                Step::Chunk(c) => {
                    frames += c.data.len() / c.channels as usize;
                    peak = c.data.iter().fold(peak, |p, s| p.max(s.abs()));
                }
                Step::Eof => panic!("EOF cedo demais"),
            }
        }
        println!("5 s decodificados em {:?}, pico {peak:.3}", t0.elapsed());
        assert!(peak > 0.05, "áudio silencioso?");

        let t1 = std::time::Instant::now();
        seek_track(&mut at, &shared, Duration::from_secs(120)).expect("seek");
        let Step::Chunk(c) = decode_chunk(&mut at, 0).expect("decode pós-seek") else { panic!("EOF") };
        let secs = c.start_frame as f64 / c.rate as f64;
        println!("seek para 120 s -> {secs:.2} s em {:?}", t1.elapsed());
        assert!((secs - 120.0).abs() < 1.0);

        // Até o fim, para validar EOF.
        let mut chunks = 0;
        while let Step::Chunk(_) = decode_chunk(&mut at, 0).expect("decode") {
            chunks += 1;
        }
        println!("EOF após +{chunks} blocos; total {:?}", t0.elapsed());
    }
}
