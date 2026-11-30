//! Saída de áudio (rodio/cpal) com desligamento automático quando ocioso.
//!
//! A fonte `Consumer` roda no callback do dispositivo e nunca bloqueia: puxa
//! blocos PCM do canal, reamostra linearmente com estado contínuo para a taxa do
//! dispositivo (sem cliques entre blocos/faixas), passa pelo equalizador,
//! aplica volume logarítmico e um fade curto em pausa/retomada.
//!
//! Dispositivo: o escolhido nas Configurações (por nome) ou o padrão do
//! sistema. Trocar reabre o stream na hora (o bloco em reprodução, ~90 ms, se
//! perde); um dispositivo que sumiu (fone USB desconectado) cai no padrão.

use std::sync::atomic::Ordering::*;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, RecvTimeoutError, TryRecvError};
use rodio::{OutputStream, OutputStreamHandle, Source};
use tokio::sync::mpsc::UnboundedSender;

use super::engine::{AudioEvent, Chunk, PlaybackState, Shared};
use super::eq::Equalizer;

/// Tempo pausado/parado antes de fechar o dispositivo (CPU ~0%).
const IDLE_RELEASE: Duration = Duration::from_secs(5);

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

    // Acorda a cada comando do motor ou, no máximo, a cada 1 s.
    while !matches!(wake_rx.recv_timeout(Duration::from_millis(1000)), Err(RecvTimeoutError::Disconnected)) {
        let gen = shared.device_gen.load(Acquire);
        if gen != opened_gen {
            // Outro dispositivo escolhido: fecha já; reabre abaixo se estiver tocando.
            opened_gen = gen;
            if stream.take().is_some() {
                tracing::info!("saída de áudio: trocando de dispositivo");
            }
        }
        if shared.wants_output() {
            idle_since = None;
            if stream.is_none() {
                match open_stream(&shared, &chunk_rx, &events) {
                    Ok(s) => {
                        tracing::debug!("saída de áudio aberta");
                        stream = Some(s);
                    }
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

fn open_stream(
    shared: &Arc<Shared>,
    chunk_rx: &Receiver<Chunk>,
    events: &UnboundedSender<AudioEvent>,
) -> anyhow::Result<(OutputStream, OutputStreamHandle)> {
    use rodio::cpal::traits::{DeviceTrait, HostTrait};
    let wanted = shared.device.lock().unwrap_or_else(|p| p.into_inner()).clone();
    let device = match wanted.as_str() {
        "" => None,
        name => {
            let d = find_device(name);
            if d.is_none() {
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
    Ok((stream, handle))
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

    // Reamostrador linear com estado entre blocos.
    prev: [f32; 2],
    next: [f32; 2],
    frac: f64,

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
            prev: [0.0; 2],
            next: [0.0; 2],
            frac: 1.0,
            gain: 0.0,
            gain_step: 1.0 / (out_rate as f32 * 0.012), // fade de ~12 ms
            track_gain: 1.0,
            pending_right: None,
            eq: Equalizer::default(),
            eq_gen: u64::MAX,
            eq_check: 0,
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
        let step = self.in_rate as f64 / self.out_rate as f64;
        while self.frac >= 1.0 {
            let f = self.pull_input()?; // underrun: estado preservado
            self.prev = self.next;
            self.next = f;
            self.frac -= 1.0;
        }
        let t = self.frac as f32;
        let out = [
            self.prev[0] + (self.next[0] - self.prev[0]) * t,
            self.prev[1] + (self.next[1] - self.prev[1]) * t,
        ];
        self.frac += step;
        Some(out)
    }

    fn next_frame(&mut self) -> [f32; 2] {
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

    #[test]
    fn limiter_is_transparent_below_knee_and_bounded() {
        assert_eq!(soft_limit(0.5), 0.5);
        assert_eq!(soft_limit(-0.9), -0.9);
        assert!(soft_limit(1.5) <= 1.0 && soft_limit(1.5) > 0.9);
        assert!(soft_limit(-4.0) >= -1.0, "nunca passa de 0 dBFS");
        assert!(soft_limit(0.95) < soft_limit(1.2), "monotônico");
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
