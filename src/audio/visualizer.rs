//! Visualizador opcional (v1.6): espectro discreto alimentado pelo PCM que sai
//! do equalizador.
//!
//! Custo zero quando desligado: o callback de saída só escreve no anel com
//! `Shared::viz_on` ligado (a UI liga quando o espectro está visível e desliga
//! ao minimizar/ir para a bandeja). Ligado, cada frame custa uma escrita atômica
//! (`Relaxed`) num anel fixo de [`RING`] amostras mono — sem alocação nem
//! bloqueio no callback. A UI lê as últimas [`FFT_N`] amostras, aplica a janela
//! de Hann, uma FFT radix-2 e agrupa em bandas logarítmicas ([`Analyzer`]).

use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering::Relaxed};

/// Amostras guardadas (potência de 2): ~43 ms a 48 kHz.
pub const RING: usize = 2048;
const MASK: usize = RING - 1;
/// Tamanho da FFT (resolução de ~47 Hz a 48 kHz).
pub const FFT_N: usize = 1024;
/// Frames entre publicações da posição de escrita.
pub const PUBLISH_EVERY: usize = 64;

/// Anel lock-free escrito pelo callback de saída e lido pela UI.
pub struct Ring {
    samples: Box<[AtomicU32]>,
    /// Próximo índice a escrever (publicado a cada [`PUBLISH_EVERY`] frames).
    pos: AtomicUsize,
    /// Taxa da saída (Hz), para mapear bandas em frequência.
    rate: AtomicU32,
}

impl Default for Ring {
    fn default() -> Self {
        Self::new()
    }
}

impl Ring {
    pub fn new() -> Self {
        Self { samples: (0..RING).map(|_| AtomicU32::new(0)).collect(), pos: AtomicUsize::new(0), rate: AtomicU32::new(48_000) }
    }

    /// Escreve a amostra `idx` (contador do escritor, cresce sem limite).
    #[inline]
    pub fn write(&self, idx: usize, v: f32) {
        self.samples[idx & MASK].store(v.to_bits(), Relaxed);
        if idx % PUBLISH_EVERY == PUBLISH_EVERY - 1 {
            self.pos.store(idx + 1, Relaxed);
        }
    }

    pub fn set_rate(&self, rate: u32) {
        self.rate.store(rate.max(1), Relaxed);
    }

    /// Últimas `out.len()` amostras (≤ [`RING`]) e a taxa da saída.
    pub fn snapshot(&self, out: &mut [f32]) -> u32 {
        let n = out.len().min(RING);
        let end = self.pos.load(Relaxed);
        for (i, o) in out.iter_mut().take(n).enumerate() {
            let idx = end.wrapping_sub(n).wrapping_add(i);
            let v = f32::from_bits(self.samples[idx & MASK].load(Relaxed));
            *o = if v.is_finite() { v } else { 0.0 };
        }
        self.rate.load(Relaxed)
    }
}

/// FFT complexa radix-2 in-place (iterativa). `re.len()` precisa ser potência de 2.
pub fn fft(re: &mut [f32], im: &mut [f32]) {
    let n = re.len();
    debug_assert!(n.is_power_of_two() && im.len() == n);
    let mut j = 0;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j |= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut len = 2;
    while len <= n {
        let ang = -2.0 * std::f32::consts::PI / len as f32;
        let (wr, wi) = (ang.cos(), ang.sin());
        for start in (0..n).step_by(len) {
            let (mut cr, mut ci) = (1.0f32, 0.0f32);
            for k in 0..len / 2 {
                let (a, b) = (start + k, start + k + len / 2);
                let tr = re[b] * cr - im[b] * ci;
                let ti = re[b] * ci + im[b] * cr;
                re[b] = re[a] - tr;
                im[b] = im[a] - ti;
                re[a] += tr;
                im[a] += ti;
                let ncr = cr * wr - ci * wi;
                ci = cr * wi + ci * wr;
                cr = ncr;
            }
        }
        len <<= 1;
    }
}

/// Bandas logarítmicas de [`LOW_HZ`] até [`HIGH_HZ`] (ou Nyquist).
pub const LOW_HZ: f32 = 40.0;
pub const HIGH_HZ: f32 = 16_000.0;
/// Faixa dinâmica mostrada (dB abaixo de 0 dBFS = barra vazia).
const FLOOR_DB: f32 = -66.0;

/// Analisador reutilizável (buffers fixos; a UI chama uma vez por frame visível).
pub struct Analyzer {
    window: Vec<f32>,
    samples: Vec<f32>,
    re: Vec<f32>,
    im: Vec<f32>,
    /// Níveis suavizados (0..1) por banda, mostrados pela UI.
    pub levels: Vec<f32>,
}

impl Analyzer {
    pub fn new(bands: usize) -> Self {
        let window = (0..FFT_N)
            .map(|i| 0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / (FFT_N - 1) as f32).cos())
            .collect();
        Self { window, samples: vec![0.0; FFT_N], re: vec![0.0; FFT_N], im: vec![0.0; FFT_N], levels: vec![0.0; bands.max(1)] }
    }

    /// Níveis instantâneos (0..1) de `samples` (mono, `rate` Hz) em `out`.
    pub fn bands_of(&mut self, samples: &[f32], rate: u32, out: &mut [f32]) {
        let n = FFT_N.min(samples.len());
        for i in 0..FFT_N {
            self.re[i] = if i < n { samples[i] * self.window[i] } else { 0.0 };
            self.im[i] = 0.0;
        }
        fft(&mut self.re, &mut self.im);
        let nyquist = rate as f32 / 2.0;
        let high = HIGH_HZ.min(nyquist * 0.95).max(LOW_HZ * 2.0);
        let bin_hz = rate as f32 / FFT_N as f32;
        let bands = out.len().max(1);
        // Ganho coerente da janela de Hann (0,5) × N/2 = amplitude de pico 1,0.
        let norm = 2.0 / (FFT_N as f32 * 0.5);
        let mag = |k: usize| {
            let k = k.min(FFT_N / 2);
            (self.re[k] * self.re[k] + self.im[k] * self.im[k]).sqrt()
        };
        for (b, o) in out.iter_mut().enumerate() {
            let f0 = LOW_HZ * (high / LOW_HZ).powf(b as f32 / bands as f32);
            let f1 = LOW_HZ * (high / LOW_HZ).powf((b + 1) as f32 / bands as f32);
            // Bins cujo centro cai na banda; banda mais estreita que um bin (graves)
            // = magnitude interpolada no centro dela (senão o mesmo bin acenderia
            // várias barras e o pico "andaria" para a direita).
            let k0 = (f0 / bin_hz).ceil().max(1.0) as usize;
            let k1 = ((f1 / bin_hz).ceil() as usize).min(FFT_N / 2);
            let peak = if k0 < k1 {
                (k0..k1).map(mag).fold(0.0f32, f32::max)
            } else {
                let k = (f0 * f1).sqrt() / bin_hz;
                let (i, t) = (k.floor() as usize, k.fract());
                mag(i) * (1.0 - t) + mag(i + 1) * t
            };
            let db = 20.0 * (peak * norm).max(1e-9).log10();
            *o = ((db - FLOOR_DB) / -FLOOR_DB).clamp(0.0, 1.0);
        }
    }

    /// Lê o anel e atualiza `levels` com ataque rápido e queda suave. `playing`
    /// falso só deixa as barras caírem (pausado: nada novo no anel).
    pub fn update(&mut self, ring: &Ring, playing: bool) {
        let mut inst = std::mem::take(&mut self.levels);
        if playing {
            let mut samples = std::mem::take(&mut self.samples);
            let rate = ring.snapshot(&mut samples);
            let mut now = vec![0.0; inst.len()];
            self.bands_of(&samples, rate, &mut now);
            self.samples = samples;
            for (l, n) in inst.iter_mut().zip(now) {
                *l = if n > *l { *l + (n - *l) * 0.6 } else { (*l - 0.06).max(n) };
            }
        } else {
            for l in inst.iter_mut() {
                *l = (*l - 0.06).max(0.0);
            }
        }
        self.levels = inst;
    }

    /// Ainda há barra visível (para pedir mais um frame enquanto caem).
    pub fn active(&self) -> bool {
        self.levels.iter().any(|l| *l > 0.001)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(freq: f32, rate: u32, n: usize, amp: f32) -> Vec<f32> {
        (0..n).map(|i| amp * (2.0 * std::f32::consts::PI * freq * i as f32 / rate as f32).sin()).collect()
    }

    #[test]
    fn fft_finds_the_tone_bin() {
        let rate = 48_000;
        let mut re = sine(3_000.0, rate, FFT_N, 1.0);
        let mut im = vec![0.0; FFT_N];
        fft(&mut re, &mut im);
        let mags: Vec<f32> = (0..FFT_N / 2).map(|k| (re[k] * re[k] + im[k] * im[k]).sqrt()).collect();
        let peak = mags.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)).unwrap().0;
        let expected = (3_000.0 / (rate as f32 / FFT_N as f32)).round() as usize;
        assert!(peak.abs_diff(expected) <= 1, "pico no bin {peak}, esperado {expected}");
    }

    #[test]
    fn bands_peak_where_the_tone_is_and_silence_is_empty() {
        let mut a = Analyzer::new(24);
        let mut out = vec![0.0; 24];
        a.bands_of(&vec![0.0; FFT_N], 48_000, &mut out);
        assert!(out.iter().all(|v| *v == 0.0), "silêncio = barras vazias");
        for freq in [100.0, 1_000.0, 8_000.0] {
            a.bands_of(&sine(freq, 48_000, FFT_N, 0.5), 48_000, &mut out);
            let top = out.iter().enumerate().max_by(|x, y| x.1.total_cmp(y.1)).unwrap().0;
            let high = HIGH_HZ.min(24_000.0 * 0.95);
            let band = ((freq / LOW_HZ).ln() / (high / LOW_HZ).ln() * 24.0).floor() as usize;
            assert!(top.abs_diff(band) <= 1, "{freq} Hz: banda {top}, esperada {band}");
            assert!(out[top] > 0.8, "{freq} Hz a −6 dBFS quase cheia: {}", out[top]);
            assert!(out.iter().all(|v| v.is_finite() && (0.0..=1.0).contains(v)));
        }
    }

    #[test]
    fn ring_snapshot_returns_the_latest_samples() {
        let r = Ring::new();
        for i in 0..(RING * 2 + 3 * PUBLISH_EVERY) {
            r.write(i, i as f32);
        }
        let mut out = vec![0.0; 8];
        r.snapshot(&mut out);
        let last = (RING * 2 + 3 * PUBLISH_EVERY) as f32;
        assert_eq!(out, (0..8).map(|i| last - 8.0 + i as f32).collect::<Vec<_>>());
        // Valor hostil (NaN do decodificador) não vaza para a UI.
        r.write(RING * 3 - 1, f32::NAN);
        let mut one = vec![1.0; RING];
        r.snapshot(&mut one);
        assert!(one.iter().all(|v| v.is_finite()));
    }

    #[test]
    fn update_attacks_fast_and_falls_when_paused() {
        let r = Ring::new();
        r.set_rate(48_000);
        for (i, v) in sine(1_000.0, 48_000, RING, 0.5).into_iter().enumerate() {
            r.write(i, v);
        }
        let mut a = Analyzer::new(16);
        a.update(&r, true);
        let peak = a.levels.iter().copied().fold(0.0, f32::max);
        assert!(peak > 0.4, "ataque rápido: {peak}");
        for _ in 0..40 {
            a.update(&r, false);
        }
        assert!(!a.active(), "pausado: as barras descem até zero");
    }
}
