//! Aplicativo egui: serviços, roteamento, carregamento de telas, mutações e
//! layout (barra superior, lateral, player, fila, conteúdo).

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{self, pos2, vec2, Align2, CursorIcon, Key, Sense};
use tokio::task::AbortHandle;

use super::actions::{Action, CollectionOp, PlayerControl};
use super::clip_hunt;
use super::dialogs::{self, Dialog, DialogAction};
use super::login::{self, LoginAction, LoginUi};
use super::inspector;
use super::lyrics_view;
use super::now_playing::{self, Clip, NowPlayingUi};
use super::palette::{self, PaletteUi};
use super::pages;
use super::panel::{self, Load, PanelState, PanelTab};
use super::player_bar::{self, BarState, PlayerAction, PlayerUi};
use super::router::{Content, Nav, Route};
use super::search_bar::{SearchBar, SearchEvent};
use super::sidebar;
use super::shots::{ShotStep, Shots};
use super::soak::{self, Soak, SoakTab, Step};
use super::song_request::{self, SongRequestUi, SrTab};
use super::thumbs::ThumbCache;
use super::widgets;
use super::theme;
use crate::api::clip::Answer;
use crate::api::innertube::InnerTube;
use crate::api::lyrics_alt::{AltKind, AltProvider};
use crate::audio::controller::{PlayerCmd, PlayerHandle, SleepTimer};
use crate::audio::resolver::Resolver;
use crate::audio::PlaybackState;
use crate::auth::{self, Session};
use crate::cache::paths;
use crate::cache::store::Store;
use crate::models::{
    AccountInfo, BrowseTarget, CloseAction, Continuation, Counterpart, ItemKind, LibrarySort, LibraryTab, LikeStatus, Lyrics, Media, MediaItem, Page, PageChunk,
    PageKind, Privacy, Related, RequestSource, SearchResults, Section, SectionLayout, Settings, Suggestions, Track, VoteStatus,
    WatchInfo,
};
use crate::nightbot::{self, NbCmd, NightbotHandle};
use crate::offline::Offline;
use crate::os::{self, window, OsCmd, OsHandle, UiNotice};
use crate::util::redact;

enum Loaded {
    Page(Box<Page>),
    Stats(Box<crate::models::LocalStats>),
    Chunk { chunk: Box<PageChunk>, tracks: bool },
    Search(Box<SearchResults>),
}

enum Mutation {
    Created(String),
    Edited,
    Deleted(String),
    Added,
    Removed { set_video_id: String },
    Library { playlist_id: String, saved: bool },
    Subscribed(bool),
    /// v1.7: playlist criada pelo "Importar lista de músicas".
    Imported { id: String, count: usize },
    /// Parte das músicas já está na playlist de destino: pergunta antes de adicionar.
    Duplicates { playlist_id: String, playlist: String, video_ids: Vec<String>, dups: Vec<String> },
}

enum AppMsg {
    /// Resposta do `like/*` (a avaliação já está em `likes` desde o clique; `prev`
    /// = valor da sessão antes dele, para desfazer se a API recusar).
    Like { video_id: String, status: LikeStatus, prev: Option<LikeStatus>, result: anyhow::Result<()> },
    Page { state_id: u64, append: bool, result: anyhow::Result<Loaded> },
    Account(anyhow::Result<AccountInfo>),
    Login(anyhow::Result<Session>),
    Suggestions { query: String, result: anyhow::Result<Suggestions> },
    Playlists(anyhow::Result<Vec<(String, String)>>),
    Mutation(anyhow::Result<Mutation>),
    WatchInfo { video_id: String, result: anyhow::Result<WatchInfo> },
    Lyrics { video_id: String, result: anyhow::Result<Option<Lyrics>> },
    /// v2.1.0: romanização ou tradução da letra de `video_id` (`lang` = idioma pedido).
    LyricsAlt { video_id: String, kind: AltKind, lang: String, result: anyhow::Result<Vec<String>> },
    /// v2.1.4: o que a busca `ticket` decidiu sobre o clipe da faixa dela.
    Clip { ticket: u64, result: anyhow::Result<Answer> },
    Related { video_id: String, result: anyhow::Result<Related> },
    /// Todas as faixas de uma playlist/álbum para fixar offline.
    PinTracks { playlist_id: String, title: String, result: anyhow::Result<Vec<Track>> },
    /// `yt-dlp --version` para a tela de Configurações.
    YtdlpVersion(Option<String>),
    /// Resultado do `yt-dlp -U`.
    YtdlpUpdated(anyhow::Result<String>),
    /// Faixas de um álbum/playlist pedidas pelo menu do card.
    CollectionTracks { title: String, op: CollectionOp, result: anyhow::Result<Vec<Track>> },
    /// Fim do "Conectar Nightbot" (janela de autorização + troca do código).
    Nightbot(anyhow::Result<nightbot::token::NightbotAuth>),
    /// Resposta do `feedback` de um voto (a linha já mudou no clique; `prev` desfaz).
    Vote { item_id: String, prev: Box<crate::models::Vote>, result: anyhow::Result<()> },
    /// `deno --version`/`node --version` para o diagnóstico.
    JsVersion(Option<String>),
    /// Última release do GitHub (`manual` = botão nas Configurações).
    AppUpdate { manual: bool, result: anyhow::Result<Option<crate::api::github::Release>> },
    /// Atualizador assistido (v1.4): pacote baixado, conferido e extraído (ou erro).
    AppUpdatePrepared(anyhow::Result<crate::update::Staged>),
    /// Troca de arquivos + reinício: `Err((instalada, mensagem))`.
    AppUpdateApplied(Result<(), (bool, String)>),
    /// v1.5: metadados da música de um link colado (título/artista/capa pelo `next`).
    LinkTrack(anyhow::Result<MediaItem>),
    /// v1.6: arquivos do PC sondados (`play` = tocar já; senão entram na fila) e
    /// quantos foram ignorados.
    LocalFiles { play: bool, tracks: Vec<Track>, skipped: usize },
    /// v1.6: dispositivos de saída para a paleta de comandos.
    Devices(Vec<String>),
    /// v1.7: arquivo da importação lido (nome, texto normalizado); `None` = cancelado.
    ImportFile(anyhow::Result<Option<crate::api::import::ListFile>>),
    /// v1.7: resultado da busca de uma linha da importação.
    ImportFound { generation: u64, index: usize, found: Option<crate::api::import::Match>, failed: bool },
    ImportDone { generation: u64 },
    /// v1.7: pasta da exportação escolhida (`false` = cancelada).
    ExportStarted(bool),
    /// v2.0: lista exportada para arquivo: (nome do arquivo, faixas); `None` = cancelada.
    ListExported(anyhow::Result<Option<(String, usize)>>),
    /// v2.0: limpeza do armazenamento terminou fora da UI: (aviso pronto).
    Cleaned(String),
}

/// Músicas por chamada ao criar/preencher a playlist importada.
const IMPORT_CHUNK: usize = 100;

/// Item tocável da música `video_id` de um link colado, montado com a faixa
/// que o `next` devolveu para ela (o "play" leva a playlist do rádio, então a
/// reprodução automática decide se o rádio entra, como num clique numa música).
pub(crate) fn link_item(video_id: &str, wq: crate::models::WatchQueue) -> anyhow::Result<MediaItem> {
    let t = wq
        .tracks
        .into_iter()
        .find(|t| t.video_id == video_id)
        .ok_or_else(|| anyhow::anyhow!("a música do link não está disponível"))?;
    Ok(MediaItem {
        subtitle: t.artist.clone(),
        artists: t.artist,
        title: t.title,
        thumbnail: t.thumbnail,
        kind: if t.is_video { ItemKind::Video } else { ItemKind::Song },
        video_id: Some(video_id.to_owned()),
        browse: None,
        play: Some(crate::models::PlayTarget { video_id: Some(video_id.to_owned()), playlist_id: wq.playlist_id, params: None }),
        explicit: false,
        color: None,
        artist_refs: t.artists,
        album_id: t.album_id,
        like: t.like,
    })
}

/// O que um link colado vira (pura; testada sem rede). `None` = precisa buscar
/// os metadados da música primeiro ([`link_item`]).
pub(crate) fn link_action(link: &crate::util::validate::MusicLink) -> Option<Action> {
    use crate::util::validate::MusicLink;
    Some(match link {
        // Música dentro de uma playlist/álbum: toca a coleção a partir dela.
        MusicLink::Track { video_id, playlist_id: Some(list) } => Action::PlayTarget(crate::models::PlayTarget {
            video_id: Some(video_id.clone()),
            playlist_id: Some(list.clone()),
            params: None,
        }),
        MusicLink::Track { playlist_id: None, .. } => return None,
        // Álbum (`OLAK5uy_…`) e mix/rádio (`RD…`) tocam direto; playlist abre a página.
        MusicLink::Playlist(id) if id.starts_with("OLAK5uy_") || id.starts_with("RD") => {
            Action::PlayTarget(crate::models::PlayTarget { video_id: None, playlist_id: Some(id.clone()), params: None })
        }
        MusicLink::Playlist(id) => Action::Browse(BrowseTarget::new(format!("VL{id}"))),
        MusicLink::Browse(id) | MusicLink::Artist(id) => Action::Browse(BrowseTarget::new(id.clone())),
    })
}

/// Opções de inicialização (linha de comando).
#[derive(Default)]
pub struct StartOptions {
    pub soak_cycles: Option<u32>,
    /// v2.1.0: `--soak N video`.
    pub soak_video: bool,
    /// `--shots <pasta>`: auditoria visual (capturas da janela por script externo).
    pub shots_dir: Option<std::path::PathBuf>,
    /// v1.8.1: `--shots <pasta> foco` (roteiro curto: mini-player, Tocando agora, geometria).
    pub shots_script: super::shots::Script,
    /// `--tray` (inicialização com o Windows): abre escondido na bandeja.
    pub start_in_tray: bool,
}

impl StartOptions {
    /// Execução automática (soak/capturas): sem sessão, token, fila salva nem som.
    pub fn automated(&self) -> bool {
        self.soak_cycles.is_some() || self.shots_dir.is_some()
    }
}

/// Chave (dados temporários do egui) com a rolagem forçada das Configurações no `--shots`.
pub const SHOTS_SETTINGS_SCROLL: &str = "shots-settings-scroll";
/// `--shots`: Configurações roladas até a seção de áudio.
pub const SHOTS_SETTINGS_AUDIO: &str = "shots-settings-audio";
/// `--shots`: texto do filtro da lista (aberto e ordenado por duração).
pub const SHOTS_FILTER: &str = "shots-filter";
/// `--shots` (2.0.0): situação fictícia da música atual no chat (só desenho).
pub const SHOTS_NOW_DEMO: &str = "shots-now-demo";
/// `--shots`: Configurações roladas até "Sistema e diagnóstico".
pub const SHOTS_SETTINGS_SYSTEM: &str = "shots-settings-system";

#[cfg(test)]
#[path = "layout_tests.rs"]
pub(super) mod layout_tests;

#[cfg(test)]
#[path = "v12_app_tests.rs"]
mod v12_app_tests;

#[cfg(test)]
#[path = "v13_app_tests.rs"]
mod v13_app_tests;

#[cfg(test)]
#[path = "v131_app_tests.rs"]
mod v131_app_tests;

#[cfg(test)]
#[path = "v133_app_tests.rs"]
mod v133_app_tests;

#[cfg(test)]
#[path = "v134_app_tests.rs"]
mod v134_app_tests;
#[cfg(test)]
#[path = "v135_app_tests.rs"]
mod v135_app_tests;
#[cfg(test)]
#[path = "v14_app_tests.rs"]
mod v14_app_tests;
#[cfg(test)]
#[path = "v141_app_tests.rs"]
mod v141_app_tests;
#[cfg(test)]
#[path = "v16_app_tests.rs"]
mod v16_app_tests;
#[cfg(test)]
#[path = "v17_app_tests.rs"]
mod v17_app_tests;
#[cfg(test)]
#[path = "v181_app_tests.rs"]
mod v181_app_tests;
#[cfg(test)]
#[path = "v20_app_tests.rs"]
mod v20_app_tests;
#[cfg(test)]
#[path = "v200_tests.rs"]
mod v200_tests;
#[cfg(test)]
#[path = "v201_app_tests.rs"]
mod v201_app_tests;
#[cfg(all(test, windows))]
#[path = "v210_app_tests.rs"]
mod v210_app_tests;
#[cfg(test)]
#[path = "frame_cost_tests.rs"]
mod frame_cost_tests;
#[cfg(test)]
#[path = "v211_app_tests.rs"]
mod v211_app_tests;
#[cfg(all(test, windows))]
#[path = "v212_app_tests.rs"]
mod v212_app_tests;
#[cfg(all(test, windows))]
#[path = "v213_app_tests.rs"]
mod v213_app_tests;
#[cfg(all(test, windows))]
#[path = "v214_app_tests.rs"]
mod v214_app_tests;
#[cfg(all(test, windows))]
#[path = "v215_app_tests.rs"]
mod v215_app_tests;

/// v2.1.0: passo `Video(true)` do soak em andamento.
struct SoakVideo {
    /// 1º quadro na tela.
    first: Option<Instant>,
    /// Medição depois do aquecimento: (quando, CPU, quadros da janela).
    warm: Option<(Instant, Duration, u64)>,
    seeked: bool,
    last: Option<egui::TextureId>,
    seen: soak::VideoSeen,
}

pub struct YtmApp {
    rt: Option<tokio::runtime::Runtime>,
    handle: tokio::runtime::Handle,
    ctx: egui::Context,
    api: Arc<InnerTube>,
    resolver: Arc<Resolver>,
    store: Arc<Store>,
    offline: Arc<Offline>,
    settings: Settings,
    player: PlayerHandle,
    thumbs: ThumbCache,
    tx: Sender<AppMsg>,
    rx: Receiver<AppMsg>,

    nav: Nav,
    account: Option<AccountInfo>,
    logged_in: bool,
    playlists: Vec<(String, String)>,

    sidebar_open: bool,
    /// v2.1.1: janela estreita com o painel lateral aberto ([`Self::fit_sidebar`]).
    sidebar_tight: bool,
    /// Fechada por [`Self::fit_sidebar`], não pelo usuário: volta quando couber.
    sidebar_auto: bool,
    search: SearchBar,
    suggest_task: Option<AbortHandle>,
    player_ui: PlayerUi,
    panel: PanelState,
    login: LoginUi,
    login_task: Option<AbortHandle>,
    dialog: Option<Dialog>,
    toasts: Vec<(String, Instant)>,
    last_error_seq: u64,
    window_title: String,
    was_minimized: bool,
    soak: Option<Soak>,
    soak_seen: soak::Seen,
    /// v2.1.0: observação do vídeo em andamento no `--soak N video`.
    soak_video: Option<SoakVideo>,
    shots: Option<Shots>,
    /// `--shots`: faixa tocando até a posição alvo (depois pausa). (segundos, início)
    shots_park: Option<(u64, Instant)>,

    os: OsHandle,
    notices: Receiver<UiNotice>,
    #[cfg(windows)]
    hotkeys: Option<os::tray::GlobalHotkeys>,
    /// Mini-player ativo: tamanho da janela completa para restaurar.
    mini: Option<Option<egui::Vec2>>,
    mini_on_top: bool,
    playlists_loading: bool,
    /// Aviso de sessão expirada fechado pelo usuário (até o próximo login).
    expired_dismissed: bool,
    /// yt-dlp e runtime JS encontrados (banner de dependências).
    tools: crate::audio::resolver::Tools,
    /// Aviso de runtime JS ausente dispensado nesta execução.
    js_hint_dismissed: bool,
    /// v1.7.1: `library.db` não abriu e o app usa um banco em memória (aviso no topo).
    db_unavailable: bool,
    /// Grava/restaura a fila (desligado no `--soak` para não sobrescrever a do usuário).
    persist: bool,
    tray_tooltip: String,
    /// Medição do período oculto na bandeja (`--soak`).
    soak_tray: Arc<std::sync::Mutex<Option<soak::TrayStats>>>,
    /// Song Request (tarefa de sincronização dos pedidos do chat).
    nightbot: NightbotHandle,
    nightbot_api: nightbot::api::NightbotApi,
    nightbot_task: Option<AbortHandle>,
    /// Tela Song Request (aba compacta, busca e cópia do pool).
    song_request: SongRequestUi,
    /// Song Request da sessão (v1.4, por contexto): ativo/inativo e se foi o
    /// catálogo do YouTube Music que o desativou. Nunca salvo: cada sessão começa
    /// inativa.
    pub(crate) sr: song_request::SrSession,
    /// A tela Song Request estava aberta no frame anterior (detecta a entrada nela).
    sr_on_screen: bool,
    /// Estado do Nightbot fictício (`--shots` e testes de UI): substitui o da
    /// tarefa de sincronização só para desenhar.
    nb_fake: Option<nightbot::NbStatus>,
    /// "Gostei" feito nesta sessão (vence o valor das linhas carregadas).
    likes: super::likes::Likes,
    /// Liga/desliga a extensão `now_playing.txt` sem reiniciar.
    now_playing: Arc<AtomicBool>,
    /// Saída confirmada (diálogo do X ou "Sair"): o próximo pedido de fechar passa.
    exiting: bool,
    /// Geometria a aplicar no próximo frame (depois dos comandos de viewport).
    pending_rect: Option<[i32; 4]>,
    /// v1.7.1: sem geometria salva, o 1º frame encaixa a janela padrão na área útil.
    fit_first_frame: bool,
    /// v1.8.1: o mini-player foi aberto com a janela completa maximizada (volta maximizada).
    mini_from_maximized: bool,
    /// v1.8.1: maximizar logo depois de aplicar o `pending_rect` (volta do mini-player).
    maximize_after_rect: bool,
    /// `--tray`: esconder no 1º frame.
    start_hidden: bool,
    /// Ctrl+Shift+F neste frame.
    focus_filter: bool,
    /// Debounce da pré-resolução no hover (cursor parado sobre uma música).
    hover: super::widgets::HoverPrewarm,
    /// Versão nova publicada no GitHub (aviso discreto na barra superior).
    app_update: Option<crate::api::github::Release>,
    /// Atualizador assistido (v1.4): tarefa de download/conferência em curso.
    update_job: Option<(Arc<crate::update::Progress>, AbortHandle)>,
    /// Pacote pronto para "Reiniciar e atualizar".
    update_staged: Option<crate::update::Staged>,
    /// Estado quando não há tarefa nem pacote pronto (falha, caminho manual,
    /// trocando os arquivos). Os testes e o `--shots` o põem direto.
    pub(crate) update_state: dialogs::UpdateFlow,
    /// v1.6: tela imersiva Tocando agora (F).
    pub(crate) np: NowPlayingUi,
    /// v2.1.0: modo vídeo (nada existe com ele desligado).
    pub(crate) video: crate::video::Video,
    /// v2.1.0: "Vídeo" escolhido na tela Tocando agora (vale nesta sessão).
    pub(crate) show_video: bool,
    /// v2.1.0: versões em vídeo abertas pelo modo Vídeo ("Música" volta à faixa de origem).
    /// v2.1.4: mais de uma, porque cada música da fila pode ter virado o clipe dela.
    video_from: HashSet<String>,
    /// v2.1.4: busca do clipe da faixa atual (nada existe fora do modo Vídeo).
    pub(crate) clip_hunt: clip_hunt::Hunt,
    /// Testes: de onde vêm os clipes (sem isto, nenhum teste vai à rede).
    #[cfg(test)]
    pub(crate) clip_source: Option<Arc<dyn crate::api::clip::Source>>,
    /// v2.1.0: mini-player pedido com o vídeo em tela cheia (abre no quadro seguinte).
    mini_after_full: bool,
    /// v2.1.0: serviço de tradução (criado no primeiro uso).
    lyrics_alt: Option<Arc<AltProvider>>,
    /// v1.6: paleta de comandos (Ctrl+K).
    pub(crate) palette: PaletteUi,
    /// v1.6: o Windows está no modo claro (Registro; atualizado pela thread `ytm-os`).
    pub(crate) system_light: bool,
    /// v1.6: ajuste de sincronia da letra da faixa atual (id, ms).
    pub(crate) lyrics_offset: (Option<String>, i32),
    /// v1.6: faixa longa com posição lembrada (id, onde parou): aviso "Retomar".
    pub(crate) resume_offer: Option<(String, Duration)>,
    /// v2.0: Inspetor de áudio aberto (painel flutuante).
    pub(crate) inspector_open: bool,
    /// v2.0: limpeza de armazenamento rodando fora da UI (uma por vez).
    pub(crate) cleaning: bool,
    /// v2.0: aviso de "Fila substituída" já fechado (número da substituição).
    pub(crate) undo_dismissed: u64,
    /// v1.6: analisador do visualizador (só existe com ele ligado).
    analyzer: Option<crate::audio::visualizer::Analyzer>,
    /// v1.7: busca da importação em andamento (geração atual + tarefa).
    import_generation: u64,
    import_task: Option<AbortHandle>,
}

/// v1.6: barras do visualizador (barra do player e tela Tocando agora).
const VIZ_BANDS: usize = 40;
/// v1.6: texto do aviso de retomada de faixa longa.
pub const RESUME_BUTTON: &str = "Retomar";

/// "Continuar de onde parou? (1:02:13)" — aviso de faixa longa.
pub fn resume_text(pos: Duration) -> String {
    format!("Continuar de onde parou? Você parou em {}.", crate::models::fmt_duration(pos))
}

impl YtmApp {
    pub fn new(cc: &eframe::CreationContext<'_>, rt: tokio::runtime::Runtime, opts: StartOptions) -> Self {
        paths::clean_audio_tmp();
        let handle = rt.handle().clone();
        let ctx = cc.egui_ctx.clone();
        let http = crate::api::build_http_client().expect("cliente HTTP");
        let mut db_failed = false;
        let store = Arc::new(
            Store::open(&paths::cache_dir().join("library.db"))
                .or_else(|e| {
                    tracing::warn!("banco local indisponível ({}); usando memória", redact::error(&e));
                    db_failed = true;
                    Store::open(std::path::Path::new(":memory:"))
                })
                .expect("SQLite"),
        );
        // Sobra da fase 1 (URLs em JSON): o cache agora vive no SQLite.
        let _ = std::fs::remove_file(paths::cache_dir().join("stream-urls.json"));

        let api = Arc::new(InnerTube::new(http.clone(), "pt", "BR"));
        let resolver = Arc::new(Resolver::new(store.clone()));
        let settings = store.settings();
        // HWND da janela: SMTC, bandeja e ocultar/mostrar pelo Win32.
        {
            use raw_window_handle::{HasWindowHandle, RawWindowHandle};
            if let Ok(h) = cc.window_handle() {
                if let RawWindowHandle::Win32(w) = h.as_raw() {
                    window::set_hwnd(w.hwnd.get());
                }
            }
        }
        let repaint_ctx = ctx.clone();
        // Oculto na bandeja = nenhum repaint (o player segue tocando sem desenhar).
        let repaint: crate::audio::controller::Repaint = Arc::new(move || window::request_repaint(&repaint_ctx));
        let offline =
            Offline::new(store.clone(), paths::offline_dir(), api.clone(), resolver.clone(), handle.clone(), repaint.clone());
        let player =
            PlayerHandle::spawn(&handle, api.clone(), resolver.clone(), offline.clone(), settings.clone(), repaint.clone());
        let video = {
            let source = Arc::new(crate::video::Online { resolver: resolver.clone(), api: api.clone() });
            // 1 ms em vez de "já": o egui responde a "já" com dois quadros (folga de layout),
            // e o vídeo custaria o dobro de GPU.
            let ctx = ctx.clone();
            let repaint = Arc::new(move || window::request_repaint_after(&ctx, Duration::from_millis(1)));
            crate::video::Video::new(handle.clone(), source, video_clock(player.clone()), repaint)
        };
        let now_playing = Arc::new(AtomicBool::new(settings.now_playing_file));
        crate::ext::spawn_host(
            player.subscribe(),
            vec![
                Box::new(crate::ext::history::LocalHistory::new(store.clone())),
                Box::new(crate::ext::now_playing::NowPlayingFile::new(
                    now_playing.clone(),
                    crate::ext::now_playing::NowPlayingFile::default_path(),
                )),
            ],
        );
        // Tema salvo (presets ou JSON do usuário), aplicado antes do 1º frame; v1.6:
        // com "Seguir tema do Windows", o modo claro do sistema usa o Claro.
        let system_light = os::appearance::system_prefers_light().unwrap_or(false);
        theme::apply(
            &ctx,
            theme::resolve_accent(
                theme::effective_id(&settings.theme, settings.follow_system_theme, system_light),
                &settings.accent,
                &theme::themes_dir(),
            ),
        );
        // Nightbot: token DPAPI salvo (nunca no --soak) e tarefa de sincronização.
        let nightbot_api = nightbot::api::NightbotApi::new(http.clone(), nightbot::api::API_BASE);
        let nb_auth = if opts.automated() { None } else { nightbot::token::load() };
        let nb_player = player.clone();
        let nb_play = player.clone();
        let nightbot = NightbotHandle::spawn(
            &handle,
            nightbot_api.clone(),
            player.subscribe(),
            Box::new(move |reqs| nb_player.send(PlayerCmd::Requests(reqs))),
            Box::new(move |t| nb_play.send(PlayerCmd::PlayRequest(Box::new(t)))),
            Box::new(|auth| {
                if let Err(e) = nightbot::token::save(auth) {
                    tracing::warn!("token do Nightbot não salvo: {}", redact::error(&e));
                }
            }),
            &settings,
            nb_auth,
            store.clone(),
            repaint,
        );
        let thumbs = ThumbCache::new(http, handle.clone(), store.clone());
        let (tx, rx) = channel();
        let persist = !opts.automated();
        let (os_handle, notices) = os::spawn(os::OsCtx {
            player: player.clone(),
            api: api.clone(),
            rt: handle.clone(),
            store: store.clone(),
            egui: ctx.clone(),
            settings: settings.clone(),
            persist,
        });
        #[cfg(windows)]
        {
            let (p, s) = (player.clone(), store.clone());
            let quit: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
                if persist {
                    if let Some(r) = window::outer_rect() {
                        s.save_window_geometry(window::geometry_key(), r.map(|v| v as f32));
                    }
                }
                os::shutdown(&p, &s, persist)
            });
            let tp = player.clone();
            let state: os::tray::TrayState = Arc::new(move || {
                let label = tp.view().current().map(os::track_label);
                let playing = matches!(tp.engine().status().state, PlaybackState::Playing | PlaybackState::Buffering | PlaybackState::Loading);
                (label, playing)
            });
            // Testes headless (kittest) não criam ícone de bandeja de verdade.
            if cfg!(test) {
                drop((quit, state));
            } else if let Err(e) = os::tray::install(os_handle.clone(), quit, state) {
                tracing::warn!("ícone da bandeja indisponível: {e:#}");
            }
        }
        // v1.5: Anterior/Reproduzir/Próxima na miniatura e progresso no ícone da barra.
        if !cfg!(test) {
            os::taskbar::install(os_handle.clone());
        }

        let mut app = Self {
            rt: Some(rt),
            handle,
            ctx,
            api,
            resolver,
            store,
            offline,
            settings,
            player,
            thumbs,
            tx,
            rx,
            nav: Nav::new(Route::Home),
            account: None,
            logged_in: false,
            playlists: Vec::new(),
            sidebar_open: true,
            sidebar_tight: false,
            sidebar_auto: false,
            search: SearchBar::default(),
            suggest_task: None,
            player_ui: PlayerUi::default(),
            panel: PanelState::default(),
            login: LoginUi::default(),
            login_task: None,
            dialog: None,
            toasts: Vec::new(),
            last_error_seq: 0,
            window_title: String::new(),
            was_minimized: false,
            soak: opts.soak_cycles.map(|n| Soak::new(n, opts.soak_video)),
            soak_video: None,
            soak_seen: soak::Seen::default(),
            shots: opts.shots_dir.clone().map(|d| Shots::new(d, opts.shots_script)),
            shots_park: None,
            os: os_handle,
            notices,
            #[cfg(windows)]
            hotkeys: None,
            mini: None,
            mini_on_top: true,
            playlists_loading: false,
            expired_dismissed: false,
            tools: Default::default(),
            js_hint_dismissed: false,
            db_unavailable: db_failed && !opts.automated(),
            persist,
            tray_tooltip: String::new(),
            soak_tray: Arc::default(),
            nightbot,
            nightbot_api,
            nightbot_task: None,
            song_request: SongRequestUi::default(),
            sr: song_request::SrSession { active: opts.shots_dir.is_some(), left_for_catalog: false },
            sr_on_screen: false,
            nb_fake: opts.shots_dir.is_some().then(|| nightbot::NbStatus {
                user: Some("MeuCanal".into()),
                active: true,
                requests_enabled: true,
                pool_on: true,
                ..Default::default()
            }),
            likes: Default::default(),
            now_playing,
            exiting: false,
            pending_rect: None,
            fit_first_frame: false,
            mini_from_maximized: false,
            maximize_after_rect: false,
            start_hidden: opts.start_in_tray && !opts.automated(),
            focus_filter: false,
            hover: Default::default(),
            app_update: None,
            update_job: None,
            update_staged: None,
            update_state: dialogs::UpdateFlow::Idle,
            np: NowPlayingUi::default(),
            video,
            show_video: false,
            video_from: HashSet::new(),
            clip_hunt: Default::default(),
            #[cfg(test)]
            clip_source: None,
            mini_after_full: false,
            lyrics_alt: None,
            palette: PaletteUi::default(),
            system_light,
            lyrics_offset: (None, 0),
            resume_offer: None,
            inspector_open: false,
            cleaning: false,
            undo_dismissed: 0,
            analyzer: None,
            import_generation: 0,
            import_task: None,
        };
        // Posição/tamanho da última sessão (só se ainda cabe num monitor conectado).
        if !opts.automated() {
            app.pending_rect = app.saved_rect("window_main");
            app.fit_first_frame = app.pending_rect.is_none();
        }
        if opts.automated() {
            // O soak toca faixas de verdade para exercitar fila/letras/relacionados: sem som.
            app.player_ui.volume = 0.0;
        } else if let Some(saved) = app.store.load_player() {
            // Fila, faixa, posição (pausada), volume, aleatório e repetir da última sessão.
            app.player_ui.volume = saved.volume.clamp(0.0, 1.0);
            app.player_ui.muted = saved.muted;
            if !saved.tracks.is_empty() {
                tracing::info!("restaurando fila salva ({} faixa(s))", saved.tracks.len());
                app.player.send(PlayerCmd::Restore(Box::new(saved)));
            }
        }
        app.set_volume(app.player_ui.effective_volume());
        app.apply_hotkeys();
        // Sem yt-dlp/deno/node: banner fixo com instruções (`deps_banner`).
        app.tools = app.resolver.tools();
        let session = if opts.automated() { None } else { auth::session::load() };
        app.apply_session(session, true);
        if !opts.automated() {
            app.passive_update_check();
        }
        app
    }

    /// Checagem passiva (opcional, 1× a cada 24 h): 10 s depois de abrir, para
    /// não disputar a rede com o início da reprodução.
    fn passive_update_check(&mut self) {
        if !self.settings.update_check {
            return;
        }
        let now = crate::cache::url_cache::now_unix();
        let last = self.store.setting_get("update_checked_at").and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
        if now.saturating_sub(last) < crate::api::github::PASSIVE_INTERVAL_SECS {
            return;
        }
        self.spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(10)).await;
            AppMsg::AppUpdate { manual: false, result: crate::api::github::latest().await }
        });
    }

    fn check_app_update(&mut self) {
        if let Some(Dialog::Settings { about, .. }) = &mut self.dialog {
            about.update = dialogs::UpdateState::Checking;
        }
        self.spawn(async move { AppMsg::AppUpdate { manual: true, result: crate::api::github::latest().await } });
    }

    fn on_app_update(&mut self, manual: bool, result: anyhow::Result<Option<crate::api::github::Release>>) {
        if result.is_ok() {
            self.store.setting_put("update_checked_at", &crate::cache::url_cache::now_unix().to_string());
        }
        let state = match &result {
            Ok(Some(r)) if r.is_newer() => dialogs::UpdateState::Available(r.version_label()),
            Ok(_) => dialogs::UpdateState::UpToDate,
            // v2.0.1: etapa, motivo e host (ex.: limite da API do GitHub para o IP).
            Err(e) => dialogs::UpdateState::Failed(format!(
                "Não foi possível consultar a versão mais recente: {}. Tente mais tarde ou use \"{}\".",
                crate::api::github::user_message(e),
                dialogs::OPEN_RELEASES
            )),
        };
        if let Err(e) = &result {
            tracing::warn!("atualizador: verificação falhou: {}", redact::error(e));
        }
        if let Some(Dialog::Settings { about, .. }) = &mut self.dialog {
            about.update = state.clone();
        }
        if let Ok(Some(r)) = result {
            if r.is_newer() {
                if !manual && self.app_update.is_none() {
                    self.toast(format!("Versão {} do ytmusic-rs disponível", r.version_label()));
                }
                self.app_update = Some(r);
            }
        }
    }

    // ---- atualizador assistido (v1.4) -------------------------------------------

    /// Estado do atualizador para a UI (renovado a cada frame).
    pub(crate) fn update_flow(&self) -> dialogs::UpdateFlow {
        use crate::update::Phase;
        if let Some((p, _)) = &self.update_job {
            let (done, total) = p.bytes();
            return match p.phase() {
                Phase::Download => dialogs::UpdateFlow::Downloading { done, total },
                Phase::Verify => dialogs::UpdateFlow::Verifying,
                Phase::Extract => dialogs::UpdateFlow::Extracting,
            };
        }
        if self.update_state == dialogs::UpdateFlow::Applying {
            return dialogs::UpdateFlow::Applying;
        }
        if let Some(s) = &self.update_staged {
            return dialogs::UpdateFlow::Ready(s.version.clone());
        }
        self.update_state.clone()
    }

    /// Pacote Windows x64 da versão disponível: `None` = não publicado;
    /// `Some(None)` = tamanho só no download (versão lida pela página, v2.0.1).
    fn update_package_size(&self) -> Option<Option<u64>> {
        self.app_update.as_ref().and_then(|r| r.package.as_ref()).map(|p| p.zip.size)
    }

    /// Pasta da instalação que aceita a troca, ou o motivo do caminho manual.
    fn update_install_dir(&self) -> Result<std::path::PathBuf, String> {
        let dir = crate::update::apply::install_dir().map_err(|reason| {
            let mut c = reason.chars();
            c.next().map_or(reason.clone(), |f| f.to_uppercase().collect::<String>() + c.as_str())
        })?;
        crate::update::apply::check_writable(&dir).map_err(|e| crate::update::apply::not_writable_message(&dir, &e))?;
        Ok(dir)
    }

    /// "Baixar e instalar": baixa o `.sha256` e o `.zip`, confere e extrai numa
    /// tarefa; a UI lê o progresso a cada frame.
    fn start_app_update(&mut self) {
        if self.update_job.is_some() || self.update_staged.is_some() || self.update_state.busy() {
            return;
        }
        let Some(release) = self.app_update.clone().filter(|r| r.is_newer()) else {
            self.toast("Nenhuma versão nova para instalar");
            return;
        };
        if release.package.is_none() {
            self.update_state = dialogs::UpdateFlow::Failed("Esta versão não publicou o pacote Windows x64: use a página da versão.".into());
            return;
        }
        if let Err(msg) = self.update_install_dir() {
            tracing::info!("atualização manual: {msg}");
            self.update_state = dialogs::UpdateFlow::Manual(msg);
            return;
        }
        let client = match crate::update::client() {
            Ok(c) => c,
            Err(e) => {
                self.update_state = dialogs::UpdateFlow::Failed(format!("Atualização não iniciada: {}", redact::error(&e)));
                return;
            }
        };
        let progress = Arc::new(crate::update::Progress::default());
        let work = crate::update::updates_dir().join(format!("v{}", release.version_label()));
        let p = progress.clone();
        tracing::info!("atualizador: baixando a versão {}", release.version_label());
        let task = self.spawn(async move {
            let hop = crate::util::validate::is_allowed_update_download;
            AppMsg::AppUpdatePrepared(crate::update::prepare(&client, &release, &work, p, hop).await)
        });
        self.update_state = dialogs::UpdateFlow::Idle;
        self.update_job = Some((progress, task));
    }

    fn on_app_update_prepared(&mut self, result: anyhow::Result<crate::update::Staged>) {
        self.update_job = None;
        match result {
            Ok(staged) => {
                tracing::info!("atualizador: versão {} conferida (SHA-256) e extraída", staged.version);
                self.toast(format!("Versão {} baixada e conferida: reinicie para atualizar", staged.version));
                self.update_staged = Some(staged);
            }
            Err(e) if format!("{e:#}").contains(crate::update::CANCELLED) => {
                self.update_state = dialogs::UpdateFlow::Idle;
                self.toast("Download da atualização cancelado (arquivos apagados)");
            }
            Err(e) => {
                // v2.0.1: a etapa (.sha256/.zip) e o host que respondeu, com o caminho manual ao lado.
                let msg = crate::api::github::user_message(&e);
                tracing::warn!("atualizador: download falhou: {}", redact::error(&e));
                self.update_state = dialogs::UpdateFlow::Failed(format!(
                    "Atualização não concluída: {msg}. Tente de novo ou use \"{}\".",
                    dialogs::OPEN_RELEASES
                ));
            }
        }
    }

    /// "Reiniciar e atualizar": troca os arquivos (com rollback), abre a nova
    /// versão e fecha esta.
    fn apply_app_update(&mut self) {
        let Some(staged) = self.update_staged.clone() else { return };
        let install = match self.update_install_dir() {
            Ok(d) => d,
            Err(msg) => {
                self.update_state = dialogs::UpdateFlow::Manual(msg);
                return;
            }
        };
        self.update_state = dialogs::UpdateFlow::Applying;
        self.spawn(async move {
            let r = tokio::task::spawn_blocking(move || {
                crate::update::apply::apply(&install, &staged.root, &staged.files).map_err(|e| (false, redact::error(&e)))?;
                crate::update::apply::restart(&install).map_err(|e| (true, redact::error(&e)))
            })
            .await
            .unwrap_or_else(|e| Err((false, e.to_string())));
            AppMsg::AppUpdateApplied(r)
        });
    }

    fn on_app_update_applied(&mut self, result: Result<(), (bool, String)>) {
        match result {
            Ok(()) => {
                tracing::info!("atualizador: arquivos trocados; abrindo a nova versão");
                self.exiting = true;
                self.ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Err((installed, e)) => {
                tracing::warn!("atualizador: {e}");
                self.update_staged = None;
                self.update_state = dialogs::UpdateFlow::Failed(if installed {
                    format!("A nova versão foi instalada, mas não abriu sozinha ({e}). Feche e abra o app.")
                } else {
                    format!("Não foi possível instalar (nada foi alterado): {e}")
                });
            }
        }
    }

    /// Paleta da prévia das Configurações (tema + destaque do rascunho).
    fn preview_palette(&self) {
        if let Some(Dialog::Settings { draft, .. }) = &self.dialog {
            self.apply_theme_of(draft);
        }
    }

    /// v1.6: aplica o tema de `s` (o efetivo: com "Seguir tema do Windows", Claro
    /// no modo claro do sistema) com a cor de destaque escolhida.
    fn apply_theme_of(&self, s: &Settings) {
        let id = theme::effective_id(&s.theme, s.follow_system_theme, self.system_light);
        theme::apply(&self.ctx, theme::resolve_accent(id, &s.accent, &theme::themes_dir()));
    }

    /// Reaplica o tema em uso (rascunho das Configurações abertas, senão o salvo).
    fn reapply_theme(&self) {
        match &self.dialog {
            Some(Dialog::Settings { .. }) => self.preview_palette(),
            _ => self.apply_theme_of(&self.settings),
        }
    }

    fn storage_panel(&self) -> dialogs::StoragePanel {
        let (m4a_tracks, webm_tracks) = self.store.offline_ext_counts();
        dialogs::StoragePanel {
            offline_bytes: self.offline.status().used_bytes,
            offline_tracks: self.offline.tracks().len(),
            covers_bytes: self.store.covers_bytes(),
            unpinned: self.offline.unpinned_count(),
            confirm_remove: false,
            m4a_tracks,
            webm_tracks,
        }
    }

    /// v1.7: busca cada linha da importação (a 1ª sozinha descobre o filtro "Músicas";
    /// depois 4 por vez). Os resultados chegam um a um por `AppMsg::ImportFound`.
    fn start_import_search(&mut self) {
        let Some(Dialog::Import(p)) = &mut self.dialog else { return };
        let entries = p.entries();
        if entries.is_empty() {
            p.error = Some("Nenhuma música reconhecida na lista".into());
            return;
        }
        p.rows = entries
            .iter()
            .map(|e| dialogs::ImportRow { entry: e.clone(), found: None, done: false, include: false, failed: false })
            .collect();
        p.stage = dialogs::ImportStage::Searching;
        p.error = None;
        if p.title.trim().is_empty() {
            p.title = p
                .source
                .as_deref()
                .and_then(|s| std::path::Path::new(s).file_stem())
                .map(|s| s.to_string_lossy().chars().filter(|c| !matches!(c, '<' | '>')).take(150).collect())
                .filter(|s: &String| !s.trim().is_empty())
                .unwrap_or_else(|| "Lista importada".to_owned());
        }
        if let Some(t) = self.import_task.take() {
            t.abort();
        }
        self.import_generation += 1;
        let generation = self.import_generation;
        let (api, tx, ctx) = (self.api.clone(), self.tx.clone(), self.ctx.clone());
        let task = self.handle.spawn(async move {
            let send = |index: usize, r: anyhow::Result<Option<crate::api::import::Match>>| {
                if let Err(e) = &r {
                    tracing::warn!("importação: busca falhou: {}", redact::error(e));
                }
                let failed = r.is_err();
                let _ = tx.send(AppMsg::ImportFound { generation, index, found: r.ok().flatten(), failed });
                window::request_repaint(&ctx);
            };
            let mut params = None;
            let mut rest = entries.into_iter().enumerate();
            if let Some((i, e)) = rest.next() {
                let r = crate::api::import::find(&api, &e, &mut params).await;
                send(i, r);
            }
            let sem = Arc::new(tokio::sync::Semaphore::new(4));
            let mut set = tokio::task::JoinSet::new();
            for (i, e) in rest {
                let Ok(permit) = sem.clone().acquire_owned().await else { break };
                let (api, mut p) = (api.clone(), params.clone());
                set.spawn(async move {
                    let _permit = permit;
                    (i, crate::api::import::find(&api, &e, &mut p).await)
                });
                while let Some(Ok((i, r))) = set.try_join_next() {
                    send(i, r);
                }
            }
            while let Some(res) = set.join_next().await {
                if let Ok((i, r)) = res {
                    send(i, r);
                }
            }
            let _ = tx.send(AppMsg::ImportDone { generation });
            window::request_repaint(&ctx);
        });
        self.import_task = Some(task.abort_handle());
    }

    fn stop_import_search(&mut self) {
        if let Some(t) = self.import_task.take() {
            t.abort();
        }
        self.import_generation += 1;
    }

    /// Resumo sanitizado para "Copiar resumo de diagnóstico".
    fn diagnostics(&self) -> String {
        let (ytdlp, js) = match &self.dialog {
            Some(Dialog::Settings { ytdlp, about, .. }) => (ytdlp.version.clone(), about.js_runtime.clone()),
            _ => (None, None),
        };
        let tools = self.resolver.tools();
        let st = self.offline.status();
        let inputs = crate::util::diag::DiagInputs {
            ytdlp,
            ytdlp_location: tools.ytdlp.is_some().then(|| tools.ytdlp_origin.label()),
            js_location: tools.js_runtime.is_some().then(|| tools.js_origin.label()),
            js_runtime: js.or_else(|| tools.js_runtime.as_deref().and_then(|r| r.split(':').next()).map(str::to_owned)),
            logged_in: self.logged_in,
            nightbot_connected: self.nb_status().user.is_some(),
            nightbot_active: self.nb_status().active,
            settings: self.settings.clone(),
            offline_bytes: st.used_bytes,
            offline_tracks: self.offline.tracks().len(),
            covers_bytes: self.store.covers_bytes(),
            warnings: crate::util::diag::recent_warnings(&paths::cache_dir(), 15),
        };
        crate::util::diag::summary(&inputs)
    }

    fn toast(&mut self, msg: impl Into<String>) {
        self.toasts.push((redact::redact(&msg.into()), Instant::now()));
        if self.toasts.len() > 4 {
            self.toasts.remove(0);
        }
    }

    /// Abre uma página oficial no navegador padrão (`os::browser::open`: allowlist +
    /// `ShellExecuteW`). Devolve o erro já em pt-BR (também mostrado em toast).
    /// O `ctx.open_url` do egui não serve: sem o recurso `links` ele não faz nada.
    fn open_external(&mut self, url: &str) -> Result<(), String> {
        match crate::os::browser::open(url) {
            Ok(()) => Ok(()),
            Err(e) => {
                tracing::warn!("abrir no navegador: {}", redact::error(&e));
                let msg = format!("Não foi possível abrir o navegador: {}. Acesse manualmente: {url}", redact::error(&e));
                self.toast(msg.clone());
                Err(msg)
            }
        }
    }

    /// Botão "Colar" do Client ID/Secret: lê a área de transferência do Windows e
    /// substitui o campo (aparado, sem controles, no limite do campo). O texto nunca
    /// vai para toast/log; o do Secret é zerado depois de copiado para o painel.
    fn paste_nightbot_field(&mut self, field: dialogs::NightbotField) {
        let read = crate::os::clipboard::get_text().map(zeroize::Zeroizing::new);
        let Some(Dialog::Settings { draft, nightbot, .. }) = &mut self.dialog else { return };
        let msg = match read {
            Ok(text) => match dialogs::pasted_credential(&text, field.max_chars()) {
                Some(value) => {
                    let value = zeroize::Zeroizing::new(value);
                    let target = match field {
                        dialogs::NightbotField::ClientId => &mut draft.nightbot_client_id,
                        dialogs::NightbotField::ClientSecret => &mut nightbot.secret,
                    };
                    zeroize::Zeroize::zeroize(target);
                    target.push_str(&value);
                    nightbot.error = None;
                    format!("{} colado", field.label())
                }
                None => {
                    nightbot.error = Some(format!("Nada para colar no {}: copie o valor no site do Nightbot", field.label()));
                    "A área de transferência não tem texto".to_owned()
                }
            },
            Err(e) => {
                let msg = format!("Não foi possível colar no {}: {}", field.label(), redact::error(&e));
                nightbot.error = Some(msg.clone());
                msg
            }
        };
        self.toast(msg);
    }

    fn spawn<F>(&self, fut: F) -> AbortHandle
    where
        F: std::future::Future<Output = AppMsg> + Send + 'static,
    {
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        self.handle
            .spawn(async move {
                let msg = fut.await;
                let _ = tx.send(msg);
                window::request_repaint(&ctx);
            })
            .abort_handle()
    }

    /// Volume do motor + espelho na fila (gravado ao fechar).
    fn set_volume(&mut self, v: f32) {
        self.player.engine().set_volume(v);
        let mut view = self.player.view();
        view.volume = self.player_ui.volume;
        view.muted = self.player_ui.muted;
    }

    /// (Re)registra os atalhos globais conforme as Configurações.
    fn apply_hotkeys(&mut self) {
        #[cfg(windows)]
        {
            if !self.settings.global_hotkeys && self.hotkeys.is_none() {
                return;
            }
            if self.hotkeys.is_none() {
                match os::tray::GlobalHotkeys::new(self.os.clone()) {
                    Ok(h) => self.hotkeys = Some(h),
                    Err(e) => {
                        self.toast(format!("Atalhos globais indisponíveis: {e}"));
                        return;
                    }
                }
            }
            let (enabled, cfg) = (self.settings.global_hotkeys, self.settings.hotkeys.clone());
            let warnings = self.hotkeys.as_mut().map(|h| h.apply(enabled, &cfg)).unwrap_or_default();
            for w in warnings {
                self.toast(w);
            }
        }
    }

    /// Geometria salva (`window_main`/`window_mini`) que ainda cabe num monitor.
    fn saved_rect(&self, key: &str) -> Option<[i32; 4]> {
        let g = self.store.window_geometry(key)?;
        let r = g.map(|v| v.round() as i32);
        window::rect_on_screen(r).then_some(r)
    }

    /// Grava a posição/tamanho da janela atual (principal ou mini).
    fn save_geometry(&self) {
        if self.persist {
            if let Some(r) = window::outer_rect() {
                self.store.save_window_geometry(window::geometry_key(), r.map(|v| v as f32));
            }
        }
    }

    /// Esconde na bandeja: libera texturas e working set; o egui para de desenhar.
    fn hide_to_tray(&mut self) {
        tracing::info!("janela oculta na bandeja");
        self.save_geometry();
        self.thumbs.clear();
        // v2.1.0: nem download, decodificação ou textura de vídeo (v2.1.4: nem busca).
        self.clip_hunt.cancel();
        self.video.hide_and_wait(Duration::from_millis(400));
        // v1.6: nada de PCM no anel do visualizador com a janela oculta.
        self.player.engine().set_visualizer(false);
        window::hide();
        crate::util::sysinfo::compact_heap();
        trim_working_set();
        if self.persist {
            self.store.save_player(&self.player.snapshot());
        }
    }

    fn set_mini(&mut self, ctx: &egui::Context, on: bool) {
        if on == self.mini.is_some() {
            return;
        }
        if on && self.np.full {
            // A janela volta ao normal primeiro; o mini-player abre no quadro seguinte.
            self.set_video_full(ctx, false);
            self.mini_after_full = true;
            ctx.request_repaint();
            return;
        }
        // v1.8.1: estado do Windows agora (o do egui chega um frame depois); sem
        // janela (testes headless), o do egui. Ver `window::mini_transition`.
        let maximized = window::is_maximized().unwrap_or_else(|| ctx.input(|i| i.viewport().maximized.unwrap_or(false)));
        self.save_geometry();
        window::set_mini_flag(on);
        window::set_opacity(255);
        // Posição salva do modo novo, aplicada depois do redimensionamento do egui.
        self.pending_rect = if self.persist { self.saved_rect(if on { "window_mini" } else { "window_main" }) } else { None };
        // Tamanho da janela completa na volta (na ida não é usado).
        let mut full = egui::Vec2::from(window::FULL_DEFAULT);
        if on {
            // Maximizada, o tamanho atual é o da tela: a volta usa a geometria salva
            // ou o tamanho padrão como "normal" e maximiza de novo.
            self.mini_from_maximized = maximized;
            self.mini = Some(if maximized { None } else { ctx.input(|i| i.viewport().inner_rect.map(|r| r.size())) });
            self.thumbs.cancel_pending();
        } else if let Some(size) = self.mini.take().flatten() {
            full = size;
        }
        let remaximize = !on && std::mem::take(&mut self.mini_from_maximized);
        // Com geometria salva, maximiza só depois de aplicá-la (próximo frame).
        self.maximize_after_rect = remaximize && self.pending_rect.is_some();
        let now = remaximize && self.pending_rect.is_none();
        for cmd in window::mini_transition(on, maximized, self.mini_on_top, full, now) {
            ctx.send_viewport_cmd(cmd);
        }
    }

    fn on_notice(&mut self, ctx: &egui::Context, n: UiNotice) {
        match n {
            UiNotice::Liked(video_id) => {
                self.likes.set(&video_id, LikeStatus::Like);
                self.toast("Adicionada às músicas curtidas");
            }
            UiNotice::Toast(msg) => self.toast(msg),
            UiNotice::Hide => self.hide_to_tray(),
            UiNotice::ToggleMini => {
                let on = self.mini.is_none();
                self.set_mini(ctx, on);
            }
            UiNotice::SystemTheme(light) => {
                self.system_light = light;
                if self.settings.follow_system_theme {
                    self.reapply_theme();
                }
            }
            UiNotice::Duck(on) => self.toast(duck_toast(on, self.settings.duck_percent)),
        }
    }

    // ---- sessão --------------------------------------------------------------

    fn apply_session(&mut self, session: Option<Session>, bootstrap: bool) {
        self.logged_in = session.is_some();
        self.likes.clear();
        self.expired_dismissed = false;
        self.account = None;
        self.playlists.clear();
        self.api.set_session(session.map(Arc::new));
        // Recarrega tudo com a nova identidade.
        for st in &mut self.nav.stack {
            st.suspend();
            st.content = None;
            st.error = None;
        }
        if bootstrap {
            let api = self.api.clone();
            self.handle.spawn(async move {
                if let Err(e) = api.bootstrap().await {
                    tracing::warn!("bootstrap falhou (versão de cliente padrão): {}", redact::error(&e));
                }
            });
        }
        if self.logged_in {
            let api = self.api.clone();
            self.spawn(async move { AppMsg::Account(api.account_info().await) });
            self.refresh_playlists();
        }
    }

    fn refresh_playlists(&mut self) {
        if !self.logged_in {
            return;
        }
        self.playlists_loading = true;
        let api = self.api.clone();
        self.spawn(async move {
            let res = api.library(LibraryTab::Playlists, LibrarySort::RecentlyAdded).await.map(|p| {
                p.sections
                    .iter()
                    .flat_map(|s| &s.items)
                    .filter(|i| i.kind == ItemKind::Playlist)
                    .filter_map(|i| {
                        let id = i.browse.as_ref()?.browse_id.strip_prefix("VL")?.to_owned();
                        (id != "LM" && id != "SE").then(|| (id, i.title.clone()))
                    })
                    .collect()
            });
            AppMsg::Playlists(res)
        });
    }

    // ---- carregamento de telas -----------------------------------------------

    fn ensure_loaded(&mut self) {
        if self.nav.current().needs_load() {
            let id = self.nav.current().id;
            self.load_state(id);
        }
    }

    /// Aba Downloads: montada direto do SQLite (sem rede, funciona offline).
    fn downloads_page(&self) -> Page {
        let mut page = Page::empty(PageKind::Playlist);
        page.title = Some("Downloads".into());
        page.tracks = self.offline.tracks();
        let items = self
            .offline
            .pinned()
            .into_iter()
            .map(|(id, title, n)| MediaItem {
                title,
                subtitle: format!("{n} faixa(s) no disco"),
                artists: String::new(),
                thumbnail: None,
                kind: ItemKind::Playlist,
                video_id: None,
                browse: Some(BrowseTarget::new(format!("VL{id}"))),
                play: None,
                explicit: false,
                color: None,
                artist_refs: Vec::new(),
                album_id: None,
                like: None,
            })
            .collect();
        page.sections =
            vec![Section { title: String::new(), strapline: None, layout: SectionLayout::Grid, items, more: None }];
        page
    }

    fn load_state(&mut self, id: u64) {
        let api = self.api.clone();
        if self.nav.find_mut(id).is_some_and(|s| s.route == Route::SongRequest) {
            return; // desenhada direto do estado do player e do Nightbot
        }
        if let Some(Route::Library(LibraryTab::Stats)) = self.nav.find_mut(id).map(|s| s.route.clone()) {
            // Estatísticas: consultas no SQLite fora da thread da UI.
            let store = self.store.clone();
            let Some(st) = self.nav.find_mut(id) else { return };
            st.suspend();
            st.loading = true;
            st.error = None;
            let period = st.stats_period;
            let handle = self.spawn(async move {
                let now = crate::cache::url_cache::now_unix() as i64;
                let result = tokio::task::spawn_blocking(move || store.local_stats(period, now))
                    .await
                    .map(|s| Loaded::Stats(Box::new(s)))
                    .map_err(|e| anyhow::anyhow!("estatísticas: {e}"));
                AppMsg::Page { state_id: id, append: false, result }
            });
            if let Some(st) = self.nav.find_mut(id) {
                st.task = Some(handle);
            }
            return;
        }
        if let Some(Route::Library(tab)) = self.nav.find_mut(id).map(|s| s.route.clone()) {
            if tab.is_local() {
                let page = self.downloads_page();
                if let Some(st) = self.nav.find_mut(id) {
                    st.suspend();
                    st.loading = false;
                    st.error = None;
                    st.content = Some(Content::Page(Box::new(page)));
                }
                return;
            }
        }
        let Some(st) = self.nav.find_mut(id) else { return };
        st.suspend();
        st.loading = true;
        st.error = None;
        st.retry_at = None;
        st.more_error = None;
        let route = st.route.clone();
        let home_params = st.home_params.clone();
        let sort = st.sort;
        let fut = async move {
            let result = match route {
                Route::Home => api.home(home_params.as_deref()).await.map(|p| Loaded::Page(Box::new(p))),
                Route::Explore => api.browse(&BrowseTarget::new("FEmusic_explore")).await.map(|p| Loaded::Page(Box::new(p))),
                Route::Browse(t) => api.browse(&t).await.map(|p| Loaded::Page(Box::new(p))),
                Route::Library(tab) => api.library(tab, sort).await.map(|p| Loaded::Page(Box::new(p))),
                Route::Search { query, params } => api.search(&query, params.as_deref()).await.map(|s| Loaded::Search(Box::new(s))),
                Route::SongRequest => unreachable!("Song Request não carrega conteúdo"),
            };
            AppMsg::Page { state_id: id, append: false, result }
        };
        let handle = self.spawn(fut);
        if let Some(st) = self.nav.find_mut(id) {
            st.task = Some(handle);
        }
    }

    fn load_more(&mut self) {
        let api = self.api.clone();
        let st = self.nav.current_mut();
        if st.loading || st.loading_more {
            return;
        }
        let id = st.id;
        let fut: std::pin::Pin<Box<dyn std::future::Future<Output = AppMsg> + Send>> = match &st.content {
            Some(Content::Search(s)) => {
                let Some(c) = s.continuation.clone() else { return };
                Box::pin(async move {
                    AppMsg::Page { state_id: id, append: true, result: api.search_continuation(&c).await.map(|s| Loaded::Search(Box::new(s))) }
                })
            }
            Some(Content::Page(p)) => {
                let (c, tracks) = match (&p.tracks_continuation, &p.continuation) {
                    (Some(c), _) => (c.clone(), true),
                    (None, Some(c)) => (c.clone(), false),
                    _ => return,
                };
                Box::pin(async move {
                    let result = api.browse_continuation(&c).await.map(|chunk| Loaded::Chunk { chunk: Box::new(chunk), tracks });
                    AppMsg::Page { state_id: id, append: true, result }
                })
            }
            Some(Content::Stats(_)) | None => return,
        };
        st.loading_more = true;
        st.more_error = None;
        let handle = self.spawn(fut);
        self.nav.current_mut().task = Some(handle);
    }

    fn on_page_loaded(&mut self, state_id: u64, append: bool, result: anyhow::Result<Loaded>) {
        // Álbum/playlist aberto: a URL da 1ª faixa já fica pronta para o "Reproduzir".
        if let (false, Ok(Loaded::Page(p))) = (append, &result) {
            if matches!(p.kind, PageKind::Album | PageKind::Playlist) && !p.tracks.is_empty() && self.soak.is_none() && self.shots.is_none() {
                self.player.send(PlayerCmd::Prewarm(p.tracks.iter().take(1).map(|t| t.video_id.clone()).collect()));
            }
        }
        let Some(st) = self.nav.find_mut(state_id) else { return };
        st.task = None;
        st.loading = false;
        st.loading_more = false;
        match result {
            Ok(Loaded::Page(p)) => st.content = Some(Content::Page(p)),
            Ok(Loaded::Stats(s)) => st.content = Some(Content::Stats(s)),
            Ok(Loaded::Search(s)) if !append => st.content = Some(Content::Search(s)),
            Ok(Loaded::Search(more)) => {
                if let Some(Content::Search(s)) = &mut st.content {
                    s.items.extend(more.items);
                    s.continuation = more.continuation;
                }
            }
            Ok(Loaded::Chunk { chunk, tracks }) => {
                if let Some(p) = st.page_mut() {
                    if tracks {
                        p.tracks.extend(chunk.tracks);
                        p.tracks_continuation = chunk.continuation;
                    } else {
                        p.sections.extend(chunk.sections);
                        // Continuação de grade (biblioteca): itens vão para a última seção.
                        if !chunk.items.is_empty() {
                            if let Some(last) = p.sections.last_mut() {
                                last.items.extend(chunk.items);
                            }
                        }
                        if !chunk.tracks.is_empty() && p.sections.is_empty() {
                            p.tracks.extend(chunk.tracks);
                        }
                        p.continuation = chunk.continuation;
                    }
                }
            }
            Err(e) => {
                let msg = redact::error(&e);
                tracing::warn!("tela {state_id}: {msg}");
                if append {
                    // A continuação fica: a lista mostra "Tentar novamente" em vez de acabar
                    // ali (e não insiste sozinha em laço).
                    st.more_error = Some(msg);
                } else {
                    if crate::util::net::is_transient(&msg) {
                        st.retry_at = Some(Instant::now() + page_retry_delay(st.retries));
                        st.retries += 1;
                    }
                    st.error = Some(msg);
                }
                return;
            }
        }
        st.retries = 0;
        st.more_error = None;
    }

    /// v2.1.1: a tela que não carregou por causa da rede tenta de novo sozinha enquanto
    /// está aberta (5 s, 15 s, 30 s, depois a cada minuto): a conexão voltou, o conteúdo
    /// também — antes só com um clique em "Tentar novamente" (ou reabrindo o app).
    fn retry_failed_page(&mut self, ctx: &egui::Context) {
        let st = self.nav.current();
        let Some(at) = st.retry_at.filter(|_| st.error.is_some() && !st.loading) else { return };
        let now = Instant::now();
        if now >= at {
            let id = st.id;
            self.load_state(id);
        } else {
            ctx.request_repaint_after(at - now);
        }
    }

    // ---- mensagens -----------------------------------------------------------

    fn pump_messages(&mut self) {
        // v2.0: comando da música atual criado/escolhido pela tarefa do Nightbot.
        let now_id = self.nightbot.now_command_id().unwrap_or_default();
        if now_id != self.settings.nightbot_now_command_id {
            self.settings.nightbot_now_command_id = now_id;
            self.store.save_settings(&self.settings);
        }
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                AppMsg::LocalFiles { play, tracks, skipped } => self.on_local_files(play, tracks, skipped),
                AppMsg::ImportFile(result) => {
                    let Some(Dialog::Import(p)) = &mut self.dialog else { continue };
                    match result {
                        Ok(Some(file)) => {
                            p.text = file.text;
                            p.source = Some(file.name);
                            p.albums = file.albums;
                            p.error = None;
                            p.recount();
                            if p.count == 0 {
                                p.error = Some("Nenhuma música reconhecida no arquivo".into());
                            }
                        }
                        Ok(None) => {}
                        Err(e) => p.error = Some(format!("Não foi possível abrir o arquivo: {}", redact::error(&e))),
                    }
                }
                AppMsg::ImportFound { generation, index, found, failed } => {
                    if generation != self.import_generation {
                        continue;
                    }
                    if let Some(Dialog::Import(p)) = &mut self.dialog {
                        if let Some(r) = p.rows.get_mut(index) {
                            r.include = found.is_some();
                            r.found = found;
                            r.failed = failed;
                            r.done = true;
                        }
                    }
                }
                AppMsg::ImportDone { generation } => {
                    if generation != self.import_generation {
                        continue;
                    }
                    self.import_task = None;
                    if let Some(Dialog::Import(p)) = &mut self.dialog {
                        if p.stage == dialogs::ImportStage::Searching {
                            p.stage = dialogs::ImportStage::Review;
                        }
                    }
                }
                AppMsg::ExportStarted(started) => {
                    if started {
                        self.toast("Exportando… um aviso aparece quando terminar");
                    }
                }
                AppMsg::Devices(list) => {
                    self.palette.devices = Some(list);
                    if self.palette.open {
                        self.palette.cmds = self.palette_commands();
                    }
                }
                AppMsg::Page { state_id, append, result } => self.on_page_loaded(state_id, append, result),
                AppMsg::Account(Ok(info)) => self.account = Some(info),
                AppMsg::Account(Err(e)) => {
                    tracing::warn!("conta: {}", redact::error(&e));
                    self.toast("Não foi possível confirmar a conta — a sessão pode ter expirado");
                }
                AppMsg::YtdlpVersion(v) => {
                    if let Some(Dialog::Settings { ytdlp, .. }) = &mut self.dialog {
                        ytdlp.version = Some(v.unwrap_or_else(|| "desconhecida".into()));
                    }
                }
                AppMsg::YtdlpUpdated(res) => {
                    let (ok, msg) = match res {
                        Ok(m) => (true, m),
                        Err(e) => (false, format!("Não foi possível atualizar: {}", redact::error(&e))),
                    };
                    self.toast(if ok { "yt-dlp verificado/atualizado" } else { "Falha ao atualizar o yt-dlp" });
                    if let Some(Dialog::Settings { ytdlp, .. }) = &mut self.dialog {
                        ytdlp.updating = false;
                        ytdlp.result = Some((ok, msg));
                        ytdlp.version = None;
                    }
                    // Versão nova (ou a mesma) na tela.
                    let resolver = self.resolver.clone();
                    self.spawn(async move { AppMsg::YtdlpVersion(resolver.ytdlp_version().await) });
                }
                AppMsg::Playlists(Ok(list)) => {
                    self.playlists = list;
                    self.playlists_loading = false;
                }
                AppMsg::Playlists(Err(e)) => {
                    self.playlists_loading = false;
                    tracing::warn!("playlists: {}", redact::error(&e));
                }
                AppMsg::Suggestions { query, result } => match result {
                    Ok(s) => {
                        self.search.suggestions = s;
                        self.search.suggestions_for = query;
                    }
                    Err(e) => tracing::debug!("sugestões: {}", redact::error(&e)),
                },
                AppMsg::Login(result) => {
                    self.login_task = None;
                    self.login.busy = None;
                    match result {
                        Ok(session) => {
                            if let Err(e) = auth::session::save(&session) {
                                self.toast(format!("Sessão ativa, mas não foi salva: {}", redact::error(&e)));
                            }
                            self.login.open = false;
                            self.login.error = None;
                            self.apply_session(Some(session), true);
                            self.toast("Conectado à sua conta");
                        }
                        Err(e) => self.login.error = Some(redact::error(&e)),
                    }
                }
                AppMsg::Mutation(result) => self.on_mutation(result),
                AppMsg::Like { video_id, status, prev, result } => self.on_like(&video_id, status, prev, result),
                AppMsg::WatchInfo { video_id, result } => self.on_watch_info(video_id, result),
                AppMsg::LinkTrack(result) => match result {
                    Ok(item) => self.handle_action(Action::PlayItem(Box::new(item))),
                    Err(e) => self.toast(format!("Link: {}", crate::util::net::friendly_err(&e))),
                },
                AppMsg::Lyrics { video_id, result } => {
                    if self.panel.video_id.as_deref() == Some(video_id.as_str()) {
                        self.panel.lyrics = match result {
                            Ok(l) => Load::Ready(l),
                            Err(e) => {
                                let msg = redact::error(&e);
                                self.panel.failed(&msg);
                                Load::Failed(msg)
                            }
                        };
                    }
                }
                AppMsg::LyricsAlt { video_id, kind, lang, result } => {
                    if self.panel.video_id.as_deref() == Some(video_id.as_str()) {
                        if let Err(e) = &result {
                            // Silencioso: a letra segue sem a versão (a dica do botão explica).
                            tracing::debug!("letra {kind:?}: {}", redact::error(e));
                        }
                        let load = result.map_or_else(|e| Load::Failed(redact::error(&e)), Load::Ready);
                        match kind {
                            AltKind::Romaji => self.panel.alts.roman = load,
                            AltKind::Translation if self.panel.alts.lang == lang => self.panel.alts.trans = load,
                            AltKind::Translation => {}
                        }
                    }
                }
                AppMsg::Clip { ticket, result } => self.on_clip(ticket, result),
                AppMsg::Related { video_id, result } => {
                    if self.panel.video_id.as_deref() == Some(video_id.as_str()) {
                        self.panel.related = match result {
                            Ok(r) => Load::Ready(r),
                            Err(e) => {
                                let msg = redact::error(&e);
                                self.panel.failed(&msg);
                                Load::Failed(msg)
                            }
                        };
                    }
                }
                AppMsg::PinTracks { playlist_id, title, result } => match result {
                    Ok(tracks) if !tracks.is_empty() => {
                        self.toast(format!("Baixando {} faixa(s) de \"{title}\"", tracks.len()));
                        self.offline.download(tracks, Some((playlist_id, title)));
                        self.refresh_downloads_view();
                    }
                    Ok(_) => self.toast("Nada para baixar nesta playlist"),
                    Err(e) => self.toast(format!("Não foi possível fixar: {}", crate::util::net::friendly_err(&e))),
                },
                AppMsg::Nightbot(result) => self.on_nightbot_connected(result),
                AppMsg::JsVersion(v) => {
                    if let Some(Dialog::Settings { about, .. }) = &mut self.dialog {
                        about.js_runtime = v;
                        about.js_checked = true;
                    }
                }
                AppMsg::AppUpdate { manual, result } => self.on_app_update(manual, result),
                AppMsg::AppUpdatePrepared(result) => self.on_app_update_prepared(result),
                AppMsg::AppUpdateApplied(result) => self.on_app_update_applied(result),
                AppMsg::Vote { item_id, prev, result } => {
                    if let Err(e) = result {
                        // Desfaz a linha (placar e seta) e avisa.
                        self.update_vote(&item_id, |v| *v = (*prev).clone());
                        self.toast(format!("Não foi possível votar: {}", crate::util::net::friendly_err(&e)));
                    }
                }
                AppMsg::Cleaned(msg) => {
                    self.cleaning = false;
                    let panel = self.storage_panel();
                    if let Some(Dialog::Settings { storage, .. }) = &mut self.dialog {
                        *storage = panel;
                    }
                    self.toast(msg);
                    self.refresh_downloads_view();
                }
                AppMsg::ListExported(result) => match result {
                    Ok(Some((file, n))) => self.toast(format!("{n} música(s) exportada(s) para \"{file}\"")),
                    Ok(None) => {}
                    Err(e) => self.toast(format!("Não foi possível exportar: {}", redact::error(&e))),
                },
                AppMsg::CollectionTracks { title, op, result } => match result {
                    Ok(tracks) if !tracks.is_empty() => self.apply_collection(title, op, tracks),
                    Ok(_) => self.toast(format!("\"{title}\" não tem faixas")),
                    Err(e) => self.toast(format!("Não foi possível carregar \"{title}\": {}", crate::util::net::friendly_err(&e))),
                },
            }
        }
        for notice in self.offline.take_notices() {
            self.toast(notice);
            self.refresh_downloads_view();
        }
    }

    fn on_nightbot_connected(&mut self, result: anyhow::Result<nightbot::token::NightbotAuth>) {
        self.nightbot_task = None;
        match result {
            Ok(auth) => {
                if let Err(e) = nightbot::token::save(&auth) {
                    self.toast(format!("Nightbot conectado, mas o token não foi salvo: {}", redact::error(&e)));
                }
                if let Some(Dialog::Settings { nightbot: p, draft, .. }) = &mut self.dialog {
                    draft.nightbot_client_id = auth.client_id.clone();
                    draft.nightbot_redirect = auth.redirect_uri.clone();
                    p.busy = false;
                    p.error = None;
                    p.user = Some(auth.user.clone());
                    zeroize::Zeroize::zeroize(&mut p.secret);
                }
                self.settings.nightbot_client_id = auth.client_id.clone();
                self.settings.nightbot_redirect = auth.redirect_uri.clone();
                self.store.save_settings(&self.settings);
                self.toast(format!("Nightbot conectado: {}", auth.user));
                self.nightbot.send(NbCmd::Connected(Box::new(auth)));
                if self.nav.current().route == Route::SongRequest {
                    // Conectou com a tela aberta: é o mesmo que entrar nela.
                    self.sr_set_active(true);
                }
            }
            Err(e) => {
                let msg = redact::error(&e);
                tracing::warn!("conectar Nightbot: {msg}");
                match &mut self.dialog {
                    Some(Dialog::Settings { nightbot: p, .. }) => {
                        p.busy = false;
                        p.error = Some(msg);
                    }
                    _ => self.toast(format!("Nightbot: {msg}")),
                }
            }
        }
    }

    /// "Repetir pedidos concluídos aleatoriamente quando a fila acabar" (aba A seguir).
    fn set_nightbot_pool(&mut self, on: bool) {
        self.settings.nightbot_pool = on;
        if let Some(f) = &mut self.nb_fake {
            f.pool_on = on;
        }
        self.store.save_settings(&self.settings);
        self.nightbot.send(NbCmd::Settings(Box::new(self.settings.clone())));
        self.toast(if on {
            "Pool ligado: com a fila do chat vazia, pedidos concluídos voltam sorteados"
        } else {
            "Pool do Nightbot desligado"
        });
    }

    /// "Tocar pool agora" (`None` = sorteio) ou duplo clique numa música do pool
    /// (tela Song Request): ativa o Song Request na sessão e liga o pool se preciso
    /// (é o que mantém o sorteio contínuo) e pede à tarefa do Nightbot, que toca já.
    /// Pedido novo do chat continua furando o pool.
    fn play_pool_now(&mut self, video_id: Option<String>) {
        let nb = self.nb_status();
        if nb.user.is_none() {
            self.need_nightbot_connection();
            return;
        }
        if nb.pool == 0 && self.song_request.pool.is_empty() {
            self.toast("O pool da comunidade está vazio");
            return;
        }
        if !self.settings.nightbot_pool {
            self.settings.nightbot_pool = true;
            if let Some(f) = &mut self.nb_fake {
                f.pool_on = true;
            }
            self.store.save_settings(&self.settings);
            self.nightbot.send(NbCmd::Settings(Box::new(self.settings.clone())));
        }
        // Antes do `PoolPlay*` no mesmo canal: a tarefa já está ativa ao sortear.
        self.sr_set_active(true);
        if let Some(f) = &mut self.nb_fake {
            f.pool_active = true;
        }
        match video_id {
            Some(v) => self.nightbot.send(NbCmd::PoolPlay(v)),
            None => self.nightbot.send(NbCmd::PoolPlayNow),
        }
        self.toast("Tocando o pool da comunidade: segue sorteando até chegar um pedido do chat");
    }

    /// Interruptor "Reprodução automática" da aba A seguir (salvo na hora).
    fn set_autoplay(&mut self, on: bool) {
        if self.settings.autoplay == on {
            return;
        }
        self.settings.autoplay = on;
        self.store.save_settings(&self.settings);
        self.player.send(PlayerCmd::Settings(Box::new(self.settings.clone())));
        if let Some(Dialog::Settings { draft, .. }) = &mut self.dialog {
            draft.autoplay = on;
        }
        self.toast(if on {
            "Reprodução automática ligada: a fila continua com recomendações"
        } else {
            "Reprodução automática desligada: a reprodução para no fim da fila"
        });
    }

    /// Sem conta do Nightbot: leva a Configurações → Integrações.
    fn need_nightbot_connection(&mut self) {
        self.toast("Conecte o Nightbot em Configurações → Integrações primeiro");
        self.open_settings(Some(dialogs::SettingsTab::Integrations));
    }

    // ---- Song Request por contexto (v1.4) ------------------------------------------

    /// Liga/desliga o Song Request nesta sessão e avisa a tarefa do Nightbot (só
    /// quando muda). Ligar limpa a marca "saiu para o catálogo".
    pub(crate) fn sr_set_active(&mut self, on: bool) {
        let was = self.sr.active;
        self.sr.active = on;
        if on {
            self.sr.left_for_catalog = false;
        }
        if let Some(f) = &mut self.nb_fake {
            f.active = on;
        }
        if was != on {
            self.nightbot.send(NbCmd::Activate(on));
        }
    }

    /// Reprodução iniciada pela tela Song Request ("▶ Tocar fila", duplo clique
    /// num pedido, "Retomar"): ativa. `false` = sem conta conectada.
    fn sr_activate(&mut self) -> bool {
        if self.nb_status().user.is_none() {
            return false;
        }
        self.sr_set_active(true);
        true
    }

    /// Qualquer reprodução do catálogo do YouTube Music (Reproduzir, Aleatório,
    /// Rádio, faixa de álbum/playlist/busca/Início/Biblioteca/Downloads/A seguir):
    /// desativa já, antes do comando ao player, para nenhum pedido ou sorteado do
    /// pool entrar no meio do álbum.
    fn sr_leave_for_catalog(&mut self) {
        if !self.sr.active {
            return;
        }
        self.sr_set_active(false);
        self.sr.left_for_catalog = true;
        self.toast("Song Request pausado: tocando do YouTube Music (retome na tela Song Request)");
    }

    /// Entrou na tela Song Request (barra lateral, Voltar/Avançar, cartão da aba A
    /// seguir): com a conta conectada, ativa. Exceção: o usuário saiu para o
    /// catálogo e o álbum/playlist ainda está tocando (ou pausado) — a tela mostra
    /// "Inativo — reproduzindo catálogo" com "Retomar", sem sequestrar o álbum.
    fn sr_enter_screen(&mut self) {
        let connected = self.nb_status().user.is_some();
        if !song_request::activates_on_enter(self.sr, connected, self.sr.left_for_catalog && self.catalog_busy()) {
            return;
        }
        self.sr_set_active(true);
        self.toast("Song Request ativo nesta sessão: pedidos do chat tocam depois da música atual");
    }

    /// Player ocupado com o catálogo: faixa sem pedido tocando, pausada ou
    /// carregando (ou uma fila do YouTube Music ainda chegando).
    fn catalog_busy(&self) -> bool {
        let state = self.player.engine().status().state;
        let v = self.player.view();
        let current_is_catalog = v.current().is_some_and(|t| t.request.is_none());
        v.loading || (state != PlaybackState::Stopped && current_is_catalog)
    }

    fn apply_collection(&mut self, title: String, op: CollectionOp, tracks: Vec<Track>) {
        let n = tracks.len();
        match op {
            CollectionOp::PlayNext => {
                // Inseridas de trás para frente logo após a atual: mantém a ordem do álbum.
                for t in tracks.into_iter().rev() {
                    self.player.send(PlayerCmd::PlayNext(Box::new(t)));
                }
                self.toast(format!("{n} faixa(s) de \"{title}\" vão tocar a seguir"));
            }
            CollectionOp::Enqueue => {
                for t in tracks {
                    self.player.send(PlayerCmd::Enqueue(Box::new(t)));
                }
                self.toast(format!("{n} faixa(s) de \"{title}\" adicionadas à fila"));
            }
            CollectionOp::AddToPlaylist => {
                let video_ids = tracks.into_iter().map(|t| t.video_id).collect();
                self.open_add_to(format!("{title} ({n} faixas)"), video_ids);
            }
            CollectionOp::Export => self.export_list(title, tracks),
        }
    }

    /// v2.0: "Salvar como…" (M3U8/CSV/TXT) e gravação fora da thread da UI. Só o
    /// nome do arquivo volta para o aviso (o caminho não vai para toast nem log).
    fn export_list(&mut self, title: String, tracks: Vec<Track>) {
        if tracks.is_empty() {
            self.toast("Nada para exportar");
            return;
        }
        let name = crate::ext::playlist_file::suggested_name(&title, crate::ext::playlist_file::Format::M3u8);
        self.spawn(async move {
            let result = tokio::task::spawn_blocking(move || -> anyhow::Result<Option<(String, usize)>> {
                let Some(path) = rfd::FileDialog::new()
                    .set_title("Exportar lista de músicas")
                    .set_file_name(&name)
                    .add_filter("Playlist M3U8 (players de música)", &["m3u8"])
                    .add_filter("Planilha CSV (reimportável)", &["csv"])
                    .add_filter("Texto (Artista - Música)", &["txt"])
                    .save_file()
                else {
                    return Ok(None);
                };
                let n = crate::ext::playlist_file::write(&path, &title, &tracks)?;
                let file = path.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
                Ok(Some((file, n)))
            })
            .await
            .map_err(anyhow::Error::from)
            .and_then(|r| r);
            AppMsg::ListExported(result)
        });
    }

    fn open_add_to(&mut self, label: String, video_ids: Vec<String>) {
        if self.require_login() {
            self.refresh_playlists();
            self.dialog = Some(Dialog::AddTo { label, video_ids, filter: String::new(), busy: false, error: None });
        }
    }

    fn refresh_downloads_view(&mut self) {
        if matches!(self.nav.current().route, Route::Library(LibraryTab::Downloads)) {
            let id = self.nav.current().id;
            self.load_state(id);
        }
    }

    fn on_watch_info(&mut self, video_id: String, result: anyhow::Result<WatchInfo>) {
        if self.panel.video_id.as_deref() != Some(video_id.as_str()) {
            return;
        }
        match result {
            Ok(mut info) => {
                if let Some(cp) = info.counterpart.take() {
                    self.player.send(PlayerCmd::SetCounterpart { video_id: video_id.clone(), counterpart: cp, switch: false });
                }
                if info.media == Some(Media::Video) && self.player.view().current().is_some_and(|t| t.video_id == video_id && !t.is_video) {
                    self.player.send(PlayerCmd::IsVideo(video_id.clone()));
                }
                self.panel.info = Load::Ready(info);
            }
            Err(e) => {
                let msg = redact::error(&e);
                tracing::debug!("next da faixa atual: {msg}");
                // Sem abas do YouTube por ora: letras ainda podem vir do LRCLIB (sem gravar
                // "sem letra": a oficial é desconhecida, não ausente).
                self.panel.info = Load::Ready(WatchInfo::default());
                self.panel.info_failed = true;
                self.panel.failed(&msg);
            }
        }
    }

    /// Faixa atual mudou: avaliação, abas e versão vinculada vêm do `next` dela.
    fn on_track_changed(&mut self, track: Option<&Track>, playlist_id: Option<String>) {
        let vid = track.map(|t| t.video_id.clone());
        if vid == self.panel.video_id {
            return;
        }
        self.panel.reset_for(vid.clone());
        let Some(video_id) = vid else {
            self.resume_offer = None;
            return;
        };
        // v1.6: sincronia da letra lembrada e "Retomar" de faixa longa (a fila
        // restaurada já volta na posição salva: sem aviso).
        self.lyrics_offset = (Some(video_id.clone()), self.store.lyrics_offset(&video_id));
        let restored = self.player.view().resume_at.is_some();
        self.resume_offer = self.store.resume_get(&video_id).filter(|_| !restored).map(|p| (video_id.clone(), p));
        if track.is_some_and(Track::is_local) {
            // Arquivo do PC: sem `next` (sem abas do YouTube); a letra ainda pode vir do LRCLIB.
            self.panel.info = Load::Ready(WatchInfo::default());
            return;
        }
        self.request_watch_info(video_id, playlist_id);
    }

    fn request_watch_info(&mut self, video_id: String, playlist_id: Option<String>) {
        self.panel.info = Load::Loading;
        let api = self.api.clone();
        self.spawn(async move {
            let result = api.watch_info(&video_id, playlist_id.as_deref()).await;
            AppMsg::WatchInfo { video_id, result }
        });
    }

    /// Letras e relacionados só quando a aba é aberta.
    fn load_panel_data(&mut self, track: Option<&Track>) {
        let Some(track) = track.cloned() else { return };
        if self.panel.retry_due() && !track.is_local() {
            let playlist = self.player.view().playlist_id.clone();
            // As abas oficiais vêm com a resposta; a letra espera por ela (`wants_lyrics`).
            if matches!(self.panel.lyrics, Load::Ready(None)) {
                self.panel.lyrics = Load::Idle;
            }
            self.request_watch_info(track.video_id.clone(), playlist);
        }
        if self.panel.wants_lyrics() {
            // Cache local (SQLite): instantâneo e sem rede; senão busca e grava.
            // v2.0: arquivo do PC passa sempre pelo `cached` (o `.lrc` ao lado vence o cache).
            let hit = if track.local_path.is_some() { None } else { self.store.lyrics_get(&track.video_id) };
            // v2.1.5: clipe com outra duração que a música: sem tempos próprios, usa os dela.
            let song = crate::api::clip::gap_of(&track).and(track.counterpart.as_ref()).map(|c| c.track.clone());
            let hit = hit.filter(|l| song.is_none() || l.as_ref().is_some_and(|l| l.synced));
            if let Some(hit) = hit {
                self.panel.lyrics = Load::Ready(hit.map(crate::api::lyrics::fold_alternates));
            } else {
                self.panel.lyrics = Load::Loading;
                let lyrics_id = self.panel.info.ready().and_then(|i| i.lyrics_id.clone());
                let unknown = self.panel.info_failed;
                let (api, store) = (self.api.clone(), self.store.clone());
                self.spawn(async move {
                    use crate::api::lyrics::OfficialId;
                    let video_id = track.video_id.clone();
                    let official = match lyrics_id.as_deref() {
                        Some(id) => OfficialId::Known(id),
                        None if unknown => OfficialId::Unknown,
                        None => OfficialId::Absent,
                    };
                    let result = match &song {
                        Some(song) => crate::api::lyrics::for_clip(&api, &store, official, &track, song).await,
                        None => crate::api::lyrics::cached(&api, &store, official, &track).await,
                    };
                    AppMsg::Lyrics { video_id, result }
                });
            }
        }
        self.load_lyrics_alts();
        if self.panel.wants_related() {
            self.panel.related = Load::Loading;
            let id = self.panel.info.ready().and_then(|i| i.related_id.clone()).unwrap_or_default();
            let api = self.api.clone();
            let video_id = self.panel.video_id.clone().unwrap_or_default();
            self.spawn(async move { AppMsg::Related { video_id, result: api.related(&id).await } });
        }
    }

    /// v2.1.0: romanização e tradução, só com a letra à vista e o botão ligado.
    fn load_lyrics_alts(&mut self) {
        let want_roman = self.settings.lyrics_romaji && self.panel.alts.roman.is_idle();
        let lang = &self.settings.lyrics_lang;
        let want_trans = self.settings.lyrics_translate && (self.panel.alts.trans.is_idle() || self.panel.alts.lang != *lang);
        if !(want_roman || want_trans) || !self.panel.lyrics_visible() {
            return;
        }
        let (Some(Some(lyrics)), Some(video_id)) = (self.panel.lyrics.ready(), self.panel.video_id.clone()) else { return };
        let (lyrics, lang, store) = (Arc::new(lyrics.clone()), lang.clone(), self.store.clone());
        if want_roman {
            self.panel.alts.roman = Load::Loading;
            let (store, lyrics, video_id) = (store.clone(), lyrics.clone(), video_id.clone());
            self.spawn(async move {
                let result = AltProvider::romaji(&store, &video_id, &lyrics).await;
                AppMsg::LyricsAlt { video_id, kind: AltKind::Romaji, lang: String::new(), result }
            });
        }
        if want_trans {
            self.panel.alts.lang = lang.clone();
            let provider = match &self.lyrics_alt {
                Some(p) => p.clone(),
                None => match AltProvider::new() {
                    Ok(p) => self.lyrics_alt.insert(Arc::new(p)).clone(),
                    Err(e) => {
                        self.panel.alts.trans = Load::Failed(redact::error(&e));
                        return;
                    }
                },
            };
            self.panel.alts.trans = Load::Loading;
            self.spawn(async move {
                let result = provider.translation(&store, &video_id, &lyrics, &lang).await;
                AppMsg::LyricsAlt { video_id, kind: AltKind::Translation, lang, result }
            });
        }
    }

    // ---- modo vídeo (v2.1.0) ------------------------------------------------------

    /// Situação do vídeo para a tela Tocando agora neste quadro. É aqui que o trabalho
    /// começa, dorme ou termina: fora da tela (ou com o recurso desligado) nada roda.
    fn video_view(&mut self, ctx: &egui::Context, track: Option<&Track>) -> now_playing::VideoView {
        let Some(t) = track.filter(|_| self.settings.video_enabled) else {
            self.clip_hunt.reset();
            self.video.stop();
            return now_playing::VideoView::default();
        };
        // v2.1.3: na tela Tocando agora ou, menor, no topo da fila do painel lateral.
        let in_panel = !self.np.open && self.panel.open && self.panel.tab == PanelTab::Queue;
        // `is_hidden`: a janela pode ter ido para a bandeja no meio deste quadro.
        let visible = (self.np.open || in_panel) && self.mini.is_none() && !window::is_hidden() && !ctx.input(|i| i.viewport().minimized.unwrap_or(false));
        let on = self.show_video;
        // v2.1.5: o que já é um vídeo (pedido do Nightbot, busca de vídeos, envio de fã, show)
        // toca a própria imagem, sem busca nem conferência de canal: essas são só para a
        // **música** do catálogo, que não tem imagem.
        if t.is_local() || !self.is_video(t) {
            // v2.1.3: sem vídeo, o seletor continua na tela e diz por quê.
            self.video.stop();
            let clip = if t.is_local() {
                self.clip_hunt.reset();
                Clip::Missing(now_playing::CLIP_LOCAL)
            } else {
                self.clip_of(t, visible)
            };
            return now_playing::VideoView { clip, on, ..Default::default() };
        }
        self.clip_hunt.reset();
        if !(on && visible) {
            self.video.park(on.then_some(t.video_id.as_str()));
            return now_playing::VideoView { clip: Clip::Yes, on, ..Default::default() };
        }
        if !self.video.has_clock(&t.video_id) && !self.player.view().loading {
            // v2.1.4: parado (sessão restaurada, fim da fila), só a capa até o play. Antes o
            // "carregando" girava para sempre, com a janela repintando.
            self.video.park(Some(&t.video_id));
            return now_playing::VideoView { clip: Clip::Yes, on, ..Default::default() };
        }
        let px = if in_panel { self.panel.queue.video_px } else { self.np.video_px };
        self.video.show(Some((&t.video_id, self.settings.video_quality.max_height(px))));
        now_playing::VideoView { clip: Clip::Yes, on, frame: self.video.texture(ctx, &t.video_id), phase: self.video.phase() }
    }

    /// v2.1.5: a faixa na tela é um vídeo? Pelo que a fila sabe ou, para o que veio do histórico
    /// local e dos downloads (que não guardam isso), pelo que o `next` dela respondeu.
    fn is_video(&self, t: &Track) -> bool {
        t.is_video || self.media_of(t) == Some(Media::Video)
    }

    fn media_of(&self, t: &Track) -> Option<Media> {
        self.panel.info.ready().filter(|_| self.panel.video_id.as_deref() == Some(t.video_id.as_str())).and_then(|i| i.media)
    }

    /// v2.1.4: situação do clipe de uma **música**. Com Vídeo escolhido e a área à vista, o
    /// clipe (vinculado ou achado pela busca) fica pronto em segundo plano e só então a faixa
    /// vira ele: a música não para de tocar enquanto isso. Em Música, nada é pedido.
    fn clip_of(&mut self, t: &Track, visible: bool) -> Clip {
        use clip_hunt::State;
        self.clip_hunt.aim(&t.video_id);
        if self.media_of(t) == Some(Media::Upload) {
            self.clip_hunt.cancel();
            return Clip::Missing(now_playing::CLIP_UPLOAD);
        }
        let checking = matches!(self.panel.info, Load::Idle | Load::Loading) && t.counterpart.is_none();
        if !self.show_video {
            self.clip_hunt.cancel();
            return match self.clip_hunt.state() {
                State::NotFound => Clip::Missing(now_playing::CLIP_NOT_FOUND),
                _ if t.counterpart.is_some() => Clip::Yes,
                _ if checking => Clip::Checking,
                _ => Clip::Ask,
            };
        }
        if !visible && matches!(self.clip_hunt.state(), State::Searching | State::Opening) {
            self.clip_hunt.cancel();
        }
        if visible && !checking && self.clip_hunt.state() == State::Idle {
            // Sem a duração não há como conferir nada: ela chega quando a faixa abre.
            match t.duration.or(self.player.engine().status().duration) {
                Some(d) => self.hunt_clip(t.clone(), d),
                None => return Clip::Checking,
            }
        }
        match self.clip_hunt.state() {
            State::Idle => Clip::Checking,
            State::Searching => Clip::Searching,
            State::Opening | State::Switching => Clip::Opening,
            State::Offer(gap) => Clip::Far(gap),
            State::NotFound => Clip::Missing(now_playing::CLIP_NOT_FOUND),
            State::Failed => Clip::Failed,
        }
    }

    fn clip_source(&self) -> Arc<dyn crate::api::clip::Source> {
        #[cfg(test)]
        return self.clip_source.clone().unwrap_or_else(|| Arc::new(crate::api::clip::tests::Offline));
        #[cfg(not(test))]
        Arc::new(clip_hunt::Live { api: self.api.clone(), resolver: self.resolver.clone(), quality: self.settings.quality })
    }

    fn hunt_clip(&mut self, t: Track, duration: Duration) {
        let asked = self.clip_hunt.asked();
        let ticket = self.clip_hunt.start(t.counterpart.is_some());
        let (src, store) = (self.clip_source(), self.store.clone());
        let task = self.spawn(async move { AppMsg::Clip { ticket, result: crate::api::clip::ready(src, store, t, duration, asked).await } });
        self.clip_hunt.follow(task);
    }

    /// Resposta da busca do clipe. A de uma faixa que já passou, ou depois de voltar para
    /// Música, não faz nada.
    fn on_clip(&mut self, ticket: u64, result: anyhow::Result<Answer>) {
        use clip_hunt::State;
        let to = match &result {
            Ok(Answer::Clip(_)) => State::Switching,
            Ok(Answer::Offer(gap)) => State::Offer(*gap),
            Ok(Answer::Missing) => State::NotFound,
            Err(e) => {
                tracing::debug!("busca do clipe: {}", redact::error(e));
                State::Failed
            }
        };
        let Some(song) = self.clip_hunt.finish(ticket, to) else { return };
        let current = self.player.view().current().is_some_and(|t| t.video_id == song && !t.is_video);
        if !(current && self.show_video) {
            return;
        }
        if let Ok(Answer::Clip(clip)) = result {
            self.video_from.insert(clip.video_id.clone());
            let counterpart = Box::new(Counterpart { track: *clip, segments: Vec::new() });
            self.player.send(PlayerCmd::SetCounterpart { video_id: song, counterpart, switch: true });
        }
    }

    /// v2.1.2: capas das próximas faixas na RAM: a da barra e, com a tela Tocando agora
    /// aberta, a grande da seguinte.
    fn prefetch_upcoming(&mut self, ctx: &egui::Context) {
        let next: Vec<String> = {
            let v = self.player.view();
            let from = v.queue.index.map_or(0, |i| i + 1);
            v.queue.items.iter().skip(from).take(2).filter_map(|t| t.thumbnail.clone()).collect()
        };
        let ppp = ctx.pixels_per_point();
        for (i, url) in next.iter().enumerate() {
            self.thumbs.prefetch(ctx, url, (48.0 * ppp).round() as u32, super::thumbs::Shape::Square);
            if i == 0 && self.np.open && self.np.cover_px > 0 {
                self.thumbs.prefetch(ctx, url, self.np.cover_px, super::thumbs::Shape::Square);
            }
        }
    }

    /// Entra/sai da tela cheia do vídeo.
    fn set_video_full(&mut self, ctx: &egui::Context, on: bool) {
        if on != self.np.full {
            if on {
                // A geometria lembrada é a de antes da tela cheia.
                self.save_geometry();
            }
            self.np.full = on;
            window::set_fullscreen_flag(on);
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(on));
        }
    }

    /// v2.1.2: Música | Vídeo da barra: troca a versão que toca e guarda a escolha, para a
    /// tela Tocando agora abrir no mesmo lado do seletor.
    fn switch_version(&mut self) {
        let to = {
            let v = self.player.view();
            v.current().filter(|t| !t.is_video).and_then(|t| Some((t.video_id.clone(), t.counterpart.as_ref()?.track.video_id.clone())))
        };
        self.show_video = to.is_some() && self.settings.video_enabled;
        self.clip_hunt.cancel();
        if let Some((song, clip)) = to {
            self.clip_hunt.switching(&song);
            self.video_from.insert(clip);
        }
        self.player.send(PlayerCmd::SwitchCounterpart);
    }

    /// Música | Vídeo da tela Tocando agora e do painel lateral.
    fn set_show_video(&mut self, on: bool) {
        let Some(t) = self.player.view().current().cloned() else { return };
        self.show_video = on && self.settings.video_enabled;
        // Outro clique em Vídeo recomeça a busca que falhou; Música derruba a que estiver em
        // curso. v2.1.5: é também o "sim" para um clipe com outra duração.
        self.clip_hunt.ask(&t.video_id, self.show_video);
        self.clip_hunt.cancel();
        if self.show_video && !t.is_video {
            if let Some(cp) = t.counterpart.as_ref().filter(|_| self.clip_hunt.state() != clip_hunt::State::NotFound) {
                // Música com clipe: o vídeo é outra versão, com o áudio dela. Sem clipe
                // conhecido, quem busca é o `clip_of` do quadro seguinte.
                self.clip_hunt.switching(&t.video_id);
                self.video_from.insert(cp.track.video_id.clone());
                self.player.send(PlayerCmd::SwitchCounterpart);
            }
        } else if !on && t.counterpart.is_some() && self.video_from.remove(&t.video_id) {
            self.player.send(PlayerCmd::SwitchCounterpart);
        }
    }

    fn on_mutation(&mut self, result: anyhow::Result<Mutation>) {
        let m = match result {
            Ok(m) => m,
            Err(e) => {
                let msg = redact::error(&e);
                match &mut self.dialog {
                    Some(d) => d.set_error(Some(msg)),
                    None => self.toast(format!("Não foi possível concluir: {msg}")),
                }
                return;
            }
        };
        match m {
            Mutation::Created(id) => {
                self.dialog = None;
                self.toast("Playlist criada");
                self.refresh_playlists();
                self.navigate(Route::Browse(BrowseTarget::new(format!("VL{id}"))));
            }
            Mutation::Imported { id, count } => {
                self.dialog = None;
                self.toast(match count {
                    1 => "Playlist criada com 1 música".to_owned(),
                    n => format!("Playlist criada com {n} músicas"),
                });
                self.refresh_playlists();
                self.navigate(Route::Browse(BrowseTarget::new(format!("VL{id}"))));
            }
            Mutation::Edited => {
                self.dialog = None;
                self.toast("Playlist atualizada");
                self.refresh_playlists();
                let id = self.nav.current().id;
                self.load_state(id);
            }
            Mutation::Deleted(id) => {
                self.dialog = None;
                self.toast("Playlist excluída");
                self.refresh_playlists();
                let on_it = matches!(&self.nav.current().route, Route::Browse(t) if t.browse_id == format!("VL{id}"));
                if on_it {
                    self.navigate(Route::Library(LibraryTab::Playlists));
                }
            }
            Mutation::Added => {
                self.dialog = None;
                self.toast("Adicionada à playlist");
            }
            Mutation::Removed { set_video_id } => {
                if let Some(p) = self.nav.current_mut().page_mut() {
                    p.tracks.retain(|t| t.set_video_id.as_deref() != Some(set_video_id.as_str()));
                }
                self.toast("Removida da playlist");
            }
            Mutation::Library { playlist_id, saved } => {
                if let Some(h) = self.nav.current_mut().page_mut().and_then(|p| p.header.as_mut()) {
                    if h.library_playlist_id.as_deref() == Some(playlist_id.as_str()) {
                        h.in_library = Some(saved);
                    }
                }
                self.toast(if saved { "Salvo na biblioteca" } else { "Removido da biblioteca" });
                self.refresh_playlists();
            }
            Mutation::Subscribed(sub) => {
                if let Some(h) = self.nav.current_mut().page_mut().and_then(|p| p.header.as_mut()) {
                    h.subscribed = Some(sub);
                }
                self.toast(if sub { "Inscrição feita" } else { "Inscrição cancelada" });
            }
            Mutation::Duplicates { playlist_id, playlist, video_ids, dups } => {
                self.dialog = Some(Dialog::Duplicates { playlist_id, playlist, video_ids, dups, busy: false, error: None });
            }
        }
    }

    /// Aplica `f` ao voto da linha `item_id` em todas as telas abertas.
    fn update_vote(&mut self, item_id: &str, f: impl Fn(&mut crate::models::Vote)) {
        for st in &mut self.nav.stack {
            if let Some(p) = st.page_mut() {
                for t in &mut p.tracks {
                    if let Some(v) = t.vote.as_deref_mut().filter(|v| v.item_id == item_id) {
                        f(v);
                    }
                }
            }
        }
    }

    /// Clique em apoiar/reprovar: muda a linha na hora e manda o `feedback`.
    fn vote(&mut self, item_id: String, up: bool) {
        if !self.require_login() {
            return;
        }
        let current = self
            .nav
            .current_mut()
            .page_mut()
            .and_then(|p| p.tracks.iter().find_map(|t| t.vote.as_deref().filter(|v| v.item_id == item_id).cloned()));
        let Some(prev) = current else { return };
        let (token, status, votes) = prev.click(up);
        let token = token.to_owned();
        self.update_vote(&item_id, |v| {
            v.status = status;
            v.votes = votes;
        });
        let api = self.api.clone();
        self.spawn(async move {
            let result = api.send_feedback(&token).await;
            AppMsg::Vote { item_id, prev: Box::new(prev), result }
        });
        if status == VoteStatus::None {
            self.toast("Voto removido");
        }
    }

    /// Adiciona à playlist, perguntando antes se alguma música já está nela.
    fn add_to_playlist_checked(&mut self, playlist_id: String, video_ids: Vec<String>) {
        let api = self.api.clone();
        let name = self.playlists.iter().find(|(id, _)| *id == playlist_id).map(|(_, n)| n.clone()).unwrap_or_default();
        self.mutate(async move {
            let existing = all_tracks(&api, &BrowseTarget::new(format!("VL{playlist_id}"))).await.unwrap_or_default();
            let dups = duplicate_ids(&video_ids, &existing);
            if !dups.is_empty() {
                return Ok(Mutation::Duplicates { playlist_id, playlist: name, video_ids, dups });
            }
            api.add_to_playlist(&playlist_id, &video_ids).await.map(|_| Mutation::Added)
        });
    }

    // ---- ações ---------------------------------------------------------------

    fn navigate(&mut self, route: Route) {
        self.thumbs.cancel_pending();
        self.search.close();
        self.nav.push(route);
    }

    /// browseIds que correspondem a telas próprias do app.
    fn route_for(target: &BrowseTarget) -> Route {
        match (target.browse_id.as_str(), &target.params) {
            ("FEmusic_home", None) => Route::Home,
            ("FEmusic_explore", None) => Route::Explore,
            ("FEmusic_liked_playlists", None) => Route::Library(LibraryTab::Playlists),
            ("FEmusic_liked_albums", None) => Route::Library(LibraryTab::Albums),
            ("FEmusic_history", None) => Route::Library(LibraryTab::History),
            ("VLLM", None) => Route::Library(LibraryTab::LikedSongs),
            ("FEmusic_library_privately_owned_tracks", None) => Route::Library(LibraryTab::Uploads),
            _ => Route::Browse(target.clone()),
        }
    }

    fn require_login(&mut self) -> bool {
        if !self.logged_in {
            self.login.open = true;
            self.toast("Faça login para alterar sua biblioteca");
        }
        self.logged_in
    }

    /// Avaliação aplicada na hora em todas as telas; a API confirma ou desfaz.
    fn set_like(&mut self, video_id: String, status: LikeStatus) {
        if !crate::util::validate::is_video_id(&video_id) {
            return;
        }
        let prev = self.likes.session(&video_id);
        self.likes.set(&video_id, status);
        let api = self.api.clone();
        self.spawn(async move {
            let result = api.set_like(&video_id, status).await;
            AppMsg::Like { video_id, status, prev, result }
        });
    }

    fn on_like(&mut self, video_id: &str, status: LikeStatus, prev: Option<LikeStatus>, result: anyhow::Result<()>) {
        match result {
            Ok(()) => self.toast(match status {
                LikeStatus::Like => "Adicionada às músicas curtidas",
                LikeStatus::Dislike => "Você não gostou desta música",
                LikeStatus::Indifferent => "Avaliação removida",
            }),
            Err(e) => {
                // Só desfaz se nada mais novo foi clicado para a mesma música.
                if self.likes.session(video_id) == Some(status) {
                    self.likes.restore(video_id, prev);
                }
                self.toast(format!("Não foi possível avaliar: {}", crate::util::net::friendly_err(&e)));
            }
        }
    }

    /// Avaliação da faixa atual: a da sessão, senão a do `next`.
    fn current_like(&self) -> Option<LikeStatus> {
        let row = self.panel.info.ready().and_then(|i| i.like_status);
        match self.panel.video_id.as_deref() {
            Some(id) => self.likes.effective(id, row),
            None => row,
        }
    }

    fn mutate<F>(&mut self, fut: F)
    where
        F: std::future::Future<Output = anyhow::Result<Mutation>> + Send + 'static,
    {
        if let Some(d) = &mut self.dialog {
            d.set_busy(true);
        }
        self.spawn(async move { AppMsg::Mutation(fut.await) });
    }

    /// Abre as Configurações (`tab` = categoria inicial; `None` = Geral, ou a do
    /// `--shots`). "Ajustes do Nightbot / OBS" e o estado desconectado do Song
    /// Request abrem direto em Integrações.
    fn open_settings(&mut self, tab: Option<dialogs::SettingsTab>) {
        let storage = self.storage_panel();
        let tools = self.resolver.tools();
        let path = tools.ytdlp.clone();
        let ytdlp = dialogs::YtdlpPanel {
            path: path.as_ref().map(|p| p.display().to_string()),
            origin: path.as_deref().map(|p| tools.ytdlp_origin.describe(p)),
            ..Default::default()
        };
        let nb = self.nb_status();
        let mut nightbot = dialogs::NightbotPanel::new(nb.user, nb.pool);
        nightbot.blocked = self.store.blacklist_list();
        nightbot.test = nb.test;
        nightbot.now = nb.now;
        nightbot.native = nb.native;
        let themes = theme::available(&theme::themes_dir()).into_iter().map(|e| (e.id, e.name)).collect();
        let system = dialogs::SystemPanel {
            devices: if cfg!(test) { Vec::new() } else { crate::audio::output::output_devices() },
            #[cfg(windows)]
            autostart: !cfg!(test) && os::shell::autostart_enabled(),
            #[cfg(not(windows))]
            autostart: false,
        };
        let about = dialogs::AboutPanel {
            js_origin: tools.js_origin_text(),
            libopus: crate::util::diag::libopus_version(),
            update: match &self.app_update {
                Some(r) => dialogs::UpdateState::Available(r.version_label()),
                None => dialogs::UpdateState::Idle,
            },
            package: self.update_package_size(),
            flow: self.update_flow(),
            ..Default::default()
        };
        // `--shots`: abre direto na categoria a fotografar.
        let flag = |k: &str| self.ctx.data(|d| d.get_temp::<bool>(egui::Id::unique(k))).unwrap_or(false);
        let tab = tab.unwrap_or(if flag(SHOTS_SETTINGS_SCROLL) {
            dialogs::SettingsTab::Integrations
        } else if flag(SHOTS_SETTINGS_AUDIO) {
            dialogs::SettingsTab::Audio
        } else if flag(SHOTS_SETTINGS_SYSTEM) {
            dialogs::SettingsTab::System
        } else {
            dialogs::SettingsTab::General
        });
        self.dialog = Some(Dialog::Settings { draft: self.settings.clone(), storage, ytdlp, nightbot, themes, system, about, tab });
        if path.is_some() {
            let resolver = self.resolver.clone();
            self.spawn(async move { AppMsg::YtdlpVersion(resolver.ytdlp_version().await) });
        }
        if !cfg!(test) {
            let resolver = self.resolver.clone();
            self.spawn(async move { AppMsg::JsVersion(resolver.js_runtime_version().await) });
        }
    }

    fn handle_action(&mut self, action: Action) {
        let api = self.api.clone();
        match action {
            Action::Navigate(r) => self.navigate(r),
            Action::Back => {
                self.thumbs.cancel_pending();
                self.nav.back();
            }
            Action::Forward => {
                self.thumbs.cancel_pending();
                self.nav.forward();
            }
            Action::Open(item) => self.open_item(&item),
            Action::Browse(t) => self.navigate(Self::route_for(&t)),
            Action::PlayItem(item) => {
                self.sr_leave_for_catalog();
                self.player.send(PlayerCmd::PlayItem(item))
            }
            Action::PlayTarget(t) => {
                self.sr_leave_for_catalog();
                self.player.send(PlayerCmd::PlayTarget(t))
            }
            Action::PlayTracks { tracks, start, shuffle, playlist_id } => {
                self.sr_leave_for_catalog();
                let rest = self.tracks_rest(&tracks, playlist_id.as_deref());
                self.player.send(PlayerCmd::PlayTracks { tracks, start, shuffle, playlist_id });
                if let Some(c) = rest {
                    self.player.send(PlayerCmd::CollectionRest(c));
                }
            }
            Action::PlayIndex(i) => {
                // Pedido do chat/pool (tela Song Request) ativa; faixa normal da fila
                // (aba A seguir) é catálogo e desativa.
                let request = self.player.view().queue.items.get(i).is_some_and(|t| t.request.is_some());
                if request {
                    self.sr_activate();
                } else {
                    self.sr_leave_for_catalog();
                }
                self.player.send(PlayerCmd::PlayIndex(i))
            }
            Action::QueueRemove(i) => {
                // Pedido do chat removido aqui sai da fila do Nightbot também.
                // (Reserva/pool: só não volta a ser entregue.)
                let track = self.player.view().queue.items.get(i).filter(|t| t.request.is_some()).cloned();
                if let Some(t) = track {
                    self.nightbot.send(NbCmd::Remove(Box::new(t)));
                }
                self.player.send(PlayerCmd::Remove(i));
            }
            Action::SongRequestResume => {
                if self.sr_activate() {
                    self.toast("Song Request retomado: pedidos do chat tocam depois da música atual");
                } else {
                    self.need_nightbot_connection();
                }
            }
            Action::NightbotPromote(id) => {
                self.nightbot.send(NbCmd::Promote(id));
                self.toast("Pedido levado ao topo da fila do Nightbot");
            }
            Action::NightbotSkipUnpool(i) => {
                let (track, current) = {
                    let v = self.player.view();
                    (v.queue.items.get(i).cloned(), v.queue.index == Some(i))
                };
                let Some(t) = track else { return };
                self.nightbot.send(NbCmd::PoolRemove(t.video_id.clone()));
                if current {
                    self.player.send(PlayerCmd::Next);
                } else {
                    self.handle_action(Action::QueueRemove(i));
                }
                self.toast("Pedido pulado e removido do pool");
            }
            Action::NightbotBlock { index, artist } => {
                let (track, current) = {
                    let v = self.player.view();
                    (v.queue.items.get(index).cloned(), v.queue.index == Some(index))
                };
                let Some(t) = track.filter(|t| t.request.is_some() && crate::util::validate::is_video_id(&t.video_id)) else { return };
                let (kind, value, label) = if artist {
                    (crate::models::BlockKind::Artist, t.artist.clone(), t.artist.clone())
                } else {
                    (crate::models::BlockKind::Video, t.video_id.clone(), t.title.clone())
                };
                if artist && crate::models::artist_key(&t.artist).is_empty() {
                    self.toast("Esta música não informa o artista/canal: bloqueie só a música");
                    return;
                }
                if !self.store.blacklist_add(kind, &value, &label) {
                    self.toast("Não foi possível bloquear (lista de bloqueio cheia)");
                    return;
                }
                self.nightbot.send(NbCmd::BlacklistChanged);
                self.nightbot.send(NbCmd::PoolRemove(t.video_id.clone()));
                if current {
                    self.player.send(PlayerCmd::Next);
                } else {
                    self.handle_action(Action::QueueRemove(index));
                }
                if let Some(Dialog::Settings { nightbot, .. }) = &mut self.dialog {
                    nightbot.blocked = self.store.blacklist_list();
                }
                self.toast(if artist {
                    format!("Artista \"{}\" bloqueado: pedidos dele são ignorados", t.artist)
                } else {
                    format!("\"{}\" bloqueada: pedidos dela são ignorados", t.title)
                });
            }
            Action::OpenImportList => {
                if !self.logged_in {
                    self.toast("Entre na sua conta do Google para importar listas como playlist");
                    self.login.open = true;
                    return;
                }
                self.stop_import_search();
                self.dialog = Some(Dialog::Import(Box::default()));
            }
            Action::ExportOffline { playlist_id, title } => {
                let off = self.offline.clone();
                self.spawn(async move {
                    let picked = tokio::task::spawn_blocking(|| rfd::FileDialog::new().set_title("Escolha a pasta para exportar as músicas").pick_folder())
                        .await
                        .ok()
                        .flatten();
                    let started = picked.is_some();
                    if let Some(dest) = picked {
                        off.export(playlist_id, title, dest);
                    }
                    AppMsg::ExportStarted(started)
                });
            }
            Action::SaveQueueAsPlaylist => {
                let ids = queue_video_ids(&self.player.view().queue.items);
                if ids.is_empty() {
                    self.toast("A fila está vazia");
                } else {
                    self.handle_action(Action::OpenCreatePlaylist { video_ids: ids });
                }
            }
            Action::Vote { item_id, up } => self.vote(item_id, up),
            Action::NightbotPool(on) => self.set_nightbot_pool(on),
            Action::Autoplay(on) => self.set_autoplay(on),
            Action::OpenNightbotPool => {
                self.song_request.tab = SrTab::Pool;
                if self.nav.current().route != Route::SongRequest {
                    self.navigate(Route::SongRequest);
                }
            }
            Action::OpenNightbotSettings => self.open_settings(Some(dialogs::SettingsTab::Integrations)),
            Action::NightbotPoolRemove(video_id) => {
                // Cópia da tela já sem a música; a contagem esperada evita reler o
                // SQLite quando a tarefa do Nightbot confirmar a remoção.
                self.song_request.pool.retain(|e| e.video_id != video_id);
                let expected = self.nb_status().pool.saturating_sub(1);
                if let Some(f) = &mut self.nb_fake {
                    f.pool = expected;
                }
                self.song_request.pool_count = Some(expected);
                self.nightbot.send(NbCmd::PoolRemove(video_id));
                self.toast("Música tirada do pool da comunidade");
            }
            Action::NightbotPoolPlayNow => self.play_pool_now(None),
            Action::NightbotPoolPlay(video_id) => self.play_pool_now(Some(video_id)),
            Action::ResumePlayback => {
                // "▶ Tocar fila" com o pedido atual parado/pausado.
                self.sr_activate();
                self.player.send(PlayerCmd::Play)
            }
            Action::NightbotPoolClear => {
                self.song_request.pool.clear();
                self.song_request.pool_count = Some(0);
                if let Some(f) = &mut self.nb_fake {
                    f.pool = 0;
                }
                self.nightbot.send(NbCmd::PoolClear);
                self.toast("Pool da comunidade limpo");
            }
            Action::SkipCurrent => self.player.send(PlayerCmd::Next),
            Action::OpenLyrics => {
                if self.np.open {
                    self.np.tab = PanelTab::Lyrics;
                } else if self.mini.is_none() {
                    self.panel.open = true;
                    self.panel.tab = PanelTab::Lyrics;
                }
            }
            Action::QueueMove { from, to } => self.player.send(PlayerCmd::Move { from, to }),
            Action::QueueChip(i) => {
                self.sr_leave_for_catalog();
                self.player.send(PlayerCmd::QueueChip(i))
            }
            Action::SeekTo(pos) => self.player.engine().seek(pos),
            Action::PlayNext(t) => {
                self.player.send(PlayerCmd::PlayNext(t));
                self.toast("Vai tocar a seguir");
            }
            Action::Enqueue(t) => {
                self.player.send(PlayerCmd::Enqueue(t));
                self.toast("Adicionada à fila");
            }
            Action::LoadMore => self.load_more(),
            Action::Retry => {
                let id = self.nav.current().id;
                self.load_state(id);
            }
            Action::HomeChip(params) => {
                let st = self.nav.current_mut();
                st.home_params = params;
                let id = st.id;
                self.thumbs.cancel_pending();
                self.load_state(id);
            }
            Action::OpenLink(link) => {
                self.search.text.clear();
                self.search.close();
                match link_action(&link) {
                    Some(action) => self.handle_action(action),
                    None => {
                        let crate::util::validate::MusicLink::Track { video_id, .. } = link else { return };
                        let api = self.api.clone();
                        self.spawn(async move {
                            let r = api.watch_queue(Some(&video_id), None, None).await;
                            AppMsg::LinkTrack(r.and_then(|wq| link_item(&video_id, wq)))
                        });
                    }
                }
            }
            Action::Search { query, params } => {
                let q = query.trim().to_owned();
                if q.is_empty() {
                    return;
                }
                self.store.search_add(&q);
                self.search.text = q.clone();
                self.navigate(Route::Search { query: q, params });
            }
            Action::SearchChip(params) => {
                if let Route::Search { query, .. } = self.nav.current().route.clone() {
                    self.navigate(Route::Search { query, params });
                }
            }
            Action::RemoveSearchHistory(q) => {
                self.store.search_remove(&q);
                self.search.history = self.store.search_history(&self.search.text, 5);
            }
            Action::LibraryTab(tab) => self.navigate(Route::Library(tab)),
            Action::LibrarySort(sort) => {
                let st = self.nav.current_mut();
                st.sort = sort;
                let id = st.id;
                self.load_state(id);
            }
            Action::SetInLibrary { playlist_id, saved } => {
                if self.require_login() {
                    self.mutate(async move {
                        api.set_in_library(&playlist_id, saved).await.map(|_| Mutation::Library { playlist_id, saved })
                    });
                }
            }
            Action::SetSubscribed { channel_id, subscribed } => {
                if self.require_login() {
                    self.mutate(async move { api.set_subscribed(&channel_id, subscribed).await.map(|_| Mutation::Subscribed(subscribed)) });
                }
            }
            Action::SetLike { video_id, status } => {
                if self.require_login() {
                    self.set_like(video_id, status);
                }
            }
            Action::Download(tracks) => {
                let n = tracks.len();
                let already = tracks.iter().all(|t| self.offline.is_downloaded(&t.video_id));
                self.offline.download(tracks, None);
                self.toast(if already { "Já está nos downloads".to_owned() } else { format!("Baixando {n} faixa(s) para ouvir offline") });
            }
            Action::RemoveDownload(video_id) => {
                self.offline.remove(&video_id);
                self.toast("Download removido");
                self.refresh_downloads_view();
            }
            Action::PinOffline { playlist_id, title, browse } => {
                self.toast(format!("Preparando \"{title}\" para o modo offline…"));
                self.spawn(async move {
                    let result = all_tracks(&api, &browse).await;
                    AppMsg::PinTracks { playlist_id, title, result }
                });
            }
            Action::PlayOffline(playlist_id) => {
                let tracks = self.offline.playlist_tracks(&playlist_id);
                if tracks.is_empty() {
                    self.toast("Nenhuma faixa desta playlist foi baixada ainda");
                } else {
                    self.sr_leave_for_catalog();
                    self.player.send(PlayerCmd::PlayTracks { tracks, start: 0, shuffle: false, playlist_id: None });
                }
            }
            Action::StatsPeriod(p) => {
                let st = self.nav.current_mut();
                st.stats_period = p;
                let id = st.id;
                self.load_state(id);
            }
            Action::CancelOfflineBatch => {
                let n = self.offline.cancel_batch();
                self.toast(match n {
                    0 => "Lote cancelado".to_owned(),
                    1 => "Lote cancelado (1 faixa não foi baixada)".to_owned(),
                    n => format!("Lote cancelado ({n} faixas não foram baixadas)"),
                });
                self.refresh_downloads_view();
            }
            Action::OpenAppUpdate => {
                // v1.4: o aviso ⬆ abre o atualizador assistido (a página continua a um clique).
                match self.app_update.as_ref().map(|r| r.version_label()) {
                    Some(version) => {
                        let (package, flow) = (self.update_package_size(), self.update_flow());
                        self.dialog = Some(Dialog::AppUpdate { version, package, flow });
                    }
                    None => {
                        let _ = self.open_external(crate::api::github::RELEASES_PAGE);
                    }
                }
            }
            Action::UnpinOffline(playlist_id) => {
                let n = self.offline.unpin(&playlist_id);
                self.toast(format!("Removida dos downloads ({n} arquivo(s) apagado(s))"));
                self.refresh_downloads_view();
            }
            Action::OpenSettings => self.open_settings(None),
            Action::OpenCreatePlaylist { video_ids } => {
                if self.require_login() {
                    self.dialog = Some(Dialog::Create {
                        title: String::new(),
                        description: String::new(),
                        privacy: Privacy::Private,
                        video_ids,
                        collaborative: false,
                        busy: false,
                        error: None,
                    });
                }
            }
            Action::OpenEditPlaylist { playlist_id, title, description } => {
                self.dialog = Some(Dialog::Edit { playlist_id, title, description, busy: false, error: None });
            }
            Action::OpenDeletePlaylist { playlist_id, title } => {
                self.dialog = Some(Dialog::Delete { playlist_id, title, busy: false, error: None });
            }
            Action::OpenAddToPlaylist { label, video_ids } => self.open_add_to(label, video_ids),
            Action::CollectionTracks { browse, title, op } => {
                if op == CollectionOp::AddToPlaylist && !self.require_login() {
                    return;
                }
                self.toast(format!("Carregando \"{title}\"…"));
                self.spawn(async move {
                    let result = all_tracks(&api, &browse).await;
                    AppMsg::CollectionTracks { title, op, result }
                });
            }
            Action::CopyLink(url) => {
                self.ctx.copy_text(url);
                self.toast("Link copiado");
            }
            Action::RenewLogin => {
                self.login.open = true;
                self.handle_login(LoginAction::Webview);
            }
            Action::Sleep(t) => {
                self.player.send(PlayerCmd::Sleep(t));
                self.toast(match t {
                    None => "Timer de desligamento desligado".to_owned(),
                    Some(SleepTimer::EndOfTrack) => "A reprodução vai pausar ao fim desta faixa".to_owned(),
                    Some(SleepTimer::At(at)) => {
                        let mins = at.saturating_duration_since(Instant::now()).as_secs().div_ceil(60);
                        format!("A reprodução vai pausar em {mins} minutos")
                    }
                });
            }
            Action::RescanTools => {
                self.tools = self.resolver.rescan();
                self.toast(match (&self.tools.ytdlp, &self.tools.js_runtime) {
                    (None, _) => "yt-dlp ainda não encontrado",
                    (Some(_), None) if self.logged_in => "yt-dlp encontrado (sem Node.js/Deno: faixas que exigem conta podem falhar)",
                    _ => "Tudo pronto para tocar",
                });
            }
            Action::OpenUrl(url) => {
                let _ = self.open_external(url);
            }
            Action::ManageCollaboration(playlist_id) => match InnerTube::playlist_web_url(&playlist_id) {
                Some(url) => {
                    if self.open_external(&url).is_ok() {
                        self.toast("Abrindo a playlist no YouTube Music: use \"Colaborar\" para convidar pessoas");
                    }
                }
                None => self.toast("Playlist inválida"),
            },
            Action::ToggleMini => {
                let on = self.mini.is_none();
                let ctx = self.ctx.clone();
                self.set_mini(&ctx, on);
            }
            Action::RemoveFromPlaylist { playlist_id, track } => {
                let Some(set) = track.set_video_id.clone() else {
                    self.toast("Esta faixa não pode ser removida daqui");
                    return;
                };
                if self.require_login() {
                    let video = track.video_id.clone();
                    self.mutate(async move {
                        api.remove_from_playlist(&playlist_id, &[(video, set.clone())])
                            .await
                            .map(|_| Mutation::Removed { set_video_id: set })
                    });
                }
            }
            Action::OpenLogin => self.login.open = true,
            Action::Logout => {
                auth::session::delete();
                self.apply_session(None, true);
                self.navigate(Route::Home);
                self.toast("Você saiu da conta");
            }
            Action::NowPlaying(open) => {
                let open = open.unwrap_or(!self.np.open);
                if open && self.mini.is_some() {
                    let ctx = self.ctx.clone();
                    self.set_mini(&ctx, false);
                }
                self.np.open = open;
                self.thumbs.cancel_pending();
            }
            Action::OpenCommandPalette => {
                if self.palette.devices.is_none() && !cfg!(test) {
                    self.spawn(async { AppMsg::Devices(tokio::task::spawn_blocking(crate::audio::output::output_devices).await.unwrap_or_default()) });
                }
                let cmds = self.palette_commands();
                self.palette.open_with(cmds);
            }
            Action::Player(c) => match c {
                PlayerControl::TogglePause => self.on_player_action(PlayerAction::TogglePause),
                PlayerControl::Next => self.player.send(PlayerCmd::Next),
                PlayerControl::Prev => self.player.send(PlayerCmd::Prev),
                PlayerControl::Shuffle => self.toggle_shuffle(),
                PlayerControl::Repeat => self.cycle_repeat(),
            },
            Action::SetSpeed(s) => {
                let s = crate::models::clamp_speed(s);
                self.player.engine().set_speed(s);
                self.toast(format!("Velocidade: {}", crate::models::speed_label(s)));
            }
            Action::SetOutputDevice(name) => {
                let label = if name.is_empty() { dialogs::DEFAULT_DEVICE.to_owned() } else { name.clone() };
                self.update_settings(|s| s.audio_device = name);
                self.toast(format!("Saída de áudio: {label}"));
            }
            Action::SetEqPreset(preset) => {
                self.update_settings(|s| match preset.and_then(|p| p.values().map(|v| (p, v))) {
                    Some((p, (preamp, bands))) => {
                        s.eq.enabled = true;
                        s.eq.preamp = preamp;
                        s.eq.bands = bands;
                        s.eq_preset = p;
                    }
                    None => s.eq.enabled = false,
                });
                self.toast(match preset {
                    Some(p) => format!("Equalizador: {}", p.label()),
                    None => "Equalizador desligado".to_owned(),
                });
            }
            Action::SetTheme(id) => {
                let name = theme::available(&theme::themes_dir()).into_iter().find(|e| e.id == id).map(|e| e.name).unwrap_or_else(|| id.clone());
                self.update_settings(|s| s.theme = id);
                self.toast(format!("Tema: {name}"));
            }
            Action::FollowSystemTheme(on) => {
                self.update_settings(|s| s.follow_system_theme = on);
                self.toast(if on { "Seguindo o modo claro/escuro do Windows" } else { "Tema fixo (sem seguir o Windows)" });
            }
            Action::ToggleVisualizer => {
                let on = !self.settings.visualizer;
                self.update_settings(|s| s.visualizer = on);
                self.toast(if on { "Visualizador de áudio ligado" } else { "Visualizador de áudio desligado" });
            }
            Action::LyricsOffset(delta) => {
                let Some(id) = self.player.view().current().map(|t| t.video_id.clone()) else { return };
                let cur = if self.lyrics_offset.0.as_deref() == Some(id.as_str()) { self.lyrics_offset.1 } else { 0 };
                let new = if delta == 0 { 0 } else { crate::models::clamp_lyrics_offset(cur as i64 + delta as i64) };
                self.store.set_lyrics_offset(&id, new);
                self.lyrics_offset = (Some(id), new);
            }
            Action::LyricsRomaji(on) => {
                if on && matches!(self.panel.alts.roman, Load::Failed(_)) {
                    self.panel.alts.roman = Load::Idle;
                }
                self.update_settings(|s| s.lyrics_romaji = on);
            }
            Action::LyricsTranslation(on) => {
                if on && matches!(self.panel.alts.trans, Load::Failed(_)) {
                    self.panel.alts.trans = Load::Idle;
                }
                self.update_settings(|s| s.lyrics_translate = on);
            }
            Action::LyricsStyle(style) => self.update_settings(|s| s.lyrics_style = style),
            Action::LyricsZoom(step) => {
                let max = crate::models::MAX_LYRICS_ZOOM;
                self.update_settings(|s| s.lyrics_zoom = s.lyrics_zoom.saturating_add(step).clamp(-max, max));
            }
            Action::ShowVideo(on) => self.set_show_video(on),
            Action::VideoFull(want) => {
                let ctx = self.ctx.clone();
                let can = self.np.open && self.show_video && self.settings.video_enabled && self.player.view().current().is_some_and(|t| t.is_video);
                self.set_video_full(&ctx, can && want.unwrap_or(!self.np.full));
            }
            Action::OpenLocalFiles => {
                self.spawn(async {
                    let picked = tokio::task::spawn_blocking(|| {
                        rfd::FileDialog::new()
                            .set_title("Abrir arquivos de áudio do PC")
                            .add_filter("Áudio (MP3, FLAC, M4A, OGG, Opus, WAV)", &crate::audio::local::LOCAL_EXTS)
                            .pick_files()
                            .unwrap_or_default()
                    })
                    .await
                    .unwrap_or_default();
                    let (tracks, skipped) = tokio::task::spawn_blocking(move || crate::audio::local::load(&picked)).await.unwrap_or_default();
                    AppMsg::LocalFiles { play: true, tracks, skipped }
                });
            }
            Action::AddLocalFiles(paths) => {
                self.spawn(async move {
                    let (tracks, skipped) = tokio::task::spawn_blocking(move || crate::audio::local::load(&paths)).await.unwrap_or_default();
                    AppMsg::LocalFiles { play: false, tracks, skipped }
                });
            }
            Action::RevealLocal(path) => reveal_file(std::path::Path::new(&path)),
            Action::ResumeLong => {
                if let Some((id, pos)) = self.resume_offer.take() {
                    if self.player.view().current().is_some_and(|t| t.video_id == id) {
                        self.player.send(PlayerCmd::SeekTo(pos));
                    }
                }
            }
            Action::DismissResume => self.resume_offer = None,
            Action::ToggleDuck => {
                let on = self.player.engine().toggle_duck(self.settings.duck_factor());
                self.toast(duck_toast(on, self.settings.duck_percent));
            }
            Action::UndoQueue => {
                let can = self.player.view().undo.as_ref().is_some_and(|u| Instant::now() < u.until);
                if can {
                    // Volta uma fila do catálogo: como todo play fora da tela Song Request.
                    self.sr_leave_for_catalog();
                    self.player.send(PlayerCmd::UndoQueue);
                    self.toast("Fila anterior restaurada");
                } else {
                    self.toast("Nada para desfazer na fila");
                }
            }
            Action::ToggleAudioInspector => self.inspector_open = !self.inspector_open,
            Action::ToggleMono => {
                let on = !self.settings.mono;
                self.update_settings(|s| s.mono = on);
                self.toast(if on { "Saída mono ligada" } else { "Saída mono desligada (estéreo)" });
            }
            Action::TogglePreservePitch => {
                let on = !self.settings.preserve_pitch;
                self.update_settings(|s| s.preserve_pitch = on);
                self.toast(if on { "Velocidade com o tom preservado" } else { "Velocidade muda o tom (como uma fita)" });
            }
            Action::ExportQueue => {
                let tracks: Vec<Track> = self.player.view().queue.items.clone();
                self.export_list("Fila".to_owned(), tracks);
            }
            Action::SetBalance(b) => {
                let b = b.clamp(-100, 100);
                self.update_settings(|s| s.balance = b);
                self.toast(format!("Balanço: {}", crate::models::balance_label(b)));
            }
        }
    }

    /// v1.6: muda uma preferência fora do diálogo (paleta de comandos) e aplica
    /// tudo como "Salvar" nas Configurações (motor, SO, Nightbot, tema).
    fn update_settings(&mut self, f: impl FnOnce(&mut Settings)) {
        let mut s = self.settings.clone();
        f(&mut s);
        if let Some(Dialog::Settings { draft, .. }) = &mut self.dialog {
            f_sync(draft, &s);
        }
        self.commit_settings(s);
    }

    /// Grava e propaga preferências novas; `false` = nada mudou.
    fn commit_settings(&mut self, mut s: Settings) -> bool {
        // v2.0: o id do comando da música atual é da tarefa do Nightbot, nunca do
        // rascunho (que pode ter sido aberto antes de o comando ser criado).
        s.nightbot_now_command_id = self.settings.nightbot_now_command_id.clone();
        if s == self.settings {
            return false;
        }
        self.store.save_settings(&s);
        self.offline.set_settings(s.clone());
        self.player.send(PlayerCmd::Settings(Box::new(s.clone())));
        self.os.send(OsCmd::Settings(Box::new(s.clone())));
        self.nightbot.send(NbCmd::Settings(Box::new(s.clone())));
        if s.theme != self.settings.theme || s.accent != self.settings.accent || s.follow_system_theme != self.settings.follow_system_theme {
            self.apply_theme_of(&s);
        }
        let enable_updates = s.update_check && !self.settings.update_check;
        self.now_playing.store(s.now_playing_file, Ordering::Relaxed);
        if s.now_playing_file && !self.settings.now_playing_file {
            let line = self.player.view().current().map(Track::now_playing_line).unwrap_or_default();
            crate::ext::now_playing::write_atomic(&crate::ext::now_playing::NowPlayingFile::default_path(), &line);
        } else if !s.now_playing_file {
            let _ = std::fs::remove_file(crate::ext::now_playing::NowPlayingFile::default_path());
        }
        let hotkeys_changed = s.global_hotkeys != self.settings.global_hotkeys || s.hotkeys != self.settings.hotkeys;
        self.settings = s;
        if hotkeys_changed {
            self.apply_hotkeys();
        }
        if enable_updates {
            self.passive_update_check();
        }
        true
    }

    /// v1.6: comandos da paleta com o estado atual.
    fn palette_commands(&self) -> Vec<palette::Command> {
        let themes: Vec<(String, String)> = theme::available(&theme::themes_dir()).into_iter().map(|e| (e.id, e.name)).collect();
        let devices = self.palette.devices.clone().unwrap_or_default();
        // Uma trava só do `PlayerView` (dois `view()` no mesmo literal = deadlock).
        let (has_track, can_undo) = {
            let v = self.player.view();
            (v.current().is_some(), v.undo.as_ref().is_some_and(|u| Instant::now() < u.until))
        };
        palette::commands(&palette::Ctx {
            settings: &self.settings,
            playlists: &self.playlists,
            devices: &devices,
            themes: &themes,
            speed: self.player.engine().speed(),
            has_track,
            logged_in: self.logged_in,
            now_playing_open: self.np.open,
            ducked: self.player.engine().ducked(),
            can_undo,
            inspector_open: self.inspector_open,
        })
    }

    fn toggle_shuffle(&mut self) {
        self.player.send(PlayerCmd::ToggleShuffle);
        let on = !self.player.view().queue.shuffled();
        self.toast(if on { "Aleatório ligado" } else { "Aleatório desligado" });
    }

    fn cycle_repeat(&mut self) {
        self.player.send(PlayerCmd::CycleRepeat);
        let next = self.player.view().queue.repeat.cycle();
        self.toast(match next {
            crate::audio::queue::Repeat::Off => "Repetir desligado",
            crate::audio::queue::Repeat::All => "Repetir a fila",
            crate::audio::queue::Repeat::One => "Repetir esta faixa",
        });
    }

    /// v1.6: arquivos do PC prontos. Abertos pelo diálogo (`play`): tocam já, numa
    /// fila nova. Soltos na janela: entram no fim da fila e começam se o player
    /// estiver parado. Caminho de reprodução novo = sai do Song Request antes.
    fn on_local_files(&mut self, play: bool, tracks: Vec<Track>, skipped: usize) {
        let ignored = if skipped > 0 { format!(" ({skipped} ignorado(s): formato não suportado)") } else { String::new() };
        if tracks.is_empty() {
            if play && skipped == 0 {
                return; // diálogo cancelado
            }
            self.toast(format!("Nenhum arquivo de áudio suportado (MP3, FLAC, M4A, OGG, Opus, WAV){ignored}"));
            return;
        }
        let n = tracks.len();
        let (queue_len, stopped) = {
            let v = self.player.view();
            (v.queue.len(), v.current().is_none() || self.player.engine().status().state == PlaybackState::Stopped && !v.loading)
        };
        if play || queue_len == 0 {
            self.sr_leave_for_catalog();
            self.player.send(PlayerCmd::PlayTracks { tracks, start: 0, shuffle: false, playlist_id: None });
            self.toast(format!("Tocando {n} arquivo(s) do PC{ignored}"));
            return;
        }
        for t in tracks {
            self.player.send(PlayerCmd::Enqueue(Box::new(t)));
        }
        if stopped {
            self.sr_leave_for_catalog();
            self.player.send(PlayerCmd::PlayIndex(queue_len));
        }
        self.toast(format!("{n} arquivo(s) do PC na fila{ignored}"));
    }

    /// v1.4.1: continuação das faixas que a página aberta ainda não carregou quando
    /// `tracks` é a lista inteira dela ("Reproduzir"/"Aleatório" ou clique sem filtro
    /// numa playlist com mais de 100 faixas): o player acrescenta o resto ao chegar
    /// perto do fim, com ou sem reprodução automática. Lista filtrada/ordenada (sem
    /// `source`) é exatamente o que está na tela.
    fn tracks_rest(&self, tracks: &[Track], source: Option<&str>) -> Option<Continuation> {
        let source = source?;
        let p = self.nav.current().page()?;
        let c = p.tracks_continuation.clone()?;
        let same_list = p.header.as_ref().and_then(|h| h.library_playlist_id.as_deref()) == Some(source)
            && p.tracks.len() == tracks.len()
            && p.tracks.first().map(|t| &t.video_id) == tracks.first().map(|t| &t.video_id);
        same_list.then_some(c)
    }

    fn open_item(&mut self, item: &MediaItem) {
        match &item.browse {
            Some(t) => self.navigate(Self::route_for(t)),
            None if item.is_playable() => {
                self.sr_leave_for_catalog();
                self.player.send(PlayerCmd::PlayItem(Box::new(item.clone())))
            }
            None => {}
        }
    }

    fn handle_dialog(&mut self, action: DialogAction) {
        let api = self.api.clone();
        match action {
            DialogAction::NightbotTest => self.nightbot.send(NbCmd::Test),
            DialogAction::NightbotUnblock { kind, value } => {
                self.store.blacklist_remove(kind, &value);
                self.nightbot.send(NbCmd::BlacklistChanged);
                if let Some(Dialog::Settings { nightbot, .. }) = &mut self.dialog {
                    nightbot.blocked = self.store.blacklist_list();
                }
                self.toast("Desbloqueado: pedidos com ela voltam a ser aceitos");
            }
            DialogAction::CopyObsUrl(url) => {
                self.ctx.copy_text(url);
                self.toast("URL do overlay copiada: cole numa fonte Navegador do OBS");
            }
            DialogAction::ConvertOffline(format) => {
                let n = self.offline.convert(format);
                let name = if format == crate::models::OfflineFormat::Opus { "Opus" } else { "AAC" };
                self.toast(match n {
                    0 => format!("Nada para converter: tudo já está em {name}"),
                    1 => format!("Convertendo 1 faixa para {name} (acompanhe em Biblioteca › Downloads)"),
                    n => format!("Convertendo {n} faixas para {name} (acompanhe em Biblioteca › Downloads)"),
                });
            }
            DialogAction::ImportPickFile => {
                self.spawn(async {
                    let picked = tokio::task::spawn_blocking(|| {
                        rfd::FileDialog::new().set_title("Abrir lista de músicas").add_filter("Lista de músicas (.csv, .txt)", &["csv", "txt"]).pick_file()
                    })
                    .await
                    .ok()
                    .flatten();
                    let Some(path) = picked else { return AppMsg::ImportFile(Ok(None)) };
                    let read = tokio::task::spawn_blocking(move || crate::api::import::read_file(&path)).await;
                    AppMsg::ImportFile(read.unwrap_or_else(|e| Err(anyhow::anyhow!("leitura interrompida: {e}"))).map(Some))
                });
            }
            DialogAction::ImportSearch => self.start_import_search(),
            DialogAction::ImportCancel | DialogAction::ImportBack => {
                self.stop_import_search();
                if let Some(Dialog::Import(p)) = &mut self.dialog {
                    p.stage = dialogs::ImportStage::Input;
                    p.rows.clear();
                    p.error = None;
                }
            }
            DialogAction::ImportCreate { title, privacy, video_ids } => {
                if !self.logged_in {
                    if let Some(d) = &mut self.dialog {
                        d.set_error(Some("Entre na sua conta do Google para criar a playlist".into()));
                    }
                    return;
                }
                self.mutate(async move {
                    let first: Vec<String> = video_ids.iter().take(IMPORT_CHUNK).cloned().collect();
                    let id = api.create_playlist(&title, "", privacy, &first, false).await?;
                    for chunk in video_ids[first.len()..].chunks(IMPORT_CHUNK) {
                        api.add_to_playlist(&id, chunk)
                            .await
                            .map_err(|e| anyhow::anyhow!("a playlist foi criada, mas parte das músicas não entrou: {}", redact::error(&e)))?;
                    }
                    Ok(Mutation::Imported { id, count: video_ids.len() })
                });
            }
            DialogAction::Close => {
                self.stop_import_search();
                // Cancelar as Configurações desfaz as prévias (tema, equalizador, saída).
                if let Some(Dialog::Settings { draft, .. }) = &self.dialog {
                    if draft.theme != self.settings.theme
                        || draft.accent != self.settings.accent
                        || draft.follow_system_theme != self.settings.follow_system_theme
                    {
                        self.apply_theme_of(&self.settings);
                    }
                    if draft.eq != self.settings.eq {
                        self.player.engine().set_eq(self.settings.eq);
                    }
                    if draft.audio_device != self.settings.audio_device {
                        self.player.engine().set_device(&self.settings.audio_device);
                    }
                    if (draft.balance, draft.mono) != (self.settings.balance, self.settings.mono) {
                        self.player.engine().set_channels(self.settings.balance_fraction(), self.settings.mono);
                    }
                }
                self.dialog = None;
            }
            DialogAction::PreviewEq(eq) => self.player.engine().set_eq(eq),
            DialogAction::PreviewDevice(name) => self.player.engine().set_device(&name),
            DialogAction::PreviewChannels { balance, mono } => {
                self.player.engine().set_channels(balance.clamp(-100, 100) as f32 / 100.0, mono);
            }
            DialogAction::SetAutostart(on) => {
                #[cfg(windows)]
                match os::shell::set_autostart(on) {
                    Ok(()) => self.toast(if on {
                        "O YT Music vai abrir com o Windows, escondido na bandeja"
                    } else {
                        "O YT Music não abre mais com o Windows"
                    }),
                    Err(e) => {
                        if let Some(Dialog::Settings { system, .. }) = &mut self.dialog {
                            system.autostart = !on;
                        }
                        self.toast(format!("Iniciar com o Windows: {}", redact::error(&e)));
                    }
                }
                #[cfg(not(windows))]
                let _ = on;
            }
            DialogAction::CreateStartMenuShortcut => {
                #[cfg(windows)]
                match os::shell::create_start_menu_shortcut() {
                    Ok(_) => self.toast("Atalho criado no Menu Iniciar"),
                    Err(e) => self.toast(format!("Atalho no Menu Iniciar: {}", redact::error(&e))),
                }
            }
            DialogAction::CloseChoice { tray, remember } => {
                self.dialog = None;
                if remember {
                    self.settings.close_action = if tray { CloseAction::Tray } else { CloseAction::Exit };
                    self.store.save_settings(&self.settings);
                }
                if tray {
                    self.hide_to_tray();
                } else {
                    self.exiting = true;
                    self.ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
            DialogAction::AddToConfirmed { playlist_id, video_ids } => {
                if video_ids.is_empty() {
                    self.dialog = None;
                } else {
                    self.mutate(async move { api.add_to_playlist(&playlist_id, &video_ids).await.map(|_| Mutation::Added) });
                }
            }
            DialogAction::PreviewTheme(id) => match &self.dialog {
                // O rascunho já tem o tema novo (e o "Seguir tema do Windows").
                Some(Dialog::Settings { .. }) => self.preview_palette(),
                _ => theme::apply(&self.ctx, theme::resolve_accent(&id, &self.settings.accent, &theme::themes_dir())),
            },
            DialogAction::PreviewAccent => self.preview_palette(),
            DialogAction::OpenThemesFolder => open_folder(&theme::themes_dir()),
            DialogAction::DuplicateTheme => {
                let (id, accent) = match &self.dialog {
                    Some(Dialog::Settings { draft, .. }) => (draft.theme.clone(), draft.accent.clone()),
                    _ => (self.settings.theme.clone(), self.settings.accent.clone()),
                };
                let dir = theme::themes_dir();
                match theme::duplicate_theme(&id, &accent, &dir) {
                    Ok((path, new_id)) => {
                        if let Some(Dialog::Settings { draft, themes, .. }) = &mut self.dialog {
                            *themes = theme::available(&dir).into_iter().map(|e| (e.id, e.name)).collect();
                            // A cópia já tem o destaque embutido: selecionada, sem destaque por cima.
                            draft.theme = new_id;
                            draft.accent.clear();
                        }
                        self.preview_palette();
                        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                        self.toast(format!("Tema duplicado em themes\\{name} (edite o arquivo e escolha-o de novo para recarregar)"));
                        reveal_file(&path);
                    }
                    Err(e) => self.toast(format!("Não foi possível duplicar o tema: {}", redact::error(&e))),
                }
            }
            // v2.0 (pendência da v1.7.1): `DELETE` + `VACUUM` e a remoção de arquivos
            // rodavam na thread da UI (94 ms em NVMe, > 1 s em HDD com 200 MB de capas).
            // Agora em `spawn_blocking`; uma limpeza por vez (o `Store` serializa o SQLite).
            DialogAction::ClearCoverCache => {
                if !std::mem::replace(&mut self.cleaning, true) {
                    self.toast("Limpando o cache de capas…");
                    let store = self.store.clone();
                    self.spawn(async move {
                        let freed = tokio::task::spawn_blocking(move || store.covers_clear()).await.unwrap_or(0);
                        AppMsg::Cleaned(format!("Cache de capas limpo ({:.0} MB liberados)", freed as f64 / 1_048_576.0))
                    });
                }
            }
            DialogAction::RemoveUnpinnedOffline => {
                if !std::mem::replace(&mut self.cleaning, true) {
                    self.toast("Apagando as faixas avulsas…");
                    let offline = self.offline.clone();
                    self.spawn(async move {
                        let (n, freed) = tokio::task::spawn_blocking(move || offline.remove_unpinned()).await.unwrap_or((0, 0));
                        AppMsg::Cleaned(format!("{n} faixa(s) avulsa(s) apagada(s) ({:.0} MB liberados)", freed as f64 / 1_048_576.0))
                    });
                }
            }
            DialogAction::OpenLogsFolder => open_folder(&paths::cache_dir()),
            DialogAction::CopyDiagnostics => {
                let text = self.diagnostics();
                self.ctx.copy_text(text);
                self.toast("Resumo de diagnóstico copiado (sem conta, tokens, cookies, IPs nem caminhos pessoais)");
            }
            DialogAction::CheckAppUpdate => self.check_app_update(),
            DialogAction::StartAppUpdate => self.start_app_update(),
            DialogAction::CancelAppUpdate => {
                if let Some((p, _)) = &self.update_job {
                    p.cancel(); // a tarefa para no próximo bloco e apaga o que baixou
                }
            }
            DialogAction::ApplyAppUpdate => self.apply_app_update(),
            DialogAction::OpenInstallFolder => match std::env::current_exe().ok().and_then(|e| e.parent().map(|p| p.to_path_buf())) {
                Some(dir) => open_folder(&dir),
                None => self.toast("Pasta da instalação desconhecida"),
            },
            DialogAction::OpenReleasesPage => {
                let _ = self.open_external(crate::api::github::RELEASES_PAGE);
            }
            DialogAction::OpenNightbotApps => {
                let result = self.open_external(nightbot::APPS_URL);
                if result.is_ok() {
                    self.toast("Abrindo nightbot.tv/settings/connections no navegador padrão");
                }
                if let Some(Dialog::Settings { nightbot, .. }) = &mut self.dialog {
                    nightbot.error = result.err();
                }
            }
            DialogAction::NightbotPaste(field) => self.paste_nightbot_field(field),
            DialogAction::NightbotPoolClear => self.handle_action(Action::NightbotPoolClear),
            DialogAction::NightbotConnect { client_id, client_secret, redirect, scopes } => {
                if let Some(Dialog::Settings { nightbot, .. }) = &mut self.dialog {
                    nightbot.busy = true;
                    nightbot.error = None;
                }
                let api = self.nightbot_api.clone();
                if let Some(t) = self.nightbot_task.take() {
                    t.abort();
                }
                self.nightbot_task = Some(self.spawn(async move {
                    let mut secret = client_secret;
                    let r = nightbot::oauth::connect(&api, &client_id, &secret, &redirect, &scopes).await;
                    zeroize::Zeroize::zeroize(&mut secret);
                    AppMsg::Nightbot(r)
                }));
            }
            DialogAction::NightbotReauthorize { scopes } => {
                // v2.0: mesma conexão (Client ID/Secret/Redirect salvos com DPAPI), agora
                // pedindo os escopos da música atual. O usuário vê e aprova no navegador.
                if let Some(Dialog::Settings { nightbot, .. }) = &mut self.dialog {
                    nightbot.busy = true;
                    nightbot.error = None;
                }
                let api = self.nightbot_api.clone();
                if let Some(t) = self.nightbot_task.take() {
                    t.abort();
                }
                self.nightbot_task = Some(self.spawn(async move {
                    let saved = tokio::task::spawn_blocking(nightbot::token::load).await.ok().flatten();
                    let r = match saved {
                        Some(a) => {
                            let (id, redirect) = (a.client_id.clone(), a.redirect_uri.clone());
                            let mut secret = a.client_secret.clone();
                            drop(a);
                            let r = nightbot::oauth::connect(&api, &id, &secret, &redirect, &scopes).await;
                            zeroize::Zeroize::zeroize(&mut secret);
                            r
                        }
                        None => Err(anyhow::anyhow!("conexão salva do Nightbot não encontrada: desconecte e conecte de novo")),
                    };
                    AppMsg::Nightbot(r)
                }));
            }
            DialogAction::NightbotNowTest => {
                // v2.1.2: testa o que está marcado na tela, salvo ou não.
                let s = match &self.dialog {
                    Some(Dialog::Settings { draft, .. }) => draft,
                    _ => &self.settings,
                };
                self.nightbot.send(NbCmd::NowTest(Box::new(nightbot::now_command::NowDraft::of(s))));
            }
            DialogAction::NightbotNowAdopt => self.nightbot.send(NbCmd::NowAdopt),
            DialogAction::NightbotCancel => {
                // Abortar a tarefa derruba o listener loopback junto (porta liberada na hora).
                if let Some(t) = self.nightbot_task.take() {
                    t.abort();
                }
                if let Some(Dialog::Settings { nightbot, .. }) = &mut self.dialog {
                    nightbot.busy = false;
                    nightbot.error = None;
                }
                self.toast("Conexão com o Nightbot cancelada");
            }
            DialogAction::CopyNightbotRedirect(url) => {
                self.ctx.copy_text(url);
                self.toast("URL de redirecionamento copiada: cole no app do Nightbot");
            }
            DialogAction::NightbotDisconnect => {
                self.nightbot.send(NbCmd::Disconnect);
                nightbot::token::delete();
                if let Some(Dialog::Settings { nightbot, .. }) = &mut self.dialog {
                    nightbot.user = None;
                }
                self.sr_set_active(false);
                self.sr.left_for_catalog = false;
                self.toast("Nightbot desconectado (token revogado e apagado)");
            }
            DialogAction::UpdateYtdlp => {
                if let Some(Dialog::Settings { ytdlp, .. }) = &mut self.dialog {
                    ytdlp.updating = true;
                    ytdlp.result = None;
                }
                let resolver = self.resolver.clone();
                self.spawn(async move { AppMsg::YtdlpUpdated(resolver.update_ytdlp().await) });
            }
            DialogAction::SaveSettings(s) => {
                self.dialog = None;
                // Tema da prévia volta ao efetivo das preferências salvas.
                if self.commit_settings(*s) {
                    self.toast("Configurações salvas");
                }
            }
            DialogAction::Create { title, description, privacy, video_ids, collaborative } => self.mutate(async move {
                api.create_playlist(&title, &description, privacy, &video_ids, collaborative).await.map(Mutation::Created)
            }),
            DialogAction::Edit { playlist_id, title, description } => self.mutate(async move {
                api.edit_playlist(&playlist_id, Some(&title), Some(&description), None).await.map(|_| Mutation::Edited)
            }),
            DialogAction::Delete { playlist_id } => self.mutate(async move {
                api.delete_playlist(&playlist_id).await.map(|_| Mutation::Deleted(playlist_id))
            }),
            DialogAction::AddTo { playlist_id, video_ids } => self.add_to_playlist_checked(playlist_id, video_ids),
            DialogAction::NewPlaylistWith(video_ids) => {
                self.dialog = Some(Dialog::Create {
                    title: String::new(),
                    description: String::new(),
                    privacy: Privacy::Private,
                    video_ids,
                    collaborative: false,
                    busy: false,
                    error: None,
                });
            }
        }
    }

    fn handle_login(&mut self, action: LoginAction) {
        match action {
            LoginAction::Close => {
                self.login.open = false;
                self.login.error = None;
            }
            LoginAction::Cancel => {
                // Abortar a tarefa derruba o `output()` e o kill_on_drop mata a WebView.
                if let Some(t) = self.login_task.take() {
                    t.abort();
                }
                self.login.busy = None;
                self.login.error = Some("Login cancelado".into());
            }
            LoginAction::Webview => {
                self.login.busy = Some("Conclua o login na janela do Google…".into());
                self.login.error = None;
                self.login_task = Some(self.spawn(async { AppMsg::Login(auth::webview::login_via_webview().await) }));
            }
            LoginAction::FromBrowser(browser) => {
                let ytdlp = self.resolver.ytdlp_path();
                self.login.busy = Some(format!("Lendo cookies do {}…", auth::import::browser_name(&browser)));
                self.login.error = None;
                self.login_task = Some(self.spawn(async move {
                    AppMsg::Login(auth::import::from_browser(ytdlp.as_deref(), &browser).await)
                }));
            }
            LoginAction::CookiesFile => {
                self.login.busy = Some("Selecione o arquivo cookies.txt…".into());
                self.login.error = None;
                self.login_task = Some(self.spawn(async {
                    let picked = tokio::task::spawn_blocking(|| {
                        rfd::FileDialog::new()
                            .set_title("Selecionar cookies.txt (formato Netscape)")
                            .add_filter("cookies", &["txt"])
                            .pick_file()
                    })
                    .await
                    .ok()
                    .flatten();
                    AppMsg::Login(match picked {
                        Some(p) => auth::import::from_cookies_file(&p),
                        None => Err(anyhow::anyhow!("nenhum arquivo selecionado")),
                    })
                }));
            }
        }
    }

    fn handle_search_events(&mut self, events: Vec<SearchEvent>) {
        for ev in events {
            match ev {
                // Enter com um link na caixa: abre o link em vez de buscar o texto.
                SearchEvent::Submit(q) => match crate::util::validate::parse_music_link(&q) {
                    Some(link) => self.handle_action(Action::OpenLink(link)),
                    None => self.handle_action(Action::Search { query: q, params: None }),
                },
                SearchEvent::Link(link) => self.handle_action(Action::OpenLink(link)),
                SearchEvent::HistoryPrefix(p) => self.search.history = self.store.search_history(&p, 5),
                SearchEvent::RemoveHistory(q) => self.handle_action(Action::RemoveSearchHistory(q)),
                SearchEvent::OpenItem(item) => {
                    let action = widgets::item_action(&item);
                    self.handle_action(action);
                }
                SearchEvent::FetchSuggestions(q) => {
                    if let Some(t) = self.suggest_task.take() {
                        t.abort(); // descarta a consulta anterior ainda em voo
                    }
                    let api = self.api.clone();
                    self.suggest_task = Some(self.spawn(async move {
                        let result = api.suggestions(&q).await;
                        AppMsg::Suggestions { query: q, result }
                    }));
                }
            }
        }
    }

    // ---- desenho -------------------------------------------------------------

    /// v2.1.1: com o painel lateral aberto numa janela estreita, o menu recolhe para os
    /// ícones; sem isso a página ficava com 230 px em 900 de largura. Só age na
    /// passagem de um estado para o outro: o ☰ continua mandando depois.
    fn fit_sidebar(&mut self, width: f32) {
        let tight = self.panel.open && width < TIGHT_WIDTH;
        if tight == self.sidebar_tight {
            return;
        }
        self.sidebar_tight = tight;
        if tight {
            self.sidebar_auto = self.sidebar_open;
            self.sidebar_open = false;
        } else if std::mem::take(&mut self.sidebar_auto) {
            self.sidebar_open = true;
        }
    }

    fn top_bar(&mut self, root: &mut egui::Ui, out: &mut Vec<Action>) {
        egui::Panel::top("top")
            .exact_size(64.0)
            .frame(egui::Frame::new().fill(theme::bg()).inner_margin(egui::Margin::symmetric(16, 0)))
            .show(root, |ui| {
                a11y_group(ui, "top-bar");
                ui.horizontal_centered(|ui| {
                    if widgets::icon_button(ui, "☰", 18.0, true).on_hover_text("Menu").clicked() {
                        self.sidebar_open = !self.sidebar_open;
                        self.sidebar_auto = false;
                    }
                    if widgets::icon_button(ui, "←", 18.0, self.nav.can_back()).on_hover_text("Voltar (Alt+←)").clicked() {
                        out.push(Action::Back);
                    }
                    if widgets::icon_button(ui, "→", 18.0, self.nav.can_forward()).on_hover_text("Avançar (Alt+→)").clicked() {
                        out.push(Action::Forward);
                    }
                    ui.add_space(6.0);
                    let (r, resp) = ui.allocate_exact_size(vec2(118.0, 30.0), Sense::click());
                    let c = pos2(r.left() + 15.0, r.center().y);
                    ui.painter().circle_filled(c, 13.0, theme::accent());
                    ui.painter().text(c + vec2(1.0, 0.0), Align2::CENTER_CENTER, "▶", theme::font(13.0), theme::on_accent());
                    ui.painter().text(pos2(c.x + 20.0, c.y), Align2::LEFT_CENTER, "Music", theme::font_bold(20.0), theme::text());
                    if resp.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                        out.push(Action::Navigate(Route::Home));
                    }

                    // Aviso de versão nova à direita: a busca encolhe para não ficar
                    // por baixo. (v1.4: sem pílula do Nightbot — o Song Request vive
                    // na barra lateral e liga/desliga pelo contexto.)
                    let extra = if self.app_update.is_some() { 96.0 } else { 0.0 };
                    let search_w = (ui.available_width() - 260.0 - extra).clamp(200.0, 560.0);
                    ui.add_space(((ui.available_width() - search_w) / 2.0 - 120.0 - extra).max(16.0));
                    let events = self.search.show(ui, search_w, &mut self.thumbs);
                    self.handle_search_events(events);

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let gear = widgets::icon_button(ui, "⚙", 18.0, true).on_hover_text("Configurações");
                        gear.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Configurações"));
                        if gear.clicked() {
                            out.push(Action::OpenSettings);
                        }
                        if widgets::mini_button(ui).on_hover_text("Mini-player: só a janelinha, sempre à vista (Ctrl+M)").clicked() {
                            out.push(Action::ToggleMini);
                        }
                        // Versão nova no GitHub: aviso discreto (abre o atualizador assistido).
                        if let Some(r) = &self.app_update {
                            let label = format!("⬆ v{}", r.version_label());
                            let pill = widgets::pill(ui, &label, false).on_hover_text("Nova versão do ytmusic-rs disponível: baixar, conferir e instalar");
                            if pill.clicked() {
                                out.push(Action::OpenAppUpdate);
                            }
                        }
                        ui.add_space(4.0);
                        if self.logged_in {
                            let name = self.account.as_ref().map(|a| a.name.as_str()).unwrap_or("Conta Google");
                            let initial = name.chars().next().unwrap_or('?').to_uppercase().to_string();
                            let (r, resp) = ui.allocate_exact_size(vec2(34.0, 34.0), Sense::hover());
                            let photo = self.account.as_ref().and_then(|a| a.photo.clone());
                            if photo.is_some() {
                                widgets::thumb(ui, &mut self.thumbs, photo.as_deref(), r, 17);
                            } else {
                                ui.painter().circle_filled(r.center(), 17.0, theme::avatar());
                                ui.painter().text(r.center(), Align2::CENTER_CENTER, initial, theme::font_bold(16.0), theme::on_dark());
                            }
                            let handle = self.account.as_ref().and_then(|a| a.handle.clone()).unwrap_or_default();
                            resp.on_hover_text(format!("{name}\n{handle}"));
                        } else if ui.button("Fazer login").clicked() {
                            out.push(Action::OpenLogin);
                        }
                    });
                });
            });
    }

    fn update_title(&mut self, ctx: &egui::Context, title: Option<(String, String)>) {
        let t = match title {
            Some((song, artist)) => format!("{song} • {artist} — YT Music"),
            None => "YT Music".to_owned(),
        };
        if t != self.window_title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(t.clone()));
            self.window_title = t;
        }
    }

    /// v2.0: o aviso de fila substituída que ainda vale (e não foi fechado).
    fn undo_offer(&self) -> Option<crate::audio::controller::UndoOffer> {
        self.player.view().undo.clone().filter(|u| Instant::now() < u.until && u.seq != self.undo_dismissed)
    }

    /// v2.1.3: canto dos avisos. Na tela Tocando agora larga os controles ficam embaixo à
    /// esquerda (o "Desfazer" cobria o ▶): os avisos vão para a direita, sobre a fila.
    fn notice_corner(&self, ctx: &egui::Context) -> (Align2, egui::Vec2) {
        if self.np.open && self.mini.is_none() && now_playing::hosts_transport(ctx.content_rect().width()) {
            (Align2::RIGHT_BOTTOM, vec2(-24.0, -(player_bar::BAR_IMMERSIVE + 16.0)))
        } else {
            (Align2::LEFT_BOTTOM, vec2(16.0, -(player_bar::BAR_HEIGHT + 16.0)))
        }
    }

    /// v2.0: "Fila de N músicas substituída — Desfazer ✖" acima dos avisos, enquanto
    /// o controlador guarda o retrato ([`crate::audio::controller::UNDO_TTL`]).
    fn draw_undo_offer(&mut self, ctx: &egui::Context) -> Option<Action> {
        let offer = self.undo_offer()?;
        let mut out = None;
        let (corner, at) = self.notice_corner(ctx);
        egui::Area::new(egui::Id::unique("undo-offer"))
            .anchor(corner, at)
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                egui::Frame::new().fill(theme::toast()).corner_radius(6).inner_margin(egui::Margin::symmetric(14, 8)).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.set_min_height(36.0);
                        ui.label(undo_label(offer.tracks));
                        ui.add_space(8.0);
                        if widgets::pill(ui, UNDO_BUTTON, true).on_hover_text("Ctrl+Z").clicked() {
                            out = Some(Action::UndoQueue);
                        }
                        let r = widgets::icon_button(ui, "✖", 12.0, true).on_hover_text("Fechar aviso");
                        r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Fechar aviso de fila substituída"));
                        if r.clicked() {
                            self.undo_dismissed = offer.seq;
                        }
                    });
                });
            });
        ctx.request_repaint_after(offer.until.saturating_duration_since(Instant::now()) + Duration::from_millis(20));
        out
    }

    /// v2.0: estado real do pipeline para o inspetor de áudio (só com ele aberto).
    fn inspector_snapshot(&self) -> inspector::Snapshot {
        let engine = self.player.engine();
        let st = engine.status();
        let (tech, has_track) = {
            let v = self.player.view();
            (v.tech.clone(), v.current().is_some())
        };
        let (out_rate, out_device) = engine.output_info();
        // O que o motor aplica agora (inclui a prévia das Configurações abertas).
        let (balance, mono) = engine.channels();
        inspector::Snapshot {
            has_track,
            state: Some(st.state),
            tech,
            source: engine.source_info(st.track),
            out_rate,
            out_device,
            buffered: engine.buffered(),
            speed: engine.speed(),
            preserve: engine.preserve_pitch(),
            eq_on: self.settings.eq.enabled,
            balance: (balance * 100.0).round() as i8,
            mono,
            duck: engine.ducked().then_some(self.settings.duck_percent),
            fade: engine.fade_level(),
        }
    }

    fn draw_toasts(&mut self, ctx: &egui::Context) {
        const TTL: Duration = Duration::from_secs(5);
        self.toasts.retain(|(_, t)| t.elapsed() < TTL);
        if self.toasts.is_empty() {
            return;
        }
        // v2.0: com o aviso de "Desfazer" visível, os outros sobem acima dele.
        let lift = if self.undo_offer().is_some() { 52.0 } else { 0.0 };
        let (corner, at) = self.notice_corner(ctx);
        egui::Area::new(egui::Id::unique("toasts"))
            .anchor(corner, at - vec2(0.0, lift))
            .order(egui::Order::Foreground)
            .interactable(false)
            .show(ctx, |ui| {
                for (msg, _) in &self.toasts {
                    egui::Frame::new()
                        .fill(theme::toast())
                        .corner_radius(6)
                        .inner_margin(egui::Margin::symmetric(14, 10))
                        .show(ui, |ui| {
                            ui.set_max_width(440.0);
                            ui.label(msg);
                        });
                    ui.add_space(6.0);
                }
            });
        let next_expiry = self.toasts.iter().map(|(_, t)| TTL.saturating_sub(t.elapsed())).min().unwrap_or(TTL);
        ctx.request_repaint_after(next_expiry + Duration::from_millis(20));
    }

    fn on_player_action(&mut self, action: PlayerAction) {
        match action {
            // Parado = retoma a faixa atual (inclusive a fila restaurada, na posição salva).
            PlayerAction::TogglePause => self.player.send(PlayerCmd::TogglePause),
            PlayerAction::SetLike(status) => {
                let vid = self.player.view().current().map(|t| t.video_id.clone());
                if let Some(video_id) = vid {
                    self.handle_action(Action::SetLike { video_id, status });
                }
            }
            PlayerAction::Shuffle => self.player.send(PlayerCmd::ToggleShuffle),
            PlayerAction::Repeat => self.player.send(PlayerCmd::CycleRepeat),
            PlayerAction::SwitchCounterpart => self.switch_version(),
            PlayerAction::Next => self.player.send(PlayerCmd::Next),
            PlayerAction::Prev => self.player.send(PlayerCmd::Prev),
            PlayerAction::Seek(pos) => self.player.engine().seek(pos),
            PlayerAction::Volume(v) => self.set_volume(v),
            PlayerAction::TogglePanel => self.panel.open = !self.panel.open,
            PlayerAction::Song(a) => self.handle_action(a),
            PlayerAction::Sleep(t) => self.handle_action(Action::Sleep(t)),
            PlayerAction::ToggleMini => self.handle_action(Action::ToggleMini),
            PlayerAction::NowPlaying => self.handle_action(Action::NowPlaying(None)),
            PlayerAction::Speed(s) => self.handle_action(Action::SetSpeed(s)),
            PlayerAction::ToggleDuck => self.handle_action(Action::ToggleDuck),
        }
    }

    /// Atalhos dentro do app (fora de campos de texto).
    fn keyboard(&mut self, ctx: &egui::Context, actions: &mut Vec<Action>) {
        // v2.1.2: com um diálogo (ou o login) na frente, as teclas são dele. O egui só tira
        // o teclado do app quando algum controle tem o foco, e um diálogo aberto com o mouse
        // não tem nenhum: F, M, S, espaço… e Ctrl+K agiam por trás dele.
        if self.dialog.is_some() || self.login.open {
            return;
        }
        // v1.6: Ctrl+K abre a paleta de qualquer lugar (até com a busca focada).
        if !self.palette.open && self.mini.is_none() && ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::K)) {
            actions.push(Action::OpenCommandPalette);
            return;
        }
        if self.palette.open || ctx.egui_wants_keyboard_input() {
            return;
        }
        let k = ctx.input(Shortcuts::read);
        if k.now_playing && self.mini.is_none() {
            actions.push(Action::NowPlaying(None));
        }
        // v2.1.3: com os ajustes da letra (ou um menu) abertos, o Esc fecha só ele.
        if k.escape && self.np.open && !egui::Popup::is_any_open(ctx) {
            // v2.1.0: em tela cheia, o 1º Esc só sai dela.
            actions.push(if self.np.full { Action::VideoFull(Some(false)) } else { Action::NowPlaying(Some(false)) });
        }
        if k.full && self.np.open {
            actions.push(Action::VideoFull(None));
        }
        if k.open_files && self.mini.is_none() {
            actions.push(Action::OpenLocalFiles);
        }
        if k.undo {
            actions.push(Action::UndoQueue);
        }
        if k.duck {
            actions.push(Action::ToggleDuck);
        }
        if k.inspector && self.mini.is_none() {
            actions.push(Action::ToggleAudioInspector);
        }
        if let Some(step) = k.speed {
            let cur = self.player.engine().speed();
            let idx = crate::models::PLAYBACK_SPEEDS.iter().position(|s| (s - cur).abs() < 0.01).unwrap_or(2) as i32;
            let next = (idx + step as i32).clamp(0, crate::models::PLAYBACK_SPEEDS.len() as i32 - 1) as usize;
            actions.push(Action::SetSpeed(crate::models::PLAYBACK_SPEEDS[next]));
        }
        if k.toggle {
            self.on_player_action(PlayerAction::TogglePause);
        }
        if let Some(ms) = k.seek_ms {
            self.player.send(PlayerCmd::SeekBy(ms));
        }
        if k.next {
            self.player.send(PlayerCmd::Next);
        }
        if k.prev {
            self.player.send(PlayerCmd::Prev);
        }
        if k.back {
            actions.push(Action::Back);
        }
        if k.forward {
            actions.push(Action::Forward);
        }
        if k.search && self.mini.is_none() {
            self.search.focus();
        }
        if k.like {
            let liked = self.current_like() == Some(LikeStatus::Like);
            let status = if liked { LikeStatus::Indifferent } else { LikeStatus::Like };
            self.on_player_action(PlayerAction::SetLike(status));
        }
        if k.mute {
            self.player_ui.muted = !self.player_ui.muted;
            let v = self.player_ui.effective_volume();
            self.set_volume(v);
            self.toast(if self.player_ui.muted { "Som desligado" } else { "Som ligado" });
        }
        if k.mini {
            actions.push(Action::ToggleMini);
        }
        if let Some(step) = k.volume {
            self.player_ui.volume = (self.player_ui.volume + step).clamp(0.0, 1.0);
            if self.player_ui.volume > 0.0 {
                self.player_ui.muted = false;
            }
            let v = self.player_ui.effective_volume();
            self.set_volume(v);
        }
        if k.shuffle {
            self.toggle_shuffle();
        }
        if k.repeat {
            self.cycle_repeat();
        }
        if (k.queue || k.goto_current) && self.mini.is_none() {
            if self.np.open {
                self.np.tab = PanelTab::Queue;
            } else {
                self.panel.open = true;
                self.panel.tab = PanelTab::Queue;
            }
            if k.goto_current {
                self.panel.queue.scroll_to_current = true;
            }
        }
        if k.filter && self.mini.is_none() {
            self.focus_filter = true;
        }
    }

    /// v1.6: "Continuar de onde parou?" de uma faixa longa (> 20 min) que voltou a
    /// tocar do começo. Some sozinho depois de 2 min tocados ou ao trocar de faixa.
    fn resume_banner(&mut self, root: &mut egui::Ui, current: Option<&Track>, status: &crate::audio::engine::Status, out: &mut Vec<Action>) {
        let Some((id, pos)) = self.resume_offer.clone() else { return };
        if current.is_none_or(|t| t.video_id != id) {
            self.resume_offer = None;
            return;
        }
        if status.position + Duration::from_secs(5) >= pos || status.position > Duration::from_secs(120) {
            self.resume_offer = None;
            return;
        }
        match banner(root, "resume-banner", &resume_text(pos), &[RESUME_BUTTON], true) {
            Some(BannerClick::Button(0)) => out.push(Action::ResumeLong),
            Some(BannerClick::Dismiss) => out.push(Action::DismissResume),
            _ => {}
        }
    }

    /// Faixa de aviso: a sessão salva expirou (a reprodução local segue normal).
    fn expired_banner(&mut self, ui: &mut egui::Ui, out: &mut Vec<Action>) {
        if !self.api.session_expired() || self.expired_dismissed || self.login.busy.is_some() {
            return;
        }
        match banner(ui, "session-expired", SESSION_EXPIRED, &[RENEW_LOGIN], true) {
            Some(BannerClick::Button(_)) => out.push(Action::RenewLogin),
            Some(BannerClick::Dismiss) => self.expired_dismissed = true,
            None => {}
        }
    }

    /// v2.1.1: o player está esperando a rede voltar: diz o que houve e que ele retoma
    /// sozinho (o botão tenta na hora). Some quando a música volta.
    fn network_banner(&mut self, ui: &mut egui::Ui) {
        let Some(w) = self.player.view().waiting else { return };
        if let Some(BannerClick::Button(_)) = banner(ui, "network", &network_text(w.issue), &[TRY_NOW], false) {
            // O mesmo ▶ da barra do player: só retoma o que já era a faixa atual.
            self.player.send(PlayerCmd::Play);
        }
    }

    /// v1.7.1: o `library.db` não abriu (corrompido, sem permissão, disco cheio) e o
    /// app segue com um banco em memória: antes só uma linha no log — preferências
    /// voltavam ao padrão, downloads/histórico/pool "sumiam" e nada era salvo, sem
    /// aviso. O arquivo do usuário não é apagado nem sobrescrito.
    fn db_banner(&mut self, ui: &mut egui::Ui) {
        if self.db_unavailable && matches!(banner(ui, "db-memory", DB_MEMORY_BANNER, &[], true), Some(BannerClick::Dismiss)) {
            self.db_unavailable = false;
        }
    }

    /// Programas externos ausentes: yt-dlp (nada toca sem ele) e, logado,
    /// deno/node (faixas que exigem conta e qualidade Alta).
    fn deps_banner(&mut self, ui: &mut egui::Ui, out: &mut Vec<Action>) {
        if self.soak.is_some() || self.shots.is_some() {
            return;
        }
        if self.tools.ytdlp.is_none() {
            match banner(ui, "deps-ytdlp", YTDLP_BANNER, &[RESCAN, DOWNLOAD_YTDLP], false) {
                Some(BannerClick::Button(0)) => out.push(Action::RescanTools),
                Some(BannerClick::Button(_)) => out.push(Action::OpenUrl(YTDLP_RELEASES)),
                _ => {}
            }
        } else if self.logged_in && self.tools.js_runtime.is_none() && !self.js_hint_dismissed {
            match banner(ui, "deps-js", JS_RUNTIME_BANNER, &[RESCAN, DOWNLOAD_NODE], true) {
                Some(BannerClick::Button(0)) => out.push(Action::RescanTools),
                Some(BannerClick::Button(_)) => out.push(Action::OpenUrl(NODE_DOWNLOAD)),
                Some(BannerClick::Dismiss) => self.js_hint_dismissed = true,
                None => {}
            }
        }
    }

    /// Janela compacta (v1.8.1: desenhada por `mini::show`; ver o módulo).
    fn mini_ui(&mut self, root: &mut egui::Ui, current: Option<&Track>, status: &crate::audio::engine::Status, loading: bool) {
        let ctx = root.ctx().clone();
        let ctx = &ctx;
        let fill = super::mini::fill(ctx, &self.thumbs, current);
        // Parado com posição guardada (fila restaurada, espera pela rede): mostra-a, como
        // a barra da janela completa (antes o mini voltava a 0:00).
        let (waiting, resume_at) = {
            let v = self.player.view();
            (v.waiting.map(|w| w.issue), v.resume_at)
        };
        let status = &match resume_at.filter(|_| status.state == PlaybackState::Stopped) {
            Some(position) => crate::audio::engine::Status { position, ..*status },
            None => *status,
        };
        let view = super::mini::View {
            track: current,
            status,
            loading,
            like: self.current_like(),
            // `--shots`: desenha o polegar mesmo sem conta (auditoria do layout).
            can_like: self.logged_in || self.shots.is_some(),
            on_top: self.mini_on_top,
            waiting,
        };
        let mut out = None;
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(fill).inner_margin(egui::Margin::same(super::mini::MARGIN)))
            .show(root, |ui| {
                a11y_group(ui, "mini-player");
                out = super::mini::show(ui, &view, &mut self.thumbs);
            });
        match out {
            Some(super::mini::Out::Player(a)) => self.on_player_action(a),
            Some(super::mini::Out::ToggleTop) => {
                self.mini_on_top = !self.mini_on_top;
                let level = if self.mini_on_top { egui::WindowLevel::AlwaysOnTop } else { egui::WindowLevel::Normal };
                ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(level));
            }
            Some(super::mini::Out::Expand) => self.set_mini(ctx, false),
            None => {}
        }
    }

    /// Estado do Nightbot para a UI (no `--shots`, uma conta fictícia só para desenhar).
    /// `active` vem sempre da sessão da UI (`sr`), que muda no mesmo frame do clique.
    fn nb_status(&self) -> nightbot::NbStatus {
        let mut s = match &self.nb_fake {
            Some(f) => f.clone(),
            None => self.nightbot.status(),
        };
        s.active = self.sr.active && s.user.is_some();
        s
    }

    // ---- capturas (--shots) -------------------------------------------------------

    fn shots_tick(&mut self, ctx: &egui::Context) -> Option<Action> {
        let shots = self.shots.as_ref()?;
        if shots.finished {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return None;
        }
        ctx.request_repaint_after(Duration::from_millis(100));
        if let Some((secs, t0)) = self.shots_park {
            let st = self.player.engine().status();
            if t0.elapsed() > Duration::from_secs(60) {
                tracing::warn!("shots: a faixa não tocou a tempo");
                self.shots_park = None;
            } else if st.state == PlaybackState::Playing && st.position + Duration::from_millis(500) < Duration::from_secs(secs) {
                self.player.engine().seek(Duration::from_secs(secs));
                return None;
            } else if st.state == PlaybackState::Playing {
                self.player.send(PlayerCmd::Pause);
                self.shots_park = None;
            } else {
                return None;
            }
        }
        let st = self.nav.current();
        let page_ready = st.settled();
        let wants_lyrics = if self.np.open { self.np.tab == PanelTab::Lyrics } else { self.panel.open && self.panel.tab == PanelTab::Lyrics };
        let lyrics_ready = !wants_lyrics || self.panel.lyrics.ready().is_some();
        // v2.1.0: versões da letra e o quadro do vídeo também precisam ter chegado.
        let alts = &self.panel.alts;
        let versions = !(matches!(alts.roman, Load::Loading) || matches!(alts.trans, Load::Loading));
        let lyrics_ready = lyrics_ready && versions && !matches!(self.video.phase(), crate::video::Phase::Loading) && !self.clip_hunt.busy();
        let stable = page_ready && lyrics_ready && self.thumbs.stats().pending == 0 && !self.player.view().loading;
        let taken = self.shots.as_ref().map_or(0, |s| s.taken.len());
        let step = self.shots.as_mut()?.tick(stable);
        // v1.8.1: medidas do lado do egui e do Win32 a cada captura (`viewport.txt`).
        if let Some(s) = self.shots.as_ref().filter(|s| s.taken.len() > taken) {
            let vp = ctx.input(|i| i.viewport().clone());
            let size = ctx.content_rect().size();
            let ppp = ctx.pixels_per_point();
            let line = format!(
                "{:<40} egui {:.0}x{:.0} pt × {ppp} = {:.0}x{:.0} px | maximized={:?} mini={} | {}\n",
                s.taken.last().map(String::as_str).unwrap_or_default(),
                size.x,
                size.y,
                size.x * ppp,
                size.y * ppp,
                vp.maximized,
                self.mini.is_some(),
                window::frame_report().unwrap_or_default(),
            );
            use std::io::Write as _;
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(s.dir.join("viewport.txt")) {
                let _ = f.write_all(line.as_bytes());
            }
        }
        let step = step?;
        match step {
            ShotStep::Size(w, h) => {
                ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(egui::pos2(0.0, 0.0)));
                ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(w, h)));
                None
            }
            ShotStep::Theme(i) => {
                let presets = theme::presets();
                theme::apply(ctx, presets[i.min(presets.len() - 1)].2);
                None
            }
            ShotStep::Home => Some(Action::Navigate(Route::Home)),
            ShotStep::Explore => Some(Action::Navigate(Route::Explore)),
            ShotStep::Search(q) => Some(Action::Search { query: q.into(), params: None }),
            ShotStep::PlayFirstAndPark(secs) => {
                // v2.1.4: uma música; a lista às vezes abre com o vídeo de um fã.
                let item = self.nav.current().search().and_then(|s| {
                    let mut list = s.items.iter().filter(|i| i.video_id.is_some());
                    list.clone().find(|i| i.kind == ItemKind::Song).or_else(|| list.next()).cloned()
                });
                let item = item?;
                self.shots_park = Some((secs, Instant::now()));
                Some(Action::PlayItem(Box::new(item)))
            }
            ShotStep::ClipAndPark(secs) => {
                let (id, title, artist) = super::shots::SHOTS_CLIP;
                let thumbnail = Some(format!("https://i.ytimg.com/vi/{id}/hqdefault.jpg"));
                let clip = Track { video_id: id.into(), title: title.into(), artist: artist.into(), thumbnail, is_video: true, ..Default::default() };
                if self.player.view().current().is_none_or(|t| t.video_id != clip.video_id) {
                    self.shots_park = Some((secs, Instant::now()));
                    self.player.send(PlayerCmd::PlayTracks { tracks: vec![clip], start: 0, shuffle: false, playlist_id: None });
                }
                None
            }
            ShotStep::SeedLikes => {
                let ids: Vec<String> = match self.nav.current().search() {
                    Some(s) => s
                        .items
                        .iter()
                        .filter(|i| matches!(i.kind, ItemKind::Song | ItemKind::Video))
                        .filter_map(|i| i.video_id.clone())
                        .take(2)
                        .collect(),
                    None => Vec::new(),
                };
                for id in ids {
                    self.likes.set(&id, LikeStatus::Like);
                }
                None
            }
            ShotStep::Requests => {
                let upcoming: Vec<Track> = {
                    let v = self.player.view();
                    let start = v.queue.index.map_or(0, |i| i + 1);
                    v.queue.items.iter().skip(start).filter(|t| t.request.is_none()).take(3).cloned().collect()
                };
                let users = [("fulano_dos_games", RequestSource::Queue), ("ciclano", RequestSource::Queue), ("beltrano", RequestSource::Pool)];
                let reqs = upcoming
                    .into_iter()
                    .zip(users)
                    .enumerate()
                    .map(|(i, (mut t, (user, source)))| {
                        let id = if source == RequestSource::Pool { format!("pool.{}.{i}", t.video_id) } else { format!("shot{i}") };
                        t.request = Some(crate::models::SongRequest { id, user: Some(user.into()), source });
                        t
                    })
                    .collect();
                self.player.send(PlayerCmd::Requests(reqs));
                // Faixa atual como pedido do chat (cartão "Tocando agora") e pool fictício.
                let pool: Vec<Track> = {
                    let mut v = self.player.view();
                    if let Some(cur) = v.queue.index.and_then(|i| v.queue.items.get_mut(i)) {
                        if cur.request.is_none() {
                            cur.request = Some(crate::models::SongRequest {
                                id: "shot-atual".into(),
                                user: Some("espectador_123".into()),
                                source: RequestSource::Current,
                            });
                        }
                    }
                    v.queue.items.iter().take(8).cloned().collect()
                };
                for (k, t) in pool.iter().enumerate() {
                    self.store.pool_add(t, Some(["fulano_dos_games", "ciclano", "beltrano", "ジョン"][k % 4]));
                }
                let n = self.store.pool_count();
                if let Some(f) = &mut self.nb_fake {
                    f.pool = n;
                }
                None
            }
            ShotStep::ClearRequests => {
                self.player.send(PlayerCmd::Requests(Vec::new()));
                None
            }
            ShotStep::NightbotConnected(on) => {
                if let Some(f) = &mut self.nb_fake {
                    f.user = on.then(|| "MeuCanal".into());
                }
                None
            }
            ShotStep::SongRequest => Some(Action::Navigate(Route::SongRequest)),
            ShotStep::SongRequestInactive => {
                self.player.send(PlayerCmd::Requests(Vec::new()));
                {
                    let mut v = self.player.view();
                    if let Some(cur) = v.queue.index.and_then(|i| v.queue.items.get_mut(i)) {
                        cur.request = None; // a faixa estacionada volta a ser do catálogo
                    }
                }
                self.sr_set_active(false);
                self.sr.left_for_catalog = true;
                None
            }
            ShotStep::SongRequestActive => {
                self.sr_set_active(true);
                None
            }
            ShotStep::AppUpdateModal => {
                self.app_update = Some(shots_release());
                self.update_state = dialogs::UpdateFlow::Downloading { done: 33_029_120, total: 74_935_222 };
                Some(Action::OpenAppUpdate)
            }
            ShotStep::SongRequestTab(t) => {
                self.song_request.tab = t;
                None
            }
            ShotStep::Panel(tab) => {
                self.panel.open = tab.is_some();
                if let Some(t) = tab {
                    self.panel.tab = match t {
                        SoakTab::Queue => PanelTab::Queue,
                        SoakTab::Lyrics => PanelTab::Lyrics,
                        SoakTab::Related => PanelTab::Related,
                    };
                    self.np.tab = self.panel.tab;
                }
                None
            }
            ShotStep::DemoLyrics(words) => {
                // Parado no 4º verso, com ~60% dele cantado.
                let pos = self.player.engine().status().position.as_millis() as u64;
                let at = |i: usize| (pos + i as u64 * 5_000).saturating_sub(3 * 5_000 + 3_000);
                let world = &super::shots::SHOTS_WORLD;
                let lines = world.iter().enumerate().map(|(i, l)| crate::models::LyricLine { start_ms: Some(at(i)), text: l[0].into() }).collect();
                let mut lyrics = Lyrics::new(lines, "Versos de demonstração");
                if words {
                    // Um tempo por palavra (ou a cada 2 caracteres, sem espaços).
                    lyrics.words = world
                        .iter()
                        .enumerate()
                        .map(|(i, l)| {
                            let starts: Vec<usize> = if l[0].contains(' ') {
                                std::iter::once(0).chain(l[0].match_indices(' ').map(|(p, _)| p + 1)).collect()
                            } else {
                                l[0].char_indices().step_by(2).map(|(p, _)| p).collect()
                            };
                            let n = starts.len() as u64;
                            starts.iter().enumerate().map(|(k, p)| crate::models::LyricWord { start_ms: at(i) + k as u64 * 4_600 / n, at: *p as u32 }).collect()
                        })
                        .collect();
                }
                let column = |k: usize| Load::Ready(world.iter().map(|l| l[k].to_owned()).collect());
                self.panel.lyrics = Load::Ready(Some(lyrics));
                self.panel.alts = lyrics_view::Alts { roman: column(1), trans: column(2), lang: self.settings.lyrics_lang.clone() };
                None
            }
            ShotStep::Settings(to_nightbot) => {
                ctx.data_mut(|d| d.insert_temp(egui::Id::unique(SHOTS_SETTINGS_SCROLL), to_nightbot));
                Some(Action::OpenSettings)
            }
            ShotStep::SettingsAudio => {
                ctx.data_mut(|d| d.insert_temp(egui::Id::unique(SHOTS_SETTINGS_AUDIO), true));
                Some(Action::OpenSettings)
            }
            ShotStep::SeedEq => {
                if let Some(Dialog::Settings { draft, system, .. }) = &mut self.dialog {
                    let p = crate::audio::eq::EqPreset::BassBoost;
                    draft.eq.enabled = true;
                    draft.eq_preset = p;
                    if let Some((pre, bands)) = p.values() {
                        draft.eq.preamp = pre;
                        draft.eq.bands = bands;
                    }
                    draft.crossfade_secs = 3;
                    if system.devices.is_empty() {
                        system.devices = vec!["Alto-falantes (dispositivo fictício)".into()];
                    }
                }
                None
            }
            ShotStep::AskClose => {
                self.dialog = Some(Dialog::Close { remember: true });
                None
            }
            ShotStep::Album(id) => Some(Action::Navigate(Route::Browse(BrowseTarget::new(id)))),
            ShotStep::Filter(q) => {
                ctx.data_mut(|d| d.insert_temp(egui::Id::unique(SHOTS_FILTER), q.to_owned()));
                None
            }
            ShotStep::Stats => Some(Action::Navigate(Route::Library(LibraryTab::Stats))),
            ShotStep::DownloadsBatch => {
                self.offline.demo_batch("Álbum de demonstração", 80, 13, "Bohemian Rhapsody");
                Some(Action::Navigate(Route::Library(LibraryTab::Downloads)))
            }
            ShotStep::CancelBatch => {
                self.offline.cancel_batch();
                None
            }
            ShotStep::SettingsSystem => {
                ctx.data_mut(|d| d.insert_temp(egui::Id::unique(SHOTS_SETTINGS_SYSTEM), true));
                self.app_update = Some(shots_release());
                Some(Action::OpenSettings)
            }
            ShotStep::SettingsTab(t) => {
                if let Some(Dialog::Settings { tab, .. }) = &mut self.dialog {
                    *tab = t;
                }
                None
            }
            ShotStep::QueueHistory => {
                self.panel.open = true;
                self.panel.tab = PanelTab::Queue;
                self.panel.queue.show_previous = true;
                self.panel.queue.scroll_to_current = true;
                // A 4ª faixa do catálogo (pedidos/pool fictícios não aparecem na A seguir
                // nem contam como "anteriores"): sobram 3 anteriores visíveis.
                let (ids, target) = {
                    let v = self.player.view();
                    let catalog: Vec<usize> = (0..v.queue.items.len()).filter(|&i| v.queue.items[i].request.is_none()).collect();
                    let ids: Vec<String> = catalog.iter().skip(1).step_by(2).take(2).map(|&i| v.queue.items[i].video_id.clone()).collect();
                    (ids, catalog.get(3).copied())
                };
                for id in ids {
                    self.likes.set(&id, LikeStatus::Like);
                }
                if let Some(i) = target {
                    self.player.send(PlayerCmd::PlayIndex(i));
                }
                None
            }
            ShotStep::NightbotForm => {
                if let Some(Dialog::Settings { draft, nightbot, .. }) = &mut self.dialog {
                    nightbot.user = None;
                    draft.nightbot_client_id = "f3a9c2e1b7d84c06a5e2d91b4c7e8f10".into();
                    nightbot.secret = "segredo-ficticio-das-capturas".into();
                    draft.nightbot_redirect = crate::models::NIGHTBOT_REDIRECT.into();
                }
                None
            }
            ShotStep::SeedAccent => {
                if let Some(Dialog::Settings { draft, .. }) = &mut self.dialog {
                    draft.accent = "#8b5cf6".into();
                }
                self.preview_palette();
                None
            }
            ShotStep::CloseDialog => {
                ctx.data_mut(|d| {
                    d.remove::<bool>(egui::Id::unique(SHOTS_SETTINGS_SCROLL));
                    d.remove::<bool>(egui::Id::unique(SHOTS_SETTINGS_AUDIO));
                    d.remove::<bool>(egui::Id::unique(SHOTS_SETTINGS_SYSTEM));
                    d.remove::<String>(egui::Id::unique(dialogs::SHOTS_SETTINGS_ANCHOR));
                });
                // Prévia do destaque (só no tema padrão do roteiro) volta ao preset.
                if matches!(&self.dialog, Some(Dialog::Settings { draft, .. }) if !draft.accent.is_empty()) {
                    theme::apply(ctx, theme::presets()[0].2);
                }
                self.app_update = None;
                self.update_state = dialogs::UpdateFlow::Idle;
                self.dialog = None;
                None
            }
            ShotStep::Duck(on) => (on != self.player.engine().ducked()).then_some(Action::ToggleDuck),
            ShotStep::Inspector(on) => (on != self.inspector_open).then_some(Action::ToggleAudioInspector),
            ShotStep::SettingsAnchor(title) => {
                ctx.data_mut(|d| d.insert_temp(egui::Id::unique(dialogs::SHOTS_SETTINGS_ANCHOR), title.to_owned()));
                None
            }
            ShotStep::NightbotNowDemo => {
                use crate::nightbot::now_command::{NowState, NowStatus};
                if let Some(Dialog::Settings { draft, nightbot, .. }) = &mut self.dialog {
                    nightbot.user = Some("CanalDeDemonstracao".into());
                    draft.nightbot_now_command = true;
                    draft.nightbot_announce = true;
                }
                // 2.0.0: guardado à parte — o painel recebe o estado real da tarefa do
                // Nightbot a cada quadro e apagava o de demonstração antes da captura.
                let demo = NowStatus {
                    command: NowState::Synced { text: "Tocando agora: Queen — Bohemian Rhapsody (pedido por @fã) https://youtu.be/fJ9rUzIMcZQ".into(), at: Instant::now() },
                    announce: NowState::NeedsScope(crate::nightbot::api::CHANNEL_SEND_SCOPE),
                    ..Default::default()
                };
                ctx.data_mut(|d| d.insert_temp(egui::Id::unique(SHOTS_NOW_DEMO), demo));
                None
            }
            ShotStep::DemoAccount(on) => {
                self.logged_in = on;
                self.playlists = if on { super::shots::SHOTS_PLAYLISTS.iter().enumerate().map(|(i, t)| (format!("PLdemo{i}"), (*t).to_owned())).collect() } else { Vec::new() };
                None
            }
            ShotStep::LyricsAdjust(on) => {
                lyrics_view::open_adjust(ctx, on);
                None
            }
            ShotStep::Clip(state) => {
                let id = self.player.view().current().map(|t| t.video_id.clone()).unwrap_or_default();
                self.show_video = true;
                self.clip_hunt.pretend(&id, state);
                None
            }
            ShotStep::AlbumTimes => {
                if let Load::Ready(Some(l)) = &mut self.panel.lyrics {
                    l.shifted = true;
                }
                None
            }
            ShotStep::ClearToasts => {
                self.toasts.clear();
                None
            }
            ShotStep::Zoom(z) => {
                ctx.set_zoom_factor(z);
                None
            }
            ShotStep::Mini(on) => (on != self.mini.is_some()).then_some(Action::ToggleMini),
            ShotStep::NowPlaying(on) => Some(Action::NowPlaying(Some(on))),
            ShotStep::Maximize(on) => {
                ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(on));
                None
            }
            ShotStep::Minimize | ShotStep::Tray => {
                if step == ShotStep::Tray {
                    self.hide_to_tray();
                } else {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
                }
                // Oculta ou minimizada, o egui não roda: quem reabre é o Win32 (como a
                // bandeja/SMTC), numa thread, sem tirar o foco de outro programa.
                let ctx = ctx.clone();
                let _ = std::thread::Builder::new().name("ytm-shots-reabrir".into()).spawn(move || {
                    std::thread::sleep(Duration::from_millis(1500));
                    window::show_window(&ctx, false);
                });
                None
            }
            ShotStep::Palette(text) => {
                match text {
                    Some(q) => {
                        if !self.palette.open {
                            self.handle_action(Action::OpenCommandPalette);
                        }
                        self.palette.query = q.to_owned();
                        self.palette.selected = 0;
                    }
                    None => self.palette.close(),
                }
                None
            }
            ShotStep::Lyrics { romaji, translate, style } => {
                self.settings.lyrics_romaji = romaji;
                self.settings.lyrics_translate = translate;
                self.settings.lyrics_style = style;
                None
            }
            ShotStep::Video(on) => {
                self.settings.video_enabled = on.is_some();
                Some(Action::ShowVideo(on == Some(true)))
            }
            ShotStep::FullLayout(on) => {
                // Só o desenho: a janela não cobre a tela de quem está usando o PC.
                self.np.full = on;
                None
            }
            ShotStep::PublicDomainLyrics => {
                let pos = self.player.engine().status().position.as_millis() as u64;
                let at = |i: usize| (pos + i as u64 * 6_000).saturating_sub(13_000);
                let line = |(i, l): (usize, &[&str; 3])| crate::models::LyricLine { start_ms: Some(at(i)), text: l[0].into() };
                let lines = super::shots::SHOTS_LYRICS.iter().enumerate().map(line).collect();
                let column = |k: usize| Load::Ready(super::shots::SHOTS_LYRICS.iter().map(|l| l[k].to_owned()).collect());
                self.panel.lyrics = Load::Ready(Some(Lyrics::new(lines, "Letra em domínio público (Takano Tatsuyuki, 1914)")));
                self.panel.alts = lyrics_view::Alts { roman: column(1), trans: column(2), lang: self.settings.lyrics_lang.clone() };
                None
            }
            ShotStep::MoreSongs => {
                let more = self.nav.current().page().and_then(|p| p.sections.iter().find_map(|s| s.more.clone()))?;
                Some(Action::Browse(more))
            }
            ShotStep::Trouble(t) => {
                self.shots_trouble(t);
                None
            }
            ShotStep::Capture(_) => None,
        }
    }

    /// v2.1.1 (`--shots`): estados de erro fictícios, só para desenhar.
    fn shots_trouble(&mut self, t: Option<super::shots::Trouble>) {
        use super::shots::Trouble;
        const DNS: &str = "falha de rede em music.youtube.com/browse: dns error";
        let Some(t) = t else {
            self.player.view().waiting = None;
            let st = self.nav.current_mut();
            st.more_error = None;
            if st.error.take().is_some() {
                st.retry_at = None;
                let id = st.id;
                self.load_state(id);
            }
            return;
        };
        match t {
            Trouble::Network => {
                self.player.view().waiting =
                    Some(crate::audio::controller::Waiting { issue: crate::util::net::NetIssue::Offline, since: Instant::now() });
            }
            Trouble::Skipped => {
                use crate::audio::failure::{summary, Failure, Gone};
                let run = [Failure::Gone(Gone::Removed), Failure::Gone(Gone::Blocked), Failure::Gone(Gone::Removed)];
                self.toast(format!("Reprodução: {}. Segui para a próxima que toca.", summary(&run)));
            }
            Trouble::Page => {
                let st = self.nav.current_mut();
                st.suspend();
                (st.content, st.loading, st.error) = (None, false, Some(DNS.into()));
            }
            Trouble::More => {
                let st = self.nav.current_mut();
                st.suspend();
                st.loading_more = false;
                if let Some(p) = st.page_mut() {
                    p.tracks_continuation.get_or_insert(crate::models::Continuation::Legacy("teste".into()));
                }
                (st.more_error, st.scroll_to) = (Some(DNS.into()), Some(1.0e6));
            }
        }
    }

    // ---- soak ------------------------------------------------------------------

    /// Acompanha o passo `Video(true)`: texturas criadas, memória depois do aquecimento e
    /// no fim, CPU, e um seek no meio.
    fn soak_watch_video(&mut self, ctx: &egui::Context) {
        let Some(w) = &mut self.soak_video else { return };
        let now: Vec<egui::TextureId> = ctx.tex_manager().read().allocated().filter(|(_, m)| m.name == "video").map(|(id, _)| *id).collect();
        w.seen.at_once = w.seen.at_once.max(now.len() as u32);
        if now.first().is_some_and(|t| w.last != Some(*t)) {
            w.last = now.first().copied();
            w.seen.textures += 1;
        }
        let Some(first) = w.first else {
            if !now.is_empty() {
                w.first = Some(Instant::now());
            } else if matches!(self.video.phase(), crate::video::Phase::Unavailable(_)) {
                self.soak_video = None;
            }
            return;
        };
        let cpu = crate::util::sysinfo::process_cpu_time;
        match w.warm {
            None if first.elapsed() >= soak::VIDEO_WARMUP => {
                w.seen.private[0] = crate::util::sysinfo::process_memory().private;
                w.seen.rust_heap[0] = crate::util::sysinfo::rust_heap_bytes();
                w.warm = Some((Instant::now(), cpu(), window::frames()));
            }
            Some(_) if !w.seeked && first.elapsed() >= soak::VIDEO_WATCH / 2 => {
                w.seeked = true;
                self.player.send(PlayerCmd::SeekTo(Duration::from_secs(120)));
            }
            Some((t, cpu0, frames0)) if first.elapsed() >= soak::VIDEO_WATCH => {
                let secs = t.elapsed().as_secs_f32();
                w.seen.private[1] = crate::util::sysinfo::process_memory().private;
                w.seen.rust_heap[1] = crate::util::sysinfo::rust_heap_bytes();
                w.seen.cpu_pct = cpu().saturating_sub(cpu0).as_secs_f32() / secs * 100.0;
                w.seen.window_fps = (window::frames() - frames0) as f32 / secs;
                w.seen.stats = self.video.stats();
                self.soak_seen.video = Some(w.seen);
                self.soak_video = None;
            }
            _ => {}
        }
    }

    fn soak_tick(&mut self, ctx: &egui::Context) -> Option<Action> {
        let soak = self.soak.as_mut()?;
        if soak.finished {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return None;
        }
        ctx.request_repaint_after(Duration::from_millis(100));
        self.soak_watch_video(ctx);
        let soak = self.soak.as_mut()?;
        let st = self.nav.current();
        let ready = st.settled() && self.soak_video.is_none();
        let stats = self.thumbs.stats();
        let loaded = self.nav.loaded_count();
        let covers = self.store.covers_bytes();
        let atlas = ctx.fonts(|f| f.font_image_size());
        // Evidências da fase 3 (acumuladas no ciclo, zeradas a cada amostra).
        {
            let seen = &mut self.soak_seen;
            let v = self.player.view();
            seen.played |= self.player.engine().status().state == PlaybackState::Playing;
            seen.queue_len = seen.queue_len.max(v.queue.len());
            seen.chips = seen.chips.max(v.chips.len());
            seen.chip_applied |= v.chips.iter().skip(1).any(|c| c.selected);
            if let Some(l) = self.panel.lyrics.ready() {
                seen.lyrics |= l.is_some();
                seen.lyrics_synced |= l.as_ref().is_some_and(|l| l.synced);
            }
            if let Some(r) = self.panel.related.ready() {
                seen.related_sections = seen.related_sections.max(r.sections.len());
            }
            seen.downloads |= matches!(st.route, Route::Library(LibraryTab::Downloads)) && st.content.is_some();
            seen.stats_history = seen.stats_history.max(st.stats().map_or(0, |s| s.history.tracks.len()));
            seen.settings |= matches!(self.dialog, Some(Dialog::Settings { .. }));
            seen.mini |= self.mini.is_some();
            seen.nb_requests = seen.nb_requests.max(v.queue.items.iter().filter(|t| t.request.is_some()).count());
            seen.now_playing |= self.np.open;
            seen.palette |= self.palette.open;
            seen.visualizer |= self.analyzer.as_ref().is_some_and(|a| a.active());
            seen.video_threads = self.video.started();
            if st.route == Route::SongRequest {
                seen.pool_seen = seen.pool_seen.max(self.song_request.pool.len());
            }
            if let Some(t) = self.soak_tray.lock().ok().and_then(|mut s| s.take()) {
                seen.tray = Some(t);
            }
        }
        let seen = self.soak_seen;
        let mut sampled = false;
        let step = soak.tick(ready, || {
            sampled = true;
            soak::sample_now(stats, loaded, covers, atlas, seen)
        });
        if sampled {
            self.soak_seen = soak::Seen::default();
        }
        let step = step?;
        let first = |kind: ItemKind| -> Option<Action> {
            let p = self.nav.current().page()?;
            let item = p.sections.iter().flat_map(|s| &s.items).find(|i| i.kind == kind)?;
            Some(Action::Open(Box::new(item.clone())))
        };
        let chip = |label: &str| -> Option<Action> {
            let s = self.nav.current().search()?;
            let c = s.chips.iter().find(|c| c.label == label)?;
            Some(Action::SearchChip(c.params.clone()))
        };
        match step {
            Step::Home => Some(Action::Navigate(Route::Home)),
            Step::Explore => Some(Action::Navigate(Route::Explore)),
            Step::Charts => Some(Action::Browse(BrowseTarget::new("FEmusic_charts"))),
            Step::Moods => Some(Action::Browse(BrowseTarget::new("FEmusic_moods_and_genres"))),
            Step::FirstCategory => first(ItemKind::Category),
            Step::Search | Step::SearchAll => Some(Action::Search { query: "queen".into(), params: None }),
            Step::FilterSongs => chip("Músicas"),
            Step::FilterAlbums => chip("Álbuns"),
            Step::TopResult => {
                let top = self.nav.current().search()?.top.as_ref()?.item.clone();
                Some(Action::Open(Box::new(top)))
            }
            Step::FirstAlbum => first(ItemKind::Album),
            Step::FirstPlaylist => first(ItemKind::Playlist),
            Step::Back => Some(Action::Back),
            Step::PlaySong => {
                let s = self.nav.current().search()?;
                let item = s.items.iter().find(|i| i.video_id.is_some())?.clone();
                Some(Action::PlayItem(Box::new(item)))
            }
            Step::Panel(tab) => {
                self.panel.open = true;
                self.panel.tab = match tab {
                    SoakTab::Queue => PanelTab::Queue,
                    SoakTab::Lyrics => PanelTab::Lyrics,
                    SoakTab::Related => PanelTab::Related,
                };
                None
            }
            Step::QueueChip => (self.player.view().chips.len() > 1).then_some(Action::QueueChip(1)),
            Step::Downloads => Some(Action::Navigate(Route::Library(LibraryTab::Downloads))),
            Step::Stats => Some(Action::Navigate(Route::Library(LibraryTab::Stats))),
            Step::OpenSettings => Some(Action::OpenSettings),
            Step::CloseDialog => {
                self.dialog = None;
                None
            }
            Step::Stop => {
                self.player.engine().stop();
                None
            }
            Step::Scroll(y) => {
                self.nav.current_mut().scroll_to = Some(y);
                None
            }
            Step::Mini(on) => (on != self.mini.is_some()).then_some(Action::ToggleMini),
            Step::NowPlaying(on) => Some(Action::NowPlaying(Some(on))),
            Step::Visualizer(on) => {
                // Só nesta execução (o soak nunca grava preferências).
                self.settings.visualizer = on;
                None
            }
            Step::Speed(s) => {
                self.player.engine().set_speed(s);
                None
            }
            Step::Lyrics(style, romaji) => {
                self.settings.lyrics_style = style;
                self.settings.lyrics_romaji = romaji;
                None
            }
            Step::Video(on) => {
                self.settings.video_enabled = on;
                self.resolver.set_want_video(on);
                self.settings.video_quality = crate::models::VideoQuality::P720;
                self.show_video = on;
                if on {
                    let clip = |id: &&str| Track { video_id: (*id).into(), title: format!("Clipe {id}"), is_video: true, ..Default::default() };
                    let tracks: Vec<Track> = soak::VIDEO_IDS.iter().map(clip).collect();
                    let start = self.video.started() as usize % tracks.len();
                    self.player.send(PlayerCmd::PlayTracks { tracks, start, shuffle: false, playlist_id: None });
                    self.soak_video = Some(SoakVideo { first: None, warm: None, seeked: false, last: None, seen: Default::default() });
                }
                None
            }
            Step::Palette(open) => {
                if open {
                    self.handle_action(Action::OpenCommandPalette);
                    self.palette.query = "tema".into();
                } else {
                    self.palette.close();
                }
                None
            }
            Step::NightbotRequests => {
                // Pedidos sintéticos com faixas reais da fila (o --soak não conecta o Nightbot).
                let reqs: Vec<Track> = {
                    let v = self.player.view();
                    let start = v.queue.index.map_or(0, |i| i + 1);
                    v.queue.items.iter().skip(start).filter(|t| t.request.is_none()).take(4).cloned().collect()
                };
                let reqs = reqs
                    .into_iter()
                    .enumerate()
                    .map(|(i, mut t)| {
                        t.request = Some(crate::models::SongRequest {
                            id: format!("soak{i}"),
                            user: Some("soak".into()),
                            source: crate::models::RequestSource::Queue,
                        });
                        t
                    })
                    .collect();
                self.player.send(PlayerCmd::Requests(reqs));
                self.panel.tab = PanelTab::Queue;
                None
            }
            Step::RapidSkip => {
                for _ in 0..6 {
                    self.player.send(PlayerCmd::Next);
                }
                self.soak_seen.nb_skips += 6;
                None
            }
            Step::NightbotPool => {
                let tracks: Vec<Track> = self.player.view().queue.items.iter().take(3).cloned().collect();
                for t in &tracks {
                    self.store.pool_add(t, Some("soak"));
                }
                Some(Action::OpenNightbotPool)
            }
            Step::NightbotClear => {
                self.player.send(PlayerCmd::Requests(Vec::new()));
                self.nightbot.send(NbCmd::PoolClear);
                self.store.pool_clear();
                self.soak_seen.pool_cleared = self.store.pool_count() == 0;
                None
            }
            Step::Theme(i) => {
                let presets = theme::presets();
                theme::apply(ctx, presets[i.min(presets.len() - 1)].2);
                self.soak_seen.themes += 1;
                None
            }
            Step::ThemeBurst => {
                let presets = theme::presets();
                for k in 0..12 {
                    theme::apply(ctx, presets[k % presets.len()].2);
                }
                theme::apply(ctx, theme::resolve(&self.settings.theme, &theme::themes_dir()));
                self.soak_seen.themes += 13;
                // v1.2: o callback de áudio relê o equalizador a cada troca (todos os presets).
                for p in crate::audio::eq::EqPreset::ALL {
                    if let Some((preamp, bands)) = p.values() {
                        self.player.engine().set_eq(crate::audio::eq::EqSettings { enabled: true, preamp, bands });
                    }
                }
                self.player.engine().set_eq(self.settings.eq);
                None
            }
            Step::Tray => {
                // Oculta com a música tocando; uma thread mede e reabre a janela
                // (o egui não roda enquanto oculta — é justamente o que se mede).
                let frames0 = window::frames();
                let cpu0 = crate::util::sysinfo::process_cpu_time();
                let pos0 = self.player.engine().status().position;
                let rect0 = window::raw_rect();
                self.hide_to_tray();
                let visible_hidden = window::debug_state().0;
                let (player, ctx, slot) = (self.player.clone(), self.ctx.clone(), self.soak_tray.clone());
                let _ = std::thread::Builder::new().name("ytm-soak-tray".into()).spawn(move || {
                    let t0 = Instant::now();
                    std::thread::sleep(soak::TRAY_HIDDEN);
                    let secs = t0.elapsed().as_secs_f32();
                    let cpu = crate::util::sysinfo::process_cpu_time().saturating_sub(cpu0).as_secs_f32();
                    let mem = crate::util::sysinfo::process_memory();
                    let stats = soak::TrayStats {
                        hidden_secs: secs,
                        frames: window::frames() - frames0,
                        cpu_pct: cpu / secs * 100.0,
                        played_secs: player.engine().status().position.saturating_sub(pos0).as_secs_f32(),
                        ws_hidden: mem.working_set,
                        private_hidden: mem.private,
                        visible_hidden,
                        rect_kept: false,
                    };
                    window::show_window(&ctx, false);
                    std::thread::sleep(Duration::from_millis(300));
                    let stats = soak::TrayStats { rect_kept: rect0.is_some() && window::raw_rect() == rect0, ..stats };
                    tracing::info!("soak/bandeja: {stats:?}");
                    if let Ok(mut s) = slot.lock() {
                        *s = Some(stats);
                    }
                });
                None
            }
        }
    }
}

/// Mostra um arquivo selecionado no Explorer (`/select,"<caminho>"`, sem shell).
fn reveal_file(path: &std::path::Path) {
    let p = path.display().to_string();
    if !path.is_absolute() || p.contains('"') || p.chars().any(char::is_control) {
        return;
    }
    let windir = std::env::var_os("WINDIR").map(std::path::PathBuf::from).unwrap_or_else(|| "C:\\Windows".into());
    let mut cmd = std::process::Command::new(windir.join("explorer.exe"));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.raw_arg(format!("/select,\"{p}\""));
    }
    #[cfg(not(windows))]
    cmd.arg(&p);
    start_explorer(cmd, path);
}

/// Nos testes o pedido só é anotado: cada `cargo test` abria uma janela real do Explorer
/// ("Duplicar tema"), e a suíte repetida dezenas de vezes derrubou o `explorer.exe`.
fn start_explorer(mut cmd: std::process::Command, path: &std::path::Path) {
    #[cfg(test)]
    {
        let _ = &mut cmd;
        EXPLORED.with_borrow_mut(|v| v.push(path.to_path_buf()));
    }
    #[cfg(not(test))]
    if let Err(e) = cmd.spawn() {
        tracing::warn!("abrir no Explorer ({}): {e}", path.file_name().unwrap_or_default().to_string_lossy());
    }
}

#[cfg(test)]
thread_local!(static EXPLORED: std::cell::RefCell<Vec<std::path::PathBuf>> = const { std::cell::RefCell::new(Vec::new()) });

/// Abre uma pasta do app no Explorer (caminho absoluto, sem shell).
fn open_folder(path: &std::path::Path) {
    let windir = std::env::var_os("WINDIR").map(std::path::PathBuf::from).unwrap_or_else(|| "C:\\Windows".into());
    let mut cmd = std::process::Command::new(windir.join("explorer.exe"));
    cmd.arg(path);
    start_explorer(cmd, path);
}

/// Release fictícia do `--shots` (v9.9.9 com o pacote Windows x64 de ~71 MB).
fn shots_release() -> crate::api::github::Release {
    let base = "https://github.com/pedrobarbosa9/ytmusic-rs/releases/download/v9.9.9";
    let json = serde_json::json!({
        "tag_name": "v9.9.9",
        "assets": [
            {"name": "ytmusic-rs-v9.9.9-windows-x64.zip", "browser_download_url": format!("{base}/ytmusic-rs-v9.9.9-windows-x64.zip"), "size": 74_935_222u64},
            {"name": "ytmusic-rs-v9.9.9-windows-x64.zip.sha256", "browser_download_url": format!("{base}/ytmusic-rs-v9.9.9-windows-x64.zip.sha256"), "size": 99}
        ]
    });
    crate::api::github::parse_release(json.to_string().as_bytes()).ok().flatten().expect("release fictícia válida")
}

/// videoIds da fila para "Salvar fila como playlist": sem repetidas, na ordem,
/// no máximo 500 (o resto do rádio infinito fica de fora).
pub fn queue_video_ids(items: &[Track]) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    items
        .iter()
        .map(|t| t.video_id.clone())
        .filter(|v| crate::util::validate::is_video_id(v) && seen.insert(v.clone()))
        .take(500)
        .collect()
}

/// Quais de `wanted` já estão em `existing` (ordem de `wanted`, sem repetir).
pub fn duplicate_ids(wanted: &[String], existing: &[Track]) -> Vec<String> {
    let have: std::collections::HashSet<&str> = existing.iter().map(|t| t.video_id.as_str()).collect();
    let mut out: Vec<String> = Vec::new();
    for v in wanted {
        if have.contains(v.as_str()) && !out.contains(v) {
            out.push(v.clone());
        }
    }
    out
}

/// Todas as faixas de uma playlist/álbum (segue as continuações; teto de 2000).
async fn all_tracks(api: &InnerTube, browse: &BrowseTarget) -> anyhow::Result<Vec<Track>> {
    let page = api.browse(browse).await?;
    let mut tracks = page.tracks;
    let mut cont = page.tracks_continuation;
    while let Some(c) = cont.take() {
        if tracks.len() >= 2000 {
            break;
        }
        let more = api.browse_continuation(&c).await?;
        if more.tracks.is_empty() {
            break;
        }
        tracks.extend(more.tracks);
        cont = more.continuation;
    }
    Ok(tracks)
}

pub const YTDLP_BANNER: &str = "yt-dlp não encontrado — sem ele as músicas não tocam. Coloque o yt-dlp.exe na pasta bin ao lado do ytmusic-rs.exe (uso portátil) ou instale com: winget install yt-dlp.yt-dlp";
pub const DB_MEMORY_BANNER: &str = "O banco local (library.db) não abriu: nesta sessão as preferências, os downloads, o histórico e o pool não são carregados nem salvos. Feche o app e confira o log em Configurações › Sistema (o arquivo não foi apagado).";
pub const JS_RUNTIME_BANNER: &str = "Para faixas que exigem conta e para a qualidade Alta (256 kbps), o yt-dlp precisa do Node.js ou do Deno. Instale um deles ou coloque o deno.exe na pasta bin do app.";
pub const RESCAN: &str = "Verificar de novo";
/// v2.1.1: botão da faixa de aviso de rede.
pub const TRY_NOW: &str = "Tentar agora";

pub fn network_text(issue: crate::util::net::NetIssue) -> String {
    format!("{}. A música continua de onde parou assim que a rede voltar.", crate::util::net::waiting_text(issue))
}

/// Espera antes da próxima tentativa sozinha de uma tela que não carregou.
fn page_retry_delay(retries: u32) -> Duration {
    const SECS: [u64; 4] = [5, 15, 30, 60];
    Duration::from_secs(SECS[(retries as usize).min(SECS.len() - 1)])
}
pub const DOWNLOAD_YTDLP: &str = "Baixar yt-dlp";
pub const DOWNLOAD_NODE: &str = "Baixar Node.js";
pub const YTDLP_RELEASES: &str = "https://github.com/yt-dlp/yt-dlp/releases/latest";
pub const NODE_DOWNLOAD: &str = "https://nodejs.org/pt/download";

/// Nomeia o `Ui` de um painel fixo como grupo na árvore de acessibilidade. No
/// egui 0.37 a árvore já segue a hierarquia dos `Ui`s (no 0.31 era plana e o
/// app criava o nó à mão, só nos testes): basta rotular o nó do painel. A
/// auditoria de layout usa esses grupos para separar as barras fixas do conteúdo
/// rolável. Sem AccessKit ligado (uso normal) não custa nada.
pub fn a11y_group(ui: &egui::Ui, name: &'static str) {
    ui.ctx().accesskit_node_builder(ui.unique_id(), |n| {
        n.set_role(egui::accesskit::Role::Group);
        n.set_label(name);
    });
}

pub enum BannerClick {
    Button(usize),
    Dismiss,
}

/// Faixa de aviso no topo: ícone, texto que quebra linha (nunca passa por baixo
/// dos botões em janelas estreitas) e botões à direita.
pub fn banner(root: &mut egui::Ui, id: &str, text: &str, buttons: &[&str], dismissible: bool) -> Option<BannerClick> {
    let mut click = None;
    egui::Panel::top(id.to_owned())
        .frame(egui::Frame::new().fill(theme::warning_bg()).inner_margin(egui::Margin::symmetric(16, 8)))
        .show(root, |ui| {
            a11y_group(ui, "banner");
            ui.horizontal(|ui| {
                // Largura dos botões medida pelo texto (o resto fica para a mensagem).
                let btn_w: f32 = buttons
                    .iter()
                    .map(|b| ui.ctx().fonts_mut(|f| f.layout_no_wrap((*b).to_owned(), theme::font(14.0), theme::text()).size().x) + 44.0)
                    .sum::<f32>()
                    + if dismissible { 34.0 } else { 0.0 };
                let (icon, _) = ui.allocate_exact_size(vec2(20.0, 20.0), egui::Sense::hover());
                let text_w = (ui.available_width() - btn_w - 12.0).max(160.0);
                let msg = ui.allocate_ui_with_layout(vec2(text_w, 0.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.set_max_width(text_w);
                    ui.add(egui::Label::new(egui::RichText::new(text).font(theme::font(14.0)).color(theme::text())).wrap()).rect
                });
                // v2.1.1: no meio da altura do texto, só conhecida depois dele (uma ou duas
                // linhas). Como rótulo, o glifo ficava acima da linha.
                let at = egui::pos2(icon.center().x, msg.inner.center().y);
                ui.painter().text(at, Align2::CENTER_CENTER, "⚠", theme::font(16.0), theme::warning());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if dismissible && widgets::icon_button(ui, "✖", 13.0, true).on_hover_text("Dispensar").clicked() {
                        click = Some(BannerClick::Dismiss);
                    }
                    for (i, b) in buttons.iter().enumerate().rev() {
                        if widgets::pill(ui, b, i == 0).clicked() {
                            click = Some(BannerClick::Button(i));
                        }
                    }
                });
            });
        });
    click
}

/// Largura da janela a partir da qual menu aberto + painel lateral ainda deixam uns
/// 440 px para a página.
const TIGHT_WIDTH: f32 = 1060.0;

/// v2.0: textos do aviso de fila substituída e do Modo Falar.
pub const UNDO_BUTTON: &str = "Desfazer";

pub fn undo_label(tracks: usize) -> String {
    format!("Fila de {tracks} músicas substituída")
}

pub fn duck_toast(on: bool, percent: u8) -> String {
    if on {
        format!("Modo Falar: música a {percent}% (T ou 🎤 para voltar)")
    } else {
        "Modo Falar desligado: volume normal".to_owned()
    }
}

pub const SESSION_EXPIRED: &str =
    "Sua sessão do YouTube Music expirou. A reprodução continua; renove o login para voltar a sincronizar a biblioteca.";
pub const RENEW_LOGIN: &str = "Renovar login";

/// Teclas do frame (decididas à parte para os testes).
#[derive(Default, Debug, PartialEq)]
pub struct Shortcuts {
    pub toggle: bool,
    pub seek_ms: Option<i64>,
    pub next: bool,
    pub prev: bool,
    pub back: bool,
    pub forward: bool,
    pub search: bool,
    pub like: bool,
    pub mute: bool,
    pub mini: bool,
    /// ↑/↓: passo do volume (fração do controle).
    pub volume: Option<f32>,
    pub shuffle: bool,
    pub repeat: bool,
    /// Q: abre a fila.
    pub queue: bool,
    /// G: rola até a faixa atual na fila.
    pub goto_current: bool,
    /// Ctrl+Shift+F: filtro da lista aberta.
    pub filter: bool,
    /// v1.6: F abre/fecha a tela Tocando agora; Esc fecha.
    pub now_playing: bool,
    pub escape: bool,
    /// v1.6: Ctrl+O abre arquivos do PC.
    pub open_files: bool,
    /// v1.6: Shift+. / Shift+, (> e <): velocidade um passo acima/abaixo.
    pub speed: Option<i8>,
    /// v2.0: Ctrl+Z desfaz a última substituição da fila (fora de campos de texto).
    pub undo: bool,
    /// v2.0: T liga/desliga o Modo Falar; I abre/fecha o inspetor de áudio.
    pub duck: bool,
    pub inspector: bool,
    /// v2.1.0: F11, vídeo em tela cheia (na tela Tocando agora).
    pub full: bool,
}

/// Passo das setas ↑/↓ no volume.
pub const VOLUME_STEP: f32 = 0.05;

impl Shortcuts {
    pub fn read(i: &egui::InputState) -> Self {
        let m = i.modifiers;
        let plain = !m.alt && !m.ctrl && !m.command && !m.shift;
        let mut s = Shortcuts {
            toggle: plain && i.key_pressed(Key::Space),
            next: m.shift && !m.ctrl && i.key_pressed(Key::N),
            prev: m.shift && !m.ctrl && i.key_pressed(Key::P),
            back: m.alt && i.key_pressed(Key::ArrowLeft),
            forward: m.alt && i.key_pressed(Key::ArrowRight),
            search: (m.command && !m.shift && (i.key_pressed(Key::F) || i.key_pressed(Key::L))) || (plain && i.key_pressed(Key::Slash)),
            like: plain && i.key_pressed(Key::L),
            mute: plain && i.key_pressed(Key::M),
            mini: m.command && i.key_pressed(Key::M),
            seek_ms: None,
            volume: None,
            shuffle: plain && i.key_pressed(Key::S),
            repeat: plain && i.key_pressed(Key::R),
            queue: plain && i.key_pressed(Key::Q),
            goto_current: plain && i.key_pressed(Key::G),
            filter: m.command && m.shift && i.key_pressed(Key::F),
            now_playing: plain && i.key_pressed(Key::F),
            escape: plain && i.key_pressed(Key::Escape),
            open_files: m.command && !m.shift && i.key_pressed(Key::O),
            speed: None,
            undo: m.command && !m.shift && !m.alt && i.key_pressed(Key::Z),
            duck: plain && i.key_pressed(Key::T),
            inspector: plain && i.key_pressed(Key::I),
            full: i.key_pressed(Key::F11),
        };
        // Shift+. / Shift+, pela tecla física (no ABNT2 e no US viram > e <).
        for e in &i.events {
            if let egui::Event::Key { key, physical_key, pressed: true, modifiers, .. } = e {
                if modifiers.shift && !modifiers.ctrl && !modifiers.alt {
                    let k = physical_key.unwrap_or(*key);
                    if k == Key::Period || *key == Key::Period {
                        s.speed = Some(1);
                    } else if k == Key::Comma || *key == Key::Comma {
                        s.speed = Some(-1);
                    }
                }
            }
        }
        if plain && i.key_pressed(Key::ArrowUp) {
            s.volume = Some(VOLUME_STEP);
        } else if plain && i.key_pressed(Key::ArrowDown) {
            s.volume = Some(-VOLUME_STEP);
        }
        if plain && i.key_pressed(Key::ArrowLeft) {
            s.seek_ms = Some(-5_000);
        } else if plain && i.key_pressed(Key::ArrowRight) {
            s.seek_ms = Some(5_000);
        }
        s
    }
}

/// v1.6: o que a paleta muda também vale no rascunho das Configurações abertas.
fn f_sync(draft: &mut Settings, s: &Settings) {
    draft.audio_device = s.audio_device.clone();
    draft.eq = s.eq;
    draft.eq_preset = s.eq_preset;
    draft.theme = s.theme.clone();
    draft.follow_system_theme = s.follow_system_theme;
    draft.visualizer = s.visualizer;
    // v2.0: paleta também mexe em canais e na preservação do tom.
    draft.balance = s.balance;
    draft.mono = s.mono;
    draft.preserve_pitch = s.preserve_pitch;
    // v2.1.0: botões da letra na tela Tocando agora.
    draft.lyrics_romaji = s.lyrics_romaji;
    draft.lyrics_translate = s.lyrics_translate;
    draft.lyrics_style = s.lyrics_style;
    draft.lyrics_zoom = s.lyrics_zoom;
}

/// v2.1.0: relógio do vídeo = a posição do áudio da faixa atual.
fn video_clock(player: PlayerHandle) -> crate::video::ClockFn {
    Arc::new(move |id| {
        if player.view().current().is_none_or(|t| t.video_id != id) {
            return None;
        }
        let s = player.engine().status();
        (s.state != PlaybackState::Stopped).then(|| crate::video::Clock {
            pos_ms: s.position.as_millis() as u64,
            playing: s.state == PlaybackState::Playing,
            speed: player.engine().speed(),
            slot: s.track,
        })
    })
}

/// v1.6: aviso sobre a janela enquanto arquivos são arrastados sobre ela.
fn drop_overlay(ctx: &egui::Context) {
    let screen = ctx.content_rect();
    egui::Area::new(egui::Id::unique("drop-overlay")).order(egui::Order::Foreground).interactable(false).fixed_pos(screen.min).show(ctx, |ui| {
        ui.painter().rect_filled(screen, 0, theme::scrim_strong());
        let r = egui::Rect::from_center_size(screen.center(), vec2(420.0_f32.min(screen.width() - 32.0), 120.0));
        ui.painter().rect_filled(r, 16, theme::window());
        ui.painter().rect_stroke(r, 16, egui::Stroke::new(2.0_f32, theme::accent()), egui::StrokeKind::Inside);
        ui.painter().text(r.center() - vec2(0.0, 14.0), Align2::CENTER_CENTER, DROP_TITLE, theme::font_bold(18.0), theme::text());
        ui.painter().text(r.center() + vec2(0.0, 16.0), Align2::CENTER_CENTER, DROP_HINT, theme::font(13.0), theme::text_dim());
    });
}

pub const DROP_TITLE: &str = "Solte para adicionar à fila";
pub const DROP_HINT: &str = "MP3, FLAC, M4A/AAC, OGG/Vorbis, Opus ou WAV (ou uma pasta)";

/// Esvazia o working set do processo (as páginas voltam sob demanda).
fn trim_working_set() {
    #[cfg(windows)]
    // SAFETY: GetCurrentProcess devolve um pseudo-handle sempre válido; (usize::MAX,
    // usize::MAX) é o valor documentado para "remover o máximo possível".
    unsafe {
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, SetProcessWorkingSetSize};
        SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
    }
    tracing::debug!("working set liberado (janela minimizada)");
}

impl eframe::App for YtmApp {
    fn ui(&mut self, root: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = root.ctx().clone();
        let ctx = &ctx;
        // Oculta na bandeja: frame vazio, sem pedir outro (0% de GPU). Só
        // acontece se o SO mandar algum evento à janela invisível.
        // Conta todo frame, inclusive os que chegassem com a janela oculta.
        window::count_frame();
        if window::is_hidden() {
            return;
        }
        while let Ok(n) = self.notices.try_recv() {
            self.on_notice(ctx, n);
        }
        if window::is_hidden() {
            return;
        }
        if std::mem::take(&mut self.mini_after_full) {
            self.set_mini(ctx, true);
        }
        if let Some(r) = self.pending_rect.take() {
            // Salva num monitor maior (dock desligada): cabe na área útil deste.
            window::set_outer_rect(window::fit_to_work_area(r));
            // v1.8.1: volta do mini-player para a janela que estava maximizada: só
            // depois do `SetWindowPos` (que numa maximizada deixaria a moldura errada).
            if std::mem::take(&mut self.maximize_after_rect) {
                ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(true));
            }
        } else if std::mem::take(&mut self.fit_first_frame) {
            if let Some(r) = window::outer_rect() {
                let fit = window::fit_to_work_area(r);
                if fit != r {
                    window::set_outer_rect(fit);
                }
            }
        }
        if self.start_hidden {
            // Inicialização com o Windows: direto para a bandeja (a janela foi criada
            // invisível em `ui::run`, então nada pisca na tela).
            self.start_hidden = false;
            self.hide_to_tray();
            return;
        }
        // Fechar (X): pergunta na 1ª vez; depois bandeja ou sair, como escolhido.
        if ctx.input(|i| i.viewport().close_requested()) && !self.exiting && self.soak.is_none() && self.shots.is_none() {
            match self.settings.close_action {
                CloseAction::Tray => {
                    ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                    self.hide_to_tray();
                    return;
                }
                CloseAction::Ask => {
                    ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                    if self.mini.is_some() {
                        self.set_mini(ctx, false);
                    }
                    self.dialog = Some(Dialog::Close { remember: true });
                }
                CloseAction::Exit => self.save_geometry(),
            }
        }
        // Mini-player sem foco: semitransparente (opção nas Configurações).
        let dim = self.mini.is_some() && self.settings.mini_dim && !ctx.input(|i| i.viewport().focused.unwrap_or(true));
        window::set_opacity(if dim { 170 } else { 255 });
        self.pump_messages();
        self.thumbs.begin_frame(ctx);
        self.ensure_loaded();
        self.retry_failed_page(ctx);

        let status = self.player.engine().status();
        let (current, loading, error, shuffle, repeat, queue_playlist, sleep, resume_at, local) = {
            let v = self.player.view();
            (
                v.current().cloned(),
                v.loading,
                v.error.clone(),
                v.queue.shuffled(),
                v.queue.repeat,
                v.playlist_id.clone(),
                v.sleep,
                v.resume_at,
                v.local,
            )
        };
        self.on_track_changed(current.as_ref(), queue_playlist);
        let np_shown = self.np.open && self.mini.is_none();
        // Em tela cheia a letra vai por cima do vídeo, qualquer que seja a aba.
        self.panel.immersive = np_shown && (self.np.full || self.np.tab == PanelTab::Lyrics);
        self.panel.immersive_related = np_shown && self.np.tab == PanelTab::Related;
        self.prefetch_upcoming(ctx);
        self.load_panel_data(current.as_ref());
        if let Some((seq, msg)) = error {
            if seq != self.last_error_seq {
                self.last_error_seq = seq;
                self.tools = self.resolver.tools();
                // Sem yt-dlp o banner fixo já explica o que fazer.
                if !msg.contains(crate::audio::resolver::YTDLP_MISSING) {
                    // Texto final do controlador: traduzir de novo já trocou "3 faixas não
                    // tocaram" por "sem conexão com a internet" (até a v2.1.0).
                    self.toast(format!("Reprodução: {msg}"));
                }
            }
        }
        self.update_title(ctx, current.as_ref().map(|t| (t.title.clone(), t.artist.clone())));
        #[cfg(windows)]
        {
            let tip = current.as_ref().map_or_else(|| "YT Music".to_owned(), os::track_label);
            if tip != self.tray_tooltip {
                os::tray::set_tooltip(&tip);
                self.tray_tooltip = tip;
            }
            let playing = matches!(status.state, PlaybackState::Playing | PlaybackState::Buffering | PlaybackState::Loading);
            os::tray::refresh_menu(current.as_ref().map(os::track_label).as_deref(), playing);
        }

        let mut actions: Vec<Action> = Vec::new();
        if let Some(a) = self.shots_tick(ctx) {
            actions.push(a);
        }
        if let Some(a) = self.soak_tick(ctx) {
            actions.push(a);
        }
        self.keyboard(ctx, &mut actions);

        // v2.1.0: liga, pausa ou encerra o vídeo conforme o que está na tela.
        let video = self.video_view(ctx, current.as_ref());
        if self.np.full && !(self.np.open && video.area()) {
            // Faixa sem vídeo, falha ou tela fechada: a capa volta, na janela normal.
            self.set_video_full(ctx, false);
        }
        if self.mini.is_some() {
            self.np.open = false;
            self.player.engine().set_visualizer(false);
            self.mini_ui(root, current.as_ref(), &status, loading);
            let dialog_action = match &mut self.dialog {
                Some(d) => dialogs::show(ctx, d, &self.playlists, self.playlists_loading),
                None => None,
            };
            self.draw_toasts(ctx);
            for a in actions {
                self.handle_action(a);
            }
            if let Some(a) = dialog_action {
                self.handle_dialog(a);
            }
            self.thumbs.end_frame();
            // --soak: texturas residentes depois do despejo do LRU (o teto vale no fim do frame).
            if self.soak.is_some() {
                self.soak_seen.max_textures = self.soak_seen.max_textures.max(self.thumbs.stats().textures);
            }
            self.schedule_repaint(ctx, &status);
            return;
        }

        if !self.np.full {
            self.deps_banner(root, &mut actions);
            self.db_banner(root);
            self.expired_banner(root, &mut actions);
            self.network_banner(root);
            self.resume_banner(root, current.as_ref(), &status, &mut actions);
        }
        // v1.6: arquivos soltos na janela (MP3, FLAC, M4A, OGG, Opus, WAV ou pastas).
        let dropped: Vec<std::path::PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).filter(|p| !p.as_os_str().is_empty()).collect());
        if !dropped.is_empty() {
            actions.push(Action::AddLocalFiles(dropped));
        }
        // v1.6: visualizador só visível com a janela inteira (nunca no mini/bandeja).
        let viz_on = self.settings.visualizer;
        self.player.engine().set_visualizer(viz_on);
        let playing_now = status.state == PlaybackState::Playing;
        if viz_on {
            let a = self.analyzer.get_or_insert_with(|| crate::audio::visualizer::Analyzer::new(VIZ_BANDS));
            a.update(self.player.engine().visualizer(), playing_now);
        } else {
            self.analyzer = None;
        }
        let speed = self.player.engine().speed();
        // Entrou na tela Song Request (por qualquer caminho): ativa por contexto.
        let on_sr = self.nav.current().route == Route::SongRequest;
        if on_sr && !self.sr_on_screen {
            self.sr_enter_screen();
        }
        self.sr_on_screen = on_sr;
        let nb = self.nb_status();
        let sr = song_request::Summary::new(&self.player.view(), &nb);
        if !self.np.open {
            self.top_bar(root, &mut actions);
        }

        let mut player_action = None;
        // v2.1.0: com a tela Tocando agora larga, os controles ficam sob a capa.
        let hosted = self.np.open && now_playing::hosts_transport(root.available_width());
        let switched = current.as_ref().is_some_and(|t| !t.is_video || self.video_from.contains(&t.video_id));
        let playing_like = matches!(status.state, PlaybackState::Playing | PlaybackState::Buffering | PlaybackState::Loading);
        let transport = now_playing::Transport {
            playing: playing_like,
            loading: loading || matches!(status.state, PlaybackState::Loading | PlaybackState::Buffering),
            duration: status.duration.or(current.as_ref().and_then(|t| t.duration)),
            can_seek: status.state != PlaybackState::Stopped,
            shuffle,
            repeat,
        };
        // Em tela cheia só existe o vídeo (os controles dele ficam por cima).
        let bar_panel = egui::Panel::bottom("player")
            .exact_size(if hosted { player_bar::BAR_IMMERSIVE } else { player_bar::BAR_HEIGHT })
            .frame(egui::Frame::new().fill(theme::player()));
        if !self.np.full {
            bar_panel.show(root, |ui| {
                a11y_group(ui, "player-bar");
                let bar = BarState {
                    track: current.as_ref(),
                    loading,
                    shuffle,
                    repeat,
                    like: self.current_like(),
                    panel_open: self.panel.open,
                    sleep,
                    resume_at,
                    local,
                    speed,
                    now_playing: self.np.open,
                    viz: self.analyzer.as_ref().map(|a| a.levels.as_slice()),
                    ducked: self.player.engine().ducked(),
                    immersive: hosted,
                    hide_switch: (self.np.open || (self.panel.open && self.panel.tab == PanelTab::Queue)) && video.switch() && switched,
                };
                player_action = player_bar::show(ui, &bar, &status, &mut self.player_ui, &mut self.thumbs);
            });
        }

        if self.np.open {
            // v1.6: tela imersiva no lugar da barra lateral, do painel e do conteúdo.
            let offset = match &self.lyrics_offset {
                (Some(id), ms) if current.as_ref().is_some_and(|t| &t.video_id == id) => *ms,
                _ => 0,
            };
            egui::CentralPanel::default().frame(egui::Frame::new().fill(theme::bg())).show(root, |ui| {
                a11y_group(ui, "now-playing");
                let position = match (status.state, resume_at) {
                    (PlaybackState::Stopped, Some(r)) => r,
                    _ => status.position,
                };
                let view = now_playing::View {
                    prefs: lyrics_view::Prefs::of(&self.settings),
                    alts: &self.panel.alts,
                    transport: Some(transport),
                    video,
                    track: current.as_ref(),
                    lyrics: &self.panel.lyrics,
                    position,
                    offset_ms: offset,
                    speed,
                    viz: self.analyzer.as_ref().map(|a| a.levels.as_slice()),
                };
                let playing = current.as_ref().map(|t| t.video_id.as_str());
                let queue = &mut self.panel.queue;
                let (info, related) = (&self.panel.info, &self.panel.related);
                let (likes, logged_in, player, autoplay) = (&self.likes, self.logged_in, &self.player, self.settings.autoplay);
                let mut side = |ui: &mut egui::Ui, tab: PanelTab, thumbs: &mut ThumbCache, out: &mut Vec<Action>| {
                    let view = player.view().clone();
                    if tab == PanelTab::Related {
                        return panel::related(ui, info, related, &view, thumbs, playing, out);
                    }
                    queue.autoplay = autoplay;
                    queue.embedded = true;
                    let like = playing.zip(info.ready().and_then(|i| i.like_status));
                    let likes = super::queue::QueueLikes { rows: super::likes::RowLikes::new(likes, logged_in), current: like };
                    super::queue::show(ui, &view, queue, thumbs, Some(&sr), likes, out);
                    queue.embedded = false;
                };
                now_playing::show(ui, &mut self.np, view, &mut side, &mut self.thumbs, &mut actions);
            });
        } else {
            let sidebar_idx = self.nav.current().route.sidebar_index();
            self.fit_sidebar(root.ctx().content_rect().width());
            egui::Panel::left("sidebar")
                .resizable(false)
                .exact_size(if self.sidebar_open { sidebar::WIDTH_OPEN } else { sidebar::WIDTH_COLLAPSED })
                .frame(egui::Frame::new().fill(theme::sidebar()).inner_margin(egui::Margin::symmetric(8, 0)))
                .show(root, |ui| {
                    sidebar::show(ui, self.sidebar_open, self.logged_in, sidebar_idx, &self.playlists, &sr, &mut actions)
                });

            if self.panel.open {
                egui::Panel::right("player-panel")
                    .resizable(false)
                    .exact_size(panel::WIDTH)
                    .frame(egui::Frame::new().fill(theme::sidebar()).inner_margin(egui::Margin::symmetric(12, 0)))
                    .show(root, |ui| {
                        let view = self.player.view().clone();
                        let playing = current.as_ref().map(|t| t.video_id.as_str());
                        self.panel.song_request = Some(sr);
                        self.panel.queue.autoplay = self.settings.autoplay;
                        self.panel.queue.video = video;
                        let rows = super::likes::RowLikes::new(&self.likes, self.logged_in);
                        let offset = match &self.lyrics_offset {
                            (Some(id), ms) if playing == Some(id.as_str()) => *ms,
                            _ => 0,
                        };
                        panel::show(ui, &mut self.panel, &view, status.position, offset, lyrics_view::Prefs::of(&self.settings), &mut self.thumbs, playing, rows, &mut actions);
                    });
            }

            egui::CentralPanel::default()
                .frame(egui::Frame::new().fill(theme::bg()).inner_margin(egui::Margin { left: 32, right: 16, top: 0, bottom: 0 }))
                .show(root, |ui| {
                    let playing = current.as_ref().map(|t| t.video_id.as_str());
                    let mut cx = pages::Ctx {
                        thumbs: &mut self.thumbs,
                        offline: &self.offline,
                        playing,
                        logged_in: self.logged_in,
                        likes: &self.likes,
                        focus_filter: std::mem::take(&mut self.focus_filter),
                    };
                    if self.nav.current().route == Route::SongRequest {
                        // Pool relido do SQLite só quando a contagem muda.
                        let store = self.store.clone();
                        self.song_request.sync_pool(nb.pool, || store.pool_list());
                        let view = self.player.view().clone();
                        let state = self.player.engine().status().state;
                        let playing =
                            matches!(state, PlaybackState::Playing | PlaybackState::Buffering | PlaybackState::Loading) || view.loading;
                        let pb = song_request::Playback::new(&view, playing, state != PlaybackState::Stopped);
                        let output = self.settings.audio_device.clone();
                        song_request::show(ui, &mut self.song_request, &view, &nb, pb, &output, cx.thumbs, &mut actions);
                    } else {
                        pages::show(ui, self.nav.current_mut(), &mut cx, &mut actions);
                    }
                });
        }
        // v1.6: arquivos sendo arrastados sobre a janela.
        if ctx.input(|i| !i.raw.hovered_files.is_empty()) {
            drop_overlay(ctx);
        }

        // Pré-resolução no hover: cursor parado ~300 ms sobre uma música.
        let hovered = super::widgets::take_hover(ctx).filter(|_| self.dialog.is_none());
        let (warm, wait) = self.hover.tick(hovered, ctx.input(|i| i.time));
        if let Some(id) = warm {
            self.player.send(PlayerCmd::HoverPrewarm(id));
        }
        if let Some(w) = wait {
            ctx.request_repaint_after(Duration::from_secs_f64(w));
        }

        let login_action = login::show(ctx, &mut self.login, self.tools.ytdlp.is_some());
        let (pool, test, now, native) = {
            let nb = self.nb_status();
            // `--shots`: a situação de demonstração fica no lugar da real.
            let demo = ctx.data(|d| d.get_temp::<crate::nightbot::now_command::NowStatus>(egui::Id::unique(SHOTS_NOW_DEMO)));
            (nb.pool, nb.test, demo.unwrap_or(nb.now), nb.native)
        };
        let (flow, package) = (self.update_flow(), self.update_package_size());
        match &mut self.dialog {
            Some(Dialog::Settings { nightbot, about, .. }) => {
                nightbot.pool = pool;
                nightbot.test = test;
                nightbot.now = now;
                nightbot.native = native;
                about.flow = flow;
                about.package = package;
            }
            Some(Dialog::AppUpdate { flow: f, package: p, .. }) => {
                *f = flow;
                *p = package;
            }
            _ => {}
        }
        let dialog_action = match &mut self.dialog {
            Some(d) => dialogs::show(ctx, d, &self.playlists, self.playlists_loading),
            None => None,
        };
        if let Some(a) = palette::show(ctx, &mut self.palette) {
            actions.push(a);
        }
        if let Some(a) = self.draw_undo_offer(ctx) {
            actions.push(a);
        }
        if self.inspector_open && inspector::show(ctx, &self.inspector_snapshot()) {
            self.inspector_open = false;
        }
        self.draw_toasts(ctx);

        // --- ações (depois de desenhar, sem conflitos de empréstimo) ---
        if let Some(a) = player_action {
            self.on_player_action(a);
        }
        for a in actions {
            self.handle_action(a);
        }
        if let Some(a) = login_action {
            self.handle_login(a);
        }
        if let Some(a) = dialog_action {
            self.handle_dialog(a);
        }

        self.thumbs.end_frame();
        // --soak: texturas residentes depois do despejo do LRU (o teto vale no fim do frame).
        if self.soak.is_some() {
            self.soak_seen.max_textures = self.soak_seen.max_textures.max(self.thumbs.stats().textures);
        }
        self.schedule_repaint(ctx, &status);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.save_geometry();
        os::shutdown(&self.player, &self.store, self.persist);
        #[cfg(windows)]
        os::tray::remove();
        if let Some(rt) = self.rt.take() {
            rt.shutdown_background();
        }
    }
}

impl YtmApp {
    /// Repaint reativo: a barra de progresso só atualiza enquanto toca e a
    /// janela está visível. Minimizado/oculto = nenhum frame (0% GPU).
    fn schedule_repaint(&mut self, ctx: &egui::Context, status: &crate::audio::engine::Status) {
        let minimized = ctx.input(|i| i.viewport().minimized).unwrap_or(false);
        if minimized && !self.was_minimized {
            if self.settings.tray_on_minimize && self.soak.is_none() {
                self.hide_to_tray();
                self.was_minimized = false;
                return;
            }
            self.thumbs.clear();
            self.clip_hunt.cancel();
            self.video.hide();
            self.player.engine().set_visualizer(false);
            trim_working_set();
        }
        self.was_minimized = minimized;
        if minimized || window::is_hidden() {
            if minimized {
                self.player.engine().set_visualizer(false);
            }
            return;
        }
        // v1.6: visualizador visível anima a ~30 fps tocando (e enquanto as barras caem).
        if self.mini.is_none() && self.analyzer.as_ref().is_some_and(|a| status.state == PlaybackState::Playing || a.active()) {
            ctx.request_repaint_after(Duration::from_millis(33));
        }
        if status.state == PlaybackState::Playing {
            let every = if self.mini.is_some() {
                1000
            } else if self.player_ui.seek_preview.is_some() || self.np.dragging() {
                16
            } else {
                500
            };
            ctx.request_repaint_after(Duration::from_millis(every));
            // v2.1.0: o verso seguinte (ou a palavra) no instante certo, sem ficar
            // perguntando: com LRC simples a letra não custa quadro nenhum a mais.
            if self.mini.is_none() {
                let offset = if self.lyrics_offset.0 == self.panel.video_id { self.lyrics_offset.1 } else { 0 };
                if let Some(w) = self.panel.lyrics_wake(status.position, offset, self.player.engine().speed(), self.settings.lyrics_style) {
                    ctx.request_repaint_after(w);
                }
            }
        }
        if let Some(SleepTimer::At(_)) = self.player.view().sleep {
            ctx.request_repaint_after(Duration::from_secs(1));
        }
        if self.offline.status().active.is_some() {
            ctx.request_repaint_after(Duration::from_millis(1000));
        }
        // Atualizador assistido: barra de progresso viva enquanto baixa/confere.
        if self.update_job.is_some() || self.update_state == dialogs::UpdateFlow::Applying {
            ctx.request_repaint_after(Duration::from_millis(250));
        }
    }
}
