//! Componentes reutilizáveis: texto truncado, miniaturas, cards, linhas,
//! chips, seções e listas virtualizadas (custo O(linhas visíveis)).

use eframe::egui::{self, pos2, vec2, Align2, Color32, CursorIcon, FontId, Pos2, Rect, Response, Sense, Ui};

use super::actions::Action;
use super::likes::{self, RowLikes};
use super::lyrics_view::Backdrop;
use super::theme;
use super::thumbs::{Shape, ThumbCache};
use super::actions::CollectionOp;
use crate::models::{browse_url, fmt_duration, BrowseTarget, Chip, ItemKind, LikeStatus, MediaItem, PlayTarget, Section, SectionLayout, Track};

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
    let galley = ui.ctx().fonts_mut(|f| f.layout_job(job));
    let rect = Rect::from_min_size(pos, galley.size());
    ui.painter().galley(pos, galley, color);
    rect
}

/// Miniatura (ou placeholder enquanto carrega).
pub fn thumb(ui: &Ui, thumbs: &mut ThumbCache, url: Option<&str>, rect: Rect, radius: u8) {
    thumb_shaped(ui, thumbs, url, rect, radius, Shape::Square);
}

pub fn thumb_shaped(ui: &Ui, thumbs: &mut ThumbCache, url: Option<&str>, rect: Rect, radius: u8, shape: Shape) {
    let px = thumb_px(ui, rect.width());
    // v2.1.2: enquanto a nítida não chega, outra textura da mesma capa no lugar do cinza.
    match url.and_then(|u| thumbs.get(ui.ctx(), u, px, shape).or_else(|| thumbs.stand_in(u, shape))) {
        Some(tex) => {
            let img = egui::Image::new(egui::load::SizedTexture::new(tex, rect.size())).corner_radius(radius);
            let img = if shape == Shape::Banner { img.fit_to_exact_size(rect.size()) } else { img };
            img.paint_at(ui, rect);
        }
        None => {
            ui.painter().rect_filled(rect, radius, theme::placeholder());
        }
    }
}

fn thumb_px(ui: &Ui, width: f32) -> u32 {
    (width * ui.ctx().pixels_per_point()).round() as u32
}

/// v2.1.2: área em volta da visível cujas capas já são trazidas para a RAM: uma tela
/// para baixo, meia para cima e meia para cada lado (carrosséis).
fn prefetch_zone(ui: &Ui) -> Rect {
    let clip = ui.clip_rect();
    let screen = ui.ctx().content_rect().size();
    Rect::from_min_max(clip.min - vec2(screen.x * 0.5, screen.y * 0.5), clip.max + vec2(screen.x * 0.5, screen.y))
}

/// Capa fora da tela em `rect`: pré-busca se está perto de aparecer.
pub fn prefetch_thumb(ui: &Ui, thumbs: &mut ThumbCache, url: Option<&str>, rect: Rect) {
    if let Some(u) = url.filter(|_| prefetch_zone(ui).intersects(rect)) {
        thumbs.prefetch(ui.ctx(), u, thumb_px(ui, rect.width()), Shape::Square);
    }
}

/// Linhas vizinhas das visíveis (`shown`) numa lista virtualizada de `count` linhas com
/// capas de `side` pontos: uma tela abaixo e meia acima.
pub fn prefetch_rows<'a>(ui: &Ui, thumbs: &mut ThumbCache, shown: std::ops::Range<usize>, count: usize, side: f32, url: impl Fn(usize) -> Option<&'a str>) {
    if shown.is_empty() {
        return;
    }
    let page = shown.len();
    let px = thumb_px(ui, side);
    let below = shown.end..(shown.end + page).min(count);
    let above = (shown.start.saturating_sub(page / 2)..shown.start).rev();
    for u in below.chain(above).filter_map(url) {
        thumbs.prefetch(ui.ctx(), u, px, Shape::Square);
    }
}

/// Seção inteira fora da tela, mas perto: as capas com que ela vai aparecer.
fn prefetch_section(ui: &Ui, thumbs: &mut ThumbCache, sec: &Section, area: Rect) {
    if !prefetch_zone(ui).intersects(area) {
        return;
    }
    let per = |cell: f32, gap: f32| ((area.width() + gap) / (cell + gap)).ceil().max(1.0) as usize;
    let (n, side) = match sec.layout {
        SectionLayout::Carousel => (per(CARD, 16.0), CARD),
        SectionLayout::List => (per(ROW_W, 24.0) * ROWS_PER_COLUMN, 48.0),
        // Grade: as linhas que cabem numa tela.
        SectionLayout::Grid => (per(CARD, 16.0) * 3, CARD),
    };
    let px = thumb_px(ui, side);
    for u in sec.items.iter().filter(|i| i.kind != ItemKind::Category).take(n).filter_map(|i| i.thumbnail.as_deref()) {
        thumbs.prefetch(ui.ctx(), u, px, Shape::Square);
    }
}

fn play_overlay(ui: &Ui, rect: Rect, radius: u8, big: bool) {
    let p = ui.painter();
    p.rect_filled(rect, radius, theme::scrim());
    let r = if big { 22.0 } else { 14.0 };
    let c = if big { rect.right_bottom() - vec2(r + 10.0, r + 10.0) } else { rect.center() };
    if big {
        p.circle_filled(c, r, theme::play_badge());
    }
    p.text(c + vec2(1.5, 0.0), Align2::CENTER_CENTER, "▶", theme::font(if big { 20.0 } else { 18.0 }), theme::on_dark());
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

fn menu_item(ui: &mut Ui, label: &str, action: impl FnOnce() -> Action, out: &mut Vec<Action>) {
    if ui.button(label).clicked() {
        out.push(action());
        close_menus(ui);
    }
}

/// Fecha o menu de contexto e o popup do "⋮" (que não fecha sozinho ao
/// clicar dentro, para os submenus funcionarem).
pub fn close_menus(ui: &mut Ui) {
    // egui 0.37: menus de contexto e o popup do "⋮" são `Popup`s; um item clicado
    // fecha todos (inclusive os submenus abertos).
    ui.close();
    egui::Popup::close_all(ui.ctx());
}

/// Rótulos do menu de música (os testes de UI clicam por eles).
pub mod labels {
    pub const RADIO: &str = "📻  Iniciar rádio";
    pub const PLAY_NEXT: &str = "▶  Tocar a seguir";
    pub const ENQUEUE: &str = "☰  Adicionar à fila";
    pub const ADD_TO_PLAYLIST: &str = "➕  Adicionar à playlist…";
    /// v2.0: exportar a lista para um arquivo.
    pub const EXPORT_LIST: &str = "💾  Exportar lista (M3U8, CSV, TXT)…";
    pub const GO_ALBUM: &str = "💿  Ir para o álbum";
    pub const GO_ARTIST: &str = "👤  Ir para o artista";
    pub const DOWNLOAD: &str = "⬇  Baixar offline";
    pub const COPY_LINK: &str = "🔗  Copiar link";
    /// v1.5: avaliação negativa no menu de qualquer música (listas, busca, fila).
    pub const DISLIKE: &str = "👎  Não gostei";
    pub const UNDISLIKE: &str = "👎  Remover Não gostei";
    pub const PLAY: &str = "▶  Reproduzir";
    pub const MORE: &str = "Mais opções";
    /// v1.6: faixa do PC: abre o Explorador com o arquivo selecionado.
    pub const REVEAL_LOCAL: &str = "📂  Mostrar no Explorador";
}

/// "Ir para o artista": página do canal ou, sem link, a busca pelo nome.
pub fn artist_action(name: &str, id: Option<&str>) -> Action {
    match id {
        Some(id) => Action::Browse(BrowseTarget::new(id)),
        None => Action::Search { query: name.to_owned(), params: None },
    }
}

/// Itens "Ir para o artista" (submenu quando a faixa tem vários artistas).
fn artist_items(ui: &mut Ui, artists: &[crate::models::ArtistRef], out: &mut Vec<Action>) {
    match artists {
        [] => {}
        [a] => menu_item(ui, labels::GO_ARTIST, || artist_action(&a.name, a.id.as_deref()), out),
        many => {
            ui.menu_button(labels::GO_ARTIST, |ui| {
                for a in many {
                    menu_item(ui, &a.name, || artist_action(&a.name, a.id.as_deref()), out);
                }
            });
        }
    }
}

/// "Não gostei"/"Remover Não gostei" conforme a avaliação efetiva (sessão > linha).
pub fn dislike_item(rows: RowLikes<'_>, track: &Track) -> (&'static str, LikeStatus) {
    if rows.status(&track.video_id, track.like) == Some(LikeStatus::Dislike) {
        (labels::UNDISLIKE, LikeStatus::Indifferent)
    } else {
        (labels::DISLIKE, LikeStatus::Dislike)
    }
}

/// Menu único de música (clique direito e "⋮" em linhas, cards, fila e player).
/// `rows`: avaliações da sessão; logado, o menu ganha "Não gostei" (v1.5). A barra
/// do player passa [`RowLikes::NONE`] porque já tem os dois polegares.
pub fn song_menu_items(ui: &mut Ui, track: &Track, extra: RowExtra<'_>, rows: RowLikes<'_>, out: &mut Vec<Action>) {
    // v1.6: arquivo do PC não existe no YouTube Music (sem rádio, playlist, Gostei,
    // download nem link): só fila e "Mostrar no Explorador".
    if let Some(path) = &track.local_path {
        menu_item(ui, labels::PLAY_NEXT, || Action::PlayNext(Box::new(track.clone())), out);
        menu_item(ui, labels::ENQUEUE, || Action::Enqueue(Box::new(track.clone())), out);
        ui.separator();
        menu_item(ui, labels::REVEAL_LOCAL, || Action::RevealLocal(path.clone()), out);
        return;
    }
    let vid = track.video_id.clone();
    menu_item(ui, labels::RADIO, || Action::PlayTarget(song_radio(&track.video_id)), out);
    menu_item(ui, labels::PLAY_NEXT, || Action::PlayNext(Box::new(track.clone())), out);
    menu_item(ui, labels::ENQUEUE, || Action::Enqueue(Box::new(track.clone())), out);
    menu_item(ui, labels::ADD_TO_PLAYLIST, || Action::add_to_playlist(track), out);
    if rows.logged_in {
        let (label, status) = dislike_item(rows, track);
        menu_item(ui, label, || Action::SetLike { video_id: vid.clone(), status }, out);
    }
    ui.separator();
    match (&track.album_id, &track.album) {
        (Some(id), _) => menu_item(ui, labels::GO_ALBUM, || Action::Browse(BrowseTarget::new(id.clone())), out),
        (None, Some(name)) if !name.is_empty() => menu_item(
            ui,
            labels::GO_ALBUM,
            || Action::Search { query: format!("{name} {}", track.artist), params: None },
            out,
        ),
        _ => {}
    }
    artist_items(ui, &track.linked_artists(), out);
    ui.separator();
    match extra {
        RowExtra::Downloaded => {
            menu_item(ui, "🗑  Remover download", || Action::RemoveDownload(vid.clone()), out);
        }
        _ => menu_item(ui, labels::DOWNLOAD, || Action::Download(vec![track.clone()]), out),
    }
    if let RowExtra::OwnedPlaylist(pid) = extra {
        menu_item(
            ui,
            "🗑  Remover da playlist",
            || Action::RemoveFromPlaylist { playlist_id: pid.to_owned(), track: Box::new(track.clone()) },
            out,
        );
    }
    menu_item(ui, labels::COPY_LINK, || Action::CopyLink(track.link()), out);
}

/// Menu de álbum/playlist/artista (clique direito e "⋮" do card).
pub fn collection_menu_items(ui: &mut Ui, item: &MediaItem, out: &mut Vec<Action>) {
    if let Some(play) = item.play.clone().filter(PlayTarget::is_some) {
        menu_item(ui, labels::PLAY, || Action::PlayTarget(play.clone()), out);
    }
    if let Some(radio) = item_radio(item) {
        menu_item(ui, labels::RADIO, || Action::PlayTarget(radio.clone()), out);
    }
    let collection = matches!(item.kind, ItemKind::Album | ItemKind::Playlist);
    if let (true, Some(browse)) = (collection, &item.browse) {
        let op = |op: CollectionOp| {
            let (browse, title) = (browse.clone(), item.title.clone());
            move || Action::CollectionTracks { browse, title, op }
        };
        menu_item(ui, labels::PLAY_NEXT, op(CollectionOp::PlayNext), out);
        menu_item(ui, labels::ENQUEUE, op(CollectionOp::Enqueue), out);
        menu_item(ui, labels::ADD_TO_PLAYLIST, op(CollectionOp::AddToPlaylist), out);
        menu_item(ui, labels::EXPORT_LIST, op(CollectionOp::Export), out);
    }
    if item.kind != ItemKind::Artist && !item.artist_refs.is_empty() {
        ui.separator();
        artist_items(ui, &item.artist_refs, out);
    }
    let playlist_id = item
        .play
        .as_ref()
        .and_then(|p| p.playlist_id.as_deref())
        .map(|p| p.strip_prefix("VL").unwrap_or(p).to_owned())
        .filter(|p| !p.starts_with("RD"));
    if let (true, Some(browse), Some(pid)) = (collection, &item.browse, playlist_id) {
        ui.separator();
        menu_item(
            ui,
            labels::DOWNLOAD,
            || Action::PinOffline { playlist_id: pid.clone(), title: item.title.clone(), browse: browse.clone() },
            out,
        );
    }
    if let Some(b) = &item.browse {
        menu_item(ui, labels::COPY_LINK, || Action::CopyLink(browse_url(&b.browse_id)), out);
    }
}

/// O card/linha tem algo no menu?
fn has_menu(item: &MediaItem) -> bool {
    matches!(item.kind, ItemKind::Song | ItemKind::Video) && Track::from_item(item).is_some()
        || item.browse.is_some()
        || item_radio(item).is_some()
}

/// Menu do item (música ou coleção).
fn item_menu_items(ui: &mut Ui, item: &MediaItem, rows: RowLikes<'_>, out: &mut Vec<Action>) {
    match (item.kind, Track::from_item(item)) {
        (ItemKind::Song | ItemKind::Video, Some(t)) => song_menu_items(ui, &t, RowExtra::None, rows, out),
        _ => collection_menu_items(ui, item, out),
    }
}

/// Botão "⋮" (aparece com o mouse em cima do card/linha) com um menu.
pub fn kebab(ui: &mut Ui, rect: Rect, id: egui::Id, show: bool, add: impl FnOnce(&mut Ui)) -> Response {
    let resp = ui.interact(rect, id, Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, labels::MORE));
    let popup = id.with("popup");
    let open = egui::Popup::is_id_open(ui.ctx(), popup);
    if show || resp.hovered() || open {
        if resp.hovered() || open {
            ui.painter().circle_filled(rect.center(), rect.width() / 2.0, theme::scrim_strong());
        }
        // Três pontos desenhados (a fonte padrão não tem o glifo "⋮").
        for dy in [-5.0, 0.0, 5.0] {
            ui.painter().circle_filled(rect.center() + vec2(0.0, dy), 1.8, theme::text());
        }
    }
    // Na metade de baixo da janela (barra do player, fim das listas) o menu abre
    // para cima; a área do popup é limitada à tela, então também nunca sai pela direita.
    let above = rect.center().y > ui.ctx().content_rect().center().y;
    let align = if above { egui::RectAlign::TOP_START } else { egui::RectAlign::BOTTOM_START };
    egui::Popup::from_toggle_button_response(&resp)
        .id(popup)
        .align(align)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            ui.set_min_width(220.0);
            add(ui);
        });
    hover_cursor(resp)
}

pub fn card(ui: &mut Ui, item: &MediaItem, thumbs: &mut ThumbCache, playing: Option<&str>, rows: RowLikes<'_>, out: &mut Vec<Action>) {
    if item.kind == ItemKind::Category {
        category_button(ui, item, out);
        return;
    }
    let (rect, resp) = ui.allocate_exact_size(vec2(CARD, CARD + CARD_TEXT_H), Sense::click());
    let img = Rect::from_min_size(rect.min, vec2(CARD, CARD));
    if !ui.is_rect_visible(rect) {
        prefetch_thumb(ui, thumbs, item.thumbnail.as_deref(), img);
        return;
    }
    let radius: u8 = if item.kind == ItemKind::Artist { (CARD / 2.0) as u8 } else { 6 };
    thumb(ui, thumbs, item.thumbnail.as_deref(), img, radius);

    let is_playing = playing.is_some() && item.video_id.as_deref() == playing;
    if resp.hovered() && item.is_playable() {
        play_overlay(ui, img, radius, true);
    } else if is_playing {
        ui.painter().rect_filled(img, radius, theme::scrim_strong());
        ui.painter().text(img.center(), Align2::CENTER_CENTER, "🔊", theme::font(30.0), theme::on_dark());
    }
    let title_color = if is_playing { theme::accent() } else { theme::text() };
    let tr = text_line(ui, pos2(rect.left(), img.bottom() + 8.0), &item.title, theme::font_bold(15.0), title_color, CARD);
    text_line(ui, pos2(rect.left(), tr.bottom() + 2.0), &subtitle(item), theme::font(13.0), theme::text_dim(), CARD);

    // Clique no "play" do canto toca direto; no resto do card, abre a página.
    let on_play = resp.interact_pointer_pos().is_some_and(|p| {
        p.distance(img.right_bottom() - vec2(32.0, 32.0)) < 24.0
    });
    let resp = hover_cursor(resp).on_hover_text(&item.title);
    let hovered = resp.hovered();
    if hovered && item.is_playable() {
        if let Some(v) = item.video_id.as_deref().filter(|_| matches!(item.kind, ItemKind::Song | ItemKind::Video)) {
            note_hover(ui, v);
        }
    }
    if resp.clicked() {
        out.push(if on_play && item.is_playable() { Action::PlayItem(Box::new(item.clone())) } else { item_action(item) });
    }
    if has_menu(item) {
        resp.context_menu(|ui| item_menu_items(ui, item, rows, out));
        let k = Rect::from_center_size(img.right_top() + vec2(-20.0, 20.0), vec2(30.0, 30.0));
        kebab(ui, k, ui.scope_id().with(("card-menu", &item.title, &item.video_id, &item.browse)), hovered, |ui| {
            item_menu_items(ui, item, rows, out)
        });
    }
}

/// Botão de humor/gênero (faixa colorida à esquerda, como no site).
pub fn category_button(ui: &mut Ui, item: &MediaItem, out: &mut Vec<Action>) {
    let (rect, resp) = ui.allocate_exact_size(vec2(CARD + 24.0, 48.0), Sense::click());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let fill = if resp.hovered() { theme::hover() } else { theme::surface() };
    ui.painter().rect_filled(rect, 6, fill);
    if let Some(argb) = item.color {
        let c = Color32::from_rgb((argb >> 16) as u8, (argb >> 8) as u8, argb as u8);
        ui.painter().rect_filled(Rect::from_min_size(rect.min, vec2(6.0, rect.height())), 3, c);
    }
    text_line(ui, pos2(rect.left() + 18.0, rect.center().y - 9.0), &item.title, theme::font_bold(14.5), theme::text(), rect.width() - 26.0);
    if hover_cursor(resp).clicked() {
        out.push(item_action(item));
    }
}

/// Linha compacta (seções em grade de linhas).
#[allow(clippy::too_many_arguments)]
pub fn list_row(
    ui: &mut Ui,
    item: &MediaItem,
    thumbs: &mut ThumbCache,
    playing: Option<&str>,
    width: f32,
    rows: RowLikes<'_>,
    out: &mut Vec<Action>,
) {
    let (rect, resp) = ui.allocate_exact_size(vec2(width, ROW_H), Sense::click());
    let img = Rect::from_min_size(rect.min + vec2(4.0, 6.0), vec2(48.0, 48.0));
    if !ui.is_rect_visible(rect) {
        prefetch_thumb(ui, thumbs, item.thumbnail.as_deref(), img);
        return;
    }
    if resp.hovered() {
        ui.painter().rect_filled(rect, 4, theme::row_hover());
    }
    let radius = if item.kind == ItemKind::Artist { 24 } else { 3 };
    thumb(ui, thumbs, item.thumbnail.as_deref(), img, radius);
    let is_playing = playing.is_some() && item.video_id.as_deref() == playing;
    if resp.hovered() && item.is_playable() {
        play_overlay(ui, img, radius, false);
    } else if is_playing {
        ui.painter().rect_filled(img, radius, theme::scrim_strong());
        ui.painter().text(img.center(), Align2::CENTER_CENTER, "🔊", theme::font(18.0), theme::on_dark());
    }
    let x = img.right() + 14.0;
    // Músicas/vídeos ganham o polegar de "Gostei" entre o texto e o "⋮".
    let song_id = item.video_id.as_deref().filter(|_| matches!(item.kind, ItemKind::Song | ItemKind::Video));
    let like_w = if song_id.is_some() { likes::BUTTON_W + 4.0 } else { 0.0 };
    let w = rect.right() - x - 40.0 - like_w;
    let color = if is_playing { theme::accent() } else { theme::text() };
    text_line(ui, pos2(x, rect.top() + 11.0), &item.title, theme::font_bold(15.0), color, w);
    text_line(ui, pos2(x, rect.top() + 32.0), &subtitle(item), theme::font(13.0), theme::text_dim(), w);
    let resp = hover_cursor(resp);
    let hovered = resp.hovered();
    if let Some(id) = song_id.filter(|_| hovered) {
        note_hover(ui, id);
    }
    if let Some(id) = song_id {
        let status = rows.status(id, item.like);
        let center = pos2(rect.right() - 40.0 - likes::BUTTON_W / 2.0, rect.center().y);
        let bid = ui.scope_id().with(("row-like", &item.title, id));
        if let Some(status) = likes::row_button(ui, center, bid, status, hovered, rows.logged_in) {
            out.push(Action::SetLike { video_id: id.to_owned(), status });
        }
    }
    if resp.clicked() {
        out.push(item_action(item));
    }
    if has_menu(item) {
        resp.context_menu(|ui| item_menu_items(ui, item, rows, out));
        let k = Rect::from_center_size(pos2(rect.right() - 20.0, rect.center().y), vec2(30.0, 30.0));
        kebab(ui, k, ui.scope_id().with(("row-menu", &item.title, &item.video_id, &item.browse)), hovered, |ui| {
            item_menu_items(ui, item, rows, out)
        });
    }
}

/// "Adicionado por Fulano" (faixas de playlist colaborativa).
pub fn added_by_label(who: &str) -> String {
    format!("Adicionado por {who}")
}

/// Largura do placar de votos (▲ n ▼) nas faixas de playlist colaborativa.
pub const VOTE_W: f32 = 76.0;
pub const VOTE_UP: &str = "Apoiar";
pub const VOTE_DOWN: &str = "Reprovar";

/// Placar de votos com os dois botões (setas vetoriais: a fonte padrão não tem
/// ▲▼ em todos os tamanhos). Devolve `Some(true)` = apoiar, `Some(false)` = reprovar.
pub fn vote_widget(ui: &mut Ui, center: Pos2, id: egui::Id, v: &crate::models::Vote, enabled: bool) -> Option<bool> {
    use crate::models::VoteStatus;
    let mut clicked = None;
    for (up, dx) in [(true, -VOTE_W / 2.0 + 12.0), (false, VOTE_W / 2.0 - 12.0)] {
        let r = Rect::from_center_size(pos2(center.x + dx, center.y), vec2(22.0, 22.0));
        let resp = ui.interact(r, id.with(up), if enabled { Sense::click() } else { Sense::hover() });
        let on = (up && v.status == VoteStatus::Up) || (!up && v.status == VoteStatus::Down);
        let label = if up { VOTE_UP } else { VOTE_DOWN };
        resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, enabled, on, label));
        let color = if on {
            theme::accent()
        } else if resp.hovered() && enabled {
            theme::text()
        } else {
            theme::text_dim()
        };
        if resp.hovered() && enabled {
            ui.painter().circle_filled(r.center(), 11.0, theme::row_hover());
        }
        let c = r.center();
        let (tip, base) = if up { (c.y - 5.0, c.y + 4.0) } else { (c.y + 5.0, c.y - 4.0) };
        let tri = vec![pos2(c.x, tip), pos2(c.x + 6.0, base), pos2(c.x - 6.0, base)];
        if on {
            ui.painter().add(egui::Shape::convex_polygon(tri, color, egui::Stroke::NONE));
        } else {
            ui.painter().add(egui::Shape::closed_line(tri, egui::Stroke::new(1.5_f32, color)));
        }
        let resp = resp.on_hover_text(label);
        if resp.clicked() {
            clicked = Some(up);
        }
    }
    let color = match v.status {
        crate::models::VoteStatus::None => theme::text_dim(),
        _ => theme::accent(),
    };
    ui.painter().text(center, Align2::CENTER_CENTER, v.votes.to_string(), theme::font(13.0), color);
    clicked
}

/// Início da capa (ou do texto, sem capa) a partir da borda da linha: margem + índice.
const ROW_TEXT_X: f32 = 8.0 + 36.0;
const ROW_THUMB_W: f32 = 52.0;
const ROW_MENU_W: f32 = 40.0;
const ROW_DUR_W: f32 = 56.0;
const ROW_LIKE_W: f32 = likes::BUTTON_W + 4.0;
/// Título nunca fica mais estreito que isto enquanto houver o que tirar da linha.
const ROW_MIN_TITLE: f32 = 120.0;
/// Larguras de texto a partir das quais entram a coluna do artista e a do álbum.
const ROW_ARTIST_FROM: f32 = 200.0;
const ROW_ALBUM_FROM: f32 = 360.0;

/// Colunas de uma [`track_row`] (2.0.0). Antes as larguras eram frações fixas do que
/// sobrava: abaixo de ~310 px (painel aberto em 900 px, playlist colaborativa com
/// votos) ficavam **negativas** e o artista era desenhado por cima da capa. Agora, conforme
/// a largura diminui, saem nesta ordem: o álbum, a coluna do artista (vai para baixo do
/// título), a capa e a duração; nenhuma largura é negativa.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RowColumns {
    pub thumb: bool,
    /// Início do texto (a partir da borda esquerda da linha).
    pub text_x: f32,
    pub title_w: f32,
    /// 0 = artista embaixo do título.
    pub artist_w: f32,
    /// 0 = sem coluna do álbum.
    pub album_w: f32,
    /// 0 = sem duração.
    pub dur_w: f32,
}

pub fn row_columns(width: f32, show_thumb: bool, vote: bool) -> RowColumns {
    let vote_w = if vote { VOTE_W + 8.0 } else { 0.0 };
    let room = |thumb: bool, dur_w: f32| width - ROW_TEXT_X - if thumb { ROW_THUMB_W } else { 0.0 } - ROW_MENU_W - dur_w - ROW_LIKE_W - vote_w;
    let mut thumb = show_thumb;
    let mut dur_w = ROW_DUR_W;
    if thumb && room(thumb, dur_w) < ROW_MIN_TITLE {
        thumb = false;
    }
    if room(thumb, dur_w) < ROW_MIN_TITLE {
        dur_w = 0.0;
    }
    let avail = room(thumb, dur_w).max(0.0);
    let (title_w, artist_w, album_w) = if avail >= ROW_ALBUM_FROM {
        let (t, a) = (avail * 0.42, avail * 0.30);
        (t, a, avail - t - a)
    } else if avail >= ROW_ARTIST_FROM {
        (avail * 0.58, avail * 0.42, 0.0)
    } else {
        (avail, 0.0, 0.0)
    };
    RowColumns { thumb, text_x: ROW_TEXT_X + if thumb { ROW_THUMB_W } else { 0.0 }, title_w, artist_w, album_w, dur_w }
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
    rows: RowLikes<'_>,
) -> (Response, Vec<Action>) {
    let mut out = Vec::new();
    let resp = ui.interact(rect, ui.scope_id().with(("track", idx)), Sense::click());
    // v2.1.0: nome da linha para leitores de tela (como na fila).
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, playing, format!("{} — {}", t.title, t.artist)));
    if resp.hovered() || playing {
        ui.painter().rect_filled(rect, 4, if playing { theme::row_active() } else { theme::row_hover() });
    }
    if resp.has_focus() {
        ui.painter().rect_stroke(rect.shrink(1.0), 4, egui::Stroke::new(2.0_f32, theme::accent()), egui::StrokeKind::Inside);
    }
    let cy = rect.center().y;
    let idx_label = if playing { "🔊".to_owned() } else { (idx + 1).to_string() };
    ui.painter().text(pos2(rect.left() + 22.0, cy), Align2::CENTER_CENTER, idx_label, theme::font(13.0), theme::text_dim());
    let c = row_columns(rect.width(), show_thumb, t.vote.is_some());
    let x = rect.left() + c.text_x;
    if c.thumb {
        let img = Rect::from_center_size(pos2(rect.left() + ROW_TEXT_X + 20.0, cy), vec2(40.0, 40.0));
        thumb(ui, thumbs, t.thumbnail.as_deref(), img, 3);
    }
    let color = if playing { theme::accent() } else { theme::text() };
    // Sem coluna do artista (janela estreita): título em cima, artista embaixo.
    let stacked = c.artist_w == 0.0;
    let title_y = if stacked { cy - 17.0 } else { cy - 9.0 };
    text_line(ui, pos2(x, title_y), &t.title, theme::font_bold(14.5), color, c.title_w - 12.0);
    if stacked {
        text_line(ui, pos2(x, cy + 2.0), &t.artist, theme::font(12.0), theme::text_dim(), c.title_w - 12.0);
    } else {
        // Playlist colaborativa: artista na linha de cima, quem adicionou embaixo (como no site).
        let artist_y = if t.added_by.is_some() { cy - 17.0 } else { cy - 9.0 };
        text_line(ui, pos2(x + c.title_w, artist_y), &t.artist, theme::font(14.0), theme::text_dim(), c.artist_w - 12.0);
        if let Some(who) = &t.added_by {
            text_line(ui, pos2(x + c.title_w, cy + 2.0), &added_by_label(who), theme::font(12.0), theme::text_dim(), c.artist_w - 12.0);
        }
    }
    if let Some(a) = t.album.as_ref().filter(|_| c.album_w > 0.0) {
        text_line(ui, pos2(x + c.title_w + c.artist_w, cy - 9.0), a, theme::font(14.0), theme::text_dim(), c.album_w - 12.0);
    }
    let (menu_w, dur_w, like_w) = (ROW_MENU_W, c.dur_w, ROW_LIKE_W);
    if dur_w > 0.0 {
        let dur = t.duration.map(fmt_duration).unwrap_or_default();
        ui.painter().text(pos2(rect.right() - menu_w - 8.0, cy), Align2::RIGHT_CENTER, dur, theme::font(13.0), theme::text_dim());
    }

    // Polegar de "Gostei" antes da duração (cheio se curtida, vazado ao passar o mouse).
    let hovered = resp.hovered();
    if hovered && !playing {
        note_hover(ui, &t.video_id);
    }
    let like_center = pos2(rect.right() - menu_w - dur_w - like_w / 2.0, cy);
    let status = rows.status(&t.video_id, t.like);
    if let Some(status) = likes::row_button(ui, like_center, ui.scope_id().with(("track-like", idx)), status, hovered, rows.logged_in) {
        out.push(Action::SetLike { video_id: t.video_id.clone(), status });
    }
    // Playlist colaborativa: votos (apoiar/reprovar) antes do polegar.
    if let Some(v) = &t.vote {
        let center = pos2(like_center.x - like_w / 2.0 - 4.0 - VOTE_W / 2.0, cy);
        if let Some(up) = vote_widget(ui, center, ui.scope_id().with(("track-vote", idx)), v, rows.logged_in) {
            out.push(Action::Vote { item_id: v.item_id.clone(), up });
        }
    }

    // Botão "⋮" com o mesmo menu do clique direito.
    let menu_rect = Rect::from_center_size(pos2(rect.right() - menu_w / 2.0, cy), vec2(32.0, 32.0));
    kebab(ui, menu_rect, ui.scope_id().with(("track-menu", idx)), hovered, |ui| song_menu_items(ui, t, extra, rows, &mut out));
    resp.context_menu(|ui| song_menu_items(ui, t, extra, rows, &mut out));
    (hover_cursor(resp), out)
}

/// Lista virtualizada: aloca a altura total e desenha só as linhas visíveis.
/// Mesmo princípio de `ScrollArea::show_rows`, mas utilizável dentro de uma
/// rolagem que também tem cabeçalho/seções. Devolve as linhas desenhadas (para
/// [`prefetch_rows`]).
pub fn virtual_rows(ui: &mut Ui, count: usize, row_h: f32, mut row: impl FnMut(&mut Ui, usize, Rect)) -> std::ops::Range<usize> {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(width, row_h * count as f32), Sense::hover());
    let clip = ui.clip_rect();
    if count == 0 || !clip.intersects(rect) {
        return 0..0;
    }
    let first = (((clip.top() - rect.top()) / row_h).floor().max(0.0)) as usize;
    let last = ((((clip.bottom() - rect.top()) / row_h).ceil()) as usize).min(count);
    for i in first..last {
        let r = Rect::from_min_size(pos2(rect.left(), rect.top() + i as f32 * row_h), vec2(width, row_h));
        row(ui, i, r);
    }
    first.min(last)..last
}

/// Linha de chips de filtro. Retorna o `params` do chip clicado.
pub fn chips_row(ui: &mut Ui, chips: &[Chip], selected: Option<&str>) -> Option<Option<String>> {
    let mut clicked = None;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(10.0, 10.0);
        for chip in chips {
            let is_sel = chip.selected || (chip.params.as_deref() == selected && selected.is_some());
            let (fill, text) = if is_sel { (theme::text(), theme::on_light()) } else { (theme::surface(), theme::text()) };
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

/// Seção sem título (os atalhos de Explorar): sem o espaço do cabeçalho (v2.1.3).
fn header_height(sec: &Section) -> f32 {
    if sec.title.is_empty() && sec.strapline.is_none() && sec.more.is_none() { 0.0 } else { HEADER_H }
}

pub fn section_height(sec: &Section, width: f32) -> f32 {
    header_height(sec)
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
    salt: impl std::hash::Hash + std::fmt::Debug + Copy,
    secs: &[Section],
    thumbs: &mut ThumbCache,
    playing: Option<&str>,
    rows: RowLikes<'_>,
    out: &mut Vec<Action>,
) {
    let width = ui.available_width();
    for (si, sec) in secs.iter().enumerate() {
        let h = section_height(sec, width);
        let probe = Rect::from_min_size(ui.cursor().min, vec2(width, h));
        if !ui.is_rect_visible(probe) {
            prefetch_section(ui, thumbs, sec, probe);
            ui.allocate_space(vec2(width, h));
            ui.add_space(SECTION_GAP);
            continue;
        }
        section_header(ui, sec, out);
        match sec.layout {
            SectionLayout::Carousel => carousel(ui, (salt, si), sec, thumbs, playing, rows, out),
            SectionLayout::List => list_grid(ui, (salt, si), sec, thumbs, playing, rows, out),
            SectionLayout::Grid => grid(ui, sec, thumbs, playing, rows, out),
        }
        ui.add_space(SECTION_GAP);
    }
}

fn section_header(ui: &mut Ui, sec: &Section, out: &mut Vec<Action>) {
    if header_height(sec) == 0.0 {
        return;
    }
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), HEADER_H), Sense::hover());
    let mut y = rect.top() + 4.0;
    if let Some(strap) = &sec.strapline {
        text_line(ui, pos2(rect.left(), y), &strap.to_uppercase(), theme::font(12.0), theme::text_dim(), rect.width());
        y += 16.0;
    } else {
        y += 10.0;
    }
    let title_w = rect.width() - if sec.more.is_some() { 110.0 } else { 0.0 };
    text_line(ui, pos2(rect.left(), y), &sec.title, theme::font_bold(24.0), theme::text(), title_w);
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
    salt: impl std::hash::Hash + std::fmt::Debug,
    sec: &Section,
    thumbs: &mut ThumbCache,
    playing: Option<&str>,
    rows: RowLikes<'_>,
    out: &mut Vec<Action>,
) {
    rail(ui, ("carousel", salt), &sec.title, CARD, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 16.0;
            for item in &sec.items {
                card(ui, item, thumbs, playing, rows, out);
            }
        });
    });
}

/// v2.1.3: cor atrás dos carrosséis fora do fundo da página (painel, Tocando agora).
fn backdrop_key() -> egui::Id {
    egui::Id::unique("ytm-rail-backdrop")
}

/// Desenha `add` com `b` como o fundo em que os carrosséis somem nas pontas.
pub fn with_backdrop<R>(ui: &mut Ui, b: Backdrop, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.ctx().data_mut(|d| d.insert_temp(backdrop_key(), b));
    let r = add(ui);
    ui.ctx().data_mut(|d| d.remove_temp::<Backdrop>(backdrop_key()));
    r
}

pub const RAIL_NEXT: &str = "Avançar em";
pub const RAIL_PREV: &str = "Voltar em";

/// v2.1.3: as pontas de uma área rolada na horizontal somem aos poucos no fundo onde há mais
/// conteúdo (`at` = quanto já rolou, de `max`).
pub fn fade_ends(ui: &Ui, area: Rect, at: f32, max: f32) {
    const FADE: f32 = 56.0;
    let backdrop = ui.ctx().data(|d| d.get_temp::<Backdrop>(backdrop_key())).unwrap_or_else(|| Backdrop::flat(theme::bg()));
    for (more, solid, dir) in [(at, area.left(), 1.0), (max - at, area.right(), -1.0)] {
        if more < 2.0 {
            continue;
        }
        // Cresce nos primeiros pontos: a ponta não aparece de repente ao rolar.
        let width = FADE.min(area.width() * 0.2) * (more / FADE).min(1.0);
        fade_mesh(ui, area, |t, s| pos2(solid + dir * width * t, egui::lerp(area.y_range(), s)), &backdrop);
    }
}

/// v2.1.3: idem, no pé de uma lista rolada na vertical sobre a cor `c`.
pub fn fade_bottom(ui: &Ui, area: Rect, height: f32, c: Color32) {
    fade_mesh(ui, area, |t, s| pos2(egui::lerp(area.x_range(), s), area.bottom() - height * t), &Backdrop::flat(c));
}

/// `at(t, s)`: `t` 0 = borda (cor cheia) → 1 = transparente; `s` corre ao longo da borda.
fn fade_mesh(ui: &Ui, area: Rect, at: impl Fn(f32, f32) -> Pos2, backdrop: &Backdrop) {
    const STEPS: u32 = 6;
    let mut m = egui::Mesh::default();
    for k in 0..=STEPS {
        // Três paradas: a cor cheia só na ponta, sem uma faixa visível.
        for (t, a) in [(0.0, 1.0), (0.45, 0.62), (1.0, 0.0)] {
            let p = at(t, k as f32 / STEPS as f32);
            m.colored_vertex(p, backdrop.at(p.y).gamma_multiply(a));
        }
    }
    for k in 0..STEPS {
        for i in 0..2 {
            let a = k * 3 + i;
            m.add_triangle(a, a + 1, a + 3);
            m.add_triangle(a + 1, a + 4, a + 3);
        }
    }
    ui.painter().with_clip_rect(area.intersect(ui.clip_rect())).add(egui::Shape::mesh(m));
}

/// v2.1.3: faixa rolável na horizontal. Onde há mais conteúdo, a ponta some aos poucos no
/// fundo (antes, o card era cortado a seco) e, com o mouse em cima, aparece uma seta que
/// anda quase uma tela. `cover_h`: altura das capas, onde a seta é centralizada.
fn rail(ui: &mut Ui, salt: impl std::hash::Hash + std::fmt::Debug, title: &str, cover_h: f32, add: impl FnOnce(&mut Ui)) {
    let id = ui.scope_id().with(("rail", &salt));
    // Seta clicada: (alvo, onde está). Anda suave até lá; a rolagem à mão no meio manda.
    let going = ui.ctx().data(|d| d.get_temp::<(f32, f32)>(id)).filter(|_| ui.input(|i| i.smooth_scroll_delta == egui::Vec2::ZERO));
    let step = going.map(|(to, at)| {
        let dt = ui.input(|i| i.stable_dt).min(0.1);
        let x = at + (to - at) * (1.0 - (-14.0 * dt).exp());
        if (to - x).abs() < 1.0 { to } else { x }
    });
    let shown = ui
        .scope(|ui| {
            // O esmaecimento do egui (fino e só na cor do painel) sai: o daqui o substitui.
            ui.spacing_mut().scroll.fade.strength = 0.0;
            let mut area = egui::ScrollArea::horizontal()
                .id_salt(salt)
                .auto_shrink([false, true])
                .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded);
            if let Some(x) = step {
                area = area.horizontal_scroll_offset(x);
            }
            area.show(ui, |ui| {
                add(ui);
                ui.add_space(12.0);
            })
        })
        .inner;
    let area = shown.inner_rect;
    let max = shown.content_size.x - area.width();
    if max < 2.0 || !ui.is_rect_visible(area) {
        return;
    }
    let at = shown.state.clamped_offset().x;
    fade_ends(ui, area, at, max);
    let target = going.map(|g| g.0);
    let mut want = None;
    let hovering = ui.rect_contains_pointer(area);
    for next in [false, true] {
        let more = if next { max - at } else { at };
        if more < 2.0 {
            continue;
        }
        let p = ui.painter().with_clip_rect(area.intersect(ui.clip_rect()));
        let c = pos2(if next { area.right() - 24.0 } else { area.left() + 24.0 }, area.top() + cover_h / 2.0);
        let name = format!("{} {title}", if next { RAIL_NEXT } else { RAIL_PREV });
        let r = ui.interact(Rect::from_center_size(c, vec2(36.0, 36.0)), id.with(next), Sense::click());
        r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &name));
        if hovering || r.has_focus() {
            p.circle_filled(c, 18.0, if r.hovered() { theme::hover() } else { theme::surface() });
            p.circle_stroke(c, 18.0, egui::Stroke::new(1.0_f32, theme::separator()));
            let dx = if next { 3.0 } else { -3.0 };
            let s = egui::Stroke::new(2.0_f32, theme::text());
            p.line_segment([pos2(c.x - dx, c.y - 6.0), pos2(c.x + dx, c.y)], s);
            p.line_segment([pos2(c.x + dx, c.y), pos2(c.x - dx, c.y + 6.0)], s);
            focus_ring(ui, &r, c, 18.0);
        }
        if hover_cursor(r).clicked() {
            let page = (area.width() * 0.85).max(120.0);
            want = Some((target.unwrap_or(at) + if next { page } else { -page }).clamp(0.0, max));
        }
    }
    let moving = want.or(target.filter(|t| (t - at).abs() >= 1.0));
    ui.ctx().data_mut(|d| match moving {
        Some(t) => {
            d.insert_temp(id, (t, at));
        }
        None => {
            d.remove::<(f32, f32)>(id);
        }
    });
    if moving.is_some() {
        ui.ctx().request_repaint();
    }
}

fn list_grid(
    ui: &mut Ui,
    salt: impl std::hash::Hash + std::fmt::Debug,
    sec: &Section,
    thumbs: &mut ThumbCache,
    playing: Option<&str>,
    rows: RowLikes<'_>,
    out: &mut Vec<Action>,
) {
    let height = ROWS_PER_COLUMN.min(sec.items.len()) as f32 * ROW_H;
    rail(ui, ("grid", salt), &sec.title, height, |ui| {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 24.0;
            for column in sec.items.chunks(ROWS_PER_COLUMN) {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    for item in column {
                        list_row(ui, item, thumbs, playing, ROW_W, rows, out);
                    }
                });
            }
        });
    });
}

fn grid(ui: &mut Ui, sec: &Section, thumbs: &mut ThumbCache, playing: Option<&str>, rows: RowLikes<'_>, out: &mut Vec<Action>) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(16.0, 16.0);
        for item in &sec.items {
            card(ui, item, thumbs, playing, rows, out);
        }
    });
}

/// Nome acessível padrão dos ícones (quem chama pode trocar com `widget_info`).
fn icon_name(icon: &str) -> &str {
    match icon {
        "⏮" => "Anterior",
        "⏭" => "Próxima",
        "⏸" => "Pausar",
        "▶" => "Reproduzir",
        "☰" => "Menu",
        "←" => "Voltar",
        "→" => "Avançar",
        "✖" => "Fechar",
        "⚙" => "Configurações",
        other => other,
    }
}

/// Ícone clicável redondo.
pub fn icon_button(ui: &mut Ui, icon: &str, size: f32, enabled: bool) -> Response {
    let side = size + 16.0;
    let (rect, resp) = ui.allocate_exact_size(vec2(side, side), if enabled { Sense::click() } else { Sense::hover() });
    // egui 0.37: só widgets com `WidgetInfo` entram na árvore de acessibilidade.
    let name = icon_name(icon).to_owned();
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, &name));
    if enabled && resp.hovered() {
        ui.painter().circle_filled(rect.center(), side / 2.0, theme::icon_hover());
    }
    let color = if enabled { theme::text() } else { theme::disabled() };
    ui.painter().text(rect.center(), Align2::CENTER_CENTER, icon, theme::font(size), color);
    focus_ring(ui, &resp, rect.center(), side / 2.0);
    if enabled {
        hover_cursor(resp)
    } else {
        resp
    }
}

/// v1.8.1: anel de foco do teclado (Tab) nos botões redondos desenhados à mão —
/// o egui só desenha foco nos widgets dele. Cor do texto: visível em todo tema.
pub fn focus_ring(ui: &Ui, resp: &Response, center: Pos2, radius: f32) {
    if resp.has_focus() {
        ui.painter().circle_stroke(center, radius - 1.0, egui::Stroke::new(2.0_f32, theme::text()));
    }
}

/// v1.8.1: Reproduzir/Pausar em destaque — círculo preenchido com a cor do texto
/// e o símbolo em `on_light` (a linguagem do [`pill`] principal: branco no escuro,
/// quase preto no Claro, branco com preto no Alto Contraste). Símbolos vetoriais
/// (centralizados de verdade, sem depender do glifo da fonte). O mouse por cima
/// cresce o círculo ~6% (animação de ~0,08 s do egui, só enquanto muda); pressionado
/// escurece. Nome acessível segue o estado ("Pausar"/"Reproduzir").
pub fn play_button(ui: &mut Ui, playing: bool, diameter: f32, enabled: bool) -> Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(diameter, diameter), if enabled { Sense::click() } else { Sense::hover() });
    let name = if playing { "Pausar" } else { "Reproduzir" };
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, name));
    let grow = ui.ctx().animate_bool_responsive(resp.id.with("grow"), enabled && resp.hovered());
    let r = diameter / 2.0 * (0.94 + 0.06 * grow);
    let fill = match (enabled, resp.is_pointer_button_down_on()) {
        (false, _) => theme::disabled(),
        (true, true) => theme::text().gamma_multiply(0.8),
        (true, false) => theme::text(),
    };
    let c = rect.center();
    let p = ui.painter();
    p.circle_filled(c, r, fill);
    let glyph = theme::on_light();
    let s = diameter * 0.2;
    if playing {
        for dx in [-0.45, 0.45] {
            let bar = Rect::from_center_size(pos2(c.x + dx * s, c.y), vec2(s * 0.5, s * 1.9));
            p.rect_filled(bar, 1, glyph);
        }
    } else {
        // Triângulo levemente à direita: o centro óptico de um "play" fica no baricentro.
        let x = c.x + s * 0.18;
        let tri = vec![pos2(x - s * 0.75, c.y - s), pos2(x + s, c.y), pos2(x - s * 0.75, c.y + s)];
        p.add(egui::Shape::convex_polygon(tri, glyph, egui::Stroke::NONE));
    }
    focus_ring(ui, &resp, c, diameter / 2.0 + 3.0);
    if enabled {
        hover_cursor(resp)
    } else {
        resp
    }
}

/// Botão principal (branco) e secundário (contorno), como no site.
pub fn pill(ui: &mut Ui, label: &str, primary: bool) -> Response {
    let (fill, color, stroke) = if primary {
        (theme::text(), theme::on_light(), egui::Stroke::NONE)
    } else {
        (Color32::TRANSPARENT, theme::text(), egui::Stroke::new(1.0_f32, theme::outline()))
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
        ui.add(egui::Spinner::new().size(36.0).color(theme::text_dim()));
    });
}


/// v2.1.1: moldura única dos modais (antes, os 6 px de um menu suspenso: texto e
/// botões encostavam na borda).
pub const MODAL_MARGIN: egui::Margin = egui::Margin::symmetric(20, 16);

pub fn modal(ctx: &egui::Context, id: &str) -> egui::Modal {
    let frame = egui::Frame::popup(&ctx.global_style()).inner_margin(MODAL_MARGIN).corner_radius(14);
    egui::Modal::new(egui::Id::unique(id)).frame(frame)
}

pub const RETRY: &str = "Tentar novamente";
/// v2.1.1: falha de rede numa tela se resolve sozinha (`YtmApp::retry_failed_page`).
pub const RETRIES_ALONE: &str = "Tento de novo sozinho em instantes.";
pub const SEE_DOWNLOADS: &str = "Ver downloads";

/// Falha ao carregar uma tela. Falha de rede reconhecida (sem internet, gateway
/// 502/504, tempo esgotado, proxy, certificado) ganha título e explicação em
/// português — com a dica de VPN/proxy — no lugar da mensagem técnica; sem rede ou
/// com a rede instável, aponta os downloads (tocam sem internet).
pub fn error_box(ui: &mut Ui, title: &str, err: &str, out: &mut Vec<Action>) {
    use crate::util::net::{self, NetIssue};
    let issue = net::classify(err);
    let offline = matches!(issue, Some(NetIssue::Offline | NetIssue::Gateway | NetIssue::Timeout));
    let (title, detail) = match issue {
        Some(i) => net::describe(i),
        None => (title, err.to_owned()),
    };
    ui.vertical_centered(|ui| {
        ui.add_space(90.0);
        let icon = if issue == Some(NetIssue::Offline) { "📶" } else { "⚠" };
        ui.label(egui::RichText::new(icon).font(theme::font(34.0)).color(theme::text_dim()));
        ui.add_space(8.0);
        ui.label(egui::RichText::new(title).font(theme::font_bold(18.0)));
        ui.add_space(6.0);
        ui.add(egui::Label::new(egui::RichText::new(detail).color(theme::text_dim())).wrap());
        if net::is_transient(err) {
            ui.add_space(4.0);
            ui.label(egui::RichText::new(RETRIES_ALONE).color(theme::text_dim()));
        }
        ui.add_space(14.0);
        ui.horizontal(|ui| {
            let w = if offline { 300.0 } else { 150.0 };
            ui.add_space(((ui.available_width() - w) / 2.0).max(0.0));
            if pill(ui, RETRY, true).clicked() {
                out.push(Action::Retry);
            }
            if offline && pill(ui, SEE_DOWNLOADS, false).clicked() {
                out.push(Action::LibraryTab(crate::models::LibraryTab::Downloads));
            }
        });
    });
}

/// Tela vazia amigável: ícone, título, dica e um botão opcional.
pub fn empty_state(ui: &mut Ui, icon: &str, title: &str, hint: &str, button: Option<(&str, Action)>, out: &mut Vec<Action>) {
    ui.vertical_centered(|ui| {
        ui.add_space(48.0);
        ui.label(egui::RichText::new(icon).font(theme::font(34.0)).color(theme::text_dim()));
        ui.add_space(8.0);
        ui.label(egui::RichText::new(title).font(theme::font_bold(18.0)));
        ui.add_space(4.0);
        ui.add(egui::Label::new(egui::RichText::new(hint).color(theme::text_dim())).wrap());
        if let Some((label, action)) = button {
            ui.add_space(12.0);
            if pill(ui, label, true).clicked() {
                out.push(action);
            }
        }
        ui.add_space(24.0);
    });
}

/// Slider com o preenchimento parando no centro da bolinha. O egui estende o
/// preenchimento pelo `corner_radius` dos widgets inativos (18 px aqui, para os
/// botões-pílula): a barra vermelha passava da bolinha. Dentro do escopo o raio
/// vira o da trilha (≤ raio da bolinha), então a ponta arredondada fica sob ela.
///
/// v2.1.3: bolinha redonda e cheia na cor do texto. O padrão do egui 0.37 é um retângulo em
/// pé, na mesma cor da trilha, que sumia no fundo da barra: sobrava um anel achatado. Trilha
/// e bolinha dividem o `bg_fill`, então o disco é o contorno, grosso até cobrir o centro.
pub fn slider(ui: &mut Ui, s: egui::Slider<'_>) -> Response {
    ui.scope(|ui| {
        ui.spacing_mut().slider_rail_height = 4.0;
        let thick = ui.text_style_height(&egui::TextStyle::Body).max(ui.spacing().interact_size.y);
        let (knob, rail) = (theme::text(), theme::text().gamma_multiply(0.22));
        let w = &mut ui.visuals_mut().widgets;
        w.inactive.corner_radius = egui::CornerRadius::same(2);
        w.inactive.bg_fill = rail;
        for (v, r) in [(&mut w.inactive, KNOB_R), (&mut w.hovered, KNOB_R + 1.0), (&mut w.active, KNOB_R + 1.0)] {
            // O egui traça o contorno por fora do raio: raio quase zero, contorno = a bolinha.
            v.fg_stroke = egui::Stroke::new(r - 0.2, knob);
            v.expansion = 0.2 - thick / 2.5;
        }
        ui.add(s.handle_shape(egui::style::HandleShape::Circle))
    })
    .inner
}

/// Raio da bolinha dos sliders.
const KNOB_R: f32 = 7.0;

/// v2.1.3: botão do mini-player: uma janela com outra menor no canto, desenhada à mão. O
/// glifo "🗕" (minimizar) era só um traço grosso, sem dizer o que fazia.
pub fn mini_button(ui: &mut Ui) -> Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(34.0, 34.0), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Mini-player"));
    if resp.hovered() {
        ui.painter().circle_filled(rect.center(), 17.0, theme::icon_hover());
    }
    let window = Rect::from_center_size(rect.center(), vec2(18.0, 14.0));
    ui.painter().rect_stroke(window, 3, egui::Stroke::new(1.6_f32, theme::text()), egui::StrokeKind::Middle);
    let small = Rect::from_min_max(window.center() + vec2(0.5, 0.5), window.max - vec2(2.2, 2.2));
    ui.painter().rect_filled(small, 1, theme::text());
    focus_ring(ui, &resp, rect.center(), 17.0);
    hover_cursor(resp)
}

/// Interruptor (pílula com bolinha) com nome acessível de caixa de seleção.
pub fn toggle_switch(ui: &mut Ui, on: &mut bool, label: &str) -> Response {
    let (rect, mut resp) = ui.allocate_exact_size(vec2(34.0, 18.0), Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    let t = ui.ctx().animate_bool_responsive(resp.id, *on);
    let track = if *on { theme::accent() } else { theme::progress_track() };
    ui.painter().rect_filled(rect, 9, track);
    let x = egui::lerp(rect.left() + 9.0..=rect.right() - 9.0, t);
    let knob = if *on { theme::on_accent() } else { theme::text() };
    ui.painter().circle_filled(pos2(x, rect.center().y), 7.0, knob);
    let value = *on;
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Switch, true, value, label));
    hover_cursor(resp)
}

/// Espera do cursor parado sobre uma música antes da pré-resolução especulativa.
pub const HOVER_DEBOUNCE: f64 = 0.3;

fn hover_key() -> egui::Id {
    egui::Id::unique("ytm-hover-song")
}

/// Linha/card de música sob o cursor neste frame (lido pelo app no fim do frame).
pub fn note_hover(ui: &Ui, video_id: &str) {
    ui.ctx().data_mut(|d| d.insert_temp(hover_key(), video_id.to_owned()));
}

pub fn take_hover(ctx: &egui::Context) -> Option<String> {
    ctx.data_mut(|d| d.remove_temp::<String>(hover_key()))
}

/// Debounce da pré-resolução no hover: dispara uma vez por música, só depois de
/// [`HOVER_DEBOUNCE`] segundos com o cursor parado nela.
#[derive(Debug, Default)]
pub struct HoverPrewarm {
    id: Option<String>,
    since: f64,
    sent: bool,
}

impl HoverPrewarm {
    /// Devolve (música a pré-resolver agora, segundos até checar de novo).
    pub fn tick(&mut self, hovered: Option<String>, now: f64) -> (Option<String>, Option<f64>) {
        let Some(id) = hovered else {
            *self = Self::default();
            return (None, None);
        };
        if self.id.as_deref() != Some(id.as_str()) {
            *self = Self { id: Some(id), since: now, sent: false };
        }
        if self.sent {
            return (None, None);
        }
        let waited = now - self.since;
        if waited >= HOVER_DEBOUNCE {
            self.sent = true;
            (self.id.clone(), None)
        } else {
            (None, Some(HOVER_DEBOUNCE - waited + 0.01))
        }
    }
}
