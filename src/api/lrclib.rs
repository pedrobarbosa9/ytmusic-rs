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

/// Palavras que marcam um sufixo do YouTube entre parênteses/colchetes
/// ("(Official Video)", "[Lyrics]", "(HD)", "(Remastered 2011)", "(feat. X)"...).
const NOISE_WORDS: &[&str] = &[
    "official", "oficial", "video", "vídeo", "videoclipe", "clipe", "clip", "audio", "áudio", "lyric", "lyrics", "letra",
    "legendado", "legendada", "visualizer", "visualiser", "hd", "hq", "4k", "8k", "remaster", "remastered",
    "remasterizado", "remasterizada", "remasterização", "mv", "explicit", "feat", "ft", "featuring", "prod",
];

fn words(s: &str) -> impl Iterator<Item = String> + '_ {
    s.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_lowercase)
}

fn is_noise(inner: &str) -> bool {
    let low = inner.to_lowercase();
    low.contains("m/v") || words(inner).any(|w| NOISE_WORDS.contains(&w.as_str()))
}

/// Corta " ft. X" / " feat. X" / " featuring X" fora de parênteses.
fn strip_feat(s: &str) -> &str {
    // ASCII: mesmos índices em bytes que `s` (as marcas são ASCII).
    let low = s.to_ascii_lowercase();
    let cut = [" feat. ", " feat ", " ft. ", " ft ", " featuring "]
        .iter()
        .filter_map(|m| low.find(m))
        .min()
        .unwrap_or(s.len());
    &s[..cut]
}

/// Título "limpo" para a 2ª tentativa no LRCLIB: sem sufixos do YouTube
/// (`(Official Video)`, `[Lyrics]`, `(HD)`, `(Remastered …)`, `- Remastered 2011`,
/// `| …`), sem `ft./feat.` e sem o "Artista - " na frente de títulos de vídeo.
pub fn normalize_title(title: &str, artist: &str) -> String {
    // 1) Grupos entre parênteses/colchetes que são ruído.
    let mut out = String::with_capacity(title.len());
    let mut rest = title;
    while let Some(open) = rest.find(['(', '[', '【']) {
        let close_ch = match rest[open..].chars().next() {
            Some('(') => ')',
            Some('[') => ']',
            _ => '】',
        };
        let open_len = rest[open..].chars().next().map_or(1, char::len_utf8);
        let Some(rel) = rest[open + open_len..].find(close_ch) else { break };
        let inner = &rest[open + open_len..open + open_len + rel];
        let end = open + open_len + rel + close_ch.len_utf8();
        out.push_str(&rest[..open]);
        if !is_noise(inner) {
            out.push_str(&rest[open..end]);
        }
        rest = &rest[end..];
    }
    out.push_str(rest);
    // 2) "| canal" e " - Remastered 2011" no fim.
    let mut t = out.split(" | ").next().unwrap_or(&out).to_owned();
    let parts: Vec<&str> = t.split(" - ").collect();
    if parts.len() > 1 {
        let kept: Vec<&str> = parts.iter().enumerate().filter(|(i, p)| *i == 0 || !is_noise(p)).map(|(_, p)| *p).collect();
        t = kept.join(" - ");
    }
    // 3) "Artista - Título" (títulos de videoclipe).
    let a = artist.trim().to_lowercase();
    if let Some((left, right)) = t.split_once(" - ") {
        let l = left.trim().to_lowercase();
        if !a.is_empty() && !right.trim().is_empty() && (l == a || l.contains(&a) || a.contains(&l)) {
            t = right.to_owned();
        }
    }
    // 4) feat. fora de parênteses e espaços/separadores sobrando.
    let t = strip_feat(&t);
    let t = t.split_whitespace().collect::<Vec<_>>().join(" ");
    let t = t.trim_matches(|c: char| c == '-' || c == '|' || c == ':' || c.is_whitespace());
    if t.is_empty() {
        title.trim().to_owned()
    } else {
        t.to_owned()
    }
}

/// Primeiro artista, sem " - Topic"/"VEVO" de canais automáticos.
pub fn clean_artist(a: &str) -> String {
    let first = a.split([',', '&']).next().unwrap_or(a);
    let first = strip_feat(first);
    let first = first.split(" x ").next().unwrap_or(first).trim();
    let first = first.strip_suffix(" - Topic").unwrap_or(first);
    let first = first.strip_suffix("VEVO").unwrap_or(first).trim();
    if first.is_empty() {
        a.trim().to_owned()
    } else {
        first.to_owned()
    }
}

async fn get_exact(
    http: &reqwest::Client,
    title: &str,
    artist: &str,
    album: Option<&str>,
    dur: Option<&str>,
) -> Result<Option<Lyrics>> {
    let mut q: Vec<(&str, &str)> = vec![("track_name", title), ("artist_name", artist)];
    if let Some(a) = album.filter(|a| !a.is_empty()) {
        q.push(("album_name", a));
    }
    if let Some(d) = dur {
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
        let e: Entry = serde_json::from_slice(&crate::util::net::read_capped(resp, MAX_BODY).await?)?;
        return Ok(e.into_lyrics());
    }
    if resp.status() != reqwest::StatusCode::NOT_FOUND {
        anyhow::bail!("LRCLIB respondeu HTTP {}", resp.status().as_u16());
    }
    Ok(None)
}

/// Teto do corpo de uma resposta da LRCLIB (uma letra tem poucos KB; a busca, algumas dezenas).
const MAX_BODY: usize = 4 * 1024 * 1024;

/// Busca aproximada: prefere a versão sincronizada com duração mais próxima (±5 s).
async fn search(http: &reqwest::Client, title: &str, artist: &str, target: Option<f64>) -> Result<Option<Lyrics>> {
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
    let mut list: Vec<Entry> = serde_json::from_slice(&crate::util::net::read_capped(resp, MAX_BODY).await?)?;
    list.retain(|e| match (target, e.duration) {
        (Some(t), Some(d)) => (t - d).abs() <= 5.0,
        _ => true,
    });
    list.sort_by_key(|e| e.synced_lyrics.as_deref().is_none_or(|s| s.trim().is_empty()));
    Ok(list.into_iter().find_map(Entry::into_lyrics))
}

/// Ordem: título exato → título normalizado ([`normalize_title`]) se o exato não
/// trouxe letra sincronizada → busca aproximada. Fica com a primeira
/// sincronizada; senão, a primeira em texto.
pub async fn fetch(http: &reqwest::Client, track: &Track) -> Result<Option<Lyrics>> {
    ensure!(!track.title.trim().is_empty(), "faixa sem título");
    let raw = track.title.trim();
    let artist = clean_artist(&track.artist);
    let norm = normalize_title(raw, &artist);
    let dur = track.duration.map(|d| d.as_secs().to_string());
    let album = track.album.as_deref();

    let mut best = get_exact(http, raw, &artist, album, dur.as_deref()).await?;
    if best.as_ref().is_some_and(|l| l.synced) {
        return Ok(best);
    }
    if norm != raw {
        tracing::debug!("lrclib: tentando o título normalizado");
        let n = get_exact(http, &norm, &artist, album, dur.as_deref()).await?;
        if n.as_ref().is_some_and(|l| l.synced) {
            return Ok(n);
        }
        best = best.or(n);
    }
    let found = search(http, &norm, &artist, track.duration.map(|d| d.as_secs_f64())).await?;
    Ok(match found {
        Some(l) if l.synced => Some(l),
        other => best.or(other),
    })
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
    fn title_normalization() {
        let n = |t: &str| normalize_title(t, "Queen");
        assert_eq!(n("Bohemian Rhapsody (Remastered 2011)"), "Bohemian Rhapsody");
        assert_eq!(n("Bohemian Rhapsody - Remastered 2011"), "Bohemian Rhapsody");
        assert_eq!(n("Queen - Bohemian Rhapsody (Official Video Remastered)"), "Bohemian Rhapsody");
        assert_eq!(n("Bohemian Rhapsody [Lyrics]"), "Bohemian Rhapsody");
        assert_eq!(n("Bohemian Rhapsody (Official Audio) [HD]"), "Bohemian Rhapsody");
        assert_eq!(n("Under Pressure (feat. David Bowie)"), "Under Pressure");
        assert_eq!(n("Under Pressure ft. David Bowie"), "Under Pressure");
        assert_eq!(n("Under Pressure feat. David Bowie (Official Video)"), "Under Pressure");
        assert_eq!(n("Song 【MV】"), "Song");
        assert_eq!(n("Song (M/V)"), "Song");
        assert_eq!(n("Song | Canal Oficial"), "Song");
        // Parênteses que fazem parte do título ficam.
        assert_eq!(n("Don't Stop Me Now (Live)"), "Don't Stop Me Now (Live)");
        assert_eq!(n("(I Can't Get No) Satisfaction"), "(I Can't Get No) Satisfaction");
        assert_eq!(n("Shadow"), "Shadow", "hd só como palavra inteira");
        assert_eq!(n("(Official Video)"), "(Official Video)", "nada sobra: usa o original");
        assert_eq!(n("Aquarela - Ao Vivo"), "Aquarela - Ao Vivo");
        assert_eq!(normalize_title("Ed Sheeran - Shape of You [Official Video]", "Ed Sheeran"), "Shape of You");
        // Unicode/parênteses sem fechar não quebram.
        assert_eq!(n("Canção (Áudio Oficial"), "Canção (Áudio Oficial");
        assert_eq!(n("İstanbul FEAT. X"), "İstanbul");
    }

    #[test]
    fn artist_cleanup() {
        assert_eq!(clean_artist("Queen, David Bowie"), "Queen");
        assert_eq!(clean_artist("Queen & David Bowie"), "Queen");
        assert_eq!(clean_artist("Queen - Topic"), "Queen");
        assert_eq!(clean_artist("EdSheeranVEVO"), "EdSheeran");
        assert_eq!(clean_artist("Anitta feat. Cardi B"), "Anitta");
        assert_eq!(clean_artist(""), "");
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
        // Título de videoclipe (canal + sufixos do YouTube): só a 2ª tentativa (normalizada) acha.
        let v = Track {
            title: "Queen - Bohemian Rhapsody (Official Video Remastered)".into(),
            artist: "Queen Official".into(),
            duration: Some(Duration::from_secs(359)),
            ..Default::default()
        };
        println!("normalizado: {:?}", normalize_title(&v.title, &clean_artist(&v.artist)));
        let l = fetch(&http, &v).await.expect("lrclib").expect("letra do título normalizado");
        println!("videoclipe: {} linhas, sincronizada = {}", l.lines.len(), l.synced);
        assert!(l.synced);
    }
}
