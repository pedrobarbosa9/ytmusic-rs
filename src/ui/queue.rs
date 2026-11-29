//! Aba "A seguir": capa da faixa atual, chips de refinamento do `next` e fila
//! virtualizada com arrastar para reordenar, remover e menu de contexto.

use eframe::egui::{self, pos2, vec2, CursorIcon, Rect, Sense, Ui};

use super::actions::Action;
use super::theme;
use super::thumbs::ThumbCache;
use super::widgets::{song_menu_items, text_line, thumb, RowExtra};
use crate::audio::controller::PlayerView;
use crate::models::fmt_duration;

const ROW_H: f32 = 56.0;
/// Título + artista + espaços abaixo da capa.
const HEADER_TEXT_H: f32 = 62.0;

/// Estado de arraste da fila (vive no painel entre frames).
#[derive(Default)]
pub struct QueueUi {
    pub dragging: Option<usize>,
    drop_at: Option<usize>,
}

pub fn show(ui: &mut Ui, view: &PlayerView, st: &mut QueueUi, thumbs: &mut ThumbCache, out: &mut Vec<Action>) {
    let q = &view.queue;
    if let Some(cur) = view.current() {
        // Única imagem carregada em alta resolução: a da faixa atual. A capa
        // encolhe com a altura da janela para sempre sobrar espaço para ~4
        // linhas da fila (em 720p/560 px a capa de 260 px escondia a lista).
        let reserve = HEADER_TEXT_H + if view.chips.is_empty() { 0.0 } else { 46.0 } + 4.0 * ROW_H;
        let side = ui.available_width().min(260.0).min(ui.available_height() - reserve);
        if side >= 96.0 {
            let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), side), Sense::hover());
            let img = Rect::from_center_size(rect.center(), vec2(side, side));
            thumb(ui, thumbs, cur.thumbnail.as_deref(), img, 8);
            ui.add_space(8.0);
        }
        // Uma linha cada (reticências): título longo não empurra a fila para baixo.
        ui.add(egui::Label::new(egui::RichText::new(&cur.title).font(theme::font_bold(18.0))).truncate());
        let sub = if view.local { format!("{}  •  ⬇ offline", cur.artist) } else { cur.artist.clone() };
        ui.add(egui::Label::new(egui::RichText::new(sub).color(theme::TEXT_DIM)).truncate());
        ui.add_space(10.0);
    }

    if !view.chips.is_empty() {
        chips(ui, view, out);
        ui.add_space(8.0);
    }
    if q.is_empty() {
        ui.label(egui::RichText::new(if view.loading { "Carregando fila…" } else { "A fila está vazia" }).color(theme::TEXT_DIM));
        return;
    }

    let (pointer, released) = ui.input(|i| (i.pointer.latest_pos(), i.pointer.primary_released()));
    st.drop_at = None;
    egui::ScrollArea::vertical().id_salt("queue").auto_shrink([false, false]).show_rows(ui, ROW_H, q.len(), |ui, range| {
        for i in range {
            let t = &q.items[i];
            let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_H), Sense::click_and_drag());
            let current = q.index == Some(i);
            if resp.drag_started() {
                st.dragging = Some(i);
            }
            if current {
                ui.painter().rect_filled(rect, 4, theme::ROW_ACTIVE);
            } else if resp.hovered() || st.dragging == Some(i) {
                ui.painter().rect_filled(rect, 4, theme::ROW_HOVER);
            }
            if let (Some(from), Some(p)) = (st.dragging, pointer) {
                if rect.contains(p) && from != i {
                    // Linha de inserção acima/abaixo, como no site.
                    let below = p.y > rect.center().y;
                    let y = if below { rect.bottom() } else { rect.top() };
                    ui.painter().hline(rect.x_range(), y, egui::Stroke::new(2.0_f32, theme::ACCENT));
                    let to = if below { i + usize::from(from > i) } else { i - usize::from(from < i) };
                    st.drop_at = Some(to.min(q.len() - 1));
                }
            }
            let img = Rect::from_min_size(rect.min + vec2(6.0, 8.0), vec2(40.0, 40.0));
            thumb(ui, thumbs, t.thumbnail.as_deref(), img, 3);
            let x = img.right() + 10.0;
            let dur = t.duration.map(fmt_duration).unwrap_or_default();
            let w = rect.right() - x - 52.0;
            let color = if current { theme::ACCENT } else { theme::TEXT };
            text_line(ui, pos2(x, rect.top() + 10.0), &t.title, theme::font_bold(14.0), color, w);
            let sub = if t.is_video { format!("▶ {}", t.artist) } else { t.artist.clone() };
            text_line(ui, pos2(x, rect.top() + 30.0), &sub, theme::font(12.0), theme::TEXT_DIM, w);
            ui.painter().text(
                pos2(rect.right() - 8.0, rect.center().y),
                egui::Align2::RIGHT_CENTER,
                dur,
                theme::font(12.0),
                theme::TEXT_DIM,
            );
            let resp = resp.on_hover_cursor(if st.dragging.is_some() { CursorIcon::Grabbing } else { CursorIcon::PointingHand });
            resp.context_menu(|ui| {
                song_menu_items(ui, t, RowExtra::None, out);
                if !current {
                    ui.separator();
                    if ui.button("✖  Remover da fila").clicked() {
                        out.push(Action::QueueRemove(i));
                        ui.close_menu();
                    }
                }
            });
            if resp.clicked() && !current {
                out.push(Action::PlayIndex(i));
            }
        }
    });
    if released {
        if let (Some(from), Some(to)) = (st.dragging.take(), st.drop_at.take()) {
            if from != to {
                out.push(Action::QueueMove { from, to });
            }
        }
        st.dragging = None;
    }
    if view.loading_more {
        ui.add(egui::Spinner::new().size(18.0).color(theme::TEXT_DIM));
    }
}

fn chips(ui: &mut Ui, view: &PlayerView, out: &mut Vec<Action>) {
    egui::ScrollArea::horizontal().id_salt("queue-chips").auto_shrink([false, true]).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            for (i, c) in view.chips.iter().enumerate() {
                let (fill, color) = if c.selected { (theme::TEXT, theme::ON_LIGHT) } else { (theme::SURFACE, theme::TEXT) };
                let btn = egui::Button::new(egui::RichText::new(&c.label).color(color).font(theme::font(13.0)))
                    .fill(fill)
                    .corner_radius(8)
                    .min_size(vec2(0.0, 30.0));
                let resp = ui.add_enabled(!view.loading_more || c.selected, btn).on_hover_cursor(CursorIcon::PointingHand);
                if resp.clicked() && !c.selected {
                    out.push(Action::QueueChip(i));
                }
            }
        });
    });
}
