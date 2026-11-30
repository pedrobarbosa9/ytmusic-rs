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
    let banner_h = (width * 225.0 / 540.0).clamp(220.0, 360.0);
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
    load_more_sentinel(ui, p.tracks_continuation.is_some(), st.loading_more, out);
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

/// Barra "Filtrar" + "Ordenar por" acima da lista. Devolve os índices a exibir.
fn filter_bar(ui: &mut Ui, tracks: &[crate::models::Track], focus: bool) -> std::sync::Arc<Vec<usize>> {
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
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        if f.open {
            let edit = ui.name_inputs("Filtrar a lista", |ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut f.query)
                        .id(id.with("edit"))
                        .hint_text(FILTER_HINT)
                        .margin(egui::vec2(8.0, 7.0))
                        .desired_width(300.0)
                        .char_limit(80),
                )
            });
            if focus {
                edit.request_focus();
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
    order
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
    let order = if tracks.len() > 1 { filter_bar(ui, tracks, cx.focus_filter) } else { std::sync::Arc::new((0..tracks.len()).collect()) };
    cx.focus_filter = false;
    let identity = order.len() == tracks.len() && order.iter().enumerate().all(|(k, &i)| k == i);
    widgets::virtual_rows(ui, order.len(), TRACK_ROW_H, |ui, k, rect| {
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

fn collection_header(ui: &mut Ui, p: &Page, h: &PageHeader, browse: Option<BrowseTarget>, cx: &mut Ctx, out: &mut Vec<Action>) {
    let width = ui.available_width();
    let cover = 240.0_f32.min(width * 0.3);
    let (rect, _) = ui.allocate_exact_size(vec2(width, cover.max(200.0)), Sense::hover());
    let img = Rect::from_min_size(rect.min, vec2(cover, cover));
    thumb(ui, cx.thumbs, h.thumbnail.as_deref(), img, 8);

    let x = img.right() + 28.0;
    let w = rect.right() - x;
    let mut y = rect.top() + 4.0;
    y = text_line(ui, pos2(x, y), &h.title, theme::font_bold(32.0), theme::text(), w).bottom() + 8.0;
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
    for line in [&h.subtitle, &h.second_subtitle] {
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

    // Botões de ação, alinhados à base da capa.
    let buttons = Rect::from_min_size(pos2(x, img.bottom() - 40.0), vec2(w, 40.0));
    // Filho solto: uma linha de botões mais larga que a janela é cortada aqui em vez de
    // alargar a página inteira (as durações das faixas ficavam fora da tela em 900 px).
    let mut bui = ui.new_child(egui::UiBuilder::new().max_rect(buttons));
    bui.set_clip_rect(buttons.expand(6.0).intersect(ui.clip_rect()));
    {
        let ui = &mut bui;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            if !p.tracks.is_empty() {
                let source = h.library_playlist_id.clone();
                if widgets::pill(ui, "▶  Reproduzir", true).clicked() {
                    out.push(Action::PlayTracks { tracks: p.tracks.clone(), start: 0, shuffle: false, playlist_id: source.clone() });
                }
                if widgets::pill(ui, "🔀  Aleatório", false).clicked() {
                    out.push(Action::PlayTracks { tracks: p.tracks.clone(), start: 0, shuffle: true, playlist_id: source });
                }
            } else if let Some(t) = &h.play {
                if widgets::pill(ui, "▶  Reproduzir", true).clicked() {
                    out.push(Action::PlayTarget(t.clone()));
                }
            }
            if let Some(t) = &h.radio {
                if widgets::pill(ui, "📻  Iniciar rádio", false).clicked() {
                    out.push(Action::PlayTarget(t.clone()));
                }
            }
            // Modo offline: fixa a playlist/álbum inteiro no disco.
            if let (Some(pid), Some(browse)) = (&h.library_playlist_id, &browse) {
                if cx.offline.is_pinned(pid) {
                    if widgets::pill(ui, "📌  Offline", false).on_hover_text("Remover dos downloads").clicked() {
                        out.push(Action::UnpinOffline(pid.clone()));
                    }
                } else if (!p.tracks.is_empty() || p.tracks_continuation.is_some())
                    && widgets::pill(ui, "⬇  Baixar", false).on_hover_text("Fixar para ouvir offline").clicked()
                {
                    out.push(Action::PinOffline { playlist_id: pid.clone(), title: h.title.clone(), browse: browse.clone() });
                }
            }
            if let Some(pid) = &h.library_playlist_id {
                if h.owned && h.collaborative && widgets::pill(ui, COLLAB_MANAGE, false).on_hover_text("Convidar e gerenciar colaboradores no site").clicked() {
                    out.push(Action::ManageCollaboration(pid.clone()));
                }
                if h.owned {
                    if widgets::pill(ui, "✏  Editar", false).clicked() {
                        out.push(Action::OpenEditPlaylist {
                            playlist_id: pid.clone(),
                            title: h.title.clone(),
                            description: h.description.clone().unwrap_or_default(),
                        });
                    }
                    if widgets::pill(ui, "🗑  Excluir", false).clicked() {
                        out.push(Action::OpenDeletePlaylist { playlist_id: pid.clone(), title: h.title.clone() });
                    }
                } else if cx.logged_in && pid != "LM" {
                    let saved = h.in_library.unwrap_or(false);
                    let label = if saved { "✔  Na biblioteca" } else { "➕  Salvar na biblioteca" };
                    if widgets::pill(ui, label, false)
                        .on_hover_text(if saved { "Remover da biblioteca" } else { "Salvar na biblioteca" })
                        .clicked()
                    {
                        out.push(Action::SetInLibrary { playlist_id: pid.clone(), saved: !saved });
                    }
                }
            }
        });
    }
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
