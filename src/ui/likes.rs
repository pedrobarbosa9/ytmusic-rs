//! "Gostei" nas listas: estado da sessão e o polegar desenhado nas linhas.
//!
//! As linhas trazem a avaliação que o InnerTube mandou quando a página carregou
//! (`MediaItem::like`/`Track::like`). Toda avaliação feita nesta sessão (barra do
//! player, linha de lista, atalho global, bandeja) entra em [`Likes`] na hora do
//! clique e vence o valor da linha, então todas as telas abertas mudam juntas sem
//! recarregar. Se a API recusar, o valor anterior volta ([`Likes::restore`]).

use std::collections::HashMap;

use eframe::egui::{self, pos2, vec2, Pos2, Rect, Sense, Stroke, Ui};

use super::theme;
use crate::models::LikeStatus;

/// Avaliações lembradas na sessão (cada entrada ~40 bytes; ao estourar, recomeça).
pub const MAX_ENTRIES: usize = 4096;

/// Avaliações feitas nesta sessão, por videoId.
#[derive(Debug, Default)]
pub struct Likes {
    map: HashMap<String, LikeStatus>,
}

impl Likes {
    /// Avaliação a exibir: a da sessão, senão a que veio na linha.
    pub fn effective(&self, video_id: &str, row: Option<LikeStatus>) -> Option<LikeStatus> {
        self.map.get(video_id).copied().or(row)
    }

    /// Valor da sessão (para desfazer se a API falhar).
    pub fn session(&self, video_id: &str) -> Option<LikeStatus> {
        self.map.get(video_id).copied()
    }

    pub fn set(&mut self, video_id: &str, status: LikeStatus) {
        if self.map.len() >= MAX_ENTRIES && !self.map.contains_key(video_id) {
            self.map.clear();
        }
        self.map.insert(video_id.to_owned(), status);
    }

    /// Desfaz uma avaliação recusada pela API (`prev` = valor da sessão antes do clique).
    pub fn restore(&mut self, video_id: &str, prev: Option<LikeStatus>) {
        match prev {
            Some(s) => {
                self.map.insert(video_id.to_owned(), s);
            }
            None => {
                self.map.remove(video_id);
            }
        }
    }

    /// Outra conta/sessão: nada do que foi avaliado vale mais.
    pub fn clear(&mut self) {
        self.map.clear();
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.map.len()
    }
}

/// O que as linhas precisam para desenhar o polegar.
#[derive(Clone, Copy)]
pub struct RowLikes<'a> {
    pub likes: Option<&'a Likes>,
    /// Logado: mostra o polegar vazado ao passar o mouse e aceita clique.
    pub logged_in: bool,
}

impl<'a> RowLikes<'a> {
    /// Sem estado da sessão (telas de teste, painel lateral sem conta).
    pub const NONE: RowLikes<'static> = RowLikes { likes: None, logged_in: false };

    pub fn new(likes: &'a Likes, logged_in: bool) -> Self {
        Self { likes: Some(likes), logged_in }
    }

    pub fn status(&self, video_id: &str, row: Option<LikeStatus>) -> Option<LikeStatus> {
        match self.likes {
            Some(l) => l.effective(video_id, row),
            None => row,
        }
    }
}

/// Rótulo acessível/dica do botão.
pub fn label(liked: bool) -> &'static str {
    if liked {
        "Remover Gostei"
    } else {
        "Gostei"
    }
}

/// Próxima avaliação ao clicar no polegar.
pub fn toggled(current: Option<LikeStatus>) -> LikeStatus {
    if current == Some(LikeStatus::Like) {
        LikeStatus::Indifferent
    } else {
        LikeStatus::Like
    }
}

/// Largura reservada para o polegar nas linhas.
pub const BUTTON_W: f32 = 30.0;

/// Polegar da linha centrado em `center`. Curtida: polegar cheio sempre visível;
/// não curtida: polegar vazado só com o mouse sobre a linha (e logado). Devolve a
/// nova avaliação quando clicado.
pub fn row_button(
    ui: &mut Ui,
    center: Pos2,
    id: egui::Id,
    status: Option<LikeStatus>,
    row_hovered: bool,
    logged_in: bool,
) -> Option<LikeStatus> {
    let liked = status == Some(LikeStatus::Like);
    let rect = Rect::from_center_size(center, vec2(BUTTON_W, BUTTON_W));
    let show_outline = logged_in && (row_hovered || ui.rect_contains_pointer(rect));
    if !liked && !show_outline {
        return None;
    }
    let sense = if logged_in { Sense::click() } else { Sense::hover() };
    let resp = ui.interact(rect, id, sense);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, logged_in, label(liked)));
    if logged_in && resp.hovered() {
        ui.painter().circle_filled(center, BUTTON_W / 2.0, theme::icon_hover());
    }
    let size = 17.0;
    if liked {
        paint_thumb(ui.painter(), center, size, true, theme::text());
    } else {
        paint_thumb(ui.painter(), center, size, false, theme::text_dim());
    }
    let resp = resp.on_hover_text(label(liked));
    if logged_in {
        let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
        if resp.clicked() {
            return Some(toggled(status));
        }
    }
    None
}

/// Contorno da mão (caixa 24×24, mesmo desenho do ícone `thumb_up` do site).
const HAND: [(f32, f32); 12] = [
    (7.0, 9.2),
    (14.2, 1.9),
    (15.3, 3.0),
    (15.6, 4.1),
    (14.7, 8.0),
    (21.0, 8.0),
    (23.0, 10.0),
    (23.0, 12.0),
    (19.9, 19.6),
    (18.0, 21.0),
    (9.0, 21.0),
    (7.0, 19.0),
];
/// A mesma mão em duas partes convexas (o tesselador do egui só enche convexos).
const THUMB: [(f32, f32); 6] = [(7.0, 9.2), (14.2, 1.9), (15.3, 3.0), (15.6, 4.1), (14.4, 9.6), (7.0, 9.6)];
const PALM: [(f32, f32); 8] =
    [(7.0, 8.6), (21.0, 8.0), (23.0, 10.0), (23.0, 12.0), (19.9, 19.6), (18.0, 21.0), (9.0, 21.0), (7.0, 19.0)];

/// Polegar para cima vetorial (sem depender de glifo: a fonte padrão não tem um cheio).
pub fn paint_thumb(p: &egui::Painter, center: Pos2, size: f32, filled: bool, color: egui::Color32) {
    let s = size / 24.0;
    let at = |(x, y): (f32, f32)| pos2(center.x + (x - 12.0) * s, center.y + (y - 11.5) * s);
    let cuff = Rect::from_min_max(at((1.0, 9.0)), at((5.0, 21.0)));
    if filled {
        p.rect_filled(cuff, 1.0, color);
        p.add(egui::Shape::convex_polygon(THUMB.iter().copied().map(at).collect(), color, Stroke::NONE));
        p.add(egui::Shape::convex_polygon(PALM.iter().copied().map(at).collect(), color, Stroke::NONE));
    } else {
        let stroke = Stroke::new(1.4_f32, color);
        p.rect_stroke(cuff, 1.0, stroke, egui::StrokeKind::Inside);
        p.add(egui::Shape::closed_line(HAND.iter().copied().map(at).collect(), stroke));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_value_wins_over_row_and_restores() {
        let mut l = Likes::default();
        assert_eq!(l.effective("a", Some(LikeStatus::Like)), Some(LikeStatus::Like));
        l.set("a", LikeStatus::Indifferent);
        assert_eq!(l.effective("a", Some(LikeStatus::Like)), Some(LikeStatus::Indifferent));
        assert_eq!(l.effective("b", None), None);
        // API recusou: volta ao valor da linha.
        l.restore("a", None);
        assert_eq!(l.effective("a", Some(LikeStatus::Like)), Some(LikeStatus::Like));
        l.set("a", LikeStatus::Like);
        let prev = l.session("a");
        l.set("a", LikeStatus::Dislike);
        l.restore("a", prev);
        assert_eq!(l.session("a"), Some(LikeStatus::Like));
        l.clear();
        assert_eq!(l.len(), 0);
    }

    #[test]
    fn toggle_and_cap() {
        assert_eq!(toggled(Some(LikeStatus::Like)), LikeStatus::Indifferent);
        assert_eq!(toggled(Some(LikeStatus::Dislike)), LikeStatus::Like);
        assert_eq!(toggled(None), LikeStatus::Like);
        let mut l = Likes::default();
        for i in 0..MAX_ENTRIES + 10 {
            l.set(&format!("v{i}"), LikeStatus::Like);
        }
        assert!(l.len() <= MAX_ENTRIES);
        assert_eq!(l.session(&format!("v{}", MAX_ENTRIES + 9)), Some(LikeStatus::Like));
    }

    #[test]
    fn row_view_without_session_uses_row() {
        assert_eq!(RowLikes::NONE.status("x", Some(LikeStatus::Like)), Some(LikeStatus::Like));
        let mut l = Likes::default();
        l.set("x", LikeStatus::Indifferent);
        assert_eq!(RowLikes::new(&l, true).status("x", Some(LikeStatus::Like)), Some(LikeStatus::Indifferent));
    }
}
