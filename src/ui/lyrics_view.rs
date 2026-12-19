//! Desenho da letra (v2.1.0), comum à tela Tocando agora e à aba Letras: para cada
//! verso, a linha original, a romanização logo abaixo e a tradução por último, nos seis
//! estilos de [`LyricsStyle`].
//!
//! v2.1.3: estilos refeitos a partir de referências reais (temas da comunidade do Better
//! Lyrics, AMLL, Spotify e Musixmatch): só os princípios visuais, nenhum código.
//!
//! | Estilo | Verso atual | Já cantados | Por cantar | Palavra a palavra |
//! |---|---|---|---|---|
//! | Classic | cheio, sem enfeite | um tom só | o mesmo tom | corte seco na posição |
//! | Apple Music | à esquerda, em tamanho cheio | menores, recuam com a distância | idem | varredura de borda macia |
//! | Lyric Glow | halo difuso (no Claro, na cor de destaque) | quase apagados | os próximos à vista | o halo anda com o canto |
//! | Burn | queima ao longo da linha, a frente em brasa viva | brasa que esfria | quase acesos, intactos | a frente segue a palavra |
//! | Opacity Karaoke | acende ao longo da linha | meio-tom | bem recuados | cada palavra acende inteira |
//! | Spotlight | maior e nítido, no centro | recuam rápido | idem | só a palavra atual em cheio |
//!
//! Contraste (v2.1.3): a opacidade de quem recua parte da **menor ainda legível** sobre o
//! fundo daquela altura ([`faint`]: 3:1 para texto grande, 4,5:1 para o resto), então
//! nenhum estilo some com capa clara, colorida ou no tema Claro.
//!
//! Custo: o texto é medido com cor de marcador e pintado com a cor do momento, então
//! mudar de verso (ou animar o destaque) não refaz layout nem toca no atlas de fontes.
//! Só os versos à vista são pintados. Nada anima com a música parada: o preenchimento
//! segue a posição e a troca de verso é uma animação curta do egui.

use std::sync::Arc;
use std::time::Duration;

use eframe::egui::emath::TSTransform;
use eframe::egui::{self, pos2, vec2, Align, Color32, CursorIcon, Galley, Pos2, Rect, Sense, Ui};

use super::actions::Action;
use super::panel::Load;
use super::theme;
use crate::models::{lyrics_offset_label, Lyrics, LyricsStyle, Settings, LYRICS_OFFSET_JUMP_MS, LYRICS_OFFSET_STEP_MS, MAX_LYRICS_ZOOM};

/// Rótulos dos botões (grafia pedida para a tela; a dica explica em português).
pub const ROMAJI: &str = "あa Romaji";
pub const TRANSLATION: &str = "文A Translation";
/// v2.1.3: o mesmo botão sem a palavra (letra já latina ou coluna estreita).
const ROMAJI_SHORT: &str = "あa";
/// Nome acessível do seletor de estilo.
pub const STYLE: &str = "Estilo da letra";
pub const SMALLER: &str = "Letra menor";
pub const LARGER: &str = "Letra maior";
pub const NORMAL_SIZE: &str = "Tamanho normal da letra";
/// v2.1.3: botão único com tamanho e sincronia.
pub const ADJUST: &str = "Ajustes da letra: tamanho e sincronia";
pub const SYNC_EARLIER: &str = "Adiantar a letra 0,5 s";
pub const SYNC_LATER: &str = "Atrasar a letra 0,5 s";
pub const SYNC_MUCH_EARLIER: &str = "Adiantar a letra 5 s";
pub const SYNC_MUCH_LATER: &str = "Atrasar a letra 5 s";
/// v2.1.5: aviso da letra com os tempos da faixa do álbum sobre um clipe de outra duração.
pub const SHIFTED: &str = "Tempos da faixa do álbum: neste clipe a letra pode sair do lugar.";
const SHIFTED_HINT: &str = "O clipe tem outra duração (cena, introdução ou corte).\nAjuste a sincronia em Aa ⏱: fica salva para este clipe.";
pub const SYNC_RESET: &str = "Zerar a sincronia da letra";
pub const FOLLOW: &str = "↻  Acompanhar a letra";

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

/// v2.1.3: cor atrás da letra em cada altura (na Tocando agora, o degradê da capa).
#[derive(Debug, Clone, Copy, Default)]
pub struct Backdrop([(f32, Color32); 3]);

impl Backdrop {
    pub fn flat(c: Color32) -> Self {
        Self([(0.0, c); 3])
    }

    /// Paradas `(y, cor)` de cima para baixo.
    pub fn gradient(stops: [(f32, Color32); 3]) -> Self {
        Self(stops)
    }

    pub fn at(&self, y: f32) -> Color32 {
        let [a, b, c] = self.0;
        let (p, q) = if y < b.0 { (a, b) } else { (b, c) };
        let t = if q.0 > p.0 { ((y - p.0) / (q.0 - p.0)).clamp(0.0, 1.0) } else { 1.0 };
        over(p.1, q.1, t)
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
    /// Fundo atrás do texto (contraste das cores dos estilos).
    pub backdrop: Backdrop,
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

/// Quanto um verso a `offset` versos do atual (0 = o atual, negativo = já cantado, positivo =
/// por cantar) sobressai do mínimo legível: 0 = só o contraste exigido ([`faint`]), 1 = cor
/// cheia. Nunca aumenta com a distância.
pub fn presence(style: LyricsStyle, offset: i32) -> f32 {
    if offset == 0 {
        return 1.0;
    }
    let curve: &[f32] = match (style, offset < 0) {
        (LyricsStyle::Classic, _) => &[0.30],
        (LyricsStyle::AppleMusic, _) => &[0.40, 0.24, 0.10, 0.0],
        (LyricsStyle::LyricGlow, true) => &[0.06, 0.0],
        (LyricsStyle::LyricGlow, false) => &[0.48, 0.30, 0.14, 0.0],
        // A brasa tem cor própria ([`ember`]); o que falta queimar está quase aceso.
        (LyricsStyle::Burn, true) => &[1.0],
        (LyricsStyle::Burn, false) => &[0.66, 0.58, 0.50],
        (LyricsStyle::OpacityKaraoke, true) => &[0.52],
        (LyricsStyle::OpacityKaraoke, false) => &[0.0],
        (LyricsStyle::Spotlight, _) => &[0.16, 0.06, 0.0],
    };
    curve[(offset.unsigned_abs() as usize - 1).min(curve.len() - 1)]
}

/// Escala dos versos que não são o atual. O verso entra crescendo até o tamanho cheio: é o
/// mesmo texto (nenhum tamanho de fonte novo, nenhum layout refeito).
pub fn resting_scale(style: LyricsStyle) -> f32 {
    match style {
        LyricsStyle::AppleMusic => 0.92,
        LyricsStyle::Spotlight => 0.82,
        _ => 1.0,
    }
}

/// *Burn*: quanto da cor de destaque sobra num verso cantado há `offset` versos.
pub fn ember(offset: i32) -> f32 {
    match offset {
        -1 => 0.85,
        -2 => 0.60,
        ..=-3 => 0.38,
        _ => 0.0,
    }
}

/// Lado em que a letra se apoia.
pub fn align(style: LyricsStyle, centered: bool) -> Align {
    if centered && style != LyricsStyle::AppleMusic { Align::Center } else { Align::Min }
}

/// Contraste mínimo de um texto de `size` pontos em negrito (WCAG 2.x AA: ≥ 14 pt negrito =
/// 18,66 px conta como texto grande).
pub fn needed(size: f32) -> f32 {
    if size >= 18.66 { 3.0 } else { 4.5 }
}

/// `ink` com opacidade `t` sobre `bg`, como o egui compõe (no espaço gama).
fn over(bg: Color32, ink: Color32, t: f32) -> Color32 {
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round().clamp(0.0, 255.0) as u8;
    Color32::from_rgb(l(bg.r(), ink.r()), l(bg.g(), ink.g()), l(bg.b(), ink.b()))
}

/// Menor opacidade com que `ink` ainda tem `min`:1 de contraste sobre `bg`.
pub fn faint(ink: Color32, bg: Color32, min: f32) -> f32 {
    // Folga para o arredondamento das cores na composição.
    let min = min + 0.08;
    let (mut lo, mut hi) = (0.0, 1.0);
    for _ in 0..8 {
        let mid = (lo + hi) / 2.0;
        if theme::contrast_ratio(over(bg, ink, mid), bg) >= min {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    hi
}

/// `ink` recuada: `rest` 0 = no limite do legível, 1 = cheia.
pub fn dimmed(ink: Color32, bg: Color32, min: f32, rest: f32) -> Color32 {
    ink.gamma_multiply(egui::lerp(faint(ink, bg, min)..=1.0, rest))
}

/// Esmaecimento da letra nas bordas da área rolável: cada ponto do texto some aos poucos, em
/// vez de a linha ser cortada ao meio. No Alto Contraste, nunca.
#[derive(Debug, Clone, Copy)]
pub struct Mask {
    top: f32,
    bottom: f32,
    depth: f32,
}

impl Mask {
    pub fn new(area: Rect, high_contrast: bool) -> Self {
        let depth = if high_contrast { 0.0 } else { (area.height() * 0.17).clamp(28.0, 110.0) };
        Self { top: area.top(), bottom: area.bottom(), depth }
    }

    pub fn at(&self, y: f32) -> f32 {
        if self.depth <= 0.0 {
            return 1.0;
        }
        let t = ((y - self.top).min(self.bottom - y) / self.depth).clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    }

    /// O trecho inteiro está fora do esmaecimento?
    fn clear(&self, top: f32, bottom: f32) -> bool {
        self.depth <= 0.0 || (top >= self.top + self.depth && bottom <= self.bottom - self.depth)
    }
}

/// `c` misturada ao texto do tema até ter `min`:1 de contraste sobre `bg`.
fn legible(mut c: Color32, bg: Color32, min: f32) -> Color32 {
    for _ in 0..12 {
        if theme::contrast_ratio(c, bg) >= min {
            break;
        }
        c = c.lerp_to_gamma(theme::text(), 0.18);
    }
    c
}

fn layout(ui: &Ui, text: &str, size: f32, bold: bool, width: f32, align: Align) -> Arc<Galley> {
    let font_id = if bold { theme::font_bold(size) } else { theme::font(size) };
    // Altura de linha fixa: um verso com CJK/Hangul (fonte de reserva) ocupa o mesmo
    // que um latino.
    let format = egui::TextFormat { line_height: Some((font_id.size * 1.26).round()), ..egui::TextFormat::simple(font_id, Color32::PLACEHOLDER) };
    let mut job = egui::text::LayoutJob::single_section(text.to_owned(), format);
    job.wrap.max_width = width;
    job.halign = align;
    ui.fonts_mut(|f| f.layout_job(job))
}

/// v2.1.3: o mesmo texto quebrado no mesmo número de linhas, mas equilibradas (sem uma
/// palavra órfã na última). Os tamanhos tentados ficam no cache de layout do egui.
fn balanced(ui: &Ui, g: Arc<Galley>, text: &str, size: f32, bold: bool, width: f32, align: Align) -> Arc<Galley> {
    let rows = g.rows.len();
    if rows < 2 {
        return g;
    }
    let mut w = g.rows.iter().map(|r| r.rect().width()).sum::<f32>() / rows as f32 * 1.04;
    while w < width * 0.97 {
        let t = layout(ui, text, size, bold, w, align);
        if t.rows.len() <= rows {
            return t;
        }
        w *= 1.07;
    }
    g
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

    fn first(g: &Galley) -> Self {
        Self { row: 0, x: g.rows.first().map_or(0.0, |r| r.rect().left()) }
    }

    fn last(g: &Galley) -> Self {
        g.rows.last().map_or(Self { row: 0, x: 0.0 }, |r| Self { row: g.rows.len() - 1, x: r.rect().right() })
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

/// O mesmo texto com uma cor por canto de glifo (`linha, posição, cor atual`): degradês,
/// varreduras de borda macia e o esmaecimento das bordas saem numa pintura só, sem recorte
/// nem layout novo.
fn recolor(g: &Arc<Galley>, color: impl Fn(usize, Pos2, Color32) -> Color32) -> Arc<Galley> {
    let mut g = Galley::clone(g);
    for (i, placed) in g.rows.iter_mut().enumerate() {
        let origin = placed.pos.to_vec2();
        for v in &mut Arc::make_mut(&mut placed.row).visuals.mesh.vertices {
            v.color = color(i, v.pos + origin, v.color);
        }
    }
    Arc::new(g)
}

/// [`recolor`] só do que ainda tem a cor de marcador.
fn tint(g: &Arc<Galley>, color: impl Fn(usize, Pos2) -> Color32) -> Arc<Galley> {
    recolor(g, |row, p, c| if c == Color32::PLACEHOLDER { color(row, p) } else { c })
}

/// Pinta os textos de um verso com a escala dele, esmaecidos nas bordas da área.
struct Pen<'a> {
    ui: &'a Ui,
    to: TSTransform,
    mask: Mask,
}

impl Pen<'_> {
    fn text(&self, clip: Option<Rect>, pos: Pos2, g: &Arc<Galley>, color: Color32, opacity: f32) {
        let y = |y: f32| (self.to * pos2(pos.x, pos.y + y)).y;
        let g = if self.mask.clear(y(g.rect.top()), y(g.rect.bottom())) {
            g.clone()
        } else {
            recolor(g, |_, p, c| if c == Color32::PLACEHOLDER { color } else { c }.gamma_multiply(self.mask.at(y(p.y))))
        };
        let mut shape = egui::epaint::TextShape::new(pos, g, color).with_opacity_factor(opacity);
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

    /// Halo até `to`: uma luz difusa atrás de cada linha e, rente às letras, o próprio texto
    /// repetido em dois anéis quase transparentes. Sem textura.
    fn glow(&self, pos: Pos2, g: &Arc<Galley>, to: Mark, color: Color32, size: f32, strength: f32) {
        if strength <= 0.02 {
            return;
        }
        let k = (size / 24.0).clamp(0.7, 1.7);
        for (row, a, b) in spans(g, Mark::first(g), to) {
            let r = g.rows[row].rect();
            if b - a > 1.0 {
                let y = pos.y + r.center().y;
                let inset = (size * 0.35).min((b - a) / 2.0);
                let light = color.gamma_multiply(0.26 * strength * self.mask.at(y));
                self.ui.painter().add(capsule(pos2(pos.x + a + inset, y), pos2(pos.x + b - inset, y), size * 0.95 + 16.0 * k, light));
            }
        }
        // Discretos: fortes demais, engrossam o traço e a letra parece borrada.
        for (ring, (radius, alpha, copies)) in [(1.6_f32, 0.07_f32, 8_u32), (3.6, 0.045, 12)].into_iter().enumerate() {
            for i in 0..copies {
                let a = (i as f32 + ring as f32 * 0.5) * std::f32::consts::TAU / copies as f32;
                self.text(None, pos + vec2(a.cos(), a.sin()) * radius * k, g, color, alpha * strength);
            }
        }
    }

    /// *Burn*: o clarão na frente da queima.
    fn flare(&self, pos: Pos2, g: &Arc<Galley>, edge: Mark, color: Color32, size: f32, strength: f32) {
        let Some(r) = g.rows.get(edge.row).map(|r| r.rect()).filter(|_| strength > 0.02) else { return };
        let y = pos.y + r.center().y;
        let from = (edge.x - size * 1.5).max(r.left()).min(edge.x);
        let light = color.gamma_multiply(0.42 * strength * self.mask.at(y));
        self.ui.painter().add(capsule(pos2(pos.x + from, y), pos2(pos.x + edge.x, y), size * 1.15, light));
    }
}

/// Brilho em volta do segmento `a`–`b`: cheio no meio, nada a `radius` pontos dele. (O
/// `blur_width` do egui deixa um risco no meio quando o borrão passa da altura da forma.)
fn capsule(a: Pos2, b: Pos2, radius: f32, color: Color32) -> egui::Shape {
    const HALF: u32 = 12;
    // Queda suave (gaussiana aproximada): sem um contorno visível onde a luz acaba.
    const RINGS: [(f32, f32); 5] = [(0.25, 0.84), (0.45, 0.56), (0.65, 0.28), (0.84, 0.08), (1.0, 0.0)];
    let mut m = egui::Mesh::default();
    m.colored_vertex(a, color);
    m.colored_vertex(b, color);
    let n = 2 * (HALF + 1);
    for (r, k) in RINGS {
        let c = color.gamma_multiply(k);
        for (center, from) in [(b, -0.25_f32), (a, 0.25)] {
            for i in 0..=HALF {
                let t = (from + i as f32 * 0.5 / HALF as f32) * std::f32::consts::TAU;
                m.colored_vertex(center + vec2(t.cos(), t.sin()) * r * radius, c);
            }
        }
    }
    for i in 0..n {
        let (p, q) = (2 + i, 2 + (i + 1) % n);
        let hub = if i <= HALF { 1 } else { 0 };
        m.add_triangle(hub, p, q);
        if i == HALF || i == n - 1 {
            m.add_triangle(0, 1, q);
        }
        for ring in 0..RINGS.len() as u32 - 1 {
            let (p, q) = (p + ring * n, q + ring * n);
            m.add_triangle(p, p + n, q);
            m.add_triangle(q, p + n, q + n);
        }
    }
    egui::Shape::mesh(m)
}

/// *Burn*: cores da queima: o corpo (cor de destaque) e a frente, mais quente e clara.
fn flame(bg: Color32, min: f32) -> (Color32, Color32) {
    let body = theme::accent();
    // Destaque quente queima em âmbar; frio (azul, verde), na cor do texto.
    let front = if body.r() >= body.b() && body.r() > body.g() { theme::warning() } else { theme::text() };
    (legible(body, bg, min), legible(body.lerp_to_gamma(front, 0.85), bg, min))
}

/// Cor de um verso a `offset` versos do atual (nunca a do atual), com a presença `rest` da
/// animação, sobre `bg`.
pub fn resting_color(style: LyricsStyle, offset: i32, rest: f32, bg: Color32, min: f32) -> Color32 {
    if theme::high_contrast() {
        return theme::text_dim();
    }
    if style == LyricsStyle::Burn && offset < 0 {
        return legible(theme::text_dim().lerp_to_gamma(theme::accent(), ember(offset)), bg, min);
    }
    dimmed(theme::text(), bg, min, rest)
}

/// Desenha todos os versos no `ui` (dentro de uma `ScrollArea`). Clicar num verso com
/// tempo emite o seek; o verso atual é mantido no meio enquanto `follow.on`.
pub fn verses(ui: &mut Ui, follow: &mut Follow, v: &Verses<'_>, out: &mut Vec<Action>) {
    let l = v.lyrics;
    let active = l.active_line_at(v.position.as_millis() as u64, v.offset_ms);
    let width = ui.available_width();
    // Coluna de leitura: linhas compridas demais deixam a letra espalhada.
    let measure = width.min(v.size * 20.0);
    let align = align(v.style, v.centered);
    let (roman_size, trans_size) = sizes(v.size);
    let stacked = v.roman.iter().chain(v.trans).any(|t| !t.is_empty());
    let gap = if !l.synced { 6.0 } else { (v.size * if stacked { 1.05 } else { 0.72 }).round() };
    ui.spacing_mut().item_spacing.y = gap;
    let hc = theme::high_contrast();
    let light = theme::is_light(&theme::current());
    let base = ui.scope_id().with("verse");
    let top = ui.cursor().top();
    let mask = Mask::new(ui.clip_rect(), hc);
    // Com linhas menores empilhadas, o verso em repouso encolhe menos (elas ficariam miúdas)
    // e a linha original não fica mais apagada que elas.
    let resting = if stacked { resting_scale(v.style).max(0.9) } else { resting_scale(v.style) };
    let large = needed(v.size * resting);
    let min = if stacked { 4.5 } else { large };

    for (i, line) in l.lines.iter().enumerate() {
        let blank = line.text.trim().is_empty();
        let text = match (blank, l.synced) {
            (true, true) => "♪",
            (true, false) => " ",
            _ => line.text.as_str(),
        };
        let main = layout(ui, text, v.size, l.synced, measure, align);
        let extra = |list: &[String], size: f32, bold: bool| list.get(i).filter(|t| !t.is_empty()).map(|t| (layout(ui, t, size, bold, measure, align), t.clone()));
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
        // Mesmo número de linhas, então a altura reservada acima continua certa.
        let main = balanced(ui, main, text, v.size, l.synced, measure, align);

        let x = if align == Align::Center { rect.center().x } else { rect.left() };
        let pos = pos2(x, rect.top());
        let bg = v.backdrop.at(rect.center().y);
        // Versos até o atual (antes do 1º, até o começo da letra): < 0 = já cantado.
        let offset = if !l.synced { 0 } else { active.map_or(i as i32 + 1, |a| i as i32 - a as i32) };
        // 0 → 1 quando o verso entra, 1 → 0 quando sai (só os vizinhos animam); a presença
        // dos outros também muda aos poucos.
        let lit = if offset.abs() <= 1 { ui.ctx().animate_bool_with_time(base.with(i), current, 0.30) } else { 0.0 };
        let want = if l.synced && !current && resp.hovered() { 0.85 } else { presence(v.style, if current { 1 } else { offset }) };
        let rest = if l.synced { ui.ctx().animate_value_with_time(base.with(("rest", i)), want, 0.35) } else { 1.0 };
        let scale = if l.synced { egui::lerp(resting..=1.0, lit) } else { 1.0 };
        let pivot = pos2(x, rect.center().y).to_vec2();
        let pen = Pen { ui, to: if scale == 1.0 { TSTransform::IDENTITY } else { TSTransform::new(pivot * (1.0 - scale), scale) }, mask };

        // Cor de quem não está sendo cantado e de quem está.
        // A brasa distingue-se pela cor: basta o contraste do tamanho dela (o de texto
        // pequeno a deixava rosada).
        let floor = if v.style == LyricsStyle::Burn && offset < 0 { large } else { min };
        let idle = if l.synced { resting_color(v.style, offset, rest, bg, floor) } else { theme::text() };
        let on = super::now_playing::active_line_color();
        let burn = v.style == LyricsStyle::Burn && l.synced && !hc;
        // `Burn`: o verso cantado esfria devagar até virar brasa.
        let mix = if burn {
            let heat = ui.ctx().animate_bool_with_time(base.with(("heat", i)), current, if current { 0.1 } else { 1.2 });
            if current { lit } else { heat.max(lit) }
        } else {
            lit
        };
        let (body, front) = flame(bg, large);
        // Halo do *Lyric Glow*: branco sobre escuro; no Claro, branco não aparece e o preto
        // era uma mancha, então a luz vem da cor de destaque.
        let (halo, glow) = if light { (legible(theme::accent(), bg, 3.0), 0.62 * lit) } else { (theme::text(), lit) };

        // Até onde o verso foi cantado: pela palavra, se a fonte tem o tempo dela; senão, nos
        // estilos que preenchem a linha, pela estimativa.
        let fill = v.pos_ms().filter(|_| current && !blank).and_then(|p| match l.sung(i, p) {
            // `from` = começo da palavra atual (nada cantado ainda: o começo do verso).
            Some((from, to, t)) => Some((Mark::at(&main, text, from, true), Mark::at(&main, text, to, false), t, v.size * 0.9)),
            None if v.style.fills_line() && !hc => Some((Mark::first(&main), Mark::last(&main), l.line_progress(i, p), v.size * 1.8)),
            None => None,
        });
        if let Some((from, to, t, soft)) = fill {
            let start = Mark::first(&main);
            let edge = from.toward(&main, to, t);
            let by_word = l.words.get(i).is_some_and(|w| !w.is_empty());
            // O que falta cantar no próprio verso.
            let waiting = if hc {
                theme::text().gamma_multiply(0.75)
            } else {
                let rest = match v.style {
                    LyricsStyle::OpacityKaraoke => 0.0,
                    LyricsStyle::Burn => 0.72,
                    LyricsStyle::Spotlight => 0.22,
                    _ => 0.16,
                };
                dimmed(theme::text(), bg, min, rest)
            };
            let sweep = |a: Color32, b: Color32| tint(&main, |row, p| a.lerp_to_gamma(b, swept(&main, edge, soft, row, p.x)));
            match v.style {
                LyricsStyle::OpacityKaraoke if by_word => {
                    pen.text(None, pos, &main, waiting, 1.0);
                    pen.between(pos, &main, start, from, on);
                    // A palavra atual acende por igual, sem varredura.
                    pen.between(pos, &main, from, to, on.gamma_multiply(t * (2.0 - t)));
                }
                LyricsStyle::AppleMusic | LyricsStyle::OpacityKaraoke => pen.text(None, pos, &sweep(waiting, on), on, 1.0),
                LyricsStyle::LyricGlow => {
                    let g = tint(&main, |row, p| halo.gamma_multiply(swept(&main, edge, soft, row, p.x)));
                    pen.glow(pos, &g, edge, halo, v.size, glow);
                    pen.text(None, pos, &sweep(waiting, on), on, 1.0);
                }
                LyricsStyle::Burn if !hc => {
                    // A frente em brasa viva; o que ficou para trás já é a cor do corpo.
                    let reach = v.size * 3.2;
                    let g = tint(&main, |row, p| {
                        let behind = if row == edge.row { edge.x - p.x } else { f32::INFINITY };
                        let hot = (1.0 - behind.max(0.0) / reach).max(0.0);
                        waiting.lerp_to_gamma(body.lerp_to_gamma(front, hot), swept(&main, edge, v.size * 0.5, row, p.x))
                    });
                    // Apaga quando a queima chega ao fim do verso.
                    let end = Mark::last(&main);
                    let left = if edge.row == end.row { (end.x - edge.x) / (v.size * 2.0) } else { 1.0 };
                    pen.flare(pos, &main, edge, front, v.size, lit * left.clamp(0.0, 1.0));
                    pen.text(None, pos, &g, front, 1.0);
                }
                LyricsStyle::Spotlight => {
                    // O foco segue a palavra; as já cantadas ficam a meio caminho.
                    let sung = if hc { on } else { dimmed(theme::text(), bg, min, 0.55) };
                    pen.text(None, pos, &main, waiting, 1.0);
                    pen.between(pos, &main, start, from, sung);
                    pen.between(pos, &main, from, to, on);
                }
                LyricsStyle::Classic | LyricsStyle::Burn => {
                    pen.text(None, pos, &main, waiting, 1.0);
                    pen.between(pos, &main, start, edge, on);
                }
            }
        } else {
            if v.style == LyricsStyle::LyricGlow && l.synced {
                pen.glow(pos, &main, Mark::last(&main), halo, v.size, glow);
            }
            pen.text(None, pos, &main, idle.lerp_to_gamma(if burn { body } else { on }, mix), 1.0);
        }

        let mut y = rect.top() + main.size().y + 2.0;
        // Romanização mais firme que a tradução, as duas abaixo do original e sempre legíveis.
        for (k, (slot, size, strong)) in [(&roman, roman_size, 0.78), (&trans, trans_size, 0.50)].into_iter().enumerate() {
            let Some((g, text)) = slot else { continue };
            let g = balanced(ui, g.clone(), text, size, k == 0, measure, align);
            let tone = |rest: f32| if hc { theme::text_dim() } else { dimmed(theme::text(), bg, 4.5, rest) };
            let color = if l.synced { tone(rest * 0.25).lerp_to_gamma(tone(strong), lit) } else { theme::text_dim() };
            pen.text(None, pos2(x, y), &g, color, 1.0);
            let r = Rect::from_min_size(pos2(rect.left(), y), vec2(width, g.size().y));
            ui.interact(r, base.with(("alt", k, i)), Sense::hover()).widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, text));
            y += g.size().y + 2.0;
        }
    }
}

/// Botão alternável em formato de pílula. `quiet`: discreto (nada a fazer aqui, ou menu aberto).
fn toggle_pill(ui: &mut Ui, label: &str, name: &str, on: bool, quiet: bool) -> egui::Response {
    let (fill, color, stroke) = match (on, quiet) {
        (true, false) => (theme::text(), theme::on_light(), egui::Stroke::NONE),
        (true, true) => (theme::toggle_on(), theme::text(), egui::Stroke::NONE),
        (false, _) => (Color32::TRANSPARENT, if quiet { theme::text_dim() } else { theme::text() }, egui::Stroke::new(1.0_f32, theme::outline())),
    };
    let b = egui::Button::new(egui::RichText::new(label).font(theme::font_bold(13.0)).color(color)).fill(fill).stroke(stroke).corner_radius(15).min_size(vec2(0.0, 30.0));
    let r = ui.add(b);
    r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, name));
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

/// O que a barra da letra mostra.
pub struct Tools<'a> {
    pub prefs: Prefs,
    pub alts: &'a Alts,
    /// `None` = ainda carregando.
    pub lyrics: Option<&'a Lyrics>,
    pub offset_ms: i32,
    /// Com o seletor de estilo à vista (no painel estreito ele fica dentro dos ajustes).
    pub style: bool,
}

/// v2.1.3: a barra da letra, igual na Tocando agora e no painel: romanização, tradução,
/// estilo e um botão só para tamanho e sincronia.
pub fn toolbar(ui: &mut Ui, t: &Tools<'_>, out: &mut Vec<Action>) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        let latin = t.lyrics.is_some_and(|l| !l.lines.iter().any(|l| crate::util::romanize::needs_romaji(&l.text)));
        // Com ajuste de sincronia à vista no botão, sobra menos para o resto.
        let room = ui.available_width() - if t.offset_ms != 0 { 60.0 } else { 0.0 };
        let compact = latin || room < if t.style { 500.0 } else { 330.0 };
        version_pills(ui, t.prefs, t.alts, compact, latin, out);
        if t.style {
            style_picker(ui, t.prefs.style, out);
        }
        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| adjust_button(ui, t, out));
    });
    if t.lyrics.is_some_and(|l| l.shifted) {
        ui.add_space(4.0);
        let text = egui::RichText::new(SHIFTED).font(theme::font(12.0)).color(theme::text_dim());
        ui.add(egui::Label::new(text).wrap()).on_hover_text(SHIFTED_HINT);
    }
}

/// As duas pílulas (`あa Romaji`, `文A Translation`). `latin`: a letra já está no nosso
/// alfabeto, então a romanização fica pequena e discreta.
fn version_pills(ui: &mut Ui, prefs: Prefs, alts: &Alts, compact: bool, latin: bool, out: &mut Vec<Action>) {
    let hint = |title: &str, extra: Option<String>| match extra {
        Some(e) => format!("{title}\n{e}"),
        None => title.to_owned(),
    };
    let extra = match prefs.romaji {
        _ if latin => Some("Esta letra já está no alfabeto latino.".to_owned()),
        true => status_hint(&alts.roman, "Esta letra já está no alfabeto latino (ou não tem leitura disponível)."),
        false => None,
    };
    let r = toggle_pill(ui, if compact { ROMAJI_SHORT } else { ROMAJI }, ROMAJI, prefs.romaji, latin);
    if r.on_hover_text(hint("Romanização: a pronúncia em letras latinas sob cada verso (feita no próprio PC)", extra)).clicked() {
        out.push(Action::LyricsRomaji(!prefs.romaji));
    }
    let extra = prefs.translate.then(|| status_hint(&alts.trans, "A letra já está no seu idioma.")).flatten();
    let r = toggle_pill(ui, TRANSLATION, TRANSLATION, prefs.translate, false);
    if r.on_hover_text(hint("Tradução sob cada verso (os versos são enviados ao serviço MyMemory; o idioma fica em Configurações › Aparência)", extra)).clicked() {
        out.push(Action::LyricsTranslation(!prefs.translate));
    }
}

/// `Aa ⏱` com o painel de ajustes: tamanho (A− / padrão / A+) e, na letra com tempo,
/// sincronia (−0,5 s / zerar / +0,5 s). O menos sempre à esquerda.
fn adjust_button(ui: &mut Ui, t: &Tools<'_>, out: &mut Vec<Action>) {
    let synced = t.lyrics.is_none_or(|l| l.synced);
    let label = match (synced, t.offset_ms) {
        (false, _) => "Aa".to_owned(),
        (true, 0) => "Aa  ⏱".to_owned(),
        // O ajuste em vigor no lugar do relógio: cabe na coluna mais estreita.
        (true, ms) => format!("Aa  {}", lyrics_offset_label(ms)),
    };
    let id = adjust_id();
    let open = egui::Popup::is_id_open(ui.ctx(), id);
    let r = toggle_pill(ui, &label, ADJUST, open, open).on_hover_text("Tamanho da letra e sincronia");
    egui::Popup::from_toggle_button_response(&r)
        .id(id)
        .align(egui::RectAlign::BOTTOM_END)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            egui::Frame::new().inner_margin(egui::Margin::symmetric(6, 4)).show(ui, |ui| {
                ui.set_min_width(236.0);
                ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                let title = |ui: &mut Ui, text: String| ui.label(egui::RichText::new(text).font(theme::font(13.0)).color(theme::text_dim()));
                let z = t.prefs.zoom;
                let size = match z {
                    0 => "padrão".to_owned(),
                    z => format!("{}{}", if z > 0 { "+" } else { "−" }, z.abs()),
                };
                title(ui, format!("Tamanho: {size}"));
                ui.horizontal(|ui| {
                    for (text, name, step) in [("A−", SMALLER, -1), ("Padrão", NORMAL_SIZE, -z), ("A+", LARGER, 1)] {
                        if small(ui, text, name, step != 0 && (z + step).abs() <= MAX_LYRICS_ZOOM) {
                            out.push(Action::LyricsZoom(step));
                        }
                    }
                });
                if synced {
                    ui.add_space(6.0);
                    title(ui, format!("Sincronia: {}", lyrics_offset_label(t.offset_ms)))
                        .on_hover_text("Letra adiantada? Use +0,5 s (atrasa a letra). Atrasada? Use −0,5 s. Fica salvo para esta música.");
                    ui.horizontal(|ui| {
                        for (text, name, step) in [("−0,5 s", SYNC_EARLIER, -LYRICS_OFFSET_STEP_MS), ("Zerar", SYNC_RESET, 0), ("+0,5 s", SYNC_LATER, LYRICS_OFFSET_STEP_MS)] {
                            if small(ui, text, name, step != 0 || t.offset_ms != 0) {
                                out.push(Action::LyricsOffset(step));
                            }
                        }
                    });
                    if t.lyrics.is_some_and(|l| l.shifted) {
                        // Uma introdução de 40 s pediria 80 cliques de meio segundo.
                        ui.horizontal(|ui| {
                            for (text, name, step) in [("−5 s", SYNC_MUCH_EARLIER, -LYRICS_OFFSET_JUMP_MS), ("+5 s", SYNC_MUCH_LATER, LYRICS_OFFSET_JUMP_MS)] {
                                if small(ui, text, name, true) {
                                    out.push(Action::LyricsOffset(step));
                                }
                            }
                        });
                    }
                }
                if !t.style {
                    ui.add_space(6.0);
                    title(ui, "Estilo".to_owned());
                    for s in LyricsStyle::ALL {
                        if ui.selectable_label(s == t.prefs.style, s.label()).on_hover_text(s.describe()).clicked() && s != t.prefs.style {
                            out.push(Action::LyricsStyle(s));
                        }
                    }
                }
            });
        });
}

fn adjust_id() -> egui::Id {
    egui::Id::unique("lyrics-adjust")
}

/// Abre ou fecha os ajustes (capturas do `--shots`).
pub fn open_adjust(ctx: &egui::Context, on: bool) {
    if on {
        egui::Popup::open_id(ctx, adjust_id());
    } else {
        egui::Popup::close_id(ctx, adjust_id());
    }
}

/// Botão do painel de ajustes: três iguais por linha.
fn small(ui: &mut Ui, text: &str, name: &str, enabled: bool) -> bool {
    let b = egui::Button::new(egui::RichText::new(text).font(theme::font(13.0))).corner_radius(13).min_size(vec2(72.0, 28.0));
    let r = ui.add_enabled(enabled, b);
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, name));
    r.on_hover_text(name).on_hover_cursor(CursorIcon::PointingHand).clicked()
}

/// Seletor de estilo.
fn style_picker(ui: &mut Ui, style: LyricsStyle, out: &mut Vec<Action>) {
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

/// "Acompanhar a letra" flutuando sobre o rodapé de `area` (só com a rolagem manual).
pub fn follow_button(ui: &mut Ui, area: Rect, follow: &mut Follow) {
    let r = Rect::from_center_size(pos2(area.center().x, area.bottom() - 26.0), vec2(196.0, 34.0));
    let b = egui::Button::new(egui::RichText::new(FOLLOW).font(theme::font_bold(13.0)).color(theme::on_light())).fill(theme::text()).corner_radius(17);
    if ui.put(r, b).on_hover_cursor(CursorIcon::PointingHand).clicked() {
        follow.resume();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A presença nunca aumenta com a distância e, misturada ao fundo, todo estilo é legível
    /// (WCAG AA) sobre qualquer capa, em todos os temas — inclusive a romanização e a tradução.
    #[test]
    fn v213_every_style_is_legible_on_any_cover() {
        for s in LyricsStyle::ALL {
            for side in [-1, 1] {
                let f: Vec<f32> = (0..40).map(|d| presence(s, d * side)).collect();
                assert_eq!(f[0], 1.0);
                assert!(f.windows(2).all(|w| w[1] <= w[0]) && f[39] >= 0.0, "{s:?}: {f:?}");
            }
        }
        let covers = [Color32::WHITE, Color32::BLACK, Color32::from_rgb(255, 230, 0), Color32::from_rgb(200, 0, 30), Color32::from_rgb(30, 60, 220), Color32::from_rgb(160, 220, 210)];
        let seen = |ink: Color32, bg: Color32| {
            // A cor vem com alfa pré-multiplicado: é o que o egui soma ao fundo.
            let k = 1.0 - ink.a() as f32 / 255.0;
            let c = |i: u8, b: u8| (i as f32 + b as f32 * k).round().min(255.0) as u8;
            Color32::from_rgb(c(ink.r(), bg.r()), c(ink.g(), bg.g()), c(ink.b(), bg.b()))
        };
        for (id, _, p) in theme::presets() {
            for cover in covers {
                let bg = crate::ui::now_playing::tint_over(cover, p.bg, p.text, p.text_dim);
                for min in [3.0, 4.5] {
                    for rest in [0.0, 0.1, 0.3, 0.6, 1.0] {
                        let r = theme::contrast_ratio(seen(dimmed(p.text, bg, min, rest), bg), bg);
                        assert!(r >= min, "{id} {cover:?} rest {rest}: {r:.2} < {min}");
                    }
                    for offset in 0..5 {
                        let c = legible(p.text_dim.lerp_to_gamma(p.accent, ember(-offset)), bg, min);
                        // `legible` mistura com o texto do tema ativo (o padrão, nos testes).
                        if p.text == theme::text() {
                            assert!(theme::contrast_ratio(c, bg) >= min, "{id} {cover:?} brasa {offset}");
                        }
                    }
                }
            }
        }
    }

    /// v2.1.2: dois estilos nunca são a mesma coisa em volta do verso atual.
    #[test]
    fn v213_styles_differ_around_the_current_line() {
        let around = |s: LyricsStyle| -> Vec<i32> {
            let mut v: Vec<f32> = (-4..=4).map(|o| presence(s, o) + if s == LyricsStyle::Burn { ember(o) } else { 0.0 }).collect();
            v.extend([resting_scale(s), if align(s, true) == Align::Min { 0.0 } else { 1.0 }]);
            v.iter().map(|x| (x * 100.0).round() as i32).collect()
        };
        for (i, a) in LyricsStyle::ALL.into_iter().enumerate() {
            for b in &LyricsStyle::ALL[i + 1..] {
                let far = around(a).iter().zip(around(*b)).map(|(x, y)| (x - y).abs()).max().unwrap();
                assert!(far >= 16, "{a:?} × {b:?}: diferença máxima de {far}%");
            }
        }
        // O que dá nome a cada um.
        use LyricsStyle::{AppleMusic, Burn, LyricGlow, OpacityKaraoke, Spotlight};
        assert!(presence(OpacityKaraoke, -1) >= 0.5 && presence(OpacityKaraoke, 1) == 0.0, "cantado a meio-tom, por cantar recuado");
        assert!(ember(-1) > ember(-2) && ember(-2) > ember(-9) && ember(1) == 0.0, "a brasa esfria; o que vem é frio");
        assert!(presence(LyricGlow, 1) > presence(LyricGlow, -1) + 0.3, "no Glow o próximo fica à vista e o cantado se apaga");
        assert!(presence(AppleMusic, 1) > presence(AppleMusic, 3) && resting_scale(Spotlight) < resting_scale(AppleMusic));
        assert!(LyricsStyle::ALL.into_iter().all(|s| s.fills_line() == matches!(s, Burn | OpacityKaraoke)));
    }

    /// Preenchimento estimado do verso (letra só com tempo por verso): começa em 0, nunca
    /// volta, acaba antes do verso seguinte e não se arrasta numa pausa longa.
    #[test]
    fn v213_line_progress_is_bounded() {
        let l = |ms: u64, t: &str| crate::models::LyricLine { start_ms: Some(ms), text: t.into() };
        let ly = Lyrics::new(vec![l(1_000, "Um verso de tamanho normal aqui"), l(4_000, "夢を見るのも悪くない"), l(40_000, "fim")], "x");
        for (i, start, next) in [(0, 1_000, 4_000), (1, 4_000, 40_000), (2, 40_000, 60_000)] {
            let f: Vec<f32> = (start..next).step_by(50).map(|ms| ly.line_progress(i, ms)).collect();
            assert_eq!(f[0], 0.0);
            assert!(f.windows(2).all(|w| w[1] >= w[0]) && *f.last().unwrap() == 1.0, "{i}");
        }
        assert_eq!(ly.line_progress(0, 0), 0.0, "antes do verso");
        assert_eq!(ly.line_progress(1, 14_000), 1.0, "a pausa depois do verso não conta");
        assert!(ly.line_progress(1, 5_000) > 0.1 && ly.line_progress(1, 5_000) < 0.9);
        assert_eq!(ly.line_progress(9, 5_000), 1.0);
    }

    /// Verso que quebra: mesmo número de linhas, sem palavra sozinha na última.
    #[test]
    fn v213_wrapped_lines_are_balanced() {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        ctx.run_ui(Default::default(), |_| {}).textures_delta.clear();
        let mut out = ctx.run_ui(Default::default(), |ui| {
            let mut wrapped = 0;
            for text in ["Eu não sei dizer o que quer dizer o que vou dizer", "We were listening to Lovers Rock in her bedroom again tonight", "curto"] {
                for width in [220.0, 300.0, 380.0, 460.0] {
                    for al in [Align::Min, Align::Center] {
                        let g = layout(ui, text, 24.0, true, width, al);
                        let b = balanced(ui, g.clone(), text, 24.0, true, width, al);
                        assert_eq!((b.rows.len(), b.size().y), (g.rows.len(), g.size().y), "{text} em {width}: a altura não muda");
                        let w: Vec<f32> = b.rows.iter().map(|r| r.rect().width()).collect();
                        let widest = w.iter().copied().fold(0.0, f32::max);
                        assert!(widest <= width + 0.5);
                        if w.len() > 1 {
                            wrapped += 1;
                            let short = |g: &Galley| g.rows.last().unwrap().rect().width();
                            assert!(short(&b) >= short(&g) - 0.5 && short(&b) > widest * 0.45, "{text} em {width}: {w:?}");
                        }
                    }
                }
            }
            assert!(wrapped > 8);
        });
        out.textures_delta.clear();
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
    fn v213_edges_fade_smoothly() {
        let area = Rect::from_min_max(pos2(0.0, 100.0), pos2(10.0, 500.0));
        let m = Mask::new(area, false);
        let f: Vec<f32> = (100..=300).map(|y| m.at(y as f32)).collect();
        assert!(f[0] == 0.0 && f[200] == 1.0 && f.windows(2).all(|w| w[1] >= w[0] && w[1] - w[0] < 0.05), "sem degrau");
        assert_eq!((m.at(500.0), m.at(520.0), m.at(420.0) > 0.9), (0.0, 0.0, true));
        assert!(m.clear(200.0, 400.0) && !m.clear(110.0, 140.0) && !m.clear(460.0, 490.0));
        let hc = Mask::new(area, true);
        assert!(hc.at(100.0) == 1.0 && hc.clear(100.0, 500.0), "Alto Contraste: nunca");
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
