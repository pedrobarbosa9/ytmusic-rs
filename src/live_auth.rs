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
    // Fase 4: sessão válida responde `logged_in=1` e não dispara o aviso de expiração.
    assert!(!api.session_expired(), "sessão válida marcada como expirada");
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
        .create_playlist("ytmusic-rs teste temporário", "Criada e excluída pelos testes automáticos.", Privacy::Private, &[], false)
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

/// Playlist colaborativa de verdade: criada com `params` "KAE=" (o "Collab" do site),
/// com uma faixa, aparece com o selo e "Adicionado por" em cada faixa; a comum, sem.
/// Também lê a playlist colaborativa já existente na conta, se houver. Tudo é excluído no fim.
#[tokio::test]
#[ignore]
async fn live_auth_collaborative_playlist() {
    let (api, _) = api().await;
    let mut created = Vec::new();
    let result: anyhow::Result<()> = async {
        for collab in [true, false] {
            let id = api
                .create_playlist("ytmusic-rs teste colaborativa", "Criada e excluída pelos testes automáticos.", Privacy::Private, &[], collab)
                .await?;
            created.push(id.clone());
            api.add_to_playlist(&id, &[SONG.to_owned()]).await?;
            tokio::time::sleep(Duration::from_secs(2)).await;
            let page = api.browse(&BrowseTarget::new(format!("VL{id}"))).await?;
            let h = page.header.as_ref().expect("cabeçalho");
            let added: Vec<bool> = page.tracks.iter().map(|t| t.added_by.is_some()).collect();
            println!("collab={collab}: selo={} colaboradores={} faixas com autor={added:?}", h.collaborative, h.collaborators);
            anyhow::ensure!(!page.tracks.is_empty(), "faixa não apareceu");
            anyhow::ensure!(added.iter().all(|&a| a == collab), "\"Adicionado por\" só na colaborativa");
            anyhow::ensure!(h.collaborative == collab, "selo de colaborativa");
            anyhow::ensure!(h.strapline.is_some(), "dono no cabeçalho");
        }
        Ok(())
    }
    .await;
    for id in &created {
        api.delete_playlist(id).await.expect("excluir playlist temporária");
    }
    println!("{} playlist(s) temporária(s) excluída(s)", created.len());
    result.expect("playlist colaborativa");

    // Playlist colaborativa já existente na biblioteca (a do usuário ou uma em que ele colabora).
    let lib = api.library(crate::models::LibraryTab::Playlists, LibrarySort::RecentlyAdded).await.expect("biblioteca");
    for item in lib.sections.iter().flat_map(|s| s.items.iter()).take(25) {
        let Some(b) = &item.browse else { continue };
        if !b.browse_id.starts_with("VLPL") {
            continue;
        }
        let page = api.browse(b).await.expect("playlist");
        if let Some(h) = page.header.as_ref().filter(|h| h.collaborative) {
            let with_author = page.tracks.iter().filter(|t| t.added_by.is_some()).count();
            println!("colaborativa existente: {} faixas, {with_author} com autor, {} avatares", page.tracks.len(), h.collaborators);
            assert!(with_author > 0);
            break;
        }
    }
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

/// Salvar/remover álbum da biblioteca (aba Álbuns com dado real; estado restaurado).
#[tokio::test]
#[ignore]
async fn live_auth_save_album_roundtrip() {
    let (api, _) = api().await;
    // "A Night At The Opera" (fixture `album.json`).
    const ALBUM: &str = "OLAK5uy_l1f7SwAdoPQcJCeha3GlMxYiLQxtu4v14";
    let count = |p: &crate::models::Page| p.sections.iter().map(|s| s.items.len()).sum::<usize>();
    let before = count(&api.library(LibraryTab::Albums, LibrarySort::RecentlyAdded).await.expect("álbuns"));
    api.set_in_library(ALBUM, true).await.expect("salvar");
    tokio::time::sleep(Duration::from_secs(3)).await;
    let during = api.library(LibraryTab::Albums, LibrarySort::RecentlyAdded).await.expect("álbuns");
    let found = during.sections.iter().flat_map(|s| &s.items).any(|i| i.kind == crate::models::ItemKind::Album);
    api.set_in_library(ALBUM, false).await.expect("remover");
    tokio::time::sleep(Duration::from_secs(3)).await;
    let after = count(&api.library(LibraryTab::Albums, LibrarySort::RecentlyAdded).await.expect("álbuns"));
    println!("álbuns na biblioteca: antes {before}, com o salvo {}, depois {after}", count(&during));
    assert!(found && count(&during) == before + 1, "álbum salvo não apareceu na aba Álbuns");
    assert_eq!(after, before, "estado da biblioteca restaurado");
}

/// Música ↔ Vídeo de ponta a ponta no controlador (motor real, volume 0):
/// toca, pula para 60 s, alterna e confere a posição mapeada na outra versão.
#[test]
#[ignore]
fn live_auth_controller_switch_end_to_end() {
    use crate::audio::controller::{PlayerCmd, PlayerHandle};
    use crate::audio::PlaybackState;
    use std::time::Instant;

    let rt = tokio::runtime::Runtime::new().unwrap();
    let (api, _) = rt.block_on(api());
    let api = Arc::new(api);
    let q = rt.block_on(api.watch_queue(Some(SONG), None, None)).expect("rádio");
    let track = q.tracks.into_iter().find(|t| t.counterpart.is_some()).expect("faixa com versão vinculada");
    let cp_id = track.counterpart.as_ref().unwrap().track.video_id.clone();
    let expected_ms = track.counterpart.as_ref().unwrap().map_position(60_000);

    let store = Arc::new(crate::cache::store::Store::in_memory(1).unwrap());
    let resolver = Arc::new(crate::audio::resolver::Resolver::new(store.clone()));
    let dir = std::env::temp_dir().join(format!("ytm-live-switch-{}", std::process::id()));
    let offline = crate::offline::Offline::new(store, dir.clone(), api.clone(), resolver.clone(), rt.handle().clone(), Arc::new(|| {}));
    // Sem telemetria aqui (o histórico já é testado à parte).
    let settings = crate::models::Settings { report_history: false, ..Default::default() };
    let player = PlayerHandle::spawn(rt.handle(), api, resolver, offline, settings, Arc::new(|| {}));
    player.engine().set_volume(0.0);

    let wait = |what: &str, secs: u64, cond: &dyn Fn() -> bool| {
        let t0 = Instant::now();
        while !cond() {
            assert!(t0.elapsed() < Duration::from_secs(secs), "timeout: {what}");
            std::thread::sleep(Duration::from_millis(100));
        }
        println!("{what} em {:.1} s", t0.elapsed().as_secs_f32());
    };
    player.send(PlayerCmd::PlayTracks { tracks: vec![track.clone()], start: 0, shuffle: false, playlist_id: None });
    wait("tocando a versão original", 30, &|| player.engine().status().state == PlaybackState::Playing);
    player.engine().seek(Duration::from_secs(60));
    wait("posição em 60 s", 30, &|| {
        let s = player.engine().status();
        s.state == PlaybackState::Playing && s.position >= Duration::from_secs(60)
    });
    let before = player.engine().status().position.as_millis() as u64;
    player.send(PlayerCmd::SwitchCounterpart);
    wait("tocando a versão vinculada", 40, &|| {
        player.view().current().is_some_and(|t| t.video_id == cp_id) && player.engine().status().state == PlaybackState::Playing
    });
    std::thread::sleep(Duration::from_millis(300));
    let after = player.engine().status().position.as_millis() as u64;
    let want = track.counterpart.as_ref().unwrap().map_position(before);
    println!(
        "{} -> {}: posição {:.1} s -> {:.1} s (esperado ~{:.1} s; mapa de 60 s = {:.1} s)",
        track.video_id,
        cp_id,
        before as f64 / 1000.0,
        after as f64 / 1000.0,
        want as f64 / 1000.0,
        expected_ms as f64 / 1000.0
    );
    player.engine().stop();
    let _ = std::fs::remove_dir_all(dir);
    assert!(after.abs_diff(want) < 3_000, "posição não foi mantida ao alternar");
}

/// Toda capa da Início logada (inclusive mixes personalizados) passa na allowlist e baixa.
#[tokio::test]
#[ignore]
async fn live_auth_home_covers() {
    let (api, _) = api().await;
    let home = api.home(None).await.expect("início");
    let items: Vec<_> = home.sections.iter().flat_map(|s| s.items.iter()).collect();
    let missing: Vec<&str> = items.iter().filter(|i| i.thumbnail.is_none()).map(|i| i.title.as_str()).collect();
    let blocked: Vec<&str> = items
        .iter()
        .filter_map(|i| i.thumbnail.as_deref())
        .filter(|u| !crate::util::validate::is_allowed_image_url(u))
        .collect();
    let mixart: Vec<&str> = items.iter().filter_map(|i| i.thumbnail.as_deref()).filter(|u| u.contains("/image/mixart")).collect();
    println!("Início: {} itens, {} sem capa, {} fora da allowlist, {} mixes com arte gerada", items.len(), missing.len(), blocked.len(), mixart.len());
    assert!(missing.is_empty() && blocked.is_empty(), "sem capa: {}; bloqueadas: {}", missing.len(), blocked.len());
    if let Some(u) = mixart.first() {
        let r = crate::api::build_http_client().unwrap().get(*u).send().await.expect("capa do mix");
        let ct = r.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("").to_owned();
        let bytes = r.bytes().await.unwrap();
        println!("arte do mix: {ct}, {} bytes", bytes.len());
        assert!(ct.starts_with("image/") && bytes.len() > 1000);
    }
}

/// Despeja respostas cruas (Início logada, biblioteca de playlists) em `YTM_DUMP_DIR`
/// para inspecionar estruturas novas (mixes, playlists colaborativas). Nunca versionar.
/// `$env:YTM_DUMP_DIR="..."; cargo test live_auth_dump -- --ignored --nocapture`
#[tokio::test]
#[ignore]
async fn live_auth_dump_raw() {
    let Some(dir) = std::env::var_os("YTM_DUMP_DIR").map(std::path::PathBuf::from) else { return };
    let (api, _) = api().await;
    let ids: Vec<String> = std::env::var("YTM_DUMP_IDS").unwrap_or("FEmusic_home,FEmusic_liked_playlists".into()).split(',').map(str::to_owned).collect();
    for id in ids {
        let v = api.browse_raw(&id, None).await.expect("browse");
        std::fs::write(dir.join(format!("{id}.json")), serde_json::to_vec_pretty(&v).unwrap()).unwrap();
        println!("{id}: gravado");
    }
    if let Ok(q) = std::env::var("YTM_DUMP_SEARCH") {
        let v = api.search_raw(&q).await.expect("search");
        std::fs::write(dir.join("search.json"), serde_json::to_vec_pretty(&v).unwrap()).unwrap();
        println!("busca: gravada");
    }
}

/// v1.2: resposta crua da primeira playlist colaborativa da biblioteca (votos por
/// faixa, `votingViewModel`). Só leitura. `$env:YTM_DUMP_DIR="..."; cargo test live_auth_dump_collab -- --ignored --nocapture`
#[tokio::test]
#[ignore]
async fn live_auth_dump_collab() {
    let Some(dir) = std::env::var_os("YTM_DUMP_DIR").map(std::path::PathBuf::from) else { return };
    let (api, _) = api().await;
    let lib = api.library(crate::models::LibraryTab::Playlists, LibrarySort::RecentlyAdded).await.expect("biblioteca");
    for item in lib.sections.iter().flat_map(|s| s.items.iter()).take(40) {
        let Some(b) = &item.browse else { continue };
        if !b.browse_id.starts_with("VLPL") {
            continue;
        }
        let page = api.browse(b).await.expect("playlist");
        if page.header.as_ref().is_some_and(|h| h.collaborative) {
            let v = api.browse_raw(&b.browse_id, None).await.expect("browse");
            std::fs::write(dir.join("collab.json"), serde_json::to_vec_pretty(&v).unwrap()).unwrap();
            println!("colaborativa gravada: {} faixas", page.tracks.len());
            return;
        }
    }
    println!("nenhuma colaborativa nas 40 primeiras playlists");
}

/// v1.2: voto numa faixa da primeira playlist colaborativa (POST `feedback`) e
/// volta ao estado original, conferindo pela página recarregada a cada passo.
/// `cargo test live_auth_vote -- --ignored --nocapture`
#[tokio::test]
#[ignore]
async fn live_auth_vote_and_undo() {
    use crate::models::VoteStatus;
    let (api, _) = api().await;
    let lib = api.library(crate::models::LibraryTab::Playlists, LibrarySort::RecentlyAdded).await.expect("biblioteca");
    let mut target = None;
    for item in lib.sections.iter().flat_map(|s| s.items.iter()).take(40) {
        let Some(b) = &item.browse else { continue };
        if !b.browse_id.starts_with("VLPL") {
            continue;
        }
        let page = api.browse(b).await.expect("playlist");
        if page.header.as_ref().is_some_and(|h| h.collaborative) && page.tracks.iter().any(|t| t.vote.is_some()) {
            target = Some(b.clone());
            break;
        }
    }
    let browse = target.expect("colaborativa com votos");
    let vote_of = |p: &crate::models::Page, item: &str| {
        p.tracks.iter().find_map(|t| t.vote.as_deref().filter(|v| v.item_id == item).cloned()).expect("faixa votada na página")
    };
    let page = api.browse(&browse).await.expect("playlist");
    let first = page.tracks.iter().find_map(|t| t.vote.as_deref()).cloned().unwrap();
    let item = first.item_id.clone();
    println!("antes: {} votos, {:?}", first.votes, first.status);
    // Apoia (ou, se já apoiada, desfaz) e espera a página refletir (propagação de
    // alguns segundos: uma leitura cedo demais ainda mostra o estado antigo).
    let (token, want, votes) = first.click(true);
    api.send_feedback(token).await.expect("feedback");
    let mut mid = first.clone();
    for _ in 0..15 {
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        mid = vote_of(&api.browse(&browse).await.expect("recarga"), &item);
        if mid.status == want && mid.votes == votes {
            break;
        }
    }
    println!("depois do clique: {} votos, {:?} (esperado {votes}, {want:?})", mid.votes, mid.status);
    // Desfaz com o token do estado original (os tokens não mudam entre leituras).
    let undo = match first.status {
        VoteStatus::None => &first.up_undo,
        VoteStatus::Up => &first.up,
        VoteStatus::Down => &first.down,
    };
    api.send_feedback(undo).await.expect("desfazer");
    let mut end = mid.clone();
    for _ in 0..10 {
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        end = vote_of(&api.browse(&browse).await.expect("recarga"), &item);
        if end.status == first.status && end.votes == first.votes {
            break;
        }
    }
    println!("restaurado: {} votos, {:?}", end.votes, end.status);
    assert_eq!(mid.status, want, "o voto foi registrado");
    assert_eq!(mid.votes, votes, "placar do clique");
    assert_eq!((end.status, end.votes), (first.status, first.votes), "estado original de volta");
}

/// v1.1.3: avaliação nas linhas de lista, só leitura. "Músicas que você curtiu" =
/// tudo LIKE; álbum, "Principais músicas" do artista e busca trazem a avaliação de
/// cada linha (o 1º item curtido das curtidas aparece como LIKE na busca).
/// `cargo test live_auth_list_likes -- --ignored --nocapture`
#[tokio::test]
#[ignore]
async fn live_auth_list_likes() {
    let (api, _) = api().await;
    let liked = api.browse(&BrowseTarget::new("VLLM")).await.expect("curtidas");
    let known = liked.tracks.iter().filter(|t| t.like.is_some()).count();
    let likes = liked.tracks.iter().filter(|t| t.like == Some(LikeStatus::Like)).count();
    println!("curtidas: {} faixas, {known} com avaliação, {likes} LIKE", liked.tracks.len());
    assert!(!liked.tracks.is_empty() && likes == liked.tracks.len(), "toda faixa das curtidas é LIKE");

    let album = api.browse(&BrowseTarget::new("MPREb_0Zt5RTN8i8L")).await.expect("álbum");
    let rated = album.tracks.iter().filter(|t| t.like.is_some()).count();
    println!("álbum: {} faixas, {rated} com avaliação", album.tracks.len());
    assert_eq!(rated, album.tracks.len(), "álbum: toda linha traz likeStatus");

    let artist = api.browse(&BrowseTarget::new("UCiMhD4jzUqG-IgPzUmmytRQ")).await.expect("artista");
    let songs: Vec<_> = artist.sections.iter().flat_map(|s| s.items.iter()).filter(|i| i.video_id.is_some()).collect();
    let rated = songs.iter().filter(|i| i.like.is_some()).count();
    println!("artista: {} músicas/vídeos nas seções, {rated} com avaliação", songs.len());
    assert!(rated > 0, "Principais músicas com likeStatus");

    // Busca pelo título da 1ª curtida: o resultado com o mesmo videoId volta como LIKE.
    let first = &liked.tracks[0];
    let r = api.search(&format!("{} {}", first.title, first.artist), None).await.expect("busca");
    let all: Vec<_> = r.top.iter().flat_map(|t| std::iter::once(&t.item).chain(t.extra.iter())).chain(r.items.iter()).collect();
    let rated = all.iter().filter(|i| i.like.is_some()).count();
    let same = all.iter().find(|i| i.video_id.as_deref() == Some(first.video_id.as_str()));
    println!("busca: {} itens, {rated} com avaliação; curtida encontrada: {}", all.len(), same.is_some());
    assert!(rated > 0, "busca com avaliação nas linhas");
    if let Some(i) = same {
        assert_eq!(i.like, Some(LikeStatus::Like), "a curtida aparece como LIKE na busca");
    }
}

