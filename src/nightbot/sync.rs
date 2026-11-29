//! Tarefa tokio do Modo Nightbot: consulta a fila de pedidos, entrega ao
//! controlador do player (`PlayerCmd::Requests`) e mantém o Nightbot em dia
//! quando a faixa pedida termina ou é pulada.
//!
//! - Polling a cada `nightbot_poll_secs` (5–30 s, padrão 6 s) só com o modo ligado
//!   e conta conectada; falha de rede = backoff exponencial até 60 s; 429 =
//!   `Retry-After` (nenhuma chamada à API até lá, nem para concluir pedidos);
//!   401 = renova o token uma vez (senão pede reconexão).
//! - Pedidos (`_currentSong` + `queue`) vão logo depois da faixa atual, na ordem
//!   do Nightbot. Faixa pedida trocada (fim, "Próxima", outra escolhida) ou
//!   player parado = pedido concluído: `queue/skip` se ele é o `_currentSong`,
//!   `DELETE queue/:id` se ainda está na fila (confere o estado antes, para não
//!   pular a música de outro).
//! - **Pool comunitário**: pedido que tocou até o fim sozinho
//!   ([`PlayerEvent::Finished`]) entra na tabela `nightbot_request_pool`; pulado
//!   ("Próxima", tecla de mídia, atalho, bandeja, outra faixa escolhida) nunca
//!   entra. Com a opção ligada e nenhum pedido do chat, o próximo sai do pool
//!   (sorteio sem repetir até percorrer o pool inteiro); um pedido novo do chat
//!   substitui o sorteado pendente e toca logo depois da faixa atual.
//! - Sem pedidos nem pool: a fila/rádio do app continua; com "playlist reserva",
//!   um item aleatório da playlist do Nightbot entra como próximo.
//!
//! Renovação de token: o refresh do Nightbot é de uso único (o antigo deixa de
//! valer). Toda chamada à API sai desta tarefa, que processa um evento por vez
//! (`&mut self`), então duas renovações nunca correm juntas com o mesmo refresh.

use std::collections::{HashSet, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::broadcast::{self, error::RecvError};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};
use zeroize::Zeroizing;

use super::api::{NbError, NightbotApi, QueueState};
use super::token::NightbotAuth;
use crate::audio::controller::{PlayerEvent, Repaint};
use crate::cache::store::Store;
use crate::models::{NightbotFallback, PoolEntry, RequestSource, Settings, SongRequest, Track};

const MAX_BACKOFF: Duration = Duration::from_secs(60);
/// Ids concluídos lembrados (evita reinserir um pedido que o Nightbot ainda lista).
const DONE_CAP: usize = 500;
/// Conclusões guardadas para refazer (rede fora/429).
const PENDING_CAP: usize = 20;

pub enum NbCmd {
    Settings(Box<Settings>),
    Connected(Box<NightbotAuth>),
    Disconnect,
    /// Pedido removido da fila do app: sai do Nightbot também.
    Remove(String),
    /// Esvazia o pool comunitário.
    PoolClear,
    /// Tira uma música (videoId) do pool.
    PoolRemove(String),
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
    /// Músicas no pool comunitário.
    pub pool: usize,
    /// Opção "repetir pedidos concluídos" ligada.
    pub pool_on: bool,
    /// A próxima faixa entregue ao player saiu do pool (fila do chat vazia).
    pub pool_active: bool,
}

#[derive(Clone)]
pub struct NightbotHandle {
    tx: UnboundedSender<NbCmd>,
    status: Arc<Mutex<NbStatus>>,
}

pub type RequestSink = Box<dyn Fn(Vec<Track>) + Send + Sync>;
pub type TokenSaver = Box<dyn Fn(&NightbotAuth) + Send + Sync>;

impl NightbotHandle {
    /// `send` entrega os pedidos ao player; `save` grava tokens renovados (DPAPI);
    /// `pool` = banco do app (tabela `nightbot_request_pool`).
    #[allow(clippy::too_many_arguments)] // dependências injetadas (o teste troca player e disco por fakes)
    pub fn spawn(
        rt: &tokio::runtime::Handle,
        api: NightbotApi,
        events: broadcast::Receiver<PlayerEvent>,
        send: RequestSink,
        save: TokenSaver,
        settings: &Settings,
        auth: Option<NightbotAuth>,
        pool: Arc<Store>,
        repaint: Repaint,
    ) -> Self {
        let (tx, rx) = unbounded_channel();
        let status = Arc::new(Mutex::new(NbStatus {
            user: auth.as_ref().map(|a| a.user.clone()),
            mode: settings.nightbot_mode,
            pool: pool.pool_count(),
            pool_on: settings.nightbot_pool,
            ..Default::default()
        }));
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0x9E37_79B9_7F4A_7C15, |d| d.as_nanos() as u64);
        let task = SyncTask {
            api,
            send,
            save,
            auth,
            broken: false,
            mode: settings.nightbot_mode,
            poll: poll_interval(settings),
            fallback: settings.nightbot_fallback,
            pool_on: settings.nightbot_pool,
            pool,
            drawn: HashSet::new(),
            last_drawn: None,
            rng: seed | 1,
            status: status.clone(),
            repaint,
            done: VecDeque::new(),
            playing: None,
            reserve: None,
            reserve_seq: 0,
            backoff: Duration::ZERO,
            next_poll: Instant::now(),
            rate_until: None,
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

/// Sorteio do pool sem repetição: escolhe entre as músicas ainda não sorteadas
/// nesta volta; acabou a volta, recomeça (sem repetir a última logo em seguida).
/// `r` é um número aleatório qualquer. Devolve o índice em `entries`.
pub fn draw_from_pool(entries: &[PoolEntry], drawn: &mut HashSet<String>, last: Option<&str>, r: u64) -> Option<usize> {
    if entries.is_empty() {
        return None;
    }
    let mut candidates: Vec<usize> = (0..entries.len()).filter(|&i| !drawn.contains(&entries[i].video_id)).collect();
    if candidates.is_empty() {
        drawn.clear();
        candidates = (0..entries.len()).filter(|&i| entries.len() == 1 || Some(entries[i].video_id.as_str()) != last).collect();
    }
    let pick = candidates[(r % candidates.len() as u64) as usize];
    drawn.insert(entries[pick].video_id.clone());
    Some(pick)
}

/// Pedido do chat (não reserva/pool) com quem pediu: elegível para o pool.
fn is_chat_request(r: &SongRequest) -> bool {
    matches!(r.source, RequestSource::Current | RequestSource::Queue) && r.user.as_deref().is_some_and(|u| !u.is_empty())
}

/// Pedido sem contrapartida no Nightbot (nada a pular/remover lá).
fn is_local_reserve(r: &SongRequest) -> bool {
    matches!(r.source, RequestSource::Playlist | RequestSource::Pool)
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
    /// "Repetir pedidos concluídos aleatoriamente quando a fila acabar".
    pool_on: bool,
    pool: Arc<Store>,
    /// videoIds já sorteados nesta volta do pool.
    drawn: HashSet<String>,
    last_drawn: Option<String>,
    rng: u64,
    status: Arc<Mutex<NbStatus>>,
    repaint: Repaint,
    done: VecDeque<String>,
    /// Pedido que o player está tocando.
    playing: Option<SongRequest>,
    /// Próxima da playlist reserva ou do pool (já entregue ao player).
    reserve: Option<Track>,
    reserve_seq: u64,
    backoff: Duration,
    next_poll: Instant,
    /// 429: nenhuma chamada à API antes disto.
    rate_until: Option<Instant>,
    /// Conclusões que falharam por rede/429 (refeitas no próximo ciclo).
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
                    Err(RecvError::Lagged(n)) => tracing::warn!("Nightbot perdeu {n} eventos do player"),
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

    fn rand(&mut self) -> u64 {
        // xorshift64* (sorteio de música, não precisa de qualidade criptográfica)
        self.rng ^= self.rng >> 12;
        self.rng ^= self.rng << 25;
        self.rng ^= self.rng >> 27;
        self.rng.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn reserve_is(&self, source: RequestSource) -> bool {
        self.reserve.as_ref().and_then(|t| t.request.as_ref()).is_some_and(|r| r.source == source)
    }

    fn refresh_pool_count(&self) {
        let n = self.pool.pool_count();
        self.set_status(|s| s.pool = n);
    }

    fn clear_player(&mut self) {
        if !self.cleared {
            (self.send)(Vec::new());
            self.cleared = true;
        }
        self.reserve = None;
        self.set_status(|s| {
            s.pending = 0;
            s.pool_active = false;
        });
    }

    /// Algo mudou na fila do app (pool/reserva): consulta de novo logo.
    fn poll_soon(&mut self) {
        let soon = Instant::now() + Duration::from_millis(300);
        let at = self.rate_until.map_or(soon, |r| r.max(soon));
        self.next_poll = self.next_poll.min(at);
    }

    async fn on_cmd(&mut self, cmd: NbCmd) {
        match cmd {
            NbCmd::Settings(s) => {
                let was = self.mode;
                self.mode = s.nightbot_mode;
                self.poll = poll_interval(&s);
                if self.fallback != s.nightbot_fallback {
                    self.fallback = s.nightbot_fallback;
                    if self.reserve_is(RequestSource::Playlist) {
                        self.reserve = None;
                    }
                    self.poll_soon();
                }
                if self.pool_on != s.nightbot_pool {
                    self.pool_on = s.nightbot_pool;
                    if self.reserve_is(RequestSource::Pool) {
                        self.reserve = None;
                    }
                    self.poll_soon();
                }
                if self.mode && !was {
                    self.next_poll = self.rate_until.unwrap_or_else(Instant::now);
                    self.backoff = Duration::ZERO;
                } else if !self.mode && was {
                    // Desligado: os pedidos pendentes saem da fila do app (o atual termina normalmente).
                    self.clear_player();
                }
                let (mode, pool_on) = (self.mode, self.pool_on);
                self.set_status(|st| {
                    st.mode = mode;
                    st.pool_on = pool_on;
                });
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
                self.pending_done.clear();
                self.clear_player();
                self.set_status(|st| {
                    st.user = None;
                    st.error = None;
                });
            }
            NbCmd::Remove(id) => {
                if self.reserve.as_ref().and_then(|t| t.request.as_ref()).is_some_and(|r| r.id == id) {
                    self.reserve = None;
                }
                let source = if id.starts_with("pool.") {
                    RequestSource::Pool
                } else if id.starts_with("pl.") {
                    RequestSource::Playlist
                } else {
                    RequestSource::Queue
                };
                self.mark_done(&id);
                self.complete(SongRequest { id, user: None, source }).await;
            }
            NbCmd::PoolClear => {
                self.pool.pool_clear();
                self.drawn.clear();
                self.last_drawn = None;
                if self.reserve_is(RequestSource::Pool) {
                    self.reserve = None;
                    self.poll_soon();
                }
                self.refresh_pool_count();
            }
            NbCmd::PoolRemove(video_id) => {
                self.pool.pool_remove(&video_id);
                self.drawn.remove(&video_id);
                if self.reserve.as_ref().is_some_and(|t| t.video_id == video_id && self.reserve_is(RequestSource::Pool)) {
                    self.reserve = None;
                    self.poll_soon();
                }
                self.refresh_pool_count();
            }
        }
    }

    async fn on_event(&mut self, ev: PlayerEvent) {
        match ev {
            PlayerEvent::Finished(t) => {
                // Tocou até o fim sozinho: o pedido do chat entra no pool.
                if let Some(r) = t.request.as_ref().filter(|r| is_chat_request(r)) {
                    self.pool.pool_add(&t, r.user.as_deref());
                    self.refresh_pool_count();
                    tracing::info!("pedido concluído entrou no pool do Nightbot");
                }
            }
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
                    if is_local_reserve(n) {
                        // Reserva/pool consumido ao começar: o próximo ciclo escolhe outra.
                        self.mark_done(&n.id);
                        if self.reserve.as_ref().and_then(|t| t.request.as_ref()).is_some_and(|r| r.id == n.id) {
                            self.reserve = None;
                        }
                        self.poll_soon();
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

    fn rate_limited(&self) -> bool {
        self.rate_until.is_some_and(|t| Instant::now() < t)
    }

    /// Token válido (renova perto de expirar). `None` = sem conta ou recusado.
    /// A cópia é zerada ao sair de escopo.
    async fn token(&mut self) -> Option<Zeroizing<String>> {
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
        self.auth.as_ref().map(|a| Zeroizing::new(a.access_token.clone()))
    }

    async fn refresh(&mut self) -> bool {
        let Some(auth) = self.auth.as_mut() else { return false };
        let refresh = Zeroizing::new(auth.refresh_token.clone());
        match self.api.refresh(&auth.creds(), &refresh).await {
            Ok(t) => {
                auth.apply(&t);
                (self.save)(auth);
                tracing::info!("token do Nightbot renovado");
                true
            }
            Err(e) => {
                tracing::warn!("renovar token do Nightbot: {e}");
                if let NbError::RateLimited(d) = e {
                    self.rate_until = Some(Instant::now() + d);
                    self.next_poll = Instant::now() + d;
                } else if matches!(e, NbError::Unauthorized | NbError::Status(400..=499, _)) {
                    self.broken = true;
                    self.set_status(|s| s.error = Some("Sessão do Nightbot expirou — reconecte em Configurações".into()));
                }
                false
            }
        }
    }

    async fn poll(&mut self) {
        if self.rate_limited() {
            self.next_poll = self.rate_until.unwrap_or_else(Instant::now);
            return;
        }
        if self.token().await.is_none() {
            return;
        }
        for r in std::mem::take(&mut self.pending_done) {
            self.complete(r).await;
        }
        if self.rate_limited() {
            return;
        }
        // De novo: a conclusão acima pode ter renovado o token.
        let Some(token) = self.token().await else { return };
        match self.api.queue(&token).await {
            Ok(state) => {
                self.backoff = Duration::ZERO;
                self.rate_until = None;
                self.next_poll = Instant::now() + self.poll;
                let live = plan(&state, self.fallback, &|id| self.is_done(id));
                let chat = live.iter().any(|t| t.request.as_ref().is_some_and(is_chat_request));
                let mut pending = live.len();
                let mut reqs = live;
                let mut pool_active = false;
                if !chat && self.pool_on && self.pick_pool() {
                    // Sem pedido do chat: o pool fura a playlist reserva/AutoDJ.
                    reqs = self.reserve.clone().into_iter().collect();
                    pending = 0;
                    pool_active = true;
                } else if reqs.is_empty() && self.fallback == NightbotFallback::Playlist {
                    self.pick_reserve(&token).await;
                    reqs.extend(self.reserve.clone().filter(|t| t.request.as_ref().is_some_and(|r| r.source == RequestSource::Playlist)));
                }
                self.cleared = reqs.is_empty();
                (self.send)(reqs);
                let enabled = state.requests_enabled;
                self.set_status(|s| {
                    s.pending = pending;
                    s.requests_enabled = enabled;
                    s.pool_active = pool_active;
                    s.error = None;
                });
            }
            Err(NbError::Unauthorized) => {
                if self.refresh().await {
                    self.next_poll = Instant::now();
                } else if !self.broken && !self.rate_limited() {
                    self.broken = true;
                    self.set_status(|s| s.error = Some(NbError::Unauthorized.to_string()));
                }
            }
            Err(NbError::RateLimited(d)) => {
                self.rate_until = Some(Instant::now() + d);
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

    /// Garante um sorteado do pool em `reserve`. `false` = pool vazio.
    fn pick_pool(&mut self) -> bool {
        if self.reserve_is(RequestSource::Pool) {
            return true;
        }
        let entries = self.pool.pool_list();
        let r = self.rand();
        let Some(i) = draw_from_pool(&entries, &mut self.drawn, self.last_drawn.as_deref(), r) else {
            return false;
        };
        self.reserve_seq += 1;
        self.last_drawn = Some(entries[i].video_id.clone());
        self.reserve = Some(entries[i].to_track(self.reserve_seq));
        true
    }

    async fn pick_reserve(&mut self, token: &str) {
        if self.reserve_is(RequestSource::Playlist) {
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
            Err(NbError::RateLimited(d)) => self.rate_until = Some(Instant::now() + d),
            Err(e) => tracing::debug!("playlist reserva do Nightbot: {e}"),
        }
    }

    /// Pedido tocado/pulado: avança o Nightbot sem mexer na música de outra pessoa.
    async fn complete(&mut self, r: SongRequest) {
        self.mark_done(&r.id);
        if is_local_reserve(&r) {
            return;
        }
        if self.rate_limited() {
            self.defer(r);
            return;
        }
        let Some(token) = self.token().await else { return };
        let mut result = finish_on_nightbot(&self.api, &token, &r.id).await;
        if matches!(result, Err(NbError::Unauthorized)) && self.refresh().await {
            // Token recusado no meio do caminho: renova uma vez e refaz.
            if let Some(token) = self.token().await {
                result = finish_on_nightbot(&self.api, &token, &r.id).await;
            }
        }
        match result {
            Ok(()) => tracing::info!("pedido do Nightbot concluído"),
            Err(NbError::Network(e)) => {
                tracing::warn!("Nightbot sem conexão ao concluir o pedido ({e}); tento de novo");
                self.defer(r);
            }
            Err(NbError::RateLimited(d)) => {
                tracing::warn!("Nightbot pediu para esperar {} s; concluo o pedido depois", d.as_secs());
                self.rate_until = Some(Instant::now() + d);
                self.defer(r);
            }
            Err(e @ NbError::Status(500..=599, _)) => {
                tracing::warn!("concluir pedido no Nightbot: {e}; tento de novo");
                self.defer(r);
            }
            Err(e) => tracing::warn!("concluir pedido no Nightbot: {e}"),
        }
        // A fila mudou: atualiza logo (respeitando um 429).
        let soon = Instant::now() + Duration::from_secs(1);
        self.next_poll = self.rate_until.map_or(soon, |t| t.max(soon));
    }

    fn defer(&mut self, r: SongRequest) {
        if self.pending_done.len() < PENDING_CAP && !self.pending_done.iter().any(|p| p.id == r.id) {
            self.pending_done.push(r);
        }
    }
}

/// `skip` se o pedido é o `_currentSong`, `DELETE` se ainda está na fila, nada se já saiu.
async fn finish_on_nightbot(api: &NightbotApi, token: &str, id: &str) -> Result<(), NbError> {
    match api.queue(token).await? {
        st if st.current.as_ref().is_some_and(|c| c.id == id) => api.skip(token).await,
        st if st.queue.iter().any(|q| q.id == id) => api.delete_item(token, id).await,
        _ => Ok(()), // já saiu (pulado no painel do Nightbot / por um moderador)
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

    fn entries(ids: &[&str]) -> Vec<PoolEntry> {
        ids.iter().map(|id| PoolEntry { video_id: (*id).into(), ..Default::default() }).collect()
    }

    /// Cada volta percorre o pool inteiro sem repetir, e a última de uma volta
    /// nunca abre a seguinte.
    #[test]
    fn pool_draw_covers_everything_before_repeating() {
        let pool = entries(&["a", "b", "c", "d", "e"]);
        let mut drawn = HashSet::new();
        let mut last: Option<String> = None;
        let mut rng = 0x1234_5678_9abc_def1_u64;
        for round in 0..200 {
            let mut seen = HashSet::new();
            for k in 0..pool.len() {
                rng ^= rng << 13;
                rng ^= rng >> 7;
                rng ^= rng << 17;
                let i = draw_from_pool(&pool, &mut drawn, last.as_deref(), rng).unwrap();
                let id = pool[i].video_id.clone();
                if k == 0 && round > 0 {
                    assert_ne!(Some(&id), last.as_ref(), "repetiu a última na virada da volta");
                }
                assert!(seen.insert(id.clone()), "repetiu {id} dentro da volta {round}");
                last = Some(id);
            }
            assert_eq!(seen.len(), pool.len());
        }
        // Pool de 1 música repete; pool vazio não sorteia.
        let one = entries(&["z"]);
        let mut d = HashSet::new();
        assert_eq!(draw_from_pool(&one, &mut d, Some("z"), 7), Some(0));
        assert_eq!(draw_from_pool(&one, &mut d, Some("z"), 8), Some(0));
        assert_eq!(draw_from_pool(&[], &mut d, None, 1), None);
        // Música nova no meio da volta entra nela; removida some do sorteio.
        let mut d: HashSet<String> = ["a", "b"].iter().map(|s| s.to_string()).collect();
        let grown = entries(&["a", "b", "novo"]);
        assert_eq!(grown[draw_from_pool(&grown, &mut d, Some("b"), 0).unwrap()].video_id, "novo");
    }

    #[test]
    fn pool_label_and_eligibility() {
        let t = PoolEntry { video_id: "dQw4w9WgXcQ".into(), title: "T".into(), requested_by: Some("Fulano".into()), ..Default::default() }.to_track(3);
        let r = t.request.as_ref().unwrap();
        assert_eq!(r.id, "pool.dQw4w9WgXcQ.3");
        assert_eq!(r.label().as_deref(), Some("Pool Nightbot  •  Pedido antes por @Fulano"));
        assert!(!is_chat_request(r) && is_local_reserve(r), "pool não volta ao pool nem chama a API");
        let chat = SongRequest { id: "x".into(), user: Some("A".into()), source: RequestSource::Queue };
        assert!(is_chat_request(&chat));
        assert!(!is_chat_request(&SongRequest { user: None, ..chat.clone() }), "AutoDJ não entra no pool");
        assert!(!is_chat_request(&SongRequest { source: RequestSource::Playlist, ..chat }));
    }
}
