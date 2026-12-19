//! v2.1.0 com o app inteiro (`YtmApp`) headless: "Mais" de *Top músicas* do clique à
//! última página, preferências da letra salvas (tela, painel e Configurações), romanização
//! carregada sob demanda, e o modo vídeo — desligado não cria nada; ligado usa uma textura
//! só, dorme na bandeja/minimizado/tela fechada e nunca mostra a faixa anterior. Inclui a
//! auditoria de layout da tela Tocando agora e das Configurações.
//!
//! `cargo test v210_ -- --nocapture`

use std::time::{Duration, Instant};

use eframe::egui::{self, Key};
use egui_kittest::kittest::{NodeT, Queryable};
use egui_kittest::Harness;

use super::layout_tests::{app_harness, audit, Variant};
use super::{AppMsg, Loaded, YtmApp};
use crate::audio::controller::PlayerCmd;
use crate::models::{BrowseTarget, LyricLine, Lyrics, LyricsStyle, SavedPlayer, Track, VideoQuality};
use crate::ui::actions::Action;
use crate::ui::dialogs::{self, Dialog, SettingsTab};
use crate::ui::lyrics_view;
use crate::ui::now_playing;
use crate::ui::panel::{Load, PanelTab};
use crate::ui::router::{Content, Route};
use crate::video::tests::Demo;
use crate::video::Phase;

type App = Harness<'static, YtmApp>;

fn harness(w: f32, h: f32) -> App {
    let mut h = app_harness(Variant { size: [w, h], ppp: 1.0, panel: false, deps_banner: false });
    h.state_mut().persist = false;
    own_store(&mut h);
    h
}

fn fixture(name: &str) -> serde_json::Value {
    let path = format!("{}/tests/fixtures/{name}.json", env!("CARGO_MANIFEST_DIR"));
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

/// Banco só deste teste: o dos outros é um arquivo do processo inteiro, e "Salvar" grava
/// todas as preferências de uma vez.
fn own_store(h: &mut App) {
    let app = h.state_mut();
    app.store = std::sync::Arc::new(crate::cache::store::Store::in_memory(1).unwrap());
    app.settings = crate::models::Settings::default();
}

/// Avança quadros até `f` valer.
fn until(h: &mut App, what: &str, f: impl Fn(&YtmApp) -> bool) {
    let t = Instant::now();
    while !f(h.state()) {
        assert!(t.elapsed() < Duration::from_secs(10), "não aconteceu: {what} (vídeo: {:?})", h.state().video.phase());
        std::thread::sleep(Duration::from_millis(5));
        h.run_steps(1);
    }
}

// ---------------------------------------------------------------------------
// "Mais" de Top músicas
// ---------------------------------------------------------------------------

#[test]
fn v210_more_button_loads_every_page_of_the_artist_songs() {
    let mut h = harness(1280.0, 1200.0);
    {
        let app = h.state_mut();
        app.nav.push(Route::Browse(BrowseTarget::new("UCmMUZbaYdNH0bEd1PAlAqsA")));
        let st = app.nav.current_mut();
        st.suspend();
        st.content = Some(Content::Page(Box::new(crate::api::innertube::parser::parse_page(&fixture("artist")).unwrap())));
        st.loading = false;
    }
    h.run_steps(3);
    let more = h.get_all_by_label("Mais").min_by(|a, b| a.rect().top().total_cmp(&b.rect().top())).expect("Mais");
    more.click_accesskit();
    h.run_steps(2);
    // A tela nova é a da lista, com o pedido já na rede: no teste a resposta é a fixture.
    let id = {
        let st = h.state_mut().nav.current_mut();
        let Route::Browse(t) = &st.route else { panic!("{:?}", st.route) };
        assert!(t.browse_id.starts_with("VL") && t.params.as_deref() == Some("ggMCCAI%3D"), "{t:?}");
        assert!(st.loading, "carregando a lista");
        st.suspend();
        st.id
    };
    let page = crate::api::innertube::parser::parse_page(&fixture("artist_top_songs")).unwrap();
    h.state_mut().on_page_loaded(id, false, Ok(Loaded::Page(Box::new(page))));
    h.run_steps(2);
    h.get_by_label("Wonderwall — Oasis");
    // A lista inteira coube: a rolagem infinita pediu a continuação sozinha.
    {
        let st = h.state_mut().nav.current_mut();
        assert!(st.loading_more, "próxima página pedida");
        st.suspend();
    }
    let chunk = crate::api::innertube::parser::parse_continuation(&fixture("artist_top_songs_cont"));
    let last = chunk.tracks.last().unwrap().title.clone();
    h.state_mut().on_page_loaded(id, true, Ok(Loaded::Chunk { chunk: Box::new(chunk), tracks: true }));
    h.run_steps(3);
    let p = h.state().nav.current().page().unwrap();
    assert_eq!((p.tracks.len(), p.tracks_continuation.is_none()), (9, true));
    assert_eq!(p.tracks.last().unwrap().title, last, "a continuação entra no fim, na ordem");
    assert!(!h.state().nav.current().loading_more, "última página");
    assert!(h.query_by_label_contains("Nada por aqui").is_none());
}

// ---------------------------------------------------------------------------
// Letras
// ---------------------------------------------------------------------------

fn seed_lyrics(h: &mut App, lines: &[&str]) {
    let l = lines.iter().enumerate().map(|(i, t)| LyricLine { start_ms: Some(1_000 + i as u64 * 4_000), text: (*t).into() }).collect();
    let app = h.state_mut();
    app.panel.info = Load::Ready(Default::default());
    app.panel.lyrics = Load::Ready(Some(Lyrics::new(l, "Fonte: teste")));
    h.run_steps(2);
}

/// `あa Romaji` pela tela: salva, calcula no próprio PC e mostra sob o verso; desligar
/// tira; a aba Letras do painel usa a mesma preferência e as Configurações abertas também.
#[test]
fn v210_romaji_toggle_is_saved_and_computed_on_demand() {
    let mut h = harness(1280.0, 720.0);
    h.state_mut().handle_action(Action::LyricsRomaji(false));
    seed_lyrics(&mut h, &["사랑해", "그대만을", "latin line"]);
    h.state_mut().handle_action(Action::NowPlaying(Some(true)));
    h.run_steps(3);
    assert!(h.state().panel.alts.roman.is_idle(), "desligada: nada calculado");
    h.get_by_label(lyrics_view::ROMAJI).click_accesskit();
    h.run_steps(1);
    until(&mut h, "romanização", |a| a.panel.alts.roman.ready().is_some());
    h.run_steps(2);
    assert_eq!(h.state().panel.alts.roman.ready().unwrap()[0], "Saranghae");
    h.get_by_label("Saranghae");
    h.get_by_label("Geudaemaneul");
    assert_eq!(h.state().panel.alts.roman.ready().unwrap()[2], "", "verso latino sem linha duplicada");
    assert!(h.state().store.settings().lyrics_romaji, "preferência salva");

    // Aba Letras do painel: mesmos botões, mesma romanização.
    h.state_mut().handle_action(Action::NowPlaying(Some(false)));
    h.state_mut().panel.open = true;
    h.state_mut().panel.tab = PanelTab::Lyrics;
    h.run_steps(3);
    h.get_by_label("Saranghae");
    h.state_mut().handle_action(Action::OpenSettings);
    h.run_steps(1);
    h.state_mut().handle_action(Action::LyricsRomaji(false));
    h.state_mut().handle_action(Action::LyricsStyle(LyricsStyle::Burn));
    h.state_mut().handle_action(Action::LyricsZoom(5));
    h.run_steps(2);
    let Some(Dialog::Settings { draft, .. }) = &h.state().dialog else { panic!("Configurações") };
    assert_eq!((draft.lyrics_romaji, draft.lyrics_style, draft.lyrics_zoom), (false, LyricsStyle::Burn, 2), "o rascunho acompanha");
    h.state_mut().dialog = None;
    h.run_steps(2);
    assert!(h.query_by_label("Saranghae").is_none(), "desligada: só o original");
    let s = h.state().store.settings();
    assert_eq!((s.lyrics_romaji, s.lyrics_style, s.lyrics_zoom), (false, LyricsStyle::Burn, 2));
    h.state_mut().handle_action(Action::LyricsStyle(LyricsStyle::Classic));
    h.state_mut().handle_action(Action::LyricsZoom(-2));
    assert_eq!(h.state().settings.lyrics_zoom, 0);
}

/// Tradução: o resultado entra na faixa certa e no idioma certo; falha fica em silêncio e
/// desligar/ligar tenta de novo.
#[test]
fn v210_translation_results_are_matched_and_failures_are_quiet() {
    let mut h = harness(1280.0, 720.0);
    seed_lyrics(&mut h, &["Hello there", "General line"]);
    // Sem rede no teste: a preferência liga sem a letra à vista (nada é pedido).
    h.state_mut().handle_action(Action::LyricsTranslation(true));
    h.run_steps(2);
    assert!(h.state().panel.alts.trans.is_idle() && h.state().lyrics_alt.is_none(), "letra fora da tela: nem o cliente existe");
    let id = h.state().panel.video_id.clone().unwrap();
    let lang = h.state().settings.lyrics_lang.clone();
    h.state_mut().panel.alts.lang = lang.clone();
    h.state_mut().panel.alts.trans = Load::Loading;
    h.state_mut().handle_action(Action::NowPlaying(Some(true)));
    let send = |h: &mut App, video_id: &str, lang: &str, result: anyhow::Result<Vec<String>>| {
        let msg = AppMsg::LyricsAlt { video_id: video_id.into(), kind: crate::api::lyrics_alt::AltKind::Translation, lang: lang.into(), result };
        h.state().tx.send(msg).unwrap();
        h.run_steps(2);
    };
    send(&mut h, "zzzzzzzzzzz", &lang, Ok(vec!["outra faixa".into(); 2]));
    send(&mut h, &id, "fr", Ok(vec!["outro idioma".into(); 2]));
    assert!(matches!(h.state().panel.alts.trans, Load::Loading), "resposta atrasada é ignorada");
    let toasts = h.state().toasts.len();
    send(&mut h, &id, &lang, Err(anyhow::anyhow!("serviço de tradução respondeu HTTP 429")));
    assert!(matches!(h.state().panel.alts.trans, Load::Failed(_)));
    assert_eq!(h.state().toasts.len(), toasts, "sem aviso na tela");
    assert!(h.query_by_label_contains("429").is_none());
    send(&mut h, &id, &lang, Ok(vec!["Olá".into(), "Linha geral".into()]));
    h.get_by_label("Olá");
    // Falhou antes: religar volta a tentar (aqui só confere o estado, com a letra fora da tela).
    h.state_mut().handle_action(Action::NowPlaying(Some(false)));
    h.state_mut().panel.alts.trans = Load::Failed("x".into());
    h.state_mut().panel.immersive = false;
    h.state_mut().handle_action(Action::LyricsTranslation(false));
    h.state_mut().handle_action(Action::LyricsTranslation(true));
    assert!(h.state().panel.alts.trans.is_idle());
    h.state_mut().handle_action(Action::LyricsTranslation(false));
}

// ---------------------------------------------------------------------------
// Modo vídeo
// ---------------------------------------------------------------------------

const VIDEO: &str = "vvvvvvvvvv1";
const OTHER: &str = "vvvvvvvvvv2";
const SONG: &str = "ssssssssss1";

/// Fila: dois vídeos e uma música sem clipe.
fn video_queue(h: &mut App, demo: &Demo) {
    let t = |id: &str, is_video| Track { video_id: id.into(), title: format!("Faixa {id}"), artist: "Artista".into(), is_video, duration: Some(Duration::from_secs(8)), ..Default::default() };
    let app = h.state_mut();
    app.video = demo.video(app.handle.clone());
    let tracks = vec![t(VIDEO, true), t(OTHER, true), t(SONG, false)];
    app.player.send(PlayerCmd::Restore(Box::new(SavedPlayer { tracks, index: Some(0), ..Default::default() })));
    until(h, "fila", |a| a.player.view().current().is_some_and(|t| t.video_id == VIDEO));
    seed_lyrics(h, &["Primeiro verso", "Segundo verso"]);
}

fn go_to(h: &mut App, index: usize) {
    let id = {
        let mut v = h.state().player.view();
        v.queue.index = Some(index);
        v.current().unwrap().video_id.clone()
    };
    until(h, "faixa", move |a| a.panel.video_id.as_deref() == Some(id.as_str()));
}

/// Desligado: nem seletor, nem thread, nem pedido, nem textura — em nenhuma tela.
#[test]
fn v210_video_disabled_creates_nothing() {
    let mut h = harness(1280.0, 720.0);
    h.state_mut().update_settings(|s| s.video_enabled = false);
    let demo = Demo::new(&[VIDEO, OTHER]);
    video_queue(&mut h, &demo);
    let textures = h.ctx.tex_manager().read().num_allocated();
    h.state_mut().handle_action(Action::NowPlaying(Some(true)));
    h.run_steps(5);
    assert!(h.query_by_label(now_playing::SHOW_VIDEO).is_none());
    // Nem pedindo direto (ação, F11) ele liga.
    h.state_mut().handle_action(Action::ShowVideo(true));
    h.key_press(Key::F11);
    h.run_steps(5);
    let app = h.state();
    assert!(!app.show_video && !app.np.full);
    assert_eq!((app.video.started(), demo.traffic(), app.video.phase()), (0, (0, 0), Phase::Off));
    assert!(h.ctx.tex_manager().read().num_allocated() <= textures + 1, "no máximo a capa da tela nova");
    assert!(h.ctx.tex_manager().read().allocated().all(|(_, m)| m.name != "video"));
}

/// Ligado: Música | Vídeo mostra o vídeo da faixa numa textura só; fechar a tela, minimizar
/// para a bandeja ou o mini-player param tudo; trocar para uma faixa sem vídeo volta à capa.
#[test]
fn v210_video_lives_only_while_visible() {
    let mut h = harness(1280.0, 720.0);
    let demo = Demo::new(&[VIDEO, OTHER]);
    video_queue(&mut h, &demo);
    h.state_mut().update_settings(|s| {
        s.video_enabled = true;
        s.video_quality = VideoQuality::P480;
    });
    let named = |h: &App| h.ctx.tex_manager().read().allocated().filter(|(_, m)| m.name == "video").map(|(id, _)| *id).collect::<Vec<_>>();
    h.run_steps(3);
    assert_eq!(h.state().video.started(), 0, "permitido, mas fora da tela Tocando agora");
    h.state_mut().handle_action(Action::NowPlaying(Some(true)));
    h.run_steps(3);
    assert_eq!(h.state().video.started(), 0, "na tela, com a capa escolhida");
    h.get_by_label(now_playing::SHOW_VIDEO).click_accesskit();
    h.run_steps(1);
    demo.seek(1_000);
    until(&mut h, "1º quadro", |a| a.ctx.tex_manager().read().allocated().any(|(_, m)| m.name == "video"));
    let tex = named(&h);
    assert_eq!(tex.len(), 1);
    h.get_by_label("Vídeo da música");
    for ms in (1_100..3_000).step_by(100) {
        demo.seek(ms);
        h.run_steps(2);
        std::thread::sleep(Duration::from_millis(5));
        assert_eq!(named(&h), tex, "sempre a mesma textura");
    }

    // Tela fechada: a textura some e nada mais é pedido; reabrir volta sem nova thread.
    h.state_mut().handle_action(Action::NowPlaying(Some(false)));
    h.run_steps(3);
    assert!(named(&h).is_empty(), "textura devolvida");
    std::thread::sleep(Duration::from_millis(60));
    let before = (demo.traffic(), h.state().video.stats().shown);
    for ms in (3_000..7_000).step_by(500) {
        demo.seek(ms);
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!((demo.traffic(), h.state().video.stats().shown), before, "fora da tela: nem rede nem decodificação");
    h.state_mut().handle_action(Action::NowPlaying(Some(true)));
    until(&mut h, "volta", |a| a.ctx.tex_manager().read().allocated().any(|(_, m)| m.name == "video"));
    assert_eq!(h.state().video.started(), 1);

    // Bandeja (sem janela nos testes, o aviso segue o mesmo caminho do X e do menu).
    h.state_mut().video.hide();
    assert!(named(&h).is_empty());
    h.run_steps(1);
    until(&mut h, "volta da bandeja", |a| a.ctx.tex_manager().read().allocated().any(|(_, m)| m.name == "video"));

    // Faixa sem vídeo: capa, seletor à vista e o trabalho anterior acaba.
    go_to(&mut h, 2);
    h.run_steps(2);
    assert!(h.query_by_label("Vídeo da música").is_none());
    let side = h.get_by_label(now_playing::SHOW_VIDEO).accesskit_node().toggled();
    assert_eq!(side, Some(egui::accesskit::Toggled::True), "v2.1.4: o modo continua escolhido enquanto procura o clipe");
    assert_eq!(h.state().video.phase(), Phase::Off);
    assert!(named(&h).is_empty(), "nada da faixa anterior fica na tela");
    // A escolha vale para o próximo vídeo da fila.
    go_to(&mut h, 1);
    until(&mut h, "vídeo seguinte", |a| a.video.phase() == Phase::Playing);
    assert_eq!(h.state().video.started(), 2);
    // Desligar a opção nas Configurações encerra na hora.
    h.state_mut().update_settings(|s| s.video_enabled = false);
    h.run_steps(2);
    assert_eq!(h.state().video.phase(), Phase::Off);
    assert!(named(&h).is_empty());
}

/// Tela cheia: F11/Esc, sem a barra do player; faixa sem vídeo, falha e fechar a tela saem
/// dela sozinhos.
#[test]
fn v210_video_full_screen_enters_and_leaves() {
    let mut h = harness(1280.0, 720.0);
    let demo = Demo::new(&[VIDEO]);
    video_queue(&mut h, &demo);
    h.state_mut().update_settings(|s| s.video_enabled = true);
    h.state_mut().handle_action(Action::NowPlaying(Some(true)));
    h.key_press(Key::F11);
    h.run_steps(2);
    assert!(!h.state().np.full, "sem vídeo na tela não há tela cheia");
    h.state_mut().handle_action(Action::ShowVideo(true));
    h.run_steps(2);
    h.key_press(Key::F11);
    h.run_steps(2);
    assert!(h.state().np.full);
    assert!(h.query_by_label("Volume").is_none(), "sem a barra do player");
    assert!(crate::os::window::outer_rect().is_none(), "a geometria da tela cheia nunca é salva");
    h.key_press(Key::Escape);
    h.run_steps(2);
    assert!(!h.state().np.full && h.state().np.open, "o 1º Esc só sai da tela cheia");
    h.get_by_label("Volume");
    h.key_press(Key::F11);
    h.run_steps(2);
    assert!(h.state().np.full);
    // Próxima faixa falha (não há vídeo dela): capa, janela normal, áudio intocado.
    go_to(&mut h, 1);
    until(&mut h, "falha", |a| matches!(a.video.phase(), Phase::Unavailable(_)));
    h.run_steps(3);
    assert!(!h.state().np.full, "a capa volta na janela normal");
    h.get_by_label_contains("Vídeo indisponível");
    assert!(h.state().player.view().error.is_none() && h.state().player.view().current().is_some_and(|t| t.video_id == OTHER));
    go_to(&mut h, 0);
    until(&mut h, "vídeo", |a| a.video.phase() == Phase::Playing);
    h.state_mut().handle_action(Action::VideoFull(Some(true)));
    h.run_steps(1);
    h.state_mut().handle_action(Action::NowPlaying(Some(false)));
    h.run_steps(3);
    assert!(!h.state().np.full, "fechar a tela sai da tela cheia");
}

/// Música com clipe: "Vídeo" troca para a versão em vídeo e "Música" volta a ela.
#[test]
fn v210_video_switch_uses_the_linked_version() {
    use crate::models::Counterpart;
    let mut h = harness(1280.0, 720.0);
    let demo = Demo::new(&[VIDEO]);
    video_queue(&mut h, &demo);
    h.state_mut().update_settings(|s| s.video_enabled = true);
    let clip = h.state().player.view().queue.items[0].clone();
    {
        let mut v = h.state().player.view();
        v.queue.items[2].counterpart = Some(Box::new(Counterpart { track: clip, segments: Vec::new() }));
    }
    go_to(&mut h, 2);
    h.state_mut().handle_action(Action::NowPlaying(Some(true)));
    h.run_steps(2);
    h.get_by_label(now_playing::SHOW_VIDEO).click_accesskit();
    h.run_steps(1);
    until(&mut h, "versão em vídeo", |a| a.player.view().current().is_some_and(|t| t.video_id == VIDEO && t.is_video));
    until(&mut h, "quadro", |a| a.video.phase() == Phase::Playing);
    h.get_by_label(now_playing::SHOW_SONG).click_accesskit();
    h.run_steps(1);
    until(&mut h, "volta à música", |a| a.player.view().current().is_some_and(|t| t.video_id == SONG));
    h.run_steps(2);
    assert_eq!(h.state().video.phase(), Phase::Off);
    h.get_by_label(now_playing::SHOW_VIDEO);
}

// ---------------------------------------------------------------------------
// Layout e Configurações
// ---------------------------------------------------------------------------

/// Tocando agora com seletor de vídeo, pílulas, letra empilhada e vídeo na tela, dos
/// 900×560 ao 4K lógico e em escalas de DPI: nada cortado nem sobreposto.
#[test]
fn v210_now_playing_layout_audit() {
    let mut problems = Vec::new();
    for (size, ppp) in [([900.0, 560.0], 1.0), ([960.0, 600.0], 1.0), ([1280.0, 720.0], 1.0), ([1920.0, 1080.0], 1.0), ([2560.0, 1440.0], 1.0), ([900.0, 560.0], 1.5), ([1097.0, 617.0], 1.75)] {
        let mut h = app_harness(Variant { size, ppp, panel: false, deps_banner: false });
        h.state_mut().persist = false;
        own_store(&mut h);
        let demo = Demo::new(&[VIDEO]);
        video_queue(&mut h, &demo);
        h.state_mut().update_settings(|s| {
            s.video_enabled = true;
            s.lyrics_romaji = true;
        });
        seed_lyrics(&mut h, &["夢を見るのも悪くない", "사랑해 그대", "Привет, мир"]);
        h.state_mut().handle_action(Action::NowPlaying(Some(true)));
        for video in [false, true] {
            h.state_mut().handle_action(Action::ShowVideo(video));
            h.run_steps(4);
            if video {
                until(&mut h, "quadro", |a| a.video.phase() == Phase::Playing);
                h.run_steps(2);
            }
            problems.extend(audit(&h, &format!("tocando agora {size:?} @{ppp} vídeo={video}"), false));
        }
        h.state_mut().update_settings(|s| {
            s.video_enabled = false;
            s.lyrics_romaji = false;
        });
    }
    assert!(problems.is_empty(), "problemas de layout:\n{}", problems.join("\n"));
}

/// Vídeo (Reprodução) e Letras (Aparência): qualidade só com o vídeo
/// permitido, idioma só com a tradução ligada, tudo salvo por "Salvar".
#[test]
fn v210_settings_video_and_lyrics() {
    let mut h = harness(900.0, 900.0);
    h.state_mut().settings.video_enabled = false; // quem desligou (o padrão é ligado desde a v2.1.2)
    h.state_mut().handle_action(Action::OpenSettings);
    h.run_steps(3);
    h.get_by_role_and_label(egui::accesskit::Role::Tab, SettingsTab::Playback.label()).click_accesskit();
    h.run_steps(3);
    let combo = |h: &App, name: &str| h.get_by_role_and_label(egui::accesskit::Role::ComboBox, name).accesskit_node().is_disabled();
    assert!(combo(&h, dialogs::VIDEO_QUALITY), "qualidade só com o vídeo permitido");
    h.get_by_label(dialogs::VIDEO_ENABLE).click_accesskit();
    h.run_steps(2);
    assert!(!combo(&h, dialogs::VIDEO_QUALITY));
    h.get_by_role_and_label(egui::accesskit::Role::ComboBox, dialogs::VIDEO_QUALITY).click_accesskit();
    h.run_steps(3);
    h.get_by_label("720p").click_accesskit();
    h.run_steps(2);
    h.get_by_role_and_label(egui::accesskit::Role::Tab, SettingsTab::Appearance.label()).click_accesskit();
    h.run_steps(3);
    assert!(combo(&h, dialogs::LYRICS_LANG));
    h.get_by_label(dialogs::LYRICS_TRANSLATE).click_accesskit();
    h.run_steps(2);
    h.get_by_role_and_label(egui::accesskit::Role::ComboBox, dialogs::LYRICS_LANG).click_accesskit();
    h.run_steps(3);
    h.get_by_label("Espanhol").click_accesskit();
    h.run_steps(2);
    assert!(!h.state().settings.video_enabled, "nada vale antes de salvar");
    h.get_by_label("Salvar").click_accesskit();
    h.run_steps(3);
    let s = h.state().store.settings();
    assert_eq!((s.video_enabled, s.video_quality, s.lyrics_translate, s.lyrics_lang.as_str()), (true, VideoQuality::P720, true, "es"));
    h.state_mut().update_settings(|s| {
        let d = crate::models::Settings::default();
        (s.video_enabled, s.video_quality, s.lyrics_translate, s.lyrics_lang) = (d.video_enabled, d.video_quality, d.lyrics_translate, d.lyrics_lang);
    });
}
