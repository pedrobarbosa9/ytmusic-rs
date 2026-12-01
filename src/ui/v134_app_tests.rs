//! v1.3.4 com o app inteiro (`YtmApp`) headless: Song Request fora das
//! Configurações — item da barra lateral (ponto de estado + contador), pílula da
//! barra superior (liga/desliga em 1 clique de qualquer tela), tela dedicada com a
//! fila do chat separada do pool da comunidade (lado a lado em telas largas, abas
//! em 900 px), estado desconectado que leva a Configurações → Integrações e
//! auditoria de layout de 900×560 a 2560×1440 e em 125/150/200%.
//!
//! O estado do Nightbot é o fictício (`nb_fake`, o mesmo do `--shots`); o pool é
//! posto direto na cópia da tela (sem tocar no `library.db` compartilhado).
//!
//! `cargo test v134_ -- --nocapture`

use std::time::Duration;

use eframe::egui::{self, pos2, Rect};
use egui::accesskit::Role;
use egui_kittest::kittest::{NodeT, Queryable};
use egui_kittest::Harness;

use super::layout_tests::{app_harness, audit, collect_controls, find_groups, texts, Variant};
use super::YtmApp;
use crate::audio::controller::PlayerCmd;
use crate::models::{PoolEntry, RequestSource, SavedPlayer, SongRequest, Track};
use crate::nightbot::NbStatus;
use crate::ui::dialogs::{Dialog, SettingsTab};
use crate::ui::panel::PanelTab;
use crate::ui::router::Route;
use crate::ui::song_request::{self as sr, SrTab};

fn harness(w: f32, h: f32, panel: bool) -> Harness<'static, YtmApp> {
    app_harness(Variant { size: [w, h], ppp: 1.0, panel, deps_banner: false })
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

/// Conta fictícia conectada (`mode` = Modo Nightbot) com `pool` músicas no pool.
fn connect(h: &mut Harness<'static, YtmApp>, mode: bool, pool: usize) {
    let app = h.state_mut();
    app.nb_fake = Some(NbStatus { user: Some("MeuCanal".into()), mode, requests_enabled: true, pool_on: true, pool, ..Default::default() });
    app.settings.nightbot_mode = mode;
    app.song_request.pool = (0..pool)
        .map(|i| PoolEntry {
            video_id: format!("pool{i:07}"),
            title: format!("Música do pool {i}"),
            artist: if i == 1 { "Ação Coração".into() } else { "Artista".into() },
            duration: Some(Duration::from_secs(180 + i as u64)),
            requested_by: Some(["fulano", "beltrano", "ジョン"][i % 3].into()),
            added_at: i as i64,
        })
        .collect();
    app.song_request.pool_count = Some(pool);
    h.run_steps(2);
}

/// Fila: atual = pedido do chat; 2 pedidos aguardando; 1 sorteado do pool; 2 do rádio.
fn seed_queue(h: &mut Harness<'static, YtmApp>) {
    let tracks = vec![
        track("cur0000000a", "Pedido tocando agora", Some(("espectador", RequestSource::Current))),
        track("req0000000a", "Pedido um", Some(("fulano", RequestSource::Queue))),
        track("req0000000b", "Pedido dois com um título bem comprido para reticenciar na linha da fila", Some(("ciclano", RequestSource::Queue))),
        track("pool000000a", "Sorteado do pool", Some(("beltrano", RequestSource::Pool))),
        track("rad0000000a", "Faixa do rádio", None),
        track("rad0000000b", "Outra do rádio", None),
    ];
    h.state().player.send(PlayerCmd::Restore(Box::new(SavedPlayer { tracks, index: Some(0), volume: 0.0, ..Default::default() })));
    for _ in 0..100 {
        h.run_steps(1);
        if h.state().player.view().queue.items.len() == 6 && h.state().player.view().queue.items[1].request.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(h.state().player.view().queue.items.len(), 6, "fila semeada");
    h.run_steps(2);
}

fn go(h: &mut Harness<'static, YtmApp>, route: Route) {
    h.state_mut().handle_action(super::Action::Navigate(route));
    h.run_steps(3);
}

fn route(h: &Harness<'static, YtmApp>) -> Route {
    h.state().nav.current().route.clone()
}

fn has_toast(h: &Harness<'static, YtmApp>, part: &str) -> bool {
    h.state().toasts.iter().any(|(t, _)| t.contains(part))
}

fn list_items(h: &Harness<'static, YtmApp>) -> Vec<String> {
    h.query_all_by_role(Role::ListItem).filter_map(|n| n.accesskit_node().label()).collect()
}

#[test]
fn v134_sidebar_opens_song_request_and_disconnected_redirects_to_integrations() {
    let mut h = harness(1280.0, 720.0, false);
    // Sem conta: item cinza, sem contador; pílula "Off" sem interruptor.
    h.get_by_label("Song Request: desligado").click_accesskit();
    h.run_steps(3);
    assert_eq!(route(&h), Route::SongRequest);
    assert_eq!(h.state().nav.current().route.sidebar_index(), Some(3), "item da barra lateral selecionado");
    assert!(h.query_by_label(sr::PILL_TOGGLE).is_none(), "sem conta, a pílula não liga o modo");
    h.get_by_label("Nightbot: Off");
    // Estado inicial limpo: explica o recurso e leva às Configurações → Integrações.
    h.get_by_label("Conecte sua conta do Nightbot");
    assert!(h.query_by_label(sr::MODE_TOGGLE).is_none(), "nada de controles sem conta");
    assert!(h.query_by_label(sr::CHAT_QUEUE).is_none());
    h.get_by_label(sr::CONNECT_CTA).click_accesskit();
    h.run_steps(3);
    match &h.state().dialog {
        Some(Dialog::Settings { tab, .. }) => assert_eq!(*tab, SettingsTab::Integrations),
        _ => panic!("Configurações não abriram"),
    }
    // O formulário de credenciais continua só lá.
    assert!(h.query_all_by_label_contains("Client ID").count() >= 1);
    h.state_mut().handle_dialog(crate::ui::dialogs::DialogAction::Close);
    h.run_steps(2);
    // A pílula (desconectada) também abre a tela, de qualquer lugar.
    go(&mut h, Route::Home);
    h.get_by_label("Nightbot: Off").click_accesskit();
    h.run_steps(3);
    assert_eq!(route(&h), Route::SongRequest);
    // Ligar o modo sem conta (ex.: atalho antigo) também leva às Integrações.
    h.state_mut().handle_action(super::Action::NightbotMode(true));
    h.run_steps(2);
    assert!(matches!(&h.state().dialog, Some(Dialog::Settings { tab: SettingsTab::Integrations, .. })));
    assert!(!h.state().settings.nightbot_mode);
}

#[test]
fn v134_top_pill_toggles_mode_in_one_click_from_any_screen() {
    let mut h = harness(1280.0, 720.0, false);
    connect(&mut h, false, 0);
    seed_queue(&mut h);
    assert_eq!(route(&h), Route::Home);
    h.get_by_label("Nightbot: Off");
    h.get_by_label("Song Request: desligado");
    let toggle = h.get_by_label(sr::PILL_TOGGLE);
    assert_eq!(toggle.accesskit_node().role(), Role::Switch);
    toggle.click_accesskit();
    h.run_steps(3);
    assert!(h.state().settings.nightbot_mode, "1 clique liga");
    assert!(h.state().nb_fake.as_ref().is_some_and(|n| n.mode));
    assert_eq!(route(&h), Route::Home, "ligar não troca de tela");
    // Contador: 2 pedidos do chat aguardando (o sorteado do pool não conta).
    h.get_by_label("Nightbot: Ativo (2)");
    h.get_by_label("Song Request: ativo, 2 pedidos");
    assert!(has_toast(&h, "Modo Nightbot ligado"));
    // De outra tela, desliga com 1 clique.
    go(&mut h, Route::Explore);
    h.get_by_label(sr::PILL_TOGGLE).click_accesskit();
    h.run_steps(3);
    assert!(!h.state().settings.nightbot_mode);
    h.get_by_label("Nightbot: Off");
    assert_eq!(route(&h), Route::Explore);
    // O rótulo da pílula abre a tela dedicada.
    h.get_by_label("Nightbot: Off").click_accesskit();
    h.run_steps(3);
    assert_eq!(route(&h), Route::SongRequest);
}

#[test]
fn v134_song_request_separates_chat_queue_from_community_pool() {
    let mut h = harness(1280.0, 720.0, false);
    connect(&mut h, true, 3);
    seed_queue(&mut h);
    go(&mut h, Route::SongRequest);
    // Cabeçalho de controle da live.
    h.get_by_role_and_label(Role::Switch, sr::MODE_TOGGLE);
    h.get_by_role_and_label(Role::Switch, sr::POOL_SWITCH);
    h.get_by_label_contains("(3 músicas salvas)");
    h.get_by_label(sr::OPEN_SETTINGS);
    // Tocando agora: selo, quem pediu e ações imediatas.
    h.get_by_label(sr::NOW_PLAYING);
    h.get_by_label(sr::BADGE_CHAT);
    h.get_by_label("Pedido por @espectador");
    for b in [sr::SKIP, sr::SKIP_UNPOOL, sr::LYRICS] {
        h.get_by_label(b);
    }
    // Tela larga: fila do chat e pool lado a lado, sem abas.
    h.get_by_label(sr::CHAT_QUEUE);
    h.get_by_label(sr::POOL_TITLE);
    assert!(h.query_all_by_role(Role::Tab).next().is_none(), "sem abas em tela larga");
    let items = list_items(&h);
    assert!(items.iter().any(|l| l.starts_with("#1 Pedido um")), "{items:?}");
    assert!(items.iter().any(|l| l.starts_with("#2 Pedido dois")), "{items:?}");
    assert!(!items.iter().any(|l| l.contains("Sorteado do pool") || l.contains("Faixa do rádio")), "só pedidos do chat na fila: {items:?}");
    assert_eq!(items.iter().filter(|l| l.starts_with("Música do pool")).count(), 3, "{items:?}");
    // Colunas lado a lado: a do pool começa à direita da fila do chat, na mesma altura.
    let chat = h.get_by_label(sr::CHAT_QUEUE).accesskit_node().bounding_box().unwrap();
    let pool = h.get_by_label(sr::POOL_TITLE).accesskit_node().bounding_box().unwrap();
    assert!(pool.x0 > chat.x1 && (pool.y0 - chat.y0).abs() < 4.0, "chat {chat:?} × pool {pool:?}");
    // Promover: o 1º já é o topo; o 2º sobe.
    assert!(h.get_by_label("Promover para o topo: Pedido um").accesskit_node().is_disabled());
    h.get_by_label_contains("Promover para o topo: Pedido dois").click_accesskit();
    h.run_steps(2);
    assert!(has_toast(&h, "Pedido levado ao topo"));
    // Remover da fila: sai da fila do app (e do Nightbot); o contador acompanha.
    h.get_by_label("Remover da fila: Pedido um").click_accesskit();
    for _ in 0..50 {
        h.run_steps(1);
        if h.state().player.view().queue.items.len() == 5 {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    h.run_steps(2);
    assert!(!h.state().player.view().queue.items.iter().any(|t| t.title == "Pedido um"));
    h.get_by_label("Nightbot: Ativo (1)");
    h.get_by_label("Song Request: ativo, 1 pedido");
    // Busca local do pool (sem acento, por quem pediu também).
    h.state_mut().song_request.filter = "acao".into();
    h.run_steps(2);
    let items = list_items(&h);
    assert_eq!(items.iter().filter(|l| l.starts_with("Música do pool")).collect::<Vec<_>>(), ["Música do pool 1 — Ação Coração"]);
    h.state_mut().song_request.filter = "ジョン".into();
    h.run_steps(2);
    assert_eq!(list_items(&h).iter().filter(|l| l.starts_with("Música do pool")).count(), 1, "CJK na busca");
    h.state_mut().song_request.filter.clear();
    h.run_steps(2);
    // Remover uma música do pool e limpar com confirmação.
    h.get_by_label("Tirar Música do pool 0 do pool").click_accesskit();
    h.run_steps(2);
    assert_eq!(h.state().song_request.pool.len(), 2);
    assert!(has_toast(&h, "tirada do pool"));
    h.get_by_label(sr::POOL_CLEAR).click_accesskit();
    h.run_steps(2);
    assert_eq!(h.state().song_request.pool.len(), 2, "1º clique só arma");
    h.get_by_label("Apagar 2?").click_accesskit();
    h.run_steps(2);
    assert!(h.state().song_request.pool.is_empty());
    h.get_by_label("Pool vazio");
    // Abrir letras: painel lateral na aba Letras.
    h.get_by_label(sr::LYRICS).click_accesskit();
    h.run_steps(2);
    assert!(h.state().panel.open && h.state().panel.tab == PanelTab::Lyrics);
    // Ajustes do Nightbot / OBS → Integrações.
    h.get_by_label(sr::OPEN_SETTINGS).click_accesskit();
    h.run_steps(3);
    assert!(matches!(&h.state().dialog, Some(Dialog::Settings { tab: SettingsTab::Integrations, .. })));
}

#[test]
fn v134_compact_window_switches_chat_and_pool_by_tabs() {
    let mut h = harness(900.0, 560.0, false);
    connect(&mut h, true, 4);
    seed_queue(&mut h);
    go(&mut h, Route::SongRequest);
    let tabs: Vec<String> = h.query_all_by_role(Role::Tab).filter_map(|n| n.accesskit_node().label()).collect();
    assert_eq!(tabs, ["Fila do chat (2)", "Pool (4)"]);
    assert_eq!(h.state().song_request.tab, SrTab::Chat);
    assert!(list_items(&h).iter().any(|l| l.starts_with("#1 Pedido um")));
    assert!(h.query_by_label_contains(sr::POOL_FILTER).is_none(), "pool na outra aba");
    h.get_by_role_and_label(Role::Tab, "Pool (4)").click_accesskit();
    h.run_steps(2);
    assert_eq!(h.state().song_request.tab, SrTab::Pool);
    h.get_by_label_contains(sr::POOL_FILTER);
    assert!(!list_items(&h).iter().any(|l| l.starts_with('#')), "fila do chat na outra aba");
    // Ação "Gerenciar pool" de outros lugares abre direto nesta aba.
    h.state_mut().song_request.tab = SrTab::Chat;
    go(&mut h, Route::Home);
    h.state_mut().handle_action(super::Action::OpenNightbotPool);
    h.run_steps(3);
    assert_eq!(route(&h), Route::SongRequest);
    assert_eq!(h.state().song_request.tab, SrTab::Pool);
    h.get_by_label_contains(sr::POOL_FILTER);
    // Fila do chat vazia: explica o que toca a seguir.
    h.get_by_role_and_label(Role::Tab, "Fila do chat (2)").click_accesskit();
    h.state().player.send(PlayerCmd::Requests(Vec::new()));
    for _ in 0..50 {
        h.run_steps(1);
        if sr::chat_queue(&h.state().player.view()).is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    h.run_steps(2);
    h.get_by_label_contains(sr::EMPTY_CHAT);
    h.get_by_label_contains("Pool da comunidade (4 músicas)");
    h.get_by_label("Nightbot: Ativo (0)");
}

#[test]
fn v134_queue_tab_shows_only_compact_card() {
    let mut h = harness(1280.0, 720.0, true);
    connect(&mut h, true, 0);
    seed_queue(&mut h);
    h.state_mut().panel.tab = PanelTab::Queue;
    h.run_steps(3);
    h.get_by_label_contains("Modo Nightbot ativo");
    h.get_by_label_contains("2 pedidos na fila");
    // Pedidos aguardando ficam fora da lista do YouTube Music.
    let rows: Vec<String> = h.query_all_by_role(Role::Button).filter_map(|n| n.accesskit_node().label()).collect();
    assert!(rows.iter().any(|l| l.starts_with("Faixa do rádio")), "{rows:?}");
    assert!(!rows.iter().any(|l| l.starts_with("Pedido um") || l.starts_with("Sorteado do pool")), "{rows:?}");
    h.get_by_label(sr::OPEN_SCREEN).click_accesskit();
    h.run_steps(3);
    assert_eq!(route(&h), Route::SongRequest);
}

/// Na tela Song Request: nenhum texto cortado na horizontal, nenhum controle fora
/// da tela ou sobreposto a outro (a rolagem vertical é esperada).
fn audit_page(h: &Harness<'static, YtmApp>, label: &str) -> Vec<String> {
    let screen = Rect::from_min_size(pos2(0.0, 0.0), h.state().ctx.content_rect().size());
    let tol = 1.5;
    let mut problems = Vec::new();
    let mut all = Vec::new();
    for cs in &h.output().shapes {
        texts(&cs.shape, cs.clip_rect, &mut all);
    }
    for (r, clip, text) in &all {
        if !clip.is_positive() || !clip.intersects(*r) {
            continue;
        }
        if r.left() < clip.left() - tol || r.right() > clip.right() + tol || r.right() > screen.right() + tol {
            problems.push(format!("{label}: texto cortado na horizontal {:?} em {r:?} (recorte {clip:?})", text.chars().take(40).collect::<String>()));
        }
    }
    let ppp = h.state().ctx.pixels_per_point();
    let mut ctrls = Vec::new();
    collect_controls(h.root(), &mut ctrls);
    // Controles das barras fixas (já auditados por `audit`) ficam de fora.
    let mut fixed = Vec::new();
    for group in ["top-bar", "banner", "player-bar"] {
        let mut nodes = Vec::new();
        find_groups(h.root(), group, &mut nodes);
        for n in nodes {
            collect_controls(n, &mut fixed);
        }
    }
    ctrls.retain(|c| !fixed.contains(c));
    // O accesskit não recorta: controles da página rolados para baixo da barra do
    // player (ou acima da barra superior) estão invisíveis e ficam de fora.
    // O accesskit não recorta: o que rolou para baixo da barra do player está invisível.
    let (top, bottom) = (64.0, screen.bottom() - crate::ui::player_bar::BAR_HEIGHT);
    let ctrls: Vec<(Rect, String)> = ctrls
        .into_iter()
        .map(|(r, n)| (Rect::from_min_max((r.min.to_vec2() / ppp).to_pos2(), (r.max.to_vec2() / ppp).to_pos2()), n))
        .filter(|(r, _)| r.bottom() > top && r.top() < bottom)
        .collect();
    for (r, name) in &ctrls {
        if r.left() < -tol || r.right() > screen.right() + tol {
            problems.push(format!("{label}: controle fora da tela {name:?} {r:?}"));
        }
    }
    for (i, (a, na)) in ctrls.iter().enumerate() {
        for (b, nb) in &ctrls[i + 1..] {
            let inter = a.intersect(*b);
            if inter.is_positive() && inter.area() > 4.0 && !a.contains_rect(*b) && !b.contains_rect(*a) {
                problems.push(format!("{label}: {na:?} {a:?} sobrepõe {nb:?} {b:?}"));
            }
        }
    }
    problems
}

#[test]
fn v134_song_request_layout_900_to_2560_and_dpi() {
    let mut problems = Vec::new();
    let mut runs = 0;
    let cases: Vec<([f32; 2], f32, bool)> = vec![
        ([900.0, 560.0], 1.0, false),
        ([900.0, 560.0], 1.0, true),
        ([1280.0, 720.0], 1.0, false),
        ([1280.0, 720.0], 1.0, true),
        ([1920.0, 1080.0], 1.0, true),
        ([2560.0, 1440.0], 1.0, false),
        ([1280.0, 720.0], 1.25, true),
        ([1280.0, 720.0], 1.5, false),
        ([1280.0, 720.0], 2.0, true),
        ([900.0, 560.0], 1.5, false),
    ];
    for (size, ppp, panel) in cases {
        let mut h = app_harness(Variant { size, ppp, panel, deps_banner: false });
        let tag = format!("{size:?} @{ppp}x painel={panel}");
        // Desconectado.
        go(&mut h, Route::SongRequest);
        problems.extend(audit(&h, &format!("{tag} desconectado"), false));
        problems.extend(audit_page(&h, &format!("{tag} desconectado")));
        // Conectado com pedidos e pool (as duas abas em janelas compactas).
        connect(&mut h, true, 5);
        seed_queue(&mut h);
        for tab in [SrTab::Chat, SrTab::Pool] {
            h.state_mut().song_request.tab = tab;
            h.run_steps(2);
            problems.extend(audit(&h, &format!("{tag} {tab:?}"), false));
            problems.extend(audit_page(&h, &format!("{tag} {tab:?}")));
        }
        // Fila do chat vazia.
        h.state_mut().song_request.tab = SrTab::Chat;
        h.state().player.send(PlayerCmd::Requests(Vec::new()));
        for _ in 0..50 {
            h.run_steps(1);
            if sr::chat_queue(&h.state().player.view()).is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        h.run_steps(2);
        problems.extend(audit(&h, &format!("{tag} vazia"), false));
        problems.extend(audit_page(&h, &format!("{tag} vazia")));
        runs += 1;
    }
    println!("{runs} tamanhos × 4 estados auditados, {} problema(s)", problems.len());
    assert!(problems.is_empty(), "problemas de layout:\n{}", problems.join("\n"));
}

/// O `--soak`/`--shots` esperam a tela assentar: Song Request (sem conteúdo a
/// carregar) conta como pronta na hora. Antes do `settled`, o soak esperava 25 s
/// em cada passo depois de abrir a tela (≈ 6 min a mais por ciclo).
#[test]
fn v134_song_request_counts_as_settled_for_soak_and_shots() {
    let mut h = harness(1280.0, 720.0, false);
    go(&mut h, Route::SongRequest);
    let st = h.state().nav.current();
    assert!(st.content.is_none() && !st.loading && st.error.is_none());
    assert!(st.settled());
    assert!(!st.needs_load());
}

#[test]
fn v134_summary_and_pool_filter_rules() {
    use crate::audio::controller::PlayerView;
    let mut view = PlayerView::default();
    let nb = NbStatus { user: Some("c".into()), mode: true, ..Default::default() };
    view.queue.set(
        vec![
            track("a0000000000", "atual", None),
            track("b0000000000", "chat atual do Nightbot", Some(("x", RequestSource::Current))),
            track("c0000000000", "chat", Some(("y", RequestSource::Queue))),
            track("d0000000000", "reserva", Some(("", RequestSource::Playlist))),
        ],
        Some(0),
    );
    let s = sr::Summary::new(&view, &nb);
    assert_eq!((s.waiting, s.pool_next), (2, false));
    assert_eq!(s.pill_label(false), "Nightbot: Ativo (2)");
    assert_eq!(s.pill_label(true), "🎤 Ativo (2)");
    assert_eq!(sr::chat_queue(&view), vec![1, 2]);
    // Modo desligado ou sem conta: nada aguardando, pílula "Off".
    let off = sr::Summary::new(&view, &NbStatus { mode: false, ..nb.clone() });
    assert_eq!((off.mode, off.waiting, off.pill_label(false).as_str()), (false, 0, "Nightbot: Off"));
    let gone = sr::Summary::new(&view, &NbStatus { user: None, ..nb.clone() });
    assert!(!gone.connected && !gone.mode);
    assert!(sr::queue_card_text(&off).is_none());
    // Selos de origem.
    assert_eq!(sr::badge_for(&view.queue.items[1]), Some(sr::BADGE_CHAT));
    assert_eq!(sr::badge_for(&view.queue.items[3]), Some(sr::BADGE_RESERVE));
    assert_eq!(sr::badge_for(&view.queue.items[0]), None);
    let e = |t: &str, a: &str, by: Option<&str>| PoolEntry { video_id: "x".into(), title: t.into(), artist: a.into(), requested_by: by.map(Into::into), ..Default::default() };
    let pool = [e("Canção", "Fulano", None), e("Outra", "Banda", Some("Zé_Ação")), e("夜に駆ける", "YOASOBI", None)];
    assert_eq!(sr::pool_matches(&pool, ""), vec![0, 1, 2]);
    assert_eq!(sr::pool_matches(&pool, "  CANCAO "), vec![0]);
    assert_eq!(sr::pool_matches(&pool, "acao"), vec![1], "quem pediu, sem acento");
    assert_eq!(sr::pool_matches(&pool, "駆"), vec![2]);
    assert!(sr::pool_matches(&pool, "inexistente").is_empty());
}
