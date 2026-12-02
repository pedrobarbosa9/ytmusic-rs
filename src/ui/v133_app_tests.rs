//! v1.3.3 com o app inteiro (`YtmApp`) headless: "Criar app no Nightbot" chega ao
//! navegador (dublê de `os::browser`) com retorno visível em caso de erro, e os
//! botões "Colar" do Client ID/Secret leem a área de transferência (dublê de
//! `os::clipboard`; o teste com a do Windows é `v133_live_windows_clipboard`).
//!
//! `cargo test v133_ -- --nocapture`

use std::sync::OnceLock;

use eframe::egui::{self, Vec2};
use egui_kittest::kittest::{NodeT, Queryable};
use egui_kittest::Harness;

use super::{StartOptions, YtmApp};
use crate::os::{browser, clipboard};
use crate::ui::actions::Action;
use crate::ui::dialogs::{self, Dialog};

fn isolate() {
    static DIR: OnceLock<std::path::PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let d = std::env::temp_dir().join(format!("ytm-layout-{}", std::process::id()));
        std::env::set_var("YTMUSIC_DATA_DIR", &d);
        d
    });
}

/// App com as Configurações abertas na aba Integrações (900×560: a menor janela).
fn integrations(size: Vec2) -> Harness<'static, YtmApp> {
    isolate();
    let mut h = Harness::builder().with_size(size).build_eframe(|cc| {
        crate::ui::theme::install(&cc.egui_ctx);
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
        let mut app = YtmApp::new(cc, rt, StartOptions::default());
        app.persist = false;
        app
    });
    h.run_steps(2);
    h.state_mut().handle_action(Action::OpenSettings);
    h.run_steps(3);
    h.get_by_role_and_label(egui::accesskit::Role::Tab, dialogs::SettingsTab::Integrations.label()).click_accesskit();
    h.run_steps(3);
    h
}

fn nightbot_error(h: &Harness<'static, YtmApp>) -> Option<String> {
    match &h.state().dialog {
        Some(Dialog::Settings { nightbot, .. }) => nightbot.error.clone(),
        _ => panic!("Configurações fechadas"),
    }
}

fn fields(h: &Harness<'static, YtmApp>) -> (String, String) {
    match &h.state().dialog {
        Some(Dialog::Settings { draft, nightbot, .. }) => (draft.nightbot_client_id.clone(), nightbot.secret.clone()),
        _ => panic!("Configurações fechadas"),
    }
}

fn has_toast(h: &Harness<'static, YtmApp>, part: &str) -> bool {
    h.state().toasts.iter().any(|(t, _)| t.contains(part))
}

#[test]
fn v133_create_nightbot_app_opens_browser() {
    browser::test_double::take();
    let mut h = integrations(Vec2::new(900.0, 560.0));
    h.get_by_label(dialogs::NIGHTBOT_CREATE_APP).click_accesskit();
    h.run_steps(3);
    assert_eq!(browser::test_double::take(), [crate::nightbot::APPS_URL], "abre exatamente a página de apps");
    assert!(has_toast(&h, "nightbot.tv/settings/connections"), "{:?}", h.state().toasts);
    assert!(nightbot_error(&h).is_none());
    assert!(h.state().dialog.is_some(), "o modal continua aberto");
}

#[test]
fn v133_create_nightbot_app_reports_browser_failure() {
    browser::test_double::take();
    let mut h = integrations(Vec2::new(1280.0, 800.0));
    browser::test_double::set_fail(true);
    h.get_by_label(dialogs::NIGHTBOT_CREATE_APP).click_accesskit();
    h.run_steps(3);
    browser::test_double::set_fail(false);
    let err = nightbot_error(&h).expect("erro visível no painel");
    assert!(err.contains("Não foi possível abrir o navegador") && err.contains(crate::nightbot::APPS_URL), "{err}");
    assert!(h.query_all_by_label_contains("Não foi possível abrir o navegador").count() >= 1, "erro no painel (e no toast)");
    assert!(has_toast(&h, "Não foi possível abrir o navegador"));
    assert!(browser::test_double::take().is_empty());
    // Um clique que funciona limpa o erro.
    h.get_by_label(dialogs::NIGHTBOT_CREATE_APP).click_accesskit();
    h.run_steps(3);
    assert!(nightbot_error(&h).is_none());
    assert_eq!(browser::test_double::take().len(), 1);
}

#[test]
fn v133_paste_buttons_fill_client_id_and_secret() {
    let mut h = integrations(Vec2::new(900.0, 560.0));
    clipboard::test_double::set(Some("  meu-client-id-1234567890\r\n"));
    h.get_by_label("Colar Client ID").click_accesskit();
    h.run_steps(3);
    assert_eq!(fields(&h).0, "meu-client-id-1234567890", "aparado, sem a quebra de linha");
    assert!(has_toast(&h, "Client ID colado"));
    clipboard::test_double::set(Some("segredo\tXYZ0123456789"));
    h.get_by_label("Colar Client Secret").click_accesskit();
    h.run_steps(3);
    assert_eq!(fields(&h), ("meu-client-id-1234567890".into(), "segredoXYZ0123456789".into()), "controle removido; o Client ID não muda");
    assert!(!h.state().toasts.iter().any(|(t, _)| t.contains("segredo")), "o segredo nunca vai para toast");
    // Colar de novo substitui (não concatena).
    clipboard::test_double::set(Some("outro-id-0123456789abc"));
    h.get_by_label("Colar Client ID").click_accesskit();
    h.run_steps(3);
    assert_eq!(fields(&h).0, "outro-id-0123456789abc");
    // Com Client ID + Secret, "Conectar" fica habilitado.
    assert!(!h.get_by_label(dialogs::NIGHTBOT_CONNECT).accesskit_node().is_disabled());
    // Área de transferência sem texto: erro claro e campos intactos.
    clipboard::test_double::set(None);
    h.get_by_label("Colar Client ID").click_accesskit();
    h.run_steps(3);
    assert_eq!(fields(&h).0, "outro-id-0123456789abc");
    let err = nightbot_error(&h).expect("erro visível");
    assert!(err.contains("não tem texto"), "{err}");
    clipboard::test_double::set(Some("   \n"));
    h.get_by_label("Colar Client Secret").click_accesskit();
    h.run_steps(3);
    assert_eq!(fields(&h).1, "segredoXYZ0123456789");
    assert!(nightbot_error(&h).is_some_and(|e| e.contains("Nada para colar")));
    // Limite do campo respeitado.
    clipboard::test_double::set(Some(&"a".repeat(1000)));
    h.get_by_label("Colar Client ID").click_accesskit();
    h.run_steps(3);
    assert_eq!(fields(&h).0.len(), dialogs::CLIENT_ID_MAX);
    assert!(nightbot_error(&h).is_none(), "colar com sucesso limpa o erro");
    clipboard::test_double::set(None);
}
