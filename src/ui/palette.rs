//! v1.6: paleta de comandos (**Ctrl+K**). Um modal com busca instantânea (sem
//! acento, todas as palavras precisam aparecer) sobre as ações principais:
//! player, velocidade, saída de áudio, presets do equalizador, temas,
//! navegação e as playlists da biblioteca. ↑/↓ escolhem, Enter executa, Esc
//! fecha. Cada comando é só uma [`Action`] — o app executa como qualquer
//! clique (mesmos caminhos, inclusive `sr_leave_for_catalog`).
//!
//! A lista é montada uma vez ao abrir (temas leem a pasta; dispositivos vêm
//! de uma tarefa em segundo plano e entram quando chegam), não a cada frame.

use eframe::egui::{self, vec2, Align2, CursorIcon, Key, Modifiers, Rect, Sense};

use super::actions::{Action, PlayerControl};
use super::pages::detail::fold;
use super::router::Route;
use super::theme;
use crate::audio::eq::EqPreset;
use crate::models::{speed_label, BrowseTarget, LibraryTab, LyricsStyle, Settings, PLAYBACK_SPEEDS};

pub const TITLE: &str = "Paleta de comandos";
/// Nome acessível do campo de busca.
pub const FIELD: &str = "Buscar comando";
pub const EMPTY: &str = "Nenhum comando encontrado";
const ROW_H: f32 = 34.0;
const GROUP_W: f32 = 128.0;

#[derive(Debug, Clone)]
pub struct Command {
    pub group: &'static str,
    pub label: String,
    pub action: Action,
    /// Opção em vigor (velocidade, saída, preset, tema): marcada com ✓.
    pub current: bool,
}

#[derive(Default)]
pub struct PaletteUi {
    pub open: bool,
    pub query: String,
    pub selected: usize,
    focus: bool,
    pub cmds: Vec<Command>,
    /// Dispositivos de saída (WASAPI), listados em segundo plano ao abrir.
    pub devices: Option<Vec<String>>,
}

impl PaletteUi {
    pub fn open_with(&mut self, cmds: Vec<Command>) {
        self.open = true;
        self.query.clear();
        self.selected = 0;
        self.focus = true;
        self.cmds = cmds;
    }

    pub fn close(&mut self) {
        self.open = false;
        self.cmds.clear();
    }
}

/// Estado do app usado para montar os comandos.
pub struct Ctx<'a> {
    pub settings: &'a Settings,
    pub playlists: &'a [(String, String)],
    pub devices: &'a [String],
    /// (id, nome) dos temas (presets + pasta).
    pub themes: &'a [(String, String)],
    pub speed: f32,
    pub has_track: bool,
    pub logged_in: bool,
    pub now_playing_open: bool,
    /// v2.0: Modo Falar ligado, fila desfazível e inspetor aberto.
    pub ducked: bool,
    pub can_undo: bool,
    pub inspector_open: bool,
}

fn cmd(group: &'static str, label: impl Into<String>, action: Action, current: bool) -> Command {
    Command { group, label: label.into(), action, current }
}

pub fn commands(c: &Ctx<'_>) -> Vec<Command> {
    let mut v = Vec::new();
    let p = "Player";
    if c.has_track {
        v.push(cmd(p, "Reproduzir/pausar", Action::Player(PlayerControl::TogglePause), false));
        v.push(cmd(p, "Próxima faixa", Action::Player(PlayerControl::Next), false));
        v.push(cmd(p, "Faixa anterior", Action::Player(PlayerControl::Prev), false));
    }
    v.push(cmd(p, "Aleatório (ligar/desligar)", Action::Player(PlayerControl::Shuffle), false));
    v.push(cmd(p, "Repetir (fila, faixa, desligado)", Action::Player(PlayerControl::Repeat), false));
    let np = if c.now_playing_open { "Fechar Tocando agora" } else { "Abrir Tocando agora (letra em tela cheia)" };
    v.push(cmd(p, np, Action::NowPlaying(Some(!c.now_playing_open)), false));
    v.push(cmd(p, "Abrir letras no painel", Action::OpenLyrics, false));
    v.push(cmd(p, "Abrir arquivos do PC…", Action::OpenLocalFiles, false));
    v.push(cmd(p, "Mini-player", Action::ToggleMini, false));
    let viz = if c.settings.visualizer { "Desligar visualizador de áudio" } else { "Ligar visualizador de áudio" };
    v.push(cmd(p, viz, Action::ToggleVisualizer, false));
    // v2.0
    if c.can_undo {
        v.push(cmd(p, "Desfazer: voltar a fila anterior (Ctrl+Z)", Action::UndoQueue, false));
    }
    let duck = if c.ducked { "Sair do Modo Falar (volume normal)" } else { "Modo Falar: abaixar a música (T)" };
    v.push(cmd(p, duck, Action::ToggleDuck, c.ducked));
    let insp = if c.inspector_open { "Fechar inspetor de áudio" } else { "Inspetor de áudio: codec, taxas, buffer (I)" };
    v.push(cmd(p, insp, Action::ToggleAudioInspector, false));
    let ch = "Canais";
    v.push(cmd(ch, if c.settings.mono { "Saída mono: desligar (estéreo)" } else { "Saída mono: ligar" }, Action::ToggleMono, c.settings.mono));
    v.push(cmd(ch, "Balanço no centro", Action::SetBalance(0), c.settings.balance == 0));

    let pp = c.settings.preserve_pitch;
    v.push(cmd("Velocidade", if pp { "Tom preservado: desligar (o tom acompanha a velocidade)" } else { "Preservar o tom ao mudar a velocidade" }, Action::TogglePreservePitch, pp));
    for s in PLAYBACK_SPEEDS {
        v.push(cmd("Velocidade", format!("Velocidade {}", speed_label(s)), Action::SetSpeed(s), (c.speed - s).abs() < 0.01));
    }

    // v2.1.0
    let ly = "Letra";
    let (romaji, translate) = (c.settings.lyrics_romaji, c.settings.lyrics_translate);
    v.push(cmd(ly, if romaji { "Romanização: desligar" } else { "Romanização: mostrar sob cada verso" }, Action::LyricsRomaji(!romaji), romaji));
    v.push(cmd(ly, if translate { "Tradução: desligar" } else { "Tradução: mostrar sob cada verso" }, Action::LyricsTranslation(!translate), translate));
    for s in LyricsStyle::ALL {
        v.push(cmd(ly, format!("Estilo {}", s.label()), Action::LyricsStyle(s), c.settings.lyrics_style == s));
    }

    let out = "Saída de áudio";
    v.push(cmd(out, "Padrão do sistema", Action::SetOutputDevice(String::new()), c.settings.audio_device.is_empty()));
    for d in c.devices {
        v.push(cmd(out, d.clone(), Action::SetOutputDevice(d.clone()), c.settings.audio_device == *d));
    }

    let eq = "Equalizador";
    v.push(cmd(eq, "Desligar equalizador", Action::SetEqPreset(None), !c.settings.eq.enabled));
    for preset in EqPreset::ALL.into_iter().filter(|p| p.values().is_some()) {
        let on = c.settings.eq.enabled && c.settings.eq_preset == preset;
        v.push(cmd(eq, format!("Preset {}", preset.label()), Action::SetEqPreset(Some(preset)), on));
    }

    let th = "Tema";
    for (id, name) in c.themes {
        v.push(cmd(th, name.clone(), Action::SetTheme(id.clone()), c.settings.theme == *id));
    }
    let follow = c.settings.follow_system_theme;
    let label = if follow { "Parar de seguir o tema do Windows" } else { "Seguir tema do Windows (claro/escuro)" };
    v.push(cmd(th, label, Action::FollowSystemTheme(!follow), false));

    let go = "Ir para";
    v.push(cmd(go, "Início", Action::Navigate(Route::Home), false));
    v.push(cmd(go, "Explorar", Action::Navigate(Route::Explore), false));
    if c.logged_in {
        v.push(cmd(go, "Biblioteca", Action::Navigate(Route::Library(LibraryTab::Playlists)), false));
        v.push(cmd(go, "Músicas curtidas", Action::Navigate(Route::Library(LibraryTab::LikedSongs)), false));
        v.push(cmd(go, "Envios (músicas enviadas)", Action::Navigate(Route::Library(LibraryTab::Uploads)), false));
        v.push(cmd(go, "Importar lista de músicas", Action::OpenImportList, false));
    }
    v.push(cmd(go, "Downloads", Action::Navigate(Route::Library(LibraryTab::Downloads)), false));
    v.push(cmd(go, "Estatísticas", Action::Navigate(Route::Library(LibraryTab::Stats)), false));
    v.push(cmd(go, "Song Request", Action::Navigate(Route::SongRequest), false));
    v.push(cmd(go, "Configurações", Action::OpenSettings, false));

    for (id, title) in c.playlists {
        v.push(cmd("Playlist", title.clone(), Action::Navigate(Route::Browse(BrowseTarget::new(format!("VL{id}")))), false));
    }
    v
}

/// Índices dos comandos que casam com `query` (sem acento; cada palavra precisa
/// começar uma palavra do grupo ou do nome — "tema" não acha "Padrão do
/// sis*tema*"). Vazia = todos, na ordem.
pub fn matches(cmds: &[Command], query: &str) -> Vec<usize> {
    let terms: Vec<String> = fold(query).split_whitespace().map(str::to_owned).collect();
    cmds.iter()
        .enumerate()
        .filter(|(_, c)| {
            let hay = fold(&format!("{} {}", c.group, c.label));
            terms.iter().all(|t| starts_a_word(&hay, t))
        })
        .map(|(i, _)| i)
        .collect()
}

/// `term` aparece em `hay` no começo do texto ou logo depois de um caractere que
/// não é letra/dígito ("1,5" casa com "velocidade 1,5×"; "claro" com "(claro/escuro)").
fn starts_a_word(hay: &str, term: &str) -> bool {
    hay.match_indices(term).any(|(i, _)| hay[..i].chars().next_back().is_none_or(|c| !c.is_alphanumeric()))
}

/// Desenha o modal; devolve a ação escolhida (e fecha). Esc/clique fora fecha.
pub fn show(ctx: &egui::Context, st: &mut PaletteUi) -> Option<Action> {
    if !st.open {
        return None;
    }
    let mut picked = None;
    let screen = ctx.content_rect();
    let width = (screen.width() - 48.0).clamp(320.0, 600.0);
    let list_h = (screen.height() - 220.0).clamp(140.0, 420.0);
    let modal = egui::Modal::new(egui::Id::unique("command-palette")).show(ctx, |ui| {
        ui.set_width(width);
        // Setas e Enter antes do campo: o campo de uma linha não os usa e o Enter
        // não tira o foco dele.
        let (down, up, enter) = ui.input_mut(|i| {
            (
                i.consume_key(Modifiers::NONE, Key::ArrowDown),
                i.consume_key(Modifiers::NONE, Key::ArrowUp),
                i.consume_key(Modifiers::NONE, Key::Enter),
            )
        });
        ui.label(egui::RichText::new(TITLE).font(theme::font_bold(18.0)));
        ui.add_space(4.0);
        let l = ui.label(egui::RichText::new(FIELD).font(theme::font(12.0)).color(theme::text_dim())).id;
        let edit = ui
            .add(
                egui::TextEdit::singleline(&mut st.query)
                    .id(egui::Id::unique("palette-query"))
                    .hint_text("Comando, playlist, dispositivo, tema…")
                    .char_limit(80)
                    .desired_width(f32::INFINITY),
            )
            .labelled_by(l);
        if std::mem::take(&mut st.focus) {
            edit.request_focus();
        }
        if edit.changed() {
            st.selected = 0;
        }
        let shown = matches(&st.cmds, &st.query);
        let moved = down || up;
        if down && !shown.is_empty() {
            st.selected = (st.selected + 1).min(shown.len() - 1);
        }
        if up {
            st.selected = st.selected.saturating_sub(1);
        }
        st.selected = st.selected.min(shown.len().saturating_sub(1));
        if enter {
            picked = shown.get(st.selected).map(|&i| st.cmds[i].action.clone());
        }
        ui.add_space(6.0);
        if shown.is_empty() {
            ui.label(egui::RichText::new(EMPTY).color(theme::text_dim()));
        }
        egui::ScrollArea::vertical().max_height(list_h).auto_shrink([false, true]).show_rows(ui, ROW_H, shown.len(), |ui, range| {
            for row in range {
                let c = &st.cmds[shown[row]];
                let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_H), Sense::click());
                let label = c.label.clone();
                resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &label));
                let sel = row == st.selected;
                if sel || resp.hovered() {
                    ui.painter().rect_filled(rect, 6, if sel { theme::row_active() } else { theme::row_hover() });
                }
                let y = rect.center().y;
                let g = Rect::from_min_max(rect.min, egui::pos2(rect.left() + GROUP_W, rect.bottom()));
                super::widgets::text_line(ui, egui::pos2(g.left() + 10.0, y - 8.0), c.group, theme::font(13.0), theme::text_dim(), GROUP_W - 16.0);
                let mark_w = if c.current { 28.0 } else { 0.0 };
                super::widgets::text_line(
                    ui,
                    egui::pos2(g.right(), y - 9.0),
                    &c.label,
                    theme::font(14.0),
                    theme::text(),
                    rect.right() - g.right() - mark_w - 8.0,
                );
                if c.current {
                    ui.painter().text(egui::pos2(rect.right() - 12.0, y), Align2::RIGHT_CENTER, "✓", theme::font(14.0), theme::accent());
                }
                if sel && moved {
                    resp.scroll_to_me(None);
                }
                if resp.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                    picked = Some(c.action.clone());
                }
            }
        });
        ui.add_space(4.0);
        ui.label(egui::RichText::new("↑/↓ escolhem  •  Enter executa  •  Esc fecha").font(theme::font(12.0)).color(theme::text_dim()));
    });
    if picked.is_some() || modal.should_close() {
        st.close();
    }
    picked
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx_with<'a>(s: &'a Settings, devices: &'a [String], playlists: &'a [(String, String)], themes: &'a [(String, String)]) -> Ctx<'a> {
        Ctx { settings: s, playlists, devices, themes, speed: 1.5, has_track: true, logged_in: true, now_playing_open: false, ducked: false, can_undo: false, inspector_open: false }
    }

    #[test]
    fn v16_palette_lists_everything_and_filters_without_accents() {
        let s = Settings { audio_device: "Fone (Bluetooth)".into(), ..Default::default() };
        let devices = vec!["Alto-falantes (Realtek)".to_owned(), "Fone (Bluetooth)".to_owned()];
        let playlists = vec![("PLabc".to_owned(), "Rock Nacional".to_owned())];
        let themes = vec![("ytm-dark".to_owned(), "Padrão".to_owned()), ("ytm-light".to_owned(), "Claro".to_owned())];
        let cmds = commands(&ctx_with(&s, &devices, &playlists, &themes));
        let find = |q: &str| matches(&cmds, q).into_iter().map(|i| cmds[i].label.clone()).collect::<Vec<_>>();
        assert_eq!(find("rock"), ["Rock Nacional"]);
        assert!(matches!(cmds[matches(&cmds, "rock")[0]].action, Action::Navigate(Route::Browse(ref b)) if b.browse_id == "VLPLabc"));
        assert_eq!(find("fone"), ["Fone (Bluetooth)"]);
        assert!(cmds.iter().any(|c| c.label == "Fone (Bluetooth)" && c.current), "saída atual marcada");
        assert!(cmds.iter().any(|c| c.label == "Velocidade 1,5×" && c.current), "velocidade atual marcada");
        // Sem acento e palavras em qualquer ordem.
        assert_eq!(find("acustico"), ["Preset Acústico"]);
        assert_eq!(find("tema claro")[0], "Claro", "o preset vem antes de \"Seguir tema do Windows (claro/escuro)\"");
        assert!(find("proxima").contains(&"Próxima faixa".to_owned()));
        assert!(find("xyz nada").is_empty());
        // Só no começo de palavra: "tema" não acha "Padrão do sistema".
        assert!(!find("tema").contains(&"Padrão do sistema".to_owned()));
        assert!(find("1,5").contains(&"Velocidade 1,5×".to_owned()));
        assert!(find("escuro").contains(&"Seguir tema do Windows (claro/escuro)".to_owned()));
        assert_eq!(matches(&cmds, "").len(), cmds.len());
        // Personalizado não é preset aplicável.
        assert!(!cmds.iter().any(|c| c.label.contains("Personalizado")));
        // Sem faixa: nada de "Próxima"; visitante: sem Envios.
        let mut c = ctx_with(&s, &devices, &playlists, &themes);
        c.has_track = false;
        c.logged_in = false;
        let cmds = commands(&c);
        assert!(!cmds.iter().any(|c| c.label == "Próxima faixa" || c.label.starts_with("Envios")));
    }
}
