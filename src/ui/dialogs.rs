//! Diálogos modais: mutações de playlist e Configurações.
//! `DialogAction::*` (resultado) é distinto de `Dialog::*` (estado do formulário).

use eframe::egui::{self, vec2};

pub use super::settings::{SettingsTab, SHOTS_SETTINGS_ANCHOR};
#[cfg(test)]
pub use super::settings::{settings_geometry, SETTINGS_W};
use super::theme;
use super::widgets;
use crate::models::{BlockEntry, BlockKind, OfflineFormat, Privacy, Settings};

// Um diálogo aberto por vez (`Option<Dialog>` no app): o tamanho do maior não pesa.
#[allow(clippy::large_enum_variant)]
pub enum Dialog {
    Create { title: String, description: String, privacy: Privacy, video_ids: Vec<String>, collaborative: bool, busy: bool, error: Option<String> },
    Edit { playlist_id: String, title: String, description: String, busy: bool, error: Option<String> },
    Delete { playlist_id: String, title: String, busy: bool, error: Option<String> },
    /// `label` = o que será adicionado; `filter` = busca rápida nas playlists.
    AddTo { label: String, video_ids: Vec<String>, filter: String, busy: bool, error: Option<String> },
    /// Preferências de reprodução e modo offline (`storage` = espaço ocupado).
    /// `themes` = (id, nome) dos temas disponíveis (presets + pasta do usuário).
    Settings {
        draft: Settings,
        storage: StoragePanel,
        ytdlp: YtdlpPanel,
        nightbot: NightbotPanel,
        themes: Vec<(String, String)>,
        system: SystemPanel,
        about: AboutPanel,
        /// Categoria aberta no menu lateral.
        tab: SettingsTab,
    },
    /// 1º clique no X: bandeja ou sair (com "Lembrar minha escolha").
    Close { remember: bool },
    /// Músicas que já estão na playlist de destino: adicionar mesmo assim?
    Duplicates { playlist_id: String, playlist: String, video_ids: Vec<String>, dups: Vec<String>, busy: bool, error: Option<String> },
    /// Aviso ⬆ vX.Y.Z (v1.4): atualizador assistido. `package` = tamanho do `.zip`
    /// (`None` = a release não trouxe o pacote; `Some(None)` = versão lida pela
    /// página, tamanho só no download, v2.0.1); `flow` é renovado a cada frame.
    AppUpdate { version: String, package: Option<Option<u64>>, flow: UpdateFlow },
    /// v1.7: "Importar lista de músicas" (texto/CSV → busca → playlist nova).
    Import(Box<ImportPanel>),
}

/// Etapas do "Importar lista de músicas".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ImportStage {
    #[default]
    Input,
    Searching,
    Review,
}

/// Uma linha da lista importada e o que a busca achou.
#[derive(Debug, Clone, PartialEq)]
pub struct ImportRow {
    pub entry: crate::api::import::Entry,
    pub found: Option<crate::api::import::Match>,
    /// Busca concluída (achou ou não).
    pub done: bool,
    /// Entra na playlist (só as encontradas; o usuário pode desmarcar).
    pub include: bool,
    /// Falha de rede na busca desta linha.
    pub failed: bool,
}

/// Estado do diálogo de importação.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ImportPanel {
    pub text: String,
    /// Nome do arquivo aberto (`None` = texto colado).
    pub source: Option<String>,
    /// v2.1.2: álbuns que vieram no arquivo (o texto editável não os mostra).
    pub albums: crate::api::import::Albums,
    /// Músicas reconhecidas no texto (recontadas quando o texto muda).
    pub count: usize,
    pub rows: Vec<ImportRow>,
    pub stage: ImportStage,
    pub title: String,
    pub privacy: Privacy,
    pub busy: bool,
    pub error: Option<String>,
}

impl ImportPanel {
    pub fn recount(&mut self) {
        self.count = crate::api::import::parse(&self.text).0.len();
    }

    /// As músicas do texto, com os álbuns do arquivo.
    pub fn entries(&self) -> Vec<crate::api::import::Entry> {
        let (mut entries, _) = crate::api::import::parse(&self.text);
        self.albums.restore(&mut entries);
        entries
    }

    /// videoIds marcados, sem repetição, na ordem da lista.
    pub fn video_ids(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for r in self.rows.iter().filter(|r| r.include) {
            if let Some(m) = &r.found {
                if !out.contains(&m.track.video_id) {
                    out.push(m.track.video_id.clone());
                }
            }
        }
        out
    }

    /// (buscadas, encontradas).
    pub fn progress(&self) -> (usize, usize) {
        (self.rows.iter().filter(|r| r.done).count(), self.rows.iter().filter(|r| r.found.is_some()).count())
    }
}

pub const IMPORT_TITLE: &str = "Importar lista de músicas";
pub const IMPORT_OPEN_FILE: &str = "Abrir arquivo .csv/.txt";
pub const IMPORT_SEARCH: &str = "Buscar no YouTube Music";
pub const IMPORT_CANCEL_SEARCH: &str = "Cancelar busca";
pub const IMPORT_BACK: &str = "Voltar à lista";
pub const IMPORT_CREATE: &str = "Criar playlist";
/// Id fixo do campo da lista (texto grande; nunca automático).
pub const IMPORT_TEXT_FIELD: &str = "import_list_text";
/// Teto do texto colado (caracteres).
pub const IMPORT_TEXT_MAX: usize = 200_000;

/// Partes das Configurações que vêm do sistema (não do banco).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SystemPanel {
    /// Dispositivos de saída do Windows (nomes do WASAPI).
    pub devices: Vec<String>,
    /// Valor `ytmusic-rs` em HKCU\...\Run aponta para este exe.
    pub autostart: bool,
}

/// Armazenamento (modo offline): músicas baixadas × cache de capas.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StoragePanel {
    pub offline_bytes: u64,
    pub offline_tracks: usize,
    pub covers_bytes: u64,
    /// Faixas baixadas fora de playlists/álbuns fixados.
    pub unpinned: usize,
    /// "Remover faixas não-fixadas" clicado uma vez: o botão vira a confirmação.
    pub confirm_remove: bool,
    /// v1.7: faixas guardadas em AAC/M4A e em Opus/WebM (conversão).
    pub m4a_tracks: usize,
    pub webm_tracks: usize,
}

impl StoragePanel {
    /// Faixas guardadas num formato diferente de `target`.
    pub fn other_format(&self, target: OfflineFormat) -> usize {
        match target {
            OfflineFormat::Aac => self.webm_tracks,
            OfflineFormat::Opus => self.m4a_tracks,
        }
    }
}

/// Estado do "Verificar atualizações do app".
#[derive(Debug, Clone, Default, PartialEq)]
pub enum UpdateState {
    #[default]
    Idle,
    Checking,
    UpToDate,
    /// Versão nova ("1.3.1").
    Available(String),
    Failed(String),
}

/// O que a UI mostra do atualizador assistido (v1.4; cópia renovada a cada frame
/// a partir do progresso da tarefa).
#[derive(Debug, Clone, Default, PartialEq)]
pub enum UpdateFlow {
    #[default]
    Idle,
    /// Baixando (`.sha256` + `.zip`), em bytes.
    Downloading { done: u64, total: u64 },
    /// Calculando o SHA-256 do `.zip` em disco.
    Verifying,
    /// Extraindo para a pasta de staging.
    Extracting,
    /// Conferido e extraído ("1.4.0"): falta "Reiniciar e atualizar".
    Ready(String),
    /// Trocando os arquivos da instalação (segundos).
    Applying,
    Failed(String),
    /// Não dá para atualizar sozinho (pasta sem escrita, cópia fora do pacote):
    /// mensagem + botões para abrir a pasta e a página da versão.
    Manual(String),
}

impl UpdateFlow {
    /// Download/conferência/extração/troca em andamento.
    pub fn busy(&self) -> bool {
        matches!(self, Self::Downloading { .. } | Self::Verifying | Self::Extracting | Self::Applying)
    }
}

pub const UPDATE_TITLE: &str = "Atualizar o ytmusic-rs";
pub const UPDATE_INSTALL: &str = "Baixar e instalar";
pub const UPDATE_CANCEL: &str = "Cancelar download";
pub const UPDATE_RESTART: &str = "Reiniciar e atualizar";
pub const UPDATE_OPEN_FOLDER: &str = "Abrir pasta de instalação";
pub const UPDATE_CLOSE: &str = "Fechar";

/// "71,5 MB" (pt-BR).
pub fn mb_label(bytes: u64) -> String {
    format!("{:.1} MB", bytes as f64 / 1_048_576.0).replace('.', ",")
}

/// Seção "Sistema e diagnóstico": versões exatas em uso e atualização do app.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AboutPanel {
    /// `deno 2.x` / `node v22` (`None` = consultando ou ausente, ver `js_checked`).
    pub js_runtime: Option<String>,
    pub js_checked: bool,
    /// "Empacotado (bin\\deno.exe)" / "Sistema (PATH)".
    pub js_origin: Option<String>,
    pub libopus: Option<String>,
    pub update: UpdateState,
    /// Pacote Windows x64 da versão disponível (`None` = sem pacote; `Some(None)`
    /// = tamanho só no download, v2.0.1).
    pub package: Option<Option<u64>>,
    /// Atualizador assistido (renovado a cada frame).
    pub flow: UpdateFlow,
}

/// Seção "Nightbot Song Request" das Configurações.
#[derive(Default, PartialEq)]
pub struct NightbotPanel {
    /// Conta conectada (`None` = desconectado).
    pub user: Option<String>,
    /// Client Secret digitado (só vai para o arquivo DPAPI; zerado ao fechar).
    pub secret: String,
    /// Autorização aberta no navegador, esperando o retorno no loopback.
    pub busy: bool,
    pub error: Option<String>,
    /// Músicas no pool comunitário (atualizado a cada frame).
    pub pool: usize,
    /// "Limpar pool" clicado uma vez: o botão vira a confirmação.
    pub confirm_clear: bool,
    /// v1.7: resultado do "Testar conexão" (renovado a cada frame).
    pub test: Option<crate::nightbot::ConnTest>,
    /// v1.7: músicas e artistas bloqueados (blacklist local).
    pub blocked: Vec<BlockEntry>,
    /// v2.0: música atual no chat (renovado a cada frame).
    pub now: crate::nightbot::now_command::NowStatus,
    /// v2.1.2: o que o `!currentsong` do próprio Nightbot mostra agora.
    pub native: crate::nightbot::sync::NativeSong,
}

impl NightbotPanel {
    pub fn new(user: Option<String>, pool: usize) -> Self {
        Self {
            user,
            secret: String::new(),
            busy: false,
            error: None,
            pool,
            confirm_clear: false,
            test: None,
            blocked: Vec::new(),
            now: Default::default(),
            native: Default::default(),
        }
    }
}

pub const NIGHTBOT_TEST: &str = "Testar conexão";
/// v2.0: música atual no chat.
pub const NOW_TITLE: &str = "Música atual no chat";
pub const NOW_COMMAND_TOGGLE: &str = "Atualizar um comando do chat a cada música";
pub const NOW_COMMAND_NAME: &str = "Nome do comando";
pub const NOW_COMMAND_MESSAGE: &str = "Mensagem do comando";
pub const NOW_ANNOUNCE_TOGGLE: &str = "Anunciar cada música no chat";
pub const NOW_ANNOUNCE_MESSAGE: &str = "Mensagem do anúncio";
pub const NOW_ANNOUNCE_GAP: &str = "Intervalo mínimo entre anúncios";
pub const NOW_TEST: &str = "Testar";
pub const NOW_REAUTH: &str = "Reconectar autorizando";
pub const NOW_ADOPT: &str = "Usar este comando";
pub const NOW_HINT: &str = "O !currentsong do Nightbot só mostra o que o player dele toca, e a API não deixa outro app mudar isso. Um comando seu (ou um anúncio) conta a música que toca aqui, mesmo com aquele player fechado. Vão ao Nightbot só o título, o artista, o álbum, quem pediu e o link do YouTube.";
pub const NOW_SCOPES_HINT: &str = "“Reconectar autorizando” pede permissões extras só do que estiver ligado: \"commands\" (o app mexe apenas no comando acima) e \"channel_send\" (enviar mensagens como Nightbot). Para revogar, use Desconectar ou remova o app nas conexões da sua conta do Nightbot.";
pub const NIGHTBOT_UNBLOCK: &str = "Desbloquear";
pub const COOLDOWN_LABEL: &str = "Cada pessoa pode pedir 1 música a cada";
pub const REPEAT_LABEL: &str = "Ignorar música que já tocou nos últimos";
pub const OBS_SERVER_TOGGLE: &str = "Servidor local para o OBS (Browser Source)";
pub const OBS_PORT: &str = "Porta";
pub const OBS_COPY: &str = "Copiar";
pub const PARALLEL_LABEL: &str = "Downloads simultâneos";

/// Problema no Client ID/Secret digitado: (impede conectar, mensagem). `other` = o
/// outro campo (Secret igual ao ID é erro de cópia). Vazio = nada a dizer.
pub fn credential_issue(field: NightbotField, value: &str, other: &str) -> Option<(bool, &'static str)> {
    if value.is_empty() {
        return None;
    }
    let v = value.trim();
    let lower = v.to_ascii_lowercase();
    if lower.contains("://") || lower.starts_with("www.") || lower.contains("nightbot.tv") || lower.contains('/') {
        return Some((true, "Parece uma URL: cole só o código do app (o valor ao lado do nome do campo no Nightbot)"));
    }
    if v.chars().any(char::is_whitespace) {
        return Some((true, "Tem espaço no meio: copie o valor de novo, inteiro"));
    }
    if !v.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.') {
        return Some((true, "Caracteres inesperados: o Nightbot usa só letras e números"));
    }
    if v.len() < 16 {
        return Some((true, match field {
            NightbotField::ClientId => "Curto demais para um Client ID (confira se copiou inteiro)",
            NightbotField::ClientSecret => "Curto demais para um Client Secret (confira se copiou inteiro)",
        }));
    }
    if field == NightbotField::ClientSecret && v == other.trim() {
        return Some((true, "O Client Secret está igual ao Client ID: clique em \"New Secret\" no app do Nightbot"));
    }
    if v != value {
        return Some((false, "Espaço no começo/fim será removido"));
    }
    None
}

/// Cabo de áudio virtual reconhecido pelo nome do dispositivo (assistente do VOD).
pub fn virtual_cable_kind(name: &str) -> Option<&'static str> {
    let n = name.to_ascii_lowercase();
    if n.contains("voicemeeter") {
        Some("Voicemeeter")
    } else if n.contains("vb-audio") || n.contains("cable input") || n.contains("cable-a") || n.contains("cable-b") {
        Some("VB-Audio Virtual Cable")
    } else if n.contains("sonar") || n.contains("steelseries") {
        Some("SteelSeries Sonar")
    } else if n.contains("virtual audio cable") || n.contains("line 1 (virtual") {
        Some("Virtual Audio Cable")
    } else if n.contains("wave link") || n.contains("elgato") {
        Some("Elgato Wave Link")
    } else {
        None
    }
}

impl Drop for NightbotPanel {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        self.secret.zeroize();
    }
}

pub const NIGHTBOT_CONNECT: &str = "Conectar Nightbot";
pub const NIGHTBOT_DISCONNECT: &str = "Desconectar";
pub const NIGHTBOT_CANCEL: &str = "Cancelar conexão";
pub const NIGHTBOT_COPY_REDIRECT: &str = "Copiar URL de redirecionamento";
pub const NIGHTBOT_CREATE_APP: &str = "Criar app no Nightbot";
/// Ids fixos dos campos do app do Nightbot (nunca automáticos, ver `nightbot_section`).
pub const NIGHTBOT_CLIENT_ID_FIELD: &str = "nightbot_client_id";
pub const NIGHTBOT_SECRET_FIELD: &str = "nightbot_client_secret";
pub const NIGHTBOT_REDIRECT_FIELD: &str = "nightbot_redirect_uri";
/// Botão discreto ao lado do Client ID/Secret (v1.3.3); nome acessível = "Colar <campo>".
pub const NIGHTBOT_PASTE: &str = "Colar";
/// Limites dos campos do app do Nightbot (também aplicados ao "Colar").
pub const CLIENT_ID_MAX: usize = 128;
pub const CLIENT_SECRET_MAX: usize = 256;

/// Campo preenchido pelo botão "Colar".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NightbotField {
    ClientId,
    ClientSecret,
}

impl NightbotField {
    pub fn label(self) -> &'static str {
        match self {
            Self::ClientId => "Client ID",
            Self::ClientSecret => "Client Secret",
        }
    }

    pub fn max_chars(self) -> usize {
        match self {
            Self::ClientId => CLIENT_ID_MAX,
            Self::ClientSecret => CLIENT_SECRET_MAX,
        }
    }
}

/// Texto colado num campo de credencial: aparado (o site costuma levar espaço ou
/// quebra de linha junto), sem caracteres de controle e no limite do campo.
/// `None` = nada aproveitável.
pub fn pasted_credential(text: &str, max_chars: usize) -> Option<String> {
    let v: String = text.trim().chars().filter(|c| !c.is_control()).take(max_chars).collect();
    let v = v.trim_end().to_owned();
    (!v.is_empty()).then_some(v)
}
pub const THEMES_FOLDER: &str = "Abrir pasta de temas";
/// Interruptor do pool comunitário (A seguir e Configurações).
pub const POOL_TOGGLE: &str = "Repetir pedidos concluídos aleatoriamente quando a fila acabar";
pub const POOL_CLEAR: &str = "Limpar pool";

/// "Nenhuma música no pool" / "1 música no pool" / "N músicas no pool".
pub fn pool_count_label(n: usize) -> String {
    match n {
        0 => "Nenhuma música no pool".into(),
        1 => "1 música no pool".into(),
        n => format!("{n} músicas no pool"),
    }
}

/// Seção "yt-dlp" das Configurações: versão encontrada e atualização em um clique.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct YtdlpPanel {
    /// Caminho do yt-dlp em uso (`None` = não encontrado).
    pub path: Option<String>,
    /// "Empacotado (bin\\yt-dlp.exe)" / "Sistema (PATH)".
    pub origin: Option<String>,
    /// `None` = ainda consultando.
    pub version: Option<String>,
    pub updating: bool,
    /// Resultado da última atualização: (sucesso, mensagem).
    pub result: Option<(bool, String)>,
}

pub const UPDATE_YTDLP: &str = "Atualizar yt-dlp";
pub const ACCENT_THEME: &str = "Cor do tema";
pub const DUPLICATE_THEME: &str = "Duplicar tema atual como JSON";
pub const CLEAR_COVERS: &str = "Limpar cache de capas";
pub const REMOVE_UNPINNED: &str = "Remover faixas não-fixadas";
pub const OPEN_LOGS: &str = "Abrir pasta de logs";
pub const COPY_DIAG: &str = "Copiar resumo de diagnóstico";
pub const CHECK_UPDATE: &str = "Verificar atualizações do app";
pub const UPDATE_TOGGLE: &str = "Verificar novas versões automaticamente (1× por dia)";
pub const OPEN_RELEASES: &str = "Abrir página da versão";

impl Dialog {
    pub fn set_busy(&mut self, b: bool) {
        match self {
            Dialog::Create { busy, .. }
            | Dialog::Edit { busy, .. }
            | Dialog::Delete { busy, .. }
            | Dialog::AddTo { busy, .. }
            | Dialog::Duplicates { busy, .. } => *busy = b,
            Dialog::Import(p) => p.busy = b,
            Dialog::Settings { .. } | Dialog::Close { .. } | Dialog::AppUpdate { .. } => {}
        }
    }

    pub fn set_error(&mut self, e: Option<String>) {
        self.set_busy(false);
        match self {
            Dialog::Create { error, .. }
            | Dialog::Edit { error, .. }
            | Dialog::Delete { error, .. }
            | Dialog::AddTo { error, .. }
            | Dialog::Duplicates { error, .. } => *error = e,
            Dialog::Import(p) => p.error = e,
            Dialog::Settings { .. } | Dialog::Close { .. } | Dialog::AppUpdate { .. } => {}
        }
    }
}

pub enum DialogAction {
    Close,
    Create { title: String, description: String, privacy: Privacy, video_ids: Vec<String>, collaborative: bool },
    Edit { playlist_id: String, title: String, description: String },
    Delete { playlist_id: String },
    AddTo { playlist_id: String, video_ids: Vec<String> },
    /// Depois do aviso de duplicata: `skip_dups` = só as que ainda não estão lá.
    AddToConfirmed { playlist_id: String, video_ids: Vec<String> },
    NewPlaylistWith(Vec<String>),
    SaveSettings(Box<Settings>),
    /// `yt-dlp -U` (a resposta chega por `AppMsg::YtdlpUpdated`).
    UpdateYtdlp,
    /// Tema escolhido no seletor: aplicado na hora (Cancelar volta ao salvo).
    PreviewTheme(String),
    OpenThemesFolder,
    /// Abre a autorização do Nightbot no navegador padrão e espera o retorno no loopback.
    /// `scopes` = os do Song Request + os da música atual que estiverem ligados (v2.0).
    NightbotConnect { client_id: String, client_secret: String, redirect: String, scopes: String },
    /// v2.0: reconecta com as credenciais salvas pedindo os escopos da música atual
    /// (o usuário clica; nada é ampliado sozinho).
    NightbotReauthorize { scopes: String },
    /// v2.0: "Testar" da música atual (só leitura no Nightbot).
    NightbotNowTest,
    /// v2.0: "Usar este comando" (o já existente com o mesmo nome).
    NightbotNowAdopt,
    /// Desiste da autorização em andamento (o listener loopback fecha na hora).
    NightbotCancel,
    /// Copia o Redirect URI para colar no app do Nightbot.
    CopyNightbotRedirect(String),
    NightbotDisconnect,
    /// Página de apps do Nightbot (criar Client ID/Secret) no navegador padrão.
    OpenNightbotApps,
    /// Botão "Colar": substitui o campo pelo texto da área de transferência do Windows.
    NightbotPaste(NightbotField),
    NightbotPoolClear,
    /// Equalizador mexido nas Configurações: aplicado na hora (Cancelar desfaz).
    PreviewEq(crate::audio::eq::EqSettings),
    /// Dispositivo de saída escolhido: troca na hora (Cancelar desfaz).
    PreviewDevice(String),
    /// v2.0: prévia do balanço (%) e da saída mono ("Cancelar" desfaz).
    PreviewChannels { balance: i8, mono: bool },
    /// "Iniciar com o Windows" (gravado no Registro na hora).
    SetAutostart(bool),
    CreateStartMenuShortcut,
    /// Diálogo do X: `tray` = esconder na bandeja (senão sair); `remember` = salvar.
    CloseChoice { tray: bool, remember: bool },
    /// Cor de destaque mexida: aplicada na hora sobre o tema (Cancelar desfaz).
    PreviewAccent,
    /// Grava o tema atual (com o destaque) como JSON na pasta de temas.
    DuplicateTheme,
    ClearCoverCache,
    /// Apaga as faixas baixadas que não pertencem a playlists/álbuns fixados.
    RemoveUnpinnedOffline,
    OpenLogsFolder,
    /// Copia o resumo sanitizado (versões, preferências, avisos do log).
    CopyDiagnostics,
    /// Consulta a última release no GitHub agora.
    CheckAppUpdate,
    /// Atualizador assistido (v1.4): baixar + conferir + extrair.
    StartAppUpdate,
    /// Cancela o download/conferência em andamento (apaga o que baixou).
    CancelAppUpdate,
    /// Troca os arquivos e reinicia na nova versão.
    ApplyAppUpdate,
    /// Pasta da instalação no Explorer (atualização manual).
    OpenInstallFolder,
    /// Página de releases (URL fixa).
    OpenReleasesPage,
    // ---- v1.7 ----
    /// "Testar conexão": valida o token atual na API do Nightbot (pela tarefa única).
    NightbotTest,
    /// Tira uma música/artista da blacklist.
    NightbotUnblock { kind: BlockKind, value: String },
    /// Copia uma URL do overlay do OBS.
    CopyObsUrl(String),
    /// Baixa de novo no formato indicado as faixas offline guardadas no outro.
    ConvertOffline(OfflineFormat),
    /// Importação: abrir arquivo, buscar, cancelar, voltar e criar a playlist.
    ImportPickFile,
    ImportSearch,
    ImportCancel,
    ImportBack,
    ImportCreate { title: String, privacy: Privacy, video_ids: Vec<String> },
}

pub const SETTINGS_SAVE: &str = "Salvar";
/// Interruptor do diálogo "Nova playlist" (o "Collab" do site).
pub const COLLAB_TOGGLE: &str = "Playlist colaborativa (outras pessoas podem adicionar músicas)";

pub const ADD_FILTER_HINT: &str = "Buscar playlists";
pub const NEW_PLAYLIST: &str = "➕  Nova playlist";

/// Atalhos dentro do app (mostrados nas Configurações).
pub const APP_SHORTCUTS: [(&str, &str); 23] = [
    ("Espaço", "Reproduzir/pausar"),
    ("← / →", "Voltar/avançar 5 s"),
    ("↑ / ↓", "Volume +5% / −5%"),
    ("Shift+N / Shift+P", "Próxima/anterior"),
    ("Ctrl+K", "Paleta de comandos"),
    ("F", "Tocando agora (capa, fila, letra e vídeo)"),
    ("F11", "Vídeo em tela cheia (no Tocando agora)"),
    ("Shift+. / Shift+,", "Velocidade um passo acima/abaixo"),
    ("Ctrl+O", "Abrir arquivos de áudio do PC"),
    ("S", "Aleatório"),
    ("R", "Repetir (fila, faixa, desligado)"),
    ("Q", "Abrir a fila (A seguir)"),
    ("G", "Ir até a faixa atual na fila"),
    ("Ctrl+F", "Buscar"),
    ("Ctrl+Shift+F", "Filtrar a lista aberta"),
    ("L", "Curtir/descurtir"),
    ("M", "Silenciar"),
    ("T", "Modo Falar (abaixa a música)"),
    ("I", "Inspetor de áudio"),
    ("Ctrl+Z", "Desfazer a última mudança da fila"),
    ("Alt+← / Alt+→", "Navegar"),
    ("Ctrl+M", "Mini-player"),
    ("Esc", "Fechar menus/diálogos"),
];

pub const CLOSE_TITLE: &str = "Fechar o YT Music?";
pub const CLOSE_TRAY: &str = "Minimizar para a bandeja";
pub const CLOSE_EXIT: &str = "Sair do aplicativo";
pub const CLOSE_REMEMBER: &str = "Lembrar minha escolha";
pub const DUP_ADD_ANYWAY: &str = "Adicionar mesmo assim";
pub const DUP_SKIP: &str = "Só as que faltam";
pub const AUTOSTART: &str = "Iniciar com o Windows (minimizado na bandeja)";
pub const START_MENU_SHORTCUT: &str = "Criar atalho no Menu Iniciar";
pub const DEFAULT_DEVICE: &str = "Padrão do sistema";
/// v1.6: "Seguir tema do Windows" e o visualizador (Aparência).
pub const FOLLOW_SYSTEM_THEME: &str = "Seguir o modo claro/escuro do Windows";
/// v2.1.0: modo vídeo e letras.
pub const VIDEO_TITLE: &str = "Vídeo";
pub const OFFLINE_TITLE: &str = "Modo offline";
pub const EQ_TITLE: &str = "Equalizador de 10 bandas";
pub const CHANNELS_TITLE: &str = "Canais";
pub const HOTKEYS_TITLE: &str = "Atalhos globais";
pub const SHORTCUTS_TITLE: &str = "Atalhos do teclado (no app)";
pub const MODERATION_TITLE: &str = "Moderação de pedidos";
pub const OBS_TITLE: &str = "OBS";
pub const VOD_TITLE: &str = "Áudio separado para o VOD (Twitch)";
pub const DISCORD_TITLE: &str = "Discord";
pub const VIDEO_ENABLE: &str = "Permitir vídeo";
pub const VIDEO_QUALITY: &str = "Qualidade máxima do vídeo";
pub const LYRICS_TITLE: &str = "Letras";
pub const LYRICS_ROMAJI: &str = "Romanização sob cada verso (あa Romaji)";
pub const LYRICS_TRANSLATE: &str = "Tradução sob cada verso (文A Translation)";
pub const LYRICS_LANG: &str = "Traduzir para";
pub const VISUALIZER: &str = "Visualizador de áudio (barras do espectro)";
pub const EQ_ENABLE: &str = "Equalizador";

/// "Esta música já está na playlist…" (1) ou "N das M músicas já estão…".
pub fn duplicates_message(dups: usize, total: usize, playlist: &str) -> String {
    if total <= 1 {
        format!("Esta música já está na playlist \"{playlist}\". Adicionar mesmo assim?")
    } else {
        format!("{dups} das {total} músicas já estão na playlist \"{playlist}\". Adicionar mesmo assim?")
    }
}

/// Rótulo curto da banda ("31", "1k", "16k").
pub fn band_label(hz: u32) -> String {
    if hz >= 1000 {
        format!("{}k", hz / 1000)
    } else {
        hz.to_string()
    }
}

/// Playlists cujo título contém o filtro (sem diferenciar maiúsculas).
pub fn filter_playlists<'a>(playlists: &'a [(String, String)], filter: &str) -> Vec<&'a (String, String)> {
    let f = filter.trim().to_lowercase();
    playlists.iter().filter(|(_, name)| f.is_empty() || name.to_lowercase().contains(&f)).collect()
}

/// Linha "rótulo + controles": os controles sem nome acessível (combos, sliders, campos)
/// passam a ser rotulados pelo texto da linha (leitores de tela; o kittest 0.37 recusa
/// entradas sem nome). Nas Configurações, `settings::row`.
fn labeled_row<R>(ui: &mut egui::Ui, label: &str, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    ui.horizontal(|ui| {
        // v2.1.0: altura dos controles desde o começo: o rótulo fica no meio da linha.
        ui.set_min_height(30.0);
        let id = ui.label(label).id;
        ui.label_inputs_by(id, add)
    })
    .inner
}

fn hint(ui: &mut egui::Ui, text: impl Into<String>) {
    ui.label(egui::RichText::new(text.into()).font(theme::font(12.0)).color(theme::text_dim()));
}

/// v1.5: rótulos das opções (os testes de UI clicam por eles).
pub const AUTOPLAY_TOGGLE: &str = "Reprodução automática";
pub const CROSSFADE_PLAYLISTS: &str = "Usar crossfade também em playlists ordenadas";
pub const PAUSE_ON_DEVICE_LOSS: &str = "Pausar se a saída escolhida desconectar";
pub const KEEP_AWAKE: &str = "Impedir a suspensão do Windows enquanto a música toca";
pub const VIDEO_HINT: &str = "O seletor Música | Vídeo fica sobre a capa; em Vídeo, o app procura o clipe oficial quando o YouTube não o informa. Em Música, nada de vídeo é buscado nem baixado.";
/// v2.1.2: por que os atalhos globais nascem desligados (a decisão está em `Settings::global_hotkeys`).
pub const HOTKEYS_HINT: &str = "Vêm desligados: um atalho global toma a combinação de todos os programas do Windows, e Ctrl+Alt equivale a AltGr em vários teclados. As teclas de mídia já funcionam sem isto.";
pub const HOTKEYS_TOGGLE: &str = "Ativar atalhos globais";
/// v2.0: rótulos da seção Canais e do Modo Falar (também na paleta e nos testes).
pub const BALANCE: &str = "Balanço";
pub const MONO: &str = "Saída mono";
pub const PRESERVE_PITCH: &str = "Preservar o tom ao mudar a velocidade";
pub const PRESERVE_PITCH_HINT: &str = "Ligado (padrão): acelerar ou desacelerar mantém o tom natural da voz e dos instrumentos — ideal para podcasts, entrevistas, lives e audiobooks; em música com muitos ataques pode surgir um leve eco. Desligado: a velocidade muda o tom junto, como uma fita acelerada. Em 1× os dois modos soam iguais e nada é processado.";
pub const DUCK_TITLE: &str = "Modo Falar";

/// Atualizador assistido (modal do aviso ⬆ e Sistema & Diagnóstico): instalar,
/// progresso com cancelar, reiniciar, ou o caminho manual.
pub fn update_flow(ui: &mut egui::Ui, package: Option<Option<u64>>, flow: &UpdateFlow) -> Option<DialogAction> {
    let mut action = None;
    let primary = |ui: &mut egui::Ui, text: &str| {
        let btn = egui::Button::new(egui::RichText::new(text).font(theme::font_bold(13.0)).color(theme::on_accent()))
            .fill(theme::accent_fill())
            .min_size(vec2(0.0, 30.0));
        ui.add(btn).on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
    };
    let busy_line = |ui: &mut egui::Ui, text: &str, action: &mut Option<DialogAction>, cancel: bool| {
        ui.horizontal(|ui| {
            ui.add(egui::Spinner::new().size(16.0));
            ui.label(egui::RichText::new(text).font(theme::font(13.0)).color(theme::text_dim()));
            if cancel && ui.button(UPDATE_CANCEL).clicked() {
                *action = Some(DialogAction::CancelAppUpdate);
            }
        });
    };
    match flow {
        UpdateFlow::Idle | UpdateFlow::Failed(_) => {
            if let UpdateFlow::Failed(e) = flow {
                ui.add(egui::Label::new(egui::RichText::new(e).font(theme::font(13.0)).color(theme::error())).wrap());
                ui.add_space(4.0);
            }
            ui.horizontal_wrapped(|ui| {
                match package {
                    Some(size) => {
                        if primary(ui, UPDATE_INSTALL) {
                            action = Some(DialogAction::StartAppUpdate);
                        }
                        let what = match size {
                            Some(size) => format!("pacote Windows x64, {}", mb_label(size)),
                            None => "pacote Windows x64 (tamanho conferido no download)".to_owned(),
                        };
                        ui.label(egui::RichText::new(what).font(theme::font(12.0)).color(theme::text_dim()));
                    }
                    None => hint(ui, "Esta versão não publicou o pacote Windows x64: baixe pela página da versão."),
                }
                if ui.button(OPEN_RELEASES).clicked() {
                    action = Some(DialogAction::OpenReleasesPage);
                }
            });
        }
        UpdateFlow::Downloading { done, total } => {
            let frac = if *total > 0 { (*done as f32 / *total as f32).clamp(0.0, 1.0) } else { 0.0 };
            // Barra própria: trilho `progress_track` visível em qualquer tema (o
            // fundo padrão do egui sumia no modal escuro) + texto centralizado.
            let text = format!("{} de {}  ({:.0}%)", mb_label(*done), mb_label(*total), frac * 100.0);
            let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width().min(420.0), 22.0), egui::Sense::hover());
            let p = ui.painter();
            p.rect_filled(rect, 11, theme::progress_track());
            if frac > 0.0 {
                let fill = egui::Rect::from_min_size(rect.min, vec2((rect.width() * frac).max(22.0), rect.height()));
                p.rect_filled(fill, 11, theme::accent());
            }
            p.text(rect.center(), egui::Align2::CENTER_CENTER, &text, theme::font(12.0), theme::text());
            resp.widget_info(|| {
                let mut info = egui::WidgetInfo::labeled(egui::Role::ProgressIndicator, true, &text);
                info.value = Some(f64::from((frac * 100.0).floor()));
                info
            });
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("Baixando do GitHub…").font(theme::font(13.0)).color(theme::text_dim()));
                if ui.button(UPDATE_CANCEL).clicked() {
                    action = Some(DialogAction::CancelAppUpdate);
                }
            });
        }
        UpdateFlow::Verifying => busy_line(ui, "Conferindo o SHA-256 do pacote…", &mut action, true),
        UpdateFlow::Extracting => busy_line(ui, "Extraindo com segurança (sem caminhos fora da pasta)…", &mut action, true),
        UpdateFlow::Applying => busy_line(ui, "Trocando os arquivos e reiniciando…", &mut action, false),
        UpdateFlow::Ready(v) => {
            ui.label(egui::RichText::new(format!("Versão {v} baixada e conferida (SHA-256 ok)")).font(theme::font_bold(13.0)).color(theme::offline()));
            hint(ui, "O app fecha e abre de novo na nova versão; configurações, sessão, pool e downloads ficam como estão.");
            ui.add_space(4.0);
            if primary(ui, UPDATE_RESTART) {
                action = Some(DialogAction::ApplyAppUpdate);
            }
        }
        UpdateFlow::Manual(msg) => {
            ui.add(egui::Label::new(egui::RichText::new(msg).font(theme::font(13.0)).color(theme::error())).wrap());
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                if ui.button(UPDATE_OPEN_FOLDER).clicked() {
                    action = Some(DialogAction::OpenInstallFolder);
                }
                if ui.button(OPEN_RELEASES).clicked() {
                    action = Some(DialogAction::OpenReleasesPage);
                }
            });
        }
    }
    action
}

fn header(ui: &mut egui::Ui, title: &str) {
    ui.label(egui::RichText::new(title).font(theme::font_bold(20.0)));
    ui.add_space(10.0);
}

fn footer(ui: &mut egui::Ui, busy: bool, error: &Option<String>, confirm: &str, danger: bool) -> (bool, bool) {
    if let Some(e) = error {
        ui.colored_label(theme::error(), e);
    }
    ui.add_space(8.0);
    let mut ok = false;
    let mut cancel = false;
    ui.horizontal(|ui| {
        if busy {
            ui.add(egui::Spinner::new().size(18.0));
            return;
        }
        if ui.add(egui::Button::new("Cancelar").min_size(vec2(90.0, 32.0))).clicked() {
            cancel = true;
        }
        let fill = if danger { theme::danger() } else { theme::text() };
        let color = if danger { theme::on_dark() } else { theme::on_light() };
        let btn = egui::Button::new(egui::RichText::new(confirm).color(color)).fill(fill).min_size(vec2(110.0, 32.0));
        if ui.add(btn).clicked() {
            ok = true;
        }
    });
    (ok, cancel)
}

/// v1.7: "Importar lista de músicas" — colar/abrir, buscar e revisar antes de criar.
fn import_dialog(ui: &mut egui::Ui, p: &mut ImportPanel) -> Option<DialogAction> {
    let mut action = None;
    header(ui, IMPORT_TITLE);
    let list_h = (ui.ctx().content_rect().height() - 330.0).clamp(120.0, 340.0);
    let primary = |ui: &mut egui::Ui, text: &str, enabled: bool| {
        let btn = egui::Button::new(egui::RichText::new(text).font(theme::font_bold(13.0)).color(theme::on_accent()))
            .fill(theme::accent_fill())
            .min_size(vec2(0.0, 32.0));
        ui.add_enabled(enabled, btn).clicked()
    };
    match p.stage {
        ImportStage::Input => {
            hint(ui, "Uma música por linha, como \"Artista - Música\" (numeração e marcadores são ignorados). Também abre .csv (Exportify/Spotify: colunas Track Name e Artist Name(s)) e .txt.");
            ui.add_space(4.0);
            let l = ui.label("Lista de músicas").id;
            egui::ScrollArea::vertical().id_salt("import-text").max_height(list_h).show(ui, |ui| {
                let r = ui
                    .add(
                        egui::TextEdit::multiline(&mut p.text)
                            .id(egui::Id::unique(IMPORT_TEXT_FIELD))
                            .hint_text("Queen - Bohemian Rhapsody\nLegião Urbana - Tempo Perdido")
                            .desired_rows(10)
                            .desired_width(f32::INFINITY)
                            .char_limit(IMPORT_TEXT_MAX),
                    )
                    .labelled_by(l);
                if r.changed() {
                    p.source = None;
                    p.recount();
                }
            });
            ui.horizontal(|ui| {
                if ui.button(IMPORT_OPEN_FILE).clicked() {
                    action = Some(DialogAction::ImportPickFile);
                }
                let mut text = match p.count {
                    0 => "Nenhuma música reconhecida ainda".to_owned(),
                    1 => "1 música reconhecida".to_owned(),
                    n => format!("{n} músicas reconhecidas"),
                };
                if p.count >= crate::api::import::MAX_ENTRIES {
                    text.push_str(&format!(" (máximo {})", crate::api::import::MAX_ENTRIES));
                }
                if let Some(s) = &p.source {
                    text.push_str(&format!("  •  {s}"));
                }
                ui.add(egui::Label::new(egui::RichText::new(text).font(theme::font(13.0)).color(theme::text_dim())).truncate());
            });
            if let Some(e) = &p.error {
                ui.add(egui::Label::new(egui::RichText::new(e).font(theme::font(13.0)).color(theme::error())).wrap());
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.add(egui::Button::new("Cancelar").min_size(vec2(90.0, 32.0))).clicked() {
                    action = Some(DialogAction::Close);
                }
                if primary(ui, IMPORT_SEARCH, p.count > 0) {
                    action = Some(DialogAction::ImportSearch);
                }
            });
        }
        ImportStage::Searching => {
            let (done, found) = p.progress();
            let total = p.rows.len().max(1);
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new().size(16.0));
                ui.label(egui::RichText::new(format!("Procurando {} de {}…  ({found} encontradas)", (done + 1).min(total), total)).font(theme::font(14.0)));
            });
            ui.add_space(4.0);
            ui.add(egui::ProgressBar::new(done as f32 / total as f32).desired_height(6.0).fill(theme::accent()));
            ui.add_space(8.0);
            if ui.add(egui::Button::new(IMPORT_CANCEL_SEARCH).min_size(vec2(0.0, 30.0))).clicked() {
                action = Some(DialogAction::ImportCancel);
            }
        }
        ImportStage::Review => {
            let (_, found) = p.progress();
            let missing = p.rows.len() - found;
            let mut summary = format!("{found} de {} encontradas no YouTube Music", p.rows.len());
            if missing > 0 {
                summary.push_str(&format!("  •  {missing} sem resultado (ficam de fora)"));
            }
            ui.label(egui::RichText::new(summary).font(theme::font_bold(14.0)));
            hint(ui, "Desmarque o que não quiser. O resultado escolhido é o mais parecido com artista e título (versões ao vivo, karaokê e cover só entram quando a linha pede).");
            ui.add_space(4.0);
            egui::ScrollArea::vertical().id_salt("import-review").max_height(list_h).auto_shrink([false, true]).show_rows(ui, 40.0, p.rows.len(), |ui, range| {
                for r in &mut p.rows[range] {
                    ui.allocate_ui_with_layout(vec2(ui.available_width(), 38.0), egui::Layout::top_down(egui::Align::Min), |ui| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        let label = egui::RichText::new(r.entry.label()).font(theme::font(13.0));
                        ui.add_enabled(r.found.is_some(), egui::Checkbox::new(&mut r.include, label));
                        let (text, color) = match (&r.found, r.failed) {
                            (Some(m), _) => (format!("→ {} — {}", m.track.title, m.track.artist), theme::text_dim()),
                            (None, true) => ("falha na busca (rede)".to_owned(), theme::error()),
                            (None, false) => ("não encontrada".to_owned(), theme::error()),
                        };
                        ui.horizontal(|ui| {
                            ui.add_space(26.0);
                            ui.add(egui::Label::new(egui::RichText::new(text).font(theme::font(12.0)).color(color)).truncate());
                        });
                    });
                }
            });
            ui.add_space(6.0);
            let l = ui.label("Nome da playlist").id;
            ui.add(egui::TextEdit::singleline(&mut p.title).id(egui::Id::unique("import_title")).desired_width(f32::INFINITY).char_limit(150)).labelled_by(l);
            labeled_row(ui, "Privacidade", |ui| {
                egui::ComboBox::from_id_salt("import-privacy").selected_text(p.privacy.label()).show_ui(ui, |ui| {
                    for v in [Privacy::Private, Privacy::Unlisted, Privacy::Public] {
                        ui.selectable_value(&mut p.privacy, v, v.label());
                    }
                });
            });
            if let Some(e) = &p.error {
                ui.add(egui::Label::new(egui::RichText::new(e).font(theme::font(13.0)).color(theme::error())).wrap());
            }
            ui.add_space(8.0);
            let ids = p.video_ids();
            ui.horizontal(|ui| {
                if p.busy {
                    ui.add(egui::Spinner::new().size(18.0));
                    ui.label(egui::RichText::new("Criando a playlist na sua conta…").font(theme::font(13.0)).color(theme::text_dim()));
                    return;
                }
                if ui.add(egui::Button::new(IMPORT_BACK).min_size(vec2(0.0, 32.0))).clicked() {
                    action = Some(DialogAction::ImportBack);
                }
                let ok = !ids.is_empty() && !p.title.trim().is_empty();
                if primary(ui, &format!("{IMPORT_CREATE} ({})", ids.len()), ok) {
                    action = Some(DialogAction::ImportCreate { title: p.title.trim().to_owned(), privacy: p.privacy, video_ids: ids.clone() });
                }
            });
        }
    }
    action
}

/// Desenha o diálogo aberto. `playlists` = (id, título) da biblioteca do usuário
/// (`loading` = ainda sincronizando com a conta).
pub fn show(ctx: &egui::Context, dialog: &mut Dialog, playlists: &[(String, String)], loading: bool) -> Option<DialogAction> {
    let mut action = None;
    let modal = widgets::modal(ctx, "playlist-dialog").show(ctx, |ui| {
        // Configurações têm geometria própria (fixa, 2 colunas); os demais, 420 px.
        if !matches!(dialog, Dialog::Settings { .. }) {
            ui.set_width(match dialog {
                Dialog::AppUpdate { .. } => 460.0,
                Dialog::Import(_) => 560.0_f32.min(ui.ctx().content_rect().width() - 88.0),
                _ => 420.0,
            });
        }
        match dialog {
            Dialog::Create { title, description, privacy, video_ids, collaborative, busy, error } => {
                header(ui, "Nova playlist");
                let l = ui.label("Título").id;
                ui.add(egui::TextEdit::singleline(title).desired_width(f32::INFINITY).char_limit(150)).labelled_by(l);
                let l = ui.label("Descrição").id;
                ui.add(egui::TextEdit::multiline(description).desired_rows(3).desired_width(f32::INFINITY)).labelled_by(l);
                labeled_row(ui, "Privacidade", |ui| {
                    egui::ComboBox::from_id_salt("privacy").selected_text(privacy.label()).show_ui(ui, |ui| {
                        for p in [Privacy::Private, Privacy::Unlisted, Privacy::Public] {
                            ui.selectable_value(privacy, p, p.label());
                        }
                    });
                });
                ui.checkbox(collaborative, COLLAB_TOGGLE);
                if *collaborative {
                    hint(ui, "Convide pessoas pelo link em \"Gerenciar colaboração\" na página da playlist.");
                }
                if !video_ids.is_empty() {
                    ui.label(egui::RichText::new(format!("{} música(s) serão adicionadas", video_ids.len())).color(theme::text_dim()));
                }
                let (ok, cancel) = footer(ui, *busy, error, "Criar", false);
                if ok {
                    action = Some(DialogAction::Create {
                        title: title.clone(),
                        description: description.clone(),
                        privacy: *privacy,
                        video_ids: video_ids.clone(),
                        collaborative: *collaborative,
                    });
                } else if cancel {
                    action = Some(DialogAction::Close);
                }
            }
            Dialog::Edit { playlist_id, title, description, busy, error } => {
                header(ui, "Editar playlist");
                let l = ui.label("Título").id;
                ui.add(egui::TextEdit::singleline(title).desired_width(f32::INFINITY).char_limit(150)).labelled_by(l);
                let l = ui.label("Descrição").id;
                ui.add(egui::TextEdit::multiline(description).desired_rows(3).desired_width(f32::INFINITY)).labelled_by(l);
                let (ok, cancel) = footer(ui, *busy, error, "Salvar", false);
                if ok {
                    action = Some(DialogAction::Edit {
                        playlist_id: playlist_id.clone(),
                        title: title.clone(),
                        description: description.clone(),
                    });
                } else if cancel {
                    action = Some(DialogAction::Close);
                }
            }
            Dialog::Delete { playlist_id, title, busy, error } => {
                header(ui, "Excluir playlist?");
                ui.label(format!("\"{title}\" será excluída da sua conta do YouTube Music. Isso não pode ser desfeito."));
                let (ok, cancel) = footer(ui, *busy, error, "Excluir", true);
                if ok {
                    action = Some(DialogAction::Delete { playlist_id: playlist_id.clone() });
                } else if cancel {
                    action = Some(DialogAction::Close);
                }
            }
            Dialog::AddTo { label, video_ids, filter, busy, error } => {
                header(ui, "Adicionar à playlist");
                ui.label(egui::RichText::new(label.as_str()).color(theme::text_dim()));
                ui.add_space(6.0);
                let search = ui
                    .add(egui::TextEdit::singleline(filter).hint_text(ADD_FILTER_HINT).desired_width(f32::INFINITY).char_limit(80))
                    .accessible_name("Filtrar playlists"); // v1.7.1: só a dica não nomeia o campo
                if !ui.memory(|m| m.focused().is_some()) {
                    search.request_focus();
                }
                ui.add_space(6.0);
                if widgets::pill(ui, NEW_PLAYLIST, false).clicked() {
                    action = Some(DialogAction::NewPlaylistWith(video_ids.clone()));
                }
                ui.add_space(6.0);
                let shown = filter_playlists(playlists, filter);
                if loading && playlists.is_empty() {
                    ui.add(egui::Spinner::new().size(18.0));
                } else if shown.is_empty() {
                    let msg = if playlists.is_empty() { "Nenhuma playlist na biblioteca." } else { "Nenhuma playlist com esse nome." };
                    ui.label(egui::RichText::new(msg).color(theme::text_dim()));
                }
                egui::ScrollArea::vertical().max_height(320.0).show_rows(ui, 34.0, shown.len(), |ui, range| {
                    for (id, name) in &shown[range] {
                        let btn = egui::Button::new(name.as_str()).min_size(vec2(ui.available_width(), 30.0)).frame(false);
                        if ui.add_enabled(!*busy, btn).clicked() {
                            action = Some(DialogAction::AddTo { playlist_id: id.clone(), video_ids: video_ids.clone() });
                        }
                    }
                });
                // Enter com um único resultado adiciona direto.
                if search.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) && shown.len() == 1 && !*busy {
                    action = Some(DialogAction::AddTo { playlist_id: shown[0].0.clone(), video_ids: video_ids.clone() });
                }
                let (_, cancel) = footer(ui, *busy, error, "Fechar", false);
                if cancel {
                    action = Some(DialogAction::Close);
                }
            }
            Dialog::Settings { draft, storage, ytdlp, nightbot, themes, system, about, tab } => {
                action = super::settings::settings_form(ui, draft, storage, ytdlp, nightbot, themes, system, about, tab)
            }
            Dialog::Close { remember } => {
                header(ui, CLOSE_TITLE);
                ui.label("A música pode continuar tocando com a janela escondida na bandeja (ícone perto do relógio).");
                ui.add_space(8.0);
                ui.checkbox(remember, CLOSE_REMEMBER);
                hint(ui, "Dá para mudar depois em Configurações › Geral & Janela.");
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.add(egui::Button::new("Cancelar").min_size(vec2(90.0, 32.0))).clicked() {
                        action = Some(DialogAction::Close);
                    }
                    if ui.add(egui::Button::new(CLOSE_EXIT).min_size(vec2(110.0, 32.0))).clicked() {
                        action = Some(DialogAction::CloseChoice { tray: false, remember: *remember });
                    }
                    let btn = egui::Button::new(egui::RichText::new(CLOSE_TRAY).color(theme::on_light()))
                        .fill(theme::text())
                        .min_size(vec2(110.0, 32.0));
                    if ui.add(btn).clicked() {
                        action = Some(DialogAction::CloseChoice { tray: true, remember: *remember });
                    }
                });
            }
            Dialog::AppUpdate { version, package, flow } => {
                header(ui, UPDATE_TITLE);
                ui.label(
                    egui::RichText::new(format!("Versão {} → {version}", crate::api::github::CURRENT)).font(theme::font_bold(15.0)),
                );
                ui.add_space(4.0);
                hint(
                    ui,
                    "Baixa o pacote oficial do GitHub, confere o SHA-256 antes de extrair e troca os arquivos da pasta do app. Configurações, sessão, pool e downloads (%APPDATA%\\ytmusic-rs) não mudam.",
                );
                ui.add_space(10.0);
                if let Some(a) = update_flow(ui, *package, flow) {
                    action = Some(a);
                }
                ui.add_space(10.0);
                if !matches!(flow, UpdateFlow::Applying) {
                    let close = ui.add(egui::Button::new(UPDATE_CLOSE).min_size(vec2(90.0, 30.0)));
                    if flow.busy() {
                        close.clone().on_hover_text("O download continua; acompanhe em Configurações › Sistema & Diagnóstico");
                    }
                    if close.clicked() {
                        action = Some(DialogAction::Close);
                    }
                }
            }
            Dialog::Import(p) => action = import_dialog(ui, p),
            Dialog::Duplicates { playlist_id, playlist, video_ids, dups, busy, error } => {
                header(ui, "Música repetida");
                ui.label(duplicates_message(dups.len(), video_ids.len(), playlist));
                if let Some(e) = error {
                    ui.colored_label(theme::error(), e.as_str());
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if *busy {
                        ui.add(egui::Spinner::new().size(18.0));
                        return;
                    }
                    if ui.add(egui::Button::new("Cancelar").min_size(vec2(90.0, 32.0))).clicked() {
                        action = Some(DialogAction::Close);
                    }
                    let missing: Vec<String> = video_ids.iter().filter(|v| !dups.contains(v)).cloned().collect();
                    if !missing.is_empty() && ui.add(egui::Button::new(DUP_SKIP).min_size(vec2(110.0, 32.0))).clicked() {
                        action = Some(DialogAction::AddToConfirmed { playlist_id: playlist_id.clone(), video_ids: missing });
                    }
                    let btn = egui::Button::new(egui::RichText::new(DUP_ADD_ANYWAY).color(theme::on_light()))
                        .fill(theme::text())
                        .min_size(vec2(110.0, 32.0));
                    if ui.add(btn).clicked() {
                        action = Some(DialogAction::AddToConfirmed { playlist_id: playlist_id.clone(), video_ids: video_ids.clone() });
                    }
                });
            }
        }
    });
    if modal.should_close() && action.is_none() {
        let busy = matches!(dialog,
            Dialog::Create { busy: true, .. } | Dialog::Edit { busy: true, .. }
            | Dialog::Delete { busy: true, .. } | Dialog::AddTo { busy: true, .. } | Dialog::Duplicates { busy: true, .. })
            || matches!(dialog, Dialog::Import(p) if p.busy || p.stage == ImportStage::Searching);
        if !busy {
            action = Some(DialogAction::Close);
        }
    }
    action
}
