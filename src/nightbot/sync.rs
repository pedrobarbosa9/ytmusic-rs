//! Tarefa tokio do Song Request (Nightbot): consulta a fila de pedidos, entrega ao
//! controlador do player (`PlayerCmd::Requests`) e mantém o Nightbot em dia
//! quando a faixa pedida termina ou é pulada.
//!
//! - **Ativação por contexto (v1.4)**: não há interruptor salvo. A UI manda
//!   [`NbCmd::Activate`]`(true)` ao entrar na tela Song Request ou tocar algo dela e
//!   `Activate(false)` ao tocar qualquer coisa do catálogo do YouTube Music (álbum,
//!   playlist, busca, rádio, A seguir…). Inativa, a tarefa não consulta a fila, tira
//!   os pedidos/sorteados pendentes da fila do player (a faixa atual termina
//!   normalmente) e nunca injeta pool nem resgate: o álbum toca até o fim. Cada
//!   sessão do app começa inativa.
//! - Polling a cada `nightbot_poll_secs` (5–30 s, padrão 6 s) só com o Song Request
//!   ativo e conta conectada; falha de rede = backoff exponencial até 60 s; 429 =
//!   `Retry-After` (nenhuma chamada à API até lá, nem para concluir pedidos);
//!   401 = renova o token uma vez (senão pede reconexão).
//! - Pedidos (`_currentSong` + `queue`) vão logo depois da faixa atual, na ordem
//!   do Nightbot. Faixa pedida trocada (fim, "Próxima", outra escolhida) ou
//!   player parado = pedido concluído: `queue/skip` se ele é o `_currentSong`,
//!   `DELETE queue/:id` se ainda está na fila (confere o estado antes, para não
//!   pular a música de outro).
//! - **Música atual no Nightbot** (`_currentSong`, painel e o comando nativo `!currentsong`):
//!   quem preenche é o avanço da fila (`skip`, o "Next Song" do player do
//!   Nightbot). Sem o player do Nightbot aberto, um pedido que chega com a fila
//!   parada fica na `queue` e o `_currentSong` vazio. Até a v1.5 o app tocava
//!   esses itens e só os apagava (`DELETE`) no fim: o Nightbot dizia que nada
//!   estava tocando. Agora, quando um pedido da `queue` começa a tocar no app e
//!   o Nightbot está sem música atual (ou com um item do AutoDJ/já concluído aqui),
//!   o app faz dele a atual (`promote` se preciso + `skip`, [`claim_plan`]) e
//!   confere com um `GET`. A atual de outra pessoa que ainda vai tocar nunca é
//!   pulada para isso. Se o servidor não aceitar (a API v1 não documenta o
//!   `_currentSong`), a tentativa para na sessão com um aviso; rede/429 = tenta de
//!   novo no próximo ciclo enquanto o pedido toca.
//! - **Pool comunitário**: pedido que tocou até o fim sozinho
//!   ([`PlayerEvent::Finished`]) entra na tabela `nightbot_request_pool`; pulado
//!   ("Próxima", tecla de mídia, atalho, bandeja, outra faixa escolhida) nunca
//!   entra. Com a opção ligada e nenhum pedido do chat, o próximo sai do pool
//!   (sorteio sem repetir até percorrer o pool inteiro); um pedido novo do chat
//!   substitui o sorteado pendente e toca logo depois da faixa atual.
//!   O pedido que **está tocando** não conta como "fila do chat": com ele sendo o
//!   último, o sorteado já entra como próximo enquanto ele toca (pré-carga e troca
//!   sem silêncio, sem o rádio do pedido no meio). Se o fim natural chegar sem
//!   sorteado na fila (pool vazio até esse fim, ciclo atrasado), a faixa que o
//!   player puxou sozinho (rádio) é trocada na hora por um sorteado
//!   (`pool_rescue`). "Tocar pool agora" ([`NbCmd::PoolPlayNow`]) sorteia e toca já.
//! - Sem pedidos nem pool: a fila/rádio do app continua; com "playlist reserva",
//!   um item aleatório da playlist do Nightbot entra como próximo.
//!
//! - **Moderação (v1.7, [`super::moderation`])**: cada pedido novo do chat passa pela
//!   blacklist (música/artista), pela anti-repetição e pelo cooldown por pessoa;
//!   recusado = concluído no Nightbot (nunca pool) com o motivo na tela. Pedido de
//!   outro provedor (SoundCloud) fica no Nightbot e a tela avisa uma vez. O pool e a
//!   playlist reserva também respeitam a blacklist.
//! - **Testar conexão (v1.7)**: [`NbCmd::Test`] confere o token atual com `GET /1/me`
//!   nesta mesma tarefa (nunca em paralelo com uma renovação).
//! - **Limite de duração** (`nightbot_max_minutes`): pedido mais longo é pulado
//!   (sai do Nightbot como concluído) e o pool não sorteia músicas acima dele.
//! - **Faixa indisponível (v1.5)**: o player avisa com [`PlayerEvent::Unavailable`]
//!   (removida, privada, bloqueada na região, extração impossível — nunca falha de
//!   rede). Pedido do chat: concluído no Nightbot (`skip`/`DELETE`) para não voltar
//!   no próximo ciclo e **nunca** entra no pool. Sorteado do pool/playlist reserva:
//!   consumido e fora do sorteio pelo resto da sessão. O videoId fica marcado na
//!   sessão (outro pedido da mesma música é pulado e concluído sem tocar) e a tela
//!   mostra um aviso curto (`NbStatus.notice`). Antes da v1.5 nada disso existia: o
//!   pedido nunca virava `TrackChanged`, nunca era concluído e cada ciclo o
//!   devolvia ao player — loop infinito de tentativas na mesma faixa.
//!
//! - **Música atual no chat (v2.0)**: [`super::now_command`]. A cada troca de faixa
//!   (de qualquer origem, com o Song Request ativo ou não) o app reescreve o comando
//!   configurado (`!musica`) e, se ligado, anuncia no chat depois de 10 s tocando.
//!   As chamadas saem desta mesma tarefa, em sequência: uma resposta atrasada nunca
//!   sobrescreve uma faixa mais nova (o texto desejado é conferido de novo depois de
//!   cada `PUT`). Escopos `commands`/`channel_send` só com reautorização; 403 nesses
//!   endpoints = "falta permissão" (não derruba a conexão dos pedidos).
//!
//! Tudo que é específico do serviço passa pelo [`SongRequestProvider`]
//! (`NightbotProvider` hoje). Renovação de token: o refresh do Nightbot é de uso
//! único (o antigo deixa de valer). Toda chamada à API sai desta tarefa, que
//! processa um evento por vez (`&mut self`), então duas renovações nunca correm
//! juntas com o mesmo refresh.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::broadcast::{self, error::RecvError};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};

use super::api::{NbError, NightbotApi, QueueState};
use super::moderation::{self, Rules};
use super::now_command::{self, NowState, NowStatus, NowSync, CHANNEL_SEND_SCOPE, COMMANDS_SCOPE};
pub use super::provider::TokenSaver;
use super::provider::{Finish, NightbotProvider, SongRequestProvider};
use super::token::NightbotAuth;
use crate::audio::controller::{PlayerEvent, Repaint};
use crate::cache::store::Store;
use crate::models::{NightbotFallback, PoolEntry, RequestSource, Settings, SongRequest, Track};

const MAX_BACKOFF: Duration = Duration::from_secs(60);
/// Ids concluídos lembrados (evita reinserir um pedido que o Nightbot ainda lista).
const DONE_CAP: usize = 500;
/// Conclusões guardadas para refazer (rede fora/429).
const PENDING_CAP: usize = 20;
/// videoIds indisponíveis lembrados na sessão.
const FAILED_CAP: usize = 200;
/// Quanto tempo o aviso de faixa indisponível fica na tela Song Request.
pub const NOTICE_TTL: Duration = Duration::from_secs(30);
/// v1.7: pedidos ignorados pela moderação mostrados na tela (os mais recentes).
pub const IGNORED_MAX: usize = 5;
/// v1.7: quanto tempo um pedido ignorado fica listado.
pub const IGNORED_TTL: Duration = Duration::from_secs(180);
/// v1.7: pessoas lembradas pelo cooldown.
const COOLDOWN_USERS_MAX: usize = 500;
/// v1.8.0: ciclos de consulta em que o app ainda espera ver o pedido como música
/// atual depois do `promote`+`skip` antes de concluir que o serviço não aceita.
/// Nunca repete o `skip` nesse meio tempo (pularia o próprio pedido).
const CLAIM_VERIFY_POLLS: u8 = 2;

/// Comandos da UI. `A` = credencial do provedor (Nightbot: tokens OAuth).
pub enum NbCmd<A = NightbotAuth> {
    Settings(Box<Settings>),
    /// Liga/desliga o Song Request nesta sessão (contexto da UI, não é preferência).
    Activate(bool),
    Connected(Box<A>),
    Disconnect,
    /// Pedido removido da fila do app: sai do Nightbot também. Leva a faixa (v1.5):
    /// sorteado do pool, item da playlist reserva e AutoDJ (sem quem pediu) ficam
    /// bloqueados por vídeo na sessão — o mesmo vídeo não volta sozinho com outro id.
    Remove(Box<Track>),
    /// Pedido levado ao topo da fila do Nightbot ("Promover").
    Promote(String),
    /// Esvazia o pool comunitário.
    PoolClear,
    /// Tira uma música (videoId) do pool.
    PoolRemove(String),
    /// "Tocar pool agora": sorteia (ou usa o sorteado pendente) e toca já; os
    /// ciclos seguintes continuam sorteando enquanto o chat não pedir nada.
    PoolPlayNow,
    /// Duplo clique numa música do pool (videoId): toca já; o sorteio segue depois.
    PoolPlay(String),
    /// v1.7: a blacklist mudou (a UI gravou no SQLite): reavalia logo.
    BlacklistChanged,
    /// v1.7: "Testar conexão" — confere o token atual no serviço.
    Test,
    /// v2.0: "Testar" da música atual — confere permissões e o comando (só leitura).
    /// v2.1.2: com as opções da tela, salvas ou não.
    NowTest(Box<now_command::NowDraft>),
    /// v2.0: "Usar este comando" — o comando já existente com o nome configurado
    /// passa a ser atualizado pelo app (escolha explícita do usuário).
    NowAdopt,
}

/// v1.7: resultado do "Testar conexão".
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnTest {
    Running,
    /// Nome do canal conectado.
    Ok(String),
    Failed(String),
}

/// Estado mostrado na aba A seguir / Configurações.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NbStatus {
    /// Conta conectada (nome de exibição).
    pub user: Option<String>,
    /// Song Request ativo nesta sessão (pedidos e pool entram na fila do player).
    pub active: bool,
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
    /// v1.5: aviso curto (faixa indisponível pulada) e até quando mostrar.
    pub notice: Option<(String, Instant)>,
    /// v1.7: pedidos ignorados pela moderação/provedor (texto e quando), do mais novo.
    pub ignored: Vec<(String, Instant)>,
    /// v1.7: último "Testar conexão".
    pub test: Option<ConnTest>,
    /// v2.0: música atual no chat (comando e anúncio).
    pub now: NowStatus,
    /// v2.1.2: o `!currentsong` do serviço acompanha o que toca aqui?
    pub native: NativeSong,
}

/// v2.1.2: situação do comando **nativo** do serviço (`!currentsong`). Só aparece em
/// Configurações › Integrações: a tela Song Request fica com a operação da live. Até a
/// v2.1.1 era um aviso naquela tela a cada sessão.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum NativeSong {
    #[default]
    Unknown,
    /// O player do serviço está fechado: a API não deixa ninguém definir a música atual.
    Idle,
    /// O serviço recebeu o pedido de troca e não a fez.
    Refused,
    /// O pedido que toca aqui é a música atual de lá.
    Following,
}

impl NbStatus {
    /// Aviso ainda válido para a tela.
    pub fn notice_text(&self, now: Instant) -> Option<&str> {
        self.notice.as_ref().filter(|(_, until)| now < *until).map(|(t, _)| t.as_str())
    }

    /// v1.7: pedidos ignorados recentes (até [`IGNORED_TTL`]).
    pub fn ignored_recent(&self, now: Instant) -> impl Iterator<Item = &str> {
        self.ignored.iter().filter(move |(_, at)| now.duration_since(*at) < IGNORED_TTL).map(|(t, _)| t.as_str())
    }
}

/// Texto do aviso de faixa indisponível (título cortado; quem pediu, se houver).
pub fn unavailable_notice(t: &Track, source: RequestSource) -> String {
    let mut title: String = t.title.chars().filter(|c| !c.is_control()).take(80).collect();
    if title.is_empty() {
        title = t.video_id.clone();
    }
    match source {
        RequestSource::Current | RequestSource::Queue => match t.request.as_ref().and_then(|r| r.user.as_deref()).filter(|u| !u.is_empty()) {
            Some(u) => format!("Pedido indisponível pulado: \"{title}\" (de @{u})"),
            None => format!("Pedido indisponível pulado: \"{title}\""),
        },
        RequestSource::Pool => format!("Música do pool indisponível pulada: \"{title}\""),
        RequestSource::Playlist => format!("Música da playlist reserva indisponível pulada: \"{title}\""),
    }
}

#[derive(Clone)]
pub struct NightbotHandle {
    tx: UnboundedSender<NbCmd>,
    status: Arc<Mutex<NbStatus>>,
}

pub type RequestSink = Box<dyn Fn(Vec<Track>) + Send + Sync>;
/// Toca uma faixa já (`PlayerCmd::PlayRequest`): "Tocar pool agora" e o resgate
/// do pool quando o último pedido termina sem sorteado na fila.
pub type PlaySink = Box<dyn Fn(Track) + Send + Sync>;

impl NightbotHandle {
    /// `send` entrega os pedidos ao player; `play` toca uma faixa já (pool);
    /// `save` grava tokens renovados (DPAPI); `pool` = banco do app (tabela
    /// `nightbot_request_pool`).
    #[allow(clippy::too_many_arguments)] // dependências injetadas (o teste troca player e disco por fakes)
    pub fn spawn(
        rt: &tokio::runtime::Handle,
        api: NightbotApi,
        events: broadcast::Receiver<PlayerEvent>,
        send: RequestSink,
        play: PlaySink,
        save: TokenSaver,
        settings: &Settings,
        auth: Option<NightbotAuth>,
        pool: Arc<Store>,
        repaint: Repaint,
    ) -> Self {
        let (tx, rx) = unbounded_channel();
        let status = Arc::new(Mutex::new(NbStatus {
            user: auth.as_ref().map(|a| a.user.clone()),
            pool: pool.pool_count(),
            pool_on: settings.nightbot_pool,
            now: NowStatus {
                command: if settings.nightbot_now_command { NowState::Waiting } else { NowState::Off },
                announce: if settings.nightbot_announce { NowState::Waiting } else { NowState::Off },
                command_id: Some(settings.nightbot_now_command_id.clone()).filter(|i| !i.is_empty()),
                test: None,
            },
            ..Default::default()
        }));
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0x9E37_79B9_7F4A_7C15, |d| d.as_nanos() as u64);
        let task = SyncTask {
            provider: NightbotProvider::new(api, save, auth),
            send,
            play,
            active: false,
            poll: poll_interval(settings),
            fallback: settings.nightbot_fallback,
            pool_on: settings.nightbot_pool,
            max_len: max_len(settings),
            pool,
            drawn: HashSet::new(),
            last_drawn: None,
            rng: seed | 1,
            status: status.clone(),
            repaint,
            done: VecDeque::new(),
            playing: None,
            now_video: None,
            live_chat: Vec::new(),
            pool_rescue: None,
            reserve: None,
            reserve_seq: 0,
            backoff: Duration::ZERO,
            next_poll: Instant::now(),
            rate_until: None,
            pending_done: Vec::new(),
            blocked_videos: VecDeque::new(),
            unavailable: VecDeque::new(),
            cleared: true,
            claim_pending: None,
            claim_off: false,
            claim_verify: None,
            rules: Rules::from_settings(settings),
            accepted: VecDeque::new(),
            user_last: HashMap::new(),
            foreign_seen: VecDeque::new(),
            rescreen: false,
            now: NowSync::from_settings(settings),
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

    /// v2.0: id do comando da música atual (a UI grava nas preferências; barato
    /// para ler a cada frame, sem clonar o resto do estado).
    pub fn now_command_id(&self) -> Option<String> {
        self.status.lock().unwrap_or_else(|p| p.into_inner()).now.command_id.clone()
    }
}

fn poll_interval(s: &Settings) -> Duration {
    Duration::from_secs(s.nightbot_poll_secs.clamp(5, 30))
}

/// Duração máxima de um pedido (`None` = sem limite).
fn max_len(s: &Settings) -> Option<Duration> {
    let m = s.nightbot_max_minutes.min(crate::models::MAX_REQUEST_MINUTES);
    (m > 0).then(|| Duration::from_secs(m as u64 * 60))
}

/// Passa do limite? Duração desconhecida nunca é pulada.
pub fn too_long(d: Option<Duration>, max: Option<Duration>) -> bool {
    matches!((d, max), (Some(d), Some(m)) if d > m)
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

/// O que fazer no serviço quando o pedido `id` começa a tocar no app (v1.6.0).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Claim {
    /// Já é a música atual do serviço (nada a fazer).
    Already,
    /// Não está mais na fila (removido no painel/por um moderador): nada a fazer.
    Gone,
    /// A atual é o pedido de outra pessoa que ainda vai tocar aqui: não pula.
    Busy,
    /// v1.8.0: o serviço está sem música atual (Nightbot: o player dele está fechado).
    /// A API v1 não começa a fila — medido na conta real em 02/12/2026: `skip` sem
    /// atual = 400 "no song currently playing", `play` = 200 sem efeito, pedido novo
    /// não vira a atual sozinho. Nada a fazer: o pedido toca aqui e sai por `DELETE`.
    Idle,
    /// Faz dele a atual: `promote` (se não é o 1º da fila) + `skip`.
    Take { promote: bool },
}

/// Decisão pura de [`Claim`]: a atual do serviço pode ser trocada quando é do
/// AutoDJ/playlist (sem quem pediu) ou já foi concluída pelo app (`done`, conclusão
/// ainda não refletida no servidor). Sem atual não há o que trocar ([`Claim::Idle`]).
pub fn claim_plan(state: &QueueState, id: &str, done: &dyn Fn(&str) -> bool) -> Claim {
    if state.current.as_ref().is_some_and(|c| c.id == id) {
        return Claim::Already;
    }
    let Some(pos) = state.queue.iter().position(|q| q.id == id) else {
        return Claim::Gone;
    };
    match &state.current {
        None => Claim::Idle,
        Some(c) if c.user.is_some() && !done(&c.id) => Claim::Busy,
        Some(_) => Claim::Take { promote: pos != 0 },
    }
}

/// v1.8.0: resumo do estado do serviço para o log do "música atual" (sem nomes de
/// quem pediu nem títulos): diagnostica o que o servidor fez com `promote`+`skip`.
pub fn describe(state: &QueueState, id: &str) -> String {
    let current = match &state.current {
        None => "nenhuma".to_owned(),
        Some(c) if c.id == id => "o pedido que toca aqui".to_owned(),
        Some(c) if c.user.is_none() => "item do AutoDJ/playlist (sem quem pediu)".to_owned(),
        Some(_) => "outro pedido do chat".to_owned(),
    };
    let place = match state.queue.iter().position(|q| q.id == id) {
        Some(p) => format!("na fila em {}º de {}", p + 1, state.queue.len()),
        None => format!("fora da fila ({} na fila)", state.queue.len()),
    };
    format!("atual = {current}; pedido {place}")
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

struct SyncTask<P: SongRequestProvider> {
    provider: P,
    send: RequestSink,
    play: PlaySink,
    /// Song Request ativo nesta sessão ([`NbCmd::Activate`]).
    active: bool,
    poll: Duration,
    fallback: NightbotFallback,
    /// "Repetir pedidos concluídos aleatoriamente quando a fila acabar".
    pool_on: bool,
    /// Pedidos/pool mais longos que isto são pulados.
    max_len: Option<Duration>,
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
    /// videoId da faixa atual (qualquer origem; fica com a última depois de parar):
    /// o sorteio evita repeti-la logo em seguida.
    now_video: Option<String>,
    /// Ids dos pedidos do chat vistos no último ciclo.
    live_chat: Vec<String>,
    /// O último pedido do chat terminou sozinho sem sorteado na fila: se o player
    /// seguir para uma faixa que não é pedido (rádio), ela vira um sorteado. Guarda
    /// o videoId que terminou (não sortear a mesma de novo).
    pool_rescue: Option<String>,
    /// Próxima da playlist reserva ou do pool (já entregue ao player).
    reserve: Option<Track>,
    reserve_seq: u64,
    backoff: Duration,
    next_poll: Instant,
    /// 429: nenhuma chamada à API antes disto.
    rate_until: Option<Instant>,
    /// Conclusões que falharam por rede/429 (refeitas no próximo ciclo).
    pending_done: Vec<SongRequest>,
    /// videoIds que não voltam sozinhos ao player nesta sessão: os que o player não
    /// conseguiu tocar (indisponíveis; nem por outro pedido) e os que vinham de uma
    /// fonte automática (pool, playlist reserva, AutoDJ) e foram removidos à mão.
    blocked_videos: VecDeque<String>,
    /// Subconjunto de `blocked_videos`: indisponíveis (vale contra qualquer pedido).
    unavailable: VecDeque<String>,
    /// O player está sem pedidos pendentes (nada a limpar ao desligar).
    cleared: bool,
    /// v1.6.0: pedido tocando que ainda precisa virar a música atual do serviço
    /// (tentativa adiada por rede/429/conta não pronta; refeita a cada ciclo
    /// enquanto ele tocar).
    claim_pending: Option<SongRequest>,
    /// O serviço não aceitou marcar um pedido como atual nesta sessão: não tenta
    /// de novo (evita `promote`/`skip` inúteis a cada faixa).
    claim_off: bool,
    /// v1.8.0: `promote`+`skip` feitos e a leitura logo depois ainda não mostrou o
    /// pedido como atual: os próximos ciclos conferem (até [`CLAIM_VERIFY_POLLS`])
    /// antes de desistir na sessão. Antes uma única leitura atrasada bastava para
    /// desligar a música atual até reiniciar o app.
    claim_verify: Option<(SongRequest, u8)>,
    /// v1.7: cooldown por pessoa e anti-repetição.
    rules: Rules,
    /// v1.7: pedidos do chat já aprovados pela moderação (não são reavaliados).
    accepted: VecDeque<String>,
    /// v1.7: último pedido aceito de cada pessoa (nome em minúsculas).
    user_last: HashMap<String, Instant>,
    /// v1.7: pedidos de outro provedor já avisados (um aviso por pedido).
    foreign_seen: VecDeque<String>,
    /// Blacklist mudou: pedidos já aceitos (fora o que toca) passam por ela de novo.
    rescreen: bool,
    /// v2.0: música atual no chat (comando e anúncio).
    now: NowSync,
}

impl<P: SongRequestProvider> SyncTask<P> {
    async fn run(mut self, mut rx: UnboundedReceiver<NbCmd<P::Auth>>, mut events: broadcast::Receiver<PlayerEvent>) {
        loop {
            let polling = self.active && self.provider.ready();
            let wake = tokio::time::sleep_until(self.next_poll.into());
            // v2.0: comando/anúncio da música atual (independe do Song Request ativo).
            let now_at = self.now.wake(self.rate_until, Instant::now());
            let now_wake = tokio::time::sleep_until(now_at.unwrap_or_else(|| Instant::now() + Duration::from_secs(3600)).into());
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
                _ = now_wake, if now_at.is_some() => self.now_tick().await,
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

    fn is_blocked_video(&self, video_id: &str) -> bool {
        self.blocked_videos.iter().any(|v| v == video_id)
    }

    fn block_video(&mut self, video_id: &str) {
        if !self.is_blocked_video(video_id) {
            self.blocked_videos.push_back(video_id.to_owned());
            if self.blocked_videos.len() > FAILED_CAP {
                self.blocked_videos.pop_front();
            }
        }
    }

    /// O player não conseguiu tocar `t` (v1.5): conclui/descarta sem reenviar.
    async fn on_unavailable(&mut self, t: Track) {
        let Some(r) = t.request.clone() else { return };
        self.block_video(&t.video_id);
        if !self.failed_here(&t.video_id) {
            self.unavailable.push_back(t.video_id.clone());
            if self.unavailable.len() > FAILED_CAP {
                self.unavailable.pop_front();
            }
        }
        self.drawn.insert(t.video_id.clone());
        if self.pool_rescue.as_deref() == Some(t.video_id.as_str()) {
            self.pool_rescue = None;
        }
        if self.playing.as_ref().is_some_and(|p| p.id == r.id) {
            self.playing = None;
        }
        if self.claim_pending.as_ref().is_some_and(|p| p.id == r.id) {
            self.claim_pending = None;
        }
        if self.claim_verify.as_ref().is_some_and(|(p, _)| p.id == r.id) {
            self.claim_verify = None;
        }
        if self.reserve.as_ref().and_then(|x| x.request.as_ref()).is_some_and(|x| x.id == r.id) {
            self.reserve = None;
        }
        let text = unavailable_notice(&t, r.source);
        tracing::info!("{} (o player não conseguiu tocar)", match r.source {
            RequestSource::Current | RequestSource::Queue => "pedido indisponível concluído no Nightbot",
            RequestSource::Pool => "sorteado do pool indisponível descartado",
            RequestSource::Playlist => "item da playlist reserva indisponível descartado",
        });
        self.set_status(|s| s.notice = Some((text, Instant::now() + NOTICE_TTL)));
        // Pedido do chat: sai do Nightbot (skip se é o atual, DELETE se está na fila)
        // e nunca entra no pool; pool/reserva: só fica marcado como concluído.
        self.complete(r).await;
        self.poll_soon();
    }

    /// Pedido que não deve voltar ao player: música indisponível nesta sessão (de
    /// qualquer pedido) ou AutoDJ (sem quem pediu) de um vídeo bloqueado. Um pedido
    /// do chat de uma música só removida à mão (não indisponível) continua valendo:
    /// é um pedido novo de alguém.
    fn unavailable_video(&self, t: &Track) -> bool {
        let auto = t.request.as_ref().is_some_and(|r| r.user.is_none() || is_local_reserve(r));
        self.is_blocked_video(&t.video_id) && (auto || self.failed_here(&t.video_id))
    }

    /// O player falhou com este vídeo nesta sessão (indisponível).
    fn failed_here(&self, video_id: &str) -> bool {
        self.unavailable.iter().any(|v| v == video_id)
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

    async fn on_cmd(&mut self, cmd: NbCmd<P::Auth>) {
        match cmd {
            NbCmd::Settings(s) => {
                self.poll = poll_interval(&s);
                if self.now.apply(&s) {
                    self.set_now(|n| n.command_id = None);
                }
                self.now_reset_states();
                if self.max_len != max_len(&s) {
                    self.max_len = max_len(&s);
                    if self.reserve.as_ref().is_some_and(|t| too_long(t.duration, self.max_len)) {
                        self.reserve = None;
                    }
                    self.poll_soon();
                }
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
                let rules = Rules::from_settings(&s);
                if rules != self.rules {
                    self.rules = rules;
                    self.poll_soon();
                }
                let pool_on = self.pool_on;
                self.set_status(|st| st.pool_on = pool_on);
            }
            NbCmd::Activate(on) => {
                let was = self.active;
                self.active = on;
                if on && !was {
                    self.next_poll = self.rate_until.unwrap_or_else(Instant::now);
                    self.backoff = Duration::ZERO;
                } else if !on && was {
                    // Inativo (o usuário foi tocar o catálogo): pedidos e sorteados
                    // pendentes saem da fila do app; a faixa atual termina normalmente
                    // e nada mais é injetado (nem o resgate do pool).
                    self.pool_rescue = None;
                    self.clear_player();
                }
                self.set_status(|st| st.active = on);
            }
            NbCmd::Connected(auth) => {
                let before = self.provider.user();
                let user = self.provider.connect(*auth);
                // 2.0.0: outra conta (ex.: "Reconectar autorizando" com outro login no
                // navegador): o comando e o histórico de envios eram da anterior.
                if before.is_some_and(|b| b != user) {
                    self.now_forget();
                }
                // Nova autorização (talvez com os escopos da música atual): tenta de novo
                // já (sem a espera de 30 s marcada enquanto estava desconectado).
                self.now.halted = false;
                self.now.announce_halted = false;
                self.now.retry_at = None;
                self.now.fails = 0;
                self.now_reset_states();
                self.next_poll = Instant::now();
                self.set_status(|st| {
                    st.user = Some(user);
                    st.error = None;
                });
            }
            NbCmd::Disconnect => {
                self.provider.disconnect().await;
                self.pending_done.clear();
                self.claim_pending = None;
                self.claim_verify = None;
                self.claim_off = false;
                self.clear_player();
                // 2.0.0: nada da música atual sobrevive à conta: id do comando (as
                // preferências o esquecem junto), "Sincronizado", resultado do Testar e
                // memória de anúncios. Ao conectar de novo, um comando já existente com o
                // nome vira "Usar este comando" — nunca é alterado por suposição.
                self.now_forget();
                self.set_status(|st| {
                    st.user = None;
                    st.error = None;
                    st.native = NativeSong::Unknown;
                });
            }
            NbCmd::Remove(t) => {
                let Some(r) = t.request.clone() else { return };
                if self.reserve.as_ref().and_then(|x| x.request.as_ref()).is_some_and(|x| x.id == r.id) {
                    self.reserve = None;
                }
                // Fonte automática (pool, playlist reserva, AutoDJ sem quem pediu): o
                // mesmo vídeo voltaria com outro id no próximo sorteio/ciclo.
                if is_local_reserve(&r) || r.user.is_none() {
                    self.block_video(&t.video_id);
                    self.drawn.insert(t.video_id.clone());
                }
                if self.playing.as_ref().is_some_and(|p| p.id == r.id) {
                    self.playing = None;
                }
                if self.claim_pending.as_ref().is_some_and(|p| p.id == r.id) {
                    self.claim_pending = None;
                }
                if self.claim_verify.as_ref().is_some_and(|(p, _)| p.id == r.id) {
                    self.claim_verify = None;
                }
                self.mark_done(&r.id);
                self.complete(r).await;
                self.poll_soon();
            }
            NbCmd::Promote(id) => {
                if self.rate_limited() || !self.provider.ready() {
                    self.set_status(|s| s.error = Some("Não foi possível promover agora: tente de novo em instantes".into()));
                    return;
                }
                match self.provider.promote(&id).await {
                    Ok(()) => {
                        tracing::info!("pedido promovido ao topo da fila do {}", self.provider.name());
                        self.poll_soon();
                    }
                    Err(NbError::RateLimited(d)) => self.rate_until = Some(Instant::now() + d),
                    Err(e) => {
                        tracing::warn!("promover pedido: {e}");
                        self.set_status(|s| s.error = Some(format!("Promover: {e}")));
                    }
                }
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
                // Fora do pool e da sessão (um ciclo em voo ou o resgate não a trazem de volta).
                self.block_video(&video_id);
                if self.reserve.as_ref().is_some_and(|t| t.video_id == video_id && self.reserve_is(RequestSource::Pool)) {
                    self.reserve = None;
                    self.poll_soon();
                }
                self.refresh_pool_count();
            }
            NbCmd::PoolPlayNow => {
                self.pool_rescue = None;
                let avoid = self.now_video.clone();
                if !self.pick_pool(avoid.as_deref()) {
                    self.set_status(|s| s.error = Some("O pool da comunidade está vazio".into()));
                    return;
                }
                self.play_reserve();
            }
            NbCmd::BlacklistChanged => {
                self.rescreen = true;
                if self.reserve.as_ref().is_some_and(|t| self.blacklisted(t)) {
                    self.reserve = None;
                }
                self.poll_soon();
            }
            NbCmd::Test => self.test_connection().await,
            NbCmd::NowTest(draft) => {
                self.set_now(|n| n.test = Some("Testando…".into()));
                let text = self.now_test(&draft).await;
                self.set_now(|n| n.test = Some(text));
            }
            NbCmd::NowAdopt => self.now_adopt().await,
            NbCmd::PoolPlay(video_id) => {
                self.pool_rescue = None;
                let Some(e) = self.pool.pool_list().into_iter().find(|e| e.video_id == video_id) else {
                    self.set_status(|s| s.error = Some("Essa música não está mais no pool".into()));
                    return;
                };
                if self.failed_here(&video_id) {
                    let text = "Essa música está indisponível (já falhou nesta sessão)".to_owned();
                    self.set_status(|s| s.notice = Some((text, Instant::now() + NOTICE_TTL)));
                    return;
                }
                self.reserve_seq += 1;
                self.drawn.insert(e.video_id.clone());
                self.last_drawn = Some(e.video_id.clone());
                self.reserve = Some(e.to_track(self.reserve_seq));
                self.play_reserve();
            }
        }
    }

    /// v1.7: confere a conexão (mesma tarefa: nunca concorre com uma renovação).
    async fn test_connection(&mut self) {
        let name = self.provider.name();
        if self.provider.user().is_none() {
            self.set_status(|s| s.test = Some(ConnTest::Failed(format!("Nenhuma conta do {name} conectada"))));
            return;
        }
        if let Some(until) = self.rate_until.filter(|t| Instant::now() < *t) {
            let secs = until.saturating_duration_since(Instant::now()).as_secs().max(1);
            self.set_status(|s| s.test = Some(ConnTest::Failed(format!("O {name} pediu para esperar {secs} s; teste de novo depois"))));
            return;
        }
        self.set_status(|s| s.test = Some(ConnTest::Running));
        let result = self.provider.verify().await;
        let test = match result {
            Ok(user) => {
                let label = if user.is_empty() { self.provider.user().unwrap_or_default() } else { user };
                ConnTest::Ok(label)
            }
            Err(NbError::Unauthorized) => {
                self.mark_broken();
                ConnTest::Failed(format!("O {name} recusou o token: desconecte e conecte de novo"))
            }
            Err(NbError::RateLimited(d)) => {
                self.rate_until = Some(Instant::now() + d);
                ConnTest::Failed(NbError::RateLimited(d).to_string())
            }
            Err(e) => ConnTest::Failed(e.to_string()),
        };
        if let ConnTest::Ok(_) = &test {
            tracing::info!("conexão com o {name} conferida");
        }
        self.set_status(|s| s.test = Some(test));
    }

    /// v1.7: registra um pedido ignorado (moderação/provedor) para a tela.
    fn ignore(&self, text: String) {
        tracing::info!("Song Request: pedido ignorado pela moderação");
        self.set_status(|s| {
            s.ignored.insert(0, (text, Instant::now()));
            s.ignored.truncate(IGNORED_MAX);
        });
    }

    fn was_accepted(&self, id: &str) -> bool {
        self.accepted.iter().any(|a| a == id)
    }

    /// v1.7: aplica blacklist, anti-repetição e cooldown aos pedidos novos do chat
    /// (os já aceitos nesta sessão não são reavaliados). Recusado = concluído no
    /// serviço (sai da fila de lá; nunca entra no pool) e listado na tela.
    async fn moderate(&mut self, state: &QueueState) {
        // Bloqueio novo: pedido aceito antes (ainda esperando) que caiu nele sai também.
        if std::mem::take(&mut self.rescreen) {
            let list = self.pool.blacklist_list();
            let stale: Vec<Track> = plan(state, self.fallback, &|id| self.is_done(id))
                .into_iter()
                .filter(|t| {
                    t.request.as_ref().is_some_and(|r| {
                        is_chat_request(r) && self.was_accepted(&r.id) && !self.playing.as_ref().is_some_and(|p| p.id == r.id)
                    })
                })
                .filter(|t| moderation::blocked(t, &list).is_some())
                .collect();
            for t in stale {
                let (Some(r), Some(why)) = (t.request.clone(), moderation::blocked(&t, &list)) else { continue };
                self.ignore(moderation::reject_notice(&t, &why));
                self.mark_done(&r.id);
                self.complete(r).await;
            }
        }
        let fresh: Vec<Track> = plan(state, self.fallback, &|id| self.is_done(id))
            .into_iter()
            .filter(|t| t.request.as_ref().is_some_and(|r| is_chat_request(r) && !self.was_accepted(&r.id)))
            .collect();
        // Avisa (uma vez) pedidos que o app não toca (SoundCloud, link inválido).
        let foreign: Vec<_> = state
            .current
            .iter()
            .chain(state.queue.iter())
            .filter(|i| i.video_id.is_none() && i.user.is_some() && !self.is_done(&i.id) && !self.foreign_seen.contains(&i.id))
            .cloned()
            .collect();
        for item in foreign {
            self.foreign_seen.push_back(item.id.clone());
            if self.foreign_seen.len() > DONE_CAP {
                self.foreign_seen.pop_front();
            }
            self.ignore(moderation::foreign_notice(&item));
        }
        if fresh.is_empty() {
            return;
        }
        let list = self.pool.blacklist_list();
        let owner = self.provider.user().map(|u| u.to_lowercase());
        let now_unix = crate::cache::url_cache::now_unix();
        for t in fresh {
            let Some(r) = t.request.clone() else { continue };
            let user = r.user.as_deref().unwrap_or_default().to_lowercase();
            // O que já está tocando aqui nunca é recusado depois do fato.
            let playing = self.playing.as_ref().is_some_and(|p| p.id == r.id);
            let exempt = playing || owner.as_deref() == Some(user.as_str());
            let played = self.rules.repeat.is_some_and(|w| self.pool.played_since(&t.video_id, now_unix.saturating_sub(w.as_secs())));
            let since_last = self.user_last.get(&user).map(Instant::elapsed);
            let verdict = if playing { None } else { moderation::screen(&t, &list, &self.rules, played, since_last, exempt) };
            match verdict {
                Some(why) => {
                    self.ignore(moderation::reject_notice(&t, &why));
                    self.mark_done(&r.id);
                    self.complete(r).await;
                }
                None => {
                    self.accepted.push_back(r.id.clone());
                    if self.accepted.len() > DONE_CAP {
                        self.accepted.pop_front();
                    }
                    if !exempt || playing {
                        if self.user_last.len() >= COOLDOWN_USERS_MAX {
                            let cutoff = self.rules.cooldown.unwrap_or_default();
                            self.user_last.retain(|_, at| at.elapsed() < cutoff);
                            if self.user_last.len() >= COOLDOWN_USERS_MAX {
                                self.user_last.clear();
                            }
                        }
                        self.user_last.insert(user, Instant::now());
                    }
                }
            }
        }
    }

    /// v1.7: a faixa (sorteado/reserva) caiu na blacklist?
    fn blacklisted(&self, t: &Track) -> bool {
        moderation::blocked(t, &self.pool.blacklist_list()).is_some()
    }

    /// Toca já o sorteado do pool em `reserve` (consumido no `TrackChanged`).
    fn play_reserve(&mut self) {
        let Some(t) = self.reserve.clone().filter(|t| t.request.as_ref().is_some_and(|r| r.source == RequestSource::Pool)) else {
            return;
        };
        tracing::info!("pool do Nightbot tocado agora");
        self.cleared = false;
        (self.play)(t);
        self.set_status(|s| {
            s.pool_active = true;
            s.pending = 0;
        });
    }

    /// Algum pedido do chat (visto no último ciclo) ainda vai tocar além de `id`?
    fn chat_waiting_besides(&self, id: &str) -> bool {
        self.live_chat.iter().any(|c| c != id && !self.is_done(c))
    }

    async fn on_event(&mut self, ev: PlayerEvent) {
        match &ev {
            PlayerEvent::TrackChanged(t) => self.now.on_track(Some((**t).clone()), Instant::now()),
            PlayerEvent::Stopped => self.now.on_track(None, Instant::now()),
            _ => {}
        }
        match ev {
            PlayerEvent::Finished(t) => {
                // Tocou até o fim sozinho: o pedido do chat entra no pool.
                if let Some(r) = t.request.as_ref().filter(|r| is_chat_request(r)) {
                    self.pool.pool_add(&t, r.user.as_deref());
                    self.refresh_pool_count();
                    tracing::info!("pedido concluído entrou no pool do Nightbot");
                    // Último pedido e nenhum sorteado na fila (pool estava vazio ou o
                    // ciclo não chegou a rodar): o pool assume já na próxima faixa.
                    if self.active && self.pool_on && !self.reserve_is(RequestSource::Pool) && !self.chat_waiting_besides(&r.id) {
                        self.pool_rescue = Some(t.video_id.clone());
                    }
                }
            }
            PlayerEvent::TrackChanged(t) => {
                let new = t.request.clone();
                self.now_video = Some(t.video_id.clone());
                if let Some(avoid) = self.pool_rescue.take() {
                    // O player seguiu sozinho para o rádio/fila normal: troca por um
                    // sorteado (um pedido do chat ou repetir a faixa ficam como estão).
                    if new.is_none() && self.active && self.pool_on && self.pick_pool(Some(&avoid)) {
                        if let Some(prev) = self.playing.take() {
                            self.complete(prev).await;
                        }
                        self.play_reserve();
                        return;
                    }
                }
                // O `skip` que concluiu o anterior já fez o 1º da fila de lá virar a
                // música atual (o "Next Song"): guardado para o pedido novo não levar
                // um segundo `skip` (com uma leitura atrasada da fila, ele pularia o
                // próprio pedido que acabou de virar a atual).
                let mut advanced_to = None;
                if let Some(prev) = self.playing.take() {
                    if new.as_ref().is_some_and(|n| n.id == prev.id) {
                        self.playing = Some(prev); // mesma faixa (repetir/Música↔Vídeo)
                        return;
                    }
                    if let Some(Finish::Skipped { head }) = self.complete(prev).await {
                        advanced_to = head;
                    }
                }
                self.claim_pending = None;
                self.claim_verify = None;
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
                self.playing = new.clone();
                // Pedido da fila do chat começou aqui: vira a música atual do Nightbot
                // (painel e `!currentsong`), depois de concluir o anterior.
                if let Some(n) = new.filter(|n| n.source == RequestSource::Queue && is_chat_request(n)) {
                    if advanced_to.as_deref() == Some(n.id.as_str()) {
                        if !self.claim_off && self.active {
                            tracing::info!("o skip do pedido anterior já fez deste a música atual no {}: só confiro", self.provider.name());
                            self.claim_verify = Some((n, 0));
                            self.poll_soon();
                        }
                    } else {
                        self.claim(n).await;
                    }
                }
            }
            PlayerEvent::Unavailable(t) => self.on_unavailable(*t).await,
            PlayerEvent::Stopped => {
                // Fim da fila (o próximo ciclo entrega o sorteado e o player ocioso
                // começa) ou timer "fim da faixa" (parar é o que o usuário quer).
                self.pool_rescue = None;
                self.claim_pending = None;
                self.claim_verify = None;
                if let Some(prev) = self.playing.take() {
                    self.complete(prev).await;
                }
            }
        }
    }

    fn rate_limited(&self) -> bool {
        self.rate_until.is_some_and(|t| Instant::now() < t)
    }

    // ---- v2.0: música atual no chat ------------------------------------------

    fn set_now(&self, f: impl FnOnce(&mut NowStatus)) {
        self.set_status(|s| f(&mut s.now));
    }

    /// Estado mostrado conforme a configuração (desligado = `Off`; ligado sem nada
    /// feito ainda = `Waiting`).
    fn now_reset_states(&self) {
        let (cmd, ann) = (self.now.command, self.now.announce);
        self.set_now(|n| {
            if !cmd {
                n.command = NowState::Off;
            } else if n.command == NowState::Off {
                n.command = NowState::Waiting;
            }
            if !ann {
                n.announce = NowState::Off;
            } else if n.announce == NowState::Off {
                n.announce = NowState::Waiting;
            }
        });
    }

    fn now_set_id(&mut self, id: Option<String>) {
        self.now.id = id.clone();
        self.set_now(|n| n.command_id = id);
    }

    /// 2.0.0: esquece tudo que a música atual sabia da conta (desconectar, outra
    /// conta). A faixa do player e a configuração continuam.
    fn now_forget(&mut self) {
        self.now_set_id(None);
        let n = &mut self.now;
        n.sent = None;
        n.last_put = None;
        n.retry_at = None;
        n.fails = 0;
        n.halted = false;
        n.announce_at = None;
        n.announced = None;
        n.last_announce = None;
        n.announce_retried = false;
        n.announce_halted = false;
        self.set_now(|s| {
            s.test = None;
            s.command = NowState::Off;
            s.announce = NowState::Off;
        });
        self.now_reset_states();
    }

    /// O token tem `scope`? (Lista vazia = o serviço não informou: tenta, e um 403
    /// vira [`NbError::Scope`].)
    async fn now_scope(&mut self, scope: &str) -> Result<bool, NbError> {
        let g = self.provider.granted().await?;
        Ok(g.is_empty() || g.iter().any(|s| s == scope))
    }

    async fn now_tick(&mut self) {
        if self.rate_limited() {
            return;
        }
        let now = Instant::now();
        if self.now.command_at(now).is_some_and(|at| at <= now) {
            self.now_push().await;
        }
        if self.now.announce_at.is_some_and(|at| at <= Instant::now()) {
            self.now_announce().await;
        }
    }

    /// Escreve o texto desejado no comando (cria se o app ainda não tem um).
    async fn now_push(&mut self) {
        let Some(msg) = self.now.desired.clone() else { return };
        let now = Instant::now();
        if let Err(e) = now_command::validate_command_name(&self.now.name) {
            self.now.halted = true;
            self.set_now(|n| n.command = NowState::Failed(format!("nome do comando inválido: {e}")));
            return;
        }
        if !self.provider.ready() {
            self.now.retry_at = Some(now + Duration::from_secs(30));
            let name = self.provider.name();
            self.set_now(|n| n.command = NowState::Failed(format!("{name} desconectado")));
            return;
        }
        match self.now_scope(COMMANDS_SCOPE).await {
            Ok(true) => {}
            Ok(false) => {
                self.now.halted = true;
                self.set_now(|n| n.command = NowState::NeedsScope(COMMANDS_SCOPE));
                return;
            }
            Err(e) => return self.now_command_error(e, msg),
        }
        self.now.last_put = Some(now);
        let r = match self.now.id.clone() {
            Some(id) => match self.provider.update_command(&id, &msg).await {
                // Apagado no painel do Nightbot: o app cria de novo (se o nome estiver livre).
                Err(NbError::Status(404, _)) => {
                    self.now_set_id(None);
                    self.now_create(&msg).await
                }
                r => r.map(|()| true),
            },
            None => self.now_create(&msg).await,
        };
        match r {
            Ok(true) => {
                tracing::info!("comando de música atual atualizado no {}", self.provider.name());
                self.now.sent = Some(msg.clone());
                self.now.fails = 0;
                self.now.retry_at = None;
                self.set_now(|n| n.command = NowState::Synced { text: msg, at: Instant::now() });
            }
            Ok(false) => {} // conflito: já avisado
            Err(e) => self.now_command_error(e, msg),
        }
    }

    /// Sem comando do app: cria — a menos que já exista um com o nome (de outra
    /// pessoa ou outro bot): esse nunca é tocado sem o usuário escolher
    /// ([`NbCmd::NowAdopt`]). `Ok(true)` = mensagem gravada.
    async fn now_create(&mut self, msg: &str) -> Result<bool, NbError> {
        let list = self.provider.commands().await?;
        if list.iter().any(|c| c.name.eq_ignore_ascii_case(&self.now.name)) {
            self.now.halted = true;
            let name = self.now.name.clone();
            tracing::info!("já existe um comando {name} que não foi criado pelo app: não é alterado");
            self.set_now(|n| n.command = NowState::Conflict(name));
            return Ok(false);
        }
        let name = self.now.name.clone();
        let id = self.provider.create_command(&name, msg).await?;
        self.now_set_id(Some(id));
        Ok(true)
    }

    fn now_command_error(&mut self, e: NbError, msg: String) {
        let now = Instant::now();
        match e {
            NbError::Unauthorized => {
                self.mark_broken();
                self.now.halted = true;
                self.set_now(|n| n.command = NowState::Failed(e.to_string()));
            }
            NbError::Scope(s) => {
                self.now.halted = true;
                self.set_now(|n| n.command = NowState::NeedsScope(s));
            }
            NbError::RateLimited(d) => {
                // O mesmo limite vale para a fila: ninguém chama antes do prazo.
                self.rate_until = Some(now + d);
                self.now.retry_at = Some(now + d);
            }
            NbError::Network(_) | NbError::Status(500..=599, _) => {
                self.now.retry_later(now);
                tracing::debug!("atualizar o comando de música atual: {e}; tento de novo");
                self.set_now(|n| n.command = NowState::Failed(e.to_string()));
            }
            NbError::Status(..) => {
                // Recusa definitiva desta mensagem (ex.: 400): não insiste nela.
                tracing::warn!("Nightbot recusou a mensagem do comando: {e}");
                self.now.sent = Some(msg);
                self.set_now(|n| n.command = NowState::Failed(e.to_string()));
            }
        }
    }

    /// Anúncio da faixa atual (depois de tocar 10 s, respeitando o intervalo).
    async fn now_announce(&mut self) {
        let now = Instant::now();
        self.now.announce_at = None;
        let Some(t) = self.now.track.clone() else { return };
        // v2.1.4: música que virou o clipe dela (ou voltou) já foi anunciada.
        let same = |id: &str| id == t.video_id || t.counterpart.as_ref().is_some_and(|c| c.track.video_id == id);
        if !self.now.announce || self.now.announce_halted || self.now.announced.as_deref().is_some_and(same) {
            return;
        }
        let gap = self.now.gap.max(now_command::SEND_GAP);
        if let Some(next) = self.now.last_announce.map(|l| l + gap).filter(|n| now < *n) {
            self.now.announce_at = Some(next); // dentro do intervalo: só a última vai
            return;
        }
        if !self.provider.ready() {
            return;
        }
        match self.now_scope(CHANNEL_SEND_SCOPE).await {
            Ok(true) => {}
            Ok(false) => {
                self.now.announce_halted = true;
                self.set_now(|n| n.announce = NowState::NeedsScope(CHANNEL_SEND_SCOPE));
                return;
            }
            Err(e) => {
                self.set_now(|n| n.announce = NowState::Failed(e.to_string()));
                return;
            }
        }
        let msg = now_command::render(&self.now.announce_template, now_command::DEFAULT_ANNOUNCE, Some(&t));
        match self.provider.send_chat(&msg).await {
            Ok(()) => {
                self.now.announced = Some(t.video_id.clone());
                self.now.last_announce = Some(now);
                self.set_now(|n| n.announce = NowState::Synced { text: msg, at: Instant::now() });
            }
            // Documentado: 1 mensagem a cada 5 s. Uma nova tentativa, se ainda for a atual.
            Err(NbError::RateLimited(d)) if !self.now.announce_retried => {
                self.now.announce_retried = true;
                self.now.announce_at = Some(now + d.max(now_command::SEND_GAP));
            }
            Err(NbError::Scope(s)) => {
                self.now.announce_halted = true;
                self.set_now(|n| n.announce = NowState::NeedsScope(s));
            }
            Err(e) => {
                if matches!(e, NbError::Unauthorized) {
                    self.mark_broken();
                }
                // Anúncio perdido não é repetido (evita insistir no chat).
                self.now.announced = Some(t.video_id.clone());
                self.set_now(|n| n.announce = NowState::Failed(e.to_string()));
            }
        }
    }

    /// "Testar": permissões e situação do comando, só com leituras. v2.1.2: vale o que está
    /// marcado na tela (`d`); antes valia só o salvo, e quem marcava o comando, reconectava
    /// e testava lia que ele estava desligado.
    async fn now_test(&mut self, d: &now_command::NowDraft) -> String {
        if !self.provider.ready() {
            return format!("Conecte o {} primeiro.", self.provider.name());
        }
        let granted = match self.provider.granted().await {
            Ok(g) => g,
            Err(e) => return format!("Falhou: {e}"),
        };
        let has = |s: &str| granted.is_empty() || granted.iter().any(|g| g == s);
        let mut parts: Vec<String> = Vec::new();
        if let Some(e) = now_command::validate_command_name(&d.name).err().filter(|_| d.command) {
            parts.push(format!("Comando: {e}."));
        } else if d.command {
            if !has(COMMANDS_SCOPE) {
                parts.push("Comando: falta autorizar a permissão \"commands\" (reconecte).".into());
            } else {
                match self.provider.commands().await {
                    Err(e) => parts.push(format!("Comando: falhou ({e}).")),
                    Ok(list) => {
                        let found = list.iter().find(|c| c.name.eq_ignore_ascii_case(&d.name));
                        parts.push(match (found, self.now.id.as_deref()) {
                            (Some(c), Some(id)) if c.id == id => format!("Comando {}: ok, atualizado pelo app.", c.name),
                            (Some(c), _) => format!("Comando {}: já existe e não foi criado pelo app (use \"Usar este comando\" ou outro nome).", c.name),
                            (None, _) => format!("Comando {}: ainda não existe; o app cria na próxima música.", d.name),
                        });
                    }
                }
            }
        }
        if d.announce {
            parts.push(if has(CHANNEL_SEND_SCOPE) {
                "Anúncio: permissão ok (nada foi enviado ao chat).".into()
            } else {
                "Anúncio: falta autorizar a permissão \"channel_send\" (reconecte).".into()
            });
        }
        if parts.is_empty() {
            return "Ligue o comando ou o anúncio para testar.".into();
        }
        if !self.now.is_saved(d) {
            parts.push("Clique em Salvar para começar a valer.".into());
        }
        parts.join(" ")
    }

    /// "Usar este comando": o já existente com o nome passa a ser do app.
    async fn now_adopt(&mut self) {
        if !self.provider.ready() {
            return;
        }
        match self.provider.commands().await {
            Ok(list) => {
                if let Some(c) = list.into_iter().find(|c| c.name.eq_ignore_ascii_case(&self.now.name)) {
                    tracing::info!("comando {} existente escolhido pelo usuário para a música atual", c.name);
                    self.now_set_id(Some(c.id));
                }
                self.now.halted = false;
                self.now.sent = None;
                self.now.retry_at = None;
                self.set_now(|n| n.command = NowState::Waiting);
            }
            Err(e) => self.set_now(|n| n.command = NowState::Failed(e.to_string())),
        }
    }

    /// Credencial perdida de vez: avisa na UI (até reconectar).
    fn mark_broken(&self) {
        if self.provider.broken() {
            let name = self.provider.name();
            self.set_status(|s| s.error = Some(format!("Sessão do {name} expirou — reconecte em Configurações")));
        }
    }

    async fn poll(&mut self) {
        if self.rate_limited() {
            self.next_poll = self.rate_until.unwrap_or_else(Instant::now);
            return;
        }
        if !self.provider.ready() {
            return;
        }
        for r in std::mem::take(&mut self.pending_done) {
            self.complete(r).await;
        }
        if let Some(r) = self.claim_pending.take() {
            if self.playing.as_ref().is_some_and(|p| p.id == r.id) {
                self.claim(r).await;
            }
        }
        if self.rate_limited() || !self.provider.ready() {
            return;
        }
        match self.provider.queue().await {
            Ok(state) => {
                self.backoff = Duration::ZERO;
                self.rate_until = None;
                self.next_poll = Instant::now() + self.poll;
                self.verify_claim(&state);
                // Pedidos acima do limite de duração: pulados também no serviço. v1.8.0:
                // o que **já toca** aqui termina (como na blacklist): baixar o limite no
                // meio dele fazia o `skip` avançar o Nightbot para o próximo pedido com
                // este ainda tocando no app.
                let playing = self.playing.as_ref().map(|p| p.id.clone());
                let long: Vec<SongRequest> = plan(&state, self.fallback, &|id| self.is_done(id))
                    .into_iter()
                    .filter(|t| too_long(t.duration, self.max_len))
                    .filter_map(|t| t.request)
                    .filter(|r| playing.as_ref() != Some(&r.id))
                    .collect();
                for r in long {
                    tracing::info!("pedido acima do limite de duração pulado");
                    self.mark_done(&r.id);
                    self.complete(r).await;
                }
                // Música que já falhou nesta sessão (outro pedido dela): pulada e
                // concluída sem voltar ao player (v1.5, trava contra loop).
                let failed: Vec<SongRequest> = plan(&state, self.fallback, &|id| self.is_done(id))
                    .into_iter()
                    .filter(|t| self.unavailable_video(t))
                    .filter_map(|t| t.request)
                    .collect();
                for r in failed {
                    tracing::info!("pedido de uma música indisponível pulado");
                    self.mark_done(&r.id);
                    self.complete(r).await;
                }
                // v1.7: blacklist, anti-repetição e cooldown nos pedidos novos.
                self.moderate(&state).await;
                let live = plan(&state, self.fallback, &|id| self.is_done(id));
                self.live_chat =
                    live.iter().filter_map(|t| t.request.as_ref()).filter(|r| is_chat_request(r)).map(|r| r.id.clone()).collect();
                // O pedido que já está tocando não "espera": sendo o último, o
                // sorteado entra como próximo enquanto ele toca (sem silêncio e sem
                // o rádio do pedido no meio).
                let playing = self.playing.as_ref().map(|p| p.id.clone());
                let chat = self.live_chat.iter().any(|id| Some(id) != playing.as_ref());
                let mut pending = live.len();
                let mut reqs = live;
                let mut pool_active = false;
                let avoid = self.now_video.clone();
                if !chat && self.pool_on && self.pick_pool(avoid.as_deref()) {
                    // Sem pedido do chat: o pool fura a playlist reserva/AutoDJ.
                    reqs = self.reserve.clone().into_iter().collect();
                    pending = 0;
                    pool_active = true;
                } else if reqs.is_empty() && self.fallback == NightbotFallback::Playlist {
                    self.pick_reserve().await;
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
                if self.provider.broken() {
                    self.mark_broken();
                } else {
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

    /// Garante um sorteado do pool em `reserve`. `false` = pool vazio. `avoid` =
    /// faixa que está tocando/acabou de tocar: só volta com o pool de 1 música.
    fn pick_pool(&mut self, avoid: Option<&str>) -> bool {
        if self.reserve_is(RequestSource::Pool) {
            return true;
        }
        let max = self.max_len;
        let list = self.pool.blacklist_list();
        let mut entries: Vec<PoolEntry> = self
            .pool
            .pool_list()
            .into_iter()
            .filter(|e| !too_long(e.duration, max) && !self.is_blocked_video(&e.video_id))
            .filter(|e| moderation::blocked(&e.to_track(0), &list).is_none())
            .collect();
        if entries.len() > 1 {
            if let Some(a) = avoid {
                entries.retain(|e| e.video_id != a);
            }
        }
        let r = self.rand();
        let Some(i) = draw_from_pool(&entries, &mut self.drawn, self.last_drawn.as_deref(), r) else {
            return false;
        };
        self.reserve_seq += 1;
        self.last_drawn = Some(entries[i].video_id.clone());
        self.reserve = Some(entries[i].to_track(self.reserve_seq));
        true
    }

    async fn pick_reserve(&mut self) {
        if self.reserve_is(RequestSource::Playlist) {
            return;
        }
        match self.provider.reserve_random().await {
            Ok(items) => {
                let max = self.max_len;
                let failed = &self.blocked_videos;
                let list = self.pool.blacklist_list();
                if let Some(mut t) = items
                    .into_iter()
                    .filter(|i| !too_long(i.duration, max))
                    .filter_map(|i| i.to_track(RequestSource::Playlist))
                    .find(|t| moderation::blocked(t, &list).is_none())
                    .filter(|t| !failed.iter().any(|v| *v == t.video_id))
                {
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

    /// Aviso curto na tela Song Request (some sozinho em [`NOTICE_TTL`]).
    fn notice(&self, text: String) {
        self.set_status(|s| s.notice = Some((text, Instant::now() + NOTICE_TTL)));
    }

    /// Pedido `r` (da fila do chat) começou a tocar no app: faz dele a música
    /// atual do serviço quando ela está livre ([`claim_plan`]) e confere. Melhor
    /// esforço: nunca pula a música de outra pessoa, nunca tira pedido de ninguém e
    /// não interfere na conclusão (`complete`) nem no pool.
    async fn claim(&mut self, r: SongRequest) {
        if self.claim_off || !self.active || is_local_reserve(&r) || self.is_done(&r.id) {
            return;
        }
        if self.rate_limited() || !self.provider.ready() {
            self.claim_pending = Some(r);
            return;
        }
        let name = self.provider.name();
        let state = match self.provider.queue().await {
            Ok(s) => s,
            Err(e) => return self.claim_failed(r, e),
        };
        let promote = match claim_plan(&state, &r.id, &|id| self.is_done(id)) {
            Claim::Already => return,
            Claim::Gone => return tracing::debug!("pedido tocando já saiu da fila do {name}"),
            Claim::Busy => return tracing::info!("{name} tem outro pedido como atual: o que toca aqui fica na fila de lá"),
            Claim::Idle => return self.claim_idle(),
            Claim::Take { promote } => promote,
        };
        tracing::info!("{name} antes de marcar o pedido como atual: {}", describe(&state, &r.id));
        if let Err(e) = self.provider.make_current(&r.id, promote).await {
            return self.claim_failed(r, e);
        }
        match self.provider.queue().await {
            Ok(s) if s.current.as_ref().is_some_and(|c| c.id == r.id) => {
                tracing::info!("pedido marcado como música atual no {name}");
                self.set_status(|s| s.native = NativeSong::Following);
            }
            Ok(s) => {
                // v1.8.0: ainda não aparece como atual. Antes isto desligava a tentativa
                // na sessão na hora — uma leitura atrasada bastava. Agora os próximos
                // ciclos conferem (sem repetir o `skip`) antes de desistir.
                tracing::info!("{name} logo depois de promote+skip: {} (confiro nos próximos ciclos)", describe(&s, &r.id));
                self.claim_verify = Some((r, 0));
            }
            Err(e) => {
                tracing::debug!("conferir a música atual no {name}: {e}");
                self.claim_verify = Some((r, 0));
            }
        }
        let soon = Instant::now() + Duration::from_secs(1);
        self.next_poll = self.rate_until.map_or(soon, |t| t.max(soon));
    }

    /// v1.8.0: confere no ciclo de consulta se o pedido que toca virou a música
    /// atual do serviço depois do `promote`+`skip`. Só desiste (aviso + tentativa
    /// desligada na sessão) quando o serviço continua sem mostrá-lo em
    /// [`CLAIM_VERIFY_POLLS`] ciclos seguidos.
    fn verify_claim(&mut self, state: &QueueState) {
        let Some((r, n)) = self.claim_verify.take() else { return };
        if !self.playing.as_ref().is_some_and(|p| p.id == r.id) {
            return;
        }
        let name = self.provider.name();
        if state.current.as_ref().is_some_and(|c| c.id == r.id) {
            tracing::info!("pedido confirmado como música atual no {name} (no {}º ciclo depois do skip)", n + 1);
            self.set_status(|s| s.native = NativeSong::Following);
            return;
        }
        if !state.queue.iter().any(|q| q.id == r.id) {
            // Saiu da fila de lá (moderador, painel): nada a afirmar sobre o serviço.
            tracing::info!("pedido que toca saiu da fila do {name} antes de virar a atual: {}", describe(state, &r.id));
            return;
        }
        if n + 1 < CLAIM_VERIFY_POLLS {
            self.claim_verify = Some((r, n + 1));
            return;
        }
        // O serviço não fez dele a atual (comportamento não documentado na API v1):
        // não insiste nesta sessão. O pedido segue tocando aqui e é concluído no fim
        // como antes (`DELETE`, por ainda estar na fila de lá).
        self.claim_off = true;
        tracing::warn!("{name} não marcou o pedido como música atual ({}); tentativa desligada nesta sessão", describe(state, &r.id));
        self.set_status(|s| s.native = NativeSong::Refused);
    }

    /// v1.8.0: serviço sem música atual ([`Claim::Idle`]; Nightbot com o player
    /// fechado). A causa-raiz do "o Nightbot não recebe a música atual": antes o app
    /// mandava `promote`+`skip`, o `skip` voltava 400 e a tentativa era desligada na
    /// sessão inteira sem aviso — nem abrindo o player depois ela voltava. Agora:
    /// nenhuma chamada e **sem** `claim_off` (com o player aberto, há uma atual e o próximo
    /// pedido volta a ser marcado). A situação fica em [`NbStatus::native`].
    fn claim_idle(&mut self) {
        tracing::info!("{} sem música atual (player dele fechado): a API não deixa marcar o pedido como atual", self.provider.name());
        self.set_status(|s| s.native = NativeSong::Idle);
    }

    /// Falha ao marcar o pedido como atual: rede/429/5xx = de novo no próximo
    /// ciclo (enquanto ele tocar); token = conta quebrada; 404 = o pedido saiu da fila
    /// entre a leitura e o `promote` (nada a fazer); 400 = a atual acabou entre a
    /// leitura e o `skip` ("no song currently playing": como [`Claim::Idle`]); outra
    /// recusa 4xx = desliga na sessão.
    fn claim_failed(&mut self, r: SongRequest, e: NbError) {
        let name = self.provider.name();
        match e {
            NbError::Unauthorized => {
                self.mark_broken();
                self.claim_pending = Some(r);
            }
            NbError::RateLimited(d) => {
                self.rate_until = Some(Instant::now() + d);
                self.claim_pending = Some(r);
            }
            NbError::Network(_) | NbError::Status(500..=599, _) => {
                tracing::debug!("marcar o pedido como atual no {name}: {e}; tento no próximo ciclo");
                self.claim_pending = Some(r);
            }
            // v1.8.0: antes desligava a música atual na sessão inteira por uma corrida
            // com um moderador que removeu o pedido no painel.
            NbError::Status(404, _) => tracing::info!("pedido saiu da fila do {name} antes de virar a atual ({e})"),
            NbError::Status(400, _) => {
                tracing::info!("marcar o pedido como atual no {name}: {e}");
                self.claim_idle();
            }
            NbError::Status(..) | NbError::Scope(_) => {
                self.claim_off = true;
                tracing::warn!("marcar o pedido como atual no {name}: {e}; tentativa desligada nesta sessão");
            }
        }
    }

    /// Pedido tocado/pulado/removido/indisponível: avança o Nightbot **no servidor**
    /// (`skip` se é o atual, `DELETE` se está na fila) sem mexer na música de outra
    /// pessoa. O id já entra em `done` antes da chamada, então o próximo ciclo nunca
    /// o devolve ao player, mesmo que o servidor ainda o liste. v1.5: nada fica em
    /// silêncio — sem conta pronta, sem conexão, 429 ou 5xx = conclusão adiada (refeita
    /// no início de cada ciclo, com aviso); recusa definitiva = aviso para remover no
    /// painel do Nightbot.
    async fn complete(&mut self, r: SongRequest) -> Option<Finish> {
        self.mark_done(&r.id);
        if is_local_reserve(&r) {
            return None;
        }
        if self.rate_limited() || !self.provider.ready() {
            self.defer(r);
            return None;
        }
        // Token recusado no meio do caminho: o provedor renova uma vez e refaz.
        let result = self.provider.finish(&r.id).await;
        let name = self.provider.name();
        let done = match &result {
            Ok(f) => Some(f.clone()),
            Err(_) => None,
        };
        match result {
            Ok(f) => tracing::info!("pedido do {name} concluído ({f:?})"),
            Err(NbError::Unauthorized) => {
                self.mark_broken();
                self.defer(r);
            }
            Err(NbError::Network(e)) => {
                tracing::warn!("{name} sem conexão ao concluir o pedido ({e}); tento de novo");
                self.defer(r);
                self.notice(format!("Sem conexão com o {name}: o pedido sai da fila de lá quando a conexão voltar"));
            }
            Err(NbError::RateLimited(d)) => {
                tracing::warn!("{name} pediu para esperar {} s; concluo o pedido depois", d.as_secs());
                self.rate_until = Some(Instant::now() + d);
                self.defer(r);
            }
            Err(e @ NbError::Status(500..=599, _)) => {
                tracing::warn!("concluir pedido no {name}: {e}; tento de novo");
                self.defer(r);
                self.notice(format!("O {name} está instável: o pedido sai da fila de lá na próxima tentativa"));
            }
            Err(e) => {
                tracing::warn!("concluir pedido no {name}: {e}");
                self.notice(format!("O {name} recusou tirar o pedido da fila ({e}): remova-o no painel do {name}. Aqui ele não volta."));
            }
        }
        // A fila mudou: atualiza logo (respeitando um 429).
        let soon = Instant::now() + Duration::from_secs(1);
        self.next_poll = self.rate_until.map_or(soon, |t| t.max(soon));
        done
    }

    fn defer(&mut self, r: SongRequest) {
        if self.pending_done.len() < PENDING_CAP && !self.pending_done.iter().any(|p| p.id == r.id) {
            self.pending_done.push(r);
        }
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

    /// v1.6.0: quando um pedido da fila vira a música atual do Nightbot.
    #[test]
    fn claim_plan_takes_only_a_free_current() {
        let mut st = fixture();
        let a1 = st.current.clone().unwrap().id; // pedido do chat (com usuário)
        let b2 = st.queue[0].id.clone();
        let other = st.queue[2].id.clone();
        let never = |_: &str| false;
        assert_eq!(claim_plan(&st, &a1, &never), Claim::Already);
        assert_eq!(claim_plan(&st, &b2, &never), Claim::Busy, "nunca pula a atual de outra pessoa");
        assert_eq!(claim_plan(&st, &b2, &|id| id == a1), Claim::Take { promote: false }, "atual já concluída aqui");
        assert_eq!(claim_plan(&st, "sumiu", &never), Claim::Gone);
        // v1.8.0: sem atual (player do Nightbot fechado) a API não começa a fila: nada a fazer.
        st.current = None;
        assert_eq!(claim_plan(&st, &b2, &never), Claim::Idle);
        assert_eq!(claim_plan(&st, &other, &never), Claim::Idle);
        assert_eq!(claim_plan(&st, "sumiu", &never), Claim::Gone);
        // AutoDJ (sem quem pediu) não é pedido de ninguém: pode ser trocado.
        let mut autodj = st.queue[0].clone();
        autodj.id = "autodj".into();
        autodj.user = None;
        st.current = Some(autodj);
        assert_eq!(claim_plan(&st, &b2, &never), Claim::Take { promote: false });
        assert_eq!(claim_plan(&st, &other, &never), Claim::Take { promote: true }, "fora do topo: promove antes");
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
    fn duration_limit() {
        let min = |m: u64| Some(Duration::from_secs(m * 60));
        assert!(too_long(min(9), min(8)));
        assert!(!too_long(min(8), min(8)), "no limite toca");
        assert!(!too_long(None, min(1)), "duração desconhecida nunca é pulada");
        assert!(!too_long(min(600), None), "sem limite");
        let s = Settings { nightbot_max_minutes: 5, ..Default::default() };
        assert_eq!(max_len(&s), min(5));
        assert_eq!(max_len(&Settings::default()), None);
        let huge = Settings { nightbot_max_minutes: 10_000, ..Default::default() };
        assert_eq!(max_len(&huge), min(crate::models::MAX_REQUEST_MINUTES as u64), "limitado");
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
