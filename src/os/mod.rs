//! Integração nativa com o Windows: SMTC (overlay de mídia + teclas físicas),
//! bandeja do sistema, atalhos globais, Discord Rich Presence, botões e
//! progresso na barra de tarefas e "impedir a suspensão" (v1.5) e o desligamento
//! ordenado (estado do player salvo no SQLite).
//!
//! Tudo que precisa funcionar com a janela oculta roda fora da thread da UI:
//! a thread `ytm-os` recebe [`OsCmd`] (SMTC, menu da bandeja, atalhos globais),
//! fala direto com o [`PlayerHandle`] e, uma vez por segundo, sincroniza o SMTC
//! e o Discord com o estado do player. A UI só recebe [`UiNotice`]s (lidas no
//! próximo frame) — com a janela oculta nenhum frame é pedido.

pub mod appearance;
pub mod browser;
pub mod clipboard;
pub mod discord;
pub mod instance;
#[cfg(windows)]
mod media;
pub mod power;
pub mod shell;
pub mod taskbar;
#[cfg(windows)]
pub mod tray;
pub mod window;

use std::sync::mpsc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossbeam_channel::{unbounded, Receiver, RecvTimeoutError, Sender};
use eframe::egui;

use crate::api::innertube::InnerTube;
use crate::audio::controller::{PlayerCmd, PlayerHandle};
use crate::audio::PlaybackState;
use crate::cache::store::Store;
use crate::models::{LikeStatus, Settings, Track};
use crate::util::redact;

/// Comandos vindos do SO (SMTC, bandeja, atalhos globais).
#[derive(Debug, Clone, PartialEq)]
pub enum OsCmd {
    TogglePause,
    Play,
    Pause,
    Stop,
    Next,
    Prev,
    SeekBy(i64),
    SeekTo(Duration),
    /// "Curtir faixa atual" (sempre marca Gostei; idempotente).
    Like,
    /// Abrir/Ocultar a janela.
    ToggleWindow,
    ShowWindow,
    MiniPlayer,
    Settings(Box<Settings>),
}

/// Avisos para a UI (processados no próximo frame visível).
#[derive(Debug, Clone, PartialEq)]
pub enum UiNotice {
    Liked(String),
    Toast(String),
    /// Ocultar na bandeja (a UI libera texturas e esconde a janela).
    Hide,
    ToggleMini,
    /// v1.6: o Windows mudou entre claro e escuro (`true` = claro).
    SystemTheme(bool),
}

#[derive(Clone)]
pub struct OsHandle {
    tx: Sender<OsCmd>,
}

impl OsHandle {
    pub fn send(&self, cmd: OsCmd) {
        let _ = self.tx.send(cmd);
    }
}

pub struct OsCtx {
    pub player: PlayerHandle,
    pub api: Arc<InnerTube>,
    pub rt: tokio::runtime::Handle,
    pub store: Arc<Store>,
    pub egui: egui::Context,
    pub settings: Settings,
    /// Grava a fila a cada troca de faixa (desligado no `--soak`).
    pub persist: bool,
}

/// Inicia a thread `ytm-os`. Retorna o canal de comandos e os avisos para a UI.
pub fn spawn(ctx: OsCtx) -> (OsHandle, mpsc::Receiver<UiNotice>) {
    let (tx, rx) = unbounded();
    let (ntx, nrx) = mpsc::channel();
    let handle = OsHandle { tx };
    let h = handle.clone();
    let spawned = std::thread::Builder::new().name("ytm-os".into()).spawn(move || Bridge::new(ctx, h, ntx).run(rx));
    if let Err(e) = spawned {
        tracing::warn!("thread do SO não iniciou: {e}");
    }
    (handle, nrx)
}

/// Estado já publicado no SMTC/Discord (só reenvia o que mudou).
#[derive(Default)]
struct Published {
    video_id: Option<String>,
    state: Option<PlaybackState>,
    /// Posição publicada e quando (detecta seek sem reenviar a cada segundo).
    position: Duration,
    at: Option<Instant>,
}

struct Bridge {
    ctx: OsCtx,
    notices: mpsc::Sender<UiNotice>,
    #[cfg(windows)]
    smtc: Option<media::Smtc>,
    discord: discord::Presence,
    published: Published,
    /// "Impedir a suspensão" (pedido da thread `ytm-os`, que vive o processo todo).
    power: power::KeepAwake,
    /// v1.6: último modo claro/escuro lido do Registro e o tique da próxima leitura.
    system_light: Option<bool>,
    ticks: u64,
    /// v1.6: faixa longa observada (id, posição, duração) e quando foi gravada.
    resume: Option<(String, Duration, Option<Duration>)>,
    resume_saved: Option<Instant>,
    /// v1.7: servidor local do OBS (só com a opção) e a capa atual que ele serve.
    obs_server: Option<crate::ext::obs_server::ObsServer>,
    obs_cover: Arc<std::sync::Mutex<CoverSlot>>,
}

/// Capa da faixa atual para o servidor do OBS (`generation` descarta tarefas antigas).
#[derive(Default)]
struct CoverSlot {
    generation: u64,
    jpeg: Option<Arc<Vec<u8>>>,
}

impl Bridge {
    fn new(ctx: OsCtx, handle: OsHandle, notices: mpsc::Sender<UiNotice>) -> Self {
        #[cfg(windows)]
        let smtc = match window::hwnd() {
            Some(hwnd) => match media::Smtc::new(hwnd, handle) {
                Ok(s) => Some(s),
                Err(e) => {
                    tracing::warn!("SMTC indisponível: {e:#}");
                    None
                }
            },
            None => None,
        };
        #[cfg(not(windows))]
        let _ = handle;
        let mut discord = discord::Presence::default();
        discord.configure(ctx.settings.discord_rpc, &discord::effective_app_id(&ctx.settings.discord_app_id));
        Self {
            ctx,
            notices,
            #[cfg(windows)]
            smtc,
            discord,
            published: Published::default(),
            power: power::KeepAwake::new(),
            system_light: appearance::system_prefers_light(),
            ticks: 0,
            resume: None,
            resume_saved: None,
            obs_server: None,
            obs_cover: Arc::new(std::sync::Mutex::new(CoverSlot::default())),
        }
    }

    /// v1.7: liga/desliga (ou troca a porta do) servidor local do OBS conforme a opção.
    fn apply_obs_server(&mut self) {
        use crate::ext::obs_server::{set_state, ObsServer, ServerState, Source};
        let want = self.ctx.settings.obs_server.then(|| crate::models::clean_obs_port(self.ctx.settings.obs_server_port));
        if self.obs_server.as_ref().map(|s| s.port()) == want {
            return;
        }
        self.obs_server = None; // Drop = para e espera a thread
        let Some(port) = want else {
            set_state(ServerState::Off);
            return;
        };
        let player = self.ctx.player.clone();
        let cover = self.obs_cover.clone();
        let src = Source {
            status: Arc::new(move || {
                let status = player.engine().status();
                let track = player.view().current().cloned();
                let duration = status.duration.or(track.as_ref().and_then(|t| t.duration));
                crate::ext::obs::json_for(track.as_ref(), status.state, status.position, duration, unix_ms())
            }),
            cover: Arc::new(move || cover.lock().unwrap_or_else(|p| p.into_inner()).jpeg.clone()),
        };
        match ObsServer::start(port, src) {
            Ok(s) => {
                set_state(ServerState::Running(s.port()));
                self.obs_server = Some(s);
            }
            Err(e) => {
                tracing::warn!("servidor do OBS: {e}");
                set_state(ServerState::Failed(port, e.to_string()));
                self.notify(UiNotice::Toast(format!("Servidor do OBS não iniciou: {e}")));
            }
        }
    }

    /// Capa da faixa nova para os arquivos e/ou o servidor do OBS.
    fn refresh_obs_cover(&self, track: Option<&Track>) {
        let (files, server) = (self.ctx.settings.obs_files, self.obs_server.is_some());
        let generation = {
            let mut slot = self.obs_cover.lock().unwrap_or_else(|p| p.into_inner());
            slot.generation += 1;
            slot.jpeg = None;
            slot.generation
        };
        if !files && !server {
            return;
        }
        let (http, store) = (self.ctx.api.http().clone(), self.ctx.store.clone());
        let thumb = track.and_then(|t| t.thumbnail.clone());
        let slot = self.obs_cover.clone();
        self.ctx.rt.spawn(async move {
            if files {
                crate::ext::obs::write_cover(http.clone(), store.clone(), thumb.clone(), crate::ext::obs::cover_path()).await;
            }
            if server {
                let jpg = crate::ext::obs::cover_jpeg(&http, &store, thumb.as_deref()).await;
                let mut s = slot.lock().unwrap_or_else(|p| p.into_inner());
                if s.generation == generation {
                    s.jpeg = jpg.map(Arc::new);
                }
            }
        });
    }

    fn run(mut self, rx: Receiver<OsCmd>) {
        self.apply_obs_server();
        loop {
            match rx.recv_timeout(Duration::from_secs(1)) {
                Ok(cmd) => self.on_cmd(cmd),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            if instance::show_requested() {
                self.on_cmd(OsCmd::ShowWindow);
            }
            self.sync();
            self.ticks += 1;
            if self.ticks.is_multiple_of(2) {
                self.poll_system_theme();
            }
        }
        self.flush_resume();
        self.discord.configure(false, "");
        if self.obs_server.take().is_some() {
            crate::ext::obs_server::set_state(crate::ext::obs_server::ServerState::Off);
        }
    }

    fn notify(&self, n: UiNotice) {
        let _ = self.notices.send(n);
        window::request_repaint(&self.ctx.egui);
    }

    fn on_cmd(&mut self, cmd: OsCmd) {
        let p = &self.ctx.player;
        match cmd {
            OsCmd::TogglePause => p.send(PlayerCmd::TogglePause),
            OsCmd::Play => p.send(PlayerCmd::Play),
            OsCmd::Pause => p.send(PlayerCmd::Pause),
            OsCmd::Stop => p.send(PlayerCmd::Stop),
            OsCmd::Next => p.send(PlayerCmd::Next),
            OsCmd::Prev => p.send(PlayerCmd::Prev),
            OsCmd::SeekBy(ms) => p.send(PlayerCmd::SeekBy(ms)),
            OsCmd::SeekTo(pos) => p.send(PlayerCmd::SeekTo(pos)),
            OsCmd::Like => self.like_current(),
            OsCmd::ToggleWindow => {
                if window::is_hidden() || window::is_minimized() {
                    window::show(&self.ctx.egui);
                } else {
                    self.notify(UiNotice::Hide);
                }
            }
            OsCmd::ShowWindow => window::show(&self.ctx.egui),
            OsCmd::MiniPlayer => {
                window::show(&self.ctx.egui);
                self.notify(UiNotice::ToggleMini);
            }
            OsCmd::Settings(s) => {
                self.discord.configure(s.discord_rpc, &discord::effective_app_id(&s.discord_app_id));
                if self.ctx.settings.obs_files && !s.obs_files {
                    crate::util::fsx::remove_plain(&crate::ext::obs::json_path());
                    crate::util::fsx::remove_plain(&crate::ext::obs::cover_path());
                }
                self.published = Published::default();
                self.ctx.settings = *s;
                self.apply_obs_server();
            }
        }
    }

    /// v1.6: modo claro/escuro do Windows mudou → a UI reaplica o tema (se segue o sistema).
    fn poll_system_theme(&mut self) {
        let now = appearance::system_prefers_light();
        if now.is_some() && now != self.system_light {
            self.system_light = now;
            if let Some(light) = now {
                self.notify(UiNotice::SystemTheme(light));
            }
        }
    }

    /// v1.6: posição de faixas longas (> 20 min) gravada a cada [`RESUME_EVERY`]
    /// enquanto toca/pausada, ao trocar de faixa e ao sair (também na bandeja).
    fn track_resume(&mut self, track: Option<&Track>, status: &crate::audio::engine::Status, duration: Option<Duration>) {
        if !self.ctx.persist {
            return;
        }
        let vid = track.map(|t| t.video_id.as_str());
        if self.resume.as_ref().map(|r| r.0.as_str()) != vid {
            self.flush_resume();
        }
        let Some(t) = track else { return };
        let long = duration.is_some_and(|d| d > crate::models::LONG_TRACK);
        if !long || !matches!(status.state, PlaybackState::Playing | PlaybackState::Paused) {
            return;
        }
        self.resume = Some((t.video_id.clone(), status.position, duration));
        let due = self.resume_saved.is_none_or(|at| at.elapsed() >= RESUME_EVERY) || status.state == PlaybackState::Paused;
        if due {
            self.ctx.store.resume_save(&t.video_id, status.position, duration);
            self.resume_saved = Some(Instant::now());
        }
    }

    fn flush_resume(&mut self) {
        if let Some((id, pos, dur)) = self.resume.take() {
            self.ctx.store.resume_save(&id, pos, dur);
        }
        self.resume_saved = None;
    }

    fn like_current(&self) {
        let vid = self.ctx.player.view().current().map(|t| t.video_id.clone());
        let Some(video_id) = vid else { return };
        if !self.ctx.api.logged_in() {
            self.notify(UiNotice::Toast("Faça login para curtir músicas".into()));
            return;
        }
        let api = self.ctx.api.clone();
        let notices = self.notices.clone();
        let egui = self.ctx.egui.clone();
        self.ctx.rt.spawn(async move {
            let n = match api.set_like(&video_id, LikeStatus::Like).await {
                Ok(()) => UiNotice::Liked(video_id),
                Err(e) => UiNotice::Toast(format!("Não foi possível curtir: {}", redact::error(&e))),
            };
            let _ = notices.send(n);
            window::request_repaint(&egui);
        });
    }

    /// Publica faixa/estado/posição no SMTC e no Discord quando mudam.
    fn sync(&mut self) {
        let status = self.ctx.player.engine().status();
        let track = self.ctx.player.view().current().cloned();
        let vid = track.as_ref().map(|t| t.video_id.clone());
        let duration = status.duration.or(track.as_ref().and_then(|t| t.duration));

        let track_changed = vid != self.published.video_id;
        if track_changed {
            #[cfg(windows)]
            if let Some(s) = &mut self.smtc {
                s.set_track(track.as_ref(), duration);
            }
            self.refresh_obs_cover(track.as_ref());
            self.published = Published { video_id: vid.clone(), ..Default::default() };
            // Momento ocioso: devolve ao sistema as páginas livres do heap (JSON, capas e
            // blocos de áudio transitórios da faixa anterior; ver `sysinfo::compact_heap`).
            crate::util::sysinfo::compact_heap();
            // A fila mudou de faixa: grava o estado (sobrevive a logoff/queda).
            if track.is_some() && self.ctx.persist {
                self.ctx.store.save_player(&self.ctx.player.snapshot());
            }
        }
        let state = status.state;
        let expected = match (self.published.state, self.published.at) {
            (Some(PlaybackState::Playing), Some(at)) => self.published.position + at.elapsed(),
            _ => self.published.position,
        };
        let jumped = status.position.abs_diff(expected) > Duration::from_secs(2);
        if Some(state) != self.published.state || jumped {
            #[cfg(windows)]
            if let Some(s) = &mut self.smtc {
                s.set_state(state, status.position);
            }
            self.discord.update(track.as_ref(), state, status.position, duration);
            if self.ctx.settings.obs_files {
                let text = crate::ext::obs::json_for(track.as_ref(), state, status.position, duration, unix_ms());
                crate::ext::obs::write_json(&crate::ext::obs::json_path(), &text);
            }
            self.published.state = Some(state);
            self.published.position = status.position;
            self.published.at = Some(Instant::now());
        }
        self.power.update(self.ctx.settings.keep_awake, state);
        taskbar::publish(taskbar::state_for(state, track.is_some(), status.position, duration));
        self.track_resume(track.as_ref(), &status, duration);
    }
}

fn unix_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// v1.6: intervalo de gravação da posição das faixas longas.
const RESUME_EVERY: Duration = Duration::from_secs(15);

/// Desligamento ordenado (fechar a janela ou "Sair" da bandeja): grava fila,
/// posição e volume, para o áudio e limpa o stream temporário.
pub fn shutdown(player: &PlayerHandle, store: &Store, persist: bool) {
    let snap = player.snapshot();
    if persist && !snap.tracks.is_empty() {
        store.save_player(&snap);
    }
    // v1.6: faixa longa tocando/pausada ao sair: lembra onde parou.
    let st = player.engine().status();
    if persist && matches!(st.state, PlaybackState::Playing | PlaybackState::Paused) {
        if let Some(t) = player.view().current().cloned() {
            store.resume_save(&t.video_id, st.position, st.duration.or(t.duration));
        }
    }
    player.engine().stop();
    crate::cache::paths::clean_audio_tmp();
    tracing::info!("estado salvo ({} faixa(s)); encerrando", snap.tracks.len());
}

/// Texto curto da faixa (dica da bandeja, Discord).
pub fn track_label(t: &Track) -> String {
    if t.artist.is_empty() {
        t.title.clone()
    } else {
        format!("{} — {}", t.title, t.artist)
    }
}
