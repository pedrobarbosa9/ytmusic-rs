//! Barra lateral recolhível: navegação principal + playlists da conta.

use eframe::egui::{self, pos2, vec2, Align2, CursorIcon, Sense, Ui};

use super::actions::Action;
use super::router::Route;
use super::theme;
use super::widgets::text_line;
use crate::models::{BrowseTarget, LibraryTab};

pub const WIDTH_OPEN: f32 = 240.0;
pub const WIDTH_COLLAPSED: f32 = 76.0;

const ENTRIES: [(&str, &str); 3] = [("🏠", "Início"), ("🌐", "Explorar"), ("📚", "Biblioteca")];

/// `playlists`: (id, título) da biblioteca do usuário.
pub fn show(
    ui: &mut Ui,
    open: bool,
    logged_in: bool,
    current: Option<usize>,
    playlists: &[(String, String)],
    out: &mut Vec<Action>,
) {
    ui.add_space(10.0);
    for (i, (icon, label)) in ENTRIES.iter().enumerate() {
        if nav_item(ui, icon, label, open, current == Some(i)).clicked() {
            out.push(Action::Navigate(match i {
                0 => Route::Home,
                1 => Route::Explore,
                _ => Route::Library(LibraryTab::Playlists),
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
    let footer_h = 44.0;
    let list_h = (ui.available_height() - footer_h).max(60.0);
    egui::ScrollArea::vertical().id_salt("side-playlists").max_height(list_h).auto_shrink([false, true]).show_rows(
        ui,
        36.0,
        playlists.len(),
        |ui, range| {
            for (id, title) in &playlists[range] {
                let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 36.0), Sense::click());
                if resp.hovered() {
                    ui.painter().rect_filled(rect, 6, theme::nav_hover());
                }
                text_line(ui, pos2(rect.left() + 12.0, rect.center().y - 9.0), title, theme::font(14.0), theme::text(), rect.width() - 20.0);
                if resp.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                    out.push(Action::Navigate(Route::Browse(BrowseTarget::new(format!("VL{id}")))));
                }
            }
        },
    );
    ui.add_space(6.0);
    if ui.add_sized([WIDTH_OPEN - 32.0, 32.0], egui::Button::new("Sair da conta").corner_radius(16)).clicked() {
        out.push(Action::Logout);
    }
}

fn nav_item(ui: &mut Ui, icon: &str, label: &str, open: bool, selected: bool) -> egui::Response {
    let w = ui.available_width();
    let h = if open { 46.0 } else { 70.0 };
    let (rect, resp) = ui.allocate_exact_size(vec2(w, h), Sense::click());
    let p = ui.painter();
    if selected || resp.hovered() {
        p.rect_filled(rect.shrink2(vec2(2.0, 2.0)), 8, if selected { theme::nav_selected() } else { theme::nav_hover() });
    }
    if open {
        p.text(pos2(rect.left() + 18.0, rect.center().y), Align2::LEFT_CENTER, icon, theme::font(20.0), theme::text());
        p.text(pos2(rect.left() + 58.0, rect.center().y), Align2::LEFT_CENTER, label, theme::font(15.0), theme::text());
    } else {
        p.text(rect.center() - vec2(0.0, 10.0), Align2::CENTER_CENTER, icon, theme::font(22.0), theme::text());
        p.text(rect.center() + vec2(0.0, 16.0), Align2::CENTER_CENTER, label, theme::font(10.5), theme::text());
    }
    resp.on_hover_cursor(CursorIcon::PointingHand)
}
