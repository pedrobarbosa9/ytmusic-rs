//! v2.0 com o app inteiro (`YtmApp`) headless: "Fila substituída — Desfazer" (aviso,
//! botão e Ctrl+Z), Modo Falar (T, ⋮, 🎤 aceso, sem mexer no volume), Inspetor de
//! áudio (I), Canais nas Configurações (prévia e Cancelar) e a limpeza do cache de
//! capas fora da thread da UI — com auditoria de layout em 900×560.
//!
//! `cargo test v20_ -- --nocapture`

use std::time::{Duration, Instant};

use eframe::egui::accesskit::Role;
use eframe::egui::{Key, Modifiers};
use egui_kittest::kittest::Queryable;
use egui_kittest::Harness;

use super::layout_tests::{app_harness, audit, Variant};
use super::YtmApp;
use crate::models::Track;
use crate::ui::actions::Action;
use crate::ui::dialogs::{self, DialogAction, SettingsTab};

fn harness(w: f32, h: f32) -> Harness<'static, YtmApp> {
    app_harness(Variant { size: [w, h], ppp: 1.0, panel: false, deps_banner: false })
}

fn has_toast(h: &Harness<'static, YtmApp>, part: &str) -> bool {
    h.state().toasts.iter().any(|(t, _)| t.contains(part))
}

/// Roda frames até `cond` (tarefas do tokio/controlador respondem entre eles).
fn wait(h: &mut Harness<'static, YtmApp>, what: &str, cond: impl Fn(&Harness<'static, YtmApp>) -> bool) {
    let t0 = Instant::now();
    while !cond(h) {
        assert!(t0.elapsed() < Duration::from_secs(10), "esperando: {what}");
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn queue_len(h: &Harness<'static, YtmApp>) -> usize {
    h.state().player.view().queue.items.len()
}

fn track(id: &str) -> Track {
    Track { video_id: id.into(), title: format!("Faixa {id}"), artist: "Artista".into(), ..Default::default() }
}

/// O clique acidental que troca uma fila longa por uma música vira um aviso com
/// "Desfazer"; o botão volta a fila inteira (mesmas faixas) e o aviso some.
/// Ctrl+Z faz o mesmo; fora do prazo não há o que desfazer.
#[test]
fn v20_queue_replaced_toast_undo_button_and_ctrl_z() {
    let mut h = harness(1280.0, 720.0);
    wait(&mut h, "fila restaurada da sessão", |h| queue_len(h) > 2);
    let before: Vec<String> = h.state().player.view().queue.items.iter().map(|t| t.video_id.clone()).collect();

    h.state_mut().handle_action(Action::PlayTracks { tracks: vec![track("zzzzzzzzzz1")], start: 0, shuffle: false, playlist_id: None });
    wait(&mut h, "fila substituída", |h| queue_len(h) == 1 && h.state().player.view().undo.is_some());
    h.run_steps(2);
    h.get_by_label(&super::undo_label(before.len()));
    let problems = audit(&h, "aviso de Desfazer 1280×720", false);
    assert!(problems.is_empty(), "{problems:#?}");
    h.get_by_label(super::UNDO_BUTTON).click_accesskit();
    wait(&mut h, "fila de volta", |h| queue_len(h) == before.len());
    let after: Vec<String> = h.state().player.view().queue.items.iter().map(|t| t.video_id.clone()).collect();
    assert_eq!(after, before);
    assert!(has_toast(&h, "Fila anterior restaurada"));
    h.run_steps(2);
    assert!(h.query_by_label(super::UNDO_BUTTON).is_none(), "o aviso some depois de usado");

    // Ctrl+Z (fora de campo de texto) também desfaz.
    h.state_mut().handle_action(Action::PlayTracks { tracks: vec![track("zzzzzzzzzz2")], start: 0, shuffle: false, playlist_id: None });
    wait(&mut h, "fila substituída de novo", |h| queue_len(h) == 1 && h.state().player.view().undo.is_some());
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    wait(&mut h, "Ctrl+Z", |h| queue_len(h) == before.len());
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run_steps(2);
    assert!(has_toast(&h, "Nada para desfazer"), "um nível só");
}

/// Modo Falar: T liga (aviso + 🎤 aceso na barra, volume intacto), o 🎤 desliga;
/// o ⋮ da barra tem o item. Layout da barra com o 🎤 em 900×560 sem sobreposição.
#[test]
fn v20_duck_mode_from_keyboard_bar_and_menu() {
    let mut h = harness(900.0, 560.0);
    h.run_steps(3);
    let volume = h.state().player_ui.volume;
    h.key_press(Key::T);
    h.run_steps(2);
    assert!(h.state().player.engine().ducked());
    assert!(has_toast(&h, "Modo Falar: música a 20%"));
    assert_eq!(h.state().player_ui.volume, volume, "o volume escolhido não muda");
    let problems = audit(&h, "barra com o Modo Falar 900×560", false);
    assert!(problems.is_empty(), "{problems:#?}");
    h.get_by_label("Sair do Modo Falar").click_accesskit();
    h.run_steps(2);
    assert!(!h.state().player.engine().ducked());
    // Porcentagem nova vale com o modo ligado.
    h.state_mut().handle_action(Action::ToggleDuck);
    let mut s = h.state().settings.clone();
    s.duck_percent = 40;
    h.state_mut().handle_dialog(DialogAction::SaveSettings(Box::new(s)));
    h.run_steps(3);
    assert!(h.state().player.engine().ducked(), "continua ligado com a % nova");
    assert_eq!(h.state().store.settings().duck_percent, 40, "a % é preferência salva; o modo, não");
    h.state_mut().handle_action(Action::ToggleDuck);
}

/// Inspetor de áudio: I abre e fecha; parado mostra o estado sem inventar dados;
/// o botão de fechar tem nome em palavras.
#[test]
fn v20_audio_inspector_opens_with_i_and_closes() {
    let mut h = harness(1280.0, 720.0);
    h.run_steps(3);
    h.key_press(Key::I);
    h.run_steps(2);
    h.get_by_label(super::inspector::TITLE);
    h.get_by_label("Parado");
    h.get_by_label("Origem");
    h.get_by_label(super::inspector::CLOSE).click_accesskit();
    h.run_steps(2);
    assert!(h.query_by_label(super::inspector::TITLE).is_none());
    assert!(!h.state().inspector_open);
}

/// Configurações › Áudio: "Saída mono" e o balanço mexem no motor na hora
/// (prévia) e "Cancelar" volta ao salvo; a paleta liga o mono e salva.
#[test]
fn v20_channels_preview_cancel_and_palette() {
    let mut h = harness(1280.0, 720.0);
    h.run_steps(2);
    h.state_mut().handle_action(Action::OpenSettings);
    h.run_steps(3);
    h.get_by_role_and_label(Role::Tab, SettingsTab::Audio.label()).click_accesskit();
    h.run_steps(3);
    // A seção fica abaixo do equalizador (fora da tela): o AccessKit clica mesmo assim.
    h.get_by_label(dialogs::BALANCE);
    h.get_by_label(dialogs::MONO).click_accesskit();
    h.run_steps(2);
    assert!(h.state().player.engine().channels().1, "prévia: mono ligado na hora");
    h.get_by_label("Cancelar").click_accesskit();
    h.run_steps(2);
    assert!(!h.state().player.engine().channels().1, "Cancelar desfaz a prévia");
    assert!(!h.state().settings.mono);

    h.state_mut().handle_action(Action::ToggleMono);
    h.run_steps(2);
    assert!(h.state().settings.mono && h.state().store.settings().mono, "paleta salva");
    // Pela paleta, quem aplica é o controlador (outra thread).
    wait(&mut h, "mono ligado no motor", |h| h.state().player.engine().channels().1);
    h.state_mut().handle_action(Action::ToggleMono);
}

/// Pendência (c) da v1.7.1: "Limpar cache de capas" não roda mais o `DELETE` +
/// `VACUUM` na thread da UI — a ação volta na hora e o resultado chega depois.
#[test]
fn v20_cover_cache_cleanup_runs_off_the_ui_thread() {
    let mut h = harness(1280.0, 720.0);
    h.run_steps(2);
    for i in 0..40 {
        h.state().store.cover_put(&format!("k{i}"), &vec![7u8; 64 * 1024]).unwrap();
    }
    assert!(h.state().store.covers_bytes() > 2_000_000);
    let t0 = Instant::now();
    h.state_mut().handle_dialog(DialogAction::ClearCoverCache);
    assert!(t0.elapsed() < Duration::from_millis(50), "a UI não espera o SQLite");
    assert!(h.state().cleaning, "uma limpeza por vez");
    h.state_mut().handle_dialog(DialogAction::ClearCoverCache); // clique repetido: ignorado
    wait(&mut h, "limpeza terminou", |h| !h.state().cleaning);
    // Só as capas deste teste: com rede, a tela inicial do harness pode gravar uma
    // capa real logo depois da limpeza (corrida vista com a suíte inteira).
    assert!((0..40).all(|i| h.state().store.cover_get(&format!("k{i}")).is_none()), "capas apagadas");
    assert!(h.state().store.covers_bytes() < 1_000_000);
    assert!(has_toast(&h, "Cache de capas limpo"));
}

/// v2.0: Integrações com a música atual ligada (comando + anúncio, situação e
/// "Testar") não sobrepõe nem corta nada em 900×560 e 1280×720.
#[test]
fn v20_now_playing_settings_layout_audit() {
    use crate::nightbot::now_command::NowState;
    use crate::ui::dialogs::Dialog;
    for (w, hgt) in [(900.0, 560.0), (1280.0, 720.0)] {
        let mut h = harness(w, hgt);
        h.run_steps(2);
        h.state_mut().handle_action(Action::OpenNightbotSettings);
        if let Some(Dialog::Settings { draft, nightbot, tab, .. }) = &mut h.state_mut().dialog {
            *tab = SettingsTab::Integrations;
            nightbot.user = Some("MeuCanal".into());
            draft.nightbot_now_command = true;
            draft.nightbot_announce = true;
            nightbot.now.test = Some("Comando !musica: ainda não existe; o app cria na próxima música.".into());
            nightbot.now.command = NowState::NeedsScope("commands");
        }
        h.run_steps(3);
        let problems = audit(&h, &format!("Integrações com a música atual {w}×{hgt}"), false);
        assert!(problems.is_empty(), "{problems:#?}");
    }
}
