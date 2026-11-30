//! v1.3.1 com o app inteiro (`YtmApp`) headless: cabeçalho de álbum/playlist que
//! agrupa no ⋮ os botões que não cabem, Enter no filtro tocando o 1º resultado e a
//! origem do yt-dlp/runtime JS nas Configurações. Mesma pasta isolada dos testes
//! de layout (o `YTMUSIC_DATA_DIR` vale para o processo todo).
//!
//! `cargo test v131_ -- --nocapture`

use std::sync::OnceLock;

use eframe::egui::{self, Key, Rect, Vec2};
use egui_kittest::kittest::Queryable;
use egui_kittest::Harness;

use super::{StartOptions, YtmApp};
use crate::models::BrowseTarget;
use crate::ui::actions::Action;
use crate::ui::dialogs::{self, Dialog};
use crate::ui::pages::detail;
use crate::ui::router::{Content, Route};
use crate::ui::widgets;

fn isolate() {
    static DIR: OnceLock<std::path::PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let d = std::env::temp_dir().join(format!("ytm-layout-{}", std::process::id()));
        std::env::set_var("YTMUSIC_DATA_DIR", &d);
        d
    });
}

fn fixture(name: &str) -> serde_json::Value {
    let path = format!("{}/tests/fixtures/{name}.json", env!("CARGO_MANIFEST_DIR"));
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

/// Playlist própria e colaborativa (o cabeçalho com mais botões possível).
fn harness(size: [f32; 2], ppp: f32) -> Harness<'static, YtmApp> {
    isolate();
    let mut page = crate::api::innertube::parser::parse_page(&fixture("playlist")).unwrap();
    if let Some(h) = page.header.as_mut() {
        h.owned = true;
        h.collaborative = true;
        h.library_playlist_id = Some("PLteste131".into());
        h.radio = Some(crate::models::PlayTarget { video_id: None, playlist_id: Some("RDteste".into()), params: None });
    }
    let mut h = Harness::builder().with_size(Vec2::from(size)).with_pixels_per_point(ppp).build_eframe(move |cc| {
        crate::ui::theme::install(&cc.egui_ctx);
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
        let mut app = YtmApp::new(cc, rt, StartOptions::default());
        app.persist = false;
        app.logged_in = true;
        app.panel.open = true;
        app.nav.push(Route::Browse(BrowseTarget::new("VLPLteste131")));
        let st = app.nav.current_mut();
        st.suspend();
        st.content = Some(Content::Page(Box::new(page)));
        st.loading = false;
        app
    });
    h.run_steps(3);
    h
}

const HEADER: [&str; 7] = ["▶  Reproduzir", "🔀  Aleatório", "📻  Iniciar rádio", "⬇  Baixar", detail::COLLAB_MANAGE, "✏  Editar", "🗑  Excluir"];

#[test]
fn v131_fit_count_keeps_room_for_more_button() {
    assert_eq!(detail::fit_count(&[100.0, 100.0], 210.0), 2, "cabem todos: sem ⋮");
    // 100 + 10 + 100 = 210 > 200: o ⋮ (36) entra e só o primeiro fica.
    assert_eq!(detail::fit_count(&[100.0, 100.0], 200.0), 1);
    assert_eq!(detail::fit_count(&[500.0, 100.0], 100.0), 1, "ao menos um botão");
    assert_eq!(detail::fit_count(&[], 100.0), 0);
}

/// 900 px (com e sem o painel, e a 150%): nenhum botão cortado; os que não couberem
/// estão no ⋮ do cabeçalho e o menu abre dentro da tela. Em 1920 px, todos na linha.
#[test]
fn v131_header_buttons_overflow_into_menu() {
    for (size, ppp) in [([900.0, 560.0], 1.0), ([900.0, 700.0], 1.5), ([1280.0, 720.0], 1.0), ([1920.0, 1080.0], 1.0)] {
        let mut h = harness(size, ppp);
        let screen = Rect::from_min_size(egui::Pos2::ZERO, Vec2::from(size) * ppp);
        let visible: Vec<&str> = HEADER.iter().copied().filter(|l| h.query_by_label(l).is_some()).collect();
        for l in &visible {
            let r = h.get_by_label(l).rect();
            
            assert!(screen.contains_rect(r), "{size:?}@{ppp}: {l:?} fora da tela {r:?}");
        }
        // O ⋮ do cabeçalho é o primeiro "Mais opções" de cima para baixo.
        let more = h.get_all_by_label(widgets::labels::MORE).min_by(|a, b| a.rect().min.y.total_cmp(&b.rect().min.y)).map(|n| (n.rect(), ()));
        let hidden: Vec<&str> = HEADER.iter().copied().filter(|l| !visible.contains(l)).collect();
        if size[0] >= 1900.0 {
            assert!(hidden.is_empty(), "{size:?}: todos visíveis, faltaram {hidden:?}");
            continue;
        }
        if hidden.is_empty() {
            continue;
        }
        let (more_rect, _) = more.expect("⋮ do cabeçalho");
        assert!(more_rect.min.y < 400.0 * ppp, "{size:?}: o ⋮ fica no cabeçalho ({more_rect:?})");
        h.get_all_by_label(widgets::labels::MORE).min_by(|a, b| a.rect().min.y.total_cmp(&b.rect().min.y)).unwrap().click_accesskit();
        h.run_steps(3);
        for l in &hidden {
            let n = h.get_by_label(l);
            let r = n.rect();
            assert!(r.max.x <= screen.max.x + 1.0 && r.max.y <= screen.max.y + 1.0, "{size:?}: item {l:?} do ⋮ fora da tela");
        }
        // Um item do ⋮ dispara a mesma ação do botão.
        h.get_by_label("🗑  Excluir").click_accesskit();
        h.run_steps(2);
        assert!(matches!(h.state().dialog, Some(Dialog::Delete { .. })), "{size:?}: Excluir pelo ⋮ abre a confirmação");
        println!("{size:?}@{ppp}: visíveis {visible:?}, no ⋮ {hidden:?}");
    }
}

/// Enter no filtro toca o 1º resultado (e só a lista filtrada segue na fila).
#[test]
fn v131_enter_in_filter_plays_first_result() {
    let mut h = harness([1280.0, 800.0], 1.0);
    let tracks = h.state().nav.current().page().unwrap().tracks.clone();
    let target = &tracks[3];
    let word: String = target.title.split_whitespace().max_by_key(|w| w.chars().count()).unwrap().to_owned();
    let expected = detail::filtered_order(&tracks, &word, detail::TrackSort::Original);
    assert!(!expected.is_empty());
    h.key_press_modifiers(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, Key::F);
    h.run_steps(3);
    let field = h.query_all_by_role(egui::accesskit::Role::TextInput).find(|n| n.is_focused()).expect("filtro focado");
    field.type_text(&word);
    h.run_steps(2);
    h.key_press(Key::Enter);
    for _ in 0..100 {
        h.run_steps(1);
        if h.state().player.view().current().is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let view = h.state().player.view();
    let cur = view.current().expect("tocou ao apertar Enter");
    assert_eq!(cur.video_id, tracks[expected[0]].video_id, "1º resultado do filtro");
    assert_eq!(view.queue.items.len(), expected.len(), "fila = lista filtrada");
}

/// Configurações › Sistema mostram de onde vêm o yt-dlp e o runtime JS.
#[test]
fn v131_settings_show_tool_origin() {
    let mut h = harness([1280.0, 800.0], 1.0);
    h.state_mut().handle_action(Action::OpenSettings);
    if let Some(Dialog::Settings { ytdlp, about, .. }) = &mut h.state_mut().dialog {
        ytdlp.path = Some(r"C:\app\bin\yt-dlp.exe".into());
        ytdlp.version = Some("2026.11.23".into());
        ytdlp.origin = Some(r"Empacotado (bin\yt-dlp.exe)".into());
        about.js_runtime = Some("deno 2.6.0".into());
        about.js_checked = true;
        about.js_origin = Some("Sistema (PATH)".into());
    }
    h.run_steps(2);
    h.get_by_role_and_label(egui::accesskit::Role::Tab, dialogs::SettingsTab::System.label()).click_accesskit();
    h.run_steps(2);
    h.get_by_label("Origem do yt-dlp");
    assert!(h.query_all_by_label(r"Empacotado (bin\yt-dlp.exe)").count() >= 1);
    h.get_by_label("Origem do runtime JS");
    h.get_by_label("Sistema (PATH)");
    h.get_by_label(r"Versão 2026.11.23 — Empacotado (bin\yt-dlp.exe)");
    let _ = dialogs::UPDATE_YTDLP;
}
