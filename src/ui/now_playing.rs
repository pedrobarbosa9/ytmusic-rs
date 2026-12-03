//! v1.6: tela imersiva **Tocando agora** (tecla F ou ⌃ na barra do player; Esc
//! ou ⌄ fecha). Capa em alta resolução, fundo em degradê com as cores
//! dominantes da capa (sempre com contraste para o texto do tema) e a letra
//! sincronizada centralizada: clicar num verso pula para ele, e os botões
//! −0,5 s / +0,5 s ajustam a sincronia da faixa (lembrada por `video_id` no
//! SQLite; vale também na aba Letras do painel).
//!
//! A barra do player continua embaixo (controles e progresso); a barra lateral
//! e o painel somem enquanto a tela está aberta. Nenhuma fonte nova: só os
//! tamanhos de `theme::SIZES`.

use std::time::Duration;

use eframe::egui::{self, pos2, vec2, Align, Align2, Color32, CursorIcon, Rect, Sense, Ui};

use super::actions::Action;
use super::panel::Load;
use super::theme;
use super::thumbs::{Shape, ThumbCache};
use super::widgets::{self, text_line};
use crate::models::{lyrics_offset_label, speed_label, Lyrics, Track, LYRICS_OFFSET_STEP_MS};

pub const TITLE: &str = "Tocando agora";
/// Nome acessível do ⌄ (fecha a tela).
pub const CLOSE: &str = "Fechar Tocando agora";
/// Nome acessível do ⌃ da barra do player (abre a tela).
pub const OPEN: &str = "Abrir Tocando agora";
pub const SYNC_EARLIER: &str = "Adiantar a letra 0,5 s";
pub const SYNC_LATER: &str = "Atrasar a letra 0,5 s";
pub const SYNC_RESET: &str = "Zerar a sincronia da letra";
pub const FOLLOW: &str = "↻  Acompanhar a letra";
/// Largura mínima para capa e letra lado a lado.
pub const WIDE_MIN: f32 = 960.0;
/// Altura da faixa do visualizador no rodapé da tela.
const VIZ_H: f32 = 56.0;

/// Estado da tela entre frames.
pub struct NowPlayingUi {
    pub open: bool,
    /// Rolagem automática da letra (desliga quando o usuário rola à mão).
    follow: bool,
    last_line: Option<usize>,
    video_id: Option<String>,
}

impl Default for NowPlayingUi {
    fn default() -> Self {
        Self { open: false, follow: true, last_line: None, video_id: None }
    }
}

/// O que a tela mostra (montado pelo app a cada frame).
pub struct View<'a> {
    pub track: Option<&'a Track>,
    pub lyrics: &'a Load<Option<Lyrics>>,
    pub position: Duration,
    /// Ajuste de sincronia da faixa atual (ms; > 0 atrasa a letra).
    pub offset_ms: i32,
    pub speed: f32,
    /// Níveis do visualizador (0..1) quando ligado.
    pub viz: Option<&'a [f32]>,
}

fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round().clamp(0.0, 255.0) as u8;
    Color32::from_rgb(l(a.r(), b.r()), l(a.g(), b.g()), l(a.b(), b.b()))
}

/// Tom da capa misturado ao fundo do tema até o texto secundário ter ≥ 4,5:1
/// (e o principal, ≥ 7:1) sobre ele — em qualquer tema, com qualquer capa.
pub fn readable_tint(cover: Color32) -> Color32 {
    tint_over(cover, theme::bg(), theme::text(), theme::text_dim())
}

fn tint_over(cover: Color32, bg: Color32, text: Color32, dim: Color32) -> Color32 {
    let mut c = mix(bg, cover, 0.45);
    for _ in 0..12 {
        if theme::contrast_ratio(dim, c) >= 4.5 && theme::contrast_ratio(text, c) >= 7.0 {
            break;
        }
        c = mix(c, bg, 0.3);
    }
    c
}

/// v1.8.1: tom discreto da capa sobre uma superfície pequena (`base`, o fundo do
/// mini-player). Colore, não clareia: a força é proporcional à saturação da cor
/// da capa (até 30%; capa branca, preta ou cinza = `base`, então o escuro/OLED
/// continua escuro). Recua para `base` até o texto ter ≥ 7:1, o secundário
/// ≥ 4,5:1 e o destaque (barra de progresso, 3:1 de componente) não perder
/// contraste em relação à própria `base`. Sem combinação boa = `base`.
pub fn subtle_tint(cover: Color32, base: Color32, p: &theme::Palette) -> Color32 {
    let accent_min = theme::contrast_ratio(p.accent, base).min(3.0);
    let ok =
        |c: Color32| theme::contrast_ratio(p.text, c) >= 7.0 && theme::contrast_ratio(p.text_dim, c) >= 4.5 && theme::contrast_ratio(p.accent, c) >= accent_min;
    let (hi, lo) = (cover.r().max(cover.g()).max(cover.b()), cover.r().min(cover.g()).min(cover.b()));
    let chroma = (hi - lo) as f32 / 255.0;
    let strength = (0.40 * chroma).min(0.30);
    if strength < 0.03 {
        return base;
    }
    let mut c = mix(base, cover, strength);
    for _ in 0..10 {
        if ok(c) {
            return c;
        }
        c = mix(c, base, 0.35);
    }
    base
}

/// Degradê vertical de 3 paradas (topo → meio → fundo do tema).
fn backdrop(ui: &Ui, rect: Rect, colors: Option<[Color32; 2]>) {
    let bg = theme::bg();
    let (top, mid) = match colors {
        Some([main, mean]) => (readable_tint(main), readable_tint(mix(main, mean, 0.5))),
        None => (mix(bg, theme::surface(), 0.8), mix(bg, theme::surface(), 0.4)),
    };
    let mut mesh = egui::Mesh::default();
    let ys = [rect.top(), rect.top() + rect.height() * 0.45, rect.bottom()];
    for (y, c) in ys.into_iter().zip([top, mid, bg]) {
        mesh.colored_vertex(pos2(rect.left(), y), c);
        mesh.colored_vertex(pos2(rect.right(), y), c);
    }
    for k in 0..2u32 {
        let i = k * 2;
        mesh.add_triangle(i, i + 1, i + 2);
        mesh.add_triangle(i + 1, i + 3, i + 2);
    }
    ui.painter().add(egui::Shape::mesh(mesh));
}

/// Botão redondo com divisa (⌃ abre, ⌄ fecha), desenhada à mão (a fonte não
/// tem um glifo de "expandir" confiável). Nome acessível em `label`.
pub fn chevron_button(ui: &mut Ui, up: bool, on: bool, label: &str) -> egui::Response {
    let side = 34.0;
    let (rect, resp) = ui.allocate_exact_size(vec2(side, side), Sense::click());
    if on {
        ui.painter().circle_filled(rect.center(), side / 2.0, theme::toggle_on());
    } else if resp.hovered() {
        ui.painter().circle_filled(rect.center(), side / 2.0, theme::icon_hover());
    }
    let c = rect.center();
    let (dx, dy) = (7.0, if up { -3.5 } else { 3.5 });
    let stroke = egui::Stroke::new(2.0_f32, if on || resp.hovered() { theme::text() } else { theme::text_dim() });
    ui.painter().line_segment([pos2(c.x - dx, c.y - dy), pos2(c.x, c.y + dy)], stroke);
    ui.painter().line_segment([pos2(c.x, c.y + dy), pos2(c.x + dx, c.y - dy)], stroke);
    let name = label.to_owned();
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &name));
    widgets::focus_ring(ui, &resp, rect.center(), side / 2.0);
    resp.on_hover_cursor(CursorIcon::PointingHand)
}

/// Cor do verso atual: o texto principal; nos temas em que ele quase não se
/// distingue do secundário (Alto Contraste: 255 × 225), o destaque.
pub fn active_line_color() -> Color32 {
    if theme::high_contrast() {
        theme::accent()
    } else {
        theme::text()
    }
}

/// Barras do espectro (`levels` 0..1) apoiadas na base de `rect`.
pub fn paint_spectrum(ui: &Ui, rect: Rect, levels: &[f32], color: Color32) {
    if levels.is_empty() || rect.width() <= 0.0 {
        return;
    }
    let step = rect.width() / levels.len() as f32;
    let gap = (step * 0.25).clamp(1.0, 4.0);
    for (i, l) in levels.iter().enumerate() {
        let h = (l.clamp(0.0, 1.0) * rect.height()).max(1.0);
        let x = rect.left() + i as f32 * step;
        let bar = Rect::from_min_max(pos2(x + gap / 2.0, rect.bottom() - h), pos2(x + step - gap / 2.0, rect.bottom()));
        ui.painter().rect_filled(bar, 2, color);
    }
}

pub fn show(ui: &mut Ui, st: &mut NowPlayingUi, v: View<'_>, thumbs: &mut ThumbCache, out: &mut Vec<Action>) {
    let full = ui.max_rect();
    let vid = v.track.map(|t| t.video_id.clone());
    if vid != st.video_id {
        st.video_id = vid;
        st.follow = true;
        st.last_line = None;
    }
    let wide = full.width() >= WIDE_MIN;
    let ppp = ui.ctx().pixels_per_point();
    let viz_h = if v.viz.is_some() { VIZ_H } else { 0.0 };
    let body = Rect::from_min_max(pos2(full.left() + 24.0, full.top() + 60.0), pos2(full.right() - 24.0, full.bottom() - 12.0 - viz_h));
    // Altura do bloco de texto sob a capa (larga): título, artista, tags e, com
    // álbum (v1.8.1), a linha dele.
    let info_h = if v.track.and_then(|t| t.album.as_deref()).is_some_and(|a| !a.is_empty()) { 112.0 } else { 96.0 };
    // Capa: grande à esquerda (larga) ou pequena no topo (estreita).
    let cover_side = if wide {
        (body.width() * 0.40).min(body.height() - info_h).clamp(160.0, 620.0)
    } else {
        (body.height() * 0.28).clamp(72.0, 140.0)
    };
    let cover_px = (cover_side * ppp).round() as u32;
    let thumb_url = v.track.and_then(|t| t.thumbnail.as_deref());
    let colors = thumb_url.and_then(|u| thumbs.colors(u, cover_px, Shape::Square));
    backdrop(ui, full, colors);

    // Cabeçalho: ⌄ fecha + título da tela.
    let head = Rect::from_min_size(pos2(full.left() + 16.0, full.top() + 12.0), vec2(full.width() - 32.0, 36.0));
    ui.scope_builder(egui::UiBuilder::new().max_rect(head), |ui| {
        ui.horizontal_centered(|ui| {
            if chevron_button(ui, false, false, CLOSE).on_hover_text("Fechar (Esc ou F)").clicked() {
                out.push(Action::NowPlaying(Some(false)));
            }
            ui.add_space(6.0);
            ui.label(egui::RichText::new(TITLE).font(theme::font_bold(15.0)).color(theme::text_dim()));
        });
    });

    let Some(track) = v.track else {
        ui.scope_builder(egui::UiBuilder::new().max_rect(body), |ui| {
            widgets::empty_state(ui, "♪", "Nada tocando", "Toque uma música para ver a capa e a letra aqui.", None, out);
        });
        return;
    };

    let (cover, info_pos, lyrics_rect) = if wide {
        let col_w = cover_side + 24.0;
        let top = body.top() + ((body.height() - cover_side - info_h) / 2.0).max(0.0);
        let cover = Rect::from_min_size(pos2(body.left() + 24.0, top), vec2(cover_side, cover_side));
        let lyr = Rect::from_min_max(pos2(body.left() + col_w + 48.0, body.top()), body.max);
        (cover, pos2(cover.left(), cover.bottom() + 16.0), lyr)
    } else {
        let cover = Rect::from_min_size(body.min, vec2(cover_side, cover_side));
        let lyr = Rect::from_min_max(pos2(body.left(), cover.bottom() + 16.0), body.max);
        (cover, pos2(cover.right() + 16.0, cover.top() + (cover_side - 72.0).max(0.0) / 2.0), lyr)
    };
    widgets::thumb(ui, thumbs, thumb_url, cover, 10);
    if thumb_url.is_none() {
        ui.painter().text(cover.center(), Align2::CENTER_CENTER, "♪", theme::font(44.0), theme::text_dim());
    }
    let info_w = if wide { cover_side } else { body.right() - info_pos.x };
    let title_font = theme::font_bold(if wide { 24.0 } else { 20.0 });
    let r = text_line(ui, info_pos, &track.title, title_font, theme::text(), info_w);
    label_rect(ui, r, "np-title", &track.title);
    let album = track.album.as_deref().filter(|a| !a.is_empty());
    // v1.8.1 (hierarquia): larga = artista (15) e álbum (13, mais discreto) em
    // linhas próprias, como título › artista › álbum; estreita (capa pequena ao
    // lado) = uma linha "artista • álbum", que cabe na altura da capa.
    let split = wide && album.is_some();
    let mut sub = track.artist.clone();
    if let Some(a) = album.filter(|_| !split) {
        if !sub.is_empty() {
            sub.push_str("  •  ");
        }
        sub.push_str(a);
    }
    let r = text_line(ui, info_pos + vec2(0.0, 34.0), &sub, theme::font(15.0), theme::text_dim(), info_w);
    label_rect(ui, r, "np-sub", &sub);
    let mut tags_y = 58.0;
    if let Some(a) = album.filter(|_| split) {
        let r = text_line(ui, info_pos + vec2(0.0, 56.0), a, theme::font(13.0), theme::text_dim(), info_w);
        label_rect(ui, r, "np-album", a);
        tags_y = 76.0;
    }
    let mut tags = Vec::new();
    if (v.speed - 1.0).abs() > 0.01 {
        tags.push(format!("Velocidade {}", speed_label(v.speed)));
    }
    if track.is_local() {
        tags.push("Arquivo do PC".to_owned());
    }
    if !tags.is_empty() {
        let text = tags.join("  •  ");
        let r = text_line(ui, info_pos + vec2(0.0, tags_y), &text, theme::font(13.0), theme::text_dim(), info_w);
        label_rect(ui, r, "np-tags", &text);
    }

    ui.scope_builder(egui::UiBuilder::new().max_rect(lyrics_rect), |ui| lyrics(ui, st, &v, wide, out));

    if let Some(levels) = v.viz {
        let r = Rect::from_min_max(pos2(full.left() + 24.0, full.bottom() - VIZ_H - 4.0), pos2(full.right() - 24.0, full.bottom() - 4.0));
        paint_spectrum(ui, r, levels, theme::accent().gamma_multiply(0.75));
    }
}

/// Texto desenhado à mão ganha nome acessível (no egui 0.37 sem `WidgetInfo`
/// nada entra na árvore de acessibilidade).
fn label_rect(ui: &Ui, r: Rect, id: &str, text: &str) {
    let resp = ui.interact(r, ui.scope_id().with(id), Sense::hover());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, text));
}

/// Controles de sincronia (−0,5 s / +0,5 s / zerar) — também na aba Letras.
pub fn sync_controls(ui: &mut Ui, offset_ms: i32, out: &mut Vec<Action>) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.label(egui::RichText::new(format!("Sincronia: {}", lyrics_offset_label(offset_ms))).font(theme::font(13.0)).color(theme::text_dim()))
            .on_hover_text("Letra adiantada? Use +0,5 s (atrasa a letra). Atrasada? Use −0,5 s. Fica salvo para esta música.");
        let small = |ui: &mut Ui, text: &str, name: &str, enabled: bool| {
            let b = egui::Button::new(egui::RichText::new(text).font(theme::font(13.0))).corner_radius(12).min_size(vec2(0.0, 26.0));
            let r = ui.add_enabled(enabled, b);
            let name = name.to_owned();
            r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, &name));
            r.on_hover_text(name.as_str()).clicked()
        };
        if small(ui, "−0,5 s", SYNC_EARLIER, true) {
            out.push(Action::LyricsOffset(-LYRICS_OFFSET_STEP_MS));
        }
        if small(ui, "+0,5 s", SYNC_LATER, true) {
            out.push(Action::LyricsOffset(LYRICS_OFFSET_STEP_MS));
        }
        if small(ui, "Zerar", SYNC_RESET, offset_ms != 0) {
            out.push(Action::LyricsOffset(0));
        }
    });
}

fn centered_note(ui: &mut Ui, msg: &str) {
    ui.add_space(32.0);
    ui.vertical_centered(|ui| ui.label(egui::RichText::new(msg).font(theme::font(15.0)).color(theme::text_dim())));
}

fn lyrics(ui: &mut Ui, st: &mut NowPlayingUi, v: &View<'_>, wide: bool, out: &mut Vec<Action>) {
    let l = match v.lyrics {
        Load::Idle | Load::Loading => return widgets::spinner_centered(ui, 48.0),
        Load::Failed(e) => return centered_note(ui, &format!("Não foi possível carregar a letra.\n{e}")),
        Load::Ready(None) => return centered_note(ui, "Letra indisponível para esta faixa"),
        Load::Ready(Some(l)) => l,
    };
    if l.synced {
        ui.horizontal(|ui| {
            sync_controls(ui, v.offset_ms, out);
            if !st.follow {
                ui.add_space(8.0);
                if ui.button(FOLLOW).clicked() {
                    st.follow = true;
                    st.last_line = None;
                }
            }
        });
        ui.add_space(8.0);
    }
    let active = l.active_line_at(v.position.as_millis() as u64, v.offset_ms);
    let size = if wide { 24.0 } else { 20.0 };
    let font = if l.synced { theme::font_bold(size) } else { theme::font(18.0) };
    let id = ("now-playing-lyrics", st.video_id.clone().unwrap_or_default());
    // Sem o esmaecimento das bordas do egui: ele pinta a cor do painel por cima do
    // degradê da capa (faixa escura/clara no topo da letra).
    ui.spacing_mut().scroll.fade.strength = 0.0;
    let area = egui::ScrollArea::vertical().id_salt(id).auto_shrink([false, false]);
    let shown = area.show(ui, |ui| {
        ui.with_layout(egui::Layout::top_down(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.y = if l.synced { 14.0 } else { 6.0 };
            // Respiro em cima: o verso atual fica no meio da área desde o 1º.
            ui.add_space(ui.available_height().min(240.0) * 0.3);
            for (i, line) in l.lines.iter().enumerate() {
                let text = if line.text.trim().is_empty() { if l.synced { "♪" } else { " " } } else { line.text.as_str() };
                let color = match active {
                    Some(a) if a == i => active_line_color(),
                    _ if l.synced => theme::text_dim(),
                    _ => theme::text(),
                };
                let label = egui::Label::new(egui::RichText::new(text).font(font.clone()).color(color)).wrap();
                if !l.synced {
                    ui.add(label);
                    continue;
                }
                let resp = ui.add(label.sense(Sense::click())).on_hover_cursor(CursorIcon::PointingHand);
                if resp.clicked() {
                    if let Some(to) = l.seek_target(i, v.offset_ms) {
                        out.push(Action::SeekTo(to));
                        st.follow = true;
                    }
                }
                if active == Some(i) && st.follow && st.last_line != Some(i) {
                    resp.scroll_to_me(Some(Align::Center));
                    st.last_line = Some(i);
                }
            }
            ui.add_space(24.0);
            if !l.source.is_empty() {
                ui.label(egui::RichText::new(&l.source).font(theme::font(12.0)).color(theme::text_dim()));
            }
            ui.add_space(ui.available_height().min(240.0) * 0.3);
        });
    });
    // Rolagem manual pausa o acompanhamento (como no site).
    let scrolled = ui.input(|i| i.smooth_scroll_delta.y != 0.0);
    if l.synced && scrolled && ui.rect_contains_pointer(shown.inner_rect) {
        st.follow = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// v1.8.1: o tom do mini-player, em todos os presets e com capas extremas,
    /// mantém texto ≥ 7:1, secundário ≥ 4,5:1 e o destaque da barra ≥ 3:1 (ou o
    /// contraste que o próprio fundo do tema já tinha); senão fica no fundo do tema.
    #[test]
    fn v181_subtle_tint_keeps_text_and_accent_contrast() {
        let covers = [
            Color32::WHITE,
            Color32::BLACK,
            Color32::from_rgb(255, 230, 0),
            Color32::from_rgb(200, 0, 30),
            Color32::from_rgb(255, 0, 51),
            Color32::from_rgb(30, 60, 220),
            Color32::from_rgb(20, 160, 90),
        ];
        let mut tinted = 0;
        for (id, _, p) in theme::presets() {
            for accent in ["", "#22c55e", "#1e3a8a", "#ffd600"] {
                let p = theme::with_accent(p, accent);
                for cover in covers {
                    let c = subtle_tint(cover, p.player, &p);
                    if c == p.player {
                        continue;
                    }
                    tinted += 1;
                    let tag = format!("{id} {accent} {cover:?} → {c:?}");
                    assert!(theme::contrast_ratio(p.text, c) >= 7.0, "{tag}");
                    assert!(theme::contrast_ratio(p.text_dim, c) >= 4.5, "{tag}");
                    assert!(theme::contrast_ratio(p.accent, c) >= theme::contrast_ratio(p.accent, p.player).min(3.0), "{tag}");
                }
            }
        }
        assert!(tinted > 40, "o tom aparece na maioria das combinações ({tinted})");
        // Capa sem cor (branca, preta, cinza): o fundo do tema não muda — o escuro
        // continua escuro (o tom colore, não clareia).
        for (_, _, p) in theme::presets() {
            for gray in [Color32::WHITE, Color32::BLACK, Color32::from_gray(128), Color32::from_rgb(230, 228, 225)] {
                assert_eq!(subtle_tint(gray, p.player, &p), p.player);
            }
        }
    }

    #[test]
    fn v16_readable_tint_keeps_text_contrast_on_any_cover() {
        for p in [theme::Palette::DEFAULT, theme::presets()[4].2] {
            for cover in [Color32::WHITE, Color32::BLACK, Color32::from_rgb(255, 230, 0), Color32::from_rgb(200, 0, 30), Color32::from_rgb(30, 60, 220)] {
                // Paleta explícita (outros testes trocam a global em paralelo).
                let c = tint_over(cover, p.bg, p.text, p.text_dim);
                assert!(theme::contrast_ratio(p.text, c) >= 7.0, "{cover:?} sobre {:?}", p.bg);
                assert!(theme::contrast_ratio(p.text_dim, c) >= 4.5, "{cover:?} sobre {:?}", p.bg);
            }
        }
    }
}
