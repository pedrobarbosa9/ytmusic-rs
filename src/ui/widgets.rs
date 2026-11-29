//! Componentes reutilizáveis: texto truncado, miniaturas, cards, linhas,
//! chips, seções e listas virtualizadas (custo O(linhas visíveis)).

use eframe::egui::{self, pos2, vec2, Align2, Color32, CursorIcon, FontId, Rect, Response, Sense, Ui};

use super::actions::Action;
use super::theme;
use super::thumbs::{Shape, ThumbCache};
use crate::models::{fmt_duration, Chip, ItemKind, LikeStatus, MediaItem, PlayTarget, Section, SectionLayout, Track};

pub const CARD: f32 = 176.0;
const CARD_TEXT_H: f32 = 48.0;
pub const ROW_W: f32 = 380.0;
pub const ROW_H: f32 = 60.0;
pub const TRACK_ROW_H: f32 = 56.0;
const ROWS_PER_COLUMN: usize = 4;
const HEADER_H: f32 = 52.0;
pub const SECTION_GAP: f32 = 28.0;

/// Texto de uma linha com reticências.
pub fn text_line(ui: &Ui, pos: egui::Pos2, text: &str, font: FontId, color: Color32, max_w: f32) -> Rect {
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), font, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(max_w.max(10.0));
    let galley = ui.fonts(|f| f.layout_job(job));
    let rect = Rect::from_min_size(pos, galley.size());
    ui.painter().galley(pos, galley, color);
    rect
}

/// Miniatura (ou placeholder enquanto carrega).
pub fn thumb(ui: &Ui, thumbs: &mut ThumbCache, url: Option<&str>, rect: Rect, radius: u8) {
    thumb_shaped(ui, thumbs, url, rect, radius, Shape::Square);
}

pub fn thumb_shaped(ui: &Ui, thumbs: &mut ThumbCache, url: Option<&str>, rect: Rect, radius: u8, shape: Shape) {
    let px = (rect.width() * ui.ctx().pixels_per_point()).round() as u32;
    match url.and_then(|u| thumbs.get(ui.ctx(), u, px, shape)) {
        Some(tex) => {
            let img = egui::Image::new(egui::load::SizedTexture::new(tex, rect.size())).corner_radius(radius);
            let img = if shape == Shape::Banner { img.fit_to_exact_size(rect.size()) } else { img };
            img.paint_at(ui, rect);
        }
        None => {
            ui.painter().rect_filled(rect, radius, theme::PLACEHOLDER);
        }
    }
}

fn play_overlay(ui: &Ui, rect: Rect, radius: u8, big: bool) {
    let p = ui.painter();
    p.rect_filled(rect, radius, theme::SCRIM);
    let r = if big { 22.0 } else { 14.0 };
    let c = if big { rect.right_bottom() - vec2(r + 10.0, r + 10.0) } else { rect.center() };
    if big {
        p.circle_filled(c, r, theme::PLAY_BADGE);
    }
    p.text(c + vec2(1.5, 0.0), Align2::CENTER_CENTER, "▶", theme::font(if big { 20.0 } else { 18.0 }), theme::ON_DARK);
}

pub fn subtitle(item: &MediaItem) -> String {
    if item.explicit {
        format!("[E] {}", item.subtitle)
    } else {
        item.subtitle.clone()
    }
}

/// Clique padrão em um item: músicas tocam; o resto abre a página.
pub fn item_action(item: &MediaItem) -> Action {
    match item.kind {
        ItemKind::Song | ItemKind::Video | ItemKind::Episode | ItemKind::Radio => Action::PlayItem(Box::new(item.clone())),
        _ if item.browse.is_some() => Action::Open(Box::new(item.clone())),
        _ => Action::PlayItem(Box::new(item.clone())),
    }
}

fn hover_cursor(resp: Response) -> Response {
    resp.on_hover_cursor(CursorIcon::PointingHand)
}

/// Contexto extra de uma linha de faixa (itens adicionais no menu).
#[derive(Clone, Copy, Default)]
pub enum RowExtra<'a> {
    #[default]
    None,
    /// Playlist do usuário: permite remover a faixa.
    OwnedPlaylist(&'a str),
    /// Aba Downloads: permite apagar o arquivo offline.
    Downloaded,
}

/// "Iniciar rádio" da faixa (mesmo endpoint do site: `RDAMVM<videoId>`).
pub fn song_radio(video_id: &str) -> PlayTarget {
    PlayTarget { video_id: Some(video_id.to_owned()), playlist_id: Some(format!("RDAMVM{video_id}")), params: None }
}

/// "Iniciar rádio" de álbum/playlist/artista a partir do botão de play do card.
pub fn item_radio(item: &MediaItem) -> Option<PlayTarget> {
    let pid = item.play.as_ref()?.playlist_id.as_deref()?;
    let pid = pid.strip_prefix("VL").unwrap_or(pid);
    let radio = if pid.starts_with("RD") { pid.to_owned() } else { format!("RDAMPL{pid}") };
    Some(PlayTarget { video_id: None, playlist_id: Some(radio), params: None })
}

/// Menu de contexto (clique direito) para músicas.
pub fn song_context_menu(resp: &Response, track: Option<Track>, extra: RowExtra<'_>, out: &mut Vec<Action>) {
    let Some(track) = track else { return };
    resp.context_menu(|ui| song_menu_items(ui, &track, extra, out));
}

fn menu_item(ui: &mut Ui, label: &str, action: impl FnOnce() -> Action, out: &mut Vec<Action>) {
    if ui.button(label).clicked() {
        out.push(action());
        ui.close_menu();
    }
}

pub fn song_menu_items(ui: &mut Ui, track: &Track, extra: RowExtra<'_>, out: &mut Vec<Action>) {
    let vid = track.video_id.clone();
    menu_item(ui, "📻  Iniciar rádio", || Action::PlayTarget(song_radio(&track.video_id)), out);
    menu_item(ui, "▶  Tocar a seguir", || Action::PlayNext(Box::new(track.clone())), out);
    menu_item(ui, "☰  Adicionar à fila", || Action::Enqueue(Box::new(track.clone())), out);
    menu_item(ui, "➕  Adicionar à playlist…", || Action::OpenAddToPlaylist(Box::new(track.clone())), out);
    ui.separator();
    menu_item(ui, "👍  Gostei", || Action::SetLike { video_id: vid.clone(), status: LikeStatus::Like }, out);
    menu_item(ui, "👎  Não gostei", || Action::SetLike { video_id: vid.clone(), status: LikeStatus::Dislike }, out);
    ui.separator();
    match extra {
        RowExtra::Downloaded => {
            menu_item(ui, "🗑  Remover download", || Action::RemoveDownload(vid.clone()), out);
        }
        _ => menu_item(ui, "⬇  Baixar (offline)", || Action::Download(vec![track.clone()]), out),
    }
    if let RowExtra::OwnedPlaylist(pid) = extra {
        menu_item(
            ui,
            "🗑  Remover da playlist",
            || Action::RemoveFromPlaylist { playlist_id: pid.to_owned(), track: Box::new(track.clone()) },
            out,
        );
    }
}

/// Menu de álbum/playlist/artista: rádio a partir do card.
fn collection_context_menu(resp: &Response, item: &MediaItem, out: &mut Vec<Action>) {
    let Some(radio) = item_radio(item) else { return };
    resp.context_menu(|ui| {
        menu_item(ui, "📻  Iniciar rádio", || Action::PlayTarget(radio.clone()), out);
        if let Some(play) = item.play.clone() {
            menu_item(ui, "▶  Reproduzir", || Action::PlayTarget(play.clone()), out);
        }
    });
}

pub fn card(ui: &mut Ui, item: &MediaItem, thumbs: &mut ThumbCache, playing: Option<&str>, out: &mut Vec<Action>) {
    if item.kind == ItemKind::Category {
        category_button(ui, item, out);
        return;
    }
    let (rect, resp) = ui.allocate_exact_size(vec2(CARD, CARD + CARD_TEXT_H), Sense::click());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let img = Rect::from_min_size(rect.min, vec2(CARD, CARD));
    let radius: u8 = if item.kind == ItemKind::Artist { (CARD / 2.0) as u8 } else { 6 };
    thumb(ui, thumbs, item.thumbnail.as_deref(), img, radius);

    let is_playing = playing.is_some() && item.video_id.as_deref() == playing;
    if resp.hovered() && item.is_playable() {
        play_overlay(ui, img, radius, true);
    } else if is_playing {
        ui.painter().rect_filled(img, radius, theme::SCRIM_STRONG);
        ui.painter().text(img.center(), Align2::CENTER_CENTER, "🔊", theme::font(30.0), theme::ON_DARK);
    }
    let title_color = if is_playing { theme::ACCENT } else { theme::TEXT };
    let tr = text_line(ui, pos2(rect.left(), img.bottom() + 8.0), &item.title, theme::font_bold(15.0), title_color, CARD);
    text_line(ui, pos2(rect.left(), tr.bottom() + 2.0), &subtitle(item), theme::font(13.0), theme::TEXT_DIM, CARD);

    // Clique no "play" do canto toca direto; no resto do card, abre a página.
    let on_play = resp.interact_pointer_pos().is_some_and(|p| {
        p.distance(img.right_bottom() - vec2(32.0, 32.0)) < 24.0
    });
    let resp = hover_cursor(resp).on_hover_text(&item.title);
    if resp.clicked() {
        out.push(if on_play && item.is_playable() { Action::PlayItem(Box::new(item.clone())) } else { item_action(item) });
    }
    if matches!(item.kind, ItemKind::Song | ItemKind::Video) {
        song_context_menu(&resp, Track::from_item(item), RowExtra::None, out);
    } else {
        collection_context_menu(&resp, item, out);
    }
}

/// Botão de humor/gênero (faixa colorida à esquerda, como no site).
pub fn category_button(ui: &mut Ui, item: &MediaItem, out: &mut Vec<Action>) {
    let (rect, resp) = ui.allocate_exact_size(vec2(CARD + 24.0, 48.0), Sense::click());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let fill = if resp.hovered() { theme::HOVER } else { theme::SURFACE };
    ui.painter().rect_filled(rect, 6, fill);
    if let Some(argb) = item.color {
        let c = Color32::from_rgb((argb >> 16) as u8, (argb >> 8) as u8, argb as u8);
        ui.painter().rect_filled(Rect::from_min_size(rect.min, vec2(6.0, rect.height())), 3, c);
    }
    text_line(ui, pos2(rect.left() + 18.0, rect.center().y - 9.0), &item.title, theme::font_bold(14.5), theme::TEXT, rect.width() - 26.0);
    if hover_cursor(resp).clicked() {
        out.push(item_action(item));
    }
}

/// Linha compacta (seções em grade de linhas).
pub fn list_row(ui: &mut Ui, item: &MediaItem, thumbs: &mut ThumbCache, playing: Option<&str>, width: f32, out: &mut Vec<Action>) {
    let (rect, resp) = ui.allocate_exact_size(vec2(width, ROW_H), Sense::click());
    if !ui.is_rect_visible(rect) {
        return;
    }
    if resp.hovered() {
        ui.painter().rect_filled(rect, 4, theme::ROW_HOVER);
    }
    let img = Rect::from_min_size(rect.min + vec2(4.0, 6.0), vec2(48.0, 48.0));
    let radius = if item.kind == ItemKind::Artist { 24 } else { 3 };
    thumb(ui, thumbs, item.thumbnail.as_deref(), img, radius);
    let is_playing = playing.is_some() && item.video_id.as_deref() == playing;
    if resp.hovered() && item.is_playable() {
        play_overlay(ui, img, radius, false);
    } else if is_playing {
        ui.painter().rect_filled(img, radius, theme::SCRIM_STRONG);
        ui.painter().text(img.center(), Align2::CENTER_CENTER, "🔊", theme::font(18.0), theme::ON_DARK);
    }
    let x = img.right() + 14.0;
    let w = rect.right() - x - 8.0;
    let color = if is_playing { theme::ACCENT } else { theme::TEXT };
    text_line(ui, pos2(x, rect.top() + 11.0), &item.title, theme::font_bold(15.0), color, w);
    text_line(ui, pos2(x, rect.top() + 32.0), &subtitle(item), theme::font(13.0), theme::TEXT_DIM, w);
    let resp = hover_cursor(resp);
    if resp.clicked() {
        out.push(item_action(item));
    }
    if matches!(item.kind, ItemKind::Song | ItemKind::Video) {
        song_context_menu(&resp, Track::from_item(item), RowExtra::None, out);
    } else {
        collection_context_menu(&resp, item, out);
    }
}

/// Linha de faixa (álbum/playlist/curtidas): índice, capa, título, artista, álbum, duração, menu.
#[allow(clippy::too_many_arguments)]
pub fn track_row(
    ui: &mut Ui,
    rect: Rect,
    idx: usize,
    t: &Track,
    thumbs: &mut ThumbCache,
    show_thumb: bool,
    playing: bool,
    extra: RowExtra<'_>,
) -> (Response, Vec<Action>) {
    let mut out = Vec::new();
    let resp = ui.interact(rect, ui.id().with(("track", idx)), Sense::click());
    if resp.hovered() || playing {
        ui.painter().rect_filled(rect, 4, if playing { theme::ROW_ACTIVE } else { theme::ROW_HOVER });
    }
    let mut x = rect.left() + 8.0;
    let cy = rect.center().y;
    let idx_label = if playing { "🔊".to_owned() } else { (idx + 1).to_string() };
    ui.painter().text(pos2(x + 14.0, cy), Align2::CENTER_CENTER, idx_label, theme::font(13.0), theme::TEXT_DIM);
    x += 36.0;
    if show_thumb {
        let img = Rect::from_center_size(pos2(x + 20.0, cy), vec2(40.0, 40.0));
        thumb(ui, thumbs, t.thumbnail.as_deref(), img, 3);
        x += 52.0;
    }
    let menu_w = 40.0;
    let dur_w = 56.0;
    let avail = rect.right() - x - menu_w - dur_w;
    let title_w = avail * 0.42;
    let artist_w = avail * 0.30;
    let album_w = avail - title_w - artist_w;
    let color = if playing { theme::ACCENT } else { theme::TEXT };
    text_line(ui, pos2(x, cy - 9.0), &t.title, theme::font_bold(14.5), color, title_w - 12.0);
    text_line(ui, pos2(x + title_w, cy - 9.0), &t.artist, theme::font(14.0), theme::TEXT_DIM, artist_w - 12.0);
    if let Some(a) = &t.album {
        text_line(ui, pos2(x + title_w + artist_w, cy - 9.0), a, theme::font(14.0), theme::TEXT_DIM, album_w - 12.0);
    }
    let dur = t.duration.map(fmt_duration).unwrap_or_default();
    ui.painter().text(pos2(rect.right() - menu_w - 8.0, cy), Align2::RIGHT_CENTER, dur, theme::font(13.0), theme::TEXT_DIM);

    // Botão "⋮" com o mesmo menu do clique direito.
    let menu_rect = Rect::from_center_size(pos2(rect.right() - menu_w / 2.0, cy), vec2(32.0, 32.0));
    let menu_resp = ui.interact(menu_rect, ui.id().with(("track-menu", idx)), Sense::click());
    if resp.hovered() || menu_resp.hovered() {
        ui.painter().text(menu_rect.center(), Align2::CENTER_CENTER, "⋮", theme::font(18.0), theme::TEXT);
    }
    egui::popup::popup_below_widget(
        ui,
        ui.id().with(("track-popup", idx)),
        &menu_resp,
        egui::PopupCloseBehavior::CloseOnClick,
        |ui| {
            ui.set_min_width(200.0);
            song_menu_items(ui, t, extra, &mut out);
        },
    );
    if menu_resp.clicked() {
        ui.memory_mut(|m| m.toggle_popup(ui.id().with(("track-popup", idx))));
    }
    resp.context_menu(|ui| song_menu_items(ui, t, extra, &mut out));
    (hover_cursor(resp), out)
}

/// Lista virtualizada: aloca a altura total e desenha só as linhas visíveis.
/// Mesmo princípio de `ScrollArea::show_rows`, mas utilizável dentro de uma
/// rolagem que também tem cabeçalho/seções.
pub fn virtual_rows(ui: &mut Ui, count: usize, row_h: f32, mut row: impl FnMut(&mut Ui, usize, Rect)) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(width, row_h * count as f32), Sense::hover());
    let clip = ui.clip_rect();
    if count == 0 || !clip.intersects(rect) {
        return;
    }
    let first = (((clip.top() - rect.top()) / row_h).floor().max(0.0)) as usize;
    let last = ((((clip.bottom() - rect.top()) / row_h).ceil()) as usize).min(count);
    for i in first..last {
        let r = Rect::from_min_size(pos2(rect.left(), rect.top() + i as f32 * row_h), vec2(width, row_h));
        row(ui, i, r);
    }
}

/// Linha de chips de filtro. Retorna o `params` do chip clicado.
pub fn chips_row(ui: &mut Ui, chips: &[Chip], selected: Option<&str>) -> Option<Option<String>> {
    let mut clicked = None;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(10.0, 10.0);
        for chip in chips {
            let is_sel = chip.selected || (chip.params.as_deref() == selected && selected.is_some());
            let (fill, text) = if is_sel { (theme::TEXT, theme::ON_LIGHT) } else { (theme::SURFACE, theme::TEXT) };
            let btn = egui::Button::new(egui::RichText::new(&chip.label).color(text).size(14.0))
                .fill(fill)
                .corner_radius(8)
                .min_size(vec2(0.0, 32.0));
            if ui.add(btn).on_hover_cursor(CursorIcon::PointingHand).clicked() {
                // Clicar no chip selecionado desfaz o filtro (comportamento do site).
                clicked = Some(if is_sel { None } else { chip.params.clone() });
            }
        }
    });
    clicked
}

pub fn section_height(sec: &Section, width: f32) -> f32 {
    HEADER_H
        + match sec.layout {
            SectionLayout::Carousel => CARD + CARD_TEXT_H + 12.0,
            SectionLayout::List => ROWS_PER_COLUMN.min(sec.items.len()) as f32 * ROW_H + 12.0,
            SectionLayout::Grid => {
                let cell = grid_cell(sec);
                let per_row = ((width + 16.0) / (cell.x + 16.0)).floor().max(1.0) as usize;
                sec.items.len().div_ceil(per_row) as f32 * (cell.y + 16.0)
            }
        }
}

fn grid_cell(sec: &Section) -> egui::Vec2 {
    if sec.items.iter().all(|i| i.kind == ItemKind::Category) {
        vec2(CARD + 24.0, 48.0)
    } else {
        vec2(CARD, CARD + CARD_TEXT_H)
    }
}

/// Seções com virtualização vertical (as fora da tela só reservam espaço).
pub fn sections(
    ui: &mut Ui,
    salt: impl std::hash::Hash + Copy,
    secs: &[Section],
    thumbs: &mut ThumbCache,
    playing: Option<&str>,
    out: &mut Vec<Action>,
) {
    let width = ui.available_width();
    for (si, sec) in secs.iter().enumerate() {
        let h = section_height(sec, width);
        let probe = Rect::from_min_size(ui.cursor().min, vec2(width, h));
        if !ui.is_rect_visible(probe) {
            ui.allocate_space(vec2(width, h));
            ui.add_space(SECTION_GAP);
            continue;
        }
        section_header(ui, sec, out);
        match sec.layout {
            SectionLayout::Carousel => carousel(ui, (salt, si), sec, thumbs, playing, out),
            SectionLayout::List => list_grid(ui, (salt, si), sec, thumbs, playing, out),
            SectionLayout::Grid => grid(ui, sec, thumbs, playing, out),
        }
        ui.add_space(SECTION_GAP);
    }
}

fn section_header(ui: &mut Ui, sec: &Section, out: &mut Vec<Action>) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), HEADER_H), Sense::hover());
    let mut y = rect.top() + 4.0;
    if let Some(strap) = &sec.strapline {
        text_line(ui, pos2(rect.left(), y), &strap.to_uppercase(), theme::font(12.0), theme::TEXT_DIM, rect.width());
        y += 16.0;
    } else {
        y += 10.0;
    }
    let title_w = rect.width() - 110.0;
    text_line(ui, pos2(rect.left(), y), &sec.title, theme::font_bold(24.0), theme::TEXT, title_w);
    if let Some(more) = &sec.more {
        let btn_rect = Rect::from_min_size(pos2(rect.right() - 100.0, y), vec2(92.0, 30.0));
        let resp = ui.put(btn_rect, egui::Button::new("Mais").corner_radius(15));
        if resp.on_hover_cursor(CursorIcon::PointingHand).clicked() {
            out.push(Action::Browse(more.clone()));
        }
    }
}

fn carousel(
    ui: &mut Ui,
    salt: impl std::hash::Hash,
    sec: &Section,
    thumbs: &mut ThumbCache,
    playing: Option<&str>,
    out: &mut Vec<Action>,
) {
    egui::ScrollArea::horizontal()
        .id_salt(("carousel", salt))
        .auto_shrink([false, true])
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 16.0;
                for item in &sec.items {
                    card(ui, item, thumbs, playing, out);
                }
            });
            ui.add_space(12.0);
        });
}

fn list_grid(
    ui: &mut Ui,
    salt: impl std::hash::Hash,
    sec: &Section,
    thumbs: &mut ThumbCache,
    playing: Option<&str>,
    out: &mut Vec<Action>,
) {
    egui::ScrollArea::horizontal()
        .id_salt(("grid", salt))
        .auto_shrink([false, true])
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
        .show(ui, |ui| {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 24.0;
                for column in sec.items.chunks(ROWS_PER_COLUMN) {
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        for item in column {
                            list_row(ui, item, thumbs, playing, ROW_W, out);
                        }
                    });
                }
            });
            ui.add_space(12.0);
        });
}

fn grid(ui: &mut Ui, sec: &Section, thumbs: &mut ThumbCache, playing: Option<&str>, out: &mut Vec<Action>) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(16.0, 16.0);
        for item in &sec.items {
            card(ui, item, thumbs, playing, out);
        }
    });
}

/// Ícone clicável redondo.
pub fn icon_button(ui: &mut Ui, icon: &str, size: f32, enabled: bool) -> Response {
    let side = size + 16.0;
    let (rect, resp) = ui.allocate_exact_size(vec2(side, side), if enabled { Sense::click() } else { Sense::hover() });
    if enabled && resp.hovered() {
        ui.painter().circle_filled(rect.center(), side / 2.0, theme::ICON_HOVER);
    }
    let color = if enabled { theme::TEXT } else { theme::DISABLED };
    ui.painter().text(rect.center(), Align2::CENTER_CENTER, icon, theme::font(size), color);
    if enabled {
        hover_cursor(resp)
    } else {
        resp
    }
}

/// Botão principal (branco) e secundário (contorno), como no site.
pub fn pill(ui: &mut Ui, label: &str, primary: bool) -> Response {
    let (fill, color, stroke) = if primary {
        (theme::TEXT, theme::ON_LIGHT, egui::Stroke::NONE)
    } else {
        (Color32::TRANSPARENT, theme::TEXT, egui::Stroke::new(1.0_f32, theme::OUTLINE))
    };
    let btn = egui::Button::new(egui::RichText::new(label).color(color).size(15.0))
        .fill(fill)
        .stroke(stroke)
        .corner_radius(18)
        .min_size(vec2(0.0, 36.0));
    hover_cursor(ui.add(btn))
}

pub fn spinner_centered(ui: &mut Ui, top: f32) {
    ui.vertical_centered(|ui| {
        ui.add_space(top);
        ui.add(egui::Spinner::new().size(36.0).color(theme::TEXT_DIM));
    });
}

pub fn error_box(ui: &mut Ui, title: &str, err: &str, out: &mut Vec<Action>) {
    ui.vertical_centered(|ui| {
        ui.add_space(100.0);
        ui.label(egui::RichText::new(title).font(theme::font_bold(18.0)));
        ui.add_space(6.0);
        ui.label(egui::RichText::new(err).color(theme::TEXT_DIM));
        ui.add_space(12.0);
        if ui.button("Tentar novamente").clicked() {
            out.push(Action::Retry);
        }
    });
}
