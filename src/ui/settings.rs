//! Configurações (v2.1.2: módulo próprio, redesenhado em cartões).
//!
//! Cada aba é uma pilha de [`card`]s, e cada cartão, uma pilha de linhas com a mesma
//! grade: rótulo e descrição curta à esquerda, controle numa coluna de largura fixa
//! ([`CTRL_W`]) encostada à direita. Um fio separa as linhas ([`divider`]).
//!
//! - [`toggle`]: a linha inteira é o interruptor (alvo grande, um nó de acessibilidade só).
//! - [`row`]/[`pick`]/[`slider_row`]: controle rotulado pelo texto da linha.
//! - [`block`]: conteúdo livre (equalizador, cores, armazenamento, passo a passo).
//!
//! A descrição é curta; o que a completa vai na dica do mouse e na descrição lida pelo
//! leitor de tela ([`explain`]). As alturas saem do texto medido antes de alocar: nenhuma
//! linha muda de tamanho de um quadro para o outro, e o modal nunca se move.

use eframe::egui::{self, pos2, vec2, Align, Color32, CursorIcon, Layout, Rect, Response, RichText, Sense, Ui, WidgetInfo};

use super::dialogs::*;
use super::{theme, widgets};
use crate::audio::eq::{EqPreset, BANDS, MAX_TENTHS};
use crate::models::{
    AudioQuality, BlockKind, CloseAction, LyricsStyle, NightbotFallback, OfflineFormat, Settings, VideoQuality, LYRICS_LANGS, MAX_CROSSFADE_SECS, MAX_OFFLINE_PARALLEL,
    MAX_RECONNECT_SECS, MAX_REPEAT_MINUTES, MAX_REQUEST_MINUTES, MAX_USER_COOLDOWN_MINUTES,
};
use crate::nightbot::sync::NativeSong;

/// Largura máxima do modal e do menu lateral.
pub const SETTINGS_W: f32 = 820.0;
const NAV_W: f32 = 204.0;
/// Coluna dos controles: combos, sliders e campos começam e terminam no mesmo lugar.
const CTRL_W: f32 = 236.0;
/// Valor dos sliders: largura fixa (o número muda, a linha não).
const VALUE_W: f32 = 70.0;
/// Respiro acima e abaixo do texto de uma linha.
const PAD: f32 = 9.0;

/// v2.0 (`--shots`): título da seção que a aba aberta mantém no topo.
pub const SHOTS_SETTINGS_ANCHOR: &str = "shots-settings-anchor";

/// Categorias das Configurações (menu lateral, como Spotify/Discord/VS Code).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SettingsTab {
    #[default]
    General,
    Playback,
    Audio,
    Appearance,
    Integrations,
    System,
}

impl SettingsTab {
    pub const ALL: [SettingsTab; 6] = [
        SettingsTab::General,
        SettingsTab::Playback,
        SettingsTab::Audio,
        SettingsTab::Appearance,
        SettingsTab::Integrations,
        SettingsTab::System,
    ];

    pub fn label(self) -> &'static str {
        match self {
            SettingsTab::General => "Geral & Janela",
            SettingsTab::Playback => "Reprodução & Offline",
            SettingsTab::Audio => "Áudio & Equalizador",
            SettingsTab::Appearance => "Aparência & Atalhos",
            SettingsTab::Integrations => "Integrações",
            SettingsTab::System => "Sistema & Diagnóstico",
        }
    }

    /// Símbolo do menu (o nome acessível continua sendo só o rótulo).
    pub fn icon(self) -> &'static str {
        match self {
            SettingsTab::General => "🖥",
            SettingsTab::Playback => "▶",
            SettingsTab::Audio => "🔊",
            SettingsTab::Appearance => "🎨",
            SettingsTab::Integrations => "🔌",
            SettingsTab::System => "🔧",
        }
    }

    /// O que há na aba, numa linha.
    fn summary(self) -> &'static str {
        match self {
            SettingsTab::General => "Janela, bandeja, energia e inicialização",
            SettingsTab::Playback => "Qualidade, transições, vídeo e músicas baixadas",
            SettingsTab::Audio => "Saída de som, equalizador, canais e velocidade",
            SettingsTab::Appearance => "Tema, letras e atalhos do teclado",
            SettingsTab::Integrations => "Nightbot, OBS, Twitch e Discord",
            SettingsTab::System => "Atualizações, versões em uso e diagnóstico",
        }
    }
}

/// Geometria fixa do modal: (largura, altura do painel de conteúdo). Só depende
/// do tamanho da janela, nunca do conteúdo — nada de auto-resize por frame.
pub fn settings_geometry(screen: Rect) -> (f32, f32) {
    let w = (screen.width() - 76.0).clamp(560.0, SETTINGS_W);
    // Cabeçalho + rodapé + margens do modal ≈ 210 px: em janelas baixas (900×560)
    // o painel encolhe para o diálogo inteiro caber na tela.
    let h = (screen.height() - 210.0).clamp(200.0, 620.0);
    (w, h)
}

// ---------------------------------------------------------------------------
// Peças
// ---------------------------------------------------------------------------

fn small(text: impl Into<String>, color: Color32) -> egui::Label {
    egui::Label::new(RichText::new(text.into()).font(theme::font(12.0)).color(color)).wrap()
}

/// Texto secundário de apoio.
fn note(ui: &mut Ui, text: impl Into<String>) {
    ui.add(small(text, theme::text_dim()));
}

/// Situação (verde = ok, vermelho = erro).
fn status(ui: &mut Ui, text: impl Into<String>, color: Color32) {
    ui.add(egui::Label::new(RichText::new(text.into()).font(theme::font(13.0)).color(color)).wrap());
}

fn busy_note(ui: &mut Ui, text: &str) {
    ui.horizontal(|ui| {
        ui.add(egui::Spinner::new().size(16.0));
        ui.label(RichText::new(text).font(theme::font(13.0)).color(theme::text_dim()));
    });
}

fn card_top() -> egui::Id {
    egui::Id::unique("settings-card-top")
}

/// Seção: título (e o que ela é) sobre um cartão com as linhas.
fn card(ui: &mut Ui, title: &str, about: &str, add: impl FnOnce(&mut Ui)) {
    ui.add_space(16.0);
    let r = ui.label(RichText::new(title).font(theme::font_bold(15.0)));
    if ui.data(|d| d.get_temp::<String>(egui::Id::unique(SHOTS_SETTINGS_ANCHOR))).as_deref() == Some(title) {
        r.scroll_to_me(Some(Align::Min));
    }
    if !about.is_empty() {
        ui.add_space(2.0);
        note(ui, about);
    }
    ui.add_space(6.0);
    egui::Frame::new()
        // Mais fundo que o modal: os controles (`surface`) aparecem sobre ele em todo tema.
        .fill(theme::faint())
        .stroke(egui::Stroke::new(1.0_f32, theme::separator()))
        .corner_radius(10)
        .inner_margin(egui::Margin::symmetric(14, 0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 0.0;
            let top = ui.cursor().top();
            ui.data_mut(|d| d.insert_temp(card_top(), top));
            add(ui);
        });
}

/// Fio entre as linhas do cartão (nada acima da primeira).
fn divider(ui: &Ui) {
    let top = ui.data(|d| d.get_temp::<f32>(card_top())).unwrap_or(f32::MIN);
    let y = ui.cursor().top();
    if y - top > 0.5 {
        ui.painter().hline(ui.max_rect().x_range(), y.floor() + 0.5, egui::Stroke::new(1.0_f32, theme::separator()));
    }
}

/// O texto completo de uma opção: dica do mouse e descrição do leitor de tela.
fn explain(ui: &Ui, resp: Response, text: &str) -> Response {
    if text.is_empty() {
        return resp;
    }
    ui.ctx().accesskit_node_builder(resp.id, |b| b.set_description(text));
    resp.on_hover_text(text)
}

/// Altura do rótulo e da descrição em `width` pontos.
fn text_height(ui: &Ui, label: &str, about: &str, width: f32) -> (f32, f32) {
    let h = |text: &str, font| ui.painter().layout(text.to_owned(), font, theme::text(), width).size().y;
    let a = h(label, theme::font(14.0));
    (a, if about.is_empty() { 0.0 } else { h(about, theme::font(12.0)) + 2.0 })
}

/// Interruptor que ocupa a linha inteira.
fn toggle(ui: &mut Ui, on: &mut bool, label: &str, about: &str) -> Response {
    const SWITCH: egui::Vec2 = vec2(38.0, 20.0);
    divider(ui);
    let w = ui.available_width();
    let text_w = w - SWITCH.x - 20.0;
    let (label_h, about_h) = text_height(ui, label, about, text_w);
    let h = (label_h + about_h + 2.0 * PAD).max(42.0);
    let (rect, mut resp) = ui.allocate_exact_size(vec2(w, h), Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    let enabled = ui.is_enabled();
    let p = ui.painter();
    if enabled && (resp.hovered() || resp.has_focus()) {
        p.rect_filled(rect.expand2(vec2(8.0, -2.0)), 8, theme::row_hover());
    }
    let mut at = pos2(rect.left(), rect.center().y - (label_h + about_h) / 2.0);
    p.galley(at, p.layout(label.to_owned(), theme::font(14.0), theme::text(), text_w), theme::text());
    if !about.is_empty() {
        at.y += label_h + 2.0;
        p.galley(at, p.layout(about.to_owned(), theme::font(12.0), theme::text_dim(), text_w), theme::text_dim());
    }
    let sw = Rect::from_center_size(pos2(rect.right() - SWITCH.x / 2.0, rect.center().y), SWITCH);
    paint_switch(ui, sw, resp.id, *on);
    if resp.has_focus() {
        ui.painter().rect_stroke(sw.expand(3.0), 13, egui::Stroke::new(2.0_f32, theme::text()), egui::StrokeKind::Outside);
    }
    let value = *on;
    resp.widget_info(|| WidgetInfo::selected(egui::Role::CheckBox, enabled, value, label));
    if !about.is_empty() {
        ui.ctx().accesskit_node_builder(resp.id, |b| b.set_description(about));
    }
    if enabled { resp.on_hover_cursor(CursorIcon::PointingHand) } else { resp }
}

/// Pílula com bolinha: desligada, contornada (3:1 com o cartão em todos os temas).
fn paint_switch(ui: &Ui, rect: Rect, id: egui::Id, on: bool) {
    let t = ui.ctx().animate_bool_responsive(id.with("switch"), on);
    let p = ui.painter();
    let r = (rect.height() / 2.0) as u8;
    if on {
        p.rect_filled(rect, r, theme::accent());
    } else {
        p.rect(rect, r, theme::progress_track(), egui::Stroke::new(1.0_f32, theme::text_dim()), egui::StrokeKind::Inside);
    }
    let x = egui::lerp(rect.left() + 10.0..=rect.right() - 10.0, t);
    p.circle_filled(pos2(x, rect.center().y), if on { 7.0 } else { 5.5 }, if on { theme::on_accent() } else { theme::text_dim() });
}

/// Linha com o controle numa coluna de `ctrl_w` à direita, rotulado pelo texto da linha.
fn row_sized<R>(ui: &mut Ui, label: &str, about: &str, ctrl_w: f32, layout: Layout, add: impl FnOnce(&mut Ui) -> R) -> R {
    divider(ui);
    let w = ui.available_width();
    let text_w = w - ctrl_w - 18.0;
    let (label_h, about_h) = text_height(ui, label, about, text_w);
    let h = (label_h + about_h + 2.0 * PAD).max(46.0);
    let (rect, _) = ui.allocate_exact_size(vec2(w, h), Sense::hover());
    let text = Rect::from_min_size(pos2(rect.left(), rect.center().y - (label_h + about_h) / 2.0), vec2(text_w, label_h + about_h));
    let mut left = ui.new_child(egui::UiBuilder::new().id_salt(("row-text", label)).max_rect(text).layout(Layout::top_down(Align::Min)));
    left.spacing_mut().item_spacing.y = 2.0;
    let id = left.add(egui::Label::new(RichText::new(label).font(theme::font(14.0))).wrap()).id;
    if !about.is_empty() {
        note(&mut left, about);
    }
    let ctrl = Rect::from_min_max(pos2(rect.right() - ctrl_w, rect.top()), rect.max);
    let mut right = ui.new_child(egui::UiBuilder::new().id_salt(("row-control", label)).max_rect(ctrl).layout(layout));
    right.spacing_mut().item_spacing.x = 8.0;
    right.label_inputs_by(id, add)
}

fn row<R>(ui: &mut Ui, label: &str, about: &str, add: impl FnOnce(&mut Ui) -> R) -> R {
    row_sized(ui, label, about, CTRL_W, Layout::right_to_left(Align::Center), add)
}

/// Linha com um número curto: a coluna estreita deixa o texto respirar.
fn number_row(ui: &mut Ui, label: &str, about: &str, value: egui::DragValue<'_>) {
    row_sized(ui, label, about, 96.0, Layout::right_to_left(Align::Center), |ui| {
        ui.add(value);
    });
}

/// Linha com uma lista de escolha da largura da coluna.
fn pick(ui: &mut Ui, salt: &str, label: &str, about: &str, shown: &str, options: impl FnOnce(&mut Ui)) {
    row(ui, label, about, |ui| {
        egui::ComboBox::from_id_salt(salt).selected_text(shown).width(CTRL_W).truncate().show_ui(ui, options);
    });
}

/// Linha "rótulo + slider + valor": a largura não muda durante o arraste.
fn slider_row(ui: &mut Ui, label: &str, about: &str, add: impl FnOnce(&mut Ui) -> String) {
    row_sized(ui, label, about, CTRL_W, Layout::left_to_right(Align::Center), |ui| {
        ui.spacing_mut().slider_width = CTRL_W - VALUE_W - 8.0;
        let text = add(ui);
        ui.allocate_ui_with_layout(vec2(VALUE_W, 18.0), Layout::right_to_left(Align::Center), |ui| {
            ui.set_min_size(vec2(VALUE_W, 18.0));
            ui.add(egui::Label::new(RichText::new(text).font(theme::font(13.0))).truncate());
        });
    });
}

/// Conteúdo livre dentro do cartão.
fn block<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    divider(ui);
    ui.add_space(PAD + 2.0);
    let r = ui
        .vertical(|ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
            add(ui)
        })
        .inner;
    ui.add_space(PAD + 2.0);
    r
}

/// Rótulo em cima, campo na largura toda embaixo (mensagens compridas).
fn stacked<R>(ui: &mut Ui, label: &str, about: &str, add: impl FnOnce(&mut Ui) -> R) -> R {
    block(ui, |ui| {
        let id = ui.label(RichText::new(label).font(theme::font(14.0))).id;
        let r = ui.label_inputs_by(id, add);
        if !about.is_empty() {
            note(ui, about);
        }
        r
    })
}

/// Passo a passo numerado.
fn steps(ui: &mut Ui, items: &[&str]) {
    for (i, text) in items.iter().enumerate() {
        ui.horizontal_top(|ui| {
            let (r, _) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::hover());
            ui.painter().circle_filled(r.center(), 9.0, theme::toggle_on());
            ui.painter().text(r.center(), egui::Align2::CENTER_CENTER, i + 1, theme::font_bold(12.0), theme::text());
            ui.add(egui::Label::new(RichText::new(*text).font(theme::font(13.0)).color(theme::text_dim())).wrap());
        });
    }
}

/// Linha compacta "chave ... valor".
fn fact(ui: &mut Ui, key: &str, value: &str) {
    divider(ui);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 32.0), Sense::hover());
    let mut c = ui.new_child(egui::UiBuilder::new().id_salt(("fact", key)).max_rect(rect).layout(Layout::left_to_right(Align::Center)));
    c.label(RichText::new(key).font(theme::font(13.0)).color(theme::text_dim()));
    c.with_layout(Layout::right_to_left(Align::Center), |ui| ui.add(egui::Label::new(RichText::new(value).font(theme::font(13.0))).truncate()));
}

/// Botão de confirmação em dois cliques (o 2º é vermelho).
fn confirm_button(ui: &mut Ui, enabled: bool, armed: &mut bool, text: &str, confirm: String) -> bool {
    let (text, fill, color) = if *armed { (confirm, theme::danger(), theme::on_dark()) } else { (text.to_owned(), theme::surface(), theme::text()) };
    let clicked = ui.add_enabled(enabled, egui::Button::new(RichText::new(text).color(color)).fill(fill)).clicked();
    let fire = clicked && *armed;
    if clicked {
        *armed = !*armed;
    }
    fire
}

// ---------------------------------------------------------------------------
// Moldura: cabeçalho, menu, conteúdo e rodapé
// ---------------------------------------------------------------------------

/// Item do menu lateral (com `WidgetInfo` de aba para leitores de tela/kittest).
fn nav_item(ui: &mut Ui, tab: SettingsTab, selected: bool) -> Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 38.0), Sense::click());
    let p = ui.painter();
    if selected {
        p.rect_filled(rect, 8, theme::nav_selected());
        let bar = Rect::from_min_size(rect.min + vec2(0.0, 10.0), vec2(3.0, rect.height() - 20.0));
        p.rect_filled(bar, 2, theme::accent());
    } else if resp.hovered() {
        p.rect_filled(rect, 8, theme::nav_hover());
    }
    let (font, color) = if selected { (theme::font_bold(14.0), theme::text()) } else { (theme::font(14.0), theme::text_dim()) };
    p.text(pos2(rect.left() + 24.0, rect.center().y), egui::Align2::CENTER_CENTER, tab.icon(), theme::font(14.0), color);
    p.text(pos2(rect.left() + 42.0, rect.center().y), egui::Align2::LEFT_CENTER, tab.label(), font, color);
    if resp.has_focus() {
        p.rect_stroke(rect.shrink(1.0), 8, egui::Stroke::new(2.0_f32, theme::text()), egui::StrokeKind::Inside);
    }
    resp.widget_info(|| WidgetInfo::selected(egui::Role::Tab, true, selected, tab.label()));
    resp.on_hover_cursor(CursorIcon::PointingHand)
}

/// Erro que impede salvar (atalhos globais inválidos, Discord sem ID, v2.0: nome
/// ou mensagem da música atual inválidos).
fn settings_error(draft: &Settings) -> Option<String> {
    use crate::nightbot::now_command as nc;
    if draft.nightbot_now_command {
        if let Err(e) = nc::validate_command_name(draft.nightbot_now_name.trim()) {
            return Some(format!("Nome do comando do Nightbot: {e}"));
        }
        if let Err(e) = nc::validate_template(&draft.nightbot_now_template) {
            return Some(format!("Mensagem do comando do Nightbot: {e}"));
        }
    }
    if draft.nightbot_announce {
        if let Err(e) = nc::validate_template(&draft.nightbot_announce_template) {
            return Some(format!("Mensagem do anúncio do Nightbot: {e}"));
        }
    }
    #[cfg(windows)]
    if draft.global_hotkeys {
        if let Err(e) = crate::os::tray::parse_hotkeys(&draft.hotkeys) {
            return Some(e);
        }
    }
    let id = draft.discord_app_id.trim();
    let builtin = crate::os::discord::DEFAULT_APP_ID.is_some();
    if draft.discord_rpc && !(crate::os::discord::valid_app_id(id) || (id.is_empty() && builtin)) {
        return Some("Discord: informe um Application ID numérico".to_owned());
    }
    None
}

#[allow(clippy::too_many_arguments)]
pub(super) fn settings_form(
    ui: &mut Ui,
    draft: &mut Settings,
    storage: &mut StoragePanel,
    ytdlp: &YtdlpPanel,
    nightbot: &mut NightbotPanel,
    themes: &[(String, String)],
    system: &mut SystemPanel,
    about: &AboutPanel,
    tab: &mut SettingsTab,
) -> Option<DialogAction> {
    let (width, body_h) = settings_geometry(ui.ctx().content_rect());
    ui.set_width(width);
    ui.label(RichText::new("Configurações").font(theme::font_bold(20.0)));
    ui.add_space(10.0);
    let mut action = None;
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.allocate_ui_with_layout(vec2(NAV_W, body_h), Layout::top_down(Align::Min), |ui| {
            ui.set_min_size(vec2(NAV_W, body_h));
            ui.spacing_mut().item_spacing.y = 2.0;
            for t in SettingsTab::ALL {
                if nav_item(ui, t, *tab == t).clicked() {
                    *tab = t;
                }
            }
        });
        ui.add_space(12.0);
        let (line, _) = ui.allocate_exact_size(vec2(1.0, body_h), Sense::hover());
        ui.painter().vline(line.center().x, line.y_range(), egui::Stroke::new(1.0_f32, theme::separator()));
        ui.add_space(16.0);
        let content_w = ui.available_width();
        ui.allocate_ui_with_layout(vec2(content_w, body_h), Layout::top_down(Align::Min), |ui| {
            ui.set_min_size(vec2(content_w, body_h));
            ui.set_max_size(vec2(content_w, body_h));
            egui::ScrollArea::vertical()
                .id_salt(("settings-tab", *tab as u8))
                .max_height(body_h)
                .min_scrolled_height(body_h)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing = vec2(8.0, 0.0);
                    ui.set_width(ui.available_width() - 14.0);
                    ui.label(RichText::new(tab.label()).font(theme::font_bold(18.0)));
                    ui.add_space(2.0);
                    ui.label(RichText::new(tab.summary()).font(theme::font(13.0)).color(theme::text_dim()));
                    action = match *tab {
                        SettingsTab::General => general_tab(ui, draft, system),
                        SettingsTab::Playback => playback_tab(ui, draft, storage),
                        SettingsTab::Audio => audio_tab(ui, draft, system),
                        SettingsTab::Appearance => appearance_tab(ui, draft, themes),
                        SettingsTab::Integrations => integrations_tab(ui, draft, nightbot, system),
                        SettingsTab::System => system_tab(ui, draft, ytdlp, about),
                    };
                    ui.add_space(12.0);
                });
        });
    });
    // O rodapé é desenhado em TODO frame, inclusive quando um controle acabou de
    // mudar (prévia de EQ, autostart…). Antes, o `return` antecipado pulava o
    // rodapé nesse frame: o modal encolhia, recentralizava e a tela "tremia".
    let error = settings_error(draft);
    let (ok, cancel) = settings_footer(ui, error.as_deref());
    if action.is_some() {
        action
    } else if ok && error.is_none() {
        Some(DialogAction::SaveSettings(Box::new(draft.clone())))
    } else if cancel {
        Some(DialogAction::Close)
    } else {
        None
    }
}

/// Rodapé fixo: altura constante com ou sem erro (o erro fica na mesma linha).
fn settings_footer(ui: &mut Ui, error: Option<&str>) -> (bool, bool) {
    ui.add_space(10.0);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().hline(rect.x_range(), rect.center().y, egui::Stroke::new(1.0_f32, theme::separator()));
    ui.add_space(10.0);
    let mut ok = false;
    let mut cancel = false;
    ui.allocate_ui_with_layout(vec2(ui.available_width(), 32.0), Layout::right_to_left(Align::Center), |ui| {
        let btn = egui::Button::new(RichText::new(SETTINGS_SAVE).font(theme::font_bold(14.0)).color(theme::on_light())).fill(theme::text()).min_size(vec2(110.0, 32.0));
        if ui.add(btn).clicked() {
            ok = true;
        }
        if ui.add(egui::Button::new("Cancelar").min_size(vec2(90.0, 32.0))).clicked() {
            cancel = true;
        }
        let (text, color) = match error {
            Some(e) => (e, theme::error()),
            None => ("Tema, som e saída mudam na hora; “Cancelar” desfaz.", theme::text_dim()),
        };
        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
            ui.add(egui::Label::new(RichText::new(text).font(theme::font(13.0)).color(color)).truncate());
        });
    });
    (ok, cancel)
}

// ---------------------------------------------------------------------------
// Geral & Janela
// ---------------------------------------------------------------------------

fn general_tab(ui: &mut Ui, draft: &mut Settings, system: &mut SystemPanel) -> Option<DialogAction> {
    let mut action = None;
    card(ui, "Janela e bandeja", "", |ui| {
        pick(ui, "close-action", "Ao fechar (X)", "O que o botão fechar da janela faz", draft.close_action.label(), |ui| {
            for c in CloseAction::ALL {
                ui.selectable_value(&mut draft.close_action, c, c.label());
            }
        });
        toggle(ui, &mut draft.tray_on_minimize, "Minimizar esconde na bandeja", "Na bandeja a interface não desenha nada (0% de GPU). “Sair” fica no menu do ícone.");
        toggle(ui, &mut draft.mini_dim, "Mini-player: opacidade reduzida quando sem foco", "");
    });
    card(ui, "Energia", "", |ui| {
        toggle(ui, &mut draft.keep_awake, KEEP_AWAKE, "Só enquanto o áudio toca de verdade; pausar libera na hora. A tela ainda pode apagar.");
    });
    card(ui, "Inicialização", "Estas duas valem na hora, sem precisar salvar.", |ui| {
        let mut autostart = system.autostart;
        if toggle(ui, &mut autostart, AUTOSTART, "").changed() {
            system.autostart = autostart;
            action = Some(DialogAction::SetAutostart(autostart));
        }
        row(ui, "Menu Iniciar", "Para achar o app pela busca do Windows", |ui| {
            if ui.button(START_MENU_SHORTCUT).clicked() {
                action = Some(DialogAction::CreateStartMenuShortcut);
            }
        });
    });
    action
}

// ---------------------------------------------------------------------------
// Reprodução & Offline
// ---------------------------------------------------------------------------

fn playback_tab(ui: &mut Ui, draft: &mut Settings, storage: &mut StoragePanel) -> Option<DialogAction> {
    let mut action = None;
    card(ui, "Reprodução", "", |ui| {
        toggle(ui, &mut draft.autoplay, AUTOPLAY_TOGGLE, "Rádio ao tocar uma música avulsa e recomendações no fim da fila. Desligada, álbuns e playlists ainda tocam inteiros.");
        pick(ui, "quality", "Qualidade do áudio", "", draft.quality.label(), |ui| {
            for q in AudioQuality::ALL {
                let text = match q {
                    AudioQuality::High => "Alta — 256 kbps (Premium) ou 128 kbps",
                    AudioQuality::Medium => "Média — 128 kbps AAC",
                    AudioQuality::Low if cfg!(feature = "opus") => "Economia — Opus ~70 kbps (metade dos dados)",
                    AudioQuality::Low => "Economia — menor AAC-LC disponível",
                };
                ui.selectable_value(&mut draft.quality, q, text);
            }
        });
        toggle(ui, &mut draft.normalize, "Normalizar o volume entre faixas", "Pelo loudness do YouTube e, nos arquivos do PC, pelo ReplayGain");
        toggle(ui, &mut draft.report_history, "Registrar o que eu ouço no histórico da minha conta", "Como no site: alimenta o histórico e as recomendações");
    });
    card(ui, "Transição e conexão", "", |ui| {
        slider_row(ui, "Crossfade", "Mistura o fim de uma faixa com o começo da próxima", |ui| {
            widgets::slider(ui, egui::Slider::new(&mut draft.crossfade_secs, 0..=MAX_CROSSFADE_SECS).show_value(false));
            if draft.crossfade_secs == 0 { "desligado".to_owned() } else { format!("{} s", draft.crossfade_secs) }
        });
        ui.add_enabled_ui(draft.crossfade_secs > 0, |ui| {
            let about = if draft.crossfade_playlists {
                "Vale no aleatório, no rádio e nas playlists em ordem; álbuns seguem sem lacuna"
            } else {
                "Desligado, só no aleatório e no rádio: álbuns e playlists em ordem seguem sem lacuna"
            };
            toggle(ui, &mut draft.crossfade_playlists, CROSSFADE_PLAYLISTS, about);
        });
        slider_row(ui, "Reconexão em quedas de rede", "Quanto a música espera a conexão voltar antes de desistir. 0 = só 4 tentativas rápidas.", |ui| {
            widgets::slider(ui, egui::Slider::new(&mut draft.reconnect_secs, 0..=MAX_RECONNECT_SECS).show_value(false));
            format!("{} s", draft.reconnect_secs)
        });
    });
    card(ui, VIDEO_TITLE, "", |ui| {
        toggle(ui, &mut draft.video_enabled, VIDEO_ENABLE, VIDEO_HINT);
        ui.add_enabled_ui(draft.video_enabled, |ui| {
            pick(ui, "video-quality", VIDEO_QUALITY, "Mais resolução usa mais rede e GPU", draft.video_quality.label(), |ui| {
                for q in VideoQuality::ALL {
                    ui.selectable_value(&mut draft.video_quality, q, q.label());
                }
            });
        });
    });
    card(ui, OFFLINE_TITLE, "", |ui| {
        slider_row(ui, "Espaço máximo", "", |ui| {
            let mut gb = draft.offline_limit_mb as f32 / 1024.0;
            if widgets::slider(ui, egui::Slider::new(&mut gb, 0.5..=64.0).logarithmic(true).show_value(false)).changed() {
                draft.offline_limit_mb = (gb * 1024.0).round() as u64;
            }
            format!("{:.1} GB", draft.offline_limit_mb as f32 / 1024.0).replace('.', ",")
        });
        if cfg!(feature = "opus") {
            pick(ui, "offline-format", "Formato dos novos downloads", "Os dois tocam no app; os já baixados ficam como estão", if draft.offline_format == OfflineFormat::Opus { "Opus" } else { "AAC/M4A" }, |ui| {
                for f in OfflineFormat::ALL {
                    ui.selectable_value(&mut draft.offline_format, f, f.label());
                }
            });
        }
        slider_row(ui, PARALLEL_LABEL, "Mais de um termina playlists grandes mais rápido; com internet fraca, use 1", |ui| {
            widgets::slider(ui, egui::Slider::new(&mut draft.offline_parallel, 1..=MAX_OFFLINE_PARALLEL).show_value(false));
            format!("{} por vez", draft.offline_parallel)
        });
        if let Some(a) = convert_row(ui, draft, storage) {
            action = Some(a);
        }
        if let Some(a) = block(ui, |ui| storage_section(ui, draft, storage)) {
            action = Some(a);
        }
    });
    action
}

/// Faixas offline guardadas em outro formato: baixar de novo no escolhido.
fn convert_row(ui: &mut Ui, draft: &Settings, storage: &StoragePanel) -> Option<DialogAction> {
    if storage.m4a_tracks + storage.webm_tracks == 0 || cfg!(not(feature = "opus")) {
        return None;
    }
    let target = draft.offline_format.effective();
    let name = if target == OfflineFormat::Opus { "Opus" } else { "AAC" };
    let other = storage.other_format(target);
    let text = match other {
        0 => format!("Todas as faixas offline já estão em {name}"),
        1 => format!("Converter 1 faixa para {name}"),
        n => format!("Converter {n} faixas para {name}"),
    };
    block(ui, |ui| {
        let r = ui.add_enabled(other > 0, egui::Button::new(text));
        let r = explain(
            ui,
            r,
            "Baixa de novo do YouTube no formato escolhido acima (sem recodificar: nenhuma perda extra). O arquivo antigo só sai quando o novo termina; fixações continuam.",
        );
        note(ui, format!("Guardadas: {} em AAC/M4A, {} em Opus/WebM.", storage.m4a_tracks, storage.webm_tracks));
        r.clicked().then_some(DialogAction::ConvertOffline(target))
    })
}

/// Barra de armazenamento (músicas offline × capas) e limpezas separadas.
fn storage_section(ui: &mut Ui, draft: &Settings, st: &mut StoragePanel) -> Option<DialogAction> {
    let mut action = None;
    let gb = |b: u64| b as f64 / 1_073_741_824.0;
    let mb = |b: u64| b as f64 / 1_048_576.0;
    let limit = (draft.offline_limit_mb * 1024 * 1024).max(1);
    let scale = (limit + crate::cache::store::COVERS_MAX_BYTES) as f32;
    ui.label(RichText::new("Espaço em disco").font(theme::font(14.0)));
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 10.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, 5, theme::progress_track());
    let music_w = rect.width() * (st.offline_bytes as f32 / scale).min(1.0);
    let covers_w = rect.width() * (st.covers_bytes as f32 / scale).min(1.0);
    let music = Rect::from_min_size(rect.min, vec2(music_w, rect.height()));
    let covers = Rect::from_min_size(pos2(rect.left() + music_w, rect.top()), vec2(covers_w.min(rect.width() - music_w), rect.height()));
    p.rect_filled(music, 5, theme::accent());
    p.rect_filled(covers, 0, theme::text_dim());
    resp.widget_info(|| WidgetInfo::labeled(egui::Role::ProgressIndicator, true, "Armazenamento usado"));
    let legend = |ui: &mut Ui, color: Color32, text: String| {
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
            ui.painter().rect_filled(r, 2, color);
            ui.label(RichText::new(text).font(theme::font(12.0)).color(theme::text_dim()));
        });
    };
    legend(
        ui,
        theme::accent(),
        format!("Músicas offline: {:.2} GB de {:.1} GB ({} faixas, {} não-fixadas)", gb(st.offline_bytes), gb(limit), st.offline_tracks, st.unpinned).replace('.', ","),
    );
    legend(ui, theme::text_dim(), format!("Cache de capas: {:.0} MB (teto de {:.0} MB, limpa sozinho)", mb(st.covers_bytes), mb(crate::cache::store::COVERS_MAX_BYTES)));
    ui.add_space(2.0);
    ui.horizontal(|ui| {
        if ui.add_enabled(st.covers_bytes > 0, egui::Button::new(CLEAR_COVERS)).on_hover_text("As capas voltam da internet quando aparecerem de novo").clicked() {
            action = Some(DialogAction::ClearCoverCache);
        }
        let confirm = format!("Apagar {} faixas avulsas", st.unpinned);
        if confirm_button(ui, st.unpinned > 0, &mut st.confirm_remove, REMOVE_UNPINNED, confirm) {
            action = Some(DialogAction::RemoveUnpinnedOffline);
        }
    });
    action
}

// ---------------------------------------------------------------------------
// Áudio & Equalizador
// ---------------------------------------------------------------------------

/// Devolve a prévia a aplicar (EQ/dispositivo/canais).
fn audio_tab(ui: &mut Ui, draft: &mut Settings, system: &SystemPanel) -> Option<DialogAction> {
    let mut action = None;
    card(ui, "Saída", "", |ui| {
        let shown = if draft.audio_device.is_empty() { DEFAULT_DEVICE.to_owned() } else { draft.audio_device.clone() };
        pick(ui, "audio-device", "Saída de áudio", "", &shown, |ui| {
            if ui.selectable_label(draft.audio_device.is_empty(), DEFAULT_DEVICE).clicked() && !draft.audio_device.is_empty() {
                draft.audio_device.clear();
                action = Some(DialogAction::PreviewDevice(String::new()));
            }
            for d in &system.devices {
                if ui.selectable_label(draft.audio_device == *d, d).clicked() && draft.audio_device != *d {
                    draft.audio_device = d.clone();
                    action = Some(DialogAction::PreviewDevice(d.clone()));
                }
            }
        });
        let about = if draft.audio_device.is_empty() {
            "Escolha uma saída específica para usar: o padrão do sistema acompanha o Windows"
        } else if !system.devices.contains(&draft.audio_device) {
            if draft.pause_on_device_loss {
                "Dispositivo desconectado: a reprodução fica pausada até ele voltar (ou até você escolher outra saída)"
            } else {
                "Dispositivo desconectado: o padrão do sistema toca até ele voltar"
            }
        } else {
            "Ex.: o fone Bluetooth desligou no meio da música; pausa em vez de tocar nos alto-falantes"
        };
        ui.add_enabled_ui(!draft.audio_device.is_empty(), |ui| toggle(ui, &mut draft.pause_on_device_loss, PAUSE_ON_DEVICE_LOSS, about));
    });

    let before = draft.eq;
    card(ui, EQ_TITLE, "", |ui| {
        toggle(ui, &mut draft.eq.enabled, EQ_ENABLE, "");
        ui.add_enabled_ui(draft.eq.enabled, |ui| {
            let shown = draft.eq_preset.label();
            pick(ui, "eq-preset", "Preset do equalizador", "", shown, |ui| {
                for p in EqPreset::ALL {
                    if ui.selectable_label(draft.eq_preset == p, p.label()).clicked() {
                        draft.eq_preset = p;
                        if let Some((pre, bands)) = p.values() {
                            draft.eq.preamp = pre;
                            draft.eq.bands = bands;
                        }
                    }
                }
            });
            let max = MAX_TENTHS as f32 / 10.0;
            slider_row(ui, "Pré-amp", "", |ui| {
                let mut db = draft.eq.preamp as f32 / 10.0;
                if widgets::slider(ui, egui::Slider::new(&mut db, -max..=max).step_by(0.5).show_value(false)).changed() {
                    draft.eq.preamp = (db * 10.0).round() as i16;
                }
                format!("{:+.1} dB", draft.eq.preamp as f32 / 10.0)
            });
            block(ui, |ui| eq_bands(ui, draft, max));
        });
    });
    if draft.eq != before {
        if draft.eq.preamp != before.preamp || draft.eq.bands != before.bands {
            draft.eq_preset = EqPreset::matching(draft.eq.preamp, &draft.eq.bands);
        }
        action = Some(DialogAction::PreviewEq(draft.eq));
    }

    // v2.0: balanço L/R e mono (aplicados depois do equalizador, com rampa curta).
    let (bal0, mono0) = (draft.balance, draft.mono);
    card(ui, CHANNELS_TITLE, "", |ui| {
        slider_row(ui, BALANCE, "Duplo clique volta ao centro", |ui| {
            let mut b = draft.balance as f32;
            let r = widgets::slider(ui, egui::Slider::new(&mut b, -100.0..=100.0).step_by(5.0).show_value(false));
            if r.changed() {
                draft.balance = b.round().clamp(-100.0, 100.0) as i8;
            }
            if r.double_clicked() {
                draft.balance = 0;
            }
            crate::models::balance_label(draft.balance)
        });
        toggle(ui, &mut draft.mono, MONO, "Soma os dois canais: para um fone só ou perda auditiva de um lado");
    });
    if (draft.balance, draft.mono) != (bal0, mono0) {
        action = Some(DialogAction::PreviewChannels { balance: draft.balance, mono: draft.mono });
    }

    // v2.0: velocidade com o tom preservado (WSOLA) e o "Modo Falar" (ducking).
    card(ui, "Velocidade", "", |ui| {
        let r = toggle(ui, &mut draft.preserve_pitch, PRESERVE_PITCH, "Acelera sem deixar a voz fina. Em 1× nada é processado.");
        explain(ui, r, PRESERVE_PITCH_HINT);
    });
    card(ui, DUCK_TITLE, "Abaixa a música enquanto você fala: T no app, atalho global, bandeja, Ctrl+K ou o 🎤 da barra.", |ui| {
        slider_row(ui, "Volume no Modo Falar", "O volume escolhido não muda; ao sair, a música volta a ele", |ui| {
            let mut p = draft.duck_percent as f32;
            let (lo, hi) = (crate::models::MIN_DUCK_PERCENT as f32, crate::models::MAX_DUCK_PERCENT as f32);
            if widgets::slider(ui, egui::Slider::new(&mut p, lo..=hi).step_by(5.0).show_value(false)).changed() {
                draft.duck_percent = p.round() as u8;
            }
            format!("{}%", draft.duck_percent)
        });
    });
    action
}

/// As 10 bandas: cada uma numa coluna de largura constante, com o valor embaixo em caixa
/// fixa (nada muda de tamanho durante o arraste).
fn eq_bands(ui: &mut Ui, draft: &mut Settings, max: f32) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.spacing_mut().slider_width = 110.0;
        let col = (ui.available_width() / BANDS.len() as f32).floor();
        for (i, hz) in BANDS.iter().enumerate() {
            ui.allocate_ui_with_layout(vec2(col, 152.0), Layout::top_down(Align::Center), |ui| {
                ui.set_min_size(vec2(col, 152.0));
                ui.spacing_mut().item_spacing.y = 4.0;
                let mut db = draft.eq.bands[i] as f32 / 10.0;
                let s = egui::Slider::new(&mut db, -max..=max).vertical().step_by(0.5).show_value(false);
                // No meio da coluna, sobre o valor: solto no layout, o slider ficava à esquerda.
                let (area, _) = ui.allocate_exact_size(vec2(col, 110.0), Sense::hover());
                let thick = ui.text_style_height(&egui::TextStyle::Body).max(ui.spacing().interact_size.y).min(col);
                let mut mid = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_center_size(area.center(), vec2(thick, 110.0))).layout(Layout::top_down(Align::Min)));
                let r = widgets::slider(&mut mid, s).on_hover_text(format!("{hz} Hz: {db:+.1} dB"));
                r.widget_info(|| WidgetInfo::slider(true, db as f64, format!("{hz} Hz")));
                if r.changed() {
                    draft.eq.bands[i] = (db * 10.0).round() as i16;
                }
                let v = draft.eq.bands[i] as f32 / 10.0;
                ui.add_sized(vec2(col, 16.0), egui::Label::new(RichText::new(format!("{v:+.1}")).font(theme::font(12.0))).truncate());
                ui.add_sized(vec2(col, 16.0), egui::Label::new(RichText::new(band_label(*hz)).font(theme::font(12.0)).color(theme::text_dim())));
            });
        }
    });
}

// ---------------------------------------------------------------------------
// Aparência & Atalhos
// ---------------------------------------------------------------------------

fn appearance_tab(ui: &mut Ui, draft: &mut Settings, themes: &[(String, String)]) -> Option<DialogAction> {
    let mut action = None;
    card(ui, "Tema e cores", "", |ui| {
        let current = themes.iter().find(|(id, _)| *id == draft.theme).map_or(draft.theme.clone(), |(_, n)| n.clone());
        pick(ui, "theme", "Tema", "", &current, |ui| {
            for (id, name) in themes {
                if ui.selectable_label(draft.theme == *id, name).clicked() && draft.theme != *id {
                    draft.theme = id.clone();
                    action = Some(DialogAction::PreviewTheme(id.clone()));
                }
            }
        });
        if toggle(ui, &mut draft.follow_system_theme, FOLLOW_SYSTEM_THEME, "Windows no modo claro: tema Claro. No escuro: o tema escolhido acima.").changed() {
            action = Some(DialogAction::PreviewAccent);
        }
        if let Some(a) = block(ui, |ui| accent_picker(ui, draft)) {
            action = Some(a);
        }
        block(ui, |ui| {
            ui.label(RichText::new("Temas próprios").font(theme::font(14.0)));
            note(ui, "Arquivos .json em %APPDATA%\\ytmusic-rs\\themes, com um exemplo comentado na pasta.");
            ui.horizontal_wrapped(|ui| {
                if ui.button(THEMES_FOLDER).clicked() {
                    action = Some(DialogAction::OpenThemesFolder);
                }
                if ui.button(DUPLICATE_THEME).on_hover_text("Cria um .json editável com todas as cores do tema atual (e o destaque escolhido) na pasta de temas").clicked() {
                    action = Some(DialogAction::DuplicateTheme);
                }
            });
        });
    });

    card(ui, LYRICS_TITLE, "", |ui| {
        pick(ui, "lyrics-style", super::lyrics_view::STYLE, draft.lyrics_style.describe(), draft.lyrics_style.label(), |ui| {
            for s in LyricsStyle::ALL {
                ui.selectable_value(&mut draft.lyrics_style, s, s.label()).on_hover_text(s.describe());
            }
        });
        toggle(ui, &mut draft.lyrics_romaji, LYRICS_ROMAJI, "Japonês, coreano, chinês, cirílico, grego e outros; feita no próprio PC");
        let r = toggle(ui, &mut draft.lyrics_translate, LYRICS_TRANSLATE, "Só o texto dos versos vai ao serviço público MyMemory, uma vez por letra");
        explain(ui, r, "O MyMemory aceita 5.000 caracteres por dia por conexão. Cada letra é pedida uma vez e fica guardada; sem cota ou sem rede, a letra aparece sem a tradução.");
        ui.add_enabled_ui(draft.lyrics_translate, |ui| {
            let label = LYRICS_LANGS.iter().find(|(c, _)| *c == draft.lyrics_lang).map_or(LYRICS_LANGS[0].1, |(_, n)| *n);
            pick(ui, "lyrics-lang", LYRICS_LANG, "", label, |ui| {
                for (code, name) in LYRICS_LANGS {
                    if ui.selectable_label(draft.lyrics_lang == code, name).clicked() {
                        draft.lyrics_lang = code.to_owned();
                    }
                }
            });
        });
    });

    card(ui, "Visualizador", "", |ui| {
        toggle(ui, &mut draft.visualizer, VISUALIZER, "Na barra do player e na tela Tocando agora. Desligado ou na bandeja, nada é calculado.");
    });

    card(ui, HOTKEYS_TITLE, HOTKEYS_HINT, |ui| {
        toggle(ui, &mut draft.global_hotkeys, HOTKEYS_TOGGLE, "Funcionam com o app em segundo plano");
        ui.add_enabled_ui(draft.global_hotkeys, |ui| {
            for (label, value) in draft.hotkeys.entries_mut() {
                row(ui, label, "", |ui| {
                    ui.add(egui::TextEdit::singleline(value).id(egui::Id::unique(("hotkey", label))).desired_width(f32::INFINITY).char_limit(48));
                });
            }
            block(ui, |ui| note(ui, "Formato: ctrl+alt+KeyP, ctrl+shift+Space, alt+ArrowRight… Vazio = sem atalho."));
        });
    });

    card(ui, SHORTCUTS_TITLE, "Sempre ligados com a janela em foco, menos ao digitar ou com um diálogo aberto.", |ui| {
        for (keys, what) in APP_SHORTCUTS {
            divider(ui);
            let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 32.0), Sense::hover());
            let mut c = ui.new_child(egui::UiBuilder::new().id_salt(("shortcut", keys)).max_rect(rect).layout(Layout::left_to_right(Align::Center)));
            c.label(RichText::new(what).font(theme::font(13.0)));
            c.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                // Da direita para a esquerda: a última alternativa primeiro.
                for k in keys.rsplit(" / ") {
                    let g = ui.painter().layout_no_wrap(k.to_owned(), theme::font_bold(12.0), theme::text());
                    let (r, resp) = ui.allocate_exact_size(vec2((g.size().x + 14.0).max(24.0), 22.0), Sense::hover());
                    ui.painter().rect(r, 5, theme::surface(), egui::Stroke::new(1.0_f32, theme::outline()), egui::StrokeKind::Inside);
                    ui.painter().galley(r.center() - g.size() / 2.0, g, theme::text());
                    resp.widget_info(|| WidgetInfo::labeled(egui::Role::Label, true, k));
                }
            });
        }
    });
    action
}

/// Paleta rápida + seletor de cor + "Cor do tema" (destaque sobre qualquer tema).
fn accent_picker(ui: &mut Ui, draft: &mut Settings) -> Option<DialogAction> {
    let mut action = None;
    ui.label(RichText::new("Cor de destaque").font(theme::font(14.0)));
    ui.horizontal_wrapped(|ui| {
        let current = theme::parse_hex(&draft.accent);
        for (name, hex) in theme::ACCENT_SWATCHES {
            let Some(c) = theme::parse_hex(hex) else { continue };
            let (rect, resp) = ui.allocate_exact_size(vec2(26.0, 26.0), Sense::click());
            let selected = draft.accent == hex;
            ui.painter().circle_filled(rect.center(), 10.0, c);
            if selected || resp.hovered() || resp.has_focus() {
                ui.painter().circle_stroke(rect.center(), 12.0, egui::Stroke::new(2.0_f32, theme::text()));
            }
            let label = format!("Destaque {name}");
            resp.widget_info(|| WidgetInfo::selected(egui::Role::RadioButton, true, selected, &label));
            if resp.on_hover_text(name).on_hover_cursor(CursorIcon::PointingHand).clicked() && !selected {
                draft.accent = hex.to_owned();
                action = Some(DialogAction::PreviewAccent);
            }
        }
        ui.add_space(6.0);
        let mut color = current.unwrap_or_else(theme::accent);
        let r = egui::color_picker::color_edit_button_srgba(ui, &mut color, egui::color_picker::Alpha::Opaque);
        r.widget_info(|| WidgetInfo::labeled(egui::Role::ColorWell, true, "Escolher outra cor de destaque"));
        if r.changed() {
            draft.accent = theme::to_hex_rgb(color);
            action = Some(DialogAction::PreviewAccent);
        }
        if ui.add_enabled(!draft.accent.is_empty(), egui::Button::new(ACCENT_THEME)).clicked() {
            draft.accent.clear();
            action = Some(DialogAction::PreviewAccent);
        }
    });
    action
}

// ---------------------------------------------------------------------------
// Integrações
// ---------------------------------------------------------------------------

/// Nightbot (conta, música atual, moderação), OBS, áudio do VOD e Discord.
fn integrations_tab(ui: &mut Ui, draft: &mut Settings, nb: &mut NightbotPanel, system: &SystemPanel) -> Option<DialogAction> {
    let mut action = None;
    let mut take = |a: Option<DialogAction>| {
        if a.is_some() {
            action = a;
        }
    };
    take(nightbot_section(ui, draft, nb));
    take(now_section(ui, draft, nb));
    take(moderation_section(ui, draft, nb));
    take(obs_section(ui, draft));
    take(vod_section(ui, draft, system));
    card(ui, DISCORD_TITLE, "", |ui| {
        toggle(ui, &mut draft.discord_rpc, "Mostrar o que estou ouvindo no Discord (Rich Presence)", "Envia ao Discord deste PC: música, artista, capa e tempo");
        ui.add_enabled_ui(draft.discord_rpc, |ui| {
            let about = if crate::os::discord::DEFAULT_APP_ID.is_some() {
                "Vazio = o do ytmusic-rs. Outro nome ou ícone: crie um app em discord.com/developers."
            } else {
                "Crie um aplicativo em discord.com/developers e cole o ID"
            };
            // v1.7.1: campo com `hint_text` usaria o placeholder como nome acessível: o
            // rótulo vai explícito.
            const NAME: &str = "Application ID (opcional)";
            row(ui, NAME, about, |ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut draft.discord_app_id)
                        .id(egui::Id::unique("discord_app_id"))
                        .hint_text("padrão do ytmusic-rs")
                        .desired_width(f32::INFINITY)
                        .char_limit(20),
                )
                .accessible_name(NAME);
            });
        });
    });
    action
}

/// Nightbot Song Request: conexão OAuth, consulta/limites e pool.
/// (v1.4: sem "Modo Nightbot" — o Song Request liga pela tela, por contexto.)
fn nightbot_section(ui: &mut Ui, draft: &mut Settings, nb: &mut NightbotPanel) -> Option<DialogAction> {
    let mut action = None;
    card(ui, "Nightbot Song Request", "Pedidos do chat da Twitch ou do YouTube tocando aqui, sem abrir o player do Nightbot.", |ui| {
        let a = block(ui, |ui| if nb.user.is_some() { nightbot_account(ui, nb) } else { nightbot_connect(ui, draft, nb) });
        action = a;
        if let Some(e) = &nb.error {
            block(ui, |ui| status(ui, e, theme::error()));
        }
        ui.add_enabled_ui(nb.user.is_some(), |ui| {
            slider_row(ui, "Consultar a fila a cada", "", |ui| {
                widgets::slider(ui, egui::Slider::new(&mut draft.nightbot_poll_secs, 5..=30).show_value(false));
                format!("{} s", draft.nightbot_poll_secs)
            });
            let label = |f: NightbotFallback| match f {
                NightbotFallback::Radio => "Continuar a fila ou o rádio",
                NightbotFallback::Playlist => "Playlist reserva do Nightbot",
            };
            pick(ui, "nightbot-fallback", "Sem pedidos", "", label(draft.nightbot_fallback), |ui| {
                for f in [NightbotFallback::Radio, NightbotFallback::Playlist] {
                    ui.selectable_value(&mut draft.nightbot_fallback, f, label(f));
                }
            });
            let max = egui::DragValue::new(&mut draft.nightbot_max_minutes).range(0..=MAX_REQUEST_MINUTES).suffix(" min");
            number_row(ui, "Pular pedidos com mais de", "0 = sem limite. Vale para o chat (pula também no Nightbot) e para o pool.", max);
            toggle(ui, &mut draft.nightbot_pool, POOL_TOGGLE, "O pool guarda os pedidos que tocaram até o fim; pulados não entram");
            block(ui, |ui| {
                ui.horizontal(|ui| {
                    note(ui, pool_count_label(nb.pool));
                    let confirm = format!("Apagar {} do pool", nb.pool);
                    if nb.pool > 0 && confirm_button(ui, true, &mut nb.confirm_clear, POOL_CLEAR, confirm) {
                        action = Some(DialogAction::NightbotPoolClear);
                    }
                });
            });
        });
    });
    action
}

/// Conta conectada: canal, teste e desconexão.
fn nightbot_account(ui: &mut Ui, nb: &NightbotPanel) -> Option<DialogAction> {
    use crate::nightbot::ConnTest;
    let mut action = None;
    ui.horizontal(|ui| {
        ui.set_min_height(30.0);
        status(ui, format!("Conectado como {}", nb.user.as_deref().unwrap_or_default()), theme::offline());
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui.button(NIGHTBOT_DISCONNECT).clicked() {
                action = Some(DialogAction::NightbotDisconnect);
            }
            let testing = matches!(nb.test, Some(ConnTest::Running));
            if ui.add_enabled(!testing, egui::Button::new(NIGHTBOT_TEST)).on_hover_text("Confere o token atual na API do Nightbot e mostra o canal conectado").clicked() {
                action = Some(DialogAction::NightbotTest);
            }
        });
    });
    match &nb.test {
        Some(ConnTest::Running) => busy_note(ui, "Testando a conexão…"),
        Some(ConnTest::Ok(channel)) => status(ui, format!("Conexão ok — canal {channel}"), theme::offline()),
        Some(ConnTest::Failed(e)) => status(ui, format!("Falhou: {e}"), theme::error()),
        None => {}
    }
    action
}

/// Sem conta: passo a passo, credenciais do app do Nightbot e a conexão.
fn nightbot_connect(ui: &mut Ui, draft: &mut Settings, nb: &mut NightbotPanel) -> Option<DialogAction> {
    let mut action = None;
    steps(
        ui,
        &[
            "Em nightbot.tv/settings/connections, clique em “New App” e cole o Redirect URI abaixo, exatamente igual.",
            "Abra o app criado, clique em “New Secret” e cole aqui o Client ID e o Client Secret.",
            "“Conectar Nightbot” abre a autorização no seu navegador padrão, onde você já está logado.",
        ],
    );
    ui.add_space(4.0);
    // Campo + "Colar" cabem na coluna mesmo em 900×560 (o campo encolhe, o botão não).
    let field_w = (ui.available_width() - 190.0).clamp(160.0, 320.0);
    let id_issue = credential_issue(NightbotField::ClientId, &draft.nightbot_client_id, "");
    let secret_issue = credential_issue(NightbotField::ClientSecret, &nb.secret, &draft.nightbot_client_id);
    let creds_ok = !id_issue.is_some_and(|i| i.0) && !secret_issue.is_some_and(|i| i.0);
    egui::Grid::new("nightbot-app").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
        let paste = |ui: &mut Ui, field: NightbotField| {
            let r = ui.add(egui::Button::new(RichText::new(NIGHTBOT_PASTE).font(theme::font(12.0))).small());
            let name = format!("{NIGHTBOT_PASTE} {}", field.label());
            r.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, &name));
            r.on_hover_text("Cola o texto copiado em outro programa (Ctrl+V também funciona)").clicked().then_some(DialogAction::NightbotPaste(field))
        };
        let l = ui.label("Client ID").id;
        // Ids explícitos e únicos: com ids automáticos o estado de um campo
        // (cursor, colar) podia cair em outro e a Redirect URI aparecia no Client ID.
        let id = egui::Id::unique(NIGHTBOT_CLIENT_ID_FIELD);
        // Campo + "Colar" na mesma célula (a última coluna do Grid recebe a largura
        // toda; uma coluna do meio herdaria a do frame anterior, 40 px no início).
        // `with_layout` e não `horizontal`: este força a altura mínima de interação
        // e descia o campo 5,5 px em relação ao rótulo.
        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
            ui.add(egui::TextEdit::singleline(&mut draft.nightbot_client_id).id(id).desired_width(field_w).char_limit(CLIENT_ID_MAX)).labelled_by(l);
            if let Some(a) = paste(ui, NightbotField::ClientId) {
                action = Some(a);
            }
        });
        ui.end_row();
        let l = ui.label("Client Secret").id;
        let id = egui::Id::unique(NIGHTBOT_SECRET_FIELD);
        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
            ui.add(egui::TextEdit::singleline(&mut nb.secret).id(id).password(true).desired_width(field_w).char_limit(CLIENT_SECRET_MAX)).labelled_by(l);
            // O histórico de desfazer do egui guarda o texto sem máscara: zera a cada frame.
            if let Some(mut st) = egui::text_edit::TextEditState::load(ui.ctx(), id) {
                st.clear_undoer();
                st.store(ui.ctx(), id);
            }
            if let Some(a) = paste(ui, NightbotField::ClientSecret) {
                action = Some(a);
            }
        });
        ui.end_row();
        // Validação imediata (URL colada por engano, espaços, Secret = ID).
        for (field, issue) in [(NightbotField::ClientId, id_issue), (NightbotField::ClientSecret, secret_issue)] {
            if let Some((blocking, msg)) = issue {
                ui.label("");
                let color = if blocking { theme::error() } else { theme::text_dim() };
                ui.add(small(format!("{}: {msg}", field.label()), color));
                ui.end_row();
            }
        }
        let l = ui.label("Redirect URI").id;
        let id = egui::Id::unique(NIGHTBOT_REDIRECT_FIELD);
        ui.add(egui::TextEdit::singleline(&mut draft.nightbot_redirect).id(id).desired_width(field_w).char_limit(300)).labelled_by(l);
        ui.end_row();
    });
    let redirect_error = crate::nightbot::oauth::validate_redirect(&draft.nightbot_redirect).err();
    ui.horizontal(|ui| {
        if ui.button(NIGHTBOT_COPY_REDIRECT).clicked() {
            action = Some(DialogAction::CopyNightbotRedirect(draft.nightbot_redirect.trim().to_owned()));
        }
        if draft.nightbot_redirect.trim() != crate::models::NIGHTBOT_REDIRECT && ui.button("Usar o padrão").clicked() {
            draft.nightbot_redirect = crate::models::NIGHTBOT_REDIRECT.into();
        }
    });
    if let Some(e) = &redirect_error {
        ui.add(small(e.to_string(), theme::error()));
    }
    ui.horizontal(|ui| {
        if nb.busy {
            ui.add(egui::Spinner::new().size(16.0));
            ui.label(RichText::new("Autorize no navegador que abriu…").font(theme::font(13.0)).color(theme::text_dim()));
            if ui.button(NIGHTBOT_CANCEL).clicked() {
                action = Some(DialogAction::NightbotCancel);
            }
            return;
        }
        let ready = !draft.nightbot_client_id.trim().is_empty() && !nb.secret.trim().is_empty() && redirect_error.is_none() && creds_ok;
        if ui.add_enabled(ready, egui::Button::new(NIGHTBOT_CONNECT)).clicked() {
            action = Some(DialogAction::NightbotConnect {
                client_id: draft.nightbot_client_id.trim().to_owned(),
                client_secret: nb.secret.trim().to_owned(),
                redirect: draft.nightbot_redirect.trim().to_owned(),
                scopes: crate::nightbot::api::scopes_for(draft.nightbot_now_command, draft.nightbot_announce),
            });
        }
        if ui.button(NIGHTBOT_CREATE_APP).clicked() {
            action = Some(DialogAction::OpenNightbotApps);
        }
    });
    action
}

/// Linha de situação de um recurso da música atual (`None` = nada a mostrar).
fn now_state_line(ui: &mut Ui, state: &crate::nightbot::now_command::NowState) {
    use crate::nightbot::now_command::NowState as S;
    let (text, color) = match state {
        S::Off => return,
        S::Waiting => ("Aguardando a próxima música.".to_owned(), theme::text_dim()),
        S::Synced { text, at } => {
            let ago = at.elapsed().as_secs();
            let when = if ago < 60 { "agora há pouco".to_owned() } else { format!("há {} min", ago / 60) };
            let text: String = text.chars().take(120).collect();
            (format!("Sincronizado {when}: \"{text}\""), theme::offline())
        }
        S::Conflict(name) => (format!("Já existe um comando {name} que não foi criado pelo app: ele não é alterado. Use outro nome ou \"{NOW_ADOPT}\"."), theme::error()),
        S::NeedsScope(scope) => (format!("Falta a permissão \"{scope}\": clique em \"{NOW_REAUTH}\"."), theme::error()),
        S::Failed(e) => (format!("Falhou: {e}"), theme::error()),
    };
    ui.add(small(text, color));
}

/// v2.1.2: o que o `!currentsong` do próprio Nightbot mostra agora. Só aqui: a tela Song
/// Request fica com a operação da live.
fn native_line(native: NativeSong) -> Option<&'static str> {
    match native {
        NativeSong::Unknown => None,
        NativeSong::Idle => Some("Agora o !currentsong responde que não há música: normal com o player do Nightbot fechado."),
        NativeSong::Refused => Some("O Nightbot não aceitou a troca da música dele; o !currentsong pode mostrar outra faixa."),
        NativeSong::Following => Some("O player do Nightbot está aberto e o !currentsong acompanha os pedidos."),
    }
}

/// v2.0: música atual no chat (comando personalizado e anúncio), com reautorização
/// explícita para os escopos extras.
fn now_section(ui: &mut Ui, draft: &mut Settings, nb: &mut NightbotPanel) -> Option<DialogAction> {
    use crate::nightbot::now_command as nc;
    let mut action = None;
    card(ui, NOW_TITLE, NOW_HINT, |ui| {
        ui.add_enabled_ui(nb.user.is_some(), |ui| {
            if let Some(t) = native_line(nb.native).filter(|_| nb.user.is_some()) {
                block(ui, |ui| note(ui, t));
            }
            toggle(ui, &mut draft.nightbot_now_command, NOW_COMMAND_TOGGLE, "Quem digitar o comando vê a música que toca aqui");
            if draft.nightbot_now_command {
                row(ui, NOW_COMMAND_NAME, "", |ui| {
                    ui.add(egui::TextEdit::singleline(&mut draft.nightbot_now_name).id(egui::Id::unique("nb-now-name")).desired_width(f32::INFINITY).char_limit(nc::MAX_COMMAND_NAME));
                });
                let markers = format!("Marcadores: {}", nc::PLACEHOLDERS.join(" "));
                stacked(ui, NOW_COMMAND_MESSAGE, &markers, |ui| {
                    ui.add(egui::TextEdit::singleline(&mut draft.nightbot_now_template).id(egui::Id::unique("nb-now-msg")).desired_width(f32::INFINITY).char_limit(nc::MAX_TEMPLATE));
                });
                let name_error = nc::validate_command_name(draft.nightbot_now_name.trim()).err().map(|e| e.to_string());
                let text_error = nc::validate_template(&draft.nightbot_now_template).err().map(|e| e.to_string());
                let conflict = matches!(nb.now.command, nc::NowState::Conflict(_));
                if name_error.is_some() || text_error.is_some() || nb.now.command != nc::NowState::Off {
                    block(ui, |ui| {
                        for e in name_error.iter().chain(&text_error) {
                            ui.add(small(e, theme::error()));
                        }
                        now_state_line(ui, &nb.now.command);
                        if conflict && ui.button(NOW_ADOPT).clicked() {
                            action = Some(DialogAction::NightbotNowAdopt);
                        }
                    });
                }
            }
            toggle(ui, &mut draft.nightbot_announce, NOW_ANNOUNCE_TOGGLE, "Só depois de 10 s tocando; com trocas rápidas, vai só a última");
            if draft.nightbot_announce {
                stacked(ui, NOW_ANNOUNCE_MESSAGE, "", |ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut draft.nightbot_announce_template)
                            .id(egui::Id::unique("nb-now-ann"))
                            .desired_width(f32::INFINITY)
                            .char_limit(nc::MAX_TEMPLATE),
                    );
                });
                slider_row(ui, NOW_ANNOUNCE_GAP, "", |ui| {
                    widgets::slider(
                        ui,
                        egui::Slider::new(&mut draft.nightbot_announce_gap_secs, nc::MIN_ANNOUNCE_GAP_SECS..=nc::MAX_ANNOUNCE_GAP_SECS).step_by(10.0).show_value(false),
                    );
                    let g = draft.nightbot_announce_gap_secs;
                    if g < 60 { format!("{g} s") } else if g.is_multiple_of(60) { format!("{} min", g / 60) } else { format!("{}m{:02}", g / 60, g % 60) }
                });
                let error = nc::validate_template(&draft.nightbot_announce_template).err().map(|e| e.to_string());
                if error.is_some() || nb.now.announce != nc::NowState::Off {
                    block(ui, |ui| {
                        if let Some(e) = &error {
                            ui.add(small(e, theme::error()));
                        }
                        now_state_line(ui, &nb.now.announce);
                    });
                }
            }
            if draft.nightbot_now_command || draft.nightbot_announce {
                block(ui, |ui| {
                    ui.horizontal(|ui| {
                        let testing = nb.now.test.as_deref() == Some("Testando…");
                        if ui.add_enabled(!testing, egui::Button::new(NOW_TEST)).on_hover_text("Confere as permissões e o comando no Nightbot (sem alterar nada)").clicked() {
                            action = Some(DialogAction::NightbotNowTest);
                        }
                        let reauth = egui::Button::new(NOW_REAUTH);
                        if ui.add_enabled(!nb.busy, reauth).on_hover_text("Abre a autorização do Nightbot no navegador pedindo as permissões dos recursos ligados").clicked() {
                            action = Some(DialogAction::NightbotReauthorize {
                                scopes: crate::nightbot::api::scopes_for(draft.nightbot_now_command, draft.nightbot_announce),
                            });
                        }
                    });
                    if let Some(t) = &nb.now.test {
                        status(ui, t, theme::text());
                    }
                    note(ui, NOW_SCOPES_HINT);
                });
            }
        });
    });
    action
}

/// v1.7: moderação dos pedidos (cooldown, anti-repetição e blacklist).
fn moderation_section(ui: &mut Ui, draft: &mut Settings, nb: &NightbotPanel) -> Option<DialogAction> {
    let mut action = None;
    card(ui, MODERATION_TITLE, "Pedido recusado sai do Nightbot e aparece na tela Song Request com o motivo. 0 = desligado; o dono do canal fica de fora das duas regras.", |ui| {
        ui.add_enabled_ui(nb.user.is_some(), |ui| {
            number_row(ui, COOLDOWN_LABEL, "", egui::DragValue::new(&mut draft.nightbot_user_cooldown_min).range(0..=MAX_USER_COOLDOWN_MINUTES).suffix(" min"));
            number_row(ui, REPEAT_LABEL, "", egui::DragValue::new(&mut draft.nightbot_repeat_min).range(0..=MAX_REPEAT_MINUTES).suffix(" min"));
        });
        block(ui, |ui| {
            let n = nb.blocked.len();
            ui.label(
                RichText::new(match n {
                    0 => "Nada bloqueado".to_owned(),
                    1 => "1 bloqueio".to_owned(),
                    n => format!("{n} bloqueios"),
                })
                .font(theme::font(14.0)),
            );
            if n == 0 {
                note(ui, "Use “Pular e bloquear” na tela Song Request para bloquear uma música ou o artista/canal dela (vale para todos, inclusive o pool).");
                return;
            }
            egui::ScrollArea::vertical().id_salt("nightbot-blocked").max_height(150.0).show(ui, |ui| {
                for e in &nb.blocked {
                    ui.horizontal(|ui| {
                        let kind = match e.kind {
                            BlockKind::Video => "Música",
                            BlockKind::Artist => "Artista",
                        };
                        let r = ui.add(egui::Button::new(RichText::new(NIGHTBOT_UNBLOCK).font(theme::font(12.0))).small());
                        let name = format!("{NIGHTBOT_UNBLOCK} {}", e.label);
                        r.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, &name));
                        if r.clicked() {
                            action = Some(DialogAction::NightbotUnblock { kind: e.kind, value: e.value.clone() });
                        }
                        ui.label(RichText::new(kind).font(theme::font(12.0)).color(theme::text_dim()));
                        ui.add(egui::Label::new(RichText::new(&e.label).font(theme::font(13.0))).truncate());
                    });
                }
            });
        });
    });
    action
}

/// Arquivos do OBS e o servidor local do overlay (v1.7, desligado por padrão).
fn obs_section(ui: &mut Ui, draft: &mut Settings) -> Option<DialogAction> {
    use crate::ext::obs_server::ServerState;
    let mut action = None;
    card(ui, OBS_TITLE, "Com o app tocando os pedidos, feche o player do Nightbot no navegador para não sair som em dobro.", |ui| {
        let r = toggle(ui, &mut draft.now_playing_file, "Gravar a faixa atual em now_playing.txt (overlays do OBS)", "Em %APPDATA%\\ytmusic-rs: “Música - Artista (Pedido por @usuario)”");
        explain(ui, r, "Use como fonte de texto do OBS (Ler de arquivo).");
        toggle(ui, &mut draft.obs_files, "Também gravar now_playing.json e now_playing_cover.jpg", "Título, artista, duração, quem pediu, estado e a capa; sem abrir porta");
        toggle(ui, &mut draft.obs_server, OBS_SERVER_TOGGLE, "Overlay pronto com capa e progresso. Só leitura e só neste computador; nada da conta nem dos tokens.");
        let port = draft.obs_server_port;
        ui.add_enabled_ui(draft.obs_server, |ui| {
            number_row(ui, OBS_PORT, "", egui::DragValue::new(&mut draft.obs_server_port).range(1024..=65535).speed(1.0));
        });
        block(ui, |ui| {
            match (draft.obs_server, crate::ext::obs_server::state()) {
                (true, ServerState::Running(p)) if p == port => status(ui, format!("No ar em 127.0.0.1:{p} (só este computador)"), theme::offline()),
                (true, ServerState::Failed(p, e)) if p == port => status(ui, format!("Não foi possível abrir: {e}"), theme::error()),
                (true, _) => note(ui, "Salve para ligar o servidor."),
                (false, ServerState::Running(_)) => note(ui, "Salve para desligar o servidor."),
                (false, _) => note(ui, "Desligado: nenhuma porta aberta."),
            }
            if !draft.obs_server {
                return;
            }
            for (name, url) in crate::ext::obs_server::overlay_urls(port) {
                ui.horizontal(|ui| {
                    let r = ui.add(egui::Button::new(RichText::new(OBS_COPY).font(theme::font(12.0))).small());
                    let label = format!("{OBS_COPY} URL {name}");
                    r.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, &label));
                    if r.clicked() {
                        action = Some(DialogAction::CopyObsUrl(url.clone()));
                    }
                    ui.label(RichText::new(name).font(theme::font_bold(13.0)));
                    ui.add(egui::Label::new(RichText::new(&url).font(theme::font(12.0)).color(theme::text_dim())).truncate());
                });
            }
            steps(
                ui,
                &[
                    "No OBS: Fontes › + › Navegador, e cole a URL (cartão 600 × 200, barra 1280 × 80).",
                    "Opcional, no fim da URL: &tema=claro (fundo claro), &autohide=5 (some 5 s depois de pausar) e &cores=capa (cores da capa).",
                ],
            );
        });
    });
    action
}

/// v1.7: assistente do áudio separado para o VOD da Twitch (música fora da faixa do VOD).
fn vod_section(ui: &mut Ui, draft: &mut Settings, system: &SystemPanel) -> Option<DialogAction> {
    let mut action = None;
    card(ui, VOD_TITLE, "A live toca a música e a gravação (VOD) fica sem ela, por um cabo de áudio virtual.", |ui| {
        block(ui, |ui| {
            let current = if draft.audio_device.is_empty() { DEFAULT_DEVICE } else { draft.audio_device.as_str() };
            let cable = virtual_cable_kind(&draft.audio_device);
            match cable {
                Some(kind) => status(ui, format!("Saída atual: {current} ({kind}) — pronta para separar a música"), theme::offline()),
                None => status(ui, format!("Saída atual: {current}"), theme::text()),
            }
            steps(
                ui,
                &[
                    "Instale um cabo virtual: VB-Audio Virtual Cable, Voicemeeter ou SteelSeries Sonar.",
                    "Escolha o cabo como saída do ytmusic-rs, aqui ou em Áudio & Equalizador.",
                    "No OBS, adicione “Captura de entrada de áudio” com o cabo. Em Propriedades avançadas de áudio, marque essa fonte só nas faixas da live e desmarque a do VOD (Twitch VOD Track).",
                    "Para ouvir, ative “Monitorar e reproduzir” nessa fonte.",
                ],
            );
            let cables: Vec<&String> = system.devices.iter().filter(|d| virtual_cable_kind(d).is_some() && **d != draft.audio_device).collect();
            if cables.is_empty() && cable.is_none() {
                note(ui, "Nenhum cabo virtual encontrado entre as saídas do Windows.");
            }
            ui.horizontal_wrapped(|ui| {
                for d in cables {
                    if ui.button(format!("Usar {d}")).clicked() {
                        draft.audio_device = d.clone();
                        action = Some(DialogAction::PreviewDevice(d.clone()));
                    }
                }
                if cable.is_some() && ui.button(format!("Voltar para {DEFAULT_DEVICE}")).clicked() {
                    draft.audio_device.clear();
                    action = Some(DialogAction::PreviewDevice(String::new()));
                }
            });
        });
    });
    action
}

// ---------------------------------------------------------------------------
// Sistema & Diagnóstico
// ---------------------------------------------------------------------------

fn system_tab(ui: &mut Ui, draft: &mut Settings, ytdlp: &YtdlpPanel, about: &AboutPanel) -> Option<DialogAction> {
    let mut action = update_section(ui, draft, about);
    card(ui, "Versões em uso", "", |ui| {
        fact(ui, "ytmusic-rs", crate::api::github::CURRENT);
        let yt = match (&ytdlp.path, &ytdlp.version) {
            (None, _) => "não encontrado",
            (Some(_), None) => "consultando…",
            (Some(_), Some(v)) => v.as_str(),
        };
        fact(ui, "yt-dlp", yt);
        if let Some(o) = &ytdlp.origin {
            fact(ui, "Origem do yt-dlp", o);
        }
        let js = match (&about.js_runtime, about.js_checked) {
            (Some(v), _) => v.as_str(),
            (None, false) => "consultando…",
            (None, true) => "nenhum (deno/node ausente)",
        };
        fact(ui, "Runtime JS", js);
        if let Some(o) = &about.js_origin {
            fact(ui, "Origem do runtime JS", o);
        }
        fact(ui, "libopus", about.libopus.as_deref().unwrap_or("não incluído neste build"));
    });
    if ytdlp_section(ui, ytdlp) {
        action = Some(DialogAction::UpdateYtdlp);
    }
    card(ui, "Diagnóstico", "Para relatar um problema. O resumo não leva conta, cookies, tokens, IPs nem caminhos pessoais.", |ui| {
        block(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                if ui.button(OPEN_LOGS).clicked() {
                    action = Some(DialogAction::OpenLogsFolder);
                }
                if ui.button(COPY_DIAG).on_hover_text("Versões, preferências técnicas e avisos do log").clicked() {
                    action = Some(DialogAction::CopyDiagnostics);
                }
            });
        });
    });
    action
}

/// "Atualizações do app": verificar, aviso automático e o atualizador assistido
/// quando há versão nova.
fn update_section(ui: &mut Ui, draft: &mut Settings, about: &AboutPanel) -> Option<DialogAction> {
    let mut action = None;
    card(ui, "Atualizações do app", "", |ui| {
        block(ui, |ui| {
            ui.horizontal(|ui| {
                match &about.update {
                    UpdateState::Checking => busy_note(ui, "Consultando o GitHub…"),
                    _ => {
                        if ui.button(CHECK_UPDATE).clicked() {
                            action = Some(DialogAction::CheckAppUpdate);
                        }
                    }
                }
                match &about.update {
                    UpdateState::UpToDate => {
                        ui.label(RichText::new("Você está na versão mais recente").font(theme::font(13.0)).color(theme::offline()));
                    }
                    UpdateState::Available(v) => {
                        ui.label(RichText::new(format!("Versão {v} disponível")).font(theme::font_bold(13.0)).color(theme::accent()));
                    }
                    UpdateState::Idle | UpdateState::Checking | UpdateState::Failed(_) => {}
                }
            });
            if let UpdateState::Failed(e) = &about.update {
                ui.add(small(e, theme::error()));
                // v2.0.1: a consulta falhou (ex.: limite da API do GitHub): a página da versão a um clique.
                if ui.button(OPEN_RELEASES).clicked() {
                    action = Some(DialogAction::OpenReleasesPage);
                }
            }
            if let UpdateState::Available(_) = &about.update {
                if let Some(a) = update_flow(ui, about.package, &about.flow) {
                    action = Some(a);
                }
            }
        });
        let r = toggle(ui, &mut draft.update_check, UPDATE_TOGGLE, "Só avisa: nada é baixado sozinho, e nenhum dado da conta é enviado");
        explain(
            ui,
            r,
            "Consulta api.github.com/repos/pedrobarbosa9/ytmusic-rs/releases/latest — ou, se a API do GitHub limitar a sua rede, a página github.com/pedrobarbosa9/ytmusic-rs/releases/latest. “Baixar e instalar” baixa o pacote oficial do GitHub e confere o SHA-256 antes de trocar os arquivos.",
        );
    });
    action
}

/// Versão do yt-dlp + botão de atualização com retorno na própria tela.
fn ytdlp_section(ui: &mut Ui, st: &YtdlpPanel) -> bool {
    let mut clicked = false;
    card(ui, "Extração de áudio (yt-dlp)", "O YouTube muda o player com frequência: atualize se as músicas pararem de tocar.", |ui| {
        block(ui, |ui| {
            let Some(path) = &st.path else {
                return note(ui, "yt-dlp não encontrado: coloque o yt-dlp.exe na pasta bin ao lado do ytmusic-rs.exe.");
            };
            let version = st.version.as_deref().unwrap_or("consultando…");
            let origin = st.origin.as_deref().map(|o| format!(" — {o}")).unwrap_or_default();
            status(ui, format!("Versão {version}{origin}"), theme::text());
            note(ui, path);
            if st.updating {
                busy_note(ui, "Atualizando o yt-dlp…");
            } else if ui.button(UPDATE_YTDLP).clicked() {
                clicked = true;
            }
            if let Some((ok, msg)) = &st.result {
                ui.add(small(msg, if *ok { theme::offline() } else { theme::error() }));
            }
        });
    });
    clicked
}
