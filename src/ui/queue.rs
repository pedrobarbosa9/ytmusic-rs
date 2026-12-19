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
//!
//! v2.1.3: no painel lateral, Música | Vídeo sobre a capa (ou o vídeo, menor que o da tela
//! Tocando agora); a capa encolhe, e em janela baixa vira uma miniatura ao lado do título,
//! para a fila ter sempre espaço. Salvar, Exportar e "faixas anteriores" são medidos antes
//! de desenhados ([`actions_row`]): não se sobrepõem em largura nenhuma.

use eframe::egui::{self, pos2, vec2, CursorIcon, Rect, Sense, Ui};

use super::actions::Action;
use super::likes::{self, RowLikes};
use super::now_playing::{self, VideoView};
use super::song_request::{self, Summary};
use super::theme;
use super::thumbs::ThumbCache;
use super::widgets::{song_menu_items, text_line, thumb, RowExtra};
use crate::audio::controller::PlayerView;
use crate::models::{fmt_duration, LikeStatus, RequestSource, Track};

const ROW_H: f32 = 56.0;
/// Título + artista + espaços abaixo da capa.
const HEADER_TEXT_H: f32 = 60.0;
/// Reprodução automática + linha de ações + espaços.
const CONTROLS_H: f32 = 72.0;
/// v2.1.3: capa do painel: maior lado, menor lado (abaixo dele vira miniatura) e miniatura.
const COVER_MAX: f32 = 208.0;
const COVER_MIN: f32 = 128.0;
const COVER_SMALL: f32 = 56.0;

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
    /// v2.1.3: modo vídeo da faixa atual (o app atualiza a cada frame).
    pub video: VideoView,
    /// Altura da área do vídeo do painel em pixels físicos (qualidade Auto).
    pub video_px: u32,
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

/// Texto curto das faixas anteriores (v2.1.3), quando o completo não cabe na linha.
fn previous_short(n: usize, open: bool) -> String {
    if open { "Ocultar".to_owned() } else { format!("⏮ {n}") }
}

/// Nome acessível; na tela, só "Salvar fila".
pub const SAVE_QUEUE: &str = "Salvar fila como playlist";
/// v2.0: "Exportar" ao lado do "Salvar fila".
pub const EXPORT_QUEUE: &str = "Exportar a fila para um arquivo";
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
        now_playing_header(ui, view, cur, st, thumbs, out);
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
    actions_row(ui, previous.len(), st, out);
    ui.add_space(4.0);
    let rows: Vec<usize> = if st.show_previous { previous.iter().chain(&upcoming).copied().collect() } else { upcoming };

    let (pointer, released) = ui.input(|i| (i.pointer.latest_pos(), i.pointer.primary_released()));
    st.drop_at = None;
    let mut area = egui::ScrollArea::vertical().id_salt("queue").auto_shrink([false, false]);
    if std::mem::take(&mut st.scroll_to_current) {
        if let Some(i) = q.index.and_then(|i| rows.iter().position(|&r| r == i)) {
            // Duas linhas inteiras acima dela (v2.1.3: sem cortar a primeira).
            area = area.vertical_scroll_offset((i as f32 - 2.0).max(0.0) * (ROW_H + ui.spacing().item_spacing.y));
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

/// v2.1.3: topo do painel: Música | Vídeo, a capa (ou o vídeo) e o título.
fn now_playing_header(ui: &mut Ui, view: &PlayerView, cur: &Track, st: &mut QueueUi, thumbs: &mut ThumbCache, out: &mut Vec<Action>) {
    let width = ui.available_width();
    if st.video.switch() {
        let (row, _) = ui.allocate_exact_size(vec2(width, 28.0), Sense::hover());
        now_playing::media_switch(ui, Rect::from_center_size(row.center(), vec2(156.0, 28.0)), &st.video, out);
        ui.add_space(6.0);
    }
    let sub = if cur.is_local() {
        format!("{}  •  arquivo do PC", subtitle(cur))
    } else if view.local {
        format!("{}  •  ⬇ offline", subtitle(cur))
    } else {
        subtitle(cur)
    };
    // Uma linha cada (reticências): título longo não empurra a fila para baixo.
    let title = |ui: &mut Ui, size: f32| {
        ui.add(egui::Label::new(egui::RichText::new(&cur.title).font(theme::font_bold(size))).truncate());
        ui.add(egui::Label::new(egui::RichText::new(&sub).font(theme::font(13.0)).color(theme::text_dim())).truncate());
    };
    let room = ui.available_height() - CONTROLS_H - if view.chips.is_empty() { 0.0 } else { 40.0 };
    if st.video.area() {
        // O vídeo deixa ao menos 3 linhas da fila à vista; em janela baixa, sem o título (a
        // barra do player, logo abaixo, já o mostra).
        let aspect = st.video.frame.map_or(16.0 / 9.0, |(_, s)| (s.x / s.y.max(1.0)).clamp(0.5, 3.0));
        let text = room - HEADER_TEXT_H - 3.0 * ROW_H >= COVER_MIN;
        let h = (room - 3.0 * ROW_H - if text { HEADER_TEXT_H } else { 0.0 }).max(COVER_MIN).min(width / aspect);
        let (area, _) = ui.allocate_exact_size(vec2(width, h), Sense::hover());
        let r = Rect::from_center_size(area.center(), vec2(h * aspect, h));
        st.video_px = (h * ui.ctx().pixels_per_point()).round() as u32;
        now_playing::video_box(ui, &st.video, r, thumbs, cur.thumbnail.as_deref(), Action::NowPlaying(Some(true)), out);
        if text {
            ui.add_space(8.0);
            title(ui, 18.0);
        }
        return;
    }
    // Única imagem carregada em alta resolução: a da faixa atual. Com folga para 5 linhas
    // da fila ela fica grande; senão, pequena ao lado do título.
    let side = width.min(COVER_MAX).min(room - HEADER_TEXT_H - 5.0 * ROW_H);
    if side >= COVER_MIN {
        let (rect, _) = ui.allocate_exact_size(vec2(width, side), Sense::hover());
        thumb(ui, thumbs, cur.thumbnail.as_deref(), Rect::from_center_size(rect.center(), vec2(side, side)), 8);
        now_playing::clip_note(ui, &st.video, rect, out);
        ui.add_space(8.0);
        title(ui, 18.0);
    } else {
        if st.video.offer().is_some() || st.video.note().is_some() {
            // Altura de botão nos dois casos: a fila não pula quando a busca termina.
            let (line, _) = ui.allocate_exact_size(vec2(width, 26.0), Sense::hover());
            now_playing::clip_line(ui, &st.video, line, true, out);
            ui.add_space(4.0);
        }
        let (rect, _) = ui.allocate_exact_size(vec2(width, COVER_SMALL), Sense::hover());
        thumb(ui, thumbs, cur.thumbnail.as_deref(), Rect::from_min_size(rect.min, vec2(COVER_SMALL, COVER_SMALL)), 6);
        let text = Rect::from_min_max(pos2(rect.left() + COVER_SMALL + 12.0, rect.top() + 6.0), rect.max);
        ui.scope_builder(egui::UiBuilder::new().max_rect(text), |ui| title(ui, 15.0));
    }
}

/// v2.1.3: `Salvar fila`, `Exportar` e as faixas anteriores. As larguras são medidas antes:
/// o texto das anteriores encurta e, se ainda assim não couber, desce para a linha de baixo.
fn actions_row(ui: &mut Ui, previous: usize, st: &mut QueueUi, out: &mut Vec<Action>) {
    const GAP: f32 = 6.0;
    const PAD: f32 = 20.0;
    let font = theme::font(13.0);
    let need = |ui: &Ui, text: &str| ui.painter().layout_no_wrap(text.to_owned(), font.clone(), theme::text()).size().x + PAD;
    let chip = |ui: &mut Ui, text: &str, name: &str, hint: &str| {
        let b = egui::Button::new(egui::RichText::new(text).font(font.clone())).fill(theme::surface()).corner_radius(14).min_size(vec2(0.0, 28.0));
        let r = ui.add(b);
        r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
        r.on_hover_text(hint).on_hover_cursor(CursorIcon::PointingHand).clicked()
    };
    let (save, export) = ("Salvar fila", "Exportar…");
    let left = need(ui, save) + GAP + need(ui, export);
    let full = previous_label(previous, st.show_previous);
    let short = previous_short(previous, st.show_previous);
    let room = ui.available_width() - left - 2.0 * GAP;
    let (text, inline) = match () {
        _ if need(ui, &full) <= room => (&full, true),
        _ if need(ui, &short) <= room => (&short, true),
        _ => (&full, false),
    };
    let mut toggle = false;
    ui.scope(|ui| {
        ui.spacing_mut().button_padding.x = PAD / 2.0;
        ui.spacing_mut().item_spacing = vec2(GAP, GAP);
        ui.horizontal(|ui| {
            if chip(ui, save, SAVE_QUEUE, "Cria uma playlist na sua conta com as músicas da fila (sem repetidas)") {
                out.push(Action::SaveQueueAsPlaylist);
            }
            // v2.0: a fila também vai para um arquivo (M3U8/CSV/TXT), sem conta.
            if chip(ui, export, EXPORT_QUEUE, "Salva a fila num arquivo M3U8, CSV ou TXT") {
                out.push(Action::ExportQueue);
            }
            if previous > 0 && inline {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| toggle = chip(ui, text, &full, "O que já tocou, para voltar a uma faixa"));
            }
        });
        if previous > 0 && !inline {
            toggle = chip(ui, text, &full, "O que já tocou, para voltar a uma faixa");
        }
    });
    if toggle {
        st.show_previous = !st.show_previous;
        // Abrindo: a atual continua à vista, com as anteriores logo acima.
        st.scroll_to_current = true;
    }
}

fn chips(ui: &mut Ui, view: &PlayerView, out: &mut Vec<Action>) {
    let shown = egui::ScrollArea::horizontal().id_salt("queue-chips").auto_shrink([false, true]).show(ui, |ui| {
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
    super::widgets::fade_ends(ui, shown.inner_rect, shown.state.clamped_offset().x, shown.content_size.x - shown.inner_rect.width());
}
