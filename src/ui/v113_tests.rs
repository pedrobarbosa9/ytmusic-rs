//! UI headless (kittest) da v1.1.3: polegar de "Gostei" nas linhas de faixa
//! (álbum/playlist) e de lista (busca, "Principais músicas" do artista), com o
//! estado da sessão sincronizando todas as linhas da mesma música.

use std::time::Duration;

use eframe::egui::{self, vec2};
use egui_kittest::kittest::Queryable;
use egui_kittest::Harness;

use super::actions::Action;
use super::likes::{self, Likes, RowLikes};
use super::thumbs::ThumbCache;
use super::widgets::{self, RowExtra, TRACK_ROW_H};
use crate::models::{ItemKind, LikeStatus, MediaItem, Track};

const LIKED: &str = "dQw4w9WgXcQ";
const OTHER: &str = "jNQXAC9IVRw";

fn themed(ctx: &egui::Context) -> bool {
    let id = egui::Id::unique("v113-themed");
    if ctx.data(|d| d.get_temp::<bool>(id).unwrap_or(false)) {
        return true;
    }
    super::theme::install(ctx);
    ctx.data_mut(|d| d.insert_temp(id, true));
    false
}

struct State {
    tracks: Vec<Track>,
    items: Vec<MediaItem>,
    likes: Likes,
    logged_in: bool,
    thumbs: ThumbCache,
    actions: Vec<Action>,
}

fn harness(tracks: Vec<Track>, items: Vec<MediaItem>, logged_in: bool) -> Harness<'static, State> {
    let rt = Box::leak(Box::new(tokio::runtime::Builder::new_current_thread().build().unwrap()));
    let store = std::sync::Arc::new(crate::cache::store::Store::in_memory(1).unwrap());
    let thumbs = ThumbCache::new(reqwest::Client::new(), rt.handle().clone(), store);
    Harness::builder().with_size(vec2(900.0, 420.0)).build_ui_state(
        |ui, s: &mut State| {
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
                for it in &s.items {
                    widgets::list_row(ui, it, &mut s.thumbs, None, 600.0, rows, &mut s.actions);
                }
            });
        },
        State { tracks, items, likes: Likes::default(), logged_in, thumbs, actions: Vec::new() },
    )
}

fn track(id: &str, title: &str, like: Option<LikeStatus>) -> Track {
    Track {
        video_id: id.into(),
        title: title.into(),
        artist: "Artista".into(),
        duration: Some(Duration::from_secs(200)),
        like,
        ..Default::default()
    }
}

fn item(kind: ItemKind, id: Option<&str>, title: &str, like: Option<LikeStatus>) -> MediaItem {
    MediaItem {
        title: title.into(),
        subtitle: "Música • Artista".into(),
        artists: "Artista".into(),
        thumbnail: None,
        kind,
        video_id: id.map(str::to_owned),
        browse: None,
        play: None,
        explicit: false,
        color: None,
        artist_refs: Vec::new(),
        album_id: None,
        like,
    }
}

fn song(id: &str, title: &str, like: Option<LikeStatus>) -> MediaItem {
    item(ItemKind::Song, Some(id), title, like)
}

fn liked_buttons<S>(h: &Harness<'_, S>) -> usize {
    h.query_all_by_label(likes::label(true)).count()
}

/// A linha curtida mostra o polegar cheio (sem precisar do mouse); clicar nele pede
/// "remover Gostei" para aquela música.
#[test]
fn liked_rows_show_thumb_and_toggle() {
    let tracks = vec![track(LIKED, "Curtida", Some(LikeStatus::Like)), track(OTHER, "Neutra", Some(LikeStatus::Indifferent))];
    let items = vec![song(LIKED, "Curtida (busca)", Some(LikeStatus::Like)), song(OTHER, "Neutra (busca)", None)];
    let mut h = harness(tracks, items, true);
    h.run_steps(2);
    assert_eq!(liked_buttons(&h), 2, "faixa do álbum + resultado da busca");
    h.query_all_by_label(likes::label(true)).next().unwrap().click_accesskit();
    h.run_steps(2);
    let acts: Vec<_> = h
        .state()
        .actions
        .iter()
        .filter_map(|a| match a {
            Action::SetLike { video_id, status } => Some((video_id.clone(), *status)),
            _ => None,
        })
        .collect();
    assert_eq!(acts, vec![(LIKED.to_owned(), LikeStatus::Indifferent)]);
}

/// Avaliação feita na sessão (barra do player, outra lista, atalho global) vale em
/// todas as linhas da mesma música na hora, sem recarregar a página.
#[test]
fn session_like_syncs_every_row() {
    let tracks = vec![track(LIKED, "Curtida", Some(LikeStatus::Like)), track(OTHER, "Neutra", None)];
    let items = vec![song(LIKED, "Curtida (busca)", Some(LikeStatus::Like)), song(OTHER, "Neutra (artista)", None)];
    let mut h = harness(tracks, items, true);
    h.run_steps(2);
    assert_eq!(liked_buttons(&h), 2);

    // Curtiu a outra música pela barra do player: as duas linhas dela ganham o polegar.
    h.state_mut().likes.set(OTHER, LikeStatus::Like);
    h.run_steps(2);
    assert_eq!(liked_buttons(&h), 4);

    // Removeu o "Gostei" da primeira: some de todas as linhas dela, mesmo com a página
    // ainda dizendo LIKE.
    h.state_mut().likes.set(LIKED, LikeStatus::Indifferent);
    h.run_steps(2);
    assert_eq!(liked_buttons(&h), 2);

    // A API recusou: volta ao que a página trouxe.
    h.state_mut().likes.restore(LIKED, None);
    h.run_steps(2);
    assert_eq!(liked_buttons(&h), 4);
}

/// Visitante: o polegar de uma curtida conhecida aparece, mas não aceita clique
/// (nem aparece vazado ao passar o mouse); artistas/álbuns nunca têm polegar.
#[test]
fn visitor_and_non_songs() {
    let album = item(ItemKind::Album, None, "Álbum", None);
    let mut h = harness(vec![track(LIKED, "Curtida", Some(LikeStatus::Like))], vec![album], false);
    h.run_steps(2);
    let node = h.get_by_label(likes::label(true));
    assert!({ use egui_kittest::kittest::NodeT; node.accesskit_node().is_disabled() }, "sem conta não dá para avaliar");
    assert_eq!(h.query_all_by_label(likes::label(false)).count(), 0);
}

/// Tela de erro com 502/504 (VPN/proxy): título e dica em português no lugar da
/// mensagem técnica, com "Tentar novamente" e o atalho para os downloads.
#[test]
fn gateway_error_screen_explains_vpn() {
    struct S {
        err: String,
        out: Vec<Action>,
    }
    for (err, title) in [
        ("InnerTube /browse respondeu HTTP 502: ", "O YouTube não respondeu (erro de gateway)"),
        ("falha de rede em /browse: error sending request: operation timed out", "A conexão demorou demais"),
        ("falha de rede em /browse: invalid peer certificate: UnknownIssuer", "Conexão segura recusada"),
    ] {
        let mut h = Harness::builder().with_size(vec2(900.0, 600.0)).build_ui_state(
            |ui, s: &mut S| {
                let ctx = &ui.ctx().clone();
                if !themed(ctx) {
                    return;
                }
                egui::CentralPanel::default().show(ui, |ui| widgets::error_box(ui, "Não foi possível carregar", &s.err, &mut s.out));
            },
            S { err: err.into(), out: Vec::new() },
        );
        h.run_steps(2);
        h.get_by_label(title);
        assert!(h.query_by_label_contains("InnerTube").is_none(), "{err}: detalhe técnico escondido");
        if title.contains("gateway") {
            h.get_by_label_contains("VPN ou proxy");
            h.get_by_label(widgets::SEE_DOWNLOADS);
        }
        h.get_by_label(widgets::RETRY).click_accesskit();
        h.run_steps(2);
        assert!(matches!(h.state().out.last(), Some(Action::Retry)));
    }
}
