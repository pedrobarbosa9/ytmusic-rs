//! v2.1.5: o modo Vídeo no app inteiro. O que já é um vídeo (pedido do Nightbot, busca de
//! vídeos, envio de fã, histórico local) toca a própria imagem, sem busca; só a música do
//! catálogo procura clipe, com a trava de sempre; e o clipe oficial com outra duração é
//! oferecido, não descartado.
//!
//! `cargo test v215_`

use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use eframe::egui::{Rect, Vec2};
use egui_kittest::kittest::{NodeT, Queryable};

use super::layout_tests::{app_harness, audit, Variant};
use super::v214_app_tests::{gate, go_to, let_it_land, offer_lasting, playing, selected, settle, track, until, App, CLIP_ONE, ONE, TWO};
use super::YtmApp;
use crate::api::clip::tests::Fake;
use crate::api::clip::{Badge, Candidate, Upload, RULES};
use crate::api::innertube::parser;
use crate::audio::controller::{PlayerCmd, PlayerEvent};
use crate::cache::store::Store;
use crate::models::{LyricLine, Lyrics, Media, PoolEntry, RequestSource, SavedPlayer, Settings, StatsPeriod, Track, WatchInfo};
use crate::ui::actions::Action;
use crate::ui::clip_hunt::State;
use crate::ui::lyrics_view;
use crate::ui::now_playing::{self, SHOW_SONG, SHOW_VIDEO};
use crate::ui::panel::{Load, PanelTab};
use crate::ui::queue::SAVE_QUEUE;
use crate::video::tests::Demo;
use crate::video::Phase;

/// Tela Tocando agora aberta com esta fila; só `videos` têm imagem.
fn start(fake: &Arc<Fake>, tracks: Vec<Track>, videos: &[&str]) -> (App, Demo) {
    let mut h = app_harness(Variant { size: [1280.0, 720.0], ppp: 1.0, panel: false, deps_banner: false });
    let demo = Demo::new(videos);
    let first = tracks[0].video_id.clone();
    let app = h.state_mut();
    app.persist = false;
    app.store = Arc::new(Store::in_memory(1).unwrap());
    app.settings = Settings::default();
    app.video = demo.video(app.handle.clone());
    app.clip_source = Some(fake.clone());
    app.player.send(PlayerCmd::Restore(Box::new(SavedPlayer { tracks, index: Some(0), ..Default::default() })));
    until(&mut h, "fila", move |a| a.panel.video_id.as_deref() == Some(first.as_str()));
    h.state_mut().handle_action(Action::NowPlaying(Some(true)));
    settle(&mut h);
    (h, demo)
}

/// Pedido do chat como o Nightbot o manda: envio de fã, sem artista com página.
fn request(id: &str) -> Track {
    let v = serde_json::json!({"_id": "5f0000000000000000000001", "user": {"displayName": "fulana"},
        "track": {"provider": "youtube", "providerId": id, "title": "Tenacious D - Kickapoo [HD] (with lyrics)", "artist": "canal de fã", "duration": 8}});
    crate::nightbot::api::parse_item(&v).unwrap().to_track(RequestSource::Queue).unwrap()
}

/// A resposta do `next` da faixa: o que ela é.
fn says(h: &mut App, media: Media) {
    let id = h.state().panel.video_id.clone().unwrap();
    h.state_mut().on_watch_info(id, Ok(WatchInfo { media: Some(media), ..Default::default() }));
    h.run_steps(3);
}

fn no_notes(h: &App) -> bool {
    [now_playing::CLIP_NOT_FOUND, now_playing::CLIP_SEARCHING, now_playing::CLIP_FAILED, now_playing::VIDEO_GONE].iter().all(|t| h.query_by_label(t).is_none())
}

/// Pedido do Nightbot, sorteado do pool, vídeo de fã e clipe da busca do app: a imagem é a do
/// próprio `videoId`, sem nenhuma consulta, mesmo com um clipe oficial à disposição.
#[test]
fn v215_what_is_already_a_video_plays_itself() {
    let found = parser::parse_search(&serde_json::from_str(include_str!("../../tests/fixtures/search.json")).unwrap()).unwrap();
    let row = |id: &str| {
        let item = found.items.iter().find(|i| i.video_id.as_deref() == Some(id)).unwrap_or_else(|| panic!("{id} na busca"));
        Track { duration: Some(Duration::from_secs(8)), ..Track::from_item(item).unwrap() }
    };
    let pool = PoolEntry { video_id: "ppppppppp01".into(), title: "Do pool".into(), artist: "canal".into(), duration: Some(Duration::from_secs(8)), ..Default::default() };
    let tracks = vec![request("nnnnnnnnn01"), pool.to_track(1), row("pGankmig5yM"), row("0p_1QSUsbsM")];
    let ids: Vec<&'static str> = vec!["nnnnnnnnn01", "ppppppppp01", "pGankmig5yM", "0p_1QSUsbsM"];
    let fake = Arc::new(Fake::default());
    let (mut h, demo) = start(&fake, tracks, &ids);
    // Um oficial que passaria em tudo: não pode nem ser procurado.
    for t in &h.state().player.view().queue.items {
        let c = Candidate { video_id: CLIP_ONE.into(), title: t.title.clone(), artists: t.linked_artists(), duration: t.duration, thumbnail: None, omv: true };
        fake.add(c, Upload { title: t.title.clone(), channel: t.artist.clone(), badge: Badge::Artist });
    }
    assert_eq!((h.state().video.started(), demo.traffic()), (0, (0, 0)), "em Música, nada");
    h.get_by_label(SHOW_VIDEO).click_accesskit();
    h.run_steps(2);
    for (i, id) in ids.iter().enumerate() {
        go_to(&mut h, i, id);
        until(&mut h, "quadro", |a| a.video.phase() == Phase::Playing);
        let_it_land(&mut h);
        assert_eq!((playing(&h).as_str(), h.state().clip_hunt.state()), (*id, State::Idle));
        assert!(no_notes(&h) && selected(&h, SHOW_VIDEO), "{id}");
        h.get_by_label("Vídeo da música");
        assert!(h.state().player.view().current().is_some_and(|t| t.counterpart.is_none()), "{id}: continua sendo ele");
    }
    assert_eq!(fake.calls(), (0, 0, 0));
    assert!(h.state().player.view().queue.items[0].request.is_some());
    assert_eq!(h.state().store.clip_get(ids[0], RULES), None);
    // Voltar para Música é só a capa: a faixa é a mesma, e o áudio também.
    h.get_by_label(SHOW_SONG).click_accesskit();
    h.run_steps(3);
    assert_eq!((playing(&h).as_str(), h.state().video.phase()), (ids[3], Phase::Off));
}

/// O histórico local e os downloads não guardam se a faixa é um vídeo. Quem diz é o `next`
/// dela: vídeo toca a própria imagem; música procura o clipe; enviada pelo usuário, só a capa.
#[test]
fn v215_tracks_without_a_type_ask_youtube() {
    let store = Store::in_memory(1).unwrap();
    store.record_play(&request("nnnnnnnnn01"));
    let from_history = store.local_stats(StatsPeriod::All, i64::MAX / 2).top_tracks[0].track.clone();
    assert!(!from_history.is_video, "é assim que ela volta do banco");
    let fake = Arc::new(Fake::default());
    let tracks = vec![track("ddddddddd00", false), from_history, track(ONE, false), track(TWO, false)];
    let (mut h, _demo) = start(&fake, tracks, &["nnnnnnnnn01"]);
    // A faixa entra com a resposta ainda a caminho (aqui, sem pedido de verdade que pudesse
    // chegar no meio do teste).
    let enter = |h: &mut App, index: usize, id: &str| {
        let app = h.state_mut();
        app.panel.reset_for(Some(id.to_owned()));
        app.panel.info = Load::Loading;
        app.player.view().queue.index = Some(index);
        h.run_steps(2);
    };
    enter(&mut h, 1, "nnnnnnnnn01");
    h.state_mut().handle_action(Action::ShowVideo(true));
    let_it_land(&mut h);
    assert_eq!(fake.calls(), (0, 0, 0), "espera a resposta antes de procurar qualquer coisa");
    // Vale já no quadro em que a resposta chega, antes de a fila ser marcada pelo player.
    h.state_mut().panel.info = Load::Ready(WatchInfo { media: Some(Media::Video), ..Default::default() });
    until(&mut h, "quadro", |a| a.video.phase() == Phase::Playing);
    assert!(!h.state().player.view().queue.items[1].is_video && fake.calls() == (0, 0, 0));
    says(&mut h, Media::Video);
    until(&mut h, "marca na fila", |a| a.player.view().queue.items[1].is_video);
    assert!(no_notes(&h) && playing(&h) == "nnnnnnnnn01");
    assert_eq!(fake.calls(), (0, 0, 0));

    enter(&mut h, 2, ONE);
    says(&mut h, Media::Upload);
    let_it_land(&mut h);
    h.get_by_label(now_playing::CLIP_UPLOAD);
    assert!(h.state().video.phase() == Phase::Off && fake.calls() == (0, 0, 0), "enviada por você: fora do catálogo");

    enter(&mut h, 3, TWO);
    says(&mut h, Media::Song);
    until(&mut h, "busca", |a| a.clip_hunt.state() == State::NotFound);
    assert_eq!(fake.calls(), (1, 0, 0), "só a música do catálogo é procurada");
}

/// Música do catálogo: a trava continua a mesma. Envio de fã com cara de clipe oficial não
/// entra nem é oferecido, seja qual for a duração.
#[test]
fn v215_catalog_songs_still_refuse_fan_uploads() {
    let fake = Arc::new(Fake::default());
    for (i, secs) in [8, 50].into_iter().enumerate() {
        offer_lasting(&fake, ONE, &format!("fffffffff0{i}"), secs);
    }
    for up in fake.uploads.lock().unwrap().values_mut() {
        up.badge = Badge::None;
    }
    let (mut h, _demo) = start(&fake, vec![track(ONE, false)], &[]);
    says(&mut h, Media::Song);
    h.get_by_label(SHOW_VIDEO).click_accesskit();
    h.run_steps(1);
    until(&mut h, "sem clipe", |a| a.clip_hunt.state() == State::NotFound);
    h.run_steps(2);
    h.get_by_label(now_playing::CLIP_NOT_FOUND);
    assert_eq!((playing(&h).as_str(), fake.checks.load(Ordering::SeqCst)), (ONE, 2));
}

/// Vídeo que só tem áudio (ou não abre): a capa com o aviso, no mesmo lugar dos outros. A
/// faixa segue, sem erro, sem ser dada como indisponível e sem procurar outro vídeo.
#[test]
fn v215_video_without_picture_keeps_the_cover() {
    let fake = Arc::new(Fake::default());
    let (mut h, _demo) = start(&fake, vec![request("nnnnnnnnn01"), track(ONE, false)], &[]);
    let mut events = h.state().player.subscribe();
    h.get_by_label(SHOW_VIDEO).click_accesskit();
    h.run_steps(1);
    until(&mut h, "falha", |a| matches!(a.video.phase(), Phase::Unavailable(_)));
    let_it_land(&mut h);
    h.get_by_label(now_playing::VIDEO_GONE);
    assert!(h.query_by_label("Vídeo da música").is_none() && h.query_by_label(now_playing::CLIP_NOT_FOUND).is_none());
    assert_eq!((playing(&h).as_str(), fake.calls()), ("nnnnnnnnn01", (0, 0, 0)));
    assert!(h.state().player.view().error.is_none());
    while let Ok(e) = events.try_recv() {
        assert!(!matches!(e, PlayerEvent::Unavailable(_) | PlayerEvent::TrackChanged(_) | PlayerEvent::Stopped), "{e:?}");
    }
    // O mesmo aviso no painel.
    let app = h.state_mut();
    app.handle_action(Action::NowPlaying(Some(false)));
    app.panel.open = true;
    app.panel.tab = PanelTab::Queue;
    h.run_steps(3);
    h.get_by_label(now_playing::VIDEO_GONE);
}

fn lyrics(h: &App, id: &str, synced: bool) {
    let lines = (0..4).map(|i| LyricLine { start_ms: synced.then_some(1000 * i), text: format!("verso {i}") }).collect();
    h.state().store.lyrics_put(id, Some(&Lyrics::new(lines, "teste")));
}

/// Clique em Vídeo numa música cujo clipe oficial é 42 s mais longo: abre direto, diz quanto a
/// mais ele tem e avisa que a letra (com os tempos do álbum) pode sair do lugar.
#[test]
fn v215_click_opens_the_longer_clip_and_warns() {
    let fake = Arc::new(Fake::default());
    offer_lasting(&fake, ONE, CLIP_ONE, 50);
    let (mut h, _demo) = start(&fake, vec![track(ONE, false), track(TWO, false)], &[CLIP_ONE]);
    lyrics(&h, ONE, true);
    lyrics(&h, CLIP_ONE, false);
    h.state_mut().np.tab = PanelTab::Lyrics;
    h.get_by_label(SHOW_VIDEO).click_accesskit();
    h.run_steps(1);
    until(&mut h, "clipe", |a| a.player.view().current().is_some_and(|t| t.video_id == CLIP_ONE));
    settle(&mut h);
    until(&mut h, "letra", |a| a.panel.lyrics.ready().is_some_and(|l| l.is_some()));
    h.run_steps(2);
    assert!(no_notes(&h), "o clipe foi achado");
    h.get_by_label("Clipe com 0:42 a mais");
    h.get_by_label(lyrics_view::SHIFTED);
    // Os ajustes ganham passos largos, e o alcance cobre a diferença.
    h.get_by_label(lyrics_view::ADJUST).click_accesskit();
    h.run_steps(2);
    for _ in 0..9 {
        h.get_by_label(lyrics_view::SYNC_MUCH_LATER).click_accesskit();
        h.run_steps(1);
    }
    assert_eq!(h.state().store.lyrics_offset(CLIP_ONE), 45_000);
    assert_eq!(h.state().store.lyrics_offset(ONE), 0, "o ajuste é do clipe, não da música");
    lyrics_view::open_adjust(&h.ctx.clone(), false);

    // De volta à música: sem aviso, e a letra dela.
    h.get_by_label(SHOW_SONG).click_accesskit();
    h.run_steps(1);
    until(&mut h, "música", |a| a.player.view().current().is_some_and(|t| t.video_id == ONE));
    settle(&mut h);
    until(&mut h, "letra", |a| a.panel.lyrics.ready().is_some_and(|l| l.is_some()));
    h.run_steps(2);
    assert!(h.query_by_label(lyrics_view::SHIFTED).is_none() && h.query_by_label("Clipe com 0:42 a mais").is_none());

    // Com tempos feitos para o clipe, não há o que avisar.
    lyrics(&h, CLIP_ONE, true);
    h.get_by_label(SHOW_VIDEO).click_accesskit();
    h.run_steps(1);
    until(&mut h, "clipe", |a| a.player.view().current().is_some_and(|t| t.video_id == CLIP_ONE));
    settle(&mut h);
    h.run_steps(3);
    assert!(h.query_by_label(lyrics_view::SHIFTED).is_none());
    h.get_by_label("Clipe com 0:42 a mais");
    assert_eq!(fake.calls(), (1, 1, 1));
}

/// Em Vídeo, a próxima música entra sozinha: o clipe com outra duração só é oferecido (a
/// música segue), e um clique na oferta, ou no próprio Vídeo, abre sem procurar de novo.
#[test]
fn v215_next_song_offers_the_longer_clip() {
    for by_offer in [true, false] {
        let fake = Arc::new(Fake::default());
        offer_lasting(&fake, TWO, CLIP_ONE, 50);
        let (mut h, _demo) = start(&fake, vec![track(ONE, false), track(TWO, false)], &[CLIP_ONE]);
        h.get_by_label(SHOW_VIDEO).click_accesskit();
        h.run_steps(1);
        until(&mut h, "sem clipe na 1", |a| a.clip_hunt.state() == State::NotFound);
        go_to(&mut h, 1, TWO);
        until(&mut h, "oferta", |a| a.clip_hunt.state() == State::Offer(42));
        let_it_land(&mut h);
        assert_eq!((playing(&h).as_str(), fake.calls()), (TWO, (2, 1, 0)), "só oferece, sem preparar nada");
        assert!(no_notes(&h) && selected(&h, SHOW_VIDEO));
        let label = now_playing::clip_offer(42);
        assert_eq!(label, "Abrir clipe oficial (+0:42)");
        assert!(matches!(h.state().store.clip_get(TWO, RULES), Some(Some(_))), "guardado como achado");
        h.get_by_label(if by_offer { &label } else { SHOW_VIDEO }).click_accesskit();
        h.run_steps(1);
        until(&mut h, "clipe", |a| {
            assert_ne!(a.clip_hunt.state(), State::Searching, "já se sabe qual é");
            a.player.view().current().is_some_and(|t| t.video_id == CLIP_ONE)
        });
        assert_eq!(fake.calls(), (2, 1, 1));
    }
}

/// A oferta some ao voltar para Música ou trocar de faixa, e a busca em Música continua não
/// existindo; um clique em Vídeo feito antes da resposta já vale como pedido.
#[test]
fn v215_offer_belongs_to_its_track() {
    let fake = Arc::new(Fake::default());
    offer_lasting(&fake, ONE, CLIP_ONE, 50);
    let (mut h, demo) = start(&fake, vec![track(ONE, false), track(TWO, false)], &[CLIP_ONE]);
    let_it_land(&mut h);
    assert_eq!((fake.calls(), demo.traffic()), ((0, 0, 0), (0, 0)), "Música: nada");
    // Vídeo escolhido em outra faixa.
    h.state_mut().show_video = true;
    h.run_steps(1);
    until(&mut h, "oferta", |a| matches!(a.clip_hunt.state(), State::Offer(_)));
    h.run_steps(1);
    h.get_by_label(SHOW_SONG).click_accesskit();
    h.run_steps(3);
    assert!(h.query_by_label(&now_playing::clip_offer(42)).is_none() && h.state().clip_hunt.state() == State::Idle);
    let calls = fake.calls();
    go_to(&mut h, 1, TWO);
    let_it_land(&mut h);
    assert_eq!(fake.calls(), calls, "Música: nada, em faixa nenhuma");

    go_to(&mut h, 0, ONE);
    h.state().store.clip_put(ONE, RULES - 1, None); // apaga o achado: a busca recomeça
    let g = gate(&fake);
    h.get_by_label(SHOW_VIDEO).click_accesskit();
    h.run_steps(3);
    assert_eq!(h.state().clip_hunt.state(), State::Searching);
    // A janela foi para a bandeja e voltou no meio: o pedido continua valendo.
    h.state_mut().clip_hunt.cancel();
    h.run_steps(2);
    g.add_permits(4);
    until(&mut h, "clipe", |a| a.player.view().current().is_some_and(|t| t.video_id == CLIP_ONE));
}

/// Oferta, abrindo e vídeo indisponível, nos dois lugares e em cada tamanho: cabem, não
/// cobrem o seletor, e a fila não pula quando a busca vira oferta.
#[test]
fn v215_offer_fits_everywhere() {
    let mut problems = Vec::new();
    for (size, ppp) in [([900.0, 560.0], 1.0), ([960.0, 600.0], 1.0), ([1280.0, 720.0], 1.0), ([1920.0, 1080.0], 1.0), ([900.0, 560.0], 1.5)] {
        for panel in [false, true] {
            let mut h = app_harness(Variant { size, ppp, panel, deps_banner: false });
            let app = h.state_mut();
            app.persist = false;
            app.store = Arc::new(Store::in_memory(1).unwrap());
            app.settings = Settings::default();
            app.player.send(PlayerCmd::Restore(Box::new(SavedPlayer { tracks: vec![track(ONE, false), track(TWO, false)], index: Some(0), ..Default::default() })));
            until(&mut h, "fila", |a: &YtmApp| a.panel.video_id.as_deref() == Some(ONE));
            let app = h.state_mut();
            app.handle_action(Action::NowPlaying(Some(!panel)));
            app.panel.open = panel;
            app.panel.tab = PanelTab::Queue;
            app.show_video = true;
            let mut below = Vec::new();
            for state in [State::Searching, State::Offer(42), State::Offer(-63), State::Opening] {
                h.state_mut().clip_hunt.pretend(ONE, state);
                settle(&mut h);
                let what = format!("{size:?}×{ppp} {} {state:?}", if panel { "painel" } else { "tela" });
                let text = match state {
                    State::Offer(gap) => now_playing::clip_offer(gap),
                    State::Opening => now_playing::CLIP_OPENING.to_owned(),
                    _ => now_playing::CLIP_SEARCHING.to_owned(),
                };
                let note = h.get_by_label(&text).rect();
                let window = Rect::from_min_size(Default::default(), Vec2::from(size));
                assert!(window.contains_rect(note) && note.width() >= 120.0, "{what}: {note:?}");
                if matches!(state, State::Offer(_)) {
                    assert!(note.height() >= 24.0 && !h.get_by_label(&text).accesskit_node().is_disabled(), "{what}: {note:?}");
                }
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
