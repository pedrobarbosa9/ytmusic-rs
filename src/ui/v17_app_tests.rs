//! v1.7 com o app inteiro (`YtmApp`) headless: "Pular e bloquear" na tela Song
//! Request (música e artista) e "Desbloquear" nas Configurações; validação imediata
//! do Client ID/Secret e "Testar conexão"; seções de moderação, overlay do OBS e
//! áudio do VOD; downloads simultâneos e conversão; e o "Importar lista de músicas"
//! (mensagens da busca, revisão, login exigido) — com auditoria de layout em 900×560.
//!
//! `cargo test v17_ -- --nocapture`

use std::time::Duration;

use eframe::egui::accesskit::Role;
use egui_kittest::kittest::{NodeT, Queryable};
use egui_kittest::Harness;

use super::layout_tests::{app_harness, audit, Variant};
use super::{AppMsg, YtmApp};
use crate::audio::controller::PlayerCmd;
use crate::models::{BlockKind, OfflineFormat, RequestSource, SavedPlayer, SongRequest, Track};
use crate::nightbot::{ConnTest, NbStatus};
use crate::ui::actions::Action;
use crate::ui::dialogs::{self, Dialog, DialogAction, ImportRow, ImportStage, NightbotField, SettingsTab};
use crate::ui::router::Route;
use crate::ui::song_request as sr;

fn harness(w: f32, h: f32) -> Harness<'static, YtmApp> {
    app_harness(Variant { size: [w, h], ppp: 1.0, panel: false, deps_banner: false })
}

fn has_toast(h: &Harness<'static, YtmApp>, part: &str) -> bool {
    h.state().toasts.iter().any(|(t, _)| t.contains(part))
}

fn connect(h: &mut Harness<'static, YtmApp>) {
    let app = h.state_mut();
    app.nb_fake = Some(NbStatus { user: Some("MeuCanal".into()), active: true, requests_enabled: true, pool_on: false, ..Default::default() });
    app.sr.active = true;
    h.run_steps(2);
}

fn track(id: &str, title: &str, artist: &str, req: Option<(&str, RequestSource)>) -> Track {
    Track {
        video_id: id.into(),
        title: title.into(),
        artist: artist.into(),
        duration: Some(Duration::from_secs(200)),
        request: req.map(|(user, source)| SongRequest { id: format!("req-{id}"), user: Some(user.into()), source }),
        ..Default::default()
    }
}

fn seed(h: &mut Harness<'static, YtmApp>, tracks: Vec<Track>) {
    let n = tracks.len();
    h.state().player.send(PlayerCmd::Restore(Box::new(SavedPlayer { tracks, index: Some(0), volume: 0.0, ..Default::default() })));
    for _ in 0..200 {
        h.run_steps(1);
        if h.state().player.view().queue.items.len() == n {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(h.state().player.view().queue.items.len(), n, "fila semeada");
    h.run_steps(2);
}

fn open_settings(h: &mut Harness<'static, YtmApp>, tab: SettingsTab) {
    h.state_mut().handle_action(Action::OpenSettings);
    h.run_steps(3);
    h.get_by_role_and_label(Role::Tab, tab.label()).click_accesskit();
    h.run_steps(3);
}

fn queue_ids(h: &Harness<'static, YtmApp>) -> Vec<String> {
    h.state().player.view().queue.items.iter().map(|t| t.video_id.clone()).collect()
}

#[test]
fn v17_block_song_and_artist_from_song_request_then_unblock() {
    let mut h = harness(1280.0, 720.0);
    connect(&mut h);
    // Ids exclusivos deste teste (o library.db dos testes é compartilhado).
    let (cur, song, other) = ("v17blkcur01", "v17blksong1", "v17blkothr1");
    let artist = "Banda V17 Bloqueio";
    seed(
        &mut h,
        vec![
            track(cur, "Pedido tocando", artist, Some(("espectador", RequestSource::Current))),
            track(song, "Pedido a bloquear", "Outra Banda", Some(("fulano", RequestSource::Queue))),
            track(other, "Pedido que fica", "Mais Uma", Some(("ciclano", RequestSource::Queue))),
        ],
    );
    h.state_mut().handle_action(Action::Navigate(Route::SongRequest));
    h.run_steps(3);
    // Linha da fila do chat: 🚫 bloqueia a música e tira o pedido da fila.
    h.get_by_label(&format!("{}: Pedido a bloquear", sr::BLOCK_SONG)).click_accesskit();
    h.run_steps(3);
    let store = h.state().store.clone();
    assert!(store.blacklist_list().iter().any(|e| e.kind == BlockKind::Video && e.value == song), "música na blacklist");
    assert!(has_toast(&h, "\"Pedido a bloquear\" bloqueada"), "{:?}", h.state().toasts);
    for _ in 0..100 {
        h.run_steps(1);
        if !queue_ids(&h).contains(&song.to_owned()) {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(!queue_ids(&h).contains(&song.to_owned()), "pedido bloqueado saiu da fila");
    assert!(queue_ids(&h).contains(&other.to_owned()), "os outros ficam");
    // Tocando agora: "Bloquear…" abre o menu; o artista entra normalizado.
    h.get_by_label(sr::BLOCK).click_accesskit();
    h.run_steps(2);
    h.get_by_label(&format!("{} \"{artist}\"", sr::BLOCK_ARTIST)).click_accesskit();
    h.run_steps(3);
    assert!(
        store.blacklist_list().iter().any(|e| e.kind == BlockKind::Artist && e.value == "banda v17 bloqueio" && e.label == artist),
        "artista na blacklist: {:?}",
        store.blacklist_list()
    );
    assert!(has_toast(&h, "Artista \"Banda V17 Bloqueio\" bloqueado"));
    // Configurações → Integrações: a lista mostra e "Desbloquear" remove.
    open_settings(&mut h, SettingsTab::Integrations);
    h.get_by_label_contains("bloqueios");
    h.get_by_label(&format!("{} {artist}", dialogs::NIGHTBOT_UNBLOCK)).click_accesskit();
    h.run_steps(3);
    assert!(!store.blacklist_list().iter().any(|e| e.value == "banda v17 bloqueio"), "artista desbloqueado");
    assert!(has_toast(&h, "Desbloqueado"));
    match &h.state().dialog {
        Some(Dialog::Settings { nightbot, .. }) => assert!(!nightbot.blocked.iter().any(|e| e.value == "banda v17 bloqueio"), "lista do painel atualizada"),
        _ => panic!("Configurações fechadas"),
    }
    store.blacklist_remove(BlockKind::Video, song);
}

#[test]
fn v17_ignored_requests_and_vod_output_show_on_song_request() {
    let mut h = harness(900.0, 560.0);
    connect(&mut h);
    let now = std::time::Instant::now();
    if let Some(nb) = &mut h.state_mut().nb_fake {
        nb.ignored = vec![
            ("Pedido de @fulano ignorado: \"Música\" está bloqueada".into(), now),
            ("Pedido de @velho ignorado: some depois de 3 min".into(), now - Duration::from_secs(400)),
        ];
    }
    h.state_mut().settings.audio_device = "CABLE Input (VB-Audio Virtual Cable)".into();
    h.state_mut().handle_action(Action::Navigate(Route::SongRequest));
    h.run_steps(3);
    h.get_by_label_contains("@fulano ignorado");
    assert!(h.query_by_label_contains("@velho").is_none(), "aviso antigo sumiu");
    h.get_by_label_contains("Saída: CABLE Input (VB-Audio Virtual Cable) (VB-Audio Virtual Cable)");
    h.get_by_label(sr::VOD_LINK).click_accesskit();
    h.run_steps(3);
    assert!(matches!(&h.state().dialog, Some(Dialog::Settings { tab: SettingsTab::Integrations, .. })), "abre Integrações");
    let problems = audit(&h, "integrações 900×560", false);
    assert!(problems.is_empty(), "{problems:#?}");
}

#[test]
fn v17_credentials_are_validated_while_typing() {
    use dialogs::credential_issue as issue;
    let id = NightbotField::ClientId;
    let secret = NightbotField::ClientSecret;
    assert_eq!(issue(id, "", ""), None);
    assert!(issue(id, "https://nightbot.tv/settings/connections", "").is_some_and(|i| i.0 && i.1.contains("URL")));
    assert!(issue(id, "nightbot.tv/x", "").is_some_and(|i| i.0));
    assert!(issue(id, "abcd1234 abcd1234abcd", "").is_some_and(|i| i.0 && i.1.contains("espaço no meio")));
    assert!(issue(id, "abc", "").is_some_and(|i| i.0 && i.1.contains("Curto")));
    assert!(issue(id, "çççççççççççççççççç", "").is_some_and(|i| i.0));
    assert_eq!(issue(id, " 0123456789abcdef0123 ", ""), Some((false, "Espaço no começo/fim será removido")));
    assert_eq!(issue(id, "0123456789abcdef0123", ""), None);
    assert!(issue(secret, "0123456789abcdef0123", "0123456789abcdef0123").is_some_and(|i| i.0 && i.1.contains("igual")));
    assert_eq!(issue(secret, "fedcba98765432100123", "0123456789abcdef0123"), None);

    let mut h = harness(900.0, 560.0);
    open_settings(&mut h, SettingsTab::Integrations);
    let set = |h: &mut Harness<'static, YtmApp>, cid: &str, sec: &str| {
        if let Some(Dialog::Settings { draft, nightbot, .. }) = &mut h.state_mut().dialog {
            draft.nightbot_client_id = cid.into();
            nightbot.secret = sec.into();
        }
        h.run_steps(2);
    };
    let connect_enabled = |h: &Harness<'static, YtmApp>| !h.get_by_label(dialogs::NIGHTBOT_CONNECT).accesskit_node().is_disabled();
    set(&mut h, "https://nightbot.tv/settings/connections", "fedcba98765432100123");
    h.get_by_label_contains("Client ID: Parece uma URL");
    assert!(!connect_enabled(&h), "URL colada no Client ID bloqueia");
    set(&mut h, "0123456789abcdef0123", "0123456789abcdef0123");
    h.get_by_label_contains("Client Secret: O Client Secret está igual ao Client ID");
    assert!(!connect_enabled(&h));
    set(&mut h, " 0123456789abcdef0123", "fedcba98765432100123");
    h.get_by_label_contains("Espaço no começo/fim será removido");
    assert!(connect_enabled(&h), "espaço nas pontas só avisa");
    set(&mut h, "0123456789abcdef0123", "fedcba98765432100123");
    assert!(h.query_by_label_contains("Client ID:").is_none() && connect_enabled(&h));
}

#[test]
fn v17_test_connection_moderation_obs_and_vod_sections() {
    let mut h = harness(1280.0, 800.0);
    connect(&mut h);
    open_settings(&mut h, SettingsTab::Integrations);
    // Testar conexão: a tarefa do Nightbot responde pelo status (fictício aqui).
    h.get_by_label(dialogs::NIGHTBOT_TEST).click_accesskit();
    h.run_steps(2);
    if let Some(nb) = &mut h.state_mut().nb_fake {
        nb.test = Some(ConnTest::Running);
    }
    h.run_steps(2);
    h.get_by_label("Testando a conexão…");
    assert!(h.get_by_label(dialogs::NIGHTBOT_TEST).accesskit_node().is_disabled(), "um teste por vez");
    if let Some(nb) = &mut h.state_mut().nb_fake {
        nb.test = Some(ConnTest::Ok("MeuCanal".into()));
    }
    h.run_steps(2);
    h.get_by_label("Conexão ok — canal MeuCanal");
    if let Some(nb) = &mut h.state_mut().nb_fake {
        nb.test = Some(ConnTest::Failed("o Nightbot recusou o token".into()));
    }
    h.run_steps(2);
    h.get_by_label_contains("Falhou: o Nightbot recusou o token");
    // Moderação: os dois campos têm nome acessível e salvam.
    h.get_by_label(dialogs::COOLDOWN_LABEL);
    h.get_by_label(dialogs::REPEAT_LABEL);
    // Overlay do OBS: desligado não mostra URLs; ligado mostra as duas e copia.
    assert!(h.query_by_label_contains("Copiar URL").is_none());
    h.get_by_label("Desligado: nenhuma porta aberta.");
    h.get_by_label(dialogs::OBS_SERVER_TOGGLE).click_accesskit();
    h.run_steps(2);
    h.get_by_label("Salve para ligar o servidor.");
    h.get_by_label("Copiar URL Barra (lower third)");
    h.get_by_label("Copiar URL Cartão (capa grande)").click_accesskit();
    h.run_steps(2);
    assert!(has_toast(&h, "URL do overlay copiada"));
    // Assistente do VOD: cabo virtual reconhecido vira botão "Usar …".
    if let Some(Dialog::Settings { system, .. }) = &mut h.state_mut().dialog {
        system.devices = vec!["Alto-falantes (Realtek)".into(), "CABLE Input (VB-Audio Virtual Cable)".into(), "Voicemeeter Input".into()];
    }
    h.run_steps(2);
    assert!(h.query_by_label("Nenhum cabo virtual encontrado entre as saídas do Windows.").is_none(), "há cabos listados");
    assert!(h.query_by_label("Usar Alto-falantes (Realtek)").is_none());
    h.get_by_label("Usar Voicemeeter Input");
    h.get_by_label("Usar CABLE Input (VB-Audio Virtual Cable)").click_accesskit();
    h.run_steps(3);
    match &h.state().dialog {
        Some(Dialog::Settings { draft, .. }) => {
            assert_eq!(draft.audio_device, "CABLE Input (VB-Audio Virtual Cable)");
            assert!(draft.obs_server);
        }
        _ => panic!("Configurações fechadas"),
    }
    h.get_by_label_contains("(VB-Audio Virtual Cable) — pronta para separar a música");
    if let Some(Dialog::Settings { draft, .. }) = &mut h.state_mut().dialog {
        draft.nightbot_user_cooldown_min = 5;
        draft.nightbot_repeat_min = 30;
        draft.audio_device.clear();
        draft.obs_server = false;
    }
    h.get_by_label(dialogs::SETTINGS_SAVE).click_accesskit();
    h.run_steps(3);
    let s = &h.state().settings;
    assert_eq!((s.nightbot_user_cooldown_min, s.nightbot_repeat_min), (5, 30));
}

#[test]
fn v17_virtual_cable_names() {
    use dialogs::virtual_cable_kind as k;
    assert_eq!(k("CABLE Input (VB-Audio Virtual Cable)"), Some("VB-Audio Virtual Cable"));
    assert_eq!(k("VoiceMeeter Aux Input (VB-Audio VoiceMeeter AUX VAIO)"), Some("Voicemeeter"));
    assert_eq!(k("SteelSeries Sonar - Media (SteelSeries Sonar Virtual Audio Device)"), Some("SteelSeries Sonar"));
    assert_eq!(k("Line 1 (Virtual Audio Cable)"), Some("Virtual Audio Cable"));
    assert_eq!(k("Alto-falantes (Realtek(R) Audio)"), None);
    assert_eq!(k(""), None);
}

#[test]
fn v17_playback_tab_parallel_downloads_and_conversion() {
    let mut h = harness(900.0, 560.0);
    open_settings(&mut h, SettingsTab::Playback);
    h.get_by_label(dialogs::PARALLEL_LABEL);
    h.get_by_label("2 por vez");
    if let Some(Dialog::Settings { draft, storage, .. }) = &mut h.state_mut().dialog {
        draft.offline_parallel = 3;
        draft.offline_format = OfflineFormat::Opus;
        storage.m4a_tracks = 3;
        storage.webm_tracks = 1;
    }
    h.run_steps(2);
    h.get_by_label("3 por vez");
    if cfg!(feature = "opus") {
        h.get_by_label("Guardadas: 3 em AAC/M4A, 1 em Opus/WebM.");
        h.get_by_label("Converter 3 faixas para Opus").click_accesskit();
        h.run_steps(2);
        // Nenhuma faixa real no banco dos testes: o app diz que não há o que converter.
        assert!(has_toast(&h, "Nada para converter") || has_toast(&h, "Convertendo"), "{:?}", h.state().toasts);
    }
    let problems = audit(&h, "reprodução 900×560", false);
    assert!(problems.is_empty(), "{problems:#?}");
    h.get_by_label(dialogs::SETTINGS_SAVE).click_accesskit();
    h.run_steps(3);
    assert_eq!(h.state().settings.offline_parallel, 3);
}

fn import_panel<'a>(h: &'a mut Harness<'static, YtmApp>) -> &'a mut dialogs::ImportPanel {
    match &mut h.state_mut().dialog {
        Some(Dialog::Import(p)) => p,
        _ => panic!("importação fechada"),
    }
}

#[test]
fn v17_import_dialog_counts_reviews_and_requires_login() {
    let mut h = harness(900.0, 560.0);
    // Sem conta: pede login em vez de abrir.
    h.state_mut().handle_action(Action::OpenImportList);
    h.run_steps(2);
    assert!(h.state().dialog.is_none());
    assert!(has_toast(&h, "Entre na sua conta"));
    h.state_mut().login.open = false;
    h.state_mut().logged_in = true;
    h.state_mut().handle_action(Action::OpenImportList);
    h.run_steps(2);
    h.get_by_label(dialogs::IMPORT_TITLE);
    assert!(h.get_by_label(dialogs::IMPORT_SEARCH).accesskit_node().is_disabled(), "lista vazia");
    {
        let p = import_panel(&mut h);
        p.text = "1. Queen - Bohemian Rhapsody\nLegião Urbana - Tempo Perdido\n# comentário\nxqzv - nada".into();
        p.recount();
    }
    h.run_steps(2);
    h.get_by_label_contains("3 músicas reconhecidas");
    assert!(!h.get_by_label(dialogs::IMPORT_SEARCH).accesskit_node().is_disabled());
    // Busca simulada pelas mensagens da tarefa (sem rede): uma geração velha é ignorada.
    let (entries, _) = crate::api::import::parse(&import_panel(&mut h).text);
    let generation = 7;
    h.state_mut().import_generation = generation;
    {
        let p = import_panel(&mut h);
        p.rows = entries.iter().map(|e| ImportRow { entry: e.clone(), found: None, done: false, include: false, failed: false }).collect();
        p.stage = ImportStage::Searching;
        p.title = "Minha lista".into();
    }
    let found = |id: &str, title: &str, artist: &str| crate::api::import::Match {
        track: Track { video_id: id.into(), title: title.into(), artist: artist.into(), ..Default::default() },
        score: 1.1,
    };
    let tx = h.state().tx.clone();
    tx.send(AppMsg::ImportFound { generation: 6, index: 2, found: Some(found("staleid0001", "Velha", "X")), failed: false }).unwrap();
    tx.send(AppMsg::ImportFound { generation, index: 0, found: Some(found("BSTsnWoslP4", "Bohemian Rhapsody", "Queen")), failed: false }).unwrap();
    h.run_steps(2);
    h.get_by_label_contains("(1 encontradas)");
    assert!(h.query_all_by_role(Role::ProgressIndicator).count() >= 1);
    tx.send(AppMsg::ImportFound { generation, index: 1, found: Some(found("M4uG1MmZVl0", "Tempo Perdido", "Legião Urbana")), failed: false }).unwrap();
    tx.send(AppMsg::ImportFound { generation, index: 2, found: None, failed: false }).unwrap();
    tx.send(AppMsg::ImportDone { generation }).unwrap();
    h.run_steps(3);
    assert_eq!(import_panel(&mut h).stage, ImportStage::Review);
    h.get_by_label_contains("2 de 3 encontradas no YouTube Music");
    h.get_by_label("→ Bohemian Rhapsody — Queen");
    h.get_by_label("não encontrada");
    assert_eq!(import_panel(&mut h).video_ids(), ["BSTsnWoslP4", "M4uG1MmZVl0"]);
    let create = format!("{} (2)", dialogs::IMPORT_CREATE);
    assert!(!h.get_by_label(&create).accesskit_node().is_disabled());
    // Desmarcar tira da playlist; a não encontrada nem dá para marcar.
    h.get_by_label("Queen - Bohemian Rhapsody").click_accesskit();
    h.run_steps(2);
    h.get_by_label(&format!("{} (1)", dialogs::IMPORT_CREATE));
    assert!(h.get_by_label("xqzv - nada").accesskit_node().is_disabled());
    let problems = audit(&h, "importação 900×560", false);
    assert!(problems.is_empty(), "{problems:#?}");
    // Criar sem conta (sessão expirou no meio): erro no próprio diálogo, nada de rede.
    h.state_mut().logged_in = false;
    h.get_by_label(&format!("{} (1)", dialogs::IMPORT_CREATE)).click_accesskit();
    h.run_steps(2);
    assert!(import_panel(&mut h).error.as_deref().is_some_and(|e| e.contains("Entre na sua conta")));
    // Voltar à lista mantém o texto; fechar cancela a busca.
    h.get_by_label(dialogs::IMPORT_BACK).click_accesskit();
    h.run_steps(2);
    assert_eq!(import_panel(&mut h).stage, ImportStage::Input);
    assert!(import_panel(&mut h).text.contains("Tempo Perdido"));
    h.state_mut().handle_dialog(DialogAction::Close);
    h.run_steps(2);
    assert!(h.state().dialog.is_none());
    assert!(h.state().import_generation > generation, "geração nova: respostas atrasadas são ignoradas");
}

#[test]
fn v17_import_list_entry_points() {
    let mut h = harness(1280.0, 720.0);
    h.state_mut().logged_in = true;
    h.state_mut().handle_action(Action::Navigate(Route::Library(crate::models::LibraryTab::Playlists)));
    h.run_steps(3);
    h.get_by_label(crate::ui::pages::library::IMPORT_LIST).click_accesskit();
    h.run_steps(3);
    assert!(matches!(h.state().dialog, Some(Dialog::Import(_))), "pílula da Biblioteca abre a importação");
}
