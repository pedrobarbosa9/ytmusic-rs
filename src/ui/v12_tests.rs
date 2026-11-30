//! UI headless (kittest) e regras puras da v1.2: atalhos novos, diálogo do X,
//! aviso de música repetida, Configurações de áudio (saída, equalizador,
//! crossfade) e sistema (autostart, atalho), votos nas colaborativas e o
//! filtro/ordenação local das listas.

use std::time::Duration;

use eframe::egui::{self, vec2, Key, Modifiers};
use egui_kittest::kittest::Queryable;
use egui_kittest::Harness;

use super::actions::Action;
use super::app::{duplicate_ids, queue_video_ids, Shortcuts, VOLUME_STEP};
use super::dialogs::{self, Dialog, DialogAction, SystemPanel};
use super::likes::{Likes, RowLikes};
use super::pages::detail::{filtered_order, fold, TrackSort};
use super::thumbs::ThumbCache;
use super::widgets::{self, RowExtra, TRACK_ROW_H};
use crate::audio::eq::{EqPreset, EqSettings};
use crate::models::{RequestSource, Settings, SongRequest, Track, Vote, VoteStatus};

fn themed(ctx: &egui::Context) -> bool {
    let id = egui::Id::unique("v12-themed");
    if ctx.data(|d| d.get_temp::<bool>(id).unwrap_or(false)) {
        return true;
    }
    super::theme::install(ctx);
    ctx.data_mut(|d| d.insert_temp(id, true));
    false
}

fn track(id: &str, title: &str, artist: &str, secs: u64) -> Track {
    Track {
        video_id: id.into(),
        title: title.into(),
        artist: artist.into(),
        duration: Some(Duration::from_secs(secs)),
        ..Default::default()
    }
}

// ---- atalhos -------------------------------------------------------------------

#[test]
fn v12_shortcuts_volume_shuffle_repeat_queue_filter() {
    let mut h = Harness::builder().with_size(vec2(300.0, 200.0)).build_ui_state(
        |ui, seen: &mut Vec<Shortcuts>| {
            let ctx = &ui.ctx().clone();
            let s = ctx.input(Shortcuts::read);
            if s != Shortcuts::default() {
                seen.push(s);
            }
            egui::CentralPanel::default().show(ui, |_| {});
        },
        Vec::new(),
    );
    h.run();
    let mut press = |m: Modifiers, k: Key| {
        h.state_mut().clear();
        h.key_press_modifiers(m, k);
        h.run();
        h.state_mut().pop()
    };
    assert_eq!(press(Modifiers::NONE, Key::ArrowUp).and_then(|s| s.volume), Some(VOLUME_STEP));
    assert_eq!(press(Modifiers::NONE, Key::ArrowDown).and_then(|s| s.volume), Some(-VOLUME_STEP));
    assert!(press(Modifiers::NONE, Key::S).is_some_and(|s| s.shuffle));
    assert!(press(Modifiers::NONE, Key::R).is_some_and(|s| s.repeat));
    assert!(press(Modifiers::NONE, Key::Q).is_some_and(|s| s.queue));
    assert!(press(Modifiers::NONE, Key::G).is_some_and(|s| s.goto_current));
    let f = press(Modifiers::COMMAND | Modifiers::SHIFT, Key::F).unwrap();
    assert!(f.filter && !f.search, "Ctrl+Shift+F filtra a lista, não abre a busca");
    let f = press(Modifiers::COMMAND, Key::F).unwrap();
    assert!(f.search && !f.filter);
    // Com modificador não vira atalho de letra (Ctrl+S, Shift+R...).
    assert!(press(Modifiers::COMMAND, Key::S).is_none_or(|s| !s.shuffle));
    assert!(press(Modifiers::SHIFT, Key::R).is_none_or(|s| !s.repeat));
}

// ---- diálogos ------------------------------------------------------------------

struct DialogState {
    dialog: Dialog,
    action: Option<DialogAction>,
}

fn dialog_harness(dialog: Dialog) -> Harness<'static, DialogState> {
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

#[test]
fn v12_close_dialog_choices_and_remember() {
    let mut h = dialog_harness(Dialog::Close { remember: true });
    h.run();
    h.get_by_label(dialogs::CLOSE_TRAY).click_accesskit();
    h.run();
    assert!(matches!(h.state().action, Some(DialogAction::CloseChoice { tray: true, remember: true })));

    let mut h = dialog_harness(Dialog::Close { remember: true });
    h.run();
    h.get_by_label(dialogs::CLOSE_REMEMBER).click_accesskit();
    h.run();
    h.get_by_label(dialogs::CLOSE_EXIT).click_accesskit();
    h.run();
    assert!(
        matches!(h.state().action, Some(DialogAction::CloseChoice { tray: false, remember: false })),
        "desmarcar 'Lembrar' não salva a escolha"
    );

    let mut h = dialog_harness(Dialog::Close { remember: true });
    h.run();
    h.get_by_label("Cancelar").click_accesskit();
    h.run();
    assert!(matches!(h.state().action, Some(DialogAction::Close)));
}

#[test]
fn v12_duplicates_dialog_adds_all_or_only_missing() {
    let ids: Vec<String> = ["aaaaaaaaaaa", "bbbbbbbbbbb", "ccccccccccc"].map(String::from).to_vec();
    let mk = || Dialog::Duplicates {
        playlist_id: "PLx".into(),
        playlist: "Rock".into(),
        video_ids: ids.clone(),
        dups: vec!["bbbbbbbbbbb".into()],
        busy: false,
        error: None,
    };
    let mut h = dialog_harness(mk());
    h.run();
    assert!(h.query_by_label_contains("1 das 3 músicas já estão na playlist \"Rock\"").is_some());
    h.get_by_label(dialogs::DUP_SKIP).click_accesskit();
    h.run();
    match &h.state().action {
        Some(DialogAction::AddToConfirmed { playlist_id, video_ids }) => {
            assert_eq!(playlist_id, "PLx");
            assert_eq!(video_ids, &["aaaaaaaaaaa", "ccccccccccc"], "só as que faltam");
        }
        _ => panic!("esperava AddToConfirmed"),
    }
    let mut h = dialog_harness(mk());
    h.run();
    h.get_by_label(dialogs::DUP_ADD_ANYWAY).click_accesskit();
    h.run();
    assert!(matches!(&h.state().action, Some(DialogAction::AddToConfirmed { video_ids, .. }) if video_ids.len() == 3));
    assert_eq!(
        dialogs::duplicates_message(1, 1, "Rock"),
        "Esta música já está na playlist \"Rock\". Adicionar mesmo assim?"
    );
}

fn settings_dialog(draft: Settings, system: SystemPanel) -> Harness<'static, DialogState> {
    dialog_harness(Dialog::Settings {
        draft,
        storage: Default::default(),
        about: Default::default(),
        ytdlp: Default::default(),
        nightbot: Default::default(),
        themes: Vec::new(),
        system,
        tab: Default::default(),
    })
}

#[test]
fn v12_settings_eq_preset_previews_and_marks_custom() {
    let mut h = settings_dialog(Settings::default(), SystemPanel::default());
    h.run();
    h.get_by_role_and_label(egui::accesskit::Role::Tab, dialogs::SettingsTab::Audio.label()).click_accesskit();
    h.run();
    h.get_by_label(dialogs::EQ_ENABLE).click_accesskit();
    h.run();
    assert!(matches!(h.state().action, Some(DialogAction::PreviewEq(EqSettings { enabled: true, .. }))));
    // Preset pelo ComboBox (o 2º combo da seção de áudio, logo depois do dispositivo).
    h.state_mut().action = None;
    // Combos da aba Áudio, na ordem da tela: saída, preset.
    let combos: Vec<_> = h.query_all_by_role(egui::accesskit::Role::ComboBox).collect();
    assert!(combos.len() >= 2, "{} combos", combos.len());
    let flat = combos.get(1);
    flat.expect("combo do preset").click_accesskit();
    h.run();
    h.get_by_label(EqPreset::BassBoost.label()).click_accesskit();
    h.run();
    let Dialog::Settings { draft, .. } = &h.state().dialog else { panic!() };
    assert_eq!(draft.eq_preset, EqPreset::BassBoost);
    assert_eq!(Some((draft.eq.preamp, draft.eq.bands)), EqPreset::BassBoost.values());
    assert!(matches!(h.state().action, Some(DialogAction::PreviewEq(e)) if e.bands[0] == 60));
    // Banda mexida à mão: vira Personalizado.
    if let Dialog::Settings { draft, .. } = &mut h.state_mut().dialog {
        draft.eq.bands[9] = 15;
        draft.eq_preset = EqPreset::matching(draft.eq.preamp, &draft.eq.bands);
        assert_eq!(draft.eq_preset, EqPreset::Custom);
    }
}

#[test]
fn v12_settings_device_autostart_and_shortcut() {
    let system = SystemPanel { devices: vec!["Fone USB (Realtek)".into(), "Voicemeeter Input".into()], autostart: false };
    let mut h = settings_dialog(Settings::default(), system);
    h.run();
    h.get_by_role_and_label(egui::accesskit::Role::Tab, dialogs::SettingsTab::Audio.label()).click_accesskit();
    h.run();
    let device = h.query_all_by_role(egui::accesskit::Role::ComboBox).next().expect("combo do dispositivo");
    device.click_accesskit();
    h.run();
    h.get_by_label("Voicemeeter Input").click_accesskit();
    h.run();
    assert!(matches!(&h.state().action, Some(DialogAction::PreviewDevice(d)) if d == "Voicemeeter Input"));
    h.get_by_role_and_label(egui::accesskit::Role::Tab, dialogs::SettingsTab::General.label()).click_accesskit();
    h.run();
    h.get_by_label(dialogs::AUTOSTART).click_accesskit();
    h.run();
    assert!(matches!(h.state().action, Some(DialogAction::SetAutostart(true))));
    h.get_by_label(dialogs::START_MENU_SHORTCUT).click_accesskit();
    h.run();
    assert!(matches!(h.state().action, Some(DialogAction::CreateStartMenuShortcut)));
}

#[test]
fn v12_settings_save_keeps_new_fields() {
    let draft = Settings { crossfade_secs: 3, nightbot_max_minutes: 7, obs_files: true, ..Default::default() };
    let mut h = settings_dialog(draft.clone(), SystemPanel::default());
    h.run();
    h.get_by_label(dialogs::SETTINGS_SAVE).click_accesskit();
    h.run();
    match &h.state().action {
        Some(DialogAction::SaveSettings(s)) => assert_eq!(**s, draft),
        _ => panic!("esperava SaveSettings"),
    }
}

// ---- votos nas colaborativas -----------------------------------------------------

struct RowState {
    tracks: Vec<Track>,
    likes: Likes,
    thumbs: ThumbCache,
    actions: Vec<Action>,
    logged_in: bool,
}

fn rows_harness(tracks: Vec<Track>, logged_in: bool) -> Harness<'static, RowState> {
    let rt = Box::leak(Box::new(tokio::runtime::Builder::new_current_thread().build().unwrap()));
    let store = std::sync::Arc::new(crate::cache::store::Store::in_memory(1).unwrap());
    let thumbs = ThumbCache::new(reqwest::Client::new(), rt.handle().clone(), store);
    Harness::builder().with_size(vec2(900.0, 300.0)).build_ui_state(
        |ui, s: &mut RowState| {
            let ctx = &ui.ctx().clone();
            if !themed(ctx) {
                return;
            }
            egui::CentralPanel::default().show(ui, |ui| {
                let rows = RowLikes::new(&s.likes, s.logged_in);
                for (i, t) in s.tracks.iter().enumerate() {
                    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), TRACK_ROW_H), egui::Sense::hover());
                    let (_, acts) = widgets::track_row(ui, rect, i, t, &mut s.thumbs, false, false, RowExtra::None, rows);
                    s.actions.extend(acts);
                }
            });
        },
        RowState { tracks, likes: Likes::default(), thumbs, actions: Vec::new(), logged_in },
    )
}

fn vote(status: VoteStatus, votes: i64) -> Vote {
    Vote {
        item_id: "56B44F6D10557CC6".into(),
        votes,
        status,
        up: "UP".into(),
        up_undo: "UPUNDO".into(),
        down: "DOWN".into(),
        down_undo: "DOWNUNDO".into(),
    }
}

#[test]
fn v12_vote_click_logic() {
    let v = vote(VoteStatus::None, 0);
    assert_eq!(v.click(true), ("UP", VoteStatus::Up, 1));
    assert_eq!(v.click(false), ("DOWN", VoteStatus::Down, -1));
    let up = vote(VoteStatus::Up, 3);
    assert_eq!(up.click(true), ("UPUNDO", VoteStatus::None, 2), "clicar de novo desfaz");
    assert_eq!(up.click(false), ("DOWN", VoteStatus::Down, 1), "de apoio para reprovação: −2");
    let down = vote(VoteStatus::Down, -2);
    assert_eq!(down.click(false), ("DOWNUNDO", VoteStatus::None, -1));
    assert_eq!(down.click(true), ("UP", VoteStatus::Up, 0));
}

#[test]
fn v12_vote_buttons_in_collaborative_rows() {
    let mut t = track("dQw4w9WgXcQ", "Faixa", "Artista", 200);
    t.added_by = Some("Fulano".into());
    t.vote = Some(Box::new(vote(VoteStatus::Up, 4)));
    let plain = track("jNQXAC9IVRw", "Sem votos", "Artista", 100);
    let mut h = rows_harness(vec![t, plain], true);
    h.run();
    let ups: Vec<_> = h.query_all_by_label(widgets::VOTE_UP).collect();
    assert_eq!(ups.len(), 1, "só a faixa da colaborativa tem votos");
    h.get_by_label(widgets::VOTE_DOWN).click_accesskit();
    h.run();
    assert!(matches!(h.state().actions.last(), Some(Action::Vote { item_id, up: false }) if item_id == "56B44F6D10557CC6"));
    // Sem login: placar visível, botões desabilitados (nenhuma ação).
    let mut t = track("dQw4w9WgXcQ", "Faixa", "Artista", 200);
    t.vote = Some(Box::new(vote(VoteStatus::None, 1)));
    let mut h = rows_harness(vec![t], false);
    h.run();
    h.get_by_label(widgets::VOTE_UP).click_accesskit();
    h.run();
    assert!(h.state().actions.is_empty());
}

// ---- filtro e ordenação local ----------------------------------------------------

#[test]
fn v12_filter_and_sort_rules() {
    let mut a = track("aaaaaaaaaaa", "Canção do Mar", "Dulce Pontes", 260);
    a.added_by = Some("Zé".into());
    let mut b = track("bbbbbbbbbbb", "Ação e Reação", "Banda B", 180);
    b.album = Some("Mar Aberto".into());
    let c = track("ccccccccccc", "Outra", "artista c", 200);
    let list = vec![a, b, c];
    assert_eq!(fold("AÇÃO Ñ É"), "acao n e");
    assert_eq!(filtered_order(&list, "", TrackSort::Original), [0, 1, 2]);
    assert_eq!(filtered_order(&list, "acao", TrackSort::Original), [1], "sem acento e sem caixa");
    assert_eq!(filtered_order(&list, "mar", TrackSort::Original), [0, 1], "título e álbum");
    assert_eq!(filtered_order(&list, "mar dulce", TrackSort::Original), [0], "todos os termos");
    assert_eq!(filtered_order(&list, "zé", TrackSort::Original), [0], "quem adicionou");
    assert!(filtered_order(&list, "xyz", TrackSort::Title).is_empty());
    assert_eq!(filtered_order(&list, "", TrackSort::Title), [1, 0, 2]);
    assert_eq!(filtered_order(&list, "", TrackSort::Artist), [2, 1, 0], "artista sem diferenciar caixa");
    assert_eq!(filtered_order(&list, "", TrackSort::Duration), [1, 2, 0]);
    assert_eq!(filtered_order(&list, "", TrackSort::AddedBy), [0, 1, 2], "sem autor vai para o fim (estável)");
}

#[test]
fn v12_queue_to_playlist_and_duplicates() {
    let q = vec![
        track("aaaaaaaaaaa", "A", "x", 1),
        track("bbbbbbbbbbb", "B", "x", 1),
        track("aaaaaaaaaaa", "A de novo", "x", 1),
        track("inválido", "C", "x", 1),
    ];
    assert_eq!(queue_video_ids(&q), ["aaaaaaaaaaa", "bbbbbbbbbbb"], "sem repetidas nem ids inválidos");
    let many: Vec<Track> = (0..800).map(|i| track(&format!("{i:0>11}"), "t", "x", 1)).collect();
    assert_eq!(queue_video_ids(&many).len(), 500, "teto de 500");
    let wanted: Vec<String> = ["aaaaaaaaaaa", "zzzzzzzzzzz", "aaaaaaaaaaa"].map(String::from).to_vec();
    assert_eq!(duplicate_ids(&wanted, &q), ["aaaaaaaaaaa"]);
    assert!(duplicate_ids(&wanted, &[]).is_empty());
}

#[test]
fn v12_request_rows_keep_labels() {
    // Pedido do chat continua com "Pedido por" na fila (o menu ganhou Promover/Pular).
    let mut t = track("dQw4w9WgXcQ", "Pedido", "Artista", 200);
    t.request = Some(SongRequest { id: "abc".into(), user: Some("fulano".into()), source: RequestSource::Queue });
    assert_eq!(super::queue::subtitle(&t), "Pedido por @fulano  •  Artista");
}

#[test]
fn v12_crossfade_curve_is_equal_power() {
    use crate::audio::decoder::crossfade_gains;
    assert_eq!(crossfade_gains(0, 100), (0.0, 1.0));
    let (i, o) = crossfade_gains(100, 100);
    assert!((i - 1.0).abs() < 1e-6 && o.abs() < 1e-6);
    for d in 0..=100 {
        let (i, o) = crossfade_gains(d, 100);
        assert!((i * i + o * o - 1.0).abs() < 1e-5, "potência constante em {d}");
    }
    assert_eq!(crossfade_gains(5, 0).0, 1.0, "total zero não divide por zero");
}
