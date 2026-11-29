//! Aplicativo egui: serviços, roteamento, carregamento de telas, mutações e
//! layout (barra superior, lateral, player, fila, conteúdo).

use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{self, pos2, vec2, Align2, CursorIcon, Key, Sense};
use tokio::task::AbortHandle;

use super::actions::Action;
use super::dialogs::{self, Dialog, DialogAction};
use super::login::{self, LoginAction, LoginUi};
use super::pages;
use super::panel::{self, Load, PanelState, PanelTab};
use super::player_bar::{self, BarState, PlayerAction, PlayerUi};
use super::router::{Content, Nav, Route};
use super::search_bar::{SearchBar, SearchEvent};
use super::sidebar;
use super::soak::{self, Soak, SoakTab, Step};
use super::thumbs::ThumbCache;
use super::widgets;
use super::theme;
use crate::api::innertube::InnerTube;
use crate::audio::controller::{PlayerCmd, PlayerHandle};
use crate::audio::resolver::Resolver;
use crate::audio::PlaybackState;
use crate::auth::{self, Session};
use crate::cache::paths;
use crate::cache::store::Store;
use crate::models::{
    AccountInfo, BrowseTarget, ItemKind, LibrarySort, LibraryTab, LikeStatus, Lyrics, MediaItem, Page, PageChunk,
    PageKind, Privacy, Related, SearchResults, Section, SectionLayout, Settings, Suggestions, Track, WatchInfo,
};
use crate::offline::Offline;
use crate::util::redact;

enum Loaded {
    Page(Box<Page>),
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
    Like { video_id: String, status: LikeStatus },
}

enum AppMsg {
    Page { state_id: u64, append: bool, result: anyhow::Result<Loaded> },
    Account(anyhow::Result<AccountInfo>),
    Login(anyhow::Result<Session>),
    Suggestions { query: String, result: anyhow::Result<Suggestions> },
    Playlists(anyhow::Result<Vec<(String, String)>>),
    Mutation(anyhow::Result<Mutation>),
    WatchInfo { video_id: String, result: anyhow::Result<WatchInfo> },
    Lyrics { video_id: String, result: anyhow::Result<Option<Lyrics>> },
    Related { video_id: String, result: anyhow::Result<Related> },
    /// Todas as faixas de uma playlist/álbum para fixar offline.
    PinTracks { playlist_id: String, title: String, result: anyhow::Result<Vec<Track>> },
}

/// Opções de inicialização (linha de comando).
#[derive(Default)]
pub struct StartOptions {
    pub soak_cycles: Option<u32>,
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
}

impl YtmApp {
    pub fn new(cc: &eframe::CreationContext<'_>, rt: tokio::runtime::Runtime, opts: StartOptions) -> Self {
        paths::clean_audio_tmp();
        let handle = rt.handle().clone();
        let ctx = cc.egui_ctx.clone();
        let http = crate::api::build_http_client().expect("cliente HTTP");
        let store = Arc::new(
            Store::open(&paths::cache_dir().join("library.db"))
                .or_else(|e| {
                    tracing::warn!("banco local indisponível ({e:#}); usando memória");
                    Store::open(std::path::Path::new(":memory:"))
                })
                .expect("SQLite"),
        );
        // Sobra da fase 1 (URLs em JSON): o cache agora vive no SQLite.
        let _ = std::fs::remove_file(paths::cache_dir().join("stream-urls.json"));

        let api = Arc::new(InnerTube::new(http.clone(), "pt", "BR"));
        let resolver = Arc::new(Resolver::new(store.clone()));
        let settings = store.settings();
        let repaint_ctx = ctx.clone();
        let repaint: crate::audio::controller::Repaint = Arc::new(move || repaint_ctx.request_repaint());
        let offline =
            Offline::new(store.clone(), paths::offline_dir(), api.clone(), resolver.clone(), handle.clone(), repaint.clone());
        let player =
            PlayerHandle::spawn(&handle, api.clone(), resolver.clone(), offline.clone(), settings.clone(), repaint);
        crate::ext::spawn_host(
            player.subscribe(),
            vec![Box::new(crate::ext::history::LocalHistory::new(store.clone()))],
        );
        let thumbs = ThumbCache::new(http, handle.clone(), store.clone());
        let (tx, rx) = channel();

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
            soak: opts.soak_cycles.map(Soak::new),
            soak_seen: soak::Seen::default(),
        };
        if app.soak.is_some() {
            // O soak toca faixas de verdade para exercitar fila/letras/relacionados: sem som.
            app.player_ui.volume = 0.0;
        }
        app.player.engine().set_volume(app.player_ui.effective_volume());
        if app.resolver.ytdlp_path().is_none() {
            app.toast("yt-dlp não encontrado: instale com `winget install yt-dlp.yt-dlp` para reproduzir");
        }
        let session = if app.soak.is_some() { None } else { auth::session::load() };
        app.apply_session(session, true);
        app
    }

    fn toast(&mut self, msg: impl Into<String>) {
        self.toasts.push((redact::redact(&msg.into()), Instant::now()));
        if self.toasts.len() > 4 {
            self.toasts.remove(0);
        }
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
                ctx.request_repaint();
            })
            .abort_handle()
    }

    // ---- sessão --------------------------------------------------------------

    fn apply_session(&mut self, session: Option<Session>, bootstrap: bool) {
        self.logged_in = session.is_some();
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

    fn refresh_playlists(&self) {
        if !self.logged_in {
            return;
        }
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
            })
            .collect();
        page.sections =
            vec![Section { title: String::new(), strapline: None, layout: SectionLayout::Grid, items, more: None }];
        page
    }

    fn load_state(&mut self, id: u64) {
        let api = self.api.clone();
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
            None => return,
        };
        st.loading_more = true;
        let handle = self.spawn(fut);
        self.nav.current_mut().task = Some(handle);
    }

    fn on_page_loaded(&mut self, state_id: u64, append: bool, result: anyhow::Result<Loaded>) {
        let Some(st) = self.nav.find_mut(state_id) else { return };
        st.task = None;
        st.loading = false;
        st.loading_more = false;
        match result {
            Ok(Loaded::Page(p)) => st.content = Some(Content::Page(p)),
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
                    // Para de tentar a mesma continuação em loop.
                    if let Some(p) = st.page_mut() {
                        p.continuation = None;
                        p.tracks_continuation = None;
                    }
                    self.toast(format!("Falha ao carregar mais: {msg}"));
                } else {
                    st.error = Some(msg);
                }
            }
        }
    }

    // ---- mensagens -----------------------------------------------------------

    fn pump_messages(&mut self) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                AppMsg::Page { state_id, append, result } => self.on_page_loaded(state_id, append, result),
                AppMsg::Account(Ok(info)) => self.account = Some(info),
                AppMsg::Account(Err(e)) => {
                    tracing::warn!("conta: {}", redact::error(&e));
                    self.toast("Não foi possível confirmar a conta — a sessão pode ter expirado");
                }
                AppMsg::Playlists(Ok(list)) => self.playlists = list,
                AppMsg::Playlists(Err(e)) => tracing::warn!("playlists: {}", redact::error(&e)),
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
                AppMsg::WatchInfo { video_id, result } => self.on_watch_info(video_id, result),
                AppMsg::Lyrics { video_id, result } => {
                    if self.panel.video_id.as_deref() == Some(video_id.as_str()) {
                        self.panel.lyrics = match result {
                            Ok(l) => Load::Ready(l),
                            Err(e) => Load::Failed(redact::error(&e)),
                        };
                    }
                }
                AppMsg::Related { video_id, result } => {
                    if self.panel.video_id.as_deref() == Some(video_id.as_str()) {
                        self.panel.related = match result {
                            Ok(r) => Load::Ready(r),
                            Err(e) => Load::Failed(redact::error(&e)),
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
                    Err(e) => self.toast(format!("Não foi possível fixar: {}", redact::error(&e))),
                },
            }
        }
        for notice in self.offline.take_notices() {
            self.toast(notice);
            self.refresh_downloads_view();
        }
    }

    fn refresh_downloads_view(&mut self) {
        if matches!(self.nav.current().route, Route::Library(t) if t.is_local()) {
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
                    self.player.send(PlayerCmd::SetCounterpart { video_id: video_id.clone(), counterpart: cp });
                }
                self.panel.info = Load::Ready(info);
            }
            Err(e) => {
                tracing::debug!("next da faixa atual: {}", redact::error(&e));
                // Sem abas do YouTube: letras ainda podem vir do LRCLIB.
                self.panel.info = Load::Ready(WatchInfo::default());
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
        let Some(video_id) = vid else { return };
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
        if self.panel.wants_lyrics() {
            self.panel.lyrics = Load::Loading;
            let lyrics_id = self.panel.info.ready().and_then(|i| i.lyrics_id.clone());
            let api = self.api.clone();
            self.spawn(async move {
                let video_id = track.video_id.clone();
                let result = fetch_lyrics(&api, lyrics_id.as_deref(), &track).await;
                AppMsg::Lyrics { video_id, result }
            });
        }
        if self.panel.wants_related() {
            self.panel.related = Load::Loading;
            let id = self.panel.info.ready().and_then(|i| i.related_id.clone()).unwrap_or_default();
            let api = self.api.clone();
            let video_id = self.panel.video_id.clone().unwrap_or_default();
            self.spawn(async move { AppMsg::Related { video_id, result: api.related(&id).await } });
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
            Mutation::Like { video_id, status } => {
                if self.panel.video_id.as_deref() == Some(video_id.as_str()) {
                    if let Load::Ready(info) = &mut self.panel.info {
                        info.like_status = Some(status);
                    }
                }
                self.toast(match status {
                    LikeStatus::Like => "Adicionada às músicas curtidas",
                    LikeStatus::Dislike => "Você não gostou desta música",
                    LikeStatus::Indifferent => "Avaliação removida",
                });
            }
        }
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

    fn mutate<F>(&mut self, fut: F)
    where
        F: std::future::Future<Output = anyhow::Result<Mutation>> + Send + 'static,
    {
        if let Some(d) = &mut self.dialog {
            d.set_busy(true);
        }
        self.spawn(async move { AppMsg::Mutation(fut.await) });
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
            Action::PlayItem(item) => self.player.send(PlayerCmd::PlayItem(item)),
            Action::PlayTarget(t) => self.player.send(PlayerCmd::PlayTarget(t)),
            Action::PlayTracks { tracks, start, shuffle, playlist_id } => {
                self.player.send(PlayerCmd::PlayTracks { tracks, start, shuffle, playlist_id })
            }
            Action::PlayIndex(i) => self.player.send(PlayerCmd::PlayIndex(i)),
            Action::QueueRemove(i) => self.player.send(PlayerCmd::Remove(i)),
            Action::QueueMove { from, to } => self.player.send(PlayerCmd::Move { from, to }),
            Action::QueueChip(i) => self.player.send(PlayerCmd::QueueChip(i)),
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
                    self.mutate(async move { api.set_like(&video_id, status).await.map(|_| Mutation::Like { video_id, status }) });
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
                    self.player.send(PlayerCmd::PlayTracks { tracks, start: 0, shuffle: false, playlist_id: None });
                }
            }
            Action::UnpinOffline(playlist_id) => {
                let n = self.offline.unpin(&playlist_id);
                self.toast(format!("Removida dos downloads ({n} arquivo(s) apagado(s))"));
                self.refresh_downloads_view();
            }
            Action::OpenSettings => {
                let used_mb = self.offline.status().used_bytes / (1024 * 1024);
                self.dialog = Some(Dialog::Settings { draft: self.settings.clone(), used_mb });
            }
            Action::OpenCreatePlaylist { video_ids } => {
                if self.require_login() {
                    self.dialog = Some(Dialog::Create {
                        title: String::new(),
                        description: String::new(),
                        privacy: Privacy::Private,
                        video_ids,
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
            Action::OpenAddToPlaylist(track) => {
                if self.require_login() {
                    self.refresh_playlists();
                    self.dialog = Some(Dialog::AddTo { track, busy: false, error: None });
                }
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
        }
    }

    fn open_item(&mut self, item: &MediaItem) {
        match &item.browse {
            Some(t) => self.navigate(Self::route_for(t)),
            None if item.is_playable() => self.player.send(PlayerCmd::PlayItem(Box::new(item.clone()))),
            None => {}
        }
    }

    fn handle_dialog(&mut self, action: DialogAction) {
        let api = self.api.clone();
        match action {
            DialogAction::Close => self.dialog = None,
            DialogAction::SaveSettings(s) => {
                self.dialog = None;
                if s != self.settings {
                    self.store.save_settings(&s);
                    self.offline.set_settings(s.clone());
                    self.player.send(PlayerCmd::Settings(s.clone()));
                    self.settings = s;
                    self.toast("Configurações salvas (valem a partir da próxima faixa)");
                }
            }
            DialogAction::Create { title, description, privacy, video_ids } => self.mutate(async move {
                api.create_playlist(&title, &description, privacy, &video_ids).await.map(Mutation::Created)
            }),
            DialogAction::Edit { playlist_id, title, description } => self.mutate(async move {
                api.edit_playlist(&playlist_id, Some(&title), Some(&description), None).await.map(|_| Mutation::Edited)
            }),
            DialogAction::Delete { playlist_id } => self.mutate(async move {
                api.delete_playlist(&playlist_id).await.map(|_| Mutation::Deleted(playlist_id))
            }),
            DialogAction::AddTo { playlist_id, track } => self.mutate(async move {
                api.add_to_playlist(&playlist_id, std::slice::from_ref(&track.video_id)).await.map(|_| Mutation::Added)
            }),
            DialogAction::NewPlaylistWith(video_ids) => {
                self.dialog = Some(Dialog::Create {
                    title: String::new(),
                    description: String::new(),
                    privacy: Privacy::Private,
                    video_ids,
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
                let ytdlp = self.resolver.ytdlp_path().map(|p| p.to_path_buf());
                self.login.busy = Some(format!("Lendo cookies do {browser}…"));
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
                SearchEvent::Submit(q) => self.handle_action(Action::Search { query: q, params: None }),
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

    fn top_bar(&mut self, ctx: &egui::Context, out: &mut Vec<Action>) {
        egui::TopBottomPanel::top("top")
            .exact_height(64.0)
            .frame(egui::Frame::new().fill(theme::BG).inner_margin(egui::Margin::symmetric(16, 0)))
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    if widgets::icon_button(ui, "☰", 18.0, true).on_hover_text("Menu").clicked() {
                        self.sidebar_open = !self.sidebar_open;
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
                    ui.painter().circle_filled(c, 13.0, theme::ACCENT);
                    ui.painter().text(c + vec2(1.0, 0.0), Align2::CENTER_CENTER, "▶", theme::font(13.0), theme::ON_DARK);
                    ui.painter().text(pos2(c.x + 20.0, c.y), Align2::LEFT_CENTER, "Music", theme::font_bold(20.0), theme::TEXT);
                    if resp.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                        out.push(Action::Navigate(Route::Home));
                    }

                    let search_w = (ui.available_width() - 260.0).clamp(200.0, 560.0);
                    ui.add_space(((ui.available_width() - search_w) / 2.0 - 120.0).max(16.0));
                    let events = self.search.show(ui, search_w, &mut self.thumbs);
                    self.handle_search_events(events);

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let gear = widgets::icon_button(ui, "⚙", 18.0, true).on_hover_text("Configurações");
                        gear.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, "Configurações"));
                        if gear.clicked() {
                            out.push(Action::OpenSettings);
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
                                ui.painter().circle_filled(r.center(), 17.0, theme::AVATAR);
                                ui.painter().text(r.center(), Align2::CENTER_CENTER, initial, theme::font_bold(16.0), theme::ON_DARK);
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

    fn draw_toasts(&mut self, ctx: &egui::Context) {
        const TTL: Duration = Duration::from_secs(5);
        self.toasts.retain(|(_, t)| t.elapsed() < TTL);
        if self.toasts.is_empty() {
            return;
        }
        egui::Area::new(egui::Id::new("toasts"))
            .anchor(Align2::LEFT_BOTTOM, [16.0, -(player_bar::BAR_HEIGHT + 16.0)])
            .order(egui::Order::Foreground)
            .interactable(false)
            .show(ctx, |ui| {
                for (msg, _) in &self.toasts {
                    egui::Frame::new()
                        .fill(theme::TOAST)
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

    fn on_player_action(&mut self, action: PlayerAction, state: PlaybackState) {
        match action {
            PlayerAction::TogglePause => {
                if state == PlaybackState::Stopped {
                    let idx = self.player.view().index();
                    if let Some(i) = idx {
                        self.player.send(PlayerCmd::PlayIndex(i));
                    }
                } else {
                    self.player.engine().toggle_pause();
                }
            }
            PlayerAction::SetLike(status) => {
                let vid = self.player.view().current().map(|t| t.video_id.clone());
                if let Some(video_id) = vid {
                    self.handle_action(Action::SetLike { video_id, status });
                }
            }
            PlayerAction::Shuffle => self.player.send(PlayerCmd::ToggleShuffle),
            PlayerAction::Repeat => self.player.send(PlayerCmd::CycleRepeat),
            PlayerAction::SwitchCounterpart => self.player.send(PlayerCmd::SwitchCounterpart),
            PlayerAction::Next => self.player.send(PlayerCmd::Next),
            PlayerAction::Prev => self.player.send(PlayerCmd::Prev),
            PlayerAction::Seek(pos) => self.player.engine().seek(pos),
            PlayerAction::Volume(v) => self.player.engine().set_volume(v),
            PlayerAction::TogglePanel => self.panel.open = !self.panel.open,
        }
    }

    // ---- soak ------------------------------------------------------------------

    fn soak_tick(&mut self, ctx: &egui::Context) -> Option<Action> {
        let soak = self.soak.as_mut()?;
        if soak.finished {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return None;
        }
        ctx.request_repaint_after(Duration::from_millis(100));
        let st = self.nav.current();
        let ready = !st.loading && !st.loading_more && (st.content.is_some() || st.error.is_some());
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
            seen.downloads |= matches!(st.route, Route::Library(t) if t.is_local()) && st.content.is_some();
            seen.settings |= matches!(self.dialog, Some(Dialog::Settings { .. }));
        }
        let seen = self.soak_seen;
        let mut sampled = false;
        let step = soak.tick(ready, || {
            sampled = true;
            soak::sample_now(stats.textures, stats.pending, loaded, covers, atlas, seen)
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
        }
    }
}

/// Letra oficial do YouTube Music primeiro; se não houver ou não for
/// sincronizada, LRCLIB (sincronizada). Sem nenhuma sincronizada, a oficial em texto.
async fn fetch_lyrics(api: &InnerTube, lyrics_id: Option<&str>, track: &Track) -> anyhow::Result<Option<Lyrics>> {
    let official = match lyrics_id {
        Some(id) => match api.lyrics(id).await {
            Ok(l) => l,
            Err(e) => {
                tracing::debug!("letra oficial: {}", redact::error(&e));
                None
            }
        },
        None => None,
    };
    if official.as_ref().is_some_and(|l| l.synced) {
        return Ok(official);
    }
    let lrclib = match crate::api::lrclib::fetch(api.http(), track).await {
        Ok(l) => l,
        Err(e) => {
            tracing::debug!("lrclib: {}", redact::error(&e));
            None
        }
    };
    Ok(match (official, lrclib) {
        (_, Some(l)) if l.synced => Some(l),
        (Some(o), _) => Some(o),
        (None, l) => l,
    })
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
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.pump_messages();
        self.thumbs.begin_frame(ctx);
        self.ensure_loaded();

        let status = self.player.engine().status();
        let (current, loading, error, shuffle, repeat, queue_playlist) = {
            let v = self.player.view();
            (v.current().cloned(), v.loading, v.error.clone(), v.queue.shuffled(), v.queue.repeat, v.playlist_id.clone())
        };
        self.on_track_changed(current.as_ref(), queue_playlist);
        self.load_panel_data(current.as_ref());
        if let Some((seq, msg)) = error {
            if seq != self.last_error_seq {
                self.last_error_seq = seq;
                self.toast(format!("Reprodução: {msg}"));
            }
        }
        self.update_title(ctx, current.as_ref().map(|t| (t.title.clone(), t.artist.clone())));

        let mut actions: Vec<Action> = Vec::new();
        if let Some(a) = self.soak_tick(ctx) {
            actions.push(a);
        }

        // Atalhos: espaço (play/pause), Alt+←/→ (navegação), Ctrl+L ou / (busca).
        if !ctx.wants_keyboard_input() {
            let (space, back, fwd, focus) = ctx.input(|i| {
                (
                    i.key_pressed(Key::Space),
                    i.modifiers.alt && i.key_pressed(Key::ArrowLeft),
                    i.modifiers.alt && i.key_pressed(Key::ArrowRight),
                    (i.modifiers.command && i.key_pressed(Key::L)) || i.key_pressed(Key::Slash),
                )
            });
            if space {
                self.on_player_action(PlayerAction::TogglePause, status.state);
            }
            if back {
                actions.push(Action::Back);
            }
            if fwd {
                actions.push(Action::Forward);
            }
            if focus {
                self.search.focus();
            }
        }

        self.top_bar(ctx, &mut actions);

        let mut player_action = None;
        egui::TopBottomPanel::bottom("player")
            .exact_height(player_bar::BAR_HEIGHT)
            .frame(egui::Frame::new().fill(theme::PLAYER))
            .show(ctx, |ui| {
                let bar = BarState {
                    track: current.as_ref(),
                    loading,
                    shuffle,
                    repeat,
                    like: self.panel.info.ready().and_then(|i| i.like_status),
                    panel_open: self.panel.open,
                };
                player_action = player_bar::show(ui, &bar, &status, &mut self.player_ui, &mut self.thumbs);
            });

        let sidebar_idx = self.nav.current().route.sidebar_index();
        egui::SidePanel::left("sidebar")
            .resizable(false)
            .exact_width(if self.sidebar_open { sidebar::WIDTH_OPEN } else { sidebar::WIDTH_COLLAPSED })
            .frame(egui::Frame::new().fill(theme::SIDEBAR).inner_margin(egui::Margin::symmetric(8, 0)))
            .show(ctx, |ui| {
                sidebar::show(ui, self.sidebar_open, self.logged_in, sidebar_idx, &self.playlists, &mut actions)
            });

        if self.panel.open {
            egui::SidePanel::right("player-panel")
                .resizable(false)
                .exact_width(panel::WIDTH)
                .frame(egui::Frame::new().fill(theme::SIDEBAR).inner_margin(egui::Margin::symmetric(12, 0)))
                .show(ctx, |ui| {
                    let view = self.player.view().clone();
                    let playing = current.as_ref().map(|t| t.video_id.as_str());
                    panel::show(ui, &mut self.panel, &view, status.position, &mut self.thumbs, playing, &mut actions);
                });
        }

        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(theme::BG).inner_margin(egui::Margin { left: 32, right: 16, top: 0, bottom: 0 }))
            .show(ctx, |ui| {
                let playing = current.as_ref().map(|t| t.video_id.as_str());
                let mut cx =
                    pages::Ctx { thumbs: &mut self.thumbs, offline: &self.offline, playing, logged_in: self.logged_in };
                pages::show(ui, self.nav.current_mut(), &mut cx, &mut actions);
            });

        let login_action = login::show(ctx, &mut self.login, self.resolver.ytdlp_path().is_some());
        let dialog_action = match &mut self.dialog {
            Some(d) => dialogs::show(ctx, d, &self.playlists),
            None => None,
        };
        self.draw_toasts(ctx);

        // --- ações (depois de desenhar, sem conflitos de empréstimo) ---
        if let Some(a) = player_action {
            self.on_player_action(a, status.state);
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

        // Repaint reativo: a barra de progresso só atualiza enquanto toca e a
        // janela está visível. Minimizado = nenhum frame (0% GPU).
        let minimized = ctx.input(|i| i.viewport().minimized).unwrap_or(false);
        if minimized && !self.was_minimized {
            self.thumbs.clear();
            trim_working_set();
        }
        self.was_minimized = minimized;
        if !minimized && status.state == PlaybackState::Playing {
            let every = if self.player_ui.seek_preview.is_some() {
                16
            } else if self.panel.animating_lyrics() {
                // Destaque do verso atual acompanha a música.
                150
            } else {
                500
            };
            ctx.request_repaint_after(Duration::from_millis(every));
        }
        if self.offline.status().active.is_some() && !minimized {
            ctx.request_repaint_after(Duration::from_millis(1000));
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.player.engine().stop();
        if let Some(rt) = self.rt.take() {
            rt.shutdown_background();
        }
        paths::clean_audio_tmp();
    }
}
