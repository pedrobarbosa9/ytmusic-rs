//! Modo offline: baixa faixas avulsas ou fixa playlists inteiras no disco.
//!
//! - Arquivos em `%LOCALAPPDATA%\ytmusic-rs\offline\<videoId>.m4a` (videoId
//!   validado; nenhum nome externo vira caminho), indexados no SQLite
//!   (`offline_tracks`, `offline_playlists`, `offline_links`).
//! - Um download por vez (semáforo), por faixas de bytes `Range` como no streaming,
//!   gravando em `.part` e renomeando só quando completo.
//! - Teto configurável (`Settings::offline_limit_mb`): um download que não cabe é
//!   recusado (nada é apagado sem o usuário pedir).
//! - O controlador sempre consulta [`Offline::local_file`] antes de qualquer rede.

use std::collections::HashSet;
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{bail, ensure, Context, Result};
use reqwest::header::{CONTENT_RANGE, RANGE};
use tokio::sync::Semaphore;

use crate::api::innertube::InnerTube;
use crate::audio::resolver::Resolver;
use crate::cache::store::Store;
use crate::models::{Settings, Track};
use crate::util::redact;
use crate::util::validate::is_video_id;

const RANGE_CHUNK: u64 = 2 * 1024 * 1024;
const MAX_RETRIES: u32 = 4;

pub type Repaint = Arc<dyn Fn() + Send + Sync>;

#[derive(Debug, Clone, Default)]
pub struct OfflineStatus {
    pub queued: usize,
    pub active: Option<String>,
    pub used_bytes: u64,
    pub limit_bytes: u64,
}

#[derive(Default)]
struct State {
    /// videoIds na fila ou baixando.
    pending: HashSet<String>,
    active: Option<String>,
    /// Avisos para a UI (concluído, falhou, limite).
    notices: Vec<String>,
    /// Faixas baixadas no lote atual (aviso único quando a fila esvazia).
    batch_done: usize,
    settings: Settings,
}

pub struct Offline {
    store: Arc<Store>,
    dir: PathBuf,
    api: Arc<InnerTube>,
    resolver: Arc<Resolver>,
    rt: tokio::runtime::Handle,
    sem: Arc<Semaphore>,
    state: Mutex<State>,
    repaint: Repaint,
}

impl Offline {
    pub fn new(
        store: Arc<Store>,
        dir: PathBuf,
        api: Arc<InnerTube>,
        resolver: Arc<Resolver>,
        rt: tokio::runtime::Handle,
        repaint: Repaint,
    ) -> Arc<Self> {
        let _ = std::fs::create_dir_all(&dir);
        // Downloads interrompidos na execução anterior.
        if let Ok(rd) = std::fs::read_dir(&dir) {
            for e in rd.flatten() {
                if e.path().extension().is_some_and(|x| x == "part") {
                    let _ = std::fs::remove_file(e.path());
                }
            }
        }
        let settings = store.settings();
        Arc::new(Self {
            store,
            dir,
            api,
            resolver,
            rt,
            sem: Arc::new(Semaphore::new(1)),
            state: Mutex::new(State { settings, ..Default::default() }),
            repaint,
        })
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn set_settings(&self, s: Settings) {
        self.state().settings = s;
    }

    fn path_for(&self, video_id: &str) -> Option<PathBuf> {
        is_video_id(video_id).then(|| self.dir.join(format!("{video_id}.m4a")))
    }

    /// Arquivo local da faixa (e o LUFS gravado), se baixada e íntegra.
    pub fn local_file(&self, video_id: &str) -> Option<(PathBuf, Option<f32>)> {
        let (size, lufs) = self.store.offline_get(video_id)?;
        let path = self.path_for(video_id)?;
        match std::fs::metadata(&path) {
            Ok(m) if m.len() == size => Some((path, lufs)),
            _ => {
                // Arquivo apagado/corrompido por fora: o índice deixa de apontar para ele.
                tracing::warn!("arquivo offline de {video_id} ausente ou incompleto; removido do índice");
                self.store.offline_remove(video_id);
                None
            }
        }
    }

    pub fn is_downloaded(&self, video_id: &str) -> bool {
        self.store.offline_get(video_id).is_some()
    }

    /// Faixas baixadas de uma playlist fixada, na ordem dela (toca sem rede).
    pub fn playlist_tracks(&self, playlist_id: &str) -> Vec<Track> {
        let all = self.store.offline_tracks();
        self.store
            .offline_playlist_tracks(playlist_id)
            .into_iter()
            .filter_map(|id| all.iter().find(|t| t.video_id == id).cloned())
            .collect()
    }

    pub fn is_pinned(&self, playlist_id: &str) -> bool {
        self.store.offline_is_pinned(playlist_id)
    }

    pub fn tracks(&self) -> Vec<Track> {
        self.store.offline_tracks()
    }

    pub fn pinned(&self) -> Vec<(String, String, usize)> {
        self.store.offline_pinned()
    }

    pub fn status(&self) -> OfflineStatus {
        let st = self.state();
        OfflineStatus {
            queued: st.pending.len(),
            active: st.active.clone(),
            used_bytes: self.store.offline_bytes(),
            limit_bytes: st.settings.offline_limit_mb * 1024 * 1024,
        }
    }

    pub fn take_notices(&self) -> Vec<String> {
        std::mem::take(&mut self.state().notices)
    }

    fn notice(&self, msg: String) {
        self.state().notices.push(msg);
        (self.repaint)();
    }

    /// Baixa as faixas; com `pin`, fixa a playlist (as faixas saem junto ao desafixar).
    pub fn download(self: &Arc<Self>, tracks: Vec<Track>, pin: Option<(String, String)>) {
        let manual = pin.is_none();
        if let Some((id, title)) = &pin {
            let ids: Vec<String> = tracks.iter().map(|t| t.video_id.clone()).collect();
            if let Err(e) = self.store.offline_pin(id, title, &ids) {
                self.notice(format!("Não foi possível fixar a playlist: {}", redact::error(&e)));
                return;
            }
        }
        for t in tracks {
            if !is_video_id(&t.video_id) {
                continue;
            }
            if self.is_downloaded(&t.video_id) {
                if manual {
                    self.store.offline_mark_manual(&t.video_id);
                }
                continue;
            }
            if !self.state().pending.insert(t.video_id.clone()) {
                continue;
            }
            let me = self.clone();
            self.rt.spawn(async move {
                let _permit = me.sem.clone().acquire_owned().await;
                me.state().active = Some(t.title.clone());
                (me.repaint)();
                let result = me.fetch(&t, manual).await;
                {
                    let mut st = me.state();
                    st.pending.remove(&t.video_id);
                    st.active = None;
                }
                match result {
                    Ok(()) => {
                        let done = {
                            let mut st = me.state();
                            st.batch_done += 1;
                            st.pending.is_empty().then(|| std::mem::take(&mut st.batch_done))
                        };
                        match done {
                            Some(1) => me.notice(format!("Download offline concluído: \"{}\"", t.title)),
                            Some(n) => me.notice(format!("Downloads offline concluídos ({n} faixas)")),
                            None => (me.repaint)(),
                        }
                    }
                    Err(e) => me.notice(format!("Falha ao baixar \"{}\": {}", t.title, redact::error(&e))),
                }
            });
        }
        (self.repaint)();
    }

    async fn fetch(&self, t: &Track, manual: bool) -> Result<()> {
        let path = self.path_for(&t.video_id).context("videoId inválido")?;
        let (quality, limit) = {
            let st = self.state();
            (st.settings.quality, st.settings.offline_limit_mb * 1024 * 1024)
        };
        let room = limit.saturating_sub(self.store.offline_bytes());
        ensure!(room > 0, "limite do modo offline atingido (ajuste em Configurações)");
        let session = self.api.session();
        // Arquivos offline são sempre AAC/M4A (`<videoId>.m4a`): a Economia (Opus/WebM
        // no streaming) baixa o AAC da Média (no YouTube, o menor AAC-LC já é o 140).
        let quality = if quality == crate::models::AudioQuality::Low { crate::models::AudioQuality::Medium } else { quality };
        let resolved = self.resolver.resolve(&t.video_id, quality, session.as_deref()).await?;
        // Normalização offline: o LUFS fica no índice (sem rede na hora de tocar).
        let lufs = match tokio::time::timeout(Duration::from_secs(8), self.api.player_meta(&t.video_id)).await {
            Ok(Ok(m)) => m.loudness_lufs,
            _ => None,
        };
        let part = path.with_extension("m4a.part");
        let size = match download_file(self.api.http(), &resolved.url, &part, room).await {
            Ok(n) => n,
            Err(e) => {
                let _ = std::fs::remove_file(&part);
                if e.to_string().contains("excede") {
                    self.resolver.invalidate(&t.video_id);
                }
                return Err(e);
            }
        };
        std::fs::rename(&part, &path).context("não foi possível concluir o arquivo")?;
        let mut meta = t.clone();
        meta.counterpart = None;
        if meta.duration.is_none() {
            meta.duration = resolved.duration;
        }
        self.store.offline_put(&meta, size, lufs, manual)?;
        tracing::info!("offline: {} ({} KB)", t.video_id, size / 1024);
        // Letra junto com o áudio: o painel de letras funciona sem rede.
        crate::api::lyrics::prefetch(&self.api, &self.store, &meta).await;
        Ok(())
    }

    pub fn remove(&self, video_id: &str) {
        self.store.offline_remove(video_id);
        if let Some(p) = self.path_for(video_id) {
            let _ = std::fs::remove_file(p);
        }
    }

    /// Desafixa e apaga as faixas que só existiam por causa dessa playlist.
    pub fn unpin(&self, playlist_id: &str) -> usize {
        let orphans = self.store.offline_unpin(playlist_id);
        for v in &orphans {
            self.remove(v);
        }
        orphans.len()
    }
}

/// Download por faixas `Range` para `path`; recusa se o total passar de `max_bytes`.
async fn download_file(http: &reqwest::Client, url: &str, path: &std::path::Path, max_bytes: u64) -> Result<u64> {
    let mut file = std::fs::File::create(path).context("não foi possível criar o arquivo offline")?;
    let mut offset = 0u64;
    let mut total: Option<u64> = None;
    let mut retries = 0u32;
    loop {
        if total.is_some_and(|t| offset >= t) {
            break;
        }
        let mut end = offset + RANGE_CHUNK - 1;
        if let Some(t) = total {
            end = end.min(t - 1);
        }
        let resp = http
            .get(url)
            .header(RANGE, format!("bytes={offset}-{end}"))
            .send()
            .await
            .and_then(|r| r.error_for_status())
            .map_err(|e| e.without_url());
        let resp = match resp {
            Ok(r) => r,
            Err(e) => {
                retries += 1;
                if retries > MAX_RETRIES {
                    bail!("download falhou: {e}");
                }
                tokio::time::sleep(Duration::from_millis(400 * retries as u64)).await;
                continue;
            }
        };
        let partial = resp.status() == reqwest::StatusCode::PARTIAL_CONTENT;
        if total.is_none() {
            total = if partial {
                resp.headers()
                    .get(CONTENT_RANGE)
                    .and_then(|v| v.to_str().ok())
                    .and_then(|v| v.rsplit('/').next())
                    .and_then(|v| v.parse().ok())
            } else {
                resp.content_length()
            };
            if let Some(t) = total {
                ensure!(t <= max_bytes, "a faixa ({} MB) excede o espaço livre do modo offline", t / 1_048_576);
            }
        }
        ensure!(partial || offset == 0, "o servidor ignorou o cabeçalho Range");
        let bytes = match resp.bytes().await {
            Ok(b) => b,
            Err(e) => {
                retries += 1;
                if retries > MAX_RETRIES {
                    bail!("conexão interrompida: {}", e.without_url());
                }
                continue;
            }
        };
        file.write_all(&bytes).context("erro gravando o arquivo offline")?;
        offset += bytes.len() as u64;
        retries = 0;
        ensure!(offset <= max_bytes, "a faixa excede o espaço livre do modo offline");
        if !partial {
            break;
        }
    }
    file.flush()?;
    ensure!(offset > 0, "download vazio");
    Ok(offset)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offline() -> (Arc<Offline>, tempdir::Dir) {
        let dir = tempdir::Dir::new();
        let store = Arc::new(Store::in_memory(1).unwrap());
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let api = Arc::new(InnerTube::new(reqwest::Client::new(), "pt", "BR"));
        let resolver = Arc::new(Resolver::new(store.clone()));
        let off = Offline::new(store, dir.0.clone(), api, resolver, rt.handle().clone(), Arc::new(|| {}));
        std::mem::forget(rt);
        (off, dir)
    }

    mod tempdir {
        pub struct Dir(pub std::path::PathBuf);
        impl Dir {
            pub fn new() -> Self {
                use std::sync::atomic::{AtomicU32, Ordering};
                static N: AtomicU32 = AtomicU32::new(0);
                let p = std::env::temp_dir().join(format!(
                    "ytm-offline-test-{}-{}",
                    std::process::id(),
                    N.fetch_add(1, Ordering::Relaxed)
                ));
                std::fs::create_dir_all(&p).unwrap();
                Self(p)
            }
        }
        impl Drop for Dir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
    }

    #[test]
    fn local_file_checks_integrity_and_unpin_deletes_orphans() {
        let (off, dir) = offline();
        let t = Track { video_id: "dQw4w9WgXcQ".into(), title: "t".into(), artist: "a".into(), ..Default::default() };
        std::fs::write(dir.0.join("dQw4w9WgXcQ.m4a"), [1u8; 10]).unwrap();
        off.store.offline_put(&t, 10, Some(-12.0), false).unwrap();
        off.store.offline_pin("PLx", "x", &["dQw4w9WgXcQ".into()]).unwrap();
        let (p, lufs) = off.local_file("dQw4w9WgXcQ").expect("local");
        assert!(p.ends_with("dQw4w9WgXcQ.m4a"));
        assert_eq!(lufs, Some(-12.0));
        assert!(off.local_file("../../x").is_none(), "id inválido nunca vira caminho");
        assert_eq!(off.unpin("PLx"), 1);
        assert!(!dir.0.join("dQw4w9WgXcQ.m4a").exists(), "órfã apagada do disco");
        assert!(!off.is_downloaded("dQw4w9WgXcQ"));
    }

    #[test]
    fn truncated_file_leaves_index() {
        let (off, dir) = offline();
        let t = Track { video_id: "jNQXAC9IVRw".into(), title: "t".into(), artist: "a".into(), ..Default::default() };
        std::fs::write(dir.0.join("jNQXAC9IVRw.m4a"), [1u8; 5]).unwrap();
        off.store.offline_put(&t, 999, None, true).unwrap();
        assert!(off.local_file("jNQXAC9IVRw").is_none());
        assert!(!off.is_downloaded("jNQXAC9IVRw"), "índice corrigido");
    }

    #[test]
    fn stale_part_files_are_cleaned() {
        let dir = tempdir::Dir::new();
        std::fs::write(dir.0.join("x.m4a.part"), b"meio").unwrap();
        let store = Arc::new(Store::in_memory(1).unwrap());
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let api = Arc::new(InnerTube::new(reqwest::Client::new(), "pt", "BR"));
        let _off = Offline::new(store.clone(), dir.0.clone(), api, Arc::new(Resolver::new(store)), rt.handle().clone(), Arc::new(|| {}));
        assert!(!dir.0.join("x.m4a.part").exists());
    }
}
