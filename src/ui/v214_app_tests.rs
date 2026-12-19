//! v2.1.4: busca do clipe oficial no app inteiro. Nada em Música; em Vídeo, uma busca por
//! faixa, derrubada por trocar de faixa, voltar para Música ou sair da tela; resposta
//! atrasada descartada; falha de rede não vira "sem clipe".
//!
//! `cargo test v214_`

use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{self, Rect};
use egui_kittest::kittest::{NodeT, Queryable};
use egui_kittest::Harness;
use tokio::sync::Semaphore;

use super::layout_tests::{app_harness, audit, Variant};
use super::YtmApp;
use crate::api::clip::tests::Fake;
use crate::api::clip::{Answer, Badge, Candidate, Upload, RULES};
use crate::audio::controller::PlayerCmd;
use crate::models::{ArtistRef, Counterpart, SavedPlayer, Settings, Track};
use crate::ui::actions::Action;
use crate::ui::clip_hunt::State;
use crate::ui::now_playing::{self, SHOW_SONG, SHOW_VIDEO};
use crate::ui::panel::{Load, PanelTab};
use crate::ui::queue::SAVE_QUEUE;
use crate::video::tests::Demo;
use crate::video::Phase;

pub(super) type App = Harness<'static, YtmApp>;

pub(super) const ONE: &str = "ooooooooo01";
pub(super) const TWO: &str = "ttttttttt02";
const LINKED: &str = "lllllllll03";
pub(super) const CLIP_ONE: &str = "ccccccccc01";
const CLIP_LINKED: &str = "ccccccccc03";
const UPLOADED: &str = "vvvvvvvvv04";

pub(super) fn track(id: &str, is_video: bool) -> Track {
    let by = vec![ArtistRef { name: "Artista".into(), id: Some("UCartista".into()) }];
    Track { video_id: id.into(), title: format!("Faixa {id}"), artist: "Artista".into(), artists: by, is_video, duration: Some(Duration::from_secs(8)), ..Default::default() }
}

/// O clipe oficial de `song` no catálogo de mentira.
fn offer(f: &Fake, song: &str, clip: &str) {
    offer_lasting(f, song, clip, 9);
}

pub(super) fn offer_lasting(f: &Fake, song: &str, clip: &str, secs: u64) {
    let title = format!("Faixa {song}");
    let by = track(song, false).artists;
    let c = Candidate { video_id: clip.into(), title: title.clone(), artists: by, duration: Some(Duration::from_secs(secs)), thumbnail: None, omv: true };
    f.add(c, Upload { title: format!("Artista - {title} (Clipe Oficial)"), channel: "Artista".into(), badge: Badge::Artist });
}

/// Fila: música 1, música 2, música com clipe vinculado, vídeo avulso. Tela Tocando agora aberta.
fn start(fake: &Arc<Fake>) -> (App, Demo) {
    let mut h = app_harness(Variant { size: [1280.0, 720.0], ppp: 1.0, panel: false, deps_banner: false });
    let demo = Demo::new(&[CLIP_ONE, CLIP_LINKED, UPLOADED]);
    let app = h.state_mut();
    app.persist = false;
    app.store = Arc::new(crate::cache::store::Store::in_memory(1).unwrap());
    app.settings = Settings::default();
    app.video = demo.video(app.handle.clone());
    app.clip_source = Some(fake.clone());
    let linked = Track { counterpart: Some(Box::new(Counterpart { track: track(CLIP_LINKED, true), segments: Vec::new() })), ..track(LINKED, false) };
    let tracks = vec![track(ONE, false), track(TWO, false), linked, track(UPLOADED, true)];
    app.player.send(PlayerCmd::Restore(Box::new(SavedPlayer { tracks, index: Some(0), ..Default::default() })));
    until(&mut h, "fila", |a| a.panel.video_id.as_deref() == Some(ONE));
    h.state_mut().handle_action(Action::NowPlaying(Some(true)));
    settle(&mut h);
    (h, demo)
}

pub(super) fn until(h: &mut App, what: &str, f: impl Fn(&YtmApp) -> bool) {
    let t = Instant::now();
    while !f(h.state()) {
        assert!(t.elapsed() < Duration::from_secs(10), "não aconteceu: {what} (busca: {:?}, vídeo: {:?})", h.state().clip_hunt.state(), h.state().video.phase());
        std::thread::sleep(Duration::from_millis(5));
        h.run_steps(1);
    }
}

/// O `next` da faixa chegou, sem clipe.
pub(super) fn settle(h: &mut App) {
    h.state_mut().panel.info = Load::Ready(Default::default());
    h.run_steps(3);
}

pub(super) fn go_to(h: &mut App, index: usize, id: &'static str) {
    h.state().player.view().queue.index = Some(index);
    until(h, "faixa", move |a| a.panel.video_id.as_deref() == Some(id));
    settle(h);
}

pub(super) fn playing(h: &App) -> String {
    h.state().player.view().current().map(|t| t.video_id.clone()).unwrap_or_default()
}

pub(super) fn gate(f: &Fake) -> Arc<Semaphore> {
    let g = Arc::new(Semaphore::new(0));
    *f.gate.lock().unwrap() = Some(g.clone());
    g
}

/// Deixa uma resposta que não devia existir chegar, se existir.
pub(super) fn let_it_land(h: &mut App) {
    for _ in 0..12 {
        std::thread::sleep(Duration::from_millis(10));
        h.run_steps(1);
    }
}

pub(super) fn selected(h: &App, label: &str) -> bool {
    h.get_by_label(label).accesskit_node().toggled() == Some(egui::accesskit::Toggled::True)
}

/// Em Música nada é buscado, em tela nenhuma, com faixa nenhuma: nem pedido, nem leitura do
/// que estava guardado. "Vídeo" fica clicável.
#[test]
fn v214_music_mode_never_searches() {
    let fake = Arc::new(Fake::default());
    offer(&fake, ONE, CLIP_ONE);
    let (mut h, demo) = start(&fake);
    h.state().store.clip_put(TWO, RULES, Some(&track(CLIP_ONE, true)));
    for place in ["tela", "painel", "fechado"] {
        let app = h.state_mut();
        app.handle_action(Action::NowPlaying(Some(place == "tela")));
        app.panel.open = place == "painel";
        app.panel.tab = PanelTab::Queue;
        for (i, id) in [(0, ONE), (1, TWO), (2, LINKED), (3, UPLOADED), (0, ONE)] {
            go_to(&mut h, i, id);
            let_it_land(&mut h);
            assert_eq!(h.state().clip_hunt.state(), State::Idle, "{place}: {id}");
            assert_eq!(playing(&h), id, "{place}: nada troca sozinho");
            if place != "fechado" {
                assert!(selected(&h, SHOW_SONG) && !h.get_by_label(SHOW_VIDEO).accesskit_node().is_disabled(), "{place}: {id}");
            }
        }
    }
    assert_eq!(fake.calls(), (0, 0, 0));
    assert_eq!((h.state().video.started(), demo.traffic()), (0, (0, 0)));
}

/// Clique em Vídeo: procura, mostra que está procurando, e a faixa vira o clipe; Música volta
/// à faixa. Na segunda vez o clipe já está na faixa e nada é buscado.
#[test]
fn v214_video_finds_the_clip_and_music_goes_back() {
    let fake = Arc::new(Fake::default());
    offer(&fake, ONE, CLIP_ONE);
    let g = gate(&fake);
    let (mut h, _demo) = start(&fake);
    h.get_by_label(SHOW_VIDEO).click_accesskit();
    h.run_steps(3);
    assert_eq!((h.state().clip_hunt.state(), playing(&h).as_str()), (State::Searching, ONE), "a música segue enquanto procura");
    assert!(selected(&h, SHOW_VIDEO) && !selected(&h, SHOW_SONG));
    h.get_by_label(now_playing::CLIP_SEARCHING);
    let_it_land(&mut h);
    assert_eq!(fake.calls(), (1, 0, 0), "uma busca só, não uma por quadro");
    g.add_permits(1);
    until(&mut h, "clipe", |a| a.player.view().current().is_some_and(|t| t.video_id == CLIP_ONE && t.is_video));
    until(&mut h, "quadro", |a| a.video.phase() == Phase::Playing);
    h.run_steps(2);
    assert!(h.query_by_label(now_playing::CLIP_SEARCHING).is_none());
    assert_eq!(fake.calls(), (1, 1, 1), "busca, conferência e áudio pronto antes da troca");
    assert_eq!(h.state().store.clip_get(ONE, RULES).flatten().map(|t| t.video_id).as_deref(), Some(CLIP_ONE));

    h.get_by_label(SHOW_SONG).click_accesskit();
    h.run_steps(1);
    until(&mut h, "música de volta", |a| a.player.view().current().is_some_and(|t| t.video_id == ONE));
    h.run_steps(3);
    assert!(selected(&h, SHOW_SONG) && h.state().video.phase() == Phase::Off);
    h.get_by_label(SHOW_VIDEO).click_accesskit();
    h.run_steps(1);
    until(&mut h, "clipe de novo", |a| a.player.view().current().is_some_and(|t| t.video_id == CLIP_ONE));
    assert_eq!(fake.calls(), (1, 1, 1));
}

/// Trocar de faixa, voltar para Música, fechar a tela ou ir para o mini-player com a busca no
/// ar: a resposta atrasada não troca nada, nem na faixa seguinte nem ao voltar.
#[test]
fn v214_late_answers_are_dropped() {
    for why in ["outra faixa", "Música", "tela fechada", "mini-player", "modo vídeo desligado"] {
        let fake = Arc::new(Fake::default());
        offer(&fake, ONE, CLIP_ONE);
        let g = gate(&fake);
        let (mut h, demo) = start(&fake);
        h.get_by_label(SHOW_VIDEO).click_accesskit();
        h.run_steps(3);
        assert_eq!(h.state().clip_hunt.state(), State::Searching, "{why}");
        let now = match why {
            "outra faixa" => {
                h.state_mut().handle_action(Action::ShowVideo(false));
                go_to(&mut h, 1, TWO);
                TWO
            }
            "Música" => {
                h.get_by_label(SHOW_SONG).click_accesskit();
                ONE
            }
            "tela fechada" => {
                h.state_mut().handle_action(Action::NowPlaying(Some(false)));
                ONE
            }
            "mini-player" => {
                h.state_mut().handle_action(Action::ToggleMini);
                ONE
            }
            _ => {
                h.state_mut().update_settings(|s| s.video_enabled = false);
                ONE
            }
        };
        h.run_steps(2);
        assert_eq!(h.state().clip_hunt.state(), State::Idle, "{why}");
        g.add_permits(8);
        let_it_land(&mut h);
        assert_eq!(playing(&h), now, "{why}: a faixa é a mesma");
        assert!(h.state().player.view().queue.items[..2].iter().all(|t| t.counterpart.is_none()), "{why}: nenhum clipe grudou numa faixa");
        assert_eq!(h.state().store.clip_get(ONE, RULES), None, "{why}: a busca derrubada não grava nada");
        assert_eq!((fake.calls(), demo.traffic()), ((1, 0, 0), (0, 0)), "{why}");
    }
}

/// Mesmo a mensagem que já estava na fila do app (chegou no mesmo quadro da troca) é
/// descartada, e o player confere de novo: o clipe de uma faixa nunca entra em outra.
#[test]
fn v214_stale_message_never_touches_the_next_track() {
    let fake = Arc::new(Fake::default());
    let (mut h, _demo) = start(&fake);
    gate(&fake);
    h.state_mut().handle_action(Action::ShowVideo(true));
    h.run_steps(2);
    let old = h.state_mut().clip_hunt.start(false);
    h.state().player.view().queue.index = Some(1);
    // A faixa já mudou e nenhum quadro passou: a resposta da 1ª chega agora.
    h.state_mut().on_clip(old, Ok(Answer::Clip(Box::new(track(CLIP_ONE, true)))));
    let_it_land(&mut h);
    assert_eq!(playing(&h), TWO);
    // Número de uma busca anterior.
    let new = h.state_mut().clip_hunt.start(false);
    assert!(new > old);
    h.state_mut().on_clip(old, Ok(Answer::Clip(Box::new(track(CLIP_ONE, true)))));
    assert_eq!(h.state().clip_hunt.state(), State::Searching, "a busca em curso continua valendo");
    // Direto no player: pedido para a faixa 1 com a 2 tocando só anota o vínculo.
    let cp = Box::new(Counterpart { track: track(CLIP_ONE, true), segments: Vec::new() });
    h.state().player.send(PlayerCmd::SetCounterpart { video_id: ONE.into(), counterpart: cp, switch: true });
    until(&mut h, "vínculo", |a| a.player.view().queue.items[0].counterpart.is_some());
    let_it_land(&mut h);
    assert_eq!(playing(&h), TWO);
    assert_eq!(h.state().player.view().queue.items[0].video_id, ONE, "a faixa 1 também não virou clipe");
}

/// Em Vídeo, cada música nova é procurada uma vez: sem clipe fica a capa com o motivo e o
/// modo continua escolhido; com clipe vinculado pelo YouTube, troca sem busca nenhuma.
#[test]
fn v214_video_mode_follows_the_queue() {
    let fake = Arc::new(Fake::default());
    offer(&fake, ONE, CLIP_ONE);
    let (mut h, _demo) = start(&fake);
    go_to(&mut h, 1, TWO);
    h.get_by_label(SHOW_VIDEO).click_accesskit();
    h.run_steps(1);
    until(&mut h, "sem clipe", |a| a.clip_hunt.state() == State::NotFound);
    h.run_steps(2);
    h.get_by_label(now_playing::CLIP_NOT_FOUND);
    assert!(selected(&h, SHOW_VIDEO) && h.state().show_video && h.state().video.phase() == Phase::Off);
    assert_eq!((fake.calls(), playing(&h).as_str()), ((1, 0, 0), TWO));
    assert_eq!(h.state().store.clip_get(TWO, RULES), Some(None));
    let_it_land(&mut h);
    assert_eq!(fake.calls(), (1, 0, 0), "não insiste");

    // A próxima ainda sem resposta do `next`: espera por ela antes de buscar.
    h.state().player.view().queue.index = Some(0);
    h.run_steps(1);
    assert!(h.state().panel.video_id.as_deref() == Some(ONE) && matches!(h.state().panel.info, Load::Loading));
    assert_eq!((fake.calls(), h.state().clip_hunt.state()), ((1, 0, 0), State::Idle));
    assert!(selected(&h, SHOW_VIDEO), "o seletor não pisca para Música entre as faixas");
    settle(&mut h);
    until(&mut h, "clipe da 1", |a| a.player.view().current().is_some_and(|t| t.video_id == CLIP_ONE));
    assert_eq!(fake.calls(), (2, 1, 1));

    // Vinculada pelo YouTube: só prepara e troca.
    h.state().player.view().queue.index = Some(2);
    until(&mut h, "clipe vinculado", |a| a.player.view().current().is_some_and(|t| t.video_id == CLIP_LINKED));
    assert_eq!((fake.calls(), fake.prepared.lock().unwrap().last().map(String::as_str)), ((2, 1, 2), Some(CLIP_LINKED)));

    // Voltar à 2: "sem clipe" já guardado, sem outra busca. Música sai do modo.
    go_to(&mut h, 1, TWO);
    until(&mut h, "sem clipe", |a| a.clip_hunt.state() == State::NotFound);
    assert_eq!(fake.calls(), (2, 1, 2));
    h.run_steps(1);
    h.get_by_label(SHOW_SONG).click_accesskit();
    h.run_steps(3);
    assert!(!h.state().show_video && h.query_by_label(now_playing::CLIP_NOT_FOUND).is_none());
    assert!(h.get_by_label(SHOW_VIDEO).accesskit_node().is_disabled(), "nesta faixa já se sabe que não há");
    // Cada clipe da fila volta à própria música, não só o último aberto.
    h.state().player.view().queue.index = Some(0);
    until(&mut h, "clipe da 1", |a| a.panel.video_id.as_deref() == Some(CLIP_ONE));
    h.state_mut().handle_action(Action::ShowVideo(true));
    h.state_mut().handle_action(Action::ShowVideo(false));
    until(&mut h, "música 1", |a| a.player.view().current().is_some_and(|t| t.video_id == ONE));
}

/// Sessão restaurada (motor parado): a faixa vira o clipe sem começar a tocar, e a área fica
/// com a capa, sem thread, pedido de vídeo nem repintura contínua, até o play.
#[test]
fn v214_stopped_session_waits_for_play() {
    let fake = Arc::new(Fake::default());
    offer(&fake, ONE, CLIP_ONE);
    let (mut h, demo) = start(&fake);
    let app = h.state_mut();
    app.video = demo.stopped(app.handle.clone());
    h.get_by_label(SHOW_VIDEO).click_accesskit();
    h.run_steps(1);
    until(&mut h, "clipe", |a| a.player.view().current().is_some_and(|t| t.video_id == CLIP_ONE));
    let_it_land(&mut h);
    assert!(h.state().player.view().error.is_none() && !h.state().player.view().loading, "não tentou tocar");
    assert_eq!((h.state().video.started(), h.state().video.phase(), demo.traffic()), (0, Phase::Off, (0, 0)));
    h.get_by_label("Vídeo da música");
    // Nada animado na área: com o resto da tela pronto, a janela para de pedir quadros.
    h.state_mut().panel.lyrics = Load::Ready(None);
    settle(&mut h);
    h.run_steps(20);
    let causes: Vec<String> = h.ctx.repaint_causes().iter().map(ToString::to_string).collect();
    let delay = h.output().viewport_output.values().map(|v| v.repaint_delay).min().unwrap();
    assert!(delay >= Duration::from_millis(100), "repintando sem parar: {delay:?} por {causes:?}");
}

/// HTTP 429, 403 e queda de rede: aviso próprio, nada guardado, a música segue e outro clique
/// em Vídeo tenta de novo. Nada de tentar sozinho em seguida (só pioraria um 429).
#[test]
fn v214_network_errors_are_not_no_clip() {
    for (step, msg) in [
        ("search", "InnerTube /search respondeu HTTP 429: "),
        ("upload", "InnerTube /next respondeu HTTP 403: "),
        ("prepare", "falha de rede: operation timed out"),
    ] {
        let fake = Arc::new(Fake::default());
        offer(&fake, ONE, CLIP_ONE);
        fake.fail.lock().unwrap().insert(step, msg.into());
        let (mut h, _demo) = start(&fake);
        h.get_by_label(SHOW_VIDEO).click_accesskit();
        h.run_steps(1);
        until(&mut h, "falha", |a| a.clip_hunt.state() == State::Failed);
        h.run_steps(2);
        h.get_by_label(now_playing::CLIP_FAILED);
        assert_ne!(h.state().store.clip_get(ONE, RULES), Some(None), "{msg}");
        let calls = fake.calls();
        let_it_land(&mut h);
        assert_eq!((fake.calls(), playing(&h).as_str()), (calls, ONE), "{msg}: sem insistir");
        assert!(h.state().player.view().error.is_none(), "a música não para");
        fake.fail.lock().unwrap().clear();
        h.get_by_label(SHOW_VIDEO).click_accesskit();
        h.run_steps(1);
        until(&mut h, "clipe na 2ª tentativa", |a| a.player.view().current().is_some_and(|t| t.video_id == CLIP_ONE));
    }
}

/// Procurando, sem clipe, falha e arquivo do PC, nos dois lugares e em cada tamanho: o aviso
/// cabe, não cobre o seletor e nada se sobrepõe.
#[test]
fn v214_notes_fit_everywhere() {
    let mut problems = Vec::new();
    for (size, ppp) in [([900.0, 560.0], 1.0), ([960.0, 600.0], 1.0), ([1280.0, 720.0], 1.0), ([1920.0, 1080.0], 1.0), ([900.0, 560.0], 1.5)] {
        for panel in [false, true] {
            let mut h = app_harness(Variant { size, ppp, panel, deps_banner: false });
            let app = h.state_mut();
            app.persist = false;
            app.store = Arc::new(crate::cache::store::Store::in_memory(1).unwrap());
            app.settings = Settings::default();
            app.player.send(PlayerCmd::Restore(Box::new(SavedPlayer { tracks: vec![track(ONE, false), track(TWO, false)], index: Some(0), ..Default::default() })));
            until(&mut h, "fila", |a| a.panel.video_id.as_deref() == Some(ONE));
            let app = h.state_mut();
            app.handle_action(Action::NowPlaying(Some(!panel)));
            app.panel.open = panel;
            app.panel.tab = PanelTab::Queue;
            app.show_video = true;
            let mut below = Vec::new();
            for (state, text) in [(State::Searching, now_playing::CLIP_SEARCHING), (State::NotFound, now_playing::CLIP_NOT_FOUND), (State::Failed, now_playing::CLIP_FAILED)] {
                h.state_mut().clip_hunt.pretend(ONE, state);
                settle(&mut h);
                let what = format!("{size:?}×{ppp} {} {state:?}", if panel { "painel" } else { "tela" });
                let note = h.get_by_label(text).rect();
                let window = Rect::from_min_size(Default::default(), size.into());
                assert!(window.contains_rect(note) && note.width() >= 120.0, "{what}: {note:?}");
                for side in [SHOW_SONG, SHOW_VIDEO] {
                    assert!(!h.get_by_label(side).rect().intersects(note), "{what}: o aviso cobre {side}");
                }
                problems.extend(audit(&h, &what, !panel));
                if panel {
                    below.push(h.get_by_label(SAVE_QUEUE).rect().top());
                }
            }
            assert!(below.iter().all(|y| *y == below[0]), "{size:?}: o painel se mexe entre os estados: {below:?}");
        }
    }
    assert!(problems.is_empty(), "{problems:#?}");
}
