//! v1.4.1: "Reproduzir"/"Aleatório" (ou clique sem filtro) numa playlist com mais
//! faixas do que a página carregou leva o resto (continuação do `browse`) logo
//! depois do `PlayTracks`; lista filtrada/ordenada, de outra playlist ou de uma
//! página já completa não leva. O lado do player (o resto entra com ou sem
//! reprodução automática) é coberto por `audio::controller::tests::v141_*`.
//!
//! `cargo test v141_ -- --nocapture`

use super::layout_tests::{app_harness, Variant};
use crate::ui::router::Content;
use crate::models::{Continuation, Page, PageHeader, PageKind, Track};

fn playlist(n: usize, more: bool) -> Page {
    let mut p = Page::empty(PageKind::Playlist);
    p.header = Some(PageHeader { title: "Playlist longa".into(), library_playlist_id: Some("PLlonga".into()), ..Default::default() });
    p.tracks = (0..n).map(|i| Track { video_id: format!("p{i:010}"), title: format!("Faixa {i}"), ..Default::default() }).collect();
    p.tracks_continuation = more.then(|| Continuation::Command("PAGINA2".into()));
    p
}

#[test]
fn v141_play_tracks_of_a_partial_page_carries_the_rest() {
    let mut h = app_harness(Variant { size: [1280.0, 720.0], ppp: 1.0, panel: false, deps_banner: false });
    let page = playlist(100, true);
    let tracks = page.tracks.clone();
    h.state_mut().nav.current_mut().content = Some(Content::Page(Box::new(page)));
    let app = h.state();
    assert_eq!(app.tracks_rest(&tracks, Some("PLlonga")), Some(Continuation::Command("PAGINA2".into())), "lista inteira: leva o resto");
    assert_eq!(app.tracks_rest(&tracks, None), None, "filtrada/ordenada (sem origem): só o que está na tela");
    assert_eq!(app.tracks_rest(&tracks[..50], Some("PLlonga")), None, "outra lista");
    assert_eq!(app.tracks_rest(&tracks[1..], Some("PLlonga")), None, "outra lista");
    assert_eq!(app.tracks_rest(&tracks, Some("PLoutra")), None, "outra playlist");
    h.state_mut().nav.current_mut().content = Some(Content::Page(Box::new(playlist(100, false))));
    assert_eq!(h.state().tracks_rest(&tracks, Some("PLlonga")), None, "página completa: nada a acrescentar");
}
