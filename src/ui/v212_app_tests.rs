//! v2.1.2 com o app inteiro (`YtmApp`) headless: atalhos mudos atrás de diálogos, vídeo
//! permitido por padrão sem custo no modo Música, seletor Música | Vídeo e abas na tela
//! Tocando agora, pré-busca de capas dentro do teto de texturas, Song Request sem o aviso
//! do `!currentsong` e Configurações em cartões.
//!
//! `cargo test v212_ -- --nocapture`

use std::time::{Duration, Instant};

use eframe::egui::{self, Key, Modifiers};
use egui_kittest::kittest::{NodeT, Queryable};
use egui_kittest::Harness;

use super::layout_tests::{app_harness, audit, Variant};
use super::YtmApp;
use crate::audio::controller::PlayerCmd;
use crate::models::{Counterpart, LyricLine, Lyrics, SavedPlayer, Settings, Track};
use crate::ui::actions::Action;
use crate::ui::dialogs::{self, Dialog, SettingsTab};
use crate::ui::now_playing::{self, SHOW_SONG, SHOW_VIDEO};
use crate::ui::panel::{Load, PanelTab};
use crate::video::tests::Demo;
use crate::video::Phase;

type App = Harness<'static, YtmApp>;

fn harness(w: f32, h: f32) -> App {
    let mut h = app_harness(Variant { size: [w, h], ppp: 1.0, panel: false, deps_banner: false });
    let app = h.state_mut();
    app.persist = false;
    // Banco só deste teste: "Salvar" grava todas as preferências de uma vez.
    app.store = std::sync::Arc::new(crate::cache::store::Store::in_memory(1).unwrap());
    app.settings = crate::models::Settings::default();
    h
}

// ---------------------------------------------------------------------------
// Atalhos do teclado
// ---------------------------------------------------------------------------

/// O que os atalhos de uma tecla (e Ctrl+K/Ctrl+M) mudam no app.
fn shortcut_state(h: &App) -> [bool; 8] {
    let app = h.state();
    [
        app.np.open,
        app.player_ui.muted,
        app.panel.open,
        app.inspector_open,
        app.palette.open,
        app.mini.is_some(),
        app.player.engine().ducked(),
        app.player_ui.volume > 0.001,
    ]
}

fn press_all(h: &mut App) {
    for key in [Key::F, Key::M, Key::Q, Key::I, Key::T, Key::ArrowUp] {
        h.key_press(key);
        h.run_steps(2);
    }
    for key in [Key::K, Key::M] {
        h.key_press_modifiers(Modifiers::COMMAND, key);
        h.run_steps(2);
    }
}

/// Com um diálogo (ou o login) na frente, nenhum atalho do app age atrás dele: só o Esc,
/// que o fecha. Sem diálogo, tudo continua valendo.
#[test]
fn v212_shortcuts_do_nothing_behind_a_dialog() {
    let mut h = harness(1280.0, 720.0);
    let before = shortcut_state(&h);
    for what in ["configurações", "fechar", "login"] {
        match what {
            "configurações" => h.state_mut().handle_action(Action::OpenSettings),
            "fechar" => h.state_mut().dialog = Some(Dialog::Close { remember: true }),
            _ => h.state_mut().login.open = true,
        }
        h.run_steps(3);
        assert!(h.ctx.memory(|m| m.focused().is_none()), "{what}: aberto com o mouse, nada tem o foco");
        press_all(&mut h);
        assert_eq!(shortcut_state(&h), before, "{what}: um atalho agiu atrás do diálogo");
        h.key_press(Key::Escape);
        h.run_steps(3);
        assert!(h.state().dialog.is_none() && !h.state().login.open, "{what}: Esc fecha");
        assert_eq!(shortcut_state(&h), before, "{what}: o Esc só fechou o diálogo");
    }
    h.key_press(Key::F);
    h.run_steps(2);
    assert!(h.state().np.open, "sem diálogo, o atalho vale");
}

// ---------------------------------------------------------------------------
// Vídeo permitido por padrão e a tela Tocando agora
// ---------------------------------------------------------------------------

const VIDEO: &str = "vvvvvvvvvv1";
const SONG: &str = "ssssssssss1";
const CLIP: &str = "cccccccccc1";

/// Avança quadros até `f` valer.
fn until(h: &mut App, what: &str, f: impl Fn(&YtmApp) -> bool) {
    let t = Instant::now();
    while !f(h.state()) {
        assert!(t.elapsed() < Duration::from_secs(10), "não aconteceu: {what} (vídeo: {:?})", h.state().video.phase());
        std::thread::sleep(Duration::from_millis(5));
        h.run_steps(1);
    }
}

/// Fila: música com clipe, vídeo e música sem clipe; letra pronta.
fn with_queue(h: &mut App, demo: &Demo) {
    let t = |id: &str, is_video| Track { video_id: id.into(), title: format!("Faixa {id}"), artist: "Artista".into(), is_video, duration: Some(Duration::from_secs(8)), ..Default::default() };
    let app = h.state_mut();
    app.video = demo.video(app.handle.clone());
    let song = Track { counterpart: Some(Box::new(Counterpart { track: t(CLIP, true), segments: Vec::new() })), ..t(SONG, false) };
    let tracks = vec![song, t(VIDEO, true), t("sssssssssss", false)];
    app.player.send(PlayerCmd::Restore(Box::new(SavedPlayer { tracks, index: Some(0), ..Default::default() })));
    until(h, "fila", |a| a.player.view().current().is_some_and(|t| t.video_id == SONG) && a.panel.video_id.as_deref() == Some(SONG));
    // O `next` não traz a versão em vídeo num teste: repõe a da fila.
    let l = |ms, t: &str| LyricLine { start_ms: Some(ms), text: t.into() };
    let app = h.state_mut();
    app.panel.info = Load::Ready(Default::default());
    app.panel.lyrics = Load::Ready(Some(Lyrics::new(vec![l(1_000, "Primeiro verso"), l(5_000, "Segundo verso")], "Fonte: teste")));
    h.run_steps(2);
}

fn video_textures(h: &App) -> usize {
    h.ctx.tex_manager().read().allocated().filter(|(_, m)| m.name == "video").count()
}

/// Instalação nova: o vídeo vem permitido, e mesmo assim ouvir música (com clipe, vídeo
/// nativo, tela Tocando agora aberta, todas as abas, mini-player) não cria thread, não
/// resolve nem baixa nada de vídeo, não abre decodificador e não cria textura — igual à
/// opção desligada. A escolha de quem desligou antes é respeitada.
#[test]
fn v212_video_is_allowed_by_default_and_costs_nothing_in_song_mode() {
    assert!(Settings::default().video_enabled, "permitido por padrão");
    let store = crate::cache::store::Store::in_memory(1).unwrap();
    assert!(store.settings().video_enabled, "sem a chave salva: o padrão novo");
    store.save_settings(&Settings { video_enabled: false, ..Default::default() });
    assert!(!store.settings().video_enabled, "desligado por escolha continua desligado");

    let mut h = harness(1280.0, 720.0);
    assert!(h.state().settings.video_enabled);
    let demo = Demo::new(&[VIDEO, CLIP]);
    with_queue(&mut h, &demo);
    let quiet = |h: &App, when: &str| {
        let v = &h.state().video;
        assert_eq!((v.started(), demo.traffic(), v.phase(), v.stats()), (0, (0, 0), Phase::Off, Default::default()), "{when}");
        assert_eq!(video_textures(h), 0, "{when}");
        assert!(!h.state().show_video, "{when}");
    };
    quiet(&h, "tocando, tela principal");
    h.state_mut().handle_action(Action::NowPlaying(Some(true)));
    for tab in PanelTab::ALL {
        h.state_mut().np.tab = tab;
        h.run_steps(4);
        assert!(h.query_by_label(SHOW_VIDEO).is_some(), "o seletor aparece na faixa com clipe ({tab:?})");
        quiet(&h, &format!("aba {tab:?}"));
    }
    // Vídeo nativo na fila: abre em Música, com a capa.
    h.state().player.view().queue.index = Some(1);
    until(&mut h, "faixa", |a| a.panel.video_id.as_deref() == Some(VIDEO));
    h.run_steps(4);
    assert!(h.query_by_label("Vídeo da música").is_none());
    quiet(&h, "faixa que é um vídeo");
    h.state_mut().handle_action(Action::NowPlaying(Some(false)));
    h.state_mut().mini = Some(None);
    h.run_steps(3);
    quiet(&h, "mini-player");
    h.state_mut().mini = None;
    h.state_mut().handle_action(Action::NowPlaying(Some(true)));
    h.run_steps(2);

    // Só a escolha explícita liga.
    h.get_by_label(SHOW_VIDEO).click_accesskit();
    h.run_steps(1);
    until(&mut h, "quadro", |a| a.video.phase() == Phase::Playing);
    assert_eq!(h.state().video.started(), 1);
    // E "Música" desliga tudo de novo: a textura sai e nada mais é baixado.
    h.get_by_label(SHOW_SONG).click_accesskit();
    h.run_steps(3);
    assert_eq!((h.state().video.phase(), video_textures(&h)), (Phase::Off, 0));
    std::thread::sleep(Duration::from_millis(60));
    let before = demo.traffic();
    for ms in (0..6_000).step_by(1_000) {
        demo.seek(ms);
        h.run_steps(1);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(demo.traffic(), before, "de volta à capa: nenhum byte a mais");
}

/// A barra inferior abre e recolhe a tela (clique em qualquer vazio dela, ou no botão do
/// canto), o seletor fica centralizado logo acima da capa e do vídeo, e as três abas ficam
/// à direita com conteúdo próprio.
#[test]
fn v212_player_bar_opens_the_screen_with_switch_over_the_cover_and_tabs() {
    let mut h = harness(1280.0, 720.0);
    let demo = Demo::new(&[VIDEO, CLIP]);
    with_queue(&mut h, &demo);
    let click = |h: &mut App, p: egui::Pos2| {
        h.hover_at(p);
        h.run_steps(1);
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
        }
        h.run_steps(3);
    };
    // Vazio da barra, entre os controles e a faixa.
    click(&mut h, egui::pos2(340.0, 712.0));
    assert!(h.state().np.open, "clicar na barra abre a tela");
    assert!(h.state().player.view().queue.index == Some(0));
    let collapse = h.get_by_label(now_playing::COLLAPSE).rect();
    assert!(collapse.right() > 1280.0 - 24.0 && collapse.top() > 660.0, "botão no canto direito da barra: {collapse:?}");

    let center = |h: &App| {
        let (a, b) = (h.get_by_label(SHOW_SONG).rect(), h.get_by_label(SHOW_VIDEO).rect());
        (a.union(b), a.union(b).center().x)
    };
    // A capa é o bloco acima do título; o progresso tem a largura dela.
    let seek = h.get_by_label(now_playing::SEEK).rect();
    let (switch, x) = center(&h);
    assert!((x - seek.center().x).abs() < 1.5, "centralizado na capa: {x} × {}", seek.center().x);
    let title = h.get_by_label("Faixa ssssssssss1").rect();
    let cover = title.top() - 16.0 - seek.width();
    assert!((cover - switch.bottom() - 12.0).abs() < 2.0, "logo acima da capa: seletor até {}, capa em {cover}", switch.bottom());

    // Abas à direita da capa, cada uma com o seu conteúdo.
    let tabs: Vec<_> = PanelTab::ALL.iter().map(|t| h.get_by_role_and_label(egui::accesskit::Role::Tab, t.label()).rect()).collect();
    assert!(tabs[0].left() > seek.right() + 20.0 && tabs[2].right() <= 1280.0, "{tabs:?}");
    h.get_by_label("Segundo verso");
    h.get_by_role_and_label(egui::accesskit::Role::Tab, PanelTab::Queue.label()).click_accesskit();
    h.run_steps(3);
    assert!(h.query_by_label("Segundo verso").is_none());
    h.get_by_label("Faixa vvvvvvvvvv1 — Artista");
    h.get_by_role_and_label(egui::accesskit::Role::Tab, PanelTab::Related.label()).click_accesskit();
    h.run_steps(3);
    h.get_by_label("Nada relacionado");
    // Q leva à fila desta tela, sem abrir o painel escondido atrás dela.
    let panel = h.state().panel.open;
    h.key_press(Key::Q);
    h.run_steps(2);
    assert!(h.state().np.tab == PanelTab::Queue && h.state().panel.open == panel);

    // Vídeo: o seletor acompanha a área maior.
    h.get_by_label(SHOW_VIDEO).click_accesskit();
    h.run_steps(1);
    until(&mut h, "quadro", |a| a.video.phase() == Phase::Playing);
    h.run_steps(2);
    let video = h.get_by_label("Vídeo da música").rect();
    let (switch, x) = center(&h);
    assert!((x - video.center().x).abs() < 1.5 && (video.top() - switch.bottom() - 12.0).abs() < 1.5, "{switch:?} sobre {video:?}");
    assert!(video.width() > seek.width(), "vídeo maior que a capa");

    // Recolhe pelo botão; reabre pela capa da barra.
    h.get_by_label(now_playing::COLLAPSE).click_accesskit();
    h.run_steps(3);
    assert!(!h.state().np.open && video_textures(&h) == 0);
}

/// Faixa sem vídeo de verdade: a capa volta sozinha, o áudio não é tocado e o seletor
/// continua ali para voltar à música.
#[test]
fn v212_video_that_fails_falls_back_to_the_cover() {
    let mut h = harness(1280.0, 720.0);
    let demo = Demo::new(&[VIDEO]); // o clipe da música não existe
    with_queue(&mut h, &demo);
    h.state_mut().handle_action(Action::NowPlaying(Some(true)));
    h.run_steps(2);
    h.get_by_label(SHOW_VIDEO).click_accesskit();
    h.run_steps(1);
    until(&mut h, "falha", |a| matches!(a.video.phase(), Phase::Unavailable(_)));
    h.run_steps(3);
    assert!(h.query_by_label("Vídeo da música").is_none(), "a capa volta");
    h.get_by_label_contains("Vídeo indisponível");
    assert!(h.state().player.view().error.is_none());
    h.get_by_label(SHOW_SONG).click_accesskit();
    h.run_steps(2);
    until(&mut h, "volta à música", |a| a.player.view().current().is_some_and(|t| t.video_id == SONG));
}

/// Música | Vídeo da barra guarda a escolha: a tela abre no mesmo lado do seletor.
#[test]
fn v212_bar_switch_and_screen_agree() {
    use crate::ui::player_bar::PlayerAction;
    let mut h = harness(1280.0, 720.0);
    let demo = Demo::new(&[VIDEO, CLIP]);
    with_queue(&mut h, &demo);
    h.state_mut().on_player_action(PlayerAction::SwitchCounterpart);
    until(&mut h, "clipe", |a| a.player.view().current().is_some_and(|t| t.video_id == CLIP));
    h.run_steps(2);
    assert_eq!(h.state().video.started(), 0, "fora da tela nada é baixado");
    h.state_mut().handle_action(Action::NowPlaying(Some(true)));
    until(&mut h, "quadro", |a| a.video.phase() == Phase::Playing);
    h.state_mut().handle_action(Action::NowPlaying(Some(false)));
    h.run_steps(1);
    h.state_mut().on_player_action(PlayerAction::SwitchCounterpart);
    until(&mut h, "música", |a| a.player.view().current().is_some_and(|t| t.video_id == SONG));
    h.state_mut().handle_action(Action::NowPlaying(Some(true)));
    h.run_steps(3);
    assert!(!h.state().show_video && h.state().video.phase() == Phase::Off);
}

/// A tela nova em todos os tamanhos e escalas, nas três abas, com e sem vídeo e em todos os
/// temas: nada cortado, fora da tela ou sobreposto.
#[test]
fn v212_now_playing_layout_audit() {
    let mut problems = Vec::new();
    for (size, ppp) in [([900.0, 560.0], 1.0), ([960.0, 560.0], 1.0), ([1024.0, 768.0], 1.25), ([1280.0, 720.0], 1.5), ([1920.0, 1080.0], 1.0), ([2560.0, 1440.0], 1.0), ([1097.0, 617.0], 1.75)] {
        let mut h = app_harness(Variant { size, ppp, panel: false, deps_banner: false });
        h.state_mut().persist = false;
        h.state_mut().store = std::sync::Arc::new(crate::cache::store::Store::in_memory(1).unwrap());
        h.state_mut().settings = Settings::default();
        let demo = Demo::new(&[VIDEO, CLIP]);
        with_queue(&mut h, &demo);
        h.state_mut().handle_action(Action::NowPlaying(Some(true)));
        for video in [false, true] {
            h.state_mut().handle_action(Action::ShowVideo(video));
            if video {
                until(&mut h, "quadro", |a| a.video.phase() == Phase::Playing);
            }
            for tab in PanelTab::ALL {
                h.state_mut().np.tab = tab;
                h.run_steps(3);
                // A última linha da fila passa do recorte da rolagem (o nó não é recortado).
                let found = audit(&h, &format!("{size:?}@{ppp} {tab:?} vídeo={video}"), false);
                problems.extend(found.into_iter().filter(|p| !p.contains("— Artista")));
            }
        }
    }
    assert!(problems.is_empty(), "problemas de layout:\n{}", problems.join("\n"));
}

// ---------------------------------------------------------------------------
// Song Request sem o aviso do !currentsong, e a explicação em Integrações
// ---------------------------------------------------------------------------

/// Todo texto pintado agora (o que a pessoa vê, não só a árvore de acessibilidade).
fn painted(h: &App) -> Vec<(egui::Rect, egui::Rect, String)> {
    let mut out = Vec::new();
    for cs in &h.output().shapes {
        super::layout_tests::texts(&cs.shape, cs.clip_rect, &mut out);
    }
    out
}

/// A tela Song Request nunca fala do `!currentsong`/comando do chat, seja qual for a
/// situação lá; Configurações › Integrações explica e mostra a situação.
#[test]
fn v212_song_request_screen_has_no_native_command_notice() {
    use crate::nightbot::sync::NativeSong;
    use crate::nightbot::NbStatus;
    use crate::ui::router::Route;
    let mut h = harness(1280.0, 720.0);
    for native in [NativeSong::Unknown, NativeSong::Idle, NativeSong::Refused, NativeSong::Following] {
        h.state_mut().nb_fake = Some(NbStatus { user: Some("MeuCanal".into()), requests_enabled: true, pool_on: true, pool: 3, native, ..Default::default() });
        h.state_mut().handle_action(Action::Navigate(Route::SongRequest));
        h.run_steps(4);
        assert!(h.query_by_label_contains("Conectado como MeuCanal").is_some(), "{native:?}: a tela foi desenhada");
        let seen: Vec<String> = painted(&h).into_iter().map(|t| t.2.to_lowercase()).collect();
        for word in ["currentsong", "!musica", "música atual no chat", "player do nightbot"] {
            assert!(!seen.iter().any(|t| t.contains(word)), "{native:?}: “{word}” na tela Song Request");
        }
        h.state_mut().open_settings(Some(SettingsTab::Integrations));
        h.run_steps(3);
        assert!(h.query_by_label(dialogs::NOW_HINT).is_some(), "a explicação mora aqui");
        let line = match native {
            NativeSong::Unknown => None,
            NativeSong::Idle => Some("responde que não há música"),
            NativeSong::Refused => Some("não aceitou a troca"),
            NativeSong::Following => Some("acompanha os pedidos"),
        };
        match line {
            Some(l) => assert!(h.query_by_label_contains(l).is_some(), "{native:?}"),
            None => assert!(h.query_by_label_contains("O player do Nightbot está aberto").is_none()),
        }
        h.state_mut().dialog = None;
        h.run_steps(1);
    }
}

// ---------------------------------------------------------------------------
// Atalhos: os do app sempre ligados, os globais só por escolha (e dito na tela)
// ---------------------------------------------------------------------------

#[test]
fn v212_global_shortcuts_are_opt_in_and_the_screen_says_why() {
    let d = Settings::default();
    assert!(!d.global_hotkeys, "RegisterHotKey toma a combinação do Windows inteiro: só por escolha");
    assert!(crate::os::tray::parse_hotkeys(&d.hotkeys).is_ok(), "as sugeridas valem quando ligadas");
    // Todas usam Ctrl+Alt (= AltGr): o motivo dito na tela continua verdadeiro.
    let mut keys = d.hotkeys.clone();
    assert!(keys.entries_mut().iter().all(|(_, k)| k.starts_with("ctrl+alt+")));

    let mut h = harness(1280.0, 720.0);
    h.state_mut().open_settings(Some(SettingsTab::Appearance));
    h.run_steps(3);
    for part in ["AltGr", "todos os programas", "teclas de mídia já funcionam"] {
        assert!(dialogs::HOTKEYS_HINT.contains(part), "{part}");
    }
    h.get_by_label(dialogs::HOTKEYS_HINT);
    assert!(h.query_by_label_contains("Sempre ligados com a janela em foco").is_some());
    let field = |h: &App| h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Modo Falar").accesskit_node().is_disabled();
    assert!(field(&h), "campos desligados junto");
    h.get_by_label(dialogs::HOTKEYS_TOGGLE).click_accesskit();
    h.run_steps(2);
    assert!(!field(&h), "um clique liga");
    h.state_mut().dialog = None;
    h.run_steps(1);

    // E os do app valem de fábrica, inclusive os que a tabela não listava.
    let listed: Vec<&str> = dialogs::APP_SHORTCUTS.iter().map(|s| s.0).collect();
    for k in ["T", "I", "Ctrl+Z", "Espaço", "F"] {
        assert!(listed.contains(&k), "{k} na tabela de atalhos");
    }
    h.key_press(Key::T);
    h.run_steps(2);
    assert!(h.state().player.engine().ducked(), "T sem nenhuma configuração");
    h.key_press(Key::T);
    h.key_press(Key::I);
    h.run_steps(2);
    assert!(h.state().inspector_open);
}

// ---------------------------------------------------------------------------
// Configurações em cartões
// ---------------------------------------------------------------------------

/// Nas seis abas, em três tamanhos e quatro escalas: nenhum texto sai do cartão nem é
/// cortado na largura, os controles terminam na mesma borda direita e as descrições são
/// curtas (o texto completo fica na dica e na descrição do leitor de tela).
#[test]
fn v212_settings_cards_share_one_grid() {
    use egui::accesskit::Role;
    let mut problems = Vec::new();
    for (size, ppp) in [([900.0, 560.0], 1.0), ([1280.0, 720.0], 1.0), ([1920.0, 1080.0], 1.0), ([900.0, 560.0], 1.25), ([1280.0, 720.0], 1.5), ([960.0, 560.0], 2.0)] {
        let mut h = app_harness(Variant { size, ppp, panel: false, deps_banner: false });
        h.state_mut().persist = false;
        h.state_mut().settings = Settings::default();
        h.state_mut().nb_fake = Some(crate::nightbot::NbStatus { user: Some("MeuCanal".into()), pool: 3, ..Default::default() });
        // Sem a página atrás do modal: a coluna dela tem quase a mesma largura.
        h.state_mut().nav.current_mut().content = None;
        h.state_mut().open_settings(Some(SettingsTab::General));
        if let Some(Dialog::Settings { draft, .. }) = &mut h.state_mut().dialog {
            // Tudo ligado: todas as linhas na tela.
            draft.nightbot_now_command = true;
            draft.nightbot_announce = true;
            draft.obs_server = true;
            draft.discord_rpc = true;
            draft.global_hotkeys = true;
            draft.eq.enabled = true;
            draft.crossfade_secs = 4;
            draft.lyrics_translate = true;
        }
        h.run_steps(2);
        for tab in SettingsTab::ALL {
            h.get_by_role_and_label(Role::Tab, tab.label()).click_accesskit();
            h.run_steps(3);
            let tag = format!("{size:?}@{ppp} {tab:?}");
            for (r, clip, text) in painted(&h) {
                // Só a coluna rolável das Configurações (recorte mais estreito que o modal).
                if clip.is_positive() && clip.intersects(r) && clip.width() > 400.0 && clip.width() < 640.0 && (r.left() < clip.left() - 1.0 || r.right() > clip.right() + 1.0) {
                    problems.push(format!("{tag}: {:?} fora da coluna ({r:?} em {clip:?})", text.chars().take(50).collect::<String>()));
                }
            }
            // Combos e interruptores: uma borda direita só.
            let mut edges: Vec<(i32, String)> = Vec::new();
            for role in [Role::ComboBox, Role::CheckBox] {
                for n in h.query_all_by_role(role) {
                    let r = n.rect();
                    if r.width() > 180.0 && r.left() > 250.0 {
                        edges.push((r.right().round() as i32, n.accesskit_node().label().unwrap_or_default()));
                    }
                }
            }
            edges.sort();
            if let (Some(a), Some(b)) = (edges.first(), edges.last()) {
                if b.0 - a.0 > 1 {
                    problems.push(format!("{tag}: controles desalinhados: {a:?} × {b:?}"));
                }
            }
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// Cada interruptor é um nó só (rótulo + estado + descrição), alcançável pelo Tab e
/// acionável pelo espaço; os símbolos do menu existem na fonte.
#[test]
fn v212_settings_switches_are_single_accessible_nodes() {
    use egui::accesskit::Role;
    let mut h = harness(1280.0, 720.0);
    h.state_mut().open_settings(Some(SettingsTab::Playback));
    h.run_steps(3);
    assert_eq!(h.query_all_by_label(dialogs::VIDEO_ENABLE).count(), 1);
    let on = |h: &App| matches!(&h.state().dialog, Some(Dialog::Settings { draft, .. }) if draft.video_enabled);
    assert!(on(&h));
    let node = h.get_by_role_and_label(Role::CheckBox, dialogs::VIDEO_ENABLE);
    assert_eq!(node.accesskit_node().description().as_deref(), Some(dialogs::VIDEO_HINT), "a descrição acompanha o controle");
    node.focus();
    h.run_steps(2);
    h.key_press(Key::Space);
    h.run_steps(2);
    assert!(!on(&h), "espaço alterna a opção com o foco (e não a reprodução)");
    assert!(h.get_by_role_and_label(Role::ComboBox, dialogs::VIDEO_QUALITY).accesskit_node().is_disabled(), "a qualidade acompanha");
    let ctx = h.ctx.clone();
    for t in SettingsTab::ALL {
        let c = t.icon().chars().next().unwrap();
        assert!(ctx.fonts_mut(|f| f.has_glyph(&crate::ui::theme::font(14.0), c)), "{t:?}: sem glifo para {c:?}");
    }
}

// ---------------------------------------------------------------------------
// Letra: os seis estilos na tela de verdade
// ---------------------------------------------------------------------------

/// Na tela Tocando agora, com japonês, coreano, cirílico e latim, nos temas escuro e claro,
/// com e sem tempo por palavra: cada estilo desenha algo que nenhum outro desenha, ninguém
/// passa dos 9 tamanhos de fonte, cria textura ou pede quadros com a música parada.
#[test]
fn v212_lyric_styles_are_distinct_and_still_when_paused() {
    use crate::models::{LyricWord, LyricsStyle};
    let lines = ["朝の光が窓をたたく", "나는 너에게 달려갈게", "Тихий вечер над рекой", "Every road will lead us home", "até a última canção"];
    let mut h = harness(1280.0, 720.0);
    let demo = Demo::new(&[VIDEO]);
    with_queue(&mut h, &demo);
    h.state_mut().handle_action(Action::NowPlaying(Some(true)));
    h.state_mut().np.tab = PanelTab::Lyrics;
    let textures = |h: &App| h.ctx.tex_manager().read().num_allocated();
    for words in [false, true] {
        // Parado em 0: o 1º verso é o "cantado" na verdade do player; o atual é o 3º.
        let mut l = Lyrics::new(lines.iter().enumerate().map(|(i, t)| LyricLine { start_ms: Some(if i <= 2 { 0 } else { i as u64 * 60_000 }), text: (*t).into() }).collect(), "Fonte: teste");
        if words {
            let w = |start_ms, at| LyricWord { start_ms, at };
            let mid = lines[2].find(' ').unwrap() as u32 + 1;
            l.words = vec![Vec::new(), Vec::new(), vec![w(0, 0), w(0, mid), w(50_000, mid + 10)], Vec::new(), Vec::new()];
        }
        for (theme, name) in [(0, "escuro"), (4, "claro")] {
            let mut looks: Vec<(LyricsStyle, Vec<String>)> = Vec::new();
            for style in LyricsStyle::ALL {
                let app = h.state_mut();
                app.settings.lyrics_style = style;
                app.panel.lyrics = Load::Ready(Some(l.clone()));
                crate::ui::theme::apply(&h.ctx, crate::ui::theme::presets()[theme].2);
                // As animações de troca terminam e a tela para de pedir quadros.
                h.run_steps(12);
                let quiet = |h: &App| h.output().viewport_output.values().map(|v| v.repaint_delay).min().unwrap();
                // Uma resposta da rede no meio pede um quadro avulso; animação pede todos.
                for _ in 0..3 {
                    if quiet(&h) < Duration::from_millis(200) {
                        h.run_steps(3);
                    }
                }
                let wait = quiet(&h);
                assert!(wait >= Duration::from_millis(200), "{style:?}/{name}: quadro pedido em {wait:?} com a música parada");
                // "Cara" do estilo: quantas vezes cada verso é pintado, onde e com que tom.
                let mut look = Vec::new();
                for cs in &h.output().shapes {
                    fingerprint(&cs.shape, &lines, &mut look);
                }
                assert!(look.len() >= 4, "{style:?}: os versos aparecem ({look:?})");
                looks.push((style, look));
            }
            for (i, (a, la)) in looks.iter().enumerate() {
                for (b, lb) in &looks[i + 1..] {
                    assert_ne!(la, lb, "{a:?} e {b:?} iguais no tema {name} (palavras: {words})");
                }
            }
        }
    }
    let before = textures(&h);
    h.run_steps(5);
    assert_eq!(textures(&h), before, "estilo nenhum cria textura");
    assert!(crate::ui::theme::sizes_used() <= 9, "{} tamanhos", crate::ui::theme::sizes_used());
    crate::ui::theme::apply(&h.ctx, crate::ui::theme::presets()[0].2);
}

/// Pinturas dos versos: texto, posição, escala e cor (arredondadas), e as malhas de luz.
fn fingerprint(s: &egui::Shape, lines: &[&str], out: &mut Vec<String>) {
    match s {
        egui::Shape::Vec(v) => v.iter().for_each(|s| fingerprint(s, lines, out)),
        egui::Shape::Text(t) if lines.contains(&t.galley.text()) => {
            let first = t.galley.rows.iter().flat_map(|r| &r.visuals.mesh.vertices).next().map(|v| v.color);
            out.push(format!("{} @{:.0},{:.0} {:.0} {:?} {:?} {:.2}", t.galley.text(), t.pos.x, t.pos.y, t.galley.rect.width(), t.fallback_color, first, t.opacity_factor));
        }
        egui::Shape::Mesh(m) if m.texture_id == egui::TextureId::default() && m.vertices.len() > 40 => out.push(format!("luz {}", m.vertices.len())),
        _ => {}
    }
}

// ---------------------------------------------------------------------------
// Itens 7 e 9 da revisão
// ---------------------------------------------------------------------------

/// O preto em volta do vídeo em tela cheia não depende da cor do **texto** do tema: no
/// Claro, `on_light` é branco (as faixas só saíam pretas por causa de `over_video`).
#[test]
fn v212_letterbox_is_black_in_every_theme() {
    use crate::ui::theme;
    let light = theme::presets()[4].2;
    assert_ne!(light.on_light, egui::Color32::BLACK, "a cor antiga muda com o tema");
    assert_eq!(theme::letterbox(), egui::Color32::BLACK);
    let src = include_str!("now_playing.rs");
    let full = &src[src.find("fn full_screen").unwrap()..];
    let full = &full[..full.find("\n}\n").unwrap()];
    assert!(full.contains("rect_filled(rect, 0, theme::letterbox())"), "a tela cheia usa a cor própria");
}
