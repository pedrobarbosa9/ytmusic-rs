//! Modelos de domínio, independentes do formato JSON do InnerTube.

use std::time::Duration;

use serde::{Deserialize, Serialize};

pub const YTM_WEB: &str = "https://music.youtube.com";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ItemKind {
    Song,
    Video,
    Album,
    Playlist,
    Artist,
    /// Mix/rádio (watchPlaylistEndpoint).
    Radio,
    Podcast,
    Episode,
    /// Botão de humor/gênero/atalho (`musicNavigationButtonRenderer`).
    Category,
    Unknown,
}

/// Destino de navegação (`browseEndpoint`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct BrowseTarget {
    pub browse_id: String,
    pub params: Option<String>,
}

impl BrowseTarget {
    pub fn new(id: impl Into<String>) -> Self {
        Self { browse_id: id.into(), params: None }
    }
    pub fn with_params(id: impl Into<String>, params: Option<String>) -> Self {
        Self { browse_id: id.into(), params }
    }
}

/// Destino de reprodução (botão "play" sobre a miniatura).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PlayTarget {
    pub video_id: Option<String>,
    pub playlist_id: Option<String>,
    pub params: Option<String>,
}

impl PlayTarget {
    pub fn is_some(&self) -> bool {
        self.video_id.is_some() || self.playlist_id.is_some()
    }
}

/// Item genérico de carrossel/lista/grade.
#[derive(Debug, Clone)]
pub struct MediaItem {
    pub title: String,
    pub subtitle: String,
    /// Artistas extraídos dos `runs` com página de artista (pode estar vazio).
    pub artists: String,
    pub thumbnail: Option<String>,
    pub kind: ItemKind,
    pub video_id: Option<String>,
    pub browse: Option<BrowseTarget>,
    pub play: Option<PlayTarget>,
    pub explicit: bool,
    /// Cor da faixa lateral (botões de humor/gênero), ARGB.
    pub color: Option<u32>,
    /// Artistas com página (para "Ir para o artista").
    pub artist_refs: Vec<ArtistRef>,
    /// Álbum da música (`MPREb_…`), quando o subtítulo traz o link.
    pub album_id: Option<String>,
    /// Avaliação na conta informada pela linha (`likeButtonRenderer` ou o item
    /// "Adicionar às músicas que gostei" do menu); `None` = desconhecida/visitante.
    pub like: Option<LikeStatus>,
}

/// Artista citado num item/faixa; `id` = `browseId` do canal (`UC…`), se houver.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ArtistRef {
    pub name: String,
    pub id: Option<String>,
}

/// Link público de uma música.
pub fn watch_url(video_id: &str) -> String {
    format!("{YTM_WEB}/watch?v={video_id}")
}

/// Link público de uma página (`VL…` = playlist, `MPREb_…` = álbum, `UC…` = artista).
pub fn browse_url(browse_id: &str) -> String {
    if let Some(list) = browse_id.strip_prefix("VL") {
        format!("{YTM_WEB}/playlist?list={list}")
    } else if browse_id.starts_with("UC") {
        format!("{YTM_WEB}/channel/{browse_id}")
    } else {
        format!("{YTM_WEB}/browse/{browse_id}")
    }
}

impl MediaItem {
    pub fn is_playable(&self) -> bool {
        self.video_id.is_some() || self.play.as_ref().is_some_and(PlayTarget::is_some)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SectionLayout {
    /// Carrossel de cards quadrados.
    Carousel,
    /// Grade de linhas (ex.: "Escolhas rápidas", "Top músicas").
    List,
    /// Grade que quebra linha (biblioteca, gêneros).
    Grid,
}

#[derive(Debug, Clone)]
pub struct Section {
    pub title: String,
    pub strapline: Option<String>,
    pub layout: SectionLayout,
    pub items: Vec<MediaItem>,
    /// "Ver tudo"/"Mais".
    pub more: Option<BrowseTarget>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Continuation {
    /// Formato clássico: `?ctoken=..&continuation=..&type=next`.
    Legacy(String),
    /// Formato 2025: corpo `{"continuation": token}`.
    Command(String),
}

/// Chip de filtro (humor na Início, tipo de resultado na busca, ordenação).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chip {
    pub label: String,
    pub params: Option<String>,
    pub selected: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageKind {
    Feed,
    Artist,
    Album,
    Playlist,
}

/// Cabeçalho de páginas de artista/álbum/playlist.
#[derive(Debug, Clone, Default)]
pub struct PageHeader {
    pub title: String,
    pub subtitle: String,
    pub second_subtitle: String,
    pub description: Option<String>,
    pub thumbnail: Option<String>,
    /// Artista/dono (com link quando houver).
    pub strapline: Option<String>,
    pub strapline_target: Option<BrowseTarget>,
    pub play: Option<PlayTarget>,
    pub shuffle: Option<PlayTarget>,
    pub radio: Option<PlayTarget>,
    /// Id usado para salvar/remover da biblioteca (`like/like` com playlistId).
    pub library_playlist_id: Option<String>,
    pub in_library: Option<bool>,
    /// Playlist editável pelo usuário logado.
    pub owned: bool,
    pub channel_id: Option<String>,
    pub subscribed: Option<bool>,
    pub subscribers: Option<String>,
    /// Playlist colaborativa (outras pessoas adicionam faixas).
    pub collaborative: bool,
    /// Avatares de colaboradores no cabeçalho (o YouTube mostra até 4 e "…").
    pub collaborators: usize,
    /// v2.1.0: lista gerada pelo YouTube ("Mais" de Top músicas/Vídeos do artista):
    /// o site não oferece "Salvar na biblioteca" para ela.
    pub generated: bool,
}

/// Página navegável (feed, artista, álbum, playlist, categoria, biblioteca).
#[derive(Debug, Clone)]
pub struct Page {
    pub kind: PageKind,
    pub title: Option<String>,
    pub header: Option<PageHeader>,
    pub chips: Vec<Chip>,
    pub sections: Vec<Section>,
    pub tracks: Vec<Track>,
    pub continuation: Option<Continuation>,
    /// Paginação da lista de faixas (playlists grandes).
    pub tracks_continuation: Option<Continuation>,
}

impl Page {
    pub fn empty(kind: PageKind) -> Self {
        Self {
            kind,
            title: None,
            header: None,
            chips: Vec::new(),
            sections: Vec::new(),
            tracks: Vec::new(),
            continuation: None,
            tracks_continuation: None,
        }
    }
}

/// Mais conteúdo de uma página (seções e/ou faixas).
#[derive(Debug, Clone, Default)]
pub struct PageChunk {
    pub sections: Vec<Section>,
    pub tracks: Vec<Track>,
    pub items: Vec<MediaItem>,
    pub continuation: Option<Continuation>,
}

/// Card "Melhor resultado" da busca.
#[derive(Debug, Clone)]
pub struct TopResult {
    pub item: MediaItem,
    pub extra: Vec<MediaItem>,
}

#[derive(Debug, Clone, Default)]
pub struct SearchResults {
    pub chips: Vec<Chip>,
    pub top: Option<TopResult>,
    pub items: Vec<MediaItem>,
    pub continuation: Option<Continuation>,
}

#[derive(Debug, Clone, Default)]
pub struct Suggestions {
    pub queries: Vec<String>,
    pub items: Vec<MediaItem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Track {
    pub video_id: String,
    pub title: String,
    pub artist: String,
    pub album: Option<String>,
    pub duration: Option<Duration>,
    pub thumbnail: Option<String>,
    /// Id da entrada na playlist (necessário para removê-la).
    pub set_video_id: Option<String>,
    /// Videoclipe (OMV/UGC) em vez de faixa de áudio (ATV).
    pub is_video: bool,
    /// Versão vinculada (Música ↔ Vídeo) informada pelo `next`.
    pub counterpart: Option<Box<Counterpart>>,
    /// Artistas com link (o `artist` acima é o texto exibido).
    pub artists: Vec<ArtistRef>,
    /// `browseId` do álbum (`MPREb_…`).
    pub album_id: Option<String>,
    /// Pedido do chat (Nightbot Song Request): quem pediu e o id na fila de lá.
    pub request: Option<SongRequest>,
    /// Playlist colaborativa: quem adicionou a faixa (nome exibido pelo YouTube Music).
    pub added_by: Option<String>,
    /// Avaliação na conta vinda da linha da lista (nunca gravada: fica velha).
    #[serde(skip)]
    pub like: Option<LikeStatus>,
    /// Playlist colaborativa: votos da faixa (tokens do `feedback`; nunca gravados).
    #[serde(skip)]
    pub vote: Option<Box<Vote>>,
    /// v1.6: arquivo de áudio do PC (MP3/FLAC/M4A/OGG/Opus/WAV) aberto ou
    /// arrastado para o app. O `video_id` vira `local:<hash>` (nunca um id do
    /// YouTube: like, playlist, download e pré-resolução recusam).
    pub local_path: Option<String>,
}

/// Meu voto numa faixa de playlist colaborativa.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VoteStatus {
    #[default]
    None,
    Up,
    Down,
}

/// Votação de uma faixa (`engagementBar…votingViewModel`): placar e os quatro
/// `feedbackToken`s (apoiar, desfazer apoio, reprovar, desfazer reprovação).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Vote {
    /// `itemId` da entrada (identifica a linha entre recargas).
    pub item_id: String,
    pub votes: i64,
    pub status: VoteStatus,
    pub up: String,
    pub up_undo: String,
    pub down: String,
    pub down_undo: String,
}

impl Vote {
    /// Clique em apoiar (`up = true`) ou reprovar: (token a enviar, novo estado, novo placar).
    pub fn click(&self, up: bool) -> (&str, VoteStatus, i64) {
        use VoteStatus::*;
        let base = self.votes
            - match self.status {
                Up => 1,
                Down => -1,
                None => 0,
            };
        match (up, self.status) {
            (true, Up) => (&self.up_undo, None, base),
            (true, _) => (&self.up, Up, base + 1),
            (false, Down) => (&self.down_undo, None, base),
            (false, _) => (&self.down, Down, base - 1),
        }
    }
}

/// Origem de uma faixa vinda do Nightbot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum RequestSource {
    /// `_currentSong` do Nightbot (avança com `queue/skip`).
    Current,
    /// Item da fila (sai com `DELETE queue/:id`).
    #[default]
    Queue,
    /// Playlist reserva (nada a remover lá).
    Playlist,
    /// Pool comunitário: pedido antigo que tocou até o fim, sorteado com a fila vazia
    /// (nada a remover no Nightbot; `user` = quem pediu da última vez).
    Pool,
}

/// Pedido de música do chat (Nightbot).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SongRequest {
    /// `_id` do item no Nightbot.
    pub id: String,
    /// `user.displayName` de quem pediu (`None` = playlist reserva).
    pub user: Option<String>,
    pub source: RequestSource,
}

impl SongRequest {
    /// "Pedido por @fulano" (nada para a playlist reserva); do pool comunitário,
    /// "Pool Nightbot • Pedido antes por @fulano".
    pub fn label(&self) -> Option<String> {
        let user = self.user.as_deref().filter(|u| !u.is_empty());
        match (self.source, user) {
            (RequestSource::Pool, Some(u)) => Some(format!("{POOL_LABEL}  •  Pedido antes por @{u}")),
            (RequestSource::Pool, None) => Some(POOL_LABEL.to_owned()),
            (_, u) => u.map(|u| format!("Pedido por @{u}")),
        }
    }
}

/// Selo das faixas sorteadas do pool comunitário.
pub const POOL_LABEL: &str = "Pool Nightbot";

/// v1.7: o que a blacklist do Song Request bloqueia (tabela `nightbot_blacklist`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BlockKind {
    /// Uma música (videoId).
    Video,
    /// Um canal/artista (nome normalizado por [`artist_key`]).
    Artist,
}

impl BlockKind {
    pub fn key(self) -> &'static str {
        match self {
            BlockKind::Video => "video",
            BlockKind::Artist => "artist",
        }
    }

    pub fn from_key(s: &str) -> Option<Self> {
        match s {
            "video" => Some(BlockKind::Video),
            "artist" => Some(BlockKind::Artist),
            _ => None,
        }
    }
}

/// Item da blacklist: `value` = videoId ou nome normalizado; `label` = o que a tela mostra.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockEntry {
    pub kind: BlockKind,
    pub value: String,
    pub label: String,
    /// Carimbo do `Store` (ms).
    pub added_at: i64,
}

/// Nome de canal/artista comparável: minúsculas, espaços únicos, sem " - Topic"
/// e sem o sufixo "VEVO" (o mesmo canal aparece assim nos pedidos do Nightbot).
pub fn artist_key(name: &str) -> String {
    let mut s: String = name.chars().filter(|c| !c.is_control()).collect::<String>().to_lowercase();
    s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    for suffix in [" - topic", " – topic", "vevo"] {
        if let Some(rest) = s.strip_suffix(suffix) {
            s = rest.trim_end().to_owned();
        }
    }
    s.chars().take(120).collect()
}

/// Pedido do chat que tocou até o fim (tabela `nightbot_request_pool`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PoolEntry {
    pub video_id: String,
    pub title: String,
    pub artist: String,
    pub duration: Option<Duration>,
    /// Quem pediu (a última vez que tocou inteira).
    pub requested_by: Option<String>,
    /// Carimbo (ms desde a época Unix) da última conclusão.
    pub added_at: i64,
}

impl PoolEntry {
    /// Faixa tocável com o selo do pool (`seq` deixa o id do pedido único por sorteio).
    pub fn to_track(&self, seq: u64) -> Track {
        Track {
            video_id: self.video_id.clone(),
            title: self.title.clone(),
            artist: self.artist.clone(),
            duration: self.duration,
            thumbnail: Some(format!("https://i.ytimg.com/vi/{}/hqdefault.jpg", self.video_id)),
            is_video: true,
            request: Some(SongRequest {
                id: format!("pool.{}.{seq}", self.video_id),
                user: self.requested_by.clone(),
                source: RequestSource::Pool,
            }),
            ..Default::default()
        }
    }
}

/// Prefixo do `video_id` sintético das faixas locais (v1.6).
pub const LOCAL_ID_PREFIX: &str = "local:";

impl Track {
    /// Faixa de um arquivo do PC (não existe no YouTube Music).
    pub fn is_local(&self) -> bool {
        self.local_path.is_some() || self.video_id.starts_with(LOCAL_ID_PREFIX)
    }

    /// Linha do `now_playing.txt`/overlays: "Música - Artista (Pedido por @usuario)".
    pub fn now_playing_line(&self) -> String {
        let mut s = if self.artist.trim().is_empty() { self.title.clone() } else { format!("{} - {}", self.title, self.artist) };
        if let Some(by) = self.request.as_ref().and_then(SongRequest::label) {
            s.push_str(&format!(" ({by})"));
        }
        s
    }

    pub fn from_item(item: &MediaItem) -> Option<Track> {
        let video_id = item.video_id.clone().or_else(|| item.play.as_ref().and_then(|p| p.video_id.clone()))?;
        let artist = if item.artists.is_empty() { item.subtitle.clone() } else { item.artists.clone() };
        Some(Track {
            video_id,
            title: item.title.clone(),
            artist,
            thumbnail: item.thumbnail.clone(),
            is_video: item.kind == ItemKind::Video,
            artists: item.artist_refs.clone(),
            album_id: item.album_id.clone(),
            like: item.like,
            ..Default::default()
        })
    }

    /// Link no YouTube Music (vazio para arquivos do PC).
    pub fn link(&self) -> String {
        if self.is_local() {
            return String::new();
        }
        watch_url(&self.video_id)
    }

    /// Artistas com página própria (os sem `id` caem para a busca).
    pub fn linked_artists(&self) -> Vec<ArtistRef> {
        if !self.artists.is_empty() {
            return self.artists.clone();
        }
        self.artist
            .split(", ")
            .filter(|n| !n.trim().is_empty())
            .map(|n| ArtistRef { name: n.trim().to_owned(), id: None })
            .collect()
    }

    /// Troca esta faixa pela versão vinculada, mantendo o caminho de volta.
    pub fn swapped(&self) -> Option<Track> {
        let cp = self.counterpart.as_ref()?;
        let mut back = self.clone();
        back.counterpart = None;
        let mut other = cp.track.clone();
        // Pedido do Nightbot continua o mesmo pedido na outra versão (Música ↔ Vídeo).
        other.request = self.request.clone();
        other.counterpart = Some(Box::new(Counterpart {
            track: back,
            segments: cp.segments.iter().map(Segment::inverted).collect(),
        }));
        Some(other)
    }
}

/// Trecho equivalente entre a faixa e a versão vinculada (`segmentMap`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Segment {
    pub primary_ms: u64,
    pub counterpart_ms: u64,
    pub duration_ms: u64,
}

impl Segment {
    fn inverted(&self) -> Segment {
        Segment { primary_ms: self.counterpart_ms, counterpart_ms: self.primary_ms, duration_ms: self.duration_ms }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Counterpart {
    pub track: Track,
    pub segments: Vec<Segment>,
}

impl Counterpart {
    /// Posição equivalente na versão vinculada (continuidade ao alternar).
    /// Fora dos trechos mapeados, usa o trecho mais próximo. v2.1.5: a outra versão pode ser
    /// bem mais curta: passado do fim dela, o início (buscar além do fim pularia a faixa).
    pub fn map_position(&self, pos_ms: u64) -> u64 {
        let at = self.map_unbounded(pos_ms);
        if self.track.duration.is_some_and(|d| at >= d.as_millis() as u64) { 0 } else { at }
    }

    fn map_unbounded(&self, pos_ms: u64) -> u64 {
        // Saturante: os trechos vêm do servidor (valores hostis não estouram).
        let inside =
            self.segments.iter().find(|s| pos_ms >= s.primary_ms && pos_ms < s.primary_ms.saturating_add(s.duration_ms));
        match inside {
            Some(s) => s.counterpart_ms.saturating_add(pos_ms - s.primary_ms),
            None => match self.segments.iter().min_by_key(|s| s.primary_ms.abs_diff(pos_ms)) {
                Some(s) if pos_ms < s.primary_ms => s.counterpart_ms,
                Some(s) => s.counterpart_ms.saturating_add(s.duration_ms),
                None => pos_ms,
            },
        }
    }
}

/// Chip de refinamento da fila ("Tudo", "Descobrir", "Em alta"...).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueChip {
    pub label: String,
    pub target: PlayTarget,
    pub selected: bool,
}

/// Resposta do `next` para a fila "A seguir".
#[derive(Debug, Clone, Default)]
pub struct WatchQueue {
    pub tracks: Vec<Track>,
    pub chips: Vec<QueueChip>,
    /// `nextRadioContinuationData`: mais faixas do rádio/mix (fila infinita) —
    /// recomendação, só com a reprodução automática.
    pub continuation: Option<String>,
    /// `nextContinuationData`: o resto da própria playlist/álbum (v1.4.1) — parte
    /// do que o usuário mandou tocar, entra com ou sem reprodução automática.
    pub list_continuation: Option<String>,
    /// Mix automático oferecido ao fim de álbuns/playlists (`automixPreviewVideoRenderer`).
    pub automix: Option<PlayTarget>,
    pub playlist_id: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LikeStatus {
    Like,
    Dislike,
    Indifferent,
}

impl LikeStatus {
    pub fn from_api(s: &str) -> Option<Self> {
        match s {
            "LIKE" => Some(Self::Like),
            "DISLIKE" => Some(Self::Dislike),
            "INDIFFERENT" => Some(Self::Indifferent),
            _ => None,
        }
    }
}

/// Dados da faixa atual vindos do `next`: abas e avaliação na conta.
#[derive(Debug, Clone, Default)]
pub struct WatchInfo {
    pub lyrics_id: Option<String>,
    pub related_id: Option<String>,
    pub like_status: Option<LikeStatus>,
    pub counterpart: Option<Box<Counterpart>>,
    /// v2.1.5: `None` = a resposta não disse.
    pub media: Option<Media>,
}

/// v2.1.5: o que a faixa é, segundo o próprio YouTube Music (`musicVideoType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Media {
    /// `ATV`: faixa do catálogo; o "vídeo" dela é a capa parada.
    Song,
    /// Clipe, envio de fã, show, podcast…: tem imagem própria.
    Video,
    /// Música enviada pelo usuário à própria biblioteca (só áudio, fora do catálogo).
    Upload,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LyricLine {
    pub start_ms: Option<u64>,
    pub text: String,
}

/// v2.1.0: palavra/sílaba com tempo próprio (LRC estendido, `<mm:ss.xx>`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LyricWord {
    pub start_ms: u64,
    /// Byte do verso em que ela começa (sempre um limite de caractere).
    pub at: u32,
}

/// v2.1.0: versões que acompanham os versos (romanização e tradução). Cada vetor
/// tem uma entrada por verso, ou está vazio; texto vazio = nada a mostrar naquele verso.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LyricsAlt {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub roman: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub trans: Vec<String>,
}

impl LyricsAlt {
    pub fn is_empty(&self) -> bool {
        self.roman.is_empty() && self.trans.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lyrics {
    pub lines: Vec<LyricLine>,
    /// Todas as linhas têm tempo (rolagem e clique para pular).
    pub synced: bool,
    pub source: String,
    /// v2.1.0: tempos por palavra de cada verso (vazio = a fonte só tem o do verso).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub words: Vec<Vec<LyricWord>>,
    /// v2.1.0: romanização/tradução que vieram na própria fonte.
    #[serde(default, skip_serializing_if = "LyricsAlt::is_empty")]
    pub embedded: LyricsAlt,
    /// v2.1.5: os tempos são os da faixa do álbum, e o que toca é um clipe com outra duração
    /// (`api::lyrics::for_clip`): a letra pode sair do lugar. Nunca gravado.
    #[serde(skip)]
    pub shifted: bool,
}

impl Lyrics {
    pub fn new(lines: Vec<LyricLine>, source: impl Into<String>) -> Self {
        let synced = !lines.is_empty() && lines.iter().all(|l| l.start_ms.is_some());
        Self { lines, synced, source: source.into(), words: Vec::new(), embedded: LyricsAlt::default(), shifted: false }
    }

    /// v2.1.0: até onde o verso `i` foi cantado em `pos_ms` (posição já com o ajuste
    /// de sincronia): `(byte em que a parte cantada termina, byte em que a palavra
    /// atual termina, fração da palavra atual)`. `None` = a fonte não tem tempo por palavra.
    pub fn sung(&self, i: usize, pos_ms: u64) -> Option<(usize, usize, f32)> {
        let words = self.words.get(i).filter(|w| !w.is_empty())?;
        let len = self.lines.get(i)?.text.len();
        let at = |k: usize| words.get(k).map_or(len, |w| (w.at as usize).min(len));
        let k = words.partition_point(|w| w.start_ms <= pos_ms);
        let Some(cur) = k.checked_sub(1) else { return Some((0, at(0), 0.0)) };
        let start = words[cur].start_ms;
        // Última palavra: até o próximo verso, no máximo 1,5 s (uma nota longa não
        // deixa o preenchimento parado no fim de um verso antes de uma pausa).
        let end = words.get(k).map(|w| w.start_ms).unwrap_or_else(|| {
            let next = self.lines.get(i + 1).and_then(|l| l.start_ms).unwrap_or(u64::MAX);
            next.min(start.saturating_add(1_500))
        });
        let frac = if end > start { ((pos_ms - start) as f32 / (end - start) as f32).clamp(0.0, 1.0) } else { 1.0 };
        Some((at(cur), at(k), frac))
    }

    /// v2.1.3: quanto do verso `i` já foi cantado em `pos_ms` (0..1) numa letra com tempo só
    /// por verso. É uma estimativa: o canto ocupa no máximo o tempo que um verso deste tamanho
    /// leva (uma pausa longa depois dele não deixa o preenchimento se arrastando).
    pub fn line_progress(&self, i: usize, pos_ms: u64) -> f32 {
        let Some((start, text)) = self.lines.get(i).and_then(|l| Some((l.start_ms?, &l.text))) else { return 1.0 };
        let letters: u64 = text.chars().filter(|c| !c.is_whitespace()).map(|c| if c.is_ascii() || c.is_alphabetic() && (c as u32) < 0x1100 { 110 } else { 230 }).sum();
        let sung = (letters + 700).clamp(1_200, 9_000);
        let gap = self.lines[i + 1..].iter().find_map(|l| l.start_ms).map_or(u64::MAX, |n| n.saturating_sub(start));
        // Termina um pouco antes do verso seguinte entrar.
        let len = sung.min(gap.saturating_sub(gap.min(4_000) / 12)).max(1);
        (pos_ms.saturating_sub(start) as f32 / len as f32).clamp(0.0, 1.0)
    }

    /// Índice do verso ativo em `pos_ms` (letras sincronizadas).
    pub fn active_line(&self, pos_ms: u64) -> Option<usize> {
        if !self.synced {
            return None;
        }
        let n = self.lines.partition_point(|l| l.start_ms.unwrap_or(0) <= pos_ms);
        n.checked_sub(1)
    }

    /// v1.6: verso ativo com o ajuste de sincronia da faixa (`offset_ms` > 0
    /// atrasa a letra: o verso entra `offset_ms` depois do tempo do LRC).
    pub fn active_line_at(&self, pos_ms: u64, offset_ms: i32) -> Option<usize> {
        let shifted = pos_ms as i64 - offset_ms as i64;
        if shifted < 0 {
            return None;
        }
        self.active_line(shifted as u64)
    }

    /// Onde o player deve ir ao clicar no verso `i` (tempo do LRC + ajuste).
    pub fn seek_target(&self, i: usize, offset_ms: i32) -> Option<Duration> {
        let ms = self.lines.get(i)?.start_ms? as i64 + offset_ms as i64;
        Some(Duration::from_millis(ms.max(0) as u64))
    }
}

/// v2.1.0: estilo da letra na tela Tocando agora (nomes próprios, como no pedido).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LyricsStyle {
    /// Verso atual em destaque, os outros num tom só, sem enfeite.
    #[default]
    Classic,
    /// À esquerda; o verso atual cresce e os distantes somem aos poucos.
    AppleMusic,
    /// Halo de luz largo em volta do verso atual.
    LyricGlow,
    /// O verso "queima" em degradê e vira brasa depois de cantado.
    Burn,
    /// Só a opacidade muda: o verso se acende conforme é cantado, o que falta fica recuado.
    OpacityKaraoke,
    /// Foco no verso atual, nítido e maior; o resto recua com a distância.
    Spotlight,
}

impl LyricsStyle {
    pub const ALL: [LyricsStyle; 6] = [
        LyricsStyle::Classic,
        LyricsStyle::AppleMusic,
        LyricsStyle::LyricGlow,
        LyricsStyle::Burn,
        LyricsStyle::OpacityKaraoke,
        LyricsStyle::Spotlight,
    ];

    pub fn key(self) -> &'static str {
        match self {
            LyricsStyle::Classic => "classic",
            LyricsStyle::AppleMusic => "apple",
            LyricsStyle::LyricGlow => "glow",
            LyricsStyle::Burn => "burn",
            LyricsStyle::OpacityKaraoke => "opacity",
            LyricsStyle::Spotlight => "spotlight",
        }
    }

    pub fn from_key(s: &str) -> Self {
        Self::ALL.into_iter().find(|v| v.key() == s).unwrap_or_default()
    }

    pub fn label(self) -> &'static str {
        match self {
            LyricsStyle::Classic => "Classic",
            LyricsStyle::AppleMusic => "Apple Music",
            LyricsStyle::LyricGlow => "Lyric Glow",
            LyricsStyle::Burn => "Burn",
            LyricsStyle::OpacityKaraoke => "Opacity Karaoke",
            LyricsStyle::Spotlight => "Spotlight",
        }
    }

    /// v2.1.3: o verso atual se preenche ao longo da linha também quando a letra só tem tempo
    /// por verso ([`Lyrics::line_progress`]).
    pub fn fills_line(self) -> bool {
        matches!(self, LyricsStyle::OpacityKaraoke | LyricsStyle::Burn)
    }

    /// O que o estilo faz (dica do seletor).
    pub fn describe(self) -> &'static str {
        match self {
            LyricsStyle::Classic => "Só o verso atual em destaque, sem enfeites",
            LyricsStyle::AppleMusic => "À esquerda: o verso atual cresce e os distantes recuam aos poucos",
            LyricsStyle::LyricGlow => "Um halo de luz no verso atual; os já cantados se apagam",
            LyricsStyle::Burn => "O verso queima conforme é cantado e vira brasa",
            LyricsStyle::OpacityKaraoke => "O verso se acende conforme é cantado; o que falta fica recuado",
            LyricsStyle::Spotlight => "Foco no verso atual, maior e nítido; o resto recua com a distância",
        }
    }
}

/// v2.1.0: idiomas da tradução da letra (código do provedor, nome). O 1º é o padrão.
pub const LYRICS_LANGS: [(&str, &str); 8] = [
    ("pt", "Português"),
    ("en", "Inglês"),
    ("es", "Espanhol"),
    ("fr", "Francês"),
    ("de", "Alemão"),
    ("it", "Italiano"),
    ("ja", "Japonês"),
    ("ko", "Coreano"),
];

/// Idioma salvo, só se estiver em [`LYRICS_LANGS`] (senão, o padrão).
pub fn clean_lyrics_lang(s: &str) -> String {
    LYRICS_LANGS.iter().find(|(c, _)| *c == s).unwrap_or(&LYRICS_LANGS[0]).0.to_owned()
}

/// Degraus do tamanho da letra para menos e para mais ([`Settings::lyrics_zoom`]).
pub const MAX_LYRICS_ZOOM: i8 = 2;

/// v2.1.0: qualidade máxima do modo vídeo.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VideoQuality {
    /// Pela altura da área do vídeo na tela.
    #[default]
    Auto,
    P480,
    P720,
    P1080,
}

impl VideoQuality {
    pub const ALL: [VideoQuality; 4] = [VideoQuality::Auto, VideoQuality::P480, VideoQuality::P720, VideoQuality::P1080];

    pub fn key(self) -> &'static str {
        match self {
            VideoQuality::Auto => "auto",
            VideoQuality::P480 => "480",
            VideoQuality::P720 => "720",
            VideoQuality::P1080 => "1080",
        }
    }

    pub fn from_key(s: &str) -> Self {
        Self::ALL.into_iter().find(|v| v.key() == s).unwrap_or_default()
    }

    pub fn label(self) -> &'static str {
        match self {
            VideoQuality::Auto => "Auto (pelo tamanho na tela)",
            VideoQuality::P480 => "480p",
            VideoQuality::P720 => "720p",
            VideoQuality::P1080 => "1080p",
        }
    }

    /// Altura máxima para uma área de `shown_px` pixels físicos de altura.
    pub fn max_height(self, shown_px: u32) -> u32 {
        match self {
            VideoQuality::Auto if shown_px <= 500 => 480,
            VideoQuality::Auto if shown_px <= 800 => 720,
            VideoQuality::Auto => 1080,
            VideoQuality::P480 => 480,
            VideoQuality::P720 => 720,
            VideoQuality::P1080 => 1080,
        }
    }
}

/// Passo dos botões de sincronia da letra (−0,5 s / +0,5 s).
pub const LYRICS_OFFSET_STEP_MS: i32 = 500;
/// v2.1.5: passo largo, para a letra com os tempos de outra versão ([`Lyrics::shifted`]).
pub const LYRICS_OFFSET_JUMP_MS: i32 = 5_000;
/// Ajuste máximo da sincronia (±2 min: o teto de diferença de um clipe, v2.1.5; antes ±30 s).
pub const MAX_LYRICS_OFFSET_MS: i32 = 120_000;

/// Ajuste limitado a ±[`MAX_LYRICS_OFFSET_MS`].
pub fn clamp_lyrics_offset(ms: i64) -> i32 {
    ms.clamp(-(MAX_LYRICS_OFFSET_MS as i64), MAX_LYRICS_OFFSET_MS as i64) as i32
}

/// "+0,5 s" / "−1,0 s" / "0,0 s" (vírgula decimal, sinal tipográfico).
pub fn lyrics_offset_label(ms: i32) -> String {
    let abs = ms.unsigned_abs();
    let txt = format!("{},{} s", abs / 1000, (abs % 1000) / 100);
    match ms.signum() {
        1 => format!("+{txt}"),
        -1 => format!("−{txt}"),
        _ => txt,
    }
}

/// Velocidades do seletor (v1.6). O passo do reamostrador muda junto, então o
/// tom acompanha a velocidade (como numa fita).
pub const PLAYBACK_SPEEDS: [f32; 7] = [0.5, 0.75, 1.0, 1.25, 1.5, 1.75, 2.0];
pub const MIN_SPEED: f32 = 0.5;
pub const MAX_SPEED: f32 = 2.0;

/// Velocidade válida (fora da faixa = limitada; NaN = 1,0×), em passos de 0,05.
pub fn clamp_speed(v: f32) -> f32 {
    if !v.is_finite() {
        return 1.0;
    }
    (v.clamp(MIN_SPEED, MAX_SPEED) * 20.0).round() / 20.0
}

/// "1,25×" / "2×" / "0,5×".
pub fn speed_label(v: f32) -> String {
    let s = format!("{:.2}", clamp_speed(v));
    let s = s.trim_end_matches('0').trim_end_matches('.');
    format!("{}×", s.replace('.', ","))
}

/// v1.6: faixas acima disto (sets, lives, podcasts) lembram onde pararam.
pub const LONG_TRACK: Duration = Duration::from_secs(20 * 60);
/// Só lembra depois de 1 min tocado e se faltar mais de 1 min para o fim.
pub const RESUME_MIN_POS: Duration = Duration::from_secs(60);
pub const RESUME_END_MARGIN: Duration = Duration::from_secs(60);

/// Posição a lembrar para retomar depois (pura): `None` = não vale gravar.
pub fn resume_point(position: Duration, duration: Option<Duration>) -> Option<Duration> {
    let d = duration?;
    (d > LONG_TRACK && position >= RESUME_MIN_POS && position + RESUME_END_MARGIN < d).then_some(position)
}

/// A faixa longa chegou ao fim (no último minuto): a posição lembrada sai.
/// No começo (antes de [`RESUME_MIN_POS`]) nada muda: quem ignorou o "Retomar"
/// e ouviu 30 s não perde o ponto antigo.
pub fn resume_finished(position: Duration, duration: Option<Duration>) -> bool {
    duration.is_some_and(|d| d > LONG_TRACK && position + RESUME_END_MARGIN >= d)
}

/// Aba "Relacionados" do `next`.
#[derive(Debug, Clone, Default)]
pub struct Related {
    pub sections: Vec<Section>,
    /// "Sobre o artista": (título, texto).
    pub about: Option<(String, String)>,
}

/// Metadados do endpoint `player`: normalização e telemetria de reprodução.
#[derive(Debug, Clone, Default)]
pub struct PlayerMeta {
    /// Volume integrado da faixa (LUFS), base da normalização.
    pub loudness_lufs: Option<f32>,
    pub playback_url: Option<String>,
    pub watchtime_url: Option<String>,
}

/// Qualidade de áudio (Alta/Média em AAC/M4A; Economia em Opus/WebM com o recurso `opus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub enum AudioQuality {
    /// 256 kbps (itag 141, contas Premium) com fallback para 128 kbps.
    High,
    /// 128 kbps AAC-LC (itag 140).
    #[default]
    Medium,
    /// Opus 250/249 (recurso `opus`); sem ele, menor AAC-LC disponível
    /// (HE-AAC/itag 139 evitado: o symphonia ignora o SBR).
    Low,
}

impl AudioQuality {
    pub const ALL: [AudioQuality; 3] = [AudioQuality::High, AudioQuality::Medium, AudioQuality::Low];

    pub fn label(self) -> &'static str {
        match self {
            AudioQuality::High => "Alta",
            AudioQuality::Medium => "Média",
            AudioQuality::Low => "Economia",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            AudioQuality::High => "high",
            AudioQuality::Medium => "medium",
            AudioQuality::Low => "low",
        }
    }

    pub fn from_key(s: &str) -> Self {
        Self::ALL.into_iter().find(|q| q.key() == s).unwrap_or_default()
    }
}

/// Preferências persistidas no SQLite (`settings`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    pub quality: AudioQuality,
    /// Normalização de volume por faixa (`loudnessDb`).
    pub normalize: bool,
    /// Envia `stats/playback`/`stats/watchtime` (histórico e recomendações da conta).
    pub report_history: bool,
    /// Teto do modo offline em MB.
    pub offline_limit_mb: u64,
    /// Fechar (X): perguntar (1ª vez), esconder na bandeja ou sair.
    pub close_action: CloseAction,
    /// Minimizar esconde na bandeja.
    pub tray_on_minimize: bool,
    /// Atalhos globais (funcionam com o app em segundo plano).
    pub global_hotkeys: bool,
    pub hotkeys: Hotkeys,
    /// Discord Rich Presence (desligado por padrão).
    pub discord_rpc: bool,
    /// Application ID do Discord (portal de desenvolvedores) usado pelo Rich Presence.
    pub discord_app_id: String,
    /// Tema da interface (`ui::theme`: preset ou `file:<nome>`).
    pub theme: String,
    /// Intervalo da consulta à fila do Nightbot (5–30 s).
    pub nightbot_poll_secs: u64,
    /// Sem pedidos: continua a fila/rádio do YouTube Music ou toca a playlist reserva do Nightbot.
    pub nightbot_fallback: NightbotFallback,
    /// Fila do Nightbot vazia: sorteia pedidos antigos que tocaram até o fim (pool comunitário).
    pub nightbot_pool: bool,
    /// Client ID do app do Nightbot (o segredo fica só no arquivo DPAPI).
    pub nightbot_client_id: String,
    /// Redirect URI cadastrado no app do Nightbot.
    pub nightbot_redirect: String,
    /// Grava a faixa atual em `%APPDATA%\ytmusic-rs\now_playing.txt` (overlays).
    pub now_playing_file: bool,
    /// Também grava `now_playing.json` e `now_playing_cover.jpg` (OBS, sem porta HTTP).
    pub obs_files: bool,
    /// Pedidos/pool acima disto (minutos) são pulados; 0 = sem limite.
    pub nightbot_max_minutes: u32,
    /// Dispositivo de saída (nome do WASAPI); vazio = padrão do sistema.
    pub audio_device: String,
    /// Equalizador de 10 bandas (décimos de dB) e o preset escolhido.
    pub eq: crate::audio::eq::EqSettings,
    pub eq_preset: crate::audio::eq::EqPreset,
    /// Crossfade (0–12 s) no aleatório/rádio (e nas playlists com
    /// [`Settings::crossfade_playlists`]); álbuns seguem gapless.
    pub crossfade_secs: u8,
    /// v1.5: crossfade também nas playlists tocadas em ordem (`PL…`, `LM`, `VL…`);
    /// álbuns (`OLAK5uy_…`) continuam gapless puro.
    pub crossfade_playlists: bool,
    /// v1.5: a saída escolhida desconectou (fone Bluetooth desligado): pausa e
    /// avisa em vez de passar o som para o padrão do sistema.
    pub pause_on_device_loss: bool,
    /// v1.5: impede a suspensão do Windows enquanto o áudio toca
    /// (`SetThreadExecutionState`, liberado ao pausar/parar).
    pub keep_awake: bool,
    /// Mini-player semitransparente quando a janela perde o foco.
    pub mini_dim: bool,
    /// Formato dos novos downloads offline (AAC/M4A ou Opus/WebM).
    pub offline_format: OfflineFormat,
    /// Queda de rede no meio da faixa: espera a conexão voltar por até N s
    /// (retomando do byte onde parou) antes de falhar. 0–[`MAX_RECONNECT_SECS`].
    pub reconnect_secs: u8,
    /// Cor de destaque sobre qualquer tema (`#RRGGBB`; vazio = a do tema).
    pub accent: String,
    /// Consulta passiva (1×/dia) da última versão no GitHub.
    pub update_check: bool,
    /// Reprodução automática: música avulsa vira rádio e o fim da fila busca
    /// recomendações (como no site). Desligada, a reprodução para no fim da fila.
    pub autoplay: bool,
    /// v1.6: segue o modo claro/escuro do Windows (Claro ↔ o tema escolhido em `theme`).
    pub follow_system_theme: bool,
    /// v1.6: espectro discreto na barra do player e na tela Tocando agora (desligado
    /// por padrão; nada é calculado com ele oculto, minimizado ou na bandeja).
    pub visualizer: bool,
    /// v1.7: servidor HTTP local (só `127.0.0.1`) para o Browser Source do OBS
    /// (`/status.json`, `/cover.jpg`, `/overlay.html`). Desligado por padrão.
    pub obs_server: bool,
    /// v1.7: porta do servidor do OBS (1024–65535; padrão [`OBS_SERVER_PORT`]).
    pub obs_server_port: u16,
    /// v1.7: cada pessoa do chat só pode pedir 1 música a cada N minutos (0 = sem limite).
    pub nightbot_user_cooldown_min: u32,
    /// v1.7: ignora pedido de música tocada nos últimos N minutos (0 = desligado).
    pub nightbot_repeat_min: u32,
    /// v1.7: downloads offline simultâneos (1–[`MAX_OFFLINE_PARALLEL`], padrão 2).
    pub offline_parallel: u8,
    /// v2.0: balanço L/R em % (−100 = só a esquerda, 0 = centro, 100 = só a direita).
    pub balance: i8,
    /// v2.0: saída mono (os dois canais somados; para um fone só ou perda auditiva).
    pub mono: bool,
    /// v2.0: volume do "Modo Falar" em % do volume atual ([`MIN_DUCK_PERCENT`]–[`MAX_DUCK_PERCENT`]).
    pub duck_percent: u8,
    /// v2.0: velocidade ≠ 1× mantém o tom (WSOLA; para podcasts e falas). **Ligada
    /// por padrão**, inclusive em bancos antigos sem a chave; desligada (escolha
    /// salva como `0`), a velocidade muda o tom junto, como na v1.6. Em 1× não há
    /// processamento nenhum.
    pub preserve_pitch: bool,
    /// v2.0: atualizar um comando do Nightbot (ex.: `!musica`) a cada música (escopo
    /// `commands`; desligado por padrão).
    pub nightbot_now_command: bool,
    /// v2.0: nome do comando (`!` + até 30 caracteres).
    pub nightbot_now_name: String,
    /// v2.0: modelo da mensagem do comando (marcadores {titulo} {artista} {album}
    /// {pedido} {link}).
    pub nightbot_now_template: String,
    /// v2.0: id do comando que o app atualiza (criado por ele ou escolhido pelo
    /// usuário); vazio = ainda nenhum. Gravado pela tarefa do Nightbot, não pela UI.
    pub nightbot_now_command_id: String,
    /// v2.0: anunciar cada música no chat (escopo `channel_send`; desligado).
    pub nightbot_announce: bool,
    pub nightbot_announce_template: String,
    /// v2.0: intervalo mínimo entre anúncios (s).
    pub nightbot_announce_gap_secs: u32,
    /// v2.1.0: mostra a romanização sob os versos em outro alfabeto (`あa Romaji`).
    pub lyrics_romaji: bool,
    /// v2.1.0: mostra a tradução sob os versos (`文A Translation`).
    pub lyrics_translate: bool,
    /// v2.1.0: idioma da tradução ([`LYRICS_LANGS`]).
    pub lyrics_lang: String,
    /// v2.1.0: estilo da letra na tela Tocando agora.
    pub lyrics_style: LyricsStyle,
    /// v2.1.0: tamanho da letra em degraus da escala de fontes (0 = automático).
    pub lyrics_zoom: i8,
    /// v2.1.0: permite o modo vídeo. v2.1.2: ligado por padrão (quem já tem a escolha salva
    /// fica com ela). Permitir não custa nada: toda faixa abre em Música, e o vídeo só é
    /// baixado e decodificado depois de escolhido na tela Tocando agora.
    pub video_enabled: bool,
    /// v2.1.0: qualidade máxima do vídeo.
    pub video_quality: VideoQuality,
}

/// v2.0: texto livre do Nightbot salvo (nome/modelo): sem controles, cortado.
pub fn clean_nightbot_text(s: &str, max: usize) -> String {
    s.chars().filter(|c| !c.is_control()).take(max).collect::<String>().trim().to_owned()
}

/// v2.0: faixa do "Modo Falar" (% do volume atual) e o padrão.
pub const MIN_DUCK_PERCENT: u8 = 5;
pub const MAX_DUCK_PERCENT: u8 = 50;
pub const DEFAULT_DUCK_PERCENT: u8 = 20;
/// Os mesmos limites como fator linear (motor de áudio).
pub const MIN_DUCK: f32 = MIN_DUCK_PERCENT as f32 / 100.0;
pub const MAX_DUCK: f32 = MAX_DUCK_PERCENT as f32 / 100.0;

impl Settings {
    /// v2.0: balanço como fração (−1…1) para o motor.
    pub fn balance_fraction(&self) -> f32 {
        self.balance.clamp(-100, 100) as f32 / 100.0
    }

    /// v2.0: fator do "Modo Falar" para o motor.
    pub fn duck_factor(&self) -> f32 {
        self.duck_percent.clamp(MIN_DUCK_PERCENT, MAX_DUCK_PERCENT) as f32 / 100.0
    }
}

/// v2.0: texto do balanço ("Centro", "E 30%", "D 100%").
pub fn balance_label(b: i8) -> String {
    match b.clamp(-100, 100) {
        0 => "Centro".into(),
        v if v < 0 => format!("E {}%", -(v as i16)),
        v => format!("D {v}%"),
    }
}

/// Formato dos downloads offline.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OfflineFormat {
    /// AAC-LC em M4A (compatibilidade máxima; o padrão desde a v1.0).
    #[default]
    Aac,
    /// Opus em WebM (itag 250/251; ~50% menor na Média/Economia). Exige o recurso `opus`.
    Opus,
}

impl OfflineFormat {
    pub const ALL: [OfflineFormat; 2] = [OfflineFormat::Aac, OfflineFormat::Opus];

    pub fn key(self) -> &'static str {
        match self {
            OfflineFormat::Aac => "m4a",
            OfflineFormat::Opus => "opus",
        }
    }

    pub fn from_key(s: &str) -> Self {
        if s == "opus" {
            OfflineFormat::Opus
        } else {
            OfflineFormat::Aac
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            OfflineFormat::Aac => "AAC/M4A (compatibilidade máxima)",
            OfflineFormat::Opus => "Opus/WebM (economia de ~50% de espaço)",
        }
    }

    /// Opus só existe com o decodificador libopus compilado.
    pub fn effective(self) -> Self {
        if cfg!(feature = "opus") {
            self
        } else {
            OfflineFormat::Aac
        }
    }
}

/// Cor de destaque escolhida: `#rrggbb` válido (minúsculo) ou vazio = cor do tema.
pub fn clean_accent(v: &str) -> String {
    let v = v.trim();
    match v.strip_prefix('#') {
        Some(h) if h.len() == 6 && h.chars().all(|c| c.is_ascii_hexdigit()) => v.to_ascii_lowercase(),
        _ => String::new(),
    }
}

/// Limite da espera por reconexão no streaming (segundos).
pub const MAX_RECONNECT_SECS: u8 = 120;
/// Espera padrão por reconexão (troca de Wi-Fi, micro-quedas).
pub const DEFAULT_RECONNECT_SECS: u8 = 20;

/// Período das estatísticas locais.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum StatsPeriod {
    Week,
    Month,
    #[default]
    All,
}

impl StatsPeriod {
    pub const ALL: [StatsPeriod; 3] = [StatsPeriod::Week, StatsPeriod::Month, StatsPeriod::All];

    pub fn label(self) -> &'static str {
        match self {
            StatsPeriod::Week => "Últimos 7 dias",
            StatsPeriod::Month => "Últimos 30 dias",
            StatsPeriod::All => "Todo o período",
        }
    }

    /// Início do período (segundos Unix) em relação a `now`; `None` = desde sempre.
    pub fn since(self, now: i64) -> Option<i64> {
        match self {
            StatsPeriod::Week => Some(now - 7 * 86_400),
            StatsPeriod::Month => Some(now - 30 * 86_400),
            StatsPeriod::All => None,
        }
    }
}

/// Faixa com contagem de reproduções locais (`last_played` em segundos Unix).
#[derive(Debug, Clone, PartialEq)]
pub struct TrackStat {
    pub track: Track,
    pub plays: u32,
    pub last_played: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtistStat {
    pub name: String,
    pub plays: u32,
}

/// Aba "Estatísticas": tudo do SQLite local (`plays` + `tracks`), sem rede.
#[derive(Debug, Clone)]
pub struct LocalStats {
    pub period: StatsPeriod,
    /// Reproduções no período e tempo aproximado (soma das durações).
    pub plays: u64,
    pub listened_ms: u64,
    pub top_tracks: Vec<TrackStat>,
    pub top_artists: Vec<ArtistStat>,
    /// Histórico local: faixas distintas, da mais recente para a mais antiga
    /// (`album` = quando tocou e quantas vezes, para a coluna da lista).
    pub history: Page,
}

/// "agora há pouco", "há 5 min", "há 3 h", "ontem", "há 4 dias", "há 2 semanas",
/// "há 3 meses", "há 2 anos" (relativo: sem fuso horário nem dependências).
pub fn relative_when(now: i64, at: i64) -> String {
    let d = (now - at).max(0);
    match d {
        0..60 => "agora há pouco".into(),
        60..3600 => format!("há {} min", d / 60),
        3600..86_400 => format!("há {} h", d / 3600),
        86_400..172_800 => "ontem".into(),
        172_800..1_209_600 => format!("há {} dias", d / 86_400),
        1_209_600..5_184_000 => format!("há {} semanas", d / 604_800),
        5_184_000..63_072_000 => format!("há {} meses", d / 2_592_000),
        _ => format!("há {} anos", d / 31_536_000),
    }
}

#[cfg(test)]
mod stats_tests {
    use super::*;

    #[test]
    fn relative_labels_and_periods() {
        let now = 1_000_000_000;
        assert_eq!(relative_when(now, now + 50), "agora há pouco", "relógio adiantado não vira negativo");
        assert_eq!(relative_when(now, now - 30), "agora há pouco");
        assert_eq!(relative_when(now, now - 5 * 60), "há 5 min");
        assert_eq!(relative_when(now, now - 3 * 3600), "há 3 h");
        assert_eq!(relative_when(now, now - 30 * 3600), "ontem");
        assert_eq!(relative_when(now, now - 4 * 86_400), "há 4 dias");
        assert_eq!(relative_when(now, now - 15 * 86_400), "há 2 semanas");
        assert_eq!(relative_when(now, now - 90 * 86_400), "há 3 meses");
        assert_eq!(relative_when(now, now - 800 * 86_400), "há 2 anos");
        assert_eq!(StatsPeriod::Week.since(now), Some(now - 7 * 86_400));
        assert_eq!(StatsPeriod::All.since(now), None);
        assert_eq!(plays_label(1), "1 reprodução");
        assert_eq!(plays_label(7), "7 reproduções");
        assert_eq!(OfflineFormat::from_key("opus"), OfflineFormat::Opus);
        assert_eq!(OfflineFormat::from_key("x"), OfflineFormat::Aac);
    }
}

/// "1 reprodução" / "N reproduções".
pub fn plays_label(n: u64) -> String {
    if n == 1 {
        "1 reprodução".into()
    } else {
        format!("{n} reproduções")
    }
}

/// O que o X da janela faz.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CloseAction {
    /// Pergunta (diálogo com "Lembrar minha escolha").
    #[default]
    Ask,
    Tray,
    Exit,
}

impl CloseAction {
    pub const ALL: [CloseAction; 3] = [CloseAction::Ask, CloseAction::Tray, CloseAction::Exit];

    pub fn key(self) -> &'static str {
        match self {
            CloseAction::Ask => "ask",
            CloseAction::Tray => "tray",
            CloseAction::Exit => "exit",
        }
    }

    pub fn from_key(s: &str) -> Self {
        Self::ALL.into_iter().find(|c| c.key() == s).unwrap_or_default()
    }

    pub fn label(self) -> &'static str {
        match self {
            CloseAction::Ask => "Perguntar",
            CloseAction::Tray => "Minimizar para a bandeja",
            CloseAction::Exit => "Sair do aplicativo",
        }
    }
}

/// Limite do crossfade (segundos). v1.5: 5 → 12 s (a pré-carga começa a 20 s do
/// fim, então a próxima faixa já está aberta quando a transição começa).
pub const MAX_CROSSFADE_SECS: u8 = 12;
/// Limite configurável da duração de pedidos (minutos).
pub const MAX_REQUEST_MINUTES: u32 = 60;
/// v1.7: teto do cooldown por pessoa no Song Request (minutos).
pub const MAX_USER_COOLDOWN_MINUTES: u32 = 120;
/// v1.7: teto do bloqueio de repetição (minutos; 12 h).
pub const MAX_REPEAT_MINUTES: u32 = 720;
/// v1.7: porta padrão do servidor local do OBS (ao lado da 48912 do retorno do Nightbot).
pub const OBS_SERVER_PORT: u16 = 48913;
/// v1.7: downloads offline simultâneos (máximo e padrão).
pub const MAX_OFFLINE_PARALLEL: u8 = 3;
pub const DEFAULT_OFFLINE_PARALLEL: u8 = 2;

/// Porta aceita para o servidor do OBS: fora das reservadas (< 1024).
pub fn clean_obs_port(p: u16) -> u16 {
    if p < 1024 {
        OBS_SERVER_PORT
    } else {
        p
    }
}

/// O que tocar quando a fila de pedidos do Nightbot está vazia.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NightbotFallback {
    /// Segue a fila/rádio normal do app.
    #[default]
    Radio,
    /// Playlist reserva do Nightbot (`song_requests/playlist`).
    Playlist,
}

impl NightbotFallback {
    pub fn key(self) -> &'static str {
        match self {
            NightbotFallback::Radio => "radio",
            NightbotFallback::Playlist => "playlist",
        }
    }
    pub fn from_key(s: &str) -> Self {
        if s == "playlist" {
            NightbotFallback::Playlist
        } else {
            NightbotFallback::Radio
        }
    }
}

/// Redirect URI padrão para cadastrar no app do Nightbot: o retorno da autorização
/// (no navegador padrão) chega ao listener loopback efêmero do app nesta porta.
pub const NIGHTBOT_REDIRECT: &str = "http://127.0.0.1:48912/callback";

impl Default for Settings {
    fn default() -> Self {
        Self {
            quality: AudioQuality::Medium,
            normalize: true,
            report_history: true,
            offline_limit_mb: 4096,
            close_action: CloseAction::Ask,
            tray_on_minimize: false,
            global_hotkeys: false,
            hotkeys: Hotkeys::default(),
            discord_rpc: false,
            discord_app_id: String::new(),
            theme: "ytm-dark".into(),
            nightbot_poll_secs: 6,
            nightbot_fallback: NightbotFallback::Radio,
            nightbot_pool: false,
            nightbot_client_id: String::new(),
            nightbot_redirect: NIGHTBOT_REDIRECT.into(),
            now_playing_file: false,
            obs_files: false,
            nightbot_max_minutes: 0,
            audio_device: String::new(),
            eq: crate::audio::eq::EqSettings::default(),
            eq_preset: crate::audio::eq::EqPreset::Flat,
            crossfade_secs: 0,
            crossfade_playlists: false,
            pause_on_device_loss: false,
            keep_awake: false,
            mini_dim: false,
            offline_format: OfflineFormat::Aac,
            reconnect_secs: DEFAULT_RECONNECT_SECS,
            accent: String::new(),
            update_check: false,
            autoplay: true,
            follow_system_theme: false,
            visualizer: false,
            obs_server: false,
            obs_server_port: OBS_SERVER_PORT,
            nightbot_user_cooldown_min: 0,
            nightbot_repeat_min: 0,
            offline_parallel: DEFAULT_OFFLINE_PARALLEL,
            balance: 0,
            mono: false,
            duck_percent: DEFAULT_DUCK_PERCENT,
            preserve_pitch: true,
            nightbot_now_command: false,
            nightbot_now_name: crate::nightbot::now_command::DEFAULT_COMMAND.into(),
            nightbot_now_template: crate::nightbot::now_command::DEFAULT_TEMPLATE.into(),
            nightbot_now_command_id: String::new(),
            nightbot_announce: false,
            nightbot_announce_template: crate::nightbot::now_command::DEFAULT_ANNOUNCE.into(),
            nightbot_announce_gap_secs: crate::nightbot::now_command::DEFAULT_ANNOUNCE_GAP_SECS,
            lyrics_romaji: false,
            lyrics_translate: false,
            lyrics_lang: LYRICS_LANGS[0].0.into(),
            lyrics_style: LyricsStyle::default(),
            lyrics_zoom: 0,
            video_enabled: true,
            video_quality: VideoQuality::default(),
        }
    }
}

/// Combinações dos atalhos globais no formato do `global-hotkey` (`ctrl+shift+Space`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hotkeys {
    pub play_pause: String,
    pub next: String,
    pub prev: String,
    pub like: String,
    pub show: String,
    /// v2.0: liga/desliga o "Modo Falar".
    pub duck: String,
}

impl Default for Hotkeys {
    fn default() -> Self {
        Self {
            // Letras: Ctrl+Alt+Espaço costuma estar ocupado e Ctrl+Alt+setas
            // giram a tela em alguns drivers Intel.
            play_pause: "ctrl+alt+KeyP".into(),
            next: "ctrl+alt+KeyN".into(),
            prev: "ctrl+alt+KeyB".into(),
            like: "ctrl+alt+KeyL".into(),
            show: "ctrl+alt+KeyY".into(),
            duck: "ctrl+alt+KeyM".into(),
        }
    }
}

impl Hotkeys {
    /// (chave no banco, rótulo, valor) de cada atalho.
    pub fn entries(&self) -> [(&'static str, &'static str, &String); 6] {
        [
            ("hotkey_play_pause", "Reproduzir/pausar", &self.play_pause),
            ("hotkey_next", "Próxima", &self.next),
            ("hotkey_prev", "Anterior", &self.prev),
            ("hotkey_like", "Curtir faixa atual", &self.like),
            ("hotkey_show", "Mostrar/ocultar janela", &self.show),
            ("hotkey_duck", "Modo Falar", &self.duck),
        ]
    }

    pub fn entries_mut(&mut self) -> [(&'static str, &mut String); 6] {
        [
            ("Reproduzir/pausar", &mut self.play_pause),
            ("Próxima", &mut self.next),
            ("Anterior", &mut self.prev),
            ("Curtir faixa atual", &mut self.like),
            ("Mostrar/ocultar janela", &mut self.show),
            ("Modo Falar", &mut self.duck),
        ]
    }
}

/// Estado do player salvo ao fechar e restaurado ao abrir (pausado).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedPlayer {
    pub tracks: Vec<Track>,
    pub index: Option<usize>,
    pub position_secs: f64,
    pub volume: f32,
    pub muted: bool,
    /// Ordem original quando o aleatório estava ligado.
    pub unshuffled: Option<Vec<Track>>,
    /// 0 = desligado, 1 = fila, 2 = faixa.
    pub repeat: u8,
    pub playlist_id: Option<String>,
}

#[derive(Debug, Clone)]
pub struct AccountInfo {
    pub name: String,
    pub handle: Option<String>,
    pub photo: Option<String>,
}

/// Abas da biblioteca e seus `browseId`s.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LibraryTab {
    Playlists,
    LikedSongs,
    Albums,
    Artists,
    /// v1.6: músicas enviadas pelo usuário ao YouTube Music (particulares da conta).
    Uploads,
    History,
    /// Estatísticas e histórico local (SQLite; funciona offline e sem login).
    Stats,
    /// Faixas e playlists salvas no disco (modo offline; não exige login).
    Downloads,
}

impl LibraryTab {
    pub const ALL: [LibraryTab; 8] = [
        LibraryTab::Playlists,
        LibraryTab::LikedSongs,
        LibraryTab::Albums,
        LibraryTab::Artists,
        LibraryTab::Uploads,
        LibraryTab::History,
        LibraryTab::Stats,
        LibraryTab::Downloads,
    ];

    pub fn label(self) -> &'static str {
        match self {
            LibraryTab::Playlists => "Playlists",
            LibraryTab::LikedSongs => "Músicas curtidas",
            LibraryTab::Albums => "Álbuns",
            LibraryTab::Artists => "Artistas",
            LibraryTab::Uploads => "Envios",
            LibraryTab::History => "Histórico",
            LibraryTab::Stats => "Estatísticas",
            LibraryTab::Downloads => "Downloads",
        }
    }

    /// Aba servida pelo banco local, sem rede (e sem login).
    pub fn is_local(self) -> bool {
        matches!(self, LibraryTab::Downloads | LibraryTab::Stats)
    }

    pub fn browse_id(self) -> &'static str {
        match self {
            LibraryTab::Playlists => "FEmusic_liked_playlists",
            LibraryTab::LikedSongs => "VLLM",
            LibraryTab::Albums => "FEmusic_liked_albums",
            LibraryTab::Artists => "FEmusic_library_corpus_track_artists",
            LibraryTab::Uploads => "FEmusic_library_privately_owned_tracks",
            LibraryTab::History => "FEmusic_history",
            LibraryTab::Stats | LibraryTab::Downloads => "",
        }
    }

    pub fn sortable(self) -> bool {
        matches!(self, LibraryTab::Albums | LibraryTab::Artists | LibraryTab::Playlists)
    }
}

/// Ordenação da biblioteca (params do dropdown do site, mapeados pelo ytmusicapi).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum LibrarySort {
    #[default]
    RecentlyAdded,
    AToZ,
    ZToA,
}

impl LibrarySort {
    pub const ALL: [LibrarySort; 3] = [LibrarySort::RecentlyAdded, LibrarySort::AToZ, LibrarySort::ZToA];

    pub fn label(self) -> &'static str {
        match self {
            LibrarySort::RecentlyAdded => "Adicionados recentemente",
            LibrarySort::AToZ => "A–Z",
            LibrarySort::ZToA => "Z–A",
        }
    }

    pub fn params(self) -> &'static str {
        match self {
            LibrarySort::AToZ => "ggMGKgQIARAA",
            LibrarySort::ZToA => "ggMGKgQIARAB",
            LibrarySort::RecentlyAdded => "ggMGKgQIABAB",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Privacy {
    #[default]
    Private,
    Unlisted,
    Public,
}

impl Privacy {
    pub fn api(self) -> &'static str {
        match self {
            Privacy::Private => "PRIVATE",
            Privacy::Unlisted => "UNLISTED",
            Privacy::Public => "PUBLIC",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Privacy::Private => "Particular",
            Privacy::Unlisted => "Não listada",
            Privacy::Public => "Pública",
        }
    }
}

/// "3:45" / "1:02:03" -> Duration
pub fn parse_duration(s: &str) -> Option<Duration> {
    let mut total: u64 = 0;
    let mut parts = 0;
    for p in s.trim().split(':') {
        // checked: duração hostil ("99999999999999999999:00") não pode estourar.
        total = total.checked_mul(60)?.checked_add(p.trim().parse::<u64>().ok()?)?;
        parts += 1;
    }
    (parts > 0 && parts <= 3).then(|| Duration::from_secs(total))
}

pub fn fmt_duration(d: Duration) -> String {
    let s = d.as_secs();
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

/// Reescreve URLs do Google (lh3/yt3) para o tamanho em pixels desejado,
/// evitando baixar/decodificar imagens maiores que o necessário.
pub fn sized_thumb(url: &str, px: u32) -> String {
    let is_google_img = url.contains("googleusercontent.com") || url.contains("ggpht.com");
    if is_google_img {
        if let Some(idx) = url.rfind('=') {
            if url[idx..].contains('w') || url[idx..].contains('s') {
                return format!("{}=w{px}-h{px}-l90-rj", &url[..idx]);
            }
        }
    }
    url.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations() {
        assert_eq!(parse_duration("3:45"), Some(Duration::from_secs(225)));
        assert_eq!(parse_duration("1:02:03"), Some(Duration::from_secs(3723)));
        assert_eq!(parse_duration("abc"), None);
        assert_eq!(fmt_duration(Duration::from_secs(225)), "3:45");
        assert_eq!(fmt_duration(Duration::from_secs(3723)), "1:02:03");
    }

    #[test]
    fn v215_position_never_passes_the_end_of_the_other_version() {
        let cp = |secs, segments| Counterpart { track: Track { duration: secs, ..Default::default() }, segments };
        let short = cp(Some(Duration::from_secs(180)), Vec::new());
        assert_eq!([0, 60_000, 179_999, 180_000, 210_000].map(|p| short.map_position(p)), [0, 60_000, 179_999, 0, 0]);
        assert_eq!(cp(None, Vec::new()).map_position(210_000), 210_000, "duração desconhecida");
        let mapped = cp(Some(Duration::from_secs(180)), vec![Segment { primary_ms: 0, counterpart_ms: 10_000, duration_ms: 200_000 }]);
        assert_eq!([100_000, 169_999, 175_000].map(|p| mapped.map_position(p)), [110_000, 179_999, 0]);
    }

    #[test]
    fn counterpart_position_mapping_and_swap() {
        let video = Track { video_id: "OMV00000000".into(), is_video: true, ..Default::default() };
        let song = Track {
            video_id: "ATV00000000".into(),
            counterpart: Some(Box::new(Counterpart {
                track: video,
                // O clipe tem 10 s de introdução antes da música.
                segments: vec![Segment { primary_ms: 0, counterpart_ms: 10_000, duration_ms: 200_000 }],
            })),
            ..Default::default()
        };
        let cp = song.counterpart.as_ref().unwrap();
        assert_eq!(cp.map_position(60_000), 70_000);
        assert_eq!(cp.map_position(250_000), 210_000, "após o fim do trecho, fixa no fim");
        let v = song.swapped().unwrap();
        assert!(v.is_video);
        let back = v.counterpart.as_ref().unwrap();
        assert_eq!(back.track.video_id, "ATV00000000");
        assert_eq!(back.map_position(70_000), 60_000, "mapa invertido");
        assert_eq!(back.map_position(5_000), 0, "introdução do clipe volta ao início");
        assert_eq!(v.swapped().unwrap().video_id, "ATV00000000");
    }

    #[test]
    fn lyrics_active_line() {
        let l = |ms, t: &str| LyricLine { start_ms: Some(ms), text: t.into() };
        let lyr = Lyrics::new(vec![l(1000, "a"), l(5000, "b"), l(9000, "c")], "x");
        assert!(lyr.synced);
        assert_eq!(lyr.active_line(500), None);
        assert_eq!(lyr.active_line(1000), Some(0));
        assert_eq!(lyr.active_line(8999), Some(1));
        assert_eq!(lyr.active_line(60_000), Some(2));
        let plain = Lyrics::new(vec![LyricLine { start_ms: None, text: "x".into() }], "y");
        assert!(!plain.synced && plain.active_line(0).is_none());
    }

    #[test]
    fn v16_lyrics_offset_speed_and_resume_rules() {
        let l = |ms, t: &str| LyricLine { start_ms: Some(ms), text: t.into() };
        let lyr = Lyrics::new(vec![l(1000, "a"), l(5000, "b"), l(9000, "c")], "x");
        // +0,5 s atrasa a letra: em 5,2 s o verso "b" ainda não entrou.
        assert_eq!(lyr.active_line_at(5_200, 500), Some(0));
        assert_eq!(lyr.active_line_at(5_500, 500), Some(1));
        // −0,5 s adianta: "b" já em 4,5 s.
        assert_eq!(lyr.active_line_at(4_500, -500), Some(1));
        assert_eq!(lyr.active_line_at(100, 500), None);
        assert_eq!(lyr.seek_target(1, 500), Some(Duration::from_millis(5_500)));
        assert_eq!(lyr.seek_target(0, -5_000), Some(Duration::ZERO), "nunca antes do início");
        assert_eq!(clamp_lyrics_offset(999_999), MAX_LYRICS_OFFSET_MS);
        assert_eq!(lyrics_offset_label(500), "+0,5 s");
        assert_eq!(lyrics_offset_label(-1500), "−1,5 s");
        assert_eq!(lyrics_offset_label(0), "0,0 s");

        assert_eq!(speed_label(1.25), "1,25×");
        assert_eq!(speed_label(2.0), "2×");
        assert_eq!(speed_label(0.5), "0,5×");
        assert_eq!(speed_label(1.0), "1×");
        assert_eq!(clamp_speed(9.0), MAX_SPEED);
        assert_eq!(clamp_speed(f32::NAN), 1.0);
        assert_eq!(clamp_speed(1.234), 1.25);

        let min = |m: u64| Duration::from_secs(m * 60);
        assert_eq!(resume_point(min(30), Some(min(90))), Some(min(30)));
        assert_eq!(resume_point(min(30), Some(min(19))), None, "faixa curta");
        assert_eq!(resume_point(Duration::from_secs(20), Some(min(90))), None, "começo");
        assert_eq!(resume_point(min(90) - Duration::from_secs(30), Some(min(90))), None, "fim");
        assert_eq!(resume_point(min(30), None), None, "duração desconhecida");
        assert!(resume_finished(min(90) - Duration::from_secs(30), Some(min(90))));
        assert!(!resume_finished(Duration::from_secs(20), Some(min(90))), "começo não apaga");
        assert!(!resume_finished(min(4), Some(min(4))), "faixa curta não tem retomada");

        let local = Track { video_id: format!("{LOCAL_ID_PREFIX}abc"), local_path: Some("C:\\m.mp3".into()), ..Default::default() };
        assert!(local.is_local() && !Track::default().is_local());
        assert_eq!(LibraryTab::Uploads.label(), "Envios");
        assert!(!LibraryTab::Uploads.is_local());
    }

    #[test]
    fn thumbs() {
        assert_eq!(
            sized_thumb("https://lh3.googleusercontent.com/abc=w120-h120-l90-rj", 300),
            "https://lh3.googleusercontent.com/abc=w300-h300-l90-rj"
        );
        assert_eq!(sized_thumb("https://i.ytimg.com/vi/x/hq.jpg", 300), "https://i.ytimg.com/vi/x/hq.jpg");
    }
}
