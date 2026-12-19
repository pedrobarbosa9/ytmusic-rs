//! Conversão das respostas JSON do InnerTube em modelos de domínio.
//!
//! Layouts suportados (validados com payloads reais de 2026 em `tests/fixtures`):
//! - `singleColumnBrowseResultsRenderer`: Início, Explorar, paradas, gêneros,
//!   categorias, artista (`musicImmersiveHeaderRenderer`), biblioteca, histórico.
//! - `twoColumnBrowseResultsRenderer`: álbum e playlist (`musicResponsiveHeaderRenderer`,
//!   `musicEditablePlaylistDetailHeaderRenderer` quando a playlist é do usuário).
//! - `tabbedSearchResultsRenderer`: busca (card de melhor resultado + lista).

use serde_json::Value;

use super::nav::{best_thumbnail, first_entry, nav, nav_arr, nav_str, page_type, text_of};
use crate::api::clip::{Badge, Candidate, Upload};
use crate::util::validate::is_video_id;
use crate::models::{
    parse_duration, AccountInfo, ArtistRef, BrowseTarget, Chip, Continuation, Counterpart, ItemKind, LikeStatus, LyricLine, Lyrics,
    Media, MediaItem, Page, PageChunk, PageHeader, PageKind, PlayTarget, PlayerMeta, QueueChip, Related, SearchResults, Section,
    SectionLayout, Segment, Suggestions, TopResult, Track, Vote, VoteStatus, WatchInfo, WatchQueue,
};

const SINGLE_TAB: &[&str] = &["contents", "singleColumnBrowseResultsRenderer", "tabs", "0", "tabRenderer", "content"];
const TWO_COL: &[&str] = &["contents", "twoColumnBrowseResultsRenderer"];

// ---------------------------------------------------------------------------
// Páginas
// ---------------------------------------------------------------------------

/// Qualquer resposta de `browse` (feed, artista, álbum, playlist, biblioteca).
pub fn parse_page(v: &Value) -> anyhow::Result<Page> {
    if nav(v, TWO_COL).is_some() {
        return Ok(parse_two_column(v));
    }
    let tab = nav(v, SINGLE_TAB).ok_or_else(|| anyhow::anyhow!("formato de página desconhecido"))?;
    let list = tab.get("sectionListRenderer");
    let (kind, header) = match v.get("header").and_then(first_entry) {
        Some(("musicImmersiveHeaderRenderer" | "musicVisualHeaderRenderer", h)) => {
            (PageKind::Artist, Some(parse_artist_header(h)))
        }
        _ => (PageKind::Feed, None),
    };
    // Lista de faixas sem cabeçalho próprio: o "Mais" de Top músicas/Vídeos do artista.
    if kind == PageKind::Feed {
        let shelf = list.and_then(|l| nav_arr(l, &["contents"]).iter().find_map(|r| r.get("musicPlaylistShelfRenderer")));
        if let Some(shelf) = shelf {
            return Ok(parse_shelf_playlist(v, shelf));
        }
    }
    let mut page = Page::empty(kind);
    page.title = header
        .as_ref()
        .map(|h| h.title.clone())
        .or_else(|| nav(v, &["header", "musicHeaderRenderer", "title"]).and_then(text_of));
    page.header = header;
    if let Some(list) = list {
        page.chips = parse_chips(nav_arr(list, &["header", "chipCloudRenderer", "chips"]));
        let mut chunk = PageChunk::default();
        parse_rows(nav_arr(list, &["contents"]), &mut chunk);
        page.sections = chunk.sections;
        page.continuation = chunk.continuation.or_else(|| legacy_continuation(list));
    }
    Ok(page)
}

/// v2.1.0: `VLOLAK5uy_…` + `params` do "Mais" de **Top músicas** (e de Vídeos) na
/// página de artista. Ao contrário das playlists comuns, a resposta vem em **uma**
/// coluna: `musicHeaderRenderer` só com o título e um `musicPlaylistShelfRenderer`
/// com as faixas (100 por página, continuação no último item). O artista e a capa só
/// aparecem em `microformat` ("Playlist • Oasis").
fn parse_shelf_playlist(v: &Value, shelf: &Value) -> Page {
    let micro = nav(v, &["microformat", "microformatDataRenderer"]);
    let description = micro.and_then(|m| nav_str(m, &["description"])).map(clean_label).unwrap_or_default();
    let (kind_label, owner) = match description.rsplit_once(" • ") {
        Some((k, o)) if !o.trim().is_empty() => (k.trim().to_owned(), Some(o.trim().to_owned())),
        _ => (description, None),
    };
    let thumbnail = micro.and_then(|m| best_thumbnail(nav_arr(m, &["thumbnail", "thumbnails"])));
    let mut page = Page::empty(PageKind::Playlist);
    let (tracks, cont) = parse_track_rows(nav_arr(shelf, &["contents"]), owner.as_deref(), thumbnail.as_deref());
    page.tracks_continuation = cont.or_else(|| legacy_continuation(shelf));
    // Link do dono: o artista de mesmo nome nas próprias faixas.
    let owner_id = owner.as_deref().and_then(|o| tracks.iter().flat_map(|t| &t.artists).find(|a| a.name == o)).and_then(|a| a.id.clone());
    page.tracks = tracks;
    let playlist_id = nav_str(shelf, &["playlistId"]).filter(|p| crate::util::validate::is_safe_token(p)).map(str::to_owned);
    page.title = nav(v, &["header", "musicHeaderRenderer", "title"])
        .and_then(text_of)
        .or_else(|| micro.and_then(|m| nav_str(m, &["title"])).map(clean_label));
    page.header = Some(PageHeader {
        title: page.title.clone().unwrap_or_default(),
        subtitle: kind_label,
        thumbnail,
        strapline: owner,
        strapline_target: owner_id.map(BrowseTarget::new),
        play: playlist_id.clone().map(|p| PlayTarget { playlist_id: Some(p), ..Default::default() }),
        library_playlist_id: playlist_id,
        generated: true,
        ..Default::default()
    });
    page
}

fn parse_two_column(v: &Value) -> Page {
    let header_data = nav(v, &[TWO_COL[0], TWO_COL[1], "tabs", "0", "tabRenderer", "content", "sectionListRenderer", "contents", "0"]);
    let (owned, header_json, edit_playlist_id) = match header_data.and_then(first_entry) {
        Some(("musicEditablePlaylistDetailHeaderRenderer", h)) => {
            (true, nav(h, &["header", "musicResponsiveHeaderRenderer"]), nav_str(h, &["playlistId"]))
        }
        Some((_, h)) => (false, Some(h), None),
        None => (false, None, None),
    };
    let mut header = header_json.map(parse_responsive_header).unwrap_or_default();
    header.owned = owned;
    if let Some(id) = edit_playlist_id {
        header.library_playlist_id = Some(id.to_owned());
    }

    let secondary = nav_arr(v, &[TWO_COL[0], TWO_COL[1], "secondaryContents", "sectionListRenderer", "contents"]);
    let mut page = Page::empty(PageKind::Playlist);
    let fallback_artist = header.strapline.clone();
    let fallback_thumb = header.thumbnail.clone();
    for (i, row) in secondary.iter().enumerate() {
        match first_entry(row) {
            Some((k @ ("musicShelfRenderer" | "musicPlaylistShelfRenderer"), shelf)) if i == 0 => {
                if k == "musicShelfRenderer" {
                    page.kind = PageKind::Album;
                }
                let (tracks, cont) =
                    parse_track_rows(nav_arr(shelf, &["contents"]), fallback_artist.as_deref(), fallback_thumb.as_deref());
                page.tracks = tracks;
                page.tracks_continuation = cont.or_else(|| legacy_continuation(shelf));
            }
            _ => {
                if let Some(sec) = parse_section(row) {
                    page.sections.push(sec);
                }
            }
        }
    }
    if page.kind == PageKind::Album {
        // Faixas de álbum não trazem capa própria.
        let artist_ref = header.strapline.as_ref().map(|name| ArtistRef {
            name: name.clone(),
            id: header.strapline_target.as_ref().map(|t| t.browse_id.clone()),
        });
        for t in &mut page.tracks {
            if t.album.is_none() {
                t.album = Some(header.title.clone());
            }
            if t.artists.is_empty() {
                if let Some(a) = &artist_ref {
                    t.artists.push(a.clone());
                }
            }
        }
    }
    // Colaborativa recém-criada só tem o avatar do dono no `facepile`, mas cada
    // faixa já traz quem a adicionou.
    if page.tracks.iter().any(|t| t.added_by.is_some()) {
        header.collaborative = true;
    }
    page.title = Some(header.title.clone());
    page.header = Some(header);
    page
}

fn parse_chips(chips: &[Value]) -> Vec<Chip> {
    chips
        .iter()
        .filter_map(|c| {
            let r = c.get("chipCloudChipRenderer")?;
            let label = r.get("text").and_then(text_of)?;
            let selected = r.get("isSelected").and_then(Value::as_bool).unwrap_or(false);
            let ep = if selected { r.get("onDeselectedCommand") } else { r.get("navigationEndpoint") };
            let params = ep
                .and_then(|e| {
                    nav_str(e, &["browseEndpoint", "params"]).or_else(|| nav_str(e, &["searchEndpoint", "params"]))
                })
                .map(str::to_owned);
            Some(Chip { label, params, selected })
        })
        .collect()
}

fn parse_artist_header(h: &Value) -> PageHeader {
    let watch = |key: &str| nav(h, &[key, "buttonRenderer", "navigationEndpoint"]).and_then(parse_play_endpoint);
    let sub = nav(h, &["subscriptionButton", "subscribeButtonRenderer"]);
    let thumbs = nav_arr(h, &["thumbnail", "musicThumbnailRenderer", "thumbnail", "thumbnails"]);
    PageHeader {
        title: h.get("title").and_then(text_of).unwrap_or_default(),
        subtitle: h.get("monthlyListenerCount").and_then(text_of).unwrap_or_default(),
        description: h.get("description").and_then(text_of),
        // Banner largo: usa a maior variante.
        thumbnail: thumbs.last().and_then(|t| t.get("url")).and_then(Value::as_str).map(str::to_owned),
        shuffle: watch("playButton"),
        radio: watch("startRadioButton"),
        channel_id: sub.and_then(|s| nav_str(s, &["channelId"])).map(str::to_owned),
        subscribed: sub.and_then(|s| s.get("subscribed")).and_then(Value::as_bool),
        subscribers: sub.and_then(|s| s.get("subscriberCountText")).and_then(text_of),
        ..Default::default()
    }
}

fn parse_responsive_header(h: &Value) -> PageHeader {
    let mut header = PageHeader {
        title: h.get("title").and_then(text_of).unwrap_or_default(),
        subtitle: h.get("subtitle").and_then(text_of).unwrap_or_default(),
        second_subtitle: h.get("secondSubtitle").and_then(text_of).unwrap_or_default(),
        description: nav(h, &["description", "musicDescriptionShelfRenderer", "description"]).and_then(text_of),
        thumbnail: best_thumbnail(nav_arr(h, &["thumbnail", "musicThumbnailRenderer", "thumbnail", "thumbnails"])),
        strapline: h.get("straplineTextOne").and_then(text_of),
        strapline_target: nav(h, &["straplineTextOne", "runs", "0"]).and_then(browse_target_of),
        ..Default::default()
    };
    for b in nav_arr(h, &["buttons"]) {
        if let Some(t) = b.get("toggleButtonRenderer") {
            header.in_library = t.get("isToggled").and_then(Value::as_bool);
        } else if let Some(p) = b.get("musicPlayButtonRenderer") {
            header.play = p.get("playNavigationEndpoint").and_then(parse_play_endpoint);
        } else if let Some(m) = b.get("menuRenderer") {
            for it in nav_arr(m, &["items"]) {
                let Some(r) = it.get("menuNavigationItemRenderer") else { continue };
                let target = r.get("navigationEndpoint").and_then(parse_play_endpoint);
                match nav_str(r, &["icon", "iconType"]) {
                    Some("MUSIC_SHUFFLE") => header.shuffle = target,
                    Some("MIX") => header.radio = target,
                    _ => {}
                }
            }
        }
    }
    header.library_playlist_id = header.play.as_ref().and_then(|p| p.playlist_id.clone());
    // `facepile` (2026): playlist comum = 1 avatar + nome do dono (que saiu do
    // `straplineTextOne`); colaborativa = vários avatares e "…" no lugar do nome.
    if let Some(fp) = nav(h, &["facepile", "avatarStackViewModel"]) {
        let avatars = nav_arr(fp, &["avatars"]).len();
        let owner = nav_str(fp, &["text", "content"]).map(str::trim).filter(|t| !t.is_empty());
        if header.strapline.is_none() {
            header.strapline = owner.map(clean_label);
        }
        if avatars > 1 || (owner.is_none() && fp.get("decoratedText").is_some()) {
            header.collaborative = true;
            header.collaborators = avatars;
        }
    }
    header
}

/// Nome vindo do servidor para exibir: sem caracteres de controle, até 60 caracteres.
fn clean_label(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).take(60).collect::<String>().trim().to_owned()
}

/// Playlist colaborativa: quem adicionou a faixa (`contributorsAvatars`).
fn added_by(r: &Value) -> Option<String> {
    nav_arr(r, &["contributorsAvatars", "avatarStackViewModel", "avatars"])
        .first()
        .and_then(|a| nav_str(a, &["avatarViewModel", "accessibilityText"]))
        .map(clean_label)
        .filter(|s| !s.is_empty())
}

fn legacy_continuation(owner: &Value) -> Option<Continuation> {
    nav_str(owner, &["continuations", "0", "nextContinuationData", "continuation"])
        .map(|t| Continuation::Legacy(t.to_owned()))
}

fn command_continuation(row: &Value) -> Option<Continuation> {
    let r = row.get("continuationItemRenderer")?;
    nav_str(r, &["continuationEndpoint", "continuationCommand", "token"])
        .map(|t| Continuation::Command(t.to_owned()))
        .or_else(|| {
            // Token aninhado em commandExecutorCommand (formato 2025).
            nav_arr(r, &["continuationEndpoint", "commandExecutorCommand", "commands"])
                .iter()
                .find_map(|c| nav_str(c, &["continuationCommand", "token"]))
                .map(|t| Continuation::Command(t.to_owned()))
        })
}

fn parse_rows(rows: &[Value], out: &mut PageChunk) {
    for row in rows {
        if row.get("continuationItemRenderer").is_some() {
            if let Some(c) = command_continuation(row) {
                out.continuation = Some(c);
            }
            continue;
        }
        // Biblioteca: grade/lista dentro de itemSectionRenderer.
        if let Some(inner) = row.get("itemSectionRenderer") {
            let contents = nav_arr(inner, &["contents"]);
            if contents.iter().any(|c| c.get("gridRenderer").is_some() || c.get("musicShelfRenderer").is_some()) {
                parse_rows(contents, out);
                continue;
            }
        }
        if let Some(sec) = parse_section(row) {
            if !sec.items.is_empty() {
                out.sections.push(sec);
            }
        }
    }
}

/// Uma seção (carrossel, lista, grade).
pub fn parse_section(row: &Value) -> Option<Section> {
    let (key, shelf) = first_entry(row)?;
    let items_json = match key {
        "gridRenderer" => nav_arr(shelf, &["items"]),
        "musicCarouselShelfRenderer" | "musicImmersiveCarouselShelfRenderer" | "musicShelfRenderer" => {
            nav_arr(shelf, &["contents"])
        }
        _ => return None, // tastebuilder, description shelf, notifier...
    };

    let (title, strapline) = section_header(key, shelf);
    let mut items = Vec::with_capacity(items_json.len());
    let mut list_rows = 0usize;
    for it in items_json {
        if let Some(m) = parse_item(it) {
            if it.get("musicResponsiveListItemRenderer").is_some() {
                list_rows += 1;
            }
            items.push(m);
        }
    }
    let layout = if key == "gridRenderer" {
        SectionLayout::Grid
    } else if list_rows * 2 > items.len() {
        SectionLayout::List
    } else {
        SectionLayout::Carousel
    };
    Some(Section { title: title.unwrap_or_default(), strapline, layout, items, more: section_more(shelf) })
}

/// Miniatura de um item em qualquer das formas que o InnerTube usa: two-row
/// (`thumbnailRenderer.musicThumbnailRenderer`), lista responsiva
/// (`thumbnail.musicThumbnailRenderer`), capa quadrada recortada
/// (`croppedSquareThumbnailRenderer`, mixes/podcasts) ou `thumbnail.thumbnails` direto.
fn item_thumbnail(r: &Value) -> Option<String> {
    const PATHS: &[&[&str]] = &[
        &["thumbnailRenderer", "musicThumbnailRenderer", "thumbnail", "thumbnails"],
        &["thumbnail", "musicThumbnailRenderer", "thumbnail", "thumbnails"],
        &["thumbnailRenderer", "croppedSquareThumbnailRenderer", "thumbnail", "thumbnails"],
        &["thumbnail", "croppedSquareThumbnailRenderer", "thumbnail", "thumbnails"],
        &["thumbnail", "thumbnails"],
    ];
    PATHS.iter().find_map(|p| best_thumbnail(nav_arr(r, p)))
}

/// Qualquer item de carrossel/lista/grade.
pub fn parse_item(it: &Value) -> Option<MediaItem> {
    if let Some(r) = it.get("musicTwoRowItemRenderer") {
        parse_two_row(r)
    } else if let Some(r) = it.get("musicResponsiveListItemRenderer") {
        parse_responsive(r)
    } else if let Some(r) = it.get("musicMultiRowListItemRenderer") {
        parse_multi_row(r)
    } else if let Some(r) = it.get("musicNavigationButtonRenderer") {
        parse_nav_button(r)
    } else {
        None
    }
}

fn section_header(key: &str, shelf: &Value) -> (Option<String>, Option<String>) {
    if key == "musicShelfRenderer" {
        return (shelf.get("title").and_then(text_of), None);
    }
    if key == "gridRenderer" {
        return (nav(shelf, &["header", "gridHeaderRenderer", "title"]).and_then(text_of), None);
    }
    let Some((_, header)) = shelf.get("header").and_then(first_entry) else { return (None, None) };
    let title = header.get("title").and_then(text_of);
    let strap = header.get("strapline").and_then(text_of);
    match (title, strap) {
        // Alguns cabeçalhos só têm strapline ("MAIS DE ...").
        (None, Some(s)) => (Some(s), None),
        (t, s) => (t, s),
    }
}

fn section_more(shelf: &Value) -> Option<BrowseTarget> {
    let from_endpoint = |ep: &Value| {
        let b = ep.get("browseEndpoint")?;
        Some(BrowseTarget::with_params(nav_str(b, &["browseId"])?, nav_str(b, &["params"]).map(str::to_owned)))
    };
    shelf
        .get("bottomEndpoint")
        .and_then(from_endpoint)
        .or_else(|| {
            let (_, h) = shelf.get("header").and_then(first_entry)?;
            nav(h, &["moreContentButton", "buttonRenderer", "navigationEndpoint"])
                .and_then(from_endpoint)
                .or_else(|| nav(h, &["title", "runs", "0", "navigationEndpoint"]).and_then(from_endpoint))
        })
}

fn browse_target_of(owner: &Value) -> Option<BrowseTarget> {
    let b = nav(owner, &["navigationEndpoint", "browseEndpoint"])?;
    Some(BrowseTarget::with_params(nav_str(b, &["browseId"])?, nav_str(b, &["params"]).map(str::to_owned)))
}

fn parse_play_endpoint(ep: &Value) -> Option<PlayTarget> {
    if let Some(w) = ep.get("watchEndpoint") {
        let t = PlayTarget {
            video_id: nav_str(w, &["videoId"]).map(str::to_owned),
            playlist_id: nav_str(w, &["playlistId"]).map(str::to_owned),
            params: nav_str(w, &["params"]).map(str::to_owned),
        };
        return t.is_some().then_some(t);
    }
    let w = ep.get("watchPlaylistEndpoint")?;
    Some(PlayTarget {
        video_id: None,
        playlist_id: Some(nav_str(w, &["playlistId"])?.to_owned()),
        params: nav_str(w, &["params"]).map(str::to_owned),
    })
}

fn overlay_play(r: &Value, key: &str) -> Option<PlayTarget> {
    overlay_endpoint(r, key).and_then(parse_play_endpoint)
}

fn overlay_endpoint<'a>(r: &'a Value, key: &str) -> Option<&'a Value> {
    nav(r, &[key, "musicItemThumbnailOverlayRenderer", "content", "musicPlayButtonRenderer", "playNavigationEndpoint"])
}

fn kind_from_page_type(pt: &str) -> ItemKind {
    match pt {
        "MUSIC_PAGE_TYPE_ALBUM" | "MUSIC_PAGE_TYPE_AUDIOBOOK" => ItemKind::Album,
        "MUSIC_PAGE_TYPE_ARTIST" | "MUSIC_PAGE_TYPE_USER_CHANNEL" | "MUSIC_PAGE_TYPE_LIBRARY_ARTIST" => {
            ItemKind::Artist
        }
        "MUSIC_PAGE_TYPE_PLAYLIST" => ItemKind::Playlist,
        "MUSIC_PAGE_TYPE_PODCAST_SHOW_DETAIL_PAGE" => ItemKind::Podcast,
        "MUSIC_PAGE_TYPE_NON_MUSIC_AUDIO_TRACK_PAGE" => ItemKind::Episode,
        _ => ItemKind::Unknown,
    }
}

/// Tipo de vídeo a partir de um `watchEndpoint`.
fn kind_from_watch(watch: Option<&Value>) -> ItemKind {
    let vt = watch.and_then(|w| {
        nav_str(w, &["watchEndpointMusicSupportedConfigs", "watchEndpointMusicConfig", "musicVideoType"])
    });
    match vt {
        Some("MUSIC_VIDEO_TYPE_OMV" | "MUSIC_VIDEO_TYPE_UGC" | "MUSIC_VIDEO_TYPE_OFFICIAL_SOURCE_MUSIC") => {
            ItemKind::Video
        }
        Some("MUSIC_VIDEO_TYPE_PODCAST_EPISODE") => ItemKind::Episode,
        _ => ItemKind::Song,
    }
}

fn is_artist_run(run: &Value) -> bool {
    matches!(page_type(run), Some("MUSIC_PAGE_TYPE_ARTIST" | "MUSIC_PAGE_TYPE_USER_CHANNEL"))
}

fn artists_from_runs(runs: &[Value]) -> String {
    runs.iter()
        .filter(|r| is_artist_run(r))
        .filter_map(|r| r.get("text").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Artistas com link (`browseId` do canal) a partir dos `runs`.
fn artist_refs_from_runs(runs: &[Value]) -> Vec<ArtistRef> {
    runs.iter()
        .filter(|r| is_artist_run(r))
        .filter_map(|r| {
            let name = r.get("text").and_then(Value::as_str)?.to_owned();
            let id = nav_str(r, &["navigationEndpoint", "browseEndpoint", "browseId"]).map(str::to_owned);
            Some(ArtistRef { name, id })
        })
        .collect()
}

/// (título, `browseId`) do álbum citado nos `runs`.
fn album_from_runs(runs: &[Value]) -> Option<(String, Option<String>)> {
    let run = runs.iter().find(|run| page_type(run) == Some("MUSIC_PAGE_TYPE_ALBUM"))?;
    let title = run.get("text").and_then(Value::as_str)?.to_owned();
    let id = nav_str(run, &["navigationEndpoint", "browseEndpoint", "browseId"]).map(str::to_owned);
    Some((title, id))
}

fn runs_joined(runs: &[Value]) -> String {
    runs.iter().filter_map(|r| r.get("text").and_then(Value::as_str)).collect()
}

/// v2.1.5: [`Media`] de um `watchEndpoint`. Tipo que o app não conhece conta como vídeo: se
/// não houver imagem, o modo vídeo fica na capa.
fn media_from_watch(watch: &Value) -> Option<Media> {
    match nav_str(watch, &["watchEndpointMusicSupportedConfigs", "watchEndpointMusicConfig", "musicVideoType"])? {
        "MUSIC_VIDEO_TYPE_ATV" => Some(Media::Song),
        "MUSIC_VIDEO_TYPE_PRIVATELY_OWNED_TRACK" => Some(Media::Upload),
        t => t.starts_with("MUSIC_VIDEO_TYPE_").then_some(Media::Video),
    }
}

/// Card quadrado de carrossel (`musicTwoRowItemRenderer`).
fn parse_two_row(r: &Value) -> Option<MediaItem> {
    let title = r.get("title").and_then(text_of)?;
    let sub_runs = nav_arr(r, &["subtitle", "runs"]);
    let title_run = nav(r, &["title", "runs", "0"]);

    let pt = page_type(r).or_else(|| title_run.and_then(page_type));
    let browse = browse_target_of(r).or_else(|| title_run.and_then(browse_target_of));
    let watch = nav(r, &["navigationEndpoint", "watchEndpoint"]);
    let video_id = watch.and_then(|w| nav_str(w, &["videoId"])).map(str::to_owned);
    let watch_playlist = nav(r, &["navigationEndpoint", "watchPlaylistEndpoint"]).is_some();

    let mut play = overlay_play(r, "thumbnailOverlay");
    let kind = match pt {
        Some(pt) => kind_from_page_type(pt),
        None if watch_playlist => {
            play = play.or_else(|| r.get("navigationEndpoint").and_then(parse_play_endpoint));
            ItemKind::Radio
        }
        None if video_id.is_some() => {
            play = play.or_else(|| r.get("navigationEndpoint").and_then(parse_play_endpoint));
            kind_from_watch(watch)
        }
        None => ItemKind::Unknown,
    };
    if kind == ItemKind::Unknown && play.is_none() && browse.is_none() {
        return None; // upload removido etc.
    }

    Some(MediaItem {
        title,
        subtitle: runs_joined(sub_runs),
        artists: artists_from_runs(sub_runs),
        thumbnail: item_thumbnail(r),
        kind,
        video_id,
        browse,
        play,
        explicit: nav(r, &["subtitleBadges"]).is_some(),
        color: None,
        artist_refs: artist_refs_from_runs(sub_runs),
        album_id: album_from_runs(sub_runs).and_then(|a| a.1),
        like: None,
    })
}

fn flex_column(r: &Value, i: usize) -> Option<&Value> {
    nav(r, &["flexColumns", &i.to_string(), "musicResponsiveListItemFlexColumnRenderer", "text"])
}

/// Linha de lista (`musicResponsiveListItemRenderer`).
fn parse_responsive(r: &Value) -> Option<MediaItem> {
    let col0 = flex_column(r, 0)?;
    let title = text_of(col0)?;
    let first_run = nav(col0, &["runs", "0"]);
    let overlay = overlay_endpoint(r, "overlay");
    let play = overlay.and_then(parse_play_endpoint);
    let watch = first_run
        .and_then(|fr| nav(fr, &["navigationEndpoint", "watchEndpoint"]))
        .or_else(|| overlay.and_then(|o| o.get("watchEndpoint")));
    let video_id = watch
        .and_then(|w| nav_str(w, &["videoId"]))
        .or_else(|| nav_str(r, &["playlistItemData", "videoId"]))
        .map(str::to_owned);

    let mut sub_parts = Vec::new();
    let mut artists = String::new();
    let mut artist_refs = Vec::new();
    let mut album_id = None;
    let cols = nav_arr(r, &["flexColumns"]).len();
    for i in 1..cols {
        if let Some(c) = flex_column(r, i) {
            let runs = nav_arr(c, &["runs"]);
            if artists.is_empty() {
                artists = artists_from_runs(runs);
                artist_refs = artist_refs_from_runs(runs);
            }
            if album_id.is_none() {
                album_id = album_from_runs(runs).and_then(|a| a.1);
            }
            if let Some(t) = text_of(c) {
                sub_parts.push(t);
            }
        }
    }

    let browse = browse_target_of(r);
    let kind = match (page_type(r), &video_id) {
        (Some(pt), _) => kind_from_page_type(pt),
        (None, Some(_)) => kind_from_watch(watch),
        (None, None) => ItemKind::Unknown,
    };
    if kind == ItemKind::Unknown && play.is_none() {
        return None;
    }

    Some(MediaItem {
        title,
        subtitle: sub_parts.join(" • "),
        artists,
        thumbnail: item_thumbnail(r),
        kind,
        play: play.or_else(|| {
            video_id.as_ref().map(|v| PlayTarget { video_id: Some(v.clone()), ..Default::default() })
        }),
        video_id,
        browse,
        explicit: nav(r, &["badges"]).is_some(),
        color: None,
        artist_refs,
        album_id,
        like: row_like_status(r),
    })
}

/// Avaliação da música numa linha de lista. Dois formatos (conferidos com a conta
/// real em 29/11/2026):
/// - álbum, playlist, "Principais músicas" do artista: `menu.menuRenderer.topLevelButtons[].
///   likeButtonRenderer.likeStatus` (`LIKE`/`DISLIKE`/`INDIFFERENT`);
/// - busca: item `toggleMenuServiceItemRenderer` do menu cujo `defaultServiceEndpoint.
///   likeEndpoint.status` é a ação do clique (`INDIFFERENT` = já curtida, `LIKE` = não
///   curtida; "não gostei" não aparece nesse formato).
pub fn row_like_status(r: &Value) -> Option<LikeStatus> {
    let menu = nav(r, &["menu", "menuRenderer"])?;
    let button = nav_arr(menu, &["topLevelButtons"])
        .iter()
        .find_map(|b| nav_str(b, &["likeButtonRenderer", "likeStatus"]))
        .and_then(LikeStatus::from_api);
    button.or_else(|| {
        nav_arr(menu, &["items"]).iter().find_map(|it| {
            let action = nav_str(it, &["toggleMenuServiceItemRenderer", "defaultServiceEndpoint", "likeEndpoint", "status"])?;
            match LikeStatus::from_api(action)? {
                LikeStatus::Indifferent => Some(LikeStatus::Like),
                LikeStatus::Like => Some(LikeStatus::Indifferent),
                LikeStatus::Dislike => None,
            }
        })
    })
}

/// Votação da faixa numa playlist colaborativa (conta real, 30/11/2026):
/// `engagementBar.engagementBarViewModel.actions[].votingViewModel` com
/// `initialState{votes, status}` e, em `upvoteButton`/`downvoteButton`
/// (`toggleButtonViewModel`), o `feedbackToken` de votar
/// (`defaultButtonViewModel`) e o de desfazer (`toggledButtonViewModel`).
pub fn row_vote(r: &Value) -> Option<Vote> {
    let vm = nav_arr(r, &["engagementBar", "engagementBarViewModel", "actions"])
        .iter()
        .find_map(|a| a.get("votingViewModel"))?;
    let token = |button: &str, which: &str| -> Option<String> {
        let t = nav_str(
            vm,
            &[button, "toggleButtonViewModel", which, "buttonViewModel", "onTap", "innertubeCommand", "feedbackEndpoint", "feedbackToken"],
        )?;
        crate::util::validate::is_safe_token(t).then(|| t.to_owned())
    };
    let state = vm.get("initialState");
    let up_on = nav(vm, &["upvoteButton", "toggleButtonViewModel", "isToggled"]).and_then(Value::as_bool) == Some(true);
    let down_on = nav(vm, &["downvoteButton", "toggleButtonViewModel", "isToggled"]).and_then(Value::as_bool) == Some(true);
    let status = match state.and_then(|s| s.get("status")).and_then(Value::as_str) {
        Some(s) if s.contains("UPVOTE") => VoteStatus::Up,
        Some(s) if s.contains("DOWNVOTE") => VoteStatus::Down,
        _ if up_on => VoteStatus::Up,
        _ if down_on => VoteStatus::Down,
        _ => VoteStatus::None,
    };
    Some(Vote {
        item_id: vm.get("itemId").and_then(Value::as_str).filter(|s| s.len() <= 64).unwrap_or_default().to_owned(),
        votes: state.and_then(|s| s.get("votes")).and_then(Value::as_i64).unwrap_or(0).clamp(-1_000_000, 1_000_000),
        status,
        up: token("upvoteButton", "defaultButtonViewModel")?,
        up_undo: token("upvoteButton", "toggledButtonViewModel")?,
        down: token("downvoteButton", "defaultButtonViewModel")?,
        down_undo: token("downvoteButton", "toggledButtonViewModel")?,
    })
}

/// Episódios de podcast (`musicMultiRowListItemRenderer`).
fn parse_multi_row(r: &Value) -> Option<MediaItem> {
    let title = r.get("title").and_then(text_of)?;
    let play = r.get("onTap").and_then(parse_play_endpoint);
    let video_id = play.as_ref().and_then(|p| p.video_id.clone())?;
    Some(MediaItem {
        title,
        subtitle: r.get("subtitle").and_then(text_of).unwrap_or_default(),
        artists: String::new(),
        thumbnail: item_thumbnail(r),
        kind: ItemKind::Episode,
        play,
        video_id: Some(video_id),
        browse: None,
        explicit: false,
        color: None,
        artist_refs: Vec::new(),
        album_id: None,
        like: None,
    })
}

/// Botões de humor/gênero e atalhos do Explorar.
fn parse_nav_button(r: &Value) -> Option<MediaItem> {
    let b = nav(r, &["clickCommand", "browseEndpoint"])?;
    Some(MediaItem {
        title: r.get("buttonText").and_then(text_of)?,
        subtitle: String::new(),
        artists: String::new(),
        thumbnail: None,
        kind: ItemKind::Category,
        video_id: None,
        browse: Some(BrowseTarget::with_params(nav_str(b, &["browseId"])?, nav_str(b, &["params"]).map(str::to_owned))),
        play: None,
        explicit: false,
        color: nav(r, &["solid", "leftStripeColor"]).and_then(Value::as_u64).map(|c| c as u32),
        artist_refs: Vec::new(),
        album_id: None,
        like: None,
    })
}

/// `logged_in` que o YouTube devolve em `serviceTrackingParams` (GFEEDBACK):
/// `Some(false)` com cookies enviados = sessão expirada/inválida.
pub fn logged_in_flag(v: &Value) -> Option<bool> {
    nav_arr(v, &["responseContext", "serviceTrackingParams"])
        .iter()
        .flat_map(|s| nav_arr(s, &["params"]))
        .find(|p| nav_str(p, &["key"]) == Some("logged_in"))
        .and_then(|p| nav_str(p, &["value"]))
        .map(|v| v == "1")
}

/// Linhas de faixas de álbum/playlist/histórico.
pub fn parse_track_rows(
    rows: &[Value],
    fallback_artist: Option<&str>,
    fallback_thumb: Option<&str>,
) -> (Vec<Track>, Option<Continuation>) {
    let mut out = Vec::with_capacity(rows.len());
    let mut cont = None;
    for row in rows {
        if row.get("continuationItemRenderer").is_some() {
            cont = command_continuation(row);
            continue;
        }
        let Some(r) = row.get("musicResponsiveListItemRenderer") else { continue };
        if let Some(t) = parse_track(r, fallback_artist, fallback_thumb) {
            out.push(t);
        }
    }
    (out, cont)
}

fn parse_track(r: &Value, fallback_artist: Option<&str>, fallback_thumb: Option<&str>) -> Option<Track> {
    let video_id = nav_str(r, &["playlistItemData", "videoId"])
        .or_else(|| nav_str(overlay_endpoint(r, "overlay")?, &["watchEndpoint", "videoId"]))
        .or_else(|| nav_str(flex_column(r, 0)?, &["runs", "0", "navigationEndpoint", "watchEndpoint", "videoId"]))?;
    let title = flex_column(r, 0).and_then(text_of)?;

    let cols = nav_arr(r, &["flexColumns"]).len();
    let mut artist = String::new();
    let mut artists = Vec::new();
    let mut album = None;
    let mut album_id = None;
    let mut plain_second = None;
    for i in 1..cols {
        let Some(c) = flex_column(r, i) else { continue };
        let runs = nav_arr(c, &["runs"]);
        if artist.is_empty() {
            artist = artists_from_runs(runs);
            artists = artist_refs_from_runs(runs);
        }
        if album.is_none() {
            if let Some((title, id)) = album_from_runs(runs) {
                album = Some(title);
                album_id = id;
            }
        }
        if i == 1 && plain_second.is_none() {
            plain_second = text_of(c).filter(|t| !t.trim().is_empty());
        }
    }
    if artist.is_empty() {
        artist = fallback_artist.map(str::to_owned).or(plain_second).unwrap_or_default();
    }
    let duration = nav(r, &["fixedColumns", "0", "musicResponsiveListItemFixedColumnRenderer", "text"])
        .and_then(text_of)
        .and_then(|t| parse_duration(&t));
    let watch = overlay_endpoint(r, "overlay").and_then(|o| o.get("watchEndpoint"));
    Some(Track {
        video_id: video_id.to_owned(),
        title,
        artist,
        album,
        duration,
        thumbnail: item_thumbnail(r)
            .or_else(|| fallback_thumb.map(str::to_owned)),
        set_video_id: nav_str(r, &["playlistItemData", "playlistSetVideoId"]).map(str::to_owned),
        is_video: kind_from_watch(watch) == ItemKind::Video,
        counterpart: None,
        artists,
        album_id,
        request: None,
        added_by: added_by(r),
        like: row_like_status(r),
        vote: row_vote(r).map(Box::new),
        local_path: None,
    })
}

/// Resposta de continuação de qualquer página (seções, grades ou faixas).
pub fn parse_continuation(v: &Value) -> PageChunk {
    let mut chunk = PageChunk::default();
    if let Some((key, c)) = v.get("continuationContents").and_then(first_entry) {
        match key {
            "sectionListContinuation" => {
                parse_rows(nav_arr(c, &["contents"]), &mut chunk);
            }
            "gridContinuation" => {
                chunk.items = nav_arr(c, &["items"]).iter().filter_map(parse_item).collect();
            }
            _ => {
                // musicShelfContinuation / musicPlaylistShelfContinuation
                let rows = nav_arr(c, &["contents"]);
                let (tracks, cont) = parse_track_rows(rows, None, None);
                chunk.tracks = tracks;
                chunk.items = rows.iter().filter_map(parse_item).collect();
                chunk.continuation = cont;
            }
        }
        if chunk.continuation.is_none() {
            chunk.continuation = legacy_continuation(c);
        }
        return chunk;
    }
    let items = nav_arr(v, &["onResponseReceivedActions", "0", "appendContinuationItemsAction", "continuationItems"]);
    if items.iter().any(|i| i.get("musicResponsiveListItemRenderer").is_some()) {
        let (tracks, cont) = parse_track_rows(items, None, None);
        chunk.tracks = tracks;
        chunk.items = items.iter().filter_map(parse_item).collect();
        chunk.continuation = cont;
    } else if items.iter().any(|i| i.get("musicTwoRowItemRenderer").is_some()) {
        chunk.items = items.iter().filter_map(parse_item).collect();
        chunk.continuation = items.iter().find_map(command_continuation);
    } else {
        parse_rows(items, &mut chunk);
    }
    chunk
}

// ---------------------------------------------------------------------------
// Busca
// ---------------------------------------------------------------------------

pub fn parse_search(v: &Value) -> anyhow::Result<SearchResults> {
    let list = nav(v, &["contents", "tabbedSearchResultsRenderer", "tabs", "0", "tabRenderer", "content", "sectionListRenderer"])
        .ok_or_else(|| anyhow::anyhow!("formato inesperado da busca"))?;
    let mut res = SearchResults {
        chips: parse_chips(nav_arr(list, &["header", "chipCloudRenderer", "chips"])),
        ..Default::default()
    };
    for row in nav_arr(list, &["contents"]) {
        match first_entry(row) {
            Some(("musicCardShelfRenderer", card)) => res.top = parse_top_result(card),
            Some(("itemSectionRenderer", sec)) => {
                res.items.extend(nav_arr(sec, &["contents"]).iter().filter_map(parse_item));
            }
            Some(("musicShelfRenderer", shelf)) => {
                for it in nav_arr(shelf, &["contents"]) {
                    if it.get("continuationItemRenderer").is_some() {
                        res.continuation = command_continuation(it);
                    } else if let Some(m) = parse_item(it) {
                        res.items.push(m);
                    }
                }
                if res.continuation.is_none() {
                    res.continuation = legacy_continuation(shelf);
                }
            }
            Some(("continuationItemRenderer", _)) => res.continuation = command_continuation(row),
            _ => {}
        }
    }
    Ok(res)
}

/// v2.1.4: linhas da busca filtrada em Vídeos, com o tipo que o YouTube Music deu a cada uma.
pub fn parse_clip_search(v: &Value) -> anyhow::Result<Vec<Candidate>> {
    let list = nav(v, &["contents", "tabbedSearchResultsRenderer", "tabs", "0", "tabRenderer", "content", "sectionListRenderer"])
        .ok_or_else(|| anyhow::anyhow!("formato inesperado da busca"))?;
    let rows = nav_arr(list, &["contents"]).iter().flat_map(|s| nav_arr(s, &["musicShelfRenderer", "contents"]));
    Ok(rows
        .filter_map(|row| {
            let item = parse_item(row)?;
            // "Artista • 57 mi de visualizações • 8:31".
            let duration = item.subtitle.rsplit('•').next().and_then(parse_duration);
            Some(Candidate {
                video_id: item.video_id.or_else(|| item.play.and_then(|p| p.video_id)).filter(|id| is_video_id(id))?,
                title: item.title,
                artists: item.artist_refs,
                duration,
                thumbnail: item.thumbnail,
                omv: find_key(row, "musicVideoType", 0).and_then(Value::as_str) == Some("MUSIC_VIDEO_TYPE_OMV"),
            })
        })
        .collect())
}

/// v2.1.4: página do vídeo no site do YouTube: título original, canal e selo. `None` se
/// faltar o título ou o canal (resposta diferente da esperada, nunca "reprovado").
pub fn parse_upload(v: &Value) -> Option<Upload> {
    let rows = nav_arr(v, &["contents", "twoColumnWatchNextResults", "results", "results", "contents"]);
    let title = rows.iter().find_map(|r| nav(r, &["videoPrimaryInfoRenderer", "title"]).and_then(text_of))?;
    let owner = rows.iter().find_map(|r| nav(r, &["videoSecondaryInfoRenderer", "owner", "videoOwnerRenderer"]))?;
    let style = |b: &Value| nav_str(b, &["metadataBadgeRenderer", "style"]).map(str::to_owned);
    let styles: Vec<String> = nav_arr(owner, &["badges"]).iter().filter_map(style).collect();
    let has = |s: &str| styles.iter().any(|x| x == s);
    let badge = if has("BADGE_STYLE_TYPE_VERIFIED_ARTIST") {
        Badge::Artist
    } else if has("BADGE_STYLE_TYPE_VERIFIED") {
        Badge::Verified
    } else {
        Badge::None
    };
    Some(Upload { title, channel: owner.get("title").and_then(text_of)?, badge })
}

fn parse_top_result(card: &Value) -> Option<TopResult> {
    let title_run = nav(card, &["title", "runs", "0"])?;
    let title = card.get("title").and_then(text_of)?;
    let browse = browse_target_of(title_run).or_else(|| {
        let b = nav(card, &["onTap", "browseEndpoint"])?;
        Some(BrowseTarget::with_params(nav_str(b, &["browseId"])?, nav_str(b, &["params"]).map(str::to_owned)))
    });
    let watch = nav(title_run, &["navigationEndpoint", "watchEndpoint"]).or_else(|| nav(card, &["onTap", "watchEndpoint"]));
    let video_id = watch.and_then(|w| nav_str(w, &["videoId"])).map(str::to_owned);
    let kind = match page_type(title_run) {
        Some(pt) => kind_from_page_type(pt),
        None if video_id.is_some() => kind_from_watch(watch),
        None => ItemKind::Unknown,
    };
    let sub_runs = nav_arr(card, &["subtitle", "runs"]);
    let play = overlay_play(card, "thumbnailOverlay").or_else(|| {
        // Botões "Aleatório"/"Rádio"/"Tocar" do card.
        nav_arr(card, &["buttons"]).iter().find_map(|b| {
            nav(b, &["buttonRenderer", "command"]).and_then(parse_play_endpoint)
        })
    });
    let item = MediaItem {
        title,
        subtitle: runs_joined(sub_runs),
        artists: artists_from_runs(sub_runs),
        thumbnail: item_thumbnail(card),
        kind,
        play: play.or_else(|| video_id.as_ref().map(|v| PlayTarget { video_id: Some(v.clone()), ..Default::default() })),
        video_id,
        browse,
        explicit: false,
        color: None,
        artist_refs: artist_refs_from_runs(sub_runs),
        album_id: album_from_runs(sub_runs).and_then(|a| a.1),
        like: row_like_status(card),
    };
    let extra = nav_arr(card, &["contents"]).iter().filter_map(parse_item).collect();
    Some(TopResult { item, extra })
}

pub fn parse_search_continuation(v: &Value) -> SearchResults {
    let chunk = parse_continuation(v);
    SearchResults { items: chunk.items, continuation: chunk.continuation, ..Default::default() }
}

pub fn parse_suggestions(v: &Value) -> Suggestions {
    let mut out = Suggestions::default();
    for sec in nav_arr(v, &["contents"]) {
        for it in nav_arr(sec, &["searchSuggestionsSectionRenderer", "contents"]) {
            let sugg = it.get("searchSuggestionRenderer").or_else(|| it.get("historySuggestionRenderer"));
            if let Some(s) = sugg {
                let q = nav_str(s, &["navigationEndpoint", "searchEndpoint", "query"])
                    .map(str::to_owned)
                    .or_else(|| s.get("suggestion").and_then(text_of));
                if let Some(q) = q {
                    out.queries.push(q);
                }
            } else if let Some(m) = parse_item(it) {
                out.items.push(m);
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Fila e conta
// ---------------------------------------------------------------------------

const WATCH_TABS: &[&str] =
    &["contents", "singleColumnMusicWatchNextResultsRenderer", "tabbedRenderer", "watchNextTabbedResultsRenderer", "tabs"];

fn watch_tabs(v: &Value) -> &[Value] {
    nav_arr(v, WATCH_TABS)
}

fn queue_renderer(v: &Value) -> Option<&Value> {
    watch_tabs(v).first().and_then(|t| nav(t, &["tabRenderer", "content", "musicQueueRenderer"]))
}

/// Fila do endpoint `next` (playlistPanelRenderer + chips + continuação + automix).
pub fn parse_watch_queue(v: &Value) -> WatchQueue {
    let Some(q) = queue_renderer(v) else { return WatchQueue::default() };
    let mut out = match nav(q, &["content", "playlistPanelRenderer"]) {
        Some(panel) => parse_playlist_panel(panel),
        None => WatchQueue::default(),
    };
    out.chips = nav_arr(q, &["subHeaderChipCloud", "chipCloudRenderer", "chips"])
        .iter()
        .filter_map(|c| {
            let r = c.get("chipCloudChipRenderer")?;
            let w = nav(r, &["navigationEndpoint", "queueUpdateCommand", "fetchContentsCommand", "watchEndpoint"])?;
            Some(QueueChip {
                label: r.get("text").and_then(text_of)?,
                target: PlayTarget {
                    video_id: None,
                    playlist_id: nav_str(w, &["playlistId"]).map(str::to_owned),
                    params: nav_str(w, &["params"]).map(str::to_owned),
                },
                selected: r.get("isSelected").and_then(Value::as_bool).unwrap_or(false),
            })
        })
        .collect();
    out
}

/// Mais faixas do rádio (`continuationContents.playlistPanelContinuation`).
pub fn parse_watch_continuation(v: &Value) -> WatchQueue {
    nav(v, &["continuationContents", "playlistPanelContinuation"]).map(parse_playlist_panel).unwrap_or_default()
}

fn parse_playlist_panel(panel: &Value) -> WatchQueue {
    let contents = nav_arr(panel, &["contents"]);
    let mut out = WatchQueue {
        tracks: Vec::with_capacity(contents.len()),
        playlist_id: nav_str(panel, &["playlistId"]).map(str::to_owned),
        // Rádio/mix (`nextRadio…`) é recomendação; `next…` é o resto da playlist/álbum.
        continuation: nav_arr(panel, &["continuations"])
            .iter()
            .find_map(|c| nav_str(c, &["nextRadioContinuationData", "continuation"]).map(str::to_owned)),
        list_continuation: nav_arr(panel, &["continuations"])
            .iter()
            .find_map(|c| nav_str(c, &["nextContinuationData", "continuation"]).map(str::to_owned)),
        ..Default::default()
    };
    for it in contents {
        if let Some(a) = nav(it, &["automixPreviewVideoRenderer", "content", "automixPlaylistVideoRenderer", "navigationEndpoint"]) {
            out.automix = parse_play_endpoint(a);
            continue;
        }
        if let Some(t) = parse_panel_item(it) {
            out.tracks.push(t);
        }
    }
    out
}

/// Item da fila; o wrapper traz a versão vinculada (Música ↔ Vídeo) e o mapa de trechos.
fn parse_panel_item(it: &Value) -> Option<Track> {
    if let Some(w) = it.get("playlistPanelVideoWrapperRenderer") {
        let mut t = parse_panel_video(nav(w, &["primaryRenderer", "playlistPanelVideoRenderer"])?)?;
        if let Some(cp) = nav_arr(w, &["counterpart"]).first() {
            let other = nav(cp, &["counterpartRenderer", "playlistPanelVideoRenderer"]).and_then(parse_panel_video);
            if let Some(other) = other {
                let segments = nav_arr(cp, &["segmentMap", "segment"])
                    .iter()
                    .filter_map(|s| {
                        let ms = |k: &str| s.get(k).and_then(|x| x.as_str().and_then(|v| v.parse().ok()).or(x.as_u64()));
                        Some(Segment {
                            primary_ms: ms("primaryVideoStartTimeMilliseconds")?,
                            counterpart_ms: ms("counterpartVideoStartTimeMilliseconds")?,
                            duration_ms: ms("durationMilliseconds")?,
                        })
                    })
                    .collect();
                t.counterpart = Some(Box::new(Counterpart { track: other, segments }));
            }
        }
        return Some(t);
    }
    parse_panel_video(it.get("playlistPanelVideoRenderer")?)
}

fn parse_panel_video(r: &Value) -> Option<Track> {
    let watch = nav(r, &["navigationEndpoint", "watchEndpoint"]);
    // Sem videoId = faixa indisponível.
    let video_id = nav_str(r, &["videoId"]).or_else(|| watch.and_then(|w| nav_str(w, &["videoId"])))?;
    let byline = nav_arr(r, &["longBylineText", "runs"]);
    let mut artist = artists_from_runs(byline);
    if artist.is_empty() {
        artist = r
            .get("shortBylineText")
            .and_then(text_of)
            .or_else(|| byline.first().and_then(|b| b.get("text")).and_then(Value::as_str).map(str::to_owned))
            .unwrap_or_default();
    }
    let album = album_from_runs(byline);
    Some(Track {
        video_id: video_id.to_owned(),
        title: r.get("title").and_then(text_of).unwrap_or_default(),
        artist,
        artists: artist_refs_from_runs(byline),
        album_id: album.as_ref().and_then(|a| a.1.clone()),
        album: album.map(|a| a.0),
        duration: r.get("lengthText").and_then(text_of).and_then(|t| parse_duration(&t)),
        thumbnail: best_thumbnail(nav_arr(r, &["thumbnail", "thumbnails"])),
        set_video_id: None,
        is_video: kind_from_watch(watch) == ItemKind::Video,
        counterpart: None,
        request: None,
        added_by: None,
        like: None,
        vote: None,
        local_path: None,
    })
}

/// Abas (letras/relacionados), avaliação, tipo e versão vinculada da faixa atual.
pub fn parse_watch_info(v: &Value, video_id: &str) -> WatchInfo {
    let mut info = WatchInfo::default();
    for t in watch_tabs(v) {
        let Some(id) = nav_str(t, &["tabRenderer", "endpoint", "browseEndpoint", "browseId"]) else { continue };
        if id.starts_with("MPLY") {
            info.lyrics_id = Some(id.to_owned());
        } else if id.starts_with("MPTR") {
            info.related_id = Some(id.to_owned());
        }
    }
    info.like_status = v
        .get("playerOverlays")
        .and_then(|o| find_key(o, "likeStatus", 0))
        .and_then(Value::as_str)
        .and_then(LikeStatus::from_api);
    if let Some(q) = queue_renderer(v) {
        let own = nav_arr(q, &["content", "playlistPanelRenderer", "contents"]).iter().find_map(|it| {
            let t = parse_panel_item(it).filter(|t| t.video_id == video_id)?;
            let r = nav(it, &["playlistPanelVideoWrapperRenderer", "primaryRenderer", "playlistPanelVideoRenderer"]);
            let watch = nav(r.or_else(|| it.get("playlistPanelVideoRenderer"))?, &["navigationEndpoint", "watchEndpoint"]);
            Some((t, watch.and_then(media_from_watch)))
        });
        if let Some((t, media)) = own {
            info.counterpart = t.counterpart;
            info.media = media;
        }
    }
    info
}

/// Busca recursiva limitada (o formato dos botões de avaliação muda com frequência:
/// `likeButtonRenderer.likeStatus` antigo, `likeStatusEntity.likeStatus` atual).
fn find_key<'a>(v: &'a Value, key: &str, depth: usize) -> Option<&'a Value> {
    if depth > 24 {
        return None;
    }
    match v {
        Value::Object(m) => m.get(key).or_else(|| m.values().find_map(|x| find_key(x, key, depth + 1))),
        Value::Array(a) => a.iter().find_map(|x| find_key(x, key, depth + 1)),
        _ => None,
    }
}

/// Letra via cliente `WEB_REMIX` (texto puro, `musicDescriptionShelfRenderer`).
pub fn parse_lyrics_plain(v: &Value) -> Option<Lyrics> {
    let shelf = nav_arr(v, &["contents", "sectionListRenderer", "contents"])
        .iter()
        .find_map(|c| c.get("musicDescriptionShelfRenderer"))?;
    let text = shelf.get("description").and_then(text_of)?;
    let lines: Vec<LyricLine> =
        text.lines().map(|l| LyricLine { start_ms: None, text: l.trim_end_matches('\r').to_owned() }).collect();
    if lines.iter().all(|l| l.text.trim().is_empty()) {
        return None;
    }
    let source = shelf.get("footer").and_then(text_of).unwrap_or_default();
    Some(Lyrics::new(lines, source))
}

/// Letra via cliente móvel (`timedLyricsModel`): tem `cueRange` quando sincronizada.
pub fn parse_lyrics_timed(v: &Value) -> Option<Lyrics> {
    let data = nav(
        v,
        &["contents", "elementRenderer", "newElement", "type", "componentType", "model", "timedLyricsModel", "lyricsData"],
    )?;
    let lines: Vec<LyricLine> = nav_arr(data, &["timedLyricsData"])
        .iter()
        .filter_map(|l| {
            let text = nav_str(l, &["lyricLine"])?.to_owned();
            let start_ms = nav(l, &["cueRange", "startTimeMilliseconds"])
                .and_then(|x| x.as_str().and_then(|s| s.parse().ok()).or(x.as_u64()));
            Some(LyricLine { start_ms, text })
        })
        .collect();
    if lines.is_empty() {
        return None;
    }
    Some(Lyrics::new(lines, nav_str(data, &["sourceMessage"]).unwrap_or_default()))
}

/// Aba "Relacionados" (`browse` com `MPTR…`).
pub fn parse_related(v: &Value) -> Related {
    let mut out = Related::default();
    for row in nav_arr(v, &["contents", "sectionListRenderer", "contents"]) {
        if let Some(d) = row.get("musicDescriptionShelfRenderer") {
            let title = d.get("header").and_then(text_of).unwrap_or_else(|| "Sobre o artista".into());
            if let Some(text) = d.get("description").and_then(text_of) {
                out.about = Some((title, text));
            }
        } else if let Some(sec) = parse_section(row) {
            if !sec.items.is_empty() {
                out.sections.push(sec);
            }
        }
    }
    out
}

/// Endpoint `player`: só metadados (o stream vem do yt-dlp).
pub fn parse_player_meta(v: &Value) -> PlayerMeta {
    let url = |k: &str| nav_str(v, &["playbackTracking", k, "baseUrl"]).map(str::to_owned);
    let audio = |k: &str| nav(v, &["playerConfig", "audioConfig", k]).and_then(Value::as_f64).map(|x| x as f32);
    // `loudnessDb` é relativo ao alvo informado (`loudnessTargetLkfs`); respostas
    // antigas não traziam o alvo e usavam a referência de -14 LUFS.
    let lufs = audio("trackAbsoluteLoudnessLkfs").or_else(|| {
        let db = audio("loudnessDb")?;
        Some(db + audio("loudnessTargetLkfs").unwrap_or(-14.0))
    });
    PlayerMeta {
        loudness_lufs: lufs,
        playback_url: url("videostatsPlaybackUrl"),
        watchtime_url: url("videostatsWatchtimeUrl"),
    }
}

pub fn playability_ok(v: &Value) -> Result<(), String> {
    match nav_str(v, &["playabilityStatus", "status"]) {
        Some("OK") | None => Ok(()),
        Some(s) => Err(nav_str(v, &["playabilityStatus", "reason"]).unwrap_or(s).to_owned()),
    }
}

pub fn parse_account(v: &Value) -> Option<AccountInfo> {
    let h = nav(
        v,
        &["actions", "0", "openPopupAction", "popup", "multiPageMenuRenderer", "header", "activeAccountHeaderRenderer"],
    )?;
    Some(AccountInfo {
        name: h.get("accountName").and_then(text_of)?,
        handle: h.get("channelHandle").and_then(text_of),
        photo: best_thumbnail(nav_arr(h, &["accountPhoto", "thumbnails"])),
    })
}

/// Resposta de `playlist/create`.
pub fn parse_created_playlist(v: &Value) -> Option<String> {
    nav_str(v, &["playlistId"]).map(str::to_owned)
}

/// Mutações retornam `{"status": "STATUS_SUCCEEDED"}`.
pub fn mutation_ok(v: &Value) -> bool {
    match nav_str(v, &["status"]) {
        Some(s) => s.contains("SUCCEEDED"),
        // like/subscribe não retornam status; ausência de erro = sucesso.
        None => v.get("error").is_none(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> Value {
        let path = format!("{}/tests/fixtures/{name}.json", env!("CARGO_MANIFEST_DIR"));
        serde_json::from_str(&std::fs::read_to_string(path).expect("fixture")).expect("json")
    }

    #[test]
    fn home_with_mood_chips() {
        let p = parse_page(&fixture("home")).unwrap();
        assert_eq!(p.kind, PageKind::Feed);
        assert!(p.chips.len() >= 5, "chips de humor: {:?}", p.chips);
        assert!(p.chips.iter().all(|c| c.params.is_some()));
        assert!(!p.sections.is_empty());
        assert!(matches!(p.continuation, Some(Continuation::Legacy(_))));
    }

    #[test]
    fn explore_has_navigation_and_new_releases() {
        let p = parse_page(&fixture("explore")).unwrap();
        let nav_grid = p.sections.iter().find(|s| s.layout == SectionLayout::Grid).expect("botões");
        assert!(nav_grid.items.iter().any(|i| i.browse.as_ref().unwrap().browse_id == "FEmusic_new_releases"));
        assert!(nav_grid.items.iter().all(|i| i.kind == ItemKind::Category));
        let releases = p
            .sections
            .iter()
            .find(|s| s.more.as_ref().is_some_and(|m| m.browse_id == "FEmusic_new_releases_albums"))
            .expect("novos lançamentos com 'Mais'");
        assert!(releases.items.iter().any(|i| i.kind == ItemKind::Album));
    }

    #[test]
    fn moods_and_category_pages() {
        let p = parse_page(&fixture("moods")).unwrap();
        assert_eq!(p.sections.len(), 2);
        let first = &p.sections[0].items[0];
        assert_eq!(first.kind, ItemKind::Category);
        assert!(first.color.is_some());
        assert_eq!(first.browse.as_ref().unwrap().browse_id, "FEmusic_moods_and_genres_category");
        assert!(first.browse.as_ref().unwrap().params.is_some());
        let cat = parse_page(&fixture("mood_cat")).unwrap();
        assert!(cat.title.is_some());
        assert!(cat.sections[0].items.iter().all(|i| i.kind == ItemKind::Playlist));
    }

    #[test]
    fn charts_and_new_releases() {
        let c = parse_page(&fixture("charts")).unwrap();
        assert!(c.sections.iter().any(|s| s.items.iter().any(|i| i.kind == ItemKind::Artist)));
        let n = parse_page(&fixture("new_releases")).unwrap();
        assert!(n.sections.iter().any(|s| s.items.iter().any(|i| i.kind == ItemKind::Album)));
    }

    #[test]
    fn artist_page() {
        let p = parse_page(&fixture("artist")).unwrap();
        assert_eq!(p.kind, PageKind::Artist);
        let h = p.header.as_ref().unwrap();
        assert_eq!(h.title, "Queen");
        assert!(h.shuffle.is_some() && h.radio.is_some());
        assert!(h.channel_id.is_some() && h.subscribed == Some(false));
        let top = &p.sections[0];
        assert_eq!(top.layout, SectionLayout::List);
        assert!(top.items.iter().all(|i| i.video_id.is_some()), "Top músicas tocáveis");
        let more = top.more.as_ref().expect("Mais");
        assert_eq!(more.browse_id, "VLOLAK5uy_k1shthGfZd9raDVyW94KdQI-Mv1zbvGsQ");
        assert_eq!(more.params.as_deref(), Some("ggMCCAI%3D"), "params do botão chegam inteiros");
        assert!(p.sections.iter().any(|s| s.items.iter().any(|i| i.kind == ItemKind::Album)));
        assert!(p.sections.iter().any(|s| s.items.iter().any(|i| i.kind == ItemKind::Artist)), "semelhantes");
    }

    /// v2.1.0: destino do "Mais" de Top músicas (payload real de 17/12/2026, enxuto):
    /// coluna única com `musicPlaylistShelfRenderer`, que antes era descartado e
    /// virava "Nada por aqui ainda".
    #[test]
    fn v210_artist_top_songs_list_and_continuation() {
        let p = parse_page(&fixture("artist_top_songs")).unwrap();
        assert_eq!(p.kind, PageKind::Playlist);
        assert!(p.sections.is_empty() && p.continuation.is_none());
        let titles: Vec<&str> = p.tracks.iter().map(|t| t.title.as_str()).collect();
        assert_eq!(titles.len(), 6);
        assert_eq!(titles[0], "Wonderwall", "ordem do YouTube Music");
        let t = &p.tracks[0];
        assert_eq!((t.video_id.as_str(), t.artist.as_str()), ("hpSrLjc5SMs", "Oasis"));
        assert_eq!(t.album.as_deref(), Some("(What's The Story) Morning Glory?"));
        assert_eq!(t.duration, Some(std::time::Duration::from_secs(259)));
        assert!(t.thumbnail.is_some() && t.album_id.is_some() && t.artists[0].id.is_some(), "menu completo da faixa");
        assert!(p.tracks.iter().all(|t| !t.artist.contains("Tocou")), "a coluna de reproduções não vira artista");
        let h = p.header.as_ref().expect("cabeçalho");
        assert_eq!(h.title, "Músicas em alta");
        assert_eq!((h.subtitle.as_str(), h.strapline.as_deref()), ("Playlist", Some("Oasis")));
        assert_eq!(h.strapline_target.as_ref().unwrap().browse_id, "UCmMUZbaYdNH0bEd1PAlAqsA");
        assert_eq!(h.library_playlist_id.as_deref(), Some("OLAK5uy_kGykcqHKDHRHuJ2sE8EcduYEr1FtafoQs"));
        assert!(h.thumbnail.is_some() && h.generated && !h.owned);
        assert_eq!(p.tracks_continuation, Some(Continuation::Command("TOKEN_TOP_2".into())));
        let more = parse_continuation(&fixture("artist_top_songs_cont"));
        assert_eq!(more.tracks.len(), 3);
        assert!(more.continuation.is_none(), "última página");
        assert!(more.tracks.iter().all(|t| !p.tracks.iter().any(|a| a.video_id == t.video_id)));
    }

    /// Lista sem `microformat`, sem faixas ou com token inválido: página vazia, sem pânico.
    #[test]
    fn v210_shelf_playlist_is_tolerant() {
        let wrap = |shelf: Value| {
            serde_json::json!({"contents": {"singleColumnBrowseResultsRenderer": {"tabs": [{"tabRenderer": {"content":
                {"sectionListRenderer": {"contents": [{"musicPlaylistShelfRenderer": shelf}]}}}}]}}})
        };
        let p = parse_page(&wrap(serde_json::json!({}))).unwrap();
        assert!(p.tracks.is_empty() && p.tracks_continuation.is_none());
        assert!(p.header.unwrap().library_playlist_id.is_none());
        let p = parse_page(&wrap(serde_json::json!({"playlistId": "a b/..", "contents": [{}, {"x": 1}]}))).unwrap();
        assert!(p.header.unwrap().library_playlist_id.is_none(), "id inseguro não é usado");
    }

    #[test]
    fn logged_in_flag_from_tracking_params() {
        let v = |val: &str| {
            serde_json::json!({"responseContext": {"serviceTrackingParams": [
                {"service": "CSI", "params": [{"key": "c", "value": "WEB_REMIX"}]},
                {"service": "GFEEDBACK", "params": [{"key": "logged_in", "value": val}]}
            ]}})
        };
        assert_eq!(logged_in_flag(&v("0")), Some(false));
        assert_eq!(logged_in_flag(&v("1")), Some(true));
        assert_eq!(logged_in_flag(&serde_json::json!({})), None, "sem o parâmetro: não decide");
    }

    #[test]
    fn songs_carry_artist_and_album_links() {
        let s = parse_search(&fixture("search_songs")).unwrap();
        let song = s.items.iter().find(|i| i.kind == ItemKind::Song && !i.artist_refs.is_empty()).expect("música com artista");
        assert!(song.artist_refs.iter().any(|a| a.id.as_deref().is_some_and(|id| id.starts_with("UC"))), "{:?}", song.artist_refs);
        assert!(s.items.iter().any(|i| i.album_id.as_deref().is_some_and(|a| a.starts_with("MPREb_"))), "álbum com browseId");
        let t = Track::from_item(song).unwrap();
        assert_eq!(t.linked_artists(), song.artist_refs);
        let q = parse_watch_queue(&fixture("next_radio"));
        assert!(q.tracks.iter().any(|t| !t.artists.is_empty() && t.artists[0].id.is_some()), "fila com artistas linkados");
        assert!(q.tracks.iter().any(|t| t.album_id.is_some()), "fila com álbum linkado");
        let album = parse_page(&fixture("album")).unwrap();
        assert!(album.tracks.iter().all(|t| !t.artists.is_empty()), "faixas do álbum herdam o artista do cabeçalho");
    }

    #[test]
    fn album_page() {
        let p = parse_page(&fixture("album")).unwrap();
        assert_eq!(p.kind, PageKind::Album);
        let h = p.header.as_ref().unwrap();
        assert_eq!(h.title, "A Night At The Opera");
        assert_eq!(h.strapline.as_deref(), Some("Queen"));
        assert!(h.strapline_target.is_some());
        assert!(h.library_playlist_id.as_deref().unwrap().starts_with("OLAK"));
        assert!(h.shuffle.is_some() && h.radio.is_some());
        assert_eq!(p.tracks.len(), 12);
        let t = &p.tracks[0];
        assert_eq!(t.video_id, "kqVpk0qxmfA");
        assert_eq!(t.artist, "Queen", "artista herdado do cabeçalho");
        assert!(t.duration.is_some() && t.thumbnail.is_some());
    }

    #[test]
    fn playlist_page() {
        let p = parse_page(&fixture("playlist")).unwrap();
        assert_eq!(p.kind, PageKind::Playlist);
        assert_eq!(p.tracks.len(), 27);
        assert!(p.tracks.iter().all(|t| t.set_video_id.is_some()), "setVideoId para remoção");
        assert!(p.tracks.iter().all(|t| !t.artist.is_empty()));
        let h = p.header.unwrap();
        assert!(!h.owned);
        assert!(h.play.is_some() && h.description.is_some());
    }

    #[test]
    fn search_all_and_filtered() {
        let s = parse_search(&fixture("search")).unwrap();
        let top = s.top.as_ref().expect("melhor resultado");
        assert_eq!(top.item.kind, ItemKind::Artist);
        assert!(top.item.browse.is_some());
        assert_eq!(top.extra.len(), 3);
        assert!(s.items.len() > 10);
        let labels: Vec<_> = s.chips.iter().map(|c| c.label.as_str()).collect();
        for want in ["Músicas", "Vídeos", "Álbuns", "Artistas", "Playlists da comunidade", "Perfis"] {
            assert!(labels.contains(&want), "chip {want} ausente: {labels:?}");
        }
        let f = parse_search(&fixture("search_songs")).unwrap();
        assert_eq!(f.items.len(), 20);
        assert!(f.items.iter().all(|i| i.video_id.is_some()));
        assert!(matches!(f.continuation, Some(Continuation::Legacy(_))));
    }

    #[test]
    fn suggestions() {
        let s = parse_suggestions(&fixture("suggest"));
        assert_eq!(s.queries.len(), 6);
        assert!(s.queries[0].starts_with("queen"));
        assert!(!s.items.is_empty());
    }

    #[test]
    fn command_continuation_rows() {
        let v = serde_json::json!({"onResponseReceivedActions": [{"appendContinuationItemsAction": {"continuationItems": [
            {"musicResponsiveListItemRenderer": {
                "flexColumns": [{"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "T"}]}}},
                                {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "A"}]}}}],
                "playlistItemData": {"videoId": "dQw4w9WgXcQ", "playlistSetVideoId": "S1"}}},
            {"continuationItemRenderer": {"continuationEndpoint": {"continuationCommand": {"token": "NEXT"}}}}
        ]}}]});
        let c = parse_continuation(&v);
        assert_eq!(c.tracks.len(), 1);
        assert_eq!(c.tracks[0].set_video_id.as_deref(), Some("S1"));
        assert_eq!(c.continuation, Some(Continuation::Command("NEXT".into())));
    }

    /// Mixes personalizados da Início logada ("Minha Supermix", mixes por tema): a capa
    /// é gerada em `music.youtube.com/image/mixart` (estrutura da resposta real de 29/11/2026).
    #[test]
    fn personalized_mix_cards_keep_their_cover() {
        let mix = |title: &str, art: &str| {
            serde_json::json!({"musicTwoRowItemRenderer": {
                "aspectRatio": "MUSIC_TWO_ROW_ITEM_THUMBNAIL_ASPECT_RATIO_SQUARE",
                "navigationEndpoint": {"browseEndpoint": {"browseId": "VLRDTMAK5uy_teste123",
                    "browseEndpointContextSupportedConfigs": {"browseEndpointContextMusicConfig": {"pageType": "MUSIC_PAGE_TYPE_PLAYLIST"}}}},
                "title": {"runs": [{"text": title}]},
                "subtitle": {"runs": [{"text": "Artista A, Artista B"}]},
                "thumbnailRenderer": {"musicThumbnailRenderer": {"thumbnail": {"thumbnails": [
                    {"url": format!("https://music.youtube.com/image/mixart?r={art}200"), "width": 200, "height": 200},
                    {"url": format!("https://music.youtube.com/image/mixart?r={art}600"), "width": 600, "height": 600}]}}}
            }})
        };
        for (title, art) in [("Minha Supermix", "EMgBGMgBMiMIARo"), ("Mix de descobertas", "EMgBGMgBMh4ICBA")] {
            let item = parse_item(&mix(title, art)).expect("card");
            let thumb = item.thumbnail.expect("capa do mix");
            assert!(thumb.ends_with("200"), "menor ≥ 200 px: {thumb}");
            assert!(crate::util::validate::is_allowed_image_url(&thumb), "{thumb}");
        }
        // Capa quadrada recortada (podcasts/mixes em lista) e `thumbnail.thumbnails` direto.
        let cropped = serde_json::json!({"musicTwoRowItemRenderer": {
            "navigationEndpoint": {"browseEndpoint": {"browseId": "VLRDTMAK5uy_x",
                "browseEndpointContextSupportedConfigs": {"browseEndpointContextMusicConfig": {"pageType": "MUSIC_PAGE_TYPE_PLAYLIST"}}}},
            "title": {"runs": [{"text": "Replay Mix"}]},
            "thumbnailRenderer": {"croppedSquareThumbnailRenderer": {"thumbnail": {"thumbnails": [
                {"url": "https://yt3.ggpht.com/abc=s226", "width": 226}]}}}
        }});
        assert_eq!(parse_item(&cropped).unwrap().thumbnail.as_deref(), Some("https://yt3.ggpht.com/abc=s226"));
    }

    /// Playlist colaborativa (estrutura real de 29/11/2026): `facepile` com vários avatares
    /// e `contributorsAvatars` por faixa; a comum tem 1 avatar e o nome do dono.
    #[test]
    fn collaborative_playlist_header_and_rows() {
        let avatar = |name: Option<&str>| {
            let mut a = serde_json::json!({"avatarViewModel": {"avatarImageSize": "AVATAR_SIZE_XS",
                "image": {"sources": [{"url": "https://yt3.ggpht.com/a=s48"}]}}});
            if let Some(n) = name {
                a["avatarViewModel"]["accessibilityText"] = serde_json::json!(n);
            }
            a
        };
        let row = |id: &str, who: Option<&str>| {
            let mut r = serde_json::json!({"musicResponsiveListItemRenderer": {
                "flexColumns": [{"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Faixa"}]}}},
                                {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "Artista"}]}}}],
                "playlistItemData": {"videoId": id, "playlistSetVideoId": "S"}}});
            if let Some(w) = who {
                r["musicResponsiveListItemRenderer"]["contributorsAvatars"] =
                    serde_json::json!({"avatarStackViewModel": {"avatars": [avatar(Some(w))]}});
            }
            r
        };
        let page = |facepile: serde_json::Value, rows: Vec<serde_json::Value>| {
            serde_json::json!({"contents": {"twoColumnBrowseResultsRenderer": {
                "tabs": [{"tabRenderer": {"content": {"sectionListRenderer": {"contents": [
                    {"musicEditablePlaylistDetailHeaderRenderer": {"playlistId": "PLteste", "header": {"musicResponsiveHeaderRenderer": {
                        "title": {"runs": [{"text": "Minha lista"}]}, "facepile": facepile}}}}]}}}}],
                "secondaryContents": {"sectionListRenderer": {"contents": [{"musicPlaylistShelfRenderer": {"contents": rows}}]}}}}})
        };
        let collab = parse_page(&page(
            serde_json::json!({"avatarStackViewModel": {"avatars": [avatar(None), avatar(None), avatar(None)], "decoratedText": {"content": " "}}}),
            vec![row("dQw4w9WgXcQ", Some("Fulano")), row("jNQXAC9IVRw", Some("Ciclano\u{7}"))],
        ))
        .unwrap();
        let h = collab.header.as_ref().unwrap();
        assert!(h.collaborative && h.collaborators == 3 && h.owned);
        assert_eq!(collab.tracks[0].added_by.as_deref(), Some("Fulano"));
        assert_eq!(collab.tracks[1].added_by.as_deref(), Some("Ciclano"), "sem caracteres de controle");

        let normal = parse_page(&page(
            serde_json::json!({"avatarStackViewModel": {"avatars": [avatar(None)], "text": {"content": "Dono da Lista"}}}),
            vec![row("dQw4w9WgXcQ", None)],
        ))
        .unwrap();
        let h = normal.header.as_ref().unwrap();
        assert!(!h.collaborative);
        assert_eq!(h.strapline.as_deref(), Some("Dono da Lista"), "dono vem do facepile");
        assert!(normal.tracks[0].added_by.is_none());

        // Recém-criada: só o avatar do dono, mas as faixas já têm autor.
        let fresh = parse_page(&page(
            serde_json::json!({"avatarStackViewModel": {"avatars": [avatar(None)], "text": {"content": "Dono"}}}),
            vec![row("dQw4w9WgXcQ", Some("Dono"))],
        ))
        .unwrap();
        assert!(fresh.header.as_ref().unwrap().collaborative);
    }

    #[test]
    fn watch_queue() {
        let v = serde_json::json!({"contents": {"singleColumnMusicWatchNextResultsRenderer": {"tabbedRenderer": {"watchNextTabbedResultsRenderer": {"tabs": [
            {"tabRenderer": {"content": {"musicQueueRenderer": {"content": {"playlistPanelRenderer": {"contents": [
                {"playlistPanelVideoRenderer": {"videoId": "a1", "title": {"runs": [{"text": "T1"}]},
                    "shortBylineText": {"runs": [{"text": "Art"}]}, "lengthText": {"runs": [{"text": "3:10"}]},
                    "thumbnail": {"thumbnails": [{"url": "u", "width": 60}]}}},
                {"playlistPanelVideoRenderer": {"title": {"runs": [{"text": "indisponível"}]}}}
            ]}}}}}}
        ]}}}}});
        let q = parse_watch_queue(&v).tracks;
        assert_eq!(q.len(), 1);
        assert_eq!(q[0].artist, "Art");
        assert_eq!(q[0].duration, Some(std::time::Duration::from_secs(190)));
    }

    #[test]
    fn radio_queue_chips_and_continuation() {
        let v = fixture("next_radio");
        let q = parse_watch_queue(&v);
        assert_eq!(q.tracks.len(), 12);
        assert_eq!(q.tracks[0].video_id, "pMt0tVdInfc");
        assert!(!q.tracks[0].is_video, "rádio iniciado por faixa ATV");
        assert!(q.tracks.iter().all(|t| !t.title.is_empty() && t.duration.is_some()));
        assert!(q.continuation.is_some(), "rádio infinito");
        assert_eq!(q.playlist_id.as_deref(), Some("RDAMVMpMt0tVdInfc"));
        let labels: Vec<_> = q.chips.iter().map(|c| c.label.as_str()).collect();
        assert!(q.chips.len() >= 5, "chips de refinamento: {labels:?}");
        assert!(q.chips[0].selected && q.chips[0].label == "Tudo");
        assert!(q.chips.iter().all(|c| c.target.playlist_id.is_some() && c.target.params.is_some()));

        let info = parse_watch_info(&v, "pMt0tVdInfc");
        assert!(info.lyrics_id.as_deref().unwrap().starts_with("MPLYt"));
        assert!(info.related_id.as_deref().unwrap().starts_with("MPTRt"));
        assert_eq!(info.like_status, Some(LikeStatus::Indifferent), "visitante");

        let more = parse_watch_continuation(&fixture("next_cont"));
        assert_eq!(more.tracks.len(), 6);
        assert!(more.continuation.is_some());
        assert!(q.list_continuation.is_none() && more.list_continuation.is_none(), "rádio não é resto de lista");
    }

    /// v1.4.1: `nextContinuationData` (playlist/álbum com mais de 50 faixas no `next`)
    /// é o resto da própria lista, separado do `nextRadioContinuationData` (rádio).
    #[test]
    fn v141_list_and_radio_continuations_are_separate() {
        let panel = |cont: serde_json::Value| {
            serde_json::json!({"contents": {"singleColumnMusicWatchNextResultsRenderer": {"tabbedRenderer": {"watchNextTabbedResultsRenderer": {"tabs": [
                {"tabRenderer": {"content": {"musicQueueRenderer": {"content": {"playlistPanelRenderer": {
                    "playlistId": "PLlonga", "contents": [{"playlistPanelVideoRenderer": {"videoId": "AAAAAAAAAAA",
                        "title": {"runs": [{"text": "a"}]}, "navigationEndpoint": {"watchEndpoint": {"videoId": "AAAAAAAAAAA"}}}}],
                    "continuations": [cont]}}}}}}
            ]}}}}})
        };
        let q = parse_watch_queue(&panel(serde_json::json!({"nextContinuationData": {"continuation": "LISTA"}})));
        assert_eq!(q.list_continuation.as_deref(), Some("LISTA"));
        assert!(q.continuation.is_none(), "resto da playlist não é rádio");
        let q = parse_watch_queue(&panel(serde_json::json!({"nextRadioContinuationData": {"continuation": "RADIO"}})));
        assert_eq!(q.continuation.as_deref(), Some("RADIO"));
        assert!(q.list_continuation.is_none());
        let more = parse_watch_continuation(&serde_json::json!({"continuationContents": {"playlistPanelContinuation": {
            "contents": [], "continuations": [{"nextContinuationData": {"continuation": "LISTA2"}}]}}}));
        assert_eq!(more.list_continuation.as_deref(), Some("LISTA2"));
    }

    #[test]
    fn album_queue_offers_automix() {
        let q = parse_watch_queue(&fixture("next_album"));
        assert!(!q.tracks.is_empty());
        let a = q.automix.expect("automix ao fim do álbum");
        assert!(a.playlist_id.unwrap().starts_with("RDAMPL"));
        assert!(a.params.is_some());
    }

    #[test]
    fn song_video_counterpart_wrapper() {
        // Estrutura do site quando há "Música/Vídeo" (playlistPanelVideoWrapperRenderer).
        let item = |id: &str, vt: &str| {
            serde_json::json!({"playlistPanelVideoRenderer": {"videoId": id, "title": {"runs": [{"text": id}]},
                "lengthText": {"runs": [{"text": "3:30"}]},
                "navigationEndpoint": {"watchEndpoint": {"videoId": id, "watchEndpointMusicSupportedConfigs":
                    {"watchEndpointMusicConfig": {"musicVideoType": vt}}}}}})
        };
        let v = serde_json::json!({"contents": {"singleColumnMusicWatchNextResultsRenderer": {"tabbedRenderer": {"watchNextTabbedResultsRenderer": {"tabs": [
            {"tabRenderer": {"content": {"musicQueueRenderer": {"content": {"playlistPanelRenderer": {"contents": [
                {"playlistPanelVideoWrapperRenderer": {
                    "primaryRenderer": item("AAAAAAAAAAA", "MUSIC_VIDEO_TYPE_ATV"),
                    "counterpart": [{"counterpartRenderer": item("BBBBBBBBBBB", "MUSIC_VIDEO_TYPE_OMV"),
                        "segmentMap": {"segment": [{"primaryVideoStartTimeMilliseconds": "0",
                            "counterpartVideoStartTimeMilliseconds": "12000", "durationMilliseconds": "200000"}]}}]}}
            ]}}}}}}
        ]}}}}});
        let q = parse_watch_queue(&v);
        let t = &q.tracks[0];
        assert!(!t.is_video);
        let cp = t.counterpart.as_ref().expect("versão vinculada");
        assert_eq!(cp.track.video_id, "BBBBBBBBBBB");
        assert!(cp.track.is_video);
        assert_eq!(cp.map_position(30_000), 42_000);
        assert!(parse_watch_info(&v, "AAAAAAAAAAA").counterpart.is_some());
    }

    /// v2.1.5: o `next` diz o que a própria faixa é (com e sem versão vinculada).
    #[test]
    fn v215_watch_info_says_what_the_track_is() {
        let item = |id: &str, vt: &str| {
            serde_json::json!({"playlistPanelVideoRenderer": {"videoId": id, "title": {"runs": [{"text": id}]},
                "navigationEndpoint": {"watchEndpoint": {"videoId": id, "watchEndpointMusicSupportedConfigs":
                    {"watchEndpointMusicConfig": {"musicVideoType": vt}}}}}})
        };
        let page = |items: Vec<Value>| serde_json::json!({"contents": {"singleColumnMusicWatchNextResultsRenderer": {"tabbedRenderer": {"watchNextTabbedResultsRenderer": {"tabs": [
            {"tabRenderer": {"content": {"musicQueueRenderer": {"content": {"playlistPanelRenderer": {"contents": items}}}}}}]}}}}});
        for (vt, want) in [
            ("MUSIC_VIDEO_TYPE_ATV", Some(Media::Song)),
            ("MUSIC_VIDEO_TYPE_OMV", Some(Media::Video)),
            ("MUSIC_VIDEO_TYPE_UGC", Some(Media::Video)),
            ("MUSIC_VIDEO_TYPE_OFFICIAL_SOURCE_MUSIC", Some(Media::Video)),
            ("MUSIC_VIDEO_TYPE_PODCAST_EPISODE", Some(Media::Video)),
            ("MUSIC_VIDEO_TYPE_PRIVATELY_OWNED_TRACK", Some(Media::Upload)),
            ("", None),
        ] {
            // A rádio dela tem faixas de outros tipos.
            let v = page(vec![item("BBBBBBBBBBB", "MUSIC_VIDEO_TYPE_OMV"), item("AAAAAAAAAAA", vt), item("CCCCCCCCCCC", "MUSIC_VIDEO_TYPE_ATV")]);
            assert_eq!(parse_watch_info(&v, "AAAAAAAAAAA").media, want, "{vt}");
        }
        let wrapped = page(vec![serde_json::json!({"playlistPanelVideoWrapperRenderer": {"primaryRenderer": item("AAAAAAAAAAA", "MUSIC_VIDEO_TYPE_ATV"),
            "counterpart": [{"counterpartRenderer": item("BBBBBBBBBBB", "MUSIC_VIDEO_TYPE_OMV")}]}})]);
        assert_eq!(parse_watch_info(&wrapped, "AAAAAAAAAAA").media, Some(Media::Song));
        assert_eq!(parse_watch_info(&wrapped, "DDDDDDDDDDD").media, None, "faixa fora da resposta");
    }

    #[test]
    fn lyrics_plain_timed_and_related() {
        let plain = parse_lyrics_plain(&fixture("lyrics")).expect("letra");
        assert!(!plain.synced);
        assert!(plain.lines.len() > 20);
        assert!(plain.source.contains("LyricFind"), "fonte: {}", plain.source);

        let timed = parse_lyrics_timed(&fixture("lyrics_timed")).expect("letra do cliente móvel");
        assert!(!timed.synced, "sem cueRange para visitante");
        assert!(timed.lines.len() > 20);
        let synced = parse_lyrics_timed(&serde_json::json!({"contents": {"elementRenderer": {"newElement": {"type": {"componentType": {"model": {"timedLyricsModel": {"lyricsData": {
            "timedLyricsData": [{"lyricLine": "um", "cueRange": {"startTimeMilliseconds": "1500", "endTimeMilliseconds": "3000"}},
                                {"lyricLine": "dois", "cueRange": {"startTimeMilliseconds": "3000", "endTimeMilliseconds": "6000"}}],
            "sourceMessage": "Fonte: LyricFind"}}}}}}}}}))
        .unwrap();
        assert!(synced.synced);
        assert_eq!(synced.lines[1].start_ms, Some(3000));

        let rel = parse_related(&fixture("related"));
        assert!(rel.sections.len() >= 4, "seções: {:?}", rel.sections.iter().map(|s| &s.title).collect::<Vec<_>>());
        assert!(rel.sections.iter().any(|s| s.items.iter().any(|i| i.kind == ItemKind::Playlist)));
        assert!(rel.sections.iter().any(|s| s.items.iter().any(|i| i.kind == ItemKind::Artist)));
        let (title, text) = rel.about.expect("sobre o artista");
        assert_eq!(title, "Sobre o artista");
        assert!(text.len() > 100);
    }

    #[test]
    fn player_meta_loudness_and_tracking() {
        let v = fixture("player");
        assert!(playability_ok(&v).is_ok());
        let m = parse_player_meta(&v);
        assert!((m.loudness_lufs.unwrap() + 13.27).abs() < 0.01, "LUFS absoluto");
        let legacy = parse_player_meta(&serde_json::json!({"playerConfig": {"audioConfig": {"loudnessDb": 2.0}}}));
        assert_eq!(legacy.loudness_lufs, Some(-12.0));
        assert!(m.playback_url.unwrap().starts_with("https://s.youtube.com/api/stats/playback"));
        assert!(m.watchtime_url.unwrap().starts_with("https://s.youtube.com/api/stats/watchtime"));
        let bad = serde_json::json!({"playabilityStatus": {"status": "UNPLAYABLE", "reason": "x"}});
        assert_eq!(playability_ok(&bad), Err("x".into()));
    }

    #[test]
    fn mutation_status() {
        assert!(mutation_ok(&serde_json::json!({"status": "STATUS_SUCCEEDED"})));
        assert!(!mutation_ok(&serde_json::json!({"status": "STATUS_FAILED"})));
        assert!(!mutation_ok(&serde_json::json!({"error": {"code": 401}})));
    }

    /// Linha com o formato real (conta, 29/11/2026): título, artista e o menu com
    /// `likeButtonRenderer` (álbum/playlist/artista) ou o item de menu da busca.
    fn liked_row(menu: serde_json::Value) -> serde_json::Value {
        serde_json::json!({
            "flexColumns": [
                {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [
                    {"text": "Afterlife", "navigationEndpoint": {"watchEndpoint": {"videoId": "XnQJbp5JpUs",
                        "watchEndpointMusicSupportedConfigs": {"watchEndpointMusicConfig": {"musicVideoType": "MUSIC_VIDEO_TYPE_ATV"}}}}}
                ]}}},
                {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [
                    {"text": "Evanescence", "navigationEndpoint": {"browseEndpoint": {"browseId": "UCiMhD4jzUqG-IgPzUmmytRQ",
                        "browseEndpointContextSupportedConfigs": {"browseEndpointContextMusicConfig": {"pageType": "MUSIC_PAGE_TYPE_ARTIST"}}}}}
                ]}}}
            ],
            "playlistItemData": {"videoId": "XnQJbp5JpUs"},
            "menu": {"menuRenderer": menu}
        })
    }

    fn search_like_item(action: &str, icon: &str) -> serde_json::Value {
        serde_json::json!({"items": [
            {"menuServiceItemRenderer": {"text": {"runs": [{"text": "Tocar a seguir"}]}}},
            {"toggleMenuServiceItemRenderer": {"defaultText": {"runs": [{"text": "Salvar na biblioteca"}]},
                "defaultIcon": {"iconType": "BOOKMARK_BORDER"}, "isToggled": false,
                "defaultServiceEndpoint": {"feedbackEndpoint": {"feedbackToken": "x"}}}},
            {"toggleMenuServiceItemRenderer": {"defaultText": {"runs": [{"text": "Adicionar às músicas que gostei"}]},
                "defaultIcon": {"iconType": icon},
                "defaultServiceEndpoint": {"likeEndpoint": {"status": action, "target": {"videoId": "XnQJbp5JpUs"}}}}}
        ]})
    }

    #[test]
    fn like_status_in_list_rows() {
        // Álbum, playlist e "Principais músicas": botão no topo do menu.
        for (api, want) in [("LIKE", LikeStatus::Like), ("DISLIKE", LikeStatus::Dislike), ("INDIFFERENT", LikeStatus::Indifferent)] {
            let row = liked_row(serde_json::json!({"topLevelButtons": [{"likeButtonRenderer": {"likeStatus": api, "likesAllowed": true}}]}));
            let (tracks, _) = parse_track_rows(&[serde_json::json!({"musicResponsiveListItemRenderer": row.clone()})], None, None);
            assert_eq!(tracks[0].like, Some(want), "faixa de álbum/playlist ({api})");
            let item = parse_item(&serde_json::json!({"musicResponsiveListItemRenderer": row})).expect("item");
            assert_eq!(item.like, Some(want), "linha de artista ({api})");
            assert_eq!(Track::from_item(&item).unwrap().like, Some(want), "tocar a partir da lista mantém");
        }
        // Busca: o item de menu diz a ação do clique (INDIFFERENT = já curtida).
        let liked = parse_item(&serde_json::json!({"musicResponsiveListItemRenderer": liked_row(search_like_item("INDIFFERENT", "UNFAVORITE"))})).unwrap();
        assert_eq!(liked.like, Some(LikeStatus::Like));
        let neutral = parse_item(&serde_json::json!({"musicResponsiveListItemRenderer": liked_row(search_like_item("LIKE", "FAVORITE"))})).unwrap();
        assert_eq!(neutral.like, Some(LikeStatus::Indifferent));
        // Sem menu (fixtures anônimas, visitante): desconhecida.
        let bare = parse_item(&serde_json::json!({"musicResponsiveListItemRenderer": liked_row(serde_json::json!({}))})).unwrap();
        assert_eq!(bare.like, None);
        let mut no_menu = liked_row(serde_json::json!({}));
        no_menu.as_object_mut().unwrap().remove("menu");
        assert_eq!(row_like_status(&no_menu), None);
        // Valores estranhos não viram avaliação.
        let odd = liked_row(serde_json::json!({"topLevelButtons": [{"likeButtonRenderer": {"likeStatus": 7}}]}));
        assert_eq!(row_like_status(&odd), None);
    }

    /// Botão de voto no formato real (`toggleButtonViewModel` com o token de votar
    /// e o de desfazer), 30/11/2026.
    fn vote_button(on: bool, token: &str, undo: &str) -> serde_json::Value {
        let tap = |t: &str| serde_json::json!({"buttonViewModel": {"onTap": {"innertubeCommand": {"feedbackEndpoint": {"feedbackToken": t}}}}});
        serde_json::json!({"toggleButtonViewModel": {"defaultButtonViewModel": tap(token), "toggledButtonViewModel": tap(undo), "isToggled": on}})
    }

    fn voting_row(status: &str, votes: i64, up_on: bool, down_on: bool) -> serde_json::Value {
        let mut row = liked_row(serde_json::json!({}));
        row["engagementBar"] = serde_json::json!({"engagementBarViewModel": {"actions": [{"votingViewModel": {
            "itemId": "56B44F6D10557CC6",
            "initialState": {"votes": votes, "status": status, "compactVotes": votes.to_string()},
            "upvoteButton": vote_button(up_on, "AB9zfpIUvM-up", "AB9zfpKfr-upundo"),
            "downvoteButton": vote_button(down_on, "AB9zfpJIf0-down", "AB9zfpJ0Ts-downundo"),
        }}]}});
        row
    }

    #[test]
    fn collaborative_votes_in_rows() {
        let (tracks, _) = parse_track_rows(
            &[serde_json::json!({"musicResponsiveListItemRenderer": voting_row("VOTE_STATUS_UNSPECIFIED", 0, false, false)})],
            None,
            None,
        );
        let v = tracks[0].vote.as_deref().expect("voto");
        assert_eq!((v.item_id.as_str(), v.votes, v.status), ("56B44F6D10557CC6", 0, VoteStatus::None));
        assert_eq!((v.up.as_str(), v.up_undo.as_str()), ("AB9zfpIUvM-up", "AB9zfpKfr-upundo"));
        assert_eq!((v.down.as_str(), v.down_undo.as_str()), ("AB9zfpJIf0-down", "AB9zfpJ0Ts-downundo"));
        assert_eq!(row_vote(&voting_row("VOTE_STATUS_UPVOTED", 3, true, false)).unwrap().status, VoteStatus::Up);
        assert_eq!(row_vote(&voting_row("VOTE_STATUS_DOWNVOTED", -1, false, true)).unwrap().status, VoteStatus::Down);
        // Status ausente: vale o botão pressionado.
        assert_eq!(row_vote(&voting_row("", 1, true, false)).unwrap().status, VoteStatus::Up);
        // Sem votação (playlist comum) ou token fora do alfabeto seguro: nada.
        assert!(row_vote(&liked_row(serde_json::json!({}))).is_none());
        let mut bad = voting_row("VOTE_STATUS_UNSPECIFIED", 0, false, false);
        bad["engagementBar"]["engagementBarViewModel"]["actions"][0]["votingViewModel"]["upvoteButton"] =
            vote_button(false, "x\"><script>", "y");
        assert!(row_vote(&bad).is_none(), "token inválido descarta o voto");
        // Placar absurdo é limitado.
        assert_eq!(row_vote(&voting_row("", i64::MAX, false, false)).unwrap().votes, 1_000_000);
    }
}
