//! Biblioteca sincronizada: Playlists, Músicas curtidas, Álbuns, Artistas e
//! Histórico, com ordenação (Adicionados recentemente, A–Z, Z–A), e as abas
//! locais (servidas do SQLite, disponíveis sem login e sem rede): Estatísticas
//! (mais tocadas, artistas, histórico local pesquisável) e Downloads.

use eframe::egui::{self, vec2, CursorIcon, Ui};

use super::detail::virtual_track_list;
use super::{load_more_sentinel, Ctx};
use crate::models::{plays_label, LibrarySort, LibraryTab, LocalStats, SectionLayout, StatsPeriod};
use crate::ui::actions::Action;
use crate::ui::router::PageState;
use crate::ui::widgets::{self, RowExtra, ROW_H, TRACK_ROW_H};
use crate::ui::theme;

pub const CANCEL_BATCH: &str = "Cancelar lote";
/// v1.7: importação e exportação.
pub const IMPORT_LIST: &str = "Importar lista de músicas";
pub const EXPORT: &str = "Exportar";
pub const EXPORT_ALL: &str = "Exportar para uma pasta";
pub const STATS_TOP_TRACKS: &str = "Mais tocadas";
pub const STATS_TOP_ARTISTS: &str = "Artistas mais ouvidos";
pub const STATS_HISTORY: &str = "Histórico local";
pub const LOADING_HINT: &str = "Atualizando…";

fn tab_chips(ui: &mut Ui, st: &PageState, tab: LibraryTab, cx: &Ctx, out: &mut Vec<Action>) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(10.0, 10.0);
        for t in LibraryTab::ALL {
            if !cx.logged_in && !t.is_local() {
                continue;
            }
            let sel = t == tab;
            let (fill, color) = if sel { (theme::text(), theme::on_light()) } else { (theme::surface(), theme::text()) };
            let btn = egui::Button::new(egui::RichText::new(t.label()).color(color).size(14.0))
                .fill(fill)
                .corner_radius(8)
                .min_size(vec2(0.0, 32.0));
            if ui.add(btn).on_hover_cursor(CursorIcon::PointingHand).clicked() && !sel {
                out.push(Action::LibraryTab(t));
            }
        }
        if tab.sortable() {
            ui.add_space(16.0);
            ui.name_inputs("Ordenar a biblioteca", |ui| {
                egui::ComboBox::from_id_salt("library-sort").selected_text(st.sort.label()).width(210.0).show_ui(ui, |ui| {
                    for s in LibrarySort::ALL {
                        if ui.selectable_label(s == st.sort, s.label()).clicked() && s != st.sort {
                            out.push(Action::LibrarySort(s));
                        }
                    }
                });
            });
        }
        // Troca de ordem/aba consultando a API com a lista antiga ainda na tela.
        if st.loading && st.content.is_some() && tab != LibraryTab::Stats {
            ui.add(egui::Spinner::new().size(16.0).color(theme::text_dim())).on_hover_text(LOADING_HINT);
        }
        if tab == LibraryTab::Playlists {
            ui.add_space(8.0);
            if widgets::pill(ui, "➕  Nova playlist", false).clicked() {
                out.push(Action::OpenCreatePlaylist { video_ids: Vec::new() });
            }
            if widgets::pill(ui, IMPORT_LIST, false).on_hover_text("Cole \"Artista - Música\" ou abra um .csv/.txt e crie uma playlist na conta").clicked() {
                out.push(Action::OpenImportList);
            }
        }
    });
}

fn downloads(ui: &mut Ui, st: &PageState, cx: &mut Ctx, out: &mut Vec<Action>) {
    let status = cx.offline.status();
    let mut line = format!(
        "{:.1} de {:.1} GB usados",
        status.used_bytes as f64 / 1_073_741_824.0,
        status.limit_bytes as f64 / 1_073_741_824.0
    )
    .replace('.', ",");
    if status.batch.is_none() {
        if let Some(a) = &status.active {
            line.push_str(&format!("  •  baixando “{a}” ({} na fila)", status.queued.saturating_sub(status.active_count.max(1))));
        }
    }
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new(line).color(theme::text_dim()));
        if status.active.is_some() && status.batch.is_none() {
            ui.add(egui::Spinner::new().size(14.0).color(theme::text_dim()));
        }
    });
    if let Some(b) = &status.batch {
        ui.add_space(10.0);
        egui::Frame::new().fill(theme::surface()).corner_radius(8).inner_margin(egui::Margin::same(12)).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new().size(16.0).color(theme::text_dim()));
                ui.label(egui::RichText::new(b.label()).font(theme::font_bold(15.0)));
                if let Some(t) = &b.title {
                    ui.label(egui::RichText::new(format!("  •  {t}")).color(theme::text_dim()));
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if widgets::pill(ui, CANCEL_BATCH, false).on_hover_text("Para os downloads que faltam (os já baixados ficam)").clicked() {
                        out.push(Action::CancelOfflineBatch);
                    }
                });
            });
            ui.add_space(6.0);
            ui.add(egui::ProgressBar::new(b.fraction()).desired_height(6.0).fill(theme::accent()));
            if let Some(a) = &status.active {
                let (got, total) = status.active_bytes;
                let bytes = if total > 0 {
                    format!("  ({:.1} de {:.1} MB)", got as f64 / 1_048_576.0, total as f64 / 1_048_576.0).replace('.', ",")
                } else {
                    String::new()
                };
                ui.add_space(4.0);
                ui.add(egui::Label::new(egui::RichText::new(format!("Agora: “{a}”{bytes}")).font(theme::font(13.0)).color(theme::text_dim())).truncate());
            }
        });
    }
    ui.add_space(12.0);
    let Some(p) = st.page() else { return };
    if let Some(pinned) = p.sections.first().filter(|s| !s.items.is_empty()) {
        ui.label(egui::RichText::new("Playlists e álbuns fixados").font(theme::font_bold(20.0)));
        ui.add_space(6.0);
        for item in &pinned.items {
            ui.horizontal(|ui| {
                if ui.link(egui::RichText::new(&item.title).font(theme::font_bold(15.0))).clicked() {
                    if let Some(b) = &item.browse {
                        out.push(Action::Browse(b.clone()));
                    }
                }
                ui.label(egui::RichText::new(&item.subtitle).color(theme::text_dim()));
                let id = item.browse.as_ref().map(|b| b.browse_id.trim_start_matches("VL").to_owned());
                if let Some(id) = id {
                    if ui.small_button("▶ Tocar offline").clicked() {
                        out.push(Action::PlayOffline(id.clone()));
                    }
                    if ui.small_button(EXPORT).on_hover_text("Copia as músicas para uma pasta, com título, artista, álbum e capa embutidos").clicked() {
                        out.push(Action::ExportOffline { playlist_id: Some(id.clone()), title: item.title.clone() });
                    }
                    if ui.small_button("Remover").on_hover_text("Desafixar e apagar as faixas baixadas só por ela").clicked() {
                        out.push(Action::UnpinOffline(id));
                    }
                }
            });
        }
        ui.add_space(16.0);
    }
    if p.tracks.is_empty() {
        widgets::empty_state(
            ui,
            "⬇",
            "Nenhuma música baixada",
            "Use “Baixar” no menu de três pontos de uma faixa ou o botão ⬇ no cabeçalho de álbuns e playlists para ouvir sem internet.",
            Some(("Explorar músicas", Action::Navigate(crate::ui::router::Route::Home))),
            out,
        );
        return;
    }
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new(format!("Músicas ({})", p.tracks.len())).font(theme::font_bold(20.0)));
        ui.add_space(8.0);
        if ui.small_button(EXPORT_ALL).on_hover_text("Copia todas as músicas baixadas para uma pasta, com metadados e capa").clicked() {
            out.push(Action::ExportOffline { playlist_id: None, title: "Músicas offline".into() });
        }
    });
    ui.add_space(6.0);
    virtual_track_list(ui, p, true, cx.playing, RowExtra::Downloaded, None, cx, out);
}

/// "~7 h de música" / "~25 min de música".
fn listened_label(ms: u64) -> String {
    let min = ms / 60_000;
    if min >= 120 {
        format!("~{} h de música", min / 60)
    } else {
        format!("~{min} min de música")
    }
}

/// Aba Estatísticas: período, mais tocadas, artistas e o histórico local.
fn stats(ui: &mut Ui, st: &PageState, cx: &mut Ctx, out: &mut Vec<Action>) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
        for p in StatsPeriod::ALL {
            let sel = st.stats_period == p;
            let (fill, color) = if sel { (theme::text(), theme::on_light()) } else { (theme::surface(), theme::text()) };
            let btn = egui::Button::new(egui::RichText::new(p.label()).color(color).size(13.0)).fill(fill).corner_radius(8).min_size(vec2(0.0, 28.0));
            if ui.add(btn).on_hover_cursor(CursorIcon::PointingHand).clicked() && !sel {
                out.push(Action::StatsPeriod(p));
            }
        }
        // Período novo sendo consultado no SQLite (os números antigos continuam na tela).
        if st.loading && st.stats().is_some() {
            ui.add(egui::Spinner::new().size(16.0).color(theme::text_dim())).on_hover_text(LOADING_HINT);
        }
    });
    ui.add_space(12.0);
    if st.loading && st.stats().is_none() {
        widgets::spinner_centered(ui, 60.0);
        return;
    }
    let Some(s) = st.stats() else { return };
    if s.history.tracks.is_empty() {
        widgets::empty_state(
            ui,
            "📊",
            "Nada tocado ainda",
            "As músicas mais tocadas, os artistas e o histórico local aparecem aqui conforme você ouve — mesmo sem login, offline ou com o histórico da conta pausado.",
            Some(("Explorar músicas", Action::Navigate(crate::ui::router::Route::Home))),
            out,
        );
        return;
    }
    // v2.1.3: escopo próprio: a 1ª mais tocada e a 1ª do histórico tinham o mesmo id (o ⋮ e
    // o polegar de uma respondiam pela outra).
    ui.push_id("stats-tops", |ui| summary_and_tops(ui, s, cx, out));
    ui.add_space(18.0);
    ui.label(egui::RichText::new(STATS_HISTORY).font(theme::font_bold(20.0)));
    ui.label(
        egui::RichText::new(format!(
            "{} neste computador (a mais recente primeiro). Funciona offline e não depende do histórico da conta.",
            match s.history.tracks.len() {
                1 => "1 faixa tocada".to_owned(),
                n => format!("{n} faixas tocadas"),
            }
        ))
        .font(theme::font(12.0))
        .color(theme::text_dim()),
    );
    ui.add_space(6.0);
    virtual_track_list(ui, &s.history, true, cx.playing, RowExtra::None, None, cx, out);
}

fn summary_and_tops(ui: &mut Ui, s: &LocalStats, cx: &mut Ctx, out: &mut Vec<Action>) {
    ui.label(
        egui::RichText::new(format!("{}  •  {}  •  {}", s.period.label(), plays_label(s.plays), listened_label(s.listened_ms)))
            .font(theme::font(14.0))
            .color(theme::text_dim()),
    );
    ui.add_space(10.0);
    ui.label(egui::RichText::new(STATS_TOP_TRACKS).font(theme::font_bold(20.0)));
    ui.add_space(4.0);
    if s.top_tracks.is_empty() {
        ui.label(egui::RichText::new("Nenhuma reprodução neste período.").color(theme::text_dim()));
    }
    // Coluna "álbum" mostra a contagem de reproduções do período.
    let tracks: Vec<crate::models::Track> = s
        .top_tracks
        .iter()
        .map(|t| crate::models::Track { album: Some(plays_label(t.plays as u64)), ..t.track.clone() })
        .collect();
    let width = ui.available_width();
    for (i, t) in tracks.iter().enumerate() {
        let (rect, _) = ui.allocate_exact_size(vec2(width, TRACK_ROW_H), egui::Sense::hover());
        if !ui.is_rect_visible(rect) {
            continue;
        }
        let playing = cx.playing == Some(t.video_id.as_str());
        let rows = super::super::likes::RowLikes::new(cx.likes, cx.logged_in);
        let (resp, mut acts) = widgets::track_row(ui, rect, i, t, cx.thumbs, true, playing, RowExtra::None, rows);
        if resp.double_clicked() || (resp.clicked() && !playing) {
            let list = s.top_tracks.iter().map(|t| t.track.clone()).collect();
            acts.push(Action::PlayTracks { tracks: list, start: i, shuffle: false, playlist_id: None });
        }
        out.extend(acts);
    }
    ui.add_space(14.0);
    ui.label(egui::RichText::new(STATS_TOP_ARTISTS).font(theme::font_bold(20.0)));
    ui.add_space(6.0);
    let cols = if width >= 640.0 { 2 } else { 1 };
    let col_w = (width - 16.0 * (cols as f32 - 1.0)) / cols as f32;
    egui::Grid::new("stats-artists").num_columns(cols).spacing([16.0, 4.0]).show(ui, |ui| {
        for (i, a) in s.top_artists.iter().enumerate() {
            let (rect, resp) = ui.allocate_exact_size(vec2(col_w, 40.0), egui::Sense::click());
            if resp.hovered() {
                ui.painter().rect_filled(rect, 6, theme::row_hover());
            }
            let cy = rect.center().y;
            ui.painter().text(egui::pos2(rect.left() + 18.0, cy), egui::Align2::CENTER_CENTER, (i + 1).to_string(), theme::font_bold(15.0), theme::text_dim());
            widgets::text_line(ui, egui::pos2(rect.left() + 40.0, cy - 9.0), &a.name, theme::font_bold(14.0), theme::text(), col_w - 190.0);
            ui.painter().text(egui::pos2(rect.right() - 10.0, cy), egui::Align2::RIGHT_CENTER, plays_label(a.plays as u64), theme::font(13.0), theme::text_dim());
            let name = a.name.clone();
            resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("{name}, {}", plays_label(a.plays as u64))));
            if resp.on_hover_text("Buscar este artista").on_hover_cursor(CursorIcon::PointingHand).clicked() {
                out.push(Action::Search { query: a.name.clone(), params: None });
            }
            if (i + 1) % cols == 0 {
                ui.end_row();
            }
        }
    });
}

pub fn show(ui: &mut Ui, st: &PageState, tab: LibraryTab, cx: &mut Ctx, out: &mut Vec<Action>) {
    ui.label(egui::RichText::new("Biblioteca").font(theme::font_bold(34.0)));
    ui.add_space(14.0);
    if tab.is_local() {
        tab_chips(ui, st, tab, cx, out);
        ui.add_space(16.0);
        if tab == LibraryTab::Stats {
            stats(ui, st, cx, out);
        } else {
            downloads(ui, st, cx, out);
        }
        return;
    }
    if !cx.logged_in {
        ui.label(egui::RichText::new("Faça login para ver suas playlists, músicas curtidas, álbuns e artistas.").color(theme::text_dim()));
        ui.add_space(12.0);
        if widgets::pill(ui, "Fazer login", true).clicked() {
            out.push(Action::OpenLogin);
        }
        ui.add_space(16.0);
        if widgets::pill(ui, "⬇  Ver downloads", false).clicked() {
            out.push(Action::LibraryTab(LibraryTab::Downloads));
        }
        return;
    }

    tab_chips(ui, st, tab, cx, out);
    ui.add_space(20.0);

    if st.loading {
        widgets::spinner_centered(ui, 60.0);
        return;
    }
    if let Some(err) = &st.error {
        widgets::error_box(ui, "Não foi possível carregar a biblioteca", err, out);
        return;
    }
    let Some(p) = st.page() else { return };

    if !p.tracks.is_empty() {
        // Músicas curtidas (playlist "LM").
        let source = (tab == LibraryTab::LikedSongs).then_some("LM");
        virtual_track_list(ui, p, true, cx.playing, RowExtra::None, source, cx, out);
        load_more_sentinel(ui, p.tracks_continuation.is_some(), st.loading_more, st.more_error.as_deref(), out);
        return;
    }
    if p.sections.iter().all(|s| s.items.is_empty()) {
        let (icon, title, hint) = match tab {
            LibraryTab::Playlists => ("☰", "Nenhuma playlist ainda", "Crie uma pelo menu de três pontos de qualquer música (“Adicionar à playlist” › “Nova playlist”)."),
            LibraryTab::LikedSongs => ("👍", "Nenhuma música curtida", "Toque em 👍 no player ou use a tecla L para curtir o que está tocando."),
            LibraryTab::Albums => ("💿", "Nenhum álbum salvo", "Abra um álbum e use “Salvar na biblioteca”."),
            LibraryTab::Artists => ("👤", "Nenhum artista", "Inscreva-se em artistas para vê-los aqui."),
            LibraryTab::Uploads => ("⬆", "Nenhum envio", "Envie músicas pelo site do YouTube Music (Biblioteca › Envios): elas aparecem aqui e tocam com a sua conta."),
            LibraryTab::History => ("▶", "Histórico vazio", "O que você ouvir aparece aqui (com “Registrar histórico” ligado nas Configurações). O histórico local fica em Estatísticas."),
            LibraryTab::Stats | LibraryTab::Downloads => ("⬇", "Nada por aqui ainda", ""),
        };
        widgets::empty_state(ui, icon, title, hint, None, out);
    }
    for (si, sec) in p.sections.iter().enumerate() {
        if sec.layout == SectionLayout::List {
            if !sec.title.is_empty() {
                ui.label(egui::RichText::new(&sec.title).font(theme::font_bold(20.0)));
                ui.add_space(8.0);
            }
            // Listas verticais (artistas, histórico) virtualizadas.
            let width = ui.available_width();
            let shown = widgets::virtual_rows(ui, sec.items.len(), ROW_H, |ui, i, rect| {
                ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
                    let rows = super::super::likes::RowLikes::new(cx.likes, cx.logged_in);
                    widgets::list_row(ui, &sec.items[i], cx.thumbs, cx.playing, width, rows, out);
                });
            });
            widgets::prefetch_rows(ui, cx.thumbs, shown, sec.items.len(), 48.0, |i| sec.items[i].thumbnail.as_deref());
        } else {
            let rows = super::super::likes::RowLikes::new(cx.likes, cx.logged_in);
            widgets::sections(ui, (st.id, si), std::slice::from_ref(sec), cx.thumbs, cx.playing, rows, out);
        }
        ui.add_space(16.0);
    }
    load_more_sentinel(ui, p.continuation.is_some(), st.loading_more, st.more_error.as_deref(), out);
}
