//! Letras com cache local: oficial do YouTube Music (sincronizada) → LRCLIB
//! (sincronizada) → oficial em texto → LRCLIB em texto. O resultado fica no
//! SQLite por `videoId` (`Store::lyrics_*`): abre na hora na próxima vez e
//! funciona sem rede (modo offline). "Sem letra" só é gravado quando as duas
//! fontes responderam de fato (erro de rede não vira ausência permanente).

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

/// Cache primeiro; senão busca e grava. `lyrics_id` vem do `next` da faixa.
pub async fn cached(api: &InnerTube, store: &Store, lyrics_id: Option<&str>, track: &Track) -> anyhow::Result<Option<Lyrics>> {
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
}
