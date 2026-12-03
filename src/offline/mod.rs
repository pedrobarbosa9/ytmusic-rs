//! Modo offline: baixa faixas avulsas ou fixa playlists inteiras no disco.
//!
//! - Arquivos em `%LOCALAPPDATA%\ytmusic-rs\offline\<videoId>.<m4a|webm>` (videoId
//!   validado e extensão da lista fixa `OFFLINE_EXTS`; nenhum nome externo vira
//!   caminho), indexados no SQLite (`offline_tracks` com a coluna `ext`,
//!   `offline_playlists`, `offline_links`).
//! - Formato dos novos downloads (v1.3): AAC/M4A (padrão) ou Opus/WebM
//!   (`Settings::offline_format`, só com o recurso `opus`). Os dois tocam nativos.
//! - v1.7: 1 a 3 downloads simultâneos (`Settings::offline_parallel`, padrão 2;
//!   semáforo trocado na hora, vale para os próximos), por faixas de bytes `Range`
//!   como no streaming, gravando em `.part` e renomeando só quando completo.
//! - v1.7: [`Offline::convert`] baixa de novo, no formato escolhido, as faixas
//!   guardadas no outro formato (AAC ↔ Opus; sem recodificar, sem perda extra) e
//!   [`export`] copia uma playlist para uma pasta do usuário com metadados e capa
//!   embutidos ([`tags`]).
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

pub mod export;
pub mod tags;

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
    /// Bytes recebidos / total dos arquivos em andamento (0 = desconhecido).
    pub active_bytes: (u64, u64),
    /// v1.7: downloads acontecendo agora (1..=3).
    pub active_count: usize,
}

/// Progresso (recebidos, total) de um download.
type Progress = Arc<(AtomicU64, AtomicU64)>;

/// Extensão do arquivo offline de cada formato.
pub fn format_ext(f: OfflineFormat) -> &'static str {
    match f {
        OfflineFormat::Aac => "m4a",
        OfflineFormat::Opus => "webm",
    }
}

#[derive(Default)]
struct State {
    /// videoIds na fila ou baixando.
    pending: HashSet<String>,
    /// Downloads em andamento: videoId → (título, progresso).
    active: Vec<(String, String, Progress)>,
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
    /// (limite, semáforo): trocar o limite troca o semáforo (vale para os próximos).
    sem: Mutex<(u8, Arc<Semaphore>)>,
    state: Mutex<State>,
    repaint: Repaint,
    /// v1.8.0: bytes reservados pelos downloads em andamento (ver [`Reservation`]).
    reserved: Mutex<u64>,
}

/// v1.8.0: espaço do modo offline reservado por um download em andamento. Antes cada
/// download conferia só o espaço já ocupado pelos arquivos **concluídos**: com 2–3
/// downloads em paralelo perto do limite, todos passavam e o total estourava o teto.
/// A reserva cresce até o tamanho anunciado (ou o que já chegou, sem
/// `Content-Length`) e é devolvida ao sair — sucesso, erro ou cancelamento (`Drop`),
/// depois de o arquivo concluído entrar no índice (nunca conta a menos).
pub(crate) struct Reservation<'a> {
    pool: &'a Mutex<u64>,
    held: u64,
}

impl<'a> Reservation<'a> {
    pub(crate) fn new(pool: &'a Mutex<u64>) -> Self {
        Self { pool, held: 0 }
    }

    /// Garante `bytes` reservados se couberem em `free` (livre agora pelos arquivos
    /// concluídos, sem contar as reservas). `false` = não cabe (nada muda).
    pub(crate) fn grow(&mut self, bytes: u64, free: u64) -> bool {
        if bytes <= self.held {
            return true;
        }
        let mut r = self.pool.lock().unwrap_or_else(|p| p.into_inner());
        let others = r.saturating_sub(self.held);
        if others.saturating_add(bytes) > free {
            return false;
        }
        *r = others + bytes;
        self.held = bytes;
        true
    }
}

impl Drop for Reservation<'_> {
    fn drop(&mut self) {
        let mut r = self.pool.lock().unwrap_or_else(|p| p.into_inner());
        *r = r.saturating_sub(self.held);
    }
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
        let n = settings.offline_parallel.clamp(1, crate::models::MAX_OFFLINE_PARALLEL);
        Arc::new(Self {
            store,
            dir,
            api,
            resolver,
            rt,
            sem: Mutex::new((n, Arc::new(Semaphore::new(usize::from(n))))),
            state: Mutex::new(State { settings, ..Default::default() }),
            repaint,
            reserved: Mutex::new(0),
        })
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn set_settings(&self, s: Settings) {
        let n = s.offline_parallel.clamp(1, crate::models::MAX_OFFLINE_PARALLEL);
        self.state().settings = s;
        let mut sem = self.sem.lock().unwrap_or_else(|p| p.into_inner());
        if sem.0 != n {
            // Os downloads em andamento terminam no semáforo antigo; os próximos usam o novo.
            *sem = (n, Arc::new(Semaphore::new(usize::from(n))));
        }
    }

    /// Semáforo atual dos downloads.
    fn semaphore(&self) -> Arc<Semaphore> {
        self.sem.lock().unwrap_or_else(|p| p.into_inner()).1.clone()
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
        let active = match st.active.as_slice() {
            [] => None,
            [(_, t, _)] => Some(t.clone()),
            [(_, t, _), rest @ ..] => Some(format!("{t} (+{} em paralelo)", rest.len())),
        };
        let bytes = st.active.iter().fold((0u64, 0u64), |(r, t), (_, _, p)| {
            (r + p.0.load(Ordering::Relaxed), t + p.1.load(Ordering::Relaxed))
        });
        OfflineStatus {
            queued: st.pending.len(),
            active,
            used_bytes: self.store.offline_bytes(),
            limit_bytes: st.settings.offline_limit_mb * 1024 * 1024,
            batch: (st.batch.total > 1 && !st.pending.is_empty()).then(|| st.batch.clone()),
            active_bytes: bytes,
            active_count: st.active.len(),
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
        self.enqueue(tracks, pin, None);
    }

    /// Faixas guardadas num formato diferente de `target`.
    pub fn convert_candidates(&self, target: OfflineFormat) -> Vec<Track> {
        let want = format_ext(target);
        self.store
            .offline_tracks()
            .into_iter()
            .filter(|t| self.store.offline_file(&t.video_id).is_some_and(|(_, _, ext)| ext != want))
            .collect()
    }

    /// v1.7: baixa de novo no formato `target` as faixas guardadas no outro (o arquivo
    /// antigo só sai depois que o novo está completo; fixações e "manual" ficam).
    /// Devolve quantas entraram na fila.
    pub fn convert(self: &Arc<Self>, target: OfflineFormat) -> usize {
        let tracks = self.convert_candidates(target);
        let n = tracks.len();
        if n > 0 {
            {
                let mut st = self.state();
                if st.batch.title.is_none() && st.pending.is_empty() {
                    st.batch.title = Some(format!("Conversão para {}", if target == OfflineFormat::Opus { "Opus" } else { "AAC" }));
                }
            }
            self.enqueue(tracks, None, Some(target));
        }
        n
    }

    fn enqueue(self: &Arc<Self>, tracks: Vec<Track>, pin: Option<(String, String)>, convert: Option<OfflineFormat>) {
        let manual = pin.is_none() && convert.is_none();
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
            if convert.is_none() && self.is_downloaded(&t.video_id) {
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
            let sem = self.semaphore();
            let task = self.rt.spawn(async move {
                let _permit = sem.acquire_owned().await;
                let progress: Progress = Arc::new((AtomicU64::new(0), AtomicU64::new(0)));
                {
                    let mut st = me.state();
                    if st.generation != generation {
                        return; // lote cancelado enquanto esperava a vez
                    }
                    st.active.push((t.video_id.clone(), t.title.clone(), progress.clone()));
                }
                (me.repaint)();
                let result = me.fetch(&t, manual, convert, &progress).await;
                let summary = {
                    let mut st = me.state();
                    if st.generation != generation {
                        return;
                    }
                    st.pending.remove(&t.video_id);
                    st.tasks.remove(&t.video_id);
                    st.active.retain(|(id, _, _)| id != &t.video_id);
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
                    Some(b) if b.done > 0 && b.title.as_deref().is_some_and(|x| x.starts_with("Conversão")) => me.notice(match b.failed {
                        0 if b.done == 1 => "Conversão concluída (1 faixa)".to_owned(),
                        0 => format!("Conversão concluída ({} faixas)", b.done),
                        f => format!("Conversão concluída ({} faixas, {f} com falha — o arquivo antigo ficou)", b.done),
                    }),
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
            st.active.clear();
            st.batch = BatchProgress::default();
            (std::mem::take(&mut st.tasks), left)
        };
        for (_, t) in tasks {
            t.abort();
        }
        clean_parts(&self.dir);
        (self.repaint)();
        left
    }

    async fn fetch(&self, t: &Track, manual: bool, convert: Option<OfflineFormat>, progress: &Progress) -> Result<()> {
        ensure!(is_video_id(&t.video_id), "videoId inválido");
        let (quality, limit, format) = {
            let st = self.state();
            (st.settings.quality, st.settings.offline_limit_mb * 1024 * 1024, st.settings.offline_format.effective())
        };
        let format = convert.unwrap_or(format);
        // Na conversão, o arquivo antigo sai no fim: o espaço dele conta como livre.
        let old = if convert.is_some() { self.store.offline_file(&t.video_id) } else { None };
        if let (Some(f), Some((_, _, ext))) = (convert, &old) {
            ensure!(ext != format_ext(f), "a faixa já está nesse formato");
        }
        // Livre pelos arquivos concluídos (na conversão, o antigo conta como livre);
        // a reserva desconta os downloads em andamento (v1.8.0).
        let old_size = old.as_ref().map_or(0, |o| o.0);
        let free = || (limit + old_size).saturating_sub(self.store.offline_bytes());
        let mut reservation = Reservation::new(&self.reserved);
        ensure!(reservation.grow(1, free()), "limite do modo offline atingido (ajuste em Configurações)");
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
        let size = match download_file(self.api.http(), &resolved.url, &part, &mut |bytes| reservation.grow(bytes, free()), progress).await {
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
        // Conversão: `manual` = false mantém o que estava (o índice guarda o maior).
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
        st.active = vec![("demo0000000".into(), active.to_owned(), Arc::new((AtomicU64::new(2_400_000), AtomicU64::new(4_100_000))))];
    }

    /// Faixas avulsas (não fixadas) baixadas.
    pub fn unpinned_count(&self) -> usize {
        self.store.offline_unpinned().len()
    }

    /// v1.7: exporta as faixas baixadas de uma playlist fixada (ou todas as baixadas,
    /// com `playlist_id` = `None`) para uma subpasta nova de `dest`, com metadados e
    /// capa. Roda em segundo plano; o resultado chega como aviso.
    pub fn export(self: &Arc<Self>, playlist_id: Option<String>, title: String, dest: PathBuf) {
        let me = self.clone();
        self.rt.spawn(async move {
            let msg = match me.export_now(playlist_id.as_deref(), &title, &dest).await {
                Ok(r) if r.written == 0 => "Nada exportado: nenhuma faixa dessa playlist está baixada".to_owned(),
                Ok(r) => r.message(),
                Err(e) => format!("Falha ao exportar: {}", redact::error(&e)),
            };
            me.notice(msg);
        });
    }

    async fn export_now(&self, playlist_id: Option<&str>, title: &str, dest: &std::path::Path) -> Result<export::ExportReport> {
        let ids: Vec<String> = match playlist_id {
            Some(p) => self.store.offline_playlist_tracks(p),
            None => self.store.offline_tracks().into_iter().map(|t| t.video_id).collect(),
        };
        ensure!(!ids.is_empty(), "a playlist não tem faixas baixadas");
        let all = self.store.offline_tracks();
        let folder = export::create_folder(dest, title)?;
        let mut report = export::ExportReport { folder: folder.clone(), ..Default::default() };
        let total = ids.len();
        for (i, id) in ids.iter().enumerate() {
            let (Some(t), Some((path, _))) = (all.iter().find(|t| &t.video_id == id), self.local_file(id)) else {
                report.missing += 1;
                continue;
            };
            let src_ext = path.extension().map(|e| e.to_string_lossy().into_owned()).unwrap_or_default();
            let cover = crate::ext::obs::cover_jpeg(self.api.http(), &self.store, t.thumbnail.as_deref()).await;
            let tags = export::tags_for(t, i + 1, total, title, cover);
            let (t2, folder2) = (t.clone(), folder.clone());
            let written = tokio::task::spawn_blocking(move || -> Result<bool> {
                let src = std::fs::read(&path).context("não foi possível ler o arquivo offline")?;
                let (ext, bytes, tagged) = export::render(src, &src_ext, &tags);
                export::write_new(&folder2, &export::file_name(i + 1, total, &t2, ext), &bytes)?;
                Ok(tagged)
            })
            .await
            .context("tarefa de exportação interrompida")??;
            report.written += 1;
            if !written {
                report.untagged += 1;
            }
        }
        tracing::info!("exportação offline: {} faixas ({} faltando)", report.written, report.missing);
        Ok(report)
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

/// Download por faixas `Range` para `path`. `room(n)` reserva espaço para `n` bytes
/// (o total anunciado, ou o que já chegou sem `Content-Length`); `false` = recusa.
async fn download_file(
    http: &reqwest::Client,
    url: &str,
    path: &std::path::Path,
    room: &mut (dyn FnMut(u64) -> bool + Send),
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
                ensure!(room(t), "a faixa ({} MB) excede o espaço livre do modo offline", t / 1_048_576);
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
        ensure!(total.is_some_and(|t| offset <= t) || room(offset), "a faixa excede o espaço livre do modo offline");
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

    /// v1.8.0 (hipótese 2.8 confirmada): 3 downloads em paralelo perto do limite.
    /// Antes cada um conferia só os arquivos concluídos (o espaço livre era o mesmo
    /// para os três) e os três passavam: 9 KB num teto de 7 KB. Agora a reserva dos
    /// que estão em andamento conta: dois cabem, o terceiro é recusado, a reserva
    /// volta a zero e nada passa do teto. Servidor local com `Content-Range`.
    #[test]
    fn v18_parallel_downloads_respect_the_storage_limit() {
        use std::io::{BufRead, BufReader, Write};
        const SIZE: usize = 3000;
        const LIMIT: u64 = 7000;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/a.m4a", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for s in listener.incoming().flatten() {
                std::thread::spawn(move || {
                    let mut r = BufReader::new(s.try_clone().unwrap());
                    loop {
                        let mut l = String::new();
                        if r.read_line(&mut l).unwrap_or(0) == 0 || l == "\r\n" {
                            break;
                        }
                    }
                    std::thread::sleep(Duration::from_millis(300)); // os três em andamento juntos
                    let mut s = s;
                    let _ = write!(s, "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-{}/{SIZE}\r\nContent-Length: {SIZE}\r\nConnection: close\r\n\r\n", SIZE - 1);
                    let _ = s.write_all(&[7u8; SIZE]);
                });
            }
        });
        let dir = tempdir::Dir::new();
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(3).enable_all().build().unwrap();
        let pool = Arc::new(Mutex::new(0u64));
        let committed = Arc::new(AtomicU64::new(0));
        let tasks: Vec<_> = (0..3)
            .map(|i| {
                let (pool, committed, url) = (pool.clone(), committed.clone(), url.clone());
                let path = dir.0.join(format!("f{i}.m4a.part"));
                rt.spawn(async move {
                    let http = reqwest::Client::new();
                    let progress = (AtomicU64::new(0), AtomicU64::new(0));
                    let mut res = Reservation::new(&pool);
                    let free = || LIMIT.saturating_sub(committed.load(Ordering::SeqCst));
                    let r = download_file(&http, &url, &path, &mut |b| res.grow(b, free()), &progress).await;
                    if let Ok(n) = &r {
                        committed.fetch_add(*n, Ordering::SeqCst); // entra no índice antes de devolver a reserva
                    }
                    drop(res);
                    r.map_err(|e| e.to_string())
                })
            })
            .collect();
        let results: Vec<Result<u64, String>> = tasks.into_iter().map(|t| rt.block_on(t).unwrap()).collect();
        let ok = results.iter().filter(|r| r.is_ok()).count();
        assert_eq!(ok, 2, "dois cabem, o terceiro é recusado: {results:?}");
        assert!(results.iter().any(|r| r.as_ref().is_err_and(|e| e.contains("excede"))), "{results:?}");
        assert!(committed.load(Ordering::SeqCst) <= LIMIT, "nunca passa do teto");
        assert_eq!(*pool.lock().unwrap(), 0, "reservas devolvidas (sucesso e recusa)");
        // Sem `Content-Length`/`Content-Range`, a reserva cresce com o que chega.
        let mut res = Reservation::new(&pool);
        assert!(res.grow(4000, 5000) && !res.grow(6000, 5000) && res.grow(3000, 5000));
        drop(res);
        assert_eq!(*pool.lock().unwrap(), 0);
    }
}
