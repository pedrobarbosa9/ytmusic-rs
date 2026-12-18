//! Cache de URLs de áudio resolvidas pelo yt-dlp (válidas por até 5 horas),
//! persistido na tabela `stream_urls` do [`Store`](super::store::Store).

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::store::{CachedStream, Store};

const MAX_AGE_SECS: u64 = 5 * 3600;
/// Margem de segurança antes da expiração real da URL (`expire=` do googlevideo).
const SAFETY_SECS: u64 = 10 * 60;

pub fn now_unix() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or(Duration::ZERO).as_secs()
}

pub struct UrlCache {
    store: Arc<Store>,
}

impl UrlCache {
    pub fn new(store: Arc<Store>) -> Self {
        Self { store }
    }

    pub fn get(&self, video_id: &str) -> Option<CachedStream> {
        self.store.url_get(video_id)
    }

    pub fn put(&self, video_id: &str, url: &str, ext: &str, duration: Option<Duration>) {
        let now = now_unix();
        let expires_at = valid_until(url, now);
        if expires_at <= now {
            return;
        }
        let entry = CachedStream {
            url: url.to_owned(),
            ext: ext.to_owned(),
            duration_ms: duration.map(|d| d.as_millis() as u64),
            expires_at,
        };
        self.store.url_put(video_id, &entry);
    }

    pub fn invalidate(&self, video_id: &str) {
        self.store.url_invalidate(video_id);
    }

    /// 2.0.0: loudness guardado do vídeo (ver [`Store::loudness_get`]).
    pub fn loudness(&self, video_id: &str) -> Option<Option<f32>> {
        self.store.loudness_get(video_id)
    }

    pub fn remember_loudness(&self, video_id: &str, lufs: Option<f32>) {
        self.store.loudness_put(video_id, lufs);
    }
}

/// Até quando a URL pode ser usada: a validade dela com margem, no máximo
/// [`MAX_AGE_SECS`] a partir de `now`.
pub fn valid_until(url: &str, now: u64) -> u64 {
    let cap = now + MAX_AGE_SECS;
    url_expire_param(url).map_or(cap, |exp| cap.min(exp.saturating_sub(SAFETY_SECS)))
}

/// Extrai o parâmetro `expire=<unix>` das URLs do googlevideo.
fn url_expire_param(url: &str) -> Option<u64> {
    url.split_once('?')
        .and_then(|(_, q)| q.split('&').find_map(|kv| kv.strip_prefix("expire=")))
        .and_then(|v| v.parse().ok())
        .or_else(|| {
            // Formato alternativo: /expire/<unix>/ no path
            let idx = url.find("/expire/")?;
            url[idx + 8..].split('/').next()?.parse().ok()
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_expire() {
        assert_eq!(url_expire_param("https://x.googlevideo.com/videoplayback?a=1&expire=1700000000&b=2"), Some(1700000000));
        assert_eq!(url_expire_param("https://x/videoplayback/expire/1700000001/id/x"), Some(1700000001));
        assert_eq!(url_expire_param("https://x/?a=1"), None);
    }
}
