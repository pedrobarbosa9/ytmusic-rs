//! UI headless (kittest) da v1.1: seção Nightbot das Configurações (conectar,
//! desconectar, modo), seletor de temas com prévia e o cartão do Modo Nightbot
//! na aba A seguir (v1.3.4: os pedidos saíram da lista e vivem na tela Song Request).

use std::time::Duration;

use eframe::egui::{self, vec2};
use egui_kittest::kittest::Queryable;
use egui_kittest::Harness;

use super::actions::Action;
use super::dialogs::{self, Dialog, DialogAction, NightbotPanel};
use super::queue::{self, QueueUi};
use super::router::Route;
use super::song_request::{self, Summary};
use super::thumbs::ThumbCache;
use crate::audio::controller::PlayerView;
use crate::models::{RequestSource, Settings, SongRequest, Track};
use crate::nightbot::NbStatus;

fn themed(ctx: &egui::Context) -> bool {
    let id = egui::Id::unique("v11-themed");
    if ctx.data(|d| d.get_temp::<bool>(id).unwrap_or(false)) {
        return true;
    }
    super::theme::install(ctx);
    ctx.data_mut(|d| d.insert_temp(id, true));
    false
}

struct DialogState {
    dialog: Dialog,
    action: Option<DialogAction>,
}

fn settings(user: Option<&str>) -> Harness<'static, DialogState> {
    let themes = super::theme::presets().iter().map(|(id, n, _)| (id.to_string(), n.to_string())).collect();
    let dialog = Dialog::Settings {
        draft: Settings::default(),
        storage: Default::default(), about: Default::default(),
        ytdlp: Default::default(),
        nightbot: NightbotPanel::new(user.map(str::to_owned), 0),
        themes,
        system: Default::default(), tab: Default::default(),
    };
    Harness::builder().with_size(vec2(900.0, 900.0)).build_ui_state(
        |ui, s: &mut DialogState| {
            let ctx = &ui.ctx().clone();
            if !themed(ctx) {
                return;
            }
            if let Some(a) = dialogs::show(ctx, &mut s.dialog, &[], false) {
                s.action = Some(a);
            }
        },
        DialogState { dialog, action: None },
    )
}

/// Rola o diálogo até `label` aparecer (a seção Nightbot fica abaixo da dobra e,
/// desde a v1.3, acima de "Sistema e diagnóstico") e mais um pouco.
fn scroll_down(h: &mut Harness<'_, DialogState>, label: &str) {
    let wheel = |h: &mut Harness<'_, DialogState>, dy: f32| {
        h.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: vec2(0.0, dy),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers: egui::Modifiers::NONE,
        });
        h.run();
    };
    // Desde a v1.3.2 as Configurações têm categorias: procura em cada aba.
    for tab in dialogs::SettingsTab::ALL {
        h.get_by_role_and_label(egui::accesskit::Role::Tab, tab.label()).click_accesskit();
        h.run();
        for _ in 0..12 {
            if h.query_by_label(label).is_some() {
                wheel(h, -120.0);
                return;
            }
            wheel(h, -150.0);
        }
    }
    for _ in 0..40 {
        if h.query_by_label(label).is_some() {
            wheel(h, -120.0);
            return;
        }
        wheel(h, -150.0);
    }
    panic!("{label} não apareceu rolando o diálogo");
}

#[test]
fn settings_nightbot_connect_requires_credentials() {
    let mut h = settings(None);
    h.run();
    scroll_down(&mut h, dialogs::NIGHTBOT_CONNECT);
    h.get_by_label(dialogs::NIGHTBOT_CONNECT).click_accesskit();
    h.run();
    assert!(h.state().action.is_none(), "sem Client ID/Secret o botão fica desabilitado");
    if let Dialog::Settings { draft, nightbot, .. } = &mut h.state_mut().dialog {
        draft.nightbot_client_id = " meu-app-0123456789abcdef ".into();
        nightbot.secret = "segredo-0123456789abcdef".into();
    }
    h.run();
    h.get_by_label(dialogs::NIGHTBOT_CONNECT).click_accesskit();
    h.run();
    match &h.state().action {
        Some(DialogAction::NightbotConnect { client_id, client_secret, redirect, scopes }) => {
            assert_eq!((client_id.as_str(), client_secret.as_str()), ("meu-app-0123456789abcdef", "segredo-0123456789abcdef"));
            assert_eq!(redirect, crate::models::NIGHTBOT_REDIRECT);
            assert_eq!(scopes, crate::nightbot::api::SCOPES, "v2.0: sem a música atual ligada, só os escopos do Song Request");
        }
        _ => panic!("esperava NightbotConnect"),
    }
    // Copiar o Redirect URI (para colar no app do Nightbot).
    h.state_mut().action = None;
    h.get_by_label(dialogs::NIGHTBOT_COPY_REDIRECT).click_accesskit();
    h.run();
    assert!(matches!(&h.state().action, Some(DialogAction::CopyNightbotRedirect(u)) if u == crate::models::NIGHTBOT_REDIRECT));
    h.get_by_label_contains("nightbot.tv/settings/connections");
    // Redirect HTTPS (não chega a este PC): erro na hora e botão desabilitado; "Usar o padrão" corrige.
    h.state_mut().action = None;
    if let Dialog::Settings { draft, .. } = &mut h.state_mut().dialog {
        draft.nightbot_redirect = "https://exemplo.com/cb".into();
    }
    h.run_steps(2);
    h.get_by_label_contains("http://127.0.0.1:<porta>/callback");
    h.get_by_label(dialogs::NIGHTBOT_CONNECT).click_accesskit();
    h.run();
    assert!(h.state().action.is_none(), "Redirect URI inválido desabilita o botão");
    h.get_by_label("Usar o padrão").click_accesskit();
    h.run_steps(2);
    assert!(matches!(&h.state().dialog, Dialog::Settings { draft, .. } if draft.nightbot_redirect == crate::models::NIGHTBOT_REDIRECT));
    // Autorizando: spinner + Cancelar no lugar do botão; erro aparece na seção.
    if let Dialog::Settings { nightbot, .. } = &mut h.state_mut().dialog {
        nightbot.busy = true;
    }
    h.run_steps(2);
    assert!(h.query_by_label(dialogs::NIGHTBOT_CONNECT).is_none());
    h.get_by_label_contains("Autorize no navegador");
    h.get_by_label(dialogs::NIGHTBOT_CANCEL).click_accesskit();
    h.run_steps(2);
    assert!(matches!(h.state().action, Some(DialogAction::NightbotCancel)));
    if let Dialog::Settings { nightbot, .. } = &mut h.state_mut().dialog {
        nightbot.busy = false;
        nightbot.error = Some("autorização negada no Nightbot".into());
    }
    h.run_steps(2);
    h.get_by_label_contains("autorização negada");
}

#[test]
fn settings_nightbot_connected_mode_and_disconnect() {
    let mut h = settings(Some("MeuCanal"));
    h.run();
    scroll_down(&mut h, "Gravar a faixa atual em now_playing.txt (overlays do OBS)");
    h.get_by_label_contains("Conectado como MeuCanal");
    assert!(h.query_by_label(dialogs::NIGHTBOT_CONNECT).is_none());
    // v1.4: o Song Request liga pelo contexto (tela própria); nada de "Modo Nightbot" aqui.
    assert_eq!(h.query_all_by_label_contains("Modo Nightbot").count(), 0);
    h.get_by_label("Gravar a faixa atual em now_playing.txt (overlays do OBS)").click_accesskit();
    h.run();
    h.get_by_label(dialogs::SETTINGS_SAVE).click_accesskit();
    h.run();
    assert!(matches!(&h.state().action, Some(DialogAction::SaveSettings(s)) if s.now_playing_file));
    h.state_mut().action = None;
    h.get_by_label(dialogs::NIGHTBOT_DISCONNECT).click_accesskit();
    h.run();
    assert!(matches!(h.state().action, Some(DialogAction::NightbotDisconnect)));
}

#[test]
fn settings_theme_picker_previews() {
    let mut h = settings(None);
    h.run();
    h.get_by_role_and_label(egui::accesskit::Role::Tab, dialogs::SettingsTab::Appearance.label()).click_accesskit();
    h.run();
    // 1º ComboBox da aba Aparência = tema.
    h.get_all_by_role(egui::accesskit::Role::ComboBox).next().expect("seletor de tema").click_accesskit();
    h.run();
    h.get_by_label("Meia-Noite").click_accesskit();
    h.run();
    assert!(matches!(&h.state().action, Some(DialogAction::PreviewTheme(id)) if id == "midnight"));
    h.state_mut().action = None;
    h.get_by_label(dialogs::THEMES_FOLDER).click_accesskit();
    h.run();
    assert!(matches!(h.state().action, Some(DialogAction::OpenThemesFolder)));
    h.state_mut().action = None;
    h.get_by_label(dialogs::SETTINGS_SAVE).click_accesskit();
    h.run();
    assert!(matches!(&h.state().action, Some(DialogAction::SaveSettings(s)) if s.theme == "midnight"));
}

struct QueueState {
    view: PlayerView,
    nb: NbStatus,
    st: QueueUi,
    thumbs: Option<ThumbCache>,
    out: Vec<Action>,
}

fn request(id: &str, title: &str, user: &str) -> Track {
    Track {
        video_id: id.into(),
        title: title.into(),
        artist: "Canal".into(),
        duration: Some(Duration::from_secs(200)),
        request: Some(SongRequest { id: format!("req-{id}"), user: Some(user.into()), source: RequestSource::Queue }),
        ..Default::default()
    }
}

/// Textos desenhados à mão (linhas da fila usam o painter, fora do accesskit).
fn painted_texts<S>(h: &Harness<'_, S>) -> Vec<String> {
    fn walk(shape: &egui::Shape, out: &mut Vec<String>) {
        match shape {
            egui::Shape::Text(t) => out.push(t.galley.text().to_owned()),
            egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    for cs in &h.output().shapes {
        walk(&cs.shape, &mut out);
    }
    out
}

#[test]
fn queue_nightbot_card_hides_requests_and_opens_song_request() {
    let mut view = PlayerView::default();
    let normal = Track { video_id: "pMt0tVdInfc".into(), title: "Faixa atual".into(), artist: "Artista".into(), ..Default::default() };
    let radio = Track { video_id: "kJQP7kiw5Fk".into(), title: "Faixa do rádio".into(), artist: "Artista".into(), ..Default::default() };
    view.queue.set(
        vec![normal, request("dQw4w9WgXcQ", "Pedido um", "fulano"), request("fJ9rUzIMcZQ", "Pedido dois", "ciclano"), radio],
        Some(0),
    );
    let nb = NbStatus { user: Some("MeuCanal".into()), active: true, pending: 2, requests_enabled: true, pool: 3, ..Default::default() };
    let rt = Box::leak(Box::new(tokio::runtime::Builder::new_current_thread().build().unwrap()));
    let store = std::sync::Arc::new(crate::cache::store::Store::in_memory(1).unwrap());
    let thumbs = ThumbCache::new(reqwest::Client::new(), rt.handle().clone(), store);
    let state = QueueState { view, nb, st: QueueUi::default(), thumbs: Some(thumbs), out: Vec::new() };
    let mut h = Harness::builder().with_size(vec2(380.0, 700.0)).build_ui_state(
        |ui, s: &mut QueueState| {
            let ctx = &ui.ctx().clone();
            if !themed(ctx) {
                return;
            }
            let sr = Summary::new(&s.view, &s.nb);
            egui::CentralPanel::default().show(ui, |ui| {
                let thumbs = s.thumbs.as_mut().unwrap();
                queue::show(ui, &s.view, &mut s.st, thumbs, Some(&sr), queue::QueueLikes::NONE, &mut s.out);
            });
        },
        state,
    );
    h.run_steps(2);
    // Cartão compacto no topo; os pedidos não aparecem misturados na lista.
    h.get_by_label_contains("Song Request ativo");
    h.get_by_label_contains("2 pedidos na fila");
    let texts = painted_texts(&h);
    assert!(texts.iter().any(|t| t == "Faixa do rádio"), "fila normal continua: {texts:?}");
    assert!(!texts.iter().any(|t| t.contains("Pedido um") || t.contains("Pedido dois")), "pedidos fora da lista: {texts:?}");
    assert_eq!(queue::visible_rows(&h.state().view), vec![0, 3]);
    h.get_by_label(song_request::OPEN_SCREEN).click_accesskit();
    h.run_steps(1);
    assert!(h.state().out.iter().any(|a| matches!(a, Action::Navigate(Route::SongRequest))));
    // Chat vazio, próxima do pool: o cartão avisa.
    let mut pooled = request("dQw4w9WgXcQ", "Do pool", "fulano");
    pooled.request.as_mut().unwrap().source = RequestSource::Pool;
    let cur = h.state().view.queue.items[0].clone();
    let radio = h.state().view.queue.items[3].clone();
    h.state_mut().view.queue.set(vec![cur.clone(), pooled.clone(), radio.clone()], Some(0));
    h.run_steps(2);
    h.get_by_label_contains("a seguir: pool da comunidade");
    // Song Request inativo: sem cartão.
    h.state_mut().nb.active = false;
    h.run_steps(2);
    assert!(h.query_by_label(song_request::OPEN_SCREEN).is_none());
    // v1.3.5: pedido nunca entra na lista, nem sendo a atual (a capa/título no
    // topo já mostram o que toca); o que já tocou também não.
    let mut playing = request("fJ9rUzIMcZQ", "Pedido tocando", "ciclano");
    playing.request.as_mut().unwrap().source = RequestSource::Current;
    let old = request("kJQP7kiw5Fk", "Já tocou", "x");
    let mut old_plain = old.clone();
    old_plain.request = None;
    h.state_mut().view.queue.set(vec![old_plain, playing, radio], Some(1));
    h.run_steps(2);
    assert_eq!(queue::visible_rows(&h.state().view), vec![2]);
    assert_eq!(queue::subtitle(&request("dQw4w9WgXcQ", "x", "fulano")), "Pedido por @fulano  •  Canal");
    assert_eq!(queue::subtitle(&pooled), "Pool Nightbot  •  Pedido antes por @fulano  •  Canal");
}

/// Configurações: o interruptor do pool espelha o da aba A seguir e "Limpar pool"
/// pede confirmação (o 1º clique só arma o botão).
#[test]
fn settings_nightbot_pool_toggle_and_clear_confirmation() {
    let mut h = settings(Some("MeuCanal"));
    if let Dialog::Settings { nightbot, .. } = &mut h.state_mut().dialog {
        nightbot.pool = 12;
    }
    h.run();
    scroll_down(&mut h, dialogs::POOL_CLEAR);
    h.get_by_label_contains("12 músicas no pool");
    h.get_by_label(dialogs::POOL_TOGGLE).click_accesskit();
    h.run();
    h.get_by_label(dialogs::POOL_CLEAR).click_accesskit();
    h.run();
    assert!(h.state().action.is_none(), "1º clique só pede confirmação");
    h.get_by_label("Apagar 12 do pool").click_accesskit();
    h.run();
    assert!(matches!(h.state().action, Some(DialogAction::NightbotPoolClear)));
    h.state_mut().action = None;
    h.get_by_label(dialogs::SETTINGS_SAVE).click_accesskit();
    h.run();
    assert!(matches!(&h.state().action, Some(DialogAction::SaveSettings(s)) if s.nightbot_pool));
}

