//! Controlador de fila/reprodução. Roda como tarefa tokio (independente da UI),
//! então a fila avança, o rádio se estende e a próxima faixa é pré-carregada
//! mesmo com a janela minimizada e sem nenhum repaint.
//!
//! Comportamento igual ao site:
//! - Álbum, playlist e fila escolhidos tocam inteiros, do início ao fim (inclusive
//!   o resto que chega por continuação), com ou sem reprodução automática.
//! - Reprodução automática (v1.4.1: só isto): a faixa avulsa inicia o rádio dela
//!   (`RDAMVM<id>`) e a fila cresce sozinha pela continuação do rádio e, ao fim de
//!   álbuns/playlists, pelo automix. Desligada, o player para no fim da fila.
//! - Chips de refinamento trocam as próximas faixas; aleatório/repetir.
//! - Alternância Música ↔ Vídeo mantendo a posição (`segmentMap`).
//! - Ordem de origem: arquivo offline → URL em cache → yt-dlp.
//! - Normalização por faixa (`loudness`) e telemetria `stats/playback|watchtime`.
//!
//! Ponto de extensão: [`PlayerHandle::subscribe`] entrega [`PlayerEvent`]s
//! (faixa atual, parada) para módulos como scrobbling ou Discord RPC.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use tokio::sync::broadcast;
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};

use super::engine::{normalization_gain, AudioEngine, AudioEvent, MediaSource};
use super::failure::{self, Failure};
use super::queue::{Queue, Repeat};
use super::PlaybackState;
use super::resolver::Resolver;
use super::stream::Renew;
use crate::api::innertube::client::new_cpn;
use crate::api::innertube::InnerTube;
use crate::models::{
    Continuation, Counterpart, ItemKind, MediaItem, PageChunk, PlayTarget, PlayerMeta, QueueChip, SavedPlayer, Settings, Track,
    WatchQueue,
};
use crate::offline::Offline;
use crate::util::net::{self, NetIssue};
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

/// v2.0: fade-out antes de o timer de desligamento pausar (num horário ou no fim
/// da faixa). Cancelar/adiar o timer volta o volume em [`SLEEP_FADE_UNDO_SECS`].
pub const SLEEP_FADE: Duration = Duration::from_secs(8);
const SLEEP_FADE_UNDO_SECS: f32 = 0.6;

/// v2.0: "Desfazer" depois de um clique substituir a fila (álbum, música, playlist,
/// rádio): o estado anterior fica guardado por este tempo (um nível só).
pub const UNDO_TTL: Duration = Duration::from_secs(20);
/// Fila anterior maior que isto não é guardada (memória com limite claro).
const UNDO_MAX_TRACKS: usize = 5000;

/// v2.0 (inspetor de áudio): de onde a faixa veio e como foi preparada. Só fatos
/// que o app conhece — nunca URL, caminho, cookie ou token.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TechInfo {
    pub origin: Origin,
    /// itag do YouTube do formato tocado (lido da URL do stream, que não é guardada).
    pub itag: Option<u32>,
    /// Contêiner (`webm`, `m4a`, `flac`, `mp3`…).
    pub container: Option<String>,
    /// Taxa média do arquivo (kbps): tamanho × 8 ÷ duração.
    pub bitrate_kbps: Option<u32>,
    /// Loudness integrada usada na normalização (LUFS) e de onde ela veio.
    pub loudness: Option<f32>,
    pub loudness_source: &'static str,
    /// Ganho de normalização aplicado (dB; 0 = nenhum).
    pub gain_db: f32,
    pub normalize: bool,
}

/// Origem do áudio da faixa.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Origin {
    #[default]
    Streaming,
    /// Plano B: AAC-LC (itag 140) porque o formato escolhido não abriu.
    Fallback,
    Offline,
    PcFile,
}

impl Origin {
    pub fn label(self) -> &'static str {
        match self {
            Origin::Streaming => "Streaming",
            Origin::Fallback => "Streaming (plano B AAC-LC)",
            Origin::Offline => "Download offline",
            Origin::PcFile => "Arquivo do PC",
        }
    }
}

/// itag e taxa média (kbps) de uma URL de stream do googlevideo (`itag`, `clen`,
/// `dur`). Só os números saem daqui; a URL assinada nunca é guardada nem registrada.
pub fn stream_facts(url: &str) -> (Option<u32>, Option<u32>) {
    let Ok(u) = reqwest::Url::parse(url) else { return (None, None) };
    let (mut itag, mut clen, mut dur) = (None, None, None);
    for (k, v) in u.query_pairs() {
        match k.as_ref() {
            "itag" => itag = v.parse::<u32>().ok().filter(|n| *n > 0 && *n < 10_000),
            "clen" => clen = v.parse::<u64>().ok(),
            "dur" => dur = v.parse::<f64>().ok().filter(|d| d.is_finite() && *d > 0.0),
            _ => {}
        }
    }
    (itag, kbps(clen, dur))
}

/// Tamanho (bytes) e duração (s) → kbps; nada se faltar um dos dois.
fn kbps(bytes: Option<u64>, secs: Option<f64>) -> Option<u32> {
    let (b, s) = (bytes?, secs?);
    (b > 0 && s >= 1.0).then(|| (b as f64 * 8.0 / s / 1000.0).round().min(100_000.0) as u32)
}

/// Extensão do arquivo como contêiner (minúscula, curta).
fn extension_of(path: &std::path::Path) -> Option<String> {
    path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).filter(|e| e.len() <= 8)
}

/// Ganho linear → dB (0 para ganho unitário ou inválido).
fn gain_db(g: f32) -> f32 {
    if g.is_finite() && g > 0.0 {
        20.0 * g.log10()
    } else {
        0.0
    }
}

/// Fila guardada para o "Desfazer" (sem pedidos do Song Request).
struct UndoSnapshot {
    queue: Queue,
    playlist_id: Option<String>,
    position: Duration,
    playing: bool,
    continuation: Option<String>,
    list_continuation: Option<String>,
    rest: Option<Continuation>,
    collection_shuffle: bool,
    automix: Option<PlayTarget>,
    automix_from: Option<String>,
    at: Instant,
}

/// Aviso de fila substituída que a UI mostra com "Desfazer".
#[derive(Debug, Clone, PartialEq)]
pub struct UndoOffer {
    /// Muda a cada substituição (a UI mostra um aviso novo por número).
    pub seq: u64,
    /// Faixas da fila anterior.
    pub tracks: usize,
    pub until: Instant,
}

/// Fila sem os itens do Song Request (pedidos do chat, pool, reserva): eles são do
/// provedor, já podem ter sido concluídos no serviço e nunca voltam por um "Desfazer".
/// A atual, se era um pedido, dá lugar à faixa seguinte da fila normal (do início).
/// Devolve a fila limpa e se a atual foi trocada; `None` se não sobra nada.
fn strip_requests(q: &Queue) -> Option<(Queue, bool)> {
    let mut out = q.clone();
    let cur = q.index;
    let kept: Vec<usize> = (0..q.items.len()).filter(|&i| q.items[i].request.is_none()).collect();
    if kept.is_empty() {
        return None;
    }
    let (index, moved) = match cur {
        Some(c) if q.items.get(c).is_some_and(|t| t.request.is_none()) => (kept.iter().position(|&i| i == c), false),
        Some(c) => (kept.iter().position(|&i| i > c).or(Some(kept.len() - 1)), true),
        None => (None, false),
    };
    let items: Vec<Track> = kept.iter().map(|&i| q.items[i].clone()).collect();
    let unshuffled = q.unshuffled().map(|u| u.iter().filter(|t| t.request.is_none()).cloned().collect::<Vec<_>>());
    out.restore(items, index, unshuffled, q.repeat);
    Some((out, moved))
}

/// Timer de desligamento: pausa num horário ou ao fim da faixa atual.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SleepTimer {
    At(Instant),
    EndOfTrack,
}

/// Falhas que não são "vídeo indisponível" (recusa do YouTube, formato que não abre)
/// sem nenhuma faixa tocar entre elas: param o player com aviso em vez de seguir
/// tentando a fila (v1.5: nada de rajada de yt-dlp — com o YouTube recusando tudo,
/// insistir só prolonga o bloqueio).
const MAX_FAIL_STREAK: usize = 3;
/// v2.1.1: faixas puladas em sequência (removidas, privadas, bloqueadas…) antes de
/// desistir. Até a 2.1.0 eram as mesmas 3 de cima: três removidas seguidas numa
/// playlist antiga paravam a música. O teto só existe para um rádio sem fim.
const MAX_SKIPPED: usize = 30;
/// v2.1.1: com a rede fora, espera crescente entre duas sondagens (s; a última repete).
const NET_BACKOFF: [u64; 5] = [2, 4, 8, 15, 30];
/// Rede fora por mais que isto: para de vez (o play retoma da mesma posição).
const NET_GIVE_UP: Duration = Duration::from_secs(3600);
/// A sonda responde mas **esta** faixa não baixa: depois destas tentativas sem avançar,
/// segue para a próxima (um servidor de mídia fora do ar não é a internet).
const NET_TRIES: u32 = 3;
/// Sondas sem resposta entre duas tentativas às cegas (a sonda pode estar bloqueada).
const NET_BLIND_EVERY: u32 = 6;
/// Novas tentativas de uma pré-carga que falhou (antes: uma por segundo até o fim da
/// faixa, sempre com a mesma URL recusada) e a espera entre elas.
const PRELOAD_TRIES: u32 = 3;
const PRELOAD_RETRY: Duration = Duration::from_secs(3);
/// Uma faixa indisponível (removida, privada, bloqueada na região, extração
/// impossível) não volta à fila do player por este tempo, mesmo que alguém
/// (o Song Request) a reenvie a cada ciclo.
const UNAVAILABLE_TTL: Duration = Duration::from_secs(30 * 60);
/// Recusa ou rede: nova tentativa do mesmo pedido só depois disto (dobra a cada
/// falha seguida, até [`UNAVAILABLE_TTL`]).
const TRANSIENT_TTL: Duration = Duration::from_secs(120);
/// Falhas lembradas ([`FailedTrack`]).
const FAILED_CAP: usize = 64;
/// 2.0.2: pré-cargas descartadas lembradas ([`Orphan`]).
const ORPHANS_CAP: usize = 4;

/// 2.0.2: identidade de um item da fila: videoId + id do pedido do Song Request
/// (o mesmo vídeo pedido duas vezes são dois itens).
type TrackKey = (String, Option<String>);

fn track_key(t: &Track) -> TrackKey {
    (t.video_id.clone(), t.request.as_ref().map(|r| r.id.clone()))
}

/// Faixa que falhou há pouco.
struct FailedTrack {
    video_id: String,
    at: Instant,
    /// Erro da própria faixa ([`Failure::is_unavailable`]).
    unavailable: bool,
    /// Falhas seguidas (sem tocar entre elas).
    times: u32,
}

impl FailedTrack {
    fn ttl(&self) -> Duration {
        if self.unavailable {
            UNAVAILABLE_TTL
        } else {
            (TRANSIENT_TTL * 2u32.pow(self.times.saturating_sub(1).min(4))).min(UNAVAILABLE_TTL)
        }
    }

    fn active(&self) -> bool {
        self.at.elapsed() < self.ttl()
    }
}

/// v2.1.1: rede fora. A faixa fica onde está (índice e posição) e o controlador sonda
/// a conexão até ela voltar — antes, 30 s sem rede pulavam três músicas e paravam o
/// player até alguém perceber.
#[derive(Default)]
struct Net {
    wait: Option<NetWait>,
    /// Começo da queda (sobrevive às tentativas até uma faixa soar).
    since: Option<Instant>,
    /// Sondagens sem resposta desde então.
    misses: u32,
    /// A faixa que falhou com a rede respondendo: (item, vezes, posição).
    tries: Option<(TrackKey, u32, Duration)>,
    /// Muda a cada espera: resposta de sonda antiga é ignorada.
    epoch: u64,
}

struct NetWait {
    next: Instant,
    probing: bool,
}

/// v2.1.1: espera pela rede mostrada pela UI.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Waiting {
    pub issue: NetIssue,
    pub since: Instant,
}

/// Páginas seguidas do resto de uma coleção sem nenhuma faixa nova (todas já na
/// fila) antes de parar de pedir a seguinte na hora (a próxima troca de faixa tenta de novo).
const COLLECTION_DRY_MAX: u8 = 3;

/// Playlist do `next` que é uma coleção fechada — álbum (`OLAK5uy_…`), playlist
/// (`PL…`, `LM`…) ou playlist curada (`RDCLAK…`, paginada como rádio mas que termina
/// no fim dela) —, cuja continuação é o resto da própria lista. Os demais `RD…`
/// são rádios/mixes infinitos: continuação = recomendação.
fn is_collection(playlist_id: &str) -> bool {
    !playlist_id.starts_with("RD") || playlist_id.starts_with("RDCLAK")
}

/// Álbum (`OLAK5uy_…`, a playlist que o `next` usa para os álbuns): transição
/// sempre gapless pura, mesmo com o crossfade nas playlists ligado (v1.5).
fn is_album(playlist_id: &str) -> bool {
    playlist_id.strip_prefix("VL").unwrap_or(playlist_id).starts_with("OLAK5uy_")
}

/// Crossfade da próxima transição (pura, testada sem motor): só com
/// `secs` > 0 e nunca com "repetir faixa"; no aleatório e no rádio/mix (`RD…`,
/// como desde a v1.2) e, com `playlists`, nas playlists em ordem (`PL…`, `LM`,
/// `VL…`) — nunca num álbum, nem na fila avulsa sem playlist de origem.
fn crossfade_secs_for(secs: u8, playlists: bool, playlist_id: Option<&str>, shuffled: bool, repeat: Repeat) -> u8 {
    let secs = secs.min(crate::models::MAX_CROSSFADE_SECS);
    if secs == 0 || repeat == Repeat::One {
        return 0;
    }
    let radio = playlist_id.is_some_and(|p| p.starts_with("RD"));
    let playlist = playlists && playlist_id.is_some_and(|p| !p.is_empty() && !is_album(p));
    if shuffled || radio || playlist {
        secs
    } else {
        0
    }
}

/// O "play" de um item carrega a fila do `next`? Álbum/playlist/mix (o "play" do
/// cartão pode trazer o `videoId` da 1ª faixa junto da playlist): sempre, é a própria
/// lista. Música/vídeo/episódio avulso: só com a reprodução automática (o rádio dele).
fn item_loads_queue(kind: ItemKind, playlist_id: Option<&str>, autoplay: bool) -> bool {
    autoplay || (!matches!(kind, ItemKind::Song | ItemKind::Video | ItemKind::Episode) && playlist_id.is_some())
}

/// Origens de mais faixas guardadas pelo controlador.
#[derive(Clone, Copy, Default)]
struct Sources {
    /// Resto da lista do `PlayTracks` que a página ainda não carregou (`browse`).
    rest: bool,
    /// Continuação da própria playlist/álbum no `next`.
    list: bool,
    /// Continuação do rádio/mix.
    radio: bool,
    automix: bool,
    /// Playlist de origem cujo automix ainda não foi descoberto.
    origin: bool,
    /// Fila só de pedidos do chat acabando (rádio do último pedido).
    seed: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Extend {
    Rest,
    List,
    Radio,
    Automix,
    Probe,
    Seed,
}

/// Próxima busca de faixas quando faltam [`EXTEND_WHEN_REMAINING`] ou menos (v1.4.1):
/// 1. o resto da própria coleção (página não carregada, continuação de playlist ou
///    álbum longo) — **sempre**, com ou sem reprodução automática e mesmo com
///    "repetir a fila": faz parte do que o usuário mandou tocar;
/// 2. recomendação (continuação do rádio, automix, descoberta do automix, rádio do
///    último pedido) — só com a reprodução automática ligada e sem "repetir a fila".
fn extend_kind(autoplay: bool, remaining: usize, busy: bool, repeat: Repeat, s: Sources) -> Option<Extend> {
    if busy || remaining > EXTEND_WHEN_REMAINING {
        return None;
    }
    if s.rest {
        return Some(Extend::Rest);
    }
    if s.list {
        return Some(Extend::List);
    }
    if !autoplay || repeat == Repeat::All {
        return None;
    }
    [(s.radio, Extend::Radio), (s.automix, Extend::Automix), (s.origin, Extend::Probe), (s.seed, Extend::Seed)]
        .into_iter()
        .find_map(|(on, kind)| on.then_some(kind))
}

/// Comandos de fila enviados pela UI.
pub enum PlayerCmd {
    /// Card/linha clicada: álbum/playlist/mix -> a lista inteira do `next`, sempre;
    /// música avulsa -> só ela, mais o rádio dela com a reprodução automática.
    PlayItem(Box<MediaItem>),
    /// Botões Reproduzir/Aleatório/Rádio de cabeçalhos e "Iniciar rádio".
    PlayTarget(PlayTarget),
    /// Lista já carregada (álbum, playlist, curtidas, histórico, downloads).
    /// `playlist_id`: origem, usada para buscar o automix ao fim da lista.
    PlayTracks { tracks: Vec<Track>, start: usize, shuffle: bool, playlist_id: Option<String> },
    /// v1.4.1: continuação (`browse`) das faixas que a página ainda não carregou,
    /// mandada logo depois do `PlayTracks` da lista inteira dela (playlist com mais
    /// de 100 faixas): o resto entra no fim quando a fila chega perto do fim, com ou
    /// sem reprodução automática.
    CollectionRest(Continuation),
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
    /// `switch` (v2.1.4, modo Vídeo): troca já, se ela ainda for a faixa atual. Conferido
    /// aqui, junto com a fila: a resposta atrasada de uma faixa nunca mexe na seguinte.
    SetCounterpart { video_id: String, counterpart: Box<Counterpart>, switch: bool },
    /// v2.1.5: o YouTube diz que esta faixa já é um vídeo (o histórico local e os downloads
    /// não guardam isso): o modo Vídeo toca a imagem dela mesma.
    IsVideo(String),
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
    /// v2.0: volta a fila substituída pelo último clique ([`UNDO_TTL`]); a UI
    /// chama `sr_leave_for_catalog` antes, como em toda reprodução do catálogo.
    UndoQueue,
    /// Pré-resolução especulativa (só a URL, sem baixar) das primeiras faixas de
    /// um álbum/playlist aberto: o clique em "Reproduzir" não espera o yt-dlp.
    Prewarm(Vec<String>),
    /// Cursor parado ~300 ms sobre uma música (intenção de clique): resolve já,
    /// sem a espera do `Prewarm`. Uma especulação por vez (a nova cancela a anterior).
    HoverPrewarm(String),
}

impl PlayerCmd {
    /// O usuário mandou tocar alguma coisa (e não o provedor de pedidos, sozinho).
    fn is_user_playback(&self) -> bool {
        matches!(
            self,
            PlayerCmd::PlayItem(_)
                | PlayerCmd::PlayTarget(_)
                | PlayerCmd::PlayTracks { .. }
                | PlayerCmd::PlayIndex(_)
                | PlayerCmd::Next
                | PlayerCmd::Prev
                | PlayerCmd::TogglePause
                | PlayerCmd::Play
                | PlayerCmd::SwitchCounterpart
                | PlayerCmd::UndoQueue
                | PlayerCmd::Restore(_)
        )
    }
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
    /// v1.5: a faixa não pôde tocar por um erro da própria faixa (removida,
    /// privada, bloqueada na região, extração impossível — já com o plano B AAC) e
    /// o player seguiu para a próxima. Nunca é `Finished` (não entra no pool do
    /// Nightbot); chega antes do `TrackChanged`/`Stopped` seguinte. Falha de rede
    /// não gera este evento.
    Unavailable(Box<Track>),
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
    /// (sequência, mensagem) — a UI mostra um aviso quando a sequência muda. É o texto
    /// final, em português: a UI não o traduz de novo (v2.1.1; `net::friendly` trocava
    /// "3 faixas seguidas não tocaram (… sem conexão)" por "sem conexão com a internet").
    pub error: Option<(u64, String)>,
    /// Posição restaurada da sessão anterior (aplicada no próximo play).
    pub resume_at: Option<Duration>,
    pub sleep: Option<SleepTimer>,
    /// Índice da próxima faixa já pré-carregada (diagnóstico/testes).
    pub preload_idx: Option<usize>,
    /// Espelho do controle de volume da UI (0..1), gravado com a fila.
    pub volume: f32,
    pub muted: bool,
    /// v2.0: ficha técnica da faixa atual (inspetor de áudio).
    pub tech: Option<TechInfo>,
    /// v2.0: fila substituída há pouco que ainda pode ser desfeita.
    pub undo: Option<UndoOffer>,
    /// v2.1.1: sem rede; o player retoma sozinho (a UI mostra a faixa de aviso).
    pub waiting: Option<Waiting>,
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
    tech: TechInfo,
}

enum Msg {
    Cmd(PlayerCmd),
    Resolved { id: u64, idx: usize, preload: bool, video_id: String, result: anyhow::Result<Prepared> },
    Meta { id: u64, meta: PlayerMeta },
    QueueLoaded { epoch: u64, anchor: Option<String>, result: anyhow::Result<WatchQueue> },
    MoreLoaded { epoch: u64, kind: MoreKind, result: anyhow::Result<WatchQueue> },
    /// Página seguinte do resto da lista de um `PlayTracks` ([`PlayerCmd::CollectionRest`]).
    RestLoaded { epoch: u64, result: anyhow::Result<PageChunk> },
    /// Metadados do `player` buscados junto com a pré-resolução.
    Prefetched { video_id: String, meta: PlayerMeta },
    /// v2.1.1: a pré-resolução da próxima descobriu que ela não existe mais.
    Dead { video_id: String, failure: Failure },
    /// v2.1.1: resposta da sonda de conexão.
    NetProbe { epoch: u64, ok: bool },
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum MoreKind {
    /// Resto da própria playlist/álbum (`nextContinuationData`, ou a continuação de
    /// uma playlist curada `RDCLAK…`): acrescenta, com ou sem reprodução automática.
    List,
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
        let (handle, ctl, rx, ev_rx) = Self::build(rt, api, resolver, offline, settings, repaint);
        rt.spawn(ctl.run(rx, ev_rx));
        handle
    }

    /// Monta o controlador sem iniciar o laço (os testes o conduzem à mão).
    fn build(
        rt: &tokio::runtime::Handle,
        api: Arc<InnerTube>,
        resolver: Arc<Resolver>,
        offline: Arc<Offline>,
        settings: Settings,
        repaint: Repaint,
    ) -> (Self, Ctl, UnboundedReceiver<Msg>, UnboundedReceiver<AudioEvent>) {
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
        engine.set_pause_on_device_loss(settings.pause_on_device_loss);
        engine.set_channels(settings.balance_fraction(), settings.mono);
        engine.set_preserve_pitch(settings.preserve_pitch);
        resolver.set_want_video(settings.video_enabled);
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
            orphans: VecDeque::new(),
            queue_epoch: 0,
            more_epoch: 0,
            run: Vec::new(),
            run_told: 0,
            net: Net::default(),
            preload_fail: None,
            failed: VecDeque::new(),
            removed_requests: VecDeque::new(),
            error_seq: 0,
            continuation: None,
            list_continuation: None,
            rest: None,
            collection_shuffle: false,
            collection_dry: 0,
            automix: None,
            automix_from: None,
            metas: HashMap::new(),
            pending_seek: None,
            hold: false,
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
            techs: HashMap::new(),
            undo: None,
            undo_seq: 0,
            sleep_fading: false,
            #[cfg(test)]
            fetches: Vec::new(),
        };
        (Self { tx, view, engine, events }, ctl, rx, ev_rx)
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

    /// v2.1.1: estado para quem mostra o player fora do app (SMTC, barra de tarefas, OBS,
    /// Discord): esperando a rede, a música está **pausada** onde parou — o motor diria
    /// "parado em 0:00" e o overlay sumiria com a faixa ainda na vez.
    pub fn public_status(&self) -> super::engine::Status {
        let mut st = self.engine.status();
        if st.state == PlaybackState::Stopped {
            let v = self.view();
            if v.waiting.is_some() {
                st.state = PlaybackState::Paused;
                st.position = v.resume_at.unwrap_or_default();
            }
        }
        st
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
    /// v1.8.0: a pré-carga toca do disco (download offline ou arquivo do PC). Antes
    /// só o caminho sem pré-carga atualizava `PlayerView::local`: a transição
    /// gapless/crossfade zerava o selo "Offline" e a "Próxima" com a pré-carga
    /// pronta herdava o selo da faixa anterior.
    local: bool,
    /// 2.0.0: duração conhecida da faixa pré-carregada (a "Próxima" pelo caminho
    /// rápido a publica na hora, em vez de manter a da anterior).
    hint: Option<Duration>,
    /// 2.0.2: qual item da fila foi pré-carregado (o índice muda quando a fila mexe).
    key: TrackKey,
    /// 2.0.2: crossfade pedido ao motor junto com a pré-carga (pronta).
    crossfade: Duration,
}

impl PreloadSlot {
    fn new(id: u64, idx: usize, track: &Track) -> Self {
        Self { id, idx, ready: false, local: false, hint: None, key: track_key(track), crossfade: Duration::ZERO }
    }
}

/// 2.0.2: pré-carga já entregue ao motor e descartada depois por `reset_preload`
/// (a fila mudou). Nos últimos ~3 s da faixa o decodificador já pode estar nela —
/// ele chega ao fim do arquivo antes de a saída tocar os blocos que tem na fila
/// (32 × ~85 ms) — e aí o `ClearPreload` não alcança mais. Antes o `Started` dela
/// era ignorado: o som ia para a faixa seguinte e a UI, o SMTC e o OBS continuavam
/// na anterior (e o `Finished` dela também se perdia). Vale até o motor trocar de
/// faixa por comando (`load`/`stop`/`play_preloaded`).
struct Orphan {
    id: u64,
    key: TrackKey,
    local: bool,
    tech: Option<TechInfo>,
    meta: Option<PlayerMeta>,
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
    /// 2.0.2: pré-cargas descartadas que o motor ainda pode começar ([`Orphan`]).
    orphans: VecDeque<Orphan>,
    /// Muda a cada fila nova: respostas antigas são descartadas.
    queue_epoch: u64,
    /// Muda a cada pedido de "mais faixas" (chip/continuação/automix).
    more_epoch: u64,
    /// v2.1.1: faixas que não tocaram desde a última que tocou (ou desde o último
    /// comando do usuário), com o motivo; `run_told` = quantas já foram avisadas.
    run: Vec<(TrackKey, Failure)>,
    run_told: usize,
    net: Net,
    /// v2.1.1: pré-carga que falhou: (item, tentativas, quando pode de novo).
    preload_fail: Option<(TrackKey, u32, Instant)>,
    /// Faixas que falharam há pouco: não voltam à fila pelo `Requests`/`PlayRequest`
    /// enquanto valem (trava contra loop).
    failed: VecDeque<FailedTrack>,
    /// Pedidos (id do pedido) removidos da fila pelo usuário: um ciclo do provedor
    /// já em voo não os recoloca (v1.5).
    removed_requests: VecDeque<(String, Instant)>,
    error_seq: u64,
    /// Continuação do rádio/mix (recomendação: só com a reprodução automática).
    continuation: Option<String>,
    /// Continuação da própria playlist/álbum (sempre). Fica guardada até a página
    /// chegar: falha de rede tenta de novo na próxima troca de faixa.
    list_continuation: Option<String>,
    /// Resto da lista de um `PlayTracks` que a página não tinha carregado (sempre).
    rest: Option<Continuation>,
    /// O `PlayTracks` veio do "Aleatório": o resto entra embaralhado também.
    collection_shuffle: bool,
    /// Páginas seguidas do resto da coleção sem faixa nova ([`COLLECTION_DRY_MAX`]).
    collection_dry: u8,
    automix: Option<PlayTarget>,
    automix_from: Option<String>,
    /// Metadados do `player` por slot (atual e pré-carregado).
    metas: HashMap<u64, PlayerMeta>,
    /// Posição a aplicar quando o slot começar (troca Música ↔ Vídeo).
    pending_seek: Option<(u64, Duration)>,
    /// v2.1.4: a faixa em carregamento é a outra versão de uma que estava pausada: abre pausada.
    hold: bool,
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
    /// v2.0: ficha técnica por slot (atual e pré-carga), publicada quando ele começa.
    techs: HashMap<u64, TechInfo>,
    /// v2.0: fila anterior à última substituição ("Desfazer").
    undo: Option<Box<UndoSnapshot>>,
    undo_seq: u64,
    /// v2.0: o fade do timer de desligamento está em andamento.
    sleep_fading: bool,
    /// Buscas de fila pedidas à API, em ordem (os testes não rodam as tarefas).
    #[cfg(test)]
    fetches: Vec<String>,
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
                self.cancel_wait();
                self.engine.pause();
                self.set_sleep(None);
                return true;
            }
        }
        self.sleep_fade();
        let undo_expired = self.view().undo.as_ref().is_some_and(|u| Instant::now() >= u.until);
        if undo_expired {
            self.undo = None;
            self.view().undo = None;
            return true;
        }
        self.probe_network();
        if self.current.is_some() && self.engine.status().state == PlaybackState::Playing {
            if self.preload.is_none() {
                self.preload_next();
            }
            self.warm_next();
        }
        false
    }

    /// v2.0: o timer está a menos de [`SLEEP_FADE`] de pausar → fade-out até lá
    /// (no tempo real: com velocidade 2×, o fim da faixa chega na metade do tempo).
    /// Timer cancelado, adiado ou seek para trás → o volume volta.
    fn sleep_fade(&mut self) {
        let left = match self.sleep {
            Some(SleepTimer::At(at)) => Some(at.saturating_duration_since(Instant::now())),
            Some(SleepTimer::EndOfTrack) => {
                let st = self.engine.status();
                let playing = self.current.is_some_and(|c| c.id == st.track) && st.state == PlaybackState::Playing;
                let speed = self.engine.speed().max(0.1) as f64;
                st.duration
                    .filter(|_| playing)
                    .map(|d| Duration::from_secs_f64(d.saturating_sub(st.position).as_secs_f64() / speed))
            }
            None => None,
        };
        match left.filter(|l| *l <= SLEEP_FADE) {
            Some(l) if !self.sleep_fading => {
                self.sleep_fading = true;
                self.engine.fade_to(0.0, l.as_secs_f32().max(0.05));
            }
            None if self.sleep_fading => {
                self.sleep_fading = false;
                self.engine.fade_to(1.0, SLEEP_FADE_UNDO_SECS);
            }
            _ => {}
        }
    }

    fn set_sleep(&mut self, t: Option<SleepTimer>) {
        self.sleep = t;
        self.view().sleep = t;
        if t.is_none() && self.sleep_fading {
            // Timer cumprido (já pausou/parou: a volta é imediata, nada soa) ou cancelado.
            self.sleep_fading = false;
            self.engine.fade_to(1.0, SLEEP_FADE_UNDO_SECS);
        }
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
        let next = self.next_playable(true).filter(|&n| n != cur.idx).and_then(|n| self.view().queue.items.get(n).cloned());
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
        // 2.0.0: e o loudness dela (sem ele, a "Próxima" manual antes da pré-carga
        // esperava a ida ao `player` com a URL já pronta).
        let want_lufs = self.settings.normalize && self.resolver.known_loudness(&track.video_id).is_none() && !self.prefetched.contains_key(&track.video_id);
        let (api, tx) = (self.api.clone(), self.tx.clone());
        tokio::spawn(async move {
            let meta = async {
                if want_lufs {
                    tokio::time::timeout(META_TIMEOUT * 2, api.player_meta(&track.video_id)).await.ok().and_then(Result::ok)
                } else {
                    None
                }
            };
            let (resolved, meta) = tokio::join!(resolver.resolve_ahead(api.http(), &track.video_id, quality, session.as_deref()), meta);
            match resolved {
                Ok(_) => tracing::debug!("URL da próxima aquecida"),
                Err(e) => report_dead(&tx, &track.video_id, &e),
            }
            if let Some(meta) = meta {
                resolver.remember_loudness(&track.video_id, meta.loudness_lufs);
                let _ = tx.send(Msg::Prefetched { video_id: track.video_id.clone(), meta });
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
            self.hold = false;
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
        self.stop_engine();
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
            Msg::RestLoaded { epoch, result } => self.on_rest(epoch, result),
            Msg::Prefetched { video_id, meta } => {
                self.prefetched.retain(|_, (_, at)| at.elapsed() < PREFETCH_TTL);
                if self.prefetched.len() >= PREFETCH_CAP {
                    if let Some(oldest) = self.prefetched.iter().min_by_key(|(_, (_, at))| *at).map(|(k, _)| k.clone()) {
                        self.prefetched.remove(&oldest);
                    }
                }
                self.prefetched.insert(video_id, (meta, Instant::now()));
            }
            Msg::Dead { video_id, failure } => self.on_dead(&video_id, failure),
            Msg::NetProbe { epoch, ok } => self.on_probe(epoch, ok),
        }
    }

    fn on_cmd(&mut self, cmd: PlayerCmd) {
        let was_waiting = self.net.wait.is_some();
        if cmd.is_user_playback() {
            // Escolha do usuário: as falhas de antes não contam contra ela (na 2.1.0 o
            // contador só zerava quando uma faixa tocava: depois da parada, uma única
            // falha parava tudo de novo, até reiniciar o app).
            if matches!(cmd, PlayerCmd::Next) {
                self.tell_run("Pulei para a próxima que toca");
            }
            self.clear_run();
            self.cancel_wait();
            self.net = Net { epoch: self.net.epoch + 1, ..Net::default() };
        }
        match cmd {
            PlayerCmd::PlayItem(item) => self.play_item(*item),
            PlayerCmd::PlayIndex(i) => self.play_index(i),
            PlayerCmd::PlayTarget(t) => self.play_target(t),
            PlayerCmd::PlayTracks { tracks, start, shuffle, playlist_id } => {
                self.play_tracks(tracks, start, shuffle, playlist_id)
            }
            PlayerCmd::CollectionRest(c) => {
                self.rest = Some(c);
                self.maybe_extend();
            }
            PlayerCmd::PlayNext(t) => self.insert_track(*t, true),
            PlayerCmd::Enqueue(t) => self.insert_track(*t, false),
            PlayerCmd::Remove(i) => {
                let req = self.view().queue.items.get(i).and_then(|t| t.request.as_ref()).map(|r| r.id.clone());
                if self.view().queue.remove(i) {
                    if let Some(id) = req {
                        // O provedor pode estar no meio de um ciclo que ainda o lista:
                        // o `Requests` desse ciclo não o traz de volta.
                        if self.removed_requests.len() >= FAILED_CAP {
                            self.removed_requests.pop_front();
                        }
                        self.removed_requests.push_back((id, Instant::now()));
                    }
                    self.after_reorder();
                }
            }
            PlayerCmd::Move { from, to } => {
                if self.view().queue.move_item(from, to) {
                    self.after_reorder();
                }
            }
            PlayerCmd::Next => {
                // v2.1.1: passa por cima das que se sabe que não tocam; só sobraram
                // elas = tenta a seguinte assim mesmo (o clique nunca fica sem efeito).
                let playable = self.next_playable(false);
                let (next, request_last) = {
                    let v = self.view();
                    (playable.or_else(|| v.queue.manual_next()), v.current().is_some_and(|t| t.request.is_some()))
                };
                match next {
                    Some(i) => self.play_index(i),
                    // v1.8.0: "Pular", "Pular e remover do pool", "Bloquear…" e a
                    // tecla de mídia no **último** item de Song Request (pedido, pool
                    // ou reserva) não faziam nada: a música seguia até o fim e, sendo
                    // pedido do chat, entrava no pool pelo fim natural. Agora é o fim
                    // da fila sem `Finished` (`Stopped` conclui o pedido no serviço) e
                    // o próximo pedido/sorteado entregue começa sozinho (`ended`).
                    None if request_last => self.end_queue(),
                    None => {}
                }
            }
            PlayerCmd::Prev => {
                let pos = self.engine.status().position;
                let prev = self.view().queue.manual_prev();
                match prev {
                    Some(i) if pos < Duration::from_secs(3) => self.play_index(i),
                    // Estava esperando a rede: não há o que rebobinar, tenta agora.
                    _ if was_waiting => {
                        self.view().resume_at = None;
                        self.resume_stopped();
                    }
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
                if !self.keep_preload() {
                    self.reset_preload();
                }
                self.preload_next();
            }
            PlayerCmd::QueueChip(i) => self.apply_chip(i),
            PlayerCmd::SwitchCounterpart => self.switch_counterpart(),
            PlayerCmd::SetCounterpart { video_id, counterpart, switch } => {
                let current = {
                    let mut v = self.view();
                    // A mesma música pode estar duas vezes na fila.
                    for t in v.queue.items.iter_mut().filter(|t| t.video_id == video_id && t.counterpart.is_none()) {
                        t.counterpart = Some(counterpart.clone());
                    }
                    v.current().is_some_and(|t| t.video_id == video_id)
                };
                if switch && current {
                    self.switch_counterpart();
                }
            }
            PlayerCmd::IsVideo(id) => self.view().queue.items.iter_mut().filter(|t| t.video_id == id).for_each(|t| t.is_video = true),
            PlayerCmd::Settings(s) => {
                let s = *s;
                self.engine.set_device(&s.audio_device);
                self.engine.set_eq(s.eq);
                self.engine.set_reconnect(s.reconnect_secs);
                self.engine.set_pause_on_device_loss(s.pause_on_device_loss);
                self.engine.set_channels(s.balance_fraction(), s.mono);
                self.engine.set_preserve_pitch(s.preserve_pitch);
                self.resolver.set_want_video(s.video_enabled);
                if self.engine.ducked() {
                    // "Modo Falar" ligado com outra porcentagem: vale já.
                    self.engine.set_duck(Some(s.duck_factor()));
                }
                let autoplay_on = s.autoplay && !self.settings.autoplay;
                if s.crossfade_secs != self.settings.crossfade_secs || s.crossfade_playlists != self.settings.crossfade_playlists {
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
            PlayerCmd::Pause => {
                // Esperando a rede: pausar = não voltar a tocar sozinho.
                self.cancel_wait();
                self.engine.pause();
            }
            PlayerCmd::Stop => {
                self.cancel_wait();
                self.end_telemetry(self.engine.status().position.as_secs_f64(), false);
                self.reset_preload();
                // A faixa escolhida ainda resolvendo também para (antes, a resolução em
                // voo terminava e ela começava — ou, se falhava, o `fail` seguia para a
                // próxima). O índice fica nela: o próximo play a retoma.
                if let Some(t) = self.resolve_task.take() {
                    t.abort();
                }
                self.loading = None;
                self.pending_seek = None;
                self.stop_engine();
                self.current = None;
                {
                    let mut v = self.view();
                    v.resume_at = None;
                    v.loading = false;
                }
                let _ = self.events.send(PlayerEvent::Stopped);
            }
            PlayerCmd::SeekBy(ms) => {
                let st = self.engine.status();
                let pos = st.position.as_millis() as i64 + ms;
                let max = st.duration.map_or(i64::MAX, |d| d.as_millis() as i64 - 500).max(0);
                self.engine.seek(Duration::from_millis(pos.clamp(0, max) as u64));
                self.sleep_fade();
            }
            PlayerCmd::SeekTo(pos) => {
                self.engine.seek(pos);
                self.sleep_fade();
            }
            PlayerCmd::Restore(saved) => self.restore(*saved),
            PlayerCmd::UndoQueue => self.undo_queue(),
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
        // 2.0.0: com a URL em cache mas o loudness desconhecido (normalização ligada), o
        // clique ainda esperaria o `player`: entra também.
        let need_lufs = |v: &str| self.settings.normalize && self.resolver.known_loudness(v).is_none() && !self.prefetched.contains_key(v);
        let ids: Vec<String> = ids
            .into_iter()
            .filter(|v| crate::util::validate::is_video_id(v))
            .filter(|v| !self.offline.is_downloaded(v) && (!self.resolver.is_cached(v, quality) || need_lufs(v)))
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
                let (resolved, meta) = tokio::join!(resolver.resolve_ahead(api.http(), &id, quality, session.as_deref()), meta);
                match resolved {
                    Ok(_) => tracing::debug!("pré-resolução especulativa em {:.1} s", t0.elapsed().as_secs_f32()),
                    Err(e) => report_dead(&tx, &id, &e),
                }
                if let Some(meta) = meta {
                    resolver.remember_loudness(&id, meta.loudness_lufs);
                    let _ = tx.send(Msg::Prefetched { video_id: id, meta });
                }
            }
        });
        self.prewarm_task = Some(task.abort_handle());
    }

    /// A próxima da fila (rádio/fila recém-carregada) sem esperar os 5 s do [`Self::warm_next`].
    fn prewarm_upcoming(&mut self) {
        let playable = self.next_playable(true);
        let next = {
            let v = self.view();
            playable.filter(|&n| Some(n) != v.queue.index).and_then(|n| v.queue.items.get(n)).map(|t| t.video_id.clone())
        };
        if let Some(id) = next {
            self.warmed = Some(id.clone());
            self.prewarm(vec![id], PREWARM_DELAY);
        }
    }

    /// Crossfade da transição para `next` ([`crossfade_secs_for`]): aleatório,
    /// rádio/mix e (opção) playlists em ordem; álbuns sempre gapless.
    fn crossfade_for(&self) -> Duration {
        let v = self.view();
        let secs = crossfade_secs_for(
            self.settings.crossfade_secs,
            self.settings.crossfade_playlists,
            v.playlist_id.as_deref().or(self.automix_from.as_deref()),
            v.queue.shuffled(),
            v.queue.repeat,
        );
        Duration::from_secs(secs as u64)
    }

    /// O pedido foi removido da fila pelo usuário há pouco?
    fn removed_request(&self, t: &Track) -> bool {
        t.request.as_ref().is_some_and(|r| self.removed_requests.iter().any(|(id, at)| *id == r.id && at.elapsed() < UNAVAILABLE_TTL))
    }

    /// A faixa falhou há pouco (indisponível: 30 min; rede: 2 min)?
    fn recently_failed(&self, video_id: &str) -> bool {
        self.failed.iter().any(|f| f.video_id == video_id && f.active())
    }

    fn remember_failure(&mut self, video_id: &str, unavailable: bool) {
        let times = self.failed.iter().find(|f| f.video_id == video_id).map_or(0, |f| f.times) + 1;
        self.failed.retain(|f| f.video_id != video_id);
        if self.failed.len() >= FAILED_CAP {
            self.failed.pop_front();
        }
        self.failed.push_back(FailedTrack { video_id: video_id.to_owned(), at: Instant::now(), unavailable, times });
    }

    /// v2.1.1: próxima faixa que vale tentar — pula as que acabaram de se mostrar
    /// indisponíveis ([`UNAVAILABLE_TTL`]) e as que já falharam nesta sequência (com
    /// "repetir a fila", a volta inteira sem nenhuma que toque devolve `None`). `auto`
    /// = fim natural (respeita "repetir faixa").
    fn next_playable(&self, auto: bool) -> Option<usize> {
        let v = self.view();
        if auto && v.queue.repeat == Repeat::One {
            return v.queue.index;
        }
        v.queue.next_where(|t| {
            let key = track_key(t);
            !self.failed.iter().any(|f| f.unavailable && f.video_id == key.0 && f.active()) && !self.run.iter().any(|(k, _)| *k == key)
        })
    }

    fn set_requests(&mut self, mut reqs: Vec<Track>) {
        // Trava contra loop (v1.5): pedido/sorteado que acabou de falhar não volta,
        // mesmo que o provedor o reenvie a cada ciclo.
        let before = reqs.len();
        reqs.retain(|t| !self.recently_failed(&t.video_id) && !self.removed_request(t));
        if reqs.len() < before {
            tracing::debug!("{} pedido(s) que falharam ou foram removidos há pouco ficaram fora da fila", before - reqs.len());
        }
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
        if self.recently_failed(&t.video_id) || self.removed_request(&t) {
            return;
        }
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
        if !self.keep_preload() {
            self.reset_preload();
        }
        self.preload_next();
        self.maybe_extend();
    }

    /// 2.0.2: a fila mexeu, mas a próxima continua sendo a faixa pré-carregada (pedido
    /// novo do chat no fim da fila, outro item movido) e o crossfade pedido não mudou:
    /// a pré-carga fica, só com o índice novo. Antes ela era sempre refeita — e, nos
    /// últimos segundos da faixa, o decodificador já estava nela ([`Orphan`]).
    fn keep_preload(&mut self) -> bool {
        let crossfade = self.crossfade_for();
        let Some(p) = self.preload.as_ref() else { return false };
        if p.ready && p.crossfade != crossfade {
            return false;
        }
        let next = self.next_playable(true).filter(|&i| self.view().queue.items.get(i).is_some_and(|t| track_key(t) == p.key));
        let Some(i) = next else { return false };
        if let Some(p) = self.preload.as_mut() {
            p.idx = i;
        }
        true
    }

    fn reset_sources(&mut self) {
        self.continuation = None;
        self.list_continuation = None;
        self.rest = None;
        self.collection_shuffle = false;
        self.collection_dry = 0;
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
        if Track::from_item(&item).is_some() || target.playlist_id.is_some() {
            self.save_undo();
        }
        if let Some(track) = Track::from_item(&item) {
            self.new_queue();
            let epoch = self.queue_epoch;
            let vid = track.video_id.clone();
            self.view().queue.set(vec![track], Some(0));
            self.play_index(0);
            // Música avulsa com a reprodução automática desligada: toca só ela. Álbum/
            // playlist cujo "play" traz a 1ª faixa (v1.4.1: antes caía aqui e tocava
            // só a 1ª faixa): a lista inteira entra sempre.
            if !item_loads_queue(item.kind, target.playlist_id.as_deref(), self.settings.autoplay) {
                return;
            }
            // Toca já e, em paralelo, monta a lista/rádio da faixa (como no site).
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
        self.cancel_wait();
        self.clear_run();
        self.current = None;
    }

    fn play_target(&mut self, t: PlayTarget) {
        if !t.is_some() {
            return;
        }
        self.save_undo();
        self.new_queue();
        let epoch = self.queue_epoch;
        self.stop_engine();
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
        self.save_undo();
        self.new_queue();
        self.automix_from = playlist_id.filter(|p| !p.is_empty());
        self.collection_shuffle = shuffle;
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

    /// v2.0: guarda a fila atual antes de um clique substituí-la (um nível; sem
    /// pedidos do Song Request). Só vale a pena com 2+ faixas da fila normal.
    fn save_undo(&mut self) {
        let snap = {
            let v = self.view();
            if v.queue.len() > UNDO_MAX_TRACKS {
                None
            } else {
                strip_requests(&v.queue).filter(|(q, _)| q.len() >= 2).map(|(queue, moved)| (queue, moved, v.playlist_id.clone()))
            }
        };
        let Some((queue, moved, playlist_id)) = snap else {
            self.undo = None;
            self.view().undo = None;
            return;
        };
        let st = self.engine.status();
        let on_current = self.current.is_some_and(|c| c.id == st.track);
        // Era um pedido tocando: a fila volta na faixa seguinte, do começo.
        let position = if moved || !on_current { self.view().resume_at.filter(|_| !moved).unwrap_or_default() } else { st.position };
        let playing = (on_current && matches!(st.state, PlaybackState::Playing | PlaybackState::Buffering | PlaybackState::Loading))
            || self.loading.is_some();
        let tracks = queue.len();
        self.undo = Some(Box::new(UndoSnapshot {
            queue,
            playlist_id,
            position,
            playing,
            continuation: self.continuation.clone(),
            list_continuation: self.list_continuation.clone(),
            rest: self.rest.clone(),
            collection_shuffle: self.collection_shuffle,
            automix: self.automix.clone(),
            automix_from: self.automix_from.clone(),
            at: Instant::now(),
        }));
        self.undo_seq += 1;
        self.view().undo = Some(UndoOffer { seq: self.undo_seq, tracks, until: Instant::now() + UNDO_TTL });
    }

    /// v2.0: volta a fila guardada por [`Self::save_undo`]: mesmas faixas, ordem,
    /// aleatório/repetir, origem e continuações; tocando = retoma na posição,
    /// pausada/parada = fica parada nela (como a fila restaurada ao abrir o app).
    /// Pedidos já concluídos no Nightbot nunca voltam (não estão no retrato).
    fn undo_queue(&mut self) {
        let Some(s) = self.undo.take().filter(|s| s.at.elapsed() < UNDO_TTL) else {
            self.view().undo = None;
            return;
        };
        self.new_queue();
        self.ended = false;
        self.pending_seek = None;
        if let Some(t) = self.resolve_task.take() {
            t.abort();
        }
        self.loading = None;
        let index = s.queue.index;
        {
            let mut v = self.view();
            v.queue = s.queue;
            v.playlist_id = s.playlist_id;
            v.loading = false;
            v.undo = None;
            v.resume_at = None;
        }
        self.continuation = s.continuation;
        self.list_continuation = s.list_continuation;
        self.rest = s.rest;
        self.collection_shuffle = s.collection_shuffle;
        self.automix = s.automix;
        self.automix_from = s.automix_from;
        let Some(i) = index else {
            self.stop_engine();
            return;
        };
        if s.playing {
            self.play_index(i);
            if let Some(l) = self.loading.filter(|_| s.position >= Duration::from_secs(1)) {
                self.pending_seek = Some((l.id, s.position));
            }
        } else {
            // A fila nova tocava: para (sem `Finished`, como toda troca manual).
            let was_playing = self.engine.status().state != PlaybackState::Stopped;
            self.stop_engine();
            self.view().resume_at = (s.position >= Duration::from_secs(1)).then_some(s.position);
            if was_playing {
                let _ = self.events.send(PlayerEvent::Stopped);
            }
        }
        tracing::info!("fila anterior restaurada (Desfazer)");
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

    /// "Próxima" sem próxima num item de Song Request: para como o fim da fila
    /// (sem [`PlayerEvent::Finished`]: não foi fim natural) e deixa o player
    /// ocioso, para o próximo pedido/sorteado entregue começar sozinho.
    fn end_queue(&mut self) {
        self.end_telemetry(self.engine.status().position.as_secs_f64(), false);
        self.reset_preload();
        if let Some(t) = self.resolve_task.take() {
            t.abort();
        }
        self.loading = None;
        self.pending_seek = None;
        self.stop_engine();
        self.current = None;
        self.ended = true;
        {
            let mut v = self.view();
            v.resume_at = None;
            v.loading = false;
        }
        let _ = self.events.send(PlayerEvent::Stopped);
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
        &mut self,
        epoch: u64,
        anchor: Option<String>,
        video: Option<String>,
        playlist: Option<String>,
        params: Option<String>,
    ) {
        #[cfg(test)]
        self.fetches.push(format!("Queue {}", playlist.as_deref().unwrap_or("-")));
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
        let mut wq = match result {
            Ok(q) => q,
            Err(e) => {
                self.view().loading = false;
                match anchor {
                    // A faixa já toca; só o rádio falhou.
                    Some(_) => tracing::warn!("fila de rádio indisponível: {}", redact::error(&e)),
                    None => self.error(format!("não foi possível carregar a fila: {}", net::friendly_err(&e))),
                }
                return;
            }
        };
        self.take_continuations(&mut wq);
        self.automix = wq.automix;
        self.view().playlist_id = wq.playlist_id;
        let mut list = wq.tracks;
        match anchor {
            Some(vid) => {
                {
                    let mut v = self.view();
                    v.chips = wq.chips;
                    // O que toca/carrega agora: o usuário pode já ter avançado (Próxima,
                    // duplo clique na fila) para uma faixa que adicionou enquanto o rádio
                    // carregava. A fila nova continua apontando para ela.
                    let playing = v.current().map(|t| t.video_id.clone()).filter(|p| *p != vid);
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
                    // `insert_next` põe cada uma logo depois da atual: de trás para a
                    // frente, elas ficam na ordem em que foram adicionadas.
                    for t in extra.into_iter().rev() {
                        v.queue.insert_next(t);
                    }
                    if let Some(p) = playing {
                        if let Some(at) = v.queue.items.iter().position(|t| t.video_id == p) {
                            v.queue.index = Some(at);
                        }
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

    /// Continuações de uma fila nova do `next` (fila inicial ou chip): numa coleção
    /// ([`is_collection`]) qualquer continuação é o resto dela; num rádio/mix é
    /// recomendação.
    fn take_continuations(&mut self, wq: &mut WatchQueue) {
        let (radio, list) = (wq.continuation.take(), wq.list_continuation.take());
        if wq.playlist_id.as_deref().is_some_and(is_collection) {
            self.list_continuation = list.or(radio);
            self.continuation = None;
        } else {
            self.continuation = radio.or(list);
            self.list_continuation = None;
        }
    }

    /// Perto do fim da fila, busca mais faixas ([`extend_kind`]): primeiro o resto da
    /// própria coleção (sempre), depois as recomendações — continuação do rádio,
    /// automix, descoberta do automix, rádio do último pedido — só com a reprodução
    /// automática (desligada, nada disso entra, nem a continuação de um rádio
    /// carregado antes; religar chama esta função de novo).
    fn maybe_extend(&mut self) {
        let (remaining, busy, repeat) = {
            let v = self.view();
            (v.queue.remaining(), v.loading_more, v.queue.repeat)
        };
        let sources = Sources {
            rest: self.rest.is_some(),
            list: self.list_continuation.is_some(),
            radio: self.continuation.is_some(),
            automix: self.automix.is_some(),
            origin: self.automix_from.is_some(),
            seed: self.request_seed().is_some(),
        };
        let Some(kind) = extend_kind(self.settings.autoplay, remaining, busy, repeat, sources) else { return };
        let api = self.api.clone();
        type Fut = std::pin::Pin<Box<dyn std::future::Future<Output = anyhow::Result<WatchQueue>> + Send>>;
        let (kind, fut): (MoreKind, Fut) = match kind {
            Extend::Rest => {
                // O token só sai quando a página chega (falha = tenta na próxima troca).
                let Some(c) = self.rest.clone() else { return };
                self.spawn_rest(c);
                return;
            }
            Extend::List => {
                let Some(token) = self.list_continuation.clone() else { return };
                (MoreKind::List, Box::pin(async move { api.watch_continuation(&token).await }))
            }
            Extend::Radio => {
                let Some(token) = self.continuation.take() else { return };
                (MoreKind::Continuation, Box::pin(async move { api.watch_continuation(&token).await }))
            }
            Extend::Automix => {
                let Some(a) = self.automix.take() else { return };
                (
                    MoreKind::Automix,
                    Box::pin(async move { api.watch_queue(None, a.playlist_id.as_deref(), a.params.as_deref()).await }),
                )
            }
            Extend::Probe => {
                let Some(pid) = self.automix_from.take() else { return };
                (MoreKind::AutomixProbe, Box::pin(async move { api.watch_queue(None, Some(&pid), None).await }))
            }
            Extend::Seed => {
                // Fila só de pedidos do chat acabando: rádio do último pedido (sem silêncio).
                let Some(vid) = self.request_seed() else { return };
                self.radio_seeded = Some(vid.clone());
                let pid = format!("RDAMVM{vid}");
                (MoreKind::Automix, Box::pin(async move { api.watch_queue(Some(&vid), Some(&pid), None).await }))
            }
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
        #[cfg(test)]
        self.fetches.push(format!("{kind:?}"));
        self.more_epoch += 1;
        let epoch = self.more_epoch;
        self.view().loading_more = true;
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let result = fut.await;
            let _ = tx.send(Msg::MoreLoaded { epoch, kind, result });
        });
    }

    /// Próxima página do resto da lista de um `PlayTracks` (mesmo `browse` da página).
    fn spawn_rest(&mut self, c: Continuation) {
        #[cfg(test)]
        self.fetches.push("Rest".into());
        self.more_epoch += 1;
        let epoch = self.more_epoch;
        self.view().loading_more = true;
        let api = self.api.clone();
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let result = api.browse_continuation(&c).await;
            let _ = tx.send(Msg::RestLoaded { epoch, result });
        });
    }

    fn on_rest(&mut self, epoch: u64, result: anyhow::Result<PageChunk>) {
        if epoch != self.more_epoch {
            return;
        }
        self.view().loading_more = false;
        match result {
            // O token continua guardado: a próxima troca de faixa tenta de novo.
            Err(e) => tracing::warn!("resto da lista: {}", redact::error(&e)),
            Ok(chunk) => {
                self.rest = if chunk.tracks.is_empty() { None } else { chunk.continuation };
                let added = self.append_collection(chunk.tracks);
                tracing::debug!("resto da lista: +{added}");
                self.after_collection_page(added);
            }
        }
    }

    /// Acrescenta o resto da coleção; no aleatório, as novas entram embaralhadas
    /// entre si (as já tocadas/na fila não mudam de lugar).
    fn append_collection(&mut self, tracks: Vec<Track>) -> usize {
        let shuffle = self.collection_shuffle;
        let mut v = self.view();
        let before = v.queue.len();
        let added = v.queue.append(tracks);
        if added > 1 && (shuffle || v.queue.shuffled()) {
            super::queue::shuffle_in_place(&mut v.queue.items[before..]);
        }
        added
    }

    /// Depois de uma página do resto da coleção: pré-carga da nova próxima; se a
    /// fila já tinha terminado esperando a página (rede lenta), segue tocando; página
    /// só com faixas repetidas pede a seguinte na hora (até [`COLLECTION_DRY_MAX`]).
    fn after_collection_page(&mut self, added: usize) {
        if added == 0 {
            self.collection_dry += 1;
            if self.collection_dry < COLLECTION_DRY_MAX {
                self.maybe_extend();
            }
            return;
        }
        self.collection_dry = 0;
        if self.ended && self.current.is_none() && self.loading.is_none() {
            let next = self.next_playable(true);
            if let Some(i) = next {
                self.play_index(i);
                return;
            }
        }
        self.preload_next();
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
        let mut wq = match result {
            Ok(q) => q,
            Err(e) => {
                tracing::warn!("mais faixas ({kind:?}): {}", redact::error(&e));
                if matches!(kind, MoreKind::Chip(_)) {
                    self.error(format!("não foi possível atualizar a fila: {}", net::friendly_err(&e)));
                }
                return;
            }
        };
        match kind {
            MoreKind::List => {
                // Resto da própria coleção: entra com ou sem reprodução automática. Na
                // última página vem o automix (só usado com a reprodução automática).
                self.list_continuation = if wq.tracks.is_empty() { None } else { wq.list_continuation.or(wq.continuation) };
                if wq.automix.is_some() {
                    self.automix = wq.automix;
                }
                let added = self.append_collection(wq.tracks);
                tracing::debug!("resto da coleção: +{added}");
                self.after_collection_page(added);
                return;
            }
            MoreKind::Continuation | MoreKind::Automix if !self.settings.autoplay => {
                // Pedida antes de desligar a reprodução automática: não entra. O
                // token continua guardado para quando religar.
                self.continuation = wq.continuation.or(self.continuation.take());
                return;
            }
            MoreKind::Continuation | MoreKind::Automix => {
                let added = self.view().queue.append(wq.tracks);
                self.continuation = wq.continuation.or(wq.list_continuation);
                if wq.automix.is_some() {
                    self.automix = wq.automix;
                }
                tracing::debug!("fila estendida ({kind:?}): +{added}");
                // v1.8.0: a fila já tinha terminado esperando o rádio (último pedido
                // pulado logo depois de começar, rede lenta): segue tocando, como o
                // resto de uma coleção em `after_collection_page`.
                if added > 0 && self.ended && self.current.is_none() && self.loading.is_none() {
                    let next = self.next_playable(true);
                    if let Some(i) = next {
                        self.play_index(i);
                        return;
                    }
                }
            }
            MoreKind::AutomixProbe => {
                self.automix = wq.automix;
                self.maybe_extend();
                return;
            }
            MoreKind::Chip(i) => {
                // As próximas viraram outra lista: o resto da anterior não entra mais.
                self.rest = None;
                self.take_continuations(&mut wq);
                {
                    let mut v = self.view();
                    v.queue.replace_upcoming(wq.tracks);
                    for (j, c) in v.chips.iter_mut().enumerate() {
                        c.selected = j == i;
                    }
                }
                self.automix = wq.automix;
                self.reset_preload();
            }
        }
        self.preload_next();
    }

    fn switch_counterpart(&mut self) {
        let status = self.engine.status();
        let (idx, swapped, cp_pos) = {
            let v = self.view();
            let Some(i) = v.queue.index else { return };
            let Some(t) = v.queue.items.get(i) else { return };
            let Some(cp) = t.counterpart.as_ref() else { return };
            let pos = cp.map_position(status.position.as_millis() as u64);
            let mut t = t.clone();
            if self.loading.is_none() {
                t.duration = t.duration.or(status.duration);
            }
            (i, t.swapped(), pos)
        };
        let Some(swapped) = swapped else { return };
        self.end_telemetry(status.position.as_secs_f64(), false);
        self.view().queue.items[idx] = swapped;
        // v2.1.4: trocar de versão nunca põe para tocar o que estava parado (sessão restaurada,
        // que abre no play, na posição guardada) nem o que estava pausado.
        if status.state == PlaybackState::Stopped && self.loading.is_none() {
            let mut v = self.view();
            let end = v.current().and_then(|t| t.duration);
            v.resume_at = v.resume_at.map(|at| if end.is_some_and(|d| at >= d) { Duration::ZERO } else { at });
            return;
        }
        let hold = status.state == PlaybackState::Paused || self.hold;
        self.current = None;
        self.play_index(idx);
        if let Some(l) = self.loading {
            self.pending_seek = Some((l.id, Duration::from_millis(cp_pos)));
            self.hold = hold;
        }
    }

    fn play_index(&mut self, idx: usize) {
        super::trace::mark("clique");
        let Some(track) = self.view().queue.items.get(idx).cloned() else { return };
        self.ended = false;
        self.hold = false;
        self.cancel_wait();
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
                let (id, local, hint) = (p.id, p.local, p.hint);
                self.preload = None;
                self.orphans.clear();
                self.engine.play_preloaded(id, hint);
                self.current = Some(Slot { id, idx });
                self.loading = None;
                {
                    let mut v = self.view();
                    v.queue.index = Some(idx);
                    v.loading = false;
                    v.local = local;
                }
                // 2.0.0: o `Started` desta faixa chega com a pré-carga já zerada e não
                // publica nada: sem isto o inspetor ficava com a ficha da anterior.
                self.publish_tech(id);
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
        self.stop_engine();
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
            super::trace::mark("resolve");
            let video_id = track.video_id.clone();
            // 0) v1.6: arquivo do PC (aberto/arrastado). Sem rede, sem `player`.
            // v2.0: normalização pelas tags ReplayGain/R128 do próprio arquivo (antes
            // tocava sempre com ganho 1,0); sem tags, sem ajuste.
            if let Some(path) = track.local_path.as_deref() {
                let path = std::path::PathBuf::from(path);
                let normalize = settings.normalize;
                let duration = track.duration;
                let result = tokio::task::spawn_blocking(move || {
                    let path = super::local::check_playable(&path)?;
                    let loud = super::decoder::guarded("ler ReplayGain", || Ok(super::replaygain::read(&path))).ok().flatten();
                    let gain = super::replaygain::gain_for(loud, normalize);
                    let size = std::fs::metadata(&path).ok().map(|m| m.len());
                    let tech = TechInfo {
                        origin: Origin::PcFile,
                        itag: None,
                        container: extension_of(&path),
                        bitrate_kbps: kbps(size, duration.map(|d| d.as_secs_f64())),
                        loudness: loud.map(|l| l.lufs),
                        loudness_source: loud.map_or("sem tags de loudness", |l| l.scheme.label()),
                        gain_db: gain_db(gain),
                        normalize,
                    };
                    Ok(Prepared { source: MediaSource::File(path), duration, gain, meta: None, local: true, tech })
                })
                .await
                .map_err(anyhow::Error::from)
                .and_then(|r| r);
                let _ = tx.send(Msg::Resolved { id, idx, preload, video_id, result });
                return;
            }
            // 1) Arquivo offline: toca sem rede; metadados (telemetria) chegam depois.
            // v1.8.0: no plano B (o arquivo baixado não abriu) vai direto ao stream
            // AAC-LC — antes o "plano B" abria o mesmo arquivo de novo.
            if let Some((path, lufs)) = offline.local_file(&video_id).filter(|_| !fallback) {
                let gain = normalization_gain(lufs, settings.normalize);
                let size = std::fs::metadata(&path).ok().map(|m| m.len());
                let tech = TechInfo {
                    origin: Origin::Offline,
                    itag: None,
                    container: extension_of(&path),
                    bitrate_kbps: kbps(size, track.duration.map(|d| d.as_secs_f64())),
                    loudness: lufs,
                    loudness_source: if lufs.is_some() { "YouTube (salva no download)" } else { "sem dados de loudness" },
                    gain_db: gain_db(gain),
                    normalize: settings.normalize,
                };
                let result = Ok(Prepared { source: MediaSource::File(path), duration: track.duration, gain, meta: None, local: true, tech });
                let _ = tx.send(Msg::Resolved { id, idx, preload, video_id: video_id.clone(), result });
                if settings.report_history && api.logged_in() {
                    if let Ok(meta) = api.player_meta(&video_id).await {
                        let _ = tx.send(Msg::Meta { id, meta });
                    }
                }
                return;
            }
            // 2) Stream: yt-dlp (ou cache) e `player` em paralelo.
            // 2.0.0: o `player` só segura o som quando o ganho depende dele — normalização
            // ligada e loudness ainda desconhecido. Pré-buscado ou guardado no SQLite
            // (`Resolver::known_loudness`), a URL em cache toca na hora e os metadados da
            // telemetria do histórico chegam depois (`Msg::Meta`). Antes, com a URL já
            // pronta, o som esperava ~210 ms pela ida ao `player` (medido em 04/12/2026).
            let session = api.session();
            let known = prefetched.as_ref().map(|m| m.loudness_lufs).or_else(|| resolver.known_loudness(&video_id));
            let wait_meta = want_meta && prefetched.is_none() && settings.normalize && known.is_none();
            let fetch_meta = {
                let (api, resolver, video_id) = (api.clone(), resolver.clone(), video_id.clone());
                async move {
                    let r = tokio::time::timeout(META_TIMEOUT, api.player_meta(&video_id)).await;
                    super::trace::mark("meta");
                    match r {
                        Ok(Ok(m)) => {
                            resolver.remember_loudness(&video_id, m.loudness_lufs);
                            Some(m)
                        }
                        Ok(Err(e)) => {
                            tracing::debug!("player {video_id}: {}", redact::error(&e));
                            None
                        }
                        Err(_) => None,
                    }
                }
            };
            let resolve = async {
                let r = if fallback {
                    tracing::info!("{video_id}: tocando pelo plano B (AAC-LC 140)");
                    resolver.resolve_fallback(&video_id, session.as_deref()).await
                } else {
                    resolver.resolve(&video_id, settings.quality, session.as_deref()).await
                };
                super::trace::mark("url");
                r
            };
            // v2.1.1: outra URL do mesmo arquivo se o googlevideo recusar esta (cerca de 1
            // em 5 só entrega o primeiro minuto). No plano B, sem nova tentativa para a
            // que não entrega nada: já é a segunda fonte.
            let renew = {
                let (resolver, api, video_id) = (resolver.clone(), api.clone(), video_id.clone());
                Renew::new(u32::from(!fallback), move |refused: String| {
                    let (resolver, api, video_id) = (resolver.clone(), api.clone(), video_id.clone());
                    async move {
                        let session = api.session();
                        let r = resolver.renew(&video_id, settings.quality, fallback, session.as_deref(), &refused).await;
                        r.map(|r| r.url).map_err(|e| redact::error(&e))
                    }
                })
            };
            let (resolved, meta, lufs) = if wait_meta {
                let (r, m) = tokio::join!(resolve, fetch_meta);
                let lufs = m.as_ref().and_then(|m| m.loudness_lufs);
                (r, m, lufs)
            } else {
                let r = resolve.await;
                if want_meta && prefetched.is_none() {
                    // Telemetria do histórico (com login) sem segurar o som.
                    let tx = tx.clone();
                    tokio::spawn(async move {
                        if let Some(meta) = fetch_meta.await {
                            let _ = tx.send(Msg::Meta { id, meta });
                        }
                    });
                }
                (r, prefetched, known.flatten())
            };
            let result = resolved.map(|r| {
                let gain = normalization_gain(lufs, settings.normalize);
                let (itag, bitrate_kbps) = stream_facts(&r.url);
                let tech = TechInfo {
                    origin: if fallback { Origin::Fallback } else { Origin::Streaming },
                    itag,
                    container: Some(r.ext.clone()).filter(|e| !e.is_empty() && e.len() <= 8),
                    bitrate_kbps,
                    loudness: lufs,
                    loudness_source: if lufs.is_some() { "YouTube (endpoint player)" } else { "indisponível" },
                    gain_db: gain_db(gain),
                    normalize: settings.normalize,
                };
                Prepared { gain, source: MediaSource::Url(r.url, Some(renew)), duration: r.duration, meta, local: false, tech }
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
                    // 2.0.2: `p.idx` (a fila pode ter mexido com a pré-carga mantida).
                    let at = p.idx;
                    let hint = r.duration.or_else(|| self.view.lock().ok()?.queue.items.get(at).and_then(|t| t.duration));
                    self.engine.preload(id, r.source, hint, r.gain, crossfade);
                    p.ready = true;
                    p.local = r.local;
                    p.hint = hint;
                    p.crossfade = crossfade;
                    self.techs.insert(id, r.tech);
                    if let Some(m) = r.meta {
                        self.metas.insert(id, m);
                    }
                }
                Err(e) => self.preload_failed(redact::error(&e)),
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
                self.techs.insert(id, r.tech);
                self.publish_tech(id);
                if let Some(m) = r.meta {
                    self.metas.insert(id, m);
                }
                super::trace::mark("pronto");
                self.orphans.clear();
                self.engine.load(id, r.source, hint, r.gain);
                if let Some((sid, pos)) = self.pending_seek.take() {
                    if sid == id && pos > Duration::from_millis(500) {
                        self.engine.seek(pos);
                    }
                }
                if std::mem::take(&mut self.hold) {
                    self.engine.pause();
                }
                self.current = Some(Slot { id, idx });
                self.announce(idx);
                self.preload_next();
            }
            Err(e) => {
                let msg = redact::error(&e);
                // Posição pedida para esta faixa (retomada, Música ↔ Vídeo): não se perde
                // no plano B nem na espera pela rede.
                let pos = self.pending_seek.take().filter(|(sid, _)| *sid == id).map(|(_, p)| p);
                let f = self.failure_of(idx, &msg);
                // Formato da qualidade escolhida indisponível/inválido: uma tentativa com
                // AAC-LC antes de desistir. Sem yt-dlp, sem login, sem rede ou com o vídeo
                // removido, o plano B não ajuda (v1.8.0: nem com um arquivo do PC).
                let helps = matches!(f, Failure::Track | Failure::Refused(failure::Refusal::Http));
                if helps && self.aac_fallback.as_deref() != Some(video_id.as_str()) {
                    tracing::info!("{video_id}: resolução falhou ({msg}); tentando AAC-LC");
                    self.aac_fallback = Some(video_id);
                    let hold = self.hold;
                    self.play_index(idx);
                    self.hold = hold;
                    if let (Some(p), Some(l)) = (pos, self.loading) {
                        self.pending_seek = Some((l.id, p));
                    }
                    return;
                }
                self.fail(idx, msg, pos.unwrap_or_default())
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
        let Some(next) = self.next_playable(true) else { return };
        let Some(track) = self.view().queue.items.get(next).cloned() else { return };
        // Falhou há pouco: dá um tempo, e no máximo [`PRELOAD_TRIES`] vezes (no fim da
        // faixa o caminho normal ainda tenta, com o plano B).
        if self.preload_fail.as_ref().is_some_and(|(k, n, at)| *k == track_key(&track) && (*n >= PRELOAD_TRIES || Instant::now() < *at)) {
            return;
        }
        if self.preload.as_ref().is_some_and(|p| p.idx == next) {
            return;
        }
        if next == cur.idx && self.view().queue.repeat != Repeat::One {
            return;
        }
        let id = self.new_id();
        self.preload = Some(PreloadSlot::new(id, next, &track));
        self.spawn_resolve(id, next, true, track);
    }

    fn reset_preload(&mut self) {
        if let Some(p) = self.preload.take() {
            let meta = self.metas.remove(&p.id);
            let tech = self.techs.remove(&p.id);
            self.engine.clear_preload();
            if p.ready {
                // 2.0.2: o motor já recebeu esta pré-carga e pode estar tocando-a.
                if self.orphans.len() >= ORPHANS_CAP {
                    self.orphans.pop_front();
                }
                self.orphans.push_back(Orphan { id: p.id, key: p.key, local: p.local, tech, meta });
            }
        }
    }

    /// 2.0.2: o motor vai trocar de faixa por comando (`load`/`stop`/`play_preloaded`):
    /// nenhuma pré-carga descartada antes pode começar depois disso.
    fn stop_engine(&mut self) {
        self.orphans.clear();
        self.engine.stop();
    }

    /// 2.0.2: índice do item `key` na fila (de preferência depois da atual).
    fn find_key(&self, key: &TrackKey) -> Option<usize> {
        let v = self.view();
        let after = v.queue.index.map_or(0, |i| i + 1);
        let hit = |t: &Track| track_key(t) == *key;
        let found = v.queue.items.iter().enumerate().skip(after).find(|(_, t)| hit(t));
        found.or_else(|| v.queue.items.iter().enumerate().find(|(_, t)| hit(t))).map(|(i, _)| i)
    }

    /// 2.0.2: começou uma pré-carga que já tinha sido descartada ([`Orphan`]). A
    /// anterior terminou sozinha (o decodificador chegou ao fim dela) e o som manda:
    /// se a faixa ainda está na fila, vira a atual (logo depois da anterior: o que foi
    /// inserido entre as duas toca em seguida); se saiu da fila (pedido removido ou
    /// sorteado do pool trocado por um pedido do chat), segue já para a próxima de
    /// verdade. Com o timer "fim da faixa", para.
    fn follow_orphan(&mut self, o: Orphan) {
        let prev_secs = self.engine.status().duration.map_or(0.0, |d| d.as_secs_f64());
        self.end_telemetry(prev_secs, true);
        if let Some(old) = self.current.take() {
            self.metas.remove(&old.id);
            self.announce_finished(old.idx);
        }
        let found = self.find_key(&o.key);
        if self.sleep == Some(SleepTimer::EndOfTrack) {
            tracing::info!("timer de desligamento: fim da faixa");
            self.set_sleep(None);
            self.reset_preload();
            self.stop_engine();
            if let Some(i) = found {
                self.view().queue.index = Some(i);
            }
            let _ = self.events.send(PlayerEvent::Stopped);
            return;
        }
        let Some(mut idx) = found else {
            tracing::info!("a faixa que começou saiu da fila: seguindo para a próxima");
            let next = self.next_playable(true);
            match next {
                Some(i) => self.play_index(i),
                None => self.end_queue(),
            }
            return;
        };
        tracing::info!("a fila mudou com a próxima faixa já no decodificador: seguindo o som");
        // A pré-carga refeita depois do descarte é desta mesma faixa ou da que vinha
        // depois da anterior: refeita de novo a partir desta. O decodificador está no
        // começo desta faixa, então o `ClearPreload` chega a tempo: nada mais a seguir.
        self.reset_preload();
        self.orphans.clear();
        {
            let mut v = self.view();
            if let Some(cur) = v.queue.index.filter(|&c| idx > c + 1) {
                v.queue.move_item(idx, cur + 1);
                idx = cur + 1;
            }
            v.queue.index = Some(idx);
            v.local = o.local;
        }
        if let Some(m) = o.meta {
            self.metas.insert(o.id, m);
        }
        if let Some(t) = o.tech {
            self.techs.insert(o.id, t);
        }
        self.current = Some(Slot { id: o.id, idx });
        self.publish_tech(o.id);
        self.played();
        self.start_telemetry(o.id);
        self.announce(idx);
        self.preload_next();
    }

    /// v2.0: a ficha técnica do slot `id` vira a da faixa atual (inspetor); as dos
    /// slots que já não são atual nem pré-carga saem.
    fn publish_tech(&mut self, id: u64) {
        let keep = [Some(id), self.preload.as_ref().map(|p| p.id)];
        self.techs.retain(|k, _| keep.contains(&Some(*k)));
        let tech = self.techs.get(&id).cloned();
        self.view().tech = tech;
    }

    fn on_audio(&mut self, ev: AudioEvent) {
        match ev {
            AudioEvent::Started(id) => {
                if let Some(p) = self.preload.as_ref().filter(|p| p.id == id) {
                    // Transição gapless concluída: a anterior tocou até o fim.
                    let (idx, local) = (p.idx, p.local);
                    let prev_secs = self.engine.status().duration.map_or(0.0, |d| d.as_secs_f64());
                    self.end_telemetry(prev_secs, true);
                    if let Some(old) = self.current {
                        self.metas.remove(&old.id);
                        self.announce_finished(old.idx);
                    }
                    self.preload = None;
                    // Pré-cargas descartadas antes desta nunca mais começam.
                    self.orphans.clear();
                    self.current = Some(Slot { id, idx });
                    {
                        let mut v = self.view();
                        v.queue.index = Some(idx);
                        v.local = local;
                    }
                    self.publish_tech(id);
                    self.played();
                    self.start_telemetry(id);
                    self.announce(idx);
                    self.preload_next();
                } else if self.current.is_some_and(|c| c.id == id) {
                    self.played();
                    self.start_telemetry(id);
                } else if let Some(i) = self.orphans.iter().position(|o| o.id == id) {
                    // 2.0.2: a fila mudou com esta pré-carga já no decodificador.
                    if let Some(o) = self.orphans.remove(i) {
                        self.follow_orphan(o);
                    }
                }
            }
            AudioEvent::Finished(id) => {
                if let Some(c) = self.current.filter(|c| c.id == id) {
                    let secs = self.engine.status().duration.map_or(0.0, |d| d.as_secs_f64());
                    self.end_telemetry(secs, true);
                    self.announce_finished(c.idx);
                    let next = self.next_playable(true);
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
                        // Também a própria faixa (repetir sem pré-carga pronta): recomeça.
                        Some(i) => {
                            self.current = None;
                            self.play_index(i);
                        }
                        None => {
                            self.current = None;
                            self.ended = true;
                            self.tell_run("Fim da fila");
                            let _ = self.events.send(PlayerEvent::Stopped);
                        }
                    }
                }
            }
            AudioEvent::DeviceLost(name) => {
                // O motor já pausou (opção "pausar se o dispositivo desconectar").
                let what = if name.is_empty() { "a saída de áudio escolhida".to_owned() } else { format!("\"{name}\"") };
                self.error(format!("{what} foi desconectada: reprodução pausada. Reconecte ou escolha outra saída em Configurações › Áudio."));
            }
            AudioEvent::OutputUnavailable(why, paused) => {
                tracing::warn!("saída de áudio: {}", redact::redact(&why));
                self.error(if paused {
                    "nenhuma saída de áudio disponível: reprodução pausada. Ligue ou escolha uma em Configurações › Áudio e dê play.".into()
                } else {
                    "a saída de áudio não abriu; tentando de novo sozinho.".to_owned()
                });
            }
            AudioEvent::Error(id, msg) => {
                if self.preload.as_ref().is_some_and(|p| p.id == id) {
                    self.preload_failed(redact::redact(&msg));
                    return;
                }
                // 2.0.2: pré-carga descartada que não abriu: a atual segue até o fim.
                if self.orphans.iter().any(|o| o.id == id) {
                    self.orphans.retain(|o| o.id != id);
                    return;
                }
                let was_current = self.current.is_some_and(|c| c.id == id);
                let slot = self.current.filter(|c| c.id == id).or(self.loading.filter(|l| l.id == id));
                if let Some(s) = slot {
                    let (video_id, pc_file) = {
                        let v = self.view();
                        let t = v.queue.items.get(s.idx);
                        (t.map(|t| t.video_id.clone()), t.is_some_and(|t| t.local_path.is_some()))
                    };
                    self.current = None;
                    if pc_file {
                        // v1.8.0: arquivo do PC corrompido/ilegível não tem plano B AAC nem
                        // "resolver de novo" (antes eram mais 2 aberturas do mesmo arquivo).
                        self.fail(s.idx, msg, Duration::ZERO);
                        return;
                    }
                    if matches!(self.failure_of(s.idx, &msg), Failure::Network(_)) {
                        // v2.1.1: a rede caiu (o download já esperou `reconnect_secs`): nada
                        // de yt-dlp às cegas; retoma daqui quando ela voltar.
                        let pos = self.engine.status().position;
                        self.end_telemetry(pos.as_secs_f64(), false);
                        self.fail(s.idx, msg, pos);
                        return;
                    }
                    if let Some(v) = &video_id {
                        // URL possivelmente expirada/bloqueada: força nova resolução.
                        self.resolver.invalidate(v);
                    }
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
                    self.fail(s.idx, msg, Duration::ZERO);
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

    /// Por que a faixa `idx` não tocou (um arquivo do PC não tem YouTube no meio).
    fn failure_of(&self, idx: usize, msg: &str) -> Failure {
        let pc_file = self.view().queue.items.get(idx).is_some_and(|t| t.local_path.is_some());
        if pc_file {
            Failure::File
        } else {
            Failure::of(msg)
        }
    }

    /// A faixa `idx` não tocou (já com o plano B). `pos` = onde ela estava.
    ///
    /// v1.5 (loop no Song Request): erro da própria faixa vira
    /// [`PlayerEvent::Unavailable`] (o provedor de pedidos conclui o pedido/descarta
    /// o sorteado e não o reenvia) e a faixa fica fora dos `Requests` por um tempo;
    /// sem próxima, o player fica como "fim da fila" (o pedido/sorteado seguinte
    /// começa sozinho). v2.1.1: cada [`Failure`] tem o seu caminho (ver o módulo).
    fn fail(&mut self, idx: usize, msg: String, pos: Duration) {
        let f = self.failure_of(idx, &msg);
        let vid = self.view().queue.items.get(idx).map(|t| t.video_id.clone()).unwrap_or_default();
        tracing::warn!("{vid} não tocou [{}]: {}", f.tag(), redact::redact(&msg));
        match f {
            // Sem yt-dlp nenhuma faixa resolve: parar já em vez de pular a fila (a UI mostra como resolver).
            Failure::MissingTool => {
                self.error(msg);
                self.stop_engine();
            }
            Failure::Network(issue) => self.wait_for_network(idx, issue, pos),
            f => self.skip(idx, f),
        }
    }

    /// Anota a falha da faixa (fora dos `Requests`, fora de [`Self::next_playable`]) e,
    /// se o erro é dela, avisa o provedor de pedidos.
    fn note_failure(&mut self, t: Track, f: Failure) {
        self.remember_failure(&t.video_id, f.is_unavailable());
        let key = track_key(&t);
        if !self.run.iter().any(|(k, _)| *k == key) {
            self.run.push((key, f));
        }
        if f.is_unavailable() {
            let _ = self.events.send(PlayerEvent::Unavailable(Box::new(t)));
        }
    }

    /// Segue para a próxima faixa que vale tentar; para com um resumo se a fila acabou
    /// ou se nada está tocando ([`MAX_FAIL_STREAK`], [`MAX_SKIPPED`]).
    fn skip(&mut self, idx: usize, f: Failure) {
        let Some(track) = self.view().queue.items.get(idx).cloned() else { return };
        let title = track.title.clone();
        self.note_failure(track, f);
        let next = self.next_playable(false);
        let hard = self.run.iter().filter(|(_, f)| !f.is_final()).count();
        if hard >= MAX_FAIL_STREAK || self.run.len() >= MAX_SKIPPED {
            self.stop_engine();
            let kinds: Vec<Failure> = self.run.iter().map(|(_, f)| *f).collect();
            self.error(format!("{}. Reprodução parada. {}", failure::summary(&kinds), failure::advice(f)));
            // O play seguinte continua daqui, com a conta zerada (na 2.1.0 ele repetia a
            // mesma faixa, falhava e parava de novo).
            self.clear_run();
            if let Some(n) = next {
                self.view().queue.index = Some(n);
            }
            let _ = self.events.send(PlayerEvent::Stopped);
            return;
        }
        match next {
            Some(n) => {
                if self.run.len() == 1 {
                    self.run_told = 1;
                    self.error(format!("{}: pulei para a próxima.", failure::skipped_one(&title, f)));
                }
                self.play_index(n);
            }
            None => {
                // Fim da fila: como uma faixa que terminou sem próxima, o próximo
                // pedido/sorteado entregue começa sozinho (`set_requests` ocioso).
                self.stop_engine();
                self.ended = true;
                if self.run.len() == 1 {
                    self.run_told = 1;
                    self.error(format!("{}, e não há mais nada na fila.", failure::skipped_one(&title, f)));
                } else {
                    self.tell_run("Fim da fila");
                }
                let _ = self.events.send(PlayerEvent::Stopped);
            }
        }
    }

    /// Uma faixa começou a soar: a sequência de falhas (e a queda de rede) acabou.
    fn played(&mut self) {
        self.tell_run("Segui para a próxima que toca");
        self.clear_run();
        self.preload_fail = None;
        let vid = self.current.and_then(|c| self.view().queue.items.get(c.idx).map(|t| t.video_id.clone()));
        if let Some(v) = vid {
            self.failed.retain(|f| f.video_id != v);
        }
        if let Some(since) = self.net.since.take() {
            tracing::info!("rede de volta: reprodução retomada após {} s", since.elapsed().as_secs());
            self.net.misses = 0;
        }
    }

    fn clear_run(&mut self) {
        self.run.clear();
        self.run_told = 0;
    }

    /// Conta o que foi pulado e ainda não foi avisado (várias seguidas, ou descobertas
    /// de antemão pela pré-resolução).
    fn tell_run(&mut self, then: &str) {
        if self.run.len() > self.run_told {
            self.run_told = self.run.len();
            let kinds: Vec<Failure> = self.run.iter().map(|(_, f)| *f).collect();
            self.error(format!("{}. {then}.", failure::summary(&kinds)));
        }
    }

    /// v2.1.1: a próxima (ainda não tocada) se mostrou indisponível na pré-resolução ou
    /// na pré-carga: sai da frente agora, e a transição já emenda na seguinte — antes o
    /// yt-dlp rodava de novo para ela no fim da faixa, com ~3 s de silêncio por faixa.
    fn on_dead(&mut self, video_id: &str, f: Failure) {
        if self.current.is_none() || self.run.len() >= MAX_SKIPPED || !f.is_final() {
            return;
        }
        let next = self.next_playable(true).and_then(|i| self.view().queue.items.get(i).cloned());
        let Some(t) = next.filter(|t| t.video_id == video_id) else { return };
        tracing::info!("{video_id} não vai tocar [{}]: a próxima da fila assume", f.tag());
        self.note_failure(t, f);
        if !self.keep_preload() {
            self.reset_preload();
        }
        self.preload_next();
    }

    /// A pré-carga (URL ou abertura) falhou: a atual segue tocando.
    fn preload_failed(&mut self, msg: String) {
        let Some(p) = self.preload.take() else { return };
        self.metas.remove(&p.id);
        self.techs.remove(&p.id);
        let f = self.find_key(&p.key).map_or_else(|| Failure::of(&msg), |i| self.failure_of(i, &msg));
        tracing::warn!("pré-carga de {} falhou [{}]: {msg}", p.key.0, f.tag());
        if f.is_final() {
            self.on_dead(&p.key.0, f);
            return;
        }
        if !matches!(f, Failure::Network(_)) {
            // URL recusada ou vencida: sem isto a nova tentativa pegava a mesma do cache.
            self.resolver.invalidate(&p.key.0);
        }
        let n = self.preload_fail.take().filter(|(k, ..)| *k == p.key).map_or(0, |(_, n, _)| n) + 1;
        self.preload_fail = Some((p.key, n, Instant::now() + PRELOAD_RETRY));
    }

    // ---- v2.1.1: rede fora ---------------------------------------------------

    /// Para na faixa `idx`, na posição `pos`, e espera a rede voltar.
    fn wait_for_network(&mut self, idx: usize, issue: NetIssue, pos: Duration) {
        let Some(track) = self.view().queue.items.get(idx).cloned() else { return };
        let key = track_key(&track);
        // Falhar logo depois de a sonda responder conta contra a faixa; com a rede fora, não.
        let times = match self.net.tries.take() {
            Some((k, n, at)) if k == key && pos < at + Duration::from_secs(3) => n + u32::from(self.net.misses == 0),
            _ => 1,
        };
        if times > NET_TRIES {
            self.skip(idx, Failure::Network(issue));
            return;
        }
        if times > 1 {
            // A URL guardada pode apontar para o servidor que não responde.
            self.resolver.invalidate(&track.video_id);
        }
        self.net.tries = Some((key, times, pos));
        self.reset_preload();
        self.current = None;
        self.loading = None;
        self.stop_engine();
        let first = self.net.since.is_none();
        let since = *self.net.since.get_or_insert_with(Instant::now);
        self.net.epoch += 1;
        self.net.wait = Some(NetWait { next: Instant::now() + net_backoff(self.net.misses), probing: false });
        {
            let mut v = self.view();
            v.loading = false;
            v.resume_at = (pos >= Duration::from_secs(1)).then_some(pos);
            v.waiting = Some(Waiting { issue, since });
        }
        if first {
            self.error(format!("{}. Retomo sozinho quando voltar.", net::waiting_text(issue)));
        }
    }

    fn cancel_wait(&mut self) {
        if self.net.wait.take().is_some() {
            self.net.epoch += 1;
        }
        self.view().waiting = None;
    }

    /// Tique: chegou a hora de sondar a rede? (Um pedido HTTP pequeno; o yt-dlp, um
    /// processo inteiro, só volta a rodar quando a sonda responde.)
    fn probe_network(&mut self) {
        let Some(w) = self.net.wait.as_mut().filter(|w| !w.probing && Instant::now() >= w.next) else { return };
        w.probing = true;
        let (api, tx, epoch) = (self.api.clone(), self.tx.clone(), self.net.epoch);
        tokio::spawn(async move {
            let ok = api.reachable().await;
            let _ = tx.send(Msg::NetProbe { epoch, ok });
        });
    }

    fn on_probe(&mut self, epoch: u64, ok: bool) {
        if epoch != self.net.epoch || self.net.wait.is_none() {
            return;
        }
        if ok {
            self.net.misses = 0;
            self.resume_stopped();
            return;
        }
        self.net.misses += 1;
        let misses = self.net.misses;
        if self.net.since.is_some_and(|s| s.elapsed() >= NET_GIVE_UP) {
            self.cancel_wait();
            self.net.since = None;
            self.error(format!("sem conexão há {} min: reprodução parada. O play retoma de onde parou.", NET_GIVE_UP.as_secs() / 60));
            let _ = self.events.send(PlayerEvent::Stopped);
            return;
        }
        // Há faixas baixadas (ou arquivos do PC) mais adiante: tocam sem internet.
        if misses >= 2 {
            if let Some(i) = self.next_local() {
                self.error("sem conexão: segui para as músicas baixadas da fila.".to_owned());
                self.play_index(i);
                return;
            }
        }
        if misses.is_multiple_of(NET_BLIND_EVERY) {
            // A sonda pode estar bloqueada onde o YouTube não está: uma tentativa real.
            self.resume_stopped();
            return;
        }
        if let Some(w) = self.net.wait.as_mut() {
            w.probing = false;
            w.next = Instant::now() + net_backoff(misses);
        }
    }

    /// Próxima faixa da fila (depois da atual) que toca do disco.
    fn next_local(&self) -> Option<usize> {
        let from = self.view().queue.index? + 1;
        let ids: Vec<(usize, String, bool)> = {
            let v = self.view();
            v.queue.items.iter().enumerate().skip(from).map(|(i, t)| (i, t.video_id.clone(), t.local_path.is_some())).collect()
        };
        ids.into_iter().find(|(_, id, pc)| *pc || self.offline.is_downloaded(id)).map(|(i, ..)| i)
    }

    fn error(&mut self, msg: String) {
        let msg = redact::redact(&msg);
        tracing::warn!("player: {msg}");
        self.error_seq += 1;
        self.view().error = Some((self.error_seq, msg));
    }
}

fn net_backoff(misses: u32) -> Duration {
    Duration::from_secs(NET_BACKOFF[(misses as usize).min(NET_BACKOFF.len() - 1)])
}

/// A pré-resolução falhou: só interessa ao controlador se a faixa não vai tocar mesmo.
fn report_dead(tx: &UnboundedSender<Msg>, video_id: &str, e: &anyhow::Error) {
    let msg = redact::error(e);
    tracing::debug!("pré-resolução de {video_id}: {msg}");
    let failure = Failure::of(&msg);
    if failure.is_final() {
        let _ = tx.send(Msg::Dead { video_id: video_id.to_owned(), failure });
    }
}

/// A faixa que o motor toca é a atual e faltam até [`PRELOAD_LEAD`] para o fim?
/// Sem duração conhecida, pré-carrega já (comportamento seguro).
fn in_preload_window(is_current: bool, position: Duration, duration: Option<Duration>) -> bool {
    is_current && duration.is_none_or(|d| d.saturating_sub(position) <= PRELOAD_LEAD)
}

/// v1.8.0: controlador **real** conduzido à mão pelos testes de outros módulos (o Song
/// Request de ponta a ponta com o mock do Nightbot): fila, slots, `set_requests`,
/// "Próxima" e a ordem de `TrackChanged`/`Finished`/`Stopped` são os de verdade; só
/// o áudio é simulado (a faixa em carregamento "começa" com [`Driver::start`] e
/// termina com [`Driver::finish`]). Chame dentro de `rt.enter()`.
#[cfg(test)]
pub(crate) mod driver {
    use super::*;

    pub(crate) struct Driver {
        ctl: Ctl,
        handle: PlayerHandle,
        _rx: UnboundedReceiver<Msg>,
        _ev_rx: UnboundedReceiver<AudioEvent>,
        dir: std::path::PathBuf,
    }

    impl Drop for Driver {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    impl Driver {
        pub(crate) fn new(rt: &tokio::runtime::Runtime, autoplay: bool, tag: &str) -> Self {
            let store = Arc::new(crate::cache::store::Store::in_memory(1).unwrap());
            let api = Arc::new(InnerTube::new(crate::api::build_http_client().unwrap(), "pt", "BR"));
            let resolver = Arc::new(Resolver::with_tools(store.clone(), crate::audio::resolver::Tools::default()));
            let dir = std::env::temp_dir().join(format!("ytm-driver-{tag}-{}", std::process::id()));
            let offline = Offline::new(store, dir.clone(), api.clone(), resolver.clone(), rt.handle().clone(), Arc::new(|| {}));
            let settings = Settings { normalize: false, report_history: false, autoplay, ..Default::default() };
            let (handle, ctl, rx, ev_rx) = PlayerHandle::build(rt.handle(), api, resolver, offline, settings, Arc::new(|| {}));
            Self { ctl, handle, _rx: rx, _ev_rx: ev_rx, dir }
        }

        pub(crate) fn subscribe(&self) -> broadcast::Receiver<PlayerEvent> {
            self.handle.subscribe()
        }

        pub(crate) fn cmd(&mut self, c: PlayerCmd) {
            self.ctl.on_cmd(c);
        }

        /// A faixa em carregamento resolveu e começou a soar (`TrackChanged`).
        pub(crate) fn start(&mut self) -> bool {
            let Some(l) = self.ctl.loading.take() else { return false };
            self.ctl.view().loading = false;
            self.ctl.current = Some(Slot { id: l.id, idx: l.idx });
            self.ctl.announce(l.idx);
            true
        }

        /// 2.0.2: a próxima (`auto_next`) pré-carregada e já entregue ao motor, como a
        /// ~20 s do fim da atual. Devolve o id para [`Self::started`].
        pub(crate) fn preload_ready(&mut self) -> u64 {
            let next = self.ctl.view().queue.auto_next().expect("sem próxima");
            let track = self.ctl.view().queue.items[next].clone();
            let id = self.ctl.new_id();
            self.ctl.preload = Some(PreloadSlot::new(id, next, &track));
            let prepared = Prepared {
                source: MediaSource::File(std::env::temp_dir().join("ytm-nao-existe.m4a")),
                duration: None,
                gain: 1.0,
                meta: None,
                local: false,
                tech: TechInfo::default(),
            };
            self.ctl.on_resolved(id, next, true, track.video_id, Ok(prepared));
            id
        }

        /// 2.0.2: o som chegou à faixa `id` do motor (transição gapless/crossfade).
        pub(crate) fn started(&mut self, id: u64) {
            self.ctl.on_audio(AudioEvent::Started(id));
        }

        /// A faixa atual tocou até o fim sozinha (sem pré-carga: a seguinte carrega).
        pub(crate) fn finish(&mut self) {
            if let Some(c) = self.ctl.current {
                self.ctl.on_audio(AudioEvent::Finished(c.id));
            }
        }

        pub(crate) fn current(&self) -> Option<Track> {
            self.ctl.current.and_then(|c| self.ctl.view().queue.items.get(c.idx).cloned())
        }

        pub(crate) fn loading_video(&self) -> Option<String> {
            let l = self.ctl.loading?;
            self.ctl.view().queue.items.get(l.idx).map(|t| t.video_id.clone())
        }

        pub(crate) fn ended(&self) -> bool {
            self.ctl.ended
        }

        pub(crate) fn queue(&self) -> Vec<String> {
            self.ctl.view().queue.items.iter().map(|t| t.video_id.clone()).collect()
        }
    }
}

#[cfg(test)]
#[path = "failure_tests.rs"]
mod failure_tests;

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
                PlayerEvent::Unavailable(t) => format!("Unavailable:{}", t.video_id),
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

    /// v1.4.1 com rede, yt-dlp e motor reais, reprodução automática desligada:
    /// 1. cartão do álbum com a 1ª faixa no "play" (o bug da v1.4.0) → fila = o
    ///    álbum inteiro; fim natural da 1ª segue para a 2ª; a última termina e o
    ///    player para, sem rádio nem automix;
    /// 2. playlist com mais de 50 faixas no `next` e playlist curada `RDCLAK…`:
    ///    perto do fim da 1ª página, o resto entra.
    ///
    /// `cargo test live_qa_v141 -- --ignored --nocapture --test-threads=1`
    #[test]
    #[ignore]
    fn live_qa_v141_autoplay_off_collections_play_through() {
        let r = rig();
        let off = Settings { report_history: false, autoplay: false, ..Default::default() };
        r.p.send(PlayerCmd::Settings(Box::new(off)));
        let mut events = r.p.subscribe();
        let ids = |p: &PlayerHandle| p.view().queue.items.iter().map(|t| t.video_id.clone()).collect::<Vec<_>>();
        let playing = |p: &PlayerHandle| p.engine().status().state == PlaybackState::Playing;

        // 1) The Stage: página do álbum (referência) e cartão com a 1ª faixa.
        let res = r.rt.block_on(r.api.search("Avenged Sevenfold The Stage", None)).expect("busca");
        let card = res
            .top
            .iter()
            .map(|t| &t.item)
            .chain(&res.items)
            .find(|i| i.kind == crate::models::ItemKind::Album && i.title == "The Stage")
            .expect("álbum The Stage")
            .clone();
        let page = r.rt.block_on(r.api.browse(card.browse.as_ref().unwrap())).expect("página do álbum");
        let album: Vec<String> = page.tracks.iter().map(|t| t.video_id.clone()).collect();
        let olak = page.header.as_ref().and_then(|h| h.library_playlist_id.clone()).expect("playlist do álbum");
        assert!(album.len() >= 10, "álbum com {} faixas", album.len());
        let mut item = card.clone();
        item.play = Some(PlayTarget { video_id: Some(album[0].clone()), playlist_id: Some(olak.clone()), params: None });
        r.p.send(PlayerCmd::PlayItem(Box::new(item)));
        wait("fila = álbum inteiro", 30, &|| ids(&r.p) == album);
        wait("1ª faixa tocando", 60, &|| playing(&r.p) && r.p.view().index() == Some(0));
        // Fim natural da 1ª → 2ª.
        let dur = r.p.engine().status().duration.expect("duração");
        r.p.send(PlayerCmd::SeekTo(dur.saturating_sub(Duration::from_secs(4))));
        wait("fim natural da 1ª → 2ª", 60, &|| r.p.view().index() == Some(1) && playing(&r.p));
        // Última faixa: termina e o player para.
        let last = album.len() - 1;
        r.p.send(PlayerCmd::PlayIndex(last));
        wait("última tocando", 60, &|| playing(&r.p) && r.p.view().index() == Some(last));
        let dur = r.p.engine().status().duration.expect("duração");
        r.p.send(PlayerCmd::SeekTo(dur.saturating_sub(Duration::from_secs(4))));
        wait("parou depois da última", 60, &|| r.p.engine().status().state == PlaybackState::Stopped);
        std::thread::sleep(Duration::from_secs(3));
        {
            let v = r.p.view();
            assert_eq!(v.queue.index, Some(last), "não voltou nem pulou");
            assert!(!v.loading_more, "sem rádio/automix");
        }
        assert_eq!(ids(&r.p), album, "nenhuma faixa nova");
        assert_eq!(r.p.engine().status().state, PlaybackState::Stopped);
        let evs: Vec<String> = std::iter::from_fn(|| events.try_recv().ok())
            .map(|e| match e {
                PlayerEvent::Finished(t) => format!("Finished:{}", t.video_id),
                PlayerEvent::TrackChanged(t) => format!("TrackChanged:{}", t.video_id),
                PlayerEvent::Unavailable(t) => format!("Unavailable:{}", t.video_id),
                PlayerEvent::Stopped => "Stopped".into(),
            })
            .collect();
        println!("eventos: {evs:?}");
        assert!(evs.contains(&format!("Finished:{}", album[0])), "fim natural da 1ª");
        assert!(evs.ends_with(&[format!("Finished:{}", album[last]), "Stopped".to_owned()]), "Stopped só depois da última");

        // 2) Coleções maiores que a 1ª página do `next`: o resto entra com a opção desligada.
        for pid in ["PL4fGSI1pDJn4Gs2meaJRo9O8PNYvhjHIg", "RDCLAK5uy_nZiG9ehz_MQoWQxY5yElsLHCcG0tv9PRg"] {
            r.p.send(PlayerCmd::PlayTarget(PlayTarget { playlist_id: Some(pid.into()), ..Default::default() }));
            wait(&format!("{pid}: 1ª página"), 30, &|| {
                let v = r.p.view();
                !v.loading && v.playlist_id.as_deref() == Some(pid) && v.queue.len() >= 20
            });
            let first = r.p.view().queue.len();
            r.p.send(PlayerCmd::PlayIndex(first - 2));
            wait(&format!("{pid}: resto entrou ({first} → mais)"), 60, &|| r.p.view().queue.len() > first);
            println!("{pid}: {first} → {} faixas", r.p.view().queue.len());
            r.p.send(PlayerCmd::Stop);
        }
        r.p.engine().stop();
        let _ = std::fs::remove_dir_all(&r.dir);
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
        r.p.send(PlayerCmd::SetCounterpart { video_id: ids[10].clone(), counterpart: Box::new(cp), switch: false });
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

    /// v1.3.5 + v1.4.1: com a reprodução automática desligada nenhuma recomendação
    /// estende a fila (nem a continuação de um rádio já carregado); o resto da
    /// própria coleção entra sempre, antes de qualquer recomendação.
    #[test]
    fn v141_extend_kind_collection_always_recommendations_only_with_autoplay() {
        let rec = Sources { radio: true, automix: true, origin: true, seed: true, ..Default::default() };
        assert_eq!(extend_kind(true, 3, false, Repeat::Off, rec), Some(Extend::Radio));
        assert_eq!(extend_kind(false, 0, false, Repeat::Off, rec), None, "desligada: nem no fim da fila");
        assert_eq!(extend_kind(false, 3, false, Repeat::One, rec), None);
        assert_eq!(extend_kind(true, 4, false, Repeat::Off, rec), None, "ainda sobram faixas");
        assert_eq!(extend_kind(true, 0, true, Repeat::Off, rec), None, "já buscando");
        assert_eq!(extend_kind(true, 0, false, Repeat::All, rec), None, "repetir a fila não recomenda");
        let only = |f: fn(&mut Sources)| {
            let mut s = Sources::default();
            f(&mut s);
            extend_kind(true, 0, false, Repeat::Off, s)
        };
        assert_eq!(only(|s| s.automix = true), Some(Extend::Automix));
        assert_eq!(only(|s| s.origin = true), Some(Extend::Probe));
        assert_eq!(only(|s| s.seed = true), Some(Extend::Seed));
        assert_eq!(only(|_| {}), None);

        let list = Sources { list: true, ..rec };
        assert_eq!(extend_kind(false, 3, false, Repeat::Off, list), Some(Extend::List), "resto do álbum com a opção desligada");
        assert_eq!(extend_kind(true, 0, false, Repeat::Off, list), Some(Extend::List), "resto antes do automix");
        assert_eq!(extend_kind(false, 0, false, Repeat::All, list), Some(Extend::List), "repetir a fila espera a coleção inteira");
        assert_eq!(extend_kind(false, 4, false, Repeat::Off, list), None);
        assert_eq!(extend_kind(false, 0, true, Repeat::Off, list), None);
        let rest = Sources { rest: true, ..list };
        assert_eq!(extend_kind(false, 2, false, Repeat::Off, rest), Some(Extend::Rest), "página ainda não carregada vem primeiro");
    }

    #[test]
    fn v141_collections_and_what_play_item_loads() {
        for pid in ["OLAK5uy_mAtgy6sw0rcFYFED3seFZcUsF4wwLCGJQ", "PL4fGSI1pDJn4Gs2meaJRo9O8PNYvhjHIg", "LM", "RDCLAK5uy_k8XHur6m_KY0"] {
            assert!(is_collection(pid), "{pid}");
        }
        for pid in ["RDAMVMdQw4w9WgXcQ", "RDAMPLOLAK5uy_x", "RDTMAK5uy_x", "RDEMx", "RDCMUCx"] {
            assert!(!is_collection(pid), "{pid} é rádio/mix");
        }
        let pl = Some("OLAK5uy_stage");
        for kind in [ItemKind::Album, ItemKind::Playlist, ItemKind::Radio, ItemKind::Podcast] {
            assert!(item_loads_queue(kind, pl, false), "{kind:?}: a lista inteira mesmo desligada");
        }
        assert!(!item_loads_queue(ItemKind::Album, None, false), "sem playlist não há lista (seria rádio)");
        for kind in [ItemKind::Song, ItemKind::Video, ItemKind::Episode] {
            assert!(!item_loads_queue(kind, pl, false), "{kind:?} avulso: só ele");
            assert!(item_loads_queue(kind, pl, true), "{kind:?}: rádio com a opção ligada");
        }
    }

    // -----------------------------------------------------------------------
    // v1.4.1: controlador conduzido à mão. O runtime de 1 thread nunca é dirigido,
    // então nenhuma tarefa roda (sem rede nem yt-dlp) e o motor nunca recebe `load`
    // (nada abre o dispositivo de áudio). "Resolver/começar" e "terminar sozinha"
    // são simulados; as buscas pedidas ficam em `Ctl::fetches` e o teste responde.
    // -----------------------------------------------------------------------

    pub(super) struct Rig {
        pub(super) ctl: Ctl,
        events: broadcast::Receiver<PlayerEvent>,
        _rx: UnboundedReceiver<Msg>,
        _ev_rx: UnboundedReceiver<AudioEvent>,
        pub(super) _handle: PlayerHandle,
        dir: std::path::PathBuf,
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    pub(super) fn rig(rt: &tokio::runtime::Runtime, autoplay: bool, tag: &str) -> Rig {
        let store = Arc::new(crate::cache::store::Store::in_memory(1).unwrap());
        let api = Arc::new(InnerTube::new(crate::api::build_http_client().unwrap(), "pt", "BR"));
        let resolver = Arc::new(Resolver::with_tools(store.clone(), crate::audio::resolver::Tools::default()));
        let dir = std::env::temp_dir().join(format!("ytm-v141-{tag}-{}", std::process::id()));
        let offline = Offline::new(store, dir.clone(), api.clone(), resolver.clone(), rt.handle().clone(), Arc::new(|| {}));
        let settings = Settings { normalize: false, report_history: false, autoplay, ..Default::default() };
        let (handle, ctl, rx, ev_rx) = PlayerHandle::build(rt.handle(), api, resolver, offline, settings, Arc::new(|| {}));
        let events = handle.subscribe();
        Rig { ctl, events, _rx: rx, _ev_rx: ev_rx, _handle: handle, dir }
    }

    pub(super) fn rt() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap()
    }

    pub(super) fn t(id: &str) -> Track {
        Track { video_id: id.into(), title: id.into(), ..Default::default() }
    }

    /// `n` videoIds válidos (11 caracteres) com prefixo.
    pub(super) fn ids(prefix: char, n: usize) -> Vec<String> {
        (0..n).map(|i| format!("{prefix}{i:010}")).collect()
    }

    fn wq(ids: &[String], playlist: &str) -> WatchQueue {
        WatchQueue { tracks: ids.iter().map(|i| t(i)).collect(), playlist_id: Some(playlist.into()), ..Default::default() }
    }

    pub(super) fn item(kind: ItemKind, video: Option<&str>, play: PlayTarget) -> MediaItem {
        MediaItem {
            title: "The Stage".into(),
            subtitle: "Álbum • Avenged Sevenfold".into(),
            artists: "Avenged Sevenfold".into(),
            thumbnail: None,
            kind,
            video_id: video.map(str::to_owned),
            browse: None,
            play: Some(play),
            explicit: false,
            color: None,
            artist_refs: Vec::new(),
            album_id: None,
            like: None,
        }
    }

    fn chat_req(id: &str, req: &str) -> Track {
        let mut t = t(id);
        t.request = Some(crate::models::SongRequest { id: req.into(), user: Some("fulano".into()), source: crate::models::RequestSource::Queue });
        t
    }

    /// v2.0: um clique que substitui a fila guarda a anterior; "Desfazer" devolve as
    /// mesmas faixas na mesma ordem, repetir, origem e a faixa atual — sem pedidos
    /// do Song Request (já podem ter sido concluídos no Nightbot) e sem `Finished`.
    #[test]
    fn v20_undo_restores_the_replaced_queue_without_requests() {
        let rt = rt();
        let _g = rt.enter();
        let mut r = rig(&rt, true, "undo");
        let cat = ids('a', 30);
        r.ctl.on_cmd(PlayerCmd::PlayTracks { tracks: cat.iter().map(|i| t(i)).collect(), start: 4, shuffle: false, playlist_id: Some("PLminha".into()) });
        r.start();
        r.ctl.on_cmd(PlayerCmd::Requests(vec![chat_req("r0000000001", "nb1")]));
        r.ctl.view().queue.repeat = Repeat::All;
        assert_eq!(r.ctl.view().queue.len(), 31, "pedido logo depois da atual");
        while r.events.try_recv().is_ok() {}

        // Clique acidental numa música da Início: a fila de 30 vira 1.
        r.ctl.on_cmd(PlayerCmd::PlayTracks { tracks: vec![t("zzzzzzzzzz1")], start: 0, shuffle: false, playlist_id: None });
        let offer = r.ctl.view().undo.clone().expect("aviso de Desfazer");
        assert_eq!(offer.tracks, 30, "o pedido do chat não conta");
        assert!(offer.until > Instant::now() + UNDO_TTL - Duration::from_secs(1));
        r.start();
        assert_eq!(r.queue(), ["zzzzzzzzzz1"]);

        r.ctl.on_cmd(PlayerCmd::UndoQueue);
        assert_eq!(r.queue(), cat, "mesmas faixas, mesma ordem, sem o pedido");
        let v = r.ctl.view();
        assert_eq!(v.queue.index, Some(4), "volta na mesma faixa");
        assert_eq!(v.queue.repeat, Repeat::All);
        assert_eq!(v.undo, None, "um nível só");
        drop(v);
        assert_eq!(r.ctl.automix_from.as_deref(), Some("PLminha"), "origem para o automix");
        let mut finished = 0;
        while let Ok(ev) = r.events.try_recv() {
            finished += matches!(ev, PlayerEvent::Finished(_)) as usize;
        }
        assert_eq!(finished, 0, "substituir e desfazer nunca são fim natural");
        // Desfazer de novo não faz nada.
        r.ctl.on_cmd(PlayerCmd::UndoQueue);
        assert_eq!(r.queue(), cat);
    }

    /// v2.0: o retrato vence em [`UNDO_TTL`]; uma fila de 1 faixa (ou só de pedidos)
    /// não vira aviso; a faixa atual que era pedido dá lugar à seguinte da fila normal.
    #[test]
    fn v20_undo_expires_and_skips_trivial_or_request_only_queues() {
        let rt = rt();
        let _g = rt.enter();
        let mut r = rig(&rt, true, "undo-ttl");
        r.ctl.on_cmd(PlayerCmd::PlayTracks { tracks: vec![t("a0000000000")], start: 0, shuffle: false, playlist_id: None });
        r.start();
        r.ctl.on_cmd(PlayerCmd::PlayTracks { tracks: vec![t("b0000000000"), t("b0000000001")], start: 0, shuffle: false, playlist_id: None });
        assert!(r.ctl.view().undo.is_none(), "fila de 1 faixa não vale um aviso");
        r.start();
        r.ctl.on_cmd(PlayerCmd::PlayTracks { tracks: vec![t("c0000000000")], start: 0, shuffle: false, playlist_id: None });
        assert!(r.ctl.view().undo.is_some());
        r.ctl.undo.as_mut().unwrap().at = Instant::now() - UNDO_TTL - Duration::from_secs(1);
        r.ctl.on_cmd(PlayerCmd::UndoQueue);
        assert!(r.ctl.view().undo.is_none(), "vencido: some sem restaurar");
        assert_eq!(r.queue(), ["c0000000000"]);

        let mut q = Queue::default();
        q.set(vec![t("x0000000000"), t("x0000000001"), chat_req("r0000000001", "nb1"), t("x0000000002")], Some(2));
        let (clean, moved) = strip_requests(&q).unwrap();
        assert!(moved, "a atual era um pedido");
        assert_eq!(clean.items.iter().map(|t| t.video_id.as_str()).collect::<Vec<_>>(), ["x0000000000", "x0000000001", "x0000000002"]);
        assert_eq!(clean.index, Some(2), "segue na faixa que viria depois do pedido");
        let mut only = Queue::default();
        only.set(vec![chat_req("r0000000001", "nb1"), chat_req("r0000000002", "nb2")], Some(0));
        assert!(strip_requests(&only).is_none(), "só pedidos: nada para desfazer");
    }

    /// v2.0: o timer de desligamento abaixa o volume nos últimos [`SLEEP_FADE`] antes
    /// de pausar; cancelar (ou o timer cumprido) devolve o volume.
    #[test]
    fn v20_sleep_timer_fades_out_and_cancel_restores() {
        let rt = rt();
        let _g = rt.enter();
        let mut r = rig(&rt, true, "sleep-fade");
        r.ctl.on_cmd(PlayerCmd::Sleep(Some(SleepTimer::At(Instant::now() + Duration::from_secs(60)))));
        r.ctl.on_tick();
        assert_eq!(r.ctl.engine.fade_target(), 1.0, "longe do horário: nada");
        r.ctl.on_cmd(PlayerCmd::Sleep(Some(SleepTimer::At(Instant::now() + Duration::from_secs(5)))));
        r.ctl.on_tick();
        assert_eq!(r.ctl.engine.fade_target(), 0.0, "a 5 s: fade-out até o horário");
        assert!(r.ctl.sleep_fading);
        r.ctl.on_cmd(PlayerCmd::Sleep(None));
        assert_eq!(r.ctl.engine.fade_target(), 1.0, "cancelado: volume de volta");
        // Adiado para depois da janela: o fade em andamento é desfeito no tique.
        r.ctl.on_cmd(PlayerCmd::Sleep(Some(SleepTimer::At(Instant::now() + Duration::from_secs(3)))));
        r.ctl.on_tick();
        assert_eq!(r.ctl.engine.fade_target(), 0.0);
        r.ctl.on_cmd(PlayerCmd::Sleep(Some(SleepTimer::At(Instant::now() + Duration::from_secs(600)))));
        r.ctl.on_tick();
        assert_eq!(r.ctl.engine.fade_target(), 1.0, "adiado: volta");
        // No horário: pausa e o fade volta a 1 (silencioso; vale para o próximo play).
        r.ctl.on_cmd(PlayerCmd::Sleep(Some(SleepTimer::At(Instant::now()))));
        r.ctl.on_tick();
        assert_eq!(r.ctl.view().sleep, None);
        assert_eq!(r.ctl.engine.fade_target(), 1.0);
    }

    /// v2.0: itag e taxa média saem da URL do googlevideo (só os números).
    #[test]
    fn v20_stream_facts_from_url() {
        let url = "https://rr1---sn-x.googlevideo.com/videoplayback?expire=1&itag=251&clen=3500000&dur=212.5&sig=SEGREDO";
        assert_eq!(stream_facts(url), (Some(251), Some(132)));
        assert_eq!(stream_facts("https://x.googlevideo.com/videoplayback?itag=abc"), (None, None));
        assert_eq!(stream_facts("não é url"), (None, None));
        assert_eq!(kbps(Some(1000), Some(0.5)), None, "duração curta demais");
    }

    impl Rig {
        /// A faixa em carregamento resolveu e começou a soar (o caminho de sucesso
        /// de `on_resolved`, sem o motor).
        pub(super) fn start(&mut self) -> u64 {
            let l = self.ctl.loading.take().expect("nenhuma faixa carregando");
            self.ctl.view().loading = false;
            self.ctl.current = Some(Slot { id: l.id, idx: l.idx });
            self.ctl.announce(l.idx);
            l.id
        }

        pub(super) fn queue(&self) -> Vec<String> {
            self.ctl.view().queue.items.iter().map(|t| t.video_id.clone()).collect()
        }

        /// Slot de pré-carga (ainda resolvendo) para o item `idx` da fila.
        pub(super) fn preload_at(&mut self, id: u64, idx: usize) {
            let t = self.ctl.view().queue.items[idx].clone();
            self.ctl.preload = Some(PreloadSlot::new(id, idx, &t));
        }

        /// 2.0.2: a próxima (`auto_next`) pré-carregada e já entregue ao motor, como
        /// a ~20 s do fim da atual. Devolve o id do slot.
        fn ready_preload(&mut self) -> u64 {
            let next = self.ctl.view().queue.auto_next().expect("sem próxima");
            let id = self.ctl.new_id();
            self.preload_at(id, next);
            let vid = self.ctl.view().queue.items[next].video_id.clone();
            self.ctl.on_resolved(id, next, true, vid, Ok(missing_file()));
            assert!(self.ctl.preload.as_ref().is_some_and(|p| p.id == id && p.ready));
            id
        }

        pub(super) fn current_video(&self) -> Option<String> {
            self.ctl.view().current().map(|t| t.video_id.clone())
        }

        /// A faixa em carregamento não resolve (a escolhida e o plano B AAC-LC
        /// falham com `msg`), como uma faixa indisponível no yt-dlp.
        pub(super) fn fail_loading(&mut self, msg: &str) {
            for _ in 0..2 {
                let Some(l) = self.ctl.loading else { return };
                let vid = self.ctl.view().queue.items[l.idx].video_id.clone();
                self.ctl.on_resolved(l.id, l.idx, false, vid, Err(anyhow::anyhow!(msg.to_owned())));
                if self.ctl.loading.map(|x| x.idx) != Some(l.idx) {
                    return; // seguiu para outra faixa (ou parou)
                }
            }
        }

        pub(super) fn loading_video(&self) -> Option<String> {
            let l = self.ctl.loading?;
            self.ctl.view().queue.items.get(l.idx).map(|t| t.video_id.clone())
        }

        pub(super) fn events(&mut self) -> Vec<String> {
            let mut out = Vec::new();
            while let Ok(e) = self.events.try_recv() {
                out.push(match e {
                    PlayerEvent::Finished(t) => format!("Finished:{}", t.video_id),
                    PlayerEvent::TrackChanged(t) => format!("TrackChanged:{}", t.video_id),
                    PlayerEvent::Unavailable(t) => format!("Unavailable:{}", t.video_id),
                    PlayerEvent::Stopped => "Stopped".into(),
                });
            }
            out
        }

        /// Toca da faixa em carregamento até o player parar sozinho: cada faixa
        /// começa e termina naturalmente (`AudioEvent::Finished`); cada busca nova
        /// é respondida por `answer`. Devolve os videoIds na ordem em que tocaram.
        fn play_to_end(&mut self, mut answer: impl FnMut(&mut Ctl, &str)) -> Vec<String> {
            let mut played = Vec::new();
            let mut seen = self.ctl.fetches.len();
            for _ in 0..100 {
                let id = self.start();
                played.push(self.ctl.view().current().expect("faixa atual").video_id.clone());
                while seen < self.ctl.fetches.len() {
                    let f = self.ctl.fetches[seen].clone();
                    seen += 1;
                    answer(&mut self.ctl, &f);
                }
                self.ctl.on_audio(AudioEvent::Finished(id));
                if self.ctl.ended {
                    assert!(self.ctl.current.is_none() && self.ctl.loading.is_none(), "parou de verdade");
                    return played;
                }
                assert!(self.ctl.loading.is_some(), "a seguinte não começou depois de {played:?}");
            }
            panic!("a fila não terminou: {played:?}");
        }
    }

    /// Eventos de uma fila tocada inteira: TrackChanged/Finished de cada faixa e
    /// `Stopped` só depois da última.
    fn through(played: &[String]) -> Vec<String> {
        let mut want: Vec<String> = played.iter().flat_map(|v| [format!("TrackChanged:{v}"), format!("Finished:{v}")]).collect();
        want.push("Stopped".into());
        want
    }

    /// Bug da v1.4.0: com a reprodução automática desligada, o "play" de um álbum
    /// cujo cartão traz a 1ª faixa (`watchEndpoint{videoId, playlistId}`) tocava só
    /// ela e parava. Agora (cartão, cartão sem faixa e página do álbum) a fila é o
    /// álbum inteiro, avança da 1ª à última com o fim natural e só então para — sem
    /// buscar rádio/automix.
    #[test]
    fn v141_autoplay_off_album_plays_every_track_then_stops() {
        let rt = rt();
        let _g = rt.enter();
        let album = ids('a', 5);
        let olak = "OLAK5uy_stage";
        let full = || WatchQueue {
            automix: Some(PlayTarget { playlist_id: Some(format!("RDAMPL{olak}")), ..Default::default() }),
            ..wq(&album, olak)
        };
        let no_fetch = |_: &mut Ctl, f: &str| panic!("nenhuma busca na fila de um álbum curto com a opção desligada: {f}");

        // 1) Cartão com a 1ª faixa no "play" (o caminho do bug).
        let mut r = rig(&rt, false, "card");
        let play = PlayTarget { video_id: Some(album[0].clone()), playlist_id: Some(olak.into()), params: None };
        r.ctl.on_cmd(PlayerCmd::PlayItem(Box::new(item(ItemKind::Album, None, play))));
        assert_eq!(r.ctl.fetches, [format!("Queue {olak}")], "o álbum é carregado mesmo com a reprodução automática desligada");
        let epoch = r.ctl.queue_epoch;
        r.ctl.on_queue(epoch, Some(album[0].clone()), Ok(full()));
        assert_eq!(r.queue(), album, "fila = álbum inteiro");
        let played = r.play_to_end(no_fetch);
        assert_eq!(played, album, "da 1ª à última, em ordem");
        assert_eq!(r.events(), through(&album), "Finished de cada faixa e Stopped só no fim");
        assert_eq!(r.ctl.view().queue.index, Some(4));
        assert!(!r.ctl.view().loading_more);
        assert_eq!(r.ctl.fetches.len(), 1, "sem rádio/automix: {:?}", r.ctl.fetches);

        // 2) Cartão com `watchPlaylistEndpoint` (sem faixa): fila do `next`.
        let mut r = rig(&rt, false, "target");
        r.ctl.on_cmd(PlayerCmd::PlayTarget(PlayTarget { playlist_id: Some(olak.into()), ..Default::default() }));
        let epoch = r.ctl.queue_epoch;
        r.ctl.on_queue(epoch, None, Ok(full()));
        assert_eq!(r.play_to_end(no_fetch), album);
        assert_eq!(r.events(), through(&album));

        // 3) "Reproduzir" na página do álbum (lista já carregada, com origem).
        let mut r = rig(&rt, false, "page");
        let tracks = album.iter().map(|i| t(i)).collect();
        r.ctl.on_cmd(PlayerCmd::PlayTracks { tracks, start: 0, shuffle: false, playlist_id: Some(olak.into()) });
        assert_eq!(r.play_to_end(no_fetch), album);
        assert_eq!(r.events(), through(&album));
        assert!(r.ctl.fetches.is_empty(), "nem a descoberta do automix: {:?}", r.ctl.fetches);
    }

    /// Coleções maiores que a 1ª resposta tocam até o fim com a opção desligada:
    /// álbum/playlist longo no `next` (`nextContinuationData`), playlist curada
    /// `RDCLAK…` (paginada como rádio, termina no fim dela) e playlist com mais de
    /// 100 faixas aberta na página (resto pelo `browse`, já embaralhado no Aleatório).
    #[test]
    fn v141_autoplay_off_long_collections_play_their_rest() {
        let rt = rt();
        let _g = rt.enter();
        let all = ids('b', 10);
        let (first, second, third) = (&all[..5], &all[5..8], &all[8..]);

        // Álbum longo (`OLAK…`): 5 + resto de 5 (com o automix na última página).
        let mut r = rig(&rt, false, "olak");
        r.ctl.on_cmd(PlayerCmd::PlayTarget(PlayTarget { playlist_id: Some("OLAK5uy_longo".into()), ..Default::default() }));
        let epoch = r.ctl.queue_epoch;
        r.ctl.on_queue(epoch, None, Ok(WatchQueue { list_continuation: Some("L1".into()), ..wq(first, "OLAK5uy_longo") }));
        let played = r.play_to_end(|ctl, f| {
            assert_eq!(f, "List", "só o resto do álbum");
            let last = WatchQueue {
                automix: Some(PlayTarget { playlist_id: Some("RDAMPLOLAK5uy_longo".into()), ..Default::default() }),
                ..wq(&all[5..], "OLAK5uy_longo")
            };
            ctl.on_more(ctl.more_epoch, MoreKind::List, Ok(last));
        });
        assert_eq!(played, all, "as 10 faixas, em ordem");
        assert_eq!(r.events(), through(&all));
        assert_eq!(r.ctl.fetches, ["Queue OLAK5uy_longo", "List"], "sem automix com a opção desligada");

        // Playlist curada `RDCLAK…`: a continuação "de rádio" é o resto dela.
        let mut r = rig(&rt, false, "rdclak");
        r.ctl.on_cmd(PlayerCmd::PlayTarget(PlayTarget { playlist_id: Some("RDCLAK5uy_rock".into()), ..Default::default() }));
        let epoch = r.ctl.queue_epoch;
        r.ctl.on_queue(epoch, None, Ok(WatchQueue { continuation: Some("R1".into()), ..wq(first, "RDCLAK5uy_rock") }));
        let mut pages = vec![
            WatchQueue { continuation: Some("R2".into()), ..wq(second, "RDCLAK5uy_rock") },
            wq(third, "RDCLAK5uy_rock"),
        ]
        .into_iter();
        let played = r.play_to_end(|ctl, f| {
            assert_eq!(f, "List", "playlist curada não é rádio");
            ctl.on_more(ctl.more_epoch, MoreKind::List, Ok(pages.next().expect("página demais")));
        });
        assert_eq!(played, all);
        assert_eq!(r.ctl.fetches, ["Queue RDCLAK5uy_rock", "List", "List"]);

        // Página de playlist com 5 de 10 faixas carregadas: o resto vem do `browse`.
        let mut r = rig(&rt, false, "rest");
        let tracks = first.iter().map(|i| t(i)).collect();
        r.ctl.on_cmd(PlayerCmd::PlayTracks { tracks, start: 0, shuffle: false, playlist_id: Some("PLlonga".into()) });
        r.ctl.on_cmd(PlayerCmd::CollectionRest(Continuation::Command("P2".into())));
        let mut pages = vec![
            PageChunk { tracks: second.iter().map(|i| t(i)).collect(), continuation: Some(Continuation::Command("P3".into())), ..Default::default() },
            PageChunk { tracks: third.iter().map(|i| t(i)).collect(), ..Default::default() },
        ]
        .into_iter();
        let played = r.play_to_end(|ctl, f| {
            assert_eq!(f, "Rest", "só o resto da página");
            ctl.on_rest(ctl.more_epoch, Ok(pages.next().expect("página demais")));
        });
        assert_eq!(played, all);
        assert_eq!(r.ctl.fetches, ["Rest", "Rest"]);

        // Aleatório na mesma página: as 10 tocam (o resto também embaralhado), sem repetir.
        let mut r = rig(&rt, false, "rest-shuffle");
        let tracks = first.iter().map(|i| t(i)).collect();
        r.ctl.on_cmd(PlayerCmd::PlayTracks { tracks, start: 0, shuffle: true, playlist_id: Some("PLlonga".into()) });
        r.ctl.on_cmd(PlayerCmd::CollectionRest(Continuation::Command("P2".into())));
        let played = r.play_to_end(|ctl, _| {
            ctl.on_rest(ctl.more_epoch, Ok(PageChunk { tracks: all[5..].iter().map(|i| t(i)).collect(), ..Default::default() }));
        });
        let mut sorted = played.clone();
        sorted.sort();
        assert_eq!(sorted, all, "todas, uma vez cada");
        assert!(played[..5].iter().all(|v| first.contains(v)), "as carregadas primeiro");

        // Rede lenta: a fila terminou esperando a página — quando ela chega, segue tocando.
        let mut r = rig(&rt, false, "late");
        let tracks = first[..2].iter().map(|i| t(i)).collect();
        r.ctl.on_cmd(PlayerCmd::PlayTracks { tracks, start: 0, shuffle: false, playlist_id: Some("PLlonga".into()) });
        r.ctl.on_cmd(PlayerCmd::CollectionRest(Continuation::Command("P2".into())));
        let played = r.play_to_end(|_, _| {});
        assert_eq!(played, first[..2], "a página ainda não chegou");
        let epoch = r.ctl.more_epoch;
        r.ctl.on_rest(epoch, Ok(PageChunk { tracks: vec![t(&first[2])], ..Default::default() }));
        assert!(r.ctl.loading.is_some() && r.ctl.view().queue.index == Some(2), "a 3ª começou quando a página chegou");
    }

    /// Música avulsa com a reprodução automática desligada (busca, cartão de música,
    /// música no contexto de um álbum, lista de 1): toca só ela e para no fim, sem
    /// pedir rádio.
    #[test]
    fn v15_crossfade_rules_albums_stay_gapless() {
        use crate::models::MAX_CROSSFADE_SECS;
        let f = |secs, playlists, pid: Option<&str>, shuffled, repeat| crossfade_secs_for(secs, playlists, pid, shuffled, repeat);
        assert_eq!(MAX_CROSSFADE_SECS, 12);
        // Limite novo de 12 s (valor salvo maior é cortado).
        assert_eq!(f(12, false, Some("RDAMVMx"), false, Repeat::Off), 12);
        assert_eq!(f(40, false, None, true, Repeat::Off), 12);
        // Playlists em ordem: só com a opção.
        for pid in ["PL4fGSI1pDJn4Gs2meaJRo9O8PNYvhjHIg", "VLPLabc", "LM"] {
            assert_eq!(f(8, false, Some(pid), false, Repeat::Off), 0, "{pid} sem a opção: gapless");
            assert_eq!(f(8, true, Some(pid), false, Repeat::Off), 8, "{pid} com a opção");
            assert_eq!(f(8, true, Some(pid), false, Repeat::All), 8, "{pid} repetindo a fila");
        }
        // Álbum: gapless puro mesmo com a opção (só o aleatório mistura, como antes).
        for pid in ["OLAK5uy_mAtgy6sw0rcFYFED3seFZcUsF4wwLCGJQ", "VLOLAK5uy_x"] {
            assert_eq!(f(8, true, Some(pid), false, Repeat::Off), 0, "{pid}");
            assert_eq!(f(8, true, Some(pid), true, Repeat::Off), 8, "{pid} no aleatório");
        }
        // Rádio/mix e playlist curada: como desde a v1.2.
        assert_eq!(f(5, false, Some("RDCLAK5uy_x"), false, Repeat::Off), 5);
        // Nunca com repetir faixa; nunca na fila avulsa sem origem; 0 = desligado.
        assert_eq!(f(8, true, Some("RDAMVMx"), true, Repeat::One), 0);
        assert_eq!(f(8, true, None, false, Repeat::Off), 0);
        assert_eq!(f(8, true, Some(""), false, Repeat::Off), 0);
        assert_eq!(f(0, true, Some("PLx"), true, Repeat::Off), 0);
        // Janela no decodificador: até 12 s, nunca mais que metade da faixa que sai.
        use crate::audio::decoder::crossfade_window_ms;
        assert_eq!(crossfade_window_ms(Duration::from_secs(12), 200_000), 12_000);
        assert_eq!(crossfade_window_ms(Duration::from_secs(12), 15_000), 7_500);
        assert_eq!(crossfade_window_ms(Duration::ZERO, 200_000), 0);
    }

    /// Playlist tocada da página (`PlayTracks` com a origem): a opção vale; álbum não.
    #[test]
    fn v15_crossfade_for_follows_the_origin_playlist() {
        let rt = rt();
        let _g = rt.enter();
        let mut r = rig(&rt, true, "xf");
        r.ctl.settings.crossfade_secs = 10;
        r.ctl.settings.crossfade_playlists = true;
        r.ctl.on_cmd(PlayerCmd::PlayTracks { tracks: vec![t("a0000000000"), t("b0000000000")], start: 0, shuffle: false, playlist_id: Some("PLlista".into()) });
        assert_eq!(r.ctl.crossfade_for(), Duration::from_secs(10));
        r.ctl.on_cmd(PlayerCmd::PlayTracks { tracks: vec![t("a0000000000"), t("b0000000000")], start: 0, shuffle: false, playlist_id: Some("OLAK5uy_album".into()) });
        assert_eq!(r.ctl.crossfade_for(), Duration::ZERO, "álbum gapless");
        r.ctl.settings.crossfade_playlists = false;
        r.ctl.on_cmd(PlayerCmd::PlayTracks { tracks: vec![t("a0000000000"), t("b0000000000")], start: 0, shuffle: false, playlist_id: Some("PLlista".into()) });
        assert_eq!(r.ctl.crossfade_for(), Duration::ZERO, "opção desligada");
    }

    pub(super) fn request(id: &str, video: &str, source: crate::models::RequestSource) -> Track {
        let user = matches!(source, crate::models::RequestSource::Queue | crate::models::RequestSource::Current).then(|| "Fulano".to_owned());
        Track { request: Some(crate::models::SongRequest { id: id.into(), user, source }), ..t(video) }
    }

    pub(super) const UNAVAILABLE: &str = "ERROR: [youtube] rbad: Video unavailable. This video is private";

    #[test]
    fn v15_unavailable_vs_transient_errors() {
        let unavailable = |m: &str| Failure::of(m).is_unavailable();
        assert!(unavailable(UNAVAILABLE));
        assert!(unavailable("ERROR: [youtube] x: The uploader has not made this video available in your country"));
        assert!(unavailable("formato de áudio não suportado"));
        assert!(!unavailable("error sending request for url: dns error"), "rede não é indisponível");
        assert!(!unavailable("operation timed out"));
        assert!(!unavailable(crate::audio::resolver::YTDLP_MISSING), "yt-dlp ausente vale para tudo");
        // Removido/privado/bloqueado: sem plano B (o AAC-LC não muda nada).
        let gone = |m: &str| Failure::of(m).is_final();
        assert!(gone("yt-dlp: ERROR: [youtube] aaaaaaaaaaa: This video is unavailable"));
        assert!(gone("ERROR: [youtube] x: Private video. Sign in if you've been granted access"));
        assert!(gone("The uploader has not made this video available in your country"));
        assert!(!gone("ERROR: Requested format is not available"), "formato: o plano B ajuda");
        assert!(!gone("formato de áudio não suportado"));
    }

    /// Loop do Song Request (v1.5): o pedido do chat indisponível falha uma vez
    /// (escolhida + plano B), vira `Unavailable` (nunca `Finished`), o player segue
    /// para o próximo pedido e, mesmo reenviado pelo provedor a cada ciclo, o pedido
    /// ruim não volta para a fila.
    #[test]
    fn v15_unavailable_request_is_skipped_once_and_never_requeued() {
        use crate::models::RequestSource::Queue;
        let rt = rt();
        let _g = rt.enter();
        let mut r = rig(&rt, true, "unavail");
        let cat = ids('a', 2);
        r.ctl.on_cmd(PlayerCmd::PlayTracks { tracks: cat.iter().map(|i| t(i)).collect(), start: 0, shuffle: false, playlist_id: None });
        let a = r.start();
        let (bad, good) = (request("r1", "rbad0000000", Queue), request("r2", "rgood000000", Queue));
        r.ctl.on_cmd(PlayerCmd::Requests(vec![bad.clone(), good.clone()]));
        r.events();
        r.ctl.on_audio(AudioEvent::Finished(a));
        assert_eq!(r.loading_video().as_deref(), Some("rbad0000000"));
        // Uma tentativa só: vídeo indisponível não passa pelo plano B AAC-LC.
        let l = r.ctl.loading.unwrap();
        r.ctl.on_resolved(l.id, l.idx, false, "rbad0000000".into(), Err(anyhow::anyhow!(UNAVAILABLE)));
        assert_eq!(r.loading_video().as_deref(), Some("rgood000000"), "sem segunda tentativa na mesma faixa");
        assert_eq!(r.events(), [format!("Finished:{}", cat[0]), "Unavailable:rbad0000000".to_owned()]);
        assert_eq!(r.loading_video().as_deref(), Some("rgood000000"), "seguiu para o próximo pedido");
        // O provedor reenvia os dois a cada ciclo (como fazia o Nightbot): o ruim não volta.
        for _ in 0..5 {
            r.ctl.on_cmd(PlayerCmd::Requests(vec![bad.clone(), good.clone()]));
        }
        let q = r.queue();
        assert_eq!(q.iter().filter(|v| *v == "rbad0000000").count(), 1, "{q:?}");
        let idx = r.ctl.view().queue.index.unwrap();
        assert!(!q[idx + 1..].iter().any(|v| v == "rbad0000000"), "nada do pedido ruim depois da atual: {q:?}");
        assert!(r.ctl.view().error.as_ref().is_some_and(|(_, m)| m.contains("é privada")), "aviso na UI");
        r.start();
        assert!(!r.events().iter().any(|e| e.contains("rbad")), "nenhuma nova tentativa");
    }

    /// Sorteado do pool indisponível como última faixa: o player fica como "fim da
    /// fila" (`Stopped`) e o próximo sorteado entregue começa sozinho; uma recusa do
    /// YouTube não vira `Unavailable`, mas a mesma faixa só volta depois de um tempo
    /// (v2.1.1: uma queda de rede nem tira a faixa do lugar — `v211_network_*`).
    #[test]
    fn v15_unavailable_at_end_lets_the_next_one_start_and_network_is_not_unavailable() {
        use crate::models::RequestSource::Pool;
        let rt = rt();
        let _g = rt.enter();
        let mut r = rig(&rt, true, "unavail-end");
        let (p1, p2, p3) = (request("pool.1", "pbad0000000", Pool), request("pool.2", "pnet0000000", Pool), request("pool.3", "pgood000000", Pool));
        r.ctl.on_cmd(PlayerCmd::Requests(vec![p1.clone()]));
        assert_eq!(r.loading_video().as_deref(), Some("pbad0000000"), "player ocioso: começa já");
        r.fail_loading(UNAVAILABLE);
        assert_eq!(r.events(), ["Unavailable:pbad0000000", "Stopped"]);
        assert!(r.ctl.ended && r.ctl.loading.is_none());
        r.ctl.on_cmd(PlayerCmd::Requests(vec![p1.clone(), p2.clone()]));
        assert_eq!(r.loading_video().as_deref(), Some("pnet0000000"), "o sorteado seguinte começa sozinho, sem o ruim");
        r.fail_loading("download falhou: HTTP status client error (403 Forbidden)");
        assert_eq!(r.events(), ["Stopped"], "recusa: sem Unavailable");
        r.ctl.on_cmd(PlayerCmd::Requests(vec![p2.clone()]));
        assert!(r.ctl.loading.is_none(), "a mesma faixa não volta na hora (trava de 2 min)");
        r.ctl.on_cmd(PlayerCmd::PlayRequest(Box::new(p2.clone())));
        assert!(r.ctl.loading.is_none(), "nem pelo \"Tocar pool agora\"");
        r.ctl.on_cmd(PlayerCmd::Requests(vec![p3.clone()]));
        assert_eq!(r.loading_video().as_deref(), Some("pgood000000"));
    }

    /// Pedido removido à mão da fila: um ciclo do provedor que já estava em voo
    /// (e ainda o lista) não o recoloca — nem o pedido indisponível que já tinha
    /// falhado. Outro pedido (id novo) da mesma música continua valendo.
    #[test]
    fn v15_removed_or_failed_request_does_not_come_back_from_an_in_flight_cycle() {
        use crate::models::RequestSource::Queue;
        let rt = rt();
        let _g = rt.enter();
        let mut r = rig(&rt, true, "removed");
        let cat = ids('a', 2);
        r.ctl.on_cmd(PlayerCmd::PlayTracks { tracks: cat.iter().map(|i| t(i)).collect(), start: 0, shuffle: false, playlist_id: None });
        r.start();
        let (x, y, z) = (request("r1", "rx00000000x", Queue), request("r2", "ry00000000y", Queue), request("r3", "rz00000000z", Queue));
        r.ctl.on_cmd(PlayerCmd::Requests(vec![x.clone(), y.clone(), z.clone()]));
        assert_eq!(r.queue()[1..4], ["rx00000000x", "ry00000000y", "rz00000000z"]);
        // Remove o 1º pedido; o ciclo seguinte do provedor ainda o lista.
        r.ctl.on_cmd(PlayerCmd::Remove(1));
        for _ in 0..3 {
            r.ctl.on_cmd(PlayerCmd::Requests(vec![x.clone(), y.clone(), z.clone()]));
        }
        assert!(!r.queue().contains(&"rx00000000x".to_owned()), "o removido não voltou: {:?}", r.queue());
        // Mesma música pedida de novo por outra pessoa (id novo): entra.
        let again = request("r9", "rx00000000x", Queue);
        r.ctl.on_cmd(PlayerCmd::Requests(vec![again, y.clone(), z.clone()]));
        assert!(r.queue().contains(&"rx00000000x".to_owned()), "pedido novo vale: {:?}", r.queue());
        assert!(!r.ctl.view().queue.items.iter().any(|t| t.request.as_ref().is_some_and(|q| q.id == "r1")));
    }

    /// Nada abre (formato que o yt-dlp não entende mais, YouTube recusando tudo): depois
    /// de 3 seguidas o player para com aviso claro (sem rajada de yt-dlp) e não recomeça
    /// sozinho com o próximo pedido. (v2.1.1: vídeos removidos/privados não contam aqui.)
    #[test]
    fn v15_fail_streak_stops_with_a_clear_message() {
        use crate::models::RequestSource::Queue;
        let rt = rt();
        let _g = rt.enter();
        let mut r = rig(&rt, true, "streak");
        let reqs: Vec<Track> = (0..5).map(|i| request(&format!("r{i}"), &format!("rbad000000{i}"), Queue)).collect();
        r.ctl.on_cmd(PlayerCmd::Requests(reqs.clone()));
        for _ in 0..3 {
            r.fail_loading("formato de áudio não suportado");
        }
        assert!(r.ctl.loading.is_none(), "parou na 3ª falha: {:?}", r.loading_video());
        let ev = r.events();
        assert_eq!(ev.iter().filter(|e| e.starts_with("Unavailable:")).count(), 3, "{ev:?}");
        assert_eq!(ev.last().map(String::as_str), Some("Stopped"));
        let (_, msg) = r.ctl.view().error.clone().unwrap();
        assert!(msg.contains("3 faixas não tocaram") && msg.contains("parada") && msg.contains("yt-dlp"), "{msg}");
        // O provedor segue mandando os pedidos: nada recomeça sozinho.
        r.ctl.on_cmd(PlayerCmd::Requests(reqs[3..].to_vec()));
        assert!(r.ctl.loading.is_none(), "sem nova rajada");
    }

    /// O motor pausou porque a saída escolhida sumiu: o controlador avisa a UI.
    #[test]
    fn v15_device_lost_warns_the_ui() {
        let rt = rt();
        let _g = rt.enter();
        let mut r = rig(&rt, true, "devlost");
        r.ctl.on_audio(AudioEvent::DeviceLost("Fone de ouvido (Bluetooth)".into()));
        let (_, msg) = r.ctl.view().error.clone().expect("aviso");
        assert!(msg.contains("Fone de ouvido (Bluetooth)") && msg.contains("pausada"), "{msg}");
        assert!(crate::util::net::classify(&msg).is_none(), "não vira erro de rede no toast");
    }

    #[test]
    fn v141_autoplay_off_single_song_plays_alone_and_stops() {
        let rt = rt();
        let _g = rt.enter();
        let song = "s0000000000".to_owned();
        let radio = PlayTarget { video_id: Some(song.clone()), playlist_id: Some(format!("RDAMVM{song}")), params: None };
        let in_album = PlayTarget { video_id: Some(song.clone()), playlist_id: Some("OLAK5uy_stage".into()), params: None };
        for (tag, cmd) in [
            ("song", PlayerCmd::PlayItem(Box::new(item(ItemKind::Song, Some(&song), radio)))),
            ("video", PlayerCmd::PlayItem(Box::new(item(ItemKind::Video, Some(&song), in_album)))),
            ("one", PlayerCmd::PlayTracks { tracks: vec![t(&song)], start: 0, shuffle: false, playlist_id: None }),
        ] {
            let mut r = rig(&rt, false, tag);
            r.ctl.on_cmd(cmd);
            let played = r.play_to_end(|_, f| panic!("{tag}: nenhuma busca com a opção desligada ({f})"));
            assert_eq!(played, std::slice::from_ref(&song), "{tag}");
            assert_eq!(r.events(), through(&played), "{tag}");
            assert_eq!(r.queue(), std::slice::from_ref(&song), "{tag}: sem rádio");
            assert!(r.ctl.fetches.is_empty() && !r.ctl.view().loading_more, "{tag}: {:?}", r.ctl.fetches);
        }
    }

    /// Reprodução automática ligada: a música avulsa vira rádio e a fila cresce pela
    /// continuação; ao fim de um álbum entra o automix e o player segue tocando.
    #[test]
    fn v141_autoplay_on_extends_with_recommendations() {
        let rt = rt();
        let _g = rt.enter();
        let song = "s0000000000".to_owned();
        let mut radio = vec![song.clone()];
        radio.extend(ids('r', 2));
        let more = ids('m', 4);

        let mut r = rig(&rt, true, "radio");
        let play = PlayTarget { video_id: Some(song.clone()), playlist_id: Some(format!("RDAMVM{song}")), params: None };
        r.ctl.on_cmd(PlayerCmd::PlayItem(Box::new(item(ItemKind::Song, Some(&song), play))));
        assert_eq!(r.ctl.fetches, [format!("Queue RDAMVM{song}")], "rádio da música");
        let epoch = r.ctl.queue_epoch;
        let first = WatchQueue { continuation: Some("RAD1".into()), ..wq(&radio, &format!("RDAMVM{song}")) };
        r.ctl.on_queue(epoch, Some(song.clone()), Ok(first));
        assert_eq!(r.ctl.fetches.last().map(String::as_str), Some("Continuation"), "perto do fim: continuação do rádio");
        let epoch = r.ctl.more_epoch;
        r.ctl.on_more(epoch, MoreKind::Continuation, Ok(WatchQueue { continuation: Some("RAD2".into()), ..wq(&more, "RDAMVMx") }));
        assert_eq!(r.queue().len(), 7, "rádio estendido");
        // Toca até a 1ª recomendação da continuação: o player não para.
        for _ in 0..3 {
            let id = r.start();
            r.ctl.on_audio(AudioEvent::Finished(id));
        }
        assert!(!r.ctl.ended && r.ctl.view().queue.index == Some(3), "seguiu para a continuação");

        // Álbum (página) com a opção ligada: automix depois da última faixa.
        let album = ids('a', 3);
        let mut r = rig(&rt, true, "automix");
        let tracks = album.iter().map(|i| t(i)).collect();
        r.ctl.on_cmd(PlayerCmd::PlayTracks { tracks, start: 0, shuffle: false, playlist_id: Some("OLAK5uy_x".into()) });
        let mut played = Vec::new();
        for _ in 0..4 {
            let id = r.start();
            played.push(r.ctl.view().current().unwrap().video_id.clone());
            match r.ctl.fetches.last().map(String::as_str) {
                Some("AutomixProbe") if r.ctl.view().loading_more => {
                    let probe = WatchQueue {
                        automix: Some(PlayTarget { playlist_id: Some("RDAMPLOLAK5uy_x".into()), ..Default::default() }),
                        ..wq(&album, "OLAK5uy_x")
                    };
                    r.ctl.on_more(r.ctl.more_epoch, MoreKind::AutomixProbe, Ok(probe));
                    assert_eq!(r.ctl.fetches.last().map(String::as_str), Some("Automix"));
                    let mix = WatchQueue { continuation: Some("MIX".into()), ..wq(&more, "RDAMPLOLAK5uy_x") };
                    r.ctl.on_more(r.ctl.more_epoch, MoreKind::Automix, Ok(mix));
                }
                _ => {}
            }
            r.ctl.on_audio(AudioEvent::Finished(id));
            assert!(!r.ctl.ended, "não parou no fim do álbum");
        }
        assert_eq!(played[..3], album[..], "o álbum inteiro primeiro");
        assert_eq!(played[3], more[0], "depois a recomendação");
        assert_eq!(&r.ctl.fetches[..2], ["AutomixProbe", "Automix"]);
    }

    /// Auditoria v1.7.1: Stop (tecla de mídia/SMTC) com a faixa ainda resolvendo
    /// cancelava só o motor — a resolução em voo terminava e a faixa começava (ou,
    /// se falhava, o `fail` seguia para a próxima): o Stop não valia.
    #[test]
    fn v171_stop_while_loading_cancels_the_pending_track() {
        let rt = rt();
        let _g = rt.enter();
        let mut r = rig(&rt, true, "stop-loading");
        let cat = ids('a', 3);
        r.ctl.on_cmd(PlayerCmd::PlayTracks { tracks: cat.iter().map(|i| t(i)).collect(), start: 0, shuffle: false, playlist_id: None });
        let l = r.ctl.loading.expect("carregando a 1ª");
        r.ctl.on_cmd(PlayerCmd::Stop);
        assert!(r.ctl.loading.is_none(), "o Stop esquece a faixa em resolução");
        assert!(!r.ctl.view().loading, "a UI não fica em \"carregando\"");
        // A resolução que já estava em voo chega depois (erro): nada mais toca.
        r.ctl.on_resolved(l.id, l.idx, false, cat[0].clone(), Err(anyhow::anyhow!("error sending request for url: dns error")));
        assert!(r.ctl.loading.is_none() && r.ctl.current.is_none(), "parado continua parado: {:?}", r.loading_video());
        assert_eq!(r.events(), ["Stopped"]);
        // Play depois do Stop retoma a mesma faixa.
        r.ctl.on_cmd(PlayerCmd::Play);
        assert_eq!(r.loading_video().as_deref(), Some(cat[0].as_str()));
    }

    /// Auditoria v1.7.1: o rádio de uma música avulsa chega depois que o usuário já
    /// avançou para uma faixa que ele adicionou (Adicionar à fila + Próxima). A fila
    /// nova era ancorada na música do clique: a UI mostrava a faixa errada como
    /// atual e, ao terminar, a que tocava repetia.
    #[test]
    fn v171_radio_arriving_after_next_keeps_the_playing_track_current() {
        let rt = rt();
        let _g = rt.enter();
        let mut r = rig(&rt, true, "radio-late");
        let song = "s0000000000".to_owned();
        let extra = "e0000000000".to_owned();
        let play = PlayTarget { video_id: Some(song.clone()), playlist_id: Some(format!("RDAMVM{song}")), params: None };
        r.ctl.on_cmd(PlayerCmd::PlayItem(Box::new(item(ItemKind::Song, Some(&song), play))));
        let epoch = r.ctl.queue_epoch;
        r.start();
        let later = "f0000000000".to_owned();
        r.ctl.on_cmd(PlayerCmd::Enqueue(Box::new(t(&extra))));
        r.ctl.on_cmd(PlayerCmd::Enqueue(Box::new(t(&later))));
        r.ctl.on_cmd(PlayerCmd::Next);
        let playing = r.start();
        assert_eq!(r.ctl.view().current().map(|t| t.video_id.clone()), Some(extra.clone()));
        // O rádio da música do clique chega agora.
        let mut radio = vec![song.clone()];
        radio.extend(ids('r', 4));
        r.ctl.on_queue(epoch, Some(song.clone()), Ok(wq(&radio, &format!("RDAMVM{song}"))));
        // (Valores lidos antes do assert: a mensagem relê a fila e a trava da `view`
        // não pode estar presa nesse momento.)
        let (q, now) = (r.queue(), r.ctl.view().current().map(|t| t.video_id.clone()));
        assert_eq!(now, Some(extra.clone()), "a atual é a que está tocando: {q:?}");
        let cur = r.ctl.current.expect("slot atual");
        assert_eq!(q[cur.idx], extra, "slot e fila apontam para a mesma faixa: {q:?}");
        assert_eq!(q[..3], [song.clone(), extra.clone(), later.clone()], "adicionadas na ordem em que entraram: {q:?}");
        // Ao terminar, segue para o rádio — sem repetir a que acabou.
        r.events();
        r.ctl.on_audio(AudioEvent::Finished(playing));
        let (next, q) = (r.loading_video().expect("seguiu"), r.queue());
        assert_ne!(next, extra, "a que terminou não repete: {q:?}");
        assert_eq!(next, later, "segue para a outra adicionada: {q:?}");
        assert_eq!(q.iter().filter(|v| **v == extra).count(), 1, "{q:?}");
    }

    /// v1.8.0 (hipótese 2.1 confirmada): o selo "Offline" (`PlayerView::local`)
    /// acompanha a faixa que de fato toca. Antes, a transição gapless/crossfade para
    /// uma faixa baixada zerava o selo (`local = false` fixo no `Started` da
    /// pré-carga) e a "Próxima" com a pré-carga pronta herdava o da anterior.
    #[test]
    fn v18_offline_badge_follows_gapless_and_preloaded_next() {
        let rt = rt();
        let _g = rt.enter();
        let mut r = rig(&rt, false, "local-badge");
        let v = ids('o', 3);
        r.ctl.on_cmd(PlayerCmd::PlayTracks { tracks: v.iter().map(|i| t(i)).collect(), start: 0, shuffle: false, playlist_id: None });
        r.start();
        r.ctl.view().local = false; // a 1ª veio da rede
        // Pré-carga da 2ª: arquivo baixado (o caminho não existe; o motor só registra a falha).
        let prepared = |local: bool| Prepared {
            source: MediaSource::File(std::env::temp_dir().join("ytm-nao-existe.m4a")),
            duration: None,
            gain: 1.0,
            meta: None,
            local,
            tech: TechInfo::default(),
        };
        r.preload_at(900, 1);
        r.ctl.on_resolved(900, 1, true, v[1].clone(), Ok(prepared(true)));
        r.ctl.on_audio(AudioEvent::Started(900)); // transição gapless concluída
        assert_eq!(r.ctl.view().queue.index, Some(1));
        assert!(r.ctl.view().local, "gapless para a faixa baixada mantém o selo Offline");
        // A 3ª vem da rede e já está pré-carregada: "Próxima" pelo caminho rápido.
        r.preload_at(901, 2);
        r.ctl.on_resolved(901, 2, true, v[2].clone(), Ok(prepared(false)));
        r.ctl.on_cmd(PlayerCmd::Next);
        assert_eq!(r.ctl.view().queue.index, Some(2));
        assert!(!r.ctl.view().local, "a faixa da rede não herda o selo da anterior");
    }

    /// 2.0.0 (hipótese 4.2 confirmada): "Próxima" para uma faixa já pré-carregada
    /// (caminho rápido `play_preloaded`) não publicava a ficha técnica — o inspetor
    /// mostrava formato, itag, taxa e LUFS da anterior a faixa inteira (o `Started`
    /// seguinte chega com a pré-carga já zerada) — e a duração continuava a da anterior
    /// até o decodificador abrir a nova. Agora as duas valem desde a troca.
    #[test]
    fn v200_preloaded_next_publishes_tech_and_duration() {
        let rt = rt();
        let _g = rt.enter();
        let mut r = rig(&rt, false, "preloaded-tech");
        let v = ids('p', 3);
        r.ctl.on_cmd(PlayerCmd::PlayTracks { tracks: v.iter().map(|i| t(i)).collect(), start: 0, shuffle: false, playlist_id: None });
        let tech = |itag: u32, kbps: u32| TechInfo { origin: Origin::Streaming, itag: Some(itag), container: Some("m4a".into()), bitrate_kbps: Some(kbps), ..Default::default() };
        let prepared = |secs: u64, tech: TechInfo| Prepared {
            source: MediaSource::File(std::env::temp_dir().join("ytm-nao-existe.m4a")),
            duration: Some(Duration::from_secs(secs)),
            gain: 1.0,
            meta: None,
            local: false,
            tech,
        };
        // A 1ª abre pelo caminho normal: 5 min, AAC 140.
        let l = r.ctl.loading.expect("carregando a 1ª");
        r.ctl.on_resolved(l.id, l.idx, false, v[0].clone(), Ok(prepared(300, tech(140, 128))));
        assert_eq!(r.ctl.view().tech.as_ref().and_then(|t| t.itag), Some(140));
        assert_eq!(r.ctl.engine.status().duration, Some(Duration::from_secs(300)));
        // A 2ª já pré-carregada nos últimos segundos da 1ª: 3 min 20 s, Opus 251.
        r.preload_at(910, 1);
        r.ctl.on_resolved(910, 1, true, v[1].clone(), Ok(prepared(200, tech(251, 135))));
        r.ctl.on_cmd(PlayerCmd::Next);
        assert_eq!(r.ctl.current.map(|c| c.id), Some(910), "caminho rápido (pré-carga)");
        let t = r.ctl.view().tech.clone();
        assert_eq!(t.as_ref().and_then(|t| t.itag), Some(251), "ficha da faixa nova logo na troca: {t:?}");
        assert_eq!(t.as_ref().and_then(|t| t.bitrate_kbps), Some(135));
        assert_eq!(r.ctl.engine.status().duration, Some(Duration::from_secs(200)), "duração da faixa nova, não a da anterior");
        // O `Started` da nova (o decodificador abriu) não troca nada.
        r.ctl.on_audio(AudioEvent::Started(910));
        assert_eq!(r.ctl.view().tech.as_ref().and_then(|t| t.itag), Some(251));
        // Pré-carga sem duração conhecida: "desconhecida" (0), nunca a da anterior.
        r.preload_at(911, 2);
        let mut p = prepared(0, tech(140, 128));
        p.duration = None;
        r.ctl.on_resolved(911, 2, true, v[2].clone(), Ok(p));
        r.ctl.on_cmd(PlayerCmd::Next);
        assert_eq!(r.ctl.current.map(|c| c.id), Some(911));
        assert_ne!(r.ctl.engine.status().duration, Some(Duration::from_secs(200)), "não herda a duração da anterior");
    }

    /// 2.0.0 (latência): com a URL em cache e o loudness já conhecido (guardado no
    /// SQLite), a faixa fica pronta sem a ida ao `player` e com o ganho certo; sem o
    /// loudness, a normalização ainda espera o `player` (aqui sem rede: ganho 1,0).
    /// Medido: o som saía ~210 ms depois do clique só por essa espera.
    #[test]
    fn v200_known_loudness_skips_the_player_wait() {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
        let _g = rt.enter();
        let mut r = rig(&rt, false, "lufs");
        r.ctl.settings.normalize = true;
        let q = r.ctl.settings.quality;
        let url = "https://rr1---sn-teste.googlevideo.com/videoplayback?itag=251&expire=4102444800";
        let (known, unknown) = ("lufsknown01", "lufsunkno01");
        for v in [known, unknown] {
            r.ctl.resolver.cache_for_test(v, q, url);
        }
        r.ctl.resolver.remember_loudness(known, Some(-8.0));
        let mut wait = |id: u64| loop {
            let msg = rt.block_on(tokio::time::timeout(Duration::from_secs(10), r._rx.recv())).expect("resolvido a tempo").expect("canal");
            if let Msg::Resolved { id: got, result, .. } = msg {
                if got == id {
                    break result.expect("pronta");
                }
            }
        };
        let t0 = Instant::now();
        r.ctl.spawn_resolve(501, 0, false, t(known));
        let p = wait(501);
        let fast = t0.elapsed();
        assert_eq!(p.tech.loudness, Some(-8.0), "loudness do cache local");
        assert!((p.gain - crate::audio::engine::normalization_gain(Some(-8.0), true)).abs() < 1e-6, "ganho da normalização: {}", p.gain);
        assert!(fast < Duration::from_millis(150), "sem esperar o player: {fast:?}");
        // Loudness desconhecido: espera o `player` (sem rede aqui → sem ajuste).
        r.ctl.spawn_resolve(502, 0, false, t(unknown));
        let p = wait(502);
        assert_eq!(p.tech.loudness, None);
        assert_eq!(p.gain, 1.0);
    }

    /// v1.8.0 (hipótese 2.2 confirmada): "Pular"/"Bloquear…"/"Pular e remover do
    /// pool" (todos `PlayerCmd::Next`) no **último** item de Song Request não faziam
    /// nada: o pedido seguia até o fim e o `Finished` o punha no pool. Agora é o fim
    /// da fila **sem** `Finished` (só `Stopped`), e o próximo pedido entregue começa
    /// sozinho. Faixa comum na última posição continua como antes (nada acontece).
    #[test]
    fn v18_skip_on_the_last_request_ends_the_queue_without_finished() {
        use crate::models::RequestSource::{Playlist, Queue};
        let rt = rt();
        let _g = rt.enter();
        let mut r = rig(&rt, false, "skip-last");
        let (r1, r2) = (request("q1", "req00000001", Queue), request("q2", "req00000002", Queue));
        r.ctl.on_cmd(PlayerCmd::Requests(vec![r1.clone()]));
        r.start();
        assert_eq!(r.events(), ["TrackChanged:req00000001"]);
        r.ctl.on_cmd(PlayerCmd::Next);
        assert_eq!(r.events(), ["Stopped"], "pulado: nunca Finished (não entra no pool)");
        assert!(r.ctl.ended && r.ctl.current.is_none() && r.ctl.loading.is_none());
        // O ciclo seguinte do Nightbot (o pulado já saiu de lá) entrega o próximo: começa sozinho.
        r.ctl.on_cmd(PlayerCmd::Requests(vec![r2.clone()]));
        assert_eq!(r.loading_video().as_deref(), Some("req00000002"));
        r.start();
        r.events();
        // Item da playlist reserva também é Song Request.
        let reserve = request("pl.x.1", "res00000001", Playlist);
        r.ctl.on_cmd(PlayerCmd::Requests(vec![reserve]));
        r.ctl.on_cmd(PlayerCmd::Next);
        r.start();
        assert_eq!(r.events(), ["TrackChanged:res00000001"]);
        r.ctl.on_cmd(PlayerCmd::Next);
        assert_eq!(r.events(), ["Stopped"]);
        // Faixa comum (catálogo) na última posição: "Próxima" segue sem efeito.
        let mut c = rig(&rt, false, "skip-last-cat");
        c.ctl.on_cmd(PlayerCmd::PlayTracks { tracks: vec![t("cat00000001")], start: 0, shuffle: false, playlist_id: None });
        c.start();
        c.events();
        c.ctl.on_cmd(PlayerCmd::Next);
        assert!(c.events().is_empty() && c.ctl.current.is_some() && !c.ctl.ended, "catálogo: comportamento de antes");
    }

    /// v2.1.4: Música ↔ Vídeo não põe para tocar o que estava parado ou pausado, e a resposta
    /// da busca do clipe só mexe na faixa para a qual foi feita.
    #[test]
    fn v214_switching_versions_keeps_paused_and_stopped() {
        let rt = rt();
        let _g = rt.enter();
        let path = std::env::temp_dir().join(format!("ytm-v214-{}.wav", std::process::id()));
        std::fs::write(&path, crate::audio::local::tests::wav_bytes(8_000, 30.0, "t", "a")).unwrap();
        let ready = || Prepared { source: MediaSource::File(path.clone()), ..missing_file() };
        let clip = || Box::new(Counterpart { track: Track { is_video: true, ..t("clip0000001") }, segments: Vec::new() });
        let switch = |id: &str| PlayerCmd::SetCounterpart { video_id: id.into(), counterpart: clip(), switch: true };
        let playing = |r: &Rig| r.ctl.view().current().map(|t| t.video_id.clone()).unwrap();
        for state in [PlaybackState::Stopped, PlaybackState::Paused, PlaybackState::Playing] {
            let mut r = rig(&rt, false, "v214-pausa");
            let tracks = vec![t("song0000001"), t("song0000002")];
            if state == PlaybackState::Stopped {
                r.ctl.on_cmd(PlayerCmd::Restore(Box::new(SavedPlayer { tracks, index: Some(0), position_secs: 12.0, ..Default::default() })));
            } else {
                r.ctl.on_cmd(PlayerCmd::PlayTracks { tracks, start: 0, shuffle: false, playlist_id: None });
                let id = r.ctl.loading.unwrap().id;
                r.ctl.on_resolved(id, 0, false, "song0000001".into(), Ok(ready()));
                if state == PlaybackState::Paused {
                    r.ctl.on_cmd(PlayerCmd::Pause);
                }
            }
            // Resposta de outra faixa: só anota o vínculo dela.
            r.ctl.on_cmd(switch("song0000002"));
            assert_eq!(playing(&r), "song0000001", "{state:?}");
            assert!(r.ctl.view().queue.items[1].counterpart.is_some() && r.ctl.loading.is_none());
            r.ctl.on_cmd(switch("song0000001"));
            assert_eq!(playing(&r), "clip0000001", "{state:?}");
            if state == PlaybackState::Stopped {
                assert!(r.ctl.loading.is_none() && r.ctl.view().resume_at.is_some(), "espera o play, na posição guardada");
                continue;
            }
            let id = r.ctl.loading.expect("abrindo o clipe").id;
            r.ctl.on_resolved(id, 0, false, "clip0000001".into(), Ok(ready()));
            assert_eq!(r.ctl.engine.status().state == PlaybackState::Paused, state == PlaybackState::Paused, "{state:?}");
            // Play enquanto o clipe ainda abre: vale o play.
            if state == PlaybackState::Paused {
                r.ctl.on_cmd(PlayerCmd::SwitchCounterpart);
                r.ctl.on_cmd(PlayerCmd::TogglePause);
                let id = r.ctl.loading.unwrap().id;
                r.ctl.on_resolved(id, 0, false, "song0000001".into(), Ok(ready()));
                assert_ne!(r.ctl.engine.status().state, PlaybackState::Paused);
            }
            r.ctl.engine.stop();
        }
        let _ = std::fs::remove_file(path);
    }

    /// v2.1.5: com um clipe bem mais curto, a posição depois do fim dele vira o início (buscar
    /// além do fim pularia para a próxima). A música guarda a duração que o motor sabia. E a
    /// faixa que o YouTube diz ser um vídeo passa a ser um na fila.
    #[test]
    fn v215_switch_to_a_shorter_clip() {
        let rt = rt();
        let _g = rt.enter();
        let secs = |s| Some(Duration::from_secs(s));
        let clip = |d| Box::new(Counterpart { track: Track { is_video: true, duration: secs(d), ..t("clip0000001") }, segments: Vec::new() });
        for (at, clip_len, want) in [(12.0, 20, 12), (25.0, 20, 0), (20.0, 20, 0), (25.0, 60, 25)] {
            let mut r = rig(&rt, false, "v215-curto");
            let tracks = vec![Track { duration: secs(30), ..t("song0000001") }];
            r.ctl.on_cmd(PlayerCmd::Restore(Box::new(SavedPlayer { tracks, index: Some(0), position_secs: at, ..Default::default() })));
            r.ctl.on_cmd(PlayerCmd::SetCounterpart { video_id: "song0000001".into(), counterpart: clip(clip_len), switch: true });
            assert_eq!(r.ctl.view().resume_at, secs(want), "{at} s num clipe de {clip_len} s");
            // Tocando: a mesma regra vale para a busca feita quando o clipe abre.
            r.ctl.on_cmd(PlayerCmd::SwitchCounterpart);
            r.ctl.on_cmd(PlayerCmd::IsVideo("song0000001".into()));
            let v = r.ctl.view();
            assert!(v.current().is_some_and(|t| t.video_id == "song0000001" && t.is_video && t.duration == secs(30)));
        }
    }

    /// Faixa "pronta" que o motor real não consegue abrir (os testes não tocam som).
    pub(super) fn missing_file() -> Prepared {
        Prepared {
            source: MediaSource::File(std::env::temp_dir().join("ytm-nao-existe.m4a")),
            duration: None,
            gain: 1.0,
            meta: None,
            local: false,
            tech: TechInfo::default(),
        }
    }

    /// 2.0.2 (Song Request, causa-raiz da UI/OBS presos na faixa anterior): a próxima
    /// já está pré-carregada no motor e um pedido novo do chat chega nos últimos
    /// segundos (o ciclo do Nightbot reenvia a lista). Antes toda mudança da lista
    /// refazia a pré-carga; nos ~3 s finais o decodificador já estava nela e o
    /// `Started` dela era ignorado: o som ia do Pantera para o K-pop e a tela, o SMTC
    /// e o overlay continuavam no Pantera. Agora a pré-carga fica (a próxima é a mesma)
    /// e a transição gapless atualiza tudo na hora.
    #[test]
    fn v202_request_arriving_in_the_last_seconds_keeps_the_preload_and_the_ui_follows() {
        use crate::models::RequestSource::Queue;
        let rt = rt();
        let _g = rt.enter();
        let mut r = rig(&rt, false, "v202-keep");
        let (a, b, c) = (request("q1", "pantera0001", Queue), request("q2", "kpop0000001", Queue), request("q3", "novo0000001", Queue));
        r.ctl.on_cmd(PlayerCmd::Requests(vec![a.clone(), b.clone()]));
        r.start();
        let id = r.ready_preload();
        r.events();
        // Pedido novo no fim da lista (e a mesma lista de novo no ciclo seguinte).
        r.ctl.on_cmd(PlayerCmd::Requests(vec![a.clone(), b.clone(), c.clone()]));
        r.ctl.on_cmd(PlayerCmd::Requests(vec![a.clone(), b.clone(), c.clone()]));
        assert_eq!(r.ctl.preload.as_ref().map(|p| (p.id, p.idx, p.ready)), Some((id, 1, true)), "a próxima não mudou: pré-carga mantida");
        assert!(r.ctl.orphans.is_empty());
        r.ctl.on_audio(AudioEvent::Started(id)); // transição gapless
        assert_eq!(r.current_video().as_deref(), Some("kpop0000001"), "a UI mostra o que está soando");
        assert_eq!(r.ctl.current.map(|s| (s.id, s.idx)), Some((id, 1)));
        assert_eq!(r.events(), ["Finished:pantera0001", "TrackChanged:kpop0000001"], "fim natural da anterior, depois a nova");
        assert_eq!(r.queue(), ["pantera0001", "kpop0000001", "novo0000001"]);
        // Pedido inserido antes da pré-carga (moderador reordenou no Nightbot): a
        // próxima mudou, a pré-carga é refeita para a nova próxima.
        let mut r = rig(&rt, false, "v202-keep-reorder");
        r.ctl.on_cmd(PlayerCmd::Requests(vec![a.clone(), b.clone()]));
        r.start();
        let id = r.ready_preload();
        r.ctl.on_cmd(PlayerCmd::Requests(vec![a.clone(), c.clone(), b.clone()]));
        assert!(r.ctl.preload.as_ref().is_none_or(|p| p.id != id), "próxima nova: pré-carga refeita");
        assert_eq!(r.ctl.orphans.iter().map(|o| o.id).collect::<Vec<_>>(), [id], "a antiga ainda pode começar no motor");
    }

    /// 2.0.2: a próxima mudou nos últimos segundos com o decodificador já na
    /// pré-carga antiga (pedido do chat que fura o sorteado do pool, "Tocar a
    /// seguir", timer "fim da faixa"). O `Started` dela não é mais ignorado: o som
    /// manda. Ainda na fila = vira a atual (a inserida vem logo depois); fora da fila
    /// = segue já para a próxima de verdade; o timer para. Depois de um comando ao
    /// motor (outra faixa escolhida), um `Started` atrasado não muda nada.
    #[test]
    fn v202_started_of_a_dropped_preload_follows_the_audio() {
        use crate::models::RequestSource::{Pool, Queue};
        let rt = rt();
        let _g = rt.enter();
        // (1) Sorteado do pool trocado por um pedido do chat: saiu da fila.
        let mut r = rig(&rt, false, "v202-gone");
        let (a, p, c) = (request("q1", "pantera0001", Queue), request("pool.1", "pool0000001", Pool), request("q2", "kpop0000001", Queue));
        r.ctl.on_cmd(PlayerCmd::Requests(vec![a.clone(), p.clone()]));
        r.start();
        let id = r.ready_preload();
        r.events();
        r.ctl.on_cmd(PlayerCmd::Requests(vec![a.clone(), c.clone()]));
        assert!(r.ctl.preload.as_ref().is_none_or(|x| x.id != id));
        r.ctl.on_audio(AudioEvent::Started(id)); // o decodificador já estava no sorteado
        assert_eq!(r.events(), ["Finished:pantera0001"], "a anterior terminou sozinha");
        assert_eq!(r.loading_video().as_deref(), Some("kpop0000001"), "segue para o pedido do chat");
        assert_eq!(r.current_video().as_deref(), Some("kpop0000001"));
        r.start();
        assert_eq!(r.events(), ["TrackChanged:kpop0000001"], "o sorteado trocado nunca vira a atual");

        // (2) "Tocar a seguir" nos últimos segundos: a pré-carga continua na fila.
        let mut r = rig(&rt, false, "v202-moved");
        let v = ids('m', 3);
        r.ctl.on_cmd(PlayerCmd::PlayTracks { tracks: v.iter().map(|i| t(i)).collect(), start: 0, shuffle: false, playlist_id: None });
        r.start();
        let id = r.ready_preload();
        r.events();
        r.ctl.on_cmd(PlayerCmd::PlayNext(Box::new(t("inserida001"))));
        r.ctl.on_audio(AudioEvent::Started(id));
        assert_eq!(r.queue(), [v[0].as_str(), &v[1], "inserida001", &v[2]], "a que soa vem antes da inserida");
        assert_eq!((r.ctl.view().queue.index, r.ctl.current.map(|s| s.id)), (Some(1), Some(id)));
        assert_eq!(r.current_video(), Some(v[1].clone()));
        assert_eq!(r.events(), [format!("Finished:{}", v[0]), format!("TrackChanged:{}", v[1])]);
        assert!(r.ctl.orphans.is_empty());

        // (3) Outra faixa escolhida depois do descarte: o `Started` atrasado é velho.
        let mut r = rig(&rt, false, "v202-stale");
        r.ctl.on_cmd(PlayerCmd::PlayTracks { tracks: v.iter().map(|i| t(i)).collect(), start: 0, shuffle: false, playlist_id: None });
        r.start();
        let id = r.ready_preload();
        r.ctl.on_cmd(PlayerCmd::PlayNext(Box::new(t("inserida001"))));
        r.ctl.on_cmd(PlayerCmd::PlayIndex(3));
        r.events();
        r.ctl.on_audio(AudioEvent::Started(id));
        assert_eq!(r.loading_video(), Some(v[2].clone()), "a escolhida segue carregando");
        assert!(r.events().is_empty(), "nada de Finished/TrackChanged");

        // (4) Timer "fim da faixa" ligado nos últimos segundos: para depois da atual.
        let mut r = rig(&rt, false, "v202-sleep");
        r.ctl.on_cmd(PlayerCmd::PlayTracks { tracks: v.iter().map(|i| t(i)).collect(), start: 0, shuffle: false, playlist_id: None });
        r.start();
        let id = r.ready_preload();
        r.events();
        r.ctl.on_cmd(PlayerCmd::Sleep(Some(SleepTimer::EndOfTrack)));
        r.ctl.on_audio(AudioEvent::Started(id));
        assert_eq!(r.events(), [format!("Finished:{}", v[0]), "Stopped".to_owned()]);
        assert!(r.ctl.current.is_none() && r.ctl.sleep.is_none());
        assert_eq!(r.ctl.view().queue.index, Some(1), "o próximo play começa a seguinte");
    }

    /// v1.8.0: a fila terminou (pedido pulado no fim) antes de o rádio chegar: quando
    /// ele chega, a reprodução segue (antes ficava em silêncio até o usuário dar play).
    #[test]
    fn v18_radio_arriving_after_the_end_resumes() {
        use crate::models::RequestSource::Queue;
        let rt = rt();
        let _g = rt.enter();
        let mut r = rig(&rt, true, "radio-after-end");
        r.ctl.on_cmd(PlayerCmd::Requests(vec![request("q1", "req00000001", Queue)]));
        r.start();
        r.ctl.on_cmd(PlayerCmd::Next);
        assert!(r.ctl.ended);
        let radio = ids('r', 3);
        let epoch = r.ctl.more_epoch;
        r.ctl.on_more(epoch, MoreKind::Automix, Ok(wq(&radio, "RDAMVMreq00000001")));
        assert_eq!(r.loading_video(), Some(radio[0].clone()), "o rádio começa sozinho");
    }

    /// v1.8.0 (hipótese 2.6 confirmada): arquivo do PC que não abre não passa pelo
    /// "plano B AAC-LC" (não existe stream alternativo) nem pela "recuperação": antes
    /// eram 2–3 aberturas do mesmo arquivo com mensagens de AAC enganosas.
    #[test]
    fn v18_pc_file_failure_skips_aac_fallback_and_recovery() {
        let rt = rt();
        let _g = rt.enter();
        let mut r = rig(&rt, false, "pc-file");
        let pc = |n: &str| Track { local_path: Some(format!("C:\\Musicas\\{n}.mp3")), ..t(&format!("local:{n}")) };
        r.ctl.on_cmd(PlayerCmd::PlayTracks { tracks: vec![pc("a"), pc("b")], start: 0, shuffle: false, playlist_id: None });
        let l = r.ctl.loading.expect("carregando a 1ª");
        r.ctl.on_resolved(l.id, l.idx, false, "local:a".into(), Err(anyhow::anyhow!("formato de áudio não suportado: sondagem recusou")));
        assert_eq!(r.loading_video().as_deref(), Some("local:b"), "uma tentativa só (sem plano B AAC): segue para a próxima");
        // Erro do motor logo no começo (decodificação): também vai direto para a falha.
        let id = r.start();
        r.events();
        r.ctl.on_audio(AudioEvent::Error(id, "erro de decodificação".into()));
        assert!(r.ctl.loading.is_none() && r.ctl.ended, "sem nova abertura do mesmo arquivo");
        // Erro da própria faixa = `Unavailable` (nenhum provedor usa faixa local) + fim da fila.
        assert_eq!(r.events(), ["Unavailable:local:b", "Stopped"]);
    }

    /// v1.8.0: o plano B de uma faixa **baixada** que não abriu vai ao stream AAC-LC
    /// (antes abria o mesmo arquivo offline de novo).
    #[test]
    fn v18_offline_file_fallback_goes_to_the_stream() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let _g = rt.enter();
        let store = Arc::new(crate::cache::store::Store::in_memory(1).unwrap());
        let api = Arc::new(InnerTube::new(crate::api::build_http_client().unwrap(), "pt", "BR"));
        let resolver = Arc::new(Resolver::with_tools(store.clone(), crate::audio::resolver::Tools::default()));
        let dir = std::env::temp_dir().join(format!("ytm-v18-offfb-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let offline = Offline::new(store.clone(), dir.clone(), api.clone(), resolver.clone(), rt.handle().clone(), Arc::new(|| {}));
        let vid = "dQw4w9WgXcQ";
        std::fs::write(dir.join(format!("{vid}.m4a")), [7u8; 32]).unwrap();
        store.offline_put_ext(&t(vid), 32, None, true, "m4a").unwrap();
        let settings = Settings { normalize: false, report_history: false, ..Default::default() };
        let (_h, mut ctl, mut rx, _ev) = PlayerHandle::build(rt.handle(), api, resolver, offline, settings, Arc::new(|| {}));
        let resolve = |ctl: &mut Ctl, rx: &mut UnboundedReceiver<Msg>| -> anyhow::Result<bool> {
            ctl.spawn_resolve(77, 0, false, t(vid));
            match rt.block_on(rx.recv()) {
                Some(Msg::Resolved { result, .. }) => result.map(|p| p.local),
                _ => panic!("sem resposta"),
            }
        };
        assert!(resolve(&mut ctl, &mut rx).unwrap(), "primeiro: o arquivo baixado");
        ctl.aac_fallback = Some(vid.into());
        let fb = resolve(&mut ctl, &mut rx);
        assert!(fb.is_err(), "plano B vai ao stream (aqui sem yt-dlp: erro), nunca ao mesmo arquivo: {fb:?}");
        let _ = std::fs::remove_dir_all(dir);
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

#[cfg(test)]
mod live_v15 {
    use super::*;

    /// O erro real do yt-dlp para vídeos que não existem/foram removidos vira
    /// `Unavailable` (não "sem conexão"): é o que conclui o pedido no Nightbot.
    /// `cargo test live_v15_unavailable -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_v15_unavailable_video_is_classified_as_unavailable() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let resolver = Resolver::new(Arc::new(crate::cache::store::Store::in_memory(1).unwrap()));
        for id in ["aaaaaaaaaaa", "xxxxxxxxxx0"] {
            let e = rt.block_on(resolver.resolve(id, crate::models::AudioQuality::Medium, None)).expect_err("não existe");
            let msg = redact::error(&e);
            println!("{id}: {msg}");
            assert!(Failure::of(&msg).is_unavailable(), "classificado como rede/ferramenta: {msg}");
        }
    }
}
