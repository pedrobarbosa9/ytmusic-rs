//! Modo offline: baixa faixas avulsas ou fixa playlists inteiras no disco.
//!
//! - Arquivos em `%LOCALAPPDATA%\ytmusic-rs\offline\<videoId>.<m4a|webm>` (videoId
//!   validado e extensão da lista fixa `OFFLINE_EXTS`; nenhum nome externo vira
//!   caminho), indexados no SQLite (`offline_tracks` com a coluna `ext`,
//!   `offline_playlists`, `offline_links`).
//! - Formato dos novos downloads (v1.3): AAC/M4A (padrão) ou Opus/WebM
//!   (`Settings::offline_format`, só com o recurso `opus`). Os dois tocam nativos.
//! - Um download por vez (semáforo), por faixas de bytes `Range` como no streaming,
//!   gravando em `.part` e renomeando só quando completo.
//! - Lote (v1.3): os downloads enfileirados juntos formam um lote com progresso
//!   ("Baixando 14 de 80…") e "Cancelar lote" (aborta as tarefas e apaga o `.part`).
//! - Teto configurável (`Settings::offline_limit_mb`): um download que não cabe é
//!   recusado (nada é apagado sem o usuário pedir).
//! - O controlador sempre consulta [`Offline::local_file`] antes de qualquer rede.

use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{bail, ensure, Context, Result};
use reqwest::header::{CONTENT_RANGE, RANGE};
use tokio::sync::Semaphore;
use tokio::task::AbortHandle;

use crate::api::innertube::InnerTube;
use crate::audio::resolver::Resolver;
use crate::cache::store::{Store, OFFLINE_EXTS};
use crate::models::{OfflineFormat, Settings, Track};
use crate::util::redact;
use crate::util::validate::is_video_id;

const RANGE_CHUNK: u64 = 2 * 1024 * 1024;
const MAX_RETRIES: u32 = 4;

pub type Repaint = Arc<dyn Fn() + Send + Sync>;

/// Progresso do lote de downloads atual (`total` = 0: nenhum lote).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BatchProgress {
    /// Playlist/álbum fixado que abriu o lote (`None` = faixas avulsas).
    pub title: Option<String>,
    pub total: usize,
    pub done: usize,
    pub failed: usize,
}

impl BatchProgress {
    /// Posição da faixa em andamento (1..=total).
    pub fn current(&self) -> usize {
        (self.done + self.failed + 1).min(self.total)
    }

    /// "Baixando 14 de 80…" (+ " • 2 falharam").
    pub fn label(&self) -> String {
        let mut s = format!("Baixando {} de {}…", self.current(), self.total);
        match self.failed {
            0 => {}
            1 => s.push_str("  •  1 falhou"),
            n => s.push_str(&format!("  •  {n} falharam")),
        }
        s
    }

    /// Fração concluída (0..1) para a barra.
    pub fn fraction(&self) -> f32 {
        if self.total == 0 {
            0.0
        } else {
            (self.done + self.failed) as f32 / self.total as f32
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct OfflineStatus {
    pub queued: usize,
    pub active: Option<String>,
    pub used_bytes: u64,
    pub limit_bytes: u64,
    /// Lote em andamento (vários downloads de uma vez).
    pub batch: Option<BatchProgress>,
    /// Bytes recebidos / total do arquivo em andamento (0 = desconhecido).
    pub active_bytes: (u64, u64),
}

#[derive(Default)]
struct State {
    /// videoIds na fila ou baixando.
    pending: HashSet<String>,
    active: Option<String>,
    /// Avisos para a UI (concluído, falhou, limite).
    notices: Vec<String>,
    batch: BatchProgress,
    /// Tarefas do lote (canceladas juntas).
    tasks: HashMap<String, AbortHandle>,
    /// Muda a cada "Cancelar lote": tarefas de um lote antigo saem sem baixar.
    generation: u64,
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
    /// (recebidos, total) do arquivo em andamento.
    progress: Arc<(AtomicU64, AtomicU64)>,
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
        clean_parts(&dir);
        let settings = store.settings();
        Arc::new(Self {
            store,
            dir,
            api,
            resolver,
            rt,
            sem: Arc::new(Semaphore::new(1)),
            state: Mutex::new(State { settings, ..Default::default() }),
            progress: Arc::new((AtomicU64::new(0), AtomicU64::new(0))),
            repaint,
        })
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn set_settings(&self, s: Settings) {
        self.state().settings = s;
    }

    /// `<videoId>.<ext>` na pasta offline (id validado, extensão da lista fixa).
    fn path_for(&self, video_id: &str, ext: &str) -> Option<PathBuf> {
        (is_video_id(video_id) && OFFLINE_EXTS.contains(&ext)).then(|| self.dir.join(format!("{video_id}.{ext}")))
    }

    /// Arquivo local da faixa (e o LUFS gravado), se baixada e íntegra.
    pub fn local_file(&self, video_id: &str) -> Option<(PathBuf, Option<f32>)> {
        let (size, lufs, ext) = self.store.offline_file(video_id)?;
        let path = self.path_for(video_id, &ext)?;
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
            batch: (st.batch.total > 1 && !st.pending.is_empty()).then(|| st.batch.clone()),
            active_bytes: (self.progress.0.load(Ordering::Relaxed), self.progress.1.load(Ordering::Relaxed)),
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
            let generation = {
                let mut st = self.state();
                if !st.pending.insert(t.video_id.clone()) {
                    continue;
                }
                st.batch.total += 1;
                if st.batch.title.is_none() {
                    st.batch.title = pin.as_ref().map(|(_, title)| title.clone());
                }
                st.generation
            };
            let me = self.clone();
            let video_id = t.video_id.clone();
            let task = self.rt.spawn(async move {
                let _permit = me.sem.clone().acquire_owned().await;
                {
                    let mut st = me.state();
                    if st.generation != generation {
                        return; // lote cancelado enquanto esperava a vez
                    }
                    st.active = Some(t.title.clone());
                }
                me.progress.0.store(0, Ordering::Relaxed);
                me.progress.1.store(0, Ordering::Relaxed);
                (me.repaint)();
                let result = me.fetch(&t, manual).await;
                let summary = {
                    let mut st = me.state();
                    if st.generation != generation {
                        return;
                    }
                    st.pending.remove(&t.video_id);
                    st.tasks.remove(&t.video_id);
                    st.active = None;
                    match &result {
                        Ok(()) => st.batch.done += 1,
                        Err(_) => st.batch.failed += 1,
                    }
                    if st.pending.is_empty() {
                        st.tasks.clear();
                        Some(std::mem::take(&mut st.batch))
                    } else {
                        None
                    }
                };
                if let Err(e) = &result {
                    me.notice(format!("Falha ao baixar \"{}\": {}", t.title, redact::error(e)));
                }
                match summary {
                    Some(b) if b.done == 1 && b.failed == 0 => me.notice(format!("Download offline concluído: \"{}\"", t.title)),
                    Some(b) if b.done > 0 => me.notice(match b.failed {
                        0 => format!("Downloads offline concluídos ({} faixas)", b.done),
                        f => format!("Downloads offline concluídos ({} faixas, {f} com falha)", b.done),
                    }),
                    _ => (me.repaint)(),
                }
            });
            self.state().tasks.insert(video_id, task.abort_handle());
        }
        (self.repaint)();
    }

    /// "Cancelar lote": aborta o download em andamento e os da fila (o `.part`
    /// é apagado). O que já terminou fica. Devolve quantas faixas deixaram de baixar.
    pub fn cancel_batch(&self) -> usize {
        let (tasks, left) = {
            let mut st = self.state();
            st.generation += 1;
            let left = st.pending.len();
            st.pending.clear();
            st.active = None;
            st.batch = BatchProgress::default();
            (std::mem::take(&mut st.tasks), left)
        };
        for (_, t) in tasks {
            t.abort();
        }
        clean_parts(&self.dir);
        self.progress.0.store(0, Ordering::Relaxed);
        self.progress.1.store(0, Ordering::Relaxed);
        (self.repaint)();
        left
    }

    async fn fetch(&self, t: &Track, manual: bool) -> Result<()> {
        ensure!(is_video_id(&t.video_id), "videoId inválido");
        let (quality, limit, format) = {
            let st = self.state();
            (st.settings.quality, st.settings.offline_limit_mb * 1024 * 1024, st.settings.offline_format.effective())
        };
        let room = limit.saturating_sub(self.store.offline_bytes());
        ensure!(room > 0, "limite do modo offline atingido (ajuste em Configurações)");
        let session = self.api.session();
        // AAC/M4A (Alta = 141/140, Média/Economia = 140) ou Opus/WebM (251/250/249).
        let opus = format == OfflineFormat::Opus;
        let resolved = self.resolver.resolve_offline_as(&t.video_id, quality, session.as_deref(), opus).await?;
        let ext = match resolved.ext.as_str() {
            "m4a" | "mp4" => "m4a",
            "webm" | "weba" => "webm",
            other => bail!("formato offline inesperado ({})", other.chars().take(8).collect::<String>()),
        };
        let path = self.path_for(&t.video_id, ext).context("videoId inválido")?;
        // Normalização offline: o LUFS fica no índice (sem rede na hora de tocar).
        let lufs = match tokio::time::timeout(Duration::from_secs(8), self.api.player_meta(&t.video_id)).await {
            Ok(Ok(m)) => m.loudness_lufs,
            _ => None,
        };
        let part = path.with_extension(format!("{ext}.part"));
        let size = match download_file(self.api.http(), &resolved.url, &part, room, &self.progress).await {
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
        // O mesmo vídeo baixado antes no outro formato: o arquivo antigo sai.
        for other in OFFLINE_EXTS.iter().filter(|e| **e != ext) {
            if let Some(old) = self.path_for(&t.video_id, other) {
                let _ = std::fs::remove_file(old);
            }
        }
        let mut meta = t.clone();
        meta.counterpart = None;
        if meta.duration.is_none() {
            meta.duration = resolved.duration;
        }
        self.store.offline_put_ext(&meta, size, lufs, manual, ext)?;
        tracing::info!("offline: {} ({} KB, {ext})", t.video_id, size / 1024);
        // Letra junto com o áudio: o painel de letras funciona sem rede.
        crate::api::lyrics::prefetch(&self.api, &self.store, &meta).await;
        Ok(())
    }

    pub fn remove(&self, video_id: &str) {
        self.store.offline_remove(video_id);
        for ext in OFFLINE_EXTS {
            if let Some(p) = self.path_for(video_id, ext) {
                let _ = std::fs::remove_file(p);
            }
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

    /// "Remover faixas não-fixadas": apaga as baixadas avulsas (fora de qualquer
    /// playlist/álbum fixado). Devolve (faixas, bytes liberados).
    pub fn remove_unpinned(&self) -> (usize, u64) {
        let before = self.store.offline_bytes();
        let ids = self.store.offline_unpinned();
        for v in &ids {
            self.remove(v);
        }
        (ids.len(), before.saturating_sub(self.store.offline_bytes()))
    }

    /// `--shots`/testes de UI: lote fictício em andamento (nenhuma tarefa nem rede).
    pub fn demo_batch(&self, title: &str, total: usize, done: usize, active: &str) {
        let mut st = self.state();
        st.batch = BatchProgress { title: Some(title.to_owned()), total, done, failed: 0 };
        st.pending = (done..total).map(|i| format!("demo{i:07}")).collect();
        st.active = Some(active.to_owned());
        self.progress.0.store(2_400_000, Ordering::Relaxed);
        self.progress.1.store(4_100_000, Ordering::Relaxed);
    }

    /// Faixas avulsas (não fixadas) baixadas.
    pub fn unpinned_count(&self) -> usize {
        self.store.offline_unpinned().len()
    }
}

/// Apaga os `.part` deixados por downloads interrompidos/cancelados.
fn clean_parts(dir: &std::path::Path) {
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            if e.path().extension().is_some_and(|x| x == "part") {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
}

/// Download por faixas `Range` para `path`; recusa se o total passar de `max_bytes`.
async fn download_file(
    http: &reqwest::Client,
    url: &str,
    path: &std::path::Path,
    max_bytes: u64,
    progress: &(AtomicU64, AtomicU64),
) -> Result<u64> {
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
                progress.1.store(t, Ordering::Relaxed);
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
        progress.0.store(offset, Ordering::Relaxed);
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
    fn opus_files_and_remove_unpinned() {
        let (off, dir) = offline();
        let t = |id: &str| Track { video_id: id.into(), title: id.into(), artist: "a".into(), ..Default::default() };
        std::fs::write(dir.0.join("dQw4w9WgXcQ.webm"), [1u8; 7]).unwrap();
        off.store.offline_put_ext(&t("dQw4w9WgXcQ"), 7, None, true, "webm").unwrap();
        std::fs::write(dir.0.join("jNQXAC9IVRw.m4a"), [1u8; 9]).unwrap();
        off.store.offline_put_ext(&t("jNQXAC9IVRw"), 9, None, false, "m4a").unwrap();
        off.store.offline_pin("PLx", "x", &["jNQXAC9IVRw".into()]).unwrap();
        let (p, _) = off.local_file("dQw4w9WgXcQ").expect("Opus offline");
        assert!(p.ends_with("dQw4w9WgXcQ.webm"));
        assert_eq!(off.unpinned_count(), 1);
        assert_eq!(off.remove_unpinned(), (1, 7));
        assert!(!dir.0.join("dQw4w9WgXcQ.webm").exists(), "arquivo avulso apagado");
        assert!(dir.0.join("jNQXAC9IVRw.m4a").exists(), "o da playlist fixada fica");
        assert!(off.path_for("jNQXAC9IVRw", "exe").is_none(), "extensão fora da lista nunca vira caminho");
    }

    #[test]
    fn batch_progress_and_cancel() {
        let (off, dir) = offline();
        let t = |id: &str| Track { video_id: id.into(), title: format!("Faixa {id}"), artist: "a".into(), ..Default::default() };
        // O runtime dos testes nunca roda as tarefas: o lote fica pendente.
        off.download(vec![t("aaaaaaaaaaa"), t("bbbbbbbbbbb"), t("ccccccccccc"), t("inválido")], Some(("PL1".into(), "Minha lista".into())));
        let st = off.status();
        let b = st.batch.expect("lote com 3 faixas");
        assert_eq!((b.total, b.done, b.failed), (3, 0, 0));
        assert_eq!(b.title.as_deref(), Some("Minha lista"));
        assert_eq!(b.label(), "Baixando 1 de 3…");
        std::fs::write(dir.0.join("aaaaaaaaaaa.m4a.part"), b"meio").unwrap();
        assert_eq!(off.cancel_batch(), 3);
        let st = off.status();
        assert!(st.batch.is_none() && st.queued == 0 && st.active.is_none());
        assert!(!dir.0.join("aaaaaaaaaaa.m4a.part").exists(), ".part do download cancelado apagado");
        let b = BatchProgress { title: None, total: 80, done: 12, failed: 1 };
        assert_eq!(b.label(), "Baixando 14 de 80…  •  1 falhou");
        assert!((b.fraction() - 13.0 / 80.0).abs() < 1e-6);
    }

    /// Caos: "Cancelar lote" repetido enquanto outra thread grava reproduções e
    /// arquivos offline das mesmas faixas no SQLite (a faixa do lote tocando). O
    /// estado do lote zera sempre e o que foi gravado continua no índice.
    #[test]
    fn cancel_batch_while_same_tracks_play_and_save() {
        let (off, dir) = offline();
        let t = |id: &str| Track { video_id: id.into(), title: format!("Faixa {id}"), artist: "a".into(), ..Default::default() };
        let ids = ["aaaaaaaaaa1", "aaaaaaaaaa2", "aaaaaaaaaa3", "aaaaaaaaaa4"];
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let writer = {
            let store = off.store.clone();
            let stop = stop.clone();
            let dir = dir.0.clone();
            std::thread::spawn(move || {
                let mut n = 0u32;
                while !stop.load(Ordering::Relaxed) {
                    let id = ids[n as usize % ids.len()];
                    let tr = t(id);
                    store.record_play(&tr);
                    if n.is_multiple_of(3) {
                        std::fs::write(dir.join(format!("{id}.m4a")), [1u8; 16]).unwrap();
                        store.offline_put(&tr, 16, None, true).unwrap();
                    }
                    n += 1;
                }
                n
            })
        };
        for round in 0..200 {
            off.download(ids.iter().map(|i| t(i)).collect(), Some((format!("PL{round}"), "Lote".into())));
            std::fs::write(dir.0.join(format!("{}.m4a.part", ids[round % 4])), b"meio").unwrap();
            off.cancel_batch();
            let st = off.status();
            assert!(st.batch.is_none() && st.queued == 0 && st.active.is_none(), "rodada {round}: {st:?}");
        }
        stop.store(true, Ordering::Relaxed);
        let writes = writer.join().expect("gravador sem pânico");
        assert!(writes > 0);
        assert!(std::fs::read_dir(&dir.0).unwrap().flatten().all(|e| !e.file_name().to_string_lossy().ends_with(".part")), "nenhum .part sobrou");
        for id in ids {
            assert!(off.is_downloaded(id) || !dir.0.join(format!("{id}.m4a")).exists(), "{id}: índice e disco coerentes");
        }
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
