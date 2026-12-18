//! Resultados de busca: chips de filtro, card "Melhor resultado" e lista
//! virtualizada com paginação infinita.

use eframe::egui::{self, pos2, vec2, CursorIcon, Rect, Sense, Ui};

use super::{load_more_sentinel, Ctx};
use crate::models::{Chip, ItemKind, SearchResults};
use crate::ui::actions::Action;
use crate::ui::widgets::{self, text_line, thumb, ROW_H};
use crate::ui::theme;

/// Ordem e nomes dos filtros como no site; params vêm da própria resposta.
const FILTERS: &[&str] = &["Músicas", "Vídeos", "Álbuns", "Artistas", "Playlists da comunidade", "Perfis"];

fn filter_chips(server: &[Chip], selected: Option<&str>) -> Vec<Chip> {
    let mut out = vec![Chip { label: "Todos".into(), params: None, selected: selected.is_none() }];
    for name in FILTERS {
        if let Some(c) = server.iter().find(|c| c.label == *name) {
            out.push(Chip { selected: c.selected || (selected.is_some() && c.params.as_deref() == selected), ..c.clone() });
        }
    }
    // Filtros extras que o servidor oferece (Episódios, Podcasts...).
    out.extend(server.iter().filter(|c| !FILTERS.contains(&c.label.as_str())).cloned());
    out
}

pub fn show(
    ui: &mut Ui,
    query: &str,
    params: Option<&str>,
    res: &SearchResults,
    // Carregando mais, e por que a última tentativa falhou.
    (loading_more, more_error): (bool, Option<&str>),
    cx: &mut Ctx,
    out: &mut Vec<Action>,
) {
    let chips = filter_chips(&res.chips, params);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(10.0, 10.0);
        for chip in &chips {
            let sel = chip.selected;
            let (fill, color) = if sel { (theme::text(), theme::on_light()) } else { (theme::surface(), theme::text()) };
            let btn = egui::Button::new(egui::RichText::new(&chip.label).color(color).size(14.0))
                .fill(fill)
                .corner_radius(8)
                .min_size(vec2(0.0, 32.0));
            if ui.add(btn).on_hover_cursor(CursorIcon::PointingHand).clicked() && !sel {
                out.push(Action::SearchChip(chip.params.clone()));
            }
        }
    });
    ui.add_space(20.0);

    if let Some(top) = &res.top {
        ui.label(egui::RichText::new("Melhor resultado").font(theme::font_bold(22.0)));
        ui.add_space(10.0);
        top_card(ui, top, cx, out);
        ui.add_space(28.0);
    }
    if res.items.is_empty() && res.top.is_none() {
        widgets::empty_state(
            ui,
            "🔍",
            &format!("Nenhum resultado para \"{query}\""),
            "Confira a ortografia ou tente outras palavras (artista, música, álbum).",
            None,
            out,
        );
        return;
    }
    if !res.items.is_empty() {
        // O chip selecionado volta do servidor sem params (os de "desmarcar"), então o rótulo decide.
        let title = chips.iter().find(|c| c.selected && c.label != "Todos").map_or("Resultados", |c| c.label.as_str());
        ui.label(egui::RichText::new(title).font(theme::font_bold(22.0)));
        ui.add_space(8.0);
        let width = ui.available_width();
        let items = &res.items;
        let shown = widgets::virtual_rows(ui, items.len(), ROW_H, |ui, i, rect| {
            ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
                let rows = super::super::likes::RowLikes::new(cx.likes, cx.logged_in);
                widgets::list_row(ui, &items[i], cx.thumbs, cx.playing, width, rows, out);
            });
        });
        widgets::prefetch_rows(ui, cx.thumbs, shown, items.len(), 48.0, |i| items[i].thumbnail.as_deref());
    }
    load_more_sentinel(ui, res.continuation.is_some(), loading_more, more_error, out);
}

fn top_card(ui: &mut Ui, top: &crate::models::TopResult, cx: &mut Ctx, out: &mut Vec<Action>) {
    let width = ui.available_width();
    // Nunca mais largo que a coluna (900×560 com o painel aberto deixa ~250 px).
    let card_w = (width * 0.45).clamp(320.0, 520.0).min(width);
    let h = 200.0;
    let (rect, resp) = ui.allocate_exact_size(vec2(card_w, h), Sense::click());
    ui.painter().rect_filled(rect, 10, if resp.hovered() { theme::hover() } else { theme::surface() });
    let item = &top.item;
    let round = item.kind == ItemKind::Artist;
    let img = Rect::from_min_size(rect.min + vec2(20.0, 20.0), vec2(96.0, 96.0));
    thumb(ui, cx.thumbs, item.thumbnail.as_deref(), img, if round { 48 } else { 6 });
    let x = img.right() + 20.0;
    text_line(ui, pos2(x, img.top() + 18.0), &item.title, theme::font_bold(26.0), theme::text(), rect.right() - x - 16.0);
    text_line(ui, pos2(x, img.top() + 56.0), &item.subtitle, theme::font(14.0), theme::text_dim(), rect.right() - x - 16.0);
    let btn_rect = Rect::from_min_size(pos2(rect.left() + 20.0, rect.bottom() - 56.0), vec2(card_w - 40.0, 40.0));
    let mut clicked_button = false;
    ui.scope_builder(egui::UiBuilder::new().max_rect(btn_rect), |ui| {
        ui.horizontal(|ui| {
            if item.is_playable() && widgets::pill(ui, "▶  Reproduzir", true).clicked() {
                clicked_button = true;
                out.push(Action::PlayItem(Box::new(item.clone())));
            }
            if item.browse.is_some() && widgets::pill(ui, "Abrir", false).clicked() {
                clicked_button = true;
                out.push(Action::Open(Box::new(item.clone())));
            }
        });
    });
    if resp.on_hover_cursor(CursorIcon::PointingHand).clicked() && !clicked_button {
        out.push(widgets::item_action(item));
    }

    // Itens relacionados ao lado do card (como no site).
    if !top.extra.is_empty() && width - card_w > 300.0 {
        let list = Rect::from_min_max(pos2(rect.right() + 24.0, rect.top()), pos2(rect.left() + width, rect.bottom()));
        ui.scope_builder(egui::UiBuilder::new().max_rect(list), |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for it in top.extra.iter().take(3) {
                let rows = super::super::likes::RowLikes::new(cx.likes, cx.logged_in);
                widgets::list_row(ui, it, cx.thumbs, cx.playing, list.width(), rows, out);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn todos_first_then_site_order() {
        let server = vec![
            Chip { label: "Artistas".into(), params: Some("a".into()), selected: false },
            Chip { label: "Músicas".into(), params: Some("m".into()), selected: false },
            Chip { label: "Podcasts".into(), params: Some("p".into()), selected: false },
        ];
        let chips = filter_chips(&server, None);
        let labels: Vec<_> = chips.iter().map(|c| c.label.as_str()).collect();
        assert_eq!(labels, ["Todos", "Músicas", "Artistas", "Podcasts"]);
        assert!(chips[0].selected);
        let chips = filter_chips(&server, Some("m"));
        assert!(!chips[0].selected && chips[1].selected);
    }
}
