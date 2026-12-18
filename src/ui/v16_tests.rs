//! UI headless (kittest) da v1.6 por componente: tela Tocando agora (clique no
//! verso pula para o tempo com o ajuste de sincronia, botões −0,5/+0,5/Zerar),
//! aba Letras com o mesmo ajuste, paleta de comandos (busca, setas, Enter, Esc),
//! seletor de velocidade no ⋮ do player e a aba Envios (parser da biblioteca).
//! O app inteiro (Ctrl+K, F, tema Claro, arquivo local) fica em `v16_app_tests`.
//!
//! `cargo test v16_ -- --nocapture`

use std::time::Duration;

use eframe::egui::{self, vec2, Key, Modifiers};
use egui_kittest::kittest::{NodeT, Queryable};
use egui_kittest::Harness;

use super::actions::{Action, PlayerControl};
use super::lyrics_view;
use super::now_playing::{self, NowPlayingUi};
use super::palette::{self, PaletteUi};
use super::panel::Load;
use super::thumbs::ThumbCache;
use crate::models::{LyricLine, Lyrics, Track};

fn themed(ctx: &egui::Context) -> bool {
    let id = egui::Id::unique("v16-themed");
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

fn synced() -> Lyrics {
    let l = |ms, t: &str| LyricLine { start_ms: Some(ms), text: t.into() };
    Lyrics::new(vec![l(1_000, "Primeiro verso"), l(5_000, "Segundo verso"), l(9_000, "Terceiro verso"), l(14_000, "Quarto verso")], "Fonte: LRCLIB")
}

// ---------------------------------------------------------------------------
// Tela Tocando agora
// ---------------------------------------------------------------------------

struct NpState {
    np: NowPlayingUi,
    thumbs: ThumbCache,
    track: Track,
    lyrics: Load<Option<Lyrics>>,
    offset: i32,
    position: Duration,
    actions: Vec<Action>,
}

fn np_harness(w: f32, h: f32) -> Harness<'static, NpState> {
    let track = Track {
        video_id: "aaaaaaaaaaa".into(),
        title: "Canção para cantar junto".into(),
        artist: "Banda".into(),
        album: Some("Ao Vivo".into()),
        duration: Some(Duration::from_secs(200)),
        ..Default::default()
    };
    let state = NpState {
        np: {
            let mut np = NowPlayingUi::default();
            np.open = true;
            np
        },
        thumbs: thumbs(),
        track,
        lyrics: Load::Ready(Some(synced())),
        offset: 0,
        position: Duration::from_millis(5_200),
        actions: Vec::new(),
    };
    Harness::builder().with_size(vec2(w, h)).build_ui_state(
        |ui, s: &mut NpState| {
            if !themed(&ui.ctx().clone()) {
                return;
            }
            egui::CentralPanel::default().show(ui, |ui| {
                let view = now_playing::View {
                    track: Some(&s.track),
                    lyrics: &s.lyrics,
                    position: s.position,
                    offset_ms: s.offset,
                    speed: 1.5,
                    viz: Some(&[0.2, 0.8, 0.5]),
                    prefs: Default::default(),
                    alts: &Default::default(),
                    transport: None,
                    video: Default::default(),
                };
                now_playing::show(ui, &mut s.np, view, &mut |_, _, _, _| {}, &mut s.thumbs, &mut s.actions);
            });
        },
        state,
    )
}

#[test]
fn v16_now_playing_line_click_seeks_with_offset_and_sync_buttons() {
    for (w, h) in [(1280.0, 720.0), (900.0, 480.0)] {
        let mut hs = np_harness(w, h);
        hs.run_steps(3);
        // Cabeçalho, título e a velocidade diferente de 1×.
        hs.get_by_label(now_playing::CLOSE);
        hs.get_by_label("Canção para cantar junto");
        hs.get_by_label("Velocidade 1,5×");
        // Clique num verso: pula para o tempo dele.
        hs.get_by_label("Terceiro verso").click_accesskit();
        hs.run_steps(2);
        assert!(
            hs.state().actions.iter().any(|a| matches!(a, Action::SeekTo(d) if *d == Duration::from_millis(9_000))),
            "{w}x{h}: {:?}",
            hs.state().actions
        );
        // Com +1,5 s de ajuste, o mesmo verso leva a 10,5 s.
        hs.state_mut().offset = 1_500;
        hs.state_mut().actions.clear();
        hs.run_steps(2);
        hs.get_by_label("Terceiro verso").click_accesskit();
        hs.run_steps(2);
        assert!(hs.state().actions.iter().any(|a| matches!(a, Action::SeekTo(d) if *d == Duration::from_millis(10_500))));
        hs.get_by_label(lyrics_view::ADJUST).click_accesskit();
        hs.run_steps(3);
        hs.get_by_label("Sincronia: +1,5 s");
        // Botões de sincronia.
        hs.state_mut().actions.clear();
        hs.get_by_label(lyrics_view::SYNC_LATER).click_accesskit();
        hs.get_by_label(lyrics_view::SYNC_EARLIER).click_accesskit();
        hs.get_by_label(lyrics_view::SYNC_RESET).click_accesskit();
        hs.run_steps(2);
        let offs: Vec<i32> = hs.state().actions.iter().filter_map(|a| if let Action::LyricsOffset(d) = a { Some(*d) } else { None }).collect();
        assert_eq!(offs, [500, -500, 0], "{w}x{h}");
        // Fechar.
        hs.state_mut().actions.clear();
        hs.get_by_label(now_playing::CLOSE).click_accesskit();
        hs.run_steps(1);
        assert!(hs.state().actions.iter().any(|a| matches!(a, Action::NowPlaying(Some(false)))));
    }
}

#[test]
fn v16_now_playing_zero_offset_disables_reset_and_handles_missing_lyrics() {
    let mut hs = np_harness(1280.0, 720.0);
    hs.run_steps(3);
    hs.get_by_label(lyrics_view::ADJUST).click_accesskit();
    hs.run_steps(3);
    assert!(hs.get_by_label(lyrics_view::SYNC_RESET).accesskit_node().is_disabled(), "sem ajuste, nada a zerar");
    hs.state_mut().lyrics = Load::Ready(None);
    hs.run_steps(2);
    hs.get_by_label("Letra indisponível para esta faixa");
    // Letra sem tempo: sem botões de sincronia, versos não clicáveis.
    hs.state_mut().lyrics = Load::Ready(Some(Lyrics::new(vec![LyricLine { start_ms: None, text: "Linha solta".into() }], "x")));
    hs.run_steps(2);
    hs.get_by_label("Linha solta");
    hs.get_by_label(lyrics_view::ADJUST).click_accesskit();
    hs.run_steps(3);
    assert!(hs.query_by_label(lyrics_view::SYNC_LATER).is_none() && hs.query_by_label(lyrics_view::LARGER).is_some());
}

// ---------------------------------------------------------------------------
// Aba Letras do painel com o ajuste
// ---------------------------------------------------------------------------

struct PanelHarness {
    panel: super::panel::PanelState,
    view: crate::audio::controller::PlayerView,
    thumbs: ThumbCache,
    offset: i32,
    actions: Vec<Action>,
}

#[test]
fn v16_panel_lyrics_tab_uses_the_sync_offset() {
    let mut q = crate::audio::queue::Queue::default();
    q.set(vec![Track { video_id: "aaaaaaaaaaa".into(), title: "T".into(), ..Default::default() }], Some(0));
    let mut panel = super::panel::PanelState::default();
    panel.open = true;
    panel.tab = super::panel::PanelTab::Lyrics;
    panel.reset_for(Some("aaaaaaaaaaa".into()));
    panel.info = Load::Ready(Default::default());
    panel.lyrics = Load::Ready(Some(synced()));
    let state = PanelHarness { panel, view: crate::audio::controller::PlayerView { queue: q, ..Default::default() }, thumbs: thumbs(), offset: -2_000, actions: Vec::new() };
    let mut h = Harness::builder().with_size(vec2(super::panel::WIDTH, 700.0)).build_ui_state(
        |ui, s: &mut PanelHarness| {
            if !themed(&ui.ctx().clone()) {
                return;
            }
            egui::CentralPanel::default().show(ui, |ui| {
                super::panel::show(ui, &mut s.panel, &s.view, Duration::from_millis(6_000), s.offset, Default::default(), &mut s.thumbs, None, super::likes::RowLikes::NONE, &mut s.actions);
            });
        },
        state,
    );
    h.run_steps(3);
    h.get_by_label(lyrics_view::ADJUST).click_accesskit();
    h.run_steps(3);
    h.get_by_label("Sincronia: −2,0 s");
    h.get_by_label("Segundo verso").click_accesskit();
    h.run_steps(2);
    assert!(h.state().actions.iter().any(|a| matches!(a, Action::SeekTo(d) if *d == Duration::from_millis(3_000))), "{:?}", h.state().actions);
    h.get_by_label(lyrics_view::SYNC_LATER).click_accesskit();
    h.run_steps(2);
    assert!(h.state().actions.iter().any(|a| matches!(a, Action::LyricsOffset(500))));
    // Letra visível na tela imersiva também pede carregamento/animação, sem a aba.
    let mut p = super::panel::PanelState::default();
    p.reset_for(Some("x".into()));
    p.info = Load::Ready(Default::default());
    assert!(!p.wants_lyrics());
    p.immersive = true;
    assert!(p.wants_lyrics());
}

// ---------------------------------------------------------------------------
// Paleta de comandos
// ---------------------------------------------------------------------------

struct PalState {
    pal: PaletteUi,
    picked: Vec<Action>,
}

fn palette_harness() -> Harness<'static, PalState> {
    let settings = crate::models::Settings::default();
    let playlists = vec![("PLrock".to_owned(), "Rock Nacional".to_owned()), ("PLpod".to_owned(), "Podcasts de Tecnologia".to_owned())];
    let themes: Vec<(String, String)> = super::theme::presets().iter().map(|(id, n, _)| (id.to_string(), n.to_string())).collect();
    let devices = vec!["Fone de ouvido (Bluetooth)".to_owned()];
    let cmds = palette::commands(&palette::Ctx {
        settings: &settings,
        playlists: &playlists,
        devices: &devices,
        themes: &themes,
        speed: 1.0,
        has_track: true,
        logged_in: true,
        now_playing_open: false,
        ducked: false,
        can_undo: false,
        inspector_open: false,
    });
    let mut pal = PaletteUi::default();
    pal.open_with(cmds);
    Harness::builder().with_size(vec2(1280.0, 720.0)).build_ui_state(
        |ui, s: &mut PalState| {
            let ctx = ui.ctx().clone();
            if !themed(&ctx) {
                return;
            }
            if let Some(a) = palette::show(&ctx, &mut s.pal) {
                s.picked.push(a);
            }
        },
        PalState { pal, picked: Vec::new() },
    )
}

#[test]
fn v16_palette_types_filters_arrows_and_enter() {
    let mut h = palette_harness();
    h.run_steps(3);
    h.get_by_label(palette::TITLE);
    // O campo já vem com o foco: digitar filtra na hora.
    h.event(egui::Event::Text("velocidade 1,5".into()));
    h.run_steps(2);
    assert_eq!(h.state().pal.query, "velocidade 1,5");
    h.get_by_label("Velocidade 1,5×");
    assert!(h.query_by_label("Velocidade 2×").is_none(), "filtrado");
    h.key_press(Key::Enter);
    h.run_steps(1);
    assert!(matches!(h.state().picked.as_slice(), [Action::SetSpeed(s)] if (*s - 1.5).abs() < 1e-6), "{:?}", h.state().picked);
    assert!(!h.state().pal.open, "executar fecha a paleta");
}

#[test]
fn v16_palette_arrows_move_selection_and_esc_closes() {
    let mut h = palette_harness();
    h.run_steps(3);
    h.event(egui::Event::Text("playlist".into()));
    h.run_steps(1);
    h.key_press(Key::ArrowDown);
    h.run_steps(1);
    h.key_press(Key::Enter);
    h.run_steps(1);
    let target = match h.state().picked.first() {
        Some(Action::Navigate(super::router::Route::Browse(b))) => b.browse_id.clone(),
        other => panic!("esperava abrir uma playlist: {other:?}"),
    };
    assert_eq!(target, "VLPLpod", "↓ escolheu a 2ª playlist");

    let mut h = palette_harness();
    h.run_steps(3);
    h.event(egui::Event::Text("proxima".into()));
    h.run_steps(1);
    h.get_by_label("Próxima faixa").click_accesskit();
    h.run_steps(1);
    assert!(matches!(h.state().picked.as_slice(), [Action::Player(PlayerControl::Next)]));

    let mut h = palette_harness();
    h.run_steps(3);
    h.key_press(Key::Escape);
    h.run_steps(2);
    assert!(!h.state().pal.open && h.state().picked.is_empty(), "Esc fecha sem executar");
    let _ = Modifiers::NONE;
}

// ---------------------------------------------------------------------------
// Velocidade no ⋮ da barra do player
// ---------------------------------------------------------------------------

#[test]
fn v16_speed_menu_lists_all_speeds() {
    use super::player_bar;
    struct S {
        pick: Option<f32>,
    }
    let mut h = Harness::builder().with_size(vec2(400.0, 500.0)).build_ui_state(
        |ui, s: &mut S| {
            if !themed(&ui.ctx().clone()) {
                return;
            }
            egui::CentralPanel::default().show(ui, |ui| player_bar::speed_menu(ui, 1.25, &mut s.pick));
        },
        S { pick: None },
    );
    h.run_steps(3);
    h.get_by_label("⏩  Velocidade (1,25×)").click_accesskit();
    h.run_steps(3);
    for s in crate::models::PLAYBACK_SPEEDS {
        let label = if s == 1.0 { "1× (normal)".to_owned() } else { crate::models::speed_label(s) };
        h.get_by_label(&label);
    }
    h.get_by_label("2×").click_accesskit();
    h.run_steps(2);
    assert_eq!(h.state().pick, Some(2.0));
}

// ---------------------------------------------------------------------------
// Envios (uploads) na biblioteca
// ---------------------------------------------------------------------------

#[test]
fn v16_uploads_library_page_parses_private_tracks() {
    let row = |vid: &str, title: &str| {
        serde_json::json!({"musicResponsiveListItemRenderer": {
            "thumbnail": {"musicThumbnailRenderer": {"thumbnail": {"thumbnails": [{"url": "https://lh3.googleusercontent.com/abc=w60-h60-l90-rj", "width": 60, "height": 60}]}}},
            "overlay": {"musicItemThumbnailOverlayRenderer": {"content": {"musicPlayButtonRenderer": {"playNavigationEndpoint": {"watchEndpoint": {
                "videoId": vid,
                "watchEndpointMusicSupportedConfigs": {"watchEndpointMusicConfig": {"musicVideoType": "MUSIC_VIDEO_TYPE_PRIVATELY_OWNED_TRACK"}}}}}}}},
            "flexColumns": [
                {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": title}]}}},
                {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Eu Mesmo", "navigationEndpoint": {"browseEndpoint": {"browseId": "FEmusic_library_privately_owned_artist_detaila_po_x", "browseEndpointContextSupportedConfigs": {"browseEndpointContextMusicConfig": {"pageType": "MUSIC_PAGE_TYPE_LIBRARY_ARTIST"}}}}}]}}},
                {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Demo 2026"}]}}}
            ],
            "fixedColumns": [{"musicResponsiveListItemFixedColumnRenderer": {"text": {"runs": [{"text": "3:21"}]}}}],
            "playlistItemData": {"videoId": vid}
        }})
    };
    let page = serde_json::json!({"contents": {"singleColumnBrowseResultsRenderer": {"tabs": [{"tabRenderer": {"content": {"sectionListRenderer": {"contents": [
        {"itemSectionRenderer": {"contents": [{"musicShelfRenderer": {"contents": [row("Ab1Cd2Ef3Gh", "Minha Gravação"), row("Zz9Yy8Xx7Ww", "Ensaio")]}}]}}
    ]}}}}]}}});
    let p = crate::api::innertube::parser::parse_page(&page).expect("página de envios");
    let items: Vec<_> = p.sections.iter().flat_map(|s| s.items.iter()).collect();
    assert_eq!(items.len(), 2, "{:?}", p.sections);
    assert_eq!(items[0].title, "Minha Gravação");
    assert_eq!(items[0].video_id.as_deref(), Some("Ab1Cd2Ef3Gh"));
    assert_eq!(items[0].kind, crate::models::ItemKind::Song, "envio toca como música");
    assert!(p.sections.iter().all(|s| s.layout == crate::models::SectionLayout::List));
    assert_eq!(crate::models::LibraryTab::Uploads.browse_id(), "FEmusic_library_privately_owned_tracks");
}
