//! Barra lateral recolhível: navegação principal + playlists da conta.

use eframe::egui::{self, pos2, vec2, Align2, CursorIcon, Rect, Sense, Ui};

use super::actions::Action;
use super::router::Route;
use super::song_request::{self, Summary};
use super::theme;
use super::widgets::text_line;
use crate::models::{BrowseTarget, LibraryTab};

pub const WIDTH_OPEN: f32 = 240.0;
pub const WIDTH_COLLAPSED: f32 = 76.0;
/// Separador + "Sair da conta".
const FOOTER_H: f32 = 52.0;

const ENTRIES: [(&str, &str); 4] =
    [("🏠", "Início"), ("🌐", "Explorar"), ("📚", "Biblioteca"), ("🎤", song_request::TITLE)];

/// `playlists`: (id, título) da biblioteca do usuário; `nb` = estado do Song
/// Request (ponto verde/cinza e contador de pedidos no item dele).
pub fn show(
    ui: &mut Ui,
    open: bool,
    logged_in: bool,
    current: Option<usize>,
    playlists: &[(String, String)],
    nb: &Summary,
    out: &mut Vec<Action>,
) {
    ui.add_space(10.0);
    for (i, (icon, label)) in ENTRIES.iter().enumerate() {
        let status = (i == 3).then_some(nb);
        if nav_item(ui, icon, label, open, current == Some(i), status).clicked() {
            out.push(Action::Navigate(match i {
                0 => Route::Home,
                1 => Route::Explore,
                2 => Route::Library(LibraryTab::Playlists),
                _ => Route::SongRequest,
            }));
        }
    }
    if !open {
        return;
    }
    ui.add_space(10.0);
    ui.separator();
    ui.add_space(10.0);
    if !logged_in {
        ui.label(egui::RichText::new("Entre para ver suas playlists, curtidas e recomendações.").color(theme::text_dim()));
        ui.add_space(6.0);
        let btn = egui::Button::new(egui::RichText::new("Fazer login").color(theme::on_light())).fill(theme::text()).corner_radius(18);
        if ui.add_sized([WIDTH_OPEN - 32.0, 34.0], btn).clicked() {
            out.push(Action::OpenLogin);
        }
        return;
    }
    let btn = egui::Button::new("➕  Nova playlist").corner_radius(18);
    if ui.add_sized([WIDTH_OPEN - 32.0, 36.0], btn).clicked() {
        out.push(Action::OpenCreatePlaylist { video_ids: Vec::new() });
    }
    ui.add_space(8.0);
    // v2.1.3: o rodapé tem lugar próprio (separador + botão) e a lista termina acima dele. Os
    // espaços entre os itens não entravam na conta: a última playlist passava por trás do botão.
    let list = Rect::from_min_max(ui.cursor().min, pos2(ui.max_rect().right(), ui.max_rect().bottom() - FOOTER_H));
    ui.scope_builder(egui::UiBuilder::new().max_rect(list), |ui| {
        ui.set_clip_rect(list.intersect(ui.clip_rect()));
        // Só o esmaecimento daqui: o do egui pinta a cor da página, não a da barra.
        ui.spacing_mut().scroll.fade.strength = 0.0;
        let shown = egui::ScrollArea::vertical().id_salt("side-playlists").auto_shrink([false, false]).show_rows(ui, 36.0, playlists.len(), |ui, range| {
            for (id, title) in &playlists[range] {
                let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 36.0), Sense::click());
                resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, title));
                if resp.hovered() {
                    ui.painter().rect_filled(rect, 6, theme::nav_hover());
                }
                text_line(ui, pos2(rect.left() + 12.0, rect.center().y - 9.0), title, theme::font(14.0), theme::text(), rect.width() - 20.0);
                if resp.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                    out.push(Action::Navigate(Route::Browse(BrowseTarget::new(format!("VL{id}")))));
                }
            }
        });
        if shown.content_size.y - shown.inner_rect.height() - shown.state.clamped_offset().y > 2.0 {
            // Há mais abaixo: a última some aos poucos, em vez de ser cortada no separador.
            super::widgets::fade_bottom(ui, list, 40.0, theme::sidebar());
        }
    });
    let foot = Rect::from_min_max(pos2(list.left(), list.bottom()), pos2(list.right(), list.bottom() + FOOTER_H));
    ui.painter().hline(foot.x_range(), foot.top() + 0.5, egui::Stroke::new(1.0_f32, theme::separator()));
    let exit = egui::Button::new("Sair da conta").corner_radius(16);
    if ui.put(Rect::from_center_size(foot.center(), vec2(WIDTH_OPEN - 32.0, 32.0)), exit).clicked() {
        out.push(Action::Logout);
    }
}

/// Rótulo acessível do item do Song Request: estado e pedidos aguardando.
pub fn song_request_label(nb: &Summary) -> String {
    match (nb.active, nb.waiting) {
        (false, _) => format!("{}: inativo", song_request::TITLE),
        (true, 0) => format!("{}: ativo", song_request::TITLE),
        (true, 1) => format!("{}: ativo, 1 pedido", song_request::TITLE),
        (true, n) => format!("{}: ativo, {n} pedidos", song_request::TITLE),
    }
}

/// Contador do item (até "99+").
fn badge_text(n: usize) -> String {
    if n > 99 {
        "99+".into()
    } else {
        n.to_string()
    }
}

fn nav_item(ui: &mut Ui, icon: &str, label: &str, open: bool, selected: bool, nb: Option<&Summary>) -> egui::Response {
    let w = ui.available_width();
    let h = if open { 46.0 } else { 70.0 };
    let (rect, resp) = ui.allocate_exact_size(vec2(w, h), Sense::click());
    // egui 0.37: sem `WidgetInfo` o item nem entra na árvore de acessibilidade.
    let name = nb.map_or_else(|| label.to_owned(), song_request_label);
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, selected, &name));
    let p = ui.painter();
    if selected || resp.hovered() {
        p.rect_filled(rect.shrink2(vec2(2.0, 2.0)), 8, if selected { theme::nav_selected() } else { theme::nav_hover() });
    }
    let icon_c = if open { pos2(rect.left() + 28.0, rect.center().y) } else { rect.center() - vec2(0.0, 10.0) };
    // v1.8.1: a tela ativa também se distingue sem depender da cor do fundo
    // (WCAG 1.4.1): rótulo em negrito.
    let font = |size: f32| if selected { theme::font_bold(size) } else { theme::font(size) };
    if open {
        p.text(icon_c, Align2::CENTER_CENTER, icon, theme::font(20.0), theme::text());
        p.text(pos2(rect.left() + 58.0, rect.center().y), Align2::LEFT_CENTER, label, font(15.0), theme::text());
    } else {
        let short = if nb.is_some() { song_request::TITLE_SHORT } else { label };
        p.text(icon_c, Align2::CENTER_CENTER, icon, theme::font(22.0), theme::text());
        p.text(rect.center() + vec2(0.0, 16.0), Align2::CENTER_CENTER, short, font(12.0), theme::text());
    }
    if resp.has_focus() {
        p.rect_stroke(rect.shrink2(vec2(2.0, 2.0)), 8, egui::Stroke::new(2.0_f32, theme::text()), egui::StrokeKind::Inside);
    }
    if let Some(nb) = nb {
        // Ponto de estado (verde = Song Request ativo) junto do ícone; contador à direita
        // (aberta) ou no canto do ícone (recolhida).
        let dot = icon_c + vec2(11.0, 9.0);
        p.circle_filled(dot, 5.0, theme::sidebar());
        p.circle_filled(dot, 3.5, if nb.active { theme::offline() } else { theme::disabled() });
        if nb.waiting > 0 {
            let text = badge_text(nb.waiting);
            let galley = p.layout_no_wrap(text, theme::font_bold(12.0), theme::on_accent());
            let bw = (galley.size().x + 10.0).max(20.0);
            let center = if open { pos2(rect.right() - 12.0 - bw / 2.0, rect.center().y) } else { icon_c + vec2(14.0, -10.0) };
            let r = Rect::from_center_size(center, vec2(bw, 18.0));
            p.rect_filled(r, 9, theme::accent_fill());
            p.galley(r.center() - galley.size() / 2.0, galley, theme::on_accent());
        }
    }
    resp.on_hover_cursor(CursorIcon::PointingHand)
}
