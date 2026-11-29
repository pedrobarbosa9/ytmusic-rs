//! Saída de áudio (rodio/cpal) com desligamento automático quando ocioso.
//!
//! A fonte `Consumer` roda no callback do dispositivo e nunca bloqueia: puxa
//! blocos PCM do canal, reamostra linearmente com estado contínuo para a taxa do
//! dispositivo (sem cliques entre blocos/faixas), aplica volume logarítmico e
//! um fade curto em pausa/retomada.

use std::sync::atomic::Ordering::*;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, RecvTimeoutError, TryRecvError};
use rodio::{OutputStream, OutputStreamHandle, Source};
use tokio::sync::mpsc::UnboundedSender;

use super::engine::{AudioEvent, Chunk, PlaybackState, Shared};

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

    // Acorda a cada comando do motor ou, no máximo, a cada 1 s.
    while !matches!(wake_rx.recv_timeout(Duration::from_millis(1000)), Err(RecvTimeoutError::Disconnected)) {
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

fn open_stream(
    shared: &Arc<Shared>,
    chunk_rx: &Receiver<Chunk>,
    events: &UnboundedSender<AudioEvent>,
) -> anyhow::Result<(OutputStream, OutputStreamHandle)> {
    use rodio::cpal::traits::{DeviceTrait, HostTrait};
    let device_rate = rodio::cpal::default_host()
        .default_output_device()
        .and_then(|d| d.default_output_config().ok())
        .map(|c| c.sample_rate().0)
        .unwrap_or(48_000);
    let (stream, handle) = OutputStream::try_default()?;
    handle.play_raw(Consumer::new(chunk_rx.clone(), shared.clone(), events.clone(), device_rate))?;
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
        match self.resampled_frame() {
            Some([l, r]) => [soft_limit(l * self.gain), soft_limit(r * self.gain)],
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
