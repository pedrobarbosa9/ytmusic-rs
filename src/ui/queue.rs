//! Aba "A seguir": capa da faixa atual, chips de refinamento do `next` e fila
//! virtualizada com arrastar para reordenar, remover e menu de contexto.
//!
//! v1.3.4: a fila mostrada aqui é só a do YouTube Music. Pedidos do chat e faixas
//! do pool (que continuam na fila do player, logo depois da atual) ficam fora da
//! lista e são geridos na tela Song Request; com o Song Request ativo e pedidos
//! aguardando, um cartão compacto no topo leva até ela.
//!
//! v1.3.5: só a atual e as próximas (sem o histórico do que já tocou) e nenhum
//! pedido/sorteado na lista, nem como faixa atual.
//!
//! v1.5: o que já tocou volta atrás de um cabeçalho discreto e recolhível no
//! topo ("Mostrar N faixas anteriores", fechado por padrão), para voltar a uma
//! faixa recém-tocada sem sair da tela; cada linha mostra a avaliação (polegar
//! cheio = Gostei, 👎 apagado = Não gostei) quando ela é conhecida.

use eframe::egui::{self, pos2, vec2, CursorIcon, Rect, Sense, Ui};

use super::actions::Action;
use super::likes::{self, RowLikes};
use super::song_request::{self, Summary};
use super::theme;
use super::thumbs::ThumbCache;
use super::widgets::{song_menu_items, text_line, thumb, RowExtra};
use crate::audio::controller::PlayerView;
use crate::models::{fmt_duration, LikeStatus, RequestSource, Track};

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
    /// v1.5: faixas anteriores à vista (cabeçalho recolhível; fechado por padrão).
    pub show_previous: bool,
    /// v2.1.2: dentro da tela Tocando agora a capa e o título já estão ao lado.
    pub embedded: bool,
}

/// Avaliações das linhas da fila (v1.5): a da sessão ([`likes::Likes`]) vence a
/// da linha (`Track::like`, vinda da página de onde a fila saiu), que vence a da
/// faixa atual lida no `next` (`WatchInfo::like_status`; o `next` não traz a
/// avaliação das outras faixas da fila).
#[derive(Clone, Copy)]
pub struct QueueLikes<'a> {
    pub rows: RowLikes<'a>,
    /// (videoId da faixa atual, avaliação dela no `next`).
    pub current: Option<(&'a str, LikeStatus)>,
}

impl QueueLikes<'_> {
    #[cfg(test)]
    pub const NONE: QueueLikes<'static> = QueueLikes { rows: RowLikes::NONE, current: None };

    pub fn status(&self, t: &Track) -> Option<LikeStatus> {
        let row = t.like.or_else(|| self.current.filter(|(id, _)| *id == t.video_id).map(|(_, s)| s));
        self.rows.status(&t.video_id, row)
    }
}

/// Texto do cabeçalho das faixas anteriores.
pub fn previous_label(n: usize, open: bool) -> String {
    match (open, n) {
        (true, _) => "⏮  Ocultar faixas anteriores".to_owned(),
        (false, 1) => "⏮  Mostrar 1 faixa anterior".to_owned(),
        (false, n) => format!("⏮  Mostrar {n} faixas anteriores"),
    }
}

/// O que já tocou (antes da atual), sem pedidos do chat/pool, na ordem da fila.
pub fn previous_rows(view: &PlayerView) -> Vec<usize> {
    let q = &view.queue;
    let upto = q.index.unwrap_or(0).min(q.items.len());
    (0..upto).filter(|&i| q.items[i].request.is_none()).collect()
}

pub const AUTOPLAY: &str = "Reprodução automática";

pub const SAVE_QUEUE: &str = "💾  Salvar fila como playlist";
/// v2.0: link "Exportar" ao lado do "Salvar fila".
pub const EXPORT_QUEUE: &str = "Exportar…";
/// v1.6: abre arquivos de áudio do PC (também Ctrl+O, a paleta e arrastar).
pub const OPEN_FILES: &str = "📂  Abrir arquivos do PC…";

fn open_files_button(ui: &mut Ui, out: &mut Vec<Action>) {
    let b = egui::Button::new(egui::RichText::new(OPEN_FILES).font(theme::font(13.0))).corner_radius(14);
    if ui
        .add(b)
        .on_hover_text("MP3, FLAC, M4A/AAC, OGG/Vorbis, Opus ou WAV (Ctrl+O). Também dá para arrastar arquivos e pastas para a janela.")
        .on_hover_cursor(CursorIcon::PointingHand)
        .clicked()
    {
        out.push(Action::OpenLocalFiles);
    }
}
pub const PROMOTE: &str = "⬆  Mover para o topo (Promover)";
pub const SKIP_UNPOOL: &str = "⏭  Pular e remover do pool";

/// "Pedido por @fulano • Artista" (ou só o artista).
pub fn subtitle(t: &Track) -> String {
    match t.request.as_ref().and_then(|r| r.label()) {
        Some(by) if t.artist.is_empty() => by,
        Some(by) => format!("{by}  •  {}", t.artist),
        None => t.artist.clone(),
    }
}

/// Linhas visíveis (índices reais da fila): a faixa atual e as próximas do
/// YouTube Music. v1.3.5: o que já tocou não aparece (a fila guardava todo o
/// histórico acima da atual, que parecia fila acumulada; "Anterior" continua
/// voltando por ele) e pedidos do chat/pool nunca entram, nem sendo a atual —
/// eles vivem na tela Song Request.
pub fn visible_rows(view: &PlayerView) -> Vec<usize> {
    let q = &view.queue;
    let from = q.index.unwrap_or(0).min(q.items.len());
    (from..q.items.len()).filter(|&i| q.items[i].request.is_none()).collect()
}

pub fn show(
    ui: &mut Ui,
    view: &PlayerView,
    st: &mut QueueUi,
    thumbs: &mut ThumbCache,
    nb: Option<&Summary>,
    likes: QueueLikes<'_>,
    out: &mut Vec<Action>,
) {
    let q = &view.queue;
    if let Some(nb) = nb {
        song_request::queue_card(ui, nb, out);
    }
    if let Some(cur) = view.current().filter(|_| !st.embedded) {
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
        let sub = if cur.is_local() {
            format!("{}  •  arquivo do PC", subtitle(cur))
        } else if view.local {
            format!("{}  •  ⬇ offline", subtitle(cur))
        } else {
            subtitle(cur)
        };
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
    let upcoming = visible_rows(view);
    if upcoming.is_empty() {
        ui.label(egui::RichText::new(if view.loading { "Carregando fila…" } else { "A fila está vazia" }).color(theme::text_dim()));
        ui.add_space(8.0);
        open_files_button(ui, out);
        return;
    }
    let previous = previous_rows(view);
    ui.horizontal(|ui| {
        let save = egui::Button::new(egui::RichText::new(SAVE_QUEUE).font(theme::font(12.0)).color(theme::text_dim())).frame(false);
        if ui.add(save).on_hover_text("Cria uma playlist na sua conta com as músicas da fila (sem repetidas)").on_hover_cursor(CursorIcon::PointingHand).clicked() {
            out.push(Action::SaveQueueAsPlaylist);
        }
        // v2.0: a fila também vai para um arquivo (M3U8/CSV/TXT), sem conta.
        let export = egui::Button::new(egui::RichText::new(EXPORT_QUEUE).font(theme::font(12.0)).color(theme::text_dim())).frame(false);
        if ui.add(export).on_hover_text("Salva a fila num arquivo M3U8, CSV ou TXT").on_hover_cursor(CursorIcon::PointingHand).clicked() {
            out.push(Action::ExportQueue);
        }
        if !previous.is_empty() {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let text = previous_label(previous.len(), st.show_previous);
                let b = egui::Button::new(egui::RichText::new(text).font(theme::font(12.0)).color(theme::text_dim())).frame(false);
                if ui.add(b).on_hover_cursor(CursorIcon::PointingHand).clicked() {
                    st.show_previous = !st.show_previous;
                    // Abrindo: a atual continua à vista, com as anteriores logo acima.
                    st.scroll_to_current = true;
                }
            });
        }
    });
    ui.add_space(4.0);
    let rows: Vec<usize> = if st.show_previous { previous.iter().chain(&upcoming).copied().collect() } else { upcoming };

    let (pointer, released) = ui.input(|i| (i.pointer.latest_pos(), i.pointer.primary_released()));
    st.drop_at = None;
    let mut area = egui::ScrollArea::vertical().id_salt("queue").auto_shrink([false, false]);
    if std::mem::take(&mut st.scroll_to_current) {
        if let Some(i) = q.index.and_then(|i| rows.iter().position(|&r| r == i)) {
            area = area.vertical_scroll_offset((i as f32 * (ROW_H + ui.spacing().item_spacing.y) - 2.0 * ROW_H).max(0.0));
        }
    }
    area.show_rows(ui, ROW_H, rows.len(), |ui, range| {
        super::widgets::prefetch_rows(ui, thumbs, range.clone(), rows.len(), 40.0, |k| q.items[rows[k]].thumbnail.as_deref());
        for i in range.map(|k| rows[k]) {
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
            let played = q.index.is_some_and(|c| i < c);
            if played {
                // Já tocou: capa apagada, como no site.
                ui.painter().rect_filled(img, 3, theme::scrim());
            }
            let x = img.right() + 10.0;
            let dur = t.duration.map(fmt_duration).unwrap_or_default();
            let w = rect.right() - x - 52.0 - likes::BUTTON_W;
            let color = if current {
                theme::accent()
            } else if played {
                theme::text_dim()
            } else {
                theme::text()
            };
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
            // Avaliação: polegar cheio se curtida; vazado ao passar o mouse (logado);
            // "Não gostei" aparece apagado.
            let status = likes.status(t);
            let like_center = pos2(rect.right() - 48.0 - likes::BUTTON_W / 2.0, rect.center().y);
            let hovered = resp.hovered();
            let bid = ui.scope_id().with(("queue-like", i, &t.video_id));
            if let Some(s) = likes::row_button(ui, like_center, bid, status, hovered, likes.rows.logged_in) {
                out.push(Action::SetLike { video_id: t.video_id.clone(), status: s });
            } else if status == Some(LikeStatus::Dislike) && !hovered {
                ui.painter().text(like_center, egui::Align2::CENTER_CENTER, "👎", theme::font(12.0), theme::text_dim());
            }
            let resp = resp.on_hover_cursor(if st.dragging.is_some() { CursorIcon::Grabbing } else { CursorIcon::PointingHand });
            resp.context_menu(|ui| {
                song_menu_items(ui, t, RowExtra::None, likes.rows, out);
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
