//! Arquivos de áudio do PC (v1.6): abrir (diálogo) ou arrastar para a janela.
//!
//! O arquivo toca pelo mesmo caminho dos downloads offline
//! (`MediaSource::File` → symphonia → EQ → saída escolhida); nada vai para a
//! rede. A faixa ganha um `video_id` sintético `local:<hash do caminho>` que
//! nenhum endpoint do YouTube aceita (`is_video_id` recusa), então Gostei,
//! playlists, download, histórico da conta e pré-resolução ficam de fora.
//!
//! Etiquetas (título/artista/álbum) e duração vêm da própria sondagem do
//! symphonia (ID3v2, Vorbis comments, átomos MP4, RIFF INFO), fora da thread da UI.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use sha1::{Digest, Sha1};
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::{MetadataOptions, MetadataRevision, StandardTagKey};
use symphonia::core::probe::Hint;

use crate::models::{Track, LOCAL_ID_PREFIX};

/// Extensões aceitas (MP3, FLAC, M4A/AAC, OGG/Vorbis, Opus, WAV).
pub const LOCAL_EXTS: [&str; 9] = ["mp3", "flac", "m4a", "mp4", "aac", "ogg", "oga", "opus", "wav"];
/// Teto de arquivos por soltura/seleção (uma pasta inteira de discografia cabe).
pub const MAX_FILES: usize = 500;
/// Arquivo maior que isto é recusado (WAV de 2 h em 24 bits ≈ 2 GB).
pub const MAX_FILE_BYTES: u64 = 4 * 1024 * 1024 * 1024;
/// Texto das etiquetas (título/artista/álbum) cortado em caracteres.
const MAX_TAG_CHARS: usize = 200;

/// A extensão é de um formato que o pipeline toca?
pub fn is_supported(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| LOCAL_EXTS.iter().any(|x| x.eq_ignore_ascii_case(e)))
}

/// `local:` + 16 hex do SHA-1 do caminho (minúsculo): estável entre sessões
/// (sincronia da letra e retomada lembradas por arquivo) e sem expor o caminho.
pub fn local_id(path: &Path) -> String {
    let mut h = Sha1::new();
    h.update(path.to_string_lossy().to_lowercase().as_bytes());
    let hex: String = h.finalize().iter().take(8).map(|b| format!("{b:02x}")).collect();
    format!("{LOCAL_ID_PREFIX}{hex}")
}

/// Arquivo regular, com extensão suportada e tamanho plausível.
pub fn check_playable(path: &Path) -> Result<PathBuf> {
    anyhow::ensure!(is_supported(path), "formato de arquivo não suportado");
    let meta = std::fs::metadata(path).context("arquivo não encontrado")?;
    anyhow::ensure!(meta.is_file(), "não é um arquivo");
    anyhow::ensure!(meta.len() > 0, "arquivo vazio");
    anyhow::ensure!(meta.len() <= MAX_FILE_BYTES, "arquivo grande demais");
    Ok(path.to_path_buf())
}

fn clean(s: &str) -> Option<String> {
    let t: String = s.chars().filter(|c| !c.is_control()).take(MAX_TAG_CHARS).collect();
    let t = t.trim().to_owned();
    (!t.is_empty()).then_some(t)
}

#[derive(Default)]
struct Tags {
    title: Option<String>,
    artist: Option<String>,
    album_artist: Option<String>,
    album: Option<String>,
}

impl Tags {
    fn read(&mut self, rev: &MetadataRevision) {
        for tag in rev.tags() {
            let slot = match tag.std_key {
                Some(StandardTagKey::TrackTitle) => &mut self.title,
                Some(StandardTagKey::Artist) => &mut self.artist,
                Some(StandardTagKey::AlbumArtist) => &mut self.album_artist,
                Some(StandardTagKey::Album) => &mut self.album,
                _ => continue,
            };
            if slot.is_none() {
                *slot = clean(&tag.value.to_string());
            }
        }
    }
}

/// Lê etiquetas e duração (só o cabeçalho; nada é decodificado).
pub fn probe(path: &Path) -> Result<Track> {
    let path = check_playable(path)?;
    let file = std::fs::File::open(&path).context("abrindo o arquivo")?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    let mut probed = symphonia::default::get_probe()
        .format(&hint, mss, &FormatOptions::default(), &MetadataOptions::default())
        .map_err(|e| anyhow!(e).context(crate::audio::decoder::UNSUPPORTED_FORMAT))?;
    let mut tags = Tags::default();
    if let Some(rev) = probed.metadata.get().as_ref().and_then(|m| m.current()) {
        tags.read(rev);
    }
    if let Some(rev) = probed.format.metadata().current() {
        tags.read(rev);
    }
    let track = probed
        .format
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != symphonia::core::codecs::CODEC_TYPE_NULL)
        .ok_or_else(|| anyhow!("nenhuma trilha de áudio no arquivo"))?;
    let p = &track.codec_params;
    let duration = match (p.n_frames, p.time_base, p.sample_rate) {
        (Some(n), Some(tb), _) => {
            let t = tb.calc_time(n);
            Some(Duration::from_secs_f64(t.seconds as f64 + t.frac))
        }
        (Some(n), None, Some(rate)) if rate > 0 => Some(Duration::from_secs_f64(n as f64 / rate as f64)),
        _ => None,
    };
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).and_then(|s| clean(&s)).unwrap_or_else(|| "Arquivo local".into());
    Ok(Track {
        video_id: local_id(&path),
        title: tags.title.unwrap_or(stem),
        artist: tags.artist.or(tags.album_artist).unwrap_or_default(),
        album: tags.album,
        duration,
        local_path: Some(path.to_string_lossy().into_owned()),
        ..Default::default()
    })
}

/// Arquivos suportados de uma seleção/soltura: pastas entram com os arquivos
/// de dentro (um nível, em ordem de nome). Devolve os caminhos e quantos itens
/// foram ignorados (formato estranho, pasta vazia, acima de [`MAX_FILES`]).
pub fn expand(paths: &[PathBuf]) -> (Vec<PathBuf>, usize) {
    let mut out = Vec::new();
    let mut skipped = 0usize;
    for p in paths {
        let Ok(meta) = std::fs::metadata(p) else {
            skipped += 1;
            continue;
        };
        if meta.is_dir() {
            let mut inner: Vec<PathBuf> = std::fs::read_dir(p)
                .map(|rd| rd.flatten().map(|e| e.path()).filter(|f| f.is_file()).take(MAX_FILES * 4).collect())
                .unwrap_or_default();
            inner.sort();
            let before = inner.len();
            inner.retain(|f| is_supported(f));
            skipped += before - inner.len();
            out.extend(inner);
        } else if is_supported(p) {
            out.push(p.clone());
        } else {
            skipped += 1;
        }
    }
    if out.len() > MAX_FILES {
        skipped += out.len() - MAX_FILES;
        out.truncate(MAX_FILES);
    }
    (out, skipped)
}

/// [`expand`] + [`probe`] de cada um (chame fora da thread da UI). Arquivos que
/// a sondagem recusa contam como ignorados.
pub fn load(paths: &[PathBuf]) -> (Vec<Track>, usize) {
    let (files, mut skipped) = expand(paths);
    let mut tracks = Vec::with_capacity(files.len());
    for f in files {
        // v1.7.1: um arquivo que faz o symphonia entrar em pânico conta como ignorado;
        // antes derrubava a tarefa inteira e a seleção toda sumia sem aviso.
        match crate::audio::decoder::guarded("sondar arquivo do PC", || probe(&f)) {
            Ok(t) => tracks.push(t),
            Err(e) => {
                tracing::debug!("arquivo local ignorado: {e:#}");
                skipped += 1;
            }
        }
    }
    (tracks, skipped)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// WAV PCM 16 bits estéreo de `secs` segundos com etiquetas RIFF INFO.
    pub(crate) fn wav_bytes(rate: u32, secs: f32, title: &str, artist: &str) -> Vec<u8> {
        let frames = (rate as f32 * secs) as u32;
        let mut pcm = Vec::with_capacity(frames as usize * 4);
        for i in 0..frames {
            let v = ((2.0 * std::f32::consts::PI * 440.0 * i as f32 / rate as f32).sin() * 8000.0) as i16;
            pcm.extend_from_slice(&v.to_le_bytes());
            pcm.extend_from_slice(&v.to_le_bytes());
        }
        let chunk = |id: &[u8], body: &[u8]| {
            let mut c = id.to_vec();
            c.extend_from_slice(&(body.len() as u32).to_le_bytes());
            c.extend_from_slice(body);
            if body.len() % 2 == 1 {
                c.push(0);
            }
            c
        };
        let zstr = |s: &str| {
            let mut b = s.as_bytes().to_vec();
            b.push(0);
            b
        };
        let mut info = b"INFO".to_vec();
        info.extend(chunk(b"INAM", &zstr(title)));
        info.extend(chunk(b"IART", &zstr(artist)));
        let mut fmt = Vec::new();
        fmt.extend_from_slice(&1u16.to_le_bytes()); // PCM
        fmt.extend_from_slice(&2u16.to_le_bytes());
        fmt.extend_from_slice(&rate.to_le_bytes());
        fmt.extend_from_slice(&(rate * 4).to_le_bytes());
        fmt.extend_from_slice(&4u16.to_le_bytes());
        fmt.extend_from_slice(&16u16.to_le_bytes());
        let mut body = b"WAVE".to_vec();
        body.extend(chunk(b"fmt ", &fmt));
        body.extend(chunk(b"LIST", &info));
        body.extend(chunk(b"data", &pcm));
        chunk(b"RIFF", &body)
    }

    pub(crate) fn temp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ytm-local-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// Auditoria v1.7.1: um arquivo malformado na seleção (aqui um WebM com 1 byte
    /// errado e extensão `.opus`, que faz o symphonia entrar em pânico) conta como
    /// ignorado; antes a tarefa caía e **nenhum** arquivo da pasta entrava, sem aviso.
    #[test]
    fn v171_one_malformed_file_does_not_drop_the_whole_selection() {
        let dir = std::env::temp_dir().join(format!("ytm-local-panic-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("boa.wav"), wav_bytes(8000, 0.5, "Boa", "Banda")).unwrap();
        std::fs::write(dir.join("ruim.opus"), crate::audio::decoder::tests::synthetic_webm(true)).unwrap();
        let (tracks, skipped) = load(std::slice::from_ref(&dir));
        assert_eq!(tracks.iter().map(|t| t.title.as_str()).collect::<Vec<_>>(), ["Boa"]);
        assert_eq!(skipped, 1, "o malformado conta como ignorado");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn v16_local_wav_probe_reads_tags_and_duration() {
        let dir = temp_dir("probe");
        let f = dir.join("Faixa Teste.wav");
        std::fs::write(&f, wav_bytes(44_100, 2.0, "Canção do PC", "Banda Local")).unwrap();
        let t = probe(&f).expect("WAV PCM sondado (recursos wav+pcm do symphonia)");
        assert_eq!(t.title, "Canção do PC");
        assert_eq!(t.artist, "Banda Local");
        let d = t.duration.expect("duração");
        assert!((d.as_secs_f32() - 2.0).abs() < 0.01, "{d:?}");
        assert!(t.is_local() && t.video_id.starts_with(LOCAL_ID_PREFIX));
        assert!(!crate::util::validate::is_video_id(&t.video_id), "nunca um id do YouTube");
        assert_eq!(t.video_id, local_id(&f), "id estável");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// O WAV decodifica inteiro pelo mesmo registro de codecs do decodificador do
    /// player (`decoder::codecs`): todos os frames, estéreo, sem erro.
    #[test]
    fn v16_local_wav_decodes_with_the_player_codecs() {
        use symphonia::core::codecs::DecoderOptions;
        let dir = temp_dir("decode");
        let f = dir.join("tom.wav");
        std::fs::write(&f, wav_bytes(48_000, 1.5, "Tom", "Teste")).unwrap();
        let mss = MediaSourceStream::new(Box::new(std::fs::File::open(&f).unwrap()), Default::default());
        let mut hint = Hint::new();
        hint.with_extension("wav");
        let mut probed = symphonia::default::get_probe().format(&hint, mss, &FormatOptions::default(), &MetadataOptions::default()).unwrap();
        let track = probed.format.default_track().unwrap().clone();
        let mut dec = crate::audio::decoder::codecs().make(&track.codec_params, &DecoderOptions::default()).unwrap();
        let mut frames = 0u64;
        while let Ok(packet) = probed.format.next_packet() {
            let buf = dec.decode(&packet).expect("pacote PCM");
            assert_eq!(buf.spec().channels.count(), 2);
            frames += buf.frames() as u64;
        }
        assert_eq!(frames, 72_000, "1,5 s a 48 kHz");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn v16_local_expand_filters_and_caps() {
        let dir = temp_dir("expand");
        for n in ["b.mp3", "a.FLAC", "c.txt", "d.opus", "e.wav"] {
            std::fs::write(dir.join(n), b"x").unwrap();
        }
        let (files, skipped) = expand(&[dir.clone(), dir.join("nao-existe.mp3"), dir.join("c.txt")]);
        let names: Vec<String> = files.iter().map(|f| f.file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!(names, ["a.FLAC", "b.mp3", "d.opus", "e.wav"], "pasta por nome, só formatos suportados");
        assert_eq!(skipped, 3, "o .txt da pasta, o inexistente e o .txt avulso");
        // Arquivo vazio/inválido: a sondagem recusa e conta como ignorado.
        let (tracks, skipped) = load(&[dir.join("b.mp3")]);
        assert!(tracks.is_empty() && skipped == 1);
        assert!(check_playable(&dir.join("c.txt")).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
