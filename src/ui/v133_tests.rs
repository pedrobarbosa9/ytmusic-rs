//! v1.3.3: botões da aba Integrações (Criar app no Nightbot, Colar), limpeza do
//! texto colado, a guarda do recurso `clipboard` do eframe e o teste REAL com a
//! área de transferência do Windows (`--ignored`: troca o conteúdo copiado do
//! usuário por alguns milissegundos e o devolve no fim).
//!
//! `cargo test v133_` · `cargo test v133_live_windows_clipboard -- --ignored --nocapture`

use eframe::egui::{self, vec2};
use egui_kittest::kittest::Queryable;
use egui_kittest::Harness;

use super::dialogs::{self, Dialog, DialogAction, NightbotField, NightbotPanel, SettingsTab};
use crate::models::Settings;

use egui::accesskit::Role;

struct DialogState {
    dialog: Dialog,
    action: Option<DialogAction>,
}

fn integrations(size: egui::Vec2) -> Harness<'static, DialogState> {
    let dialog = Dialog::Settings {
        draft: Settings::default(),
        storage: Default::default(),
        about: Default::default(),
        ytdlp: Default::default(),
        nightbot: NightbotPanel::new(None, 0),
        themes: Vec::new(),
        system: Default::default(),
        tab: SettingsTab::General,
    };
    let mut h = Harness::builder().with_size(size).build_ui_state(
        |ui, s: &mut DialogState| {
            let ctx = &ui.ctx().clone();
            let id = egui::Id::unique("v133-themed");
            if !ctx.data(|d| d.get_temp::<bool>(id).unwrap_or(false)) {
                super::theme::install(ctx);
                ctx.data_mut(|d| d.insert_temp(id, true));
                return;
            }
            if let Some(a) = dialogs::show(ctx, &mut s.dialog, &[], false) {
                s.action = Some(a);
            }
        },
        DialogState { dialog, action: None },
    );
    h.run_steps(2);
    h.get_by_role_and_label(Role::Tab, SettingsTab::Integrations.label()).click_accesskit();
    h.run_steps(3);
    h
}

#[test]
fn v133_create_app_button_emits_action() {
    let mut h = integrations(vec2(900.0, 560.0));
    h.get_by_label(dialogs::NIGHTBOT_CREATE_APP).click_accesskit();
    h.run_steps(2);
    assert!(matches!(h.state().action, Some(DialogAction::OpenNightbotApps)));
}

#[test]
fn v133_paste_buttons_emit_actions_and_fit() {
    for size in [vec2(900.0, 560.0), vec2(1280.0, 720.0)] {
        let mut h = integrations(size);
        for (name, field) in [("Colar Client ID", NightbotField::ClientId), ("Colar Client Secret", NightbotField::ClientSecret)] {
            h.state_mut().action = None;
            h.get_by_label(name).click_accesskit();
            h.run_steps(2);
            assert!(matches!(h.state().action, Some(DialogAction::NightbotPaste(f)) if f == field), "{name}");
        }
        // Campo + "Colar" dentro da área visível do modal (nada cortado à direita).
        let modal = h.get_by_role_and_label(Role::Tab, SettingsTab::Integrations.label()).rect();
        let right = h.ctx.content_rect().right();
        for name in ["Colar Client ID", "Colar Client Secret"] {
            let r = h.get_by_label(name).rect();
            assert!(r.right() <= right - 8.0, "{name} cortado em {size:?}: {r:?}");
            assert!(r.left() > modal.right(), "{name} fora da coluna do painel");
        }
        // Rótulo e campo na mesma altura nas 3 linhas (o "Colar" não desloca o campo).
        let mut offsets = Vec::new();
        for (role, field) in [(Role::TextInput, "Client ID"), (Role::PasswordInput, "Client Secret"), (Role::TextInput, "Redirect URI")] {
            let r = h.get_by_role_and_label(role, field).rect();
            assert!(r.right() <= right - 8.0 && r.width() >= 150.0, "{field} em {size:?}: {r:?}");
            let label = h.get_by_role_and_label(Role::Label, field).rect();
            offsets.push(r.center().y - label.center().y);
        }
        eprintln!("deslocamentos rótulo→campo {size:?}: {offsets:?}");
        assert!(offsets.iter().all(|o| o.abs() <= 1.5), "rótulo desalinhado do campo em {size:?}: {offsets:?}");
        for name in ["Colar Client ID", "Colar Client Secret"] {
            let b = h.get_by_label(name).rect();
            let f = h.get_by_role_and_label(if name.ends_with("ID") { Role::TextInput } else { Role::PasswordInput }, &name[6..]).rect();
            assert!((b.center().y - f.center().y).abs() <= 1.5, "{name} fora da linha do campo: {b:?} × {f:?}");
        }
    }
}

#[test]
fn v133_pasted_credential_cleanup() {
    use dialogs::pasted_credential as p;
    assert_eq!(p("  abc123\r\n", 128).as_deref(), Some("abc123"));
    assert_eq!(p("ab\tc\u{0}d", 128).as_deref(), Some("abcd"));
    assert_eq!(p("   \n\t", 128), None);
    assert_eq!(p("", 128), None);
    assert_eq!(p(&"x".repeat(300), dialogs::CLIENT_ID_MAX).map(|s| s.chars().count()), Some(dialogs::CLIENT_ID_MAX));
    assert_eq!(p("ação-ü", 4).as_deref(), Some("ação"), "limite em caracteres, não em bytes");
    assert_eq!(NightbotField::ClientSecret.max_chars(), dialogs::CLIENT_SECRET_MAX);
}

/// Guarda barata (sem tocar na área de transferência): o eframe precisa do recurso
/// `clipboard` (Ctrl+V lendo o Windows) e NÃO do `links` (URLs só por `os::browser`).
#[test]
fn v133_eframe_clipboard_feature_enabled() {
    let toml = include_str!("../../Cargo.toml");
    let line = toml.lines().find(|l| l.trim_start().starts_with("eframe =")).expect("linha do eframe");
    assert!(line.contains("\"clipboard\""), "sem o recurso `clipboard` o Ctrl+V ignora o que foi copiado fora do app: {line}");
    assert!(!line.contains("\"links\""), "abrir URL é do os::browser (allowlist + erro visível): {line}");
}

/// Teste REAL com a área de transferência do Windows: outro processo (PowerShell)
/// copia um texto e a mesma `Clipboard` do egui-winit que o eframe usa no Ctrl+V o
/// lê; o Ctrl+C do app (egui-winit) chega a outro processo; e o botão "Colar"
/// (`os::clipboard`) lê o que outro programa copiou. Devolve o texto que o usuário
/// tinha copiado.
#[test]
#[ignore = "mexe na área de transferência real do Windows"]
fn v133_live_windows_clipboard() {
    use std::process::Command;
    let windir = std::env::var_os("WINDIR").map(std::path::PathBuf::from).unwrap_or_else(|| "C:\\Windows".into());
    let ps = windir.join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    let other_set = |text: &str| {
        let st = Command::new(&ps).args(["-NoProfile", "-NonInteractive", "-Command", "Set-Clipboard -Value $env:YTM_CLIP"]).env("YTM_CLIP", text).status().unwrap();
        assert!(st.success());
    };
    let other_get = || {
        let out = Command::new(&ps).args(["-NoProfile", "-NonInteractive", "-Command", "Get-Clipboard -Raw"]).output().unwrap();
        String::from_utf8_lossy(&out.stdout).trim_end_matches(['\r', '\n']).to_owned()
    };
    let saved = crate::os::clipboard::system_get_text().ok();

    let result = std::panic::catch_unwind(|| {
        // SAFETY: sem display handle (Windows não precisa); o objeto vive só aqui.
        let mut egui_cb = unsafe { egui_winit::clipboard::Clipboard::new(None) };
        let t0 = std::time::Instant::now();

        // 1) Copiado em outro programa → Ctrl+V do egui (o caminho do bug da v1.3.2).
        let from_other = format!("ytm-v133-de-fora-{}", std::process::id());
        other_set(&from_other);
        assert_eq!(egui_cb.get().as_deref(), Some(from_other.as_str()), "o Ctrl+V do eframe não lê a área de transferência do Windows");
        // 2) Botão "Colar" (os::clipboard) lê o mesmo texto.
        assert_eq!(crate::os::clipboard::system_get_text().unwrap(), from_other);
        // 3) Ctrl+C/"Copiar URL" do app → outro programa vê.
        let from_app = "http://127.0.0.1:48912/callback".to_owned();
        egui_cb.set_text(from_app.clone());
        assert_eq!(other_get(), from_app);
        // 4) Copiar fora de novo depois de copiar no app: o Ctrl+V pega o novo, não o interno.
        other_set("client-id-colado-do-navegador");
        assert_eq!(egui_cb.get().as_deref(), Some("client-id-colado-do-navegador"));
        // 5) Acentos e quebra de linha atravessam (CF_UNICODETEXT).
        other_set("Configurações ✓\r\nlinha 2");
        assert_eq!(egui_cb.get().map(|t| t.replace("\r\n", "\n")).as_deref(), Some("Configurações ✓\nlinha 2"));
        eprintln!("área de transferência do Windows ok em {:.1?}", t0.elapsed());
    });

    // Devolve o que o usuário tinha copiado (texto; sem texto = limpa).
    let mut cb = arboard::Clipboard::new().unwrap();
    match &saved {
        Some(t) => cb.set_text(t.clone()).unwrap(),
        None => cb.clear().unwrap(),
    }
    if let Err(e) = result {
        std::panic::resume_unwind(e);
    }
}
