//! Banco local (SQLite) do app: capas em disco com teto de tamanho, URLs de
//! áudio resolvidas, histórico de buscas e metadados/histórico de faixas.
//!
//! Chaves de capas são hashes SHA-1 — nenhum dado externo vira nome de arquivo.

use std::path::Path;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::Mutex;

use anyhow::{Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use sha1::{Digest, Sha1};

use super::url_cache::now_unix;
use crate::audio::eq::{EqPreset, EqSettings};
use crate::models::{
    AudioQuality, CloseAction, Hotkeys, Lyrics, NightbotFallback, PoolEntry, SavedPlayer, Settings, Track, MAX_CROSSFADE_SECS,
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
                 duration_ms INTEGER, requested_by TEXT, added_at INTEGER NOT NULL);",
        )?;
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

    /// Grava a letra (ou a ausência dela) da faixa.
    pub fn lyrics_put(&self, video_id: &str, lyrics: Option<&Lyrics>) {
        let json = lyrics.and_then(|l| serde_json::to_string(l).ok());
        let _ = self.conn().execute(
            "INSERT OR REPLACE INTO lyrics(video_id,json,synced,source,fetched_at) VALUES(?1,?2,?3,?4,?5)",
            params![
                video_id,
                json,
                lyrics.is_some_and(|l| l.synced),
                lyrics.map_or("", |l| l.source.as_str()),
                now_unix() as i64
            ],
        );
    }

    #[cfg(test)]
    pub fn lyrics_put_at_for_test(&self, video_id: &str, at: i64) {
        let _ = self.conn().execute("UPDATE lyrics SET fetched_at=?2 WHERE video_id=?1", params![video_id, at]);
    }

    #[cfg(test)]
    pub fn lyrics_count(&self) -> i64 {
        self.conn().query_row("SELECT COUNT(*) FROM lyrics", [], |r| r.get(0)).unwrap_or(0)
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
            },
            discord_rpc: flag("discord_rpc", d.discord_rpc),
            discord_app_id: text("discord_app_id", &d.discord_app_id),
            theme: text("theme", &d.theme),
            nightbot_mode: flag("nightbot_mode", d.nightbot_mode),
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
            mini_dim: flag("mini_dim", d.mini_dim),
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
            ("nightbot_mode", b(s.nightbot_mode)),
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
            ("mini_dim", b(s.mini_dim)),
        ];
        for (k, _, v) in s.hotkeys.entries() {
            pairs.push((k, v.as_str()));
        }
        for (k, v) in pairs {
            let _ = conn.execute("INSERT OR REPLACE INTO settings(key,value) VALUES(?1,?2)", params![k, v]);
        }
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

    pub fn offline_put(&self, t: &Track, size: u64, loudness_lufs: Option<f32>, manual: bool) -> Result<()> {
        self.conn().execute(
            "INSERT INTO offline_tracks(video_id,title,artist,album,duration_ms,thumbnail,size,loudness_lufs,manual,added_at)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)
             ON CONFLICT(video_id) DO UPDATE SET size=excluded.size, loudness_lufs=excluded.loudness_lufs,
                 manual=MAX(manual, excluded.manual)",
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
                self.stamp()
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
        self.conn()
            .query_row("SELECT size, loudness_lufs FROM offline_tracks WHERE video_id=?1", [video_id], |r| {
                Ok((r.get::<_, i64>(0)? as u64, r.get::<_, Option<f64>>(1)?.map(|x| x as f32)))
            })
            .optional()
            .ok()?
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
    pub fn offline_remove(&self, video_id: &str) -> bool {
        let conn = self.conn();
        let _ = conn.execute("DELETE FROM offline_links WHERE video_id=?1", [video_id]);
        conn.execute("DELETE FROM offline_tracks WHERE video_id=?1", [video_id]).map(|n| n > 0).unwrap_or(false)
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

    #[test]
    fn settings_roundtrip() {
        let store = Store::in_memory(1).unwrap();
        assert_eq!(store.settings(), Settings::default());
        let hotkeys = Hotkeys { like: "ctrl+shift+KeyK".into(), ..Default::default() };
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
            nightbot_mode: true,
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
            crossfade_secs: 4,
            mini_dim: true,
        };
        store.save_settings(&s);
        assert_eq!(store.settings(), s);
        // Valores fora da faixa (banco editado à mão) voltam limitados.
        let conn = store.conn();
        for (k, v) in [("eq_bands", "999,-999,0,0,0,0,0,0,0,0"), ("crossfade_secs", "99"), ("nightbot_max_minutes", "9999")] {
            conn.execute("INSERT OR REPLACE INTO settings(key,value) VALUES(?1,?2)", params![k, v]).unwrap();
        }
        conn.execute("INSERT OR REPLACE INTO settings(key,value) VALUES('eq_preamp','abc')", []).unwrap();
        drop(conn);
        let got = store.settings();
        assert_eq!(&got.eq.bands[..2], &[120, -120]);
        assert_eq!(got.eq.preamp, 0, "texto inválido = padrão");
        assert_eq!(got.crossfade_secs, MAX_CROSSFADE_SECS);
        assert_eq!(got.nightbot_max_minutes, MAX_REQUEST_MINUTES);
        assert_eq!(parse_bands("1,2"), None, "precisa de 10 bandas");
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
    fn stream_urls_expire() {
        let store = Store::in_memory(1).unwrap();
        let s = CachedStream { url: "https://x".into(), ext: "m4a".into(), duration_ms: Some(1), expires_at: 1 };
        store.url_put("dQw4w9WgXcQ", &s);
        assert!(store.url_get("dQw4w9WgXcQ").is_none(), "expirada");
        store.url_put("dQw4w9WgXcQ", &CachedStream { expires_at: now_unix() + 100, ..s });
        assert!(store.url_get("dQw4w9WgXcQ").is_some());
    }
}
