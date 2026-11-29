//! Tarefa tokio do Modo Nightbot: consulta a fila de pedidos, entrega ao
//! controlador do player (`PlayerCmd::Requests`) e mantém o Nightbot em dia
//! quando a faixa pedida termina ou é pulada.
//!
//! - Polling a cada `nightbot_poll_secs` (5–30 s, padrão 6 s) só com o modo ligado
//!   e conta conectada; falha de rede = backoff exponencial até 60 s; 429 =
//!   `Retry-After`; 401 = renova o token uma vez (senão pede reconexão).
//! - Pedidos (`_currentSong` + `queue`) vão logo depois da faixa atual, na ordem
//!   do Nightbot. Faixa pedida trocada (fim, "Próxima", outra escolhida) ou
//!   player parado = pedido concluído: `queue/skip` se ele é o `_currentSong`,
//!   `DELETE queue/:id` se ainda está na fila (confere o estado antes, para não
//!   pular a música de outro).
//! - Sem pedidos: a fila/rádio do app continua; com "playlist reserva", um item
//!   aleatório da playlist do Nightbot entra como próximo.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::broadcast::{self, error::RecvError};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};

use super::api::{NbError, NightbotApi, QueueState};
use super::token::NightbotAuth;
use crate::audio::controller::{PlayerEvent, Repaint};
use crate::models::{NightbotFallback, RequestSource, Settings, SongRequest, Track};

const MAX_BACKOFF: Duration = Duration::from_secs(60);
/// Ids concluídos lembrados (evita reinserir um pedido que o Nightbot ainda lista).
const DONE_CAP: usize = 500;

pub enum NbCmd {
    Settings(Box<Settings>),
    Connected(Box<NightbotAuth>),
    Disconnect,
    /// Pedido removido da fila do app: sai do Nightbot também.
    Remove(String),
}

/// Estado mostrado na aba A seguir / Configurações.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NbStatus {
    /// Conta conectada (nome de exibição).
    pub user: Option<String>,
    pub mode: bool,
    /// Pedidos tocáveis aguardando (inclui o atual do Nightbot).
    pub pending: usize,
    pub requests_enabled: bool,
    pub error: Option<String>,
}

#[derive(Clone)]
pub struct NightbotHandle {
    tx: UnboundedSender<NbCmd>,
    status: Arc<Mutex<NbStatus>>,
}

pub type RequestSink = Box<dyn Fn(Vec<Track>) + Send + Sync>;
pub type TokenSaver = Box<dyn Fn(&NightbotAuth) + Send + Sync>;

impl NightbotHandle {
    /// `send` entrega os pedidos ao player; `save` grava tokens renovados (DPAPI).
    #[allow(clippy::too_many_arguments)] // dependências injetadas (o teste troca player e disco por fakes)
    pub fn spawn(
        rt: &tokio::runtime::Handle,
        api: NightbotApi,
        events: broadcast::Receiver<PlayerEvent>,
        send: RequestSink,
        save: TokenSaver,
        settings: &Settings,
        auth: Option<NightbotAuth>,
        repaint: Repaint,
    ) -> Self {
        let (tx, rx) = unbounded_channel();
        let status = Arc::new(Mutex::new(NbStatus {
            user: auth.as_ref().map(|a| a.user.clone()),
            mode: settings.nightbot_mode,
            ..Default::default()
        }));
        let task = SyncTask {
            api,
            send,
            save,
            auth,
            broken: false,
            mode: settings.nightbot_mode,
            poll: poll_interval(settings),
            fallback: settings.nightbot_fallback,
            status: status.clone(),
            repaint,
            done: VecDeque::new(),
            playing: None,
            reserve: None,
            reserve_seq: 0,
            backoff: Duration::ZERO,
            next_poll: Instant::now(),
            pending_done: Vec::new(),
            cleared: true,
        };
        rt.spawn(task.run(rx, events));
        Self { tx, status }
    }

    pub fn send(&self, cmd: NbCmd) {
        let _ = self.tx.send(cmd);
    }

    pub fn status(&self) -> NbStatus {
        self.status.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }
}

fn poll_interval(s: &Settings) -> Duration {
    Duration::from_secs(s.nightbot_poll_secs.clamp(5, 30))
}

/// Pedidos tocáveis na ordem do Nightbot, sem os já concluídos. O `_currentSong`
/// sem usuário (AutoDJ da playlist do Nightbot) só entra com a playlist reserva.
pub fn plan(state: &QueueState, fallback: NightbotFallback, done: &dyn Fn(&str) -> bool) -> Vec<Track> {
    let mut out = Vec::new();
    if let Some(c) = &state.current {
        if (c.user.is_some() || fallback == NightbotFallback::Playlist) && !done(&c.id) {
            out.extend(c.to_track(RequestSource::Current));
        }
    }
    for q in &state.queue {
        if !done(&q.id) && !out.iter().any(|t: &Track| t.request.as_ref().is_some_and(|r| r.id == q.id)) {
            out.extend(q.to_track(RequestSource::Queue));
        }
    }
    out
}

struct SyncTask {
    api: NightbotApi,
    send: RequestSink,
    save: TokenSaver,
    auth: Option<NightbotAuth>,
    /// Token recusado e renovação falhou: espera reconectar.
    broken: bool,
    mode: bool,
    poll: Duration,
    fallback: NightbotFallback,
    status: Arc<Mutex<NbStatus>>,
    repaint: Repaint,
    done: VecDeque<String>,
    /// Pedido que o player está tocando.
    playing: Option<SongRequest>,
    /// Próxima da playlist reserva (já entregue ao player).
    reserve: Option<Track>,
    reserve_seq: u64,
    backoff: Duration,
    next_poll: Instant,
    /// Conclusões que falharam por rede (refeitas no próximo ciclo).
    pending_done: Vec<SongRequest>,
    /// O player está sem pedidos pendentes (nada a limpar ao desligar).
    cleared: bool,
}

impl SyncTask {
    async fn run(mut self, mut rx: UnboundedReceiver<NbCmd>, mut events: broadcast::Receiver<PlayerEvent>) {
        loop {
            let polling = self.mode && self.auth.is_some() && !self.broken;
            let wake = tokio::time::sleep_until(self.next_poll.into());
            tokio::select! {
                cmd = rx.recv() => match cmd {
                    Some(c) => self.on_cmd(c).await,
                    None => break,
                },
                ev = events.recv() => match ev {
                    Ok(e) => self.on_event(e).await,
                    Err(RecvError::Lagged(_)) => {}
                    Err(RecvError::Closed) => break,
                },
                _ = wake, if polling => self.poll().await,
            }
        }
    }

    fn set_status(&self, f: impl FnOnce(&mut NbStatus)) {
        let changed = {
            let mut st = self.status.lock().unwrap_or_else(|p| p.into_inner());
            let before = st.clone();
            f(&mut st);
            *st != before
        };
        if changed {
            (self.repaint)();
        }
    }

    fn is_done(&self, id: &str) -> bool {
        self.done.iter().any(|d| d == id)
    }

    fn mark_done(&mut self, id: &str) {
        if !self.is_done(id) {
            self.done.push_back(id.to_owned());
            if self.done.len() > DONE_CAP {
                self.done.pop_front();
            }
        }
    }

    fn clear_player(&mut self) {
        if !self.cleared {
            (self.send)(Vec::new());
            self.cleared = true;
        }
        self.reserve = None;
        self.set_status(|s| s.pending = 0);
    }

    async fn on_cmd(&mut self, cmd: NbCmd) {
        match cmd {
            NbCmd::Settings(s) => {
                let was = self.mode;
                self.mode = s.nightbot_mode;
                self.poll = poll_interval(&s);
                if self.fallback != s.nightbot_fallback {
                    self.fallback = s.nightbot_fallback;
                    self.reserve = None;
                }
                if self.mode && !was {
                    self.next_poll = Instant::now();
                    self.backoff = Duration::ZERO;
                } else if !self.mode && was {
                    // Desligado: os pedidos pendentes saem da fila do app (o atual termina normalmente).
                    self.clear_player();
                }
                let mode = self.mode;
                self.set_status(|st| st.mode = mode);
            }
            NbCmd::Connected(auth) => {
                let user = auth.user.clone();
                self.auth = Some(*auth);
                self.broken = false;
                self.next_poll = Instant::now();
                self.set_status(|st| {
                    st.user = Some(user);
                    st.error = None;
                });
            }
            NbCmd::Disconnect => {
                if let Some(a) = self.auth.take() {
                    self.api.revoke(&a.access_token).await;
                }
                self.clear_player();
                self.set_status(|st| {
                    st.user = None;
                    st.error = None;
                });
            }
            NbCmd::Remove(id) => {
                self.mark_done(&id);
                self.complete(SongRequest { id, user: None, source: RequestSource::Queue }).await;
            }
        }
    }

    async fn on_event(&mut self, ev: PlayerEvent) {
        match ev {
            PlayerEvent::TrackChanged(t) => {
                let new = t.request.clone();
                if let Some(prev) = self.playing.take() {
                    if new.as_ref().is_some_and(|n| n.id == prev.id) {
                        self.playing = Some(prev); // mesma faixa (repetir/Música↔Vídeo)
                        return;
                    }
                    self.complete(prev).await;
                }
                if let Some(n) = &new {
                    if n.source == RequestSource::Playlist {
                        // Reserva consumida ao começar: o próximo ciclo escolhe outra.
                        self.mark_done(&n.id);
                        self.reserve = None;
                        self.next_poll = Instant::now() + Duration::from_millis(500);
                    }
                }
                self.playing = new;
            }
            PlayerEvent::Stopped => {
                if let Some(prev) = self.playing.take() {
                    self.complete(prev).await;
                }
            }
        }
    }

    /// Token válido (renova perto de expirar). `None` = sem conta ou recusado.
    async fn token(&mut self) -> Option<String> {
        if self.broken {
            return None;
        }
        let needs = self.auth.as_ref().map(|a| a.needs_refresh() && !a.refresh_token.is_empty())?;
        if needs {
            self.refresh().await;
        }
        if self.broken {
            return None;
        }
        self.auth.as_ref().map(|a| a.access_token.clone())
    }

    async fn refresh(&mut self) -> bool {
        let Some(auth) = self.auth.as_mut() else { return false };
        let refresh = auth.refresh_token.clone();
        match self.api.refresh(&auth.creds(), &refresh).await {
            Ok(t) => {
                auth.apply(&t);
                (self.save)(auth);
                tracing::info!("token do Nightbot renovado");
                true
            }
            Err(e) => {
                tracing::warn!("renovar token do Nightbot: {e}");
                if matches!(e, NbError::Unauthorized | NbError::Status(400..=499, _)) {
                    self.broken = true;
                    self.set_status(|s| s.error = Some("Sessão do Nightbot expirou — reconecte em Configurações".into()));
                }
                false
            }
        }
    }

    async fn poll(&mut self) {
        let Some(token) = self.token().await else { return };
        for r in std::mem::take(&mut self.pending_done) {
            self.complete(r).await;
        }
        match self.api.queue(&token).await {
            Ok(state) => {
                self.backoff = Duration::ZERO;
                self.next_poll = Instant::now() + self.poll;
                let mut reqs = plan(&state, self.fallback, &|id| self.is_done(id));
                let pending = reqs.len();
                if reqs.is_empty() && self.fallback == NightbotFallback::Playlist {
                    self.pick_reserve(&token).await;
                    reqs.extend(self.reserve.clone());
                }
                self.cleared = reqs.is_empty();
                (self.send)(reqs);
                let enabled = state.requests_enabled;
                self.set_status(|s| {
                    s.pending = pending;
                    s.requests_enabled = enabled;
                    s.error = None;
                });
            }
            Err(NbError::Unauthorized) => {
                if self.refresh().await {
                    self.next_poll = Instant::now();
                } else if !self.broken {
                    self.broken = true;
                    self.set_status(|s| s.error = Some(NbError::Unauthorized.to_string()));
                }
            }
            Err(NbError::RateLimited(d)) => {
                self.next_poll = Instant::now() + d;
                self.set_status(|s| s.error = Some(NbError::RateLimited(d).to_string()));
            }
            Err(e) => {
                self.backoff = (self.backoff * 2).clamp(self.poll, MAX_BACKOFF);
                self.next_poll = Instant::now() + self.backoff;
                tracing::warn!("fila do Nightbot: {e} (nova tentativa em {} s)", self.backoff.as_secs());
                self.set_status(|s| s.error = Some(e.to_string()));
            }
        }
    }

    async fn pick_reserve(&mut self, token: &str) {
        if self.reserve.is_some() {
            return;
        }
        match self.api.playlist_random(token).await {
            Ok(items) => {
                if let Some(mut t) = items.into_iter().find_map(|i| i.to_track(RequestSource::Playlist)) {
                    // Id único por vez que a reserva toca (a mesma música pode voltar depois).
                    self.reserve_seq += 1;
                    if let Some(r) = t.request.as_mut() {
                        r.id = format!("pl.{}.{}", r.id, self.reserve_seq);
                        r.user = None;
                    }
                    self.reserve = Some(t);
                }
            }
            Err(e) => tracing::debug!("playlist reserva do Nightbot: {e}"),
        }
    }

    /// Pedido tocado/pulado: avança o Nightbot sem mexer na música de outra pessoa.
    async fn complete(&mut self, r: SongRequest) {
        self.mark_done(&r.id);
        if r.source == RequestSource::Playlist {
            return;
        }
        let Some(token) = self.token().await else { return };
        let result = match self.api.queue(&token).await {
            Ok(st) if st.current.as_ref().is_some_and(|c| c.id == r.id) => self.api.skip(&token).await,
            Ok(st) if st.queue.iter().any(|q| q.id == r.id) => self.api.delete_item(&token, &r.id).await,
            Ok(_) => Ok(()), // já saiu (pulado no painel do Nightbot / por um moderador)
            Err(e) => Err(e),
        };
        match result {
            Ok(()) => tracing::info!("pedido do Nightbot concluído"),
            Err(NbError::Network(e)) => {
                tracing::warn!("Nightbot sem conexão ao concluir o pedido ({e}); tento de novo");
                if self.pending_done.len() < 20 {
                    self.pending_done.push(r);
                }
            }
            Err(e) => tracing::warn!("concluir pedido no Nightbot: {e}"),
        }
        // A fila mudou: atualiza logo.
        self.next_poll = Instant::now() + Duration::from_secs(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nightbot::api::parse_queue;

    fn fixture() -> QueueState {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/nightbot_queue.json");
        parse_queue(&serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap())
    }

    #[test]
    fn plan_orders_and_filters() {
        let st = fixture();
        let ids = |v: &[Track]| v.iter().map(|t| t.video_id.clone()).collect::<Vec<_>>();
        let p = plan(&st, NightbotFallback::Radio, &|_| false);
        assert_eq!(ids(&p), ["dQw4w9WgXcQ", "fJ9rUzIMcZQ", "kJQP7kiw5Fk"], "atual + fila, sem SoundCloud");
        assert_eq!(p[0].request.as_ref().unwrap().source, RequestSource::Current);
        assert_eq!(p[1].request.as_ref().unwrap().source, RequestSource::Queue);
        let p = plan(&st, NightbotFallback::Radio, &|id| id == "56f2e6a18bc4c0c84fca9dd1");
        assert_eq!(ids(&p), ["fJ9rUzIMcZQ", "kJQP7kiw5Fk"], "concluído não volta");
        // AutoDJ (atual sem usuário) só com a playlist reserva.
        let mut auto = st.clone();
        auto.current.as_mut().unwrap().user = None;
        assert_eq!(plan(&auto, NightbotFallback::Radio, &|_| false).len(), 2);
        assert_eq!(plan(&auto, NightbotFallback::Playlist, &|_| false).len(), 3);
    }
}
