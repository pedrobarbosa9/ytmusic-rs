//! Testes ao vivo **com a conta real** (sessão salva por `ytmusic-rs.exe --login`).
//!
//! `cargo test live_auth -- --ignored --nocapture --test-threads=1`
//!
//! Regras: nada de cookies/títulos pessoais no stdout (só contagens e ids de
//! teste); toda mutação é desfeita no fim (avaliação restaurada, playlist
//! temporária excluída mesmo se uma etapa falhar).

#![cfg(test)]

use std::sync::Arc;
use std::time::Duration;

use crate::api::innertube::client::new_cpn;
use crate::api::innertube::InnerTube;
use crate::auth::Session;
use crate::models::{BrowseTarget, LibrarySort, LibraryTab, LikeStatus, Privacy};

/// Faixa ATV com vídeo oficial (Deep Purple — "Strange Kind of Woman"), usada nos fixtures.
const SONG: &str = "pMt0tVdInfc";

async fn api() -> (InnerTube, Arc<Session>) {
    let session = Arc::new(crate::auth::session::load().expect("sem sessão: rode `ytmusic-rs.exe --login` antes"));
    let api = InnerTube::new(crate::api::build_http_client().unwrap(), "pt", "BR");
    api.set_session(Some(session.clone()));
    api.bootstrap().await.expect("bootstrap");
    (api, session)
}

#[tokio::test]
#[ignore]
async fn live_auth_home_and_library() {
    let (api, _) = api().await;
    let acc = api.account_info().await.expect("conta");
    println!("conta reconhecida (handle presente: {})", acc.handle.is_some());
    let home = api.home(None).await.expect("início");
    let titles: Vec<&str> = home.sections.iter().map(|s| s.title.as_str()).take(6).collect();
    println!("Início: {} seções, {} chips; primeiras: {titles:?}", home.sections.len(), home.chips.len());
    assert!(home.sections.len() >= 3);
    for tab in LibraryTab::ALL.into_iter().filter(|t| !t.is_local()) {
        let p = api.library(tab, LibrarySort::RecentlyAdded).await.unwrap_or_else(|e| panic!("{}: {e:#}", tab.label()));
        let items: usize = p.sections.iter().map(|s| s.items.len()).sum();
        println!("Biblioteca/{:<17} {:>4} faixas, {:>4} itens", tab.label(), p.tracks.len(), items);
    }
}

async fn like_status(api: &InnerTube) -> Option<LikeStatus> {
    tokio::time::sleep(Duration::from_millis(1500)).await;
    api.watch_info(SONG, None).await.expect("next").like_status
}

#[tokio::test]
#[ignore]
async fn live_auth_like_dislike_roundtrip() {
    let (api, _) = api().await;
    let original = like_status(&api).await.expect("avaliação da faixa");
    println!("avaliação original: {original:?}");
    let mut seen = Vec::new();
    for s in [LikeStatus::Like, LikeStatus::Dislike, LikeStatus::Indifferent] {
        api.set_like(SONG, s).await.unwrap_or_else(|e| panic!("{s:?}: {e:#}"));
        let now = like_status(&api).await;
        println!("{s:?} -> servidor responde {now:?}");
        seen.push((s, now));
    }
    if original != LikeStatus::Indifferent {
        api.set_like(SONG, original).await.expect("restaurar avaliação");
        println!("avaliação restaurada para {original:?}");
    }
    for (sent, got) in seen {
        assert_eq!(got, Some(sent), "avaliação não sincronizou");
    }
}

#[tokio::test]
#[ignore]
async fn live_auth_temp_playlist_lifecycle() {
    let (api, _) = api().await;
    let id = api
        .create_playlist("ytmusic-rs teste temporário", "Criada e excluída pelos testes automáticos.", Privacy::Private, &[])
        .await
        .expect("criar");
    println!("playlist temporária criada: {id}");
    let result: anyhow::Result<()> = async {
        api.add_to_playlist(&id, &[SONG.to_owned()]).await?;
        tokio::time::sleep(Duration::from_secs(2)).await;
        let page = api.browse(&BrowseTarget::new(format!("VL{id}"))).await?;
        anyhow::ensure!(page.tracks.iter().any(|t| t.video_id == SONG), "faixa não apareceu");
        let h = page.header.as_ref().expect("cabeçalho");
        anyhow::ensure!(h.owned, "playlist deveria ser editável");
        let set = page.tracks[0].set_video_id.clone().expect("setVideoId");
        println!("faixa adicionada (setVideoId presente)");
        api.edit_playlist(&id, Some("ytmusic-rs teste (renomeada)"), None, None).await?;
        api.remove_from_playlist(&id, &[(SONG.to_owned(), set)]).await?;
        tokio::time::sleep(Duration::from_secs(2)).await;
        let page = api.browse(&BrowseTarget::new(format!("VL{id}"))).await?;
        anyhow::ensure!(page.tracks.is_empty(), "faixa não foi removida");
        anyhow::ensure!(page.title.as_deref() == Some("ytmusic-rs teste (renomeada)"), "título não mudou");
        println!("faixa removida e título editado");
        Ok(())
    }
    .await;
    api.delete_playlist(&id).await.expect("excluir playlist temporária");
    println!("playlist temporária excluída");
    result.expect("ciclo da playlist");
}

#[tokio::test]
#[ignore]
async fn live_auth_playback_telemetry_reaches_history() {
    let (api, _) = api().await;
    let meta = api.player_meta(SONG).await.expect("player");
    println!("player: lufs {:?}, telemetria {}", meta.loudness_lufs, meta.playback_url.is_some());
    let cpn = new_cpn();
    api.report_playback(&meta, &cpn).await.expect("stats/playback");
    api.report_watchtime(&meta, &cpn, 42.0, true).await.expect("stats/watchtime");
    println!("stats/playback e stats/watchtime aceitos (HTTP 2xx)");
    let mut found = false;
    for attempt in 1..=6 {
        tokio::time::sleep(Duration::from_secs(5)).await;
        let h = api.library(LibraryTab::History, LibrarySort::RecentlyAdded).await.expect("histórico");
        let top: Vec<&str> = h.sections.iter().flat_map(|s| &s.items).filter_map(|i| i.video_id.as_deref()).take(5).collect();
        if top.contains(&SONG) {
            println!("faixa no topo do Histórico após ~{} s", attempt * 5);
            found = true;
            break;
        }
    }
    assert!(found, "faixa não apareceu no Histórico do YouTube Music");
}

/// Música ↔ Vídeo de verdade: versão vinculada no `next` logado, posição mapeada
/// pelo `segmentMap` e stream da outra versão resolvido (o controlador faz
/// `load` + `seek` para a posição mapeada, o mesmo caminho do seek normal).
#[tokio::test]
#[ignore]
async fn live_auth_song_video_switch_keeps_position() {
    let (api, session) = api().await;
    let info = api.watch_info(SONG, None).await.expect("next");
    let q = api.watch_queue(Some(SONG), None, None).await.expect("rádio");
    let with_cp = q.tracks.iter().filter(|t| t.counterpart.is_some()).count();
    println!("fila logada: {} faixas, {with_cp} com versão vinculada; faixa atual vinculada: {}", q.tracks.len(), info.counterpart.is_some());
    let track = q.tracks.iter().find(|t| t.counterpart.is_some()).expect("nenhuma faixa com Música/Vídeo nesta conta/região");
    let cp = track.counterpart.as_ref().unwrap();
    let pos = 60_000;
    let mapped = cp.map_position(pos);
    println!(
        "{} ({}) -> {} ({}): {} trecho(s); 60,0 s viram {:.1} s",
        track.video_id,
        if track.is_video { "vídeo" } else { "música" },
        cp.track.video_id,
        if cp.track.is_video { "vídeo" } else { "música" },
        cp.segments.len(),
        mapped as f64 / 1000.0
    );
    assert_ne!(track.is_video, cp.track.is_video);
    let resolver = crate::audio::resolver::Resolver::new(Arc::new(crate::cache::store::Store::in_memory(1).unwrap()));
    let r = resolver.resolve(&cp.track.video_id, crate::models::AudioQuality::Medium, Some(&session)).await.expect("stream da versão vinculada");
    assert!(r.url.starts_with("https://"));
    println!("stream da versão vinculada resolvido ({})", r.ext);
    let back = track.swapped().unwrap().counterpart.unwrap();
    assert!(back.map_position(mapped).abs_diff(pos) < 1000, "ida e volta preserva a posição");
}
