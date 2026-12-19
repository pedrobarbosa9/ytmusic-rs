//! v2.1.3: Música | Vídeo sempre à vista (tela Tocando agora e painel lateral), ajustes da
//! letra num botão só com o menos à esquerda, linha de ações da fila sem sobreposição em
//! largura nenhuma, rodapé da barra lateral e setas dos carrosséis.
//!
//! `cargo test v213_ -- --nocapture`

use std::time::{Duration, Instant};

use eframe::egui::{self, vec2, Rect};
use egui_kittest::kittest::{NodeT, Queryable};
use egui_kittest::Harness;

use super::layout_tests::{app_harness, audit, texts, Variant};
use super::YtmApp;
use crate::audio::controller::{PlayerCmd, PlayerView};
use crate::audio::queue::Queue;
use crate::models::{BrowseTarget, Counterpart, ItemKind, LyricLine, Lyrics, MediaItem, SavedPlayer, Section, SectionLayout, Settings, Track};
use crate::ui::actions::Action;
use crate::ui::now_playing::{self, SHOW_SONG, SHOW_VIDEO};
use crate::ui::panel::{Load, PanelTab};
use crate::ui::queue::{self, QueueLikes, QueueUi, EXPORT_QUEUE, SAVE_QUEUE};
use crate::ui::thumbs::ThumbCache;
use crate::ui::{lyrics_view, theme, widgets};
use crate::video::tests::Demo;
use crate::video::Phase;

type App = Harness<'static, YtmApp>;

const VIDEO: &str = "vvvvvvvvvv1";
const SONG: &str = "ssssssssss1";
const CLIP: &str = "cccccccccc1";
const PLAIN: &str = "pppppppppp1";

fn harness(w: f32, h: f32) -> App {
    let mut h = app_harness(Variant { size: [w, h], ppp: 1.0, panel: false, deps_banner: false });
    let app = h.state_mut();
    app.persist = false;
    app.store = std::sync::Arc::new(crate::cache::store::Store::in_memory(1).unwrap());
    app.settings = Settings::default();
    h
}

fn until(h: &mut App, what: &str, f: impl Fn(&YtmApp) -> bool) {
    let t = Instant::now();
    while !f(h.state()) {
        assert!(t.elapsed() < Duration::from_secs(10), "não aconteceu: {what} (vídeo: {:?})", h.state().video.phase());
        std::thread::sleep(Duration::from_millis(5));
        h.run_steps(1);
    }
}

fn track(id: &str, is_video: bool) -> Track {
    Track { video_id: id.into(), title: format!("Faixa {id}"), artist: "Artista".into(), is_video, duration: Some(Duration::from_secs(8)), ..Default::default() }
}

fn lyrics() -> Lyrics {
    let l = |ms, t: &str| LyricLine { start_ms: Some(ms), text: t.into() };
    Lyrics::new(vec![l(1_000, "Primeiro verso"), l(5_000, "Segundo verso")], "Fonte: teste")
}

/// Fila: música com clipe, vídeo, música sem clipe e arquivo do PC.
fn with_queue(h: &mut App, demo: &Demo) {
    let app = h.state_mut();
    app.video = demo.video(app.handle.clone());
    let song = Track { counterpart: Some(Box::new(Counterpart { track: track(CLIP, true), segments: Vec::new() })), ..track(SONG, false) };
    let local = Track { local_path: Some("C:/musicas/a.mp3".into()), ..track("local:abcdef", false) };
    let tracks = vec![song, track(VIDEO, true), track(PLAIN, false), local];
    app.player.send(PlayerCmd::Restore(Box::new(SavedPlayer { tracks, index: Some(0), ..Default::default() })));
    until(h, "fila", |a| a.player.view().current().is_some_and(|t| t.video_id == SONG) && a.panel.video_id.as_deref() == Some(SONG));
    settle(h);
}

/// A resposta do `next` desta faixa chegou (sem clipe) e a letra está pronta.
fn settle(h: &mut App) {
    let app = h.state_mut();
    app.panel.info = Load::Ready(Default::default());
    app.panel.lyrics = Load::Ready(Some(lyrics()));
    h.run_steps(3);
}

fn go_to(h: &mut App, index: usize, id: &'static str) {
    h.state().player.view().queue.index = Some(index);
    until(h, "faixa", move |a| a.panel.video_id.as_deref() == Some(id));
}

/// Estado do "Vídeo" do seletor: `None` = sem seletor; `Some(habilitado)`.
fn video_side(h: &App) -> Option<bool> {
    let n = h.query_by_label(SHOW_VIDEO)?;
    assert!(h.query_by_label(SHOW_SONG).is_some(), "as duas metades aparecem juntas");
    Some(!n.accesskit_node().is_disabled())
}

/// Com o modo vídeo permitido, Música | Vídeo está na tela Tocando agora e no painel lateral
/// em **toda** faixa: com clipe, com vídeo ou (v2.1.4) sem clipe informado, clicável; arquivo do
/// PC ou com a resposta do YouTube a caminho, apagado (e o clique não faz nada). Desligado nas
/// Configurações: some.
#[test]
fn v213_switch_is_always_there_on_both_places() {
    let mut h = harness(1280.0, 720.0);
    let demo = Demo::new(&[VIDEO, CLIP]);
    with_queue(&mut h, &demo);
    for place in ["tela", "painel"] {
        if place == "tela" {
            h.state_mut().handle_action(Action::NowPlaying(Some(true)));
        } else {
            h.state_mut().handle_action(Action::NowPlaying(Some(false)));
            h.state_mut().panel.open = true;
            h.state_mut().panel.tab = PanelTab::Queue;
        }
        for (index, id, want) in [(0, SONG, true), (1, VIDEO, true), (2, PLAIN, true), (3, "local:abcdef", false)] {
            go_to(&mut h, index, id);
            if index == 2 {
                h.state_mut().panel.info = Load::Loading;
                h.run_steps(2);
                assert_eq!(video_side(&h), Some(false), "{place}: ainda procurando");
            }
            settle(&mut h);
            assert_eq!(video_side(&h), Some(want), "{place}: {id}");
            if !want {
                h.get_by_label(SHOW_VIDEO).click_accesskit();
                h.run_steps(2);
                assert!(!h.state().show_video && h.state().video.phase() == Phase::Off, "{place}: {id} sem vídeo não liga nada");
            }
        }
        h.state_mut().settings.video_enabled = false;
        h.run_steps(2);
        assert_eq!(video_side(&h), None, "{place}: desligado nas Configurações");
        h.state_mut().settings.video_enabled = true;
        go_to(&mut h, 0, SONG);
    }
    assert_eq!((h.state().video.started(), demo.traffic()), (0, (0, 0)), "só olhar o seletor não baixa nada");
}

/// No painel o vídeo toca na área dele, com ao menos duas linhas da fila à vista; fechar o
/// painel ou trocar de aba para tudo; o botão do canto abre a tela maior.
#[test]
fn v213_panel_shows_the_video_and_stops_with_it() {
    for (w, hh) in [(1280.0, 720.0), (900.0, 560.0), (1920.0, 1080.0)] {
        let mut h = harness(w, hh);
        let demo = Demo::new(&[VIDEO, CLIP]);
        with_queue(&mut h, &demo);
        go_to(&mut h, 1, VIDEO);
        h.state_mut().panel.open = true;
        settle(&mut h);
        h.get_by_label(SHOW_VIDEO).click_accesskit();
        h.run_steps(1);
        until(&mut h, "quadro no painel", |a| a.video.phase() == Phase::Playing);
        h.run_steps(2);
        let panel = Rect::from_min_max(egui::pos2(w - crate::ui::panel::WIDTH, 64.0), egui::pos2(w, hh - 76.0));
        let video = h.get_by_label("Vídeo da música").rect();
        assert!(panel.contains_rect(video) && video.height() >= 100.0, "{w}x{hh}: {video:?} em {panel:?}");
        let switch = h.get_by_label(SHOW_VIDEO).rect();
        assert!(switch.bottom() <= video.top() && panel.contains_rect(switch), "seletor acima do vídeo");
        let list_top = h.get_by_label(SAVE_QUEUE).rect().bottom();
        assert!(panel.bottom() - list_top >= 100.0, "{w}x{hh}: sobram {} px para a fila", panel.bottom() - list_top);
        let textures = |h: &App| h.ctx.tex_manager().read().allocated().filter(|(_, m)| m.name == "video").count();
        assert_eq!(textures(&h), 1);
        h.state_mut().panel.tab = PanelTab::Lyrics;
        h.run_steps(3);
        assert_eq!(textures(&h), 0, "aba Letra: o vídeo dorme");
        h.state_mut().panel.tab = PanelTab::Queue;
        until(&mut h, "volta", |a| a.video.phase() == Phase::Playing);
        h.state_mut().panel.open = false;
        h.run_steps(3);
        assert_eq!(textures(&h), 0, "painel fechado");
        h.state_mut().panel.open = true;
        until(&mut h, "volta", |a| a.video.phase() == Phase::Playing);
        h.run_steps(2);
        h.get_by_label(now_playing::ENLARGE).click_accesskit();
        h.run_steps(3);
        assert!(h.state().np.open && h.state().show_video, "abre a tela maior, ainda no vídeo");
    }
}

struct QueueState {
    ui: QueueUi,
    view: PlayerView,
    thumbs: ThumbCache,
    actions: Vec<Action>,
    themed: bool,
}

fn queue_harness(width: f32, height: f32, played: usize, embedded: bool) -> Harness<'static, QueueState> {
    let rt = Box::leak(Box::new(tokio::runtime::Builder::new_current_thread().build().unwrap()));
    let store = std::sync::Arc::new(crate::cache::store::Store::in_memory(1).unwrap());
    let thumbs = ThumbCache::new(reqwest::Client::new(), rt.handle().clone(), store);
    let mut q = Queue::default();
    let tracks = (0..played + 6).map(|i| track(&format!("{i:011}"), false)).collect();
    q.set(tracks, Some(played));
    let mut st = QueueUi::default();
    st.embedded = embedded;
    st.video.clip = now_playing::Clip::Yes;
    let state = QueueState {
        ui: st,
        view: PlayerView { queue: q, ..Default::default() },
        thumbs,
        actions: Vec::new(),
        themed: false,
    };
    Harness::builder().with_size(vec2(width, height)).build_ui_state(
        |ui, s: &mut QueueState| {
            if !s.themed {
                theme::install(&ui.ctx().clone());
                s.themed = true;
                return;
            }
            egui::CentralPanel::default().frame(egui::Frame::new()).show(ui, |ui| {
                queue::show(ui, &s.view, &mut s.ui, &mut s.thumbs, None, QueueLikes::NONE, &mut s.actions);
            });
        },
        state,
    )
}

/// `Salvar fila`, `Exportar` e as faixas anteriores: em qualquer largura e com milhares de
/// anteriores, nunca se tocam, nunca saem da coluna e continuam clicáveis.
#[test]
fn v213_queue_actions_never_collide() {
    for embedded in [false, true] {
        for width in [230.0, 260.0, 300.0, 330.0, 356.0, 420.0, 600.0, 860.0] {
            for played in [1, 12, 345, 2_345] {
                let mut h = queue_harness(width, 640.0, played, embedded);
                h.run_steps(4);
                for open in [false, true] {
                    let name = queue::previous_label(played, open);
                    let rects: Vec<Rect> = [SAVE_QUEUE, EXPORT_QUEUE, name.as_str()].iter().map(|n| h.get_by_label(n).rect()).collect();
                    let tag = format!("{width} px, {played} anteriores, aberto={open}: {rects:?}");
                    for (i, a) in rects.iter().enumerate() {
                        assert!(a.left() >= -0.5 && a.right() <= width + 0.5, "fora da coluna — {tag}");
                        for b in &rects[i + 1..] {
                            assert!(!a.shrink(0.5).intersects(b.shrink(0.5)), "sobrepostos — {tag}");
                        }
                    }
                    h.get_by_label(&name).click_accesskit();
                    h.run_steps(3);
                    assert_eq!(h.state().ui.show_previous, !open, "{tag}");
                }
                h.get_by_label(SAVE_QUEUE).click_accesskit();
                h.get_by_label(EXPORT_QUEUE).click_accesskit();
                h.run_steps(2);
                let a = &h.state().actions;
                assert!(a.iter().any(|a| matches!(a, Action::SaveQueueAsPlaylist)) && a.iter().any(|a| matches!(a, Action::ExportQueue)));
            }
        }
    }
}

/// Em toda altura de janela a fila fica com espaço: a capa encolhe e vira miniatura.
#[test]
fn v213_panel_cover_leaves_room_for_the_queue() {
    for height in [362.0, 440.0, 522.0, 640.0, 760.0, 900.0, 1_200.0] {
        let mut h = queue_harness(356.0, height, 3, false);
        h.run_steps(4);
        let top = h.get_by_label(SAVE_QUEUE).rect().bottom();
        let rows = (height - top) / 56.0;
        assert!(rows >= if height < 400.0 { 2.5 } else { 4.0 }, "{height}: só {rows:.1} linhas da fila");
        // O título (da faixa atual, no cabeçalho) não encosta no que vem abaixo.
        let title = h.get_by_label(&format!("Faixa {:011}", 3)).rect();
        let auto = h.get_by_role_and_label(egui::accesskit::Role::Switch, queue::AUTOPLAY).rect();
        assert!(title.bottom() < auto.top() && h.get_by_label(SHOW_VIDEO).rect().bottom() < title.top(), "{height}");
    }
}

/// O menos fica à esquerda e o mais à direita, no tamanho e na sincronia, na tela e no
/// painel; a linha principal da letra tem só romanização, tradução, estilo e os ajustes.
#[test]
fn v213_lyrics_controls_are_grouped_minus_then_plus() {
    let names = [lyrics_view::SMALLER, lyrics_view::NORMAL_SIZE, lyrics_view::LARGER, lyrics_view::SYNC_EARLIER, lyrics_view::SYNC_RESET, lyrics_view::SYNC_LATER];
    for (w, hh) in [(1280.0, 720.0), (960.0, 560.0), (900.0, 560.0)] {
        let mut h = harness(w, hh);
        let demo = Demo::new(&[VIDEO]);
        with_queue(&mut h, &demo);
        for place in ["tela", "painel"] {
            if place == "tela" {
                h.state_mut().handle_action(Action::NowPlaying(Some(true)));
            } else {
                h.state_mut().handle_action(Action::NowPlaying(Some(false)));
                h.state_mut().panel.open = true;
                h.state_mut().panel.tab = PanelTab::Lyrics;
            }
            settle(&mut h);
            let tag = format!("{w}x{hh} {place}");
            for n in names {
                assert!(h.query_by_label(n).is_none(), "{tag}: {n} fora da linha principal");
            }
            // A linha principal não se sobrepõe nem com a sincronia ajustada (botão maior).
            let id = h.state().panel.video_id.clone();
            for offset in [0, -12_500] {
                h.state_mut().lyrics_offset = (id.clone(), offset);
                h.run_steps(2);
                let mut row = vec![h.get_by_label(lyrics_view::ROMAJI).rect(), h.get_by_label(lyrics_view::TRANSLATION).rect()];
                if place == "tela" {
                    row.push(h.get_by_role_and_label(egui::accesskit::Role::ComboBox, lyrics_view::STYLE).rect());
                }
                row.push(h.get_by_label(lyrics_view::ADJUST).rect());
                assert!(row.windows(2).all(|p| p[0].right() + 4.0 <= p[1].left()), "{tag} com {offset}: {row:?}");
                assert!(row.last().unwrap().right() <= w, "{tag}: {row:?}");
            }
            h.state_mut().lyrics_offset = (id, 500);
            h.get_by_label(lyrics_view::ADJUST).click_accesskit();
            h.run_steps(4);
            let r: Vec<Rect> = names.iter().map(|n| h.get_by_label(n).rect()).collect();
            for k in [0, 3] {
                assert!(r[k].right() < r[k + 1].left() && r[k + 1].right() < r[k + 2].left(), "{tag}: menos, meio, mais: {r:?}");
                assert!((r[k].top() - r[k + 2].top()).abs() < 1.0, "{tag}: na mesma linha");
            }
            assert!(r.iter().all(|r| h.ctx.content_rect().contains_rect(*r)), "{tag}: {r:?}");
            h.get_by_label(lyrics_view::SYNC_EARLIER).click_accesskit();
            h.run_steps(2);
            assert_eq!(h.state().lyrics_offset.1, 0, "{tag}: −0,5 s");
            h.get_by_label(lyrics_view::ADJUST).click_accesskit();
            h.run_steps(3);
        }
    }
}

/// Todo texto pintado agora.
fn painted(h: &App) -> Vec<(Rect, Rect, String)> {
    let mut out = Vec::new();
    for cs in &h.output().shapes {
        texts(&cs.shape, cs.clip_rect, &mut out);
    }
    out
}

/// Rodapé da barra lateral: nenhuma playlist é pintada atrás (nem rente) do "Sair da conta",
/// em janela nenhuma, e o botão fica inteiro na tela.
#[test]
fn v213_sidebar_list_ends_above_the_footer() {
    for (w, hh) in [(1280.0, 720.0), (900.0, 560.0), (1920.0, 1080.0), (1097.0, 617.0)] {
        for n in [0, 3, 8, 40] {
            let mut h = harness(w, hh);
            h.state_mut().logged_in = true;
            h.state_mut().sidebar_open = true;
            h.state_mut().playlists = (0..n).map(|i| (format!("PL{i}"), format!("Playlist número {i}"))).collect();
            h.run_steps(4);
            let exit = h.get_by_label("Sair da conta").rect();
            assert!(exit.bottom() <= hh - 76.0 && exit.height() >= 30.0, "{w}x{hh}: {exit:?}");
            for (r, clip, text) in painted(&h) {
                if text.starts_with("Playlist número") && r.intersects(clip) {
                    let seen = r.intersect(clip);
                    assert!(seen.bottom() <= exit.top() - 4.0, "{w}x{hh} com {n}: {text} em {seen:?}, botão em {exit:?}");
                }
            }
        }
    }
}

/// Carrossel com mais itens do que cabem: a seta da direita anda quase uma página, a da
/// esquerda aparece, e no fim a da direita some. Sem sobra, nenhuma das duas.
#[test]
fn v213_rails_have_arrows_only_where_there_is_more() {
    let item = |i: usize| MediaItem {
        title: format!("Álbum {i}"),
        subtitle: "Artista".into(),
        artists: String::new(),
        thumbnail: None,
        kind: ItemKind::Album,
        video_id: None,
        browse: Some(BrowseTarget::new(format!("MPREb_{i}"))),
        play: None,
        explicit: false,
        color: None,
        artist_refs: Vec::new(),
        album_id: None,
        like: None,
    };
    for (layout, count) in [(SectionLayout::Carousel, 12), (SectionLayout::List, 20), (SectionLayout::Carousel, 2)] {
        let rt = Box::leak(Box::new(tokio::runtime::Builder::new_current_thread().build().unwrap()));
        let store = std::sync::Arc::new(crate::cache::store::Store::in_memory(1).unwrap());
        let thumbs = ThumbCache::new(reqwest::Client::new(), rt.handle().clone(), store);
        let sec = Section { title: "Novidades".into(), strapline: None, layout, items: (0..count).map(item).collect(), more: None };
        let mut h = Harness::builder().with_size(vec2(700.0, 400.0)).build_ui_state(
            |ui, s: &mut (ThumbCache, Section, bool)| {
                if !s.2 {
                    theme::install(&ui.ctx().clone());
                    s.2 = true;
                    return;
                }
                egui::CentralPanel::default().show(ui, |ui| {
                    widgets::sections(ui, "t", std::slice::from_ref(&s.1), &mut s.0, None, crate::ui::likes::RowLikes::NONE, &mut Vec::new());
                });
            },
            (thumbs, sec, false),
        );
        h.run_steps(4);
        let (next, prev) = (format!("{} Novidades", widgets::RAIL_NEXT), format!("{} Novidades", widgets::RAIL_PREV));
        assert!(h.query_by_label(&prev).is_none(), "no começo não há para onde voltar");
        if count == 2 {
            assert!(h.query_by_label(&next).is_none(), "coube tudo");
            continue;
        }
        let arrow = h.get_by_label(&next).rect();
        assert!(arrow.right() <= 700.0 && arrow.width() >= 34.0);
        h.get_by_label(&next).click_accesskit();
        h.run_steps(12);
        h.get_by_label(&prev);
        for _ in 0..8 {
            if h.query_by_label(&next).is_some() {
                h.get_by_label(&next).click_accesskit();
                h.run_steps(12);
            }
        }
        assert!(h.query_by_label(&next).is_none(), "{layout:?}: chegou ao fim");
        h.get_by_label(&prev).click_accesskit();
        h.run_steps(12);
        h.get_by_label(&next);
    }
}

/// A tela, o painel e as barras em vários tamanhos e escalas, com faixa sem clipe: nada
/// cortado, fora da tela ou sobreposto.
#[test]
fn v213_layout_audit_without_a_clip() {
    let mut problems = Vec::new();
    for (size, ppp) in [([900.0, 560.0], 1.0), ([960.0, 560.0], 1.0), ([1024.0, 768.0], 1.25), ([1280.0, 720.0], 1.5), ([1920.0, 1080.0], 1.0)] {
        let mut h = app_harness(Variant { size, ppp, panel: false, deps_banner: false });
        h.state_mut().persist = false;
        h.state_mut().store = std::sync::Arc::new(crate::cache::store::Store::in_memory(1).unwrap());
        h.state_mut().settings = Settings::default();
        let demo = Demo::new(&[VIDEO]);
        with_queue(&mut h, &demo);
        go_to(&mut h, 2, PLAIN);
        settle(&mut h);
        for np in [true, false] {
            h.state_mut().handle_action(Action::NowPlaying(Some(np)));
            h.state_mut().panel.open = !np;
            for tab in PanelTab::ALL {
                h.state_mut().np.tab = tab;
                h.state_mut().panel.tab = tab;
                h.run_steps(3);
                let found = audit(&h, &format!("{size:?}@{ppp} {tab:?} tela={np}"), false);
                problems.extend(found.into_iter().filter(|p| !p.contains("— Artista")));
            }
        }
    }
    assert!(problems.is_empty(), "problemas de layout:\n{}", problems.join("\n"));
}

/// A bolinha do volume é um disco cheio e redondo, no fim do preenchimento, nos dois
/// extremos e nos dois desenhos da barra: o retângulo vazado do egui parecia um defeito.
#[test]
fn v213_volume_knob_is_a_solid_disc_inside_the_rail() {
    let mut h = harness(1280.0, 720.0);
    let demo = Demo::new(&[VIDEO]);
    with_queue(&mut h, &demo);
    for np in [false, true] {
        h.state_mut().handle_action(Action::NowPlaying(Some(np)));
        for v in [0.0, 0.5, 1.0] {
            h.state_mut().player_ui.volume = v;
            h.run_steps(3);
            let area = h.get_by_label("Volume").rect();
            let knobs: Vec<egui::epaint::CircleShape> = h
                .output()
                .shapes
                .iter()
                .filter_map(|c| match &c.shape {
                    egui::Shape::Circle(c) if area.expand(1.0).contains(c.center) => Some(*c),
                    _ => None,
                })
                .collect();
            let [k] = knobs[..] else { panic!("uma bolinha só: {knobs:?}") };
            // Contorno por fora do raio: buraco menor que meio pixel, 7 pontos de raio.
            assert!(k.radius > 0.0 && k.radius < 0.5 && (k.radius + k.stroke.width - 7.0).abs() < 0.3, "{k:?}");
            let r = k.radius + k.stroke.width;
            assert!(k.center.x - r >= area.left() - 1.0 && k.center.x + r <= area.right() + 1.0, "tela={np} {v}: {k:?} em {area:?}");
        }
    }
}

/// Estatísticas com a mesma faixa no topo das duas listas: nenhum id repetido (o ⋮ e o
/// polegar de uma linha respondiam pela outra).
#[test]
fn v213_stats_lists_have_their_own_ids() {
    use crate::models::LibraryTab;
    use crate::ui::router::Route;
    let mut h = harness(1280.0, 900.0);
    let store = h.state().store.clone();
    for id in [VIDEO, PLAIN] {
        store.record_play(&track(id, false));
    }
    h.state_mut().handle_action(Action::Navigate(Route::Library(LibraryTab::Stats)));
    until(&mut h, "estatísticas", |a| a.nav.current().settled());
    h.run_steps(4);
    let seen: Vec<String> = painted(&h).into_iter().map(|t| t.2).collect();
    assert!(seen.iter().filter(|t| t.contains(&format!("Faixa {VIDEO}"))).count() >= 2, "a faixa está nas duas listas: {seen:?}");
    assert!(!seen.iter().any(|t| t.contains("use of")), "o egui acusa id repetido: {seen:?}");
}
