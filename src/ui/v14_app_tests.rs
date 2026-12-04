//! v1.4 com o app inteiro (`YtmApp`) headless: Song Request orientado ao
//! contexto (sem pílula na barra superior nem interruptor "Modo Nightbot") e o
//! atualizador assistido nas Configurações e no aviso ⬆ vX.Y.Z.
//!
//! O estado do Nightbot é o fictício (`nb_fake`, o mesmo do `--shots`). A parte do
//! player/tarefa (o álbum continua sem pool depois de desativar) é coberta por
//! `nightbot_v14_*` (mock com estado + controlador real).
//!
//! `cargo test v14_ -- --nocapture`

use std::time::Duration;

use egui::accesskit::Role;
use egui_kittest::kittest::Queryable;
use egui_kittest::Harness;

use super::layout_tests::{app_harness, Variant};
use super::YtmApp;
use crate::audio::controller::{PlayerCmd, PlayerView};
use crate::models::{MediaItem, PlayTarget, RequestSource, SavedPlayer, SongRequest, Track};
use crate::nightbot::NbStatus;
use crate::ui::actions::Action;
use crate::ui::dialogs::{self, Dialog, UpdateFlow};
use crate::ui::router::Route;
use crate::ui::song_request::{self as sr, SrSession};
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

/// Conta fictícia conectada; o Song Request começa inativo (como toda sessão).
fn connect(h: &mut Harness<'static, YtmApp>) {
    let app = h.state_mut();
    app.nb_fake = Some(NbStatus { user: Some("MeuCanal".into()), requests_enabled: true, pool_on: true, pool: 2, ..Default::default() });
    app.sr = SrSession::default();
    h.run_steps(2);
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
    h.state_mut().handle_action(Action::Navigate(route));
    h.run_steps(3);
}

fn has_toast(h: &Harness<'static, YtmApp>, part: &str) -> bool {
    h.state().toasts.iter().any(|(t, _)| t.contains(part))
}

fn active(h: &Harness<'static, YtmApp>) -> bool {
    let app = h.state();
    assert_eq!(app.sr.active, app.nb_fake.as_ref().is_some_and(|n| n.active), "UI e tarefa (fictícia) em sincronia");
    app.sr.active
}

fn album() -> Vec<Track> {
    vec![track("alb0000000a", "Faixa 1 do álbum", None), track("alb0000000b", "Faixa 2 do álbum", None)]
}

// ---- Song Request orientado ao contexto ------------------------------------------

#[test]
fn v14_top_bar_is_clean_without_nightbot_pill() {
    for w in [900.0, 1280.0] {
        let mut h = harness(w, 720.0);
        connect(&mut h);
        h.state_mut().sr_set_active(true);
        h.run_steps(2);
        assert_eq!(h.query_all_by_label_contains("Nightbot: ").count(), 0, "{w}: sem pílula do Nightbot");
        assert_eq!(h.query_all_by_label_contains("Modo Nightbot").count(), 0, "{w}: sem interruptor");
        assert!(h.query_by_label("Ligar ou desligar o Modo Nightbot").is_none());
        // O acesso direto continua na barra lateral, com o estado.
        h.get_by_label("Song Request: ativo");
    }
}

#[test]
fn v14_entering_song_request_activates_and_catalog_playback_deactivates() {
    let mut h = harness(1280.0, 720.0);
    connect(&mut h);
    assert!(!active(&h), "cada sessão começa inativa");
    h.get_by_label("Song Request: inativo");
    // Entrar na tela (barra lateral) ativa.
    h.get_by_label("Song Request: inativo").click_accesskit();
    h.run_steps(3);
    assert_eq!(h.state().nav.current().route, Route::SongRequest);
    assert!(active(&h));
    assert!(has_toast(&h, "Song Request ativo nesta sessão"));
    h.get_by_label(sr::STATE_ACTIVE);
    assert!(h.query_by_label(sr::RESUME).is_none());
    // Navegar pelas outras abas não interrompe a fila da live.
    for r in [Route::Home, Route::Explore, Route::Library(crate::models::LibraryTab::Playlists)] {
        go(&mut h, r);
        assert!(active(&h), "navegar não desativa");
    }
    // Reproduzir um álbum do YouTube Music desativa já.
    h.state_mut().handle_action(Action::PlayTracks { tracks: album(), start: 0, shuffle: false, playlist_id: None });
    h.run_steps(2);
    assert!(!active(&h), "tocar o catálogo desativa");
    assert!(h.state().sr.left_for_catalog);
    assert!(has_toast(&h, "Song Request pausado"));
    h.get_by_label("Song Request: inativo");
    settle(&mut h, |v| v.queue.items.first().is_some_and(|t| t.video_id == "alb0000000a"));
    // "Retomar Song Request" liga de novo.
    h.state_mut().handle_action(Action::SongRequestResume);
    h.run_steps(2);
    assert!(active(&h));
    assert!(!h.state().sr.left_for_catalog);
    assert!(has_toast(&h, "Song Request retomado"));
}

#[test]
fn v14_every_catalog_play_path_deactivates() {
    let mut h = harness(1280.0, 720.0);
    connect(&mut h);
    // Sem destino de reprodução: o player só reporta erro (nada vai à rede), mas o
    // contexto muda antes do comando, como na reprodução de verdade.
    let item = MediaItem {
        title: "Sem destino".into(),
        subtitle: String::new(),
        artists: String::new(),
        thumbnail: None,
        kind: crate::models::ItemKind::Song,
        video_id: None,
        browse: None,
        play: None,
        explicit: false,
        color: None,
        artist_refs: Vec::new(),
        album_id: None,
        like: None,
    };
    let cases: Vec<(&str, Action)> = vec![
        ("Reproduzir/Aleatório/Rádio", Action::PlayTarget(PlayTarget::default())),
        ("faixa de álbum/busca/Início", Action::PlayItem(Box::new(item))),
        ("chips da aba A seguir", Action::QueueChip(0)),
        ("Downloads", Action::PlayTracks { tracks: album(), start: 1, shuffle: true, playlist_id: Some("OLAK5uy_x".into()) }),
        ("faixa normal da aba A seguir", Action::PlayIndex(0)),
    ];
    for (what, action) in cases {
        h.state_mut().sr_set_active(true);
        h.run_steps(1);
        h.state_mut().handle_action(action);
        h.run_steps(1);
        assert!(!active(&h), "{what} desativa o Song Request");
        assert!(h.state().sr.left_for_catalog, "{what}");
    }
    // Ações que não iniciam reprodução não mexem no contexto.
    h.state_mut().sr_set_active(true);
    for action in [Action::PlayNext(Box::new(track("nxt0000000a", "Depois", None))), Action::Navigate(Route::Explore), Action::SkipCurrent] {
        h.state_mut().handle_action(action);
        h.run_steps(1);
        assert!(active(&h));
    }
}

#[test]
fn v14_playing_from_song_request_activates() {
    let mut h = harness(1280.0, 720.0);
    connect(&mut h);
    let tracks = vec![track("cur0000000a", "Atual", None), track("req0000000a", "Pedido", Some(("fulano", RequestSource::Queue)))];
    h.state().player.send(PlayerCmd::Restore(Box::new(SavedPlayer { tracks, index: Some(0), volume: 0.0, ..Default::default() })));
    settle(&mut h, |v| v.queue.items.len() == 2 && v.queue.items[1].video_id == "req0000000a");
    // Duplo clique num pedido (PlayIndex de uma faixa com pedido) ativa.
    h.state_mut().handle_action(Action::PlayIndex(1));
    h.run_steps(1);
    assert!(active(&h));
    // "▶ Tocar fila" com o pedido atual pausado (ResumePlayback) também.
    h.state_mut().sr_set_active(false);
    h.state_mut().handle_action(Action::ResumePlayback);
    h.run_steps(1);
    assert!(active(&h));
    // "▶ Tocar pool agora" ativa (e liga o pool).
    h.state_mut().sr_set_active(false);
    h.state_mut().settings.nightbot_pool = false;
    h.state_mut().song_request.pool = vec![crate::models::PoolEntry { video_id: "pool0000000".into(), ..Default::default() }];
    h.state_mut().handle_action(Action::NightbotPoolPlayNow);
    h.run_steps(1);
    assert!(active(&h) && h.state().settings.nightbot_pool);
}

#[test]
fn v14_inactive_indicator_and_resume_button_on_screen() {
    let mut h = harness(1280.0, 720.0);
    connect(&mut h);
    go(&mut h, Route::SongRequest);
    assert!(active(&h));
    // Desativado com a tela aberta (ex.: tocou algo pela busca): o indicador
    // muda no mesmo frame e oferece "Retomar".
    h.state_mut().sr_set_active(false);
    h.run_steps(2);
    h.get_by_label(sr::STATE_INACTIVE);
    let b = h.get_by_role_and_label(Role::Button, sr::RESUME);
    b.click_accesskit();
    h.run_steps(3);
    assert!(active(&h));
    h.get_by_label(sr::STATE_ACTIVE);
    // Desconectar zera a sessão.
    h.state_mut().handle_dialog(crate::ui::dialogs::DialogAction::NightbotDisconnect);
    h.run_steps(1);
    assert!(!h.state().sr.active && !h.state().sr.left_for_catalog);
}

#[test]
fn v14_activation_rule_on_entering_the_screen() {
    let fresh = SrSession::default();
    let left = SrSession { active: false, left_for_catalog: true };
    let on = SrSession { active: true, left_for_catalog: false };
    assert!(sr::activates_on_enter(fresh, true, false), "entrar com a conta conectada ativa");
    assert!(sr::activates_on_enter(fresh, true, true), "música qualquer tocando sem ter saído pelo catálogo: ativa");
    assert!(!sr::activates_on_enter(fresh, false, false), "sem conta: nunca");
    assert!(!sr::activates_on_enter(on, true, false), "já ativo: nada a fazer");
    assert!(!sr::activates_on_enter(left, true, true), "o álbum que desativou ainda toca: mostra Retomar");
    assert!(sr::activates_on_enter(left, true, false), "o álbum acabou/parou: entrar ativa de novo");
    // Indicador.
    assert_eq!(sr::state_label(true, true), sr::STATE_ACTIVE);
    assert_eq!(sr::state_label(false, true), sr::STATE_INACTIVE_CATALOG);
    assert_eq!(sr::state_label(false, false), sr::STATE_INACTIVE);
    // Faixa do catálogo na vez (tocando ou pausada) × pedido.
    let mut view = PlayerView::default();
    view.queue.set(vec![track("alb0000000a", "Álbum", None)], Some(0));
    assert!(sr::Playback::new(&view, false, true).catalog, "pausado no álbum");
    assert!(!sr::Playback::new(&view, false, false).catalog, "parado");
    view.queue.set(vec![track("req0000000a", "Pedido", Some(("x", RequestSource::Current)))], Some(0));
    assert!(!sr::Playback::new(&view, true, true).catalog, "pedido não é catálogo");
}

#[test]
fn v14_inactive_catalog_state_renders_resume() {
    struct St {
        view: PlayerView,
        nb: NbStatus,
        ui: sr::SongRequestUi,
        thumbs: Option<crate::ui::thumbs::ThumbCache>,
        out: Vec<Action>,
    }
    let rt = Box::leak(Box::new(tokio::runtime::Builder::new_current_thread().build().unwrap()));
    let store = std::sync::Arc::new(crate::cache::store::Store::in_memory(1).unwrap());
    let thumbs = crate::ui::thumbs::ThumbCache::new(reqwest::Client::new(), rt.handle().clone(), store);
    let mut view = PlayerView::default();
    view.queue.set(album(), Some(0));
    let nb = NbStatus { user: Some("MeuCanal".into()), active: false, pool_on: true, pool: 2, ..Default::default() };
    let state = St { view, nb, ui: Default::default(), thumbs: Some(thumbs), out: Vec::new() };
    // 610 px = área central de uma janela de 900 px (o caso mais apertado).
    let mut h = Harness::builder().with_size(egui::vec2(610.0, 720.0)).build_ui_state(
        |ui, s: &mut St| {
            let ctx = ui.ctx().clone();
            let id = egui::Id::unique("v14-themed");
            if !ctx.data(|d| d.get_temp::<bool>(id).unwrap_or(false)) {
                crate::ui::theme::install(&ctx);
                ctx.data_mut(|d| d.insert_temp(id, true));
            }
            let pb = sr::Playback::new(&s.view, true, true);
            egui::CentralPanel::default().show(ui, |ui| {
                sr::show(ui, &mut s.ui, &s.view, &s.nb, pb, "", s.thumbs.as_mut().unwrap(), &mut s.out);
            });
        },
        state,
    );
    h.run_steps(3);
    let label = h.get_by_label(sr::STATE_INACTIVE_CATALOG).rect();
    assert!(h.query_all_by_label_contains("Song Request inativo").count() >= 1, "dica e indicador do próximo");
    let resume = h.get_by_role_and_label(Role::Button, sr::RESUME).rect();
    let link = h.get_by_label(sr::OPEN_SETTINGS).rect();
    assert!(resume.right() <= 610.0 && !resume.intersects(link) && !resume.intersects(label), "{label:?} {resume:?} {link:?}");
    h.get_by_role_and_label(Role::Button, sr::RESUME).click_accesskit();
    h.run_steps(1);
    assert!(h.state().out.iter().any(|a| matches!(a, Action::SongRequestResume)));
}

// ---- atualizador assistido -------------------------------------------------------

/// Release fictícia com o pacote Windows x64 (75 MB) e o `.sha256`.
fn release_with_package() -> crate::api::github::Release {
    let base = "https://github.com/pedrobarbosa9/ytmusic-rs/releases/download/v9.9.9";
    let json = serde_json::json!({
        "tag_name": "v9.9.9",
        "assets": [
            {"name": "ytmusic-rs-v9.9.9-windows-x64.zip", "browser_download_url": format!("{base}/ytmusic-rs-v9.9.9-windows-x64.zip"), "size": 74_935_123u64},
            {"name": "ytmusic-rs-v9.9.9-windows-x64.zip.sha256", "browser_download_url": format!("{base}/ytmusic-rs-v9.9.9-windows-x64.zip.sha256"), "size": 99}
        ]
    });
    crate::api::github::parse_release(json.to_string().as_bytes()).unwrap().unwrap()
}

fn dialog_flow(h: &Harness<'static, YtmApp>) -> Option<UpdateFlow> {
    match &h.state().dialog {
        Some(Dialog::AppUpdate { flow, .. }) => Some(flow.clone()),
        Some(Dialog::Settings { about, .. }) => Some(about.flow.clone()),
        _ => None,
    }
}

#[test]
fn v14_update_notice_opens_assisted_updater_with_progress_and_cancel() {
    let mut h = harness(1280.0, 720.0);
    h.state_mut().app_update = Some(release_with_package());
    h.run_steps(2);
    h.get_by_label("⬆ v9.9.9").click_accesskit();
    h.run_steps(3);
    assert!(matches!(&h.state().dialog, Some(Dialog::AppUpdate { version, package: Some(Some(74_935_123)), .. }) if version == "9.9.9"));
    h.get_by_label(dialogs::UPDATE_TITLE);
    h.get_by_label_contains("→ 9.9.9");
    h.get_by_label_contains("pacote Windows x64, 71,5 MB");
    h.get_by_role_and_label(Role::Button, dialogs::OPEN_RELEASES);
    // Baixando: barra com MB e porcentagem, e "Cancelar download".
    h.state_mut().update_state = UpdateFlow::Downloading { done: 37_467_561, total: 74_935_222 };
    h.run_steps(2);
    assert!(matches!(dialog_flow(&h), Some(UpdateFlow::Downloading { .. })), "fluxo renovado a cada frame");
    h.get_by_label_contains("35,7 MB de 71,5 MB  (50%)");
    h.get_by_role_and_label(Role::Button, dialogs::UPDATE_CANCEL);
    assert!(h.query_by_label(dialogs::UPDATE_INSTALL).is_none(), "sem instalar de novo durante o download");
    // Conferindo e extraindo: cancelável também.
    for (flow, text) in [(UpdateFlow::Verifying, "Conferindo o SHA-256"), (UpdateFlow::Extracting, "Extraindo com segurança")] {
        h.state_mut().update_state = flow;
        h.run_steps(2);
        h.get_by_label_contains(text);
        h.get_by_role_and_label(Role::Button, dialogs::UPDATE_CANCEL);
    }
    // Pronto: "Reiniciar e atualizar".
    h.state_mut().update_state = UpdateFlow::Ready("9.9.9".into());
    h.run_steps(2);
    h.get_by_label_contains("baixada e conferida (SHA-256 ok)");
    h.get_by_role_and_label(Role::Button, dialogs::UPDATE_RESTART);
    // Falha do hash: mensagem clara e "Baixar e instalar" de novo.
    h.state_mut().update_state = UpdateFlow::Failed("Atualização não concluída: o SHA-256 do pacote baixado não confere".into());
    h.run_steps(2);
    h.get_by_label_contains("não confere");
    h.get_by_role_and_label(Role::Button, dialogs::UPDATE_INSTALL);
    h.get_by_label(dialogs::UPDATE_CLOSE).click_accesskit();
    h.run_steps(2);
    assert!(h.state().dialog.is_none());
}

#[test]
fn v14_updater_outside_the_package_offers_the_manual_path() {
    let mut h = harness(1280.0, 720.0);
    h.state_mut().app_update = Some(release_with_package());
    h.state_mut().handle_action(Action::OpenAppUpdate);
    h.run_steps(2);
    // O exe dos testes não é o pacote portátil (nome e pasta): nada é baixado.
    h.get_by_role_and_label(Role::Button, dialogs::UPDATE_INSTALL).click_accesskit();
    h.run_steps(3);
    assert!(h.state().update_job.is_none(), "nenhum download fora do pacote");
    match dialog_flow(&h) {
        Some(UpdateFlow::Manual(msg)) => assert!(msg.starts_with("O executável foi renomeado") || msg.starts_with("Esta cópia"), "{msg}"),
        other => panic!("esperava o caminho manual: {other:?}"),
    }
    h.get_by_role_and_label(Role::Button, dialogs::UPDATE_OPEN_FOLDER);
    h.get_by_role_and_label(Role::Button, dialogs::OPEN_RELEASES);
    // Pasta protegida (mensagem do apply::not_writable_message).
    let denied = crate::update::apply::not_writable_message(
        std::path::Path::new(r"C:\Program Files\ytmusic-rs"),
        &std::io::Error::from(std::io::ErrorKind::PermissionDenied),
    );
    h.state_mut().update_state = UpdateFlow::Manual(denied);
    h.run_steps(2);
    h.get_by_label_contains("sem permissão de escrita");
    // Release sem pacote: só a página.
    let mut r = release_with_package();
    r.package = None;
    h.state_mut().app_update = Some(r);
    h.state_mut().update_state = UpdateFlow::Idle;
    h.run_steps(2);
    assert!(h.query_by_label(dialogs::UPDATE_INSTALL).is_none());
    h.get_by_label_contains("não publicou o pacote Windows x64");
}

#[test]
fn v14_settings_system_tab_hosts_the_updater() {
    let mut h = harness(1280.0, 720.0);
    h.state_mut().app_update = Some(release_with_package());
    h.state_mut().open_settings(Some(crate::ui::dialogs::SettingsTab::System));
    h.run_steps(3);
    h.get_by_label(dialogs::CHECK_UPDATE);
    h.get_by_label(dialogs::UPDATE_TOGGLE);
    h.get_by_label("Versão 9.9.9 disponível");
    h.get_by_role_and_label(Role::Button, dialogs::UPDATE_INSTALL);
    h.state_mut().update_state = UpdateFlow::Downloading { done: 10 * 1_048_576, total: 40 * 1_048_576 };
    h.run_steps(2);
    h.get_by_label_contains("10,0 MB de 40,0 MB  (25%)");
    h.get_by_role_and_label(Role::Button, dialogs::UPDATE_CANCEL).click_accesskit();
    h.run_steps(2);
    // Geral & Janela não tem mais a seção.
    h.get_by_role_and_label(Role::Tab, crate::ui::dialogs::SettingsTab::General.label()).click_accesskit();
    h.run_steps(2);
    assert!(h.query_by_label(dialogs::CHECK_UPDATE).is_none());
    assert_eq!(dialogs::mb_label(74_935_123), "71,5 MB");
}

/// Modal do atualizador e tela Song Request inativa em 900×560 e 1280×720 (100% e
/// 150%): nada cortado nem sobreposto nas barras fixas e no modal inteiro.
#[test]
fn v14_layout_updater_modal_and_inactive_song_request() {
    let mut problems = Vec::new();
    for (size, ppp) in [([900.0, 560.0], 1.0), ([1280.0, 720.0], 1.0), ([1280.0, 720.0], 1.5)] {
        let mut h = app_harness(Variant { size, ppp, panel: false, deps_banner: false });
        connect(&mut h);
        go(&mut h, Route::SongRequest);
        h.state_mut().sr_set_active(false);
        h.state_mut().sr.left_for_catalog = true;
        h.run_steps(2);
        // O botão "Retomar" fica inteiro dentro da janela (o rótulo é que reticencia).
        let r = h.get_by_role_and_label(Role::Button, sr::RESUME).rect();
        if r.right() > size[0] - 8.0 || r.width() < 60.0 {
            problems.push(format!("Retomar fora do cartão {size:?}@{ppp}: {r:?}"));
        }
        let link = h.get_by_label(sr::OPEN_SETTINGS).rect();
        if link.intersects(r) {
            problems.push(format!("Retomar sobre o atalho das Configurações {size:?}@{ppp}: {r:?} × {link:?}"));
        }
        let state = h.get_by_label_contains("Inativo — ").rect();
        if state.intersects(r) {
            problems.push(format!("rótulo sob o Retomar {size:?}@{ppp}: {state:?} × {r:?}"));
        }
        problems.extend(super::layout_tests::audit(&h, &format!("song request inativo {size:?}@{ppp}"), false));
        h.state_mut().app_update = Some(release_with_package());
        h.state_mut().update_state = UpdateFlow::Downloading { done: 33_029_120, total: 74_935_222 };
        h.state_mut().handle_action(Action::OpenAppUpdate);
        h.run_steps(3);
        h.get_by_role_and_label(Role::Button, dialogs::UPDATE_CANCEL);
        problems.extend(super::layout_tests::audit(&h, &format!("atualizador {size:?}@{ppp}"), true));
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// v1.5: pedido/sorteado indisponível pulado aparece como aviso curto no
/// cabeçalho da tela Song Request e some sozinho quando vence.
#[test]
fn v15_song_request_shows_unavailable_notice() {
    let mut h = harness(1280.0, 720.0);
    connect(&mut h);
    go(&mut h, Route::SongRequest);
    let text = "Pedido indisponível pulado: \"Faixa X\" (de @Fulano)";
    if let Some(nb) = h.state_mut().nb_fake.as_mut() {
        nb.notice = Some((text.to_owned(), std::time::Instant::now() + crate::nightbot::sync::NOTICE_TTL));
    }
    h.run_steps(2);
    assert!(h.query_by_label_contains("Pedido indisponível pulado").is_some(), "aviso na tela");
    if let Some(nb) = h.state_mut().nb_fake.as_mut() {
        nb.notice = Some((text.to_owned(), std::time::Instant::now() - Duration::from_secs(1)));
    }
    h.run_steps(2);
    assert!(h.query_by_label_contains("Pedido indisponível pulado").is_none(), "aviso vencido some");
}
