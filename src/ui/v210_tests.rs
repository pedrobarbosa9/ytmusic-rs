//! UI headless (kittest) da v2.1.0 por componente: botão "Mais" de *Top músicas* (lista,
//! clique e menu da faixa), letra empilhada (original › romanização › tradução) nos seis
//! estilos com CJK/Hangul/cirílico, botões `あa Romaji`/`文A Translation`, recuo quando
//! não há versão, controles sob a capa e o modo vídeo na tela Tocando agora.
//!
//! `cargo test v210_ -- --nocapture`

use std::sync::Arc;
use std::time::Duration;

use eframe::egui::{self, vec2, Rect};
use egui_kittest::kittest::{NodeT, Queryable};
use egui_kittest::Harness;

use super::actions::{Action, PlayerControl};
use super::lyrics_view::{self, Alts, Prefs};
use super::now_playing::{self, Clip, NowPlayingUi, Transport, VideoView};
use super::pages;
use super::panel::Load;
use super::router::{Content, Nav, Route};
use super::thumbs::ThumbCache;
use crate::audio::queue::Repeat;
use crate::models::{BrowseTarget, LyricLine, LyricWord, Lyrics, LyricsStyle, Track};
use crate::video::Phase;

fn themed(ctx: &egui::Context) -> bool {
    let id = egui::Id::unique("v210-themed");
    if ctx.data(|d| d.get_temp::<bool>(id).unwrap_or(false)) {
        return true;
    }
    super::theme::install(ctx);
    ctx.data_mut(|d| d.insert_temp(id, true));
    false
}

fn fixture(name: &str) -> serde_json::Value {
    let path = format!("{}/tests/fixtures/{name}.json", env!("CARGO_MANIFEST_DIR"));
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn page(name: &str) -> Content {
    Content::Page(Box::new(crate::api::innertube::parser::parse_page(&fixture(name)).unwrap()))
}

// ---------------------------------------------------------------------------
// "Mais" de Top músicas
// ---------------------------------------------------------------------------

struct PageState {
    nav: Nav,
    thumbs: ThumbCache,
    offline: Arc<crate::offline::Offline>,
    likes: super::likes::Likes,
    actions: Vec<Action>,
}

fn page_harness() -> Harness<'static, PageState> {
    let rt = Box::leak(Box::new(tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap()));
    let store = Arc::new(crate::cache::store::Store::in_memory(1).unwrap());
    let http = reqwest::Client::new();
    let api = Arc::new(crate::api::innertube::InnerTube::new(http.clone(), "pt", "BR"));
    let resolver = Arc::new(crate::audio::resolver::Resolver::new(store.clone()));
    let dir = std::env::temp_dir().join(format!("ytm-v210-ui-{}", std::process::id()));
    let offline = crate::offline::Offline::new(store.clone(), dir, api, resolver, rt.handle().clone(), Arc::new(|| {}));
    let mut nav = Nav::new(Route::Browse(BrowseTarget::new("UCmMUZbaYdNH0bEd1PAlAqsA")));
    nav.current_mut().content = Some(page("artist"));
    let state = PageState { nav, thumbs: ThumbCache::new(http, rt.handle().clone(), store), offline, likes: Default::default(), actions: Vec::new() };
    Harness::builder().with_size(vec2(1100.0, 800.0)).build_ui_state(
        |ui, s: &mut PageState| {
            if !themed(&ui.ctx().clone()) {
                return;
            }
            egui::CentralPanel::default().show(ui, |ui| {
                let mut cx = pages::Ctx { thumbs: &mut s.thumbs, offline: &s.offline, playing: None, logged_in: true, likes: &s.likes, focus_filter: false };
                pages::show(ui, s.nav.current_mut(), &mut cx, &mut s.actions);
            });
        },
        state,
    )
}

/// O caminho inteiro na tela: "Mais" da seção de músicas → lista na ordem do YouTube
/// Music → rolar até o fim pede a continuação → clique toca a lista dali → ⋮ da faixa.
#[test]
fn v210_more_button_opens_the_song_list_with_rows_and_menu() {
    let mut h = page_harness();
    h.run_steps(3);
    // O 1º "Mais" da página é o de Top músicas.
    let first = h.get_all_by_label("Mais").min_by(|a, b| a.rect().top().total_cmp(&b.rect().top())).expect("botão Mais");
    first.click_accesskit();
    h.run_steps(2);
    let target = h.state_mut().actions.drain(..).find_map(|a| if let Action::Browse(t) = a { Some(t) } else { None }).expect("Mais abre a lista");
    assert!(target.browse_id.starts_with("VL"), "{target:?}");
    assert_eq!(target.params.as_deref(), Some("ggMCCAI%3D"), "os params do botão seguem para a lista");

    let st = h.state_mut();
    st.nav.push(Route::Browse(target));
    st.nav.current_mut().content = Some(page("artist_top_songs"));
    h.run_steps(4);
    assert!(painted(&h).iter().any(|t| t.2 == "Músicas em alta"), "título da lista");
    assert!(h.query_by_label_contains("Nada por aqui").is_none(), "a tela não fica vazia");
    assert!(h.query_by_label_contains("Salvar na biblioteca").is_none(), "lista gerada: não há o que salvar");
    let titles = ["Wonderwall", "Don't Look Back In Anger"];
    let tops: Vec<f32> = titles.iter().map(|t| h.get_all_by_label_contains(t).next().unwrap_or_else(|| panic!("falta {t}")).rect().top()).collect();
    assert!(tops[0] < tops[1], "ordem de popularidade");

    // O fim da lista apareceu na tela: pede a próxima página.
    assert!(h.state().actions.iter().any(|a| matches!(a, Action::LoadMore)), "continuação pedida");
    let more = crate::api::innertube::parser::parse_continuation(&fixture("artist_top_songs_cont"));
    let p = h.state_mut().nav.current_mut().page_mut().unwrap();
    p.tracks.extend(more.tracks);
    p.tracks_continuation = more.continuation;
    h.state_mut().actions.clear();
    h.run_steps(3);
    assert!(!h.state().actions.iter().any(|a| matches!(a, Action::LoadMore)), "última página: para de pedir");

    // Clique: o mesmo da linha de álbum/playlist.
    let row = h.get_by_label("Wonderwall — Oasis");
    row.click_accesskit();
    h.run_steps(2);
    let played = h.state_mut().actions.drain(..).find_map(|a| if let Action::PlayTracks { tracks, start, .. } = a { Some((tracks, start)) } else { None });
    let (tracks, start) = played.expect("clique toca");
    assert_eq!((tracks.len(), start, tracks[0].title.as_str()), (9, 0, "Wonderwall"), "a lista inteira entra na fila");

    h.get_by_label("Wonderwall — Oasis").click_secondary();
    h.run_steps(3);
    for item in ["Tocar a seguir", "Adicionar à fila", "Ir para o artista", "Ir para o álbum"] {
        assert!(h.query_by_label_contains(item).is_some(), "menu da faixa sem {item:?}");
    }
}

// ---------------------------------------------------------------------------
// Letras empilhadas e modo vídeo na tela Tocando agora
// ---------------------------------------------------------------------------

struct NpState {
    np: NowPlayingUi,
    thumbs: ThumbCache,
    track: Track,
    lyrics: Load<Option<Lyrics>>,
    prefs: Prefs,
    alts: Alts,
    position: Duration,
    video: VideoView,
    playing: bool,
    theme: usize,
    actions: Vec<Action>,
}

const JA: [(&str, &str, &str); 4] = [
    ("夢を見るのも悪くないでしょう", "yume o miru no mo warukunai deshō", "Sonhar também não faz mal"),
    ("사랑해 그대만을 바라봐요", "saranghae geudaemaneul barabwayo", "Eu te amo, só olho para você"),
    ("Я помню чудное мгновенье", "Ya pomnyu chudnoye mgnovenye", "Lembro do instante maravilhoso"),
    ("plain latin line", "", ""),
];

fn lyrics() -> Lyrics {
    Lyrics::new(JA.iter().enumerate().map(|(i, l)| LyricLine { start_ms: Some(1_000 + i as u64 * 4_000), text: l.0.into() }).collect(), "Fonte: teste")
}

fn alts() -> Alts {
    Alts {
        roman: Load::Ready(JA.iter().map(|l| l.1.to_owned()).collect()),
        trans: Load::Ready(JA.iter().map(|l| l.2.to_owned()).collect()),
        lang: "pt".into(),
    }
}

fn np_harness(w: f32, h: f32) -> Harness<'static, NpState> {
    let rt = Box::leak(Box::new(tokio::runtime::Builder::new_current_thread().build().unwrap()));
    let store = Arc::new(crate::cache::store::Store::in_memory(1).unwrap());
    let state = NpState {
        np: {
            let mut np = NowPlayingUi::default();
            np.open = true;
            np
        },
        thumbs: ThumbCache::new(reqwest::Client::new(), rt.handle().clone(), store),
        track: Track {
            video_id: "aaaaaaaaaaa".into(),
            title: "夢の歌 (Canção)".into(),
            artist: "가수".into(),
            album: Some("Álbum".into()),
            duration: Some(Duration::from_secs(200)),
            is_video: true,
            ..Default::default()
        },
        lyrics: Load::Ready(Some(lyrics())),
        prefs: Prefs::default(),
        alts: Alts::default(),
        position: Duration::from_millis(1_500),
        video: VideoView::default(),
        playing: true,
        theme: 0,
        actions: Vec::new(),
    };
    Harness::builder().with_size(vec2(w, h)).build_ui_state(
        |ui, s: &mut NpState| {
            let ctx = ui.ctx().clone();
            if !themed(&ctx) {
                return;
            }
            super::theme::apply(&ctx, super::theme::presets()[s.theme].2);
            egui::CentralPanel::default().frame(egui::Frame::new()).show(ui, |ui| {
                let view = now_playing::View {
                    track: Some(&s.track),
                    lyrics: &s.lyrics,
                    position: s.position,
                    offset_ms: 0,
                    speed: 1.0,
                    viz: None,
                    prefs: s.prefs,
                    alts: &s.alts,
                    transport: Some(Transport {
                        playing: s.playing,
                        loading: false,
                        duration: Some(Duration::from_secs(200)),
                        can_seek: true,
                        shuffle: false,
                        repeat: Repeat::Off,
                    }),
                    video: s.video.clone(),
                };
                now_playing::show(ui, &mut s.np, view, &mut |_, _, _, _| {}, &mut s.thumbs, &mut s.actions);
            });
        },
        state,
    )
}

/// Textos desenhados agora com o retângulo e o recorte.
fn painted<S>(h: &Harness<'static, S>) -> Vec<(Rect, Rect, String)> {
    let mut out = Vec::new();
    for cs in &h.output().shapes {
        super::app::layout_tests::texts(&cs.shape, cs.clip_rect, &mut out);
    }
    out
}

/// Os botões emitem a preferência e cada versão aparece sob o verso, na ordem pedida e
/// com a mesma altura de linha para japonês, coreano, cirílico e latim.
#[test]
fn v210_stacked_lyrics_order_and_line_height() {
    let mut h = np_harness(1280.0, 720.0);
    h.run_steps(3);
    assert!(h.query_by_label(JA[0].1).is_none() && h.query_by_label(JA[0].2).is_none(), "desligadas: só o original");
    h.get_by_label(lyrics_view::ROMAJI).click_accesskit();
    h.run_steps(1);
    h.get_by_label(lyrics_view::TRANSLATION).click_accesskit();
    h.run_steps(1);
    let a = std::mem::take(&mut h.state_mut().actions);
    assert!(a.iter().any(|a| matches!(a, Action::LyricsRomaji(true))) && a.iter().any(|a| matches!(a, Action::LyricsTranslation(true))), "{a:?}");

    h.state_mut().prefs = Prefs { romaji: true, translate: true, ..Default::default() };
    h.state_mut().alts = alts();
    h.run_steps(4);
    let mut step = Vec::new();
    for (i, (main, roman, trans)) in JA.iter().enumerate().take(3) {
        let (m, r, t) = (h.get_by_label(main).rect(), h.get_by_label(roman).rect(), h.get_by_label(trans).rect());
        assert!(m.top() < r.top() && r.top() < t.top(), "verso {i}: original › romanização › tradução");
        assert!(r.height() < 34.0 && t.height() <= r.height(), "verso {i}: menores que o original");
        // `m` é o verso inteiro: a linha original termina onde a romanização começa.
        step.push((r.top() - m.top(), m.height()));
    }
    assert!(step.windows(2).all(|w| (w[0].0 - w[1].0).abs() < 0.6 && (w[0].1 - w[1].1).abs() < 0.6), "altura de linha consistente entre escritas: {step:?}");
    // Romaji à esquerda de Translation, como na referência.
    assert!(h.get_by_label(lyrics_view::ROMAJI).rect().right() < h.get_by_label(lyrics_view::TRANSLATION).rect().left());
    // Sem versão para o verso latino: nada a mais, nada duplicado.
    let plain = h.get_by_label(JA[3].0).rect();
    assert!(plain.height() < step[0].1 * 0.75, "verso sem versões ocupa só a própria linha");

    // Todos os glifos existem (nada de "tofu") em cada tamanho usado.
    let ctx = h.ctx.clone();
    for (m, r, t) in JA {
        for c in format!("{m}{r}{t}").chars().filter(|c| !c.is_whitespace()) {
            assert!(ctx.fonts_mut(|f| f.has_glyph(&super::theme::font_bold(24.0), c)), "sem glifo para {c:?}");
        }
    }
}

/// A letra fica mais alta quando as versões chegam (ou o estilo/tamanho muda): o verso
/// atual volta para o meio em vez de sair da tela.
#[test]
fn v210_current_line_stays_centered_when_versions_arrive() {
    let mut h = np_harness(1280.0, 720.0);
    let lines: Vec<LyricLine> = (0..40).map(|i| LyricLine { start_ms: Some(1_000 + i * 1_000), text: format!("verso {i}") }).collect();
    h.state_mut().lyrics = Load::Ready(Some(Lyrics::new(lines, "x")));
    h.state_mut().position = Duration::from_millis(25_500);
    let centered = |h: &mut Harness<'static, NpState>, what: &str| {
        h.run_steps(12);
        let y = h.get_by_label("verso 24").rect().center().y;
        assert!((260.0..520.0).contains(&y), "{what}: verso atual em {y}");
    };
    centered(&mut h, "só o original");
    h.state_mut().prefs = Prefs { romaji: true, translate: true, ..Default::default() };
    h.state_mut().alts = Alts { roman: Load::Ready((0..40).map(|i| format!("r{i}")).collect()), trans: Load::Ready((0..40).map(|i| format!("t{i}")).collect()), lang: "pt".into() };
    centered(&mut h, "com as versões");
    h.state_mut().prefs.zoom = -2;
    centered(&mut h, "letra menor");
    h.state_mut().prefs.style = LyricsStyle::Spotlight;
    h.state_mut().prefs.romaji = false;
    centered(&mut h, "sem a romanização");
}

/// Sem versão (ainda carregando, falha do serviço ou letra já latina) a tela fica igual
/// à de antes, sem espaço vazio nem mensagem na letra.
#[test]
fn v210_missing_versions_leave_the_lyrics_clean() {
    let mut h = np_harness(1280.0, 720.0);
    h.run_steps(4);
    let before: Vec<Rect> = JA.iter().map(|l| h.get_by_label(l.0).rect()).collect();
    h.state_mut().prefs = Prefs { romaji: true, translate: true, ..Default::default() };
    for (roman, trans) in [
        (Load::Loading, Load::Loading),
        (Load::Failed("HTTP 429".into()), Load::Failed("cota".into())),
        (Load::Ready(Vec::new()), Load::Ready(Vec::new())),
        (Load::Ready(vec![String::new(); 4]), Load::Ready(vec![String::new(); 4])),
    ] {
        h.state_mut().alts = Alts { roman, trans, lang: "pt".into() };
        h.run_steps(3);
        for (l, r) in JA.iter().zip(&before) {
            assert!(h.get_by_label(l.0).rect().top() - r.top() < 0.6, "a letra não muda de lugar");
        }
        assert!(h.query_by_label_contains("429").is_none() && h.query_by_label_contains("cota").is_none(), "falha não polui a tela");
    }
    // Versão com outra quantidade de versos nunca quebra o desenho.
    h.state_mut().alts = Alts { roman: Load::Ready(vec!["só um".into()]), trans: Load::Ready(vec!["x".into(); 40]), lang: "pt".into() };
    h.run_steps(2);
}

/// Os seis estilos com as três linhas, em dois tamanhos de janela e três temas: nada sai
/// da área da letra, o clique no verso continua pulando para ele e o seletor troca.
#[test]
fn v210_every_style_works_with_stacked_lines() {
    for (w, hh) in [(1280.0, 720.0), (900.0, 480.0)] {
        let mut h = np_harness(w, hh);
        h.state_mut().alts = alts();
        h.run_steps(2);
        for theme in [0, 3, 4] {
            h.state_mut().theme = theme;
            for style in LyricsStyle::ALL {
                for zoom in [-2, 0, 2] {
                    h.state_mut().prefs = Prefs { romaji: true, translate: true, style, zoom };
                    h.run_steps(4);
                    for (r, clip, text) in painted(&h) {
                        if clip.intersects(r) && JA.iter().any(|l| [l.0, l.1, l.2].contains(&text.as_str())) {
                            assert!(r.left() >= clip.left() - 1.5 && r.right() <= clip.right() + 1.5, "{w} {style:?} zoom {zoom}: {text:?} fora da coluna ({r:?} em {clip:?})");
                        }
                    }
                }
                h.state_mut().actions.clear();
                h.get_by_label(JA[1].0).click_accesskit();
                h.run_steps(1);
                assert!(h.state().actions.iter().any(|a| matches!(a, Action::SeekTo(d) if d.as_millis() == 5_000)), "{style:?}");
            }
        }
        h.state_mut().theme = 0;
        h.run_steps(1);
    }
    let mut h = np_harness(1280.0, 720.0);
    h.run_steps(3);
    h.get_by_role_and_label(egui::accesskit::Role::ComboBox, lyrics_view::STYLE).click_accesskit();
    h.run_steps(3);
    h.get_by_label("Spotlight").click_accesskit();
    h.run_steps(2);
    assert!(h.state().actions.iter().any(|a| matches!(a, Action::LyricsStyle(LyricsStyle::Spotlight))));
    h.get_by_label(lyrics_view::ADJUST).click_accesskit();
    h.run_steps(3);
    h.get_by_label(lyrics_view::LARGER).click_accesskit();
    h.run_steps(1);
    assert!(h.state().actions.iter().any(|a| matches!(a, Action::LyricsZoom(1))));
    h.state_mut().prefs.zoom = 2;
    h.run_steps(2);
    assert!(h.get_by_label(lyrics_view::LARGER).accesskit_node().is_disabled(), "no máximo");
}

/// Tempo por palavra: o destaque anda dentro do verso (pinta em dois passes) e só o verso
/// atual custa isso; com LRC simples a tela não pede quadros entre um verso e outro.
#[test]
fn v210_word_highlight_and_idle_cost() {
    let mut h = np_harness(1280.0, 720.0);
    h.run_steps(4);
    let count = |h: &Harness<'static, NpState>| painted(h).iter().filter(|t| t.2 == JA[0].0).count();
    assert_eq!(count(&h), 1, "LRC simples: uma pintura por verso");
    let mut l = lyrics();
    let at = |w: &str| JA[0].0.find(w).unwrap() as u32;
    l.words = vec![vec![LyricWord { start_ms: 1_000, at: 0 }, LyricWord { start_ms: 1_400, at: at("見る") }, LyricWord { start_ms: 2_000, at: at("悪く") }], Vec::new(), Vec::new(), Vec::new()];
    h.state_mut().lyrics = Load::Ready(Some(l));
    h.run_steps(4);
    assert_eq!(count(&h), 2, "por cantar + a parte cantada por cima");

    // Intervalo até o próximo quadro por causa da letra.
    let mut p = super::panel::PanelState::default();
    p.immersive = true;
    p.lyrics = Load::Ready(Some(lyrics()));
    let wake = |p: &super::panel::PanelState, ms: u64, speed| p.lyrics_wake(Duration::from_millis(ms), 0, speed, LyricsStyle::Classic).map(|d| d.as_millis());
    assert_eq!(wake(&p, 1_500, 1.0), Some(3_500), "dorme até o verso seguinte");
    assert_eq!(wake(&p, 1_500, 2.0), Some(1_750), "na velocidade em uso");
    assert_eq!(wake(&p, 15_000, 1.0), None, "depois do último, nada");
    // v2.1.3: os estilos que preenchem a linha animam só até ela acabar.
    let fill = |ms: u64| p.lyrics_wake(Duration::from_millis(ms), 0, 1.0, LyricsStyle::OpacityKaraoke).map(|d| d.as_millis());
    assert_eq!((fill(1_100), fill(4_990)), (Some(33), Some(16)), "preenche e depois dorme até o verso seguinte");
    let Load::Ready(Some(l)) = &h.state().lyrics else { unreachable!() };
    p.lyrics = Load::Ready(Some(l.clone()));
    assert_eq!(wake(&p, 1_500, 1.0), Some(33), "com palavras, ~30 fps só no verso que as tem");
    assert_eq!(wake(&p, 5_500, 1.0), Some(3_500));
    p.immersive = false;
    assert_eq!(wake(&p, 1_500, 1.0), None, "letra fora da tela");
}

/// Janela larga: progresso e botões sob a capa, dentro da coluna; na estreita a barra do
/// player continua com eles.
#[test]
fn v210_transport_sits_under_the_cover() {
    let mut h = np_harness(1280.0, 660.0);
    h.run_steps(3);
    let seek = h.get_by_label(now_playing::SEEK).rect();
    let title = h.get_by_label("夢の歌 (Canção)").rect();
    assert!(seek.top() > title.bottom() && seek.right() < 640.0, "{seek:?} {title:?}");
    h.get_by_label("0:01");
    h.get_by_label("3:20");
    for (name, want) in [("Aleatório", PlayerControl::Shuffle), ("Próxima", PlayerControl::Next), ("Anterior", PlayerControl::Prev), ("Repetir", PlayerControl::Repeat), ("Pausar", PlayerControl::TogglePause)] {
        h.state_mut().actions.clear();
        let n = h.get_by_label(name);
        assert!(n.rect().bottom() <= 660.0 && n.rect().top() > seek.top(), "{name} sob o progresso: {:?}", n.rect());
        n.click_accesskit();
        h.run_steps(2);
        assert!(h.state().actions.iter().any(|a| matches!(a, Action::Player(c) if *c == want)), "{name}: {:?}", h.state().actions);
    }
    let mut h = np_harness(900.0, 480.0);
    h.run_steps(3);
    assert!(h.query_by_label(now_playing::SEEK).is_none(), "estreita: controles só na barra");
}

/// Música | Vídeo só aparece quando há vídeo e o recurso está permitido; o quadro usa a
/// textura recebida com a proporção certa; indisponível = capa e aviso discreto.
#[test]
fn v210_video_switch_frame_and_cover_fallback() {
    for (w, hh) in [(1280.0, 660.0), (900.0, 480.0)] {
        let mut h = np_harness(w, hh);
        h.run_steps(3);
        assert!(h.query_by_label(now_playing::SHOW_VIDEO).is_none(), "recurso desligado: sem seletor");
        // v2.1.3: sem clipe (ou ainda procurando) o seletor fica, com Vídeo desligado.
        for clip in [Clip::Checking, Clip::Missing(now_playing::CLIP_NOT_FOUND)] {
            h.state_mut().video.clip = clip;
            h.run_steps(2);
            assert!(h.get_by_label(now_playing::SHOW_VIDEO).accesskit_node().is_disabled(), "{clip:?}");
            h.get_by_label(now_playing::SHOW_SONG);
        }
        h.state_mut().video.clip = Clip::Yes;
        h.run_steps(2);
        h.get_by_label(now_playing::SHOW_VIDEO).click_accesskit();
        h.run_steps(1);
        assert!(h.state_mut().actions.drain(..).any(|a| matches!(a, Action::ShowVideo(true))));

        // Ligado, ainda sem quadro: área reservada em 16:9 com a espera.
        h.state_mut().video = VideoView { clip: Clip::Yes, on: true, frame: None, phase: Phase::Loading };
        h.run_steps(2);
        let area = h.get_by_label("Vídeo da música").rect();
        assert!((area.width() / area.height() - 16.0 / 9.0).abs() < 0.02, "{area:?}");
        // Vídeo em pé: a área segue a proporção dele.
        let tex = h.ctx.load_texture("t", egui::ColorImage::example(), Default::default());
        h.state_mut().video.frame = Some((tex.id(), vec2(1080.0, 1920.0)));
        h.state_mut().video.phase = Phase::Playing;
        h.run_steps(2);
        let area = h.get_by_label("Vídeo da música").rect();
        assert!((area.width() / area.height() - 0.5625).abs() < 0.02, "{area:?}");
        assert!(h.ctx.content_rect().contains_rect(area));
        assert_eq!(h.state().np.video_px, area.height().round() as u32, "a qualidade Auto sabe o tamanho na tela");
        h.get_by_label(now_playing::FULL_OPEN).click_accesskit();
        h.run_steps(1);
        assert!(h.state_mut().actions.drain(..).any(|a| matches!(a, Action::VideoFull(Some(true)))));

        // Falhou: a capa volta (sem área de vídeo) e o áudio não é tocado.
        h.state_mut().video = VideoView { clip: Clip::Yes, on: true, frame: None, phase: Phase::Unavailable("esta faixa não tem vídeo".into()) };
        h.state_mut().actions.clear();
        h.run_steps(2);
        assert!(h.query_by_label("Vídeo da música").is_none(), "capa de volta");
        h.get_by_label_contains("Vídeo indisponível");
        assert!(h.state().actions.is_empty(), "nada interrompe a música");
        h.get_by_label(now_playing::SHOW_SONG).click_accesskit();
        h.run_steps(1);
        assert!(h.state().actions.iter().any(|a| matches!(a, Action::ShowVideo(false))));
    }
}

/// Tela cheia: o vídeo na proporção, o verso atual com as versões por cima, controles
/// que somem sozinhos tocando e voltam com o mouse, e o botão de sair.
#[test]
fn v210_video_full_screen_overlay_and_idle_controls() {
    let mut h = np_harness(1280.0, 720.0);
    h.state_mut().prefs = Prefs { romaji: true, translate: true, ..Default::default() };
    h.state_mut().alts = alts();
    let tex = h.ctx.load_texture("t", egui::ColorImage::example(), Default::default());
    h.state_mut().video = VideoView { clip: Clip::Yes, on: true, frame: Some((tex.id(), vec2(640.0, 480.0))), phase: Phase::Playing };
    h.state_mut().np.full = true;
    h.run_steps(3);
    let frame = h.output().shapes.iter().find_map(|s| match &s.shape {
        egui::Shape::Rect(r) if r.fill_texture_id() == tex.id() => Some(r.rect),
        egui::Shape::Mesh(m) if m.texture_id == tex.id() => Some(m.calc_bounds()),
        _ => None,
    });
    let frame = frame.expect("quadro desenhado");
    assert!((frame.width() / frame.height() - 4.0 / 3.0).abs() < 0.01 && (frame.height() - h.ctx.content_rect().height()).abs() <= 16.0, "{frame:?}");
    for t in [JA[0].0, JA[0].1, JA[0].2] {
        h.get_by_label(t);
    }
    assert!(h.query_by_label(JA[1].0).is_none(), "só o verso atual por cima do vídeo");
    h.get_by_label(now_playing::SEEK);
    h.get_by_label(now_playing::FULL_LYRICS).click_accesskit();
    h.run_steps(2);
    assert!(h.query_by_label(JA[0].0).is_none(), "letra desligada por cima do vídeo");
    h.get_by_label(now_playing::FULL_LYRICS).click_accesskit();
    // Mouse parado: cada passo do kittest avança 0,25 s.
    h.run_steps(16);
    assert!(h.query_by_label(now_playing::SEEK).is_none(), "controles somem");
    h.get_by_label(JA[0].0);
    h.hover_at(egui::pos2(400.0, 300.0));
    h.run_steps(1);
    h.get_by_label(now_playing::SEEK);
    h.get_by_label(now_playing::FULL_CLOSE).click_accesskit();
    h.run_steps(1);
    assert!(h.state().actions.iter().any(|a| matches!(a, Action::VideoFull(Some(false)))));
    // Pausado, os controles ficam.
    h.state_mut().playing = false;
    h.run_steps(16);
    h.get_by_label(now_playing::SEEK);
}
