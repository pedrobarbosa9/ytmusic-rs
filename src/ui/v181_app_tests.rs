//! v1.8.1 com o app inteiro (`YtmApp`) headless: troca janela completa ↔
//! mini-player a partir da janela maximizada (comandos de viewport na ordem certa),
//! o mini-player reorganizado em vários tamanhos × escalas do Windows × temas
//! (auditoria de layout + nomes acessíveis), o tempo que só aparece quando cabe,
//! o botão principal da barra e o rótulo em negrito da tela ativa na barra lateral.
//!
//! `cargo test v181_ -- --nocapture`

use eframe::egui::{self, ViewportCommand as Cmd, ViewportId};
use egui_kittest::kittest::Queryable;
use egui_kittest::Harness;

use super::layout_tests::{app_harness, audit, Variant};
use super::YtmApp;
use crate::os::window::{FULL_DEFAULT, MINI_SIZE};
use crate::ui::actions::Action;
use crate::ui::theme;

fn harness(w: f32, h: f32, ppp: f32) -> Harness<'static, YtmApp> {
    app_harness(Variant { size: [w, h], ppp, panel: false, deps_banner: false })
}

fn set_maximized(h: &mut Harness<'static, YtmApp>, on: bool) {
    h.input_mut().viewports.entry(ViewportId::ROOT).or_default().maximized = Some(on);
}

fn commands(h: &Harness<'static, YtmApp>) -> Vec<Cmd> {
    h.output().viewport_output.get(&ViewportId::ROOT).map(|v| v.commands.clone()).unwrap_or_default()
}

/// Causa-raiz do desalinhamento: com a janela maximizada, o mini-player só
/// mudava o tamanho (a janela continuava maximizada). Agora restaura primeiro e,
/// na volta, maximiza de novo por último.
#[test]
fn v181_mini_from_maximized_restores_first_and_comes_back_maximized() {
    let mut h = harness(1280.0, 720.0, 1.0);
    set_maximized(&mut h, true);
    h.run_steps(1);
    h.state_mut().handle_action(Action::ToggleMini);
    h.step();
    let ida = commands(&h);
    assert_eq!(ida.first(), Some(&Cmd::Maximized(false)), "restaura antes de redimensionar: {ida:?}");
    let size = ida.iter().position(|c| *c == Cmd::InnerSize(MINI_SIZE.into())).expect("tamanho do mini");
    assert!(size > 0);
    assert!(h.state().mini.is_some());
    // O Windows restaurou; a volta usa o tamanho padrão (o maximizado era a tela
    // inteira) e maximiza de novo, por último.
    set_maximized(&mut h, false);
    h.run_steps(2);
    h.state_mut().handle_action(Action::ToggleMini);
    h.step();
    let volta = commands(&h);
    assert!(!volta.contains(&Cmd::Maximized(false)), "não estava maximizada: {volta:?}");
    assert!(volta.contains(&Cmd::InnerSize(FULL_DEFAULT.into())), "{volta:?}");
    assert_eq!(volta.last(), Some(&Cmd::Maximized(true)), "volta maximizada: {volta:?}");
    assert!(h.state().mini.is_none());

    // Janela normal: nenhum comando de maximizar nos dois sentidos (como na v1.8.0).
    h.run_steps(2);
    h.state_mut().handle_action(Action::ToggleMini);
    h.step();
    let ida = commands(&h);
    assert!(!ida.iter().any(|c| matches!(c, Cmd::Maximized(_))), "{ida:?}");
    h.run_steps(2);
    h.state_mut().handle_action(Action::ToggleMini);
    h.step();
    assert!(!commands(&h).iter().any(|c| matches!(c, Cmd::Maximized(_))));
}

fn mini(w: f32, hgt: f32, ppp: f32) -> Harness<'static, YtmApp> {
    let mut h = harness(w, hgt, ppp);
    h.state_mut().mini = Some(None);
    h.run_steps(3);
    h
}

fn labels(h: &Harness<'static, YtmApp>) -> Vec<String> {
    let mut v = Vec::new();
    super::layout_tests::collect_controls(h.root(), &mut v);
    v.into_iter().map(|(_, n)| n).collect()
}

/// Mini-player redimensionado (mínimo, padrão, largo e baixo, alto) nas escalas
/// de 100% a 200% e nos 5 temas: nada cortado, sobreposto ou fora da janela; os
/// controles mantêm nomes acessíveis.
#[test]
fn v181_mini_player_sizes_scales_and_themes() {
    let mut problems = Vec::new();
    for [w, hgt] in [[320.0, 112.0], [420.0, 132.0], [600.0, 112.0], [420.0, 220.0]] {
        for ppp in [1.0, 1.25, 1.5, 1.75, 2.0] {
            let h = mini(w, hgt, ppp);
            problems.extend(audit(&h, &format!("mini {w}x{hgt} @{ppp}x"), true));
            let names = labels(&h);
            for n in ["Anterior", "Reproduzir", "Próxima", "Sempre no topo", "Janela completa", "Posição"] {
                assert!(names.iter().any(|x| x == n), "mini {w}x{hgt} @{ppp}x: falta {n:?} em {names:?}");
            }
        }
    }
    for (i, (id, _, p)) in theme::presets().into_iter().enumerate() {
        let mut h = mini(420.0, 132.0, 1.0);
        theme::apply(&h.state().ctx, p);
        h.run_steps(3);
        problems.extend(audit(&h, &format!("mini tema {i} {id}"), true));
    }
    theme::apply(&egui::Context::default(), theme::Palette::DEFAULT);
    println!("{} problema(s)", problems.len());
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// O tempo ("0:42 / 3:45") aparece à direita dos controles quando cabe e some
/// no mínimo (320 px), sem apertar os botões; o álbum só com altura sobrando.
#[test]
fn v181_mini_time_only_when_it_fits() {
    let has_time = |h: &Harness<'static, YtmApp>| h.query_by_label_contains("Tempo: ").is_some();
    assert!(has_time(&mini(420.0, 132.0, 1.0)), "tamanho padrão mostra o tempo");
    assert!(has_time(&mini(600.0, 112.0, 1.0)));
    assert!(!has_time(&mini(320.0, 112.0, 1.0)), "no mínimo não cabe");
}

/// Barra do player: Reproduzir/Pausar em destaque com nome acessível; barra
/// lateral: a tela ativa (Início) com o rótulo em negrito.
#[test]
fn v181_bar_play_button_and_bold_active_nav() {
    let h = harness(1280.0, 720.0, 1.0);
    let names = labels(&h);
    assert!(names.iter().any(|n| n == "Reproduzir"), "{names:?}");
    let mut found = None;
    for cs in &h.output().shapes {
        find_text(&cs.shape, "Início", &mut found);
    }
    let family = found.expect("rótulo Início desenhado");
    assert_eq!(family, theme::bold(), "tela ativa em negrito");
    let mut other = None;
    for cs in &h.output().shapes {
        find_text(&cs.shape, "Explorar", &mut other);
    }
    assert_eq!(other.expect("rótulo Explorar"), egui::FontFamily::Proportional, "as outras seguem normais");
}

fn find_text(shape: &egui::Shape, text: &str, out: &mut Option<egui::FontFamily>) {
    match shape {
        egui::Shape::Text(t) if t.galley.text() == text => {
            *out = t.galley.job.sections.first().map(|s| s.format.font_id.family.clone());
        }
        egui::Shape::Vec(v) => v.iter().for_each(|s| find_text(s, text, out)),
        _ => {}
    }
}
