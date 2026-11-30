//! Biblioteca sincronizada: Playlists, Músicas curtidas, Álbuns, Artistas e
//! Histórico, com ordenação (Adicionados recentemente, A–Z, Z–A), e a aba
//! Downloads (modo offline, servida do SQLite local e disponível sem login).

use eframe::egui::{self, vec2, CursorIcon, Ui};

use super::detail::virtual_track_list;
use super::{load_more_sentinel, Ctx};
use crate::models::{LibrarySort, LibraryTab, SectionLayout};
use crate::ui::actions::Action;
use crate::ui::router::PageState;
use crate::ui::widgets::{self, RowExtra, ROW_H};
use crate::ui::theme;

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
            egui::ComboBox::from_id_salt("library-sort").selected_text(st.sort.label()).width(210.0).show_ui(ui, |ui| {
                for s in LibrarySort::ALL {
                    if ui.selectable_label(s == st.sort, s.label()).clicked() && s != st.sort {
                        out.push(Action::LibrarySort(s));
                    }
                }
            });
        }
        if tab == LibraryTab::Playlists {
            ui.add_space(8.0);
            if widgets::pill(ui, "➕  Nova playlist", false).clicked() {
                out.push(Action::OpenCreatePlaylist { video_ids: Vec::new() });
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
    );
    if let Some(a) = &status.active {
        line.push_str(&format!("  •  baixando “{a}” ({} na fila)", status.queued.saturating_sub(1)));
    }
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new(line).color(theme::text_dim()));
        if status.active.is_some() {
            ui.add(egui::Spinner::new().size(14.0).color(theme::text_dim()));
        }
    });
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
    ui.label(egui::RichText::new(format!("Músicas ({})", p.tracks.len())).font(theme::font_bold(20.0)));
    ui.add_space(6.0);
    virtual_track_list(ui, p, true, cx.playing, RowExtra::Downloaded, None, cx, out);
}

pub fn show(ui: &mut Ui, st: &PageState, tab: LibraryTab, cx: &mut Ctx, out: &mut Vec<Action>) {
    ui.label(egui::RichText::new("Biblioteca").font(theme::font_bold(34.0)));
    ui.add_space(14.0);
    if tab.is_local() {
        tab_chips(ui, st, tab, cx, out);
        ui.add_space(16.0);
        downloads(ui, st, cx, out);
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
        load_more_sentinel(ui, p.tracks_continuation.is_some(), st.loading_more, out);
        return;
    }
    if p.sections.iter().all(|s| s.items.is_empty()) {
        let (icon, title, hint) = match tab {
            LibraryTab::Playlists => ("☰", "Nenhuma playlist ainda", "Crie uma pelo menu de três pontos de qualquer música (“Adicionar à playlist” › “Nova playlist”)."),
            LibraryTab::LikedSongs => ("👍", "Nenhuma música curtida", "Toque em 👍 no player ou use a tecla L para curtir o que está tocando."),
            LibraryTab::Albums => ("💿", "Nenhum álbum salvo", "Abra um álbum e use “Salvar na biblioteca”."),
            LibraryTab::Artists => ("👤", "Nenhum artista", "Inscreva-se em artistas para vê-los aqui."),
            LibraryTab::History => ("▶", "Histórico vazio", "O que você ouvir aparece aqui (com “Registrar histórico” ligado nas Configurações)."),
            LibraryTab::Downloads => ("⬇", "Nada por aqui ainda", ""),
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
            widgets::virtual_rows(ui, sec.items.len(), ROW_H, |ui, i, rect| {
                ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
                    let rows = super::super::likes::RowLikes::new(cx.likes, cx.logged_in);
                    widgets::list_row(ui, &sec.items[i], cx.thumbs, cx.playing, width, rows, out);
                });
            });
        } else {
            let rows = super::super::likes::RowLikes::new(cx.likes, cx.logged_in);
            widgets::sections(ui, (st.id, si), std::slice::from_ref(sec), cx.thumbs, cx.playing, rows, out);
        }
        ui.add_space(16.0);
    }
    load_more_sentinel(ui, p.continuation.is_some(), st.loading_more, out);
}
