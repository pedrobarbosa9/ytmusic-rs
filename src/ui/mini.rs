//! Mini-player: a janela compacta (Ctrl+M, ⋮ da barra ou bandeja).
//!
//! v1.8.1: reorganizado em duas áreas, com a mesma hierarquia da barra do player
//! e da Tocando agora. **Informação**: capa, título (negrito), artista (ou quem
//! pediu, no Song Request) e — com altura sobrando — o álbum, mais as ações da
//! janela no canto (sempre no topo, voltar à janela completa), separadas dos
//! controles. **Reprodução**: Anterior, Reproduzir/Pausar em destaque (círculo
//! preenchido, a linguagem do `pill` principal), Próxima, Gostei, o tempo quando
//! cabe e o progresso no rodapé. O fundo recebe um tom discreto da capa
//! ([`super::now_playing::subtle_tint`]: contraste do texto e do destaque
//! garantidos; nunca no Alto Contraste), com transição de 0,35 s entre as faixas.
//!
//! O layout é puro ([`layout`]) e se adapta ao tamanho: capa limitada pela
//! largura (janela alta não empurra o texto para fora), bloco centralizado na
//! vertical e o tempo só aparece quando não aperta os controles. Nenhuma
//! animação contínua: o repaint continua o do app (500 ms tocando, nada oculto).

use std::time::Duration;

use eframe::egui::{self, pos2, vec2, Align2, Color32, Rect, Sense, Ui};

use super::player_bar::PlayerAction;
use super::thumbs::{Shape, ThumbCache};
use super::{likes, now_playing, queue, theme, widgets};
use crate::audio::engine::Status;
use crate::audio::PlaybackState;
use crate::models::{fmt_duration, LikeStatus, Track};

/// Nomes acessíveis (e dicas) das ações da janela.
pub const PIN: &str = "Sempre no topo";
pub const EXPAND: &str = "Janela completa";
/// Margem interna do painel do mini-player.
pub const MARGIN: i8 = 10;
/// Largura das duas ações da janela (canto superior direito).
pub const ACTIONS_W: f32 = 64.0;
/// Diâmetro do Reproduzir/Pausar.
pub const PLAY_D: f32 = 36.0;
/// Altura a partir da qual o bloco ganha a linha do álbum.
const ROOMY_H: f32 = 150.0;

/// O que o mini-player mostra (montado pelo app a cada frame).
pub struct View<'a> {
    pub track: Option<&'a Track>,
    pub status: &'a Status,
    pub loading: bool,
    pub like: Option<LikeStatus>,
    /// Gostei clicável (logado; o `--shots` desenha sem conta).
    pub can_like: bool,
    pub on_top: bool,
    /// v2.1.1: o player espera a rede voltar (no lugar do artista: aqui não há faixa de aviso).
    pub waiting: Option<crate::util::net::NetIssue>,
}

/// Linha do artista enquanto a rede não volta.
pub const WAITING: &str = "Sem rede: retomo sozinho";

pub enum Out {
    Player(PlayerAction),
    ToggleTop,
    Expand,
}

/// Retângulos do mini-player dentro da área útil `full` (pontos lógicos).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Layout {
    pub cover: Rect,
    /// Coluna de texto: início, largura do título/artista (sem as ações) e topo.
    pub text_x: f32,
    pub text_w: f32,
    pub top: f32,
    /// Linha do álbum (janela alta e faixa com álbum).
    pub album: bool,
    pub actions: Rect,
    pub controls: Rect,
    /// Linha de base da barra de progresso (fundo do bloco) e seu início/fim.
    pub bar_y: f32,
    pub bar_x: [f32; 2],
}

/// Layout puro (testado de 320×112 a 600×220 nas escalas do Windows).
pub fn layout(full: Rect, has_album: bool) -> Layout {
    let roomy = full.height() >= ROOMY_H;
    let album = roomy && has_album;
    let block_h = if roomy { 132.0 } else { full.height().min(112.0) };
    let top = full.center().y - block_h / 2.0;
    // Capa quadrada: a altura manda, mas nunca mais que 34% da largura.
    let side = (full.height() - 6.0).min(full.width() * 0.34).max(40.0);
    let cover = Rect::from_center_size(pos2(full.left() + side / 2.0, full.center().y), vec2(side, side));
    let text_x = cover.right() + 12.0;
    let actions = Rect::from_min_size(pos2(full.right() - ACTIONS_W, top - 4.0), vec2(ACTIONS_W, 32.0));
    let text_w = (actions.left() - 6.0 - text_x).max(10.0);
    let controls_top = top + if album { 60.0 } else { 42.0 };
    let controls = Rect::from_min_max(pos2(text_x - 4.0, controls_top), pos2(full.right(), top + block_h - 10.0));
    Layout { cover, text_x, text_w, top, album, actions, controls, bar_y: top + block_h - 2.0, bar_x: [text_x, full.right()] }
}

/// "1:02 / 3:45" (só o decorrido quando a duração é desconhecida).
pub fn time_label(pos: Duration, dur: Duration) -> String {
    if dur.is_zero() {
        fmt_duration(pos)
    } else {
        format!("{} / {}", fmt_duration(pos.min(dur)), fmt_duration(dur))
    }
}

/// Cor de fundo do mini-player: o tom da capa sobre `theme::player()` com
/// transição suave (anima só enquanto muda; parado, nenhum repaint extra).
pub fn fill(ctx: &egui::Context, thumbs: &ThumbCache, track: Option<&Track>) -> Color32 {
    let base = theme::player();
    let full = ctx.content_rect().shrink(MARGIN as f32);
    let l = layout(full, false);
    let px = (l.cover.width() * ctx.pixels_per_point()).round() as u32;
    let target = match track.and_then(|t| t.thumbnail.as_deref()).and_then(|u| thumbs.colors(u, px, Shape::Square)) {
        Some([main, _]) if !theme::high_contrast() => now_playing::subtle_tint(main, base, &theme::current()),
        _ => base,
    };
    let id = egui::Id::unique("mini-fill");
    let ch = |i: u64, v: u8| ctx.animate_value_with_time(id.with(i), v as f32, 0.35).round().clamp(0.0, 255.0) as u8;
    Color32::from_rgb(ch(0, target.r()), ch(1, target.g()), ch(2, target.b()))
}

pub fn show(ui: &mut Ui, v: &View<'_>, thumbs: &mut ThumbCache) -> Option<Out> {
    let mut out = None;
    let full = ui.max_rect();
    let track = v.track;
    let album = track.and_then(|t| t.album.as_deref()).filter(|a| !a.is_empty());
    let l = layout(full, album.is_some());
    let url = track.and_then(|t| t.thumbnail.as_deref());
    widgets::thumb(ui, thumbs, url, l.cover, 6);
    if url.is_none() {
        ui.painter().text(l.cover.center(), Align2::CENTER_CENTER, "♪", theme::font(24.0), theme::text_dim());
    }

    // --- Informação: título, artista/pedido e álbum; texto inteiro na dica e no leitor de tela.
    match track {
        Some(t) => {
            let (sub, sub_color) = match v.waiting {
                Some(_) => (WAITING.to_owned(), theme::warning()),
                None => (queue::subtitle(t), theme::text_dim()),
            };
            let r1 = widgets::text_line(ui, pos2(l.text_x, l.top + 2.0), &t.title, theme::font_bold(15.0), theme::text(), l.text_w);
            let mut r = r1.union(widgets::text_line(ui, pos2(l.text_x, l.top + 22.0), &sub, theme::font(13.0), sub_color, l.text_w));
            let mut full_text = format!("{} — {sub}", t.title);
            if let Some(a) = album.filter(|_| l.album) {
                r = r.union(widgets::text_line(ui, pos2(l.text_x, l.top + 40.0), a, theme::font(12.0), theme::text_dim(), l.text_w));
                full_text.push_str(&format!(" • {a}"));
            }
            let resp = ui.interact(r, ui.scope_id().with("mini-info"), Sense::hover());
            resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &full_text));
            resp.on_hover_text(full_text.as_str());
        }
        None => {
            widgets::text_line(ui, pos2(l.text_x, l.top + 10.0), "Nada tocando", theme::font(14.0), theme::text_dim(), l.text_w);
        }
    }

    // --- Ações da janela (canto): separadas dos controles de reprodução.
    ui.scope_builder(egui::UiBuilder::new().max_rect(l.actions), |ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            let r = widgets::icon_button(ui, "🗖", 15.0, true).on_hover_text("Voltar à janela completa (Ctrl+M)");
            r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, EXPAND));
            if r.clicked() {
                out = Some(Out::Expand);
            }
            let pin = if v.on_top { "📌" } else { "📍" };
            let r = widgets::icon_button(ui, pin, 15.0, true).on_hover_text(if v.on_top { "Sempre no topo: ligado" } else { "Sempre no topo: desligado" });
            r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, v.on_top, PIN));
            if r.clicked() {
                out = Some(Out::ToggleTop);
            }
        });
    });

    // --- Reprodução: Anterior, Reproduzir/Pausar (destaque), Próxima e Gostei.
    let has = track.is_some();
    let used = ui
        .scope_builder(egui::UiBuilder::new().max_rect(l.controls), |ui| {
            ui.horizontal_centered(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                if widgets::icon_button(ui, "⏮", 18.0, has).on_hover_text("Anterior").clicked() {
                    out = Some(Out::Player(PlayerAction::Prev));
                }
                let playing = matches!(v.status.state, PlaybackState::Playing | PlaybackState::Buffering);
                if v.loading || v.status.state == PlaybackState::Loading {
                    let (r, _) = ui.allocate_exact_size(vec2(PLAY_D, PLAY_D), Sense::hover());
                    ui.put(r, egui::Spinner::new().size(22.0).color(theme::text()));
                } else if widgets::play_button(ui, playing, PLAY_D, has).on_hover_text("Reproduzir/pausar (espaço)").clicked() {
                    out = Some(Out::Player(PlayerAction::TogglePause));
                }
                if widgets::icon_button(ui, "⏭", 18.0, has).on_hover_text("Próxima").clicked() {
                    out = Some(Out::Player(PlayerAction::Next));
                }
                // Gostei: o mesmo polegar vetorial das listas (arquivo do PC não tem, como na barra).
                if let Some(t) = track.filter(|t| !t.is_local()) {
                    let (r, _) = ui.allocate_exact_size(vec2(likes::BUTTON_W + 6.0, 28.0), Sense::hover());
                    if let Some(s) = likes::row_button(ui, r.center(), ui.scope_id().with(("mini-like", &t.video_id)), v.like, true, v.can_like) {
                        out = Some(Out::Player(PlayerAction::SetLike(s)));
                    }
                }
            })
            .response
            .rect
        })
        .inner;

    // --- Tempo (quando cabe à direita dos controles) e progresso no rodapé.
    let dur = v.status.duration.or(track.and_then(|t| t.duration)).unwrap_or_default();
    if has {
        let time = time_label(v.status.position, dur);
        let galley = ui.painter().layout_no_wrap(time.clone(), theme::font(12.0), theme::text_dim());
        if l.controls.right() - used.right() >= galley.size().x + 12.0 {
            let pos = pos2(l.controls.right() - galley.size().x, l.controls.center().y - galley.size().y / 2.0);
            let r = Rect::from_min_size(pos, galley.size());
            ui.painter().galley(pos, galley, theme::text_dim());
            let name = format!("Tempo: {time}");
            ui.interact(r, ui.scope_id().with("mini-time"), Sense::hover()).widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &name));
        }
    }
    if let Some(a) = progress(ui, &l, v.status, dur) {
        out = Some(Out::Player(a));
    }
    out
}

/// Progresso fino: clique ou arraste para pular (engrossa sob o mouse, com a bolinha e o tempo).
fn progress(ui: &mut Ui, l: &Layout, status: &Status, dur: Duration) -> Option<PlayerAction> {
    let [x0, x1] = l.bar_x;
    let w = (x1 - x0).max(1.0);
    let hit_rect = Rect::from_min_max(pos2(x0, l.bar_y - 10.0), pos2(x1, l.bar_y + 2.0));
    let hit = ui.interact(hit_rect, ui.scope_id().with("mini-seek"), Sense::click_and_drag());
    let hot = (hit.hovered() || hit.dragged()) && !dur.is_zero();
    let thick = if hot { 5.0 } else { 3.0 };
    let bar = Rect::from_min_size(pos2(x0, l.bar_y - thick), vec2(w, thick));
    let pointer_frac = hit.interact_pointer_pos().map(|p| ((p.x - bar.left()) / bar.width()).clamp(0.0, 1.0));
    let played = if dur.is_zero() { 0.0 } else { (status.position.as_secs_f32() / dur.as_secs_f32()).clamp(0.0, 1.0) };
    let frac = if hit.dragged() { pointer_frac.unwrap_or(played) } else { played };
    ui.painter().rect_filled(bar, 2, theme::progress_track());
    ui.painter().rect_filled(Rect::from_min_size(bar.min, vec2(w * frac, thick)), 2, theme::accent());
    if hot {
        ui.painter().circle_filled(pos2(bar.left() + w * frac, bar.center().y), 6.0, theme::accent());
        if let Some(f) = pointer_frac.or_else(|| hit.hover_pos().map(|p| ((p.x - bar.left()) / bar.width()).clamp(0.0, 1.0))) {
            hit.clone().on_hover_text_at_pointer(fmt_duration(dur.mul_f32(f)));
        }
    }
    hit.widget_info(|| egui::WidgetInfo::slider(!dur.is_zero(), status.position.as_secs_f64(), "Posição"));
    if hit.dragged() {
        ui.ctx().request_repaint();
    }
    if (hit.clicked() || hit.drag_stopped()) && !dur.is_zero() {
        return pointer_frac.map(|f| PlayerAction::Seek(dur.mul_f32(f)));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Tamanhos do mini-player (área útil = janela − 2 × margem): mínimo, padrão,
    /// largo e baixo (redimensionado pelo usuário) e alto. Nada sai da área útil,
    /// capa e texto não se sobrepõem, controles ficam abaixo do texto e acima da barra.
    #[test]
    fn v181_mini_layout_fits_every_size() {
        for [w, h] in [[320.0, 112.0], [420.0, 132.0], [600.0, 112.0], [420.0, 220.0], [600.0, 220.0], [900.0, 400.0]] {
            for album in [false, true] {
                let full = Rect::from_min_size(pos2(10.0, 10.0), vec2(w, h)).shrink(MARGIN as f32);
                let l = layout(full, album);
                let tag = format!("{w}x{h} álbum={album}");
                assert!(full.expand(0.5).contains_rect(l.cover), "{tag}: capa {:?}", l.cover);
                assert!((l.cover.width() - l.cover.height()).abs() < 0.01, "{tag}: capa quadrada");
                assert!(l.cover.width() <= full.width() * 0.34 + 0.01, "{tag}: capa não engole a largura");
                assert!(l.text_x > l.cover.right(), "{tag}: texto depois da capa");
                assert!(l.text_w >= 120.0, "{tag}: título com espaço ({})", l.text_w);
                assert!(full.expand(0.5).contains_rect(l.actions) || l.actions.top() >= full.top() - 4.5, "{tag}: ações {:?}", l.actions);
                assert!(l.actions.right() <= full.right() + 0.5);
                assert!(l.controls.height() >= PLAY_D + 2.0, "{tag}: controles {:?}", l.controls);
                assert!(l.controls.bottom() <= l.bar_y - 8.0, "{tag}: controles acima da barra");
                assert!(l.bar_y <= full.bottom() + 0.5 && l.bar_x[1] <= full.right() + 0.5, "{tag}: barra dentro");
                // Álbum só com altura de sobra.
                assert_eq!(l.album, album && h >= 170.0, "{tag}");
            }
        }
    }

    #[test]
    fn v181_time_label() {
        assert_eq!(time_label(Duration::from_secs(62), Duration::from_secs(225)), "1:02 / 3:45");
        assert_eq!(time_label(Duration::from_secs(5), Duration::ZERO), "0:05");
        assert_eq!(time_label(Duration::from_secs(300), Duration::from_secs(225)), "3:45 / 3:45", "nunca passa da duração");
    }
}
