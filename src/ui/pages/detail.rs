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
    let galley = ui.fonts(|f| f.layout_job(job));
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

/// Lista de faixas virtualizada (O(linhas visíveis), mesmo com milhares de faixas).
/// `source`: playlist de origem (automix ao fim da lista).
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
    widgets::virtual_rows(ui, tracks.len(), TRACK_ROW_H, |ui, i, rect| {
        let t = &tracks[i];
        let is_playing = playing == Some(t.video_id.as_str());
        let rows = super::super::likes::RowLikes::new(cx.likes, cx.logged_in);
        let (resp, mut acts) = widgets::track_row(ui, rect, i, t, cx.thumbs, show_thumbs, is_playing, extra, rows);
        if resp.double_clicked() || (resp.clicked() && !is_playing) {
            acts.push(Action::PlayTracks {
                tracks: tracks.clone(),
                start: i,
                shuffle: false,
                playlist_id: source.map(str::to_owned),
            });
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
            let resp = ui.interact(r, ui.id().with("strapline"), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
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
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_size(pos2(x, y + 4.0), vec2(w.min(720.0), 60.0))));
        paragraph(&mut child, d, 2, w.min(720.0));
    }

    // Botões de ação, alinhados à base da capa.
    let buttons = Rect::from_min_size(pos2(x, img.bottom() - 40.0), vec2(w, 40.0));
    ui.scope_builder(egui::UiBuilder::new().max_rect(buttons), |ui| {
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
