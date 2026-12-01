//! Controlador de fila/reprodução. Roda como tarefa tokio (independente da UI),
//! então a fila avança, o rádio se estende e a próxima faixa é pré-carregada
//! mesmo com a janela minimizada e sem nenhum repaint.
//!
//! Comportamento igual ao site:
//! - Faixa avulsa inicia o rádio dela (`RDAMVM<id>`); a fila cresce sozinha pela
//!   continuação do rádio e, ao fim de álbuns/playlists, pelo automix.
//! - Chips de refinamento trocam as próximas faixas; aleatório/repetir.
//! - Alternância Música ↔ Vídeo mantendo a posição (`segmentMap`).
//! - Ordem de origem: arquivo offline → URL em cache → yt-dlp.
//! - Normalização por faixa (`loudness`) e telemetria `stats/playback|watchtime`.
//!
//! Ponto de extensão: [`PlayerHandle::subscribe`] entrega [`PlayerEvent`]s
//! (faixa atual, parada) para módulos como scrobbling ou Discord RPC.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use tokio::sync::broadcast;
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};

use super::engine::{normalization_gain, AudioEngine, AudioEvent, MediaSource};
use super::queue::{Queue, Repeat};
use super::PlaybackState;
use super::resolver::Resolver;
use crate::api::innertube::client::new_cpn;
use crate::api::innertube::InnerTube;
use crate::models::{Counterpart, MediaItem, PlayTarget, PlayerMeta, QueueChip, SavedPlayer, Settings, Track, WatchQueue};
use crate::offline::Offline;
use crate::util::redact;

pub type Repaint = Arc<dyn Fn() + Send + Sync>;

/// Quando faltam estas faixas, busca mais (continuação do rádio / automix).
const EXTEND_WHEN_REMAINING: usize = 3;
/// O `player` (normalização/telemetria) não pode atrasar o início da faixa.
const META_TIMEOUT: Duration = Duration::from_millis(1500);
/// Pré-carga (resolução + download no decodificador) da próxima faixa quando
/// faltam ~20 s: o yt-dlp leva ~2,5 s e a troca gapless fica instantânea.
pub const PRELOAD_LEAD: Duration = Duration::from_secs(20);
/// Depois de 5 s estáveis na faixa, só a URL da próxima é resolvida (cache
/// SQLite): "Próxima" manual não espera o yt-dlp, e nada é baixado à toa.
const WARM_AFTER: Duration = Duration::from_secs(5);
/// Pré-resolução especulativa (álbum/playlist aberto): espera a tela assentar
/// (navegar depressa não abre um yt-dlp por página) e resolve no máximo 2 faixas,
/// uma por vez.
const PREWARM_DELAY: Duration = Duration::from_millis(600);
const PREWARM_MAX: usize = 2;
/// Metadados do `player` trazidos pela pré-resolução valem para um play nesse prazo
/// (as URLs de telemetria são da sessão de reprodução; usados uma vez só).
const PREFETCH_TTL: Duration = Duration::from_secs(600);
const PREFETCH_CAP: usize = 8;

/// Timer de desligamento: pausa num horário ou ao fim da faixa atual.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SleepTimer {
    At(Instant),
    EndOfTrack,
}

/// A fila pode buscar mais faixas sozinha (rádio, automix, semente de pedido)?
/// Só com a reprodução automática ligada, perto do fim, sem busca em andamento e
/// sem "repetir a fila".
fn extend_allowed(autoplay: bool, remaining: usize, busy: bool, repeat: Repeat) -> bool {
    autoplay && !busy && remaining <= EXTEND_WHEN_REMAINING && repeat != Repeat::All
}

/// Comandos de fila enviados pela UI.
pub enum PlayerCmd {
    /// Card/linha clicada (música -> rádio; álbum/playlist/mix -> fila do `next`).
    PlayItem(Box<MediaItem>),
    /// Botões Reproduzir/Aleatório/Rádio de cabeçalhos e "Iniciar rádio".
    PlayTarget(PlayTarget),
    /// Lista já carregada (álbum, playlist, curtidas, histórico, downloads).
    /// `playlist_id`: origem, usada para buscar o automix ao fim da lista.
    PlayTracks { tracks: Vec<Track>, start: usize, shuffle: bool, playlist_id: Option<String> },
    PlayIndex(usize),
    PlayNext(Box<Track>),
    Enqueue(Box<Track>),
    Remove(usize),
    Move { from: usize, to: usize },
    Next,
    Prev,
    ToggleShuffle,
    CycleRepeat,
    /// Chip de refinamento da fila ("Descobrir", "Em alta"...).
    QueueChip(usize),
    /// Alterna Música ↔ Vídeo mantendo a posição.
    SwitchCounterpart,
    /// Versão vinculada descoberta depois (aba da faixa atual no `next`).
    SetCounterpart { video_id: String, counterpart: Box<Counterpart> },
    Settings(Box<Settings>),
    /// Play/pause; parado = retoma a faixa atual (na posição restaurada, se houver).
    TogglePause,
    Play,
    Pause,
    Stop,
    /// Avança/volta (ms; negativo = voltar).
    SeekBy(i64),
    SeekTo(Duration),
    /// Fila salva ao fechar: restaurada pausada (nada toca nem baixa até o play).
    Restore(Box<SavedPlayer>),
    Sleep(Option<SleepTimer>),
    /// Pedidos do Nightbot (ordem do chat): logo depois da faixa atual. Lista
    /// vazia tira os pendentes. Player ocioso (fila vazia/terminada) começa a tocar.
    Requests(Vec<Track>),
    /// Pedido/sorteado do pool tocado **agora** ("Tocar pool agora" da tela Song
    /// Request): entra logo depois da atual (como em `Requests`, tirando os outros
    /// pendentes, que o próximo ciclo do Nightbot repõe) e começa já. Troca manual:
    /// a faixa interrompida não gera `Finished`.
    PlayRequest(Box<Track>),
    /// Pré-resolução especulativa (só a URL, sem baixar) das primeiras faixas de
    /// um álbum/playlist aberto: o clique em "Reproduzir" não espera o yt-dlp.
    Prewarm(Vec<String>),
    /// Cursor parado ~300 ms sobre uma música (intenção de clique): resolve já,
    /// sem a espera do `Prewarm`. Uma especulação por vez (a nova cancela a anterior).
    HoverPrewarm(String),
}

/// Eventos públicos do player (ponto de extensão).
#[derive(Debug, Clone)]
pub enum PlayerEvent {
    /// Faixa começou (inclusive repetir e Música ↔ Vídeo).
    TrackChanged(Box<Track>),
    /// A faixa tocou até o fim sozinha (transição gapless, fim natural, timer
    /// "fim da faixa"). Nunca sai para "Próxima"/outra faixa escolhida/erro/Stop.
    /// Sempre chega antes do `TrackChanged`/`Stopped` seguinte.
    Finished(Box<Track>),
    Stopped,
}

#[derive(Clone, Default)]
pub struct PlayerView {
    pub queue: Queue,
    /// Resolvendo URL ou carregando a fila.
    pub loading: bool,
    /// Buscando mais faixas (rádio infinito / automix / chip).
    pub loading_more: bool,
    pub chips: Vec<QueueChip>,
    /// A faixa atual veio do disco (modo offline).
    pub local: bool,
    /// Playlist/rádio da fila (contexto do `next` da faixa atual).
    pub playlist_id: Option<String>,
    /// (sequência, mensagem) — a UI mostra um aviso quando a sequência muda.
    pub error: Option<(u64, String)>,
    /// Posição restaurada da sessão anterior (aplicada no próximo play).
    pub resume_at: Option<Duration>,
    pub sleep: Option<SleepTimer>,
    /// Índice da próxima faixa já pré-carregada (diagnóstico/testes).
    pub preload_idx: Option<usize>,
    /// Espelho do controle de volume da UI (0..1), gravado com a fila.
    pub volume: f32,
    pub muted: bool,
}

impl PlayerView {
    pub fn current(&self) -> Option<&Track> {
        self.queue.current()
    }
    #[cfg(test)]
    pub fn index(&self) -> Option<usize> {
        self.queue.index
    }
}

/// Faixa pronta para o motor.
struct Prepared {
    source: MediaSource,
    duration: Option<Duration>,
    gain: f32,
    meta: Option<PlayerMeta>,
    local: bool,
}

enum Msg {
    Cmd(PlayerCmd),
    Resolved { id: u64, idx: usize, preload: bool, video_id: String, result: anyhow::Result<Prepared> },
    Meta { id: u64, meta: PlayerMeta },
    QueueLoaded { epoch: u64, anchor: Option<String>, result: anyhow::Result<WatchQueue> },
    MoreLoaded { epoch: u64, kind: MoreKind, result: anyhow::Result<WatchQueue> },
    /// Metadados do `player` buscados junto com a pré-resolução.
    Prefetched { video_id: String, meta: PlayerMeta },
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum MoreKind {
    /// Continuação do rádio: acrescenta.
    Continuation,
    /// Automix ao fim da lista: acrescenta.
    Automix,
    /// Só descobre o automix da playlist de origem.
    AutomixProbe,
    /// Chip de refinamento: troca as próximas.
    Chip(usize),
}

#[derive(Clone)]
pub struct PlayerHandle {
    tx: UnboundedSender<Msg>,
    view: Arc<Mutex<PlayerView>>,
    engine: Arc<AudioEngine>,
    events: broadcast::Sender<PlayerEvent>,
}

impl PlayerHandle {
    pub fn spawn(
        rt: &tokio::runtime::Handle,
        api: Arc<InnerTube>,
        resolver: Arc<Resolver>,
        offline: Arc<Offline>,
        settings: Settings,
        repaint: Repaint,
    ) -> Self {
        let (ev_tx, ev_rx) = unbounded_channel();
        let engine = Arc::new(AudioEngine::new(
            rt.clone(),
            api.http().clone(),
            ev_tx,
            crate::cache::paths::audio_tmp_dir(),
        ));
        engine.set_device(&settings.audio_device);
        engine.set_eq(settings.eq);
        engine.set_reconnect(settings.reconnect_secs);
        let (tx, rx) = unbounded_channel();
        let view = Arc::new(Mutex::new(PlayerView::default()));
        let (events, _) = broadcast::channel(32);
        let ctl = Ctl {
            events: events.clone(),
            api,
            resolver,
            offline,
            settings,
            engine: engine.clone(),
            view: view.clone(),
            repaint,
            tx: tx.clone(),
            next_id: 1,
            current: None,
            loading: None,
            preload: None,
            queue_epoch: 0,
            more_epoch: 0,
            fail_streak: 0,
            error_seq: 0,
            continuation: None,
            automix: None,
            automix_from: None,
            metas: HashMap::new(),
            pending_seek: None,
            telemetry: None,
            telemetry_wanted: None,
            sleep: None,
            warmed: None,
            resolve_task: None,
            recovered: None,
            aac_fallback: None,
            ended: false,
            radio_seeded: None,
            prewarm_task: None,
            prefetched: HashMap::new(),
        };
        rt.spawn(ctl.run(rx, ev_rx));
        Self { tx, view, engine, events }
    }

    /// Assina os eventos do player (letras, scrobbling, Discord RPC...).
    pub fn subscribe(&self) -> broadcast::Receiver<PlayerEvent> {
        self.events.subscribe()
    }

    pub fn send(&self, cmd: PlayerCmd) {
        let _ = self.tx.send(Msg::Cmd(cmd));
    }

    pub fn view(&self) -> MutexGuard<'_, PlayerView> {
        self.view.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn engine(&self) -> &AudioEngine {
        &self.engine
    }

    /// Fila, posição e modos atuais para gravar ao fechar.
    pub fn snapshot(&self) -> SavedPlayer {
        let st = self.engine.status();
        let v = self.view();
        let position = match st.state {
            PlaybackState::Stopped => v.resume_at.unwrap_or_default(),
            _ => st.position,
        };
        SavedPlayer {
            tracks: v.queue.items.clone(),
            index: v.queue.index,
            position_secs: position.as_secs_f64(),
            volume: v.volume,
            muted: v.muted,
            unshuffled: v.queue.unshuffled().map(<[Track]>::to_vec),
            repeat: v.queue.repeat.to_u8(),
            playlist_id: v.playlist_id.clone(),
        }
    }
}

#[derive(Clone, Copy)]
struct Slot {
    id: u64,
    idx: usize,
}

struct PreloadSlot {
    id: u64,
    idx: usize,
    ready: bool,
}

/// Reprodução em andamento para `stats/playback` e `stats/watchtime`.
struct Telemetry {
    cpn: String,
    meta: PlayerMeta,
}

struct Ctl {
    events: broadcast::Sender<PlayerEvent>,
    api: Arc<InnerTube>,
    resolver: Arc<Resolver>,
    offline: Arc<Offline>,
    settings: Settings,
    engine: Arc<AudioEngine>,
    view: Arc<Mutex<PlayerView>>,
    repaint: Repaint,
    tx: UnboundedSender<Msg>,
    next_id: u64,
    current: Option<Slot>,
    loading: Option<Slot>,
    preload: Option<PreloadSlot>,
    /// Muda a cada fila nova: respostas antigas são descartadas.
    queue_epoch: u64,
    /// Muda a cada pedido de "mais faixas" (chip/continuação/automix).
    more_epoch: u64,
    fail_streak: u32,
    error_seq: u64,
    continuation: Option<String>,
    automix: Option<PlayTarget>,
    automix_from: Option<String>,
    /// Metadados do `player` por slot (atual e pré-carregado).
    metas: HashMap<u64, PlayerMeta>,
    /// Posição a aplicar quando o slot começar (troca Música ↔ Vídeo).
    pending_seek: Option<(u64, Duration)>,
    telemetry: Option<Telemetry>,
    /// Slot que começou a tocar antes dos metadados chegarem.
    telemetry_wanted: Option<u64>,
    sleep: Option<SleepTimer>,
    /// videoId cuja URL já foi aquecida como próxima faixa.
    warmed: Option<String>,
    /// Resolução da faixa escolhida em andamento: cliques rápidos em "Próxima"
    /// abortam a anterior (o yt-dlp morre junto, `kill_on_drop`).
    resolve_task: Option<tokio::task::AbortHandle>,
    /// Última recuperação automática (URL expirada no meio da faixa): uma por faixa a cada minuto.
    recovered: Option<(String, std::time::Instant)>,
    /// videoId tocado pelo plano B (AAC-LC, itag 140) porque o stream da qualidade
    /// escolhida não abriu (sondagem do symphonia, download sem áudio, formato ausente).
    aac_fallback: Option<String>,
    /// A fila terminou (última faixa acabou sem próxima): um pedido novo começa a tocar.
    ended: bool,
    /// videoId do pedido usado para semear o rádio ao fim de uma fila só de pedidos.
    radio_seeded: Option<String>,
    /// Pré-resolução especulativa em andamento (a mais nova cancela a anterior).
    prewarm_task: Option<tokio::task::AbortHandle>,
    /// `player` (normalização/telemetria) já buscado pela pré-resolução, por videoId.
    prefetched: HashMap<String, (PlayerMeta, Instant)>,
}

impl Ctl {
    async fn run(mut self, mut rx: UnboundedReceiver<Msg>, mut ev_rx: UnboundedReceiver<AudioEvent>) {
        // 1 tique/s: pré-carga perto do fim e timer de desligamento (sem repaint).
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                Some(msg) = rx.recv() => self.on_msg(msg),
                Some(ev) = ev_rx.recv() => self.on_audio(ev),
                _ = tick.tick() => {
                    let changed = self.on_tick();
                    self.publish_preload();
                    if !changed {
                        continue;
                    }
                }
                else => break,
            }
            self.publish_preload();
            (self.repaint)();
        }
    }

    fn publish_preload(&self) {
        let idx = self.preload.as_ref().map(|p| p.idx);
        self.view().preload_idx = idx;
    }

    /// Retorna `true` se algo visível mudou.
    fn on_tick(&mut self) -> bool {
        if let Some(SleepTimer::At(at)) = self.sleep {
            if Instant::now() >= at {
                tracing::info!("timer de desligamento: pausando");
                self.engine.pause();
                self.set_sleep(None);
                return true;
            }
        }
        if self.current.is_some() && self.engine.status().state == PlaybackState::Playing {
            if self.preload.is_none() {
                self.preload_next();
            }
            self.warm_next();
        }
        false
    }

    fn set_sleep(&mut self, t: Option<SleepTimer>) {
        self.sleep = t;
        self.view().sleep = t;
        if t == Some(SleepTimer::EndOfTrack) {
            // Sem transição gapless: a faixa termina e o player para.
            self.reset_preload();
        } else {
            self.preload_next();
        }
    }

    /// Resolve só a URL da próxima faixa (sem baixar), após alguns segundos estáveis.
    fn warm_next(&mut self) {
        let Some(cur) = self.current else { return };
        let st = self.engine.status();
        if st.track != cur.id || st.position < WARM_AFTER || self.preload.is_some() {
            return;
        }
        let next = {
            let v = self.view();
            v.queue.auto_next().filter(|&n| n != cur.idx).and_then(|n| v.queue.items.get(n).cloned())
        };
        let Some(track) = next else { return };
        if self.warmed.as_deref() == Some(track.video_id.as_str()) {
            return;
        }
        self.warmed = Some(track.video_id.clone());
        if self.offline.is_downloaded(&track.video_id) {
            return;
        }
        let resolver = self.resolver.clone();
        let session = self.api.session();
        let quality = self.settings.quality;
        tokio::spawn(async move {
            match resolver.resolve(&track.video_id, quality, session.as_deref()).await {
                Ok(_) => tracing::debug!("URL da próxima aquecida"),
                Err(e) => tracing::debug!("aquecimento da próxima: {}", redact::error(&e)),
            }
        });
    }

    fn toggle_pause(&mut self) {
        match self.engine.status().state {
            PlaybackState::Stopped => self.resume_stopped(),
            PlaybackState::Paused => self.engine.resume(),
            _ => self.engine.pause(),
        }
    }

    /// Play com o motor parado: retoma a faixa atual (na posição restaurada).
    fn resume_stopped(&mut self) {
        if self.loading.is_some() {
            return;
        }
        let (idx, resume) = {
            let mut v = self.view();
            (v.queue.index, v.resume_at.take())
        };
        let Some(i) = idx else { return };
        self.play_index(i);
        if let (Some(pos), Some(l)) = (resume, self.loading) {
            self.pending_seek = Some((l.id, pos));
        }
    }

    fn restore(&mut self, saved: SavedPlayer) {
        self.new_queue();
        self.engine.stop();
        self.loading = None;
        self.ended = false;
        let n = saved.tracks.len();
        let index = saved.index.filter(|&i| i < n);
        {
            let mut v = self.view();
            v.queue.restore(saved.tracks, index, saved.unshuffled, Repeat::from_u8(saved.repeat));
            v.playlist_id = saved.playlist_id.clone();
            v.resume_at = (index.is_some() && saved.position_secs >= 1.0)
                .then(|| Duration::from_secs_f64(saved.position_secs.min(24.0 * 3600.0)));
            v.loading = false;
        }
        // Sem token de continuação salvo: a fila cresce pelo automix da origem.
        self.automix_from = saved.playlist_id.filter(|p| !p.is_empty());
    }

    fn view(&self) -> MutexGuard<'_, PlayerView> {
        self.view.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn new_id(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    fn on_msg(&mut self, msg: Msg) {
        match msg {
            Msg::Cmd(cmd) => self.on_cmd(cmd),
            Msg::Resolved { id, idx, preload, video_id, result } => self.on_resolved(id, idx, preload, video_id, result),
            Msg::Meta { id, meta } => {
                self.metas.insert(id, meta);
                if self.telemetry_wanted == Some(id) {
                    self.start_telemetry(id);
                }
            }
            Msg::QueueLoaded { epoch, anchor, result } => self.on_queue(epoch, anchor, result),
            Msg::MoreLoaded { epoch, kind, result } => self.on_more(epoch, kind, result),
            Msg::Prefetched { video_id, meta } => {
                self.prefetched.retain(|_, (_, at)| at.elapsed() < PREFETCH_TTL);
                if self.prefetched.len() >= PREFETCH_CAP {
                    if let Some(oldest) = self.prefetched.iter().min_by_key(|(_, (_, at))| *at).map(|(k, _)| k.clone()) {
                        self.prefetched.remove(&oldest);
                    }
                }
                self.prefetched.insert(video_id, (meta, Instant::now()));
            }
        }
    }

    fn on_cmd(&mut self, cmd: PlayerCmd) {
        match cmd {
            PlayerCmd::PlayItem(item) => self.play_item(*item),
            PlayerCmd::PlayIndex(i) => self.play_index(i),
            PlayerCmd::PlayTarget(t) => self.play_target(t),
            PlayerCmd::PlayTracks { tracks, start, shuffle, playlist_id } => {
                self.play_tracks(tracks, start, shuffle, playlist_id)
            }
            PlayerCmd::PlayNext(t) => self.insert_track(*t, true),
            PlayerCmd::Enqueue(t) => self.insert_track(*t, false),
            PlayerCmd::Remove(i) => {
                if self.view().queue.remove(i) {
                    self.after_reorder();
                }
            }
            PlayerCmd::Move { from, to } => {
                if self.view().queue.move_item(from, to) {
                    self.after_reorder();
                }
            }
            PlayerCmd::Next => {
                let next = self.view().queue.manual_next();
                if let Some(i) = next {
                    self.play_index(i);
                }
            }
            PlayerCmd::Prev => {
                let pos = self.engine.status().position;
                let prev = self.view().queue.manual_prev();
                match prev {
                    Some(i) if pos < Duration::from_secs(3) => self.play_index(i),
                    _ => self.engine.seek(Duration::ZERO),
                }
            }
            PlayerCmd::ToggleShuffle => {
                {
                    let mut v = self.view();
                    let on = !v.queue.shuffled();
                    v.queue.set_shuffle(on);
                }
                self.after_reorder();
            }
            PlayerCmd::CycleRepeat => {
                {
                    let mut v = self.view();
                    v.queue.repeat = v.queue.repeat.cycle();
                }
                // A pré-carga depende do modo (repetir faixa pré-carrega a mesma).
                self.reset_preload();
                self.preload_next();
            }
            PlayerCmd::QueueChip(i) => self.apply_chip(i),
            PlayerCmd::SwitchCounterpart => self.switch_counterpart(),
            PlayerCmd::SetCounterpart { video_id, counterpart } => {
                let mut v = self.view();
                if let Some(t) = v.queue.items.iter_mut().find(|t| t.video_id == video_id && t.counterpart.is_none()) {
                    t.counterpart = Some(counterpart);
                }
            }
            PlayerCmd::Settings(s) => {
                let s = *s;
                self.engine.set_device(&s.audio_device);
                self.engine.set_eq(s.eq);
                self.engine.set_reconnect(s.reconnect_secs);
                let autoplay_on = s.autoplay && !self.settings.autoplay;
                if s.crossfade_secs != self.settings.crossfade_secs {
                    // A pré-carga já pedida leva o crossfade antigo: refaz.
                    self.settings = s;
                    self.reset_preload();
                    self.preload_next();
                } else {
                    self.settings = s;
                }
                if autoplay_on {
                    self.maybe_extend();
                }
            }
            PlayerCmd::Prewarm(ids) => self.prewarm(ids, PREWARM_DELAY),
            PlayerCmd::HoverPrewarm(id) => self.prewarm(vec![id], Duration::ZERO),
            PlayerCmd::TogglePause => self.toggle_pause(),
            PlayerCmd::Play => match self.engine.status().state {
                PlaybackState::Stopped => self.resume_stopped(),
                PlaybackState::Paused => self.engine.resume(),
                _ => {}
            },
            PlayerCmd::Pause => self.engine.pause(),
            PlayerCmd::Stop => {
                self.end_telemetry(self.engine.status().position.as_secs_f64(), false);
                self.reset_preload();
                self.engine.stop();
                self.current = None;
                self.view().resume_at = None;
                let _ = self.events.send(PlayerEvent::Stopped);
            }
            PlayerCmd::SeekBy(ms) => {
                let st = self.engine.status();
                let pos = st.position.as_millis() as i64 + ms;
                let max = st.duration.map_or(i64::MAX, |d| d.as_millis() as i64 - 500).max(0);
                self.engine.seek(Duration::from_millis(pos.clamp(0, max) as u64));
            }
            PlayerCmd::SeekTo(pos) => self.engine.seek(pos),
            PlayerCmd::Restore(saved) => self.restore(*saved),
            PlayerCmd::Sleep(t) => self.set_sleep(t),
            PlayerCmd::Requests(reqs) => self.set_requests(reqs),
            PlayerCmd::PlayRequest(t) => self.play_request(*t),
        }
    }

    /// Resolve em segundo plano as URLs de `ids` (as que não estão em cache nem no
    /// disco), uma por vez, depois de [`PREWARM_DELAY`]. Um pedido novo cancela o
    /// anterior; o clique numa faixa em resolução espera o mesmo yt-dlp (`Resolver::dedup`).
    fn prewarm(&mut self, ids: Vec<String>, delay: Duration) {
        if let Some(t) = self.prewarm_task.take() {
            t.abort();
        }
        let quality = self.settings.quality;
        let ids: Vec<String> = ids
            .into_iter()
            .filter(|v| crate::util::validate::is_video_id(v))
            .filter(|v| !self.offline.is_downloaded(v) && !self.resolver.is_cached(v, quality))
            .take(PREWARM_MAX)
            .collect();
        if ids.is_empty() {
            return;
        }
        let resolver = self.resolver.clone();
        let session = self.api.session();
        let api = self.api.clone();
        let tx = self.tx.clone();
        let want_meta = self.settings.normalize || (self.settings.report_history && self.api.logged_in());
        let task = tokio::spawn(async move {
            tokio::time::sleep(delay).await;
            for id in ids {
                let t0 = Instant::now();
                // URL (yt-dlp) e `player` em paralelo: o clique depois não espera nenhum dos dois.
                let meta = async {
                    if want_meta {
                        tokio::time::timeout(META_TIMEOUT * 2, api.player_meta(&id)).await.ok().and_then(Result::ok)
                    } else {
                        None
                    }
                };
                let (resolved, meta) = tokio::join!(resolver.resolve(&id, quality, session.as_deref()), meta);
                match resolved {
                    Ok(_) => tracing::debug!("pré-resolução especulativa em {:.1} s", t0.elapsed().as_secs_f32()),
                    Err(e) => tracing::debug!("pré-resolução especulativa: {}", redact::error(&e)),
                }
                if let Some(meta) = meta {
                    let _ = tx.send(Msg::Prefetched { video_id: id, meta });
                }
            }
        });
        self.prewarm_task = Some(task.abort_handle());
    }

    /// A próxima da fila (rádio/fila recém-carregada) sem esperar os 5 s do [`Self::warm_next`].
    fn prewarm_upcoming(&mut self) {
        let next = {
            let v = self.view();
            v.queue.auto_next().filter(|&n| Some(n) != v.queue.index).and_then(|n| v.queue.items.get(n)).map(|t| t.video_id.clone())
        };
        if let Some(id) = next {
            self.warmed = Some(id.clone());
            self.prewarm(vec![id], PREWARM_DELAY);
        }
    }

    /// Crossfade da transição para `next`: só no aleatório ou no rádio/mix
    /// (playlist `RD…`); álbuns e playlists em ordem continuam gapless.
    fn crossfade_for(&self) -> Duration {
        let secs = self.settings.crossfade_secs.min(crate::models::MAX_CROSSFADE_SECS);
        if secs == 0 {
            return Duration::ZERO;
        }
        let v = self.view();
        let radio = v.playlist_id.as_deref().is_some_and(|p| p.starts_with("RD"));
        if (v.queue.shuffled() || radio) && v.queue.repeat != Repeat::One {
            Duration::from_secs(secs as u64)
        } else {
            Duration::ZERO
        }
    }

    fn set_requests(&mut self, reqs: Vec<Track>) {
        if !self.view().queue.set_requests(reqs) {
            return;
        }
        let idle = self.current.is_none()
            && self.loading.is_none()
            && self.engine.status().state == PlaybackState::Stopped
            && (self.ended || self.view().queue.current().is_none());
        if idle {
            // Nada tocando (fila vazia ou terminada): o primeiro pedido começa já.
            let first = {
                let v = self.view();
                let start = v.queue.index.map_or(0, |i| i + 1);
                v.queue.items.iter().enumerate().skip(start).find(|(_, t)| t.request.is_some()).map(|(i, _)| i)
            };
            if let Some(i) = first {
                self.play_index(i);
                return;
            }
        }
        self.after_reorder();
    }

    fn play_request(&mut self, t: Track) {
        let Some(id) = t.request.as_ref().map(|r| r.id.clone()) else { return };
        if self.view().queue.set_requests(vec![t]) {
            // Índices das próximas mudaram: a pré-carga apontaria para outra faixa.
            self.reset_preload();
        }
        let idx = self.view().queue.items.iter().position(|x| x.request.as_ref().is_some_and(|r| r.id == id));
        if let Some(i) = idx {
            self.play_index(i);
        }
    }

    /// Depois de mover/remover/embaralhar: os slots seguem o índice atual da fila
    /// e a pré-carga é refeita para a nova próxima faixa.
    fn after_reorder(&mut self) {
        let idx = self.view().queue.index;
        if let Some(i) = idx {
            if let Some(c) = self.current.as_mut() {
                c.idx = i;
            }
            if let Some(l) = self.loading.as_mut() {
                l.idx = i;
            }
        }
        self.reset_preload();
        self.preload_next();
        self.maybe_extend();
    }

    fn reset_sources(&mut self) {
        self.continuation = None;
        self.automix = None;
        self.automix_from = None;
        self.more_epoch += 1;
        let mut v = self.view();
        v.chips.clear();
        v.loading_more = false;
        v.playlist_id = None;
    }

    fn play_item(&mut self, item: MediaItem) {
        let target = item.play.clone().unwrap_or_default();
        if let Some(track) = Track::from_item(&item) {
            self.new_queue();
            let epoch = self.queue_epoch;
            let vid = track.video_id.clone();
            self.view().queue.set(vec![track], Some(0));
            self.play_index(0);
            // Reprodução automática desligada: toca só esta música.
            if !self.settings.autoplay {
                return;
            }
            // Toca já e, em paralelo, monta o rádio/automix da faixa (como no site).
            self.load_queue(epoch, Some(vid.clone()), Some(vid), target.playlist_id, target.params);
        } else if target.playlist_id.is_some() {
            self.play_target(target);
        } else {
            self.error(format!("\"{}\" não tem um destino de reprodução", item.title));
        }
    }

    /// Nova fila: descarta respostas pendentes, pré-carga e fontes de continuação.
    fn new_queue(&mut self) {
        self.queue_epoch += 1;
        self.reset_sources();
        self.end_telemetry(self.engine.status().position.as_secs_f64(), false);
        self.reset_preload();
        self.current = None;
    }

    fn play_target(&mut self, t: PlayTarget) {
        if !t.is_some() {
            return;
        }
        self.new_queue();
        let epoch = self.queue_epoch;
        self.engine.stop();
        self.loading = None;
        {
            let mut v = self.view();
            v.queue.clear();
            v.loading = true;
        }
        self.load_queue(epoch, None, t.video_id, t.playlist_id, t.params);
    }

    fn play_tracks(&mut self, tracks: Vec<Track>, start: usize, shuffle: bool, playlist_id: Option<String>) {
        if tracks.is_empty() {
            return;
        }
        self.new_queue();
        self.automix_from = playlist_id.filter(|p| !p.is_empty());
        let start = start.min(tracks.len() - 1);
        {
            let mut v = self.view();
            if shuffle {
                // "Aleatório" do cabeçalho: começa por uma faixa qualquer.
                let mut t = tracks;
                super::queue::shuffle_in_place(&mut t);
                v.queue.set(t, Some(0));
            } else {
                v.queue.set(tracks, Some(start));
            }
        }
        let idx = self.view().queue.index.unwrap_or(0);
        self.play_index(idx);
    }

    fn insert_track(&mut self, track: Track, next: bool) {
        let (pos, was_empty) = {
            let mut v = self.view();
            let was_empty = v.queue.is_empty();
            let pos = if next { v.queue.insert_next(track) } else { v.queue.enqueue(track) };
            (pos, was_empty)
        };
        if was_empty {
            self.play_index(pos);
        } else if next {
            // A pré-carga apontava para a faixa que agora vem depois da inserida.
            self.reset_preload();
            self.preload_next();
        } else {
            self.preload_next();
        }
    }

    /// A faixa `idx` terminou sozinha (ver [`PlayerEvent::Finished`]).
    fn announce_finished(&self, idx: usize) {
        if let Some(t) = self.view().queue.items.get(idx).cloned() {
            let _ = self.events.send(PlayerEvent::Finished(Box::new(t)));
        }
    }

    fn announce(&mut self, idx: usize) {
        if let Some(t) = self.view().queue.items.get(idx).cloned() {
            let _ = self.events.send(PlayerEvent::TrackChanged(Box::new(t)));
        }
        self.maybe_extend();
    }

    fn load_queue(
        &self,
        epoch: u64,
        anchor: Option<String>,
        video: Option<String>,
        playlist: Option<String>,
        params: Option<String>,
    ) {
        let api = self.api.clone();
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let result = api.watch_queue(video.as_deref(), playlist.as_deref(), params.as_deref()).await;
            let _ = tx.send(Msg::QueueLoaded { epoch, anchor, result });
        });
    }

    fn on_queue(&mut self, epoch: u64, anchor: Option<String>, result: anyhow::Result<WatchQueue>) {
        if epoch != self.queue_epoch {
            return;
        }
        let wq = match result {
            Ok(q) => q,
            Err(e) => {
                self.view().loading = false;
                match anchor {
                    // A faixa já toca; só o rádio falhou.
                    Some(_) => tracing::warn!("fila de rádio indisponível: {}", redact::error(&e)),
                    None => self.error(format!("não foi possível carregar a fila: {}", redact::error(&e))),
                }
                return;
            }
        };
        self.continuation = wq.continuation;
        self.automix = wq.automix;
        self.view().playlist_id = wq.playlist_id;
        let mut list = wq.tracks;
        match anchor {
            Some(vid) => {
                {
                    let mut v = self.view();
                    v.chips = wq.chips;
                    let idx = match list.iter().position(|t| t.video_id == vid) {
                        Some(p) => p,
                        None => {
                            if let Some(cur) = v.current().cloned() {
                                list.insert(0, cur);
                            }
                            0
                        }
                    };
                    // Mantém o que o usuário adicionou enquanto o rádio carregava.
                    let extra: Vec<Track> =
                        v.queue.items.iter().skip(1).filter(|t| !list.iter().any(|l| l.video_id == t.video_id)).cloned().collect();
                    let shuffled = v.queue.shuffled();
                    let repeat = v.queue.repeat;
                    v.queue.set(list, Some(idx));
                    for t in extra {
                        v.queue.insert_next(t);
                    }
                    v.queue.repeat = repeat;
                    if shuffled {
                        v.queue.set_shuffle(true);
                    }
                }
                self.after_reorder();
            }
            None => {
                {
                    let mut v = self.view();
                    v.chips = wq.chips;
                    let repeat = v.queue.repeat;
                    v.queue.set(list, Some(0));
                    v.queue.repeat = repeat;
                    v.loading = false;
                }
                self.play_index(0);
            }
        }
        // Rádio/fila nova: a 2ª faixa já fica resolvida enquanto a 1ª começa.
        self.prewarm_upcoming();
    }

    /// Fila infinita: continuação do rádio, automix ou descoberta do automix.
    /// Reprodução automática desligada (v1.3.5): **nada** entra sozinho — nem a
    /// continuação de um rádio carregado antes (era a origem das "músicas do nada"
    /// na aba A seguir com a opção desligada). Religar chama esta função de novo.
    fn maybe_extend(&mut self) {
        let (remaining, busy, repeat) = {
            let v = self.view();
            (v.queue.remaining(), v.loading_more, v.queue.repeat)
        };
        if !extend_allowed(self.settings.autoplay, remaining, busy, repeat) {
            return;
        }
        let (kind, fut): (MoreKind, std::pin::Pin<Box<dyn std::future::Future<Output = anyhow::Result<WatchQueue>> + Send>>) =
            if let Some(token) = self.continuation.take() {
                let api = self.api.clone();
                (MoreKind::Continuation, Box::pin(async move { api.watch_continuation(&token).await }))
            } else if let Some(a) = self.automix.take() {
                let api = self.api.clone();
                (
                    MoreKind::Automix,
                    Box::pin(async move { api.watch_queue(None, a.playlist_id.as_deref(), a.params.as_deref()).await }),
                )
            } else if let Some(pid) = self.automix_from.take() {
                let api = self.api.clone();
                (MoreKind::AutomixProbe, Box::pin(async move { api.watch_queue(None, Some(&pid), None).await }))
            } else if let Some(vid) = self.request_seed() {
                // Fila só de pedidos do chat acabando: rádio do último pedido (sem silêncio).
                self.radio_seeded = Some(vid.clone());
                let api = self.api.clone();
                let pid = format!("RDAMVM{vid}");
                (MoreKind::Automix, Box::pin(async move { api.watch_queue(Some(&vid), Some(&pid), None).await }))
            } else {
                return;
            };
        self.spawn_more(kind, fut);
    }

    /// Última faixa da fila é um pedido do Nightbot ainda não usado como semente de rádio?
    fn request_seed(&self) -> Option<String> {
        let v = self.view();
        let last = v.queue.items.last().filter(|t| t.request.is_some())?;
        (self.radio_seeded.as_deref() != Some(last.video_id.as_str())).then(|| last.video_id.clone())
    }

    fn spawn_more(
        &mut self,
        kind: MoreKind,
        fut: std::pin::Pin<Box<dyn std::future::Future<Output = anyhow::Result<WatchQueue>> + Send>>,
    ) {
        self.more_epoch += 1;
        let epoch = self.more_epoch;
        self.view().loading_more = true;
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let result = fut.await;
            let _ = tx.send(Msg::MoreLoaded { epoch, kind, result });
        });
    }

    fn apply_chip(&mut self, i: usize) {
        let chip = self.view().chips.get(i).cloned();
        let Some(chip) = chip else { return };
        if chip.selected {
            return;
        }
        let api = self.api.clone();
        let t = chip.target.clone();
        self.spawn_more(
            MoreKind::Chip(i),
            Box::pin(async move { api.watch_queue(None, t.playlist_id.as_deref(), t.params.as_deref()).await }),
        );
    }

    fn on_more(&mut self, epoch: u64, kind: MoreKind, result: anyhow::Result<WatchQueue>) {
        if epoch != self.more_epoch {
            return;
        }
        self.view().loading_more = false;
        let wq = match result {
            Ok(q) => q,
            Err(e) => {
                tracing::warn!("mais faixas ({kind:?}): {}", redact::error(&e));
                if matches!(kind, MoreKind::Chip(_)) {
                    self.error(format!("não foi possível atualizar a fila: {}", redact::error(&e)));
                }
                return;
            }
        };
        match kind {
            MoreKind::Continuation | MoreKind::Automix if !self.settings.autoplay => {
                // Pedida antes de desligar a reprodução automática: não entra. O
                // token continua guardado para quando religar.
                self.continuation = wq.continuation.or(self.continuation.take());
                return;
            }
            MoreKind::Continuation | MoreKind::Automix => {
                let added = self.view().queue.append(wq.tracks);
                self.continuation = wq.continuation;
                if wq.automix.is_some() {
                    self.automix = wq.automix;
                }
                tracing::debug!("fila estendida ({kind:?}): +{added}");
            }
            MoreKind::AutomixProbe => {
                self.automix = wq.automix;
                self.maybe_extend();
                return;
            }
            MoreKind::Chip(i) => {
                {
                    let mut v = self.view();
                    v.queue.replace_upcoming(wq.tracks);
                    for (j, c) in v.chips.iter_mut().enumerate() {
                        c.selected = j == i;
                    }
                }
                self.continuation = wq.continuation;
                self.automix = wq.automix;
                self.reset_preload();
            }
        }
        self.preload_next();
    }

    fn switch_counterpart(&mut self) {
        let (idx, swapped, cp_pos) = {
            let v = self.view();
            let Some(i) = v.queue.index else { return };
            let Some(t) = v.queue.items.get(i) else { return };
            let Some(cp) = t.counterpart.as_ref() else { return };
            let pos = self.engine.status().position.as_millis() as u64;
            (i, t.swapped(), cp.map_position(pos))
        };
        let Some(swapped) = swapped else { return };
        self.end_telemetry(self.engine.status().position.as_secs_f64(), false);
        self.view().queue.items[idx] = swapped;
        self.current = None;
        self.play_index(idx);
        if let Some(l) = self.loading {
            self.pending_seek = Some((l.id, Duration::from_millis(cp_pos)));
        }
    }

    fn play_index(&mut self, idx: usize) {
        let Some(track) = self.view().queue.items.get(idx).cloned() else { return };
        self.ended = false;
        self.view().resume_at = None;
        if self.aac_fallback.as_deref() != Some(track.video_id.as_str()) {
            self.aac_fallback = None;
        }
        if let Some(old) = self.current.take() {
            self.end_telemetry(self.engine.status().position.as_secs_f64(), false);
            // Metadados só valem para o slot que tocava.
            self.metas.remove(&old.id);
        }
        if let Some(l) = self.loading.take() {
            self.metas.remove(&l.id);
        }

        // Caminho rápido: a faixa já está pré-carregada (download em andamento).
        if let Some(p) = &self.preload {
            if p.idx == idx && p.ready {
                let id = p.id;
                self.preload = None;
                self.engine.play_preloaded(id);
                self.current = Some(Slot { id, idx });
                self.loading = None;
                {
                    let mut v = self.view();
                    v.queue.index = Some(idx);
                    v.loading = false;
                }
                self.announce(idx);
                self.preload_next();
                return;
            }
        }

        self.reset_preload();
        let id = self.new_id();
        self.loading = Some(Slot { id, idx });
        self.pending_seek = None;
        {
            let mut v = self.view();
            v.queue.index = Some(idx);
            v.loading = true;
        }
        self.engine.stop();
        self.spawn_resolve(id, idx, false, track);
    }

    fn spawn_resolve(&mut self, id: u64, idx: usize, preload: bool, track: Track) {
        let resolver = self.resolver.clone();
        let offline = self.offline.clone();
        let api = self.api.clone();
        let settings = self.settings.clone();
        let tx = self.tx.clone();
        let want_meta = settings.normalize || (settings.report_history && api.logged_in());
        let fallback = !preload && self.aac_fallback.as_deref() == Some(track.video_id.as_str());
        // Já buscado pela pré-resolução: usado uma vez (a telemetria é por reprodução).
        let prefetched = self
            .prefetched
            .remove(&track.video_id)
            .filter(|(_, at)| at.elapsed() < PREFETCH_TTL)
            .map(|(m, _)| m);
        let task = tokio::spawn(async move {
            let video_id = track.video_id.clone();
            // 1) Arquivo offline: toca sem rede; metadados (telemetria) chegam depois.
            if let Some((path, lufs)) = offline.local_file(&video_id) {
                let result = Ok(Prepared {
                    source: MediaSource::File(path),
                    duration: track.duration,
                    gain: normalization_gain(lufs, settings.normalize),
                    meta: None,
                    local: true,
                });
                let _ = tx.send(Msg::Resolved { id, idx, preload, video_id: video_id.clone(), result });
                if settings.report_history && api.logged_in() {
                    if let Ok(meta) = api.player_meta(&video_id).await {
                        let _ = tx.send(Msg::Meta { id, meta });
                    }
                }
                return;
            }
            // 2) Stream: yt-dlp (ou cache) e `player` em paralelo.
            let session = api.session();
            let meta_fut = async {
                if !want_meta {
                    return None;
                }
                if prefetched.is_some() {
                    return prefetched;
                }
                match tokio::time::timeout(META_TIMEOUT, api.player_meta(&video_id)).await {
                    Ok(Ok(m)) => Some(m),
                    Ok(Err(e)) => {
                        tracing::debug!("player {video_id}: {}", redact::error(&e));
                        None
                    }
                    Err(_) => None,
                }
            };
            let resolve = async {
                if fallback {
                    tracing::info!("{video_id}: tocando pelo plano B (AAC-LC 140)");
                    resolver.resolve_fallback(&video_id, session.as_deref()).await
                } else {
                    resolver.resolve(&video_id, settings.quality, session.as_deref()).await
                }
            };
            let (resolved, meta) = tokio::join!(resolve, meta_fut);
            let result = resolved.map(|r| Prepared {
                gain: normalization_gain(meta.as_ref().and_then(|m| m.loudness_lufs), settings.normalize),
                source: MediaSource::Url(r.url),
                duration: r.duration,
                meta,
                local: false,
            });
            let _ = tx.send(Msg::Resolved { id, idx, preload, video_id, result });
        });
        if !preload {
            if let Some(old) = self.resolve_task.replace(task.abort_handle()) {
                old.abort();
            }
        }
    }

    fn on_resolved(&mut self, id: u64, idx: usize, preload: bool, video_id: String, result: anyhow::Result<Prepared>) {
        if preload {
            let crossfade = self.crossfade_for();
            let Some(p) = self.preload.as_mut().filter(|p| p.id == id) else { return };
            match result {
                Ok(r) => {
                    let hint = r.duration.or_else(|| self.view.lock().ok()?.queue.items.get(idx).and_then(|t| t.duration));
                    self.engine.preload(id, r.source, hint, r.gain, crossfade);
                    p.ready = true;
                    if let Some(m) = r.meta {
                        self.metas.insert(id, m);
                    }
                }
                Err(e) => {
                    tracing::warn!("pré-carga de {video_id} falhou: {}", redact::error(&e));
                    self.preload = None;
                }
            }
            return;
        }

        if self.loading.map(|l| l.id) != Some(id) {
            return; // o usuário já escolheu outra faixa
        }
        let idx = self.loading.map_or(idx, |l| l.idx);
        self.loading = None;
        self.view().loading = false;
        match result {
            Ok(r) => {
                let hint = r.duration.or_else(|| self.view().queue.items.get(idx).and_then(|t| t.duration));
                self.view().local = r.local;
                if let Some(m) = r.meta {
                    self.metas.insert(id, m);
                }
                self.engine.load(id, r.source, hint, r.gain);
                if let Some((sid, pos)) = self.pending_seek.take() {
                    if sid == id && pos > Duration::from_millis(500) {
                        self.engine.seek(pos);
                    }
                }
                self.current = Some(Slot { id, idx });
                self.announce(idx);
                self.preload_next();
            }
            Err(e) => {
                let msg = redact::error(&e);
                // Formato da qualidade escolhida indisponível/inválido: uma tentativa com
                // AAC-LC antes de desistir (sem yt-dlp ou sem login, o plano B não ajuda).
                let hopeless = msg.contains(crate::audio::resolver::YTDLP_MISSING) || msg.contains("faça login");
                if !hopeless && self.aac_fallback.as_deref() != Some(video_id.as_str()) {
                    tracing::info!("{video_id}: resolução falhou ({msg}); tentando AAC-LC");
                    self.aac_fallback = Some(video_id);
                    self.play_index(idx);
                    return;
                }
                self.fail(idx, msg)
            }
        }
    }

    /// Pré-carrega a próxima faixa se a atual está a menos de [`PRELOAD_LEAD`]
    /// do fim (duração desconhecida = já). O tique de 1 s chama de novo.
    fn preload_next(&mut self) {
        let Some(cur) = self.current else { return };
        if self.sleep == Some(SleepTimer::EndOfTrack) {
            return;
        }
        let st = self.engine.status();
        if !in_preload_window(st.track == cur.id, st.position, st.duration) {
            return;
        }
        let next = self.view().queue.auto_next();
        let Some(next) = next else { return };
        let Some(track) = self.view().queue.items.get(next).cloned() else { return };
        if self.preload.as_ref().is_some_and(|p| p.idx == next) {
            return;
        }
        if next == cur.idx && self.view().queue.repeat != Repeat::One {
            return;
        }
        let id = self.new_id();
        self.preload = Some(PreloadSlot { id, idx: next, ready: false });
        self.spawn_resolve(id, next, true, track);
    }

    fn reset_preload(&mut self) {
        if let Some(p) = self.preload.take() {
            self.metas.remove(&p.id);
            self.engine.clear_preload();
        }
    }

    fn on_audio(&mut self, ev: AudioEvent) {
        match ev {
            AudioEvent::Started(id) => {
                if let Some(p) = self.preload.as_ref().filter(|p| p.id == id) {
                    // Transição gapless concluída: a anterior tocou até o fim.
                    let idx = p.idx;
                    let prev_secs = self.engine.status().duration.map_or(0.0, |d| d.as_secs_f64());
                    self.end_telemetry(prev_secs, true);
                    if let Some(old) = self.current {
                        self.metas.remove(&old.id);
                        self.announce_finished(old.idx);
                    }
                    self.preload = None;
                    self.current = Some(Slot { id, idx });
                    {
                        let mut v = self.view();
                        v.queue.index = Some(idx);
                        v.local = false;
                    }
                    self.fail_streak = 0;
                    self.start_telemetry(id);
                    self.announce(idx);
                    self.preload_next();
                } else if self.current.is_some_and(|c| c.id == id) {
                    self.fail_streak = 0;
                    self.start_telemetry(id);
                }
            }
            AudioEvent::Finished(id) => {
                if let Some(c) = self.current.filter(|c| c.id == id) {
                    let secs = self.engine.status().duration.map_or(0.0, |d| d.as_secs_f64());
                    self.end_telemetry(secs, true);
                    self.announce_finished(c.idx);
                    let next = self.view().queue.auto_next();
                    if self.sleep == Some(SleepTimer::EndOfTrack) {
                        // Para ao fim da faixa; o próximo play começa a seguinte.
                        tracing::info!("timer de desligamento: fim da faixa");
                        self.current = None;
                        self.set_sleep(None);
                        self.reset_preload();
                        if let Some(i) = next {
                            self.view().queue.index = Some(i);
                        }
                        let _ = self.events.send(PlayerEvent::Stopped);
                        return;
                    }
                    match next {
                        Some(i) => {
                            self.current = None;
                            if i == c.idx {
                                // Repetir faixa sem pré-carga pronta: recomeça.
                                self.play_index(i);
                            } else {
                                self.play_index(i);
                            }
                        }
                        None => {
                            self.current = None;
                            self.ended = true;
                            let _ = self.events.send(PlayerEvent::Stopped);
                        }
                    }
                }
            }
            AudioEvent::Error(id, msg) => {
                if self.preload.as_ref().is_some_and(|p| p.id == id) {
                    self.preload = None;
                    return;
                }
                let was_current = self.current.is_some_and(|c| c.id == id);
                let slot = self.current.filter(|c| c.id == id).or(self.loading.filter(|l| l.id == id));
                if let Some(s) = slot {
                    let video_id = self.view().queue.items.get(s.idx).map(|t| t.video_id.clone());
                    if let Some(v) = &video_id {
                        // URL possivelmente expirada/bloqueada: força nova resolução.
                        self.resolver.invalidate(v);
                    }
                    self.current = None;
                    // Queda no meio da faixa (URL do googlevideo expirou durante uma
                    // pausa longa, troca de rede): resolve de novo e retoma da posição,
                    // uma vez por faixa a cada minuto; senão segue para a próxima.
                    let recent = |r: &Option<(String, std::time::Instant)>| {
                        r.as_ref().is_some_and(|(v, t)| Some(v) == video_id.as_ref() && t.elapsed() < Duration::from_secs(60))
                    };
                    let at_start = self.engine.status().position < Duration::from_secs(1);
                    // O stream escolhido nem abriu (sondagem do symphonia recusou, download
                    // devolveu algo que não é áudio): plano B com AAC-LC, uma vez por faixa.
                    if at_start && video_id.is_some() && self.aac_fallback != video_id {
                        tracing::info!("{} não abriu ({}); tentando AAC-LC", video_id.as_deref().unwrap_or(""), redact::redact(&msg));
                        self.aac_fallback = video_id;
                        self.play_index(s.idx);
                        return;
                    }
                    if was_current && video_id.is_some() && !recent(&self.recovered) {
                        let pos = self.engine.status().position;
                        tracing::info!("stream interrompido ({}); resolvendo de novo", redact::redact(&msg));
                        self.recovered = video_id.map(|v| (v, std::time::Instant::now()));
                        self.play_index(s.idx);
                        if let Some(l) = self.loading {
                            self.pending_seek = Some((l.id, pos));
                        }
                        return;
                    }
                    self.fail(s.idx, msg);
                }
            }
        }
    }

    fn start_telemetry(&mut self, slot: u64) {
        self.telemetry_wanted = None;
        if !self.settings.report_history || !self.api.logged_in() {
            return;
        }
        let Some(meta) = self.metas.get(&slot).cloned() else {
            self.telemetry_wanted = Some(slot);
            return;
        };
        if meta.playback_url.is_none() {
            return;
        }
        let cpn = new_cpn();
        let api = self.api.clone();
        let (m, c) = (meta.clone(), cpn.clone());
        tokio::spawn(async move {
            match api.report_playback(&m, &c).await {
                Ok(()) => tracing::debug!("stats/playback enviado"),
                Err(e) => tracing::warn!("stats/playback: {}", redact::error(&e)),
            }
        });
        self.telemetry = Some(Telemetry { cpn, meta });
    }

    fn end_telemetry(&mut self, listened_secs: f64, finished: bool) {
        self.telemetry_wanted = None;
        let Some(t) = self.telemetry.take() else { return };
        if t.meta.watchtime_url.is_none() || listened_secs < 1.0 {
            return;
        }
        let api = self.api.clone();
        tokio::spawn(async move {
            if let Err(e) = api.report_watchtime(&t.meta, &t.cpn, listened_secs, finished).await {
                tracing::warn!("stats/watchtime: {}", redact::error(&e));
            }
        });
    }

    fn fail(&mut self, idx: usize, msg: String) {
        // Sem yt-dlp nenhuma faixa resolve: parar já em vez de pular a fila (a UI mostra como resolver).
        let missing_tool = msg.contains(crate::audio::resolver::YTDLP_MISSING);
        self.error(msg);
        if missing_tool {
            self.engine.stop();
            return;
        }
        self.fail_streak += 1;
        let next = self.view().queue.manual_next().filter(|&n| n != idx);
        match next {
            Some(n) if self.fail_streak < 3 => self.play_index(n),
            _ => self.engine.stop(),
        }
    }

    fn error(&mut self, msg: String) {
        let msg = redact::redact(&msg);
        tracing::warn!("player: {msg}");
        self.error_seq += 1;
        self.view().error = Some((self.error_seq, msg));
    }
}

/// A faixa que o motor toca é a atual e faltam até [`PRELOAD_LEAD`] para o fim?
/// Sem duração conhecida, pré-carrega já (comportamento seguro).
fn in_preload_window(is_current: bool, position: Duration, duration: Option<Duration>) -> bool {
    is_current && duration.is_none_or(|d| d.saturating_sub(position) <= PRELOAD_LEAD)
}

#[cfg(test)]
mod live_tests {
    //! Controlador com motor real (volume 0), rede e yt-dlp:
    //! `cargo test live_controller -- --ignored --nocapture --test-threads=1`
    use super::*;

    fn wait(what: &str, secs: u64, cond: &dyn Fn() -> bool) -> f32 {
        let t0 = Instant::now();
        while !cond() {
            assert!(t0.elapsed() < Duration::from_secs(secs), "timeout: {what}");
            std::thread::sleep(Duration::from_millis(50));
        }
        let s = t0.elapsed().as_secs_f32();
        println!("{what} em {s:.1} s");
        s
    }

    fn player(rt: &tokio::runtime::Runtime) -> (PlayerHandle, std::path::PathBuf) {
        let api = Arc::new(InnerTube::new(crate::api::build_http_client().unwrap(), "pt", "BR"));
        rt.block_on(api.bootstrap()).expect("bootstrap");
        let store = Arc::new(crate::cache::store::Store::in_memory(1).unwrap());
        let resolver = Arc::new(Resolver::new(store.clone()));
        let dir = std::env::temp_dir().join(format!("ytm-live-ctl-{}", std::process::id()));
        let offline = Offline::new(store, dir.clone(), api.clone(), resolver.clone(), rt.handle().clone(), Arc::new(|| {}));
        let settings = Settings { report_history: false, ..Default::default() };
        let p = PlayerHandle::spawn(rt.handle(), api, resolver, offline, settings, Arc::new(|| {}));
        p.engine().set_volume(0.0);
        (p, dir)
    }

    fn t(id: &str) -> Track {
        Track { video_id: id.into(), title: id.into(), ..Default::default() }
    }

    /// v1.2: latência do clique até o som, a frio (yt-dlp na hora) e com a
    /// pré-resolução especulativa já em andamento (álbum aberto). Confere que o
    /// clique durante a pré-resolução espera o MESMO yt-dlp (1 execução).
    /// `cargo test live_controller_prewarm -- --ignored --nocapture --test-threads=1`
    #[test]
    #[ignore]
    fn live_controller_prewarm_latency() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let api = Arc::new(InnerTube::new(crate::api::build_http_client().unwrap(), "pt", "BR"));
        rt.block_on(api.bootstrap()).expect("bootstrap");
        let store = Arc::new(crate::cache::store::Store::in_memory(1).unwrap());
        let resolver = Arc::new(Resolver::new(store.clone()));
        let dir = std::env::temp_dir().join(format!("ytm-live-pw-{}", std::process::id()));
        let offline = Offline::new(store, dir.clone(), api.clone(), resolver.clone(), rt.handle().clone(), Arc::new(|| {}));
        let settings = Settings { report_history: false, ..Default::default() };
        let p = PlayerHandle::spawn(rt.handle(), api, resolver.clone(), offline, settings, Arc::new(|| {}));
        p.engine().set_volume(0.0);
        let playing = |p: &PlayerHandle| p.engine().status().state == PlaybackState::Playing;

        // A frio: clique direto.
        let runs0 = resolver.runs();
        p.send(PlayerCmd::PlayTracks { tracks: vec![t("dQw4w9WgXcQ")], start: 0, shuffle: false, playlist_id: None });
        let cold = wait("a frio: clique → som", 60, &|| playing(&p));
        assert_eq!(resolver.runs() - runs0, 1);
        p.send(PlayerCmd::Stop);

        // Álbum aberto: pré-resolução começa (600 ms de espera + yt-dlp); o clique chega no meio.
        let runs0 = resolver.runs();
        p.send(PlayerCmd::Prewarm(vec!["fJ9rUzIMcZQ".into()]));
        std::thread::sleep(Duration::from_millis(1200));
        p.send(PlayerCmd::PlayTracks { tracks: vec![t("fJ9rUzIMcZQ")], start: 0, shuffle: false, playlist_id: None });
        let mid = wait("clique durante a pré-resolução → som", 60, &|| playing(&p));
        assert_eq!(resolver.runs() - runs0, 1, "o clique esperou o mesmo yt-dlp");
        p.send(PlayerCmd::Stop);

        // Pré-resolução já terminada (o usuário leu a página antes de clicar).
        p.send(PlayerCmd::Prewarm(vec!["kJQP7kiw5Fk".into()]));
        wait("pré-resolução concluída", 60, &|| resolver.is_cached("kJQP7kiw5Fk", crate::models::AudioQuality::Medium));
        let runs0 = resolver.runs();
        p.send(PlayerCmd::PlayTracks { tracks: vec![t("kJQP7kiw5Fk")], start: 0, shuffle: false, playlist_id: None });
        let warm = wait("pré-resolvida: clique → som", 30, &|| playing(&p));
        assert_eq!(resolver.runs() - runs0, 0, "nenhum yt-dlp no clique");
        println!("latência: a frio {cold:.2} s | no meio {mid:.2} s | pré-resolvida {warm:.2} s");
        assert!(warm < cold, "pré-resolvida deveria começar antes");
        p.engine().stop();
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Stream primário que não abre (aqui: uma página que não é áudio) -> o controlador
    /// toca a mesma faixa pelo plano B AAC-LC sem erro na tela e sem pular a fila.
    /// `cargo test live_controller_aac_fallback -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_controller_aac_fallback() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let api = Arc::new(InnerTube::new(crate::api::build_http_client().unwrap(), "pt", "BR"));
        let store = Arc::new(crate::cache::store::Store::in_memory(1).unwrap());
        let resolver = Arc::new(Resolver::new(store.clone()));
        // HTML do próprio YouTube no lugar do áudio: download "sem áudio" -> não abre.
        resolver.set_primary_override(Some("https://www.youtube.com/robots.txt".into()));
        let dir = std::env::temp_dir().join(format!("ytm-live-fb-{}", std::process::id()));
        let offline = Offline::new(store, dir.clone(), api.clone(), resolver.clone(), rt.handle().clone(), Arc::new(|| {}));
        let settings = Settings { report_history: false, normalize: false, ..Default::default() };
        let p = PlayerHandle::spawn(rt.handle(), api, resolver, offline, settings, Arc::new(|| {}));
        p.engine().set_volume(0.0);
        p.send(PlayerCmd::PlayTracks { tracks: vec![t("dQw4w9WgXcQ"), t("jNQXAC9IVRw")], start: 0, shuffle: false, playlist_id: None });
        wait("tocando pelo plano B", 60, &|| p.engine().status().state == PlaybackState::Playing && p.engine().status().position > Duration::from_secs(1));
        let v = p.view().clone();
        assert_eq!(v.queue.index, Some(0), "mesma faixa, sem pular");
        assert!(v.error.is_none(), "sem erro na tela: {:?}", v.error);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Eventos já emitidos, como "Finished:<id>" / "TrackChanged:<id>" / "Stopped".
    fn drain(rx: &mut broadcast::Receiver<PlayerEvent>) -> Vec<String> {
        let mut out = Vec::new();
        while let Ok(e) = rx.try_recv() {
            out.push(match e {
                PlayerEvent::Finished(t) => format!("Finished:{}", t.video_id),
                PlayerEvent::TrackChanged(t) => format!("TrackChanged:{}", t.video_id),
                PlayerEvent::Stopped => "Stopped".into(),
            });
        }
        out
    }

    /// Fila restaurada pausada (nada toca) e o play retoma na posição salva;
    /// a pré-carga só começa a 20 s do fim e a troca é gapless (com `Finished`
    /// da anterior antes do `TrackChanged` da próxima).
    #[test]
    #[ignore]
    fn live_controller_restore_and_late_preload() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let (p, dir) = player(&rt);
        let mut events = p.subscribe();
        let saved = SavedPlayer {
            tracks: vec![t("dQw4w9WgXcQ"), t("jNQXAC9IVRw")],
            index: Some(0),
            position_secs: 60.0,
            repeat: 0,
            ..Default::default()
        };
        p.send(PlayerCmd::Restore(Box::new(saved)));
        wait("fila restaurada", 5, &|| p.view().resume_at == Some(Duration::from_secs(60)));
        std::thread::sleep(Duration::from_millis(800));
        assert_eq!(p.engine().status().state, PlaybackState::Stopped, "restaurar não toca nem baixa");
        assert_eq!(p.snapshot().position_secs, 60.0, "snapshot parado = posição restaurada");

        p.send(PlayerCmd::TogglePause);
        wait("retomou em ~60 s", 40, &|| {
            let s = p.engine().status();
            s.state == PlaybackState::Playing && s.position >= Duration::from_secs(60)
        });
        assert!(p.engine().status().position < Duration::from_secs(70));
        assert!(p.view().resume_at.is_none());
        std::thread::sleep(Duration::from_millis(2500));
        assert_eq!(p.view().preload_idx, None, "faltando ~150 s: ainda não pré-carrega");

        // Faltando ~25 s: em até ~6 s a pré-carga dispara (janela de 20 s, tique de 1 s).
        p.send(PlayerCmd::SeekTo(Duration::from_secs(188)));
        wait("pré-carga a 20 s do fim", 15, &|| p.view().preload_idx == Some(1));
        let pos = p.engine().status().position.as_secs_f32();
        let dur = p.engine().status().duration.map_or(0.0, |d| d.as_secs_f32());
        println!("pré-carga começou faltando {:.1} s", dur - pos);
        assert!((12.0..=20.5).contains(&(dur - pos)), "fora da janela: faltavam {:.1} s", dur - pos);

        // Troca gapless: a próxima entra sem passar por Loading/Stopped.
        let mut gap = Duration::ZERO;
        let t0 = Instant::now();
        let mut last = Instant::now();
        while p.view().index() != Some(1) {
            assert!(t0.elapsed() < Duration::from_secs(40), "não avançou para a próxima");
            let now = Instant::now();
            if p.engine().status().state != PlaybackState::Playing {
                gap += now - last;
            }
            last = now;
            std::thread::sleep(Duration::from_millis(10));
        }
        wait("próxima tocando", 5, &|| p.engine().status().state == PlaybackState::Playing);
        println!("troca para a próxima: {:.0} ms fora de Playing", gap.as_secs_f32() * 1000.0);
        assert!(gap < Duration::from_millis(300), "troca não foi gapless ({gap:?})");
        let evs = drain(&mut events);
        println!("eventos: {evs:?}");
        let fin = evs.iter().position(|e| e == "Finished:dQw4w9WgXcQ").expect("Finished da 1ª no fim natural");
        let next = evs.iter().position(|e| e == "TrackChanged:jNQXAC9IVRw").expect("TrackChanged da 2ª");
        assert!(fin < next, "Finished antes do TrackChanged seguinte");
        assert_eq!(evs.iter().filter(|e| e.starts_with("Finished")).count(), 1);
        p.engine().stop();
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Timer "fim da faixa": a faixa termina, o player para e o índice aponta a
    /// seguinte; timer por horário pausa sozinho.
    #[test]
    #[ignore]
    fn live_controller_sleep_timers() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let (p, dir) = player(&rt);
        let mut events = p.subscribe();
        let tracks = vec![t("jNQXAC9IVRw"), t("dQw4w9WgXcQ")];
        p.send(PlayerCmd::PlayTracks { tracks, start: 0, shuffle: false, playlist_id: None });
        wait("tocando", 40, &|| p.engine().status().state == PlaybackState::Playing);
        p.send(PlayerCmd::Sleep(Some(SleepTimer::EndOfTrack)));
        wait("timer no estado", 5, &|| p.view().sleep == Some(SleepTimer::EndOfTrack) && p.view().preload_idx.is_none());
        p.send(PlayerCmd::SeekTo(Duration::from_secs(15)));
        wait("parou ao fim da faixa", 30, &|| p.engine().status().state == PlaybackState::Stopped);
        std::thread::sleep(Duration::from_millis(1500));
        assert_eq!(p.engine().status().state, PlaybackState::Stopped, "não seguiu para a próxima");
        assert_eq!(p.view().index(), Some(1), "o próximo play começa a seguinte");
        assert!(p.view().sleep.is_none(), "timer consumido");
        let evs = drain(&mut events);
        assert!(evs.ends_with(&["Finished:jNQXAC9IVRw".to_owned(), "Stopped".to_owned()]), "fim da faixa pelo timer: {evs:?}");
        p.send(PlayerCmd::TogglePause);
        wait("tocando a seguinte", 40, &|| p.engine().status().state == PlaybackState::Playing);
        p.send(PlayerCmd::Sleep(Some(SleepTimer::At(Instant::now() + Duration::from_secs(2)))));
        wait("pausou pelo timer", 6, &|| p.engine().status().state == PlaybackState::Paused);
        p.engine().stop();
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[cfg(test)]
mod live_qa {
    //! Estresse do controlador com rede, yt-dlp e motor reais (volume 0):
    //! `cargo test live_qa -- --ignored --nocapture --test-threads=1`
    use super::*;
    use crate::cache::store::{CachedStream, Store};
    use crate::models::Segment;

    struct Rig {
        rt: tokio::runtime::Runtime,
        p: PlayerHandle,
        api: Arc<InnerTube>,
        store: Arc<Store>,
        resolver: Arc<Resolver>,
        dir: std::path::PathBuf,
    }

    fn rig() -> Rig {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let api = Arc::new(InnerTube::new(crate::api::build_http_client().unwrap(), "pt", "BR"));
        rt.block_on(api.bootstrap()).expect("bootstrap");
        let store = Arc::new(Store::in_memory(1).unwrap());
        let resolver = Arc::new(Resolver::new(store.clone()));
        let dir = std::env::temp_dir().join(format!("ytm-live-qa-{}", std::process::id()));
        let offline = Offline::new(store.clone(), dir.clone(), api.clone(), resolver.clone(), rt.handle().clone(), Arc::new(|| {}));
        let settings = Settings { report_history: false, ..Default::default() };
        let p = PlayerHandle::spawn(rt.handle(), api.clone(), resolver.clone(), offline, settings, Arc::new(|| {}));
        p.engine().set_volume(0.0);
        Rig { rt, p, api, store, resolver, dir }
    }

    fn wait(what: &str, secs: u64, cond: &dyn Fn() -> bool) -> f32 {
        let t0 = Instant::now();
        while !cond() {
            assert!(t0.elapsed() < Duration::from_secs(secs), "timeout: {what}");
            std::thread::sleep(Duration::from_millis(25));
        }
        let s = t0.elapsed().as_secs_f32();
        println!("{what}: {s:.1} s");
        s
    }

    fn ytdlp_processes() -> usize {
        let out = std::process::Command::new("tasklist").args(["/FI", "IMAGENAME eq yt-dlp.exe", "/NH"]).output();
        out.map(|o| String::from_utf8_lossy(&o.stdout).matches("yt-dlp.exe").count()).unwrap_or(0)
    }

    fn radio(r: &Rig, n: usize) -> Vec<Track> {
        let q = r.rt.block_on(r.api.watch_queue(Some("dQw4w9WgXcQ"), None, None)).expect("rádio");
        assert!(q.tracks.len() >= n, "rádio com {} faixas", q.tracks.len());
        q.tracks.into_iter().take(n).collect()
    }

    /// Reprodução automática desligada: música avulsa toca sozinha (sem rádio) e
    /// uma lista curta com origem não busca o automix no fim; religar volta a estender.
    #[test]
    #[ignore]
    fn live_qa_autoplay_off_plays_single_and_stops_extending() {
        let r = rig();
        let off = Settings { report_history: false, autoplay: false, ..Default::default() };
        r.p.send(PlayerCmd::Settings(Box::new(off.clone())));
        let item = MediaItem {
            title: "Never Gonna Give You Up".into(),
            subtitle: "Música • Rick Astley".into(),
            artists: "Rick Astley".into(),
            thumbnail: None,
            kind: crate::models::ItemKind::Song,
            video_id: Some("dQw4w9WgXcQ".into()),
            browse: None,
            play: None,
            explicit: false,
            color: None,
            artist_refs: Vec::new(),
            album_id: None,
            like: None,
        };
        r.p.send(PlayerCmd::PlayItem(Box::new(item.clone())));
        wait("tocando a música avulsa", 60, &|| r.p.engine().status().state == PlaybackState::Playing);
        std::thread::sleep(Duration::from_secs(4));
        {
            let v = r.p.view();
            assert_eq!(v.queue.items.len(), 1, "sem rádio com a reprodução automática desligada");
            assert!(!v.loading_more);
        }
        // Lista de 2 com origem: perto do fim, normalmente buscaria o automix.
        let tracks = radio(&r, 2);
        r.p.send(PlayerCmd::PlayTracks { tracks, start: 0, shuffle: false, playlist_id: Some("RDAMVMdQw4w9WgXcQ".into()) });
        std::thread::sleep(Duration::from_secs(5));
        assert_eq!(r.p.view().queue.items.len(), 2, "sem automix no fim da fila");
        // Religada: a mesma música avulsa volta a virar rádio.
        r.p.send(PlayerCmd::Settings(Box::new(Settings { autoplay: true, ..off })));
        r.p.send(PlayerCmd::PlayItem(Box::new(item)));
        wait("rádio ao religar", 30, &|| r.p.view().queue.items.len() > 5);
        r.p.send(PlayerCmd::Stop);
    }

    /// 10 cliques em "Próxima" sem pausa: termina na 11ª faixa, só ela toca e
    /// as resoluções abandonadas são abortadas (yt-dlp não se acumula). Depois,
    /// 31 seeks durante o download e 5 alternâncias Música↔Vídeo em buffering.
    #[test]
    #[ignore]
    fn live_qa_rapid_next_seek_storm_and_counterpart() {
        let r = rig();
        let tracks = radio(&r, 12);
        let ids: Vec<String> = tracks.iter().map(|t| t.video_id.clone()).collect();
        let before = ytdlp_processes();
        let mut events = r.p.subscribe();
        r.p.send(PlayerCmd::PlayTracks { tracks, start: 0, shuffle: false, playlist_id: None });
        for _ in 0..10 {
            r.p.send(PlayerCmd::Next);
        }
        std::thread::sleep(Duration::from_millis(600));
        let during = ytdlp_processes().saturating_sub(before);
        println!("yt-dlp simultâneos logo após 10× Próxima: {during}");
        assert!(during <= 2, "resoluções abandonadas deveriam ser abortadas ({during} yt-dlp)");
        wait("11ª faixa tocando", 45, &|| {
            r.p.engine().status().state == PlaybackState::Playing && r.p.view().index() == Some(10)
        });
        assert_eq!(r.p.view().current().map(|t| t.video_id.clone()), Some(ids[10].clone()));
        assert!(r.p.view().error.is_none(), "nenhum erro: {:?}", r.p.view().error);
        // "Próxima" nunca conta como fim natural (pedido pulado não vai para o pool).
        while let Ok(e) = events.try_recv() {
            assert!(!matches!(e, PlayerEvent::Finished(_)), "Finished num pulo: {e:?}");
        }

        // Tempestade de seek durante o download progressivo.
        let dur = r.p.engine().status().duration.unwrap_or(Duration::from_secs(150)).as_secs().max(80);
        let mut x = 17u64;
        for _ in 0..30 {
            x = x.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            r.p.send(PlayerCmd::SeekTo(Duration::from_secs((x >> 33) % (dur - 10))));
        }
        r.p.send(PlayerCmd::SeekTo(Duration::from_secs(60)));
        wait("posição final após 31 seeks", 20, &|| {
            let s = r.p.engine().status();
            s.state == PlaybackState::Playing && (60..70).contains(&s.position.as_secs())
        });

        // Música ↔ Vídeo durante o buffering: versão vinculada sintética (a 12ª faixa).
        let other = r.p.view().queue.items[11].clone();
        let cp = Counterpart { track: other, segments: vec![Segment { primary_ms: 0, counterpart_ms: 0, duration_ms: 600_000 }] };
        r.p.send(PlayerCmd::SetCounterpart { video_id: ids[10].clone(), counterpart: Box::new(cp) });
        r.p.send(PlayerCmd::PlayIndex(10));
        for _ in 0..5 {
            r.p.send(PlayerCmd::SwitchCounterpart);
        }
        // Número ímpar de alternâncias termina na versão vinculada, tocando.
        wait("versão vinculada tocando após 5 alternâncias em buffering", 45, &|| {
            let (loading, cur) = {
                let v = r.p.view();
                (v.loading, v.current().map(|t| t.video_id.clone()))
            };
            !loading && cur.as_deref() == Some(ids[11].as_str()) && r.p.engine().status().state == PlaybackState::Playing
        });
        std::thread::sleep(Duration::from_millis(1500));
        assert_eq!(r.p.view().current().map(|t| t.video_id.clone()), Some(ids[11].clone()), "estável");
        assert_eq!(r.p.engine().status().state, PlaybackState::Playing);
        r.p.engine().stop();
        let _ = std::fs::remove_dir_all(&r.dir);
    }

    /// URL do googlevideo recusada (403, como uma URL expirada durante uma pausa
    /// longa): o controlador resolve outra URL e toca, sem pular a faixa.
    #[test]
    #[ignore]
    fn live_qa_expired_url_recovers() {
        let r = rig();
        let vid = "jNQXAC9IVRw";
        let good = r.rt.block_on(r.resolver.resolve(vid, crate::models::AudioQuality::Medium, None)).expect("resolve");
        // Assinatura adulterada = 403 do googlevideo.
        let bad = good.url.replacen("sig=", "sig=AAAA", 1).replacen("&lsig=", "&lsig=AAAA", 1);
        assert_ne!(bad, good.url);
        let exp = crate::cache::url_cache::now_unix() + 3600;
        r.store.url_put(vid, &CachedStream { url: bad, ext: "m4a".into(), duration_ms: Some(19_000), expires_at: exp });
        let first = Track { video_id: vid.into(), title: vid.into(), ..Default::default() };
        let second = Track { video_id: "dQw4w9WgXcQ".into(), title: "segunda".into(), ..Default::default() };
        r.p.send(PlayerCmd::PlayTracks { tracks: vec![first, second], start: 0, shuffle: false, playlist_id: None });
        wait("tocando após recuperar a URL", 60, &|| r.p.engine().status().state == PlaybackState::Playing);
        assert_eq!(r.p.view().index(), Some(0), "a mesma faixa, sem pular");
        assert!(r.p.view().error.is_none(), "recuperação silenciosa: {:?}", r.p.view().error);
        let fresh = r.store.url_get(vid).map(|c| c.url).unwrap_or_default();
        assert!(!fresh.contains("sig=AAAA"), "URL ruim substituída no cache");
        r.p.engine().stop();
        let _ = std::fs::remove_dir_all(&r.dir);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// v1.3.5: com a reprodução automática desligada nada estende a fila —
    /// nem a continuação de um rádio já carregado.
    #[test]
    fn autoplay_off_never_extends_the_queue() {
        assert!(extend_allowed(true, 3, false, Repeat::Off));
        assert!(!extend_allowed(false, 0, false, Repeat::Off), "desligada: nem no fim da fila");
        assert!(!extend_allowed(false, 3, false, Repeat::One));
        assert!(!extend_allowed(true, 4, false, Repeat::Off), "ainda sobram faixas");
        assert!(!extend_allowed(true, 0, true, Repeat::Off), "já buscando");
        assert!(!extend_allowed(true, 0, false, Repeat::All), "repetir a fila não estende");
    }

    #[test]
    fn preload_starts_twenty_seconds_before_the_end() {
        let s = Duration::from_secs;
        assert!(!in_preload_window(true, s(10), Some(s(200))), "início da faixa: não pré-carrega");
        assert!(!in_preload_window(true, s(179), Some(s(200))), "faltam 21 s");
        assert!(in_preload_window(true, s(180), Some(s(200))), "faltam 20 s");
        assert!(in_preload_window(true, s(0), Some(s(15))), "faixa curta: já");
        assert!(in_preload_window(true, s(0), None), "duração desconhecida: já");
        assert!(!in_preload_window(false, s(195), Some(s(200))), "motor ainda na faixa anterior");
    }
}
