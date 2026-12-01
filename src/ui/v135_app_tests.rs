//! v1.3.5 com o app inteiro (`YtmApp`) headless: tela Song Request com o botão
//! discreto "Tocar pool agora" (habilitado com ≥ 1 música no pool; liga o Modo
//! Nightbot e o pool se preciso e pede o sorteio à tarefa do Nightbot) e o
//! indicador "o que toca em seguida", atualizado a cada frame pela fila do player
//! e pelo estado do Nightbot.
//!
//! O estado do Nightbot é o fictício (`nb_fake`, o mesmo do `--shots`); o pool é
//! posto direto na cópia da tela (sem tocar no `library.db` compartilhado). O
//! sorteio/toque em si é coberto por `nightbot_v135_*` (mock com estado) e
//! `qa_controller_play_request_starts_now_without_finished`.
//!
//! `cargo test v135_ -- --nocapture`

use std::time::Duration;

use egui::accesskit::Role;
use egui_kittest::kittest::{NodeT, Queryable};
use egui_kittest::Harness;

use super::layout_tests::{app_harness, Variant};
use super::YtmApp;
use crate::audio::controller::{PlayerCmd, PlayerView};
use crate::models::{PoolEntry, RequestSource, SavedPlayer, SongRequest, Track};
use crate::nightbot::NbStatus;
use crate::ui::router::Route;
use crate::ui::song_request::{self as sr, SrTab};
use eframe::egui;

fn harness(w: f32, h: f32) -> Harness<'static, YtmApp> {
    app_harness(Variant { size: [w, h], ppp: 1.0, panel: false, deps_banner: false })
}

fn track(id: &str, title: &str, req: Option<(&str, RequestSource)>) -> Track {
    Track {
        video_id: id.into(),
        title: title.into(),
        artist: "Canal".into(),
        duration: Some(Duration::from_secs(201)),
        request: req.map(|(user, source)| SongRequest { id: format!("req-{id}"), user: Some(user.into()), source }),
        ..Default::default()
    }
}

/// Conta fictícia conectada com `pool` músicas; `active` = Song Request ativo na
/// sessão, `pool_on` = interruptor do pool.
fn connect(h: &mut Harness<'static, YtmApp>, active: bool, pool_on: bool, pool: usize) {
    let app = h.state_mut();
    app.nb_fake = Some(NbStatus { user: Some("MeuCanal".into()), active, requests_enabled: true, pool_on, pool, ..Default::default() });
    app.sr.active = active;
    app.settings.nightbot_pool = pool_on;
    app.song_request.pool = (0..pool)
        .map(|i| PoolEntry {
            video_id: format!("pool{i:07}"),
            title: format!("Música do pool {i}"),
            artist: "Artista".into(),
            duration: Some(Duration::from_secs(180)),
            requested_by: Some("fulano".into()),
            added_at: i as i64,
        })
        .collect();
    app.song_request.pool_count = Some(pool);
    h.run_steps(2);
}

/// Fila: atual = último pedido do chat; depois, `after` (pedidos/pool/rádio).
fn seed(h: &mut Harness<'static, YtmApp>, after: Vec<Track>) {
    let mut tracks = vec![track("cur0000000a", "Último pedido tocando", Some(("espectador", RequestSource::Current)))];
    tracks.extend(after);
    let n = tracks.len();
    let first = tracks.get(1).map(|t| t.video_id.clone());
    h.state().player.send(PlayerCmd::Restore(Box::new(SavedPlayer { tracks, index: Some(0), volume: 0.0, ..Default::default() })));
    settle(h, |v| v.queue.items.len() == n && v.queue.items.get(1).map(|t| t.video_id.clone()) == first);
}

fn settle(h: &mut Harness<'static, YtmApp>, cond: impl Fn(&PlayerView) -> bool) {
    for _ in 0..100 {
        h.run_steps(1);
        if cond(&h.state().player.view()) {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(cond(&h.state().player.view()), "fila não assentou");
    h.run_steps(2);
}

fn go(h: &mut Harness<'static, YtmApp>, route: Route) {
    h.state_mut().handle_action(super::Action::Navigate(route));
    h.run_steps(3);
}

fn hint(h: &Harness<'static, YtmApp>) -> String {
    // Rótulo simples: o texto vem em `value` (botões têm `label`).
    let all: Vec<String> = h
        .query_all_by_label_contains("⏭  ")
        .filter_map(|n| n.accesskit_node().value().or_else(|| n.accesskit_node().label()))
        .filter(|l| l != sr::SKIP)
        .collect();
    assert_eq!(all.len(), 1, "um indicador só: {all:?}");
    all[0].clone()
}

fn has_toast(h: &Harness<'static, YtmApp>, part: &str) -> bool {
    h.state().toasts.iter().any(|(t, _)| t.contains(part))
}

#[test]
fn v135_next_indicator_follows_chat_pool_and_radio_in_real_time() {
    let mut h = harness(1280.0, 720.0);
    connect(&mut h, true, true, 3);
    seed(
        &mut h,
        vec![track("req0000000a", "Pedido um", Some(("fulano", RequestSource::Queue))), track("rad0000000a", "Faixa do rádio", None)],
    );
    go(&mut h, Route::SongRequest);
    assert_eq!(hint(&h), "⏭  Próximo: Pedido do chat (@fulano)");
    // Fila do chat esvaziou (o último pedido é o que toca): a seguir, o pool.
    h.state().player.send(PlayerCmd::Requests(Vec::new()));
    settle(&mut h, |v| sr::chat_queue(v).is_empty());
    assert_eq!(hint(&h), "⏭  Próximo: Pool da comunidade (3 músicas)");
    // O ciclo do Nightbot pôs o sorteado logo depois da atual.
    h.state().player.send(PlayerCmd::Requests(vec![track("pool000000a", "Sorteado", Some(("beltrano", RequestSource::Pool)))]));
    settle(&mut h, |v| v.queue.items.get(1).is_some_and(|t| t.video_id == "pool000000a"));
    assert_eq!(hint(&h), "⏭  Próximo: Pool da comunidade (3 músicas)");
    // Pedido novo do chat fura o pool na hora.
    h.state().player.send(PlayerCmd::Requests(vec![track("req0000000b", "Pedido dois", Some(("ciclano", RequestSource::Queue)))]));
    settle(&mut h, |v| v.queue.items.get(1).is_some_and(|t| t.video_id == "req0000000b"));
    assert_eq!(hint(&h), "⏭  Próximo: Pedido do chat (@ciclano)");
    // Pool desligado e fila do chat vazia: o rádio continua.
    h.state().player.send(PlayerCmd::Requests(Vec::new()));
    settle(&mut h, |v| sr::chat_queue(v).is_empty());
    h.state_mut().nb_fake.as_mut().unwrap().pool_on = false;
    h.run_steps(2);
    assert_eq!(hint(&h), "⏭  Continuando rádio do YouTube Music  •  Pool desativado");
    // Tocar algo do catálogo desativa: o indicador acompanha no mesmo frame.
    let album = vec![track("alb0000000a", "Faixa 1 do álbum", None), track("alb0000000b", "Faixa 2 do álbum", None)];
    h.state_mut().handle_action(super::Action::PlayTracks { tracks: album, start: 0, shuffle: false, playlist_id: None });
    settle(&mut h, |v| v.queue.items.first().is_some_and(|t| t.video_id == "alb0000000a"));
    assert_eq!(hint(&h), "⏭  Continuando a fila do YouTube Music  •  Song Request inativo");
}

#[test]
fn v135_play_pool_button_needs_one_song_and_turns_the_pool_on() {
    let mut h = harness(1280.0, 720.0);
    // Pool vazio: botão visível, mas desabilitado.
    connect(&mut h, true, true, 0);
    go(&mut h, Route::SongRequest);
    let b = h.get_by_role_and_label(Role::Button, sr::POOL_PLAY);
    assert!(b.accesskit_node().is_disabled(), "sem música no pool não toca");
    // 1 música basta; Song Request inativo e pool desligado: o clique ativa a
    // sessão e liga o pool (sorteio contínuo).
    connect(&mut h, false, false, 1);
    h.run_steps(2);
    h.get_by_label(sr::RESUME);
    let b = h.get_by_role_and_label(Role::Button, sr::POOL_PLAY);
    assert!(!b.accesskit_node().is_disabled());
    b.click_accesskit();
    h.run_steps(3);
    let app = h.state();
    assert!(app.sr.active && app.settings.nightbot_pool, "o clique ativa o Song Request e liga o pool");
    let nb = app.nb_fake.clone().unwrap();
    assert!(nb.active && nb.pool_on && nb.pool_active, "{nb:?}");
    assert!(has_toast(&h, "Tocando o pool da comunidade"));
    assert!(hint(&h).contains("Pool da comunidade (1 música)"), "{}", hint(&h));
}

#[test]
fn v135_play_pool_button_in_compact_pool_tab() {
    let mut h = harness(900.0, 560.0);
    connect(&mut h, true, true, 2);
    go(&mut h, Route::SongRequest);
    assert!(h.query_by_label(sr::POOL_PLAY).is_none(), "na aba do chat não aparece");
    h.state_mut().song_request.tab = SrTab::Pool;
    h.run_steps(2);
    h.get_by_role_and_label(Role::Button, sr::POOL_PLAY).click_accesskit();
    h.run_steps(3);
    assert!(has_toast(&h, "Tocando o pool da comunidade"));
    // Sem conta: leva às Integrações em vez de tocar.
    h.state_mut().nb_fake.as_mut().unwrap().user = None;
    h.state_mut().handle_action(super::Action::NightbotPoolPlayNow);
    h.run_steps(2);
    assert!(matches!(&h.state().dialog, Some(crate::ui::dialogs::Dialog::Settings { .. })));
}

#[test]
fn v135_next_hint_rules() {
    let nb = NbStatus { user: Some("c".into()), active: true, pool_on: true, pool: 1, ..Default::default() };
    let mut view = PlayerView::default();
    view.queue.set(vec![track("a0000000000", "atual", Some(("x", RequestSource::Current)))], Some(0));
    // Último pedido tocando, nada depois: o pool (1 música) assume.
    assert_eq!(sr::next_hint(&view, &nb), "Próximo: Pool da comunidade (1 música)");
    assert_eq!(sr::next_hint(&view, &NbStatus { pool: 0, ..nb.clone() }), "Fila vazia  •  Pool vazio");
    assert_eq!(sr::next_hint(&view, &NbStatus { pool_on: false, ..nb.clone() }), "Fila vazia  •  Pool desativado");
    assert_eq!(sr::next_hint(&view, &NbStatus { active: false, ..nb.clone() }), "Song Request inativo");
    // Playlist reserva e pedido sem nome.
    view.queue.set(
        vec![track("a0000000000", "atual", None), track("b0000000000", "reserva", Some(("", RequestSource::Playlist)))],
        Some(0),
    );
    assert_eq!(sr::next_hint(&view, &NbStatus { pool_on: false, ..nb.clone() }), "Próximo: Playlist reserva do Nightbot");
    view.queue.set(vec![track("a0000000000", "atual", None), track("c0000000000", "chat", Some(("", RequestSource::Queue)))], Some(0));
    assert_eq!(sr::next_hint(&view, &nb), "Próximo: Pedido do chat");
}

// ---- aba A seguir limpa, "▶ Tocar fila" e duplo clique --------------------------

/// Ids inválidos de propósito: o resolvedor recusa antes do yt-dlp (o teste
/// nunca baixa nada); a tentativa já prova que a faixa começou.
fn bad(id: &str, title: &str, req: Option<(&str, RequestSource)>) -> Track {
    let mut t = track(id, title, req);
    t.video_id = format!("{id}!");
    t
}

/// Sem `player_meta` na rede durante os cliques de play.
fn quiet_player(h: &mut Harness<'static, YtmApp>) {
    let s = crate::models::Settings { normalize: false, report_history: false, ..h.state().settings.clone() };
    h.state().player.send(PlayerCmd::Settings(Box::new(s)));
}

fn restore(h: &mut Harness<'static, YtmApp>, tracks: Vec<Track>, index: usize) {
    let n = tracks.len();
    let first = tracks[0].video_id.clone();
    h.state().player.send(PlayerCmd::Restore(Box::new(SavedPlayer { tracks, index: Some(index), volume: 0.0, ..Default::default() })));
    settle(h, |v| v.queue.items.len() == n && v.queue.items[0].video_id == first);
}

fn double_click(h: &mut Harness<'static, YtmApp>, label_prefix: &str) {
    let r = h.get_by_label_contains(label_prefix).accesskit_node().bounding_box().unwrap();
    let p = egui::pos2(r.x0 as f32 + 20.0, ((r.y0 + r.y1) / 2.0) as f32);
    h.event(egui::Event::PointerMoved(p));
    h.run_steps(1);
    // O kittest roda um frame (0,25 s) por evento da fila: os dois cliques vão
    // direto no mesmo frame para caber nos 0,3 s do duplo clique do egui.
    for _ in 0..2 {
        for pressed in [true, false] {
            h.input_mut().events.push(egui::Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() });
        }
    }
    h.step();
    h.run_steps(2);
}

#[test]
fn v135_queue_tab_shows_only_current_and_upcoming_youtube_tracks() {
    let mut h = app_harness(Variant { size: [1280.0, 720.0], ppp: 1.0, panel: true, deps_banner: false });
    connect(&mut h, true, true, 2);
    restore(
        &mut h,
        vec![
            track("old0000000a", "Já tocou um", None),
            track("old0000000b", "Já tocou dois", None),
            track("cur0000000b", "Faixa normal atual", None),
            track("req0000000a", "Pedido aguardando", Some(("fulano", RequestSource::Queue))),
            track("pool000000a", "Sorteado do pool", Some(("beltrano", RequestSource::Pool))),
            track("rad0000000a", "Próxima do rádio", None),
        ],
        2,
    );
    h.state_mut().panel.tab = crate::ui::panel::PanelTab::Queue;
    h.run_steps(3);
    let rows: Vec<String> = h.query_all_by_role(Role::Button).filter_map(|n| n.accesskit_node().label()).collect();
    let has = |t: &str| rows.iter().any(|l| l.starts_with(t));
    assert!(has("Faixa normal atual") && has("Próxima do rádio"), "{rows:?}");
    assert!(!has("Já tocou"), "o que já tocou não vira fila: {rows:?}");
    assert!(!has("Pedido aguardando") && !has("Sorteado do pool"), "pedido/pool nunca na A seguir: {rows:?}");
    // Pedido tocando: nem ele entra na lista (só a capa/título no topo).
    restore(
        &mut h,
        vec![track("req0000000b", "Pedido tocando", Some(("x", RequestSource::Current))), track("rad0000000b", "Rádio depois", None)],
        0,
    );
    h.run_steps(2);
    let rows: Vec<String> = h.query_all_by_role(Role::Button).filter_map(|n| n.accesskit_node().label()).collect();
    assert!(rows.iter().any(|l| l.starts_with("Rádio depois")), "{rows:?}");
    assert!(!rows.iter().any(|l| l.starts_with("Pedido tocando")), "{rows:?}");
}

#[test]
fn v135_play_chat_queue_button_starts_first_request_from_stopped_player() {
    let mut h = harness(1280.0, 720.0);
    connect(&mut h, true, true, 1);
    quiet_player(&mut h);
    // Player parado numa faixa normal; 4 pedidos esperando (o caso do uso real).
    let req = |k: usize, u: &str| bad(&format!("req000000{k}"), &format!("Pedido {k}"), Some((u, RequestSource::Queue)));
    let mut tracks = vec![bad("cur0000000c", "Faixa parada", None)];
    tracks.extend(["ana", "bia", "caio", "dani"].iter().enumerate().map(|(k, u)| req(k, u)));
    restore(&mut h, tracks, 0);
    go(&mut h, Route::SongRequest);
    // Uma única ação primária: "▶ Tocar fila" no cabeçalho da fila do chat.
    let b = h.get_by_role_and_label(Role::Button, sr::PLAY_CHAT);
    assert!(!b.accesskit_node().is_disabled());
    assert_eq!(h.query_all_by_label(sr::PLAY_CHAT).count(), 1);
    // A faixa alvo é a última da fila nos cliques abaixo: o id inválido falha e o
    // controlador para nela (com mais faixas ele pularia até 3 em seguida).
    restore(&mut h, vec![bad("cur0000000c", "Faixa parada", None), req(0, "ana")], 0);
    h.get_by_role_and_label(Role::Button, sr::PLAY_CHAT).click_accesskit();
    settle(&mut h, |v| v.queue.index == Some(1) && v.error.is_some());
    assert_eq!(h.state().player.view().current().unwrap().title, "Pedido 0", "começa pelo 1º pedido");
    // Duplo clique num pedido da fila: toca já, mesmo com o player parado.
    restore(&mut h, vec![bad("cur0000000c", "Faixa parada", None), req(0, "ana"), req(1, "bia")], 0);
    double_click(&mut h, "#2 Pedido 1");
    settle(&mut h, |v| v.queue.index == Some(2) && v.error.is_some());
    assert_eq!(h.state().player.view().current().unwrap().title, "Pedido 1");
    // Duplo clique numa música do pool: pede à tarefa do Nightbot (toca já).
    double_click(&mut h, "Música do pool 0 — ");
    assert!(has_toast(&h, "Tocando o pool da comunidade"));
}

#[test]
fn v135_compact_tabs_keep_chat_list_visible_with_play_button() {
    let mut h = harness(900.0, 560.0);
    connect(&mut h, true, true, 3);
    quiet_player(&mut h);
    let mut tracks = vec![bad("cur0000000d", "Faixa parada", None)];
    tracks.push(bad("req000000e", "Pedido único", Some(("eva", RequestSource::Queue))));
    restore(&mut h, tracks, 0);
    go(&mut h, Route::SongRequest);
    // O botão da aba ativa fica na linha das abas: a fila segue visível sem rolar.
    h.get_by_role_and_label(Role::Button, sr::PLAY_CHAT);
    let row = h.get_by_label_contains("#1 Pedido único").accesskit_node().bounding_box().unwrap();
    assert!(row.y1 < 560.0 - 72.0, "fila do chat visível acima da barra do player: {row:?}");
    let tab = h.get_by_role_and_label(Role::Tab, "Fila do chat (1)").accesskit_node().bounding_box().unwrap();
    let btn = h.get_by_role_and_label(Role::Button, sr::PLAY_CHAT).accesskit_node().bounding_box().unwrap();
    assert!((btn.y0 + btn.y1 - tab.y0 - tab.y1).abs() < 12.0, "mesma linha: aba {tab:?} × botão {btn:?}");
    assert!(h.query_by_label(sr::POOL_PLAY).is_none(), "botão do pool só na aba do pool");
}

#[test]
fn v135_sr_playing_rules() {
    let mut view = PlayerView::default();
    view.queue.set(vec![track("a0000000000", "pedido", Some(("x", RequestSource::Current)))], Some(0));
    assert!(sr::sr_playing(&view, true));
    assert!(!sr::sr_playing(&view, false), "parado/pausado: mostra \"Tocar fila\"");
    view.queue.set(vec![track("a0000000000", "normal", None)], Some(0));
    assert!(!sr::sr_playing(&view, true), "tocando a fila normal: o Song Request está parado");
    // "▶ Tocar fila": começa pelo 1º pedido; pedido atual pausado = retoma ele.
    view.queue.set(
        vec![track("a0000000000", "normal", None), track("b0000000000", "pedido", Some(("x", RequestSource::Queue)))],
        Some(0),
    );
    let chat = sr::chat_queue(&view);
    assert!(matches!(sr::play_chat_action(&view, &chat, false), Some(super::Action::PlayIndex(1))));
    assert!(sr::play_chat_action(&view, &chat, true).is_none(), "Song Request tocando: sem botão");
    view.queue.set(vec![track("c0000000000", "pedido pausado", Some(("x", RequestSource::Current)))], Some(0));
    assert!(matches!(sr::play_chat_action(&view, &[], false), Some(super::Action::ResumePlayback)));
    view.queue.set(vec![track("a0000000000", "normal", None)], Some(0));
    assert!(sr::play_chat_action(&view, &[], false).is_none(), "sem pedido: sem botão");
}
