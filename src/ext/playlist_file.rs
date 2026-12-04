//! v2.0: exportar uma lista de músicas (fila, álbum, playlist) para um arquivo —
//! sem mexer no conteúdo da playlist na conta.
//!
//! - **M3U8** (UTF-8): `#EXTINF:<s>,<Artista> - <Título>` + o link da música no
//!   YouTube Music; arquivo do PC = o caminho dele (é o que um player espera de um
//!   M3U, e o arquivo é do próprio usuário, gravado onde ele escolheu).
//! - **CSV**: colunas no formato do Exportify (`Track Name`, `Artist Name(s)`,
//!   `Album Name`, `Duration (ms)`) + `Video ID` e o link; a importação do app lê de
//!   volta. Nada de caminho do PC. Campo que começa com `= + - @` ganha um `'` na
//!   frente (planilhas executariam como fórmula); a importação tira o `'`.
//! - **TXT**: `Artista - Título` por linha (o formato do "colar texto" da importação).
//!
//! Pedidos do Song Request saem como qualquer música (são da fila); nada de
//! "Pedido por", ids do Nightbot, cookies ou tokens vai para o arquivo.

use std::path::Path;

use crate::models::Track;

/// Faixas por arquivo (a maior playlist carregável tem 2000; a fila pode ter mais).
pub const MAX_TRACKS: usize = 10_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    M3u8,
    Csv,
    Txt,
}

impl Format {
    /// Pela extensão escolhida no diálogo (padrão M3U8).
    pub fn for_path(path: &Path) -> Format {
        match path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).as_deref() {
            Some("csv") => Format::Csv,
            Some("txt") => Format::Txt,
            _ => Format::M3u8,
        }
    }
}

/// Uma linha, sem quebras nem controles (título/artista vindos da rede).
fn one_line(s: &str) -> String {
    s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ")
}

fn label(t: &Track) -> String {
    let (artist, title) = (one_line(&t.artist), one_line(&t.title));
    if artist.is_empty() {
        title
    } else {
        format!("{artist} - {title}")
    }
}

/// Link público da música (só para ids do YouTube; arquivo do PC não tem).
fn music_url(t: &Track) -> Option<String> {
    crate::util::validate::is_video_id(&t.video_id).then(|| format!("https://music.youtube.com/watch?v={}", t.video_id))
}

/// Campo CSV: aspas quando preciso e neutraliza fórmulas de planilha.
fn csv_field(s: &str) -> String {
    let mut v = one_line(s);
    if v.starts_with(['=', '+', '-', '@']) {
        v.insert(0, '\'');
    }
    if v.contains([',', '"', ';']) || v.starts_with(' ') {
        format!("\"{}\"", v.replace('"', "\"\""))
    } else {
        v
    }
}

/// Conteúdo do arquivo no formato pedido (UTF-8; CSV com BOM para o Excel).
pub fn render(format: Format, title: &str, tracks: &[Track]) -> String {
    let tracks = &tracks[..tracks.len().min(MAX_TRACKS)];
    let mut out = String::new();
    match format {
        Format::M3u8 => {
            out.push_str("#EXTM3U\n");
            let t = one_line(title);
            if !t.is_empty() {
                out.push_str(&format!("#PLAYLIST:{t}\n"));
            }
            for t in tracks {
                let target = match (&t.local_path, music_url(t)) {
                    (Some(p), _) => one_line(p),
                    (None, Some(u)) => u,
                    (None, None) => continue,
                };
                let secs = t.duration.map_or(-1, |d| d.as_secs() as i64);
                out.push_str(&format!("#EXTINF:{secs},{}\n{target}\n", label(t)));
            }
        }
        Format::Csv => {
            out.push('\u{feff}');
            out.push_str("Track Name,Artist Name(s),Album Name,Duration (ms),Video ID,URL\n");
            for t in tracks {
                let ms = t.duration.map(|d| d.as_millis().to_string()).unwrap_or_default();
                let (id, url) = match music_url(t) {
                    Some(u) => (t.video_id.clone(), u),
                    None => (String::new(), String::new()),
                };
                let row = [csv_field(&t.title), csv_field(&t.artist), csv_field(t.album.as_deref().unwrap_or("")), ms, id, url];
                out.push_str(&row.join(","));
                out.push('\n');
            }
        }
        Format::Txt => {
            for t in tracks {
                out.push_str(&label(t));
                out.push('\n');
            }
        }
    }
    out
}

/// Nome de arquivo sugerido a partir do título (sem caracteres proibidos no Windows).
pub fn suggested_name(title: &str, format: Format) -> String {
    let base: String = one_line(title).chars().map(|c| if r#"<>:"/\|?*"#.contains(c) { '_' } else { c }).take(80).collect();
    let base = base.trim().trim_end_matches('.').trim();
    let base = if base.is_empty() { "lista" } else { base };
    let ext = match format {
        Format::M3u8 => "m3u8",
        Format::Csv => "csv",
        Format::Txt => "txt",
    };
    format!("{base}.{ext}")
}

/// Grava no caminho escolhido (sem seguir link simbólico; temporário + rename).
pub fn write(path: &Path, title: &str, tracks: &[Track]) -> std::io::Result<usize> {
    let text = render(Format::for_path(path), title, tracks);
    crate::util::fsx::write_atomic(path, text.as_bytes())?;
    Ok(tracks.len().min(MAX_TRACKS))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn tracks() -> Vec<Track> {
        vec![
            Track {
                video_id: "dQw4w9WgXcQ".into(),
                title: "Never Gonna Give You Up".into(),
                artist: "Rick Astley".into(),
                album: Some("Whenever You Need Somebody".into()),
                duration: Some(Duration::from_secs(213)),
                ..Default::default()
            },
            Track { video_id: "kJQP7kiw5Fk".into(), title: "=HYPERLINK(\"x\")".into(), artist: "Banda, \"A\"".into(), ..Default::default() },
            Track {
                video_id: "local:0123456789abcdef".into(),
                title: "Gravação\ncaseira".into(),
                artist: String::new(),
                local_path: Some(r"C:\Música\gravação.flac".into()),
                duration: Some(Duration::from_secs(61)),
                ..Default::default()
            },
        ]
    }

    #[test]
    fn v20_m3u8_has_links_and_local_paths() {
        let m = render(Format::M3u8, "Minha\nfila", &tracks());
        let lines: Vec<&str> = m.lines().collect();
        assert_eq!(lines[0], "#EXTM3U");
        assert_eq!(lines[1], "#PLAYLIST:Minha fila");
        assert_eq!(lines[2], "#EXTINF:213,Rick Astley - Never Gonna Give You Up");
        assert_eq!(lines[3], "https://music.youtube.com/watch?v=dQw4w9WgXcQ");
        assert_eq!(lines[6], "#EXTINF:61,Gravação caseira", "quebra de linha no título não quebra o arquivo");
        assert_eq!(lines[7], r"C:\Música\gravação.flac");
    }

    /// O CSV volta pela importação do app (mesmas músicas) e não executa fórmula
    /// numa planilha.
    #[test]
    fn v20_csv_round_trips_through_the_importer_and_neutralizes_formulas() {
        let csv = render(Format::Csv, "x", &tracks());
        assert!(csv.starts_with('\u{feff}'));
        assert!(csv.contains(",'=HYPERLINK") || csv.contains("\"'=HYPERLINK"), "{csv}");
        assert!(!csv.contains("C:\\"), "CSV sem caminho do PC");
        let (entries, skipped) = crate::api::import::parse(&csv);
        assert_eq!(skipped, 0);
        assert_eq!(entries[0].title, "Never Gonna Give You Up");
        assert_eq!(entries[0].artist, "Rick Astley");
        assert_eq!(entries[0].album.as_deref(), Some("Whenever You Need Somebody"));
        assert_eq!(entries[1].title, "=HYPERLINK(\"x\")", "o ' da proteção sai na importação");
        assert_eq!(entries[1].artist, "Banda", "como no Exportify: o 1º artista antes da vírgula");
        let txt = render(Format::Txt, "x", &tracks());
        let (back, _) = crate::api::import::parse(&txt);
        assert_eq!(back.len(), 3);
        assert_eq!(back[0].label(), "Rick Astley - Never Gonna Give You Up");
    }

    #[test]
    fn v20_suggested_names_and_formats() {
        assert_eq!(suggested_name("Rock: Anos 80/90?", Format::M3u8), "Rock_ Anos 80_90_.m3u8");
        assert_eq!(suggested_name("  ", Format::Csv), "lista.csv");
        assert_eq!(Format::for_path(Path::new("a.CSV")), Format::Csv);
        assert_eq!(Format::for_path(Path::new("a")), Format::M3u8);
        let dir = std::env::temp_dir().join(format!("ytm-export-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("fila.txt");
        assert_eq!(write(&p, "fila", &tracks()).unwrap(), 3);
        assert!(std::fs::read_to_string(&p).unwrap().starts_with("Rick Astley - Never"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
