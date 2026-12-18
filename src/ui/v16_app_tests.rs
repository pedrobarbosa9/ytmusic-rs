//! v1.6 com o app inteiro (`YtmApp`) headless: F abre/fecha a tela Tocando
//! agora (letra clicável e sincronia gravada no SQLite), Ctrl+K abre a paleta e
//! executa comandos (velocidade, tema Claro), tema Claro/"Seguir tema do
//! Windows", Shift+. muda a velocidade, arquivo WAV solto na janela entra na
//! fila e toca pelo pipeline local, e o aviso "Continuar de onde parou?".
//! Inclui a auditoria de layout (texto cortado/sobreposto) da tela imersiva e
//! do tema Claro em 900×560 e 1280×720.
//!
//! `cargo test v16_ -- --nocapture`

use std::time::Duration;

use eframe::egui::{self, Key, Modifiers};
use egui_kittest::kittest::Queryable;
use egui_kittest::Harness;

use super::layout_tests::{app_harness, audit, Variant};
use super::YtmApp;
use crate::models::{LyricLine, Lyrics};
use crate::ui::actions::Action;
use crate::ui::panel::Load;
use crate::ui::{lyrics_view, now_playing, palette, theme};
use crate::os::UiNotice;

fn harness(w: f32, h: f32) -> Harness<'static, YtmApp> {
    app_harness(Variant { size: [w, h], ppp: 1.0, panel: false, deps_banner: false })
}

fn synced() -> Lyrics {
    let l = |ms, t: &str| LyricLine { start_ms: Some(ms), text: t.into() };
    Lyrics::new(vec![l(1_000, "Primeiro verso"), l(5_000, "Segundo verso"), l(9_000, "Terceiro verso")], "Fonte: teste")
}

fn current_id(h: &Harness<'static, YtmApp>) -> String {
    h.state().player.view().current().map(|t| t.video_id.clone()).expect("fila restaurada")
}

/// Letra sincronizada pronta para a faixa atual (sem rede).
fn seed_lyrics(h: &mut Harness<'static, YtmApp>) {
    let app = h.state_mut();
    app.panel.info = Load::Ready(Default::default());
    app.panel.lyrics = Load::Ready(Some(synced()));
    h.run_steps(2);
}

#[test]
fn v16_f_opens_now_playing_and_sync_offset_is_saved_per_track() {
    let mut h = harness(1280.0, 720.0);
    seed_lyrics(&mut h);
    h.key_press(Key::F);
    h.run_steps(3);
    assert!(h.state().np.open, "F abre a tela Tocando agora");
    h.get_by_label(now_playing::CLOSE);
    h.get_by_label("Terceiro verso");
    // Barra lateral/busca somem; a barra do player fica.
    assert!(h.query_by_label("Buscar").is_none(), "sem barra superior na tela imersiva");
    h.get_by_label(now_playing::COLLAPSE);

    let id = current_id(&h);
    // v2.1.3: tamanho e sincronia num botão só.
    h.get_by_label(lyrics_view::ADJUST).click_accesskit();
    h.run_steps(2);
    h.get_by_label(lyrics_view::SYNC_LATER).click_accesskit();
    h.run_steps(2);
    h.get_by_label(lyrics_view::SYNC_LATER).click_accesskit();
    h.run_steps(2);
    assert_eq!(h.state().lyrics_offset, (Some(id.clone()), 1_000));
    assert_eq!(h.state().store.lyrics_offset(&id), 1_000, "gravado por video_id no SQLite");
    h.get_by_label("Sincronia: +1,0 s");
    h.get_by_label(lyrics_view::SYNC_RESET).click_accesskit();
    h.run_steps(2);
    assert_eq!(h.state().store.lyrics_offset(&id), 0);

    // Clique num verso com o player parado: o pedido de seek sai (o motor parado o ignora).
    h.get_by_label("Segundo verso").click_accesskit();
    h.run_steps(2);

    // Esc fecha os ajustes, depois a tela; F de novo abre; o ⌃ da barra alterna.
    h.key_press(Key::Escape);
    h.run_steps(2);
    assert!(h.state().np.open && h.query_by_label(lyrics_view::SYNC_LATER).is_none(), "o 1º Esc fecha só os ajustes");
    h.key_press(Key::Escape);
    h.run_steps(2);
    assert!(!h.state().np.open, "Esc fecha");
    h.get_by_label(now_playing::OPEN).click_accesskit();
    h.run_steps(2);
    assert!(h.state().np.open, "⌃ da barra do player abre");
    h.state_mut().handle_action(Action::NowPlaying(Some(false)));
    h.run_steps(1);
}

#[test]
fn v16_ctrl_k_palette_runs_speed_and_theme_commands() {
    let mut h = harness(1280.0, 720.0);
    h.key_press_modifiers(Modifiers::COMMAND, Key::K);
    h.run_steps(3);
    assert!(h.state().palette.open, "Ctrl+K abre a paleta");
    h.get_by_label(palette::TITLE);
    h.event(egui::Event::Text("velocidade 1,25".into()));
    h.run_steps(2);
    h.key_press(Key::Enter);
    h.run_steps(2);
    assert!(!h.state().palette.open);
    assert!((h.state().player.engine().speed() - 1.25).abs() < 1e-6, "velocidade aplicada no motor");
    let dur = h.state().player.view().current().and_then(|t| t.duration).unwrap_or_default();
    let fmt = crate::models::fmt_duration;
    h.get_by_label(&format!("{} / {}  •  1,25×", fmt(Duration::from_secs(42)), fmt(dur)));

    // Tema Claro pela paleta: salvo e aplicado (estilo claro do egui).
    h.key_press_modifiers(Modifiers::COMMAND, Key::K);
    h.run_steps(2);
    h.event(egui::Event::Text("tema claro".into()));
    h.run_steps(2);
    h.key_press(Key::Enter);
    h.run_steps(3);
    assert_eq!(h.state().settings.theme, theme::LIGHT_THEME);
    let v = h.state().ctx.global_style().visuals.clone();
    assert_eq!(v.panel_fill, egui::Color32::WHITE);
    assert!(!v.dark_mode);
    h.state_mut().handle_action(Action::SetTheme(theme::DEFAULT_THEME.into()));
    h.state_mut().handle_action(Action::SetSpeed(1.0));
    h.run_steps(2);
}

#[test]
fn v16_shift_period_and_comma_step_the_speed() {
    let mut h = harness(1280.0, 720.0);
    let key = |h: &mut Harness<'static, YtmApp>, k: Key| {
        h.event(egui::Event::Key { key: k, physical_key: Some(k), pressed: true, repeat: false, modifiers: Modifiers::SHIFT });
        h.event(egui::Event::Key { key: k, physical_key: Some(k), pressed: false, repeat: false, modifiers: Modifiers::SHIFT });
        h.run_steps(2);
    };
    key(&mut h, Key::Period);
    assert!((h.state().player.engine().speed() - 1.25).abs() < 1e-6);
    key(&mut h, Key::Period);
    key(&mut h, Key::Comma);
    key(&mut h, Key::Comma);
    key(&mut h, Key::Comma);
    assert!((h.state().player.engine().speed() - 0.75).abs() < 1e-6);
    h.state_mut().handle_action(Action::SetSpeed(1.0));
}

#[test]
fn v16_light_theme_follows_windows_and_passes_layout_audit() {
    let mut problems = Vec::new();
    for size in [[900.0, 560.0], [1280.0, 720.0]] {
        let mut h = app_harness(Variant { size, ppp: 1.0, panel: true, deps_banner: false });
        // Escolhido: Meia-Noite; seguindo o Windows.
        h.state_mut().system_light = false;
        h.state_mut().handle_action(Action::SetTheme("midnight".into()));
        h.state_mut().handle_action(Action::FollowSystemTheme(true));
        h.run_steps(2);
        assert_eq!(h.state().ctx.global_style().visuals.panel_fill, theme::presets()[2].2.bg, "Windows escuro = o escolhido");
        // O Windows mudou para claro (aviso da thread `ytm-os`).
        let ctx = h.state().ctx.clone();
        h.state_mut().on_notice(&ctx, UiNotice::SystemTheme(true));
        h.run_steps(3);
        let v = h.state().ctx.global_style().visuals.clone();
        assert_eq!(v.panel_fill, egui::Color32::WHITE, "Windows claro = tema Claro");
        problems.extend(audit(&h, &format!("tema claro {size:?}"), false));
        seed_lyrics(&mut h);
        h.state_mut().handle_action(Action::NowPlaying(Some(true)));
        h.run_steps(3);
        problems.extend(audit(&h, &format!("tocando agora claro {size:?}"), false));
        h.state_mut().on_notice(&ctx, UiNotice::SystemTheme(false));
        h.run_steps(2);
        assert_eq!(h.state().ctx.global_style().visuals.panel_fill, theme::presets()[2].2.bg, "voltou ao escuro escolhido");
        problems.extend(audit(&h, &format!("tocando agora escuro {size:?}"), false));
        h.state_mut().handle_action(Action::FollowSystemTheme(false));
        h.state_mut().handle_action(Action::SetTheme(theme::DEFAULT_THEME.into()));
        h.run_steps(1);
    }
    assert!(problems.is_empty(), "problemas de layout:\n{}", problems.join("\n"));
}

#[test]
fn v16_dropped_wav_enters_queue_and_plays_from_disk() {
    let mut h = harness(1280.0, 720.0);
    let dir = std::env::temp_dir().join(format!("ytm-v16-drop-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let wav = dir.join("Gravação Local.wav");
    std::fs::write(&wav, crate::audio::local::tests::wav_bytes(44_100, 3.0, "Gravação de casa", "Eu")).unwrap();
    std::fs::write(dir.join("notas.txt"), "x").unwrap();
    let before = h.state().player.view().queue.len();
    h.state_mut().handle_action(Action::AddLocalFiles(vec![dir.clone()]));
    let mut queued = false;
    for _ in 0..200 {
        h.run_steps(1);
        let v = h.state().player.view();
        queued = v.queue.items.iter().any(|t| t.local_path.is_some());
        if queued && v.current().is_some_and(|t| t.is_local()) && !v.loading {
            break;
        }
        drop(v);
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(queued, "arquivo da pasta entrou na fila");
    h.run_steps(2);
    let (len, current) = {
        let v = h.state().player.view();
        (v.queue.len(), v.current().cloned())
    };
    assert_eq!(len, before + 1, "só o WAV (o .txt é ignorado)");
    let cur = current.expect("faixa atual");
    assert!(cur.is_local(), "player parado: o arquivo solto começa a tocar");
    assert_eq!(cur.title, "Gravação de casa", "etiqueta RIFF INFO");
    assert!(h.state().player.view().local, "tocou do disco (MediaSource::File), sem rede");
    assert!(h.state().player.view().error.is_none(), "{:?}", h.state().player.view().error);
    // Nada de "next"/like para arquivo do PC.
    assert!(matches!(h.state().panel.info, Load::Ready(_)));
    h.get_by_label(crate::ui::player_bar::SOURCE_LOCAL);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn v16_resume_banner_offers_long_track_position() {
    let mut h = harness(1280.0, 720.0);
    let id = current_id(&h);
    h.state_mut().resume_offer = Some((id, Duration::from_secs(62 * 60 + 13)));
    h.run_steps(2);
    h.get_by_label(&super::resume_text(Duration::from_secs(62 * 60 + 13)));
    assert!(super::resume_text(Duration::from_secs(3733)).contains("1:02:13"));
    h.get_by_label(super::RESUME_BUTTON).click_accesskit();
    h.run_steps(2);
    assert!(h.state().resume_offer.is_none(), "Retomar consome o aviso");
    assert!(h.query_by_label(super::RESUME_BUTTON).is_none());
}

#[test]
fn v16_now_playing_layout_audit() {
    let mut problems = Vec::new();
    for (size, ppp) in [([900.0, 560.0], 1.0), ([1280.0, 720.0], 1.0), ([1920.0, 1080.0], 1.0), ([1280.0, 720.0], 1.5)] {
        let mut h = app_harness(Variant { size, ppp, panel: false, deps_banner: false });
        seed_lyrics(&mut h);
        h.state_mut().handle_action(Action::NowPlaying(Some(true)));
        h.state_mut().settings.visualizer = true;
        h.run_steps(3);
        problems.extend(audit(&h, &format!("tocando agora {size:?} @{ppp}"), false));
        h.state_mut().handle_action(Action::OpenCommandPalette);
        h.run_steps(3);
        problems.extend(audit(&h, &format!("paleta {size:?} @{ppp}"), false));
    }
    assert!(problems.is_empty(), "problemas de layout:\n{}", problems.join("\n"));
}
