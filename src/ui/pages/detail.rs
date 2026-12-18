//! Páginas de detalhe: artista, álbum e playlist.

use eframe::egui::{self, pos2, vec2, Align2, Color32, CursorIcon, Rect, Sense, Ui};

use super::{load_more_sentinel, Ctx};
use crate::models::{BrowseTarget, Page, PageHeader, PageKind};
use crate::ui::actions::Action;
use crate::ui::router::{PageState, Route};
use crate::ui::thumbs::Shape;
use crate::ui::widgets::{self, text_line, thumb, thumb_shaped, RowExtra, TRACK_ROW_H};
use crate::ui::theme;

/// Parágrafo com no máximo `rows` linhas e reticências.
fn paragraph(ui: &mut Ui, text: &str, rows: usize, width: f32) {
    let mut job = egui::text::LayoutJob::single_section(
        text.to_owned(),
        egui::TextFormat::simple(theme::font(14.0), theme::text_dim()),
    );
    job.wrap = egui::text::TextWrapping {
        max_width: width,
        max_rows: rows,
        break_anywhere: false,
        overflow_character: Some('…'),
    };
    let galley = ui.ctx().fonts_mut(|f| f.layout_job(job));
    let (rect, resp) = ui.allocate_exact_size(galley.size(), Sense::hover());
    ui.painter().galley(rect.min, galley, theme::text_dim());
    resp.on_hover_text(text);
}

pub fn artist(ui: &mut Ui, st: &PageState, p: &Page, cx: &mut Ctx, out: &mut Vec<Action>) {
    let Some(h) = &p.header else { return };
    let width = ui.available_width();
    // Banner largo com o nome por cima (como no site).
    // v2.1.0: nunca mais que ~45% da área visível: em 1280×720 as Top músicas (e o "Mais")
    // já aparecem sem rolar.
    let banner_h = (width * 225.0 / 540.0).min(ui.clip_rect().height() * 0.45).clamp(200.0, 360.0);
    let (banner, _) = ui.allocate_exact_size(vec2(width, banner_h), Sense::hover());
    if ui.is_rect_visible(banner) {
        thumb_shaped(ui, cx.thumbs, h.thumbnail.as_deref(), banner, 8, Shape::Banner);
        let shade = Rect::from_min_max(pos2(banner.left(), banner.bottom() - 140.0), banner.max);
        let mesh = gradient(shade, Color32::TRANSPARENT, theme::banner_shade());
        ui.painter().add(mesh);
        text_line(ui, pos2(banner.left() + 24.0, banner.bottom() - 74.0), &h.title, theme::font_bold(46.0), theme::text(), width - 48.0);
        if !h.subtitle.is_empty() {
            text_line(ui, pos2(banner.left() + 26.0, banner.bottom() - 22.0), &h.subtitle, theme::font(14.0), theme::text_dim(), width);
        }
    }
    ui.add_space(16.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        if let Some(t) = &h.shuffle {
            if widgets::pill(ui, "🔀  Aleatório", true).clicked() {
                out.push(Action::PlayTarget(t.clone()));
            }
        }
        if let Some(t) = &h.radio {
            if widgets::pill(ui, "📻  Iniciar rádio", false).clicked() {
                out.push(Action::PlayTarget(t.clone()));
            }
        }
        if let Some(ch) = &h.channel_id {
            let subscribed = h.subscribed.unwrap_or(false);
            let count = h.subscribers.as_deref().unwrap_or("");
            let label = if subscribed { format!("Inscrito  {count}") } else { format!("Inscrever-se  {count}") };
            let resp = ui.add_enabled(cx.logged_in, |ui: &mut Ui| widgets::pill(ui, &label, false));
            if resp.on_disabled_hover_text("Faça login para se inscrever").clicked() {
                out.push(Action::SetSubscribed { channel_id: ch.clone(), subscribed: !subscribed });
            }
        }
    });
    if let Some(d) = &h.description {
        ui.add_space(12.0);
        paragraph(ui, d, 3, width.min(900.0));
    }
    ui.add_space(24.0);
    let rows = cx.rows();
    widgets::sections(ui, st.id, &p.sections, cx.thumbs, cx.playing, rows, out);
}

/// Mesh com degradê vertical.
fn gradient(rect: Rect, top: Color32, bottom: Color32) -> egui::Shape {
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(rect.left_top(), top);
    mesh.colored_vertex(rect.right_top(), top);
    mesh.colored_vertex(rect.left_bottom(), bottom);
    mesh.colored_vertex(rect.right_bottom(), bottom);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(1, 2, 3);
    egui::Shape::mesh(mesh)
}

pub fn collection(ui: &mut Ui, st: &PageState, p: &Page, cx: &mut Ctx, out: &mut Vec<Action>) {
    if let Some(h) = &p.header {
        let browse = match &st.route {
            Route::Browse(t) => Some(t.clone()),
            _ => None,
        };
        collection_header(ui, p, h, browse, cx, out);
    }
    ui.add_space(20.0);

    let owned = p.header.as_ref().filter(|h| h.owned).and_then(|h| h.library_playlist_id.clone());
    let source = p.header.as_ref().and_then(|h| h.library_playlist_id.clone());
    let show_thumbs = p.kind == PageKind::Playlist;
    let playing = cx.playing;
    let extra = owned.as_deref().map_or(RowExtra::None, RowExtra::OwnedPlaylist);
    virtual_track_list(ui, p, show_thumbs, playing, extra, source.as_deref(), cx, out);
    load_more_sentinel(ui, p.tracks_continuation.is_some(), st.loading_more, st.more_error.as_deref(), out);
    if !p.sections.is_empty() {
        ui.add_space(32.0);
        let rows = cx.rows();
        widgets::sections(ui, st.id, &p.sections, cx.thumbs, cx.playing, rows, out);
    }
}

/// Ordenação local de uma lista de faixas.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TrackSort {
    #[default]
    Original,
    Title,
    Artist,
    Duration,
    AddedBy,
}

impl TrackSort {
    pub const ALL: [TrackSort; 5] = [TrackSort::Original, TrackSort::Title, TrackSort::Artist, TrackSort::Duration, TrackSort::AddedBy];

    pub fn label(self) -> &'static str {
        match self {
            TrackSort::Original => "Ordem original",
            TrackSort::Title => "Título",
            TrackSort::Artist => "Artista",
            TrackSort::Duration => "Duração",
            TrackSort::AddedBy => "Adicionado por",
        }
    }
}

/// (consulta, ordem, impressão digital da lista) → índices exibidos.
type FilterCache = (String, TrackSort, (usize, u64), std::sync::Arc<Vec<usize>>);

/// Filtro instantâneo + ordenação (memória do egui, um por tela).
#[derive(Clone, Default)]
pub struct TrackFilter {
    pub open: bool,
    pub query: String,
    pub sort: TrackSort,
    cache: Option<FilterCache>,
}

pub const FILTER_BUTTON: &str = "🔍  Filtrar";
pub const FILTER_HINT: &str = "Filtrar por título, artista, álbum ou quem adicionou";
/// Dica do campo aberto (Enter toca o primeiro resultado).
pub const FILTER_HINT_ENTER: &str = "Filtrar (Enter toca o 1º resultado)";

/// Minúsculas e sem acento (busca "acao" acha "Ação").
pub fn fold(s: &str) -> String {
    s.chars()
        .flat_map(char::to_lowercase)
        .map(|c| match c {
            'á' | 'à' | 'â' | 'ã' | 'ä' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'í' | 'ì' | 'î' | 'ï' => 'i',
            'ó' | 'ò' | 'ô' | 'õ' | 'ö' => 'o',
            'ú' | 'ù' | 'û' | 'ü' => 'u',
            'ç' => 'c',
            'ñ' => 'n',
            c => c,
        })
        .collect()
}

/// Índices de `tracks` exibidos para `query`/`sort` (estável: empates mantêm a ordem original).
pub fn filtered_order(tracks: &[crate::models::Track], query: &str, sort: TrackSort) -> Vec<usize> {
    let terms: Vec<String> = fold(query).split_whitespace().map(str::to_owned).collect();
    let mut idx: Vec<usize> = (0..tracks.len())
        .filter(|&i| {
            if terms.is_empty() {
                return true;
            }
            let t = &tracks[i];
            let hay = fold(&format!(
                "{} {} {} {}",
                t.title,
                t.artist,
                t.album.as_deref().unwrap_or(""),
                t.added_by.as_deref().unwrap_or("")
            ));
            terms.iter().all(|w| hay.contains(w.as_str()))
        })
        .collect();
    let key = |i: &usize| -> (String, u64) {
        let t = &tracks[*i];
        match sort {
            TrackSort::Original => (String::new(), 0),
            TrackSort::Title => (fold(&t.title), 0),
            TrackSort::Artist => (fold(&t.artist), 0),
            TrackSort::Duration => (String::new(), t.duration.map_or(u64::MAX, |d| d.as_millis() as u64)),
            // Sem autor vai para o fim.
            TrackSort::AddedBy => (t.added_by.as_deref().map_or_else(|| "\u{10FFFF}".to_owned(), fold), 0),
        }
    };
    if sort != TrackSort::Original {
        idx.sort_by_cached_key(key);
    }
    idx
}

fn fingerprint(tracks: &[crate::models::Track]) -> (usize, u64) {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    tracks.first().map(|t| &t.video_id).hash(&mut h);
    tracks.last().map(|t| &t.video_id).hash(&mut h);
    (tracks.len(), h.finish())
}

/// Barra "Filtrar" + "Ordenar por" acima da lista. Devolve os índices a exibir e
/// se o usuário apertou Enter no filtro (tocar o primeiro resultado).
fn filter_bar(ui: &mut Ui, tracks: &[crate::models::Track], focus: bool) -> (std::sync::Arc<Vec<usize>>, bool) {
    let mut enter = false;
    let id = ui.scope_id().with("track-filter");
    let mut f: TrackFilter = ui.data_mut(|d| d.get_temp(id)).unwrap_or_default();
    if focus {
        f.open = true;
    }
    // `--shots`: filtro preenchido pelo roteiro de capturas.
    if let Some(q) = ui.ctx().data(|d| d.get_temp::<String>(egui::Id::unique(crate::ui::app::SHOTS_FILTER))) {
        if !f.open {
            f.open = true;
            f.query = q;
            f.sort = TrackSort::Duration;
        }
    }
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        if f.open {
            // v1.7.1: `name_inputs` pula campo com `hint_text` (o egui trata o
            // placeholder como nome, mas o AccessKit não o expõe como rótulo).
            let edit = ui
                .add(
                    egui::TextEdit::singleline(&mut f.query)
                        .id(id.with("edit"))
                        .hint_text(FILTER_HINT_ENTER)
                        .margin(egui::vec2(8.0, 7.0))
                        .desired_width((ui.available_width() - 40.0).clamp(120.0, 300.0))
                        .char_limit(80),
                )
                .accessible_name("Filtrar a lista");
            let edit = edit.on_hover_text(FILTER_HINT);
            if focus {
                edit.request_focus();
            }
            // Linha única: o Enter tira o foco do campo no mesmo quadro.
            if edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) && !f.query.trim().is_empty() {
                enter = true;
            }
            if edit.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                f.open = false;
                f.query.clear();
            }
            if !f.query.is_empty() && widgets::icon_button(ui, "✖", 13.0, true).on_hover_text("Limpar filtro").clicked() {
                f.query.clear();
            }
        } else if widgets::pill(ui, FILTER_BUTTON, false).on_hover_text("Filtrar esta lista (Ctrl+Shift+F)").clicked() {
            f.open = true;
            ui.memory_mut(|m| m.request_focus(id.with("edit")));
        }
        let sort_label = ui.label(egui::RichText::new("Ordenar por").font(theme::font(13.0)).color(theme::text_dim())).id;
        ui.label_inputs_by(sort_label, |ui| egui::ComboBox::from_id_salt(id.with("sort")).selected_text(f.sort.label()).show_ui(ui, |ui| {
            for s in TrackSort::ALL {
                if s == TrackSort::AddedBy && tracks.iter().all(|t| t.added_by.is_none()) {
                    continue;
                }
                ui.selectable_value(&mut f.sort, s, s.label());
            }
        }));
    });
    let fp = fingerprint(tracks);
    let order = match &f.cache {
        Some((q, s, p, o)) if *q == f.query && *s == f.sort && *p == fp => o.clone(),
        _ => {
            let o = std::sync::Arc::new(filtered_order(tracks, &f.query, f.sort));
            f.cache = Some((f.query.clone(), f.sort, fp, o.clone()));
            o
        }
    };
    if !f.query.trim().is_empty() {
        let n = order.len();
        let msg = match n {
            0 => "Nenhuma faixa com esse filtro".to_owned(),
            1 => "1 faixa".to_owned(),
            n => format!("{n} faixas"),
        };
        ui.label(egui::RichText::new(msg).font(theme::font(12.0)).color(theme::text_dim()));
    }
    ui.data_mut(|d| d.insert_temp(id, f));
    ui.add_space(6.0);
    (order, enter)
}

/// Lista de faixas virtualizada (O(linhas visíveis), mesmo com milhares de faixas),
/// com filtro instantâneo e ordenação local. `source`: playlist de origem (automix
/// ao fim da lista; só na ordem original e sem filtro).
#[allow(clippy::too_many_arguments)]
pub fn virtual_track_list(
    ui: &mut Ui,
    p: &Page,
    show_thumbs: bool,
    playing: Option<&str>,
    extra: RowExtra<'_>,
    source: Option<&str>,
    cx: &mut Ctx,
    out: &mut Vec<Action>,
) {
    let tracks = &p.tracks;
    let (order, enter) =
        if tracks.len() > 1 { filter_bar(ui, tracks, cx.focus_filter) } else { (std::sync::Arc::new((0..tracks.len()).collect()), false) };
    cx.focus_filter = false;
    let identity = order.len() == tracks.len() && order.iter().enumerate().all(|(k, &i)| k == i);
    // Enter no filtro: toca o primeiro resultado com o restante filtrado em seguida.
    if enter && !order.is_empty() {
        out.push(Action::PlayTracks { tracks: order.iter().map(|&j| tracks[j].clone()).collect(), start: 0, shuffle: false, playlist_id: None });
    }
    #[cfg(test)]
    ui.ctx().data_mut(|d| d.insert_temp(egui::Id::unique(TEST_LIST_WIDTH), (ui.available_width(), ui.clip_rect().width())));
    let shown = widgets::virtual_rows(ui, order.len(), TRACK_ROW_H, |ui, k, rect| {
        let i = order[k];
        let t = &tracks[i];
        let is_playing = playing == Some(t.video_id.as_str());
        let rows = super::super::likes::RowLikes::new(cx.likes, cx.logged_in);
        let (resp, mut acts) = widgets::track_row(ui, rect, k, t, cx.thumbs, show_thumbs, is_playing, extra, rows);
        if resp.double_clicked() || (resp.clicked() && !is_playing) {
            // Filtrada/ordenada: toca exatamente o que está na tela, nessa ordem.
            let (list, start, origin) = if identity {
                (tracks.clone(), i, source.map(str::to_owned))
            } else {
                (order.iter().map(|&j| tracks[j].clone()).collect(), k, None)
            };
            acts.push(Action::PlayTracks { tracks: list, start, shuffle: false, playlist_id: origin });
        }
        out.extend(acts);
    });
    if show_thumbs {
        widgets::prefetch_rows(ui, cx.thumbs, shown, order.len(), 40.0, |k| tracks[order[k]].thumbnail.as_deref());
    }
}

pub const COLLAB_MANAGE: &str = "👥  Gerenciar colaboração";

/// "Playlist colaborativa • 4 colaboradores" (contando quem adicionou as faixas carregadas).
pub fn collab_badge(h: &PageHeader, p: &Page) -> String {
    let mut names: Vec<&str> = p.tracks.iter().filter_map(|t| t.added_by.as_deref()).collect();
    names.sort_unstable();
    names.dedup();
    let n = names.len().max(h.collaborators);
    match n {
        0 | 1 => "👥  Playlist colaborativa".to_owned(),
        n => format!("👥  Playlist colaborativa  •  {n} colaboradores"),
    }
}

const HEADER_GAP: f32 = 10.0;
const HEADER_MORE_W: f32 = 36.0;

/// Botão do cabeçalho de álbum/playlist (desenhado como pílula ou item do ⋮).
pub struct HeaderButton {
    pub label: String,
    pub primary: bool,
    pub hover: Option<&'static str>,
    pub action: Action,
}

/// Botões do cabeçalho na ordem de prioridade (os primeiros ficam visíveis).
pub fn header_buttons(p: &Page, h: &PageHeader, browse: Option<BrowseTarget>, cx: &Ctx) -> Vec<HeaderButton> {
    let mut v = Vec::new();
    let mut add = |label: &str, primary: bool, hover: Option<&'static str>, action: Action| {
        v.push(HeaderButton { label: label.to_owned(), primary, hover, action });
    };
    if !p.tracks.is_empty() {
        let source = h.library_playlist_id.clone();
        add("▶  Reproduzir", true, None, Action::PlayTracks { tracks: p.tracks.clone(), start: 0, shuffle: false, playlist_id: source.clone() });
        add("🔀  Aleatório", false, None, Action::PlayTracks { tracks: p.tracks.clone(), start: 0, shuffle: true, playlist_id: source });
    } else if let Some(t) = &h.play {
        add("▶  Reproduzir", true, None, Action::PlayTarget(t.clone()));
    }
    if let Some(t) = &h.radio {
        add("📻  Iniciar rádio", false, None, Action::PlayTarget(t.clone()));
    }
    // Modo offline: fixa a playlist/álbum inteiro no disco.
    if let (Some(pid), Some(browse)) = (&h.library_playlist_id, browse) {
        if cx.offline.is_pinned(pid) {
            add("📌  Offline", false, Some("Remover dos downloads"), Action::UnpinOffline(pid.clone()));
        } else if !p.tracks.is_empty() || p.tracks_continuation.is_some() {
            add("⬇  Baixar", false, Some("Fixar para ouvir offline"), Action::PinOffline { playlist_id: pid.clone(), title: h.title.clone(), browse });
        }
    }
    if let Some(pid) = &h.library_playlist_id {
        if h.owned && h.collaborative {
            add(COLLAB_MANAGE, false, Some("Convidar e gerenciar colaboradores no site"), Action::ManageCollaboration(pid.clone()));
        }
        if h.owned {
            add(
                "✏  Editar",
                false,
                None,
                Action::OpenEditPlaylist { playlist_id: pid.clone(), title: h.title.clone(), description: h.description.clone().unwrap_or_default() },
            );
            add("🗑  Excluir", false, None, Action::OpenDeletePlaylist { playlist_id: pid.clone(), title: h.title.clone() });
        } else if cx.logged_in && pid != "LM" && !h.generated {
            let saved = h.in_library.unwrap_or(false);
            let (label, hover) = if saved { ("✔  Na biblioteca", "Remover da biblioteca") } else { ("➕  Salvar na biblioteca", "Salvar na biblioteca") };
            add(label, false, Some(hover), Action::SetInLibrary { playlist_id: pid.clone(), saved: !saved });
        }
    }
    v
}

/// Largura de uma pílula (`widgets::pill`): texto em 15 pt + preenchimento do botão.
fn pill_width(ui: &Ui, label: &str) -> f32 {
    let text = ui.fonts_mut(|f| f.layout_no_wrap(label.to_owned(), egui::FontId::proportional(15.0), theme::text()).size().x);
    text + 2.0 * ui.spacing().button_padding.x
}

/// Quantos botões cabem em `width` (todos, ou os primeiros + o ⋮; ao menos um).
fn fitting_buttons(ui: &Ui, btns: &[HeaderButton], width: f32) -> usize {
    let widths: Vec<f32> = btns.iter().map(|b| pill_width(ui, &b.label)).collect();
    fit_count(&widths, width)
}

pub fn fit_count(widths: &[f32], width: f32) -> usize {
    let total: f32 = widths.iter().sum::<f32>() + HEADER_GAP * widths.len().saturating_sub(1) as f32;
    if total <= width {
        return widths.len();
    }
    let mut used = HEADER_MORE_W;
    let mut k = 0;
    for w in widths {
        if used + w + HEADER_GAP > width {
            break;
        }
        used += w + HEADER_GAP;
        k += 1;
    }
    k.max(1).min(widths.len())
}

/// Testes de layout: (fim do texto, topo dos botões, topo pela regra antiga — base da
/// capa, largura usada, largura visível) do último cabeçalho desenhado.
#[cfg(test)]
pub const TEST_HEADER_LAYOUT: &str = "test-header-layout";
/// Testes de layout: (largura das linhas da lista, largura visível).
#[cfg(test)]
pub const TEST_LIST_WIDTH: &str = "test-list-width";

/// Título da coleção: 34 pt numa linha; sem espaço (janela estreita com o painel aberto),
/// 20 pt em até duas, em vez de "Músic…".
fn title(ui: &Ui, pos: egui::Pos2, text: &str, w: f32) -> Rect {
    let layout = |size: f32, rows: usize| {
        let mut job = egui::text::LayoutJob::simple(text.to_owned(), theme::font_bold(size), theme::text(), w);
        job.wrap.max_rows = rows;
        job.wrap.overflow_character = Some('…');
        ui.ctx().fonts_mut(|f| f.layout_job(job))
    };
    let mut g = layout(32.0, 1);
    if g.elided {
        g = layout(if w >= 320.0 { 24.0 } else { 20.0 }, 2);
    }
    let r = Rect::from_min_size(pos, g.size());
    ui.painter().galley(pos, g, theme::text());
    r
}

fn collection_header(ui: &mut Ui, p: &Page, h: &PageHeader, browse: Option<BrowseTarget>, cx: &mut Ctx, out: &mut Vec<Action>) {
    let width = ui.available_width();
    let cover = 240.0_f32.min(width * 0.3);
    // 2.0.0: a altura só é reservada no fim, depois de saber onde o texto termina.
    let top = ui.cursor().min;
    let img = Rect::from_min_size(top, vec2(cover, cover));
    thumb(ui, cx.thumbs, h.thumbnail.as_deref(), img, 8);

    let x = img.right() + 28.0;
    let right = top.x + width;
    let w = right - x;
    let mut y = top.y + 4.0;
    y = title(ui, pos2(x, y), &h.title, w).bottom() + 8.0;
    if let Some(artist) = &h.strapline {
        let r = text_line(ui, pos2(x, y), artist, theme::font_bold(16.0), theme::text(), w);
        if let Some(target) = &h.strapline_target {
            let resp = ui.interact(r, ui.scope_id().with("strapline"), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
            if resp.hovered() {
                ui.painter().line_segment([r.left_bottom(), r.right_bottom()], (1.0_f32, theme::text()));
            }
            if resp.clicked() {
                out.push(Action::Browse(target.clone()));
            }
        }
        y = r.bottom() + 6.0;
    }
    if h.collaborative {
        y = text_line(ui, pos2(x, y), &collab_badge(h, p), theme::font_bold(13.0), theme::accent(), w).bottom() + 6.0;
    }
    // v2.1.0: lista do "Mais" (gerada, sem contagem própria): quantas já chegaram.
    let counted = match (p.tracks.len(), p.tracks_continuation.is_some()) {
        (n, more) if h.generated && h.second_subtitle.is_empty() && n > 0 => format!("{n}{} músicas", if more { "+" } else { "" }),
        _ => h.second_subtitle.clone(),
    };
    for line in [&h.subtitle, &counted] {
        if !line.is_empty() {
            y = text_line(ui, pos2(x, y), line, theme::font(14.0), theme::text_dim(), w).bottom() + 4.0;
        }
    }
    if let Some(d) = &h.description {
        // Só as linhas que cabem acima dos botões (janela estreita: títulos quebram
        // e a descrição invadia a linha de botões).
        let room = img.bottom() - 40.0 - 8.0 - (y + 4.0);
        let rows = ((room / 19.0).floor() as usize).min(2);
        if rows > 0 {
            let mut child = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_size(pos2(x, y + 4.0), vec2(w.min(720.0), room))));
            paragraph(&mut child, d, rows, w.min(720.0));
        }
    }

    // Botões de ação, alinhados à base da capa — ou logo abaixo do texto, quando ele
    // passa dela (2.0.0: com o painel aberto em 900 px a capa encolhia até ~100 px e os
    // botões caíam em cima do artista, do selo colaborativo e dos subtítulos). Em janela
    // estreita os que não cabem vão para um ⋮ no fim da linha.
    // 2.0.0: se nem o 1º botão + ⋮ cabem à direita da capa (painel aberto na janela
    // mínima), a linha de botões vai para baixo da capa, com a largura toda.
    let btns = header_buttons(p, h, browse, cx);
    let first_w = btns.first().map_or(0.0, |b| pill_width(ui, &b.label));
    let below = btns.len() > 1 && w < first_w + HEADER_GAP + HEADER_MORE_W;
    let buttons = if below {
        Rect::from_min_size(pos2(top.x, img.bottom().max(y) + 12.0), vec2(width, 40.0))
    } else {
        Rect::from_min_size(pos2(x, (img.bottom() - 40.0).max(y + 4.0)), vec2(w, 40.0))
    };
    let rect = Rect::from_min_max(top, pos2(right, buttons.bottom().max(img.bottom())));
    ui.allocate_rect(rect, Sense::hover());
    #[cfg(test)]
    ui.ctx().data_mut(|d| d.insert_temp(egui::Id::unique(TEST_HEADER_LAYOUT), (y, buttons.top(), img.bottom() - 40.0, width, ui.clip_rect().width())));
    let fit = fitting_buttons(ui, &btns, buttons.width());
    let mut bui = ui.new_child(egui::UiBuilder::new().max_rect(buttons));
    bui.set_clip_rect(buttons.expand(6.0).intersect(ui.clip_rect()));
    bui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = HEADER_GAP;
        for b in &btns[..fit] {
            let mut resp = widgets::pill(ui, &b.label, b.primary);
            if let Some(t) = b.hover {
                resp = resp.on_hover_text(t);
            }
            if resp.clicked() {
                out.push(b.action.clone());
            }
        }
        if fit < btns.len() {
            let (r, _) = ui.allocate_exact_size(vec2(HEADER_MORE_W, 36.0), Sense::hover());
            ui.painter().circle_stroke(r.center(), 17.5, (1.0_f32, theme::outline()));
            widgets::kebab(ui, r, ui.scope_id().with("header-more"), true, |ui| {
                for b in &btns[fit..] {
                    if ui.button(egui::RichText::new(&b.label).font(theme::font(14.0))).clicked() {
                        out.push(b.action.clone());
                        widgets::close_menus(ui);
                    }
                }
            });
        }
    });
    if p.tracks.is_empty() && p.tracks_continuation.is_none() {
        ui.add_space(12.0);
        ui.painter().text(
            pos2(rect.left(), rect.bottom() + 12.0),
            Align2::LEFT_TOP,
            "Nenhuma faixa",
            theme::font(14.0),
            theme::text_dim(),
        );
    }
}
