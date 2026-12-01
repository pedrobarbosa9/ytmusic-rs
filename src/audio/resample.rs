//! Reamostragem com estado contínuo (v1.5): interpolação cúbica de Hermite de
//! 4 pontos (Catmull-Rom) para converter 44,1 kHz (AAC-LC) ↔ 48 kHz (Opus,
//! dispositivos do Windows).
//!
//! Antes era linear: barata, mas abafa os agudos (resposta de um filtro
//! triangular) e espelha parte do conteúdo acima de ~10 kHz em imagens
//! audíveis. A Hermite custa ~12 multiplicações por frame estéreo (o callback
//! continua sem alocação nem bloqueio), é exata na mesma taxa (t = 0 devolve
//! a amostra original) e reduz o erro de interpolação de uma senoide em
//! ~35 dB a 1 kHz, ~18 dB a 5 kHz e ~9 dB a 10 kHz em relação à linear
//! (`resample_tests`).
//!
//! O estado (4 frames de histórico + fase) atravessa blocos e faixas, então a
//! troca gapless e a mudança de taxa entre faixas não geram cliques. Underrun
//! não perde nada: sem entrada, a fase fica parada até o próximo frame chegar.

/// Um frame estéreo.
pub type Frame = [f32; 2];

/// Interpolador cúbico de 4 pontos: saída entre `hist[1]` e `hist[2]` na fase
/// `frac` (0..1). Uso: enquanto [`Hermite::needs_input`], [`Hermite::push`] o
/// próximo frame da entrada; então [`Hermite::output`] com o passo
/// `taxa_entrada / taxa_saída`.
#[derive(Debug, Clone, Copy)]
pub struct Hermite {
    hist: [Frame; 4],
    frac: f64,
}

impl Default for Hermite {
    fn default() -> Self {
        Self::new()
    }
}

impl Hermite {
    /// Começa do silêncio (a saída tem rampa própria de 12 ms).
    pub const fn new() -> Self {
        Self { hist: [[0.0; 2]; 4], frac: 1.0 }
    }

    /// Começa exatamente em `a` (sem passar pelo silêncio): `a`, `b`, `c` são os
    /// três primeiros frames. Usado pela faixa que sai no crossfade, que já
    /// estava soando.
    pub const fn primed(a: Frame, b: Frame, c: Frame) -> Self {
        Self { hist: [a, a, b, c], frac: 0.0 }
    }

    /// Precisa de mais um frame de entrada antes da próxima saída?
    #[inline]
    pub fn needs_input(&self) -> bool {
        self.frac >= 1.0
    }

    /// Quantos frames de entrada faltam antes da próxima saída (0, 1 ou 2 entre
    /// 44,1 e 48 kHz): quem bufferiza precisa ter esses todos à mão, senão o que
    /// faltar entra como silêncio no meio do áudio.
    #[inline]
    pub fn pending_inputs(&self) -> usize {
        if self.frac >= 1.0 {
            self.frac.floor() as usize
        } else {
            0
        }
    }

    #[inline]
    pub fn push(&mut self, f: Frame) {
        self.hist = [self.hist[1], self.hist[2], self.hist[3], f];
        self.frac -= 1.0;
    }

    /// Próximo frame de saída e avanço da fase por `step` (= entrada/saída).
    #[inline]
    pub fn output(&mut self, step: f64) -> Frame {
        let t = self.frac as f32;
        let [a, b, c, d] = self.hist;
        let out = [hermite(a[0], b[0], c[0], d[0], t), hermite(a[1], b[1], c[1], d[1], t)];
        self.frac += step;
        out
    }
}

/// Catmull-Rom entre `x0` e `x1` (vizinhos `xm1` e `x2`), `t` em 0..1.
#[inline]
pub fn hermite(xm1: f32, x0: f32, x1: f32, x2: f32, t: f32) -> f32 {
    let c1 = 0.5 * (x1 - xm1);
    let c2 = xm1 - 2.5 * x0 + 2.0 * x1 - 0.5 * x2;
    let c3 = 0.5 * (x2 - xm1) + 1.5 * (x0 - x1);
    ((c3 * t + c2) * t + c1) * t + x0
}

#[cfg(test)]
mod resample_tests {
    use super::*;

    /// Reamostra `input` (mono duplicado) de `from` para `to` Hz entregando a
    /// entrada em blocos de `block` frames (como os `Chunk`s do decodificador).
    fn run(input: &[f32], from: u32, to: u32, block: usize) -> Vec<f32> {
        let mut r = Hermite::new();
        let step = from as f64 / to as f64;
        let mut out = Vec::new();
        let mut it = input.chunks(block).flat_map(|c| c.iter().copied());
        'outer: loop {
            while r.needs_input() {
                match it.next() {
                    Some(x) => r.push([x, x]),
                    None => break 'outer,
                }
            }
            let f = r.output(step);
            assert_eq!(f[0], f[1], "canais independentes e iguais para entrada igual");
            out.push(f[0]);
        }
        out
    }

    fn linear(input: &[f32], from: u32, to: u32) -> Vec<f32> {
        let step = from as f64 / to as f64;
        let mut out = Vec::new();
        let mut pos = 0.0f64;
        while (pos as usize) + 1 < input.len() {
            let i = pos as usize;
            let t = (pos - i as f64) as f32;
            out.push(input[i] + (input[i + 1] - input[i]) * t);
            pos += step;
        }
        out
    }

    fn sine(freq: f64, rate: u32, n: usize) -> Vec<f32> {
        (0..n).map(|i| (2.0 * std::f64::consts::PI * freq * i as f64 / rate as f64).sin() as f32).collect()
    }

    /// Erro RMS contra a senoide ideal na taxa de saída, com `delay` frames de
    /// entrada de atraso (o histórico de 4 pontos atrasa 2 frames).
    fn rms_error(out: &[f32], freq: f64, from: u32, to: u32, delay: f64) -> f64 {
        let skip = 64;
        let n = out.len() - 2 * skip;
        let sum: f64 = out[skip..skip + n]
            .iter()
            .enumerate()
            .map(|(k, &y)| {
                let t_in = (k + skip) as f64 * from as f64 / to as f64 - delay;
                let ideal = (2.0 * std::f64::consts::PI * freq * t_in / from as f64).sin();
                (y as f64 - ideal).powi(2)
            })
            .sum();
        (sum / n as f64).sqrt()
    }

    #[test]
    fn hermite_same_rate_is_bit_exact() {
        let input: Vec<f32> = (0..5000).map(|i| ((i * 7919) % 2001) as f32 / 1000.0 - 1.0).collect();
        let out = run(&input, 48_000, 48_000, 4096);
        // Atraso fixo de 2 frames (histórico); depois, cada amostra igual à original.
        assert_eq!(&out[2..], &input[..out.len() - 2]);
    }

    #[test]
    fn hermite_44k_to_48k_beats_linear() {
        // Ganho mínimo sobre a linear (dB) por frequência: medido ~35 / ~18 / ~9 dB.
        for (freq, min_db) in [(1_000.0, 30.0), (5_000.0, 15.0), (10_000.0, 6.0)] {
            let input = sine(freq, 44_100, 44_100 / 2);
            let cubic = rms_error(&run(&input, 44_100, 48_000, 4096), freq, 44_100, 48_000, 2.0);
            let lin = rms_error(&linear(&input, 44_100, 48_000), freq, 44_100, 48_000, 0.0);
            let db = 20.0 * (lin / cubic).log10();
            println!("{freq} Hz: cúbica {cubic:.2e} × linear {lin:.2e} ({db:.1} dB)");
            assert!(db >= min_db, "{freq} Hz: cúbica só {db:.1} dB melhor que a linear");
        }
        // 1 kHz: praticamente transparente (< -70 dBFS de erro).
        let input = sine(1_000.0, 44_100, 22_050);
        let e = rms_error(&run(&input, 44_100, 48_000, 4096), 1_000.0, 44_100, 48_000, 2.0);
        assert!(e < 3e-4, "erro {e}");
    }

    #[test]
    fn hermite_48k_to_44k_and_block_boundaries() {
        let input = sine(2_000.0, 48_000, 24_000);
        let whole = run(&input, 48_000, 44_100, input.len());
        // Blocos pequenos e irregulares (como pedaços da rede): mesma saída, sem clique na emenda.
        let chunked = run(&input, 48_000, 44_100, 37);
        assert_eq!(whole, chunked, "estado contínuo entre blocos");
        assert!(rms_error(&whole, 2_000.0, 48_000, 44_100, 2.0) < 1e-3);
        let n = (24_000.0 * 44_100.0 / 48_000.0) as usize;
        assert!(whole.len().abs_diff(n) <= 4, "{} frames de saída para {n} esperados", whole.len());
    }

    /// `pending_inputs` diz exatamente quantos `push` a próxima saída consome.
    #[test]
    fn hermite_pending_inputs_matches_pushes() {
        for step in [48_000.0 / 44_100.0, 44_100.0 / 48_000.0, 1.0, 2.5] {
            let mut r = Hermite::primed([0.0; 2], [0.0; 2], [0.0; 2]);
            for _ in 0..1000 {
                let want = r.pending_inputs();
                let mut pushed = 0;
                while r.needs_input() {
                    r.push([1.0; 2]);
                    pushed += 1;
                }
                assert_eq!(pushed, want, "passo {step}");
                r.output(step);
            }
        }
    }

    #[test]
    fn hermite_primed_starts_on_the_first_frame_and_stays_bounded() {
        let mut r = Hermite::primed([0.5, -0.5], [0.6, -0.6], [0.7, -0.7]);
        assert!(!r.needs_input());
        assert_eq!(r.output(0.9), [0.5, -0.5], "continua exatamente de onde a faixa estava");
        // Pior caso de quadrada cheia: o excesso da cúbica é pequeno (o limitador da saída segura).
        let mut r = Hermite::new();
        let mut peak = 0.0f32;
        for i in 0..20_000 {
            while r.needs_input() {
                let x = if (i / 3) % 2 == 0 { 1.0 } else { -1.0 };
                r.push([x, x]);
            }
            let f = r.output(44_100.0 / 48_000.0);
            assert!(f[0].is_finite());
            peak = peak.max(f[0].abs());
        }
        assert!(peak <= 1.3, "pico {peak}");
    }
}
