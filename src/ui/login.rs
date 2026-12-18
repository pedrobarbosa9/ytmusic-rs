//! Diálogo de login (modal): janela Google efêmera (principal) ou importação
//! de cookies (Firefox nativo, outros navegadores via yt-dlp, cookies.txt).

use eframe::egui;

use super::theme;
use crate::auth::import::{self, browser_name, BROWSERS};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoginAction {
    Webview,
    FromBrowser(String),
    CookiesFile,
    /// Interrompe o login em andamento (mata o processo da WebView).
    Cancel,
    Close,
}

pub struct LoginUi {
    pub open: bool,
    pub busy: Option<String>,
    pub error: Option<String>,
    pub browser: String,
    /// v2.1.2: (navegador, cifra os cookies só para si), lido uma vez por escolha.
    pub app_bound: Option<(String, bool)>,
}

/// v2.1.2: o que esperar da importação do navegador escolhido.
fn browser_hint(browser: &str, app_bound: bool) -> String {
    let name = browser_name(browser);
    match browser {
        "firefox" => "Lê o perfil usado por último, mesmo com o Firefox aberto. É preciso estar logado em music.youtube.com nele.".into(),
        _ if app_bound => format!(
            "Esta versão do {name} cifra os cookies só para si (App-Bound Encryption) e a importação deve falhar. {}.",
            import::WORKS_INSTEAD
        ),
        _ => format!("Feche o {name} antes de importar: aberto, ele bloqueia o arquivo de cookies. É preciso estar logado em music.youtube.com nele."),
    }
}

impl Default for LoginUi {
    fn default() -> Self {
        Self { open: false, busy: None, error: None, browser: "firefox".into(), app_bound: None }
    }
}

/// Rótulo do botão principal (também usado pelos testes de UI).
pub const GOOGLE_BUTTON: &str = "Entrar com o Google";

pub fn show(ctx: &egui::Context, st: &mut LoginUi, ytdlp_available: bool) -> Option<LoginAction> {
    if !st.open {
        return None;
    }
    let mut action = None;
    let modal = super::widgets::modal(ctx, "login-modal").show(ctx, |ui| {
        ui.set_width(440.0);
        ui.spacing_mut().item_spacing.y = 10.0;
        ui.label(egui::RichText::new("Entrar no YouTube Music").font(theme::font_bold(20.0)));

        if let Some(msg) = &st.busy {
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new().size(18.0));
                ui.label(msg);
            });
            if ui.button("Cancelar").clicked() {
                action = Some(LoginAction::Cancel);
            }
            return;
        }
        if let Some(err) = &st.error {
            ui.colored_label(theme::error(), err);
        }

        ui.label(
            egui::RichText::new(
                "Uma janela segura do Google abre em um processo separado. Assim que o login termina, \
                 ela é fechada e a WebView é liberada da memória; só os cookies da sessão ficam salvos, \
                 criptografados com DPAPI.",
            )
            .color(theme::text_dim()),
        );
        let btn = egui::Button::new(egui::RichText::new(GOOGLE_BUTTON).color(theme::on_light()).size(15.0))
            .fill(theme::text())
            .corner_radius(18)
            .min_size(egui::vec2(ui.available_width(), 40.0));
        if ui.add(btn).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
            action = Some(LoginAction::Webview);
        }

        ui.add_space(4.0);
        ui.separator();
        ui.label(egui::RichText::new("Alternativas").font(theme::font_bold(14.0)));
        ui.horizontal(|ui| {
            ui.name_inputs("Navegador para importar a sessão", |ui| {
                egui::ComboBox::from_id_salt("browser-pick").selected_text(browser_name(&st.browser)).width(120.0).show_ui(ui, |ui| {
                    for b in BROWSERS {
                        ui.selectable_value(&mut st.browser, (*b).to_owned(), browser_name(b));
                    }
                });
            });
            let needs_ytdlp = st.browser != "firefox";
            let enabled = !needs_ytdlp || ytdlp_available;
            if ui
                .add_enabled(enabled, egui::Button::new("Importar do navegador"))
                .on_disabled_hover_text("Requer yt-dlp instalado")
                .clicked()
            {
                action = Some(LoginAction::FromBrowser(st.browser.clone()));
            }
        });
        if st.app_bound.as_ref().is_none_or(|(b, _)| *b != st.browser) {
            st.app_bound = Some((st.browser.clone(), import::app_bound(&st.browser)));
        }
        let bound = st.app_bound.as_ref().is_some_and(|(_, b)| *b);
        ui.label(egui::RichText::new(browser_hint(&st.browser, bound)).font(theme::font(12.0)).color(theme::text_dim()));
        if ui.button("Importar arquivo cookies.txt…").clicked() {
            action = Some(LoginAction::CookiesFile);
        }
        ui.add_space(4.0);
        if ui.button("Fechar").clicked() {
            action = Some(LoginAction::Close);
        }
    });
    if modal.should_close() && action.is_none() && st.busy.is_none() {
        action = Some(LoginAction::Close);
    }
    action
}

#[cfg(test)]
mod tests {
    //! Testes de UI headless (egui_kittest): clicam por rótulo, sem janela nem
    //! mouse real — regressão do clique em "Entrar com o Google".
    use super::*;
    use egui_kittest::kittest::Queryable;
    use egui_kittest::Harness;

    struct State {
        ui: LoginUi,
        last: Option<LoginAction>,
        themed: bool,
    }

    fn harness() -> Harness<'static, State> {
        let state = State { ui: LoginUi { open: true, ..Default::default() }, last: None, themed: false };
        Harness::new_ui_state(
            |ui, s: &mut State| {
                let ctx = &ui.ctx().clone();
                // 1º frame: instala as fontes/estilo do app (valem a partir do próximo).
                if !s.themed {
                    crate::ui::theme::install(ctx);
                    s.themed = true;
                    return;
                }
                if let Some(a) = show(ctx, &mut s.ui, true) {
                    s.last = Some(a);
                }
            },
            state,
        )
    }

    #[test]
    fn google_button_click_registers() {
        let mut h = harness();
        h.run();
        h.get_by_label(GOOGLE_BUTTON).click_accesskit();
        h.run();
        assert_eq!(h.state().last, Some(LoginAction::Webview));
    }

    #[test]
    fn busy_state_offers_cancel() {
        let mut h = harness();
        h.state_mut().ui.busy = Some("Conclua o login na janela do Google…".into());
        // O spinner repinta sempre: avança frames manualmente em vez de `run()`.
        h.run_steps(3);
        h.get_by_label("Cancelar").click_accesskit();
        h.run_steps(3);
        assert_eq!(h.state().last, Some(LoginAction::Cancel));
    }

    /// v2.1.2: a dica muda com o navegador e avisa antes de uma importação que não daria certo.
    #[test]
    fn v212_browser_hint_is_honest() {
        let mut h = harness();
        h.run();
        assert!(h.query_by_label_contains("mesmo com o Firefox aberto").is_some());
        let mut pick = |browser: &str, bound: bool| {
            h.state_mut().ui.browser = browser.into();
            h.state_mut().ui.app_bound = Some((browser.into(), bound));
            h.run();
            h.query_by_label_contains(if bound { "deve falhar" } else { "Feche o" }).is_some()
        };
        assert!(pick("chrome", true) && pick("edge", true), "com a proteção: avisa e indica o que funciona");
        assert!(pick("chrome", false) && pick("brave", false), "sem ela: fechar o navegador resolve");
        assert!(browser_hint("edge", true).contains("Entrar com o Google"));
    }

    #[test]
    fn import_buttons_register() {
        let mut h = harness();
        h.run();
        h.get_by_label("Importar do navegador").click_accesskit();
        h.run();
        assert_eq!(h.state().last, Some(LoginAction::FromBrowser("firefox".into())));
        h.get_by_label("Importar arquivo cookies.txt…").click_accesskit();
        h.run();
        assert_eq!(h.state().last, Some(LoginAction::CookiesFile));
    }
}
