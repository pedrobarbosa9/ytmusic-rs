//! Tema escuro do YouTube Music. **Todas** as cores e tamanhos de fonte da UI
//! saem daqui (nenhum `Color32` solto nas telas): um tema alternativo no futuro
//! só precisa trocar estas constantes por uma paleta carregada em runtime.

use std::sync::Arc;

use eframe::egui::{self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Stroke, TextStyle};

// ---- superfícies -------------------------------------------------------------
pub const BG: Color32 = Color32::from_rgb(3, 3, 3);
pub const SIDEBAR: Color32 = Color32::from_rgb(10, 10, 10);
pub const PLAYER: Color32 = Color32::from_rgb(33, 33, 33);
/// Popups (sugestões da busca).
pub const POPUP: Color32 = Color32::from_rgb(33, 33, 33);
pub const SURFACE: Color32 = Color32::from_rgb(40, 40, 40);
pub const HOVER: Color32 = Color32::from_rgb(56, 56, 56);
pub const PRESSED: Color32 = Color32::from_rgb(70, 70, 70);
pub const WINDOW: Color32 = Color32::from_rgb(28, 28, 28);
pub const WINDOW_STROKE: Color32 = Color32::from_rgb(50, 50, 50);
pub const FAINT: Color32 = Color32::from_rgb(18, 18, 18);
pub const SEPARATOR: Color32 = Color32::from_rgb(40, 40, 40);
pub const TOAST: Color32 = Color32::from_rgb(50, 50, 50);
pub const PLACEHOLDER: Color32 = Color32::from_rgb(38, 38, 38);

// ---- texto e destaque ---------------------------------------------------------
pub const TEXT: Color32 = Color32::from_rgb(241, 241, 241);
pub const TEXT_DIM: Color32 = Color32::from_rgb(170, 170, 170);
/// Texto sobre fundo claro (pílula principal, chip selecionado).
pub const ON_LIGHT: Color32 = Color32::BLACK;
/// Texto/ícone sobre imagem ou cor forte.
pub const ON_DARK: Color32 = Color32::WHITE;
pub const DISABLED: Color32 = Color32::from_gray(90);
pub const OUTLINE: Color32 = Color32::from_gray(90);
pub const ACCENT: Color32 = Color32::from_rgb(255, 0, 51);
pub const SELECTION: Color32 = Color32::from_rgb(90, 20, 30);
pub const ERROR: Color32 = Color32::from_rgb(255, 120, 120);
pub const DANGER: Color32 = Color32::from_rgb(200, 40, 50);
/// Faixa de aviso (sessão expirada) e o ícone dela.
pub const WARNING_BG: Color32 = Color32::from_rgb(66, 48, 10);
pub const WARNING: Color32 = Color32::from_rgb(255, 196, 0);
pub const AVATAR: Color32 = Color32::from_rgb(0, 121, 107);
/// Selo "Offline" no player (faixa tocando do disco).
pub const OFFLINE: Color32 = Color32::from_rgb(76, 200, 120);

// ---- camadas translúcidas (pré-multiplicadas) ------------------------------------
const fn white(a: u8) -> Color32 {
    Color32::from_rgba_premultiplied(a, a, a, a)
}
const fn black(a: u8) -> Color32 {
    Color32::from_rgba_premultiplied(0, 0, 0, a)
}
pub const ROW_HOVER: Color32 = white(10);
pub const ROW_ACTIVE: Color32 = white(18);
pub const NAV_HOVER: Color32 = white(12);
pub const NAV_SELECTED: Color32 = white(22);
pub const MENU_HOVER: Color32 = white(14);
pub const ICON_HOVER: Color32 = white(20);
pub const PROGRESS_TRACK: Color32 = white(28);
/// Botão alternável ligado (aleatório/repetir).
pub const TOGGLE_ON: Color32 = white(36);
pub const SCRIM: Color32 = black(110);
pub const SCRIM_STRONG: Color32 = black(120);
pub const PLAY_BADGE: Color32 = black(200);
pub const BANNER_SHADE: Color32 = black(230);

pub fn bold() -> FontFamily {
    FontFamily::Name("bold".into())
}

/// Escala tipográfica fixa. O egui rasteriza cada glifo por tamanho no atlas de
/// fontes (RAM + cópia no driver); poucos tamanhos = atlas pequeno.
const SIZES: [f32; 9] = [12.0, 13.0, 14.0, 15.0, 18.0, 20.0, 24.0, 34.0, 44.0];

pub fn snap(size: f32) -> f32 {
    SIZES.iter().copied().min_by(|a, b| (a - size).abs().total_cmp(&(b - size).abs())).unwrap_or(size)
}

pub fn font(size: f32) -> FontId {
    FontId::new(snap(size), FontFamily::Proportional)
}

pub fn font_bold(size: f32) -> FontId {
    FontId::new(snap(size), bold())
}

fn try_font(defs: &mut FontDefinitions, key: &str, file: &str) -> bool {
    let dir = std::env::var_os("WINDIR").map(std::path::PathBuf::from).unwrap_or_else(|| "C:\\Windows".into());
    match std::fs::read(dir.join("Fonts").join(file)) {
        Ok(bytes) => {
            defs.font_data.insert(key.to_owned(), Arc::new(FontData::from_owned(bytes)));
            true
        }
        Err(_) => false,
    }
}

pub fn install(ctx: &egui::Context) {
    // Fontes: Segoe UI (Windows) com fallback para as fontes embutidas do egui
    // (que trazem os ícones ▶ ⏸ ⏮ ⏭ 🔊 usados na interface).
    let mut defs = FontDefinitions::default();
    let defaults = defs.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    let mut regular = defaults.clone();
    if try_font(&mut defs, "segoe", "segoeui.ttf") {
        regular.insert(0, "segoe".into());
    }
    let mut bold_family = defaults;
    if try_font(&mut defs, "segoe-bold", "seguisb.ttf") || try_font(&mut defs, "segoe-bold", "segoeuib.ttf") {
        bold_family.insert(0, "segoe-bold".into());
    } else if let Some(first) = regular.first().cloned() {
        bold_family.insert(0, first);
    }
    defs.families.insert(FontFamily::Proportional, regular);
    defs.families.insert(bold(), bold_family);
    ctx.set_fonts(defs);

    let mut v = egui::Visuals::dark();
    v.panel_fill = BG;
    v.window_fill = WINDOW;
    v.window_stroke = Stroke::new(1.0_f32, WINDOW_STROKE);
    v.window_corner_radius = CornerRadius::same(12);
    v.extreme_bg_color = WINDOW;
    v.faint_bg_color = FAINT;
    v.override_text_color = Some(TEXT);
    v.selection.bg_fill = SELECTION;
    v.selection.stroke = Stroke::new(1.0_f32, ACCENT);
    v.hyperlink_color = TEXT;
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, SEPARATOR);
    v.widgets.inactive.weak_bg_fill = SURFACE;
    v.widgets.inactive.bg_fill = SURFACE;
    v.widgets.inactive.corner_radius = CornerRadius::same(18);
    v.widgets.hovered.weak_bg_fill = HOVER;
    v.widgets.hovered.bg_fill = HOVER;
    v.widgets.hovered.corner_radius = CornerRadius::same(18);
    v.widgets.active.weak_bg_fill = PRESSED;
    v.widgets.active.corner_radius = CornerRadius::same(18);
    v.slider_trailing_fill = true;
    ctx.set_visuals(v);

    ctx.style_mut(|s| {
        s.spacing.item_spacing = egui::vec2(8.0, 6.0);
        s.spacing.button_padding = egui::vec2(12.0, 6.0);
        s.spacing.scroll.floating = true;
        s.text_styles.insert(TextStyle::Body, font(14.0));
        s.text_styles.insert(TextStyle::Button, font(14.0));
        s.text_styles.insert(TextStyle::Small, font(12.0));
        s.text_styles.insert(TextStyle::Heading, font_bold(22.0));
        s.interaction.selectable_labels = false;
    });
}
