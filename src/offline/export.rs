//! v1.7: exportar uma playlist offline para uma pasta escolhida pelo usuário.
//!
//! - Cria **uma subpasta nova** dentro da pasta escolhida (`create_dir`, nunca
//!   reaproveita uma existente: " (2)", " (3)"… no nome) e cada arquivo com
//!   `create_new` — nada de fora é sobrescrito e nenhum link é seguido.
//! - Nomes `NN - Artista - Título.ext` sanitizados para o Windows (sem `<>:"/\|?*`,
//!   controles, ponto/espaço no fim, nomes reservados `CON`/`NUL`/`COM1`…).
//! - AAC: `.m4a` com `ilst` (título, artista, álbum, faixa, capa). Opus: remux do
//!   WebM para `.opus` (Ogg) com `OpusTags` e capa. Se a etiquetagem falhar, o
//!   arquivo vai como está (o relatório conta).
//! - A capa vem do cache/HTTPS pela mesma allowlist do OBS
//!   ([`crate::ext::obs::cover_jpeg`]).

use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use super::tags::{tag_mp4, webm_to_ogg_opus, TrackTags};
use crate::models::Track;

/// Resultado da exportação.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExportReport {
    pub folder: PathBuf,
    pub written: usize,
    /// Faixas da playlist que não estavam baixadas (ou com arquivo faltando).
    pub missing: usize,
    /// Copiadas sem metadados (arquivo que o etiquetador não entendeu).
    pub untagged: usize,
}

impl ExportReport {
    /// Aviso para a UI.
    pub fn message(&self) -> String {
        let name = self.folder.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let mut s = match self.written {
            1 => format!("1 faixa exportada para \"{name}\""),
            n => format!("{n} faixas exportadas para \"{name}\""),
        };
        if self.missing > 0 {
            s.push_str(&format!(" • {} não baixada(s)", self.missing));
        }
        if self.untagged > 0 {
            s.push_str(&format!(" • {} sem metadados", self.untagged));
        }
        s
    }
}

/// Nome de arquivo/pasta seguro no Windows (nunca vazio, ≤ `max` caracteres).
pub fn sanitize_name(s: &str, max: usize) -> String {
    let mut out: String = s
        .chars()
        .map(|c| if c.is_control() || "<>:\"/\\|?*".contains(c) { ' ' } else { c })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(max)
        .collect();
    while out.ends_with(['.', ' ']) {
        out.pop();
    }
    while out.starts_with(['.', ' ']) {
        out.remove(0);
    }
    if out.is_empty() {
        out = "sem nome".into();
    }
    // Mesma lista do extrator do atualizador (`CONIN$`, `COM0`, `COM¹`… incluídos).
    if crate::update::zip::is_reserved_name(&out) {
        out.insert(0, '_');
    }
    out
}

/// `NN - Artista - Título.ext`.
pub fn file_name(index: usize, total: usize, t: &Track, ext: &str) -> String {
    let width = total.max(1).to_string().len().max(2);
    let label = if t.artist.trim().is_empty() { t.title.clone() } else { format!("{} - {}", t.artist, t.title) };
    format!("{:0width$} - {}.{ext}", index, sanitize_name(&label, 150))
}

/// Cria `<dest>/<nome>` (ou `<nome> (2)`…) — sempre uma pasta nova.
pub fn create_folder(dest: &Path, title: &str) -> Result<PathBuf> {
    let meta = std::fs::symlink_metadata(dest).context("a pasta escolhida não existe")?;
    anyhow::ensure!(meta.is_dir() && !meta.file_type().is_symlink(), "o destino precisa ser uma pasta comum");
    let base = sanitize_name(title, 80);
    for n in 1..=99 {
        let name = if n == 1 { base.clone() } else { format!("{base} ({n})") };
        let p = dest.join(name);
        match std::fs::create_dir(&p) {
            Ok(()) => return Ok(p),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e).context("não foi possível criar a pasta da exportação"),
        }
    }
    anyhow::bail!("já existem muitas pastas com esse nome")
}

/// Arquivo exportado (extensão e bytes) a partir do arquivo offline.
/// `Err` só se nem a cópia crua for possível; `Ok((.., false))` = sem metadados.
pub fn render(src: Vec<u8>, src_ext: &str, tags: &TrackTags) -> (&'static str, Vec<u8>, bool) {
    match src_ext {
        "m4a" => match crate::audio::decoder::guarded("etiquetar M4A", || tag_mp4(&src, tags)) {
            Ok(out) => ("m4a", out, true),
            Err(e) => {
                tracing::warn!("exportação: M4A sem metadados ({e:#})");
                ("m4a", src, false)
            }
        },
        _ => {
            // WebM: o symphonia consome o buffer; uma cópia fica para o plano B.
            // v1.7.1: pânico do demuxer (WebM malformado) = cópia sem metadados, como
            // as outras falhas — antes abortava a exportação inteira no meio.
            match crate::audio::decoder::guarded("remux WebM", || webm_to_ogg_opus(src.clone(), tags)) {
                Ok(out) => ("opus", out, true),
                Err(e) => {
                    tracing::warn!("exportação: WebM sem metadados ({e:#})");
                    ("webm", src, false)
                }
            }
        }
    }
}

/// Grava `bytes` num arquivo **novo** dentro de `folder`.
pub fn write_new(folder: &Path, name: &str, bytes: &[u8]) -> Result<()> {
    let path = folder.join(name);
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(&path).context("não foi possível criar o arquivo exportado")?;
    let r = f.write_all(bytes).and_then(|_| f.flush());
    if r.is_err() {
        drop(f);
        let _ = std::fs::remove_file(&path);
    }
    r.context("erro gravando o arquivo exportado")
}

/// Tags de uma faixa da playlist exportada.
pub fn tags_for(t: &Track, index: usize, total: usize, playlist: &str, cover: Option<Vec<u8>>) -> TrackTags {
    TrackTags {
        title: t.title.clone(),
        artist: t.artist.clone(),
        album: t.album.clone().filter(|a| !a.trim().is_empty()).unwrap_or_else(|| playlist.to_owned()),
        track: Some((index.min(u16::MAX as usize) as u16, total.min(u16::MAX as usize) as u16)),
        cover,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn v17_export_names_are_safe_on_windows() {
        assert_eq!(sanitize_name("AC/DC: Back <in> Black?*", 80), "AC DC Back in Black");
        assert_eq!(sanitize_name("  ..\\..\\x. ", 80), "x");
        assert_eq!(sanitize_name("CON", 80), "_CON");
        assert_eq!(sanitize_name("nul.txt", 80), "_nul.txt");
        // v1.7.1: nomes de dispositivo que a lista antiga deixava passar.
        for dev in ["CONIN$", "conout$", "COM0", "LPT¹", "COM³.m4a"] {
            assert!(sanitize_name(dev, 80).starts_with('_'), "{dev}");
        }
        assert_eq!(sanitize_name("\u{7}\u{0}", 80), "sem nome");
        assert_eq!(sanitize_name(&"a".repeat(300), 80).len(), 80);
        let t = Track { title: "Faixa|1".into(), artist: "Banda".into(), ..Default::default() };
        assert_eq!(file_name(3, 12, &t, "m4a"), "03 - Banda - Faixa 1.m4a");
        assert_eq!(file_name(7, 150, &t, "opus"), "007 - Banda - Faixa 1.opus");
        let tags = tags_for(&t, 3, 12, "Minha lista", None);
        assert_eq!(tags.album, "Minha lista", "sem álbum: o nome da playlist");
        assert_eq!(tags.track, Some((3, 12)));
    }

    #[test]
    fn v17_export_creates_new_folder_and_never_overwrites() {
        let root = std::env::temp_dir().join(format!("ytm-export-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let a = create_folder(&root, "Lista: boa").unwrap();
        assert!(a.ends_with("Lista boa"));
        let b = create_folder(&root, "Lista: boa").unwrap();
        assert!(b.ends_with("Lista boa (2)"), "pasta existente nunca é reaproveitada");
        write_new(&a, "01 - x.m4a", b"um").unwrap();
        assert!(write_new(&a, "01 - x.m4a", b"dois").is_err(), "create_new");
        assert_eq!(std::fs::read(a.join("01 - x.m4a")).unwrap(), b"um");
        assert!(create_folder(&root.join("nao-existe"), "x").is_err());
        std::fs::write(root.join("arquivo"), b"x").unwrap();
        assert!(create_folder(&root.join("arquivo"), "x").is_err(), "destino precisa ser pasta");
        // Render: M4A vira M4A etiquetado; lixo vai cru e conta como sem metadados.
        let (mp4, _) = super::super::tags::tests::tiny_mp4(true, false);
        let tags = TrackTags { title: "T".into(), ..Default::default() };
        let (ext, out, ok) = render(mp4.clone(), "m4a", &tags);
        assert!(ok && ext == "m4a" && out.len() > mp4.len());
        let (ext, out, ok) = render(b"lixo".to_vec(), "webm", &tags);
        assert!(!ok && ext == "webm" && out == b"lixo");
        // v1.7.1: WebM que faz o demuxer entrar em pânico vai cru (antes abortava a
        // exportação); o mesmo arquivo íntegro vira Ogg Opus etiquetado.
        let bad = crate::audio::decoder::tests::synthetic_webm(true);
        let (ext, out, ok) = render(bad.clone(), "webm", &tags);
        assert!(!ok && ext == "webm" && out == bad);
        let (ext, out, ok) = render(crate::audio::decoder::tests::synthetic_webm(false), "webm", &tags);
        assert!(ok && ext == "opus" && out.starts_with(b"OggS"), "{ext}");
        let r = ExportReport { folder: a.clone(), written: 2, missing: 1, untagged: 1 };
        assert_eq!(r.message(), "2 faixas exportadas para \"Lista boa\" • 1 não baixada(s) • 1 sem metadados");
        let _ = std::fs::remove_dir_all(&root);
    }
}
