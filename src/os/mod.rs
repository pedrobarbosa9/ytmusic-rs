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
    /// v2.0: liga/desliga o "Modo Falar" (atalho global, bandeja).
    ToggleDuck,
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
    /// v2.0: o "Modo Falar" mudou fora da UI (atalho global, bandeja): `true` = ligado.
    Duck(bool),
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
    /// v1.6: posição de retomada das faixas longas (quando gravar: [`ResumeTracker`]).
    resume: ResumeTracker,
    /// v1.7: servidor local do OBS (só com a opção) e a capa atual que ele serve.
    obs_server: Option<crate::ext::obs_server::ObsServer>,
    obs_cover: Arc<std::sync::Mutex<CoverSlot>>,
}

/// Capa da faixa atual para o servidor do OBS (`generation` descarta tarefas antigas).
#[derive(Default)]
struct CoverSlot {
    generation: u64,
    jpeg: Option<Arc<Vec<u8>>>,
    /// v2.0: cores da capa para o overlay (`?cores=capa`).
    colors: Option<serde_json::Value>,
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
            resume: ResumeTracker::default(),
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
        let slot = self.obs_cover.clone();
        let src = Source {
            status: Arc::new(move || {
                let status = player.engine().status();
                let track = player.view().current().cloned();
                let duration = status.duration.or(track.as_ref().and_then(|t| t.duration));
                let mut v = crate::ext::obs::status_value(track.as_ref(), status.state, status.position, duration, unix_ms());
                // v2.0: cores da capa (só o overlay do servidor; o arquivo não muda).
                if let Some(c) = slot.lock().unwrap_or_else(|p| p.into_inner()).colors.clone() {
                    if track.is_some() {
                        v["colors"] = c;
                    }
                }
                serde_json::to_string(&v).unwrap_or_default()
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
            slot.colors = None;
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
                let jpg = crate::ext::obs::cover_jpeg(&http, &store, thumb.as_deref()).await.map(Arc::new);
                // v2.0: cores da capa uma vez por faixa (fora do pedido HTTP do OBS).
                let colors = match jpg.clone() {
                    Some(j) => tokio::task::spawn_blocking(move || crate::ext::obs::overlay_colors(&j)).await.ok().flatten(),
                    None => None,
                };
                let mut s = slot.lock().unwrap_or_else(|p| p.into_inner());
                if s.generation == generation {
                    s.jpeg = jpg;
                    s.colors = colors;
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
            OsCmd::ToggleDuck => {
                let on = p.engine().toggle_duck(self.ctx.settings.duck_factor());
                self.notify(UiNotice::Duck(on));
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
        let cur = track.map(|t| (t.video_id.as_str(), status.position, duration));
        for (id, pos, dur) in self.resume.observe(cur, status.state, Instant::now()) {
            self.ctx.store.resume_save(&id, pos, dur);
        }
    }

    fn flush_resume(&mut self) {
        if let Some((id, pos, dur)) = self.resume.flush() {
            self.ctx.store.resume_save(&id, pos, dur);
        }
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
/// 2.0.0: pausada, só grava de novo se a posição andou pelo menos isto (seek).
const RESUME_MOVED: Duration = Duration::from_secs(1);

/// (videoId, posição, duração) a gravar.
type ResumeSave = (String, Duration, Option<Duration>);

/// v1.6/2.0.0: quando gravar a posição de retomada de faixas longas (> 20 min):
/// tocando, a cada [`RESUME_EVERY`]; pausada, uma vez (e de novo só depois de um
/// seek); ao trocar de faixa e ao sair, a última posição se ela não foi gravada.
/// Antes, pausada, a `ytm-os` gravava no SQLite a cada tique (~1 s) a mesma posição
/// — horas de pausa = milhares de transações iguais.
#[derive(Debug, Default)]
struct ResumeTracker {
    /// Faixa longa observada: (id, posição, duração).
    seen: Option<ResumeSave>,
    /// Última gravação: (id, posição, quando).
    saved: Option<(String, Duration, Instant)>,
}

impl ResumeTracker {
    /// Um tique da sincronização. Devolve o que gravar agora (a faixa anterior, ao
    /// trocar, e/ou a atual).
    fn observe(&mut self, cur: Option<(&str, Duration, Option<Duration>)>, state: PlaybackState, now: Instant) -> Vec<ResumeSave> {
        let mut out = Vec::new();
        if self.seen.as_ref().map(|s| s.0.as_str()) != cur.map(|c| c.0) {
            out.extend(self.flush());
        }
        let Some((id, pos, dur)) = cur else { return out };
        let long = dur.is_some_and(|d| d > crate::models::LONG_TRACK);
        if !long || !matches!(state, PlaybackState::Playing | PlaybackState::Paused) {
            return out;
        }
        self.seen = Some((id.to_owned(), pos, dur));
        let last = self.saved.as_ref().filter(|s| s.0 == id);
        let due = match state {
            PlaybackState::Paused => last.is_none_or(|s| s.1.abs_diff(pos) >= RESUME_MOVED),
            _ => last.is_none_or(|s| now.saturating_duration_since(s.2) >= RESUME_EVERY && s.1 != pos),
        };
        if due {
            self.saved = Some((id.to_owned(), pos, now));
            out.push((id.to_owned(), pos, dur));
        }
        out
    }

    /// Troca de faixa ou saída: a última posição vista, se ainda não foi gravada.
    fn flush(&mut self) -> Option<ResumeSave> {
        let seen = self.seen.take()?;
        let saved = self.saved.take();
        (saved.is_none_or(|s| s.0 != seen.0 || s.1 != seen.1)).then_some(seen)
    }
}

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

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR: Duration = Duration::from_secs(3600);

    /// Tiques de 1 s (como a `ytm-os`) com a posição dada por `pos(i)`. Devolve as gravações.
    fn ticks(r: &mut ResumeTracker, t0: Instant, from: u64, n: u64, id: &str, state: PlaybackState, pos: impl Fn(u64) -> Duration) -> Vec<ResumeSave> {
        (from..from + n).flat_map(|i| r.observe(Some((id, pos(i), Some(HOUR))), state, t0 + Duration::from_secs(i))).collect()
    }

    /// 2.0.0 (hipótese 4.4 confirmada): pausada, a posição era gravada no SQLite a
    /// cada tique da `ytm-os` (~1 s) — 1 h de pausa = 3600 transações com o mesmo
    /// valor. Agora: uma ao pausar, outra só depois de um seek; tocando, a cada 15 s;
    /// ao trocar de faixa e ao sair, só se a última posição não foi gravada.
    #[test]
    fn v200_resume_position_is_not_rewritten_while_paused() {
        let t0 = Instant::now();
        let mut r = ResumeTracker::default();
        let at = |s: u64| Duration::from_secs(s);
        // Tocando 60 s: na 1ª observação e a cada 15 s.
        let playing = ticks(&mut r, t0, 0, 61, "longaaaaaaa", PlaybackState::Playing, |i| at(600 + i));
        assert_eq!(playing.iter().map(|s| s.1.as_secs()).collect::<Vec<_>>(), [600, 615, 630, 645, 660], "{playing:?}");
        // Pausada 1 h na mesma posição: uma gravação só (antes: 3600).
        let paused = ticks(&mut r, t0, 61, 3600, "longaaaaaaa", PlaybackState::Paused, |_| at(661));
        assert_eq!(paused.len(), 1, "pausada não regrava: {}", paused.len());
        assert_eq!(paused[0].1, at(661));
        // Seek com a faixa pausada: grava a posição nova uma vez.
        let seek = ticks(&mut r, t0, 3661, 30, "longaaaaaaa", PlaybackState::Paused, |_| at(1200));
        assert_eq!(seek.iter().map(|s| s.1).collect::<Vec<_>>(), [at(1200)]);
        // Saída com a posição já gravada: nada a mais.
        assert!(r.flush().is_none(), "posição já gravada");
        // Troca de faixa no meio do intervalo: a anterior grava onde parou.
        let mut r = ResumeTracker::default();
        ticks(&mut r, t0, 0, 10, "longaaaaaaa", PlaybackState::Playing, |i| at(100 + i));
        let change = r.observe(Some(("outraaaaaaa", at(0), Some(HOUR))), PlaybackState::Playing, t0 + at(10));
        assert_eq!(change.iter().map(|s| (s.0.as_str(), s.1)).collect::<Vec<_>>(), [("longaaaaaaa", at(109)), ("outraaaaaaa", at(0))]);
        // Faixa curta e parada nunca gravam.
        let mut r = ResumeTracker::default();
        assert!(r.observe(Some(("curtaaaaaaa", at(30), Some(at(240)))), PlaybackState::Playing, t0).is_empty());
        assert!(r.observe(Some(("longaaaaaaa", at(30), Some(HOUR))), PlaybackState::Stopped, t0).is_empty());
        assert!(r.observe(None, PlaybackState::Stopped, t0).is_empty());
    }
}
