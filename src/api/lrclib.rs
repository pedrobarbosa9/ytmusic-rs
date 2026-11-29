//! Fallback de letras sincronizadas: API pública do LRCLIB (`lrclib.net`).
//!
//! Só título/artista/álbum/duração da faixa saem do app (nenhum dado da conta).
//! A letra oficial do YouTube Music tem prioridade; o LRCLIB entra quando ela
//! não existe ou não tem tempo por verso.

use std::time::Duration;

use anyhow::{ensure, Result};
use serde::Deserialize;

use crate::models::{LyricLine, Lyrics, Track};

const BASE: &str = "https://lrclib.net/api";
/// O LRCLIB pede um User-Agent que identifique o cliente (sem dados pessoais).
const USER_AGENT: &str = concat!("ytmusic-rs/", env!("CARGO_PKG_VERSION"), " (cliente desktop)");
const SOURCE: &str = "Fonte: LRCLIB";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Entry {
    #[serde(default)]
    duration: Option<f64>,
    #[serde(default)]
    instrumental: bool,
    #[serde(default)]
    plain_lyrics: Option<String>,
    #[serde(default)]
    synced_lyrics: Option<String>,
}

impl Entry {
    fn into_lyrics(self) -> Option<Lyrics> {
        if self.instrumental {
            return None;
        }
        if let Some(lrc) = self.synced_lyrics.as_deref().filter(|s| !s.trim().is_empty()) {
            let lines = parse_lrc(lrc);
            if !lines.is_empty() {
                return Some(Lyrics::new(lines, SOURCE));
            }
        }
        let plain = self.plain_lyrics.filter(|s| !s.trim().is_empty())?;
        Some(Lyrics::new(plain.lines().map(|l| LyricLine { start_ms: None, text: l.to_owned() }).collect(), SOURCE))
    }
}

/// Título sem sufixos que atrapalham a busca ("(Remastered 2011)", "- Ao vivo"...).
fn clean_title(t: &str) -> &str {
    let cut = t.find(" (").or_else(|| t.find(" [")).or_else(|| t.find(" - ")).unwrap_or(t.len());
    let s = t[..cut].trim();
    if s.is_empty() {
        t
    } else {
        s
    }
}

fn first_artist(a: &str) -> &str {
    a.split([',', '&']).next().unwrap_or(a).trim()
}

pub async fn fetch(http: &reqwest::Client, track: &Track) -> Result<Option<Lyrics>> {
    ensure!(!track.title.trim().is_empty(), "faixa sem título");
    let title = clean_title(&track.title);
    let artist = first_artist(&track.artist);
    let dur = track.duration.map(|d| d.as_secs().to_string());

    // 1) Correspondência exata (título, artista, álbum, duração ±2 s no servidor).
    let mut q: Vec<(&str, &str)> = vec![("track_name", title), ("artist_name", artist)];
    if let Some(a) = track.album.as_deref().filter(|a| !a.is_empty()) {
        q.push(("album_name", a));
    }
    if let Some(d) = dur.as_deref() {
        q.push(("duration", d));
    }
    let resp = http
        .get(format!("{BASE}/get"))
        .query(&q)
        .header(reqwest::header::USER_AGENT, USER_AGENT)
        .timeout(Duration::from_secs(12))
        .send()
        .await
        .map_err(|e| e.without_url())?;
    if resp.status().is_success() {
        let e: Entry = resp.json().await.map_err(|e| e.without_url())?;
        if let Some(l) = e.into_lyrics() {
            return Ok(Some(l));
        }
    } else if resp.status() != reqwest::StatusCode::NOT_FOUND {
        anyhow::bail!("LRCLIB respondeu HTTP {}", resp.status().as_u16());
    }

    // 2) Busca aproximada: prefere a versão sincronizada com duração mais próxima.
    let resp = http
        .get(format!("{BASE}/search"))
        .query(&[("track_name", title), ("artist_name", artist)])
        .header(reqwest::header::USER_AGENT, USER_AGENT)
        .timeout(Duration::from_secs(12))
        .send()
        .await
        .map_err(|e| e.without_url())?;
    if !resp.status().is_success() {
        return Ok(None);
    }
    let mut list: Vec<Entry> = resp.json().await.map_err(|e| e.without_url())?;
    let target = track.duration.map(|d| d.as_secs_f64());
    list.retain(|e| match (target, e.duration) {
        (Some(t), Some(d)) => (t - d).abs() <= 5.0,
        _ => true,
    });
    list.sort_by_key(|e| e.synced_lyrics.as_deref().is_none_or(|s| s.trim().is_empty()));
    Ok(list.into_iter().find_map(Entry::into_lyrics))
}

/// `[mm:ss.xx]texto` (vários tempos por linha permitidos; tags de metadados ignoradas).
pub fn parse_lrc(text: &str) -> Vec<LyricLine> {
    let mut out = Vec::new();
    for raw in text.lines() {
        let mut rest = raw.trim();
        let mut times = Vec::new();
        while let Some(stripped) = rest.strip_prefix('[') {
            let Some(end) = stripped.find(']') else { break };
            if let Some(ms) = parse_timestamp(&stripped[..end]) {
                times.push(ms);
            }
            rest = &stripped[end + 1..];
        }
        let line = rest.trim();
        for ms in times {
            out.push(LyricLine { start_ms: Some(ms), text: line.to_owned() });
        }
    }
    out.sort_by_key(|l| l.start_ms);
    out
}

fn parse_timestamp(s: &str) -> Option<u64> {
    let (min, sec) = s.split_once(':')?;
    let min: u64 = min.trim().parse().ok()?;
    let sec: f64 = sec.trim().replace(',', ".").parse().ok()?;
    if !(0.0..60.0).contains(&sec) {
        return None;
    }
    min.checked_mul(60_000)?.checked_add((sec * 1000.0).round() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lrc_parsing() {
        let lrc = "[ar:Queen]\n[ti:Teste]\n[00:12.50]Primeira\n[00:15.00][01:15.00]Refrão\n[00:20.1]\n[xx]lixo\n";
        let l = parse_lrc(lrc);
        assert_eq!(l.len(), 4);
        assert_eq!(l[0], LyricLine { start_ms: Some(12_500), text: "Primeira".into() });
        assert_eq!(l[1].start_ms, Some(15_000));
        assert_eq!(l[2].text, "", "linha vazia marca pausa instrumental");
        assert_eq!(l[3], LyricLine { start_ms: Some(75_000), text: "Refrão".into() });
        assert!(Lyrics::new(l, SOURCE).synced);
    }

    #[test]
    fn entry_prefers_synced() {
        let e = Entry {
            duration: Some(200.0),
            instrumental: false,
            plain_lyrics: Some("a\nb".into()),
            synced_lyrics: Some("[00:01.00]a\n[00:02.00]b".into()),
        };
        let l = e.into_lyrics().unwrap();
        assert!(l.synced);
        let inst = Entry { duration: None, instrumental: true, plain_lyrics: None, synced_lyrics: None };
        assert!(inst.into_lyrics().is_none());
    }

    #[test]
    fn title_cleanup() {
        assert_eq!(clean_title("Bohemian Rhapsody (Remastered 2011)"), "Bohemian Rhapsody");
        assert_eq!(clean_title("Song - Ao Vivo"), "Song");
        assert_eq!(clean_title("(Intro)"), "(Intro)");
        assert_eq!(first_artist("Queen, David Bowie"), "Queen");
    }

    /// `cargo test live_lrclib -- --ignored --nocapture`
    #[tokio::test]
    #[ignore]
    async fn live_lrclib() {
        let http = crate::api::build_http_client().unwrap();
        let t = Track {
            title: "Bohemian Rhapsody".into(),
            artist: "Queen".into(),
            album: Some("A Night At The Opera".into()),
            duration: Some(Duration::from_secs(355)),
            ..Default::default()
        };
        let l = fetch(&http, &t).await.expect("lrclib").expect("letra");
        println!("{} linhas, sincronizada = {}", l.lines.len(), l.synced);
        assert!(l.synced);
    }
}
