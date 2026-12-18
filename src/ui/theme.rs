//! Temas da interface. **Todas** as cores e tamanhos de fonte da UI saem daqui
//! (nenhum `Color32` solto nas telas). As cores vivem numa [`Palette`] trocada
//! em runtime: as telas chamam os acessores (`theme::text()`, `theme::accent()`…),
//! que leem a paleta ativa. O padrão é o tema escuro do YouTube Music, idêntico
//! às constantes da v1.0 (os testes de layout não mudam).
//!
//! v1.6: preset **Claro** (`ytm-light`) e "Seguir tema do Windows" ([`effective_id`]:
//! Windows no modo claro = Claro; no escuro = o tema escolhido). [`apply`] usa a
//! base de visuais clara/escura conforme o fundo da paleta e grava os visuais nos
//! dois estilos do egui com a preferência explícita (o modo do sistema nunca troca
//! o estilo por baixo do app).
//!
//! Presets embutidos + temas do usuário em `%APPDATA%\ytmusic-rs\themes\*.json`:
//! `{"name": "Meu tema", "base": "midnight", "colors": {"accent": "#ff8800", "row_hover": "#ffffff14"}}`
//! (`#RRGGBB` ou `#RRGGBBAA`; chaves = nomes dos campos da `Palette`; ausentes herdam da base).

use std::path::Path;
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::{Arc, RwLock};

use eframe::egui::{self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Stroke, TextStyle};

const fn rgb(r: u8, g: u8, b: u8) -> Color32 {
    Color32::from_rgb(r, g, b)
}
/// Camadas translúcidas (pré-multiplicadas).
const fn white(a: u8) -> Color32 {
    Color32::from_rgba_premultiplied(a, a, a, a)
}
const fn black(a: u8) -> Color32 {
    Color32::from_rgba_premultiplied(0, 0, 0, a)
}

macro_rules! palette {
    ($( $(#[$m:meta])* $field:ident = $default:expr; )*) => {
        /// Paleta completa de um tema.
        #[derive(Debug, Clone, Copy, PartialEq)]
        pub struct Palette { $( $(#[$m])* pub $field: Color32, )* }

        impl Palette {
            /// YouTube Music Dark (padrão) — valores da v1.0.
            pub const DEFAULT: Palette = Palette { $( $field: $default, )* };
            /// Nomes aceitos no JSON dos temas do usuário.
            #[allow(dead_code)] // usado nos testes e como referência do formato JSON
            pub const KEYS: &'static [&'static str] = &[$(stringify!($field)),*];

            fn slot(&mut self, key: &str) -> Option<&mut Color32> {
                match key {
                    $( stringify!($field) => Some(&mut self.$field), )*
                    _ => None,
                }
            }

            /// (chave, cor) de todos os campos, na ordem da paleta (JSON de temas).
            pub fn entries(&self) -> Vec<(&'static str, Color32)> {
                vec![$( (stringify!($field), self.$field), )*]
            }
        }

        $(
            $(#[$m])*
            #[inline]
            #[allow(dead_code)]
            pub fn $field() -> Color32 {
                current().$field
            }
        )*
    };
}

palette! {
    // ---- superfícies --------------------------------------------------------
    bg = rgb(3, 3, 3);
    sidebar = rgb(10, 10, 10);
    player = rgb(33, 33, 33);
    /// Popups (sugestões da busca).
    popup = rgb(33, 33, 33);
    surface = rgb(40, 40, 40);
    hover = rgb(56, 56, 56);
    pressed = rgb(70, 70, 70);
    window = rgb(28, 28, 28);
    window_stroke = rgb(50, 50, 50);
    faint = rgb(18, 18, 18);
    separator = rgb(40, 40, 40);
    toast = rgb(50, 50, 50);
    placeholder = rgb(38, 38, 38);
    // ---- texto e destaque -----------------------------------------------------
    text = rgb(241, 241, 241);
    text_dim = rgb(170, 170, 170);
    /// Texto sobre fundo claro (pílula principal, chip selecionado).
    on_light = Color32::BLACK;
    /// Texto/ícone sobre imagem ou cor forte.
    on_dark = Color32::WHITE;
    disabled = Color32::from_gray(90);
    outline = Color32::from_gray(90);
    accent = rgb(255, 0, 51);
    selection = rgb(90, 20, 30);
    error = rgb(255, 120, 120);
    danger = rgb(200, 40, 50);
    /// Faixa de aviso (sessão expirada) e o ícone dela.
    warning_bg = rgb(66, 48, 10);
    warning = rgb(255, 196, 0);
    avatar = rgb(0, 121, 107);
    /// Selo "Offline" no player (faixa tocando do disco).
    offline = rgb(76, 200, 120);
    // ---- camadas translúcidas ---------------------------------------------------
    row_hover = white(10);
    row_active = white(18);
    nav_hover = white(12);
    nav_selected = white(22);
    menu_hover = white(14);
    icon_hover = white(20);
    progress_track = white(28);
    /// Botão alternável ligado (aleatório/repetir).
    toggle_on = white(36);
    scrim = black(110);
    scrim_strong = black(120);
    play_badge = black(200);
    banner_shade = black(230);
}

static CURRENT: RwLock<Palette> = RwLock::new(Palette::DEFAULT);

thread_local! {
    /// v2.1.0: paleta usada só durante [`over_video`].
    static OVER_VIDEO: std::cell::Cell<Option<Palette>> = const { std::cell::Cell::new(None) };
}

/// Desenha `f` com a paleta escura padrão (e o destaque do tema): por cima do vídeo o
/// fundo é sempre escuro, seja qual for o tema.
pub fn over_video<R>(f: impl FnOnce() -> R) -> R {
    let now = current();
    // O destaque do Claro é escurecido para fundo branco: aqui vale o padrão.
    let accent = if contrast_ratio(now.accent, Color32::BLACK) >= 3.0 { now.accent } else { Palette::DEFAULT.accent };
    let before = OVER_VIDEO.replace(Some(Palette { accent, ..Palette::DEFAULT }));
    let r = f();
    OVER_VIDEO.set(before);
    r
}

/// v2.1.2: faixas em volta do vídeo em tela cheia: preto de verdade em qualquer tema. Era
/// `on_light()`, a cor do **texto** sobre fundo claro, preta só por coincidência.
pub fn letterbox() -> Color32 {
    Color32::BLACK
}

/// v2.1.2: luz do estilo *Spotlight* da letra. Num tema claro, luz branca não aparece e
/// escurecer o fundo parecia sujeira: ali a luz é âmbar.
pub fn limelight() -> Color32 {
    if is_light(&current()) {
        Color32::from_rgb(255, 196, 60).gamma_multiply(0.50)
    } else {
        text().gamma_multiply(0.20)
    }
}

/// Paleta ativa (cópia barata; leitura sem disputa).
pub fn current() -> Palette {
    if let Some(p) = OVER_VIDEO.get() {
        return p;
    }
    *CURRENT.read().unwrap_or_else(|p| p.into_inner())
}

fn set_current(p: Palette) {
    *CURRENT.write().unwrap_or_else(|p| p.into_inner()) = p;
}

/// Luminância relativa (WCAG 2.x) de uma cor sRGB opaca.
fn luminance(c: Color32) -> f32 {
    let ch = |v: u8| {
        let s = v as f32 / 255.0;
        if s <= 0.04045 { s / 12.92 } else { ((s + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * ch(c.r()) + 0.7152 * ch(c.g()) + 0.0722 * ch(c.b())
}

/// Razão de contraste WCAG entre duas cores (1..21).
pub fn contrast_ratio(a: Color32, b: Color32) -> f32 {
    let (la, lb) = (luminance(a), luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

/// Texto/ícone sobre a cor de destaque da paleta: claro enquanto tiver
/// contraste de componente (≥ 3:1, o vermelho padrão continua com texto branco),
/// senão a cor escura da paleta com mais contraste (amarelo do Alto Contraste,
/// azul da Meia-Noite, âmbar). No tema Claro o `on_light` é branco (texto sobre
/// as pílulas escuras), então o texto escuro vem de `text`.
pub fn on_accent_for(p: &Palette) -> Color32 {
    if contrast_ratio(p.on_dark, p.accent) >= 3.0 {
        return p.on_dark;
    }
    let mut best = p.on_dark;
    for c in [p.on_light, p.text] {
        if contrast_ratio(c, p.accent) > contrast_ratio(best, p.accent) {
            best = c;
        }
    }
    best
}

/// Paleta clara (fundo com luminância alta): base de visuais clara do egui.
pub fn is_light(p: &Palette) -> bool {
    luminance(p.bg) > 0.5
}

/// Paleta de alto contraste: o texto secundário quase não se distingue do
/// principal (Alto Contraste: 255 × 225). v1.8.1: decide o que nunca recebe
/// tom da capa (mini-player) e a cor do verso atual da letra.
pub fn high_contrast_for(p: &Palette) -> bool {
    contrast_ratio(p.text, p.text_dim) < 1.6
}

/// [`high_contrast_for`] da paleta ativa.
pub fn high_contrast() -> bool {
    high_contrast_for(&current())
}

/// [`on_accent_for`] da paleta ativa.
pub fn on_accent() -> Color32 {
    on_accent_for(&current())
}

/// v1.8.0 (WCAG AA): fundo dos **botões com texto** pintados com o destaque. O
/// texto deles (13–15 px) é "texto normal" e pede 4,5:1; o destaque puro com texto
/// branco dava 3,5–4,2:1 em 22 de 45 combinações de preset × amostra (inclusive o
/// vermelho padrão, 3,96:1). Aqui o destaque escurece (texto claro) ou clareia
/// (texto escuro) **o mínimo** para chegar a 4,5:1 — #ff0033 vira ≈ #ec002f, quase
/// igual ao olho. Ícones, barras e indicadores seguem com [`accent`] (3:1 de componente).
pub fn accent_fill_for(p: &Palette) -> Color32 {
    let fg = on_accent_for(p);
    let a = p.accent;
    if contrast_ratio(fg, a) >= 4.5 {
        return a;
    }
    let target = if luminance(fg) >= luminance(a) { Color32::BLACK } else { Color32::WHITE };
    let mix = |t: f32| {
        let m = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round().clamp(0.0, 255.0) as u8;
        Color32::from_rgb(m(a.r(), target.r()), m(a.g(), target.g()), m(a.b(), target.b()))
    };
    // Busca binária do menor passo em direção ao preto/branco que chega a 4,5:1.
    let (mut lo, mut hi) = (0.0f32, 1.0f32);
    for _ in 0..16 {
        let mid = (lo + hi) / 2.0;
        if contrast_ratio(fg, mix(mid)) >= 4.5 {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    mix(hi)
}

/// [`accent_fill_for`] da paleta ativa.
pub fn accent_fill() -> Color32 {
    accent_fill_for(&current())
}

// ---- presets ----------------------------------------------------------------------

pub const DEFAULT_THEME: &str = "ytm-dark";
/// v1.6: preset Claro (e o tema de "Seguir tema do Windows" no modo claro).
pub const LIGHT_THEME: &str = "ytm-light";

/// Tema em uso: com "Seguir tema do Windows", o modo claro do sistema usa o
/// Claro e o escuro usa o escolhido (se o escolhido for o próprio Claro, o
/// escuro cai no padrão). Sem a opção, sempre o escolhido.
pub fn effective_id(chosen: &str, follow_system: bool, system_light: bool) -> &str {
    match (follow_system, system_light) {
        (true, true) => LIGHT_THEME,
        (true, false) if chosen == LIGHT_THEME => DEFAULT_THEME,
        _ => chosen,
    }
}

/// Presets embutidos: (id, nome exibido, paleta).
pub fn presets() -> [(&'static str, &'static str, Palette); 5] {
    let d = Palette::DEFAULT;
    let oled = Palette {
        bg: rgb(0, 0, 0),
        sidebar: rgb(0, 0, 0),
        player: rgb(8, 8, 8),
        popup: rgb(16, 16, 16),
        surface: rgb(22, 22, 22),
        hover: rgb(38, 38, 38),
        pressed: rgb(52, 52, 52),
        window: rgb(10, 10, 10),
        window_stroke: rgb(44, 44, 44),
        faint: rgb(6, 6, 6),
        separator: rgb(30, 30, 30),
        toast: rgb(30, 30, 30),
        placeholder: rgb(20, 20, 20),
        ..d
    };
    let midnight = Palette {
        bg: rgb(10, 14, 26),
        sidebar: rgb(13, 18, 33),
        player: rgb(22, 29, 50),
        popup: rgb(26, 33, 56),
        surface: rgb(32, 40, 66),
        hover: rgb(44, 54, 86),
        pressed: rgb(56, 68, 104),
        window: rgb(20, 26, 45),
        window_stroke: rgb(48, 58, 90),
        faint: rgb(15, 20, 36),
        separator: rgb(34, 42, 70),
        toast: rgb(42, 52, 84),
        placeholder: rgb(28, 35, 60),
        text: rgb(232, 237, 250),
        text_dim: rgb(152, 164, 194),
        disabled: rgb(84, 94, 124),
        outline: rgb(84, 94, 124),
        accent: rgb(96, 165, 250),
        selection: rgb(30, 54, 104),
        avatar: rgb(67, 97, 238),
        ..d
    };
    let contrast = Palette {
        bg: rgb(0, 0, 0),
        sidebar: rgb(0, 0, 0),
        player: rgb(12, 12, 12),
        popup: rgb(16, 16, 16),
        surface: rgb(26, 26, 26),
        hover: rgb(60, 60, 60),
        pressed: rgb(84, 84, 84),
        window: rgb(8, 8, 8),
        window_stroke: Color32::WHITE,
        faint: rgb(10, 10, 10),
        separator: rgb(150, 150, 150),
        toast: rgb(40, 40, 40),
        placeholder: rgb(30, 30, 30),
        text: Color32::WHITE,
        text_dim: rgb(225, 225, 225),
        disabled: rgb(150, 150, 150),
        outline: Color32::WHITE,
        accent: rgb(255, 214, 0),
        selection: rgb(110, 86, 0),
        error: rgb(255, 150, 150),
        row_hover: white(28),
        row_active: white(44),
        nav_hover: white(30),
        nav_selected: white(52),
        menu_hover: white(36),
        icon_hover: white(44),
        progress_track: white(70),
        toggle_on: white(70),
        ..d
    };
    // v1.6: claro e bem contrastado, com a hierarquia do YouTube Music (fundo
    // branco, barras em cinza bem claro, texto quase preto, secundário #606060).
    let light = Palette {
        bg: rgb(255, 255, 255),
        sidebar: rgb(248, 248, 248),
        player: rgb(242, 242, 242),
        popup: rgb(255, 255, 255),
        surface: rgb(236, 236, 236),
        hover: rgb(222, 222, 222),
        pressed: rgb(206, 206, 206),
        window: rgb(255, 255, 255),
        window_stroke: rgb(208, 208, 208),
        faint: rgb(245, 245, 245),
        separator: rgb(224, 224, 224),
        toast: rgb(232, 232, 232),
        placeholder: rgb(228, 228, 228),
        text: rgb(15, 15, 15),
        text_dim: rgb(96, 96, 96),
        // Texto sobre as pílulas/chips selecionados (preenchidos com `text`, escuro aqui).
        on_light: Color32::WHITE,
        on_dark: Color32::WHITE,
        disabled: rgb(158, 158, 158),
        outline: rgb(140, 140, 140),
        // Vermelho um pouco mais fechado que o do escuro: ≥ 4,5:1 também como texto.
        accent: rgb(214, 0, 41),
        selection: rgb(255, 204, 214),
        error: rgb(190, 24, 36),
        danger: rgb(200, 30, 45),
        warning_bg: rgb(255, 241, 200),
        warning: rgb(150, 96, 0),
        avatar: rgb(0, 121, 107),
        offline: rgb(20, 122, 58),
        row_hover: black(10),
        row_active: black(18),
        nav_hover: black(12),
        nav_selected: black(22),
        menu_hover: black(14),
        icon_hover: black(20),
        progress_track: black(40),
        toggle_on: black(32),
        // Degradê do banner do artista termina no fundo claro (o nome fica legível).
        banner_shade: white(235),
        ..d
    };
    [
        (DEFAULT_THEME, "YouTube Music Dark (Padrão)", d),
        ("oled", "OLED Preto Puro", oled),
        ("midnight", "Meia-Noite", midnight),
        ("high-contrast", "Alto Contraste", contrast),
        (LIGHT_THEME, "Claro", light),
    ]
}

// ---- cor de destaque sobre qualquer tema (v1.3) ------------------------------------

/// Paleta rápida das Configurações: (nome, `#RRGGBB`). Valores escolhíveis pelo
/// usuário (gravados em `accent`), não cores da interface.
pub const ACCENT_SWATCHES: [(&str, &str); 8] = [
    ("Vermelho", "#ff0033"),
    ("Laranja", "#ff7a1a"),
    ("Âmbar", "#ffb300"),
    ("Verde", "#22c55e"),
    ("Turquesa", "#14b8a6"),
    ("Azul", "#3b82f6"),
    ("Roxo", "#8b5cf6"),
    ("Rosa", "#ec4899"),
];

pub use crate::models::clean_accent;

/// `#rrggbb` de uma cor (alfa ignorado).
pub fn to_hex_rgb(c: Color32) -> String {
    let [r, g, b, _] = c.to_srgba_unmultiplied();
    format!("#{r:02x}{g:02x}{b:02x}")
}

/// `#rrggbb` ou `#rrggbbaa` (alfa não multiplicado, o formato dos temas JSON).
fn to_hex(c: Color32) -> String {
    let [r, g, b, a] = c.to_srgba_unmultiplied();
    if a == 255 {
        format!("#{r:02x}{g:02x}{b:02x}")
    } else {
        format!("#{r:02x}{g:02x}{b:02x}{a:02x}")
    }
}

/// Aplica a cor de destaque escolhida sobre a paleta: `accent` e a seleção de
/// texto (35% do destaque sobre o fundo, como no tema padrão). Vazio = sem mudança.
pub fn with_accent(mut p: Palette, accent: &str) -> Palette {
    if let Some(c) = parse_hex(&clean_accent(accent)) {
        p.accent = c;
        let mix = |a: u8, b: u8| ((a as f32) * 0.35 + (b as f32) * 0.65).round() as u8;
        p.selection = rgb(mix(c.r(), p.bg.r()), mix(c.g(), p.bg.g()), mix(c.b(), p.bg.b()));
    }
    p
}

/// [`resolve`] + [`with_accent`]: a paleta que a interface usa.
pub fn resolve_accent(id: &str, accent: &str, dir: &Path) -> Palette {
    with_accent(resolve(id, dir), accent)
}

/// JSON de tema completo (todas as chaves), aceito por [`parse_theme`].
pub fn theme_json(name: &str, base: &str, p: &Palette) -> String {
    let q = |s: &str| serde_json::to_string(s).unwrap_or_else(|_| "\"\"".into());
    let mut out = format!("{{\n  \"name\": {},\n  \"base\": {},\n  \"colors\": {{\n", q(name), q(base));
    let entries = p.entries();
    for (i, (k, c)) in entries.iter().enumerate() {
        let comma = if i + 1 < entries.len() { "," } else { "" };
        out.push_str(&format!("    \"{k}\": \"{}\"{comma}\n", to_hex(*c)));
    }
    out.push_str("  }\n}\n");
    out
}

/// Nome de arquivo seguro a partir do nome do tema (ASCII minúsculo, `-`).
fn slug(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        let c = match c {
            'á' | 'à' | 'â' | 'ã' | 'ä' | 'Á' | 'À' | 'Â' | 'Ã' => 'a',
            'é' | 'ê' | 'É' | 'Ê' => 'e',
            'í' | 'Í' => 'i',
            'ó' | 'ô' | 'õ' | 'Ó' | 'Ô' | 'Õ' => 'o',
            'ú' | 'ü' | 'Ú' => 'u',
            'ç' | 'Ç' => 'c',
            c => c,
        };
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
        if out.len() >= 40 {
            break;
        }
    }
    let out = out.trim_matches('-').to_owned();
    if out.is_empty() {
        "tema".into()
    } else {
        out
    }
}

/// "Duplicar tema atual como JSON": grava `<nome>-copia[-N].json` na pasta de
/// temas (nunca sobrescreve; destino que é link é recusado) com a paleta atual
/// inteira, inclusive a cor de destaque escolhida. Devolve (caminho, id do tema).
pub fn duplicate_theme(id: &str, accent: &str, dir: &Path) -> anyhow::Result<(std::path::PathBuf, String)> {
    let name = available(dir).into_iter().find(|e| e.id == id).map(|e| e.name).unwrap_or_else(|| "Tema".into());
    let palette = resolve_accent(id, accent, dir);
    let base = if preset(id).is_some() { id } else { DEFAULT_THEME };
    let copy_name: String = format!("{name} (cópia)").chars().take(MAX_NAME).collect();
    let stem = format!("{}-copia", slug(&name));
    std::fs::create_dir_all(dir)?;
    for n in 1..100 {
        let file = if n == 1 { format!("{stem}.json") } else { format!("{stem}-{n}.json") };
        let path = dir.join(&file);
        if std::fs::symlink_metadata(&path).is_ok() {
            continue;
        }
        crate::util::fsx::write_atomic(&path, theme_json(&copy_name, base, &palette).as_bytes())?;
        let stem = file.trim_end_matches(".json").to_owned();
        return Ok((path, format!("file:{stem}")));
    }
    anyhow::bail!("já existem 99 cópias deste tema")
}

// ---- temas do usuário (JSON) ----------------------------------------------------------

/// Tema disponível para escolha nas Configurações.
#[derive(Debug, Clone, PartialEq)]
pub struct ThemeEntry {
    /// Preset (`midnight`) ou arquivo (`file:<nome sem extensão>`).
    pub id: String,
    pub name: String,
    pub palette: Palette,
}

/// Limites de leitura: arquivos pequenos e poucos (a pasta é do usuário).
const MAX_FILE_BYTES: u64 = 64 * 1024;
const MAX_FILES: usize = 50;
const MAX_NAME: usize = 40;
/// Entradas olhadas na pasta (uma pasta enorme não trava a abertura das Configurações).
const MAX_DIR_ENTRIES: usize = 1000;
/// Nome do arquivo vira parte do id salvo nas preferências.
const MAX_STEM: usize = 64;
const MAX_WARNINGS: usize = 10;

/// Lê um tema com teto de tamanho: só arquivo comum (atalho/link simbólico é
/// recusado: poderia apontar para um caminho de rede ou um dispositivo), no
/// máximo [`MAX_FILE_BYTES`] mesmo que cresça durante a leitura, UTF-8 com ou
/// sem BOM (o Bloco de Notas antigo grava BOM).
fn read_theme_file(path: &Path) -> anyhow::Result<String> {
    use std::io::Read;
    let meta = std::fs::symlink_metadata(path)?;
    if !meta.file_type().is_file() {
        anyhow::bail!("não é um arquivo comum");
    }
    if meta.len() > MAX_FILE_BYTES {
        anyhow::bail!("grande demais (máx. {} KB)", MAX_FILE_BYTES / 1024);
    }
    let mut buf = Vec::with_capacity(meta.len() as usize);
    std::fs::File::open(path)?.take(MAX_FILE_BYTES + 1).read_to_end(&mut buf)?;
    if buf.len() as u64 > MAX_FILE_BYTES {
        anyhow::bail!("grande demais (máx. {} KB)", MAX_FILE_BYTES / 1024);
    }
    let text = String::from_utf8(buf).map_err(|_| anyhow::anyhow!("não está em UTF-8"))?;
    Ok(text.strip_prefix('\u{feff}').map(str::to_owned).unwrap_or(text))
}

#[derive(serde::Deserialize)]
struct ThemeFile {
    #[serde(default)]
    name: String,
    #[serde(default)]
    base: String,
    #[serde(default)]
    colors: std::collections::BTreeMap<String, String>,
}

/// `#RRGGBB` / `#RRGGBBAA` (alfa não multiplicado).
pub fn parse_hex(s: &str) -> Option<Color32> {
    let h = s.trim().strip_prefix('#')?;
    if !h.is_ascii() || !(h.len() == 6 || h.len() == 8) {
        return None;
    }
    let byte = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).ok();
    let (r, g, b) = (byte(0)?, byte(2)?, byte(4)?);
    let a = if h.len() == 8 { byte(6)? } else { 255 };
    Some(Color32::from_rgba_unmultiplied(r, g, b, a))
}

fn preset(id: &str) -> Option<Palette> {
    presets().into_iter().find(|(p, _, _)| *p == id).map(|(_, _, pal)| pal)
}

/// Lê um tema JSON. Erros de chave/cor viram avisos (a cor fica a da base).
pub fn parse_theme(json: &str, fallback_name: &str) -> anyhow::Result<(String, Palette, Vec<String>)> {
    let json = json.strip_prefix('\u{feff}').unwrap_or(json);
    let f: ThemeFile = serde_json::from_str(json)?;
    let mut pal = preset(f.base.trim()).unwrap_or(Palette::DEFAULT);
    let mut warnings = Vec::new();
    let clean = |s: &str| s.chars().filter(|c| !c.is_control()).take(40).collect::<String>();
    for (key, value) in &f.colors {
        let w = match (pal.slot(key.trim()), parse_hex(value)) {
            (Some(slot), Some(c)) => {
                *slot = c;
                continue;
            }
            (None, _) => format!("chave desconhecida: {}", clean(key)),
            (Some(_), None) => format!("cor inválida em {}", clean(key)),
        };
        if warnings.len() < MAX_WARNINGS {
            warnings.push(w);
        }
    }
    let name: String = f.name.trim().chars().filter(|c| !c.is_control()).take(MAX_NAME).collect();
    let name = if name.is_empty() { fallback_name.chars().take(MAX_NAME).collect() } else { name };
    Ok((name, pal, warnings))
}

/// Presets + temas válidos da pasta (ordenados por nome do arquivo).
pub fn available(dir: &Path) -> Vec<ThemeEntry> {
    let mut out: Vec<ThemeEntry> = presets()
        .into_iter()
        .map(|(id, name, palette)| ThemeEntry { id: id.to_owned(), name: name.to_owned(), palette })
        .collect();
    let Ok(rd) = std::fs::read_dir(dir) else { return out };
    let mut files: Vec<_> = rd
        .flatten()
        .take(MAX_DIR_ENTRIES)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("json")))
        .collect();
    files.sort();
    for path in files.into_iter().take(MAX_FILES) {
        let Some(stem) = path.file_stem().map(|s| s.to_string_lossy().into_owned()) else { continue };
        if stem.chars().count() > MAX_STEM || stem.chars().any(char::is_control) {
            tracing::warn!("tema ignorado (nome de arquivo longo demais)");
            continue;
        }
        let parsed = read_theme_file(&path).and_then(|j| parse_theme(&j, &stem));
        match parsed {
            Ok((name, palette, warnings)) => {
                for w in warnings {
                    tracing::warn!("tema {stem}: {w}");
                }
                out.push(ThemeEntry { id: format!("file:{stem}"), name, palette });
            }
            Err(e) => tracing::warn!("tema {stem} inválido: {e}"),
        }
    }
    out
}

/// Paleta de um id (`file:` lido da pasta); desconhecido = padrão.
pub fn resolve(id: &str, dir: &Path) -> Palette {
    if let Some(p) = preset(id) {
        return p;
    }
    if id.starts_with("file:") {
        if let Some(e) = available(dir).into_iter().find(|e| e.id == id) {
            return e.palette;
        }
        tracing::warn!("tema {id} não encontrado; usando o padrão");
    }
    Palette::DEFAULT
}

/// Pasta dos temas do usuário; criada com um exemplo na primeira vez.
pub fn themes_dir() -> std::path::PathBuf {
    let dir = crate::cache::paths::config_dir().join("themes");
    if !dir.exists() && std::fs::create_dir_all(&dir).is_ok() {
        let _ = std::fs::write(dir.join("exemplo-ambar.json"), EXAMPLE_THEME);
    }
    dir
}

pub const EXAMPLE_THEME: &str = r##"{
  "name": "Exemplo (Âmbar)",
  "base": "oled",
  "colors": {
    "accent": "#ffb300",
    "selection": "#5a4000",
    "text_dim": "#c8b89a"
  }
}
"##;

// ---- fontes -------------------------------------------------------------------------

pub fn bold() -> FontFamily {
    FontFamily::Name("bold".into())
}

/// Escala tipográfica fixa. O egui rasteriza cada glifo por tamanho no atlas de
/// fontes (RAM + cópia no driver); poucos tamanhos = atlas pequeno.
const SIZES: [f32; 9] = [12.0, 13.0, 14.0, 15.0, 18.0, 20.0, 24.0, 34.0, 44.0];

pub fn snap(size: f32) -> f32 {
    SIZES.iter().copied().min_by(|a, b| (a - size).abs().total_cmp(&(b - size).abs())).unwrap_or(size)
}

/// `size` andando `steps` degraus na escala (sem sair dela).
pub fn step(size: f32, steps: i8) -> f32 {
    let at = SIZES.iter().position(|s| *s == snap(size)).unwrap_or(0) as i32;
    SIZES[(at + steps as i32).clamp(0, SIZES.len() as i32 - 1) as usize]
}

/// v1.6: tamanhos da escala já pedidos (bit i = `SIZES[i]`); o `--soak` relata
/// quantos (teto: 9). Uma operação atômica por chamada, sem alocação.
static SIZES_USED: AtomicU16 = AtomicU16::new(0);

fn record(size: f32) -> f32 {
    if let Some(i) = SIZES.iter().position(|s| *s == size) {
        SIZES_USED.fetch_or(1 << i, Ordering::Relaxed);
    }
    size
}

/// Quantos tamanhos de fonte distintos a interface já usou (≤ 9 por construção).
pub fn sizes_used() -> u32 {
    SIZES_USED.load(Ordering::Relaxed).count_ones()
}

pub fn font(size: f32) -> FontId {
    FontId::new(record(snap(size)), FontFamily::Proportional)
}

pub fn font_bold(size: f32) -> FontId {
    FontId::new(record(snap(size)), bold())
}

fn try_font(defs: &mut FontDefinitions, key: &str, file: &str) -> bool {
    let dir = std::env::var_os("WINDIR").map(std::path::PathBuf::from).unwrap_or_else(|| "C:\\Windows".into());
    match std::fs::read(dir.join("Fonts").join(file)) {
        Ok(bytes) => {
            defs.font_data.insert(key.to_owned(), Arc::new(FontData::from_owned(bytes)));
            true
        }
        Err(_) => false,
    }
}

/// Fontes CJK do Windows usadas como último recurso (japonês, coreano, chinês),
/// na ordem de preferência de cada script. `index` = face dentro do `.ttc`.
const CJK_FONTS: &[(&str, &[&str])] = &[
    ("cjk-ja", &["YuGothR.ttc", "YuGothM.ttc", "meiryo.ttc", "msgothic.ttc"]),
    ("cjk-ko", &["malgun.ttf", "gulim.ttc"]),
    ("cjk-zh", &["msyh.ttc", "simsun.ttc"]),
];
/// As mesmas em negrito, para a família em negrito (títulos, verso atual da letra).
const CJK_BOLD_FONTS: &[(&str, &[&str])] = &[
    ("cjk-ja-bold", &["YuGothB.ttc", "meiryob.ttc"]),
    ("cjk-ko-bold", &["malgunbd.ttf"]),
    ("cjk-zh-bold", &["msyhbd.ttc"]),
];
/// Teto por arquivo (os maiores do Windows 11 têm ~20 MB).
const CJK_MAX_BYTES: u64 = 64 * 1024 * 1024;

/// Mapeia um arquivo de `%WINDIR%\Fonts` somente leitura e devolve os bytes por
/// toda a vida do processo. Diferente de `std::fs::read`, as páginas são
/// compartilhadas com o sistema e só entram na memória quando um glifo é
/// desenhado: as fontes CJK (10–20 MB cada) não aumentam o privado do app.
/// O egui usa bytes `'static` sem copiar (`FontRef`); a escala continua com os
/// mesmos 9 tamanhos, então o atlas só ganha os glifos realmente exibidos.
#[cfg(windows)]
fn map_system_font(file: &str) -> Option<&'static [u8]> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Memory::{CreateFileMappingW, MapViewOfFile, FILE_MAP_READ, PAGE_READONLY};
    let dir = std::env::var_os("WINDIR").map(std::path::PathBuf::from).unwrap_or_else(|| "C:\\Windows".into());
    let path = dir.join("Fonts").join(file);
    // Só arquivo comum (nada de link simbólico apontando para outro lugar).
    let meta = std::fs::symlink_metadata(&path).ok().filter(|m| m.is_file())?;
    let len = meta.len();
    if !(1024..=CJK_MAX_BYTES).contains(&len) {
        return None;
    }
    let f = std::fs::File::open(&path).ok()?;
    // SAFETY: handle de arquivo válido aberto para leitura; mapeamento somente leitura
    // do arquivo inteiro. A vista fica mapeada até o processo sair (fontes do egui
    // vivem o processo todo) e o handle do mapeamento pode fechar depois de mapear.
    unsafe {
        let map = CreateFileMappingW(f.as_raw_handle() as _, std::ptr::null(), PAGE_READONLY, 0, 0, std::ptr::null());
        if map.is_null() {
            return None;
        }
        let view = MapViewOfFile(map, FILE_MAP_READ, 0, 0, 0);
        CloseHandle(map);
        if view.Value.is_null() {
            return None;
        }
        Some(std::slice::from_raw_parts(view.Value as *const u8, len as usize))
    }
}

#[cfg(not(windows))]
fn map_system_font(_file: &str) -> Option<&'static [u8]> {
    None
}

/// Métricas verticais de uma fonte, em fração do tamanho: (ascendente, altura da linha).
/// Lê só `head`, `hhea` e `OS/2` (a 1ª face de um `.ttc`), com todos os acessos conferidos.
fn vertical_metrics(b: &[u8]) -> Option<(f32, f32)> {
    let u16_at = |o: usize| Some(u16::from_be_bytes(b.get(o..o + 2)?.try_into().ok()?));
    let i16_at = |o: usize| Some(u16_at(o)? as i16 as f32);
    let u32_at = |o: usize| Some(u32::from_be_bytes(b.get(o..o + 4)?.try_into().ok()?) as usize);
    let face = if b.get(..4)? == b"ttcf" { u32_at(12)? } else { 0 };
    let table = |tag: &[u8; 4]| {
        (0..u16_at(face + 4)? as usize).map(|i| face + 12 + i * 16).find(|r| b.get(*r..*r + 4) == Some(tag)).and_then(|r| u32_at(r + 8))
    };
    let em = u16_at(table(b"head")? + 18)? as f32;
    // `USE_TYPO_METRICS` (bit 7 de fsSelection) troca de tabela, como no egui.
    let os2 = table(b"OS/2").filter(|o| u16_at(o + 62).is_some_and(|f| f & 0x80 != 0));
    let at = os2.map_or(table(b"hhea")? + 4, |o| o + 68);
    let (asc, desc, gap) = (i16_at(at)?, i16_at(at + 2)?, i16_at(at + 4)?);
    (em > 0.0).then_some((asc / em, (asc - desc + gap) / em))
}

/// Quanto baixar os glifos de `font` para a linha de base coincidir com a de `main`
/// (fração do tamanho). O egui centraliza a **altura** das duas fontes na linha: com a Yu
/// Gothic, que reserva meio corpo de entrelinha, os kanji subiam um terço do tamanho ao
/// lado do texto latino ("lemon 米津玄師").
fn baseline_shift(main: &[u8], font: &[u8]) -> f32 {
    let (Some((a, h)), Some((fa, fh))) = (vertical_metrics(main), vertical_metrics(font)) else { return 0.0 };
    (a - fa - 0.5 * (h - fh)).clamp(-0.5, 0.5)
}

/// Registra as fontes CJK presentes e devolve as chaves, em ordem de fallback. `main` =
/// fonte latina da família (alinhamento pela linha de base).
fn install_cjk(defs: &mut FontDefinitions, list: &[(&str, &[&str])], main: &str) -> Vec<String> {
    let mut keys = Vec::new();
    for (key, files) in list {
        if let Some((file, bytes)) = files.iter().find_map(|f| map_system_font(f).map(|b| (*f, b))) {
            let y_offset_factor = defs.font_data.get(main).map_or(0.0, |m| baseline_shift((*m.font).as_ref(), bytes));
            let tweak = egui::FontTweak { y_offset_factor, ..Default::default() };
            defs.font_data.insert((*key).to_owned(), Arc::new(FontData::from_static(bytes).tweak(tweak)));
            tracing::debug!("fonte {key}: {file}");
            keys.push((*key).to_owned());
        }
    }
    keys
}

/// Fontes + estilo + tema padrão (chamado uma vez ao abrir; o app aplica o
/// tema salvo logo depois com [`apply`]).
pub fn install(ctx: &egui::Context) {
    // Fontes: Segoe UI (Windows) com fallback para as fontes embutidas do egui
    // (que trazem os ícones ▶ ⏸ ⏮ ⏭ 🔊 usados na interface).
    let mut defs = FontDefinitions::default();
    let defaults = defs.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    let mut regular = defaults.clone();
    if try_font(&mut defs, "segoe", "segoeui.ttf") {
        regular.insert(0, "segoe".into());
    }
    let mut bold_family = defaults;
    if try_font(&mut defs, "segoe-bold", "seguisb.ttf") || try_font(&mut defs, "segoe-bold", "segoeuib.ttf") {
        bold_family.insert(0, "segoe-bold".into());
    } else if let Some(first) = regular.first().cloned() {
        bold_family.insert(0, first);
    }
    // Japonês/coreano/chinês por último: só caem nelas os glifos que a Segoe UI e
    // as fontes do egui não têm (títulos como "宇多田ヒカル - First Love").
    let cjk = install_cjk(&mut defs, CJK_FONTS, "segoe");
    // Em negrito primeiro; a regular cobre o que faltar (Windows sem as fontes em negrito).
    bold_family.extend(install_cjk(&mut defs, CJK_BOLD_FONTS, "segoe-bold"));
    regular.extend(cjk.iter().cloned());
    bold_family.extend(cjk);
    defs.families.insert(FontFamily::Proportional, regular);
    defs.families.insert(bold(), bold_family);
    ctx.set_fonts(defs);

    apply(ctx, Palette::DEFAULT);

    // v1.6: nos dois estilos (escuro e claro) do egui: o tema Claro usa o estilo claro.
    ctx.all_styles_mut(|s| {
        s.spacing.item_spacing = egui::vec2(8.0, 6.0);
        s.spacing.button_padding = egui::vec2(12.0, 6.0);
        s.spacing.scroll.floating = true;
        s.text_styles.insert(TextStyle::Body, font(14.0));
        s.text_styles.insert(TextStyle::Button, font(14.0));
        s.text_styles.insert(TextStyle::Small, font(12.0));
        s.text_styles.insert(TextStyle::Heading, font_bold(22.0));
        s.interaction.selectable_labels = false;
    });
}

/// Troca o tema na hora (paleta + visuais do egui); o próximo frame já desenha com ele.
pub fn apply(ctx: &egui::Context, p: Palette) {
    set_current(p);
    let light = is_light(&p);
    let mut v = if light { egui::Visuals::light() } else { egui::Visuals::dark() };
    v.panel_fill = p.bg;
    v.window_fill = p.window;
    v.window_stroke = Stroke::new(1.0_f32, p.window_stroke);
    v.window_corner_radius = CornerRadius::same(12);
    v.extreme_bg_color = p.window;
    // v2.0: campo de texto com o fundo dos controles. Com o do modal (`extreme_bg`) e sem
    // borda nos temas escuros, o campo desfocado sumia: só o texto, desalinhado do rótulo.
    v.text_edit_bg_color = Some(p.surface);
    v.faint_bg_color = p.faint;
    v.override_text_color = Some(p.text);
    v.selection.bg_fill = p.selection;
    v.selection.stroke = Stroke::new(1.0_f32, p.accent);
    v.hyperlink_color = p.text;
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, p.separator);
    v.widgets.inactive.weak_bg_fill = p.surface;
    v.widgets.inactive.bg_fill = p.surface;
    v.widgets.inactive.corner_radius = CornerRadius::same(18);
    v.widgets.hovered.weak_bg_fill = p.hover;
    v.widgets.hovered.bg_fill = p.hover;
    v.widgets.hovered.corner_radius = CornerRadius::same(18);
    v.widgets.active.weak_bg_fill = p.pressed;
    v.widgets.active.corner_radius = CornerRadius::same(18);
    if light {
        // Fundo claro: caixas de seleção, campos e botões cinza-claros sumiam no
        // branco; uma borda suave (o contorno a 60%) os delimita.
        let soft = p.outline.gamma_multiply(0.6);
        v.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, soft);
        v.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, p.outline);
    }
    v.slider_trailing_fill = true;
    // Mesmos visuais nos dois estilos e preferência explícita: o modo claro/escuro do
    // Windows nunca troca o estilo por baixo do app (antes, `System` podia trocar para
    // um estilo sem as cores do tema).
    ctx.set_visuals_of(egui::Theme::Dark, v.clone());
    ctx.set_visuals_of(egui::Theme::Light, v);
    ctx.set_theme(if light { egui::Theme::Light } else { egui::Theme::Dark });
    ctx.request_repaint();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// v2.1.0: kanji, Hangul e pinyin ao lado de texto latino ficam na mesma linha de base
    /// (o meio do ideograma perto do meio das maiúsculas), em regular e negrito, e a linha
    /// tem a mesma altura.
    #[test]
    fn v210_cjk_sits_on_the_latin_baseline() {
        let ctx = egui::Context::default();
        install(&ctx);
        ctx.run_ui(egui::RawInput::default(), |_| {}).textures_delta.clear();
        if map_system_font("YuGothR.ttc").is_none() {
            return; // Windows sem as fontes japonesas
        }
        for f in [font(14.0), font(24.0), font_bold(13.0), font_bold(34.0)] {
            let size = f.size;
            let g = ctx.fonts_mut(|fo| fo.layout_no_wrap("H夢한中".to_owned(), f.clone(), Color32::WHITE));
            let latin = ctx.fonts_mut(|fo| fo.layout_no_wrap("H".to_owned(), f, Color32::WHITE));
            let mid: Vec<f32> = g.rows[0].glyphs.iter().map(|g| g.pos.y + g.uv_rect.offset.y + g.uv_rect.size.y / 2.0).collect();
            for (c, m) in "夢한中".chars().zip(&mid[1..]) {
                assert!((m - mid[0]).abs() <= size * 0.11 + 0.5, "{c} a {:.1} pt do meio do H em {size} pt: {mid:?}", m - mid[0]);
            }
            assert!((g.size().y - latin.size().y).abs() < 0.6, "altura da linha: {} × {}", g.size().y, latin.size().y);
        }
    }

    #[test]
    fn v210_font_metrics_never_panic() {
        assert_eq!(baseline_shift(b"", b"ttcf"), 0.0);
        let Some(b) = map_system_font("YuGothR.ttc").or_else(|| map_system_font("msyh.ttc")) else { return };
        assert!(vertical_metrics(b).is_some_and(|(a, h)| (0.7..1.3).contains(&a) && (0.9..2.0).contains(&h)));
        for n in [4, 12, 16, 40, 300, 2_000] {
            vertical_metrics(&b[..n]);
        }
        let mut broken = b[..4_096].to_vec();
        for at in [4, 12, 13, 16, 17, 60, 100] {
            broken[at] = 0xFF;
            vertical_metrics(&broken);
        }
    }

    #[test]
    fn accent_override_and_theme_json_roundtrip() {
        assert_eq!(clean_accent(" #22C55E "), "#22c55e");
        for bad in ["", "22c55e", "#22c55", "#22c55e80", "#gggggg", "red"] {
            assert_eq!(clean_accent(bad), "", "{bad}");
        }
        let d = Palette::DEFAULT;
        assert_eq!(with_accent(d, ""), d, "vazio = cor do tema");
        let green = with_accent(d, "#22c55e");
        assert_eq!(green.accent, rgb(0x22, 0xc5, 0x5e));
        assert_ne!(green.selection, d.selection);
        assert_eq!(green.bg, d.bg, "só destaque e seleção mudam");
        // O destaque padrão sobre o próprio tema dá a mesma seleção (±1 por arredondamento).
        let same = with_accent(d, "#ff0033");
        assert!((same.selection.r() as i32 - d.selection.r() as i32).abs() <= 2);
        for (id, name, pal) in presets() {
            let json = theme_json(name, id, &pal);
            let (n, parsed, warnings) = parse_theme(&json, "x").unwrap();
            assert!(warnings.is_empty(), "{id}: {warnings:?}");
            assert_eq!(n, name);
            assert_eq!(parsed, pal, "{id}: JSON completo volta idêntico");
        }
    }

    #[test]
    fn duplicate_theme_never_overwrites() {
        let dir = std::env::temp_dir().join(format!("ytm-theme-dup-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (p1, id1) = duplicate_theme("midnight", "#ec4899", &dir).unwrap();
        let (p2, id2) = duplicate_theme("midnight", "", &dir).unwrap();
        assert!(p1.ends_with("meia-noite-copia.json"), "{p1:?}");
        assert!(p2.ends_with("meia-noite-copia-2.json"), "{p2:?}");
        assert_eq!((id1.as_str(), id2.as_str()), ("file:meia-noite-copia", "file:meia-noite-copia-2"));
        let first = resolve(&id1, &dir);
        assert_eq!(first.accent, rgb(0xec, 0x48, 0x99), "o destaque escolhido vai junto");
        assert_eq!(resolve(&id2, &dir), resolve("midnight", &dir));
        let names: Vec<String> = available(&dir).into_iter().map(|e| e.name).collect();
        assert!(names.contains(&"Meia-Noite (cópia)".to_string()), "{names:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn default_palette_matches_v1() {
        // O padrão não pode mudar: o visual do YouTube Music é a referência.
        let d = Palette::DEFAULT;
        assert_eq!(d.bg, Color32::from_rgb(3, 3, 3));
        assert_eq!(d.accent, Color32::from_rgb(255, 0, 51));
        assert_eq!(d.text_dim, Color32::from_rgb(170, 170, 170));
        assert_eq!(d.row_hover, Color32::from_rgba_premultiplied(10, 10, 10, 10));
        assert_eq!(presets()[0].2, d);
        assert_eq!(presets()[0].0, DEFAULT_THEME);
        let ids: Vec<_> = presets().iter().map(|p| p.0).collect();
        assert_eq!(ids, ["ytm-dark", "oled", "midnight", "high-contrast", "ytm-light"]);
        // Texto sobre o destaque: branco no vermelho do padrão (igual à v1.0),
        // escuro nos destaques claros; contraste de componente (≥ 3:1) em todos os presets.
        assert_eq!(on_accent_for(&d), Color32::WHITE);
        for (id, _, p) in presets() {
            let c = contrast_ratio(on_accent_for(&p), p.accent);
            assert!(c >= 3.0, "{id}: texto sobre o destaque com contraste {c:.2}");
        }
        assert_eq!(on_accent_for(&presets()[3].2), presets()[3].2.on_light, "amarelo do Alto Contraste = texto escuro");
        assert_eq!(on_accent_for(&presets()[2].2), presets()[2].2.on_light, "azul claro da Meia-Noite = texto escuro");
        let (_, amber, _) = parse_theme(EXAMPLE_THEME, "x").unwrap();
        assert_eq!(on_accent_for(&amber), amber.on_light);
    }

    /// v1.6: tema Claro contrastado (WCAG: texto ≥ 4,5:1, principal ≥ 7:1) em todas
    /// as superfícies onde o texto aparece, texto sobre o destaque e sobre as
    /// pílulas, e a escolha do tema efetivo com "Seguir tema do Windows".
    #[test]
    fn v16_light_theme_contrast_and_follow_system() {
        let l = preset(LIGHT_THEME).expect("preset Claro");
        assert!(is_light(&l) && !is_light(&Palette::DEFAULT));
        for (name, surface) in [
            ("bg", l.bg),
            ("sidebar", l.sidebar),
            ("player", l.player),
            ("popup", l.popup),
            ("surface", l.surface),
            ("hover", l.hover),
            ("window", l.window),
            ("toast", l.toast),
            ("warning_bg", l.warning_bg),
        ] {
            let c = contrast_ratio(l.text, surface);
            assert!(c >= 7.0, "texto sobre {name}: {c:.2}");
            let d = contrast_ratio(l.text_dim, surface);
            assert!(d >= 4.5 || name == "hover" || name == "surface", "texto secundário sobre {name}: {d:.2}");
        }
        for (name, fg) in [("accent", l.accent), ("error", l.error), ("offline", l.offline), ("warning", l.warning)] {
            let c = contrast_ratio(fg, l.player).min(contrast_ratio(fg, l.bg));
            assert!(c >= 4.5, "{name} como texto: {c:.2}");
        }
        let on = on_accent_for(&l);
        assert!(contrast_ratio(on, l.accent) >= 4.5, "texto sobre o destaque: {:.2}", contrast_ratio(on, l.accent));
        assert!(contrast_ratio(l.on_light, l.text) >= 7.0, "texto das pílulas selecionadas");
        assert!(contrast_ratio(l.on_dark, l.danger) >= 4.5, "botão de perigo");
        // Destaque claro escolhido pelo usuário no tema Claro: texto escuro (do `text`).
        let amber = with_accent(l, "#ffb300");
        assert_eq!(on_accent_for(&amber), l.text);
        // Seguir o Windows.
        assert_eq!(effective_id("midnight", false, true), "midnight");
        assert_eq!(effective_id("midnight", true, true), LIGHT_THEME);
        assert_eq!(effective_id("midnight", true, false), "midnight");
        assert_eq!(effective_id(LIGHT_THEME, true, false), DEFAULT_THEME, "Claro escolhido + Windows escuro = padrão escuro");
        assert_eq!(effective_id(LIGHT_THEME, false, false), LIGHT_THEME);
    }

    /// Auditoria v1.7.1: contraste WCAG 2.x de **todos** os presets (antes só o
    /// Claro era conferido) — texto principal, secundário e de erro ≥ 4,5:1 em toda
    /// superfície onde aparecem; aviso sobre a faixa de aviso e texto do botão de
    /// perigo ≥ 4,5:1; texto sobre o destaque ≥ 3:1 (componente) com qualquer cor
    /// da paleta rápida. `disabled` fica de fora (controle inativo é isento, 1.4.3).
    #[test]
    fn v171_every_preset_keeps_wcag_text_contrast() {
        for (id, _, p) in presets() {
            let surfaces = [
                ("bg", p.bg),
                ("sidebar", p.sidebar),
                ("player", p.player),
                ("popup", p.popup),
                ("surface", p.surface),
                ("hover", p.hover),
                ("window", p.window),
                ("toast", p.toast),
            ];
            for (name, s) in surfaces {
                for (fg_name, fg) in [("text", p.text), ("text_dim", p.text_dim), ("error", p.error)] {
                    let c = contrast_ratio(fg, s);
                    assert!(c >= 4.5, "{id}: {fg_name} sobre {name} = {c:.2}");
                }
            }
            let c = contrast_ratio(p.warning, p.warning_bg);
            assert!(c >= 4.5, "{id}: aviso sobre a faixa = {c:.2}");
            let c = contrast_ratio(p.on_dark, p.danger);
            assert!(c >= 4.5, "{id}: botão de perigo = {c:.2}");
            for (swatch, hex) in std::iter::once(("do preset", to_hex_rgb(p.accent))).chain(ACCENT_SWATCHES.iter().map(|(n, h)| (*n, h.to_string()))) {
                let q = with_accent(p, &hex);
                let c = contrast_ratio(on_accent_for(&q), q.accent);
                assert!(c >= 3.0, "{id}: texto sobre o destaque {swatch} = {c:.2}");
            }
        }
    }

    /// v1.8.0 (seção 3.2): botão com texto no destaque chega a 4,5:1 (AA, texto
    /// normal) em todo preset × amostra, mudando a cor o mínimo (mesmo matiz,
    /// nenhum canal a mais de 40 níveis do original); destaque que já passava fica igual.
    #[test]
    fn v18_text_on_accent_buttons_reaches_aa() {
        for (id, _, p) in presets() {
            for (swatch, hex) in std::iter::once(("do preset".to_owned(), to_hex_rgb(p.accent))).chain(ACCENT_SWATCHES.iter().map(|(n, h)| ((*n).to_owned(), h.to_string()))) {
                let q = with_accent(p, &hex);
                let (fg, fill) = (on_accent_for(&q), accent_fill_for(&q));
                let c = contrast_ratio(fg, fill);
                assert!(c >= 4.5, "{id} {swatch}: {c:.2}:1");
                let d = [fill.r().abs_diff(q.accent.r()), fill.g().abs_diff(q.accent.g()), fill.b().abs_diff(q.accent.b())];
                assert!(d.iter().all(|x| *x <= 40), "{id} {swatch}: {} → {} muda demais", to_hex_rgb(q.accent), to_hex_rgb(fill));
                if contrast_ratio(fg, q.accent) >= 4.5 {
                    assert_eq!(fill, q.accent, "{id} {swatch}: já passava, fica igual");
                }
            }
        }
        let red = with_accent(preset(DEFAULT_THEME).unwrap(), "#ff0033");
        println!("vermelho padrão: #ff0033 → {}", to_hex_rgb(accent_fill_for(&red)));
    }

    /// v1.8.0 (seção 3.2, medição): texto sobre o destaque (botões primários de
    /// 13–15 px = "texto normal" no WCAG, que pede 4,5:1) em cada preset × amostra.
    /// `cargo test measure_v18_accent_text -- --ignored --nocapture`
    #[test]
    #[ignore = "medição para o relatório"]
    fn measure_v18_accent_text_contrast() {
        let mut below = 0;
        let mut total = 0;
        for (id, _, p) in presets() {
            for (swatch, hex) in std::iter::once(("do preset".to_owned(), to_hex_rgb(p.accent))).chain(ACCENT_SWATCHES.iter().map(|(n, h)| ((*n).to_owned(), h.to_string()))) {
                let q = with_accent(p, &hex);
                let fg = on_accent_for(&q);
                let c = contrast_ratio(fg, q.accent);
                total += 1;
                if c < 4.5 {
                    below += 1;
                    println!("{id:>16} {swatch:>12} {hex}: texto {} = {c:.2}:1", to_hex_rgb(fg));
                }
            }
        }
        println!("{below} de {total} combinações abaixo de 4,5:1");
    }

    /// v1.6: o tema Claro usa os visuais claros do egui nos dois estilos e fixa a
    /// preferência (o modo do sistema não troca o estilo).
    #[test]
    fn v16_apply_light_sets_both_styles() {
        let ctx = egui::Context::default();
        let l = preset(LIGHT_THEME).unwrap();
        apply(&ctx, l);
        assert_eq!(ctx.theme(), egui::Theme::Light);
        for t in [egui::Theme::Dark, egui::Theme::Light] {
            let v = &ctx.style_of(t).visuals;
            assert_eq!((v.panel_fill, v.override_text_color), (l.bg, Some(l.text)), "{t:?}");
        }
        assert!(!ctx.global_style().visuals.dark_mode);
        apply(&ctx, Palette::DEFAULT);
        assert_eq!(ctx.theme(), egui::Theme::Dark);
        assert!(ctx.style_of(egui::Theme::Light).visuals.dark_mode, "estilo claro também com os visuais escuros");
        set_current(Palette::DEFAULT);
    }

    #[test]
    fn hex_and_json_themes() {
        assert_eq!(parse_hex("#ff0033"), Some(Color32::from_rgb(255, 0, 51)));
        assert_eq!(parse_hex("#FFFFFF14"), Some(Color32::from_rgba_unmultiplied(255, 255, 255, 20)));
        for bad in ["ff0033", "#ff00", "#gg0000", "#ff00331", "#ÿÿÿÿÿÿ", ""] {
            assert_eq!(parse_hex(bad), None, "{bad}");
        }
        let (name, pal, warn) =
            parse_theme(r##"{"name":"Teste","base":"midnight","colors":{"accent":"#00ff00","nada":"#000000","bg":"azul"}}"##, "x")
                .unwrap();
        assert_eq!(name, "Teste");
        assert_eq!(pal.accent, Color32::from_rgb(0, 255, 0));
        assert_eq!(pal.bg, preset("midnight").unwrap().bg, "cor inválida mantém a da base");
        assert_eq!(warn.len(), 2);
        let (name, pal, _) = parse_theme("{}", "arquivo").unwrap();
        assert_eq!((name.as_str(), pal), ("arquivo", Palette::DEFAULT));
        assert!(parse_theme("[1,2]", "x").is_err());
        let (exemplo, _, w) = parse_theme(EXAMPLE_THEME, "x").unwrap();
        assert_eq!(exemplo, "Exemplo (Âmbar)");
        assert!(w.is_empty());
        // Todas as chaves documentadas são aceitas.
        let mut p = Palette::DEFAULT;
        for k in Palette::KEYS {
            assert!(p.slot(k).is_some(), "{k}");
        }
    }

    #[test]
    fn folder_themes_are_listed_and_resolved() {
        let dir = std::env::temp_dir().join(format!("ytm-themes-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("b-meu.json"), r##"{"name":"Meu","colors":{"accent":"#123456"}}"##).unwrap();
        std::fs::write(dir.join("a-quebrado.json"), "{ não é json").unwrap();
        std::fs::write(dir.join("c-grande.json"), vec![b' '; (MAX_FILE_BYTES + 1) as usize]).unwrap();
        std::fs::write(dir.join("leia.txt"), "x").unwrap();
        let list = available(&dir);
        assert_eq!(list.len(), 6, "5 presets + 1 arquivo válido");
        assert_eq!(list[5].id, "file:b-meu");
        assert_eq!(resolve("file:b-meu", &dir).accent, Color32::from_rgb(0x12, 0x34, 0x56));
        assert_eq!(resolve("file:sumiu", &dir), Palette::DEFAULT);
        assert_eq!(resolve("midnight", &dir), preset("midnight").unwrap());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Arquivos hostis/corrompidos: nunca pânico nem travamento; o que é
    /// aproveitável vira tema, o resto é ignorado com aviso limitado.
    #[test]
    fn hostile_theme_files_are_contained() {
        // Aninhamento profundo (limite de recursão do serde_json), tipos errados, números enormes.
        let deep = format!("{}{}", "[".repeat(100_000), "]".repeat(100_000));
        assert!(parse_theme(&deep, "x").is_err());
        assert!(parse_theme(r#"{"colors": {"accent": 123}}"#, "x").is_err());
        assert!(parse_theme(r#"{"colors": [1e999999]}"#, "x").is_err());
        assert!(parse_theme("\u{0}\u{1}lixo", "x").is_err());
        // Nome com controles/enorme é limpo e cortado; muitas chaves ruins = no máximo 10 avisos.
        let many: String = (0..5000).map(|i| format!("\"k{i}\":\"#000000\"")).collect::<Vec<_>>().join(",");
        let (name, pal, warn) = parse_theme(&format!("{{\"name\":\"a\\u0007b{}\",\"colors\":{{{many}}}}}", "x".repeat(500)), "f").unwrap();
        assert!(name.starts_with("ab") && name.chars().count() == MAX_NAME, "{name}");
        assert_eq!(pal, Palette::DEFAULT);
        assert_eq!(warn.len(), MAX_WARNINGS);
        // BOM do Bloco de Notas é aceito.
        let (n, p, _) = parse_theme("\u{feff}{\"name\":\"Com BOM\",\"colors\":{\"accent\":\"#010203\"}}", "x").unwrap();
        assert_eq!((n.as_str(), p.accent), ("Com BOM", Color32::from_rgb(1, 2, 3)));

        let dir = std::env::temp_dir().join(format!("ytm-themes-hostile-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("bom.json"), b"\xEF\xBB\xBF{\"name\":\"BOM\"}").unwrap();
        std::fs::write(dir.join("latin1.json"), b"{\"name\":\"Cora\xE7\xE3o\"}").unwrap();
        std::fs::write(dir.join(format!("{}.json", "n".repeat(MAX_STEM + 1))), "{}").unwrap();
        std::fs::create_dir_all(dir.join("pasta.json")).unwrap();
        std::fs::write(dir.join("limite.json"), format!("{{\"name\":\"L\"}}{}", " ".repeat(MAX_FILE_BYTES as usize - 12))).unwrap();
        // Link simbólico (exige modo desenvolvedor no Windows; sem permissão o caso é pulado).
        #[cfg(windows)]
        let linked = std::os::windows::fs::symlink_file(dir.join("bom.json"), dir.join("link.json")).is_ok();
        #[cfg(not(windows))]
        let linked = false;
        let names: Vec<String> = available(&dir).into_iter().skip(presets().len()).map(|e| e.name).collect();
        assert_eq!(names, ["BOM", "L"], "só os arquivos comuns, UTF-8 e dentro do limite");
        if linked {
            println!("link simbólico recusado");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
