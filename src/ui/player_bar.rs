//! Barra inferior fixa de reprodução: progresso arrastável, controles,
//! Gostei/Não gostei, alternância Música/Vídeo, aleatório, repetir, volume e painel.

use std::time::Duration;

use eframe::egui::{self, pos2, vec2, Align2, CursorIcon, Rect, Response, Sense, Ui};

use super::actions::Action;
use super::theme;
use super::thumbs::ThumbCache;
use super::widgets::{close_menus, focus_ring, icon_button, kebab, play_button, song_menu_items, text_line, thumb, RowExtra};
use crate::audio::controller::SleepTimer;
use crate::audio::engine::Status;
use crate::audio::queue::Repeat;
use crate::audio::PlaybackState;
use crate::models::{fmt_duration, LikeStatus, Track};

pub enum PlayerAction {
    TogglePause,
    SetLike(LikeStatus),
    Next,
    Prev,
    Seek(Duration),
    Volume(f32),
    TogglePanel,
    Shuffle,
    Repeat,
    SwitchCounterpart,
    /// Item do menu "⋮" da faixa atual (mesmo menu das linhas).
    Song(Action),
    Sleep(Option<SleepTimer>),
    ToggleMini,
    /// v1.6: ⌃ abre/fecha a tela Tocando agora.
    NowPlaying,
    /// v1.6: velocidade escolhida no ⋮.
    Speed(f32),
    /// v2.0: liga/desliga o "Modo Falar" (⋮ ou o 🎤 aceso ao lado do volume).
    ToggleDuck,
}

/// Opções do timer de desligamento (minutos).
pub const SLEEP_MINUTES: [u64; 6] = [5, 15, 30, 45, 60, 90];
pub const SLEEP_MENU: &str = "💤  Timer de desligamento";
pub const MINI_PLAYER: &str = "🗕  Mini-player";
/// v1.6: submenu de velocidade do ⋮ ("⏩  Velocidade (1×)").
pub const SPEED_MENU: &str = "⏩  Velocidade";
pub const SOURCE_LOCAL: &str = "💻 Arquivo do PC";

/// Submenu de velocidade (0,5×–2,0×): emite a escolha em `pick`.
pub fn speed_menu(ui: &mut Ui, current: f32, pick: &mut Option<f32>) {
    ui.menu_button(format!("{SPEED_MENU} ({})", crate::models::speed_label(current)), |ui| {
        for s in crate::models::PLAYBACK_SPEEDS {
            let on = (s - current).abs() < 0.01;
            let label = if s == 1.0 { format!("{} (normal)", crate::models::speed_label(s)) } else { crate::models::speed_label(s) };
            if ui.selectable_label(on, label).clicked() {
                *pick = Some(s);
                close_menus(ui);
            }
        }
    });
}

/// Texto do timer ativo ("💤 12:04" / "💤 fim da faixa").
pub fn sleep_label(t: SleepTimer) -> String {
    match t {
        SleepTimer::EndOfTrack => "💤 fim da faixa".to_owned(),
        SleepTimer::At(at) => {
            let left = at.saturating_duration_since(std::time::Instant::now());
            format!("💤 {}", fmt_duration(left + Duration::from_millis(999)))
        }
    }
}

/// Submenu do timer: emite a escolha em `pick`.
pub fn sleep_menu(ui: &mut Ui, current: Option<SleepTimer>, pick: &mut Option<Option<SleepTimer>>) {
    ui.menu_button(SLEEP_MENU, |ui| {
        for m in SLEEP_MINUTES {
            if ui.button(format!("{m} minutos")).clicked() {
                *pick = Some(Some(SleepTimer::At(std::time::Instant::now() + Duration::from_secs(m * 60))));
                close_menus(ui);
            }
        }
        if ui.button("Fim da faixa atual").clicked() {
            *pick = Some(Some(SleepTimer::EndOfTrack));
            close_menus(ui);
        }
        if current.is_some() && ui.button("Desligar timer").clicked() {
            *pick = Some(None);
            close_menus(ui);
        }
    });
}

pub struct PlayerUi {
    pub volume: f32,
    pub muted: bool,
    pub seek_preview: Option<f32>,
}

impl Default for PlayerUi {
    fn default() -> Self {
        Self { volume: 0.8, muted: false, seek_preview: None }
    }
}

impl PlayerUi {
    pub fn effective_volume(&self) -> f32 {
        if self.muted {
            0.0
        } else {
            self.volume
        }
    }
}

/// Estado da fila/conta mostrado na barra.
pub struct BarState<'a> {
    pub track: Option<&'a Track>,
    pub loading: bool,
    pub shuffle: bool,
    pub repeat: Repeat,
    /// `None` = desconhecido/visitante.
    pub like: Option<LikeStatus>,
    pub panel_open: bool,
    pub sleep: Option<SleepTimer>,
    /// Posição restaurada (mostrada enquanto o motor está parado).
    pub resume_at: Option<Duration>,
    /// A faixa atual toca do arquivo baixado (modo offline), não da rede.
    pub local: bool,
    /// v1.6: velocidade de reprodução (1,0 = normal).
    pub speed: f32,
    /// v1.6: tela Tocando agora aberta (⌃ aceso).
    pub now_playing: bool,
    /// v1.6: níveis do visualizador (barras discretas no rodapé da barra).
    pub viz: Option<&'a [f32]>,
    /// v2.0: "Modo Falar" ligado (🎤 aceso ao lado do volume).
    pub ducked: bool,
    /// v2.1.0: a tela Tocando agora (larga) já mostra faixa, progresso e controles:
    /// aqui ficam só Gostei, ⋮, volume e ⌃.
    pub immersive: bool,
    /// v2.1.0: o seletor Música | Vídeo da tela já troca a versão (esconde o daqui).
    pub hide_switch: bool,
}

/// v2.0: item do ⋮ e dica do 🎤 aceso.
pub const DUCK_ON: &str = "🎤  Modo Falar (abaixar a música)";
pub const DUCK_OFF: &str = "🎤  Sair do Modo Falar";

pub const SOURCE_OFFLINE: &str = "⬇ Offline";
pub const SOURCE_STREAM: &str = "📶 Streaming";

pub const BAR_HEIGHT: f32 = 76.0;
/// v2.1.0: altura com [`BarState::immersive`].
pub const BAR_IMMERSIVE: f32 = 52.0;
/// v1.8.1: diâmetro do Reproduzir/Pausar da barra.
pub const PLAY_D: f32 = 42.0;

pub fn toggle_button(ui: &mut Ui, icon: &str, size: f32, on: bool) -> Response {
    let side = size + 16.0;
    let (rect, resp) = ui.allocate_exact_size(vec2(side, side), Sense::click());
    if on {
        ui.painter().circle_filled(rect.center(), side / 2.0, theme::toggle_on());
    } else if resp.hovered() {
        ui.painter().circle_filled(rect.center(), side / 2.0, theme::icon_hover());
    }
    let color = if on { theme::text() } else { theme::text_dim() };
    ui.painter().text(rect.center(), Align2::CENTER_CENTER, icon, theme::font(size), color);
    focus_ring(ui, &resp, rect.center(), side / 2.0);
    resp.on_hover_cursor(CursorIcon::PointingHand)
}

/// Seletor "Música | Vídeo" (só aparece quando o `next` traz a versão vinculada).
fn song_video_switch(ui: &mut Ui, rect: Rect, is_video: bool) -> bool {
    let half = rect.width() / 2.0;
    let mut clicked = false;
    ui.painter().rect_filled(rect, 14, theme::surface());
    for (i, (label, active)) in [("Música", !is_video), ("Vídeo", is_video)].into_iter().enumerate() {
        let r = Rect::from_min_size(pos2(rect.left() + half * i as f32, rect.top()), vec2(half, rect.height()));
        let resp = ui.interact(r, ui.scope_id().with(("song-video", i)), Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
        if active {
            ui.painter().rect_filled(r.shrink(2.0), 12, theme::text());
        }
        let color = if active { theme::on_light() } else { theme::text() };
        ui.painter().text(r.center(), Align2::CENTER_CENTER, label, theme::font(13.0), color);
        if resp.clicked() && !active {
            clicked = true;
        }
    }
    clicked
}

/// Origem do áudio: (texto, cor, dica).
fn source(bar: &BarState<'_>) -> (&'static str, egui::Color32, &'static str) {
    if bar.track.is_some_and(Track::is_local) {
        (SOURCE_LOCAL, theme::text_dim(), "Tocando um arquivo de áudio do seu PC")
    } else if bar.local {
        (SOURCE_OFFLINE, theme::offline(), "Tocando do arquivo baixado (sem rede)")
    } else {
        (SOURCE_STREAM, theme::text_dim(), "Tocando pela internet")
    }
}

/// 👍 👎 ⋮ da faixa atual (`compact`: só o ⋮, com a avaliação dentro dele).
fn likes_and_menu(ui: &mut Ui, bar: &BarState<'_>, t: &Track, compact: bool, rect: Rect, action: &mut Option<PlayerAction>) {
    ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let liked = bar.like == Some(LikeStatus::Like);
            let disliked = bar.like == Some(LikeStatus::Dislike);
            if !compact {
                let r = toggle_button(ui, "👍", 16.0, liked).on_hover_text(if liked { "Remover Gostei" } else { "Gostei" });
                r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Gostei"));
                if r.clicked() {
                    *action = Some(PlayerAction::SetLike(if liked { LikeStatus::Indifferent } else { LikeStatus::Like }));
                }
                let r = toggle_button(ui, "👎", 16.0, disliked)
                    .on_hover_text(if disliked { "Remover Não gostei" } else { "Não gostei" });
                r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Não gostei"));
                if r.clicked() {
                    *action = Some(PlayerAction::SetLike(if disliked { LikeStatus::Indifferent } else { LikeStatus::Dislike }));
                }
            }
            let (k, _) = ui.allocate_exact_size(vec2(32.0, 32.0), Sense::hover());
            let mut picked: Vec<Action> = Vec::new();
            let mut sleep_pick = None;
            let mut speed_pick = None;
            let mut mini = false;
            let mut duck = false;
            let mut like_pick = None;
            kebab(ui, k, ui.scope_id().with("bar-menu"), true, |ui| {
                if compact && !t.is_local() {
                    let label = if liked { "👍  Remover Gostei" } else { "👍  Gostei" };
                    if ui.button(label).clicked() {
                        like_pick = Some(if liked { LikeStatus::Indifferent } else { LikeStatus::Like });
                        close_menus(ui);
                    }
                    let label = if disliked { "👎  Remover Não gostei" } else { "👎  Não gostei" };
                    if ui.button(label).clicked() {
                        like_pick = Some(if disliked { LikeStatus::Indifferent } else { LikeStatus::Dislike });
                        close_menus(ui);
                    }
                    ui.separator();
                }
                song_menu_items(ui, t, RowExtra::None, super::likes::RowLikes::NONE, &mut picked);
                ui.separator();
                speed_menu(ui, bar.speed, &mut speed_pick);
                sleep_menu(ui, bar.sleep, &mut sleep_pick);
                if ui.button(MINI_PLAYER).clicked() {
                    mini = true;
                    close_menus(ui);
                }
                if ui.button(if bar.ducked { DUCK_OFF } else { DUCK_ON }).clicked() {
                    duck = true;
                    close_menus(ui);
                }
            })
            .on_hover_text("Mais opções");
            if let Some(s) = like_pick {
                *action = Some(PlayerAction::SetLike(s));
            } else if let Some(a) = picked.pop() {
                *action = Some(PlayerAction::Song(a));
            } else if let Some(s) = sleep_pick {
                *action = Some(PlayerAction::Sleep(s));
            } else if let Some(s) = speed_pick {
                *action = Some(PlayerAction::Speed(s));
            } else if mini {
                *action = Some(PlayerAction::ToggleMini);
            } else if duck {
                *action = Some(PlayerAction::ToggleDuck);
            }
        });
    });
}

/// Volume, repetir, aleatório, painel e ⌃.
fn right_side(ui: &mut Ui, bar: &BarState<'_>, st: &mut PlayerUi, rect: Rect, narrow: bool, action: &mut Option<PlayerAction>) {
    ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            // v1.6: ⌃ abre a tela Tocando agora (F) e ⌄ a recolhe; com ela aberta o painel some.
            let (name, tip) = if bar.now_playing {
                (super::now_playing::COLLAPSE, "Recolher (F ou Esc)")
            } else {
                (super::now_playing::OPEN, "Expandir: capa, vídeo, letra e fila (F)")
            };
            let r = super::now_playing::chevron_button(ui, !bar.now_playing, true, name).on_hover_text(tip);
            if r.clicked() {
                *action = Some(PlayerAction::NowPlaying);
            }
            if !bar.now_playing {
                let r = toggle_button(ui, "☰", 18.0, bar.panel_open).on_hover_text("A seguir / Letras / Relacionados");
                if r.clicked() {
                    *action = Some(PlayerAction::TogglePanel);
                }
            }
            if !bar.immersive {
                let (icon, on) = match bar.repeat {
                    Repeat::Off => ("🔁", false),
                    Repeat::All => ("🔁", true),
                    Repeat::One => ("🔂", true),
                };
                let r = toggle_button(ui, icon, 18.0, on).on_hover_text(bar.repeat.label());
                r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Repetir"));
                if r.clicked() {
                    *action = Some(PlayerAction::Repeat);
                }
                let r = toggle_button(ui, "🔀", 18.0, bar.shuffle)
                    .on_hover_text(if bar.shuffle { "Aleatório: ligado" } else { "Aleatório: desligado" });
                r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Aleatório"));
                if r.clicked() {
                    *action = Some(PlayerAction::Shuffle);
                }
            }
            ui.add_space(6.0);
            // v2.0: Modo Falar ligado = 🎤 aceso no lugar de parte do volume (a área
            // da direita não cresce; o controle encolhe 34 px enquanto o modo vale).
            let duck_w = if bar.ducked { 34.0 } else { 0.0 };
            // Na barra compacta sobra lugar: o volume ganha corpo e equilibra a direita.
            ui.spacing_mut().slider_width = if bar.immersive { 132.0 } else if narrow { 64.0 } else { 100.0 } - duck_w;
            let before = st.volume;
            let slider = ui.name_inputs("Volume", |ui| super::widgets::slider(ui, egui::Slider::new(&mut st.volume, 0.0..=1.0).show_value(false)));
            if slider.changed() && st.volume != before {
                st.muted = false;
                *action = Some(PlayerAction::Volume(st.effective_volume()));
            }
            let vol_icon = if st.muted || st.volume <= 0.001 { "🔇" } else if st.volume < 0.5 { "🔉" } else { "🔊" };
            // v1.7.1: nome acessível (era o emoji "🔊") e dica coerentes com o estado.
            let name = if st.muted { "Ativar som" } else { "Silenciar" };
            let mute = icon_button(ui, vol_icon, 18.0, true).on_hover_text(name);
            mute.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
            if mute.clicked() {
                st.muted = !st.muted;
                *action = Some(PlayerAction::Volume(st.effective_volume()));
            }
            if bar.ducked {
                let r = toggle_button(ui, "🎤", 14.0, true).on_hover_text("Modo Falar ligado: clique (ou T) para a música voltar");
                r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Sair do Modo Falar"));
                if r.clicked() {
                    *action = Some(PlayerAction::ToggleDuck);
                }
            }
        });
    });
}

/// v2.1.2: a barra inteira abre e recolhe a tela Tocando agora, como no site. Fica atrás dos
/// controles (que são registrados depois e ganham o clique) e fora do Tab: quem usa o teclado
/// tem o F e o botão ⌃.
fn background(ui: &mut Ui, bar: &BarState<'_>, rect: Rect, action: &mut Option<PlayerAction>) -> bool {
    if bar.track.is_none() {
        return false;
    }
    let resp = ui.interact(rect, ui.scope_id().with("bar-background"), Sense::CLICK);
    if resp.clicked() {
        *action = Some(PlayerAction::NowPlaying);
    }
    let over = resp.hovered();
    resp.on_hover_cursor(CursorIcon::PointingHand);
    over
}

/// v2.1.0: barra com a tela Tocando agora larga aberta: o que a tela não tem, uma vez só.
fn immersive(ui: &mut Ui, bar: &BarState<'_>, st: &mut PlayerUi, action: &mut Option<PlayerAction>) {
    let full = ui.max_rect();
    background(ui, bar, full, action);
    let cy = full.center().y;
    ui.painter().hline(full.x_range(), full.top() + 0.5, egui::Stroke::new(1.0_f32, theme::separator()));
    let mut x = full.left() + 24.0;
    if bar.track.is_some() {
        let (label, color, hint) = source(bar);
        let r = ui.painter().text(pos2(x, cy), Align2::LEFT_CENTER, label, theme::font(13.0), color);
        x = r.right() + 16.0;
        let resp = ui.interact(r, ui.scope_id().with("source"), Sense::hover());
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, label));
        resp.on_hover_text(hint);
    }
    if let Some(s) = bar.sleep {
        let label = sleep_label(s);
        let r = ui.painter().text(pos2(x, cy), Align2::LEFT_CENTER, &label, theme::font(12.0), theme::accent());
        let resp = ui.interact(r, ui.scope_id().with("sleep-indicator"), Sense::hover());
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &label));
        resp.on_hover_text("Timer de desligamento ativo");
    }
    if let Some(t) = bar.track {
        let switch_w = if t.counterpart.is_some() && !bar.hide_switch { 132.0 } else { 0.0 };
        let likes_w = if t.is_local() { 36.0 } else { 116.0 };
        let left = full.center().x - (likes_w + switch_w) / 2.0;
        likes_and_menu(ui, bar, t, t.is_local(), Rect::from_min_size(pos2(left, cy - 18.0), vec2(likes_w, 36.0)), action);
        if switch_w > 0.0 && song_video_switch(ui, Rect::from_min_size(pos2(left + likes_w + 8.0, cy - 14.0), vec2(switch_w - 8.0, 28.0)), t.is_video) {
            *action = Some(PlayerAction::SwitchCounterpart);
        }
    }
    right_side(ui, bar, st, Rect::from_min_size(pos2(full.right() - 322.0, cy - 18.0), vec2(306.0, 36.0)), false, action);
}

pub fn show(
    ui: &mut Ui,
    bar: &BarState<'_>,
    status: &Status,
    st: &mut PlayerUi,
    thumbs: &mut ThumbCache,
) -> Option<PlayerAction> {
    let track = bar.track;
    let mut action = None;
    let full = ui.max_rect();
    if bar.immersive {
        immersive(ui, bar, st, &mut action);
        return action;
    }

    // --- Barra de progresso (largura total, arrastável) ---
    let progress_rect = Rect::from_min_size(full.min, vec2(full.width(), 14.0));
    let resp = ui.allocate_rect(progress_rect, Sense::click_and_drag());
    let dur = status.duration.or(track.and_then(|t| t.duration)).unwrap_or(Duration::ZERO);
    let dur_s = dur.as_secs_f32();
    let raw_pos = match (status.state, bar.resume_at) {
        (PlaybackState::Stopped, Some(r)) => r,
        _ => status.position,
    };
    let pos_s = raw_pos.as_secs_f32().min(dur_s);
    let frac_now = if dur_s > 0.0 { pos_s / dur_s } else { 0.0 };
    let can_seek = dur_s > 0.0 && status.state != PlaybackState::Stopped;

    if can_seek {
        let pointer_frac = resp
            .interact_pointer_pos()
            .map(|p| ((p.x - progress_rect.left()) / progress_rect.width()).clamp(0.0, 1.0));
        if resp.dragged() || resp.drag_started() {
            st.seek_preview = pointer_frac;
        }
        if resp.drag_stopped() || resp.clicked() {
            if let Some(f) = pointer_frac.or(st.seek_preview) {
                action = Some(PlayerAction::Seek(Duration::from_secs_f32(f * dur_s)));
            }
            st.seek_preview = None;
        }
    }
    let active = can_seek && (resp.hovered() || st.seek_preview.is_some());
    let shown = st.seek_preview.unwrap_or(frac_now);
    let bar_h = if active { 4.0 } else { 2.0 };
    let line = Rect::from_min_size(pos2(full.left(), full.top()), vec2(full.width(), bar_h));
    let p = ui.painter();
    p.rect_filled(line, 0, theme::progress_track());
    p.rect_filled(Rect::from_min_size(line.min, vec2(line.width() * shown, bar_h)), 0, theme::accent());
    if active {
        p.circle_filled(pos2(line.left() + line.width() * shown, line.center().y), 6.5, theme::accent());
        if let Some(hp) = resp.hover_pos() {
            let f = ((hp.x - line.left()) / line.width()).clamp(0.0, 1.0);
            let label = fmt_duration(Duration::from_secs_f32(f * dur_s));
            p.text(pos2(hp.x, line.bottom() + 10.0), Align2::CENTER_TOP, label, theme::font(12.0), theme::text());
        }
    }
    if can_seek {
        resp.on_hover_cursor(CursorIcon::PointingHand);
    }

    let row = Rect::from_min_max(pos2(full.left(), full.top() + 6.0), full.max);
    let cy = row.center().y;
    let over_bar = background(ui, bar, Rect::from_min_max(pos2(full.left(), progress_rect.bottom()), full.max), &mut action);

    // --- Controles (esquerda, como no YouTube Music) ---
    let controls = Rect::from_min_size(pos2(row.left() + 12.0, cy - 22.0), vec2(170.0, 44.0));
    ui.scope_builder(egui::UiBuilder::new().max_rect(controls), |ui| {
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            if icon_button(ui, "⏮", 22.0, track.is_some()).on_hover_text("Anterior").clicked() {
                action = Some(PlayerAction::Prev);
            }
            let playing = matches!(status.state, PlaybackState::Playing | PlaybackState::Buffering | PlaybackState::Loading);
            if bar.loading || matches!(status.state, PlaybackState::Loading | PlaybackState::Buffering) {
                let (r, _) = ui.allocate_exact_size(vec2(PLAY_D, PLAY_D), Sense::hover());
                ui.put(r, egui::Spinner::new().size(26.0).color(theme::text()));
            } else if play_button(ui, playing, PLAY_D, track.is_some()).on_hover_text("Reproduzir/pausar (espaço)").clicked() {
                // v1.8.1: botão principal em destaque (o mesmo do mini-player).
                action = Some(PlayerAction::TogglePause);
            }
            if icon_button(ui, "⏭", 22.0, track.is_some()).on_hover_text("Próxima").clicked() {
                action = Some(PlayerAction::Next);
            }
        });
    });
    let mut time = format!("{} / {}", fmt_duration(Duration::from_secs_f32(pos_s)), fmt_duration(dur));
    if (bar.speed - 1.0).abs() > 0.01 {
        time.push_str(&format!("  •  {}", crate::models::speed_label(bar.speed)));
    }
    let r = ui.painter().text(pos2(controls.right() + 4.0, cy), Align2::LEFT_CENTER, &time, theme::font(12.0), theme::text_dim());
    ui.interact(r, ui.scope_id().with("time"), Sense::hover()).widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &time));
    let mut left_edge = r.right();
    // Origem do áudio (acima do tempo): arquivo baixado ou rede.
    if track.is_some() && status.state != PlaybackState::Stopped {
        let (label, color, hint) = source(bar);
        let r = ui.painter().text(pos2(controls.right() + 4.0, cy - 16.0), Align2::LEFT_CENTER, label, theme::font(11.0), color);
        left_edge = left_edge.max(r.right());
        let resp = ui.interact(r, ui.scope_id().with("source"), Sense::hover());
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, label));
        resp.on_hover_text(hint);
    }
    if let Some(s) = bar.sleep {
        let label = sleep_label(s);
        let r = ui.painter().text(pos2(controls.right() + 4.0, cy + 16.0), Align2::LEFT_CENTER, &label, theme::font(12.0), theme::accent());
        left_edge = left_edge.max(r.right());
        let resp = ui.interact(r, ui.scope_id().with("sleep-indicator"), Sense::hover());
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &label));
        resp.on_hover_text("Timer de desligamento ativo");
    }

    // --- Faixa atual (centro) + Gostei/Não gostei + ⋮ + Música/Vídeo ---
    // Centralizada como no site; em janelas estreitas ocupa o vão entre os
    // controles/tempo (esquerda) e o volume (direita), sem invadir nenhum.
    let narrow = row.width() < 1100.0;
    let right_w = if narrow { 286.0 } else { 330.0 };
    let gap_l = left_edge + 12.0;
    let gap_r = row.right() - right_w - 8.0;
    let ideal_w = (row.width() * 0.42).clamp(300.0, 600.0);
    let info = if row.center().x - ideal_w / 2.0 >= gap_l && row.center().x + ideal_w / 2.0 <= gap_r {
        Rect::from_center_size(pos2(row.center().x, cy), vec2(ideal_w, 48.0))
    } else {
        let w = (gap_r - gap_l).clamp(160.0, 600.0);
        Rect::from_min_size(pos2(gap_l, cy - 24.0), vec2(w, 48.0))
    };
    let center_w = info.width();
    if let Some(t) = track {
        let img = Rect::from_min_size(info.min, vec2(48.0, 48.0));
        thumb(ui, thumbs, t.thumbnail.as_deref(), img, 3);
        if over_bar && ui.rect_contains_pointer(img) {
            ui.painter().rect_filled(img, 3, theme::scrim_strong());
            super::now_playing::paint_chevron(ui, img.center(), !bar.now_playing, theme::on_dark());
        }
        let switch_w = if t.counterpart.is_some() && !bar.hide_switch && center_w >= 420.0 { 132.0 } else { 0.0 };
        // Estreito: só o ⋮ (Gostei/Não gostei continuam no menu e no atalho L).
        // Arquivo do PC (v1.6): não existe no YouTube, então nada de polegares.
        let compact = center_w < 330.0 || t.is_local();
        let likes_w = if compact { 36.0 } else { 116.0 };
        let x = img.right() + 12.0;
        let w = info.right() - x - likes_w - switch_w - 8.0;

        let likes = Rect::from_min_size(pos2(info.right() - likes_w - switch_w, info.top() + 6.0), vec2(likes_w, 36.0));
        likes_and_menu(ui, bar, t, compact, likes, &mut action);
        if switch_w > 0.0 {
            let sw = Rect::from_min_size(pos2(info.right() - switch_w + 8.0, info.center().y - 14.0), vec2(switch_w - 8.0, 28.0));
            if song_video_switch(ui, sw, t.is_video) {
                action = Some(PlayerAction::SwitchCounterpart);
            }
        }

        text_line(ui, pos2(x, info.top() + 5.0), &t.title, theme::font_bold(15.0), theme::text(), w);
        let sub = match &t.album {
            Some(a) if !a.is_empty() && t.request.is_none() => format!("{} • {}", t.artist, a),
            _ => super::queue::subtitle(t),
        };
        text_line(ui, pos2(x, info.top() + 26.0), &sub, theme::font(13.0), theme::text_dim(), w);
    }

    // --- Volume, repetir, aleatório e painel (direita) ---
    let right = Rect::from_min_size(pos2(row.right() - right_w, cy - 18.0), vec2(right_w - 12.0, 36.0));
    right_side(ui, bar, st, right, narrow, &mut action);

    // v1.6: visualizador discreto no rodapé da barra (opcional).
    if let Some(levels) = bar.viz {
        let r = Rect::from_min_max(pos2(full.left(), full.bottom() - 12.0), full.max);
        super::now_playing::paint_spectrum(ui, r, levels, theme::accent().gamma_multiply(0.35));
    }

    action
}
