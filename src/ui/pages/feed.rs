//! Feeds: Início (com chips de humor), Explorar, paradas, gêneros, categorias,
//! "ver tudo" e qualquer outra página de seções.

use eframe::egui::{self, Ui};

use super::{load_more_sentinel, Ctx};
use crate::models::Page;
use crate::ui::actions::Action;
use crate::ui::router::{PageState, Route};
use crate::ui::{theme, widgets};

pub fn show(ui: &mut Ui, st: &PageState, p: &Page, cx: &mut Ctx, out: &mut Vec<Action>) {
    if st.route != Route::Home {
        let title = match &st.route {
            Route::Explore => Some("Explorar"),
            _ => p.title.as_deref(),
        };
        if let Some(t) = title {
            ui.label(egui::RichText::new(t).font(theme::font_bold(34.0)));
            ui.add_space(16.0);
        }
    }
    if !p.chips.is_empty() {
        if let Some(sel) = widgets::chips_row(ui, &p.chips, st.home_params.as_deref()) {
            out.push(Action::HomeChip(sel));
        }
        ui.add_space(20.0);
    }
    if st.loading {
        // Troca de chip: mantém os chips e mostra o carregamento no lugar do feed.
        widgets::spinner_centered(ui, 60.0);
        return;
    }
    if p.sections.is_empty() && p.continuation.is_none() {
        widgets::empty_state(ui, "📻", "Nada por aqui ainda", "Tente outra categoria ou volte mais tarde.", Some((widgets::RETRY, Action::Retry)), out);
    }
    let rows = cx.rows();
    widgets::sections(ui, st.id, &p.sections, cx.thumbs, cx.playing, rows, out);
    load_more_sentinel(ui, p.continuation.is_some(), st.loading_more, st.more_error.as_deref(), out);
}
