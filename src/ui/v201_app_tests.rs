//! v2.0.1: "erro HTTP 403" no atualizador. A consulta (API do GitHub limitada para
//! o IP) e o download (CDN recusando) mostram a etapa, o motivo e o host, com
//! "Abrir página da versão" a um clique; versão lida pela página (sem a API)
//! mostra o pacote sem tamanho. Layout conferido em 900×560 e 1280×720 a 150%.

use egui::accesskit::Role;
use egui_kittest::kittest::Queryable;
use egui_kittest::Harness;

use super::layout_tests::{app_harness, Variant};
use super::YtmApp;
use crate::api::github::{Asset, HttpFailure, Package, Release, Stage};
use crate::ui::actions::Action;
use crate::ui::dialogs::{self, Dialog, SettingsTab, UpdateFlow, UpdateState};
use eframe::egui;

fn harness(size: [f32; 2], ppp: f32) -> Harness<'static, YtmApp> {
    app_harness(Variant { size, ppp, panel: false, deps_banner: false })
}

/// API limitada (403, cota do IP esgotada) e a página também fora do ar.
fn api_limited() -> anyhow::Error {
    anyhow::Error::new(HttpFailure {
        stage: Stage::Api,
        host: "api.github.com".into(),
        status: 403,
        rate_limited: true,
        retry_in: Some(570),
        code: None,
        fallback: Some("consulta à página de releases do GitHub: erro no servidor do GitHub (HTTP 503 em github.com)".into()),
    })
}

/// O CDN recusou o `.zip` (URL assinada inválida).
fn cdn_denied() -> anyhow::Error {
    anyhow::Error::new(HttpFailure {
        stage: Stage::Package,
        host: "release-assets.githubusercontent.com".into(),
        status: 403,
        rate_limited: false,
        retry_in: None,
        code: Some("AuthenticationFailed".into()),
        fallback: None,
    })
}

/// Release como a consulta pela página monta (sem tamanho nem digest).
fn page_release() -> Release {
    let url = |name: &str| format!("https://github.com/pedrobarbosa9/ytmusic-rs/releases/download/v9.9.9/{name}");
    let asset = |name: &str| Asset { name: name.into(), url: url(name), size: None, sha256: None };
    Release {
        tag: "v9.9.9".into(),
        version: (9, 9, 9),
        package: Some(Package { zip: asset("ytmusic-rs-v9.9.9-windows-x64.zip"), sum: asset("ytmusic-rs-v9.9.9-windows-x64.zip.sha256") }),
    }
}

#[test]
fn v201_update_check_403_shows_reason_host_and_release_page_button() {
    let mut h = harness([1280.0, 720.0], 1.0);
    h.state_mut().open_settings(Some(SettingsTab::System));
    h.run_steps(3);
    h.state_mut().on_app_update(true, Err(api_limited()));
    h.run_steps(2);
    match &h.state().dialog {
        Some(Dialog::Settings { about, .. }) => match &about.update {
            UpdateState::Failed(msg) => assert_eq!(
                msg,
                "Não foi possível consultar a versão mais recente: consulta à API do GitHub: limite temporário de consultas da sua rede, \
                 comum com IP compartilhado (HTTP 403 em api.github.com, libera em ~10 min); consulta à página de releases do GitHub: \
                 erro no servidor do GitHub (HTTP 503 em github.com). Tente mais tarde ou use \"Abrir página da versão\"."
            ),
            other => panic!("esperava a falha: {other:?}"),
        },
        _ => panic!("Configurações fechadas"),
    }
    h.get_by_label_contains("HTTP 403 em api.github.com, libera em ~10 min");
    h.get_by_role_and_label(Role::Button, dialogs::OPEN_RELEASES);
    h.get_by_role_and_label(Role::Button, dialogs::CHECK_UPDATE);
    assert!(h.state().app_update.is_none(), "nenhuma versão inventada");
}

#[test]
fn v201_download_403_in_the_updater_modal_offers_the_release_page() {
    let mut h = harness([1280.0, 720.0], 1.0);
    h.state_mut().app_update = Some(page_release());
    h.state_mut().handle_action(Action::OpenAppUpdate);
    h.run_steps(2);
    assert!(matches!(&h.state().dialog, Some(Dialog::AppUpdate { package: Some(None), .. })), "pacote sem tamanho");
    h.get_by_label_contains("pacote Windows x64 (tamanho conferido no download)");
    h.get_by_role_and_label(Role::Button, dialogs::UPDATE_INSTALL);
    h.state_mut().on_app_update_prepared(Err(cdn_denied()));
    h.run_steps(2);
    match &h.state().dialog {
        Some(Dialog::AppUpdate { flow: UpdateFlow::Failed(msg), .. }) => assert_eq!(
            msg,
            "Atualização não concluída: download do pacote (.zip): acesso negado (HTTP 403 em release-assets.githubusercontent.com, \
             código AuthenticationFailed). Tente de novo ou use \"Abrir página da versão\"."
        ),
        _ => panic!("esperava a falha no modal"),
    }
    h.get_by_label_contains("HTTP 403 em release-assets.githubusercontent.com");
    h.get_by_role_and_label(Role::Button, dialogs::OPEN_RELEASES);
    h.get_by_role_and_label(Role::Button, dialogs::UPDATE_INSTALL);
}

/// As mensagens longas cabem: nada cortado nem sobreposto no modal e nas
/// Configurações, na janela mínima e com escala de 150%.
#[test]
fn v201_layout_long_update_errors_fit() {
    let mut problems = Vec::new();
    for (size, ppp) in [([900.0, 560.0], 1.0), ([1280.0, 720.0], 1.5)] {
        let mut h = harness(size, ppp);
        h.state_mut().app_update = Some(page_release());
        h.state_mut().handle_action(Action::OpenAppUpdate);
        h.run_steps(2);
        h.state_mut().on_app_update_prepared(Err(cdn_denied()));
        h.run_steps(3);
        problems.extend(super::layout_tests::audit(&h, &format!("modal com 403 {size:?}@{ppp}"), false));
        h.state_mut().dialog = None;
        h.state_mut().app_update = None;
        h.state_mut().open_settings(Some(SettingsTab::System));
        h.run_steps(3);
        h.state_mut().on_app_update(true, Err(api_limited()));
        h.run_steps(3);
        problems.extend(super::layout_tests::audit(&h, &format!("Configurações com 403 {size:?}@{ppp}"), false));
    }
    assert!(problems.is_empty(), "{problems:#?}");
}
