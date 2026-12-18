//! UI headless (kittest) da fase 4: atalhos do teclado, menu unificado
//! (⋮ / clique direito), modal "Adicionar à playlist", timer de desligamento
//! no menu do player, Configurações e glifos dos novos ícones.

use std::time::Duration;

use eframe::egui::{self, vec2, Key, Modifiers};
use egui_kittest::kittest::Queryable;
use egui_kittest::Harness;

use super::actions::Action;
use super::app::Shortcuts;
use super::dialogs::{self, Dialog, DialogAction};
use super::player_bar::{self, BarState, PlayerAction, PlayerUi};
use super::thumbs::ThumbCache;
use super::widgets::{self, labels, RowExtra};
use crate::audio::controller::SleepTimer;
use crate::audio::engine::Status;
use crate::audio::queue::Repeat;
use crate::audio::PlaybackState;
use crate::models::{ArtistRef, BrowseTarget, Settings, Track};

fn thumbs() -> ThumbCache {
    let rt = Box::leak(Box::new(tokio::runtime::Builder::new_current_thread().build().unwrap()));
    let store = std::sync::Arc::new(crate::cache::store::Store::in_memory(1).unwrap());
    ThumbCache::new(reqwest::Client::new(), rt.handle().clone(), store)
}

/// Fontes/cores do app (uma vez por contexto; `theme::font_bold` exige a família "bold").
/// `false` no frame em que instala (as fontes só valem no frame seguinte).
fn themed(ctx: &egui::Context) -> bool {
    let id = egui::Id::unique("phase4-themed");
    if ctx.data(|d| d.get_temp::<bool>(id).unwrap_or(false)) {
        return true;
    }
    super::theme::install(ctx);
    ctx.data_mut(|d| d.insert_temp(id, true));
    false
}

fn track() -> Track {
    Track {
        video_id: "dQw4w9WgXcQ".into(),
        title: "Faixa de teste".into(),
        artist: "Artista A, Artista B".into(),
        album: Some("Álbum".into()),
        album_id: Some("MPREb_teste".into()),
        artists: vec![
            ArtistRef { name: "Artista A".into(), id: Some("UCaaaaaaaaaaaaaaaaaaaaaa".into()) },
            ArtistRef { name: "Artista B".into(), id: None },
        ],
        duration: Some(Duration::from_secs(200)),
        ..Default::default()
    }
}

// ---- atalhos ------------------------------------------------------------------

#[test]
fn keyboard_shortcuts() {
    let mut h = Harness::new_ui_state(
        |ui, seen: &mut Vec<Shortcuts>| {
            let ctx = &ui.ctx().clone();
            let s = ctx.input(Shortcuts::read);
            if s != Shortcuts::default() {
                seen.push(s);
            }
            egui::CentralPanel::default().show(ui, |_| {});
        },
        Vec::new(),
    );
    h.run();
    let mut press = |m: Modifiers, k: Key| {
        h.state_mut().clear();
        h.key_press_modifiers(m, k);
        h.run();
        h.state().first().map(|s| format!("{s:?}")).unwrap_or_default()
    };
    assert!(press(Modifiers::NONE, Key::Space).contains("toggle: true"));
    assert!(press(Modifiers::NONE, Key::ArrowLeft).contains("seek_ms: Some(-5000)"));
    assert!(press(Modifiers::NONE, Key::ArrowRight).contains("seek_ms: Some(5000)"));
    let alt = press(Modifiers::ALT, Key::ArrowLeft);
    assert!(alt.contains("back: true") && alt.contains("seek_ms: None"), "Alt+← navega, não pula: {alt}");
    assert!(press(Modifiers::SHIFT, Key::N).contains("next: true"));
    assert!(press(Modifiers::SHIFT, Key::P).contains("prev: true"));
    assert!(press(Modifiers::COMMAND, Key::F).contains("search: true"));
    let l = press(Modifiers::NONE, Key::L);
    assert!(l.contains("like: true") && l.contains("search: false"));
    let m = press(Modifiers::NONE, Key::M);
    assert!(m.contains("mute: true") && m.contains("mini: false"));
    let cm = press(Modifiers::COMMAND, Key::M);
    assert!(cm.contains("mini: true") && cm.contains("mute: false"));
}

// ---- menu unificado ---------------------------------------------------------------

struct RowState {
    thumbs: ThumbCache,
    track: Track,
    actions: Vec<Action>,
}

fn row_harness() -> Harness<'static, RowState> {
    let state = RowState { thumbs: thumbs(), track: track(), actions: Vec::new() };
    Harness::builder().with_size(vec2(900.0, 500.0)).build_ui_state(
        |ui, s: &mut RowState| {
            let ctx = &ui.ctx().clone();
            if !themed(ctx) {
                return;
            }
            egui::CentralPanel::default().show(ui, |ui| {
                let rect = egui::Rect::from_min_size(ui.cursor().min, vec2(860.0, widgets::TRACK_ROW_H));
                let (_, acts) = widgets::track_row(ui, rect, 0, &s.track, &mut s.thumbs, true, false, RowExtra::None, crate::ui::likes::RowLikes::NONE);
                s.actions.extend(acts);
            });
        },
        state,
    )
}

#[test]
fn track_kebab_menu_has_unified_items() {
    let mut h = row_harness();
    h.run();
    h.get_by_label(labels::MORE).click_accesskit();
    h.run();
    for l in [
        labels::RADIO,
        labels::PLAY_NEXT,
        labels::ENQUEUE,
        labels::ADD_TO_PLAYLIST,
        labels::GO_ALBUM,
        labels::GO_ARTIST,
        labels::DOWNLOAD,
        labels::COPY_LINK,
    ] {
        assert!(h.query_by_label(l).is_some(), "falta \"{l}\" no menu ⋮");
    }
    h.get_by_label(labels::COPY_LINK).click_accesskit();
    h.run();
    assert!(
        h.state().actions.iter().any(|a| matches!(a, Action::CopyLink(u) if u == "https://music.youtube.com/watch?v=dQw4w9WgXcQ")),
        "{:?}",
        h.state().actions
    );
}

#[test]
fn multiple_artists_open_a_submenu() {
    let mut h = row_harness();
    h.run();
    h.get_by_label(labels::MORE).click_accesskit();
    h.run();
    h.get_by_label(labels::GO_ARTIST).click_accesskit();
    h.run();
    h.get_by_label("Artista A").click_accesskit();
    h.run();
    assert!(
        h.state().actions.iter().any(|a| matches!(a, Action::Browse(t) if t.browse_id == "UCaaaaaaaaaaaaaaaaaaaaaa")),
        "artista com canal abre a página: {:?}",
        h.state().actions
    );
    // Sem canal: cai para a busca pelo nome.
    assert!(matches!(widgets::artist_action("Artista B", None), Action::Search { query, .. } if query == "Artista B"));
    // Um único artista: item direto (sem submenu).
    let single = Track { artists: vec![ArtistRef { name: "Solo".into(), id: Some("UCs".into()) }], ..track() };
    h.state_mut().track = single;
    h.state_mut().actions.clear();
    h.run();
    h.get_by_label(labels::MORE).click_accesskit();
    h.run();
    h.get_by_label(labels::GO_ARTIST).click_accesskit();
    h.run();
    assert!(h.state().actions.iter().any(|a| matches!(a, Action::Browse(t) if t.browse_id == "UCs")));
}

#[test]
fn go_to_album_uses_browse_id() {
    let mut h = row_harness();
    h.run();
    h.get_by_label(labels::MORE).click_accesskit();
    h.run();
    h.get_by_label(labels::GO_ALBUM).click_accesskit();
    h.run();
    assert!(h.state().actions.iter().any(|a| matches!(a, Action::Browse(t) if *t == BrowseTarget::new("MPREb_teste"))));
}

// ---- modal "Adicionar à playlist" -----------------------------------------------

struct DialogState {
    dialog: Dialog,
    playlists: Vec<(String, String)>,
    action: Option<DialogAction>,
}

fn dialog_harness(dialog: Dialog) -> Harness<'static, DialogState> {
    let playlists = vec![
        ("PLrock".to_owned(), "Rock clássico".to_owned()),
        ("PLjazz".to_owned(), "Jazz para estudar".to_owned()),
        ("PLroad".to_owned(), "Rock na estrada".to_owned()),
    ];
    let state = DialogState { dialog, playlists, action: None };
    Harness::builder().with_size(vec2(900.0, 800.0)).build_ui_state(
        |ui, s: &mut DialogState| {
            let ctx = &ui.ctx().clone();
            if !themed(ctx) {
                return;
            }
            if let Some(a) = dialogs::show(ctx, &mut s.dialog, &s.playlists, false) {
                s.action = Some(a);
            }
        },
        state,
    )
}

#[test]
fn add_to_playlist_filters_and_adds_all_ids() {
    let ids = vec!["aaaaaaaaaaa".to_owned(), "bbbbbbbbbbb".to_owned()];
    let mut h = dialog_harness(Dialog::AddTo {
        label: "Álbum (2 faixas)".into(),
        video_ids: ids.clone(),
        filter: String::new(),
        busy: false,
        error: None,
    });
    h.run();
    assert!(h.query_by_label("Jazz para estudar").is_some());
    if let Dialog::AddTo { filter, .. } = &mut h.state_mut().dialog {
        *filter = "rock".into();
    }
    h.run();
    assert!(h.query_by_label("Jazz para estudar").is_none(), "filtro esconde o que não casa");
    assert!(h.query_by_label("Rock na estrada").is_some());
    h.get_by_label("Rock na estrada").click_accesskit();
    h.run();
    match &h.state().action {
        Some(DialogAction::AddTo { playlist_id, video_ids }) => {
            assert_eq!(playlist_id, "PLroad");
            assert_eq!(video_ids, &ids, "todas as faixas do álbum");
        }
        _ => panic!("esperava AddTo"),
    }
    h.state_mut().action = None;
    h.get_by_label(dialogs::NEW_PLAYLIST).click_accesskit();
    h.run();
    assert!(matches!(&h.state().action, Some(DialogAction::NewPlaylistWith(v)) if *v == ids));
    assert_eq!(dialogs::filter_playlists(&h.state().playlists, "  JAZZ ").len(), 1, "sem diferenciar maiúsculas");
}

#[test]
fn settings_block_invalid_hotkeys() {
    let mut draft = Settings { global_hotkeys: true, ..Default::default() };
    draft.hotkeys.next = "ctrl+banana".into();
    let mut h = dialog_harness(Dialog::Settings { draft, storage: Default::default(), about: Default::default(), ytdlp: Default::default(), nightbot: Default::default(), themes: Vec::new(), system: Default::default(), tab: Default::default() });
    h.run();
    h.get_by_label(dialogs::SETTINGS_SAVE).click_accesskit();
    h.run();
    assert!(h.state().action.is_none(), "atalho inválido não salva");
    if let Dialog::Settings { draft, .. } = &mut h.state_mut().dialog {
        draft.hotkeys.next = "ctrl+alt+KeyN".into();
    }
    h.run();
    h.get_by_label(dialogs::SETTINGS_SAVE).click_accesskit();
    h.run();
    assert!(matches!(&h.state().action, Some(DialogAction::SaveSettings(s)) if s.hotkeys.next == "ctrl+alt+KeyN"));
}

#[test]
fn settings_update_ytdlp_button() {
    let panel = dialogs::YtdlpPanel { path: Some("C:/app/yt-dlp.exe".into()), version: Some("2026.11.23".into()), ..Default::default() };
    let mut h = dialog_harness(Dialog::Settings { draft: Settings::default(), storage: Default::default(), about: Default::default(), ytdlp: panel, nightbot: Default::default(), themes: Vec::new(), system: Default::default(), tab: Default::default() });
    h.run();
    h.get_by_role_and_label(egui::accesskit::Role::Tab, dialogs::SettingsTab::System.label()).click_accesskit();
    h.run();
    h.get_by_label("Versão 2026.11.23");
    h.get_by_label(dialogs::UPDATE_YTDLP).click_accesskit();
    h.run();
    assert!(matches!(h.state().action, Some(DialogAction::UpdateYtdlp)));
    // Atualizando: spinner no lugar do botão; depois, o resultado aparece na tela.
    if let Dialog::Settings { ytdlp, .. } = &mut h.state_mut().dialog {
        ytdlp.updating = true;
    }
    h.run_steps(2);
    assert!(h.query_by_label(dialogs::UPDATE_YTDLP).is_none(), "sem botão durante a atualização");
    h.get_by_label_contains("Atualizando o yt-dlp");
    if let Dialog::Settings { ytdlp, .. } = &mut h.state_mut().dialog {
        ytdlp.updating = false;
        ytdlp.result = Some((true, "yt-dlp is up to date (stable@2026.11.23)".into()));
    }
    h.run_steps(2);
    h.get_by_label_contains("up to date");
    h.get_by_label(dialogs::UPDATE_YTDLP);
}

// ---- barra do player: menu ⋮, timer, mini-player -------------------------------

struct BarHarness {
    thumbs: ThumbCache,
    ui: PlayerUi,
    track: Track,
    sleep: Option<SleepTimer>,
    action: Option<PlayerAction>,
}

fn bar_harness() -> Harness<'static, BarHarness> {
    let state = BarHarness { thumbs: thumbs(), ui: PlayerUi::default(), track: track(), sleep: None, action: None };
    Harness::builder().with_size(vec2(1300.0, 500.0)).build_ui_state(
        |ui, s: &mut BarHarness| {
            let ctx = &ui.ctx().clone();
            if !themed(ctx) {
                return;
            }
            egui::Panel::bottom("bar").exact_size(player_bar::BAR_HEIGHT).show(ui, |ui| {
                let bar = BarState {
                    track: Some(&s.track),
                    loading: false,
                    shuffle: false,
                    repeat: Repeat::Off,
                    like: None,
                    panel_open: false,
                    sleep: s.sleep,
                    resume_at: Some(Duration::from_secs(42)),
                    local: false,
                    speed: 1.0,
                    now_playing: false,
                    viz: None,
                    ducked: false,
                    immersive: false,
                    hide_switch: false,
                };
                let status = Status { state: PlaybackState::Stopped, track: 0, position: Duration::ZERO, duration: None };
                if let Some(a) = player_bar::show(ui, &bar, &status, &mut s.ui, &mut s.thumbs) {
                    s.action = Some(a);
                }
            });
        },
        state,
    )
}

#[test]
fn player_menu_sleep_timer_and_add_to_playlist() {
    let mut h = bar_harness();
    h.run();
    assert!(h.query_by_label_contains("0:42").is_some(), "posição restaurada aparece parada");
    h.get_by_label(labels::MORE).click_accesskit();
    h.run();
    h.get_by_label(player_bar::SLEEP_MENU).click_accesskit();
    h.run();
    h.get_by_label("15 minutos").click_accesskit();
    h.run();
    match h.state().action {
        Some(PlayerAction::Sleep(Some(SleepTimer::At(at)))) => {
            let left = at.saturating_duration_since(std::time::Instant::now());
            assert!(left > Duration::from_secs(14 * 60) && left <= Duration::from_secs(15 * 60));
        }
        _ => panic!("esperava o timer de 15 min"),
    }
    h.state_mut().action = None;
    h.get_by_label(labels::MORE).click_accesskit();
    h.run();
    h.get_by_label(labels::ADD_TO_PLAYLIST).click_accesskit();
    h.run();
    assert!(
        matches!(&h.state().action, Some(PlayerAction::Song(Action::OpenAddToPlaylist { video_ids, .. })) if video_ids == &["dQw4w9WgXcQ".to_owned()])
    );
    h.state_mut().action = None;
    h.state_mut().sleep = Some(SleepTimer::EndOfTrack);
    h.run();
    assert!(h.query_by_label("💤 fim da faixa").is_some(), "timer ativo aparece na barra");
    h.get_by_label(labels::MORE).click_accesskit();
    h.run();
    h.get_by_label(player_bar::MINI_PLAYER).click_accesskit();
    h.run();
    assert!(matches!(h.state().action, Some(PlayerAction::ToggleMini)));
}

// ---- fontes -----------------------------------------------------------------------

#[test]
fn new_icons_have_glyphs() {
    let ctx = egui::Context::default();
    super::theme::install(&ctx);
    ctx.run_ui(egui::RawInput::default(), |_| {}).textures_delta.clear();
    let icons = ["💿", "👤", "🔗", "💤", "🗕", "🗖", "📌", "📍", "💖", "⚠", "✖", "📻", "➕", "⬇", "☰", "▶", "⏮", "⏭", "⏸"];
    let missing: Vec<String> = ctx.fonts_mut(|f| {
        icons
            .iter()
            .flat_map(|i| i.chars())
            .filter(|&c| !f.has_glyph(&super::theme::font(16.0), c))
            .map(|c| format!("{c} (U+{:04X})", c as u32))
            .collect()
    });
    assert!(missing.is_empty(), "sem glifo: {missing:?}");
}
