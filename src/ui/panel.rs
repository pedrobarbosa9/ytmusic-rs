//! Painel lateral do player com as 3 abas do site: **A seguir**, **Letras** e
//! **Relacionados**. Os dados de letras/relacionados pertencem à faixa atual e
//! são carregados sob demanda (só quando a aba é aberta).

use std::time::Duration;

use eframe::egui::{self, vec2, CursorIcon, Sense, Ui};

use super::actions::Action;
use super::lyrics_view::{self, Alts, Backdrop, Follow, Prefs, Tools, Verses};
use super::queue::{self, QueueUi};
use super::theme;
use super::thumbs::ThumbCache;
use super::widgets;
use crate::audio::controller::PlayerView;
use crate::models::{Lyrics, LyricsStyle, Related, WatchInfo};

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
            PanelTab::Lyrics => "LETRA",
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
    /// v2.1.0: romanização e tradução da letra (pedidas só com o botão ligado).
    pub alts: Alts,
    /// Rolagem automática da letra (desliga quando o usuário rola à mão).
    follow: Follow,
    /// v1.6: a letra está à vista na tela Tocando agora (carrega sem a aba do painel).
    pub immersive: bool,
    /// v2.1.2: idem para os relacionados.
    pub immersive_related: bool,
    /// v2.1.1: letra, relacionados ou o `next` falharam por causa da rede: quando
    /// tentar de novo (só com a aba à vista) e quantas vezes já tentou nesta faixa.
    pub retry_at: Option<std::time::Instant>,
    pub retries: u32,
    /// O `next` da faixa falhou (as abas oficiais são desconhecidas, não ausentes).
    pub info_failed: bool,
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
            alts: Alts::default(),
            follow: Follow::default(),
            immersive: false,
            immersive_related: false,
            retry_at: None,
            retries: 0,
            info_failed: false,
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
        self.alts = Alts::default();
        self.follow.resume();
        self.retry_at = None;
        self.retries = 0;
        self.info_failed = false;
    }

    /// v2.1.1: uma parte do painel falhou com `err`. De rede, marca uma nova tentativa
    /// (10 s, 30 s, depois a cada minuto); de outro tipo, fica como está.
    pub fn failed(&mut self, err: &str) {
        const DELAYS: [u64; 3] = [10, 30, 60];
        if self.retry_at.is_none() && (crate::util::net::is_transient(err) || err == crate::api::lyrics::FETCH_FAILED) {
            let wait = DELAYS[(self.retries as usize).min(DELAYS.len() - 1)];
            self.retry_at = Some(std::time::Instant::now() + Duration::from_secs(wait));
            self.retries += 1;
        }
    }

    /// Chegou a hora (com a aba à vista)? As partes que falharam voltam a `Idle`.
    /// `true` = o `next` da faixa também precisa ser pedido de novo.
    pub fn retry_due(&mut self) -> bool {
        let visible = self.lyrics_visible() || self.related_visible();
        if !visible || !self.retry_at.is_some_and(|at| std::time::Instant::now() >= at) {
            return false;
        }
        self.retry_at = None;
        if matches!(self.lyrics, Load::Failed(_)) {
            self.lyrics = Load::Idle;
        }
        if matches!(self.related, Load::Failed(_)) {
            self.related = Load::Idle;
        }
        std::mem::take(&mut self.info_failed)
    }

    pub fn wants_lyrics(&self) -> bool {
        self.lyrics_visible() && self.lyrics.is_idle() && self.video_id.is_some() && !matches!(self.info, Load::Loading | Load::Idle)
    }

    /// Letra à vista: aba Letras do painel ou a tela Tocando agora (v1.6).
    pub fn lyrics_visible(&self) -> bool {
        (self.open && self.tab == PanelTab::Lyrics) || self.immersive
    }

    fn related_visible(&self) -> bool {
        (self.open && self.tab == PanelTab::Related) || self.immersive_related
    }

    pub fn wants_related(&self) -> bool {
        self.related_visible()
            && self.related.is_idle()
            && self.info.ready().is_some_and(|i| i.related_id.is_some())
    }

    /// Letra sincronizada à vista tocando: quanto falta para o próximo quadro. Com tempo
    /// por palavra o destaque anda sem parar (~30 fps), e nos estilos que preenchem a linha
    /// (v2.1.3) até ela acabar; senão, só no próximo verso.
    pub fn lyrics_wake(&self, position: Duration, offset_ms: i32, speed: f32, style: LyricsStyle) -> Option<Duration> {
        let l = self.lyrics.ready()?.as_ref().filter(|l| l.synced && self.lyrics_visible())?;
        let pos = position.as_millis() as i64 - offset_ms as i64;
        if let Some(i) = l.active_line_at(position.as_millis() as u64, offset_ms) {
            let by_word = l.words.get(i).is_some_and(|w| !w.is_empty());
            let filling = style.fills_line() && !l.lines[i].text.trim().is_empty() && l.line_progress(i, pos.max(0) as u64) < 1.0;
            if by_word || filling {
                return Some(Duration::from_millis(33));
            }
        }
        let next = l.lines.iter().filter_map(|l| l.start_ms).find(|s| *s as i64 > pos)?;
        let wait = (next as i64 - pos) as f32 / speed.max(0.1);
        Some(Duration::from_millis((wait.ceil() as u64).max(16)))
    }
}

#[allow(clippy::too_many_arguments)]
pub fn show(
    ui: &mut Ui,
    st: &mut PanelState,
    view: &PlayerView,
    position: Duration,
    offset_ms: i32,
    prefs: Prefs,
    thumbs: &mut ThumbCache,
    playing: Option<&str>,
    rows: super::likes::RowLikes<'_>,
    out: &mut Vec<Action>,
) {
    ui.add_space(10.0);
    tabs(ui, &mut st.tab);
    ui.add_space(12.0);
    match st.tab {
        PanelTab::Queue => {
            // Avaliação da faixa atual que o `next` trouxe (`WatchInfo::like_status`).
            let like = st.info.ready().and_then(|i| i.like_status);
            let current = st.video_id.as_deref().zip(like);
            let likes = queue::QueueLikes { rows, current };
            let (queue, sr) = (&mut st.queue, st.song_request.as_ref());
            widgets::with_backdrop(ui, Backdrop::flat(theme::sidebar()), |ui| queue::show(ui, view, queue, thumbs, sr, likes, out))
        }
        PanelTab::Lyrics => lyrics_tab(ui, st, view, position, offset_ms, prefs, out),
        PanelTab::Related => widgets::with_backdrop(ui, Backdrop::flat(theme::sidebar()), |ui| related(ui, &st.info, &st.related, view, thumbs, playing, out)),
    }
}

/// A SEGUIR | LETRA | RELACIONADOS (painel lateral e, v2.1.2, tela Tocando agora).
pub fn tabs(ui: &mut Ui, tab: &mut PanelTab) {
    let w = ui.available_width() / PanelTab::ALL.len() as f32;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        for t in PanelTab::ALL {
            let (rect, resp) = ui.allocate_exact_size(vec2(w, 36.0), Sense::click());
            let sel = *tab == t;
            let color = if sel { theme::text() } else { theme::text_dim() };
            ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, t.label(), theme::font_bold(13.0), color);
            let line = if sel { 2.0 } else { 1.0 };
            let stroke_color = if sel { theme::text() } else { theme::separator() };
            ui.painter().hline(rect.x_range(), rect.bottom() - line / 2.0, egui::Stroke::new(line, stroke_color));
            // Rótulo acessível (testes de UI e leitores de tela).
            let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
            resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Tab, true, sel, t.label()));
            if resp.has_focus() {
                ui.painter().rect_stroke(rect.shrink(2.0), 6, egui::Stroke::new(2.0_f32, theme::accent()), egui::StrokeKind::Inside);
            }
            if resp.clicked() {
                *tab = t;
            }
        }
    });
}

pub const LYRICS_FAILED: &str = "Não foi possível carregar a letra";

/// Falha numa aba, sem detalhe técnico e dizendo que ela se resolve sozinha.
pub fn failed_hint(err: &str) -> String {
    if err == crate::api::lyrics::FETCH_FAILED || crate::util::net::is_transient(err) {
        format!("Sem resposta da rede. {}", widgets::RETRIES_ALONE)
    } else {
        crate::util::net::friendly(err)
    }
}

/// v2.1.1: título e dica de uma faixa sem letra (no arquivo do PC, o `.lrc` resolve).
pub fn lyrics_absent(track: Option<&crate::models::Track>) -> (&'static str, &'static str) {
    let hint = if track.is_some_and(|t| t.local_path.is_some()) {
        "Um arquivo .lrc com o mesmo nome, ao lado da música, aparece aqui."
    } else {
        "Nem o YouTube Music nem o LRCLIB têm a letra dela."
    };
    ("Letra indisponível para esta faixa", hint)
}

fn empty(ui: &mut Ui, icon: &str, title: &str, hint: &str, out: &mut Vec<Action>) {
    widgets::empty_state(ui, icon, title, hint, None, out);
}

#[allow(clippy::too_many_arguments)]
fn lyrics_tab(ui: &mut Ui, st: &mut PanelState, view: &PlayerView, position: Duration, offset_ms: i32, prefs: Prefs, out: &mut Vec<Action>) {
    if view.current().is_none() {
        return empty(ui, "♪", "Nada tocando", "Toque uma música para ver a letra aqui.", out);
    }
    let lyrics = match &st.lyrics {
        Load::Idle | Load::Loading => return widgets::spinner_centered(ui, 40.0),
        Load::Failed(e) => return empty(ui, "⚠", LYRICS_FAILED, &failed_hint(e), out),
        Load::Ready(None) => {
            let (title, hint) = lyrics_absent(view.current());
            return empty(ui, "♪", title, hint, out);
        }
        Load::Ready(Some(l)) => l,
    };
    lyrics_view::toolbar(ui, &Tools { prefs, alts: &st.alts, lyrics: Some(lyrics), offset_ms, style: false }, out);
    ui.add_space(4.0);
    let version = |on: bool, list: &Load<Vec<String>>| list.ready().filter(|_| on).cloned().unwrap_or_default();
    let (roman, trans) = (version(prefs.romaji, &st.alts.roman), version(prefs.translate, &st.alts.trans));
    let area = egui::ScrollArea::vertical().id_salt(("lyrics", st.video_id.as_deref().unwrap_or(""))).auto_shrink([false, false]);
    let out_area = area.show(ui, |ui| {
        let verses = Verses {
            lyrics,
            roman: &roman,
            trans: &trans,
            style: prefs.style,
            // Coluna estreita: sempre à esquerda; o resto do estilo vale aqui também.
            centered: false,
            position,
            offset_ms,
            size: theme::step(if lyrics.synced { 18.0 } else { 15.0 }, prefs.zoom),
            backdrop: Backdrop::flat(theme::sidebar()),
        };
        // Respiro: o primeiro verso não nasce dentro do esmaecimento da borda.
        ui.add_space(if lyrics.synced { 40.0 } else { 24.0 });
        lyrics_view::verses(ui, &mut st.follow, &verses, out);
        ui.add_space(4.0);
        if !lyrics.source.is_empty() {
            ui.label(egui::RichText::new(&lyrics.source).font(theme::font(12.0)).color(theme::text_dim()));
        }
    });
    // Rolagem manual pausa o acompanhamento (como no site).
    let scrolled = ui.input(|i| i.smooth_scroll_delta.y != 0.0);
    if lyrics.synced && scrolled && ui.rect_contains_pointer(out_area.inner_rect) {
        st.follow.on = false;
    }
    if lyrics.synced && !st.follow.on {
        lyrics_view::follow_button(ui, out_area.inner_rect, &mut st.follow);
    }
}

pub fn related(
    ui: &mut Ui,
    info: &Load<WatchInfo>,
    list: &Load<Related>,
    view: &PlayerView,
    thumbs: &mut ThumbCache,
    playing: Option<&str>,
    out: &mut Vec<Action>,
) {
    if view.current().is_none() {
        return empty(ui, "♪", "Nada tocando", "Toque uma música para ver conteúdo relacionado.", out);
    }
    if info.ready().is_some_and(|i| i.related_id.is_none()) {
        return empty(ui, "♪", "Nada relacionado", "O YouTube Music não sugere nada a partir desta faixa.", out);
    }
    let rel = match list {
        Load::Idle | Load::Loading => return widgets::spinner_centered(ui, 40.0),
        Load::Failed(e) => return empty(ui, "⚠", "Não foi possível carregar", &failed_hint(e), out),
        Load::Ready(r) => r,
    };
    egui::ScrollArea::vertical().id_salt(("related", playing.unwrap_or(""))).auto_shrink([false, false]).show(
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
                    show(ui, &mut s.panel, &s.view, Duration::from_millis(6_000), 0, Prefs::default(), thumbs, None, crate::ui::likes::RowLikes::NONE, &mut s.actions);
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
        h.get_by_label("LETRA").click_accesskit();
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
