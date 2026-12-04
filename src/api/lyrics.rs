//! Letras com cache local: oficial do YouTube Music (sincronizada) → LRCLIB
//! (sincronizada) → oficial em texto → LRCLIB em texto. O resultado fica no
//! SQLite por `videoId` (`Store::lyrics_*`): abre na hora na próxima vez e
//! funciona sem rede (modo offline). "Sem letra" só é gravado quando as duas
//! fontes responderam de fato (erro de rede não vira ausência permanente).
//!
//! v2.0: arquivo do PC com um `.lrc` ao lado (`musica.flac` → `musica.lrc`) usa
//! essa letra antes de tudo — lida a cada abertura (editar o `.lrc` vale na hora),
//! nunca gravada no cache nem alterada: a ordem é `.lrc` local → cache → fontes.

use crate::api::innertube::InnerTube;
use crate::cache::store::Store;
use crate::models::{Lyrics, Track};
use crate::util::redact;

/// Resultado de uma busca nas duas fontes.
#[derive(Debug, Default)]
pub struct Fetched {
    pub lyrics: Option<Lyrics>,
    /// As fontes consultadas responderam (sem falha de rede/HTTP): pode ir para o cache.
    pub definitive: bool,
}

/// Escolha entre a letra oficial e a do LRCLIB (função pura, testada).
pub fn pick(official: Option<Lyrics>, lrclib: Option<Lyrics>) -> Option<Lyrics> {
    if official.as_ref().is_some_and(|l| l.synced) {
        return official;
    }
    match (official, lrclib) {
        (_, Some(l)) if l.synced => Some(l),
        (Some(o), _) => Some(o),
        (None, l) => l,
    }
}

/// Busca nas fontes (sem cache).
pub async fn fetch(api: &InnerTube, lyrics_id: Option<&str>, track: &Track) -> Fetched {
    let mut ok = true;
    let official = match lyrics_id {
        Some(id) => match api.lyrics(id).await {
            Ok(l) => l,
            Err(e) => {
                tracing::debug!("letra oficial: {}", redact::error(&e));
                ok = false;
                None
            }
        },
        None => None,
    };
    if official.as_ref().is_some_and(|l| l.synced) {
        return Fetched { lyrics: official, definitive: true };
    }
    let lrclib = match crate::api::lrclib::fetch(api.http(), track).await {
        Ok(l) => l,
        Err(e) => {
            tracing::debug!("lrclib: {}", redact::error(&e));
            ok = false;
            None
        }
    };
    let lyrics = pick(official, lrclib);
    Fetched { definitive: ok || lyrics.is_some(), lyrics }
}

/// Teto do `.lrc` local (uma letra com tempos tem poucos KB).
pub const MAX_LRC_BYTES: u64 = 512 * 1024;
/// Rótulo da fonte mostrado sob a letra.
pub const SOURCE_LOCAL: &str = "Fonte: arquivo .lrc ao lado da música";

/// Texto de um `.lrc`: UTF-8 (com ou sem BOM), UTF-16 com BOM ou, se não for
/// UTF-8 válido, Windows-1252/Latin-1 (`.lrc` antigos de players do Windows).
pub fn decode_text(b: &[u8]) -> String {
    if let Some(rest) = b.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(rest).into_owned();
    }
    let utf16 = |rest: &[u8], le: bool| {
        let units: Vec<u16> = rest.as_chunks::<2>().0.iter().map(|c| if le { u16::from_le_bytes(*c) } else { u16::from_be_bytes(*c) }).collect();
        String::from_utf16_lossy(&units)
    };
    if let Some(rest) = b.strip_prefix(&[0xFF, 0xFE]) {
        return utf16(rest, true);
    }
    if let Some(rest) = b.strip_prefix(&[0xFE, 0xFF]) {
        return utf16(rest, false);
    }
    match std::str::from_utf8(b) {
        Ok(s) => s.to_owned(),
        Err(_) => b.iter().map(|&c| c as char).collect(),
    }
}

/// v2.0: letra do `.lrc` com o mesmo nome do arquivo de áudio (só leitura; até
/// [`MAX_LRC_BYTES`]). Com tempos = sincronizada; sem tempos = texto.
pub fn sidecar_lrc(audio: &std::path::Path) -> Option<Lyrics> {
    let p = audio.with_extension("lrc");
    let meta = std::fs::metadata(&p).ok()?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_LRC_BYTES {
        return None;
    }
    let text = decode_text(&std::fs::read(&p).ok()?);
    let clean = |t: &str| t.chars().filter(|c| !c.is_control()).take(500).collect::<String>();
    let synced: Vec<crate::models::LyricLine> = crate::api::lrclib::parse_lrc(&text)
        .into_iter()
        .take(5000)
        .map(|l| crate::models::LyricLine { start_ms: l.start_ms, text: clean(&l.text) })
        .collect();
    if !synced.is_empty() {
        return Some(Lyrics::new(synced, SOURCE_LOCAL));
    }
    let plain: Vec<crate::models::LyricLine> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !(l.starts_with('[') && l.ends_with(']')))
        .take(5000)
        .map(|l| crate::models::LyricLine { start_ms: None, text: clean(l) })
        .collect();
    (!plain.is_empty()).then(|| Lyrics::new(plain, SOURCE_LOCAL))
}

/// Cache primeiro; senão busca e grava. `lyrics_id` vem do `next` da faixa.
/// v2.0: arquivo do PC com `.lrc` ao lado = essa letra, antes do cache.
pub async fn cached(api: &InnerTube, store: &Store, lyrics_id: Option<&str>, track: &Track) -> anyhow::Result<Option<Lyrics>> {
    if let Some(path) = track.local_path.clone() {
        let local = tokio::task::spawn_blocking(move || sidecar_lrc(std::path::Path::new(&path))).await.ok().flatten();
        if local.is_some() {
            return Ok(local);
        }
    }
    if let Some(hit) = store.lyrics_get(&track.video_id) {
        return Ok(hit);
    }
    let f = fetch(api, lyrics_id, track).await;
    if f.definitive {
        store.lyrics_put(&track.video_id, f.lyrics.as_ref());
    } else if f.lyrics.is_none() {
        anyhow::bail!("não foi possível buscar a letra (sem conexão?)");
    }
    Ok(f.lyrics)
}

/// Para downloads offline: garante a letra no cache (descobre o `MPLY…` pelo `next`).
pub async fn prefetch(api: &InnerTube, store: &Store, track: &Track) {
    if store.lyrics_get(&track.video_id).is_some() {
        return;
    }
    let lyrics_id = match api.watch_info(&track.video_id, None).await {
        Ok(info) => info.lyrics_id,
        Err(e) => {
            tracing::debug!("letra offline (next): {}", redact::error(&e));
            None
        }
    };
    let f = fetch(api, lyrics_id.as_deref(), track).await;
    if f.definitive {
        store.lyrics_put(&track.video_id, f.lyrics.as_ref());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::LyricLine;

    fn l(synced: bool, src: &str) -> Lyrics {
        let line = LyricLine { start_ms: synced.then_some(1000), text: "a".into() };
        Lyrics::new(vec![line], src)
    }

    #[test]
    fn strategy_prefers_synced_then_official() {
        assert_eq!(pick(Some(l(true, "yt")), Some(l(true, "lrc"))).unwrap().source, "yt");
        assert_eq!(pick(Some(l(false, "yt")), Some(l(true, "lrc"))).unwrap().source, "lrc");
        assert_eq!(pick(Some(l(false, "yt")), Some(l(false, "lrc"))).unwrap().source, "yt");
        assert_eq!(pick(None, Some(l(false, "lrc"))).unwrap().source, "lrc");
        assert!(pick(None, None).is_none());
    }

    /// Cache: letra gravada volta idêntica (abre offline); "sem letra" expira em 7 dias.
    #[test]
    fn sqlite_cache_roundtrip_and_miss_ttl() {
        let store = Store::in_memory(1).unwrap();
        assert!(store.lyrics_get("aaaaaaaaaaa").is_none(), "nunca buscada");
        let lyr = Lyrics::new(
            vec![
                LyricLine { start_ms: Some(1500), text: "Primeira".into() },
                LyricLine { start_ms: Some(4000), text: "Ção — ✓ 日本".into() },
            ],
            "Fonte: LRCLIB",
        );
        store.lyrics_put("aaaaaaaaaaa", Some(&lyr));
        assert_eq!(store.lyrics_get("aaaaaaaaaaa"), Some(Some(lyr.clone())));
        store.lyrics_put("bbbbbbbbbbb", None);
        assert_eq!(store.lyrics_get("bbbbbbbbbbb"), Some(None), "ausência confirmada");
        assert_eq!(store.lyrics_count(), 2);
        // Ausência antiga: busca de novo.
        store.lyrics_put_at_for_test("bbbbbbbbbbb", crate::cache::url_cache::now_unix() as i64 - crate::cache::store::LYRICS_MISS_TTL - 1);
        assert!(store.lyrics_get("bbbbbbbbbbb").is_none());
        // Persistência real em disco (nova conexão = "próxima execução").
        let dir = std::env::temp_dir().join(format!("ytm-lyrics-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("library.db");
        Store::open(&db).unwrap().lyrics_put("ccccccccccc", Some(&lyr));
        assert_eq!(Store::open(&db).unwrap().lyrics_get("ccccccccccc"), Some(Some(lyr)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// v2.0: `.lrc` ao lado do arquivo do PC — UTF-8 com BOM, UTF-16 e Latin-1;
    /// sincronizado ou só texto; grande demais ou ausente = nada.
    #[test]
    fn v20_sidecar_lrc_encodings_and_limits() {
        let dir = std::env::temp_dir().join(format!("ytm-lrc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let audio = dir.join("Canção.flac");
        assert!(sidecar_lrc(&audio).is_none(), "sem .lrc");

        let mut bom = vec![0xEF, 0xBB, 0xBF];
        bom.extend_from_slice("[ti:x]
[00:01.00]Olá
[00:03.50]Coração
".as_bytes());
        std::fs::write(dir.join("Canção.lrc"), &bom).unwrap();
        let l = sidecar_lrc(&audio).expect("letra local");
        assert!(l.synced);
        assert_eq!(l.source, SOURCE_LOCAL);
        assert_eq!(l.lines.iter().map(|x| x.text.as_str()).collect::<Vec<_>>(), ["Olá", "Coração"]);

        let mut utf16 = vec![0xFF, 0xFE];
        for u in "[00:02.00]さくら さくら".encode_utf16() {
            utf16.extend_from_slice(&u.to_le_bytes());
        }
        std::fs::write(dir.join("Canção.lrc"), &utf16).unwrap();
        assert_eq!(sidecar_lrc(&audio).unwrap().lines[0].text, "さくら さくら");

        std::fs::write(dir.join("Canção.lrc"), b"Linha sem tempo\n[ar:Banda]\nCora\xe7\xe3o\n").unwrap();
        let plain = sidecar_lrc(&audio).unwrap();
        assert!(!plain.synced);
        assert_eq!(plain.lines.iter().map(|x| x.text.as_str()).collect::<Vec<_>>(), ["Linha sem tempo", "Coração"], "Latin-1");

        std::fs::write(dir.join("Canção.lrc"), vec![b'a'; MAX_LRC_BYTES as usize + 1]).unwrap();
        assert!(sidecar_lrc(&audio).is_none(), "grande demais");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
