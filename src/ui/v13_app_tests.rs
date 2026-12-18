//! v1.3 com o app inteiro (`YtmApp`) headless: aba Estatísticas (sem login e sem
//! rede), progresso e "Cancelar lote" dos downloads, cor de destaque, duplicar
//! tema, diagnóstico e o aviso de versão nova. Mesma pasta isolada dos testes de
//! layout (o `YTMUSIC_DATA_DIR` vale para o processo todo).
//!
//! `cargo test v13_ -- --nocapture`

use std::sync::OnceLock;

use eframe::egui::{self, Vec2};
use egui_kittest::kittest::{NodeT, Queryable};
use egui_kittest::Harness;

use super::{StartOptions, YtmApp};
use crate::models::{LibraryTab, StatsPeriod, Track};
use crate::ui::actions::Action;
use crate::ui::dialogs::{self, Dialog, UpdateState};
use crate::ui::pages::library;
use crate::ui::router::Route;

fn isolate() {
    static DIR: OnceLock<std::path::PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let d = std::env::temp_dir().join(format!("ytm-layout-{}", std::process::id()));
        std::env::set_var("YTMUSIC_DATA_DIR", &d);
        d
    });
}

fn harness() -> Harness<'static, YtmApp> {
    isolate();
    let mut h = Harness::builder().with_size(Vec2::new(1280.0, 800.0)).build_eframe(|cc| {
        crate::ui::theme::install(&cc.egui_ctx);
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
        let mut app = YtmApp::new(cc, rt, StartOptions::default());
        app.persist = false;
        app
    });
    h.run_steps(2);
    h
}

/// Roda frames até `ok` (tarefas tokio/SQLite chegam por `AppMsg`).
fn run_until(h: &mut Harness<'static, YtmApp>, ok: impl Fn(&YtmApp) -> bool) {
    for _ in 0..200 {
        h.run_steps(1);
        if ok(h.state()) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("condição não atingida");
}

#[test]
fn v13_stats_tab_works_offline_without_login() {
    let mut h = harness();
    assert!(!h.state().logged_in);
    let t = Track {
        video_id: "v13StatsAAA".into(),
        title: "Faixa das Estatísticas".into(),
        artist: "Artista V13, Convidado".into(),
        duration: Some(std::time::Duration::from_secs(180)),
        ..Default::default()
    };
    for _ in 0..3 {
        h.state().store.record_play(&t);
    }
    h.state_mut().handle_action(Action::Navigate(Route::Library(LibraryTab::Stats)));
    run_until(&mut h, |app| app.nav.current().stats().is_some());
    h.run_steps(2);
    // Aba local: aparece sem login, ao lado de Downloads.
    h.get_by_label("Estatísticas");
    h.get_by_label("Downloads");
    h.get_by_label(library::STATS_TOP_TRACKS);
    h.get_by_label(library::STATS_TOP_ARTISTS);
    h.get_by_label(library::STATS_HISTORY);
    {
        let s = h.state().nav.current().stats().unwrap();
        assert_eq!(s.period, StatsPeriod::All);
        let top = s.top_tracks.iter().find(|x| x.track.video_id == "v13StatsAAA").expect("mais tocada");
        assert!(top.plays >= 3);
        assert!(s.top_artists.iter().any(|a| a.name == "Artista V13"), "artista principal agrupado");
        assert!(s.history.tracks.iter().any(|x| x.video_id == "v13StatsAAA" && x.album.as_deref().is_some_and(|a| a.contains("reproduções"))));
    }
    // As linhas de faixa também têm o artista no nome (v2.1.0): o card dele começa por ele.
    h.get_all_by_label_contains("Artista V13, ").find(|n| !n.accesskit_node().label().is_some_and(|l| l.contains(" — "))).expect("artista").click_accesskit();
    h.run_steps(1);
    assert!(matches!(&h.state().nav.current().route, Route::Search { query, .. } if query == "Artista V13"), "clique no artista busca por ele");

    h.state_mut().handle_action(Action::Navigate(Route::Library(LibraryTab::Stats)));
    run_until(&mut h, |app| app.nav.current().stats().is_some());
    h.get_by_label(StatsPeriod::Week.label()).click_accesskit();
    h.run_steps(1);
    run_until(&mut h, |app| app.nav.current().stats().is_some_and(|s| s.period == StatsPeriod::Week));
    assert_eq!(h.state().nav.current().stats_period, StatsPeriod::Week);
}

#[test]
fn v13_downloads_batch_progress_and_cancel() {
    let mut h = harness();
    h.state().offline.demo_batch("Álbum de teste", 80, 13, "Faixa 14");
    h.state_mut().handle_action(Action::Navigate(Route::Library(LibraryTab::Downloads)));
    h.run_steps(3);
    h.get_by_label("Baixando 14 de 80…");
    h.get_by_label_contains("Agora: “Faixa 14”");
    h.get_by_label(library::CANCEL_BATCH).click_accesskit();
    h.run_steps(2);
    assert!(h.state().offline.status().batch.is_none(), "lote cancelado");
    assert!(h.state().toasts.iter().any(|(t, _)| t.contains("Lote cancelado (67 faixas")), "{:?}", h.state().toasts);
    assert!(h.query_by_label(library::CANCEL_BATCH).is_none());
}

fn open_settings(h: &mut Harness<'static, YtmApp>, scroll_to_system: bool) {
    h.state().ctx.data_mut(|d| d.insert_temp(egui::Id::unique(super::SHOTS_SETTINGS_SYSTEM), scroll_to_system));
    h.state_mut().handle_action(Action::OpenSettings);
    h.run_steps(3);
}

fn draft_accent(h: &Harness<'static, YtmApp>) -> String {
    match &h.state().dialog {
        Some(Dialog::Settings { draft, .. }) => draft.accent.clone(),
        _ => panic!("Configurações fechadas"),
    }
}

#[test]
fn v13_settings_accent_and_duplicate_theme() {
    let mut h = harness();
    open_settings(&mut h, false);
    h.get_by_role_and_label(egui::accesskit::Role::Tab, dialogs::SettingsTab::Appearance.label()).click_accesskit();
    h.run_steps(2);
    h.get_by_label("Destaque Verde").click_accesskit();
    h.run_steps(2);
    assert_eq!(draft_accent(&h), "#22c55e");
    h.get_by_label(dialogs::ACCENT_THEME).click_accesskit();
    h.run_steps(2);
    assert_eq!(draft_accent(&h), "", "volta à cor do tema");
    h.get_by_label("Destaque Roxo").click_accesskit();
    h.run_steps(1);
    h.get_by_label(dialogs::DUPLICATE_THEME).click_accesskit();
    h.run_steps(2);
    let (theme_id, accent) = match &h.state().dialog {
        Some(Dialog::Settings { draft, .. }) => (draft.theme.clone(), draft.accent.clone()),
        _ => panic!(),
    };
    assert!(theme_id.starts_with("file:"), "a cópia fica selecionada: {theme_id}");
    assert_eq!(accent, "", "o destaque já está dentro da cópia");
    let file = crate::ui::theme::themes_dir().join(format!("{}.json", theme_id.trim_start_matches("file:")));
    let json = std::fs::read_to_string(&file).unwrap();
    assert!(json.contains("\"accent\": \"#8b5cf6\""), "{json}");
    assert!(h.state().toasts.iter().any(|(t, _)| t.contains("Tema duplicado")));
    // Cancelar não salva nada.
    h.get_by_label("Cancelar").click_accesskit();
    h.run_steps(2);
    assert!(h.state().dialog.is_none());
    assert_eq!(h.state().settings.accent, "");
    let _ = std::fs::remove_file(file);
}

#[test]
fn v13_settings_system_versions_diagnostics_and_update() {
    let mut h = harness();
    open_settings(&mut h, true);
    h.get_by_label("Versões em uso");
    h.get_by_label(crate::api::github::CURRENT);
    h.get_by_label(dialogs::OPEN_LOGS);
    #[cfg(feature = "opus")]
    h.get_by_label_contains("libopus 1.");
    h.get_by_label(dialogs::COPY_DIAG).click_accesskit();
    h.run_steps(2);
    assert!(h.state().toasts.iter().any(|(t, _)| t.contains("Resumo de diagnóstico copiado")));
    let summary = h.state().diagnostics();
    assert!(summary.contains(crate::api::github::CURRENT));
    if let Ok(home) = std::env::var("USERPROFILE") {
        assert!(!summary.to_lowercase().contains(&home.to_lowercase()), "caminho pessoal no resumo");
    }
    // Versão nova: texto na seção e aviso discreto na barra superior.
    if let Some(Dialog::Settings { about, .. }) = &mut h.state_mut().dialog {
        about.update = UpdateState::Available("9.9.9".into());
    }
    h.state_mut().app_update = crate::api::github::parse_release(br#"{"tag_name":"v9.9.9"}"#).unwrap();
    h.run_steps(2);
    // v1.4: Atualizações do app ficam em Sistema & Diagnóstico (com o atualizador assistido).
    h.get_by_label(dialogs::CHECK_UPDATE);
    h.get_by_label(dialogs::UPDATE_TOGGLE);
    h.get_by_label("Versão 9.9.9 disponível");
    h.get_by_label(dialogs::OPEN_RELEASES);
    h.get_by_label("Cancelar").click_accesskit();
    h.run_steps(2);
    h.get_by_label("⬆ v9.9.9");
}

