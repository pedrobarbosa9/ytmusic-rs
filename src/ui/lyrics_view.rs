//! Desenho da letra (v2.1.0), comum à tela Tocando agora e à aba Letras: para cada
//! verso, a linha original, a romanização logo abaixo e a tradução por último, nos seis
//! estilos de [`LyricsStyle`].
//!
//! v2.1.2: cada estilo tem um traço só dele, com e sem tempo por palavra:
//!
//! | Estilo | Verso atual | Os outros | Palavra a palavra |
//! |---|---|---|---|
//! | Classic | cheio, sem enfeite | um só tom | corte seco na posição |
//! | Apple Music | à esquerda, em tamanho cheio | menores, somem com a distância | varredura de borda macia |
//! | Lyric Glow | halo largo (no Claro, na cor de destaque) | um tom recuado | o halo anda com o canto |
//! | Burn | chama em degradê | cantados viram brasa; os próximos, frios | a chama avança |
//! | Opacity Karaoke | cheio | cantados acesos, por cantar quase transparentes | cada palavra acende inteira |
//! | Spotlight | foco de luz com feixe | quase no escuro | o foco segue a palavra |
//!
//! Custo: o texto é medido com cor de marcador e pintado com a cor do momento, então
//! mudar de verso (ou animar o destaque) não refaz layout nem toca no atlas de fontes.
//! Só os versos à vista são pintados. Nada anima com a música parada: o destaque por
//! palavra segue a posição e a troca de verso é uma animação curta do egui.

use std::sync::Arc;
use std::time::Duration;

use eframe::egui::emath::TSTransform;
use eframe::egui::{self, pos2, vec2, Align, Color32, CursorIcon, Galley, Pos2, Rect, Sense, Ui};

use super::actions::Action;
use super::panel::Load;
use super::theme;
use crate::models::{Lyrics, LyricsStyle, Settings, MAX_LYRICS_ZOOM};

/// Rótulos dos botões (grafia pedida para a tela; a dica explica em português).
pub const ROMAJI: &str = "あa Romaji";
pub const TRANSLATION: &str = "文A Translation";
/// Nome acessível do seletor de estilo.
pub const STYLE: &str = "Estilo da letra";
pub const SMALLER: &str = "Letra menor";
pub const LARGER: &str = "Letra maior";

/// Preferências de exibição (salvas em [`crate::models::Settings`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Prefs {
    pub romaji: bool,
    pub translate: bool,
    pub style: LyricsStyle,
    /// Degraus a mais/a menos na escala de fontes ([`theme::step`]).
    pub zoom: i8,
}

impl Prefs {
    pub fn of(s: &Settings) -> Self {
        Self { romaji: s.lyrics_romaji, translate: s.lyrics_translate, style: s.lyrics_style, zoom: s.lyrics_zoom }
    }
}

/// Romanização e tradução da faixa atual, carregadas sob demanda.
#[derive(Debug, Default)]
pub struct Alts {
    pub roman: Load<Vec<String>>,
    pub trans: Load<Vec<String>>,
    /// Idioma de `trans` (mudou nas Configurações = carrega de novo).
    pub lang: String,
}

/// Acompanhamento automático do verso atual.
#[derive(Debug)]
pub struct Follow {
    /// Desliga quando o usuário rola à mão.
    pub on: bool,
    /// Verso em que a rolagem parou e a altura dele no texto: a romanização que chega, o
    /// estilo ou a largura novos mudam a altura, e o verso volta para o meio.
    last: Option<(usize, i32)>,
}

impl Default for Follow {
    fn default() -> Self {
        Self { on: true, last: None }
    }
}

impl Follow {
    /// Volta a acompanhar (botão "Acompanhar a letra" ou faixa nova).
    pub fn resume(&mut self) {
        *self = Self::default();
    }
}

/// O que desenhar.
pub struct Verses<'a> {
    pub lyrics: &'a Lyrics,
    /// Um texto por verso, ou vazio.
    pub roman: &'a [String],
    pub trans: &'a [String],
    pub style: LyricsStyle,
    /// Estilos centralizados ficam no meio (tela cheia) ou à esquerda (painel).
    pub centered: bool,
    pub position: Duration,
    /// Ajuste de sincronia da faixa (ms; > 0 atrasa a letra).
    pub offset_ms: i32,
    /// Tamanho da linha original; as outras duas saem de [`sizes`].
    pub size: f32,
    /// Fundo aproximado atrás do texto (contraste das cores dos estilos).
    pub backdrop: Color32,
}

impl Verses<'_> {
    fn pos_ms(&self) -> Option<u64> {
        u64::try_from(self.position.as_millis() as i64 - self.offset_ms as i64).ok()
    }
}

/// Tamanhos da romanização e da tradução para uma linha original de `main` pt — todos
/// da escala fixa ([`theme::font`]).
pub fn sizes(main: f32) -> (f32, f32) {
    match theme::snap(main) {
        s if s >= 44.0 => (24.0, 20.0),
        s if s >= 34.0 => (20.0, 18.0),
        s if s >= 24.0 => (18.0, 15.0),
        s if s >= 18.0 => (15.0, 14.0),
        _ => (13.0, 13.0),
    }
}

/// Opacidade de um verso a `offset` versos do atual (0 = o atual, negativo = já cantado,
/// positivo = por cantar). Cai (ou fica num tom só) e para num piso: a letra inteira
/// continua legível para quem rola. No Alto Contraste não há queda.
pub fn falloff(style: LyricsStyle, offset: i32, high_contrast: bool) -> f32 {
    if offset == 0 || high_contrast {
        return 1.0;
    }
    let curve: &[f32] = match (style, offset < 0) {
        (LyricsStyle::Classic, _) => &[0.88],
        (LyricsStyle::AppleMusic, _) => &[0.50, 0.40, 0.32, 0.26],
        (LyricsStyle::LyricGlow, _) => &[0.72],
        (LyricsStyle::Burn, true) => &[1.0, 0.92, 0.84],
        (LyricsStyle::Burn, false) => &[0.80],
        (LyricsStyle::OpacityKaraoke, true) => &[0.74],
        (LyricsStyle::OpacityKaraoke, false) => &[0.32],
        (LyricsStyle::Spotlight, _) => &[0.32, 0.25, 0.21],
    };
    curve[(offset.unsigned_abs() as usize - 1).min(curve.len() - 1)]
}

/// Escala dos versos que não são o atual. No *Apple Music* o verso entra crescendo até o
/// tamanho cheio: é o mesmo texto (nenhum tamanho de fonte novo, nenhum layout refeito).
pub fn resting_scale(style: LyricsStyle) -> f32 {
    if style == LyricsStyle::AppleMusic { 0.92 } else { 1.0 }
}

/// *Burn*: quanto da cor de destaque sobra num verso cantado há `offset` versos.
pub fn ember(offset: i32) -> f32 {
    match offset {
        -1 => 0.60,
        -2 => 0.38,
        ..=-3 => 0.20,
        _ => 0.0,
    }
}

/// Lado em que a letra se apoia.
pub fn align(style: LyricsStyle, centered: bool) -> Align {
    if centered && style != LyricsStyle::AppleMusic { Align::Center } else { Align::Min }
}

/// Distância da borda da área em que a linha vai sumindo.
const EDGE: f32 = 40.0;

/// Opacidade de uma linha centrada em `y`: some aos poucos nas bordas da área rolável, em
/// vez de ser cortada ao meio. No Alto Contraste, nunca.
pub fn edge(y: f32, area: Rect, high_contrast: bool) -> f32 {
    if high_contrast {
        return 1.0;
    }
    ((y - area.top()).min(area.bottom() - y) / EDGE).clamp(0.0, 1.0)
}

/// `c` misturada ao texto do tema até ter `min`:1 de contraste sobre `bg`.
fn legible(mut c: Color32, bg: Color32, min: f32) -> Color32 {
    for _ in 0..8 {
        if theme::contrast_ratio(c, bg) >= min {
            break;
        }
        c = c.lerp_to_gamma(theme::text(), 0.25);
    }
    c
}

fn layout(ui: &Ui, text: &str, size: f32, bold: bool, width: f32, align: Align) -> Arc<Galley> {
    let font_id = if bold { theme::font_bold(size) } else { theme::font(size) };
    // Altura de linha fixa: um verso com CJK/Hangul (fonte de reserva) ocupa o mesmo
    // que um latino.
    let format = egui::TextFormat { line_height: Some((font_id.size * 1.3).round()), ..egui::TextFormat::simple(font_id, Color32::PLACEHOLDER) };
    let mut job = egui::text::LayoutJob::single_section(text.to_owned(), format);
    job.wrap.max_width = width;
    job.halign = align;
    ui.fonts_mut(|f| f.layout_job(job))
}

/// Posição dentro de um texto já quebrado em linhas (relativa ao canto do texto).
#[derive(Debug, Clone, Copy, PartialEq)]
struct Mark {
    row: usize,
    x: f32,
}

impl Mark {
    /// Onde fica o byte `at`. `start`: numa quebra de linha, o começo da de baixo (e não o
    /// fim da de cima). Posições vêm de um arquivo/serviço: nunca corta um caractere.
    fn at(g: &Galley, text: &str, at: usize, start: bool) -> Self {
        let chars = text.char_indices().take_while(|(i, _)| *i < at).count();
        let mut c = egui::text::CCursor::new(chars);
        c.prefer_next_row = start;
        let l = g.layout_from_cursor(c);
        Self { row: l.row, x: g.pos_from_layout_cursor(&l).left() }
    }

    /// A fração `t` do caminho até `to`, linha por linha.
    fn toward(self, g: &Galley, to: Mark, t: f32) -> Self {
        let spans: Vec<(usize, f32, f32)> = spans(g, self, to).collect();
        let mut left = t.clamp(0.0, 1.0) * spans.iter().map(|s| s.2 - s.1).sum::<f32>();
        for (row, a, b) in &spans {
            if left <= b - a {
                return Self { row: *row, x: a + left };
            }
            left -= b - a;
        }
        to
    }
}

/// Trechos `(linha, esquerda, direita)` entre duas posições.
fn spans(g: &Galley, from: Mark, to: Mark) -> impl Iterator<Item = (usize, f32, f32)> + '_ {
    g.rows.iter().enumerate().take(to.row + 1).skip(from.row).map(move |(i, row)| {
        let r = row.rect();
        let a = if i == from.row { from.x } else { r.left() };
        let b = if i == to.row { to.x } else { r.right() };
        (i, a, b.max(a))
    })
}

/// Quanto o ponto `x` da linha `row` já foi cantado (0..1), com a borda suavizada em `soft`
/// pontos. A borda sai do começo da linha em 0 e chega ao fim dela em 1.
fn swept(g: &Galley, edge: Mark, soft: f32, row: usize, x: f32) -> f32 {
    if row != edge.row {
        return if row < edge.row { 1.0 } else { 0.0 };
    }
    let r = g.rows[row].rect();
    let progress = (edge.x - r.left()) / r.width().max(1.0);
    ((edge.x - x) / soft + progress).clamp(0.0, 1.0)
}

/// O mesmo texto com uma cor por canto de glifo (`linha, posição`): degradês e varreduras
/// de borda macia saem numa pintura só, sem recorte nem layout novo.
fn tint(g: &Arc<Galley>, color: impl Fn(usize, Pos2) -> Color32) -> Arc<Galley> {
    let mut g = Galley::clone(g);
    for (i, placed) in g.rows.iter_mut().enumerate() {
        let origin = placed.pos.to_vec2();
        for v in &mut Arc::make_mut(&mut placed.row).visuals.mesh.vertices {
            if v.color == Color32::PLACEHOLDER {
                v.color = color(i, v.pos + origin);
            }
        }
    }
    Arc::new(g)
}

/// Pinta os textos de um verso com a escala dele.
struct Pen<'a> {
    ui: &'a Ui,
    to: TSTransform,
}

impl Pen<'_> {
    fn text(&self, clip: Option<Rect>, pos: Pos2, g: &Arc<Galley>, color: Color32, opacity: f32) {
        let mut shape = egui::epaint::TextShape::new(pos, g.clone(), color).with_opacity_factor(opacity);
        if self.to != TSTransform::IDENTITY {
            shape.transform(self.to);
        }
        let seen = self.ui.clip_rect();
        let clip = clip.map_or(seen, |c| (self.to * c.translate(pos.to_vec2())).intersect(seen));
        self.ui.painter().with_clip_rect(clip).add(shape);
    }

    /// O trecho entre `from` e `to` por cima do que já foi pintado.
    fn between(&self, pos: Pos2, g: &Arc<Galley>, from: Mark, to: Mark, color: Color32) {
        for (row, a, b) in spans(g, from, to) {
            let r = g.rows[row].rect();
            if b > a {
                self.text(Some(Rect::from_min_max(pos2(a, r.top()), pos2(b, r.bottom()))), pos, g, color, 1.0);
            }
        }
    }

    /// Halo até `to`: um brilho borrado atrás de cada linha e, rente às letras, o próprio
    /// texto repetido em dois anéis, quase transparente. Sem textura.
    fn glow(&self, pos: Pos2, g: &Arc<Galley>, to: Mark, color: Color32, size: f32, strength: f32) {
        if strength <= 0.02 {
            return;
        }
        let k = (size / 24.0).clamp(0.7, 1.7);
        let painter = self.ui.painter();
        for (row, a, b) in spans(g, Mark { row: 0, x: g.rows.first().map_or(0.0, |r| r.rect().left()) }, to) {
            let r = g.rows[row].rect();
            if b - a > 1.0 {
                let y = pos.y + r.center().y;
                let inset = (size * 0.35).min((b - a) / 2.0);
                painter.add(capsule(pos2(pos.x + a + inset, y), pos2(pos.x + b - inset, y), size * 0.75 + 12.0 * k, color.gamma_multiply(0.26 * strength)));
            }
        }
        for (ring, (radius, alpha, copies)) in [(1.5_f32, 0.15_f32, 8_u32), (3.6, 0.075, 12)].into_iter().enumerate() {
            for i in 0..copies {
                let a = (i as f32 + ring as f32 * 0.5) * std::f32::consts::TAU / copies as f32;
                self.text(None, pos + vec2(a.cos(), a.sin()) * radius * k, g, color, alpha * strength);
            }
        }
    }
}

/// Brilho em volta do segmento `a`–`b`: cheio no meio, nada a `radius` pontos dele. (O
/// `blur_width` do egui deixa um risco no meio quando o borrão passa da altura da forma.)
fn capsule(a: Pos2, b: Pos2, radius: f32, color: Color32) -> egui::Shape {
    const HALF: u32 = 12;
    let mut m = egui::Mesh::default();
    m.colored_vertex(a, color);
    m.colored_vertex(b, color);
    let n = 2 * (HALF + 1);
    let ring = |m: &mut egui::Mesh, r: f32, c: Color32| {
        for (center, from) in [(b, -0.25_f32), (a, 0.25)] {
            for i in 0..=HALF {
                let t = (from + i as f32 * 0.5 / HALF as f32) * std::f32::consts::TAU;
                m.colored_vertex(center + vec2(t.cos(), t.sin()) * r, c);
            }
        }
    };
    ring(&mut m, radius * 0.5, color.gamma_multiply(0.55));
    ring(&mut m, radius, Color32::TRANSPARENT);
    for i in 0..n {
        let (p, q) = (2 + i, 2 + (i + 1) % n);
        let hub = if i <= HALF { 1 } else { 0 };
        m.add_triangle(hub, p, q);
        if i == HALF || i == n - 1 {
            m.add_triangle(0, 1, q);
        }
        m.add_triangle(p, p + n, q);
        m.add_triangle(q, p + n, q + n);
    }
    egui::Shape::mesh(m)
}

/// Luz do *Spotlight*: um foco elíptico atrás do verso e o feixe que desce até ele.
fn spot(center: Pos2, radius: egui::Vec2, top: f32, strength: f32) -> egui::Shape {
    const N: u32 = 48;
    let light = |k: f32| theme::limelight().gamma_multiply(k * strength);
    let mut m = egui::Mesh::default();
    // Feixe: forte no eixo, nada nas bordas, sumindo ao chegar no foco.
    const STEPS: u32 = 8;
    if center.y > top {
        for k in 0..=STEPS {
            let t = k as f32 / STEPS as f32;
            let (y, half) = (egui::lerp(top..=center.y, t), radius.x * egui::lerp(0.08..=0.72, t));
            for (x, a) in [(-half, 0.0), (0.0, 0.42 * (1.0 - t * 0.75)), (half, 0.0)] {
                m.colored_vertex(pos2(center.x + x, y), light(a));
            }
        }
        for k in 0..STEPS {
            // Diagonais espelhadas: com as duas no mesmo sentido, um lado saía apagado.
            let (a, b) = (k * 3, k * 3 + 3);
            for t in [[a, a + 1, b], [a + 1, b + 1, b], [a + 1, a + 2, b + 2], [a + 1, b + 2, b + 1]] {
                m.add_triangle(t[0], t[1], t[2]);
            }
        }
    }
    let base = m.vertices.len() as u32;
    m.colored_vertex(center, light(1.0));
    for (ring, k) in [(0.55_f32, 0.62_f32), (1.0, 0.0)] {
        for i in 0..N {
            let a = i as f32 * std::f32::consts::TAU / N as f32;
            m.colored_vertex(center + vec2(a.cos() * radius.x, a.sin() * radius.y) * ring, light(k));
        }
    }
    for i in 0..N {
        let (a, b) = (base + 1 + i, base + 1 + (i + 1) % N);
        m.add_triangle(base, a, b);
        m.add_triangle(a, a + N, b);
        m.add_triangle(b, a + N, b + N);
    }
    egui::Shape::mesh(m)
}

/// *Burn*: cores da chama, da ponta (cor de destaque) à base.
fn flame(backdrop: Color32) -> (Color32, Color32) {
    let tip = theme::accent();
    // Destaque quente queima em âmbar; frio (azul, verde), na cor do texto.
    let root = if tip.r() >= tip.b() && tip.r() > tip.g() { theme::warning() } else { theme::text() };
    (legible(tip, backdrop, 3.0), legible(tip.lerp_to_gamma(root, 0.80), backdrop, 3.0))
}

/// Desenha todos os versos no `ui` (dentro de uma `ScrollArea`). Clicar num verso com
/// tempo emite o seek; o verso atual é mantido no meio enquanto `follow.on`.
pub fn verses(ui: &mut Ui, follow: &mut Follow, v: &Verses<'_>, out: &mut Vec<Action>) {
    let l = v.lyrics;
    let active = l.active_line_at(v.position.as_millis() as u64, v.offset_ms);
    let width = ui.available_width();
    let align = align(v.style, v.centered);
    let (roman_size, trans_size) = sizes(v.size);
    let stacked = v.roman.iter().chain(v.trans).any(|t| !t.is_empty());
    let gap = if !l.synced { 6.0 } else { (v.size * if stacked { 0.95 } else { 0.6 }).round() };
    ui.spacing_mut().item_spacing.y = gap;
    let hc = theme::high_contrast();
    let (tip, root) = flame(v.backdrop);
    let light = theme::is_light(&theme::current());
    let base = ui.scope_id().with("verse");
    // A luz fica por baixo de todos os versos, também dos que vêm antes dela.
    let under = ui.painter().add(egui::Shape::Noop);
    let mut lights = Vec::new();
    let top = ui.cursor().top();

    for (i, line) in l.lines.iter().enumerate() {
        let blank = line.text.trim().is_empty();
        let text = match (blank, l.synced) {
            (true, true) => "♪",
            (true, false) => " ",
            _ => line.text.as_str(),
        };
        let main = layout(ui, text, v.size, l.synced, width, align);
        let extra = |list: &[String], size: f32, bold: bool| list.get(i).filter(|t| !t.is_empty()).map(|t| (layout(ui, t, size, bold, width, align), t.clone()));
        let roman = extra(v.roman, roman_size, true);
        let trans = extra(v.trans, trans_size, false);
        let h = |g: &Option<(Arc<Galley>, String)>| g.as_ref().map_or(0.0, |(g, _)| g.size().y + 2.0);
        let total = main.size().y + h(&roman) + h(&trans);
        let sense = if l.synced { Sense::click() } else { Sense::hover() };
        let (rect, mut resp) = ui.allocate_exact_size(vec2(width, total), sense);
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, text));

        let current = active == Some(i);
        let at = (i, (rect.top() - top).round() as i32);
        if current && follow.on && follow.last != Some(at) {
            ui.scroll_to_rect(rect, Some(Align::Center));
            follow.last = Some(at);
        }
        if l.synced {
            resp = resp.on_hover_cursor(CursorIcon::PointingHand);
            if resp.clicked() {
                if let Some(to) = l.seek_target(i, v.offset_ms) {
                    out.push(Action::SeekTo(to));
                    follow.on = true;
                }
            }
        }
        if !ui.is_rect_visible(rect) {
            continue;
        }

        let seen = ui.clip_rect();
        let faded = |c: Color32, y: f32| c.gamma_multiply(edge(y, seen, hc));
        let x = if align == Align::Center { rect.center().x } else { rect.left() };
        let pos = pos2(x, rect.top());
        // Versos até o atual (antes do 1º, até o começo da letra): < 0 = já cantado.
        let offset = if !l.synced { 0 } else { active.map_or(i as i32 + 1, |a| i as i32 - a as i32) };
        // 0 → 1 quando o verso entra, 1 → 0 quando sai (só os vizinhos animam).
        let lit = if offset.abs() <= 1 { ui.ctx().animate_bool_with_time(base.with(i), current, 0.28) } else { 0.0 };
        let mut fade = if l.synced { falloff(v.style, offset, hc) } else { 1.0 };
        if l.synced && resp.hovered() {
            fade = fade.max(0.9);
        }
        let scale = if l.synced { egui::lerp(resting_scale(v.style)..=1.0, lit) } else { 1.0 };
        let pivot = pos2(x, rect.center().y).to_vec2();
        let pen = Pen { ui, to: if scale == 1.0 { TSTransform::IDENTITY } else { TSTransform::new(pivot * (1.0 - scale), scale) } };

        // Cor de quem não está sendo cantado e de quem está.
        let idle = match v.style {
            _ if !l.synced => theme::text(),
            LyricsStyle::AppleMusic | LyricsStyle::OpacityKaraoke | LyricsStyle::Spotlight => theme::text().gamma_multiply(fade),
            LyricsStyle::Burn if !hc => theme::text_dim().lerp_to_gamma(tip, ember(offset)).gamma_multiply(fade),
            _ => theme::text_dim().gamma_multiply(fade),
        };
        let on = super::now_playing::active_line_color();
        let mid = rect.top() + main.size().y / 2.0;
        let burn = v.style == LyricsStyle::Burn;
        // `Burn`: o verso cantado esfria devagar até virar brasa.
        let mix = match burn {
            true if !current => ui.ctx().animate_bool_with_time(base.with(("heat", i)), current, 1.2).max(lit),
            true => {
                ui.ctx().animate_bool_with_time(base.with(("heat", i)), true, 0.1);
                lit
            }
            false => lit,
        };
        // Cor da chama na altura `y` do texto: a ponta em cima, a base embaixo.
        let fire = |row: usize, y: f32| {
            let r = main.rows[row].rect();
            tip.lerp_to_gamma(root, (((y - r.top()) / r.height().max(1.0) - 0.22) / 0.56).clamp(0.0, 1.0))
        };
        let seen_at = edge(mid, seen, hc);
        // Halo do *Lyric Glow*: branco sobre escuro; no Claro, branco não aparece e o preto
        // era uma mancha, então a luz vem da cor de destaque.
        let halo = if light { legible(theme::accent(), v.backdrop, 3.0) } else { theme::text() };

        let sung = if current && !blank { v.pos_ms().and_then(|p| l.sung(i, p)) } else { None };
        if let Some((from, to, t)) = sung {
            // Tempo por palavra: por cantar atenuado, cantado por cima.
            let start = Mark { row: 0, x: main.rows.first().map_or(0.0, |r| r.rect().left()) };
            let (from, to) = (Mark::at(&main, text, from, true), Mark::at(&main, text, to, false));
            // Nada cantado ainda: `from` é o próprio começo.
            let edge_at = from.toward(&main, to, t);
            let waiting = theme::text().gamma_multiply(match v.style {
                _ if hc => 0.75,
                LyricsStyle::OpacityKaraoke => 0.32,
                LyricsStyle::AppleMusic | LyricsStyle::Spotlight => 0.42,
                _ => 0.5,
            });
            let soft = v.size * 0.9;
            match v.style {
                LyricsStyle::AppleMusic => {
                    let g = tint(&main, |row, p| waiting.lerp_to_gamma(on, swept(&main, edge_at, soft, row, p.x)));
                    pen.text(None, pos, &g, on, seen_at);
                }
                LyricsStyle::OpacityKaraoke => {
                    pen.text(None, pos, &main, waiting, seen_at);
                    pen.between(pos, &main, start, from, faded(on, mid));
                    // A palavra atual acende por igual, sem varredura.
                    pen.between(pos, &main, from, to, faded(on.gamma_multiply(t * (2.0 - t)), mid));
                }
                LyricsStyle::LyricGlow => {
                    let g = tint(&main, |row, p| halo.gamma_multiply(swept(&main, edge_at, soft, row, p.x)));
                    pen.glow(pos, &g, edge_at, halo, v.size, lit * seen_at);
                    pen.text(None, pos, &main, waiting, seen_at);
                    pen.between(pos, &main, start, edge_at, faded(on, mid));
                }
                LyricsStyle::Burn => {
                    let g = tint(&main, |row, p| fire(row, p.y).gamma_multiply(swept(&main, edge_at, soft, row, p.x)));
                    pen.glow(pos - vec2(0.0, v.size * 0.06), &g, edge_at, tip, v.size, lit * 0.85 * seen_at);
                    pen.text(None, pos, &main, waiting, seen_at);
                    pen.between(pos, &tint(&main, |row, p| fire(row, p.y).gamma_multiply(seen_at)), start, edge_at, tip);
                }
                LyricsStyle::Classic | LyricsStyle::Spotlight => {
                    pen.text(None, pos, &main, waiting, seen_at);
                    pen.between(pos, &main, start, edge_at, faded(on, mid));
                }
            }
            if v.style == LyricsStyle::Spotlight {
                let r = main.rows[edge_at.row].rect();
                let at = pos2(pos.x + edge_at.x, pos.y + r.center().y);
                lights.push(spot(at, vec2(v.size * 5.0, v.size * 1.9), seen.top(), lit));
            }
        } else {
            let all = main.rows.last().map_or(Mark { row: 0, x: 0.0 }, |r| Mark { row: main.rows.len() - 1, x: r.rect().right() });
            match v.style {
                LyricsStyle::Spotlight if lit > 0.0 => {
                    let at = pos2(pos.x + main.rect.center().x, rect.center().y);
                    lights.push(spot(at, vec2(main.size().x * 0.5 + v.size * 2.4, total * 0.5 + v.size * 1.3), seen.top(), lit));
                }
                LyricsStyle::LyricGlow => pen.glow(pos, &main, all, halo, v.size, lit * seen_at),
                LyricsStyle::Burn if lit > 0.0 => {
                    let g = tint(&main, |row, p| fire(row, p.y));
                    pen.glow(pos - vec2(0.0, v.size * 0.06), &g, all, tip, v.size, lit * 0.85 * seen_at);
                }
                _ => {}
            }
            if burn && l.synced && mix > 0.0 {
                let g = tint(&main, |row, p| idle.lerp_to_gamma(fire(row, p.y), mix));
                pen.text(None, pos, &g, tip, seen_at);
            } else {
                pen.text(None, pos, &main, faded(idle.lerp_to_gamma(on, mix), mid), 1.0);
            }
        }

        let mut y = rect.top() + main.size().y + 2.0;
        // Romanização mais firme que a tradução, as duas abaixo do original.
        let tones = [
            (&roman, theme::text().gamma_multiply(0.86), theme::text_dim().gamma_multiply(fade)),
            (&trans, theme::text_dim(), theme::text_dim().gamma_multiply(fade * 0.85)),
        ];
        for (k, (slot, on, idle)) in tones.into_iter().enumerate() {
            let Some((g, text)) = slot else { continue };
            let color = if l.synced { idle.lerp_to_gamma(on, lit) } else { theme::text_dim() };
            pen.text(None, pos2(x, y), g, faded(color, y + g.size().y / 2.0), 1.0);
            let r = Rect::from_min_size(pos2(rect.left(), y), vec2(width, g.size().y));
            ui.interact(r, base.with(("alt", k, i)), Sense::hover()).widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, text));
            y += g.size().y + 2.0;
        }
    }
    if !lights.is_empty() {
        ui.painter().set(under, egui::Shape::Vec(lights));
    }
}

/// Botão alternável em formato de pílula.
fn toggle_pill(ui: &mut Ui, label: &str, on: bool) -> egui::Response {
    let (fill, color, stroke) = if on {
        (theme::text(), theme::on_light(), egui::Stroke::NONE)
    } else {
        (Color32::TRANSPARENT, theme::text(), egui::Stroke::new(1.0_f32, theme::outline()))
    };
    let b = egui::Button::new(egui::RichText::new(label).font(theme::font_bold(13.0)).color(color)).fill(fill).stroke(stroke).corner_radius(15).min_size(vec2(0.0, 30.0));
    let r = ui.add(b);
    r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, label));
    r.on_hover_cursor(CursorIcon::PointingHand)
}

/// Situação de uma versão ligada, para a dica do botão.
fn status_hint(load: &Load<Vec<String>>, nothing: &str) -> Option<String> {
    match load {
        Load::Loading => Some("Carregando…".into()),
        Load::Failed(_) => Some("Indisponível agora; desligue e ligue para tentar de novo.".into()),
        Load::Ready(v) if v.iter().all(String::is_empty) => Some(nothing.into()),
        _ => None,
    }
}

/// As duas pílulas (`あa Romaji`, `文A Translation`).
pub fn version_pills(ui: &mut Ui, prefs: Prefs, alts: &Alts, out: &mut Vec<Action>) {
    let hint = |title: &str, extra: Option<String>| match extra {
        Some(e) => format!("{title}\n{e}"),
        None => title.to_owned(),
    };
    let mut romaji = |ui: &mut Ui| {
        let extra = prefs.romaji.then(|| status_hint(&alts.roman, "Esta letra já está no alfabeto latino (ou não tem leitura disponível).")).flatten();
        let r = toggle_pill(ui, ROMAJI, prefs.romaji);
        if r.on_hover_text(hint("Romanização: a pronúncia em letras latinas sob cada verso (feita no próprio PC)", extra)).clicked() {
            out.push(Action::LyricsRomaji(!prefs.romaji));
        }
    };
    // Romaji sempre à esquerda, também num layout da direita para a esquerda.
    let rtl = ui.layout().prefer_right_to_left();
    if !rtl {
        romaji(ui);
    }
    let extra = prefs.translate.then(|| status_hint(&alts.trans, "A letra já está no seu idioma.")).flatten();
    let r = toggle_pill(ui, TRANSLATION, prefs.translate);
    let picked = r.on_hover_text(hint("Tradução sob cada verso (os versos são enviados ao serviço MyMemory; o idioma fica em Configurações › Aparência)", extra)).clicked();
    if rtl {
        romaji(ui);
    }
    if picked {
        out.push(Action::LyricsTranslation(!prefs.translate));
    }
}

/// A− / A+: tamanho da letra.
pub fn size_controls(ui: &mut Ui, zoom: i8, out: &mut Vec<Action>) {
    for (text, name, step) in [("A−", SMALLER, -1_i8), ("A+", LARGER, 1)] {
        let enabled = (zoom + step).abs() <= MAX_LYRICS_ZOOM;
        let b = egui::Button::new(egui::RichText::new(text).font(theme::font(13.0))).corner_radius(12).min_size(vec2(34.0, 26.0));
        let r = ui.add_enabled(enabled, b);
        r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, name));
        if r.on_hover_text(name).clicked() {
            out.push(Action::LyricsZoom(step));
        }
    }
}

/// Seletor de estilo.
pub fn style_picker(ui: &mut Ui, style: LyricsStyle, out: &mut Vec<Action>) {
    ui.name_inputs(STYLE, |ui| {
        egui::ComboBox::from_id_salt("lyrics-style").width(138.0).selected_text(egui::RichText::new(style.label()).font(theme::font(13.0))).show_ui(ui, |ui| {
            for s in LyricsStyle::ALL {
                if ui.selectable_label(s == style, s.label()).on_hover_text(s.describe()).clicked() && s != style {
                    out.push(Action::LyricsStyle(s));
                }
            }
        })
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A queda nunca aumenta com a distância, tem piso e some no Alto Contraste.
    #[test]
    fn v210_falloff_is_monotonic_with_a_floor() {
        for s in LyricsStyle::ALL {
            for side in [-1, 1] {
                let f: Vec<f32> = (0..40).map(|d| falloff(s, d * side, false)).collect();
                assert_eq!(f[0], 1.0);
                assert!(f.windows(2).all(|w| w[1] <= w[0]), "{s:?}: {f:?}");
                assert!(f[39] >= 0.2, "{s:?} continua legível ao rolar");
                assert!((1..9).all(|d| falloff(s, d * side, true) == 1.0), "{s:?} no Alto Contraste");
            }
        }
    }

    /// v2.1.2: dois estilos nunca são a mesma coisa em volta do verso atual — antes, *Classic*
    /// e *Lyric Glow* só diferiam pelo halo, e *Apple Music* e *Opacity Karaoke* eram iguais.
    #[test]
    fn v212_styles_differ_around_the_current_line() {
        let around = |s: LyricsStyle| -> Vec<i32> {
            let mut v: Vec<f32> = (-4..=4).map(|o| falloff(s, o, false) + if s == LyricsStyle::Burn { ember(o) } else { 0.0 }).collect();
            v.extend([resting_scale(s), if align(s, true) == Align::Min { 0.0 } else { 1.0 }]);
            v.iter().map(|x| (x * 100.0).round() as i32).collect()
        };
        for (i, a) in LyricsStyle::ALL.into_iter().enumerate() {
            for b in &LyricsStyle::ALL[i + 1..] {
                let far = around(a).iter().zip(around(*b)).map(|(x, y)| (x - y).abs()).max().unwrap();
                assert!(far >= 14, "{a:?} × {b:?}: diferença máxima de {far}%");
            }
        }
        // O que dá nome a cada um.
        let k = LyricsStyle::OpacityKaraoke;
        assert!(falloff(k, -1, false) > falloff(k, 1, false) * 2.0, "cantado aceso, por cantar apagado");
        assert!(ember(-1) > ember(-2) && ember(-2) > ember(-9) && ember(1) == 0.0, "a brasa esfria; o que vem é frio");
        assert!(falloff(LyricsStyle::AppleMusic, 4, false) < falloff(LyricsStyle::AppleMusic, 1, false) * 0.6);
        let near = |s| falloff(s, 1, false).max(falloff(s, -1, false));
        assert!(LyricsStyle::ALL.into_iter().all(|s| s == LyricsStyle::Spotlight || near(s) > near(LyricsStyle::Spotlight)), "no Spotlight a plateia é a mais escura");
    }

    /// A varredura anda por todas as linhas de um verso quebrado, sem voltar nem passar do
    /// fim, e o primeiro e o último glifo ficam de fato apagado e aceso.
    #[test]
    fn v212_sweep_crosses_wrapped_lines() {
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(Default::default(), |ui| {
            for text in ["uma frase que quebra em várias linhas estreitas", "夢を見るのも悪くないでしょう夢を見るのも", "Я помню чудное мгновенье передо мной"] {
                for halign in [Align::Min, Align::Center] {
                    let mut job = egui::text::LayoutJob::simple(text.to_owned(), egui::FontId::proportional(18.0), Color32::PLACEHOLDER, 120.0);
                    job.halign = halign;
                    let g = ui.fonts_mut(|f| f.layout_job(job));
                    assert!(g.rows.len() >= 2, "{text}");
                    let (a, b) = (Mark::at(&g, text, 0, true), Mark::at(&g, text, text.len(), false));
                    assert_eq!((a.row, b.row), (0, g.rows.len() - 1));
                    let steps: Vec<Mark> = (0..=50).map(|k| a.toward(&g, b, k as f32 / 50.0)).collect();
                    assert!(steps.windows(2).all(|w| w[1].row > w[0].row || (w[1].row == w[0].row && w[1].x >= w[0].x - 0.01)), "{text}: {steps:?}");
                    assert!((steps[50].x - b.x).abs() < 0.5 && steps[50].row == b.row);
                    let (first, last) = (g.rows[0].rect(), g.rows[b.row].rect());
                    assert_eq!(swept(&g, a, 16.0, 0, first.left()), 0.0, "no começo, nada aceso");
                    assert_eq!(swept(&g, b, 16.0, b.row, last.right()), 1.0, "no fim, tudo aceso");
                    assert_eq!((swept(&g, b, 16.0, 0, first.right()), swept(&g, a, 16.0, b.row, last.left())), (1.0, 0.0));
                }
            }
            // Byte no meio de um caractere, ou além do fim: sem pânico.
            let g = ui.fonts_mut(|f| f.layout_job(egui::text::LayoutJob::simple("夢を".into(), egui::FontId::proportional(18.0), Color32::PLACEHOLDER, 300.0)));
            for at in 0..12 {
                let m = Mark::at(&g, "夢を", at, at % 2 == 0);
                assert!(m.x.is_finite() && m.row == 0);
            }
        });
        out.textures_delta.clear();
    }

    #[test]
    fn v210_edges_fade_out() {
        let area = Rect::from_min_max(pos2(0.0, 100.0), pos2(10.0, 500.0));
        assert_eq!([100.0, 120.0, 300.0, 480.0, 520.0].map(|y| edge(y, area, false)), [0.0, 0.5, 1.0, 0.5, 0.0]);
        assert_eq!(edge(100.0, area, true), 1.0);
    }

    /// Só tamanhos da escala, em hierarquia: original > romanização ≥ tradução.
    #[test]
    fn v210_stacked_sizes_stay_on_the_scale() {
        for main in [15.0, 18.0, 20.0, 24.0, 34.0, 44.0] {
            let (r, t) = sizes(main);
            assert!(main > r && r >= t, "{main}: {r}/{t}");
            assert_eq!((theme::snap(r), theme::snap(t)), (r, t));
        }
    }
}
