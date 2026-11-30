//! v1.2 com o app inteiro (`YtmApp`) headless: X da janela na 1ª vez, filtro
//! da lista por Ctrl+Shift+F, "Salvar fila como playlist", votos otimistas e
//! "Pular e remover do pool". Dados isolados numa pasta temporária.
//!
//! `cargo test v12_app -- --nocapture`

use std::sync::OnceLock;

use eframe::egui::{self, Key, Modifiers, Vec2};
use egui_kittest::kittest::Queryable;
use egui_kittest::Harness;

use super::{StartOptions, YtmApp};
use crate::audio::controller::PlayerCmd;
use crate::models::{CloseAction, SavedPlayer, Track, Vote, VoteStatus};
use crate::ui::actions::Action;
use crate::ui::dialogs::{self, Dialog};
use crate::ui::router::{Content, Route};

/// Mesma pasta dos testes de layout (o `YTMUSIC_DATA_DIR` vale para o processo todo).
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

fn harness(page: &str) -> Harness<'static, YtmApp> {
    isolate();
    let page = crate::api::innertube::parser::parse_page(&fixture(page)).unwrap();
    let mut h = Harness::builder().with_size(Vec2::new(1280.0, 800.0)).build_eframe(move |cc| {
        crate::ui::theme::install(&cc.egui_ctx);
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
        let mut app = YtmApp::new(cc, rt, StartOptions::default());
        app.persist = false;
        app.nav.push(Route::Browse(crate::models::BrowseTarget::new("VLPLteste")));
        let st = app.nav.current_mut();
        st.suspend();
        st.content = Some(Content::Page(Box::new(page)));
        st.loading = false;
        app
    });
    h.run_steps(3);
    h
}

fn queue(h: &mut Harness<'static, YtmApp>, tracks: Vec<Track>) {
    h.state().player.send(PlayerCmd::Restore(Box::new(SavedPlayer { tracks, index: Some(0), volume: 0.0, ..Default::default() })));
    for _ in 0..50 {
        h.run_steps(1);
        if h.state().player.view().current().is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[test]
fn v12_app_close_asks_then_remembers() {
    let mut h = harness("playlist");
    assert_eq!(h.state().settings.close_action, CloseAction::Ask, "1ª vez pergunta");
    h.input_mut().viewports.entry(egui::ViewportId::ROOT).or_default().events.push(egui::ViewportEvent::Close);
    h.run_steps(2);
    assert!(matches!(h.state().dialog, Some(Dialog::Close { remember: true })), "o X abre o diálogo");
    h.get_by_label(dialogs::CLOSE_EXIT).click_accesskit();
    h.run_steps(2);
    assert!(h.state().exiting, "Sair confirmado");
    assert_eq!(h.state().settings.close_action, CloseAction::Exit, "escolha lembrada");
    assert_eq!(h.state().store.settings().close_action, CloseAction::Exit, "e salva no banco");
}

#[test]
fn v12_app_filter_with_shortcut() {
    let mut h = harness("playlist");
    let total = h.state().nav.current().page().map_or(0, |p| p.tracks.len());
    assert!(total > 3, "fixture com faixas ({total})");
    let first = h.state().nav.current().page().unwrap().tracks[2].title.clone();
    h.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::F);
    h.run_steps(3);
    let word: String = first.split_whitespace().max_by_key(|w| w.chars().count()).unwrap_or(&first).to_owned();
    // Dois campos (busca do topo e filtro): o atalho deixa o filtro com o foco.
    let field = h.query_all_by_role(egui::accesskit::Role::TextInput).find(|n| n.is_focused()).expect("filtro focado pelo atalho");
    field.type_text(&word);
    h.run_steps(3);
    let shown = ["Nenhuma faixa com esse filtro", "1 faixa"]
        .iter()
        .find(|t| h.query_by_label(t).is_some())
        .map(|t| t.to_string())
        .or_else(|| (2..total).map(|n| format!("{n} faixas")).find(|t| h.query_by_label(t).is_some()));
    let shown = shown.expect("contagem do filtro");
    assert!(shown != format!("{total} faixas"), "o filtro reduziu a lista: {shown}");
}

#[test]
fn v12_app_save_queue_votes_and_skip_unpool() {
    let mut h = harness("playlist");
    let tracks = h.state().nav.current().page().unwrap().tracks.clone();
    let mut q = tracks.clone();
    q.push(tracks[0].clone()); // repetida
    queue(&mut h, q);
    h.state_mut().logged_in = true;
    h.state_mut().handle_action(Action::SaveQueueAsPlaylist);
    match &h.state().dialog {
        Some(Dialog::Create { video_ids, .. }) => {
            assert_eq!(video_ids.len(), tracks.iter().map(|t| &t.video_id).collect::<std::collections::HashSet<_>>().len());
        }
        _ => panic!("esperava o diálogo Nova playlist"),
    }
    h.state_mut().dialog = None;

    // Voto otimista: a linha muda na hora (a API responde depois e pode desfazer).
    let item = "56B44F6D10557CC6".to_owned();
    if let Some(p) = h.state_mut().nav.current_mut().page_mut() {
        p.tracks[0].vote = Some(Box::new(Vote {
            item_id: item.clone(),
            votes: 2,
            status: VoteStatus::None,
            up: "UP".into(),
            up_undo: "UPUNDO".into(),
            down: "DOWN".into(),
            down_undo: "DOWNUNDO".into(),
        }));
    }
    h.state_mut().handle_action(Action::Vote { item_id: item.clone(), up: true });
    let v = h.state().nav.current().page().unwrap().tracks[0].vote.clone().unwrap();
    assert_eq!((v.status, v.votes), (VoteStatus::Up, 3));

    // Pular e remover do pool: faixa fora da atual sai da fila do app.
    let before = h.state().player.view().queue.items.len();
    h.state_mut().handle_action(Action::NightbotSkipUnpool(2));
    for _ in 0..50 {
        h.run_steps(1);
        if h.state().player.view().queue.items.len() < before {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(h.state().player.view().queue.items.len(), before - 1);
}
