//! v1.6: tela imersiva **Tocando agora** (tecla F ou ⌃ na barra do player; Esc
//! ou ⌄ fecha). Capa em alta resolução, fundo em degradê com as cores
//! dominantes da capa (sempre com contraste para o texto do tema) e a letra
//! sincronizada centralizada: clicar num verso pula para ele, e os botões
//! −0,5 s / +0,5 s ajustam a sincronia da faixa (lembrada por `video_id` no
//! SQLite; vale também na aba Letras do painel).
//!
//! A barra lateral e o painel somem enquanto a tela está aberta. Nenhuma fonte nova: só
//! os tamanhos de `theme::SIZES`.
//!
//! v2.1.0: na janela larga os controles e o progresso ficam sob a capa (a barra do
//! player mostra só o que eles não têm), a letra é desenhada em [`super::lyrics_view`] e
//! há o modo vídeo no lugar da capa, com tela cheia.
//!
//! v2.1.2: a disposição do YouTube Music: `Música | Vídeo` centralizado sobre a capa (ou o
//! vídeo) e, à direita, as abas A SEGUIR, LETRA e RELACIONADOS ([`Side`]). Os botões da
//! letra (romanização, tradução, estilo, sincronia, tamanho) ficam na aba dela.
//!
//! v2.1.3: o seletor aparece em toda faixa enquanto o modo vídeo está permitido ([`Clip`]):
//! até a v2.1.2 ele sumia quando o YouTube não informava um clipe (a resposta só traz a
//! versão vinculada com a conta conectada), e parecia que o recurso tinha sido removido.
//!
//! v2.1.4: numa música sem clipe informado, **Vídeo** procura o clipe oficial
//! (`clip_hunt`, regras em `api::clip`); enquanto só há a capa, um aviso diz por quê.
//!
//! v2.1.5: três respostas diferentes: nenhum clipe oficial, clipe na duração da faixa (troca na
//! hora) e clipe oficial com outra duração ([`Clip::Far`]: o aviso vira o botão que o abre).

use std::time::Duration;

use eframe::egui::{self, pos2, vec2, Align, Align2, Color32, CursorIcon, Rect, Sense, Ui};

use super::actions::{Action, PlayerControl};
use super::lyrics_view::{self, Alts, Backdrop, Follow, Prefs, Tools, Verses};
use super::panel::{self, Load, PanelTab};
use super::theme;
use super::thumbs::{Shape, ThumbCache};
use super::widgets::{self, text_line};
use crate::api::clip::{gap_label, gap_of};
use crate::audio::queue::Repeat;
use crate::models::{fmt_duration, speed_label, Lyrics, Track};
use crate::video::Phase;

pub const TITLE: &str = "Tocando agora";
/// Nome acessível do ⌄ (fecha a tela).
pub const CLOSE: &str = "Fechar Tocando agora";
/// Nome acessível do ⌃ da barra do player (abre a tela).
pub const OPEN: &str = "Abrir Tocando agora";
/// Nome acessível do ⌄ da barra do player (recolhe a tela).
pub const COLLAPSE: &str = "Recolher Tocando agora";
/// Largura mínima para capa e abas lado a lado.
pub const WIDE_MIN: f32 = 960.0;
/// v2.1.2: coluna das abas na janela larga: fração da tela e limites.
const SIDE_FRACTION: f32 = 0.46;
const SIDE_W: std::ops::RangeInclusive<f32> = 420.0..=860.0;
/// Espaço entre a coluna da capa e a das abas.
const SIDE_GAP: f32 = 40.0;
const SWITCH: egui::Vec2 = vec2(168.0, 32.0);
/// Altura da faixa do visualizador no rodapé da tela.
const VIZ_H: f32 = 56.0;

/// Seletor Música | Vídeo (v2.1.0; até a v2.1.1, Áudio | Vídeo) e a tela cheia.
pub const SHOW_SONG: &str = "Música";
pub const SHOW_VIDEO: &str = "Vídeo";
pub const FULL_OPEN: &str = "Vídeo em tela cheia";
pub const FULL_CLOSE: &str = "Sair da tela cheia";
/// v2.1.3: botão do vídeo no painel lateral.
pub const ENLARGE: &str = "Ver maior, em Tocando agora";
pub const FULL_LYRICS: &str = "Letra sobre o vídeo";
pub const SEEK: &str = "Posição da música";
/// Progresso + botões sob a capa.
const TRANSPORT_H: f32 = 92.0;
/// Parado o mouse por este tempo, os controles da tela cheia somem.
const IDLE_SECS: f64 = 2.5;

/// Estado da tela entre frames.
pub struct NowPlayingUi {
    pub open: bool,
    /// v2.1.2: aba à vista (vale na sessão).
    pub tab: PanelTab,
    /// v2.1.0: vídeo em tela cheia (só com vídeo na tela).
    pub full: bool,
    /// Letra por cima do vídeo em tela cheia.
    full_lyrics: bool,
    /// Último movimento do mouse na tela cheia (tempo do egui).
    moved: f64,
    /// Altura da área do vídeo em pixels físicos (qualidade Auto).
    pub video_px: u32,
    /// v2.1.2: largura da capa em pixels físicos (pré-busca da capa da próxima faixa).
    pub cover_px: u32,
    /// Arrastando a barra de progresso sob a capa.
    seek: Option<f32>,
    follow: Follow,
    video_id: Option<String>,
}

impl Default for NowPlayingUi {
    fn default() -> Self {
        Self { open: false, tab: PanelTab::Lyrics, full: false, full_lyrics: true, moved: 0.0, video_px: 400, cover_px: 0, seek: None, follow: Follow::default(), video_id: None }
    }
}

impl NowPlayingUi {
    pub fn dragging(&self) -> bool {
        self.seek.is_some()
    }
}

/// v2.1.0: controles sob a capa (janela larga).
#[derive(Debug, Clone, Copy)]
pub struct Transport {
    pub playing: bool,
    pub loading: bool,
    pub duration: Option<Duration>,
    pub can_seek: bool,
    pub shuffle: bool,
    pub repeat: Repeat,
}

/// v2.1.3: a faixa atual tem vídeo?
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Clip {
    /// Modo vídeo desligado nas Configurações (ou nada tocando): sem seletor.
    #[default]
    Off,
    Yes,
    /// A resposta do YouTube sobre a faixa ainda não chegou.
    Checking,
    /// v2.1.4: música sem clipe informado: **Vídeo** procura o clipe oficial.
    Ask,
    /// v2.1.4: procurando o clipe; a música segue tocando com a capa.
    Searching,
    /// v2.1.5: já se sabe qual é: falta o áudio dele ficar pronto.
    Opening,
    /// v2.1.5: o clipe oficial tem estes segundos a mais (ou a menos) que a música: um clique
    /// abre.
    Far(i64),
    /// v2.1.4: a busca não chegou ao fim (rede, recusa): outro clique tenta de novo.
    Failed,
    /// Sem vídeo: o seletor fica, com **Vídeo** desligado e o motivo na dica.
    Missing(&'static str),
}

pub const CLIP_CHECKING: &str = "Procurando o vídeo desta faixa…";
pub const CLIP_LOCAL: &str = "Arquivo do PC: só a capa.";
pub const CLIP_ASK: &str = "Procurar o clipe oficial desta música";
pub const CLIP_SEARCHING: &str = "Procurando o clipe oficial…";
pub const CLIP_OPENING: &str = "Abrindo o clipe oficial…";
pub const CLIP_NOT_FOUND: &str = "Nenhum clipe oficial encontrado: só a capa.";
pub const CLIP_UPLOAD: &str = "Música enviada por você: só a capa.";
pub const CLIP_FAILED: &str = "Não deu para abrir o clipe agora: tente de novo.";

/// v2.1.5: a faixa é um vídeo, mas a imagem não abriu (só áudio, recusa, rede).
pub const VIDEO_GONE: &str = "Vídeo indisponível: só a capa.";

/// v2.1.5: oferta do clipe com outra duração ("Abrir clipe oficial (+0:42)").
pub fn clip_offer(gap: i64) -> String {
    format!("Abrir clipe oficial ({})", gap_label(gap))
}

/// "0:42 a mais" / "1:03 a menos".
fn gap_words(gap: i64) -> String {
    format!("{} a {}", fmt_duration(Duration::from_secs(gap.unsigned_abs())), if gap < 0 { "menos" } else { "mais" })
}

/// v2.1.0: o que a tela sabe do modo vídeo.
#[derive(Debug, Clone, Default)]
pub struct VideoView {
    /// v2.1.3: situação do vídeo da faixa (decide o seletor Música | Vídeo).
    pub clip: Clip,
    /// **Vídeo** é o lado escolhido do seletor (v2.1.4: também enquanto procura ou sem clipe;
    /// vale para as próximas faixas).
    pub on: bool,
    /// Quadro atual (a textura única) e o tamanho dele.
    pub frame: Option<(egui::TextureId, egui::Vec2)>,
    pub phase: Phase,
}

impl VideoView {
    /// O seletor Música | Vídeo aparece.
    pub fn switch(&self) -> bool {
        self.clip != Clip::Off
    }

    /// Reserva a área do vídeo (ligado e não recusado); senão a tela é a da capa.
    pub fn area(&self) -> bool {
        self.on && self.clip == Clip::Yes && !matches!(self.phase, Phase::Unavailable(_))
    }

    /// v2.1.4: com Vídeo escolhido e só a capa na tela, o porquê.
    pub fn note(&self) -> Option<&'static str> {
        match self.clip {
            _ if !self.on => None,
            Clip::Searching => Some(CLIP_SEARCHING),
            Clip::Opening => Some(CLIP_OPENING),
            Clip::Failed => Some(CLIP_FAILED),
            Clip::Missing(why) => Some(why),
            Clip::Yes if matches!(self.phase, Phase::Unavailable(_)) => Some(VIDEO_GONE),
            _ => None,
        }
    }

    /// v2.1.5: clipe com outra duração esperando o clique.
    pub fn offer(&self) -> Option<i64> {
        match self.clip {
            Clip::Far(gap) if self.on => Some(gap),
            _ => None,
        }
    }
}

/// O que a tela mostra (montado pelo app a cada frame).
pub struct View<'a> {
    pub track: Option<&'a Track>,
    pub lyrics: &'a Load<Option<Lyrics>>,
    pub position: Duration,
    /// Ajuste de sincronia da faixa atual (ms; > 0 atrasa a letra).
    pub offset_ms: i32,
    pub speed: f32,
    /// Níveis do visualizador (0..1) quando ligado.
    pub viz: Option<&'a [f32]>,
    pub prefs: Prefs,
    pub alts: &'a Alts,
    pub transport: Option<Transport>,
    pub video: VideoView,
}

/// A tela nesta largura leva os controles para baixo da capa (a barra do player os esconde)?
pub fn hosts_transport(width: f32) -> bool {
    width >= WIDE_MIN
}

fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round().clamp(0.0, 255.0) as u8;
    Color32::from_rgb(l(a.r(), b.r()), l(a.g(), b.g()), l(a.b(), b.b()))
}

/// Tom da capa misturado ao fundo do tema até o texto secundário ter ≥ 4,5:1
/// (e o principal, ≥ 7:1) sobre ele — em qualquer tema, com qualquer capa.
pub fn readable_tint(cover: Color32) -> Color32 {
    tint_over(cover, theme::bg(), theme::text(), theme::text_dim())
}

pub(super) fn tint_over(cover: Color32, bg: Color32, text: Color32, dim: Color32) -> Color32 {
    let mut c = mix(bg, cover, 0.45);
    for _ in 0..12 {
        if theme::contrast_ratio(dim, c) >= 4.5 && theme::contrast_ratio(text, c) >= 7.0 {
            break;
        }
        c = mix(c, bg, 0.3);
    }
    c
}

/// v1.8.1: tom discreto da capa sobre uma superfície pequena (`base`, o fundo do
/// mini-player). Colore, não clareia: a força é proporcional à saturação da cor
/// da capa (até 30%; capa branca, preta ou cinza = `base`, então o escuro/OLED
/// continua escuro). Recua para `base` até o texto ter ≥ 7:1, o secundário
/// ≥ 4,5:1 e o destaque (barra de progresso, 3:1 de componente) não perder
/// contraste em relação à própria `base`. Sem combinação boa = `base`.
pub fn subtle_tint(cover: Color32, base: Color32, p: &theme::Palette) -> Color32 {
    let accent_min = theme::contrast_ratio(p.accent, base).min(3.0);
    let ok =
        |c: Color32| theme::contrast_ratio(p.text, c) >= 7.0 && theme::contrast_ratio(p.text_dim, c) >= 4.5 && theme::contrast_ratio(p.accent, c) >= accent_min;
    let (hi, lo) = (cover.r().max(cover.g()).max(cover.b()), cover.r().min(cover.g()).min(cover.b()));
    let chroma = (hi - lo) as f32 / 255.0;
    let strength = (0.40 * chroma).min(0.30);
    if strength < 0.03 {
        return base;
    }
    let mut c = mix(base, cover, strength);
    for _ in 0..10 {
        if ok(c) {
            return c;
        }
        c = mix(c, base, 0.35);
    }
    base
}

/// Degradê vertical de 3 paradas (topo → meio → fundo do tema). Devolve a cor em cada
/// altura: é sobre ela que o contraste da letra é calculado.
fn backdrop(ui: &Ui, rect: Rect, colors: Option<[Color32; 2]>) -> Backdrop {
    let bg = theme::bg();
    let (top, mid) = match colors {
        Some([main, mean]) => (readable_tint(main), readable_tint(mix(main, mean, 0.5))),
        None => (mix(bg, theme::surface(), 0.8), mix(bg, theme::surface(), 0.4)),
    };
    let mut mesh = egui::Mesh::default();
    let ys = [rect.top(), rect.top() + rect.height() * 0.45, rect.bottom()];
    for (y, c) in ys.into_iter().zip([top, mid, bg]) {
        mesh.colored_vertex(pos2(rect.left(), y), c);
        mesh.colored_vertex(pos2(rect.right(), y), c);
    }
    for k in 0..2u32 {
        let i = k * 2;
        mesh.add_triangle(i, i + 1, i + 2);
        mesh.add_triangle(i + 1, i + 3, i + 2);
    }
    ui.painter().add(egui::Shape::mesh(mesh));
    Backdrop::gradient([(ys[0], top), (ys[1], mid), (ys[2], bg)])
}

/// Divisa (⌃ ou ⌄) desenhada à mão: a fonte não tem um glifo de "expandir" confiável.
pub fn paint_chevron(ui: &Ui, c: egui::Pos2, up: bool, color: Color32) {
    let (dx, dy) = (7.0, if up { -3.5 } else { 3.5 });
    let stroke = egui::Stroke::new(2.0_f32, color);
    ui.painter().line_segment([pos2(c.x - dx, c.y - dy), pos2(c.x, c.y + dy)], stroke);
    ui.painter().line_segment([pos2(c.x, c.y + dy), pos2(c.x + dx, c.y - dy)], stroke);
}

/// Botão redondo com divisa (⌃ abre, ⌄ fecha). `strong` (v2.1.2): sempre com fundo, para
/// ser achado no canto da barra do player. Nome acessível em `label`.
pub fn chevron_button(ui: &mut Ui, up: bool, strong: bool, label: &str) -> egui::Response {
    let side = 34.0;
    let (rect, resp) = ui.allocate_exact_size(vec2(side, side), Sense::click());
    if resp.hovered() {
        ui.painter().circle_filled(rect.center(), side / 2.0, theme::icon_hover());
    }
    if strong {
        ui.painter().circle_filled(rect.center(), side / 2.0, theme::toggle_on());
    }
    let c = rect.center();
    paint_chevron(ui, c, up, if strong || resp.hovered() { theme::text() } else { theme::text_dim() });
    let name = label.to_owned();
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &name));
    widgets::focus_ring(ui, &resp, rect.center(), side / 2.0);
    resp.on_hover_cursor(CursorIcon::PointingHand)
}

/// Cor do verso atual: o texto principal; nos temas em que ele quase não se
/// distingue do secundário (Alto Contraste: 255 × 225), o destaque.
pub fn active_line_color() -> Color32 {
    if theme::high_contrast() {
        theme::accent()
    } else {
        theme::text()
    }
}

/// Barras do espectro (`levels` 0..1) apoiadas na base de `rect`.
pub fn paint_spectrum(ui: &Ui, rect: Rect, levels: &[f32], color: Color32) {
    if levels.is_empty() || rect.width() <= 0.0 {
        return;
    }
    let step = rect.width() / levels.len() as f32;
    let gap = (step * 0.25).clamp(1.0, 4.0);
    for (i, l) in levels.iter().enumerate() {
        let h = (l.clamp(0.0, 1.0) * rect.height()).max(1.0);
        let x = rect.left() + i as f32 * step;
        let bar = Rect::from_min_max(pos2(x + gap / 2.0, rect.bottom() - h), pos2(x + step - gap / 2.0, rect.bottom()));
        ui.painter().rect_filled(bar, 2, color);
    }
}

/// v2.1.2: desenha as abas que não são desta tela (A seguir e Relacionados); quem monta é o
/// app, com a fila e os dados do painel.
pub type Side<'a> = dyn FnMut(&mut Ui, PanelTab, &mut ThumbCache, &mut Vec<Action>) + 'a;

pub fn show(ui: &mut Ui, st: &mut NowPlayingUi, v: View<'_>, side: &mut Side<'_>, thumbs: &mut ThumbCache, out: &mut Vec<Action>) {
    let full = ui.max_rect();
    let vid = v.track.map(|t| t.video_id.clone());
    if vid != st.video_id {
        st.video_id = vid;
        st.follow.resume();
        st.seek = None;
    }
    if st.full && v.video.area() {
        // Por cima do vídeo as cores são sempre as do tema escuro.
        return theme::over_video(|| full_screen(ui, st, &v, full, out));
    }
    let wide = hosts_transport(full.width());
    let ppp = ui.ctx().pixels_per_point();
    let viz_h = if v.viz.is_some() { VIZ_H } else { 0.0 };
    let body = Rect::from_min_max(pos2(full.left() + 24.0, full.top() + 60.0), pos2(full.right() - 24.0, full.bottom() - 12.0 - viz_h));
    // Altura do bloco sob a capa (larga): título, artista, tags, álbum (v1.8.1) e os
    // controles (v2.1.0).
    let transport = v.transport.filter(|_| wide);
    let text_h = if v.track.and_then(|t| t.album.as_deref()).is_some_and(|a| !a.is_empty()) { 104.0 } else { 88.0 };
    let info_h = text_h + if transport.is_some() { TRANSPORT_H } else { 0.0 };
    // Larga: a capa no meio da coluna da esquerda e as abas na da direita.
    let side_w = (body.width() * SIDE_FRACTION).clamp(*SIDE_W.start(), *SIDE_W.end());
    let stage = Rect::from_min_max(body.min, pos2(body.right() - side_w - SIDE_GAP, body.bottom()));
    let cover_side = if wide { (stage.width() - 24.0).min(body.height() - info_h).clamp(140.0, 760.0) } else { (body.height() * 0.22).clamp(72.0, 128.0) };
    let cover_px = (cover_side * ppp).round() as u32;
    st.cover_px = cover_px;
    let thumb_url = v.track.and_then(|t| t.thumbnail.as_deref());
    let colors = thumb_url.and_then(|u| thumbs.colors(u, cover_px, Shape::Square));
    let behind = backdrop(ui, full, colors);

    let Some(track) = v.track else {
        header(ui, full, true, out);
        ui.scope_builder(egui::UiBuilder::new().max_rect(body), |ui| {
            widgets::empty_state(ui, "♪", "Nada tocando", "Toque uma música para ver a capa e a letra aqui.", None, out);
        });
        return;
    };

    // Mídia: a capa quadrada ou, no modo vídeo, uma área na proporção do vídeo.
    let media = if v.video.area() {
        let aspect = v.video.frame.map_or(16.0 / 9.0, |(_, s)| (s.x / s.y.max(1.0)).clamp(0.4, 3.0));
        let (max_w, max_h) = if wide { (stage.width(), body.height() - info_h) } else { (body.width() * 0.62, body.height() * 0.42) };
        let w = max_w.min(max_h.max(90.0) * aspect);
        vec2(w, w / aspect)
    } else {
        vec2(cover_side, cover_side)
    };
    let (cover, info_pos, tabs_rect) = if wide {
        let top = body.top() + ((body.height() - media.y - info_h) / 2.0).max(0.0);
        let cover = Rect::from_min_size(pos2(stage.center().x - media.x / 2.0, top), media);
        (cover, pos2(cover.left(), cover.bottom() + 16.0), Rect::from_min_max(pos2(stage.right() + SIDE_GAP, full.top() + 12.0), body.max))
    } else {
        let cover = Rect::from_min_size(body.min, media);
        let below = Rect::from_min_max(pos2(body.left(), cover.bottom() + 10.0), body.max);
        (cover, pos2(cover.right() + 16.0, cover.top() + (media.y - 72.0).max(0.0) / 2.0), below)
    };
    // Música | Vídeo logo acima da capa; na estreita (capa pequena no canto), no meio do topo.
    let switch = if wide {
        Rect::from_center_size(pos2(cover.center().x, cover.top() - 12.0 - SWITCH.y / 2.0), SWITCH)
    } else {
        Rect::from_center_size(pos2(full.center().x, full.top() + 30.0), SWITCH)
    };
    header(ui, full, !v.video.switch() || switch.left() > full.left() + 190.0, out);
    if v.video.switch() {
        media_switch(ui, switch, &v.video, out);
    }

    if v.video.area() {
        st.video_px = (cover.height() * ppp).round() as u32;
        video_box(ui, &v.video, cover, thumbs, thumb_url, Action::VideoFull(Some(true)), out);
    } else {
        widgets::thumb(ui, thumbs, thumb_url, cover, 10);
        if thumb_url.is_none() {
            ui.painter().text(cover.center(), Align2::CENTER_CENTER, "♪", theme::font(44.0), theme::text_dim());
        }
        if wide {
            clip_note(ui, &v.video, cover, out);
        } else {
            let x = switch.right() + 12.0;
            clip_line(ui, &v.video, Rect::from_min_max(pos2(x, switch.top()), pos2(full.right() - 24.0, switch.bottom())), false, out);
        }
    }
    let info_w = if wide { cover.width() } else { body.right() - info_pos.x };
    if info_w >= 120.0 {
        track_info(ui, track, &v, info_pos, info_w, wide);
    }
    if let Some(t) = transport {
        // Alinhado à coluna; nunca mais largo que o confortável para um vídeo grande.
        let r = Rect::from_min_size(pos2(cover.left(), info_pos.y + text_h - 12.0), vec2(cover.width(), TRANSPORT_H));
        transport_bar(ui, st, &t, v.position, r, out);
    }

    ui.scope_builder(egui::UiBuilder::new().max_rect(tabs_rect), |ui| {
        panel::tabs(ui, &mut st.tab);
        ui.add_space(10.0);
        // Sem o esmaecimento das bordas do egui: ele pinta a cor do painel por cima do
        // degradê da capa (faixa escura/clara no topo da lista).
        ui.spacing_mut().scroll.fade.strength = 0.0;
        match st.tab {
            PanelTab::Lyrics => lyrics(ui, st, &v, wide, behind, out),
            tab => widgets::with_backdrop(ui, behind, |ui| side(ui, tab, thumbs, out)),
        }
    });

    if let Some(levels) = v.viz {
        let r = Rect::from_min_max(pos2(full.left() + 24.0, full.bottom() - VIZ_H - 4.0), pos2(full.right() - 24.0, full.bottom() - 4.0));
        paint_spectrum(ui, r, levels, theme::accent().gamma_multiply(0.75));
    }
}

/// Cabeçalho: ⌄ e, se couber, o título.
fn header(ui: &mut Ui, full: Rect, title: bool, out: &mut Vec<Action>) {
    let head = Rect::from_min_size(pos2(full.left() + 16.0, full.top() + 12.0), vec2(170.0, 36.0));
    ui.scope_builder(egui::UiBuilder::new().max_rect(head), |ui| {
        ui.horizontal_centered(|ui| {
            if chevron_button(ui, false, false, CLOSE).on_hover_text("Fechar (Esc ou F)").clicked() {
                out.push(Action::NowPlaying(Some(false)));
            }
            if title {
                ui.add_space(6.0);
                ui.label(egui::RichText::new(TITLE).font(theme::font_bold(15.0)).color(theme::text_dim()));
            }
        });
    });
}

/// Música | Vídeo: na tela, sobre a capa, e no painel lateral (v2.1.3). O lado aceso é o modo
/// escolhido; em Música, **Vídeo** fica apagado quando já se sabe que a faixa não tem um.
pub fn media_switch(ui: &mut Ui, rect: Rect, v: &VideoView, out: &mut Vec<Action>) {
    let half = rect.width() / 2.0;
    let round = (rect.height() / 2.0) as u8;
    ui.painter().rect_filled(rect, round, theme::text().gamma_multiply(0.12));
    for (i, (label, on)) in [(SHOW_SONG, !v.on), (SHOW_VIDEO, v.on)].into_iter().enumerate() {
        let enabled = i == 0 || on || matches!(v.clip, Clip::Yes | Clip::Ask | Clip::Failed | Clip::Far(_));
        let r = Rect::from_min_size(pos2(rect.left() + half * i as f32, rect.top()), vec2(half, rect.height()));
        let resp = ui.interact(r, ui.scope_id().with(("media-switch", i)), if enabled { Sense::click() } else { Sense::hover() });
        resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, enabled, on, label));
        if on {
            ui.painter().rect_filled(r.shrink(2.0), round - 2, theme::text());
        } else if enabled && resp.hovered() {
            ui.painter().rect_filled(r.shrink(2.0), round - 2, theme::icon_hover());
        }
        if resp.has_focus() {
            ui.painter().rect_stroke(r, round, egui::Stroke::new(2.0_f32, theme::accent()), egui::StrokeKind::Inside);
        }
        let color = match (on, enabled) {
            (true, _) => theme::on_light(),
            (false, true) => theme::text(),
            (false, false) => theme::text_dim().gamma_multiply(0.7),
        };
        let text = ui.painter().text(r.center(), Align2::CENTER_CENTER, label, theme::font_bold(if rect.height() < 30.0 { 13.0 } else { 14.0 }), color);
        if on && i == 1 && matches!(v.clip, Clip::Searching | Clip::Opening) {
            let c = pos2((r.left() + text.left()) / 2.0 + 2.0, r.center().y);
            // Pintado, não posto: `ui.put` moveria o cursor e o painel subiria uns pixels.
            egui::Spinner::new().color(color).paint_at(ui, Rect::from_center_size(c, vec2(12.0, 12.0)));
        }
        let hint = match (v.clip, &v.phase, i) {
            (Clip::Checking, _, 1) => CLIP_CHECKING.to_owned(),
            (Clip::Ask, _, 1) => CLIP_ASK.to_owned(),
            (Clip::Searching, _, 1) => CLIP_SEARCHING.to_owned(),
            (Clip::Opening, _, 1) => CLIP_OPENING.to_owned(),
            (Clip::Far(gap), _, 1) => offer_hint(gap),
            (Clip::Failed, _, 1) => CLIP_FAILED.to_owned(),
            (Clip::Missing(why), _, 1) => why.to_owned(),
            (_, Phase::Unavailable(e), 1) if v.on => format!("Vídeo indisponível: {}", crate::util::net::friendly(e)),
            (_, _, 1) => "Mostrar o vídeo (só é baixado enquanto está na tela)".to_owned(),
            _ => "Mostrar a capa (o vídeo para de ser baixado)".to_owned(),
        };
        let resp = if enabled { resp.on_hover_cursor(CursorIcon::PointingHand) } else { resp };
        let again = i == 1 && matches!(v.clip, Clip::Failed | Clip::Far(_));
        if resp.on_hover_text(hint).clicked() && (!on || again) {
            out.push(Action::ShowVideo(i == 1));
        }
    }
}

/// v2.1.4: por que só há a capa com **Vídeo** escolhido, numa tarja na base de `over`. v2.1.5:
/// com o clipe de outra duração, a tarja é o botão que o abre.
pub fn clip_note(ui: &mut Ui, v: &VideoView, over: Rect, out: &mut Vec<Action>) {
    if let Some(gap) = v.offer() {
        let at = Rect::from_center_size(pos2(over.center().x, over.bottom() - 26.0), vec2(over.width() - 16.0, 32.0));
        return offer_button(ui, gap, at, true, out);
    }
    let Some(text) = v.note() else { return };
    // Fundo opaco do tema: legível sobre qualquer capa (uma tarja translúcida some na branca).
    let galley = egui::WidgetText::from(egui::RichText::new(text).font(theme::font(13.0)).color(theme::text()));
    let galley = galley.into_galley(ui, Some(egui::TextWrapMode::Truncate), over.width() - 36.0, egui::FontSelection::Default);
    let pill = Rect::from_center_size(pos2(over.center().x, over.bottom() - 24.0), galley.size() + vec2(24.0, 12.0));
    ui.painter().rect_filled(pill, 14, theme::surface());
    ui.painter().galley(pill.center() - galley.size() / 2.0, galley, theme::text());
    name_note(ui, pill, text);
}

fn offer_hint(gap: i64) -> String {
    format!("O clipe oficial tem {} que a música (cena, introdução ou corte).\nA posição muda, e a letra pode sair do lugar.", gap_words(gap))
}

/// v2.1.5: "▶ Abrir clipe oficial (+0:42)", com as cores do lado aceso do seletor.
fn offer_button(ui: &mut Ui, gap: i64, rect: Rect, centered: bool, out: &mut Vec<Action>) {
    let text = clip_offer(gap);
    let galley = egui::WidgetText::from(egui::RichText::new(format!("▶  {text}")).font(theme::font_bold(13.0)).color(theme::on_light()));
    let galley = galley.into_galley(ui, Some(egui::TextWrapMode::Truncate), rect.width() - 28.0, egui::FontSelection::Default);
    let size = vec2(galley.size().x + 28.0, rect.height().min(30.0));
    let x = if centered { rect.center().x - size.x / 2.0 } else { rect.left() };
    let pill = Rect::from_min_size(pos2(x, rect.center().y - size.y / 2.0), size);
    let resp = ui.interact(pill, ui.scope_id().with("clip-offer"), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &text));
    let round = (size.y / 2.0) as u8;
    ui.painter().rect_filled(if resp.hovered() { pill.expand(1.0) } else { pill }, round, theme::text());
    ui.painter().galley(pill.center() - galley.size() / 2.0, galley, theme::on_light());
    if resp.has_focus() {
        ui.painter().rect_stroke(pill.expand(2.0), round + 2, egui::Stroke::new(2.0_f32, theme::accent()), egui::StrokeKind::Outside);
    }
    if resp.on_hover_text(offer_hint(gap)).clicked() {
        out.push(Action::ShowVideo(true));
    }
}

/// Nome acessível do aviso de [`clip_note`] e [`clip_line`].
fn name_note(ui: &mut Ui, rect: Rect, text: &'static str) {
    ui.interact(rect, ui.scope_id().with("clip-note"), Sense::hover()).widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, text));
}

/// v2.1.4: o mesmo aviso numa linha (capa pequena, sem espaço para a tarja), dentro de `rect`.
pub fn clip_line(ui: &mut Ui, v: &VideoView, rect: Rect, centered: bool, out: &mut Vec<Action>) {
    if rect.width() < 60.0 {
        return;
    }
    if let Some(gap) = v.offer() {
        return offer_button(ui, gap, rect, centered, out);
    }
    let Some(text) = v.note() else { return };
    let galley = egui::WidgetText::from(egui::RichText::new(text).font(theme::font(13.0)).color(theme::text_dim()));
    let galley = galley.into_galley(ui, Some(egui::TextWrapMode::Truncate), rect.width(), egui::FontSelection::Default);
    let x = if centered { rect.center().x - galley.size().x / 2.0 } else { rect.left() };
    let at = pos2(x, rect.center().y - galley.size().y / 2.0);
    let r = Rect::from_min_size(at, galley.size());
    ui.painter().galley(at, galley, theme::text_dim());
    name_note(ui, r, text);
}

/// Área do vídeo: o quadro, ou a capa escurecida enquanto o primeiro não chega. `expand` =
/// o que o botão do canto (e o duplo clique) faz: tela cheia ou, no painel, a tela maior.
pub fn video_box(ui: &mut Ui, v: &VideoView, rect: Rect, thumbs: &mut ThumbCache, cover: Option<&str>, expand: Action, out: &mut Vec<Action>) {
    let resp = ui.interact(rect, ui.scope_id().with("video"), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, "Vídeo da música"));
    match v.frame {
        Some((tex, _)) => {
            egui::Image::new(egui::load::SizedTexture::new(tex, rect.size())).corner_radius(10).paint_at(ui, rect);
        }
        None => {
            ui.painter().rect_filled(rect, 10, theme::placeholder());
            let side = rect.height().min(rect.width());
            widgets::thumb(ui, thumbs, cover, Rect::from_center_size(rect.center(), vec2(side, side)), 10);
            // Parado (`Phase::Off`): só a capa, sem nada girando.
            if v.phase != Phase::Off {
                ui.painter().rect_filled(rect, 10, theme::scrim());
                egui::Spinner::new().color(theme::on_dark()).paint_at(ui, Rect::from_center_size(rect.center(), vec2(30.0, 30.0)));
            }
        }
    }
    let b = Rect::from_center_size(rect.right_top() + vec2(-24.0, 24.0), vec2(34.0, 34.0));
    let name = if matches!(expand, Action::VideoFull(_)) { FULL_OPEN } else { ENLARGE };
    if expand_button(ui, b, false, name, resp.hovered()).clicked() || resp.double_clicked() {
        out.push(expand);
    }
}

/// Botão de tela cheia: quatro cantos desenhados à mão (a fonte não tem o glifo).
fn expand_button(ui: &mut Ui, rect: Rect, full: bool, label: &str, visible: bool) -> egui::Response {
    let resp = ui.interact(rect, ui.scope_id().with("video-full"), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    if visible || resp.hovered() || resp.has_focus() {
        ui.painter().circle_filled(rect.center(), rect.width() / 2.0, theme::scrim_strong());
        let stroke = egui::Stroke::new(2.0_f32, theme::on_dark());
        let (c, r, l) = (rect.center(), 7.0, 4.5);
        for (sx, sy) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
            let corner = c + vec2(sx * r, sy * r);
            // Para fora (abrir) ou para dentro (fechar).
            let (tip, d) = if full { (c + vec2(sx * (r - l), sy * (r - l)), 1.0) } else { (corner, -1.0) };
            ui.painter().line_segment([tip, tip + vec2(d * sx * l, 0.0)], stroke);
            ui.painter().line_segment([tip, tip + vec2(0.0, d * sy * l)], stroke);
        }
        widgets::focus_ring(ui, &resp, rect.center(), rect.width() / 2.0);
    }
    resp.on_hover_text(if label == ENLARGE { label.to_owned() } else { format!("{label} (F11)") })
}

/// Título, artista, álbum e etiquetas.
fn track_info(ui: &mut Ui, track: &Track, v: &View<'_>, pos: egui::Pos2, width: f32, wide: bool) {
    let title_font = theme::font_bold(if wide { 24.0 } else { 20.0 });
    let r = text_line(ui, pos, &track.title, title_font, theme::text(), width);
    label_rect(ui, r, "np-title", &track.title);
    let album = track.album.as_deref().filter(|a| !a.is_empty());
    // v1.8.1 (hierarquia): larga = artista (15) e álbum (13, mais discreto) em
    // linhas próprias, como título › artista › álbum; estreita (capa pequena ao
    // lado) = uma linha "artista • álbum", que cabe na altura da capa.
    let split = wide && album.is_some();
    let mut sub = track.artist.clone();
    if let Some(a) = album.filter(|_| !split) {
        if !sub.is_empty() {
            sub.push_str("  •  ");
        }
        sub.push_str(a);
    }
    let r = text_line(ui, pos + vec2(0.0, 34.0), &sub, theme::font(15.0), theme::text_dim(), width);
    label_rect(ui, r, "np-sub", &sub);
    let mut tags_y = 58.0;
    if let Some(a) = album.filter(|_| split) {
        let r = text_line(ui, pos + vec2(0.0, 56.0), a, theme::font(13.0), theme::text_dim(), width);
        label_rect(ui, r, "np-album", a);
        tags_y = 76.0;
    }
    let mut tags = Vec::new();
    if (v.speed - 1.0).abs() > 0.01 {
        tags.push(format!("Velocidade {}", speed_label(v.speed)));
    }
    if track.is_local() {
        tags.push("Arquivo do PC".to_owned());
    }
    if let Some(gap) = gap_of(track) {
        tags.push(format!("Clipe com {}", gap_words(gap)));
    }
    if !tags.is_empty() {
        let text = tags.join("  •  ");
        let r = text_line(ui, pos + vec2(0.0, tags_y), &text, theme::font(13.0), theme::text_dim(), width);
        label_rect(ui, r, "np-tags", &text);
    }
}

/// Progresso (na cor de destaque) com os tempos e, embaixo, os botões.
fn transport_bar(ui: &mut Ui, st: &mut NowPlayingUi, t: &Transport, position: Duration, rect: Rect, out: &mut Vec<Action>) {
    let total = t.duration.unwrap_or_default().as_secs_f32();
    let now = position.as_secs_f32().min(total);
    let line = Rect::from_min_size(rect.min + vec2(0.0, 4.0), vec2(rect.width(), 14.0));
    let resp = ui.interact(line, ui.scope_id().with("np-seek"), if t.can_seek { Sense::click_and_drag() } else { Sense::hover() });
    resp.widget_info(|| egui::WidgetInfo::slider(t.can_seek, now as f64, SEEK));
    if t.can_seek && total > 0.0 {
        let at = resp.interact_pointer_pos().map(|p| ((p.x - line.left()) / line.width()).clamp(0.0, 1.0));
        if resp.dragged() || resp.drag_started() {
            st.seek = at;
        }
        if resp.drag_stopped() || resp.clicked() {
            if let Some(f) = at.or(st.seek) {
                out.push(Action::SeekTo(Duration::from_secs_f32(f * total)));
            }
            st.seek = None;
        }
        // Teclado: ←/→ com o foco na barra.
        if resp.has_focus() {
            let step = ui.input(|i| i.num_presses(egui::Key::ArrowRight) as f32 - i.num_presses(egui::Key::ArrowLeft) as f32) * 5.0;
            if step != 0.0 {
                out.push(Action::SeekTo(Duration::from_secs_f32((now + step).clamp(0.0, total))));
            }
        }
    } else {
        st.seek = None;
    }
    let frac = st.seek.unwrap_or(if total > 0.0 { now / total } else { 0.0 });
    let hot = t.can_seek && (resp.hovered() || resp.has_focus() || st.seek.is_some());
    let h = if hot { 6.0 } else { 4.0 };
    let bar = Rect::from_center_size(line.center(), vec2(line.width(), h));
    ui.painter().rect_filled(bar, 3, theme::text().gamma_multiply(0.18));
    ui.painter().rect_filled(Rect::from_min_size(bar.min, vec2(bar.width() * frac, h)), 3, theme::accent());
    if hot {
        ui.painter().circle_filled(pos2(bar.left() + bar.width() * frac, bar.center().y), 7.0, theme::accent());
    }
    resp.on_hover_cursor(CursorIcon::PointingHand);
    let y = line.bottom() + 1.0;
    let shown = fmt_duration(Duration::from_secs_f32(frac * total));
    let left = ui.painter().text(pos2(rect.left(), y), Align2::LEFT_TOP, &shown, theme::font(12.0), theme::text_dim());
    label_rect(ui, left, "np-now", &shown);
    let end = fmt_duration(Duration::from_secs_f32(total));
    let right = ui.painter().text(pos2(rect.right(), y), Align2::RIGHT_TOP, &end, theme::font(12.0), theme::text_dim());
    label_rect(ui, right, "np-end", &end);

    // Botões centralizados; coluna estreita fica só com ⏮ ▶ ⏭.
    let all = rect.width() >= 236.0;
    let w = if all { 236.0 } else { 140.0 };
    let row = Rect::from_center_size(pos2(rect.center().x, y + 40.0), vec2(w, 48.0));
    ui.scope_builder(egui::UiBuilder::new().max_rect(row), |ui| {
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let control = |out: &mut Vec<Action>, c: PlayerControl| out.push(Action::Player(c));
            if all {
                let r = super::player_bar::toggle_button(ui, "🔀", 16.0, t.shuffle).on_hover_text(if t.shuffle { "Aleatório: ligado" } else { "Aleatório: desligado" });
                r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Aleatório"));
                if r.clicked() {
                    control(out, PlayerControl::Shuffle);
                }
            }
            if widgets::icon_button(ui, "⏮", 22.0, true).on_hover_text("Anterior").clicked() {
                control(out, PlayerControl::Prev);
            }
            if t.loading {
                let (r, _) = ui.allocate_exact_size(vec2(48.0, 48.0), Sense::hover());
                ui.put(r, egui::Spinner::new().size(28.0).color(theme::text()));
            } else if widgets::play_button(ui, t.playing, 48.0, true).on_hover_text("Reproduzir/pausar (espaço)").clicked() {
                control(out, PlayerControl::TogglePause);
            }
            if widgets::icon_button(ui, "⏭", 22.0, true).on_hover_text("Próxima").clicked() {
                control(out, PlayerControl::Next);
            }
            if all {
                let icon = if t.repeat == Repeat::One { "🔂" } else { "🔁" };
                let r = super::player_bar::toggle_button(ui, icon, 16.0, t.repeat != Repeat::Off).on_hover_text(t.repeat.label());
                r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Repetir"));
                if r.clicked() {
                    control(out, PlayerControl::Repeat);
                }
            }
        });
    });
}

/// Vídeo ocupando a tela inteira: letra discreta embaixo e controles que somem com o
/// mouse parado.
fn full_screen(ui: &mut Ui, st: &mut NowPlayingUi, v: &View<'_>, rect: Rect, out: &mut Vec<Action>) {
    st.video_px = (rect.height() * ui.ctx().pixels_per_point()).round() as u32;
    ui.painter().rect_filled(rect, 0, theme::letterbox());
    let resp = ui.interact(rect, ui.scope_id().with("video-area"), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, "Vídeo da música"));
    if let Some((tex, size)) = v.video.frame {
        // Proporção preservada (faixas pretas quando sobra).
        let k = (rect.width() / size.x.max(1.0)).min(rect.height() / size.y.max(1.0));
        let r = Rect::from_center_size(rect.center(), size * k);
        ui.painter().image(tex, r, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), theme::on_dark());
    } else {
        ui.put(Rect::from_center_size(rect.center(), vec2(40.0, 40.0)), egui::Spinner::new().size(36.0).color(theme::on_dark()));
    }
    let (time, busy) = ui.input(|i| {
        use egui::Event::{MouseWheel, PointerButton, PointerMoved, Touch};
        (i.time, i.events.iter().any(|e| matches!(e, PointerMoved(_) | PointerButton { .. } | MouseWheel { .. } | Touch { .. })))
    });
    if busy || st.moved == 0.0 {
        st.moved = time;
    }
    let playing = v.transport.is_none_or(|t| t.playing);
    let idle = time - st.moved;
    let controls = !playing || st.dragging() || idle < IDLE_SECS;
    if playing && controls && !st.dragging() {
        ui.ctx().request_repaint_after(Duration::from_secs_f64((IDLE_SECS - idle).clamp(0.05, IDLE_SECS)));
    }
    if !controls {
        ui.ctx().set_cursor_icon(CursorIcon::None);
    }
    if resp.double_clicked() {
        out.push(Action::VideoFull(Some(false)));
    }

    let floor = if controls { 132.0 } else { 36.0 };
    if st.full_lyrics {
        if let Some(Some(l)) = v.lyrics.ready() {
            subtitle(ui, v, l, Rect::from_min_max(rect.min, pos2(rect.right(), rect.bottom() - floor)));
        }
    }
    if !controls {
        return;
    }
    // Faixas escuras em cima e embaixo só enquanto os controles aparecem.
    let shade = theme::banner_shade();
    let top = Rect::from_min_size(rect.min, vec2(rect.width(), 96.0));
    let bottom = Rect::from_min_max(pos2(rect.left(), rect.bottom() - 150.0), rect.max);
    ui.painter().add(fade(top, shade, Color32::TRANSPARENT));
    ui.painter().add(fade(bottom, Color32::TRANSPARENT, shade));
    // Texto e ícones sobre o vídeo: sempre claros, em qualquer tema.
    if let Some(t) = v.track {
        let r = text_line(ui, rect.min + vec2(28.0, 20.0), &t.title, theme::font_bold(20.0), theme::on_dark(), rect.width() - 360.0);
        label_rect(ui, r, "np-title", &t.title);
        let r = text_line(ui, rect.min + vec2(28.0, 48.0), &t.artist, theme::font(14.0), theme::on_dark().gamma_multiply(0.8), rect.width() - 360.0);
        label_rect(ui, r, "np-sub", &t.artist);
    }
    if expand_button(ui, Rect::from_center_size(rect.right_top() + vec2(-40.0, 36.0), vec2(38.0, 38.0)), true, FULL_CLOSE, true).clicked() {
        out.push(Action::VideoFull(Some(false)));
    }
    let b = Rect::from_min_size(rect.right_top() + vec2(-238.0, 21.0), vec2(168.0, 30.0));
    let r = ui.interact(b, ui.scope_id().with("full-lyrics"), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
    r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, st.full_lyrics, FULL_LYRICS));
    let (fill, ink) = if st.full_lyrics { (theme::on_dark(), theme::on_light()) } else { (theme::scrim_strong(), theme::on_dark()) };
    ui.painter().rect_filled(b, 15, fill);
    ui.painter().text(b.center(), Align2::CENTER_CENTER, FULL_LYRICS, theme::font_bold(13.0), ink);
    if r.clicked() {
        st.full_lyrics = !st.full_lyrics;
    }
    if let Some(t) = v.transport {
        let w = (rect.width() - 64.0).min(760.0);
        let r = Rect::from_center_size(pos2(rect.center().x, rect.bottom() - 64.0), vec2(w, TRANSPORT_H));
        transport_bar(ui, st, &t, v.position, r, out);
    }
}

/// Retângulo com degradê vertical.
fn fade(r: Rect, top: Color32, bottom: Color32) -> egui::Shape {
    let mut m = egui::Mesh::default();
    for (p, c) in [(r.left_top(), top), (r.right_top(), top), (r.left_bottom(), bottom), (r.right_bottom(), bottom)] {
        m.colored_vertex(p, c);
    }
    m.add_triangle(0, 1, 2);
    m.add_triangle(1, 3, 2);
    egui::Shape::mesh(m)
}

/// Só o verso atual (com romanização e tradução, se ligadas) sobre o vídeo.
fn subtitle(ui: &mut Ui, v: &View<'_>, l: &Lyrics, area: Rect) {
    let Some(i) = l.active_line_at(v.position.as_millis() as u64, v.offset_ms) else { return };
    let pick = |on: bool, list: &Load<Vec<String>>| list.ready().filter(|_| on).and_then(|r| r.get(i)).cloned().unwrap_or_default();
    let lines = [
        (l.lines[i].text.clone(), theme::font_bold(24.0)),
        (pick(v.prefs.romaji, &v.alts.roman), theme::font_bold(18.0)),
        (pick(v.prefs.translate, &v.alts.trans), theme::font(18.0)),
    ];
    let galleys: Vec<_> = lines
        .into_iter()
        .filter(|(t, _)| !t.trim().is_empty())
        .map(|(t, f)| {
            let mut job = egui::text::LayoutJob::simple(t, f, theme::on_dark(), area.width() * 0.8);
            job.halign = Align::Center;
            ui.fonts_mut(|f| f.layout_job(job))
        })
        .collect();
    let (w, h) = galleys.iter().fold((0.0_f32, 0.0), |(w, h), g| (w.max(g.size().x), h + g.size().y + 2.0));
    if galleys.is_empty() {
        return;
    }
    let mut y = area.bottom() - h;
    ui.painter().rect_filled(Rect::from_min_size(pos2(area.center().x - w / 2.0 - 16.0, y - 8.0), vec2(w + 32.0, h + 14.0)), 10, theme::scrim_strong());
    for (k, g) in galleys.into_iter().enumerate() {
        let size = g.size();
        label_rect(ui, Rect::from_min_size(pos2(area.center().x - size.x / 2.0, y), size), ["sub-0", "sub-1", "sub-2"][k.min(2)], g.text());
        ui.painter().galley(pos2(area.center().x, y), g, theme::on_dark());
        y += size.y + 2.0;
    }
}

/// Texto desenhado à mão ganha nome acessível (no egui 0.37 sem `WidgetInfo`
/// nada entra na árvore de acessibilidade).
fn label_rect(ui: &Ui, r: Rect, id: &str, text: &str) {
    let resp = ui.interact(r, ui.scope_id().with(id), Sense::hover());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, text));
}

/// Sem letra: o estado vazio das outras telas, no meio do espaço que seria dela.
fn no_lyrics(ui: &mut Ui, (title, hint): (&str, &str), out: &mut Vec<Action>) {
    ui.add_space(((ui.available_height() - 240.0) / 2.0).clamp(0.0, 260.0));
    widgets::empty_state(ui, "♪", title, hint, None, out);
}

fn lyrics(ui: &mut Ui, st: &mut NowPlayingUi, v: &View<'_>, wide: bool, backdrop: Backdrop, out: &mut Vec<Action>) {
    // v2.1.1: sem letra, não haveria o que mudar. Durante o carregamento ficam, para não
    // piscarem a cada faixa.
    if !matches!(v.lyrics, Load::Ready(None) | Load::Failed(_)) {
        let lyrics = v.lyrics.ready().and_then(Option::as_ref);
        lyrics_view::toolbar(ui, &Tools { prefs: v.prefs, alts: v.alts, lyrics, offset_ms: v.offset_ms, style: true }, out);
        ui.add_space(6.0);
    }
    let l = match v.lyrics {
        Load::Idle | Load::Loading => return widgets::spinner_centered(ui, 48.0),
        Load::Failed(e) => return no_lyrics(ui, (super::panel::LYRICS_FAILED, &super::panel::failed_hint(e)), out),
        Load::Ready(None) => return no_lyrics(ui, super::panel::lyrics_absent(v.track), out),
        Load::Ready(Some(l)) => l,
    };
    let size = match (l.synced, wide) {
        (false, _) => 18.0,
        (true, true) if ui.available_width() >= 560.0 && ui.available_height() >= 380.0 => 34.0,
        (true, true) => 24.0,
        (true, false) => 20.0,
    };
    let size = theme::step(size, v.prefs.zoom);
    let id = ("now-playing-lyrics", st.video_id.clone().unwrap_or_default());
    let room = ui.available_height();
    let empty: &[String] = &[];
    let version = |on: bool, list: &'_ Load<Vec<String>>| if on { list.ready().map(|v| v.to_vec()) } else { None };
    let (roman, trans) = (version(v.prefs.romaji, &v.alts.roman), version(v.prefs.translate, &v.alts.trans));
    let area = egui::ScrollArea::vertical().id_salt(id).auto_shrink([false, false]);
    let shown = area.show(ui, |ui| {
        // Respiro em cima e embaixo: do 1º ao último, o verso atual fica perto do meio.
        ui.add_space(if l.synced { room * 0.36 } else { 24.0 });
        let verses = Verses {
            lyrics: l,
            roman: roman.as_deref().unwrap_or(empty),
            trans: trans.as_deref().unwrap_or(empty),
            style: v.prefs.style,
            centered: true,
            position: v.position,
            offset_ms: v.offset_ms,
            size,
            backdrop,
        };
        lyrics_view::verses(ui, &mut st.follow, &verses, out);
        ui.add_space(12.0);
        if !l.source.is_empty() {
            let align = lyrics_view::align(v.prefs.style, true);
            ui.with_layout(egui::Layout::top_down(align), |ui| ui.label(egui::RichText::new(&l.source).font(theme::font(12.0)).color(theme::text_dim())));
        }
        ui.add_space(if l.synced { room * 0.42 } else { 24.0 });
    });
    // Rolagem manual pausa o acompanhamento (como no site).
    let scrolled = ui.input(|i| i.smooth_scroll_delta.y != 0.0);
    if l.synced && scrolled && ui.rect_contains_pointer(shown.inner_rect) {
        st.follow.on = false;
    }
    if l.synced && !st.follow.on {
        lyrics_view::follow_button(ui, shown.inner_rect, &mut st.follow);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// v1.8.1: o tom do mini-player, em todos os presets e com capas extremas,
    /// mantém texto ≥ 7:1, secundário ≥ 4,5:1 e o destaque da barra ≥ 3:1 (ou o
    /// contraste que o próprio fundo do tema já tinha); senão fica no fundo do tema.
    #[test]
    fn v181_subtle_tint_keeps_text_and_accent_contrast() {
        let covers = [
            Color32::WHITE,
            Color32::BLACK,
            Color32::from_rgb(255, 230, 0),
            Color32::from_rgb(200, 0, 30),
            Color32::from_rgb(255, 0, 51),
            Color32::from_rgb(30, 60, 220),
            Color32::from_rgb(20, 160, 90),
        ];
        let mut tinted = 0;
        for (id, _, p) in theme::presets() {
            for accent in ["", "#22c55e", "#1e3a8a", "#ffd600"] {
                let p = theme::with_accent(p, accent);
                for cover in covers {
                    let c = subtle_tint(cover, p.player, &p);
                    if c == p.player {
                        continue;
                    }
                    tinted += 1;
                    let tag = format!("{id} {accent} {cover:?} → {c:?}");
                    assert!(theme::contrast_ratio(p.text, c) >= 7.0, "{tag}");
                    assert!(theme::contrast_ratio(p.text_dim, c) >= 4.5, "{tag}");
                    assert!(theme::contrast_ratio(p.accent, c) >= theme::contrast_ratio(p.accent, p.player).min(3.0), "{tag}");
                }
            }
        }
        assert!(tinted > 40, "o tom aparece na maioria das combinações ({tinted})");
        // Capa sem cor (branca, preta, cinza): o fundo do tema não muda — o escuro
        // continua escuro (o tom colore, não clareia).
        for (_, _, p) in theme::presets() {
            for gray in [Color32::WHITE, Color32::BLACK, Color32::from_gray(128), Color32::from_rgb(230, 228, 225)] {
                assert_eq!(subtle_tint(gray, p.player, &p), p.player);
            }
        }
    }

    #[test]
    fn v16_readable_tint_keeps_text_contrast_on_any_cover() {
        for p in [theme::Palette::DEFAULT, theme::presets()[4].2] {
            for cover in [Color32::WHITE, Color32::BLACK, Color32::from_rgb(255, 230, 0), Color32::from_rgb(200, 0, 30), Color32::from_rgb(30, 60, 220)] {
                // Paleta explícita (outros testes trocam a global em paralelo).
                let c = tint_over(cover, p.bg, p.text, p.text_dim);
                assert!(theme::contrast_ratio(p.text, c) >= 7.0, "{cover:?} sobre {:?}", p.bg);
                assert!(theme::contrast_ratio(p.text_dim, c) >= 4.5, "{cover:?} sobre {:?}", p.bg);
            }
        }
    }
}
