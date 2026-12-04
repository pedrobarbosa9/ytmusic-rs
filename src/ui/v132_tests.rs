//! UI headless (kittest) da v1.3.2: Configurações em 2 colunas, campos do
//! Nightbot sem colisão, geometria imóvel ao arrastar o EQ, interruptor de
//! reprodução automática e pré-resolução no hover.

use eframe::egui::{self, pos2, vec2};
use egui_kittest::kittest::Queryable;
use egui_kittest::Harness;

use super::actions::Action;
use super::dialogs::{self, Dialog, DialogAction, NightbotPanel, SettingsTab};
use super::queue::{self, QueueUi};
use super::thumbs::ThumbCache;
use super::widgets::{self, HoverPrewarm, HOVER_DEBOUNCE};
use crate::audio::controller::PlayerView;
use crate::models::{Settings, Track};

use egui::accesskit::Role;

fn themed(ctx: &egui::Context) -> bool {
    let id = egui::Id::unique("v132-themed");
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

fn settings(draft: Settings, size: egui::Vec2) -> Harness<'static, DialogState> {
    let dialog = Dialog::Settings {
        draft,
        storage: Default::default(),
        about: Default::default(),
        ytdlp: Default::default(),
        nightbot: NightbotPanel::new(None, 0),
        themes: Vec::new(),
        system: Default::default(),
        tab: SettingsTab::General,
    };
    Harness::builder().with_size(size).build_ui_state(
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

fn open_tab(h: &mut Harness<'_, DialogState>, tab: SettingsTab) {
    h.get_by_role_and_label(Role::Tab, tab.label()).click_accesskit();
    h.run_steps(2);
    assert!(matches!(&h.state().dialog, Dialog::Settings { tab: t, .. } if *t == tab));
}

fn draft<'a>(h: &'a Harness<'_, DialogState>) -> &'a Settings {
    match &h.state().dialog {
        Dialog::Settings { draft, .. } => draft,
        _ => panic!("Configurações fechadas"),
    }
}

/// Menu lateral: cada categoria mostra o seu conteúdo, e Salvar/Cancelar ficam fixos.
#[test]
fn v132_settings_sidebar_navigation() {
    let mut h = settings(Settings::default(), vec2(1280.0, 800.0));
    h.run_steps(2);
    let expect = [
        (SettingsTab::General, dialogs::AUTOSTART),
        (SettingsTab::Playback, dialogs::AUTOPLAY_TOGGLE),
        (SettingsTab::Audio, dialogs::EQ_ENABLE),
        (SettingsTab::Appearance, dialogs::DUPLICATE_THEME),
        (SettingsTab::Integrations, dialogs::NIGHTBOT_CREATE_APP),
        (SettingsTab::System, dialogs::OPEN_LOGS),
    ];
    let save = h.get_by_label(dialogs::SETTINGS_SAVE).rect();
    for (tab, label) in expect {
        open_tab(&mut h, tab);
        h.get_by_label(label);
        for (other, other_label) in expect {
            if other != tab {
                assert!(h.query_by_label(other_label).is_none(), "{other_label} vazou para {:?}", tab);
            }
        }
        assert_eq!(h.get_by_label(dialogs::SETTINGS_SAVE).rect(), save, "rodapé fixo em {:?}", tab);
    }
    // Contrato de Salvar continua igual (o draft inteiro).
    h.get_by_label(dialogs::SETTINGS_SAVE).click_accesskit();
    h.run();
    assert!(matches!(&h.state().action, Some(DialogAction::SaveSettings(s)) if **s == Settings::default()));
}

/// Colar no Client ID não é sobrescrito pela Redirect URI (e vice-versa).
#[test]
fn v132_nightbot_client_id_paste_is_not_overwritten() {
    let mut h = settings(Settings::default(), vec2(1280.0, 800.0));
    h.run_steps(2);
    open_tab(&mut h, SettingsTab::Integrations);
    let redirect_before = draft(&h).nightbot_redirect.clone();
    h.get_by_role_and_label(Role::TextInput, "Client ID").focus();
    h.run_steps(2);
    h.event(egui::Event::Paste("abc123meuclient".into()));
    h.run_steps(3);
    assert_eq!(draft(&h).nightbot_client_id, "abc123meuclient");
    assert_eq!(draft(&h).nightbot_redirect, redirect_before, "a Redirect URI não muda");
    // Ctrl+V de novo e digitação depois: tudo vai para o Client ID.
    h.event(egui::Event::Paste("-x".into()));
    h.event(egui::Event::Text("9".into()));
    h.run_steps(3);
    assert_eq!(draft(&h).nightbot_client_id, "abc123meuclient-x9");
    assert!(!draft(&h).nightbot_client_id.contains("127.0.0.1"));
    // Ids explícitos e distintos (nada de ids automáticos que se cruzam).
    let ids = [dialogs::NIGHTBOT_CLIENT_ID_FIELD, dialogs::NIGHTBOT_SECRET_FIELD, dialogs::NIGHTBOT_REDIRECT_FIELD];
    let st = |k: &str| egui::text_edit::TextEditState::load(&h.ctx, egui::Id::unique(k)).is_some();
    assert!(st(ids[0]), "o Client ID guarda estado no id fixo");
    assert_ne!(egui::Id::unique(ids[0]), egui::Id::unique(ids[2]));
    // A Redirect URI segue editável e independente.
    h.get_by_role_and_label(Role::TextInput, "Redirect URI").focus();
    h.run_steps(2);
    h.event(egui::Event::Text("x".into()));
    h.run_steps(2);
    assert_eq!(draft(&h).nightbot_client_id, "abc123meuclient-x9");
    assert_eq!(draft(&h).nightbot_redirect, format!("{redirect_before}x"));
    h.get_by_label_contains("nightbot.tv/settings/connections");
}

/// Arrastar sliders do EQ: nada no modal se move em Y (nem a janela, nem o slider).
#[test]
fn v132_settings_eq_drag_keeps_geometry_still() {
    let mut s = Settings::default();
    s.eq.enabled = true;
    let mut h = settings(s, vec2(1280.0, 800.0));
    h.run_steps(2);
    open_tab(&mut h, SettingsTab::Audio);
    let probe = |h: &Harness<'_, DialogState>| {
        [
            h.get_by_role_and_label(Role::Tab, SettingsTab::Audio.label()).rect(),
            h.get_by_label("31 Hz").rect(),
            h.get_by_label("16000 Hz").rect(),
            h.get_by_label(dialogs::SETTINGS_SAVE).rect(),
            h.get_by_label(dialogs::EQ_ENABLE).rect(),
        ]
    };
    let before = probe(&h);
    let band = h.get_by_label("31 Hz").rect();
    // Arraste real (ponteiro) do topo ao fundo da banda de 31 Hz, frame a frame.
    h.event(egui::Event::PointerMoved(band.center()));
    h.run();
    h.event(egui::Event::PointerButton { pos: band.center(), button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() });
    h.run();
    for i in 0..=12 {
        let y = band.top() + band.height() * i as f32 / 12.0;
        h.event(egui::Event::PointerMoved(pos2(band.center().x, y)));
        h.run();
        assert_eq!(probe(&h), before, "geometria mudou no passo {i}");
    }
    h.event(egui::Event::PointerButton { pos: pos2(band.center().x, band.bottom()), button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() });
    h.run_steps(2);
    assert_eq!(probe(&h), before);
    assert!(draft(&h).eq.bands[0] < 0, "o arraste mexeu na banda: {}", draft(&h).eq.bands[0]);
    assert!(matches!(h.state().action, Some(DialogAction::PreviewEq(_))));
    // Pré-amp pelo valor extremo e de volta: largura do valor fixa, nada pula.
    for v in [-12.0, 12.0, 0.0] {
        h.get_by_role_and_label(Role::Slider, "Pré-amp").set_value_accesskit(v);
        h.run_steps(2);
        assert_eq!(probe(&h), before, "pré-amp {v}");
    }
}

/// Geometria do modal só depende do tamanho da janela (cabe em 900×560).
#[test]
fn v132_settings_geometry_is_deterministic() {
    let (w, h) = dialogs::settings_geometry(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(900.0, 560.0)));
    assert_eq!((w, h), (dialogs::SETTINGS_W, 370.0));
    let (w, h) = dialogs::settings_geometry(egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(600.0, 400.0)));
    assert_eq!((w, h), (560.0, 210.0));
    let mut hn = settings(Settings::default(), vec2(900.0, 560.0));
    hn.run_steps(2);
    let save = hn.get_by_label(dialogs::SETTINGS_SAVE).rect();
    assert!(save.bottom() <= 560.0, "rodapé visível em 900×560: {save:?}");
    for tab in SettingsTab::ALL {
        open_tab(&mut hn, tab);
        assert_eq!(hn.get_by_label(dialogs::SETTINGS_SAVE).rect(), save, "{tab:?}");
    }
}

/// Reprodução automática nas Configurações (aba Reprodução & Offline).
#[test]
fn v132_settings_autoplay_toggle_saves() {
    let mut h = settings(Settings::default(), vec2(1280.0, 800.0));
    h.run_steps(2);
    assert!(draft(&h).autoplay, "ligada por padrão (paridade com o site)");
    open_tab(&mut h, SettingsTab::Playback);
    h.get_by_label(dialogs::AUTOPLAY_TOGGLE).click_accesskit();
    h.run();
    h.get_by_label(dialogs::SETTINGS_SAVE).click_accesskit();
    h.run();
    assert!(matches!(&h.state().action, Some(DialogAction::SaveSettings(s)) if !s.autoplay));
}

struct QueueState {
    view: PlayerView,
    st: QueueUi,
    thumbs: Option<ThumbCache>,
    out: Vec<Action>,
}

fn queue_harness(autoplay: bool, tracks: Vec<Track>) -> Harness<'static, QueueState> {
    let mut view = PlayerView::default();
    if !tracks.is_empty() {
        view.queue.set(tracks, Some(0));
    }
    let rt = Box::leak(Box::new(tokio::runtime::Builder::new_current_thread().build().unwrap()));
    let store = std::sync::Arc::new(crate::cache::store::Store::in_memory(1).unwrap());
    let thumbs = ThumbCache::new(reqwest::Client::new(), rt.handle().clone(), store);
    let mut st = QueueUi::default();
    st.autoplay = autoplay;
    Harness::builder().with_size(vec2(380.0, 700.0)).build_ui_state(
        |ui, s: &mut QueueState| {
            let ctx = &ui.ctx().clone();
            if !themed(ctx) {
                return;
            }
            egui::CentralPanel::default().show(ui, |ui| {
                let thumbs = s.thumbs.as_mut().unwrap();
                queue::show(ui, &s.view, &mut s.st, thumbs, None, queue::QueueLikes::NONE, &mut s.out);
            });
        },
        QueueState { view, st, thumbs: Some(thumbs), out: Vec::new() },
    )
}

/// "Reprodução automática" à vista na aba A seguir (também com a fila vazia).
#[test]
fn v132_queue_autoplay_switch() {
    let t = Track { video_id: "dQw4w9WgXcQ".into(), title: "Faixa".into(), artist: "Artista".into(), ..Default::default() };
    let mut h = queue_harness(true, vec![t]);
    h.run_steps(2);
    let node = h.get_by_role_and_label(Role::Switch, queue::AUTOPLAY);
    node.click_accesskit();
    h.run_steps(2);
    assert!(h.state().out.iter().any(|a| matches!(a, Action::Autoplay(false))));
    assert!(!h.state().st.autoplay);
    h.state_mut().out.clear();
    h.get_by_role_and_label(Role::Switch, queue::AUTOPLAY).click_accesskit();
    h.run_steps(2);
    assert!(h.state().out.iter().any(|a| matches!(a, Action::Autoplay(true))));

    let mut empty = queue_harness(false, Vec::new());
    empty.run_steps(2);
    empty.get_by_role_and_label(Role::Switch, queue::AUTOPLAY);
}

/// Debounce do hover: só depois de 300 ms parado, uma vez por música, e
/// trocar de música (ou sair) recomeça a contagem.
#[test]
fn v132_hover_prewarm_debounce() {
    let mut hp = HoverPrewarm::default();
    let id = |s: &str| Some(s.to_owned());
    let (send, wait) = hp.tick(id("a"), 10.0);
    assert!(send.is_none());
    assert!(wait.is_some_and(|w| w > 0.29 && w < 0.32));
    assert_eq!(hp.tick(id("a"), 10.2).0, None);
    assert_eq!(hp.tick(id("a"), 10.0 + HOVER_DEBOUNCE).0, id("a"), "300 ms parado dispara");
    assert_eq!(hp.tick(id("a"), 11.0), (None, None), "uma vez por música");
    // Passou para outra: conta de novo (a nova cancela a anterior no controlador).
    assert_eq!(hp.tick(id("b"), 11.1).0, None);
    assert_eq!(hp.tick(id("b"), 11.25).0, None);
    assert_eq!(hp.tick(id("b"), 11.45).0, id("b"));
    // Cursor saiu e voltou: nova intenção.
    assert_eq!(hp.tick(None, 12.0), (None, None));
    assert_eq!(hp.tick(id("b"), 12.1).0, None);
    assert_eq!(hp.tick(id("b"), 12.5).0, id("b"));
    // Passada rápida sobre a lista: nada dispara.
    let mut fast = HoverPrewarm::default();
    for (i, v) in ["a", "b", "c", "d", "e"].iter().enumerate() {
        assert_eq!(fast.tick(id(v), i as f64 * 0.1).0, None);
    }
}

/// Linha de faixa sob o cursor registra a música para a pré-resolução.
#[test]
fn v132_track_row_reports_hover() {
    struct S {
        thumbs: Option<ThumbCache>,
        seen: Option<String>,
    }
    let rt = Box::leak(Box::new(tokio::runtime::Builder::new_current_thread().build().unwrap()));
    let store = std::sync::Arc::new(crate::cache::store::Store::in_memory(1).unwrap());
    let thumbs = ThumbCache::new(reqwest::Client::new(), rt.handle().clone(), store);
    let t = Track { video_id: "fJ9rUzIMcZQ".into(), title: "Bohemian Rhapsody".into(), artist: "Queen".into(), ..Default::default() };
    let mut h = Harness::builder().with_size(vec2(900.0, 200.0)).build_ui_state(
        move |ui, s: &mut S| {
            if !themed(ui.ctx()) {
                return;
            }
            egui::CentralPanel::default().show(ui, |ui| {
                let rect = egui::Rect::from_min_size(pos2(20.0, 40.0), vec2(800.0, 56.0));
                let thumbs = s.thumbs.as_mut().unwrap();
                let likes = super::likes::Likes::default();
                let rows = super::likes::RowLikes { likes: Some(&likes), logged_in: false };
                let _ = widgets::track_row(ui, rect, 0, &t, thumbs, false, false, Default::default(), rows);
            });
            if let Some(v) = widgets::take_hover(ui.ctx()) {
                s.seen = Some(v);
            }
        },
        S { thumbs: Some(thumbs), seen: None },
    );
    h.run();
    assert!(h.state().seen.is_none(), "sem cursor, nada");
    h.event(egui::Event::PointerMoved(pos2(300.0, 68.0)));
    h.run_steps(2);
    assert_eq!(h.state().seen.as_deref(), Some("fJ9rUzIMcZQ"));
}

/// v2.0: "Música atual no chat" (Integrações): campos com nome acessível, a
/// reconexão pede só os escopos dos recursos ligados, "Testar" e "Usar este
/// comando" viram ações, e nome inválido impede salvar — em 900×560 e 1280×720.
#[test]
fn v20_now_playing_section_validates_and_reauthorizes_with_extra_scopes() {
    use crate::nightbot::now_command::NowState;
    for size in [vec2(900.0, 560.0), vec2(1280.0, 720.0)] {
        let mut h = settings(Settings::default(), size);
        if let Dialog::Settings { nightbot, .. } = &mut h.state_mut().dialog {
            nightbot.user = Some("MeuCanal".into());
        }
        h.run_steps(2);
        open_tab(&mut h, SettingsTab::Integrations);
        h.get_by_label(dialogs::NOW_COMMAND_TOGGLE).click_accesskit();
        h.run();
        h.get_by_label(dialogs::NOW_ANNOUNCE_TOGGLE).click_accesskit();
        h.run();
        h.get_by_role_and_label(Role::TextInput, dialogs::NOW_COMMAND_NAME);
        h.get_by_role_and_label(Role::TextInput, dialogs::NOW_COMMAND_MESSAGE);
        h.get_by_role_and_label(Role::TextInput, dialogs::NOW_ANNOUNCE_MESSAGE);
        h.get_by_role_and_label(Role::Slider, dialogs::NOW_ANNOUNCE_GAP);
        h.get_by_label(dialogs::NOW_REAUTH).click_accesskit();
        h.run();
        assert!(
            matches!(&h.state().action, Some(DialogAction::NightbotReauthorize { scopes }) if *scopes == crate::nightbot::api::scopes_for(true, true)),
            "{size:?}: reconecta pedindo commands + channel_send"
        );
        h.get_by_label(dialogs::NOW_TEST).click_accesskit();
        h.run();
        assert!(matches!(h.state().action, Some(DialogAction::NightbotNowTest)));
        if let Dialog::Settings { nightbot, .. } = &mut h.state_mut().dialog {
            nightbot.now.command = NowState::Conflict("!musica".into());
        }
        h.run();
        h.get_by_label(dialogs::NOW_ADOPT).click_accesskit();
        h.run();
        assert!(matches!(h.state().action, Some(DialogAction::NightbotNowAdopt)));
        if let Dialog::Settings { draft, .. } = &mut h.state_mut().dialog {
            draft.nightbot_now_name = "musica".into();
        }
        h.state_mut().action = None;
        h.run();
        h.get_by_label(dialogs::SETTINGS_SAVE).click_accesskit();
        h.run();
        assert!(!matches!(h.state().action, Some(DialogAction::SaveSettings(_))), "{size:?}: nome inválido não salva");
        if let Dialog::Settings { draft, .. } = &mut h.state_mut().dialog {
            draft.nightbot_now_name = "!musica".into();
        }
        h.run();
        h.get_by_label(dialogs::SETTINGS_SAVE).click_accesskit();
        h.run();
        assert!(
            matches!(&h.state().action, Some(DialogAction::SaveSettings(s)) if s.nightbot_now_command && s.nightbot_announce),
            "{size:?}: salva com os dois recursos"
        );
    }
}
