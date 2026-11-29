//! Ações emitidas pelas telas e executadas pelo `YtmApp` após o desenho do frame
//! (desacopla widgets do estado global e evita conflitos de empréstimo).

use std::time::Duration;

use crate::models::{BrowseTarget, LibrarySort, LibraryTab, LikeStatus, MediaItem, PlayTarget, Track};
use crate::ui::router::Route;

#[derive(Debug, Clone)]
pub enum Action {
    Navigate(Route),
    Back,
    Forward,
    /// Clique em card/linha: navega (álbum, artista, playlist, categoria) ou toca (música, mix).
    Open(Box<MediaItem>),
    Browse(BrowseTarget),
    PlayItem(Box<MediaItem>),
    /// Reproduzir/Aleatório/"Iniciar rádio" (endpoint `next` com playlist/params).
    PlayTarget(PlayTarget),
    /// `playlist_id`: origem da lista (automix ao terminar).
    PlayTracks { tracks: Vec<Track>, start: usize, shuffle: bool, playlist_id: Option<String> },
    PlayNext(Box<Track>),
    Enqueue(Box<Track>),
    // Fila "A seguir"
    PlayIndex(usize),
    QueueRemove(usize),
    QueueMove { from: usize, to: usize },
    QueueChip(usize),
    /// Pular para um trecho (clique num verso da letra sincronizada).
    SeekTo(Duration),
    /// Mais conteúdo da página atual (rolagem infinita).
    LoadMore,
    Retry,
    HomeChip(Option<String>),
    Search { query: String, params: Option<String> },
    SearchChip(Option<String>),
    RemoveSearchHistory(String),
    LibraryTab(LibraryTab),
    LibrarySort(LibrarySort),
    // Mutações sincronizadas com a conta
    SetInLibrary { playlist_id: String, saved: bool },
    SetSubscribed { channel_id: String, subscribed: bool },
    SetLike { video_id: String, status: LikeStatus },
    OpenCreatePlaylist { video_ids: Vec<String> },
    OpenEditPlaylist { playlist_id: String, title: String, description: String },
    OpenDeletePlaylist { playlist_id: String, title: String },
    OpenAddToPlaylist(Box<Track>),
    RemoveFromPlaylist { playlist_id: String, track: Box<Track> },
    // Modo offline
    Download(Vec<Track>),
    RemoveDownload(String),
    /// Fixa a playlist/álbum no disco (carrega todas as páginas de faixas antes).
    PinOffline { playlist_id: String, title: String, browse: BrowseTarget },
    UnpinOffline(String),
    /// Toca uma playlist fixada direto do disco.
    PlayOffline(String),
    OpenSettings,
    OpenLogin,
    Logout,
}
