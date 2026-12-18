//! Desenho da letra (v2.1.0), comum à tela Tocando agora e à aba Letras: para cada
//! verso, a linha original, a romanização logo abaixo e a tradução por último, nos seis
//! estilos de [`LyricsStyle`].
//!
//! Custo: o texto é medido com cor de marcador e pintado com a cor do momento, então
//! mudar de verso (ou animar o destaque) não refaz layout nem toca no atlas de fontes.
//! Só os versos à vista são pintados. Nada anima com a música parada: o destaque por
//! palavra segue a posição e a troca de verso é uma animação curta do egui.

use std::sync::Arc;
use std::time::Duration;

use eframe::egui::{self, pos2, vec2, Align, Color32, CursorIcon, Galley, Pos2, Rect, Sense, Ui};

use super::actions::Action;
use super::panel::Load;
use super::theme;
use crate::models::{Lyrics, LyricsStyle, Settings, MAX_LYRICS_ZOOM};

/// Rótulos dos botões (grafia pedida para a tela; a dica explica em português).
pub const ROMAJI: &str = "あa Romaji";
pub const TRANSLATION: &str = "文A Translation";
/// Nome acessível do seletor de estilo.
pub const STYLE: &str = "Estilo da letra";
pub const SMALLER: &str = "Letra menor";
pub const LARGER: &str = "Letra maior";

/// Preferências de exibição (salvas em [`crate::models::Settings`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Prefs {
    pub romaji: bool,
    pub translate: bool,
    pub style: LyricsStyle,
    /// Degraus a mais/a menos na escala de fontes ([`theme::step`]).
    pub zoom: i8,
}

impl Prefs {
    pub fn of(s: &Settings) -> Self {
        Self { romaji: s.lyrics_romaji, translate: s.lyrics_translate, style: s.lyrics_style, zoom: s.lyrics_zoom }
    }
}

/// Romanização e tradução da faixa atual, carregadas sob demanda.
#[derive(Debug, Default)]
pub struct Alts {
    pub roman: Load<Vec<String>>,
    pub trans: Load<Vec<String>>,
    /// Idioma de `trans` (mudou nas Configurações = carrega de novo).
    pub lang: String,
}

/// Acompanhamento automático do verso atual.
#[derive(Debug)]
pub struct Follow {
    /// Desliga quando o usuário rola à mão.
    pub on: bool,
    /// Verso em que a rolagem parou e a altura dele no texto: a romanização que chega, o
    /// estilo ou a largura novos mudam a altura, e o verso volta para o meio.
    last: Option<(usize, i32)>,
}

impl Default for Follow {
    fn default() -> Self {
        Self { on: true, last: None }
    }
}

impl Follow {
    /// Volta a acompanhar (botão "Acompanhar a letra" ou faixa nova).
    pub fn resume(&mut self) {
        *self = Self::default();
    }
}

/// O que desenhar.
pub struct Verses<'a> {
    pub lyrics: &'a Lyrics,
    /// Um texto por verso, ou vazio.
    pub roman: &'a [String],
    pub trans: &'a [String],
    pub style: LyricsStyle,
    /// Estilos centralizados ficam no meio (tela cheia) ou à esquerda (painel).
    pub centered: bool,
    pub position: Duration,
    /// Ajuste de sincronia da faixa (ms; > 0 atrasa a letra).
    pub offset_ms: i32,
    /// Tamanho da linha original; as outras duas saem de [`sizes`].
    pub size: f32,
    /// Fundo aproximado atrás do texto (contraste das cores dos estilos).
    pub backdrop: Color32,
}

impl Verses<'_> {
    fn pos_ms(&self) -> Option<u64> {
        u64::try_from(self.position.as_millis() as i64 - self.offset_ms as i64).ok()
    }
}

/// Tamanhos da romanização e da tradução para uma linha original de `main` pt — todos
/// da escala fixa ([`theme::font`]).
pub fn sizes(main: f32) -> (f32, f32) {
    match theme::snap(main) {
        s if s >= 44.0 => (24.0, 20.0),
        s if s >= 34.0 => (20.0, 18.0),
        s if s >= 24.0 => (18.0, 15.0),
        s if s >= 18.0 => (15.0, 14.0),
        _ => (13.0, 13.0),
    }
}

/// Opacidade de um verso a `distance` versos do atual (0 = o atual). Cai aos poucos e
/// para num piso: a letra inteira continua legível para quem rola. No Alto Contraste
/// não há queda.
pub fn falloff(style: LyricsStyle, distance: usize, high_contrast: bool) -> f32 {
    if distance == 0 || high_contrast {
        return 1.0;
    }
    let curve: &[f32] = match style {
        LyricsStyle::Classic | LyricsStyle::LyricGlow | LyricsStyle::Burn => &[1.0, 0.92, 0.84, 0.76],
        LyricsStyle::AppleMusic => &[0.62, 0.50, 0.40, 0.34],
        LyricsStyle::OpacityKaraoke => &[0.45, 0.45, 0.40, 0.36],
        LyricsStyle::Spotlight => &[0.42, 0.32, 0.26],
    };
    curve[(distance - 1).min(curve.len() - 1)]
}

/// Distância da borda da área em que a linha vai sumindo.
const EDGE: f32 = 40.0;

/// Opacidade de uma linha centrada em `y`: some aos poucos nas bordas da área rolável, em
/// vez de ser cortada ao meio. No Alto Contraste, nunca.
pub fn edge(y: f32, area: Rect, high_contrast: bool) -> f32 {
    if high_contrast {
        return 1.0;
    }
    ((y - area.top()).min(area.bottom() - y) / EDGE).clamp(0.0, 1.0)
}

/// `c` misturada ao texto do tema até ter `min`:1 de contraste sobre `bg`.
fn legible(mut c: Color32, bg: Color32, min: f32) -> Color32 {
    for _ in 0..8 {
        if theme::contrast_ratio(c, bg) >= min {
            break;
        }
        c = c.lerp_to_gamma(theme::text(), 0.25);
    }
    c
}

fn layout(ui: &Ui, text: &str, size: f32, bold: bool, width: f32, align: Align) -> Arc<Galley> {
    let font_id = if bold { theme::font_bold(size) } else { theme::font(size) };
    // Altura de linha fixa: um verso com CJK/Hangul (fonte de reserva) ocupa o mesmo
    // que um latino.
    let format = egui::TextFormat { line_height: Some((font_id.size * 1.3).round()), ..egui::TextFormat::simple(font_id, Color32::PLACEHOLDER) };
    let mut job = egui::text::LayoutJob::single_section(text.to_owned(), format);
    job.wrap.max_width = width;
    job.halign = align;
    ui.fonts_mut(|f| f.layout_job(job))
}

/// Parte cantada por cima da parte por cantar: linhas inteiras antes da palavra atual e,
/// na dela, até onde a fração chega.
fn paint_sung(ui: &Ui, pos: Pos2, g: &Arc<Galley>, text: &str, sung: (usize, usize, f32), color: Color32) {
    // Posições vêm de um arquivo/serviço: nunca cortar no meio de um caractere.
    let chars = |byte: usize| text.char_indices().take_while(|(i, _)| *i < byte).count();
    let at = |byte: usize| g.pos_from_cursor(egui::text::CCursor::new(chars(byte)));
    let (from, to) = (at(sung.0), at(sung.1));
    let same_row = (from.top() - to.top()).abs() < 1.0;
    for row in &g.rows {
        let r = row.rect();
        let right = if r.bottom() <= from.top() + 1.0 {
            r.right()
        } else if r.top() >= from.bottom() - 1.0 {
            break;
        } else if same_row {
            egui::lerp(from.left()..=to.left(), sung.2)
        } else {
            egui::lerp(from.left()..=r.right(), sung.2)
        };
        let clip = Rect::from_min_max(pos + r.left_top().to_vec2(), pos + vec2(right, r.bottom()));
        ui.painter().with_clip_rect(clip.intersect(ui.clip_rect())).galley(pos, g.clone(), color);
    }
}

/// Halo: o próprio texto repetido em volta, quase transparente (sem textura nem borrão).
fn paint_glow(ui: &Ui, pos: Pos2, g: &Arc<Galley>, color: Color32, strength: f32) {
    if strength <= 0.02 {
        return;
    }
    for (radius, alpha) in [(1.5_f32, 0.16_f32), (3.5, 0.08), (6.0, 0.04)] {
        for k in 0..8 {
            let a = k as f32 * std::f32::consts::TAU / 8.0;
            ui.painter().galley(pos + vec2(a.cos(), a.sin()) * radius, g.clone(), color.gamma_multiply(alpha * strength));
        }
    }
}

/// Foco de luz elíptico atrás do verso.
fn paint_spot(ui: &Ui, rect: Rect, strength: f32) {
    const N: u32 = 40;
    let (c, r) = (rect.center(), vec2(rect.width() * 0.62, rect.height() * 1.1));
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(c, theme::text().gamma_multiply(0.13 * strength));
    for k in 0..N {
        let a = k as f32 * std::f32::consts::TAU / N as f32;
        mesh.colored_vertex(c + vec2(a.cos() * r.x, a.sin() * r.y), Color32::TRANSPARENT);
        mesh.add_triangle(0, 1 + k, 1 + (k + 1) % N);
    }
    ui.painter().add(egui::Shape::mesh(mesh));
}

/// Desenha todos os versos no `ui` (dentro de uma `ScrollArea`). Clicar num verso com
/// tempo emite o seek; o verso atual é mantido no meio enquanto `follow.on`.
pub fn verses(ui: &mut Ui, follow: &mut Follow, v: &Verses<'_>, out: &mut Vec<Action>) {
    let l = v.lyrics;
    let active = l.active_line_at(v.position.as_millis() as u64, v.offset_ms);
    let width = ui.available_width();
    let align = match v.style {
        LyricsStyle::AppleMusic | LyricsStyle::OpacityKaraoke => Align::Min,
        _ if v.centered => Align::Center,
        _ => Align::Min,
    };
    let (roman_size, trans_size) = sizes(v.size);
    let stacked = v.roman.iter().chain(v.trans).any(|t| !t.is_empty());
    let gap = if !l.synced { 6.0 } else { (v.size * if stacked { 0.95 } else { 0.6 }).round() };
    ui.spacing_mut().item_spacing.y = gap;
    let hc = theme::high_contrast();
    let hot = legible(theme::accent(), v.backdrop, 3.0);
    let base = ui.scope_id().with("verse");
    let top = ui.cursor().top();

    for (i, line) in l.lines.iter().enumerate() {
        let blank = line.text.trim().is_empty();
        let text = match (blank, l.synced) {
            (true, true) => "♪",
            (true, false) => " ",
            _ => line.text.as_str(),
        };
        let main = layout(ui, text, v.size, l.synced, width, align);
        let extra = |list: &[String], size: f32, bold: bool| list.get(i).filter(|t| !t.is_empty()).map(|t| (layout(ui, t, size, bold, width, align), t.clone()));
        let roman = extra(v.roman, roman_size, true);
        let trans = extra(v.trans, trans_size, false);
        let h = |g: &Option<(Arc<Galley>, String)>| g.as_ref().map_or(0.0, |(g, _)| g.size().y + 2.0);
        let total = main.size().y + h(&roman) + h(&trans);
        let sense = if l.synced { Sense::click() } else { Sense::hover() };
        let (rect, mut resp) = ui.allocate_exact_size(vec2(width, total), sense);
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, text));

        let current = active == Some(i);
        let at = (i, (rect.top() - top).round() as i32);
        if current && follow.on && follow.last != Some(at) {
            ui.scroll_to_rect(rect, Some(Align::Center));
            follow.last = Some(at);
        }
        if l.synced {
            resp = resp.on_hover_cursor(CursorIcon::PointingHand);
            if resp.clicked() {
                if let Some(to) = l.seek_target(i, v.offset_ms) {
                    out.push(Action::SeekTo(to));
                    follow.on = true;
                }
            }
        }
        if !ui.is_rect_visible(rect) {
            continue;
        }

        let seen = ui.clip_rect();
        let faded = |c: Color32, y: f32| c.gamma_multiply(edge(y, seen, hc));
        let x = if align == Align::Center { rect.center().x } else { rect.left() };
        let pos = pos2(x, rect.top());
        // Distância até o verso atual (antes do 1º verso, até o começo da letra).
        let distance = if !l.synced { 0 } else { active.map_or(i + 1, |a| a.abs_diff(i)) };
        // 0 → 1 quando o verso entra, 1 → 0 quando sai (só os vizinhos animam).
        let lit = if distance <= 1 { ui.ctx().animate_bool_with_time(base.with(i), current, 0.28) } else { 0.0 };
        let mut fade = if l.synced { falloff(v.style, distance, hc) } else { 1.0 };
        if l.synced && resp.hovered() {
            fade = fade.max(0.9);
        }

        // Cor de quem não está sendo cantado e de quem está.
        let idle = match v.style {
            _ if !l.synced => theme::text(),
            LyricsStyle::AppleMusic | LyricsStyle::OpacityKaraoke | LyricsStyle::Spotlight => theme::text().gamma_multiply(fade),
            _ => theme::text_dim().gamma_multiply(fade),
        };
        let on = match v.style {
            LyricsStyle::Burn => hot,
            _ => super::now_playing::active_line_color(),
        };
        // `Burn`: o verso cantado esfria devagar.
        let mix = match v.style {
            LyricsStyle::Burn if !current => ui.ctx().animate_bool_with_time(base.with(("heat", i)), current, 1.2).max(lit),
            LyricsStyle::Burn => {
                ui.ctx().animate_bool_with_time(base.with(("heat", i)), true, 0.1);
                lit
            }
            _ => lit,
        };
        let mid = rect.top() + main.size().y / 2.0;
        match v.style {
            LyricsStyle::Spotlight => paint_spot(ui, rect, lit),
            LyricsStyle::LyricGlow => paint_glow(ui, pos, &main, theme::text(), lit * edge(mid, seen, hc)),
            LyricsStyle::Burn => paint_glow(ui, pos, &main, hot, lit * 0.8 * edge(mid, seen, hc)),
            _ => {}
        }
        let sung = if current { v.pos_ms().and_then(|p| l.sung(i, p)) } else { None };
        match sung {
            // Tempo por palavra: por cantar atenuado, cantado por cima.
            Some(s) if !blank => {
                let waiting = theme::text().gamma_multiply(if hc { 0.75 } else { 0.5 });
                ui.painter().galley(pos, main.clone(), faded(waiting, mid));
                paint_sung(ui, pos, &main, text, s, faded(on, mid));
            }
            _ => {
                ui.painter().galley(pos, main.clone(), faded(idle.lerp_to_gamma(on, mix), mid));
            }
        }

        let mut y = rect.top() + main.size().y + 2.0;
        // Romanização mais firme que a tradução, as duas abaixo do original.
        let tones = [
            (&roman, theme::text().gamma_multiply(0.86), theme::text_dim().gamma_multiply(fade)),
            (&trans, theme::text_dim(), theme::text_dim().gamma_multiply(fade * 0.85)),
        ];
        for (k, (slot, on, idle)) in tones.into_iter().enumerate() {
            let Some((g, text)) = slot else { continue };
            let color = if l.synced { idle.lerp_to_gamma(on, lit) } else { theme::text_dim() };
            ui.painter().galley(pos2(x, y), g.clone(), faded(color, y + g.size().y / 2.0));
            let r = Rect::from_min_size(pos2(rect.left(), y), vec2(width, g.size().y));
            ui.interact(r, base.with(("alt", k, i)), Sense::hover()).widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, text));
            y += g.size().y + 2.0;
        }
    }
}

/// Botão alternável em formato de pílula.
fn toggle_pill(ui: &mut Ui, label: &str, on: bool) -> egui::Response {
    let (fill, color, stroke) = if on {
        (theme::text(), theme::on_light(), egui::Stroke::NONE)
    } else {
        (Color32::TRANSPARENT, theme::text(), egui::Stroke::new(1.0_f32, theme::outline()))
    };
    let b = egui::Button::new(egui::RichText::new(label).font(theme::font_bold(13.0)).color(color)).fill(fill).stroke(stroke).corner_radius(15).min_size(vec2(0.0, 30.0));
    let r = ui.add(b);
    r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, label));
    r.on_hover_cursor(CursorIcon::PointingHand)
}

/// Situação de uma versão ligada, para a dica do botão.
fn status_hint(load: &Load<Vec<String>>, nothing: &str) -> Option<String> {
    match load {
        Load::Loading => Some("Carregando…".into()),
        Load::Failed(_) => Some("Indisponível agora; desligue e ligue para tentar de novo.".into()),
        Load::Ready(v) if v.iter().all(String::is_empty) => Some(nothing.into()),
        _ => None,
    }
}

/// As duas pílulas (`あa Romaji`, `文A Translation`).
pub fn version_pills(ui: &mut Ui, prefs: Prefs, alts: &Alts, out: &mut Vec<Action>) {
    let hint = |title: &str, extra: Option<String>| match extra {
        Some(e) => format!("{title}\n{e}"),
        None => title.to_owned(),
    };
    let mut romaji = |ui: &mut Ui| {
        let extra = prefs.romaji.then(|| status_hint(&alts.roman, "Esta letra já está no alfabeto latino (ou não tem leitura disponível).")).flatten();
        let r = toggle_pill(ui, ROMAJI, prefs.romaji);
        if r.on_hover_text(hint("Romanização: a pronúncia em letras latinas sob cada verso (feita no próprio PC)", extra)).clicked() {
            out.push(Action::LyricsRomaji(!prefs.romaji));
        }
    };
    // Romaji sempre à esquerda, também num layout da direita para a esquerda.
    let rtl = ui.layout().prefer_right_to_left();
    if !rtl {
        romaji(ui);
    }
    let extra = prefs.translate.then(|| status_hint(&alts.trans, "A letra já está no seu idioma.")).flatten();
    let r = toggle_pill(ui, TRANSLATION, prefs.translate);
    let picked = r.on_hover_text(hint("Tradução sob cada verso (os versos são enviados ao serviço MyMemory; o idioma fica em Configurações › Aparência)", extra)).clicked();
    if rtl {
        romaji(ui);
    }
    if picked {
        out.push(Action::LyricsTranslation(!prefs.translate));
    }
}

/// A− / A+: tamanho da letra.
pub fn size_controls(ui: &mut Ui, zoom: i8, out: &mut Vec<Action>) {
    for (text, name, step) in [("A−", SMALLER, -1_i8), ("A+", LARGER, 1)] {
        let enabled = (zoom + step).abs() <= MAX_LYRICS_ZOOM;
        let b = egui::Button::new(egui::RichText::new(text).font(theme::font(13.0))).corner_radius(12).min_size(vec2(34.0, 26.0));
        let r = ui.add_enabled(enabled, b);
        r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, name));
        if r.on_hover_text(name).clicked() {
            out.push(Action::LyricsZoom(step));
        }
    }
}

/// Seletor de estilo.
pub fn style_picker(ui: &mut Ui, style: LyricsStyle, out: &mut Vec<Action>) {
    ui.name_inputs(STYLE, |ui| {
        egui::ComboBox::from_id_salt("lyrics-style").width(138.0).selected_text(egui::RichText::new(style.label()).font(theme::font(13.0))).show_ui(ui, |ui| {
            for s in LyricsStyle::ALL {
                if ui.selectable_label(s == style, s.label()).on_hover_text(s.describe()).clicked() && s != style {
                    out.push(Action::LyricsStyle(s));
                }
            }
        })
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A queda é gradual (nunca aumenta com a distância), tem piso e some no Alto Contraste.
    #[test]
    fn v210_falloff_is_monotonic_with_a_floor() {
        for s in LyricsStyle::ALL {
            let f: Vec<f32> = (0..40).map(|d| falloff(s, d, false)).collect();
            assert_eq!(f[0], 1.0);
            assert!(f.windows(2).all(|w| w[1] <= w[0]), "{s:?}: {f:?}");
            assert!(f[39] >= 0.2, "{s:?} continua legível ao rolar");
            assert!((1..9).all(|d| falloff(s, d, true) == 1.0), "{s:?} no Alto Contraste");
        }
    }

    #[test]
    fn v210_edges_fade_out() {
        let area = Rect::from_min_max(pos2(0.0, 100.0), pos2(10.0, 500.0));
        assert_eq!([100.0, 120.0, 300.0, 480.0, 520.0].map(|y| edge(y, area, false)), [0.0, 0.5, 1.0, 0.5, 0.0]);
        assert_eq!(edge(100.0, area, true), 1.0);
    }

    /// Só tamanhos da escala, em hierarquia: original > romanização ≥ tradução.
    #[test]
    fn v210_stacked_sizes_stay_on_the_scale() {
        for main in [15.0, 18.0, 20.0, 24.0, 34.0, 44.0] {
            let (r, t) = sizes(main);
            assert!(main > r && r >= t, "{main}: {r}/{t}");
            assert_eq!((theme::snap(r), theme::snap(t)), (r, t));
        }
    }
}
