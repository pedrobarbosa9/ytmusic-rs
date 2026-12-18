//! Ações emitidas pelas telas e executadas pelo `YtmApp` após o desenho do frame
//! (desacopla widgets do estado global e evita conflitos de empréstimo).

use std::time::Duration;

use crate::audio::controller::SleepTimer;
use crate::models::{BrowseTarget, LibrarySort, LibraryTab, LikeStatus, LyricsStyle, MediaItem, PlayTarget, StatsPeriod, Track};
use crate::ui::router::Route;

/// v1.6: controles do player disparados pela paleta de comandos (Ctrl+K).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayerControl {
    TogglePause,
    Next,
    Prev,
    Shuffle,
    Repeat,
}

/// O que fazer com todas as faixas de um álbum/playlist (menu do card).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CollectionOp {
    PlayNext,
    Enqueue,
    AddToPlaylist,
    /// v2.0: exportar para M3U8/CSV/TXT (sem mexer na playlist).
    Export,
}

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
    /// v1.5: link colado na busca (música, playlist, álbum ou artista).
    OpenLink(crate::util::validate::MusicLink),
    SearchChip(Option<String>),
    RemoveSearchHistory(String),
    LibraryTab(LibraryTab),
    LibrarySort(LibrarySort),
    // Mutações sincronizadas com a conta
    SetInLibrary { playlist_id: String, saved: bool },
    SetSubscribed { channel_id: String, subscribed: bool },
    SetLike { video_id: String, status: LikeStatus },
    OpenCreatePlaylist { video_ids: Vec<String> },
    /// Playlist colaborativa: abre a página dela no site, onde fica o painel
    /// "Colaborar" (link de convite, quem pode votar).
    ManageCollaboration(String),
    OpenEditPlaylist { playlist_id: String, title: String, description: String },
    OpenDeletePlaylist { playlist_id: String, title: String },
    /// Modal "Adicionar à playlist" (`label` = o que será adicionado).
    OpenAddToPlaylist { label: String, video_ids: Vec<String> },
    /// Carrega as faixas de um álbum/playlist e aplica `op`.
    CollectionTracks { browse: BrowseTarget, title: String, op: CollectionOp },
    CopyLink(String),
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
    /// Sessão expirada: abre o login do Google direto.
    RenewLogin,
    Logout,
    Sleep(Option<SleepTimer>),
    ToggleMini,
    /// Procura yt-dlp/deno/node de novo (banner de dependências).
    RescanTools,
    /// Abre uma página no navegador padrão (só URLs fixas do app).
    OpenUrl(&'static str),
    /// "Retomar Song Request" (indicador inativo da tela): liga o Song Request de
    /// novo nesta sessão; os pedidos tocam depois da música atual.
    SongRequestResume,
    /// "Repetir pedidos concluídos aleatoriamente quando a fila acabar" (aba A seguir).
    NightbotPool(bool),
    /// Interruptor "Reprodução automática" (aba A seguir).
    Autoplay(bool),
    /// Pool comunitário: abre a tela Song Request na aba/coluna do pool.
    OpenNightbotPool,
    /// Configurações → Integrações (conexão do Nightbot, limite, OBS).
    OpenNightbotSettings,
    /// Tira uma música (videoId) do pool comunitário (tela Song Request).
    NightbotPoolRemove(String),
    /// Esvazia o pool comunitário (tela Song Request, depois da confirmação).
    NightbotPoolClear,
    /// "Tocar pool agora" (tela Song Request): sorteia do pool e toca já.
    NightbotPoolPlayNow,
    /// Duplo clique numa música do pool (videoId): toca já (tela Song Request).
    NightbotPoolPlay(String),
    /// Retoma a faixa atual parada/pausada ("▶ Tocar fila" com um pedido atual).
    ResumePlayback,
    /// "Pular" do cartão Tocando agora (= Próxima).
    SkipCurrent,
    /// Abre o painel lateral na aba Letras.
    OpenLyrics,
    /// Pedido do chat levado ao topo da fila do Nightbot (id do pedido).
    NightbotPromote(String),
    /// Pula o pedido (índice na fila do app) e tira a música do pool comunitário.
    NightbotSkipUnpool(usize),
    /// "Salvar fila como playlist" (aba A seguir).
    SaveQueueAsPlaylist,
    /// Voto numa faixa de playlist colaborativa (`item_id` da linha; `up` = apoiar).
    Vote { item_id: String, up: bool },
    /// Período da aba Estatísticas.
    StatsPeriod(StatsPeriod),
    /// "Cancelar lote" na aba Downloads.
    CancelOfflineBatch,
    /// Aviso discreto de versão nova (barra superior): abre a página de releases.
    OpenAppUpdate,
    // ---- v1.6 ----
    /// Tela imersiva Tocando agora (F, botão da barra do player): `None` alterna.
    NowPlaying(Option<bool>),
    /// Paleta de comandos (Ctrl+K).
    OpenCommandPalette,
    /// Controle do player vindo da paleta.
    Player(PlayerControl),
    /// Velocidade de reprodução (0,5×–2,0×; vale até mudar, não é salva).
    SetSpeed(f32),
    /// Saída de áudio (vazio = padrão do sistema): salva como nas Configurações.
    SetOutputDevice(String),
    /// Preset do equalizador (`None` desliga o equalizador).
    SetEqPreset(Option<crate::audio::eq::EqPreset>),
    /// Tema escolhido (id do preset ou `file:<nome>`).
    SetTheme(String),
    /// "Seguir tema do Windows".
    FollowSystemTheme(bool),
    /// Liga/desliga o visualizador de áudio.
    ToggleVisualizer,
    /// Ajuste da sincronia da letra da faixa atual (ms somados; 0 = zerar).
    LyricsOffset(i32),
    /// "Abrir arquivos do PC…" (diálogo; toca na hora).
    OpenLocalFiles,
    /// Arquivos/pastas soltos na janela (entram na fila; tocam se o player estiver parado).
    AddLocalFiles(Vec<std::path::PathBuf>),
    /// Mostra o arquivo de uma faixa local no Explorador.
    RevealLocal(String),
    /// "Retomar" do aviso de faixa longa: vai até onde parou.
    ResumeLong,
    /// Fecha o aviso de retomada (continua do ponto atual).
    DismissResume,
    // ---- v1.7 ----
    /// "Pular e bloquear" (tela Song Request): bloqueia a música (`artist` = false)
    /// ou o artista/canal dela, e pula/remove o pedido (índice na fila do app).
    NightbotBlock { index: usize, artist: bool },
    /// "Importar lista de músicas" (texto/CSV → playlist nova na conta).
    OpenImportList,
    /// Exporta uma playlist fixada (`None` = todas as baixadas) para uma pasta escolhida.
    ExportOffline { playlist_id: Option<String>, title: String },
    // ---- v2.0 ----
    /// "Modo Falar": abaixa a música para a % das Configurações (alterna).
    ToggleDuck,
    /// "Desfazer" depois de um clique substituir a fila (aviso, Ctrl+Z, paleta).
    UndoQueue,
    /// Inspetor de áudio ("Stats for Nerds"): abre/fecha o painel técnico.
    ToggleAudioInspector,
    /// Saída mono (alterna) e balanço (% −100…100), salvos como nas Configurações.
    ToggleMono,
    SetBalance(i8),
    /// Exporta a fila atual (A seguir) para M3U8/CSV/TXT.
    ExportQueue,
    /// Liga/desliga "Preservar o tom ao mudar a velocidade" (salvo).
    TogglePreservePitch,
    // ---- v2.1.0 ----
    /// Romanização e tradução sob cada verso (salvas).
    LyricsRomaji(bool),
    LyricsTranslation(bool),
    /// Estilo da letra (salvo).
    LyricsStyle(LyricsStyle),
    /// Letra maior (+1) ou menor (−1), um degrau da escala de fontes (salvo).
    LyricsZoom(i8),
    /// Tocando agora: mostra o vídeo da faixa no lugar da capa, ou volta à capa.
    ShowVideo(bool),
    /// Vídeo em tela cheia: `None` alterna.
    VideoFull(Option<bool>),
}

impl Action {
    pub fn add_to_playlist(t: &Track) -> Action {
        Action::OpenAddToPlaylist { label: format!("{} — {}", t.title, t.artist), video_ids: vec![t.video_id.clone()] }
    }
}
