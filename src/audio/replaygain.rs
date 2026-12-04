//! v2.0: normalização de arquivos do PC pelas tags de loudness do próprio arquivo.
//!
//! Até a v1.8 os arquivos abertos/arrastados tocavam com ganho 1,0 (não há LUFS do
//! YouTube para eles), então um FLAC masterizado alto pulava de volume entre faixas
//! do YouTube normalizadas a −14 LUFS. Aqui as tags que o próprio arquivo traz viram
//! o mesmo LUFS integrado que o resto do app usa (`engine::normalization_gain`):
//!
//! | Tag | Onde | Referência | LUFS da faixa |
//! |---|---|---|---|
//! | `REPLAYGAIN_TRACK_GAIN` / `_ALBUM_GAIN` ("−6,54 dB") | ID3v2 `TXXX`, Vorbis/FLAC, APE, MP4 `----:com.apple.iTunes:` | ReplayGain 2.0: −18 LUFS | −18 − ganho |
//! | `R128_TRACK_GAIN` / `_ALBUM_GAIN` (inteiro Q7.8) | Opus (RFC 7845) | EBU R128: −23 LUFS, somado ao *output gain* do `OpusHead` | −23 − (R128 + output gain) / 256 |
//!
//! Nada de "LUFS" inventado: as duas tags são ganhos **relativos** a referências
//! diferentes, convertidos para a loudness integrada da faixa antes de ir para o
//! mesmo cálculo da normalização (alvo −14, +4/−15 dB). O symphonia 0.5 não aplica
//! o *output gain* do `OpusHead` (lê e descarta), então ele entra na conta do R128.
//! Arquivo sem tags = sem ajuste (como antes); nada é analisado na hora.
//!
//! Prioridade: faixa antes de álbum (a fila do PC é uma lista de arquivos soltos, não
//! se sabe se o álbum toca inteiro), ReplayGain antes de R128 (quem marcou os dois
//! usou um programa de ReplayGain por último). O pico (`*_PEAK`) limita o reforço:
//! a faixa nunca é empurrada acima de 0 dBFS no pico declarado.

use std::path::Path;

use symphonia::core::meta::{MetadataRevision, StandardTag};

/// Referência do ReplayGain 2.0 (−18 LUFS ≈ 89 dB SPL).
pub const RG_REFERENCE_LUFS: f32 = -18.0;
/// Referência do R128 nas tags do Opus (RFC 7845 §5.2.1).
pub const R128_REFERENCE_LUFS: f32 = -23.0;
/// Ganho declarado acima disto (em módulo) é tag quebrada: ignorada.
const MAX_TAG_DB: f32 = 51.0;

/// De onde veio a loudness usada.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scheme {
    ReplayGainTrack,
    ReplayGainAlbum,
    R128Track,
    R128Album,
}

impl Scheme {
    pub fn label(self) -> &'static str {
        match self {
            Scheme::ReplayGainTrack => "ReplayGain (faixa)",
            Scheme::ReplayGainAlbum => "ReplayGain (álbum)",
            Scheme::R128Track => "R128 do Opus (faixa)",
            Scheme::R128Album => "R128 do Opus (álbum)",
        }
    }
}

/// Loudness integrada da faixa (LUFS) tirada das tags, com o pico declarado (linear).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FileLoudness {
    pub lufs: f32,
    pub peak: Option<f32>,
    pub scheme: Scheme,
}

/// Tags cruas encontradas (ganhos em dB; R128 em unidades Q7.8).
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct Tags {
    pub rg_track: Option<f32>,
    pub rg_album: Option<f32>,
    pub rg_track_peak: Option<f32>,
    pub rg_album_peak: Option<f32>,
    pub r128_track: Option<i32>,
    pub r128_album: Option<i32>,
}

/// "−6.54 dB", "+1,2 dB", "-3.0" → dB (finito e plausível).
pub fn parse_gain_db(v: &str) -> Option<f32> {
    let t = v.trim().trim_end_matches(|c: char| c.is_whitespace()).replace(',', ".");
    let t = t.trim_end_matches("dB").trim_end_matches("db").trim_end_matches("DB").trim();
    let g: f32 = t.trim_start_matches('+').parse().ok()?;
    (g.is_finite() && g.abs() <= MAX_TAG_DB).then_some(g)
}

/// "0.988547" → pico linear (0 < p ≤ 4, isto é, até +12 dBFS de *true peak* declarado).
pub fn parse_peak(v: &str) -> Option<f32> {
    let p: f32 = v.trim().replace(',', ".").parse().ok()?;
    (p.is_finite() && p > 0.0 && p <= 4.0).then_some(p)
}

/// "−1234" → Q7.8 (RFC 7845: inteiro com sinal em base 10, faixa de um i16).
pub fn parse_r128(v: &str) -> Option<i32> {
    let n: i32 = v.trim().trim_start_matches('+').parse().ok()?;
    (i16::MIN as i32..=i16::MAX as i32).contains(&n).then_some(n)
}

/// Nome da tag sem o espaço de nomes (`com.apple.iTunes:replaygain_track_gain`,
/// `TXXX:REPLAYGAIN_TRACK_GAIN`) e em minúsculas.
fn bare_key(key: &str) -> String {
    key.rsplit(':').next().unwrap_or(key).trim().to_ascii_lowercase()
}

impl Tags {
    /// Lê uma revisão de metadados (o arquivo pode ter mais de uma: ID3 + container).
    /// A primeira ocorrência de cada tag vale.
    pub fn read(&mut self, rev: &MetadataRevision) {
        for tag in crate::audio::decoder::tags_of(rev) {
            // v2.0 (symphonia 0.6): a etiqueta padrão traz o valor junto; as demais
            // (R128_*, TXXX sem mapeamento) vêm pela chave crua.
            let (key, value) = match &tag.std {
                Some(StandardTag::ReplayGainTrackGain(v)) => ("replaygain_track_gain".to_owned(), v.to_string()),
                Some(StandardTag::ReplayGainAlbumGain(v)) => ("replaygain_album_gain".to_owned(), v.to_string()),
                Some(StandardTag::ReplayGainTrackPeak(v)) => ("replaygain_track_peak".to_owned(), v.to_string()),
                Some(StandardTag::ReplayGainAlbumPeak(v)) => ("replaygain_album_peak".to_owned(), v.to_string()),
                _ => (bare_key(&tag.raw.key), tag.raw.value.to_string()),
            };
            self.apply(&key, &value);
        }
    }

    /// Uma tag (chave já sem espaço de nomes, minúscula).
    pub fn apply(&mut self, key: &str, value: &str) {
        match key {
            "replaygain_track_gain" if self.rg_track.is_none() => self.rg_track = parse_gain_db(value),
            "replaygain_album_gain" if self.rg_album.is_none() => self.rg_album = parse_gain_db(value),
            "replaygain_track_peak" if self.rg_track_peak.is_none() => self.rg_track_peak = parse_peak(value),
            "replaygain_album_peak" if self.rg_album_peak.is_none() => self.rg_album_peak = parse_peak(value),
            "r128_track_gain" if self.r128_track.is_none() => self.r128_track = parse_r128(value),
            "r128_album_gain" if self.r128_album.is_none() => self.r128_album = parse_r128(value),
            _ => {}
        }
    }

    /// Loudness integrada da faixa. `opus_output_gain`: o *output gain* (Q7.8) do
    /// `OpusHead`, que o decodificador não aplica.
    pub fn loudness(&self, opus_output_gain: i16) -> Option<FileLoudness> {
        let rg = |g: f32, peak: Option<f32>, scheme| FileLoudness { lufs: RG_REFERENCE_LUFS - g, peak, scheme };
        let r128 = |q: i32, scheme| FileLoudness {
            lufs: R128_REFERENCE_LUFS - (q + opus_output_gain as i32) as f32 / 256.0,
            peak: None,
            scheme,
        };
        self.rg_track
            .map(|g| rg(g, self.rg_track_peak, Scheme::ReplayGainTrack))
            .or_else(|| self.r128_track.map(|q| r128(q, Scheme::R128Track)))
            .or_else(|| self.rg_album.map(|g| rg(g, self.rg_album_peak.or(self.rg_track_peak), Scheme::ReplayGainAlbum)))
            .or_else(|| self.r128_album.map(|q| r128(q, Scheme::R128Album)))
            .filter(|l| l.lufs.is_finite())
    }
}

/// Ganho linear para levar a faixa à referência do app: a mesma conta do YouTube
/// (`normalization_gain`) e, com o pico declarado, nunca acima de 0 dBFS nele.
pub fn gain_for(l: Option<FileLoudness>, enabled: bool) -> f32 {
    let Some(l) = l else { return 1.0 };
    let g = super::engine::normalization_gain(Some(l.lufs), enabled);
    match l.peak {
        Some(p) if g > 1.0 => g.min(1.0 / p).max(1.0),
        _ => g,
    }
}

/// *Output gain* (Q7.8, com sinal) do `OpusHead` no começo de um Ogg Opus; 0 se não houver.
/// Lê só os primeiros 512 bytes (o `OpusHead` é o 1º pacote da 1ª página).
pub fn opus_output_gain(head: &[u8]) -> i16 {
    let Some(at) = head.windows(8).position(|w| w == b"OpusHead") else { return 0 };
    // magic(8) versão(1) canais(1) pre-skip(2) taxa(4) → output gain (2, LE)
    head.get(at + 16..at + 18).map_or(0, |b| i16::from_le_bytes([b[0], b[1]]))
}

/// Tags de loudness do arquivo (só o cabeçalho; nada é decodificado). Chame fora da
/// thread da UI e da de áudio; com `decoder::guarded` em volta (um arquivo hostil
/// não derruba a thread, seja qual for a versão do symphonia).
pub fn read(path: &Path) -> Option<FileLoudness> {
    use std::io::Read;
    use symphonia::core::io::MediaSourceStream;

    let mut head = [0u8; 512];
    let n = std::fs::File::open(path).and_then(|mut f| f.read(&mut head)).ok()?;
    let output_gain = opus_output_gain(&head[..n]);

    let file = std::fs::File::open(path).ok()?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    let mut format = crate::audio::decoder::probe(mss, ext).ok()?;
    let mut tags = Tags::default();
    if let Some(rev) = format.metadata().current() {
        tags.read(rev);
    }
    tags.loudness(output_gain)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use symphonia::core::meta::{MetadataBuilder, MetadataInfo, RawTag, Tag, METADATA_ID_NULL};

    type Std = fn(Arc<String>) -> StandardTag;

    fn rev(tags: &[(Option<Std>, &str, &str)]) -> MetadataRevision {
        let mut b = MetadataBuilder::new(MetadataInfo { metadata: METADATA_ID_NULL, short_name: "teste", long_name: "teste" });
        for (std, key, value) in tags {
            let raw = RawTag::new(*key, *value);
            b.add_tag(match std {
                Some(f) => Tag::new_std(raw, f(Arc::new((*value).to_owned()))),
                None => Tag::new(raw),
            });
        }
        b.build()
    }

    #[test]
    fn v20_parses_gain_peak_and_r128_strictly() {
        assert_eq!(parse_gain_db("-6.54 dB"), Some(-6.54));
        assert_eq!(parse_gain_db("+1,25 dB"), Some(1.25));
        assert_eq!(parse_gain_db(" -3.0 "), Some(-3.0));
        assert_eq!(parse_gain_db("dB"), None);
        assert_eq!(parse_gain_db("NaN dB"), None);
        assert_eq!(parse_gain_db("-900 dB"), None, "absurdo = tag quebrada");
        assert_eq!(parse_peak("0.988547"), Some(0.988547));
        assert_eq!(parse_peak("0"), None);
        assert_eq!(parse_peak("inf"), None);
        assert_eq!(parse_r128("-1234"), Some(-1234));
        assert_eq!(parse_r128("40000"), None, "fora de um i16");
        assert_eq!(parse_r128("1.5"), None);
    }

    /// As duas referências são diferentes: o mesmo "−5 dB" vira loudness diferente
    /// em ReplayGain (−18) e R128 (−23). Nada de tratar ganho como LUFS.
    #[test]
    fn v20_converts_each_scheme_to_integrated_loudness() {
        let mut t = Tags::default();
        t.read(&rev(&[(Some(StandardTag::ReplayGainTrackGain as Std), "REPLAYGAIN_TRACK_GAIN", "-5.00 dB")]));
        let l = t.loudness(0).unwrap();
        assert_eq!(l.scheme, Scheme::ReplayGainTrack);
        assert!((l.lufs - -13.0).abs() < 1e-4, "−18 − (−5) = −13 LUFS: {}", l.lufs);

        let mut o = Tags::default();
        o.read(&rev(&[(None, "R128_TRACK_GAIN", "-1280")])); // −5 dB em Q7.8
        let l = o.loudness(0).unwrap();
        assert_eq!(l.scheme, Scheme::R128Track);
        assert!((l.lufs - -18.0).abs() < 1e-4, "−23 − (−5) = −18 LUFS: {}", l.lufs);
        // O output gain do OpusHead (não aplicado pelo decodificador) entra na conta:
        // +3 dB no cabeçalho = o PCM decodificado está 3 dB abaixo do que o R128 supõe.
        let l = o.loudness(768).unwrap();
        assert!((l.lufs - -21.0).abs() < 1e-4, "{}", l.lufs);
    }

    /// MP4 (`----:com.apple.iTunes:replaygain_*`) e ID3 `TXXX` chegam com o espaço de
    /// nomes na chave; faixa vale antes de álbum; a primeira ocorrência vale.
    #[test]
    fn v20_namespaced_keys_priority_and_first_wins() {
        let mut t = Tags::default();
        t.read(&rev(&[
            (None, "com.apple.iTunes:replaygain_album_gain", "-2.0 dB"),
            (None, "com.apple.iTunes:REPLAYGAIN_TRACK_GAIN", "-7.5 dB"),
            (None, "com.apple.iTunes:replaygain_track_gain", "+9 dB"),
        ]));
        let l = t.loudness(0).unwrap();
        assert_eq!(l.scheme, Scheme::ReplayGainTrack);
        assert!((l.lufs - -10.5).abs() < 1e-4);
        let mut album_only = Tags::default();
        album_only.apply("replaygain_album_gain", "-4 dB");
        album_only.apply("r128_album_gain", "0");
        assert_eq!(album_only.loudness(0).unwrap().scheme, Scheme::ReplayGainAlbum);
        assert_eq!(Tags::default().loudness(0), None, "sem tags = sem ajuste");
    }

    /// O ganho final é o mesmo da normalização do YouTube (alvo −14) e o pico declarado
    /// segura o reforço; desligada, nada muda.
    #[test]
    fn v20_gain_matches_youtube_normalization_and_respects_peak() {
        let quiet = FileLoudness { lufs: -20.0, peak: None, scheme: Scheme::ReplayGainTrack };
        let g = gain_for(Some(quiet), true);
        assert!((20.0 * g.log10() - 4.0).abs() < 0.01, "reforço limitado a +4 dB como no YouTube");
        let peaky = FileLoudness { lufs: -20.0, peak: Some(0.95), scheme: Scheme::ReplayGainTrack };
        let g = gain_for(Some(peaky), true);
        assert!(g * 0.95 <= 1.0 + 1e-5, "pico declarado nunca passa de 0 dBFS: {g}");
        assert!(g >= 1.0);
        let loud = FileLoudness { lufs: -8.0, peak: Some(1.0), scheme: Scheme::ReplayGainAlbum };
        assert!((20.0 * gain_for(Some(loud), true).log10() - -6.0).abs() < 0.01, "corte não depende do pico");
        assert_eq!(gain_for(Some(loud), false), 1.0, "normalização desligada");
        assert_eq!(gain_for(None, true), 1.0);
    }

    #[test]
    fn v20_reads_opus_head_output_gain() {
        let mut page = b"OggS\0\x02".to_vec();
        page.extend_from_slice(&[0u8; 22]);
        page.extend_from_slice(b"OpusHead");
        page.extend_from_slice(&[1, 2, 0x38, 0x01, 0x80, 0xBB, 0, 0]); // versão, canais, pre-skip, 48 kHz
        page.extend_from_slice(&(-512i16).to_le_bytes()); // −2 dB
        page.push(0);
        assert_eq!(opus_output_gain(&page), -512);
        assert_eq!(opus_output_gain(b"fLaC\0\0"), 0, "não é Opus");
        assert_eq!(opus_output_gain(b"OpusHead\x01"), 0, "cabeçalho truncado");
    }
}
