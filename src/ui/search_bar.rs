//! Barra de busca com autocomplete em tempo real (debounce de 250 ms),
//! histórico local e sugestões ricas, como no site.

use std::time::{Duration, Instant};

use eframe::egui::{self, pos2, vec2, Align2, CursorIcon, Key, Rect, Sense, Ui};

use super::theme;
use super::thumbs::ThumbCache;
use super::widgets::{text_line, thumb};
use crate::models::{ItemKind, MediaItem, Suggestions};
use crate::util::validate::{parse_music_link, MusicLink};

pub const DEBOUNCE: Duration = Duration::from_millis(250);

pub enum SearchEvent {
    Submit(String),
    FetchSuggestions(String),
    /// Texto mudou: o app atualiza `history` com os itens do SQLite.
    HistoryPrefix(String),
    OpenItem(Box<MediaItem>),
    RemoveHistory(String),
    /// v1.5: link do YouTube Music/youtu.be colado (ou confirmado com Enter):
    /// abre/toca direto, sem buscar.
    Link(MusicLink),
}

#[derive(Default)]
pub struct SearchBar {
    pub text: String,
    pub history: Vec<String>,
    pub suggestions: Suggestions,
    /// Texto para o qual `suggestions` foi calculado.
    pub suggestions_for: String,
    open: bool,
    last_edit: Option<Instant>,
    requested_for: String,
    selected: Option<usize>,
    popup_rect: Option<Rect>,
    focus_request: bool,
}

enum Row<'a> {
    History(&'a str),
    Query(&'a str),
    Item(&'a MediaItem),
}

impl SearchBar {
    pub fn focus(&mut self) {
        self.focus_request = true;
    }

    pub fn close(&mut self) {
        self.open = false;
        self.selected = None;
    }

    fn rows(&self) -> Vec<Row<'_>> {
        let mut rows: Vec<Row> = self.history.iter().take(5).map(|h| Row::History(h)).collect();
        let fresh = self.suggestions_for.trim() == self.text.trim();
        if fresh && !self.text.trim().is_empty() {
            rows.extend(
                self.suggestions.queries.iter().filter(|q| !self.history.contains(q)).take(7).map(|q| Row::Query(q)),
            );
            rows.extend(self.suggestions.items.iter().take(4).map(Row::Item));
        }
        rows
    }

    pub fn show(&mut self, ui: &mut Ui, width: f32, thumbs: &mut ThumbCache) -> Vec<SearchEvent> {
        let mut events = Vec::new();
        let edit = egui::TextEdit::singleline(&mut self.text)
            .hint_text("🔍  Pesquisar músicas, álbuns, artistas, podcasts")
            .desired_width(width)
            .margin(egui::Margin::symmetric(14, 9))
            .char_limit(200);
        // v1.7.1: `name_inputs` pula campo com `hint_text` (o egui trata o placeholder
        // como nome): o leitor de tela anunciava só "🔍  Pesquisar músicas…" ou nada.
        let resp = ui.add(edit).accessible_name("Pesquisar");
        if std::mem::take(&mut self.focus_request) {
            resp.request_focus();
        }
        if resp.gained_focus() {
            self.open = true;
            events.push(SearchEvent::HistoryPrefix(self.text.clone()));
        }
        if resp.changed() {
            self.open = true;
            self.selected = None;
            self.last_edit = Some(Instant::now());
            events.push(SearchEvent::HistoryPrefix(self.text.clone()));
            // Colou um link válido: abre na hora (sem sugestões nem histórico).
            let pasted = ui.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Paste(_))));
            if let Some(link) = parse_music_link(&self.text).filter(|_| pasted) {
                self.last_edit = None;
                self.close();
                events.push(SearchEvent::Link(link));
            }
        }

        // Debounce: só consulta o servidor 250 ms após a última tecla.
        if let Some(t) = self.last_edit {
            let elapsed = t.elapsed();
            if elapsed >= DEBOUNCE {
                self.last_edit = None;
                let q = self.text.trim().to_owned();
                if !q.is_empty() && q != self.requested_for && parse_music_link(&q).is_none() {
                    self.requested_for = q.clone();
                    events.push(SearchEvent::FetchSuggestions(q));
                }
            } else {
                ui.ctx().request_repaint_after(DEBOUNCE - elapsed);
            }
        }

        let rows_len = self.rows().len();
        if resp.has_focus() {
            let (down, up, esc) = ui.input(|i| (i.key_pressed(Key::ArrowDown), i.key_pressed(Key::ArrowUp), i.key_pressed(Key::Escape)));
            if down && rows_len > 0 {
                self.selected = Some(self.selected.map_or(0, |s| (s + 1).min(rows_len - 1)));
            }
            if up {
                self.selected = self.selected.and_then(|s| s.checked_sub(1));
            }
            if esc {
                self.close();
            }
        }
        if resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
            let chosen = self.selected.and_then(|s| match self.rows().get(s) {
                Some(Row::History(q) | Row::Query(q)) => Some(SearchEvent::Submit((*q).to_owned())),
                Some(Row::Item(it)) => Some(SearchEvent::OpenItem(Box::new((*it).clone()))),
                None => None,
            });
            match chosen {
                Some(SearchEvent::Submit(q)) => {
                    self.text = q.clone();
                    events.push(SearchEvent::Submit(q));
                }
                Some(e) => events.push(e),
                None if !self.text.trim().is_empty() => events.push(SearchEvent::Submit(self.text.trim().to_owned())),
                None => {}
            }
            self.close();
        }

        // Fecha ao clicar fora do campo e do popup.
        let pressed_outside = ui.input(|i| i.pointer.any_pressed())
            && ui.input(|i| i.pointer.interact_pos()).is_some_and(|p| {
                !resp.rect.contains(p) && !self.popup_rect.is_some_and(|r| r.contains(p))
            });
        if pressed_outside {
            self.close();
        }

        if self.open && rows_len > 0 {
            self.popup(ui, resp.rect, thumbs, &mut events);
        } else {
            self.popup_rect = None;
        }
        events
    }

    fn popup(&mut self, ui: &mut Ui, anchor: Rect, thumbs: &mut ThumbCache, events: &mut Vec<SearchEvent>) {
        let mut close = false;
        let mut submit_text = None;
        let selected = self.selected;
        let rows = self.rows();
        let area = egui::Area::new(egui::Id::unique("search-suggestions"))
            .order(egui::Order::Foreground)
            .fixed_pos(anchor.left_bottom() + vec2(0.0, 4.0))
            .show(ui.ctx(), |ui| {
                egui::Frame::new()
                    .fill(theme::popup())
                    .corner_radius(8)
                    .inner_margin(egui::Margin::symmetric(0, 6))
                    .show(ui, |ui| {
                        ui.set_width(anchor.width());
                        ui.spacing_mut().item_spacing.y = 0.0;
                        for (i, row) in rows.iter().enumerate() {
                            let h = if matches!(row, Row::Item(_)) { 56.0 } else { 40.0 };
                            let (rect, resp) = ui.allocate_exact_size(vec2(anchor.width(), h), Sense::click());
                            if resp.hovered() || selected == Some(i) {
                                ui.painter().rect_filled(rect, 0, theme::menu_hover());
                            }
                            let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
                            match row {
                                Row::History(q) | Row::Query(q) => {
                                    let icon = if matches!(row, Row::History(_)) { "🕘" } else { "🔍" };
                                    ui.painter().text(pos2(rect.left() + 20.0, rect.center().y), Align2::CENTER_CENTER, icon, theme::font(15.0), theme::text_dim());
                                    text_line(ui, pos2(rect.left() + 44.0, rect.center().y - 9.0), q, theme::font(15.0), theme::text(), rect.width() - 90.0);
                                    if let Row::History(q) = row {
                                        let x = Rect::from_center_size(pos2(rect.right() - 22.0, rect.center().y), vec2(28.0, 28.0));
                                        let xr = ui.interact(x, ui.scope_id().with(("rm-hist", i)), Sense::click());
                                        ui.painter().text(x.center(), Align2::CENTER_CENTER, "✖", theme::font(12.0), if xr.hovered() { theme::text() } else { theme::text_dim() });
                                        if xr.clicked() {
                                            events.push(SearchEvent::RemoveHistory((*q).to_owned()));
                                            continue;
                                        }
                                    }
                                    if resp.clicked() {
                                        submit_text = Some((*q).to_owned());
                                    }
                                }
                                Row::Item(it) => {
                                    let img = Rect::from_min_size(rect.min + vec2(12.0, 8.0), vec2(40.0, 40.0));
                                    thumb(ui, thumbs, it.thumbnail.as_deref(), img, if it.kind == ItemKind::Artist { 20 } else { 3 });
                                    let x = img.right() + 12.0;
                                    text_line(ui, pos2(x, rect.top() + 9.0), &it.title, theme::font_bold(14.5), theme::text(), rect.right() - x - 12.0);
                                    text_line(ui, pos2(x, rect.top() + 29.0), &it.subtitle, theme::font(12.5), theme::text_dim(), rect.right() - x - 12.0);
                                    if resp.clicked() {
                                        events.push(SearchEvent::OpenItem(Box::new((*it).clone())));
                                        close = true;
                                    }
                                }
                            }
                        }
                    });
            });
        self.popup_rect = Some(area.response.rect);
        if let Some(q) = submit_text {
            self.text = q.clone();
            events.push(SearchEvent::Submit(q));
            close = true;
        }
        if close {
            self.close();
        }
    }
}
