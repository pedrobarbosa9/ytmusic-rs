//! Aba "A seguir": capa da faixa atual, chips de refinamento do `next` e fila
//! virtualizada com arrastar para reordenar, remover e menu de contexto.

use eframe::egui::{self, pos2, vec2, CursorIcon, Rect, Sense, Ui};

use super::actions::Action;
use super::dialogs::{pool_count_label, POOL_TOGGLE};
use super::theme;
use super::thumbs::ThumbCache;
use super::widgets::{song_menu_items, text_line, thumb, RowExtra};
use crate::audio::controller::PlayerView;
use crate::models::{fmt_duration, RequestSource, Track};
use crate::nightbot::NbStatus;

const ROW_H: f32 = 56.0;
/// Título + artista + espaços abaixo da capa.
const HEADER_TEXT_H: f32 = 62.0;

/// Estado de arraste da fila (vive no painel entre frames).
#[derive(Default)]
pub struct QueueUi {
    pub dragging: Option<usize>,
    drop_at: Option<usize>,
    /// Tecla G: rola até a faixa atual no próximo frame.
    pub scroll_to_current: bool,
    /// Espelho de `Settings::autoplay` (o app atualiza a cada frame).
    pub autoplay: bool,
}

pub const AUTOPLAY: &str = "Reprodução automática";

pub const SAVE_QUEUE: &str = "💾  Salvar fila como playlist";
pub const PROMOTE: &str = "⬆  Mover para o topo (Promover)";
pub const SKIP_UNPOOL: &str = "⏭  Pular e remover do pool";

pub const NIGHTBOT_MODE: &str = "Modo Nightbot";

/// "Pedido por @fulano • Artista" (ou só o artista).
pub fn subtitle(t: &Track) -> String {
    match t.request.as_ref().and_then(|r| r.label()) {
        Some(by) if t.artist.is_empty() => by,
        Some(by) => format!("{by}  •  {}", t.artist),
        None => t.artist.clone(),
    }
}

/// Cabeçalho do Nightbot: alterna o modo e mostra pedidos/erros.
fn nightbot_header(ui: &mut Ui, nb: &NbStatus, out: &mut Vec<Action>) {
    ui.horizontal(|ui| {
        let (fill, color) = if nb.mode { (theme::accent(), theme::on_accent()) } else { (theme::surface(), theme::text()) };
        let btn = egui::Button::new(egui::RichText::new(NIGHTBOT_MODE).color(color).font(theme::font(13.0)))
            .fill(fill)
            .corner_radius(8)
            .min_size(vec2(0.0, 30.0));
        let resp = ui.add(btn).on_hover_text(if nb.mode {
            "Ligado: pedidos do chat tocam antes da fila (clique para desligar)"
        } else {
            "Tocar os pedidos do chat (Nightbot Song Request) antes da fila"
        });
        resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, nb.mode, NIGHTBOT_MODE));
        if resp.on_hover_cursor(CursorIcon::PointingHand).clicked() {
            out.push(Action::NightbotMode(!nb.mode));
        }
        let (text, color) = match &nb.error {
            Some(e) => (e.clone(), theme::error()),
            None if !nb.mode => (String::new(), theme::text_dim()),
            None if nb.pending == 0 && nb.pool_active => ("Fila vazia: sorteando do pool".into(), theme::text_dim()),
            None if nb.pending == 0 && !nb.requests_enabled => ("Pedidos fechados no Nightbot".into(), theme::text_dim()),
            None if nb.pending == 0 => ("Aguardando pedidos".into(), theme::text_dim()),
            None if nb.pending == 1 => ("1 pedido".into(), theme::text_dim()),
            None => (format!("{} pedidos", nb.pending), theme::text_dim()),
        };
        if !text.is_empty() {
            ui.add(egui::Label::new(egui::RichText::new(text).font(theme::font(12.0)).color(color)).truncate());
        }
    });
    // Pool comunitário: interruptor à vista + contagem e "Gerenciar" discreto.
    ui.add_space(4.0);
    let mut on = nb.pool_on;
    let toggle = ui.checkbox(&mut on, egui::RichText::new(POOL_TOGGLE).font(theme::font(13.0)));
    if toggle.on_hover_text("Pedidos que tocaram até o fim voltam sorteados quando o chat não tem pedidos; pulados não entram").changed() {
        out.push(Action::NightbotPool(on));
    }
    ui.horizontal(|ui| {
        ui.add_space(ui.spacing().icon_width + ui.spacing().icon_spacing);
        ui.label(egui::RichText::new(pool_count_label(nb.pool)).font(theme::font(12.0)).color(theme::text_dim()));
        let manage = egui::Button::new(egui::RichText::new(POOL_MANAGE).font(theme::font(12.0)).color(theme::text_dim()).underline()).frame(false);
        if ui.add(manage).on_hover_cursor(CursorIcon::PointingHand).clicked() {
            out.push(Action::OpenNightbotPool);
        }
    });
    ui.add_space(8.0);
}

pub const POOL_MANAGE: &str = "Gerenciar";

pub fn show(ui: &mut Ui, view: &PlayerView, st: &mut QueueUi, thumbs: &mut ThumbCache, nb: Option<&NbStatus>, out: &mut Vec<Action>) {
    let q = &view.queue;
    if let Some(nb) = nb.filter(|n| n.user.is_some()) {
        nightbot_header(ui, nb, out);
    }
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
        let sub = if view.local { format!("{}  •  ⬇ offline", subtitle(cur)) } else { subtitle(cur) };
        ui.add(egui::Label::new(egui::RichText::new(sub).color(theme::text_dim())).truncate());
        ui.add_space(10.0);
    }

    if !view.chips.is_empty() {
        chips(ui, view, out);
        ui.add_space(8.0);
    }
    // Como no site: interruptor à vista no topo da fila.
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new(AUTOPLAY).font(theme::font(13.0)));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let mut on = st.autoplay;
            let r = super::widgets::toggle_switch(ui, &mut on, AUTOPLAY)
                .on_hover_text("Ligada: música avulsa vira rádio e o fim da fila continua com recomendações. Desligada: para no fim da fila.");
            if r.changed() {
                st.autoplay = on;
                out.push(Action::Autoplay(on));
            }
        });
    });
    ui.add_space(6.0);
    if q.is_empty() {
        ui.label(egui::RichText::new(if view.loading { "Carregando fila…" } else { "A fila está vazia" }).color(theme::text_dim()));
        return;
    }
    let save = egui::Button::new(egui::RichText::new(SAVE_QUEUE).font(theme::font(12.0)).color(theme::text_dim())).frame(false);
    if ui.add(save).on_hover_text("Cria uma playlist na sua conta com as músicas da fila (sem repetidas)").on_hover_cursor(CursorIcon::PointingHand).clicked() {
        out.push(Action::SaveQueueAsPlaylist);
    }
    ui.add_space(4.0);

    let (pointer, released) = ui.input(|i| (i.pointer.latest_pos(), i.pointer.primary_released()));
    st.drop_at = None;
    let mut area = egui::ScrollArea::vertical().id_salt("queue").auto_shrink([false, false]);
    if std::mem::take(&mut st.scroll_to_current) {
        if let Some(i) = q.index {
            area = area.vertical_scroll_offset((i as f32 * (ROW_H + ui.spacing().item_spacing.y) - 2.0 * ROW_H).max(0.0));
        }
    }
    area.show_rows(ui, ROW_H, q.len(), |ui, range| {
        for i in range {
            let t = &q.items[i];
            let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_H), Sense::click_and_drag());
            // egui 0.37: sem `WidgetInfo` a linha não entra na árvore de acessibilidade.
            resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("{} — {}", t.title, t.artist)));
            let current = q.index == Some(i);
            if resp.drag_started() {
                st.dragging = Some(i);
            }
            if current {
                ui.painter().rect_filled(rect, 4, theme::row_active());
            } else if resp.hovered() || st.dragging == Some(i) {
                ui.painter().rect_filled(rect, 4, theme::row_hover());
            }
            if let (Some(from), Some(p)) = (st.dragging, pointer) {
                if rect.contains(p) && from != i {
                    // Linha de inserção acima/abaixo, como no site.
                    let below = p.y > rect.center().y;
                    let y = if below { rect.bottom() } else { rect.top() };
                    ui.painter().hline(rect.x_range(), y, egui::Stroke::new(2.0_f32, theme::accent()));
                    let to = if below { i + usize::from(from > i) } else { i - usize::from(from < i) };
                    st.drop_at = Some(to.min(q.len() - 1));
                }
            }
            let img = Rect::from_min_size(rect.min + vec2(6.0, 8.0), vec2(40.0, 40.0));
            thumb(ui, thumbs, t.thumbnail.as_deref(), img, 3);
            let x = img.right() + 10.0;
            let dur = t.duration.map(fmt_duration).unwrap_or_default();
            let w = rect.right() - x - 52.0;
            let color = if current { theme::accent() } else { theme::text() };
            text_line(ui, pos2(x, rect.top() + 10.0), &t.title, theme::font_bold(14.0), color, w);
            let sub = if t.is_video && t.request.is_none() { format!("▶ {}", t.artist) } else { subtitle(t) };
            text_line(ui, pos2(x, rect.top() + 30.0), &sub, theme::font(12.0), theme::text_dim(), w);
            ui.painter().text(
                pos2(rect.right() - 8.0, rect.center().y),
                egui::Align2::RIGHT_CENTER,
                dur,
                theme::font(12.0),
                theme::text_dim(),
            );
            let resp = resp.on_hover_cursor(if st.dragging.is_some() { CursorIcon::Grabbing } else { CursorIcon::PointingHand });
            resp.context_menu(|ui| {
                song_menu_items(ui, t, RowExtra::None, out);
                if let Some(r) = &t.request {
                    ui.separator();
                    // Promover só faz sentido para quem ainda espera na fila do Nightbot.
                    if r.source == RequestSource::Queue && !current && ui.button(PROMOTE).clicked() {
                        out.push(Action::NightbotPromote(r.id.clone()));
                        super::widgets::close_menus(ui);
                    }
                    if ui.button(SKIP_UNPOOL).clicked() {
                        out.push(Action::NightbotSkipUnpool(i));
                        super::widgets::close_menus(ui);
                    }
                }
                if !current {
                    ui.separator();
                    if ui.button("✖  Remover da fila").clicked() {
                        out.push(Action::QueueRemove(i));
                        super::widgets::close_menus(ui);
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
        ui.add(egui::Spinner::new().size(18.0).color(theme::text_dim()));
    }
}

fn chips(ui: &mut Ui, view: &PlayerView, out: &mut Vec<Action>) {
    egui::ScrollArea::horizontal().id_salt("queue-chips").auto_shrink([false, true]).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            for (i, c) in view.chips.iter().enumerate() {
                let (fill, color) = if c.selected { (theme::text(), theme::on_light()) } else { (theme::surface(), theme::text()) };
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
