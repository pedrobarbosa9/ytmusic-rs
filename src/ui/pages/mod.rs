//! Telas. Cada uma desenha a partir do [`PageState`] e emite [`Action`]s.

pub(crate) mod detail;
mod feed;
pub(crate) mod library;
mod search;

use eframe::egui::{self, vec2, Sense, Ui};

use super::actions::Action;
use super::router::{PageState, Route};
use super::theme;
use super::thumbs::ThumbCache;
use super::widgets;
use crate::models::PageKind;

/// Dependências compartilhadas pelas telas durante o desenho.
pub struct Ctx<'a> {
    pub thumbs: &'a mut ThumbCache,
    /// Modo offline (estado de download/fixação nas telas).
    pub offline: &'a crate::offline::Offline,
    /// videoId tocando agora (destaque nas listas).
    pub playing: Option<&'a str>,
    pub logged_in: bool,
    /// Avaliações feitas nesta sessão ("Gostei" nas linhas).
    pub likes: &'a super::likes::Likes,
    /// Ctrl+Shift+F: abre e foca o filtro da lista desta tela.
    pub focus_filter: bool,
}

impl<'a> Ctx<'a> {
    pub fn rows(&self) -> super::likes::RowLikes<'a> {
        super::likes::RowLikes::new(self.likes, self.logged_in)
    }
}

pub fn show(ui: &mut Ui, st: &mut PageState, cx: &mut Ctx, out: &mut Vec<Action>) {
    let mut area = egui::ScrollArea::vertical().id_salt(("page", st.id)).auto_shrink([false, false]);
    if let Some(y) = st.scroll_to.take() {
        area = area.vertical_scroll_offset(y);
    }
    let page_id = st.id;
    area.show(ui, |ui| {
        // 2.0.0: o conteúdo da `ScrollArea` não herda o id dela; sem este escopo, todo
        // estado de widget guardado pelo `scope_id` (filtro e ordenação da lista, ⋮ do
        // cabeçalho, rolagem dos carrosséis) era o mesmo em todas as páginas: entrar em
        // outro álbum herdava o filtro aberto do anterior e o mostrava vazio.
        ui.push_id(("page-content", page_id), |ui| show_content(ui, st, cx, out));
    });
}

fn show_content(ui: &mut Ui, st: &mut PageState, cx: &mut Ctx, out: &mut Vec<Action>) {
    ui.add_space(20.0);
    if let Route::Library(tab) = st.route {
        library::show(ui, st, tab, cx, out);
    } else if st.content.is_none() {
        if st.loading {
            widgets::spinner_centered(ui, 120.0);
        } else if let Some(err) = &st.error {
            widgets::error_box(ui, "Não foi possível carregar esta página", err, out);
        }
    } else if let Some(s) = st.search() {
        let Route::Search { query, params } = &st.route else { return };
        search::show(ui, query, params.as_deref(), s, (st.loading_more, st.more_error.as_deref()), cx, out);
    } else if let Some(p) = st.page() {
        match p.kind {
            PageKind::Feed => feed::show(ui, st, p, cx, out),
            PageKind::Artist => detail::artist(ui, st, p, cx, out),
            PageKind::Album | PageKind::Playlist => detail::collection(ui, st, p, cx, out),
        }
    }
    ui.add_space(24.0);
}

/// Sentinela de rolagem infinita: pede mais conteúdo quando entra na tela.
/// v2.1.1: depois de uma falha (`failed`), não insiste sozinha: mostra o motivo e o botão.
pub fn load_more_sentinel(ui: &mut Ui, has_more: bool, loading_more: bool, failed: Option<&str>, out: &mut Vec<Action>) {
    if !has_more && !loading_more {
        return;
    }
    if let Some(err) = failed.filter(|_| !loading_more) {
        ui.add_space(10.0);
        ui.vertical_centered(|ui| {
            let text = format!("Não foi possível carregar mais: {}", crate::util::net::friendly(err));
            ui.add(egui::Label::new(egui::RichText::new(text).font(theme::font(14.0)).color(theme::text_dim())).wrap());
            ui.add_space(6.0);
            if widgets::pill(ui, widgets::RETRY, false).clicked() {
                out.push(Action::LoadMore);
            }
        });
        ui.add_space(10.0);
        return;
    }
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 48.0), Sense::hover());
    if loading_more {
        ui.put(rect, egui::Spinner::new().size(22.0).color(theme::text_dim()));
    } else if ui.is_rect_visible(rect) {
        out.push(Action::LoadMore);
    }
}
