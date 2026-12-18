//! v2.1.1: custo de um quadro da interface (CPU, sem GPU) com filas e listas de vários
//! tamanhos — o que o usuário sente ao rolar, mexer o mouse e digitar.
//!
//! `cargo test --release live_frame_cost -- --ignored --nocapture --test-threads=1`

use std::time::{Duration, Instant};

use eframe::egui::{self, pos2, vec2};

use super::layout_tests::{app_harness, Variant};
use super::{Content, Route, YtmApp};
use crate::audio::controller::PlayerCmd;
use crate::models::{BrowseTarget, Page, PageKind, SavedPlayer, Track};

fn track(i: usize) -> Track {
    Track {
        video_id: format!("v{i:010}"),
        title: format!("Faixa número {i} com um título de tamanho comum"),
        artist: "Artista Convidado & Orquestra".into(),
        album: Some("Um Álbum Qualquer (Edição de Luxo)".into()),
        duration: Some(Duration::from_secs(200 + i as u64 % 90)),
        thumbnail: None,
        ..Default::default()
    }
}

type App = egui_kittest::Harness<'static, YtmApp>;

/// Mediana e p95 (µs) de `n` quadros, com o mouse andando (todo quadro é redesenhado).
fn cost(h: &mut App, n: usize, mut each: impl FnMut(&mut App, usize)) -> (f64, f64) {
    h.run_steps(10);
    let mut t: Vec<f64> = (0..n)
        .map(|i| {
            h.event(egui::Event::PointerMoved(pos2(500.0 + (i % 40) as f32, 400.0)));
            each(h, i);
            let t0 = Instant::now();
            h.step();
            t0.elapsed().as_secs_f64() * 1e6
        })
        .collect();
    t.sort_by(f64::total_cmp);
    (t[n / 2], t[n * 95 / 100])
}

#[test]
#[ignore = "medição: rode em release"]
fn live_frame_cost() {
    for (n, panel) in [(50, false), (50, true), (1000, false), (1000, true), (5000, false), (5000, true)] {
        let mut h = app_harness(Variant { size: [1600.0, 900.0], ppp: 1.0, panel, deps_banner: false });
        h.state_mut().persist = false;
        let saved = SavedPlayer { tracks: (0..n).map(track).collect(), index: Some(0), volume: 0.0, ..Default::default() };
        h.state().player.send(PlayerCmd::Restore(Box::new(saved)));
        while h.state().player.view().queue.len() != n {
            std::thread::sleep(Duration::from_millis(5));
        }
        let (m, p95) = cost(&mut h, 200, |_, _| {});
        println!("fila de {n:>4}, painel A seguir {}: {m:>7.0} µs (p95 {p95:.0})", if panel { "aberto " } else { "fechado" });
    }
    for n in [100usize, 1000, 5000] {
        let mut h = app_harness(Variant { size: [1600.0, 900.0], ppp: 1.0, panel: false, deps_banner: false });
        h.state_mut().persist = false;
        {
            let app = h.state_mut();
            app.nav.push(Route::Browse(BrowseTarget::new("VLPLteste")));
            let st = app.nav.current_mut();
            st.suspend();
            let mut page = Page::empty(PageKind::Playlist);
            page.title = Some("Lista".into());
            page.tracks = (0..n).map(track).collect();
            st.content = Some(Content::Page(Box::new(page)));
            st.loading = false;
        }
        let (m, p95) = cost(&mut h, 200, |h, _| {
            h.event(egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: vec2(0.0, -120.0),
                phase: egui::TouchPhase::Move,
                modifiers: Default::default(),
                source: egui::MouseWheelSource::Unknown,
            });
        });
        println!("lista de {n:>4} faixas rolando: {m:>7.0} µs (p95 {p95:.0})");
    }
}
