//! UI headless (kittest) da v1.5: opções novas das Configurações (pausar ao
//! desconectar a saída, crossfade até 12 s e em playlists, impedir suspensão),
//! "Não gostei" no menu ⋮ (busca e fila), avaliação e faixas anteriores
//! recolhíveis na aba A seguir e links colados na barra de busca.
//!
//! `cargo test v15_ -- --nocapture`

use std::time::Duration;

use eframe::egui::{self, vec2};
use egui::accesskit::Role;
use egui_kittest::kittest::{NodeT, Queryable};
use egui_kittest::Harness;

use super::actions::Action;
use super::dialogs::{self, Dialog, DialogAction, NightbotPanel, SettingsTab};
use super::likes::{self, Likes, RowLikes};
use super::queue::{self, QueueLikes, QueueUi};
use super::search_bar::{SearchBar, SearchEvent};
use super::thumbs::ThumbCache;
use super::widgets::{self, labels};
use crate::audio::controller::PlayerView;
use crate::models::{ItemKind, LikeStatus, MediaItem, Settings, Track, MAX_CROSSFADE_SECS};
use crate::util::validate::MusicLink;

fn themed(ctx: &egui::Context) -> bool {
    let id = egui::Id::unique("v15-themed");
    if ctx.data(|d| d.get_temp::<bool>(id).unwrap_or(false)) {
        return true;
    }
    super::theme::install(ctx);
    ctx.data_mut(|d| d.insert_temp(id, true));
    false
}

fn thumbs() -> ThumbCache {
    let rt = Box::leak(Box::new(tokio::runtime::Builder::new_current_thread().build().unwrap()));
    let store = std::sync::Arc::new(crate::cache::store::Store::in_memory(1).unwrap());
    ThumbCache::new(reqwest::Client::new(), rt.handle().clone(), store)
}

fn track(id: &str, title: &str) -> Track {
    Track { video_id: id.into(), title: title.into(), artist: "Artista".into(), duration: Some(Duration::from_secs(200)), ..Default::default() }
}

// ---------------------------------------------------------------------------
// Configurações
// ---------------------------------------------------------------------------

struct DialogState {
    dialog: Dialog,
    action: Option<DialogAction>,
}

fn settings(draft: Settings) -> Harness<'static, DialogState> {
    let dialog = Dialog::Settings {
        draft,
        storage: Default::default(),
        about: Default::default(),
        ytdlp: Default::default(),
        nightbot: NightbotPanel::new(None, 0),
        themes: Vec::new(),
        system: Default::default(),
        tab: SettingsTab::General,
    };
    Harness::builder().with_size(vec2(1280.0, 800.0)).build_ui_state(
        |ui, s: &mut DialogState| {
            let ctx = &ui.ctx().clone();
            if !themed(ctx) {
                return;
            }
            if let Some(a) = dialogs::show(ctx, &mut s.dialog, &[], false) {
                s.action = Some(a);
            }
        },
        DialogState { dialog, action: None },
    )
}

fn open_tab(h: &mut Harness<'_, DialogState>, tab: SettingsTab) {
    h.get_by_role_and_label(Role::Tab, tab.label()).click_accesskit();
    h.run_steps(2);
}

fn saved(h: &mut Harness<'_, DialogState>) -> Settings {
    h.get_by_label(dialogs::SETTINGS_SAVE).click_accesskit();
    h.run_steps(2);
    match h.state_mut().action.take() {
        Some(DialogAction::SaveSettings(s)) => *s,
        _ => panic!("esperava salvar as Configurações"),
    }
}

/// As três opções novas aparecem nas abas certas, começam desligadas e salvam.
#[test]
fn v15_settings_new_options_save() {
    let d = Settings::default();
    assert!(!d.pause_on_device_loss && !d.crossfade_playlists && !d.keep_awake, "desligadas por padrão");
    let mut h = settings(Settings { audio_device: "Fone de ouvido (Bluetooth)".into(), crossfade_secs: 12, ..Default::default() });
    h.run_steps(2);
    h.get_by_label(dialogs::KEEP_AWAKE).click_accesskit();
    h.run_steps(2);
    open_tab(&mut h, SettingsTab::Playback);
    assert!(h.query_by_label_contains("12 s").is_some(), "crossfade mostra até 12 s");
    h.get_by_label(dialogs::CROSSFADE_PLAYLISTS).click_accesskit();
    h.run_steps(2);
    open_tab(&mut h, SettingsTab::Audio);
    h.get_by_label(dialogs::PAUSE_ON_DEVICE_LOSS).click_accesskit();
    h.run_steps(2);
    let s = saved(&mut h);
    assert!(s.keep_awake && s.crossfade_playlists && s.pause_on_device_loss, "{s:?}");
    assert_eq!(s.crossfade_secs, MAX_CROSSFADE_SECS);
}

/// Sem crossfade, a opção das playlists fica desabilitada; com o "padrão do
/// sistema" como saída, "pausar se desconectar" também (não há o que perder).
#[test]
fn v15_settings_dependent_options_are_disabled() {
    let mut h = settings(Settings::default());
    h.run_steps(2);
    open_tab(&mut h, SettingsTab::Playback);
    assert!(h.get_by_label(dialogs::CROSSFADE_PLAYLISTS).accesskit_node().is_disabled(), "crossfade desligado");
    open_tab(&mut h, SettingsTab::Audio);
    assert!(h.get_by_label(dialogs::PAUSE_ON_DEVICE_LOSS).accesskit_node().is_disabled(), "saída = padrão do sistema");
}

// ---------------------------------------------------------------------------
// Fila: faixas anteriores, avaliação e "Não gostei"
// ---------------------------------------------------------------------------

struct QueueState {
    view: PlayerView,
    st: QueueUi,
    thumbs: ThumbCache,
    likes: Likes,
    logged_in: bool,
    /// Avaliação da faixa atual trazida pelo `next`.
    current_like: Option<(String, LikeStatus)>,
    out: Vec<Action>,
}

fn queue_harness(tracks: Vec<Track>, index: usize) -> Harness<'static, QueueState> {
    let mut view = PlayerView::default();
    view.queue.set(tracks, Some(index));
    Harness::builder().with_size(vec2(400.0, 900.0)).build_ui_state(
        |ui, s: &mut QueueState| {
            let ctx = &ui.ctx().clone();
            if !themed(ctx) {
                return;
            }
            egui::CentralPanel::default().show(ui, |ui| {
                let rows = RowLikes::new(&s.likes, s.logged_in);
                let current = s.current_like.as_ref().map(|(id, l)| (id.as_str(), *l));
                queue::show(ui, &s.view, &mut s.st, &mut s.thumbs, None, QueueLikes { rows, current }, &mut s.out);
            });
        },
        QueueState {
            view,
            st: QueueUi::default(),
            thumbs: thumbs(),
            likes: Likes::default(),
            logged_in: true,
            current_like: None,
            out: Vec::new(),
        },
    )
}

fn row_label(t: &str) -> String {
    format!("{t} — Artista")
}

/// "Mostrar N faixas anteriores": fechado por padrão; aberto, as que já tocaram
/// voltam (clicar toca de novo) e o cabeçalho vira "Ocultar".
#[test]
fn v15_queue_previous_tracks_are_collapsible() {
    let tracks: Vec<Track> = (0..5).map(|i| track(&format!("v{i:010}"), &format!("Faixa {i}"))).collect();
    let mut h = queue_harness(tracks, 2);
    h.run_steps(2);
    assert!(h.query_by_label(&row_label("Faixa 0")).is_none() && h.query_by_label(&row_label("Faixa 1")).is_none(), "fechado por padrão");
    assert!(h.query_by_label(&row_label("Faixa 2")).is_some(), "a atual aparece");
    let closed = queue::previous_label(2, false);
    assert_eq!(closed, "⏮  Mostrar 2 faixas anteriores");
    h.get_by_label(&closed).click_accesskit();
    h.run_steps(3);
    assert!(h.state().st.show_previous);
    assert!(h.query_by_label(&queue::previous_label(2, true)).is_some(), "o cabeçalho vira Ocultar");
    let (l0, l2) = (row_label("Faixa 0"), row_label("Faixa 2"));
    let first = h.get_by_label(&l0);
    assert!(first.rect().top() < h.get_by_label(&l2).rect().top(), "anteriores acima da atual");
    first.click_accesskit();
    h.run_steps(2);
    assert!(h.state().out.iter().any(|a| matches!(a, Action::PlayIndex(0))), "{:?}", h.state().out);
    // Fechar de novo esconde.
    h.get_by_label(&queue::previous_label(2, true)).click_accesskit();
    h.run_steps(3);
    assert!(h.query_by_label(&row_label("Faixa 0")).is_none());
    // Fila no começo: nada de cabeçalho.
    let mut h = queue_harness(vec![track("a0000000000", "Só")], 0);
    h.run_steps(2);
    assert!(h.query_by_label_contains("faixa anterior").is_none() && h.query_by_label_contains("faixas anteriores").is_none());
    assert_eq!(queue::previous_label(1, false), "⏮  Mostrar 1 faixa anterior");
}

/// Avaliação na fila: a da sessão (clicada agora), a que veio na linha e a da
/// faixa atual lida no `next` aparecem como polegar cheio; "Não gostei" do menu
/// de contexto da fila pede a avaliação negativa.
#[test]
fn v15_queue_shows_likes_and_dislike_menu() {
    let mut liked_row = track("b0000000000", "Da página");
    liked_row.like = Some(LikeStatus::Like);
    let tracks = vec![track("a0000000000", "Atual"), liked_row, track("c0000000000", "Curtida agora"), track("d0000000000", "Neutra")];
    let mut h = queue_harness(tracks, 0);
    h.state_mut().likes.set("c0000000000", LikeStatus::Like);
    h.state_mut().current_like = Some(("a0000000000".into(), LikeStatus::Like));
    h.run_steps(2);
    assert_eq!(h.query_all_by_label(likes::label(true)).count(), 3, "next + linha + sessão");
    // Sessão vence a linha: "Remover Gostei" da página desfeito agora.
    h.state_mut().likes.set("b0000000000", LikeStatus::Indifferent);
    h.run_steps(2);
    assert_eq!(h.query_all_by_label(likes::label(true)).count(), 2);

    h.get_by_label(&row_label("Neutra")).click_secondary();
    h.run_steps(3);
    h.get_by_label(labels::DISLIKE).click_accesskit();
    h.run_steps(2);
    assert!(
        h.state().out.iter().any(|a| matches!(a, Action::SetLike { video_id, status: LikeStatus::Dislike } if video_id == "d0000000000")),
        "{:?}",
        h.state().out
    );
}

// ---------------------------------------------------------------------------
// "Não gostei" no menu ⋮ dos resultados de busca
// ---------------------------------------------------------------------------

struct RowState {
    item: MediaItem,
    likes: Likes,
    logged_in: bool,
    thumbs: ThumbCache,
    out: Vec<Action>,
}

fn song_item(id: &str) -> MediaItem {
    MediaItem {
        title: "Resultado".into(),
        subtitle: "Música • Artista".into(),
        artists: "Artista".into(),
        thumbnail: None,
        kind: ItemKind::Song,
        video_id: Some(id.into()),
        browse: None,
        play: None,
        explicit: false,
        color: None,
        artist_refs: Vec::new(),
        album_id: None,
        like: None,
    }
}

fn row_harness(logged_in: bool) -> Harness<'static, RowState> {
    Harness::builder().with_size(vec2(700.0, 500.0)).build_ui_state(
        |ui, s: &mut RowState| {
            let ctx = &ui.ctx().clone();
            if !themed(ctx) {
                return;
            }
            egui::CentralPanel::default().show(ui, |ui| {
                let rows = RowLikes::new(&s.likes, s.logged_in);
                widgets::list_row(ui, &s.item, &mut s.thumbs, None, 600.0, rows, &mut s.out);
            });
        },
        RowState { item: song_item("dQw4w9WgXcQ"), likes: Likes::default(), logged_in, thumbs: thumbs(), out: Vec::new() },
    )
}

fn pick_from_menu(h: &mut Harness<'static, RowState>, label: &str) -> Option<Action> {
    h.state_mut().out.clear();
    h.get_by_label(labels::MORE).click_accesskit();
    h.run_steps(2);
    h.query_by_label(label)?.click_accesskit();
    h.run_steps(2);
    h.state().out.last().cloned()
}

#[test]
fn v15_search_result_menu_dislike_toggles() {
    let mut h = row_harness(true);
    h.run_steps(2);
    let a = pick_from_menu(&mut h, labels::DISLIKE);
    assert!(matches!(a, Some(Action::SetLike { status: LikeStatus::Dislike, .. })), "{a:?}");
    // Avaliado nesta sessão: o menu oferece desfazer.
    h.state_mut().likes.set("dQw4w9WgXcQ", LikeStatus::Dislike);
    h.run_steps(2);
    let a = pick_from_menu(&mut h, labels::UNDISLIKE);
    assert!(matches!(a, Some(Action::SetLike { status: LikeStatus::Indifferent, .. })), "{a:?}");
    // Visitante: sem o item (a mutação exige login).
    let mut h = row_harness(false);
    h.run_steps(2);
    assert!(pick_from_menu(&mut h, labels::DISLIKE).is_none());
}

// ---------------------------------------------------------------------------
// Links colados na busca
// ---------------------------------------------------------------------------

struct SearchState {
    bar: SearchBar,
    thumbs: ThumbCache,
    events: Vec<SearchEvent>,
}

fn search_harness() -> Harness<'static, SearchState> {
    Harness::builder().with_size(vec2(700.0, 300.0)).build_ui_state(
        |ui, s: &mut SearchState| {
            let ctx = &ui.ctx().clone();
            if !themed(ctx) {
                return;
            }
            egui::CentralPanel::default().show(ui, |ui| {
                let ev = s.bar.show(ui, 500.0, &mut s.thumbs);
                s.events.extend(ev);
            });
        },
        SearchState { bar: SearchBar::default(), thumbs: thumbs(), events: Vec::new() },
    )
}

fn links(h: &Harness<'_, SearchState>) -> Vec<MusicLink> {
    h.state().events.iter().filter_map(|e| if let SearchEvent::Link(l) = e { Some(l.clone()) } else { None }).collect()
}

/// Colar um link abre direto (sem esperar o Enter nem buscar sugestões); colar
/// texto comum continua sendo busca.
#[test]
fn v15_search_paste_link_opens_directly() {
    let mut h = search_harness();
    h.run_steps(2);
    h.get_by_role(Role::TextInput).focus();
    h.run_steps(2);
    h.event(egui::Event::Paste("https://music.youtube.com/watch?v=dQw4w9WgXcQ&list=PL4fGSI1pDJn4Gs2meaJRo9O8PNYvhjHIg".into()));
    h.run_steps(2);
    assert_eq!(
        links(&h),
        [MusicLink::Track { video_id: "dQw4w9WgXcQ".into(), playlist_id: Some("PL4fGSI1pDJn4Gs2meaJRo9O8PNYvhjHIg".into()) }]
    );
    // Depois do debounce, nada de sugestões para a URL.
    std::thread::sleep(super::search_bar::DEBOUNCE + Duration::from_millis(50));
    h.run_steps(2);
    assert!(!h.state().events.iter().any(|e| matches!(e, SearchEvent::FetchSuggestions(_))), "URL não vira consulta");

    let mut h = search_harness();
    h.run_steps(2);
    h.get_by_role(Role::TextInput).focus();
    h.run_steps(2);
    h.event(egui::Event::Paste("never gonna give you up".into()));
    h.run_steps(2);
    assert!(links(&h).is_empty(), "texto comum não é link");
    h.event(egui::Event::Paste(" youtu.be/dQw4w9WgXcQ".into()));
    h.run_steps(2);
    assert!(links(&h).is_empty(), "o texto inteiro não é um link: segue como busca");
}

/// O que cada link vira no app: música dentro de coleção toca a coleção a partir
/// dela; álbum/mix tocam; playlist e álbum/artista por `browse` abrem a página;
/// música avulsa busca os metadados primeiro.
#[test]
fn v15_link_actions() {
    use super::app::link_action;
    use crate::models::PlayTarget;
    let t = |v: &str, l: Option<&str>| MusicLink::Track { video_id: v.into(), playlist_id: l.map(Into::into) };
    assert!(link_action(&t("dQw4w9WgXcQ", None)).is_none(), "metadados pelo next antes de tocar");
    assert!(matches!(
        link_action(&t("dQw4w9WgXcQ", Some("PLx"))),
        Some(Action::PlayTarget(PlayTarget { video_id: Some(v), playlist_id: Some(p), .. })) if v == "dQw4w9WgXcQ" && p == "PLx"
    ));
    assert!(matches!(
        link_action(&MusicLink::Playlist("OLAK5uy_abc".into())),
        Some(Action::PlayTarget(PlayTarget { video_id: None, playlist_id: Some(p), .. })) if p == "OLAK5uy_abc"
    ));
    assert!(matches!(link_action(&MusicLink::Playlist("RDCLAK5uy_x".into())), Some(Action::PlayTarget(_))));
    assert!(matches!(link_action(&MusicLink::Playlist("PLabc".into())), Some(Action::Browse(b)) if b.browse_id == "VLPLabc"));
    assert!(matches!(link_action(&MusicLink::Browse("MPREb_x".into())), Some(Action::Browse(b)) if b.browse_id == "MPREb_x"));
    assert!(matches!(link_action(&MusicLink::Artist("UCx".into())), Some(Action::Browse(b)) if b.browse_id == "UCx"));

    // Metadados da música avulsa: a faixa certa do `next` vira o item tocável.
    let mut wq = crate::models::WatchQueue { playlist_id: Some("RDAMVMdQw4w9WgXcQ".into()), ..Default::default() };
    wq.tracks = vec![track("xxxxxxxxxxx", "Outra"), track("dQw4w9WgXcQ", "Never Gonna Give You Up")];
    let item = super::app::link_item("dQw4w9WgXcQ", wq.clone()).unwrap();
    assert_eq!((item.title.as_str(), item.kind), ("Never Gonna Give You Up", ItemKind::Song));
    assert_eq!(item.play.unwrap().playlist_id.as_deref(), Some("RDAMVMdQw4w9WgXcQ"), "rádio só se a reprodução automática quiser");
    assert!(super::app::link_item("zzzzzzzzzzz", wq).is_err(), "indisponível");
}
