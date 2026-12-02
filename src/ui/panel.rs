//! Painel lateral do player com as 3 abas do site: **A seguir**, **Letras** e
//! **Relacionados**. Os dados de letras/relacionados pertencem à faixa atual e
//! são carregados sob demanda (só quando a aba é aberta).

use std::time::Duration;

use eframe::egui::{self, vec2, Align, CursorIcon, Sense, Ui};

use super::actions::Action;
use super::queue::{self, QueueUi};
use super::theme;
use super::thumbs::ThumbCache;
use super::widgets;
use crate::audio::controller::PlayerView;
use crate::models::{Lyrics, Related, WatchInfo};

pub const WIDTH: f32 = 380.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanelTab {
    Queue,
    Lyrics,
    Related,
}

impl PanelTab {
    pub const ALL: [PanelTab; 3] = [PanelTab::Queue, PanelTab::Lyrics, PanelTab::Related];

    pub fn label(self) -> &'static str {
        match self {
            PanelTab::Queue => "A SEGUIR",
            PanelTab::Lyrics => "LETRAS",
            PanelTab::Related => "RELACIONADOS",
        }
    }
}

/// Carregamento assíncrono de um dado do painel.
#[derive(Debug, Clone, Default)]
pub enum Load<T> {
    #[default]
    Idle,
    Loading,
    Ready(T),
    Failed(String),
}

impl<T> Load<T> {
    pub fn is_idle(&self) -> bool {
        matches!(self, Load::Idle)
    }
    pub fn ready(&self) -> Option<&T> {
        match self {
            Load::Ready(v) => Some(v),
            _ => None,
        }
    }
}

pub struct PanelState {
    pub open: bool,
    pub tab: PanelTab,
    /// Faixa a que `info`/`lyrics`/`related` pertencem.
    pub video_id: Option<String>,
    pub info: Load<WatchInfo>,
    pub lyrics: Load<Option<Lyrics>>,
    pub related: Load<Related>,
    pub queue: QueueUi,
    /// Resumo do Song Request para o cartão compacto da aba A seguir.
    pub song_request: Option<super::song_request::Summary>,
    /// Rolagem automática da letra (desliga quando o usuário rola à mão).
    follow: bool,
    last_line: Option<usize>,
    /// v1.6: a tela Tocando agora está aberta (a letra carrega sem a aba Letras).
    pub immersive: bool,
}

impl Default for PanelState {
    fn default() -> Self {
        Self {
            open: false,
            tab: PanelTab::Queue,
            video_id: None,
            info: Load::Idle,
            lyrics: Load::Idle,
            related: Load::Idle,
            queue: QueueUi::default(),
            song_request: None,
            follow: true,
            last_line: None,
            immersive: false,
        }
    }
}

impl PanelState {
    /// Nova faixa: descarta letras/relacionados da anterior.
    pub fn reset_for(&mut self, video_id: Option<String>) {
        self.video_id = video_id;
        self.info = Load::Idle;
        self.lyrics = Load::Idle;
        self.related = Load::Idle;
        self.follow = true;
        self.last_line = None;
    }

    pub fn wants_lyrics(&self) -> bool {
        self.lyrics_visible() && self.lyrics.is_idle() && self.video_id.is_some() && !matches!(self.info, Load::Loading | Load::Idle)
    }

    /// Letra à vista: aba Letras do painel ou a tela Tocando agora (v1.6).
    fn lyrics_visible(&self) -> bool {
        (self.open && self.tab == PanelTab::Lyrics) || self.immersive
    }

    pub fn wants_related(&self) -> bool {
        self.open
            && self.tab == PanelTab::Related
            && self.related.is_idle()
            && self.info.ready().is_some_and(|i| i.related_id.is_some())
    }

    /// Letra sincronizada visível enquanto toca: precisa de frames mais frequentes.
    pub fn animating_lyrics(&self) -> bool {
        self.lyrics_visible() && self.lyrics.ready().is_some_and(|l| l.as_ref().is_some_and(|l| l.synced))
    }
}

#[allow(clippy::too_many_arguments)]
pub fn show(
    ui: &mut Ui,
    st: &mut PanelState,
    view: &PlayerView,
    position: Duration,
    offset_ms: i32,
    thumbs: &mut ThumbCache,
    playing: Option<&str>,
    rows: super::likes::RowLikes<'_>,
    out: &mut Vec<Action>,
) {
    ui.add_space(10.0);
    tabs(ui, st);
    ui.add_space(12.0);
    match st.tab {
        PanelTab::Queue => {
            // Avaliação da faixa atual que o `next` trouxe (`WatchInfo::like_status`).
            let like = st.info.ready().and_then(|i| i.like_status);
            let current = st.video_id.as_deref().zip(like);
            let likes = queue::QueueLikes { rows, current };
            queue::show(ui, view, &mut st.queue, thumbs, st.song_request.as_ref(), likes, out)
        }
        PanelTab::Lyrics => lyrics_tab(ui, st, view, position, offset_ms, out),
        PanelTab::Related => related_tab(ui, st, view, thumbs, playing, out),
    }
}

fn tabs(ui: &mut Ui, st: &mut PanelState) {
    let w = ui.available_width() / PanelTab::ALL.len() as f32;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        for t in PanelTab::ALL {
            let (rect, resp) = ui.allocate_exact_size(vec2(w, 36.0), Sense::click());
            let sel = st.tab == t;
            let color = if sel { theme::text() } else { theme::text_dim() };
            ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, t.label(), theme::font_bold(13.0), color);
            let line = if sel { 2.0 } else { 1.0 };
            let stroke_color = if sel { theme::text() } else { theme::separator() };
            ui.painter().hline(rect.x_range(), rect.bottom() - line / 2.0, egui::Stroke::new(line, stroke_color));
            // Rótulo acessível (testes de UI e leitores de tela).
            let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
            resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, t.label()));
            if resp.clicked() {
                st.tab = t;
            }
        }
    });
}

fn empty(ui: &mut Ui, msg: &str) {
    ui.add_space(24.0);
    ui.vertical_centered(|ui| ui.label(egui::RichText::new(msg).color(theme::text_dim())));
}

fn lyrics_tab(ui: &mut Ui, st: &mut PanelState, view: &PlayerView, position: Duration, offset_ms: i32, out: &mut Vec<Action>) {
    if view.current().is_none() {
        return empty(ui, "Toque uma música para ver a letra");
    }
    let lyrics = match &st.lyrics {
        Load::Idle | Load::Loading => return widgets::spinner_centered(ui, 40.0),
        Load::Failed(e) => return empty(ui, &format!("Não foi possível carregar a letra.\n{e}")),
        Load::Ready(None) => return empty(ui, "Letra indisponível para esta faixa"),
        Load::Ready(Some(l)) => l,
    };
    let active = lyrics.active_line_at(position.as_millis() as u64, offset_ms);
    if lyrics.synced {
        // v1.6: ajuste fino da sincronia (lembrado por faixa).
        super::now_playing::sync_controls(ui, offset_ms, out);
        ui.add_space(4.0);
    }
    if lyrics.synced && !st.follow && ui.button("↻  Acompanhar a letra").clicked() {
        st.follow = true;
        st.last_line = None;
    }
    let font = if lyrics.synced { theme::font_bold(18.0) } else { theme::font(15.0) };
    let area = egui::ScrollArea::vertical().id_salt(("lyrics", st.video_id.as_deref().unwrap_or(""))).auto_shrink([false, false]);
    let out_area = area.show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = if lyrics.synced { 12.0 } else { 4.0 };
        for (i, line) in lyrics.lines.iter().enumerate() {
            let text = if line.text.trim().is_empty() { if lyrics.synced { "♪" } else { " " } } else { line.text.as_str() };
            let color = match active {
                Some(a) if a == i => super::now_playing::active_line_color(),
                _ if lyrics.synced => theme::text_dim(),
                _ => theme::text(),
            };
            let label = egui::Label::new(egui::RichText::new(text).font(font.clone()).color(color)).wrap();
            let resp = if lyrics.synced { ui.add(label.sense(Sense::click())) } else { ui.add(label) };
            if lyrics.synced {
                let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
                if resp.clicked() {
                    if let Some(to) = lyrics.seek_target(i, offset_ms) {
                        out.push(Action::SeekTo(to));
                        st.follow = true;
                    }
                }
                if active == Some(i) && st.follow && st.last_line != Some(i) {
                    resp.scroll_to_me(Some(Align::Center));
                    st.last_line = Some(i);
                }
            }
        }
        ui.add_space(16.0);
        if !lyrics.source.is_empty() {
            ui.label(egui::RichText::new(&lyrics.source).font(theme::font(12.0)).color(theme::text_dim()));
        }
    });
    // Rolagem manual pausa o acompanhamento (como no site).
    let scrolled = ui.input(|i| i.smooth_scroll_delta.y != 0.0);
    if lyrics.synced && scrolled && ui.rect_contains_pointer(out_area.inner_rect) {
        st.follow = false;
    }
}

fn related_tab(
    ui: &mut Ui,
    st: &mut PanelState,
    view: &PlayerView,
    thumbs: &mut ThumbCache,
    playing: Option<&str>,
    out: &mut Vec<Action>,
) {
    if view.current().is_none() {
        return empty(ui, "Toque uma música para ver conteúdo relacionado");
    }
    if st.info.ready().is_some_and(|i| i.related_id.is_none()) {
        return empty(ui, "Nada relacionado a esta faixa");
    }
    let rel = match &st.related {
        Load::Idle | Load::Loading => return widgets::spinner_centered(ui, 40.0),
        Load::Failed(e) => return empty(ui, &format!("Não foi possível carregar.\n{e}")),
        Load::Ready(r) => r,
    };
    egui::ScrollArea::vertical().id_salt(("related", st.video_id.as_deref().unwrap_or(""))).auto_shrink([false, false]).show(
        ui,
        |ui| {
            widgets::sections(ui, "related", &rel.sections, thumbs, playing, super::likes::RowLikes::NONE, out);
            if let Some((title, text)) = &rel.about {
                ui.label(egui::RichText::new(title).font(theme::font_bold(20.0)));
                ui.add_space(6.0);
                ui.label(egui::RichText::new(text).color(theme::text_dim()));
                ui.add_space(16.0);
            }
        },
    );
}

#[cfg(test)]
mod tests {
    //! UI headless: troca de abas, chips da fila e clique em verso sincronizado.
    use super::*;
    use crate::audio::queue::Queue;
    use crate::models::{LyricLine, PlayTarget, QueueChip, Track};
    use egui_kittest::kittest::Queryable;
    use egui_kittest::Harness;

    struct State {
        panel: PanelState,
        view: PlayerView,
        thumbs: Option<ThumbCache>,
        actions: Vec<Action>,
        themed: bool,
    }

    fn view() -> PlayerView {
        let mut q = Queue::default();
        let t = |id: &str| Track { video_id: id.into(), title: format!("Faixa {id}"), artist: "Artista".into(), ..Default::default() };
        q.set(vec![t("aaaaaaaaaaa"), t("bbbbbbbbbbb"), t("ccccccccccc")], Some(0));
        let chip = |l: &str, sel| QueueChip { label: l.into(), target: PlayTarget::default(), selected: sel };
        PlayerView { queue: q, chips: vec![chip("Tudo", true), chip("Descobrir", false)], ..Default::default() }
    }

    fn harness() -> Harness<'static, State> {
        let rt = Box::leak(Box::new(tokio::runtime::Builder::new_current_thread().build().unwrap()));
        let store = std::sync::Arc::new(crate::cache::store::Store::in_memory(1).unwrap());
        let thumbs = ThumbCache::new(reqwest::Client::new(), rt.handle().clone(), store);
        let mut panel = PanelState { open: true, ..Default::default() };
        panel.reset_for(Some("aaaaaaaaaaa".into()));
        let state = State { panel, view: view(), thumbs: Some(thumbs), actions: Vec::new(), themed: false };
        Harness::builder().with_size(vec2(WIDTH, 800.0)).build_ui_state(
            |ui, s: &mut State| {
                let ctx = &ui.ctx().clone();
                if !s.themed {
                    crate::ui::theme::install(ctx);
                    s.themed = true;
                    return;
                }
                egui::CentralPanel::default().show(ui, |ui| {
                    let thumbs = s.thumbs.as_mut().unwrap();
                    show(ui, &mut s.panel, &s.view, Duration::from_millis(6_000), 0, thumbs, None, crate::ui::likes::RowLikes::NONE, &mut s.actions);
                });
            },
            state,
        )
    }

    #[test]
    fn queue_tab_chips_emit_refinement() {
        let mut h = harness();
        h.run();
        h.get_by_label("Descobrir").click_accesskit();
        h.run();
        assert!(h.state().actions.iter().any(|a| matches!(a, Action::QueueChip(1))));
    }

    #[test]
    fn tabs_switch_and_synced_line_seeks() {
        let mut h = harness();
        h.run();
        h.get_by_label("LETRAS").click_accesskit();
        // Letra ainda carregando = spinner (repinta sempre): avança frames à mão.
        h.run_steps(3);
        assert_eq!(h.state().panel.tab, PanelTab::Lyrics);
        let l = |ms, t: &str| LyricLine { start_ms: Some(ms), text: t.into() };
        h.state_mut().panel.info = Load::Ready(WatchInfo::default());
        h.state_mut().panel.lyrics =
            Load::Ready(Some(Lyrics::new(vec![l(1_000, "Primeiro verso"), l(5_000, "Segundo verso"), l(9_000, "Terceiro verso")], "Fonte: teste")));
        h.run();
        h.get_by_label("Terceiro verso").click_accesskit();
        h.run();
        assert!(h.state().actions.iter().any(|a| matches!(a, Action::SeekTo(d) if *d == Duration::from_millis(9_000))));
        h.get_by_label("RELACIONADOS").click_accesskit();
        h.run_steps(3);
        assert_eq!(h.state().panel.tab, PanelTab::Related);
        assert!(h.state().panel.wants_related() || h.state().panel.info.ready().is_some_and(|i| i.related_id.is_none()));
    }
}
