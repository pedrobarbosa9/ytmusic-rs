//! Equalizador gráfico de 10 bandas + pré-amplificação, aplicado no callback de
//! saída (`output::Consumer`) depois da reamostragem e antes do volume/limitador.
//!
//! Cada banda é um biquad "peaking" (RBJ Audio EQ Cookbook) em forma direta
//! transposta II, com estado por canal. Ganhos guardados em décimos de dB
//! (inteiros: `Settings` continua `Eq`) e sempre limitados a ±12 dB; bandas
//! acima de 0,45 × taxa de amostragem são ignoradas (um 16 kHz a 32 kHz seria
//! instável). Saída não finita (NaN/Inf) zera o estado e devolve a entrada.

/// Centros das bandas (Hz), como nos equalizadores ISO de 10 bandas.
pub const BANDS: [u32; 10] = [31, 62, 125, 250, 500, 1000, 2000, 4000, 8000, 16000];
/// Limite de cada banda e da pré-amplificação, em décimos de dB.
pub const MAX_TENTHS: i16 = 120;
/// Q de ~1 oitava (banda vizinha a 1 oitava, curva contínua sem buracos).
const Q: f64 = 1.41;

/// Configuração do equalizador (décimos de dB).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EqSettings {
    pub enabled: bool,
    pub preamp: i16,
    pub bands: [i16; 10],
}

impl EqSettings {
    /// Sem efeito audível (desligado ou tudo em 0 dB): o filtro nem roda.
    pub fn is_bypass(&self) -> bool {
        !self.enabled || (self.preamp == 0 && self.bands.iter().all(|&b| b == 0))
    }

    /// Valores dentro dos limites (dados vindos do banco ou da UI).
    pub fn clamped(mut self) -> Self {
        self.preamp = self.preamp.clamp(-MAX_TENTHS, MAX_TENTHS);
        for b in &mut self.bands {
            *b = (*b).clamp(-MAX_TENTHS, MAX_TENTHS);
        }
        self
    }
}

/// Presets prontos (décimos de dB). "Personalizado" = o que o usuário ajustou.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EqPreset {
    #[default]
    Flat,
    BassBoost,
    Vocal,
    Acoustic,
    Custom,
}

impl EqPreset {
    pub const ALL: [EqPreset; 5] = [EqPreset::Flat, EqPreset::BassBoost, EqPreset::Vocal, EqPreset::Acoustic, EqPreset::Custom];

    pub fn key(self) -> &'static str {
        match self {
            EqPreset::Flat => "flat",
            EqPreset::BassBoost => "bass",
            EqPreset::Vocal => "vocal",
            EqPreset::Acoustic => "acoustic",
            EqPreset::Custom => "custom",
        }
    }

    pub fn from_key(s: &str) -> Self {
        Self::ALL.into_iter().find(|p| p.key() == s).unwrap_or_default()
    }

    pub fn label(self) -> &'static str {
        match self {
            EqPreset::Flat => "Flat",
            EqPreset::BassBoost => "Bass Boost",
            EqPreset::Vocal => "Vocal",
            EqPreset::Acoustic => "Acústico",
            EqPreset::Custom => "Personalizado",
        }
    }

    /// (pré-amp, bandas) do preset; `None` para Personalizado.
    pub fn values(self) -> Option<(i16, [i16; 10])> {
        Some(match self {
            EqPreset::Flat => (0, [0; 10]),
            // Graves reforçados; pré-amp negativo deixa folga para não saturar.
            EqPreset::BassBoost => (-40, [60, 50, 40, 20, 0, 0, 0, 0, 0, 0]),
            // Médios (voz) à frente, graves e agudos extremos contidos.
            EqPreset::Vocal => (-20, [-20, -20, -10, 10, 30, 40, 30, 10, 0, -10]),
            // Corpo nos médio-graves e brilho suave nos agudos.
            EqPreset::Acoustic => (-20, [30, 30, 20, 10, 10, 10, 20, 30, 20, 10]),
            EqPreset::Custom => return None,
        })
    }

    /// Preset cujos valores batem com `s` (senão, Personalizado).
    pub fn matching(preamp: i16, bands: &[i16; 10]) -> Self {
        Self::ALL.into_iter().find(|p| p.values() == Some((preamp, *bands))).unwrap_or(EqPreset::Custom)
    }
}

/// Ganho linear de décimos de dB.
fn tenths_to_gain(t: i16) -> f32 {
    10f32.powf(t.clamp(-MAX_TENTHS, MAX_TENTHS) as f32 / 200.0)
}

#[derive(Debug, Clone, Copy, Default)]
struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: [f32; 2],
    z2: [f32; 2],
}

impl Biquad {
    /// Filtro "peaking" do RBJ (coeficientes em f64, normalizados por a0).
    fn peaking(rate: f64, f0: f64, gain_db: f64) -> Option<Self> {
        if !(rate.is_finite() && rate > 0.0 && f0 > 0.0 && f0 < rate * 0.45 && gain_db.is_finite()) {
            return None;
        }
        let a = 10f64.powf(gain_db / 40.0);
        let w0 = 2.0 * std::f64::consts::PI * f0 / rate;
        let (sin, cos) = w0.sin_cos();
        let alpha = sin / (2.0 * Q);
        let a0 = 1.0 + alpha / a;
        let c = Biquad {
            b0: ((1.0 + alpha * a) / a0) as f32,
            b1: ((-2.0 * cos) / a0) as f32,
            b2: ((1.0 - alpha * a) / a0) as f32,
            a1: ((-2.0 * cos) / a0) as f32,
            a2: ((1.0 - alpha / a) / a0) as f32,
            ..Default::default()
        };
        [c.b0, c.b1, c.b2, c.a1, c.a2].iter().all(|v| v.is_finite()).then_some(c)
    }

    #[inline]
    fn run(&mut self, ch: usize, x: f32) -> f32 {
        let y = self.b0 * x + self.z1[ch];
        self.z1[ch] = self.b1 * x - self.a1 * y + self.z2[ch];
        self.z2[ch] = self.b2 * x - self.a2 * y;
        y
    }

    fn reset(&mut self) {
        self.z1 = [0.0; 2];
        self.z2 = [0.0; 2];
    }

    /// Valores subnormais na cauda do filtro (silêncio) custam caro na CPU.
    #[inline]
    fn flush_denormals(&mut self) {
        for z in self.z1.iter_mut().chain(self.z2.iter_mut()) {
            if z.abs() < 1e-20 {
                *z = 0.0;
            }
        }
    }
}

/// Banco de filtros na taxa do dispositivo.
pub struct Equalizer {
    settings: EqSettings,
    rate: u32,
    /// Uma posição por banda (`None` = banda em 0 dB ou acima de Nyquist).
    filters: [Option<Biquad>; 10],
    preamp: f32,
    bypass: bool,
    frames: u32,
}

impl Default for Equalizer {
    fn default() -> Self {
        Self { settings: EqSettings::default(), rate: 0, filters: [None; 10], preamp: 1.0, bypass: true, frames: 0 }
    }
}

impl Equalizer {
    /// Recalcula os coeficientes quando a configuração ou a taxa mudam. O estado
    /// de cada banda é mantido (ajuste no slider não estala).
    pub fn configure(&mut self, s: EqSettings, rate: u32) {
        let s = s.clamped();
        if s == self.settings && rate == self.rate {
            return;
        }
        self.settings = s;
        self.rate = rate;
        self.bypass = s.is_bypass();
        self.preamp = tenths_to_gain(s.preamp);
        for (i, &f0) in BANDS.iter().enumerate() {
            let gain = s.bands[i];
            let fresh = (gain != 0).then(|| Biquad::peaking(rate as f64, f0 as f64, gain as f64 / 10.0)).flatten();
            self.filters[i] = match (fresh, self.filters[i]) {
                (Some(mut f), Some(old)) => {
                    f.z1 = old.z1;
                    f.z2 = old.z2;
                    Some(f)
                }
                (f, _) => f,
            };
        }
    }

    #[cfg(test)]
    pub fn is_active(&self) -> bool {
        !self.bypass
    }

    #[inline]
    pub fn process(&mut self, frame: [f32; 2]) -> [f32; 2] {
        if self.bypass {
            return frame;
        }
        let mut out = [frame[0] * self.preamp, frame[1] * self.preamp];
        for f in self.filters.iter_mut().flatten() {
            out[0] = f.run(0, out[0]);
            out[1] = f.run(1, out[1]);
        }
        self.frames = self.frames.wrapping_add(1);
        if self.frames.is_multiple_of(1024) {
            for f in self.filters.iter_mut().flatten() {
                f.flush_denormals();
            }
        }
        if !(out[0].is_finite() && out[1].is_finite()) {
            for f in self.filters.iter_mut().flatten() {
                f.reset();
            }
            return frame;
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Ganho em regime (dB) de uma senoide em `freq` passando pelo equalizador.
    fn response_db(eq: &mut Equalizer, rate: u32, freq: f32) -> f32 {
        let n = rate as usize; // 1 s
        let mut peak_in = 0f32;
        let mut peak_out = 0f32;
        for i in 0..n {
            let x = (2.0 * std::f32::consts::PI * freq * i as f32 / rate as f32).sin() * 0.25;
            let y = eq.process([x, x])[0];
            if i > n / 2 {
                peak_in = peak_in.max(x.abs());
                peak_out = peak_out.max(y.abs());
            }
        }
        20.0 * (peak_out / peak_in).log10()
    }

    #[test]
    fn flat_and_disabled_are_bypass() {
        let mut eq = Equalizer::default();
        eq.configure(EqSettings { enabled: true, ..Default::default() }, 48_000);
        assert!(!eq.is_active());
        assert_eq!(eq.process([0.3, -0.2]), [0.3, -0.2]);
        let s = EqSettings { enabled: false, preamp: 60, bands: [120; 10] };
        eq.configure(s, 48_000);
        assert_eq!(eq.process([0.3, -0.2]), [0.3, -0.2], "desligado não altera nada");
    }

    #[test]
    fn band_boost_hits_its_center_only() {
        let mut bands = [0; 10];
        bands[5] = 60; // +6 dB em 1 kHz
        let mut eq = Equalizer::default();
        eq.configure(EqSettings { enabled: true, preamp: 0, bands }, 48_000);
        let at = response_db(&mut eq, 48_000, 1000.0);
        assert!((at - 6.0).abs() < 0.3, "1 kHz: {at:.2} dB");
        let far = response_db(&mut eq, 48_000, 60.0);
        assert!(far.abs() < 0.5, "60 Hz quase intocado: {far:.2} dB");
        // Pré-amp soma por igual.
        eq.configure(EqSettings { enabled: true, preamp: -60, bands }, 48_000);
        let at = response_db(&mut eq, 48_000, 1000.0);
        assert!(at.abs() < 0.3, "1 kHz com pré-amp -6 dB: {at:.2} dB");
    }

    #[test]
    fn hostile_values_are_clamped_and_finite() {
        let mut eq = Equalizer::default();
        let s = EqSettings { enabled: true, preamp: i16::MAX, bands: [i16::MIN, i16::MAX, 0, 0, 0, 0, 0, 0, 0, i16::MAX] };
        eq.configure(s, 32_000); // 16 kHz passa de 0,45 × 32 kHz: banda ignorada
        assert!(eq.filters[9].is_none());
        for i in 0..20_000 {
            let x = if i % 7 == 0 { 1.0 } else { -1.0 };
            let y = eq.process([x, x]);
            assert!(y[0].is_finite() && y[1].is_finite());
        }
        // Entrada não finita não contamina o estado para sempre.
        let _ = eq.process([f32::NAN, f32::INFINITY]);
        let y = eq.process([0.1, 0.1]);
        assert!(y[0].is_finite() && y[1].is_finite());
        // Taxas absurdas não geram filtros.
        eq.configure(EqSettings { enabled: true, preamp: 0, bands: [60; 10] }, 0);
        assert!(eq.filters.iter().all(Option::is_none));
        assert_eq!(EqSettings { enabled: true, preamp: 999, bands: [-999; 10] }.clamped().preamp, MAX_TENTHS);
    }

    #[test]
    fn presets_round_trip() {
        for p in EqPreset::ALL {
            assert_eq!(EqPreset::from_key(p.key()), p);
            if let Some((pre, bands)) = p.values() {
                assert_eq!(EqPreset::matching(pre, &bands), p);
                assert!(bands.iter().chain([&pre]).all(|v| v.abs() <= MAX_TENTHS));
            }
        }
        assert_eq!(EqPreset::matching(5, &[1; 10]), EqPreset::Custom);
        assert_eq!(EqPreset::from_key("lixo"), EqPreset::Flat);
    }
}
