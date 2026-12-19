//! Banco local (SQLite) do app: capas em disco com teto de tamanho, URLs de
//! áudio resolvidas, histórico de buscas e metadados/histórico de faixas.
//!
//! Chaves de capas são hashes SHA-1 — nenhum dado externo vira nome de arquivo.

use std::path::Path;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::time::Duration;
use std::sync::Mutex;

use anyhow::{Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use sha1::{Digest, Sha1};

use super::url_cache::now_unix;
use crate::audio::eq::{EqPreset, EqSettings};
use crate::models::{
    plays_label, relative_when, ArtistStat, AudioQuality, CloseAction, Hotkeys, LocalStats, Lyrics, NightbotFallback, OfflineFormat,
    Page, PageKind, PoolEntry, SavedPlayer, Settings, StatsPeriod, Track, TrackStat, MAX_CROSSFADE_SECS, MAX_RECONNECT_SECS,
    MAX_REQUEST_MINUTES,
};

/// Teto do cache de capas em disco; a limpeza desce até `COVERS_TARGET`.
pub const COVERS_MAX_BYTES: u64 = 250 * 1024 * 1024;
const COVERS_TARGET_BYTES: u64 = 200 * 1024 * 1024;
const SEARCH_HISTORY_MAX: i64 = 200;
/// "Sem letra" confirmado vale 7 dias (a letra pode ser publicada depois).
pub const LYRICS_MISS_TTL: i64 = 7 * 24 * 3600;
/// Teto do pool de pedidos do Nightbot (os concluídos há mais tempo saem primeiro).
pub const POOL_MAX: i64 = 2000;
/// Estatísticas: mais tocadas / artistas mostrados.
pub const STATS_TOP: usize = 10;
/// Histórico local carregado na aba Estatísticas (faixas distintas mais recentes).
pub const HISTORY_MAX: usize = 2000;
/// Extensões aceitas para arquivos offline (nada vindo de fora vira nome de arquivo).
pub const OFFLINE_EXTS: [&str; 2] = ["m4a", "webm"];
/// v1.6: faixas com ajuste de sincronia da letra lembrado (as mais recentes ficam).
pub const LYRICS_OFFSETS_MAX: usize = 2000;
/// Letras guardadas (~2–15 KB cada).
pub const LYRICS_MAX: i64 = 5000;
/// v2.1.0: romanizações/traduções de letra guardadas (~2–6 KB cada).
pub const LYRICS_EXTRA_MAX: i64 = 4000;
/// v2.1.4: "sem clipe" vale 14 dias (o artista pode publicar um); um clipe achado é
/// conferido de novo depois de 90 (títulos e canais mudam).
pub const CLIP_MISS_TTL: i64 = 14 * 24 * 3600;
pub const CLIP_TTL: i64 = 90 * 24 * 3600;
pub const CLIP_LINKS_MAX: i64 = 4000;
/// v1.6: faixas longas com posição lembrada para retomar.
pub const RESUME_MAX: usize = 500;
/// 2.0.0: teto da tabela `loudness` (~20 bytes de dado por linha).
pub const LOUDNESS_MAX_ROWS: i64 = 20_000;
/// v1.7: itens da blacklist do Song Request.
pub const BLACKLIST_MAX: i64 = 1000;
/// Teto do id gravado nas tabelas da v1.6 (`videoId` = 11; `local:<hash>` = 22).
const MAX_ID_CHARS: usize = 64;

pub struct Store {
    conn: Mutex<Connection>,
    covers_bytes: AtomicU64,
    covers_max: u64,
    /// Carimbo monotônico (ms) para ordenar LRU/histórico sem empates.
    last_stamp: AtomicI64,
}

#[derive(Debug, Clone)]
pub struct CachedStream {
    pub url: String,
    pub ext: String,
    pub duration_ms: Option<u64>,
    pub expires_at: u64,
}

pub fn cover_key(url: &str, px: u32) -> String {
    let mut h = Sha1::new();
    h.update(url.as_bytes());
    h.update(px.to_le_bytes());
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        let conn = Connection::open(path).with_context(|| format!("abrindo {}", path.display()))?;
        Self::init(conn, COVERS_MAX_BYTES)
    }

    #[cfg(test)]
    pub fn in_memory(covers_max: u64) -> Result<Self> {
        Self::init(Connection::open_in_memory()?, covers_max)
    }

    fn init(conn: Connection, covers_max: u64) -> Result<Self> {
        // Outro processo com o mesmo banco (segunda instância, antivírus, backup):
        // espera até 5 s pelo lock em vez de falhar com SQLITE_BUSY.
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.execute_batch(
            "PRAGMA foreign_keys=ON;
             PRAGMA journal_mode=WAL;
             PRAGMA synchronous=NORMAL;
             PRAGMA cache_size=-2048;           -- ~2 MB de cache de páginas
             PRAGMA temp_store=MEMORY;
             CREATE TABLE IF NOT EXISTS covers(
                 key TEXT PRIMARY KEY, data BLOB NOT NULL, size INTEGER NOT NULL, last_access INTEGER NOT NULL);
             CREATE INDEX IF NOT EXISTS covers_lru ON covers(last_access);
             CREATE TABLE IF NOT EXISTS stream_urls(
                 video_id TEXT PRIMARY KEY, url TEXT NOT NULL, ext TEXT NOT NULL,
                 duration_ms INTEGER, expires_at INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS search_history(query TEXT PRIMARY KEY, used_at INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS tracks(
                 video_id TEXT PRIMARY KEY, title TEXT NOT NULL, artist TEXT NOT NULL, album TEXT,
                 duration_ms INTEGER, thumbnail TEXT, updated_at INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS plays(id INTEGER PRIMARY KEY AUTOINCREMENT, video_id TEXT NOT NULL, played_at INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS settings(key TEXT PRIMARY KEY, value TEXT NOT NULL);
             -- Modo offline: faixas baixadas (arquivo = <pasta offline>/<videoId>.m4a).
             CREATE TABLE IF NOT EXISTS offline_tracks(
                 video_id TEXT PRIMARY KEY, title TEXT NOT NULL, artist TEXT NOT NULL, album TEXT,
                 duration_ms INTEGER, thumbnail TEXT, size INTEGER NOT NULL, loudness_lufs REAL,
                 manual INTEGER NOT NULL DEFAULT 0, added_at INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS offline_playlists(playlist_id TEXT PRIMARY KEY, title TEXT NOT NULL, added_at INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS offline_links(
                 playlist_id TEXT NOT NULL, video_id TEXT NOT NULL, position INTEGER NOT NULL,
                 PRIMARY KEY(playlist_id, video_id));
             -- Letras já buscadas (JSON de `Lyrics`; NULL = confirmado sem letra).
             CREATE TABLE IF NOT EXISTS lyrics(
                 video_id TEXT PRIMARY KEY, json TEXT, synced INTEGER NOT NULL DEFAULT 0,
                 source TEXT NOT NULL DEFAULT '', fetched_at INTEGER NOT NULL);
             -- Pedidos do Nightbot que tocaram até o fim (pool comunitário).
             CREATE TABLE IF NOT EXISTS nightbot_request_pool(
                 video_id TEXT PRIMARY KEY, title TEXT NOT NULL, artist TEXT NOT NULL,
                 duration_ms INTEGER, requested_by TEXT, added_at INTEGER NOT NULL);
             -- v1.3: estatísticas locais (período e histórico sem varrer a tabela inteira).
             CREATE INDEX IF NOT EXISTS plays_at ON plays(played_at);
             CREATE INDEX IF NOT EXISTS plays_video ON plays(video_id, played_at);
             -- v1.6: ajuste fino da sincronia da letra por faixa (ms; > 0 atrasa a letra).
             CREATE TABLE IF NOT EXISTS lyrics_offsets(
                 video_id TEXT PRIMARY KEY, offset_ms INTEGER NOT NULL, updated_at INTEGER NOT NULL);
             -- v1.6: onde parou nas faixas longas (> 20 min: sets, lives, podcasts).
             -- v1.7: blacklist da moderação do Song Request (música ou canal/artista).
             CREATE TABLE IF NOT EXISTS nightbot_blacklist(
                 kind TEXT NOT NULL, value TEXT NOT NULL, label TEXT NOT NULL, added_at INTEGER NOT NULL,
                 PRIMARY KEY(kind, value));
             CREATE TABLE IF NOT EXISTS resume_positions(
                 video_id TEXT PRIMARY KEY, position_ms INTEGER NOT NULL, duration_ms INTEGER NOT NULL,
                 updated_at INTEGER NOT NULL);
             -- 2.0.0: loudness (LUFS) do endpoint `player` por vídeo (NULL = o YouTube não
             -- informa). Com ele o som não espera o `player` quando a URL já está em cache.
             CREATE TABLE IF NOT EXISTS loudness(
                 video_id TEXT PRIMARY KEY, lufs REAL, updated_at INTEGER NOT NULL);
             -- v2.1.0: romanização (`romaji`) e tradução (`tr:<idioma>`) da letra. `hash` =
             -- versos de origem (letra trocada = busca de novo); json = um texto por verso
             -- ou `[]` (nada a mostrar: já no alfabeto/idioma do usuário).
             CREATE TABLE IF NOT EXISTS lyrics_extra(
                 video_id TEXT NOT NULL, kind TEXT NOT NULL, hash TEXT NOT NULL, json TEXT NOT NULL,
                 updated_at INTEGER NOT NULL, PRIMARY KEY(video_id, kind));
             -- v2.1.4: clipe oficial achado pela busca (JSON de `Track`; NULL = nenhum
             -- passou nos critérios). `rules` = versão dos critérios (`api::clip::RULES`).
             CREATE TABLE IF NOT EXISTS clip_links(
                 video_id TEXT PRIMARY KEY, clip TEXT, rules INTEGER NOT NULL, checked_at INTEGER NOT NULL);",
        )?;
        // v1.3: formato do arquivo offline (`m4a` até a v1.2; `webm` = Opus).
        let has_ext = conn
            .prepare("SELECT 1 FROM pragma_table_info('offline_tracks') WHERE name='ext'")?
            .exists([])?;
        if !has_ext {
            conn.execute_batch("ALTER TABLE offline_tracks ADD COLUMN ext TEXT NOT NULL DEFAULT 'm4a';")?;
        }
        let now = now_unix() as i64;
        conn.execute("DELETE FROM stream_urls WHERE expires_at <= ?1", [now])?;
        let total: i64 = conn.query_row("SELECT COALESCE(SUM(size),0) FROM covers", [], |r| r.get(0))?;
        let store = Self {
            conn: Mutex::new(conn),
            covers_bytes: AtomicU64::new(total as u64),
            covers_max,
            last_stamp: AtomicI64::new(0),
        };
        store.evict_covers_if_needed()?;
        Ok(store)
    }

    fn stamp(&self) -> i64 {
        let now = (crate::cache::url_cache::now_unix() as i64) * 1000
            + std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.subsec_millis() as i64)
                .unwrap_or(0);
        let prev = self.last_stamp.fetch_max(now, Ordering::Relaxed);
        if prev >= now {
            self.last_stamp.fetch_add(1, Ordering::Relaxed) + 1
        } else {
            now
        }
    }

    fn conn(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|p| p.into_inner())
    }

    // ---- capas ---------------------------------------------------------------

    pub fn cover_get(&self, key: &str) -> Option<Vec<u8>> {
        let conn = self.conn();
        let data: Vec<u8> =
            conn.query_row("SELECT data FROM covers WHERE key=?1", [key], |r| r.get(0)).optional().ok()??;
        let _ = conn.execute("UPDATE covers SET last_access=?2 WHERE key=?1", params![key, self.stamp()]);
        Some(data)
    }

    pub fn cover_put(&self, key: &str, data: &[u8]) -> Result<()> {
        {
            let conn = self.conn();
            let old: Option<i64> =
                conn.query_row("SELECT size FROM covers WHERE key=?1", [key], |r| r.get(0)).optional()?;
            conn.execute(
                "INSERT OR REPLACE INTO covers(key,data,size,last_access) VALUES(?1,?2,?3,?4)",
                params![key, data, data.len() as i64, self.stamp()],
            )?;
            if let Some(o) = old {
                self.covers_bytes.fetch_sub(o as u64, Ordering::Relaxed);
            }
            self.covers_bytes.fetch_add(data.len() as u64, Ordering::Relaxed);
        }
        self.evict_covers_if_needed()
    }

    /// Apaga uma capa (bytes corrompidos/truncados no cache: volta da CDN).
    pub fn cover_remove(&self, key: &str) {
        let conn = self.conn();
        let size: Option<i64> = conn.query_row("SELECT size FROM covers WHERE key=?1", [key], |r| r.get(0)).optional().ok().flatten();
        if let Some(s) = size {
            if conn.execute("DELETE FROM covers WHERE key=?1", [key]).is_ok() {
                self.covers_bytes.fetch_sub(s as u64, Ordering::Relaxed);
            }
        }
    }

    /// "Limpar cache de capas": apaga todas (voltam da CDN quando aparecerem).
    pub fn covers_clear(&self) -> u64 {
        let freed = self.covers_bytes();
        let conn = self.conn();
        if conn.execute("DELETE FROM covers", []).is_ok() {
            self.covers_bytes.store(0, Ordering::Relaxed);
            // Devolve o espaço ao disco. v1.8.0: em modo WAL o `VACUUM` escreve o banco
            // novo no WAL e o arquivo principal só encolhe no checkpoint **seguinte** —
            // sem ele o library.db ficava com o tamanho antigo (medido: 211,8 MB depois
            // de "210 MB liberados") até o app fechar. Medido: ~0,12 s com o cache cheio.
            let _ = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE); VACUUM; PRAGMA wal_checkpoint(TRUNCATE);");
            freed
        } else {
            0
        }
    }

    pub fn covers_bytes(&self) -> u64 {
        self.covers_bytes.load(Ordering::Relaxed)
    }

    /// LRU por `last_access` até ficar abaixo do alvo.
    fn evict_covers_if_needed(&self) -> Result<()> {
        if self.covers_bytes() <= self.covers_max {
            return Ok(());
        }
        let target = if self.covers_max == COVERS_MAX_BYTES { COVERS_TARGET_BYTES } else { self.covers_max * 4 / 5 };
        let conn = self.conn();
        let mut stmt = conn.prepare("SELECT key,size FROM covers ORDER BY last_access ASC")?;
        let rows: Vec<(String, i64)> = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?;
        drop(stmt);
        let mut total = self.covers_bytes();
        let tx = conn.unchecked_transaction()?;
        for (key, size) in rows {
            if total <= target {
                break;
            }
            tx.execute("DELETE FROM covers WHERE key=?1", [&key])?;
            total = total.saturating_sub(size as u64);
        }
        tx.commit()?;
        self.covers_bytes.store(total, Ordering::Relaxed);
        tracing::debug!("cache de capas reduzido para {} KB", total / 1024);
        Ok(())
    }

    // ---- URLs de áudio -------------------------------------------------------

    pub fn url_get(&self, video_id: &str) -> Option<CachedStream> {
        self.conn()
            .query_row(
                "SELECT url,ext,duration_ms,expires_at FROM stream_urls WHERE video_id=?1 AND expires_at>?2",
                params![video_id, now_unix() as i64],
                |r| {
                    Ok(CachedStream {
                        url: r.get(0)?,
                        ext: r.get(1)?,
                        duration_ms: r.get::<_, Option<i64>>(2)?.map(|d| d as u64),
                        expires_at: r.get::<_, i64>(3)? as u64,
                    })
                },
            )
            .optional()
            .ok()?
    }

    pub fn url_put(&self, video_id: &str, s: &CachedStream) {
        let _ = self.conn().execute(
            "INSERT OR REPLACE INTO stream_urls(video_id,url,ext,duration_ms,expires_at) VALUES(?1,?2,?3,?4,?5)",
            params![video_id, s.url, s.ext, s.duration_ms.map(|d| d as i64), s.expires_at as i64],
        );
    }

    pub fn url_invalidate(&self, video_id: &str) {
        let _ = self.conn().execute("DELETE FROM stream_urls WHERE video_id=?1", [video_id]);
    }

    // ---- histórico de buscas -------------------------------------------------

    pub fn search_add(&self, query: &str) {
        let q = query.trim();
        if q.is_empty() || q.len() > 200 {
            return;
        }
        let conn = self.conn();
        let _ = conn.execute(
            "INSERT OR REPLACE INTO search_history(query,used_at) VALUES(?1,?2)",
            params![q, self.stamp()],
        );
        let _ = conn.execute(
            "DELETE FROM search_history WHERE query NOT IN (SELECT query FROM search_history ORDER BY used_at DESC LIMIT ?1)",
            [SEARCH_HISTORY_MAX],
        );
    }

    pub fn search_history(&self, prefix: &str, limit: usize) -> Vec<String> {
        let conn = self.conn();
        // Prefixo exato (sem LIKE: `%`/`_` digitados não viram curingas).
        let prefix = prefix.trim();
        let Ok(mut stmt) = conn.prepare(
            "SELECT query FROM search_history WHERE substr(query, 1, length(?1)) = ?1 ORDER BY used_at DESC LIMIT ?2",
        ) else {
            return Vec::new();
        };
        stmt.query_map(params![prefix, limit as i64], |r| r.get(0))
            .map(|rows| rows.flatten().collect())
            .unwrap_or_default()
    }

    pub fn search_remove(&self, query: &str) {
        let _ = self.conn().execute("DELETE FROM search_history WHERE query=?1", [query]);
    }

    // ---- metadados / histórico local de reprodução ---------------------------

    pub fn record_play(&self, t: &Track) {
        let conn = self.conn();
        let now = now_unix() as i64;
        let _ = conn.execute(
            "INSERT OR REPLACE INTO tracks(video_id,title,artist,album,duration_ms,thumbnail,updated_at)
             VALUES(?1,?2,?3,?4,?5,?6,?7)",
            params![
                t.video_id,
                t.title,
                t.artist,
                t.album,
                t.duration.map(|d| d.as_millis() as i64),
                t.thumbnail,
                now
            ],
        );
        let _ = conn.execute("INSERT INTO plays(video_id,played_at) VALUES(?1,?2)", params![t.video_id, now]);
    }

    // ---- estatísticas locais (v1.3) ----------------------------------------------

    /// Mais tocadas, artistas mais ouvidos e histórico pesquisável, só do SQLite
    /// local: funciona offline, sem login e com o histórico da conta pausado.
    pub fn local_stats(&self, period: StatsPeriod, now: i64) -> LocalStats {
        let since = period.since(now).unwrap_or(i64::MIN);
        let conn = self.conn();
        let track_of = |r: &rusqlite::Row<'_>| -> rusqlite::Result<Track> {
            Ok(Track {
                video_id: r.get(0)?,
                title: r.get(1)?,
                artist: r.get(2)?,
                album: r.get(3)?,
                duration: r.get::<_, Option<i64>>(4)?.filter(|&ms| ms > 0).map(|ms| std::time::Duration::from_millis(ms as u64)),
                thumbnail: r.get(5)?,
                ..Default::default()
            })
        };
        let (plays, listened_ms) = conn
            .query_row(
                "SELECT COUNT(*), COALESCE(SUM(MAX(COALESCE(t.duration_ms,0),0)),0)
                 FROM plays p LEFT JOIN tracks t ON t.video_id=p.video_id WHERE p.played_at >= ?1",
                [since],
                |r| Ok((r.get::<_, i64>(0)?.max(0) as u64, r.get::<_, i64>(1)?.max(0) as u64)),
            )
            .unwrap_or((0, 0));
        let top_tracks: Vec<TrackStat> = conn
            .prepare(
                "SELECT t.video_id,t.title,t.artist,t.album,t.duration_ms,t.thumbnail, COUNT(*) AS n, MAX(p.played_at) AS last
                 FROM plays p JOIN tracks t ON t.video_id=p.video_id WHERE p.played_at >= ?1
                 GROUP BY p.video_id ORDER BY n DESC, last DESC LIMIT ?2",
            )
            .and_then(|mut st| {
                st.query_map(params![since, STATS_TOP as i64], |r| {
                    Ok(TrackStat { track: track_of(r)?, plays: r.get::<_, i64>(6)? as u32, last_played: r.get(7)? })
                })
                .map(|rows| rows.flatten().collect())
            })
            .unwrap_or_default();
        // Artistas: agrupa pelo artista principal ("A, B & C" conta para A).
        let mut artists: std::collections::HashMap<String, (String, u32)> = std::collections::HashMap::new();
        if let Ok(mut st) = conn.prepare(
            "SELECT t.artist, COUNT(*) FROM plays p JOIN tracks t ON t.video_id=p.video_id
             WHERE p.played_at >= ?1 GROUP BY t.artist",
        ) {
            if let Ok(rows) = st.query_map([since], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? as u32))) {
                for (artist, n) in rows.flatten() {
                    let main = crate::api::lrclib::clean_artist(&artist);
                    if main.is_empty() {
                        continue;
                    }
                    let e = artists.entry(main.to_lowercase()).or_insert_with(|| (main.clone(), 0));
                    e.1 += n;
                }
            }
        }
        let mut top_artists: Vec<ArtistStat> = artists.into_values().map(|(name, plays)| ArtistStat { name, plays }).collect();
        top_artists.sort_by(|a, b| b.plays.cmp(&a.plays).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
        top_artists.truncate(STATS_TOP);
        // Histórico: todas as faixas já tocadas (o período não filtra), a mais recente primeiro.
        let history: Vec<Track> = conn
            .prepare(
                "SELECT t.video_id,t.title,t.artist,t.album,t.duration_ms,t.thumbnail, COUNT(*), MAX(p.played_at) AS last
                 FROM plays p JOIN tracks t ON t.video_id=p.video_id
                 GROUP BY p.video_id ORDER BY last DESC LIMIT ?1",
            )
            .and_then(|mut st| {
                st.query_map([HISTORY_MAX as i64], |r| {
                    let mut t = track_of(r)?;
                    let n: i64 = r.get(6)?;
                    let last: i64 = r.get(7)?;
                    // Coluna "álbum" da lista = quando tocou (o filtro também acha por ela).
                    let when = relative_when(now, last);
                    t.album = Some(if n > 1 { format!("{when}  •  {}", plays_label(n as u64)) } else { when });
                    Ok(t)
                })
                .map(|rows| rows.flatten().collect())
            })
            .unwrap_or_default();
        let mut page = Page::empty(PageKind::Playlist);
        page.title = Some("Histórico local".into());
        page.tracks = history;
        LocalStats { period, plays, listened_ms, top_tracks, top_artists, history: page }
    }

    /// Carimbo de uma reprodução (testes das estatísticas).
    #[cfg(test)]
    pub fn record_play_at(&self, t: &Track, at: i64) {
        self.record_play(t);
        let _ = self.conn().execute(
            "UPDATE plays SET played_at=?1 WHERE id=(SELECT MAX(id) FROM plays)",
            [at],
        );
    }

    // ---- letras -----------------------------------------------------------------

    /// Letra em cache: `Some(Some(l))` = letra, `Some(None)` = já confirmado que não
    /// há (vale [`LYRICS_MISS_TTL`]), `None` = nunca buscada.
    pub fn lyrics_get(&self, video_id: &str) -> Option<Option<Lyrics>> {
        let (json, at): (Option<String>, i64) = self
            .conn()
            .query_row("SELECT json, fetched_at FROM lyrics WHERE video_id=?1", [video_id], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()
            .ok()??;
        match json {
            Some(j) => serde_json::from_str::<Lyrics>(&j).ok().filter(|l| !l.lines.is_empty()).map(Some),
            None if now_unix() as i64 - at < LYRICS_MISS_TTL => Some(None),
            None => None,
        }
    }

    /// Grava a letra (ou a ausência dela) da faixa. v2.1.1: no máximo [`LYRICS_MAX`]
    /// faixas (era o único cache sem teto); as das músicas baixadas nunca saem.
    pub fn lyrics_put(&self, video_id: &str, lyrics: Option<&Lyrics>) {
        let json = lyrics.and_then(|l| serde_json::to_string(l).ok());
        let conn = self.conn();
        let _ = conn.execute(
            "INSERT OR REPLACE INTO lyrics(video_id,json,synced,source,fetched_at) VALUES(?1,?2,?3,?4,?5)",
            params![
                video_id,
                json,
                lyrics.is_some_and(|l| l.synced),
                lyrics.map_or("", |l| l.source.as_str()),
                now_unix() as i64
            ],
        );
        let n: i64 = conn.query_row("SELECT COUNT(*) FROM lyrics", [], |r| r.get(0)).unwrap_or(0);
        if n > LYRICS_MAX + LYRICS_MAX / 20 {
            let _ = conn.execute(
                "DELETE FROM lyrics WHERE video_id IN (SELECT video_id FROM lyrics
                   WHERE video_id NOT IN (SELECT video_id FROM offline_tracks) ORDER BY fetched_at LIMIT ?1)",
                [n - LYRICS_MAX],
            );
        }
    }

    /// v2.1.0: romanização/tradução guardada para estes versos (`hash`). Vetor vazio
    /// = já confirmado que não há o que mostrar; `None` = nunca buscada (ou letra trocada).
    pub fn lyrics_extra_get(&self, video_id: &str, kind: &str, hash: &str) -> Option<Vec<String>> {
        let json: String = self
            .conn()
            .query_row("SELECT json FROM lyrics_extra WHERE video_id=?1 AND kind=?2 AND hash=?3", [video_id, kind, hash], |r| r.get(0))
            .optional()
            .ok()??;
        serde_json::from_str(&json).ok()
    }

    /// Grava a versão da letra; no máximo [`LYRICS_EXTRA_MAX`] linhas (as mais antigas saem).
    pub fn lyrics_extra_put(&self, video_id: &str, kind: &str, hash: &str, lines: &[String]) {
        let Ok(json) = serde_json::to_string(lines) else { return };
        let id: String = video_id.chars().take(MAX_ID_CHARS).collect();
        let stamp = self.stamp();
        let conn = self.conn();
        let _ = conn.execute(
            "INSERT OR REPLACE INTO lyrics_extra(video_id,kind,hash,json,updated_at) VALUES(?1,?2,?3,?4,?5)",
            params![id, kind, hash, json, stamp],
        );
        let _ = conn.execute(
            "DELETE FROM lyrics_extra WHERE rowid NOT IN (SELECT rowid FROM lyrics_extra ORDER BY updated_at DESC LIMIT ?1)",
            [LYRICS_EXTRA_MAX],
        );
    }

    /// v2.1.4: clipe da música: `Some(Some(t))` = achado, `Some(None)` = nenhum passou
    /// ([`CLIP_MISS_TTL`]), `None` = nunca buscado, vencido ou de outra regra.
    pub fn clip_get(&self, video_id: &str, rules: i64) -> Option<Option<Track>> {
        let (json, at): (Option<String>, i64) = self
            .conn()
            .query_row("SELECT clip, checked_at FROM clip_links WHERE video_id=?1 AND rules=?2", params![video_id, rules], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()
            .ok()??;
        let age = now_unix() as i64 - at;
        match json {
            Some(j) if (0..CLIP_TTL).contains(&age) => {
                serde_json::from_str::<Track>(&j).ok().filter(|t| t.is_video && crate::util::validate::is_video_id(&t.video_id)).map(Some)
            }
            None if (0..CLIP_MISS_TTL).contains(&age) => Some(None),
            _ => None,
        }
    }

    /// Grava o resultado da busca do clipe (nunca uma falha); no máximo [`CLIP_LINKS_MAX`] linhas.
    pub fn clip_put(&self, video_id: &str, rules: i64, clip: Option<&Track>) {
        let json = clip.and_then(|t| serde_json::to_string(t).ok());
        let conn = self.conn();
        let _ = conn.execute(
            "INSERT OR REPLACE INTO clip_links(video_id,clip,rules,checked_at) VALUES(?1,?2,?3,?4)",
            params![video_id, json, rules, now_unix() as i64],
        );
        let _ = conn.execute(
            "DELETE FROM clip_links WHERE video_id NOT IN (SELECT video_id FROM clip_links ORDER BY checked_at DESC, rowid DESC LIMIT ?1)",
            [CLIP_LINKS_MAX],
        );
    }

    #[cfg(test)]
    pub fn clip_age_for_test(&self, video_id: &str, secs: i64) {
        let _ = self.conn().execute("UPDATE clip_links SET checked_at=checked_at-?2 WHERE video_id=?1", params![video_id, secs]);
    }

    /// 2.0.0: loudness conhecido do vídeo: `Some(Some(lufs))`, `Some(None)` = o
    /// YouTube não informa, `None` = nunca buscado.
    pub fn loudness_get(&self, video_id: &str) -> Option<Option<f32>> {
        let v: Option<f64> = self
            .conn()
            .query_row("SELECT lufs FROM loudness WHERE video_id=?1", [video_id], |r| r.get(0))
            .optional()
            .ok()??;
        Some(v.map(|x| x as f32).filter(|x| x.is_finite() && (-70.0..=10.0).contains(x)))
    }

    /// 2.0.0: guarda o loudness do vídeo (valor fora de −70…10 LUFS = "não informado").
    /// Fica no máximo [`LOUDNESS_MAX_ROWS`] entradas (as mais antigas saem).
    pub fn loudness_put(&self, video_id: &str, lufs: Option<f32>) {
        let lufs = lufs.filter(|x| x.is_finite() && (-70.0..=10.0).contains(x)).map(f64::from);
        let conn = self.conn();
        let _ = conn.execute(
            "INSERT OR REPLACE INTO loudness(video_id,lufs,updated_at) VALUES(?1,?2,?3)",
            params![video_id, lufs, self.stamp()],
        );
        let n: i64 = conn.query_row("SELECT COUNT(*) FROM loudness", [], |r| r.get(0)).unwrap_or(0);
        if n > LOUDNESS_MAX_ROWS + 500 {
            let _ = conn.execute(
                "DELETE FROM loudness WHERE video_id IN (SELECT video_id FROM loudness ORDER BY updated_at LIMIT ?1)",
                [n - LOUDNESS_MAX_ROWS],
            );
        }
    }

    #[cfg(test)]
    pub fn lyrics_put_at_for_test(&self, video_id: &str, at: i64) {
        let _ = self.conn().execute("UPDATE lyrics SET fetched_at=?2 WHERE video_id=?1", params![video_id, at]);
    }

    #[cfg(test)]
    pub fn lyrics_count(&self) -> i64 {
        self.conn().query_row("SELECT COUNT(*) FROM lyrics", [], |r| r.get(0)).unwrap_or(0)
    }

    // ---- v1.6: sincronia da letra e retomada de faixas longas --------------------

    /// Ajuste de sincronia salvo para a faixa (0 = nenhum).
    pub fn lyrics_offset(&self, video_id: &str) -> i32 {
        let v: Option<i64> = self
            .conn()
            .query_row("SELECT offset_ms FROM lyrics_offsets WHERE video_id=?1", [video_id], |r| r.get(0))
            .optional()
            .ok()
            .flatten();
        v.map_or(0, crate::models::clamp_lyrics_offset)
    }

    /// Grava o ajuste da faixa (0 apaga a linha). Mantém no máximo [`LYRICS_OFFSETS_MAX`].
    pub fn set_lyrics_offset(&self, video_id: &str, ms: i32) {
        let ms = crate::models::clamp_lyrics_offset(ms as i64);
        let id: String = video_id.chars().take(MAX_ID_CHARS).collect();
        let stamp = self.stamp();
        let conn = self.conn();
        if ms == 0 {
            let _ = conn.execute("DELETE FROM lyrics_offsets WHERE video_id=?1", [&id]);
            return;
        }
        let _ = conn.execute(
            "INSERT OR REPLACE INTO lyrics_offsets(video_id,offset_ms,updated_at) VALUES(?1,?2,?3)",
            params![id, ms, stamp],
        );
        let _ = conn.execute(
            "DELETE FROM lyrics_offsets WHERE video_id NOT IN
                 (SELECT video_id FROM lyrics_offsets ORDER BY updated_at DESC LIMIT ?1)",
            [LYRICS_OFFSETS_MAX as i64],
        );
    }

    /// Posição salva de uma faixa longa (`None` = começar do início).
    pub fn resume_get(&self, video_id: &str) -> Option<Duration> {
        let ms: i64 = self
            .conn()
            .query_row("SELECT position_ms FROM resume_positions WHERE video_id=?1", [video_id], |r| r.get(0))
            .optional()
            .ok()??;
        (ms > 0).then(|| Duration::from_millis(ms as u64))
    }

    /// Lembra onde a faixa longa parou ([`crate::models::resume_point`]); no fim
    /// dela esquece ([`crate::models::resume_finished`]); no começo e em faixa curta
    /// não mexe. Teto de [`RESUME_MAX`] faixas.
    pub fn resume_save(&self, video_id: &str, position: Duration, duration: Option<Duration>) {
        let id: String = video_id.chars().take(MAX_ID_CHARS).collect();
        let Some(pos) = crate::models::resume_point(position, duration) else {
            if crate::models::resume_finished(position, duration) {
                self.resume_clear(&id);
            }
            return;
        };
        let dur = duration.map_or(0, |d| d.as_millis() as i64);
        let stamp = self.stamp();
        let conn = self.conn();
        let _ = conn.execute(
            "INSERT OR REPLACE INTO resume_positions(video_id,position_ms,duration_ms,updated_at) VALUES(?1,?2,?3,?4)",
            params![id, pos.as_millis() as i64, dur, stamp],
        );
        let _ = conn.execute(
            "DELETE FROM resume_positions WHERE video_id NOT IN
                 (SELECT video_id FROM resume_positions ORDER BY updated_at DESC LIMIT ?1)",
            [RESUME_MAX as i64],
        );
    }

    pub fn resume_clear(&self, video_id: &str) {
        let _ = self.conn().execute("DELETE FROM resume_positions WHERE video_id=?1", [video_id]);
    }

    // ---- pool de pedidos do Nightbot -------------------------------------------

    /// Pedido que tocou até o fim: entra no pool (mesmo videoId = uma linha só,
    /// com quem pediu por último). Textos já vêm limpos do parser do Nightbot.
    pub fn pool_add(&self, t: &Track, requested_by: Option<&str>) {
        if !crate::util::validate::is_video_id(&t.video_id) {
            return;
        }
        let at = self.stamp();
        let conn = self.conn();
        let _ = conn.execute(
            "INSERT INTO nightbot_request_pool(video_id,title,artist,duration_ms,requested_by,added_at)
             VALUES(?1,?2,?3,?4,?5,?6)
             ON CONFLICT(video_id) DO UPDATE SET title=excluded.title, artist=excluded.artist,
               duration_ms=COALESCE(excluded.duration_ms, duration_ms),
               requested_by=COALESCE(excluded.requested_by, requested_by), added_at=excluded.added_at",
            params![
                t.video_id,
                t.title.chars().filter(|c| !c.is_control()).take(200).collect::<String>(),
                t.artist.chars().filter(|c| !c.is_control()).take(120).collect::<String>(),
                t.duration.map(|d| d.as_millis() as i64),
                requested_by.map(|u| u.chars().filter(|c| !c.is_control()).take(40).collect::<String>()),
                at
            ],
        );
        let _ = conn.execute(
            "DELETE FROM nightbot_request_pool WHERE video_id IN
               (SELECT video_id FROM nightbot_request_pool ORDER BY added_at DESC LIMIT -1 OFFSET ?1)",
            [POOL_MAX],
        );
    }

    /// Pool completo, concluídos mais recentes primeiro (`added_at` em ms).
    pub fn pool_list(&self) -> Vec<PoolEntry> {
        let conn = self.conn();
        let Ok(mut st) = conn.prepare(
            "SELECT video_id,title,artist,duration_ms,requested_by,added_at FROM nightbot_request_pool ORDER BY added_at DESC",
        ) else {
            return Vec::new();
        };
        st.query_map([], |r| {
            Ok(PoolEntry {
                video_id: r.get(0)?,
                title: r.get(1)?,
                artist: r.get(2)?,
                duration: r.get::<_, Option<i64>>(3)?.filter(|ms| *ms > 0).map(|ms| std::time::Duration::from_millis(ms as u64)),
                requested_by: r.get(4)?,
                added_at: r.get(5)?,
            })
        })
        .map(|rows| rows.flatten().collect())
        .unwrap_or_default()
    }

    pub fn pool_count(&self) -> usize {
        self.conn().query_row("SELECT COUNT(*) FROM nightbot_request_pool", [], |r| r.get::<_, i64>(0)).unwrap_or(0) as usize
    }

    pub fn pool_remove(&self, video_id: &str) {
        let _ = self.conn().execute("DELETE FROM nightbot_request_pool WHERE video_id=?1", [video_id]);
    }

    pub fn pool_clear(&self) {
        let _ = self.conn().execute("DELETE FROM nightbot_request_pool", []);
    }

    // ---- v1.7: moderação do Song Request ---------------------------------------

    /// Bloqueia uma música (videoId validado) ou um canal/artista (nome normalizado,
    /// não vazio). `false` = valor inválido. Teto [`BLACKLIST_MAX`] (os mais antigos saem).
    pub fn blacklist_add(&self, kind: crate::models::BlockKind, value: &str, label: &str) -> bool {
        use crate::models::BlockKind;
        let value = match kind {
            BlockKind::Video if crate::util::validate::is_video_id(value) => value.to_owned(),
            BlockKind::Artist => crate::models::artist_key(value),
            BlockKind::Video => return false,
        };
        if value.is_empty() {
            return false;
        }
        let label: String = label.chars().filter(|c| !c.is_control()).take(200).collect();
        let label = if label.trim().is_empty() { value.clone() } else { label.trim().to_owned() };
        let at = self.stamp();
        let conn = self.conn();
        let ok = conn
            .execute(
                "INSERT OR REPLACE INTO nightbot_blacklist(kind,value,label,added_at) VALUES(?1,?2,?3,?4)",
                params![kind.key(), value, label, at],
            )
            .is_ok();
        let _ = conn.execute(
            "DELETE FROM nightbot_blacklist WHERE rowid IN
               (SELECT rowid FROM nightbot_blacklist ORDER BY added_at DESC LIMIT -1 OFFSET ?1)",
            [BLACKLIST_MAX],
        );
        ok
    }

    pub fn blacklist_remove(&self, kind: crate::models::BlockKind, value: &str) {
        let _ = self.conn().execute("DELETE FROM nightbot_blacklist WHERE kind=?1 AND value=?2", params![kind.key(), value]);
    }

    /// Blacklist, da entrada mais recente para a mais antiga.
    pub fn blacklist_list(&self) -> Vec<crate::models::BlockEntry> {
        let conn = self.conn();
        let Ok(mut st) = conn.prepare("SELECT kind,value,label,added_at FROM nightbot_blacklist ORDER BY added_at DESC") else {
            return Vec::new();
        };
        st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, i64>(3)?)))
            .map(|rows| {
                rows.flatten()
                    .filter_map(|(k, value, label, added_at)| {
                        Some(crate::models::BlockEntry { kind: crate::models::BlockKind::from_key(&k)?, value, label, added_at })
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// v1.7 (anti-repetição): a música tocou (histórico local) desde `since` (s Unix)?
    pub fn played_since(&self, video_id: &str, since: u64) -> bool {
        self.conn()
            .query_row("SELECT 1 FROM plays WHERE video_id=?1 AND played_at>=?2 LIMIT 1", params![video_id, since as i64], |_| Ok(()))
            .optional()
            .ok()
            .flatten()
            .is_some()
    }

    // ---- preferências ---------------------------------------------------------

    pub fn settings(&self) -> Settings {
        let conn = self.conn();
        let get = |k: &str| -> Option<String> {
            conn.query_row("SELECT value FROM settings WHERE key=?1", [k], |r| r.get(0)).optional().ok()?
        };
        let d = Settings::default();
        let flag = |k: &str, def: bool| get(k).map_or(def, |v| v == "1");
        let text = |k: &str, def: &str| get(k).unwrap_or_else(|| def.to_owned());
        Settings {
            quality: get("quality").map_or(d.quality, |v| AudioQuality::from_key(&v)),
            normalize: flag("normalize", d.normalize),
            report_history: flag("report_history", d.report_history),
            offline_limit_mb: get("offline_limit_mb").and_then(|v| v.parse().ok()).unwrap_or(d.offline_limit_mb),
            // Sem escolha salva: "perguntar" (o diálogo da 1ª vez). Quem já tinha
            // desligado "fechar esconde na bandeja" na v1.1 continua saindo.
            close_action: match get("close_action") {
                Some(v) => CloseAction::from_key(&v),
                None if get("tray_on_close").as_deref() == Some("0") => CloseAction::Exit,
                None => d.close_action,
            },
            tray_on_minimize: flag("tray_on_minimize", d.tray_on_minimize),
            global_hotkeys: flag("global_hotkeys", d.global_hotkeys),
            hotkeys: Hotkeys {
                play_pause: text("hotkey_play_pause", &d.hotkeys.play_pause),
                next: text("hotkey_next", &d.hotkeys.next),
                prev: text("hotkey_prev", &d.hotkeys.prev),
                like: text("hotkey_like", &d.hotkeys.like),
                show: text("hotkey_show", &d.hotkeys.show),
                duck: text("hotkey_duck", &d.hotkeys.duck),
            },
            discord_rpc: flag("discord_rpc", d.discord_rpc),
            discord_app_id: text("discord_app_id", &d.discord_app_id),
            theme: text("theme", &d.theme),
            nightbot_poll_secs: get("nightbot_poll_secs")
                .and_then(|v| v.parse().ok())
                .map_or(d.nightbot_poll_secs, |v: u64| v.clamp(5, 30)),
            nightbot_fallback: get("nightbot_fallback").map_or(d.nightbot_fallback, |v| NightbotFallback::from_key(&v)),
            nightbot_pool: flag("nightbot_pool", d.nightbot_pool),
            nightbot_client_id: text("nightbot_client_id", &d.nightbot_client_id),
            nightbot_redirect: text("nightbot_redirect", &d.nightbot_redirect),
            now_playing_file: flag("now_playing_file", d.now_playing_file),
            obs_files: flag("obs_files", d.obs_files),
            nightbot_max_minutes: get("nightbot_max_minutes")
                .and_then(|v| v.parse().ok())
                .map_or(d.nightbot_max_minutes, |v: u32| v.min(MAX_REQUEST_MINUTES)),
            audio_device: text("audio_device", &d.audio_device).chars().take(256).collect(),
            eq: EqSettings {
                enabled: flag("eq_enabled", d.eq.enabled),
                preamp: get("eq_preamp").and_then(|v| v.parse().ok()).unwrap_or(d.eq.preamp),
                bands: get("eq_bands").and_then(|v| parse_bands(&v)).unwrap_or(d.eq.bands),
            }
            .clamped(),
            eq_preset: get("eq_preset").map_or(d.eq_preset, |v| EqPreset::from_key(&v)),
            crossfade_secs: get("crossfade_secs")
                .and_then(|v| v.parse().ok())
                .map_or(d.crossfade_secs, |v: u8| v.min(MAX_CROSSFADE_SECS)),
            crossfade_playlists: flag("crossfade_playlists", d.crossfade_playlists),
            pause_on_device_loss: flag("pause_on_device_loss", d.pause_on_device_loss),
            keep_awake: flag("keep_awake", d.keep_awake),
            mini_dim: flag("mini_dim", d.mini_dim),
            offline_format: get("offline_format").map_or(d.offline_format, |v| OfflineFormat::from_key(&v)),
            reconnect_secs: get("reconnect_secs")
                .and_then(|v| v.parse().ok())
                .map_or(d.reconnect_secs, |v: u8| v.min(MAX_RECONNECT_SECS)),
            accent: get("accent").map_or(d.accent, |v| crate::models::clean_accent(&v)),
            update_check: flag("update_check", d.update_check),
            autoplay: flag("autoplay", d.autoplay),
            follow_system_theme: flag("follow_system_theme", d.follow_system_theme),
            visualizer: flag("visualizer", d.visualizer),
            obs_server: flag("obs_server", d.obs_server),
            obs_server_port: get("obs_server_port")
                .and_then(|v| v.parse().ok())
                .map_or(d.obs_server_port, crate::models::clean_obs_port),
            nightbot_user_cooldown_min: get("nightbot_user_cooldown_min")
                .and_then(|v| v.parse().ok())
                .map_or(d.nightbot_user_cooldown_min, |v: u32| v.min(crate::models::MAX_USER_COOLDOWN_MINUTES)),
            nightbot_repeat_min: get("nightbot_repeat_min")
                .and_then(|v| v.parse().ok())
                .map_or(d.nightbot_repeat_min, |v: u32| v.min(crate::models::MAX_REPEAT_MINUTES)),
            offline_parallel: get("offline_parallel")
                .and_then(|v| v.parse().ok())
                .map_or(d.offline_parallel, |v: u8| v.clamp(1, crate::models::MAX_OFFLINE_PARALLEL)),
            balance: get("balance").and_then(|v| v.parse().ok()).map_or(d.balance, |v: i8| v.clamp(-100, 100)),
            mono: flag("mono", d.mono),
            preserve_pitch: flag("preserve_pitch", d.preserve_pitch),
            nightbot_now_command: flag("nightbot_now_command", d.nightbot_now_command),
            nightbot_now_name: get("nightbot_now_name")
                .map(|v| crate::models::clean_nightbot_text(&v, crate::nightbot::now_command::MAX_COMMAND_NAME))
                .filter(|v| !v.is_empty())
                .unwrap_or(d.nightbot_now_name),
            nightbot_now_template: get("nightbot_now_template")
                .map(|v| crate::models::clean_nightbot_text(&v, crate::nightbot::now_command::MAX_TEMPLATE))
                .filter(|v| !v.is_empty())
                .unwrap_or(d.nightbot_now_template),
            nightbot_now_command_id: get("nightbot_now_command_id")
                .filter(|v| crate::util::validate::is_safe_token(v) && v.len() <= 64)
                .unwrap_or_default(),
            nightbot_announce: flag("nightbot_announce", d.nightbot_announce),
            nightbot_announce_template: get("nightbot_announce_template")
                .map(|v| crate::models::clean_nightbot_text(&v, crate::nightbot::now_command::MAX_TEMPLATE))
                .filter(|v| !v.is_empty())
                .unwrap_or(d.nightbot_announce_template),
            nightbot_announce_gap_secs: get("nightbot_announce_gap_secs").and_then(|v| v.parse().ok()).map_or(d.nightbot_announce_gap_secs, |v: u32| {
                v.clamp(crate::nightbot::now_command::MIN_ANNOUNCE_GAP_SECS, crate::nightbot::now_command::MAX_ANNOUNCE_GAP_SECS)
            }),
            duck_percent: get("duck_percent")
                .and_then(|v| v.parse().ok())
                .map_or(d.duck_percent, |v: u8| v.clamp(crate::models::MIN_DUCK_PERCENT, crate::models::MAX_DUCK_PERCENT)),
            lyrics_romaji: flag("lyrics_romaji", d.lyrics_romaji),
            lyrics_translate: flag("lyrics_translate", d.lyrics_translate),
            lyrics_lang: get("lyrics_lang").map_or(d.lyrics_lang, |v| crate::models::clean_lyrics_lang(&v)),
            lyrics_style: get("lyrics_style").map_or(d.lyrics_style, |v| crate::models::LyricsStyle::from_key(&v)),
            lyrics_zoom: get("lyrics_zoom")
                .and_then(|v| v.parse().ok())
                .map_or(d.lyrics_zoom, |v: i8| v.clamp(-crate::models::MAX_LYRICS_ZOOM, crate::models::MAX_LYRICS_ZOOM)),
            video_enabled: flag("video_enabled", d.video_enabled),
            video_quality: get("video_quality").map_or(d.video_quality, |v| crate::models::VideoQuality::from_key(&v)),
        }
    }

    pub fn save_settings(&self, s: &Settings) {
        let conn = self.conn();
        let b = |v: bool| if v { "1" } else { "0" };
        let limit = s.offline_limit_mb.to_string();
        let poll = s.nightbot_poll_secs.clamp(5, 30).to_string();
        let max_minutes = s.nightbot_max_minutes.min(MAX_REQUEST_MINUTES).to_string();
        let eq = s.eq.clamped();
        let preamp = eq.preamp.to_string();
        let bands = eq.bands.iter().map(i16::to_string).collect::<Vec<_>>().join(",");
        let crossfade = s.crossfade_secs.min(MAX_CROSSFADE_SECS).to_string();
        let reconnect = s.reconnect_secs.min(MAX_RECONNECT_SECS).to_string();
        let accent = crate::models::clean_accent(&s.accent);
        let lyrics_lang = crate::models::clean_lyrics_lang(&s.lyrics_lang);
        let lyrics_zoom = s.lyrics_zoom.to_string();
        let obs_port = crate::models::clean_obs_port(s.obs_server_port).to_string();
        let cooldown = s.nightbot_user_cooldown_min.min(crate::models::MAX_USER_COOLDOWN_MINUTES).to_string();
        let repeat = s.nightbot_repeat_min.min(crate::models::MAX_REPEAT_MINUTES).to_string();
        let parallel = s.offline_parallel.clamp(1, crate::models::MAX_OFFLINE_PARALLEL).to_string();
        let balance = s.balance.clamp(-100, 100).to_string();
        let duck = s.duck_percent.clamp(crate::models::MIN_DUCK_PERCENT, crate::models::MAX_DUCK_PERCENT).to_string();
        use crate::nightbot::now_command as nc;
        let now_name = crate::models::clean_nightbot_text(&s.nightbot_now_name, nc::MAX_COMMAND_NAME);
        let now_template = crate::models::clean_nightbot_text(&s.nightbot_now_template, nc::MAX_TEMPLATE);
        let announce_template = crate::models::clean_nightbot_text(&s.nightbot_announce_template, nc::MAX_TEMPLATE);
        let announce_gap = s.nightbot_announce_gap_secs.clamp(nc::MIN_ANNOUNCE_GAP_SECS, nc::MAX_ANNOUNCE_GAP_SECS).to_string();
        let command_id =
            if crate::util::validate::is_safe_token(&s.nightbot_now_command_id) && s.nightbot_now_command_id.len() <= 64 { s.nightbot_now_command_id.as_str() } else { "" };
        let mut pairs: Vec<(&str, &str)> = vec![
            ("quality", s.quality.key()),
            ("normalize", b(s.normalize)),
            ("report_history", b(s.report_history)),
            ("offline_limit_mb", limit.as_str()),
            ("close_action", s.close_action.key()),
            ("tray_on_minimize", b(s.tray_on_minimize)),
            ("global_hotkeys", b(s.global_hotkeys)),
            ("discord_rpc", b(s.discord_rpc)),
            ("discord_app_id", s.discord_app_id.as_str()),
            ("theme", s.theme.as_str()),
            ("nightbot_poll_secs", poll.as_str()),
            ("nightbot_fallback", s.nightbot_fallback.key()),
            ("nightbot_pool", b(s.nightbot_pool)),
            ("nightbot_client_id", s.nightbot_client_id.as_str()),
            ("nightbot_redirect", s.nightbot_redirect.as_str()),
            ("now_playing_file", b(s.now_playing_file)),
            ("obs_files", b(s.obs_files)),
            ("nightbot_max_minutes", max_minutes.as_str()),
            ("audio_device", s.audio_device.as_str()),
            ("eq_enabled", b(eq.enabled)),
            ("eq_preamp", preamp.as_str()),
            ("eq_bands", bands.as_str()),
            ("eq_preset", s.eq_preset.key()),
            ("crossfade_secs", crossfade.as_str()),
            ("crossfade_playlists", b(s.crossfade_playlists)),
            ("pause_on_device_loss", b(s.pause_on_device_loss)),
            ("keep_awake", b(s.keep_awake)),
            ("mini_dim", b(s.mini_dim)),
            ("offline_format", s.offline_format.key()),
            ("reconnect_secs", reconnect.as_str()),
            ("accent", accent.as_str()),
            ("update_check", b(s.update_check)),
            ("autoplay", b(s.autoplay)),
            ("follow_system_theme", b(s.follow_system_theme)),
            ("visualizer", b(s.visualizer)),
            ("obs_server", b(s.obs_server)),
            ("obs_server_port", obs_port.as_str()),
            ("nightbot_user_cooldown_min", cooldown.as_str()),
            ("nightbot_repeat_min", repeat.as_str()),
            ("offline_parallel", parallel.as_str()),
            ("balance", balance.as_str()),
            ("mono", b(s.mono)),
            ("preserve_pitch", b(s.preserve_pitch)),
            ("duck_percent", duck.as_str()),
            ("nightbot_now_command", b(s.nightbot_now_command)),
            ("nightbot_now_name", now_name.as_str()),
            ("nightbot_now_template", now_template.as_str()),
            ("nightbot_now_command_id", command_id),
            ("nightbot_announce", b(s.nightbot_announce)),
            ("nightbot_announce_template", announce_template.as_str()),
            ("nightbot_announce_gap_secs", announce_gap.as_str()),
            ("lyrics_romaji", b(s.lyrics_romaji)),
            ("lyrics_translate", b(s.lyrics_translate)),
            ("lyrics_lang", lyrics_lang.as_str()),
            ("lyrics_style", s.lyrics_style.key()),
            ("lyrics_zoom", lyrics_zoom.as_str()),
            ("video_enabled", b(s.video_enabled)),
            ("video_quality", s.video_quality.key()),
        ];
        for (k, _, v) in s.hotkeys.entries() {
            pairs.push((k, v.as_str()));
        }
        for (k, v) in pairs {
            let _ = conn.execute("INSERT OR REPLACE INTO settings(key,value) VALUES(?1,?2)", params![k, v]);
        }
    }

    /// Valor avulso da tabela `settings` (fora do [`Settings`]: carimbos, caches).
    pub fn setting_get(&self, key: &str) -> Option<String> {
        self.conn().query_row("SELECT value FROM settings WHERE key=?1", [key], |r| r.get(0)).optional().ok()?
    }

    pub fn setting_put(&self, key: &str, value: &str) {
        let _ = self.conn().execute("INSERT OR REPLACE INTO settings(key,value) VALUES(?1,?2)", params![key, value]);
    }

    // ---- geometria das janelas ----------------------------------------------------

    /// Posição/tamanho salvos (`window_main` / `window_mini`), em pontos lógicos.
    pub fn window_geometry(&self, key: &str) -> Option<[f32; 4]> {
        let v: String =
            self.conn().query_row("SELECT value FROM settings WHERE key=?1", [key], |r| r.get(0)).optional().ok()??;
        let nums: Vec<f32> = v.split(',').filter_map(|n| n.trim().parse().ok()).collect();
        let g: [f32; 4] = nums.try_into().ok()?;
        g.iter().all(|n| n.is_finite() && n.abs() < 100_000.0).then_some(g)
    }

    pub fn save_window_geometry(&self, key: &str, g: [f32; 4]) {
        if !g.iter().all(|n| n.is_finite()) {
            return;
        }
        let v = g.iter().map(|n| format!("{n:.0}")).collect::<Vec<_>>().join(",");
        let _ = self.conn().execute("INSERT OR REPLACE INTO settings(key,value) VALUES(?1,?2)", params![key, v]);
    }

    // ---- estado do player (fila/posição/volume) ----------------------------------

    /// Grava a fila atual (JSON numa linha; sobrescreve a anterior).
    pub fn save_player(&self, p: &SavedPlayer) {
        match serde_json::to_string(p) {
            Ok(json) => {
                let _ = self
                    .conn()
                    .execute("INSERT OR REPLACE INTO settings(key,value) VALUES('player_state',?1)", params![json]);
            }
            Err(e) => tracing::warn!("estado do player não serializado: {e}"),
        }
    }

    pub fn load_player(&self) -> Option<SavedPlayer> {
        let json: String = self
            .conn()
            .query_row("SELECT value FROM settings WHERE key='player_state'", [], |r| r.get(0))
            .optional()
            .ok()??;
        serde_json::from_str(&json).ok()
    }

    // ---- modo offline ---------------------------------------------------------

    #[cfg(test)]
    pub fn offline_put(&self, t: &Track, size: u64, loudness_lufs: Option<f32>, manual: bool) -> Result<()> {
        self.offline_put_ext(t, size, loudness_lufs, manual, "m4a")
    }

    /// Indexa um arquivo offline (`ext` em [`OFFLINE_EXTS`]).
    pub fn offline_put_ext(&self, t: &Track, size: u64, loudness_lufs: Option<f32>, manual: bool, ext: &str) -> Result<()> {
        anyhow::ensure!(OFFLINE_EXTS.contains(&ext), "extensão offline inválida");
        self.conn().execute(
            "INSERT INTO offline_tracks(video_id,title,artist,album,duration_ms,thumbnail,size,loudness_lufs,manual,added_at,ext)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)
             ON CONFLICT(video_id) DO UPDATE SET size=excluded.size, loudness_lufs=excluded.loudness_lufs,
                 manual=MAX(manual, excluded.manual), ext=excluded.ext",
            params![
                t.video_id,
                t.title,
                t.artist,
                t.album,
                t.duration.map(|d| d.as_millis() as i64),
                t.thumbnail,
                size as i64,
                loudness_lufs.map(f64::from),
                manual as i64,
                self.stamp(),
                ext
            ],
        )?;
        Ok(())
    }

    /// Marca a faixa como baixada individualmente (não sai ao desafixar playlists).
    pub fn offline_mark_manual(&self, video_id: &str) {
        let _ = self.conn().execute("UPDATE offline_tracks SET manual=1 WHERE video_id=?1", [video_id]);
    }

    /// (tamanho, LUFS) de uma faixa baixada.
    pub fn offline_get(&self, video_id: &str) -> Option<(u64, Option<f32>)> {
        self.offline_file(video_id).map(|(size, lufs, _)| (size, lufs))
    }

    /// (tamanho, LUFS, extensão do arquivo) de uma faixa baixada. Extensão fora de
    /// [`OFFLINE_EXTS`] (banco editado à mão) = faixa ignorada.
    pub fn offline_file(&self, video_id: &str) -> Option<(u64, Option<f32>, String)> {
        let row = self
            .conn()
            .query_row("SELECT size, loudness_lufs, ext FROM offline_tracks WHERE video_id=?1", [video_id], |r| {
                Ok((r.get::<_, i64>(0)? as u64, r.get::<_, Option<f64>>(1)?.map(|x| x as f32), r.get::<_, String>(2)?))
            })
            .optional()
            .ok()??;
        OFFLINE_EXTS.contains(&row.2.as_str()).then_some(row)
    }

    /// Faixas baixadas que não pertencem a nenhuma playlist/álbum fixado.
    pub fn offline_unpinned(&self) -> Vec<String> {
        let conn = self.conn();
        let Ok(mut stmt) = conn.prepare(
            "SELECT video_id FROM offline_tracks t
             WHERE NOT EXISTS (SELECT 1 FROM offline_links l WHERE l.video_id=t.video_id)",
        ) else {
            return Vec::new();
        };
        stmt.query_map([], |r| r.get(0)).map(|rows| rows.flatten().collect()).unwrap_or_default()
    }

    pub fn offline_tracks(&self) -> Vec<Track> {
        let conn = self.conn();
        let Ok(mut stmt) = conn.prepare(
            "SELECT video_id,title,artist,album,duration_ms,thumbnail FROM offline_tracks ORDER BY added_at DESC",
        ) else {
            return Vec::new();
        };
        stmt.query_map([], |r| {
            Ok(Track {
                video_id: r.get(0)?,
                title: r.get(1)?,
                artist: r.get(2)?,
                album: r.get(3)?,
                duration: r.get::<_, Option<i64>>(4)?.map(|ms| std::time::Duration::from_millis(ms as u64)),
                thumbnail: r.get(5)?,
                ..Default::default()
            })
        })
        .map(|rows| rows.flatten().collect())
        .unwrap_or_default()
    }

    /// Faixas de uma playlist fixada, na ordem original.
    pub fn offline_playlist_tracks(&self, playlist_id: &str) -> Vec<String> {
        let conn = self.conn();
        let Ok(mut stmt) = conn.prepare(
            "SELECT l.video_id FROM offline_links l JOIN offline_tracks t ON t.video_id=l.video_id
             WHERE l.playlist_id=?1 ORDER BY l.position",
        ) else {
            return Vec::new();
        };
        stmt.query_map([playlist_id], |r| r.get(0)).map(|rows| rows.flatten().collect()).unwrap_or_default()
    }

    /// Remove a faixa do índice; retorna `true` se ela existia.
    /// 2.0.0: tira a faixa do índice **só se** ele ainda aponta para o arquivo que
    /// sumiu (`ext`, `size`). Uma conversão que acabou de trocar o arquivo e o índice
    /// entre a leitura e a conferência não perde a entrada nem as fixações.
    pub fn offline_remove_if(&self, video_id: &str, ext: &str, size: u64) -> bool {
        let conn = self.conn();
        let Ok(tx) = conn.unchecked_transaction() else { return false };
        let gone = tx
            .execute("DELETE FROM offline_tracks WHERE video_id=?1 AND ext=?2 AND size=?3", params![video_id, ext, size as i64])
            .map(|n| n > 0)
            .unwrap_or(false);
        if gone {
            let _ = tx.execute("DELETE FROM offline_links WHERE video_id=?1", [video_id]);
        }
        tx.commit().is_ok() && gone
    }

    pub fn offline_remove(&self, video_id: &str) -> bool {
        let conn = self.conn();
        let _ = conn.execute("DELETE FROM offline_links WHERE video_id=?1", [video_id]);
        conn.execute("DELETE FROM offline_tracks WHERE video_id=?1", [video_id]).map(|n| n > 0).unwrap_or(false)
    }

    /// v1.7: faixas offline por formato: (AAC/M4A, Opus/WebM).
    pub fn offline_ext_counts(&self) -> (usize, usize) {
        let count = |ext: &str| {
            self.conn().query_row("SELECT COUNT(*) FROM offline_tracks WHERE ext=?1", [ext], |r| r.get::<_, i64>(0)).unwrap_or(0) as usize
        };
        (count("m4a"), count("webm"))
    }

    pub fn offline_bytes(&self) -> u64 {
        self.conn().query_row("SELECT COALESCE(SUM(size),0) FROM offline_tracks", [], |r| r.get::<_, i64>(0)).unwrap_or(0)
            as u64
    }

    pub fn offline_pin(&self, playlist_id: &str, title: &str, video_ids: &[String]) -> Result<()> {
        let conn = self.conn();
        let tx = conn.unchecked_transaction()?;
        tx.execute(
            "INSERT OR REPLACE INTO offline_playlists(playlist_id,title,added_at) VALUES(?1,?2,?3)",
            params![playlist_id, title, self.stamp()],
        )?;
        tx.execute("DELETE FROM offline_links WHERE playlist_id=?1", [playlist_id])?;
        for (i, v) in video_ids.iter().enumerate() {
            tx.execute(
                "INSERT OR IGNORE INTO offline_links(playlist_id,video_id,position) VALUES(?1,?2,?3)",
                params![playlist_id, v, i as i64],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Desafixa a playlist e devolve as faixas que ficaram órfãs (não baixadas
    /// individualmente nem presas a outra playlist fixada).
    pub fn offline_unpin(&self, playlist_id: &str) -> Vec<String> {
        let conn = self.conn();
        let _ = conn.execute("DELETE FROM offline_playlists WHERE playlist_id=?1", [playlist_id]);
        let _ = conn.execute("DELETE FROM offline_links WHERE playlist_id=?1", [playlist_id]);
        let Ok(mut stmt) = conn.prepare(
            "SELECT video_id FROM offline_tracks t WHERE manual=0
             AND NOT EXISTS (SELECT 1 FROM offline_links l WHERE l.video_id=t.video_id)",
        ) else {
            return Vec::new();
        };
        stmt.query_map([], |r| r.get(0)).map(|rows| rows.flatten().collect()).unwrap_or_default()
    }

    /// (playlistId, título, faixas já baixadas)
    pub fn offline_pinned(&self) -> Vec<(String, String, usize)> {
        let conn = self.conn();
        let Ok(mut stmt) = conn.prepare(
            "SELECT p.playlist_id, p.title, (SELECT COUNT(*) FROM offline_links l JOIN offline_tracks t
                 ON t.video_id=l.video_id WHERE l.playlist_id=p.playlist_id)
             FROM offline_playlists p ORDER BY p.added_at DESC",
        ) else {
            return Vec::new();
        };
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, i64>(2)? as usize)))
            .map(|rows| rows.flatten().collect())
            .unwrap_or_default()
    }

    pub fn offline_is_pinned(&self, playlist_id: &str) -> bool {
        self.conn()
            .query_row("SELECT 1 FROM offline_playlists WHERE playlist_id=?1", [playlist_id], |_| Ok(()))
            .optional()
            .ok()
            .flatten()
            .is_some()
    }

    #[cfg(test)]
    pub fn play_count(&self) -> i64 {
        self.conn().query_row("SELECT COUNT(*) FROM plays", [], |r| r.get(0)).unwrap_or(0)
    }
}

/// "0,10,-20,…" (10 inteiros em décimos de dB) do equalizador.
fn parse_bands(v: &str) -> Option<[i16; 10]> {
    let nums: Vec<i16> = v.split(',').map(|n| n.trim().parse().ok()).collect::<Option<_>>()?;
    nums.try_into().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// v2.1.1: o cache de letras tem teto; saem as mais antigas, menos as das baixadas.
    #[test]
    fn v211_lyrics_cache_is_bounded_and_keeps_offline_ones() {
        let s = Store::in_memory(1).unwrap();
        {
            let c = s.conn();
            c.execute_batch(&format!(
                "INSERT INTO offline_tracks(video_id,title,artist,size,added_at) VALUES('v0000000003','t','a',1,0);
                 WITH RECURSIVE n(i) AS (SELECT 0 UNION ALL SELECT i+1 FROM n WHERE i<{})
                 INSERT INTO lyrics(video_id,json,fetched_at) SELECT printf('v%010d',i), NULL, i FROM n;",
                LYRICS_MAX + LYRICS_MAX / 20 - 1
            ))
            .unwrap();
        }
        assert_eq!(s.lyrics_count(), LYRICS_MAX + LYRICS_MAX / 20);
        s.lyrics_put("nova0000000", None);
        assert_eq!(s.lyrics_count(), LYRICS_MAX);
        let has = |id: &str| s.conn().query_row("SELECT 1 FROM lyrics WHERE video_id=?1", [id], |_| Ok(())).is_ok();
        assert!(has("nova0000000") && has("v0000000003"), "a nova e a da música baixada ficam");
        assert!(!has("v0000000000") && !has("v0000000100"), "as mais antigas saem");
    }

    #[test]
    fn covers_lru_respects_limit() {
        let store = Store::in_memory(10_000).unwrap();
        for i in 0..30u32 {
            store.cover_put(&cover_key("u", i), &vec![7u8; 1000]).unwrap();
            // Acessar a capa 0 a mantém "recente".
            assert!(store.cover_get(&cover_key("u", 0)).is_some(), "capa 0 despejada na iteração {i}");
        }
        assert!(store.covers_bytes() <= 10_000);
        assert!(store.cover_get(&cover_key("u", 1)).is_none(), "a mais antiga deveria ter saído");
        assert!(store.cover_get(&cover_key("u", 29)).is_some());
    }

    #[test]
    fn search_history_prefix_and_cap() {
        let store = Store::in_memory(1).unwrap();
        store.search_add("queen");
        store.search_add("queens of the stone age");
        store.search_add("abba");
        assert_eq!(store.search_history("que", 10).len(), 2);
        assert_eq!(store.search_history("", 10)[0], "abba");
        store.search_remove("abba");
        assert_eq!(store.search_history("", 10).len(), 2);
        assert!(store.search_history("%", 10).is_empty(), "curingas do LIKE não vazam");
    }

    /// Fechamento da 2.0: "preservar o tom" nasce ligado — banco novo e banco da
    /// v1.8.1 (outras chaves salvas, esta não) —, mas a escolha
    /// explícita do usuário (`0` ou `1`) sobrevive a salvar outras preferências.
    #[test]
    fn v200_loudness_cache_roundtrip_absent_invalid_and_cap() {
        let s = Store::in_memory(1).unwrap();
        assert_eq!(s.loudness_get("dQw4w9WgXcQ"), None, "nunca buscado");
        s.loudness_put("dQw4w9WgXcQ", Some(-9.25));
        assert_eq!(s.loudness_get("dQw4w9WgXcQ"), Some(Some(-9.25)));
        s.loudness_put("fJ9rUzIMcZQ", None);
        assert_eq!(s.loudness_get("fJ9rUzIMcZQ"), Some(None), "o YouTube não informa: guardado como conhecido");
        for bad in [f32::NAN, f32::INFINITY, -200.0, 40.0] {
            s.loudness_put("kJQP7kiw5Fk", Some(bad));
            assert_eq!(s.loudness_get("kJQP7kiw5Fk"), Some(None), "{bad} vira \"não informado\"");
        }
        // Teto: as mais antigas saem quando passa de LOUDNESS_MAX_ROWS + 500.
        for i in 0..(LOUDNESS_MAX_ROWS + 501) {
            s.loudness_put(&format!("v{i:010}"), Some(-10.0));
        }
        let n: i64 = s.conn().query_row("SELECT COUNT(*) FROM loudness", [], |r| r.get(0)).unwrap();
        assert!(n <= LOUDNESS_MAX_ROWS + 500, "{n} linhas");
        assert_eq!(s.loudness_get("dQw4w9WgXcQ"), None, "a mais antiga saiu");
        assert_eq!(s.loudness_get(&format!("v{:010}", LOUDNESS_MAX_ROWS + 500)), Some(Some(-10.0)), "a mais nova ficou");
    }

    #[test]
    fn v20_preserve_pitch_defaults_on_but_keeps_the_users_choice() {
        assert!(Settings::default().preserve_pitch, "padrão de fábrica");
        let store = Store::in_memory(1).unwrap();
        assert!(store.settings().preserve_pitch, "instalação nova");
        // Banco da v1.8.1: preferências salvas sem a chave nova.
        let conn = store.conn();
        for (k, v) in [("quality", "low"), ("crossfade_secs", "6"), ("normalize", "0")] {
            conn.execute("INSERT OR REPLACE INTO settings(key,value) VALUES(?1,?2)", params![k, v]).unwrap();
        }
        assert_eq!(conn.query_row("SELECT COUNT(*) FROM settings WHERE key='preserve_pitch'", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
        drop(conn);
        assert!(store.settings().preserve_pitch, "banco antigo sem a chave = ligado");
        // Desligado à mão: continua desligado ao salvar outra coisa e ao reabrir.
        let mut s = store.settings();
        s.preserve_pitch = false;
        store.save_settings(&s);
        let mut s = store.settings();
        assert!(!s.preserve_pitch);
        s.crossfade_secs = 4;
        store.save_settings(&s);
        assert!(!store.settings().preserve_pitch, "escolha manual preservada");
        // Religado à mão.
        let mut s = store.settings();
        s.preserve_pitch = true;
        store.save_settings(&s);
        assert!(store.settings().preserve_pitch);
    }

    #[test]
    fn settings_roundtrip() {
        let store = Store::in_memory(1).unwrap();
        assert_eq!(store.settings(), Settings::default());
        let hotkeys = Hotkeys { like: "ctrl+shift+KeyK".into(), duck: "ctrl+shift+KeyT".into(), ..Default::default() };
        let s = Settings {
            quality: AudioQuality::Low,
            normalize: false,
            report_history: false,
            offline_limit_mb: 512,
            close_action: CloseAction::Tray,
            tray_on_minimize: true,
            global_hotkeys: true,
            hotkeys,
            discord_rpc: true,
            discord_app_id: "1234567890123456789".into(),
            theme: "file:meu-tema".into(),
            nightbot_poll_secs: 12,
            nightbot_fallback: crate::models::NightbotFallback::Playlist,
            nightbot_pool: true,
            nightbot_client_id: "abc123".into(),
            nightbot_redirect: "http://localhost:9999/cb".into(),
            now_playing_file: true,
            obs_files: true,
            nightbot_max_minutes: 8,
            audio_device: "Alto-falantes (Realtek(R) Audio)".into(),
            eq: EqSettings { enabled: true, preamp: -35, bands: [60, 50, 40, 20, 0, 0, -5, -10, 0, 120] },
            eq_preset: EqPreset::Custom,
            crossfade_secs: 11,
            crossfade_playlists: true,
            pause_on_device_loss: true,
            keep_awake: true,
            mini_dim: true,
            offline_format: OfflineFormat::Opus,
            reconnect_secs: 45,
            accent: "#22c55e".into(),
            update_check: true,
            autoplay: false,
            follow_system_theme: true,
            visualizer: true,
            obs_server: true,
            obs_server_port: 50123,
            nightbot_user_cooldown_min: 5,
            nightbot_repeat_min: 90,
            offline_parallel: 3,
            balance: -35,
            mono: true,
            duck_percent: 40,
            preserve_pitch: true,
            nightbot_now_command: true,
            nightbot_now_name: "!tocando".into(),
            nightbot_now_template: "{titulo} — {artista} {link}".into(),
            nightbot_now_command_id: "64a0f1c2e3d4b5a697887766".into(),
            nightbot_announce: true,
            nightbot_announce_template: "Agora: {titulo}{pedido}".into(),
            nightbot_announce_gap_secs: 120,
            lyrics_romaji: true,
            lyrics_translate: true,
            lyrics_lang: "es".into(),
            lyrics_style: crate::models::LyricsStyle::Spotlight,
            lyrics_zoom: -2,
            video_enabled: true,
            video_quality: crate::models::VideoQuality::P720,
        };
        store.save_settings(&s);
        assert_eq!(store.settings(), s);
        // Valores fora da faixa (banco editado à mão) voltam limitados.
        let conn = store.conn();
        for (k, v) in [
            ("eq_bands", "999,-999,0,0,0,0,0,0,0,0"),
            ("crossfade_secs", "99"),
            ("nightbot_max_minutes", "9999"),
            ("reconnect_secs", "250"),
            ("accent", "red; DROP TABLE"),
            ("offline_format", "flac"),
            ("obs_server_port", "80"),
            ("nightbot_user_cooldown_min", "100000"),
            ("nightbot_repeat_min", "99999"),
            ("offline_parallel", "9"),
            ("balance", "-128"),
            ("duck_percent", "90"),
            ("nightbot_announce_gap_secs", "5"),
            ("nightbot_now_command_id", "../1/me"),
            ("lyrics_lang", "xx&q=1"),
            ("lyrics_style", "neon"),
            ("lyrics_zoom", "90"),
            ("video_quality", "4320"),
        ] {
            conn.execute("INSERT OR REPLACE INTO settings(key,value) VALUES(?1,?2)", params![k, v]).unwrap();
        }
        conn.execute("INSERT OR REPLACE INTO settings(key,value) VALUES('eq_preamp','abc')", []).unwrap();
        drop(conn);
        let got = store.settings();
        assert_eq!((got.lyrics_lang.as_str(), got.lyrics_style, got.lyrics_zoom, got.video_quality), ("pt", Default::default(), 2, Default::default()));
        assert_eq!(&got.eq.bands[..2], &[120, -120]);
        assert_eq!(got.eq.preamp, 0, "texto inválido = padrão");
        assert_eq!(got.crossfade_secs, MAX_CROSSFADE_SECS);
        assert_eq!(got.nightbot_max_minutes, MAX_REQUEST_MINUTES);
        assert_eq!(got.obs_server_port, crate::models::OBS_SERVER_PORT, "porta reservada volta ao padrão");
        assert_eq!(got.nightbot_user_cooldown_min, crate::models::MAX_USER_COOLDOWN_MINUTES);
        assert_eq!(got.nightbot_repeat_min, crate::models::MAX_REPEAT_MINUTES);
        assert_eq!(got.offline_parallel, crate::models::MAX_OFFLINE_PARALLEL);
        assert_eq!(got.balance, -100, "v2.0: balanço limitado a ±100");
        assert_eq!(got.duck_percent, crate::models::MAX_DUCK_PERCENT, "v2.0: Modo Falar no máximo 50%");
        assert_eq!(got.nightbot_announce_gap_secs, crate::nightbot::now_command::MIN_ANNOUNCE_GAP_SECS, "v2.0: anúncio no mínimo a cada 10 s");
        assert_eq!(got.nightbot_now_command_id, "", "id inválido nunca vira caminho de URL");
        assert_eq!(got.reconnect_secs, MAX_RECONNECT_SECS);
        assert_eq!(got.accent, "", "cor inválida = a do tema");
        assert_eq!(got.offline_format, OfflineFormat::Aac);
        assert_eq!(parse_bands("1,2"), None, "precisa de 10 bandas");
    }

    #[test]
    fn v16_lyrics_offsets_and_resume_positions() {
        let store = Store::in_memory(1).unwrap();
        assert_eq!(store.lyrics_offset("abcdefghijk"), 0);
        store.set_lyrics_offset("abcdefghijk", 1_500);
        assert_eq!(store.lyrics_offset("abcdefghijk"), 1_500);
        store.set_lyrics_offset("abcdefghijk", -999_999);
        assert_eq!(store.lyrics_offset("abcdefghijk"), -crate::models::MAX_LYRICS_OFFSET_MS, "limitado");
        store.set_lyrics_offset("abcdefghijk", 0);
        assert_eq!(store.lyrics_offset("abcdefghijk"), 0);
        let rows: i64 = store.conn().query_row("SELECT COUNT(*) FROM lyrics_offsets", [], |r| r.get(0)).unwrap();
        assert_eq!(rows, 0, "0 apaga a linha");

        let min = |m: u64| Duration::from_secs(m * 60);
        store.resume_save("set12345678", min(42), Some(min(120)));
        assert_eq!(store.resume_get("set12345678"), Some(min(42)));
        // Recomeçou do zero e ouviu 20 s: o ponto antigo continua.
        store.resume_save("set12345678", Duration::from_secs(20), Some(min(120)));
        assert_eq!(store.resume_get("set12345678"), Some(min(42)));
        // Perto do fim = terminou: esquece.
        store.resume_save("set12345678", min(120) - Duration::from_secs(10), Some(min(120)));
        assert_eq!(store.resume_get("set12345678"), None);
        // Faixa curta nunca é lembrada.
        store.resume_save("short000000", min(2), Some(min(4)));
        assert_eq!(store.resume_get("short000000"), None);
        // Teto: só as RESUME_MAX mais recentes ficam.
        for i in 0..(RESUME_MAX + 5) {
            store.resume_save(&format!("v{i:010}"), min(30), Some(min(60)));
        }
        let n: i64 = store.conn().query_row("SELECT COUNT(*) FROM resume_positions", [], |r| r.get(0)).unwrap();
        assert_eq!(n as usize, RESUME_MAX);
        assert_eq!(store.resume_get("v0000000000"), None, "a mais antiga saiu");
        assert!(store.resume_get(&format!("v{:010}", RESUME_MAX + 4)).is_some());
    }

    #[test]
    fn close_action_migrates_from_v11_and_geometry_roundtrips() {
        let store = Store::in_memory(1).unwrap();
        assert_eq!(store.settings().close_action, CloseAction::Ask, "1ª vez pergunta");
        store.conn().execute("INSERT INTO settings(key,value) VALUES('tray_on_close','0')", []).unwrap();
        assert_eq!(store.settings().close_action, CloseAction::Exit, "quem desligou a bandeja na v1.1 continua saindo");
        store.conn().execute("INSERT INTO settings(key,value) VALUES('close_action','tray')", []).unwrap();
        assert_eq!(store.settings().close_action, CloseAction::Tray);

        assert_eq!(store.window_geometry("window_main"), None);
        store.save_window_geometry("window_main", [-1910.0, 20.0, 1200.0, 740.0]);
        assert_eq!(store.window_geometry("window_main"), Some([-1910.0, 20.0, 1200.0, 740.0]));
        store.save_window_geometry("window_mini", [f32::NAN, 0.0, 1.0, 1.0]);
        assert_eq!(store.window_geometry("window_mini"), None, "NaN nunca é gravado");
        store.conn().execute("INSERT OR REPLACE INTO settings(key,value) VALUES('window_mini','1,2,3')", []).unwrap();
        assert_eq!(store.window_geometry("window_mini"), None);
        store.conn().execute("INSERT OR REPLACE INTO settings(key,value) VALUES('window_mini','1e30,2,3,4')", []).unwrap();
        assert_eq!(store.window_geometry("window_mini"), None, "valores absurdos recusados");
    }

    #[test]
    fn nightbot_pool_dedupes_orders_and_caps() {
        let store = Store::in_memory(1).unwrap();
        let t = |id: &str, title: &str| Track { video_id: id.into(), title: title.into(), artist: "A".into(), ..Default::default() };
        assert_eq!(store.pool_count(), 0);
        store.pool_add(&t("aaaaaaaaaaa", "Um"), Some("Fulano"));
        store.pool_add(&t("bbbbbbbbbbb", "Dois\u{7}"), None);
        // Mesma música de novo: uma linha só, com quem pediu por último e no topo.
        store.pool_add(&Track { duration: Some(std::time::Duration::from_secs(200)), ..t("aaaaaaaaaaa", "Um (de novo)") }, Some("Ciclano"));
        store.pool_add(&t("../../etc", "inválido"), Some("x"));
        let list = store.pool_list();
        assert_eq!(list.len(), 2, "{list:?}");
        assert_eq!(list[0].video_id, "aaaaaaaaaaa");
        assert_eq!((list[0].title.as_str(), list[0].requested_by.as_deref()), ("Um (de novo)", Some("Ciclano")));
        assert_eq!(list[0].duration, Some(std::time::Duration::from_secs(200)));
        assert_eq!((list[1].title.as_str(), list[1].requested_by.as_deref()), ("Dois", None), "sem caracteres de controle");
        store.pool_remove("bbbbbbbbbbb");
        assert_eq!(store.pool_count(), 1);
        for i in 0..(POOL_MAX + 5) {
            store.pool_add(&t(&format!("x{i:010}"), "t"), None);
        }
        assert_eq!(store.pool_count() as i64, POOL_MAX, "teto respeitado");
        assert!(!store.pool_list().iter().any(|e| e.video_id == "aaaaaaaaaaa"), "o mais antigo saiu");
        store.pool_clear();
        assert_eq!(store.pool_count(), 0);
    }

    #[test]
    fn player_state_roundtrip() {
        let store = Store::in_memory(1).unwrap();
        assert!(store.load_player().is_none());
        let t = |id: &str| Track { video_id: id.into(), title: id.into(), ..Default::default() };
        let p = SavedPlayer {
            tracks: vec![t("aaaaaaaaaaa"), t("bbbbbbbbbbb")],
            index: Some(1),
            position_secs: 42.5,
            volume: 0.6,
            muted: true,
            unshuffled: Some(vec![t("bbbbbbbbbbb"), t("aaaaaaaaaaa")]),
            repeat: 2,
            playlist_id: Some("RDAMVMaaaaaaaaaaa".into()),
        };
        store.save_player(&p);
        assert_eq!(store.load_player(), Some(p));
        // Sem campos novos (versão antiga do JSON): padrões.
        store.conn().execute("UPDATE settings SET value='{\"index\":0}' WHERE key='player_state'", []).unwrap();
        assert_eq!(store.load_player().unwrap().index, Some(0));
    }

    #[test]
    fn offline_index_pins_and_orphans() {
        let store = Store::in_memory(1).unwrap();
        let t = |id: &str| Track { video_id: id.into(), title: id.into(), artist: "a".into(), ..Default::default() };
        store.offline_put(&t("aaaaaaaaaaa"), 1000, Some(-9.5), true).unwrap();
        store.offline_put(&t("bbbbbbbbbbb"), 2000, None, false).unwrap();
        store.offline_put(&t("ccccccccccc"), 3000, None, false).unwrap();
        let ids = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        store.offline_pin("PL1", "Uma", &ids(&["aaaaaaaaaaa", "bbbbbbbbbbb"])).unwrap();
        store.offline_pin("PL2", "Outra", &ids(&["ccccccccccc", "bbbbbbbbbbb"])).unwrap();
        assert_eq!(store.offline_bytes(), 6000);
        assert_eq!(store.offline_get("aaaaaaaaaaa"), Some((1000, Some(-9.5))));
        assert_eq!(store.offline_playlist_tracks("PL2"), ids(&["ccccccccccc", "bbbbbbbbbbb"]));
        assert!(store.offline_is_pinned("PL1"));
        assert_eq!(store.offline_pinned().len(), 2);
        // bbb continua presa à PL2; aaa foi baixada individualmente.
        assert!(store.offline_unpin("PL1").is_empty());
        let mut orphans = store.offline_unpin("PL2");
        orphans.sort();
        assert_eq!(orphans, ids(&["bbbbbbbbbbb", "ccccccccccc"]));
        assert!(store.offline_remove("bbbbbbbbbbb"));
        assert!(!store.offline_remove("bbbbbbbbbbb"));
        assert_eq!(store.offline_tracks().len(), 2);
    }

    #[test]
    fn local_stats_periods_artists_and_history() {
        let store = Store::in_memory(1).unwrap();
        let now = 1_800_000_000i64;
        let t = |id: &str, title: &str, artist: &str| Track {
            video_id: id.into(),
            title: title.into(),
            artist: artist.into(),
            duration: Some(std::time::Duration::from_secs(200)),
            ..Default::default()
        };
        let empty = store.local_stats(StatsPeriod::All, now);
        assert_eq!((empty.plays, empty.top_tracks.len(), empty.history.tracks.len()), (0, 0, 0));
        let a = t("aaaaaaaaaaa", "Velha", "Queen");
        let b = t("bbbbbbbbbbb", "Nova", "Queen & David Bowie");
        let c = t("ccccccccccc", "Outra", "Daft Punk, Pharrell Williams");
        // 3× "Velha" há 40 dias, 2× "Nova" há 3 dias, 1× "Outra" há 1 hora.
        for _ in 0..3 {
            store.record_play_at(&a, now - 40 * 86_400);
        }
        for _ in 0..2 {
            store.record_play_at(&b, now - 3 * 86_400);
        }
        store.record_play_at(&c, now - 3600);

        let all = store.local_stats(StatsPeriod::All, now);
        assert_eq!(all.plays, 6);
        assert_eq!(all.listened_ms, 6 * 200_000);
        assert_eq!(all.top_tracks[0].track.video_id, "aaaaaaaaaaa");
        assert_eq!(all.top_tracks[0].plays, 3);
        // "Queen & David Bowie" conta para Queen.
        assert_eq!(all.top_artists[0], ArtistStat { name: "Queen".into(), plays: 5 });
        assert_eq!(all.top_artists[1], ArtistStat { name: "Daft Punk".into(), plays: 1 });
        // Histórico: distintas, a mais recente primeiro, com "quando" na coluna do álbum.
        let ids: Vec<&str> = all.history.tracks.iter().map(|t| t.video_id.as_str()).collect();
        assert_eq!(ids, ["ccccccccccc", "bbbbbbbbbbb", "aaaaaaaaaaa"]);
        assert_eq!(all.history.tracks[0].album.as_deref(), Some("há 1 h"));
        assert_eq!(all.history.tracks[1].album.as_deref(), Some("há 3 dias  •  2 reproduções"));

        let week = store.local_stats(StatsPeriod::Week, now);
        assert_eq!(week.plays, 3, "só os últimos 7 dias");
        assert_eq!(week.top_tracks[0].track.video_id, "bbbbbbbbbbb");
        assert_eq!(week.top_artists.iter().map(|a| a.plays).sum::<u32>(), 3);
        assert_eq!(week.history.tracks.len(), 3, "o histórico não é filtrado pelo período");
        let month = store.local_stats(StatsPeriod::Month, now);
        assert_eq!(month.plays, 3);
        assert!(month.top_tracks.iter().all(|t| t.track.video_id != "aaaaaaaaaaa"));
    }

    #[test]
    fn offline_ext_unpinned_and_cover_clear() {
        let store = Store::in_memory(10_000_000).unwrap();
        let t = |id: &str| Track { video_id: id.into(), title: id.into(), artist: "a".into(), ..Default::default() };
        store.offline_put_ext(&t("aaaaaaaaaaa"), 10, None, true, "webm").unwrap();
        store.offline_put(&t("bbbbbbbbbbb"), 20, None, false).unwrap();
        assert!(store.offline_put_ext(&t("ccccccccccc"), 1, None, true, "exe").is_err(), "extensão fora da lista");
        assert_eq!(store.offline_file("aaaaaaaaaaa").map(|f| f.2), Some("webm".into()));
        assert_eq!(store.offline_file("bbbbbbbbbbb").map(|f| f.2), Some("m4a".into()));
        store.offline_pin("PL1", "Lista", &["bbbbbbbbbbb".into()]).unwrap();
        assert_eq!(store.offline_unpinned(), vec!["aaaaaaaaaaa".to_string()]);
        // Banco editado à mão com uma extensão estranha: a faixa é ignorada.
        store.conn().execute("UPDATE offline_tracks SET ext='../x' WHERE video_id='aaaaaaaaaaa'", []).unwrap();
        assert!(store.offline_file("aaaaaaaaaaa").is_none());

        store.cover_put("k1", &[1u8; 500]).unwrap();
        store.cover_put("k2", &[2u8; 700]).unwrap();
        assert_eq!(store.covers_bytes(), 1200);
        assert_eq!(store.covers_clear(), 1200);
        assert_eq!(store.covers_bytes(), 0);
        assert!(store.cover_get("k1").is_none());
    }

    #[test]
    fn stream_urls_expire() {
        let store = Store::in_memory(1).unwrap();
        let s = CachedStream { url: "https://x".into(), ext: "m4a".into(), duration_ms: Some(1), expires_at: 1 };
        store.url_put("dQw4w9WgXcQ", &s);
        assert!(store.url_get("dQw4w9WgXcQ").is_none(), "expirada");
        store.url_put("dQw4w9WgXcQ", &CachedStream { expires_at: now_unix() + 100, ..s });
        assert!(store.url_get("dQw4w9WgXcQ").is_some());
    }

    /// v1.8.0: "Limpar cache de capas" devolve o espaço ao disco na hora (antes o
    /// `VACUUM` sem checkpoint depois deixava o arquivo do tamanho antigo).
    #[test]
    fn v18_clearing_covers_returns_the_disk_space() {
        let dir = std::env::temp_dir().join(format!("ytm-v18-covers-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("library.db");
        let store = Store::open(&path).unwrap();
        let blob = vec![0x5Au8; 20 * 1024];
        for i in 0..300 {
            store.cover_put(&format!("k{i}"), &blob).unwrap();
        }
        store.conn().execute_batch("PRAGMA wal_checkpoint(TRUNCATE);").unwrap();
        let before = std::fs::metadata(&path).unwrap().len();
        assert!(before > 5_000_000, "fixture: {before}");
        assert!(store.covers_clear() >= 6_000_000);
        let after = std::fs::metadata(&path).unwrap().len();
        assert!(after < 1_000_000, "o arquivo encolheu: {before} → {after}");
        drop(store);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// v1.8.0 (seção 9.1): mede quanto "Limpar cache de capas" (`DELETE`, checkpoint
    /// e `VACUUM`) segura a conexão — a UI chama na própria thread. Cache cheio
    /// (210 MB de capas de 60 KB) num `library.db` em disco.
    /// `cargo test measure_v18_covers_clear -- --ignored --nocapture`
    #[test]
    #[ignore = "medição: grava ~250 MB numa pasta temporária"]
    fn measure_v18_covers_clear() {
        let dir = std::env::temp_dir().join(format!("ytm-vacuum-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("library.db");
        let store = Store::open(&path).unwrap();
        let blob = vec![0x5Au8; 60 * 1024];
        let t0 = std::time::Instant::now();
        let n = (super::COVERS_TARGET_BYTES / blob.len() as u64) as usize;
        for i in 0..n {
            store.cover_put(&format!("https://i.ytimg.com/vi/x{i:07}/hq.jpg"), &blob).unwrap();
        }
        let size = |p: &Path| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
        let wal = dir.join("library.db-wal");
        println!("{n} capas em {:.1} s; banco {:.0} MB + WAL {:.0} MB", t0.elapsed().as_secs_f32(), size(&path) as f64 / 1e6, size(&wal) as f64 / 1e6);
        // Outra thread tenta usar o banco durante a limpeza (como a de capas/o controlador).
        let store = std::sync::Arc::new(store);
        let s2 = store.clone();
        let t1 = std::time::Instant::now();
        let waiter = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(20));
            let t = std::time::Instant::now();
            let _ = s2.covers_bytes();
            let _ = s2.cover_get("https://i.ytimg.com/vi/x0000001/hq.jpg");
            t.elapsed()
        });
        let freed = store.covers_clear();
        let clear = t1.elapsed();
        let blocked = waiter.join().unwrap();
        println!(
            "covers_clear: {:.0} ms ({:.0} MB liberados); outra thread esperou {:.0} ms; banco depois {:.1} MB",
            clear.as_secs_f64() * 1000.0,
            freed as f64 / 1e6,
            blocked.as_secs_f64() * 1000.0,
            size(&path) as f64 / 1e6
        );
        println!("WAL depois: {:.1} MB", size(&wal) as f64 / 1e6);
        let t2 = std::time::Instant::now();
        let r = store.conn().execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
        println!("checkpoint depois do VACUUM: {:?} em {:.0} ms; banco {:.1} MB, WAL {:.1} MB", r.is_ok(), t2.elapsed().as_secs_f64() * 1000.0, size(&path) as f64 / 1e6, size(&wal) as f64 / 1e6);
        drop(store);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

