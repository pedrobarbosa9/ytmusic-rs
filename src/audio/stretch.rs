//! v2.0 (protótipo medido): mudança de velocidade **com o tom preservado** por WSOLA
//! (Waveform Similarity Overlap-Add, Verhelst & Roelands 1993) — implementação
//! própria, sem dependência nova, sem alocação depois de criado e com custo por
//! frame limitado (pronta para o callback da saída).
//!
//! Hoje a velocidade (v1.6) muda o passo do reamostrador: 1,5× sobe o tom em 7
//! semitons (podcast "de esquilo"). O WSOLA corta a entrada em janelas de
//! [`WINDOW_MS`] e as sobrepõe (Hann, 50%) com um passo de saída fixo, andando na
//! entrada `velocidade ×` esse passo; cada janela é deslocada até ±[`TOLERANCE_MS`]
//! para a posição em que mais se parece com a continuação natural da anterior
//! (correlação cruzada dos dois canais numa versão decimada do sinal, refinada na
//! taxa cheia), o que evita cancelamento de fase. Os dois canais entram na
//! correlação separados (não L+R): conteúdo em antifase (L = −R, comum em pads
//! largos e gravações antigas) zerava a soma e a busca escolhia ao acaso. Resultado: duração ÷ velocidade e frequências
//! intactas. Ótimo para fala; em música polifônica ainda há leve "eco" de
//! transientes (limite conhecido do método; um vocoder de fase como o Signalsmith
//! Stretch soa melhor em música, mas é C++ e mais caro).
//!
//! Medições e decisão: `docs/v2/relatorio-2.0.md` (o teste
//! `v20_wsola_preserves_pitch_where_resampling_does_not` é a comparação objetiva;
//! custo medido em release: ~0,44% de um núcleo de 0,75× a 2×). No app: opção
//! "Preservar o tom ao mudar a velocidade" (**ligada por padrão** desde o fechamento
//! da 2.0), aplicada pelo `Consumer` da saída entre a entrada e o reamostrador, só
//! com velocidade ≠ 1× — em 1× o áudio nem passa por aqui.
//!
//! Entrar e sair do processador não deixa marca: [`Wsola::reset`] recomeça com uma
//! janela "virtual" já sobreposta (a saída começa igual à entrada, sem fade-in nem
//! descarte) e [`Wsola::leave`]/[`Wsola::drain`] devolvem o resto da janela atual e
//! depois a entrada guardada a partir da continuação natural (nada se perde nem
//! se repete na volta para 1×).

/// Janela de análise (fala: 20–40 ms; 40 ms cobre bem vozes graves e música).
pub const WINDOW_MS: f32 = 40.0;
/// Deslocamento máximo procurado para cada janela.
pub const TOLERANCE_MS: f32 = 10.0;
/// Decimação da busca grossa (a correlação roda em 1/4 das amostras).
const DECIMATE: usize = 4;

pub type Frame = [f32; 2];

/// Processador WSOLA estéreo em fluxo: entra PCM na taxa da faixa, sai PCM na
/// mesma taxa com a duração dividida pela velocidade.
pub struct Wsola {
    n: usize,
    hop: usize,
    tol: usize,
    window: Vec<f32>,
    /// Entrada guardada (`base` = índice absoluto do 1º elemento).
    input: Vec<Frame>,
    base: u64,
    /// Fim do que já entrou (índice absoluto).
    end: u64,
    /// Posição nominal da próxima janela na entrada (absoluta, fracionária).
    nominal: f64,
    /// Onde a janela anterior começou de fato (para a continuação natural).
    prev: Option<u64>,
    /// Soma sobreposta das janelas e quanto dela já está pronto para sair.
    acc: Vec<Frame>,
    ready: usize,
    out_pos: usize,
    /// Referência da correlação (estéreo decimado), alocada uma vez.
    scratch_a: Vec<Frame>,
    /// A janela "virtual" do recomeço ainda precisa somar a metade final dela.
    tail: bool,
    /// Saindo para 1×: próximo frame cru da entrada a devolver (absoluto).
    drain_at: Option<u64>,
    /// Fim da entrada (fim da fila): até onde completar com silêncio.
    finish_at: Option<u64>,
}

impl Wsola {
    pub fn new(rate: u32) -> Self {
        let rate = rate.max(8000) as f32;
        let mut n = (rate * WINDOW_MS / 1000.0) as usize;
        n += n % 2; // par: hop = n/2 exato
        let hop = n / 2;
        let tol = (rate * TOLERANCE_MS / 1000.0) as usize;
        // Hann periódica: soma constante (= 1) com 50% de sobreposição.
        let window = (0..n).map(|i| 0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / n as f32).cos()).collect();
        let cap = n * 3 + tol * 4 + 16;
        let mut w = Self {
            n,
            hop,
            tol,
            window,
            input: Vec::with_capacity(cap),
            base: 0,
            end: 0,
            nominal: 0.0,
            prev: None,
            acc: vec![[0.0; 2]; n],
            ready: 0,
            out_pos: 0,
            scratch_a: vec![[0.0; 2]; n / DECIMATE + 1],
            tail: false,
            drain_at: None,
            finish_at: None,
        };
        w.reset();
        w
    }

    /// Recomeça (seek, faixa nova, saída de 1×). A entrada nova entra em `hop`, logo
    /// depois de uma janela "virtual" em 0 cuja metade final é a própria entrada: a
    /// 1ª janela real é a continuação exata dela (correlação máxima em `hop`), então a
    /// saída começa igual à entrada — sem o fade-in de meia janela nem os
    /// [`TOLERANCE_MS`] iniciais descartados — e a velocidade vale a partir da 2ª.
    pub fn reset(&mut self) {
        let hop = self.hop as u64;
        self.input.clear();
        self.base = hop;
        self.end = hop;
        self.nominal = hop as f64;
        self.prev = Some(0);
        self.tail = true;
        self.drain_at = None;
        self.finish_at = None;
        self.acc.iter_mut().for_each(|f| *f = [0.0; 2]);
        self.ready = 0;
        self.out_pos = 0;
    }

    /// Volta para 1×: daqui em diante [`Wsola::drain`] devolve o que falta da janela
    /// atual e depois a entrada guardada a partir da continuação natural dela.
    pub fn leave(&mut self) {
        self.drain_at = Some(self.prev.map_or(self.base, |p| p + self.hop as u64));
    }

    /// Quantos frames da entrada já entraram mas ainda não saíram (para a posição
    /// informada não correr à frente do que se ouve: ~30–90 ms conforme a velocidade).
    pub fn lookahead(&self) -> u64 {
        // Antes da 1ª janela real, o próximo a tocar é o 1º frame que entrou (`hop`).
        let heard = if self.tail { self.hop as u64 } else { self.prev.map_or(self.base, |p| p + self.out_pos as u64) };
        self.end.saturating_sub(heard)
    }

    /// Não vem mais entrada (fim da fila): [`Wsola::pull_finishing`] completa com
    /// silêncio até o que entrou sair inteiro, na velocidade certa.
    pub fn finish(&mut self) {
        self.finish_at.get_or_insert(self.end);
    }

    /// Como [`Wsola::pull`], mas depois de [`Wsola::finish`] alimenta silêncio até a
    /// última janela passar do fim da entrada; `None` = acabou de vez.
    pub fn pull_finishing(&mut self, speed: f32) -> Option<Frame> {
        loop {
            if let Some(f) = self.pull(speed) {
                return Some(f);
            }
            let fin = self.finish_at?;
            if self.nominal >= fin as f64 {
                self.finish_at = None;
                return None;
            }
            self.push([0.0; 2]);
        }
    }

    /// Próximo frame da saída para 1× (depois de [`Wsola::leave`]), ou `None` quando
    /// não sobra nada guardado — aí a entrada volta a vir direto do bloco.
    pub fn drain(&mut self) -> Option<Frame> {
        if self.out_pos < self.ready {
            let f = self.acc[self.out_pos];
            self.out_pos += 1;
            return Some(f);
        }
        let at = self.drain_at?;
        if at >= self.end {
            self.drain_at = None;
            return None;
        }
        self.drain_at = Some(at + 1);
        Some(self.at(at))
    }

    pub fn push(&mut self, f: Frame) {
        self.input.push(f);
        self.end += 1;
    }

    #[inline]
    fn at(&self, abs: u64) -> Frame {
        abs.checked_sub(self.base).and_then(|i| self.input.get(i as usize)).copied().unwrap_or([0.0; 2])
    }

    /// Correlação normalizada (estéreo decimado) entre a referência em `scratch_a` e
    /// a janela que começa em `start`.
    fn score(&self, start: u64) -> f32 {
        let m = self.n / DECIMATE;
        let (mut dot, mut energy) = (0.0f32, 1e-9f32);
        for k in 0..m {
            let f = self.at(start + (k * DECIMATE) as u64);
            let a = self.scratch_a[k];
            dot += a[0] * f[0] + a[1] * f[1];
            energy += f[0] * f[0] + f[1] * f[1];
        }
        dot / energy.sqrt()
    }

    /// Escolhe o início da próxima janela (nominal ± tolerância) e a soma à saída.
    fn next_window(&mut self, speed: f32) {
        let nominal = self.nominal.round() as u64;
        let start = match self.prev {
            None => nominal,
            Some(p) => {
                // Referência: a continuação natural da janela anterior.
                let reference = p + self.hop as u64;
                let m = self.n / DECIMATE;
                for k in 0..m {
                    self.scratch_a[k] = self.at(reference + (k * DECIMATE) as u64);
                }
                let lo = nominal.saturating_sub(self.tol as u64).max(self.base);
                let hi = nominal + self.tol as u64;
                // Busca grossa a cada DECIMATE amostras, depois refinamento ±DECIMATE.
                let (mut best, mut best_s) = (nominal, f32::MIN);
                let mut s = lo;
                while s <= hi {
                    let v = self.score(s);
                    if v > best_s {
                        best_s = v;
                        best = s;
                    }
                    s += DECIMATE as u64;
                }
                let (rlo, rhi) = (best.saturating_sub(DECIMATE as u64).max(lo), (best + DECIMATE as u64).min(hi));
                for s in rlo..=rhi {
                    let v = self.score(s);
                    if v > best_s {
                        best_s = v;
                        best = s;
                    }
                }
                best
            }
        };
        // Desloca a saída já entregue e soma a janela nova.
        self.acc.copy_within(self.hop.., 0);
        for f in &mut self.acc[self.n - self.hop..] {
            *f = [0.0; 2];
        }
        if std::mem::take(&mut self.tail) {
            // Metade final da janela virtual do recomeço (ver `reset`).
            for i in 0..self.hop {
                let x = self.at((self.hop + i) as u64);
                let w = self.window[self.hop + i];
                self.acc[i][0] += x[0] * w;
                self.acc[i][1] += x[1] * w;
            }
        }
        for i in 0..self.n {
            let x = self.at(start + i as u64);
            let w = self.window[i];
            self.acc[i][0] += x[0] * w;
            self.acc[i][1] += x[1] * w;
        }
        self.ready = self.hop;
        self.out_pos = 0;
        self.prev = Some(start);
        self.nominal += self.hop as f64 * speed.clamp(0.25, 4.0) as f64;
        // Esquece a entrada que nenhuma janela futura vai ler.
        let keep_from = (start + self.hop as u64).min(self.nominal as u64).saturating_sub(self.tol as u64 + 1);
        if keep_from > self.base {
            let drop = ((keep_from - self.base) as usize).min(self.input.len());
            self.input.drain(..drop);
            self.base += drop as u64;
        }
    }

    /// Próximo frame de saída, ou `None` se precisa de mais entrada (`push`).
    pub fn pull(&mut self, speed: f32) -> Option<Frame> {
        if self.out_pos < self.ready {
            let f = self.acc[self.out_pos];
            self.out_pos += 1;
            return Some(f);
        }
        // v2.1.2: abaixo de 1×, a continuação natural da janela anterior (a referência da
        // busca) termina depois da janela nominal. Sem esperar por ela, até ¼ da referência
        // a 0,5× vinha zerado e a correlação escolhia a emenda com dados que não existiam.
        let reference = self.prev.map_or(0, |p| p + (self.hop + self.n) as u64);
        if (self.end as f64) < (self.nominal + (self.n + self.tol) as f64).max(reference as f64) {
            return None;
        }
        self.next_window(speed);
        let f = self.acc[0];
        self.out_pos = 1;
        Some(f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48_000;

    fn sine(freq: f32, secs: f32) -> Vec<Frame> {
        (0..(RATE as f32 * secs) as usize)
            .map(|i| {
                let v = (2.0 * std::f32::consts::PI * freq * i as f32 / RATE as f32).sin() * 0.5;
                [v, v]
            })
            .collect()
    }

    /// Processa tudo e, no fim, completa com silêncio até o que ficou guardado sair
    /// (como o `Consumer` no fim da fila); a saída tem ~meia janela de silêncio no fim.
    fn stretch(input: &[Frame], speed: f32) -> Vec<Frame> {
        let mut w = Wsola::new(RATE);
        let mut out = Vec::new();
        let mut it = input.iter();
        loop {
            match w.pull(speed) {
                Some(f) => out.push(f),
                None => match it.next() {
                    Some(f) => w.push(*f),
                    None => break,
                },
            }
        }
        w.finish();
        while let Some(f) = w.pull_finishing(speed) {
            out.push(f);
        }
        out
    }

    /// Frequência pelo número de cruzamentos de zero (subindo) no trecho estável.
    fn freq(sig: &[Frame]) -> f32 {
        let s = &sig[sig.len() / 5..sig.len() * 4 / 5];
        let ups = s.windows(2).filter(|w| w[0][0] <= 0.0 && w[1][0] > 0.0).count();
        ups as f32 * RATE as f32 / s.len() as f32
    }

    /// O método atual (passo do reamostrador × velocidade) num sinal: o tom sobe
    /// junto (é o que a v1.6 faz no `Consumer`).
    fn resample_speed(input: &[Frame], speed: f32) -> Vec<Frame> {
        let mut out = Vec::new();
        let mut pos = 0.0f64;
        while (pos as usize) + 1 < input.len() {
            let i = pos as usize;
            let t = (pos - i as f64) as f32;
            out.push([input[i][0] + (input[i + 1][0] - input[i][0]) * t, 0.0]);
            pos += speed as f64;
        }
        out
    }

    /// Comparação objetiva: a 1,5× e a 0,75×, o WSOLA mantém 440 Hz (±1%) e a
    /// duração vira ÷ velocidade (±2%); o método atual entrega a duração certa mas
    /// leva o tom a 660 Hz / 330 Hz.
    #[test]
    fn v20_wsola_preserves_pitch_where_resampling_does_not() {
        let input = sine(440.0, 4.0);
        for speed in [1.5f32, 0.75, 2.0] {
            let out = stretch(&input, speed);
            let ratio = out.len() as f32 / input.len() as f32;
            assert!((ratio - 1.0 / speed).abs() < 0.02 / speed, "{speed}×: duração {ratio:.3} (esperado {:.3})", 1.0 / speed);
            let f = freq(&out);
            assert!((f - 440.0).abs() < 4.4, "{speed}×: WSOLA saiu em {f:.1} Hz");
            assert!(out.iter().all(|s| s[0].is_finite() && s[0].abs() <= 0.51), "sem estouro nem NaN");
            let old = freq(&resample_speed(&input, speed));
            assert!((old - 440.0 * speed).abs() < 440.0 * speed * 0.01, "{speed}×: o método atual muda o tom para {old:.1} Hz");
        }
    }

    /// Fala sintética (portadora com envelope de sílabas de 5 Hz): o envelope
    /// acelera e a portadora fica; a energia se mantém (sem cancelamento de fase).
    #[test]
    fn v20_wsola_keeps_energy_on_speech_like_signal() {
        let input: Vec<Frame> = (0..RATE as usize * 3)
            .map(|i| {
                let t = i as f32 / RATE as f32;
                let env = 0.5 + 0.5 * (2.0 * std::f32::consts::PI * 5.0 * t).sin();
                let v = env * ((2.0 * std::f32::consts::PI * 180.0 * t).sin() + 0.4 * (2.0 * std::f32::consts::PI * 540.0 * t).sin()) * 0.4;
                [v, v * 0.8]
            })
            .collect();
        let rms = |s: &[Frame]| (s.iter().map(|f| f[0] * f[0]).sum::<f32>() / s.len() as f32).sqrt();
        let out = stretch(&input, 1.5);
        let r = rms(&out[out.len() / 10..out.len() * 9 / 10]) / rms(&input);
        assert!((0.85..1.15).contains(&r), "energia {r:.2}× a original");
    }

    /// Fechamento da 2.0: recomeço e saída contínuos. A 1× a saída do WSOLA é a
    /// própria entrada desde o 1º frame (sem fade-in nem descarte), e `leave` +
    /// `drain` devolvem exatamente o resto: nada some nem se repete.
    #[test]
    fn v20_wsola_restart_and_leave_are_continuous() {
        let input = sine(440.0, 1.0);
        let mut w = Wsola::new(RATE);
        let mut out = Vec::new();
        let mut fed = 0;
        while out.len() < 20_000 {
            match w.pull(1.0) {
                Some(f) => out.push(f),
                None => {
                    w.push(input[fed]);
                    fed += 1;
                }
            }
        }
        let err = out.iter().zip(&input).map(|(a, b)| (a[0] - b[0]).abs()).fold(0.0f32, f32::max);
        assert!(err < 1e-5, "1× = a entrada desde o começo (erro {err})");
        w.leave();
        while let Some(f) = w.drain() {
            out.push(f);
        }
        assert_eq!(out.len(), fed, "a saída devolve tudo o que entrou, nem mais nem menos");
        let err = out.iter().zip(&input).map(|(a, b)| (a[0] - b[0]).abs()).fold(0.0f32, f32::max);
        assert!(err < 1e-5, "sem salto na volta para 1× (erro {err})");
        // Depois de 1,5×, a volta continua de onde a janela parou: sem degrau.
        let mut w = Wsola::new(RATE);
        let mut out = Vec::new();
        let mut it = input.iter();
        while out.len() < 12_000 {
            match w.pull(1.5) {
                Some(f) => out.push(f),
                None => w.push(*it.next().unwrap()),
            }
        }
        w.leave();
        while let Some(f) = w.drain() {
            out.push(f);
        }
        out.extend(it.copied());
        let step = out.windows(2).map(|p| (p[1][0] - p[0][0]).abs()).fold(0.0f32, f32::max);
        let natural = 2.0 * std::f32::consts::PI * 440.0 / RATE as f32 * 0.5;
        assert!(step < natural * 1.5, "degrau {step} (o seno anda até {natural} por amostra)");
    }

    /// v2.1.2: abaixo de 1×, a continuação natural da janela anterior (a referência da
    /// correlação) passa do fim da janela nominal. O `pull` esperava só a nominal, e o
    /// fim da referência vinha zerado: a busca comparava com um trecho em silêncio.
    #[test]
    fn v212_wsola_never_correlates_with_missing_input() {
        for input in [percussion(2.0), voice(2.0), sine(440.0, 2.0)] {
            for speed in [0.5f32, 0.6, 0.75, 0.9, 1.0, 1.5] {
                let mut w = Wsola::new(RATE);
                let mut it = input.iter();
                let mut windows = 0;
                loop {
                    let (prev, due) = (w.prev, w.out_pos >= w.ready);
                    match w.pull(speed) {
                        Some(_) if due => {
                            windows += 1;
                            let last = prev.unwrap() + (w.hop + (w.n / DECIMATE - 1) * DECIMATE) as u64;
                            assert!(last < w.end, "{speed}×, janela {windows}: lê até {last}, só entrou até {}", w.end);
                        }
                        Some(_) => {}
                        None => match it.next() {
                            Some(f) => w.push(*f),
                            None => break,
                        },
                    }
                }
                assert!(windows > 50);
            }
        }
    }

    // ---- Investigação de qualidade (fechamento da 2.0) ----------------------

    fn rms(sig: &[Frame], ch: usize) -> f32 {
        (sig.iter().map(|f| f[ch] * f[ch]).sum::<f32>() / sig.len().max(1) as f32).sqrt()
    }

    /// Fração da energia do canal a até ±2 bins (±23 Hz) das frequências esperadas,
    /// em quadros de 85 ms com janela de Hann (Parseval): 1 = só as notas originais.
    /// Quadros curtos medem o que se ouve (tom e "sujeira" espectral) sem punir a
    /// deriva lenta de fase entre emendas, que um Goertzel na faixa inteira puniria.
    fn fidelity(sig: &[Frame], ch: usize, freqs: &[f32]) -> f32 {
        const N: usize = 4096;
        let bin = RATE as f32 / N as f32;
        let win: Vec<f32> = (0..N).map(|i| 0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / N as f32).cos()).collect();
        let mut bins: Vec<usize> = freqs
            .iter()
            .flat_map(|&f| {
                let k = (f / bin).round() as i64;
                (k - 2..=k + 2).filter(|&k| k > 0).map(|k| k as usize)
            })
            .collect();
        bins.sort_unstable();
        bins.dedup();
        let (mut band, mut total) = (0.0f64, 0.0f64);
        for frame in sig.as_chunks::<N>().0 {
            let x: Vec<f64> = frame.iter().zip(&win).map(|(f, w)| (f[ch] * w) as f64).collect();
            total += x.iter().map(|v| v * v).sum::<f64>() * N as f64;
            for &k in &bins {
                let w = 2.0 * std::f64::consts::PI * k as f64 / N as f64;
                let c = 2.0 * w.cos();
                let (mut s1, mut s2) = (0.0f64, 0.0f64);
                for v in &x {
                    let s0 = v + c * s1 - s2;
                    s2 = s1;
                    s1 = s0;
                }
                band += 2.0 * (s1 * s1 + s2 * s2 - c * s1 * s2);
            }
        }
        (band / total.max(1e-12)) as f32
    }

    /// f0 por autocorrelação normalizada (60–500 Hz), em Hz.
    fn f0(sig: &[Frame]) -> f32 {
        let x: Vec<f32> = sig.iter().map(|f| f[0] + f[1]).collect();
        let n = x.len().min(RATE as usize / 2);
        let x = &x[..n];
        let (mut best, mut best_lag) = (f32::MIN, 1usize);
        for lag in (RATE / 500) as usize..=(RATE / 60) as usize {
            let (mut d, mut e) = (0.0f32, 1e-9f32);
            for i in 0..n - lag {
                d += x[i] * x[i + lag];
                e += x[i + lag] * x[i + lag];
            }
            let v = d / e.sqrt();
            if v > best {
                best = v;
                best_lag = lag;
            }
        }
        RATE as f32 / best_lag as f32
    }

    /// Ataques: subidas do envelope (1 ms) acima de metade do pico, com 60 ms de
    /// intervalo mínimo — ataques duplicados ("eco") aparecem como contagem extra.
    fn onsets(sig: &[Frame]) -> usize {
        let env: Vec<f32> = sig.chunks(48).map(|c| c.iter().map(|f| f[0].abs()).fold(0.0, f32::max)).collect();
        let peak = env.iter().copied().fold(0.0, f32::max);
        let (mut n, mut last) = (0, -1000i64);
        for i in 1..env.len() {
            if env[i] > peak * 0.5 && env[i - 1] <= peak * 0.5 && i as i64 - last >= 60 {
                n += 1;
                last = i as i64;
            }
        }
        n
    }

    fn tone(freqs: &[(f32, f32)], secs: f32, right: impl Fn(f32) -> f32) -> Vec<Frame> {
        (0..(RATE as f32 * secs) as usize)
            .map(|i| {
                let t = i as f32 / RATE as f32;
                let v: f32 = freqs.iter().map(|&(f, a)| a * (2.0 * std::f32::consts::PI * f * t).sin()).sum();
                [v, right(v)]
            })
            .collect()
    }

    /// Ataques a cada 250 ms: "clique" com ressonância de 2 kHz e bumbo de 60 Hz +
    /// ruído (caixa) que decaem — o caso difícil do WSOLA.
    fn percussion(secs: f32) -> Vec<Frame> {
        let mut seed = 0x2545_f491u32;
        (0..(RATE as f32 * secs) as usize)
            .map(|i| {
                let t = (i % (RATE as usize / 4)) as f32 / RATE as f32;
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                let noise = seed as f32 / u32::MAX as f32 * 2.0 - 1.0;
                let kick = (2.0 * std::f32::consts::PI * 60.0 * t).sin() * (-t / 0.08).exp();
                let snare = noise * (-t / 0.03).exp() * 0.5;
                let click = (2.0 * std::f32::consts::PI * 2000.0 * t).sin() * (-t / 0.005).exp();
                let v = (kick + snare + click) * 0.3;
                [v, v]
            })
            .collect()
    }

    /// Voz sintética: f0 140 Hz com harmônicos em formantes e sílabas de 4 Hz.
    fn voice(secs: f32) -> Vec<Frame> {
        (0..(RATE as f32 * secs) as usize)
            .map(|i| {
                let t = i as f32 / RATE as f32;
                let env = (0.5 + 0.5 * (2.0 * std::f32::consts::PI * 4.0 * t).sin()).powf(0.7);
                let v: f32 = (1..=12)
                    .map(|h| {
                        let f = 140.0 * h as f32;
                        let formant = (-((f - 500.0) / 300.0).powi(2)).exp() + 0.6 * (-((f - 1500.0) / 400.0).powi(2)).exp() + 0.05;
                        formant * (2.0 * std::f32::consts::PI * f * t).sin()
                    })
                    .sum::<f32>()
                    * env
                    * 0.25;
                [v, v]
            })
            .collect()
    }

    struct Row {
        dur: f32,
        energy_db: f32,
        detail: String,
    }

    fn measure(input: &[Frame], speed: f32, kind: &str) -> Row {
        let out = stretch(input, speed);
        let dur = out.len() as f32 / input.len() as f32 * speed;
        let mid = |s: &[Frame]| s[s.len() / 5..s.len() * 4 / 5].to_vec();
        let (i, o) = (mid(input), mid(&out));
        let energy_db = 20.0 * ((rms(&o, 0) + rms(&o, 1)) / (rms(&i, 0) + rms(&i, 1)).max(1e-9)).log10();
        let detail = match kind {
            "voz" => {
                let (a, b) = (f0(&i), f0(&o));
                format!("f0 {b:.1} Hz ({:+.0} cents)", 1200.0 * (b / a).log2())
            }
            "acorde" => format!("fidelidade {:.3}", fidelity(&o, 0, &[220.0, 277.18, 329.63])),
            "graves" => format!("fidelidade {:.3}", fidelity(&o, 0, &[41.2, 55.0, 82.4])),
            "agudos" => format!("fidelidade {:.3}", fidelity(&o, 0, &[8000.0, 12000.0])),
            "percussão" => format!("ataques {} de {}", onsets(&out), onsets(input)),
            "estéreo" => format!("L {:.3} · R {:.3}", fidelity(&o, 0, &[440.0]), fidelity(&o, 1, &[660.0])),
            "antifase" => format!("fidelidade {:.3}, L+R {:.4}", fidelity(&o, 0, &[440.0, 550.0]), rms(&o.iter().map(|f| [f[0] + f[1], 0.0]).collect::<Vec<_>>(), 0)),
            _ => format!("fidelidade {:.3}", fidelity(&o, 0, &[440.0])),
        };
        Row { dur, energy_db, detail }
    }

    fn corpus() -> Vec<(&'static str, Vec<Frame>)> {
        vec![
            ("voz", voice(4.0)),
            ("mono", tone(&[(440.0, 0.5)], 4.0, |v| v)),
            ("acorde", tone(&[(220.0, 0.2), (277.18, 0.2), (329.63, 0.2)], 4.0, |v| v)),
            ("graves", tone(&[(41.2, 0.3), (55.0, 0.3), (82.4, 0.2)], 4.0, |v| v)),
            ("agudos", tone(&[(8000.0, 0.3), (12000.0, 0.2)], 4.0, |v| v)),
            ("percussão", percussion(4.0)),
            (
                "estéreo",
                (0..RATE as usize * 4)
                    .map(|i| {
                        let t = i as f32 / RATE as f32;
                        [(2.0 * std::f32::consts::PI * 440.0 * t).sin() * 0.4, (2.0 * std::f32::consts::PI * 660.0 * t).sin() * 0.4]
                    })
                    .collect(),
            ),
            ("antifase", tone(&[(440.0, 0.3), (550.0, 0.2)], 4.0, |v| -v)),
        ]
    }

    pub(super) const SPEEDS: [f32; 7] = [0.5, 0.75, 1.0, 1.25, 1.5, 1.75, 2.0];

    /// Garantias objetivas em todas as velocidades da barra e em todo o corpus:
    /// duração ÷ velocidade (±2%), energia ±1,5 dB, tom e conteúdo preservados
    /// (f0 ±15 cents; ≥ 90% da energia nas frequências originais nos sinais
    /// tonais, inclusive graves, agudos, estéreo diferente por lado e antifase) e
    /// ataques de percussão sem duplicar acima de 1,5× a contagem esperada.
    #[test]
    fn v20_wsola_quality_holds_across_speeds_and_content() {
        for (kind, input) in corpus() {
            for speed in SPEEDS {
                let r = measure(&input, speed, kind);
                assert!((r.dur - 1.0).abs() < 0.02, "{kind} {speed}×: duração ×{:.3}", r.dur);
                assert!(r.energy_db.abs() < 1.5, "{kind} {speed}×: energia {:+.2} dB", r.energy_db);
                let out = stretch(&input, speed);
                let mid = &out[out.len() / 5..out.len() * 4 / 5];
                match kind {
                    "voz" => {
                        let c = 1200.0 * (f0(mid) / f0(&input[input.len() / 5..])).log2();
                        assert!(c.abs() < 15.0, "voz {speed}×: {c:+.0} cents");
                    }
                    "percussão" => {
                        let (want, got) = (onsets(&input) as f32, onsets(&out) as f32);
                        assert!(got <= want * 1.5 && got >= want * 0.75, "percussão {speed}×: {got} ataques para {want}");
                    }
                    "acorde" => assert!(fidelity(mid, 0, &[220.0, 277.18, 329.63]) > 0.9, "acorde {speed}×: {}", r.detail),
                    "graves" => assert!(fidelity(mid, 0, &[41.2, 55.0, 82.4]) > 0.9, "graves {speed}×: {}", r.detail),
                    "agudos" => assert!(fidelity(mid, 0, &[8000.0, 12000.0]) > 0.9, "agudos {speed}×: {}", r.detail),
                    "estéreo" => {
                        assert!(fidelity(mid, 0, &[440.0]) > 0.9 && fidelity(mid, 1, &[660.0]) > 0.9, "estéreo {speed}×: {}", r.detail)
                    }
                    "antifase" => assert!(fidelity(mid, 0, &[440.0, 550.0]) > 0.9, "antifase {speed}×: {}", r.detail),
                    _ => assert!(fidelity(mid, 0, &[440.0]) > 0.9, "{kind} {speed}×: {}", r.detail),
                }
            }
        }
    }

    /// Tabela completa (WSOLA × o modo tradicional), para o relatório:
    /// `cargo test --release live_wsola_quality -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_wsola_quality() {
        println!("| conteúdo | velocidade | duração | energia | WSOLA | tradicional (reamostrar) |");
        println!("|---|---|---|---|---|---|");
        for (kind, input) in corpus() {
            for speed in SPEEDS {
                let r = measure(&input, speed, kind);
                println!(
                    "| {kind} | {speed}× | ×{:.3} | {:+.2} dB | {} | tom {:+.0} cents |",
                    r.dur,
                    r.energy_db,
                    r.detail,
                    1200.0 * speed.log2()
                );
            }
        }
    }

    /// Custo: medido em release por `cargo test --release live_wsola_cost -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_wsola_cost() {
        let input = sine(440.0, 60.0);
        for speed in [0.5f32, 0.75, 1.25, 1.5, 1.75, 2.0] {
            let t0 = std::time::Instant::now();
            let out = stretch(&input, speed);
            let el = t0.elapsed();
            let audio = out.len() as f64 / RATE as f64;
            println!("{speed}×: {:.1} s de áudio de saída em {:.1} ms → {:.2}% de um núcleo", audio, el.as_secs_f64() * 1000.0, el.as_secs_f64() / audio * 100.0);
        }
    }
}
