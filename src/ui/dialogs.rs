//! Diálogos modais: mutações de playlist e Configurações.
//! `DialogAction::*` (resultado) é distinto de `Dialog::*` (estado do formulário).

use eframe::egui::{self, vec2};

use super::theme;
use super::widgets;
use crate::audio::eq::{EqPreset, BANDS, MAX_TENTHS};
use crate::models::{
    AudioQuality, BlockEntry, BlockKind, CloseAction, LyricsStyle, NightbotFallback, OfflineFormat, Privacy, Settings, VideoQuality, LYRICS_LANGS,
    MAX_CROSSFADE_SECS, MAX_OFFLINE_PARALLEL, MAX_RECONNECT_SECS, MAX_REPEAT_MINUTES, MAX_REQUEST_MINUTES, MAX_USER_COOLDOWN_MINUTES,
};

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
pub const NOW_HINT: &str = "O !currentsong do próprio Nightbot só mostra o que o player dele toca — com o player fechado, a API não deixa nenhum app definir a música atual. Este comando é a alternativa: funciona com o player fechado e quem o digitar no chat vê a música que toca aqui. O app envia ao Nightbot só o título, o artista, o álbum, quem pediu e o link do YouTube da música atual.";
pub const NOW_SCOPES_HINT: &str = "Permissões extras, pedidas só quando você clica em \"Reconectar autorizando\" com o recurso ligado: o comando usa \"commands\" (ver, criar e editar os comandos do canal; o app só mexe no comando acima) e o anúncio usa \"channel_send\" (enviar mensagens como Nightbot). Para parar, desmarque a opção; para revogar o acesso, use Desconectar ou remova o app nas conexões da sua conta do Nightbot.";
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
pub const APP_SHORTCUTS: [(&str, &str); 20] = [
    ("Espaço", "Reproduzir/pausar"),
    ("← / →", "Voltar/avançar 5 s"),
    ("↑ / ↓", "Volume +5% / −5%"),
    ("Shift+N / Shift+P", "Próxima/anterior"),
    ("Ctrl+K", "Paleta de comandos"),
    ("F", "Tocando agora (capa e letra em tela cheia)"),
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
pub const VIDEO_ENABLE: &str = "Permitir reprodução de vídeo (usa mais CPU/GPU e banda)";
pub const VIDEO_QUALITY: &str = "Qualidade máxima do vídeo";
pub const LYRICS_TITLE: &str = "Letras";
pub const LYRICS_ROMAJI: &str = "Mostrar a romanização sob cada verso (あa Romaji)";
pub const LYRICS_TRANSLATE: &str = "Mostrar a tradução sob cada verso (文A Translation)";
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

/// Linha "rótulo + controles": os controles sem nome acessível (combos, sliders,
/// campos) passam a ser rotulados pelo texto da linha (leitores de tela; o
/// kittest 0.37 recusa entradas sem nome).
fn labeled_row<R>(ui: &mut egui::Ui, label: &str, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    ui.horizontal(|ui| {
        // v2.1.0: altura dos controles desde o começo: o rótulo fica no meio da linha.
        ui.set_min_height(30.0);
        let id = ui.label(label).id;
        ui.label_inputs_by(id, add)
    })
    .inner
}

/// v2.0 (`--shots`): título da seção que a aba aberta mantém no topo.
pub const SHOTS_SETTINGS_ANCHOR: &str = "shots-settings-anchor";

fn section(ui: &mut egui::Ui, title: &str) {
    ui.add_space(14.0);
    let r = ui.label(egui::RichText::new(title).font(theme::font_bold(15.0)));
    if ui.ctx().data(|d| d.get_temp::<String>(egui::Id::unique(SHOTS_SETTINGS_ANCHOR))).as_deref() == Some(title) {
        r.scroll_to_me(Some(egui::Align::Min));
    }
    ui.add_space(2.0);
}

fn hint(ui: &mut egui::Ui, text: impl Into<String>) {
    ui.label(egui::RichText::new(text.into()).font(theme::font(12.0)).color(theme::text_dim()));
}

/// Categorias das Configurações (menu lateral, como Spotify/Discord/VS Code).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SettingsTab {
    #[default]
    General,
    Playback,
    Audio,
    Appearance,
    Integrations,
    System,
}

impl SettingsTab {
    pub const ALL: [SettingsTab; 6] = [
        SettingsTab::General,
        SettingsTab::Playback,
        SettingsTab::Audio,
        SettingsTab::Appearance,
        SettingsTab::Integrations,
        SettingsTab::System,
    ];

    pub fn label(self) -> &'static str {
        match self {
            SettingsTab::General => "Geral & Janela",
            SettingsTab::Playback => "Reprodução & Offline",
            SettingsTab::Audio => "Áudio & Equalizador",
            SettingsTab::Appearance => "Aparência & Atalhos",
            SettingsTab::Integrations => "Integrações",
            SettingsTab::System => "Sistema & Diagnóstico",
        }
    }
}

/// Largura máxima do modal de Configurações e do menu lateral.
pub const SETTINGS_W: f32 = 780.0;
const NAV_W: f32 = 196.0;
/// Coluna dos valores dos sliders: largura fixa (o número muda, a linha não).
const VALUE_W: f32 = 70.0;
pub const AUTOPLAY_TOGGLE: &str = "Reprodução automática (rádio ao tocar uma música avulsa e recomendações no fim da fila)";
/// v1.5: rótulos das opções novas (os testes de UI clicam por eles).
pub const CROSSFADE_PLAYLISTS: &str = "Usar crossfade também em playlists ordenadas";
pub const PAUSE_ON_DEVICE_LOSS: &str = "Pausar reprodução se o dispositivo de saída escolhido desconectar";
pub const KEEP_AWAKE: &str = "Impedir a suspensão do Windows enquanto a música toca";

/// Geometria fixa do modal: (largura, altura do painel de conteúdo). Só depende
/// do tamanho da janela, nunca do conteúdo — nada de auto-resize por frame.
pub fn settings_geometry(screen: egui::Rect) -> (f32, f32) {
    let w = (screen.width() - 48.0).clamp(560.0, SETTINGS_W);
    // Cabeçalho + rodapé + margens do modal ≈ 190 px: em janelas baixas (900×560)
    // o painel encolhe para o diálogo inteiro caber na tela.
    let h = (screen.height() - 190.0).clamp(200.0, 470.0);
    (w, h)
}

/// Item do menu lateral (com `WidgetInfo` de aba para leitores de tela/kittest).
fn nav_item(ui: &mut egui::Ui, label: &str, selected: bool) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 34.0), egui::Sense::click());
    if selected {
        ui.painter().rect_filled(rect, 6, theme::row_active());
        let bar = egui::Rect::from_min_size(rect.min + vec2(0.0, 7.0), vec2(3.0, rect.height() - 14.0));
        ui.painter().rect_filled(bar, 2, theme::accent());
    } else if resp.hovered() {
        ui.painter().rect_filled(rect, 6, theme::row_hover());
    }
    let (font, color) = if selected { (theme::font_bold(14.0), theme::text()) } else { (theme::font(14.0), theme::text_dim()) };
    ui.painter().text(rect.left_center() + vec2(14.0, 0.0), egui::Align2::LEFT_CENTER, label, font, color);
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Tab, true, selected, label));
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Valor de slider em caixa de largura fixa (ex.: `format!("{:+5.1} dB", v)`).
fn slider_value(ui: &mut egui::Ui, text: String) {
    ui.add_sized(vec2(VALUE_W, 18.0), egui::Label::new(egui::RichText::new(text).font(theme::font(13.0))).truncate());
}

/// Linha "rótulo + slider + valor fixo": a largura não muda durante o arraste.
fn slider_row(ui: &mut egui::Ui, label: &str, add: impl FnOnce(&mut egui::Ui) -> String) {
    labeled_row(ui, label, |ui| {
        let text = add(ui);
        slider_value(ui, text);
    });
}

/// Erro que impede salvar (atalhos globais inválidos, Discord sem ID, v2.0: nome
/// ou mensagem da música atual inválidos).
fn settings_error(draft: &Settings) -> Option<String> {
    use crate::nightbot::now_command as nc;
    if draft.nightbot_now_command {
        if let Err(e) = nc::validate_command_name(draft.nightbot_now_name.trim()) {
            return Some(format!("Nome do comando do Nightbot: {e}"));
        }
        if let Err(e) = nc::validate_template(&draft.nightbot_now_template) {
            return Some(format!("Mensagem do comando do Nightbot: {e}"));
        }
    }
    if draft.nightbot_announce {
        if let Err(e) = nc::validate_template(&draft.nightbot_announce_template) {
            return Some(format!("Mensagem do anúncio do Nightbot: {e}"));
        }
    }
    #[cfg(windows)]
    if draft.global_hotkeys {
        if let Err(e) = crate::os::tray::parse_hotkeys(&draft.hotkeys) {
            return Some(e);
        }
    }
    let id = draft.discord_app_id.trim();
    let builtin = crate::os::discord::DEFAULT_APP_ID.is_some();
    if draft.discord_rpc && !(crate::os::discord::valid_app_id(id) || (id.is_empty() && builtin)) {
        return Some("Discord: informe um Application ID numérico".to_owned());
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn settings_form(
    ui: &mut egui::Ui,
    draft: &mut Settings,
    storage: &mut StoragePanel,
    ytdlp: &YtdlpPanel,
    nightbot: &mut NightbotPanel,
    themes: &[(String, String)],
    system: &mut SystemPanel,
    about: &AboutPanel,
    tab: &mut SettingsTab,
) -> Option<DialogAction> {
    let (width, body_h) = settings_geometry(ui.ctx().content_rect());
    ui.set_width(width);
    header(ui, "Configurações");
    let mut action = None;
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.allocate_ui_with_layout(vec2(NAV_W, body_h), egui::Layout::top_down(egui::Align::Min), |ui| {
            ui.set_min_size(vec2(NAV_W, body_h));
            ui.spacing_mut().item_spacing.y = 2.0;
            for t in SettingsTab::ALL {
                if nav_item(ui, t.label(), *tab == t).clicked() {
                    *tab = t;
                }
            }
        });
        ui.add_space(12.0);
        let (line, _) = ui.allocate_exact_size(vec2(1.0, body_h), egui::Sense::hover());
        ui.painter().vline(line.center().x, line.y_range(), egui::Stroke::new(1.0_f32, theme::separator()));
        ui.add_space(16.0);
        let content_w = ui.available_width();
        ui.allocate_ui_with_layout(vec2(content_w, body_h), egui::Layout::top_down(egui::Align::Min), |ui| {
            ui.set_min_size(vec2(content_w, body_h));
            ui.set_max_size(vec2(content_w, body_h));
            egui::ScrollArea::vertical()
                .id_salt(("settings-tab", *tab as u8))
                .max_height(body_h)
                .min_scrolled_height(body_h)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
                    ui.spacing_mut().slider_width = 200.0;
                    ui.set_width(ui.available_width() - 14.0);
                    ui.label(egui::RichText::new(tab.label()).font(theme::font_bold(18.0)));
                    ui.add_space(4.0);
                    action = match *tab {
                        SettingsTab::General => general_tab(ui, draft, system),
                        SettingsTab::Playback => playback_tab(ui, draft, storage),
                        SettingsTab::Audio => audio_section(ui, draft, system),
                        SettingsTab::Appearance => appearance_tab(ui, draft, themes),
                        SettingsTab::Integrations => integrations_tab(ui, draft, nightbot, system),
                        SettingsTab::System => system_tab(ui, draft, ytdlp, about),
                    };
                    ui.add_space(8.0);
                });
        });
    });
    // O rodapé é desenhado em TODO frame, inclusive quando um controle acabou de
    // mudar (prévia de EQ, autostart…). Antes, o `return` antecipado pulava o
    // rodapé nesse frame: o modal encolhia, recentralizava e a tela "tremia".
    let error = settings_error(draft);
    let (ok, cancel) = settings_footer(ui, error.as_deref());
    if action.is_some() {
        action
    } else if ok && error.is_none() {
        Some(DialogAction::SaveSettings(Box::new(draft.clone())))
    } else if cancel {
        Some(DialogAction::Close)
    } else {
        None
    }
}

/// Rodapé fixo: altura constante com ou sem erro (o erro fica na mesma linha).
fn settings_footer(ui: &mut egui::Ui, error: Option<&str>) -> (bool, bool) {
    ui.add_space(10.0);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), egui::Sense::hover());
    ui.painter().hline(rect.x_range(), rect.center().y, egui::Stroke::new(1.0_f32, theme::separator()));
    ui.add_space(10.0);
    let mut ok = false;
    let mut cancel = false;
    ui.allocate_ui_with_layout(vec2(ui.available_width(), 32.0), egui::Layout::right_to_left(egui::Align::Center), |ui| {
        let btn = egui::Button::new(egui::RichText::new(SETTINGS_SAVE).color(theme::on_light())).fill(theme::text()).min_size(vec2(110.0, 32.0));
        if ui.add(btn).clicked() {
            ok = true;
        }
        if ui.add(egui::Button::new("Cancelar").min_size(vec2(90.0, 32.0))).clicked() {
            cancel = true;
        }
        if let Some(e) = error {
            ui.add(egui::Label::new(egui::RichText::new(e).font(theme::font(13.0)).color(theme::error())).truncate());
        }
    });
    (ok, cancel)
}

/// Geral & Janela: fechar/minimizar, autostart e atalho. (v1.4: as atualizações
/// do app foram para Sistema & Diagnóstico, junto do atualizador assistido.)
fn general_tab(ui: &mut egui::Ui, draft: &mut Settings, system: &mut SystemPanel) -> Option<DialogAction> {
    let mut action = None;
    section(ui, "Janela e bandeja do sistema");
    labeled_row(ui, "Ao fechar (X)", |ui| {
        egui::ComboBox::from_id_salt("close-action").selected_text(draft.close_action.label()).show_ui(ui, |ui| {
            for c in CloseAction::ALL {
                ui.selectable_value(&mut draft.close_action, c, c.label());
            }
        });
    });
    ui.checkbox(&mut draft.tray_on_minimize, "Minimizar esconde na bandeja");
    hint(ui, "Oculto na bandeja, a interface não desenha nada (0% de GPU). \"Sair\" fica no menu do ícone.");
    ui.checkbox(&mut draft.mini_dim, "Mini-player: opacidade reduzida quando sem foco");

    section(ui, "Energia");
    ui.checkbox(&mut draft.keep_awake, KEEP_AWAKE);
    hint(ui, "Só enquanto o áudio toca de verdade: pausar ou parar libera na hora. A tela ainda pode apagar.");

    section(ui, "Inicialização");
    let mut autostart = system.autostart;
    if ui.checkbox(&mut autostart, AUTOSTART).changed() {
        system.autostart = autostart;
        action = Some(DialogAction::SetAutostart(autostart));
    }
    if ui.button(START_MENU_SHORTCUT).clicked() {
        action = Some(DialogAction::CreateStartMenuShortcut);
    }
    action
}

/// "Atualizações do app" (Sistema & Diagnóstico): verificar, aviso automático e o
/// atualizador assistido quando há versão nova.
fn update_section(ui: &mut egui::Ui, draft: &mut Settings, about: &AboutPanel) -> Option<DialogAction> {
    let mut action = None;
    section(ui, "Atualizações do app");
    ui.horizontal(|ui| {
        match &about.update {
            UpdateState::Checking => {
                ui.add(egui::Spinner::new().size(16.0));
                ui.label(egui::RichText::new("Consultando o GitHub…").font(theme::font(13.0)).color(theme::text_dim()));
            }
            _ => {
                if ui.button(CHECK_UPDATE).clicked() {
                    action = Some(DialogAction::CheckAppUpdate);
                }
            }
        }
        match &about.update {
            UpdateState::UpToDate => {
                ui.label(egui::RichText::new("Você está na versão mais recente").font(theme::font(13.0)).color(theme::offline()));
            }
            UpdateState::Available(v) => {
                ui.label(egui::RichText::new(format!("Versão {v} disponível")).font(theme::font_bold(13.0)).color(theme::accent()));
            }
            UpdateState::Idle | UpdateState::Checking | UpdateState::Failed(_) => {}
        }
    });
    if let UpdateState::Failed(e) = &about.update {
        ui.add(egui::Label::new(egui::RichText::new(e).font(theme::font(12.0)).color(theme::error())).wrap());
        // v2.0.1: a consulta falhou (ex.: limite da API do GitHub): a página da versão a um clique.
        if ui.button(OPEN_RELEASES).clicked() {
            action = Some(DialogAction::OpenReleasesPage);
        }
    }
    if let UpdateState::Available(_) = &about.update {
        ui.add_space(4.0);
        if let Some(a) = update_flow(ui, about.package, &about.flow) {
            action = Some(a);
        }
    }
    ui.checkbox(&mut draft.update_check, UPDATE_TOGGLE);
    hint(
        ui,
        "Consulta api.github.com/repos/pedrobarbosa9/ytmusic-rs/releases/latest (sem dados da conta) — ou, se a API do GitHub limitar a sua rede, a página github.com/pedrobarbosa9/ytmusic-rs/releases/latest — e mostra um aviso. Nada é baixado sozinho: \"Baixar e instalar\" baixa o pacote oficial do GitHub e confere o SHA-256 antes de trocar os arquivos.",
    );
    action
}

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

/// Reprodução & Offline: autoplay, qualidade, normalização, crossfade, rede e downloads.
fn playback_tab(ui: &mut egui::Ui, draft: &mut Settings, storage: &mut StoragePanel) -> Option<DialogAction> {
    section(ui, "Reprodução");
    ui.checkbox(&mut draft.autoplay, AUTOPLAY_TOGGLE);
    hint(ui, "Desligada: clicar numa música toca só ela, e o fim de um álbum, playlist ou fila para em vez de buscar recomendações. Também fica na aba A seguir.");
    labeled_row(ui, "Qualidade do áudio", |ui| {
        egui::ComboBox::from_id_salt("quality").selected_text(draft.quality.label()).width(240.0).show_ui(ui, |ui| {
            for q in AudioQuality::ALL {
                let hint = match q {
                    AudioQuality::High => "Alta — 256 kbps (Premium) ou 128 kbps",
                    AudioQuality::Medium => "Média — 128 kbps AAC",
                    AudioQuality::Low if cfg!(feature = "opus") => "Economia — Opus ~70 kbps (metade dos dados)",
                    AudioQuality::Low => "Economia — menor AAC-LC disponível",
                };
                ui.selectable_value(&mut draft.quality, q, hint);
            }
        });
    });
    ui.checkbox(&mut draft.normalize, "Normalizar o volume entre faixas (loudness do YouTube)");
    slider_row(ui, "Crossfade", |ui| {
        widgets::slider(ui, egui::Slider::new(&mut draft.crossfade_secs, 0..=MAX_CROSSFADE_SECS).show_value(false));
        if draft.crossfade_secs == 0 { "desligado".to_owned() } else { format!("{:>2} s", draft.crossfade_secs) }
    });
    ui.add_enabled_ui(draft.crossfade_secs > 0, |ui| ui.checkbox(&mut draft.crossfade_playlists, CROSSFADE_PLAYLISTS));
    hint(ui, if draft.crossfade_playlists {
        "No aleatório, no rádio/mix e nas playlists em ordem; álbuns continuam sem lacuna (gapless)."
    } else {
        "Só no aleatório e no rádio/mix: álbuns e playlists em ordem continuam sem lacuna (gapless)."
    });
    slider_row(ui, "Reconexão em quedas de rede", |ui| {
        widgets::slider(ui, egui::Slider::new(&mut draft.reconnect_secs, 0..=MAX_RECONNECT_SECS).show_value(false));
        format!("{:>3} s", draft.reconnect_secs)
    });
    hint(ui, "Troca de Wi-Fi ou micro-queda: a música espera a conexão voltar por até esse tempo e retoma do ponto exato do download. 0 = só as 4 tentativas rápidas.");
    ui.checkbox(&mut draft.report_history, "Registrar o que eu ouço no histórico da minha conta");
    hint(ui, "Envia stats/playback e stats/watchtime, como o site; alimenta o histórico e as recomendações.");

    section(ui, VIDEO_TITLE);
    ui.checkbox(&mut draft.video_enabled, VIDEO_ENABLE);
    ui.add_enabled_ui(draft.video_enabled, |ui| {
        labeled_row(ui, VIDEO_QUALITY, |ui| {
            egui::ComboBox::from_id_salt("video-quality").selected_text(draft.video_quality.label()).width(240.0).show_ui(ui, |ui| {
                for q in VideoQuality::ALL {
                    ui.selectable_value(&mut draft.video_quality, q, q.label());
                }
            });
        });
    });
    hint(ui, "Com a opção ligada, a tela Tocando agora (F) ganha Áudio | Vídeo nas faixas com clipe. O som continua o mesmo, com equalizador e velocidade; o vídeo é baixado só enquanto está na tela. Desligada, nada de vídeo é baixado nem carregado.");

    section(ui, "Modo offline");
    slider_row(ui, "Espaço máximo", |ui| {
        let mut gb = draft.offline_limit_mb as f32 / 1024.0;
        if widgets::slider(ui, egui::Slider::new(&mut gb, 0.5..=64.0).logarithmic(true).show_value(false)).changed() {
            draft.offline_limit_mb = (gb * 1024.0).round() as u64;
        }
        format!("{:>4.1} GB", draft.offline_limit_mb as f32 / 1024.0)
    });
    if cfg!(feature = "opus") {
        labeled_row(ui, "Formato dos novos downloads", |ui| {
            egui::ComboBox::from_id_salt("offline-format").selected_text(draft.offline_format.label()).width(260.0).show_ui(ui, |ui| {
                for f in OfflineFormat::ALL {
                    ui.selectable_value(&mut draft.offline_format, f, f.label());
                }
            });
        });
        hint(ui, "Opus: Alta = 251 (~160 kbps), Média = 250 (~70 kbps), Economia = 249 (~50 kbps). Os dois formatos tocam no app; os já baixados continuam como estão.");
    }
    slider_row(ui, PARALLEL_LABEL, |ui| {
        widgets::slider(ui, egui::Slider::new(&mut draft.offline_parallel, 1..=MAX_OFFLINE_PARALLEL).show_value(false));
        match draft.offline_parallel {
            1 => "1 por vez".to_owned(),
            n => format!("{n} por vez"),
        }
    });
    hint(ui, "Vale para os próximos downloads. Mais de um ao mesmo tempo termina playlists grandes mais rápido; com internet fraca, use 1.");
    let mut action = None;
    let target = draft.offline_format.effective();
    let other = storage.other_format(target);
    if storage.m4a_tracks + storage.webm_tracks > 0 && cfg!(feature = "opus") {
        let name = if target == OfflineFormat::Opus { "Opus" } else { "AAC" };
        let text = match other {
            0 => format!("Todas as faixas offline já estão em {name}"),
            1 => format!("Converter 1 faixa para {name}"),
            n => format!("Converter {n} faixas para {name}"),
        };
        if ui
            .add_enabled(other > 0, egui::Button::new(text))
            .on_hover_text("Baixa de novo do YouTube no formato escolhido acima (sem recodificar: nenhuma perda extra). O arquivo antigo só sai quando o novo termina; fixações continuam.")
            .clicked()
        {
            action = Some(DialogAction::ConvertOffline(target));
        }
        hint(ui, format!("Guardadas: {} em AAC/M4A, {} em Opus/WebM.", storage.m4a_tracks, storage.webm_tracks));
    }
    ui.add_space(4.0);
    storage_section(ui, draft, storage).or(action)
}

/// v2.1.0: estilo da letra, romanização e tradução.
fn lyrics_section(ui: &mut egui::Ui, draft: &mut Settings) {
    section(ui, LYRICS_TITLE);
    labeled_row(ui, super::lyrics_view::STYLE, |ui| {
        egui::ComboBox::from_id_salt("lyrics-style").selected_text(draft.lyrics_style.label()).width(240.0).show_ui(ui, |ui| {
            for s in LyricsStyle::ALL {
                ui.selectable_value(&mut draft.lyrics_style, s, s.label()).on_hover_text(s.describe());
            }
        });
    });
    ui.checkbox(&mut draft.lyrics_romaji, LYRICS_ROMAJI);
    hint(ui, "Japonês, coreano, chinês, cirílico, grego e outros, feita no próprio PC: nada é enviado.");
    ui.checkbox(&mut draft.lyrics_translate, LYRICS_TRANSLATE);
    ui.add_enabled_ui(draft.lyrics_translate, |ui| {
        labeled_row(ui, LYRICS_LANG, |ui| {
            let label = |code: &str| LYRICS_LANGS.iter().find(|(c, _)| *c == code).map_or(LYRICS_LANGS[0].1, |(_, n)| *n);
            egui::ComboBox::from_id_salt("lyrics-lang").selected_text(label(&draft.lyrics_lang)).width(240.0).show_ui(ui, |ui| {
                for (code, name) in LYRICS_LANGS {
                    if ui.selectable_label(draft.lyrics_lang == code, name).clicked() {
                        draft.lyrics_lang = code.to_owned();
                    }
                }
            });
        });
    });
    hint(ui, "Os versos (só o texto) vão ao serviço público MyMemory, que aceita 5.000 caracteres por dia por conexão. Cada letra é pedida uma vez e fica guardada; sem cota ou sem rede, a letra aparece sem a tradução.");
    ui.add_space(10.0);
}

/// Aparência & Atalhos: tema, destaque, atalhos globais e tabela dos atalhos do app.
fn appearance_tab(ui: &mut egui::Ui, draft: &mut Settings, themes: &[(String, String)]) -> Option<DialogAction> {
    let action = theme_section(ui, draft, themes);
    lyrics_section(ui, draft);

    section(ui, "Atalhos globais");
    ui.checkbox(&mut draft.global_hotkeys, "Ativar atalhos globais (funcionam com o app em segundo plano)");
    ui.add_enabled_ui(draft.global_hotkeys, |ui| {
        egui::Grid::new("hotkeys").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
            for (label, value) in draft.hotkeys.entries_mut() {
                let l = ui.label(label).id;
                ui.add(egui::TextEdit::singleline(value).id(egui::Id::unique(("hotkey", label))).desired_width(200.0).char_limit(48)).labelled_by(l);
                ui.end_row();
            }
        });
        hint(ui, "Formato: ctrl+alt+KeyP, ctrl+shift+Space, alt+ArrowRight… Vazio = sem atalho. As teclas de mídia do teclado já funcionam sem isso.");
    });

    section(ui, "Atalhos do teclado (no app)");
    egui::Grid::new("app-shortcuts").num_columns(2).striped(true).spacing([16.0, 4.0]).show(ui, |ui| {
        for (keys, what) in APP_SHORTCUTS {
            ui.label(egui::RichText::new(keys).font(theme::font_bold(13.0)));
            ui.label(egui::RichText::new(what).font(theme::font(13.0)).color(theme::text_dim()));
            ui.end_row();
        }
    });
    action
}

/// Integrações: Nightbot (+ moderação), OBS (arquivos e overlay local), áudio do
/// VOD e Discord.
fn integrations_tab(ui: &mut egui::Ui, draft: &mut Settings, nb: &mut NightbotPanel, system: &SystemPanel) -> Option<DialogAction> {
    let mut action = nightbot_section(ui, draft, nb);
    if let Some(a) = now_section(ui, draft, nb) {
        action = Some(a);
    }
    if let Some(a) = moderation_section(ui, draft, nb) {
        action = Some(a);
    }
    if let Some(a) = obs_section(ui, draft) {
        action = Some(a);
    }
    if let Some(a) = vod_section(ui, draft, system) {
        action = Some(a);
    }

    section(ui, "Discord");
    ui.checkbox(&mut draft.discord_rpc, "Mostrar o que estou ouvindo no Discord (Rich Presence)");
    ui.add_enabled_ui(draft.discord_rpc, |ui| {
        // v1.7.1: `labeled_row` não nomeia campo com `hint_text` (o egui usaria o
        // placeholder "padrão do ytmusic-rs" como nome): o rótulo vai explícito.
        ui.horizontal(|ui| {
            let l = ui.label("Application ID (opcional)");
            ui.add(
                egui::TextEdit::singleline(&mut draft.discord_app_id)
                    .id(egui::Id::unique("discord_app_id"))
                    .hint_text("padrão do ytmusic-rs")
                    .desired_width(200.0)
                    .char_limit(20),
            )
            .labelled_by(l.id);
        });
        hint(
            ui,
            if crate::os::discord::DEFAULT_APP_ID.is_some() {
                "Vazio = aplicativo do ytmusic-rs. Para outro nome/ícone, crie um app em discord.com/developers e cole o ID. Envia ao Discord local: música, artista, capa e tempo."
            } else {
                "Crie um aplicativo em discord.com/developers e cole o ID. Envia ao Discord local: música, artista, capa e tempo."
            },
        );
    });
    action
}

/// Saída e equalizador. Devolve a prévia a aplicar (EQ/dispositivo).
fn audio_section(ui: &mut egui::Ui, draft: &mut Settings, system: &SystemPanel) -> Option<DialogAction> {
    let mut action = None;
    section(ui, "Saída");
    labeled_row(ui, "Saída de áudio", |ui| {
        let shown = if draft.audio_device.is_empty() { DEFAULT_DEVICE } else { draft.audio_device.as_str() };
        egui::ComboBox::from_id_salt("audio-device").selected_text(shown).width(280.0).truncate().show_ui(ui, |ui| {
            if ui.selectable_label(draft.audio_device.is_empty(), DEFAULT_DEVICE).clicked() && !draft.audio_device.is_empty() {
                draft.audio_device.clear();
                action = Some(DialogAction::PreviewDevice(String::new()));
            }
            for d in &system.devices {
                if ui.selectable_label(draft.audio_device == *d, d).clicked() && draft.audio_device != *d {
                    draft.audio_device = d.clone();
                    action = Some(DialogAction::PreviewDevice(d.clone()));
                }
            }
        });
    });
    ui.add_enabled_ui(!draft.audio_device.is_empty(), |ui| ui.checkbox(&mut draft.pause_on_device_loss, PAUSE_ON_DEVICE_LOSS));
    if draft.audio_device.is_empty() {
        hint(ui, "Escolha uma saída específica para usar esta opção (o padrão do sistema acompanha o Windows).");
    } else if !system.devices.contains(&draft.audio_device) {
        hint(ui, if draft.pause_on_device_loss {
            "Dispositivo desconectado: a reprodução fica pausada até ele voltar (ou até você escolher outra saída)."
        } else {
            "Dispositivo desconectado: o padrão do sistema toca até ele voltar."
        });
    } else {
        hint(ui, "Ex.: fone Bluetooth desligado no meio da música — pausa e avisa em vez de tocar nos alto-falantes.");
    }

    section(ui, "Equalizador de 10 bandas");
    let before = draft.eq;
    ui.horizontal(|ui| {
        ui.checkbox(&mut draft.eq.enabled, EQ_ENABLE);
        ui.add_enabled_ui(draft.eq.enabled, |ui| ui.name_inputs("Preset do equalizador", |ui| {
            egui::ComboBox::from_id_salt("eq-preset").selected_text(draft.eq_preset.label()).width(160.0).show_ui(ui, |ui| {
                for p in EqPreset::ALL {
                    if ui.selectable_label(draft.eq_preset == p, p.label()).clicked() {
                        draft.eq_preset = p;
                        if let Some((pre, bands)) = p.values() {
                            draft.eq.preamp = pre;
                            draft.eq.bands = bands;
                        }
                    }
                }
            });
        }));
    });
    ui.add_enabled_ui(draft.eq.enabled, |ui| {
        let max = MAX_TENTHS as f32 / 10.0;
        slider_row(ui, "Pré-amp", |ui| {
            let mut db = draft.eq.preamp as f32 / 10.0;
            if widgets::slider(ui, egui::Slider::new(&mut db, -max..=max).step_by(0.5).show_value(false)).changed() {
                draft.eq.preamp = (db * 10.0).round() as i16;
            }
            format!("{:+5.1} dB", draft.eq.preamp as f32 / 10.0)
        });
        ui.add_space(4.0);
        // Grade fixa: cada banda tem coluna de largura constante e o valor embaixo
        // em caixa fixa (nada muda de tamanho durante o arraste).
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            ui.spacing_mut().slider_width = 110.0;
            for (i, hz) in BANDS.iter().enumerate() {
                ui.allocate_ui_with_layout(vec2(40.0, 160.0), egui::Layout::top_down(egui::Align::Center), |ui| {
                    ui.set_min_size(vec2(40.0, 160.0));
                    let mut db = draft.eq.bands[i] as f32 / 10.0;
                    let s = egui::Slider::new(&mut db, -max..=max).vertical().step_by(0.5).show_value(false);
                    let r = widgets::slider(ui, s).on_hover_text(format!("{} Hz: {db:+.1} dB", hz));
                    r.widget_info(|| egui::WidgetInfo::slider(true, db as f64, format!("{} Hz", hz)));
                    if r.changed() {
                        draft.eq.bands[i] = (db * 10.0).round() as i16;
                    }
                    let v = draft.eq.bands[i] as f32 / 10.0;
                    ui.add_sized(vec2(40.0, 16.0), egui::Label::new(egui::RichText::new(format!("{v:+.1}")).font(theme::font(12.0))).truncate());
                    ui.add_sized(vec2(40.0, 16.0), egui::Label::new(egui::RichText::new(band_label(*hz)).font(theme::font(12.0)).color(theme::text_dim())));
                });
            }
        });
    });
    if draft.eq != before {
        if draft.eq.preamp != before.preamp || draft.eq.bands != before.bands {
            draft.eq_preset = EqPreset::matching(draft.eq.preamp, &draft.eq.bands);
        }
        action = Some(DialogAction::PreviewEq(draft.eq));
    }
    hint(ui, "O equalizador e a saída mudam na hora; \"Cancelar\" desfaz.");

    // v2.0: balanço L/R e mono (aplicados depois do equalizador, com rampa curta).
    section(ui, "Canais");
    let (bal0, mono0) = (draft.balance, draft.mono);
    slider_row(ui, BALANCE, |ui| {
        let mut b = draft.balance as f32;
        let r = widgets::slider(ui, egui::Slider::new(&mut b, -100.0..=100.0).step_by(5.0).show_value(false));
        if r.changed() {
            draft.balance = b.round().clamp(-100.0, 100.0) as i8;
        }
        if r.double_clicked() {
            draft.balance = 0;
        }
        crate::models::balance_label(draft.balance)
    });
    ui.checkbox(&mut draft.mono, MONO);
    hint(ui, "Mono soma os dois canais (um fone só, perda auditiva de um lado). Duplo clique no balanço volta ao centro.");
    if (draft.balance, draft.mono) != (bal0, mono0) {
        action = Some(DialogAction::PreviewChannels { balance: draft.balance, mono: draft.mono });
    }

    // v2.0: velocidade com o tom preservado (WSOLA).
    section(ui, "Velocidade");
    ui.checkbox(&mut draft.preserve_pitch, PRESERVE_PITCH);
    hint(ui, PRESERVE_PITCH_HINT);

    // v2.0: "Modo Falar" (ducking): abaixa a música enquanto você fala.
    section(ui, DUCK_TITLE);
    slider_row(ui, "Volume no Modo Falar", |ui| {
        let mut p = draft.duck_percent as f32;
        let (lo, hi) = (crate::models::MIN_DUCK_PERCENT as f32, crate::models::MAX_DUCK_PERCENT as f32);
        if widgets::slider(ui, egui::Slider::new(&mut p, lo..=hi).step_by(5.0).show_value(false)).changed() {
            draft.duck_percent = p.round() as u8;
        }
        format!("{}%", draft.duck_percent)
    });
    hint(ui, DUCK_HINT);
    action
}

/// v2.0: rótulos da seção Canais e do Modo Falar (também na paleta e nos testes).
pub const BALANCE: &str = "Balanço";
pub const MONO: &str = "Saída mono";
pub const PRESERVE_PITCH: &str = "Preservar o tom ao mudar a velocidade";
pub const PRESERVE_PITCH_HINT: &str = "Ligado (padrão): acelerar ou desacelerar mantém o tom natural da voz e dos instrumentos — ideal para podcasts, entrevistas, lives e audiobooks; em música com muitos ataques pode surgir um leve eco. Desligado: a velocidade muda o tom junto, como uma fita acelerada. Em 1× os dois modos soam iguais e nada é processado.";
pub const DUCK_TITLE: &str = "Modo Falar";
pub const DUCK_HINT: &str = "Abaixa a música (sem mexer no volume escolhido) até você desligar: T no app, atalho global, bandeja, paleta (Ctrl+K) ou o 🎤 da barra. Mudar o volume durante o modo ajusta a base; ao sair, a música volta ao volume novo.";

/// Tema da interface (troca na hora; "Cancelar" volta ao salvo).
fn theme_section(ui: &mut egui::Ui, draft: &mut Settings, themes: &[(String, String)]) -> Option<DialogAction> {
    section(ui, "Tema");
    let mut action = None;
    labeled_row(ui, "Tema", |ui| {
        let current = themes.iter().find(|(id, _)| *id == draft.theme).map_or(draft.theme.as_str(), |(_, n)| n.as_str());
        egui::ComboBox::from_id_salt("theme").selected_text(current).width(240.0).show_ui(ui, |ui| {
            for (id, name) in themes {
                if ui.selectable_label(draft.theme == *id, name).clicked() && draft.theme != *id {
                    draft.theme = id.clone();
                    action = Some(DialogAction::PreviewTheme(id.clone()));
                }
            }
        });
        if ui.button(THEMES_FOLDER).clicked() {
            action = Some(DialogAction::OpenThemesFolder);
        }
    });
    if ui
        .checkbox(&mut draft.follow_system_theme, FOLLOW_SYSTEM_THEME)
        .on_hover_text("Windows no modo claro: tema Claro. No escuro: o tema escolhido acima.")
        .changed()
    {
        action = Some(DialogAction::PreviewAccent);
    }
    if draft.follow_system_theme {
        hint(ui, "Com o Windows no modo claro, o app usa o tema Claro; no modo escuro, o tema escolhido acima (troca sozinho).");
    }
    if let Some(a) = accent_picker(ui, draft) {
        action = Some(a);
    }
    ui.horizontal(|ui| {
        if ui.button(DUPLICATE_THEME).on_hover_text("Cria um .json editável com todas as cores do tema atual (e o destaque escolhido) na pasta de temas").clicked() {
            action = Some(DialogAction::DuplicateTheme);
        }
    });
    hint(ui, "Temas próprios: arquivos .json em %APPDATA%\\ytmusic-rs\\themes (veja o exemplo criado na pasta).");
    ui.add_space(10.0);
    section(ui, "Visualizador");
    ui.checkbox(&mut draft.visualizer, VISUALIZER);
    hint(ui, "Barras discretas na barra do player e na tela Tocando agora. Desligado, nada é calculado; minimizado ou na bandeja, também não.");
    ui.add_space(10.0);
    action
}

/// Paleta rápida + seletor de cor + "Cor do tema" (destaque sobre qualquer tema).
fn accent_picker(ui: &mut egui::Ui, draft: &mut Settings) -> Option<DialogAction> {
    let mut action = None;
    ui.horizontal_wrapped(|ui| {
        ui.label("Cor de destaque");
        ui.add_space(4.0);
        let current = theme::parse_hex(&draft.accent);
        for (name, hex) in theme::ACCENT_SWATCHES {
            let Some(c) = theme::parse_hex(hex) else { continue };
            let (rect, resp) = ui.allocate_exact_size(vec2(22.0, 22.0), egui::Sense::click());
            let selected = draft.accent == hex;
            ui.painter().circle_filled(rect.center(), 10.0, c);
            if selected || resp.hovered() {
                ui.painter().circle_stroke(rect.center(), 11.5, egui::Stroke::new(2.0_f32, theme::text()));
            }
            let label = format!("Destaque {name}");
            resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, selected, &label));
            if resp.on_hover_text(name).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() && !selected {
                draft.accent = hex.to_owned();
                action = Some(DialogAction::PreviewAccent);
            }
        }
        ui.add_space(6.0);
        let mut color = current.unwrap_or_else(theme::accent);
        let r = egui::color_picker::color_edit_button_srgba(ui, &mut color, egui::color_picker::Alpha::Opaque);
        r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ColorWell, true, "Escolher outra cor de destaque"));
        if r.changed() {
            draft.accent = theme::to_hex_rgb(color);
            action = Some(DialogAction::PreviewAccent);
        }
        if ui.add_enabled(!draft.accent.is_empty(), egui::Button::new(ACCENT_THEME)).clicked() {
            draft.accent.clear();
            action = Some(DialogAction::PreviewAccent);
        }
    });
    action
}

/// Barra de armazenamento (músicas offline × capas) e limpezas separadas.
fn storage_section(ui: &mut egui::Ui, draft: &Settings, st: &mut StoragePanel) -> Option<DialogAction> {
    let mut action = None;
    let gb = |b: u64| b as f64 / 1_073_741_824.0;
    let mb = |b: u64| b as f64 / 1_048_576.0;
    let limit = (draft.offline_limit_mb * 1024 * 1024).max(1);
    let scale = (limit + crate::cache::store::COVERS_MAX_BYTES) as f32;
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width().min(380.0), 10.0), egui::Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, 5, theme::progress_track());
    let music_w = rect.width() * (st.offline_bytes as f32 / scale).min(1.0);
    let covers_w = rect.width() * (st.covers_bytes as f32 / scale).min(1.0);
    let music = egui::Rect::from_min_size(rect.min, vec2(music_w, rect.height()));
    let covers = egui::Rect::from_min_size(egui::pos2(rect.left() + music_w, rect.top()), vec2(covers_w.min(rect.width() - music_w), rect.height()));
    p.rect_filled(music, 5, theme::accent());
    p.rect_filled(covers, 0, theme::text_dim());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ProgressIndicator, true, "Armazenamento usado"));
    let legend = |ui: &mut egui::Ui, color: egui::Color32, text: String| {
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(vec2(10.0, 10.0), egui::Sense::hover());
            ui.painter().rect_filled(r, 2, color);
            ui.label(egui::RichText::new(text).font(theme::font(12.0)).color(theme::text_dim()));
        });
    };
    legend(
        ui,
        theme::accent(),
        format!(
            "Músicas offline: {:.2} GB de {:.1} GB ({} faixas, {} não-fixadas)",
            gb(st.offline_bytes),
            gb(limit),
            st.offline_tracks,
            st.unpinned
        ),
    );
    legend(ui, theme::text_dim(), format!("Cache de capas: {:.0} MB (teto de {:.0} MB, limpa sozinho)", mb(st.covers_bytes), mb(crate::cache::store::COVERS_MAX_BYTES)));
    ui.horizontal(|ui| {
        if ui.add_enabled(st.covers_bytes > 0, egui::Button::new(CLEAR_COVERS)).on_hover_text("As capas voltam da internet quando aparecerem de novo").clicked() {
            action = Some(DialogAction::ClearCoverCache);
        }
        let (text, fill, color) = if st.confirm_remove {
            (format!("Apagar {} faixas avulsas", st.unpinned), theme::danger(), theme::on_dark())
        } else {
            (REMOVE_UNPINNED.to_owned(), theme::surface(), theme::text())
        };
        let btn = egui::Button::new(egui::RichText::new(text).color(color)).fill(fill);
        if ui
            .add_enabled(st.unpinned > 0, btn)
            .on_hover_text("Apaga as músicas baixadas uma a uma (as de playlists e álbuns fixados ficam)")
            .clicked()
        {
            if st.confirm_remove {
                st.confirm_remove = false;
                action = Some(DialogAction::RemoveUnpinnedOffline);
            } else {
                st.confirm_remove = true;
            }
        }
    });
    action
}

/// Sistema & Diagnóstico: versões e origem dos binários, yt-dlp, logs e resumo.
fn system_tab(ui: &mut egui::Ui, draft: &mut Settings, ytdlp: &YtdlpPanel, about: &AboutPanel) -> Option<DialogAction> {
    let mut action = update_section(ui, draft, about);
    section(ui, "Versões em uso");
    egui::Grid::new("versions").num_columns(2).striped(true).spacing([16.0, 4.0]).show(ui, |ui| {
        let mut row = |k: &str, v: &str| {
            ui.label(egui::RichText::new(k).font(theme::font(13.0)).color(theme::text_dim()));
            ui.label(egui::RichText::new(v).font(theme::font(13.0)));
            ui.end_row();
        };
        row("ytmusic-rs", crate::api::github::CURRENT);
        let yt = match (&ytdlp.path, &ytdlp.version) {
            (None, _) => "não encontrado",
            (Some(_), None) => "consultando…",
            (Some(_), Some(v)) => v.as_str(),
        };
        row("yt-dlp", yt);
        if let Some(o) = &ytdlp.origin {
            row("Origem do yt-dlp", o);
        }
        let js = match (&about.js_runtime, about.js_checked) {
            (Some(v), _) => v.as_str(),
            (None, false) => "consultando…",
            (None, true) => "nenhum (deno/node ausente)",
        };
        row("Runtime JS", js);
        if let Some(o) = &about.js_origin {
            row("Origem do runtime JS", o);
        }
        row("libopus", about.libopus.as_deref().unwrap_or("não incluído neste build"));
    });
    if ytdlp_section(ui, ytdlp) {
        action = Some(DialogAction::UpdateYtdlp);
    }
    section(ui, "Diagnóstico");
    ui.horizontal_wrapped(|ui| {
        if ui.button(OPEN_LOGS).clicked() {
            action = Some(DialogAction::OpenLogsFolder);
        }
        if ui.button(COPY_DIAG).on_hover_text("Versões, preferências técnicas e avisos do log, sem conta, cookies, tokens, IPs nem caminhos pessoais").clicked() {
            action = Some(DialogAction::CopyDiagnostics);
        }
    });
    hint(ui, "O resumo não leva conta, cookies, tokens, IPs nem caminhos pessoais.");
    action
}

/// Nightbot Song Request: conexão OAuth, consulta/limites e arquivo para overlays.
/// (v1.4: sem "Modo Nightbot" — o Song Request liga pela tela, por contexto.)
/// Linha de situação de um recurso da música atual (`None` = nada a mostrar).
fn now_state_line(ui: &mut egui::Ui, state: &crate::nightbot::now_command::NowState) {
    use crate::nightbot::now_command::NowState as S;
    let (text, color) = match state {
        S::Off => return,
        S::Waiting => ("Aguardando a próxima música.".to_owned(), theme::text_dim()),
        S::Synced { text, at } => {
            let ago = at.elapsed().as_secs();
            let when = if ago < 60 { "agora há pouco".to_owned() } else { format!("há {} min", ago / 60) };
            let text: String = text.chars().take(120).collect();
            (format!("Sincronizado {when}: \"{text}\""), theme::offline())
        }
        S::Conflict(name) => (format!("Já existe um comando {name} que não foi criado pelo app: ele não é alterado. Use outro nome ou \"{NOW_ADOPT}\"."), theme::error()),
        S::NeedsScope(scope) => (format!("Falta a permissão \"{scope}\": clique em \"{NOW_REAUTH}\"."), theme::error()),
        S::Failed(e) => (format!("Falhou: {e}"), theme::error()),
    };
    ui.add(egui::Label::new(egui::RichText::new(text).font(theme::font(12.0)).color(color)).wrap());
}

/// v2.0: música atual no chat (comando personalizado e anúncio), com reautorização
/// explícita para os escopos extras.
fn now_section(ui: &mut egui::Ui, draft: &mut Settings, nb: &mut NightbotPanel) -> Option<DialogAction> {
    use crate::nightbot::now_command as nc;
    section(ui, NOW_TITLE);
    hint(ui, NOW_HINT);
    let mut action = None;
    ui.add_enabled_ui(nb.user.is_some(), |ui| {
        let field_w = (ui.available_width() - 190.0).clamp(160.0, 360.0);
        ui.checkbox(&mut draft.nightbot_now_command, NOW_COMMAND_TOGGLE);
        if draft.nightbot_now_command {
            labeled_row(ui, NOW_COMMAND_NAME, |ui| {
                ui.add(egui::TextEdit::singleline(&mut draft.nightbot_now_name).id(egui::Id::unique("nb-now-name")).desired_width(120.0).char_limit(nc::MAX_COMMAND_NAME));
            });
            if let Err(e) = nc::validate_command_name(draft.nightbot_now_name.trim()) {
                ui.label(egui::RichText::new(e).font(theme::font(12.0)).color(theme::error()));
            }
            labeled_row(ui, NOW_COMMAND_MESSAGE, |ui| {
                ui.add(egui::TextEdit::singleline(&mut draft.nightbot_now_template).id(egui::Id::unique("nb-now-msg")).desired_width(field_w).char_limit(nc::MAX_TEMPLATE));
            });
            match nc::validate_template(&draft.nightbot_now_template) {
                Err(e) => {
                    ui.add(egui::Label::new(egui::RichText::new(e).font(theme::font(12.0)).color(theme::error())).wrap());
                }
                Ok(()) => hint(ui, format!("Marcadores: {}", nc::PLACEHOLDERS.join(" "))),
            }
            now_state_line(ui, &nb.now.command);
            if matches!(nb.now.command, nc::NowState::Conflict(_)) && ui.button(NOW_ADOPT).clicked() {
                action = Some(DialogAction::NightbotNowAdopt);
            }
        }
        ui.checkbox(&mut draft.nightbot_announce, NOW_ANNOUNCE_TOGGLE);
        if draft.nightbot_announce {
            labeled_row(ui, NOW_ANNOUNCE_MESSAGE, |ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut draft.nightbot_announce_template).id(egui::Id::unique("nb-now-ann")).desired_width(field_w).char_limit(nc::MAX_TEMPLATE),
                );
            });
            if let Err(e) = nc::validate_template(&draft.nightbot_announce_template) {
                ui.add(egui::Label::new(egui::RichText::new(e).font(theme::font(12.0)).color(theme::error())).wrap());
            }
            slider_row(ui, NOW_ANNOUNCE_GAP, |ui| {
                widgets::slider(
                    ui,
                    egui::Slider::new(&mut draft.nightbot_announce_gap_secs, nc::MIN_ANNOUNCE_GAP_SECS..=nc::MAX_ANNOUNCE_GAP_SECS).step_by(10.0).show_value(false),
                );
                let g = draft.nightbot_announce_gap_secs;
                if g < 60 { format!("{g} s") } else if g.is_multiple_of(60) { format!("{} min", g / 60) } else { format!("{}m{:02}", g / 60, g % 60) }
            });
            hint(ui, "Só anuncia depois de 10 s tocando; com trocas rápidas, vai só a última. O Nightbot aceita no máximo 1 mensagem a cada 5 s.");
            now_state_line(ui, &nb.now.announce);
        }
        if draft.nightbot_now_command || draft.nightbot_announce {
            ui.horizontal(|ui| {
                let testing = nb.now.test.as_deref() == Some("Testando…");
                if ui.add_enabled(!testing, egui::Button::new(NOW_TEST)).on_hover_text("Confere as permissões e o comando no Nightbot (sem alterar nada)").clicked() {
                    action = Some(DialogAction::NightbotNowTest);
                }
                let reauth = egui::Button::new(NOW_REAUTH);
                if ui.add_enabled(!nb.busy, reauth).on_hover_text("Abre a autorização do Nightbot no navegador pedindo as permissões dos recursos ligados").clicked() {
                    action = Some(DialogAction::NightbotReauthorize {
                        scopes: crate::nightbot::api::scopes_for(draft.nightbot_now_command, draft.nightbot_announce),
                    });
                }
            });
            if let Some(t) = &nb.now.test {
                ui.add(egui::Label::new(egui::RichText::new(t).font(theme::font(12.0)).color(theme::text_dim())).wrap());
            }
            hint(ui, NOW_SCOPES_HINT);
        }
    });
    action
}

fn nightbot_section(ui: &mut egui::Ui, draft: &mut Settings, nb: &mut NightbotPanel) -> Option<DialogAction> {
    section(ui, "Nightbot Song Request");
    let mut action = None;
    match &nb.user {
        Some(user) => {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(format!("Conectado como {user}")).color(theme::offline()));
                let testing = matches!(nb.test, Some(crate::nightbot::ConnTest::Running));
                if ui.add_enabled(!testing, egui::Button::new(NIGHTBOT_TEST)).on_hover_text("Confere o token atual na API do Nightbot e mostra o canal conectado").clicked() {
                    action = Some(DialogAction::NightbotTest);
                }
                if ui.button(NIGHTBOT_DISCONNECT).clicked() {
                    action = Some(DialogAction::NightbotDisconnect);
                }
            });
            match &nb.test {
                Some(crate::nightbot::ConnTest::Running) => {
                    ui.horizontal(|ui| {
                        ui.add(egui::Spinner::new().size(14.0));
                        ui.label(egui::RichText::new("Testando a conexão…").font(theme::font(13.0)).color(theme::text_dim()));
                    });
                }
                Some(crate::nightbot::ConnTest::Ok(channel)) => {
                    ui.label(egui::RichText::new(format!("Conexão ok — canal {channel}")).font(theme::font_bold(13.0)).color(theme::offline()));
                }
                Some(crate::nightbot::ConnTest::Failed(e)) => {
                    ui.add(egui::Label::new(egui::RichText::new(format!("Falhou: {e}")).font(theme::font(13.0)).color(theme::error())).wrap());
                }
                None => {}
            }
        }
        None => {
            hint(
                ui,
                "1) Em nightbot.tv/settings/connections, clique em \"New App\" e cole o Redirect URI abaixo (exatamente igual). \
                 2) Abra o app, clique em \"New Secret\" e cole o Client ID e o Client Secret aqui. \
                 3) \"Conectar Nightbot\" abre a autorização no seu navegador padrão, onde você já está logado na Twitch/YouTube.",
            );
            // Campo + "Colar" cabem na coluna mesmo em 900×560 (o campo encolhe, o botão não).
            let field_w = (ui.available_width() - 190.0).clamp(160.0, 280.0);
            let id_issue = credential_issue(NightbotField::ClientId, &draft.nightbot_client_id, "");
            let secret_issue = credential_issue(NightbotField::ClientSecret, &nb.secret, &draft.nightbot_client_id);
            let creds_ok = !id_issue.is_some_and(|i| i.0) && !secret_issue.is_some_and(|i| i.0);
            egui::Grid::new("nightbot-app").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
                let paste = |ui: &mut egui::Ui, field: NightbotField| {
                    let r = ui.add(egui::Button::new(egui::RichText::new(NIGHTBOT_PASTE).font(theme::font(12.0))).small());
                    let name = format!("{NIGHTBOT_PASTE} {}", field.label());
                    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &name));
                    r.on_hover_text("Cola o texto copiado em outro programa (Ctrl+V também funciona)").clicked().then_some(DialogAction::NightbotPaste(field))
                };
                let l = ui.label("Client ID").id;
                // Ids explícitos e únicos: com ids automáticos o estado de um campo
                // (cursor, colar) podia cair em outro e a Redirect URI aparecia no Client ID.
                let id = egui::Id::unique(NIGHTBOT_CLIENT_ID_FIELD);
                // Campo + "Colar" na mesma célula (a última coluna do Grid recebe a largura
                // toda; uma coluna do meio herdaria a do frame anterior, 40 px no início).
                // `with_layout` e não `horizontal`: este força a altura mínima de interação
                // e descia o campo 5,5 px em relação ao rótulo.
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.add(egui::TextEdit::singleline(&mut draft.nightbot_client_id).id(id).desired_width(field_w).char_limit(CLIENT_ID_MAX)).labelled_by(l);
                    if let Some(a) = paste(ui, NightbotField::ClientId) {
                        action = Some(a);
                    }
                });
                ui.end_row();
                let l = ui.label("Client Secret").id;
                let id = egui::Id::unique(NIGHTBOT_SECRET_FIELD);
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.add(egui::TextEdit::singleline(&mut nb.secret).id(id).password(true).desired_width(field_w).char_limit(CLIENT_SECRET_MAX)).labelled_by(l);
                    // O histórico de desfazer do egui guarda o texto sem máscara: zera a cada frame.
                    if let Some(mut st) = egui::text_edit::TextEditState::load(ui.ctx(), id) {
                        st.clear_undoer();
                        st.store(ui.ctx(), id);
                    }
                    if let Some(a) = paste(ui, NightbotField::ClientSecret) {
                        action = Some(a);
                    }
                });
                ui.end_row();
                // Validação imediata (URL colada por engano, espaços, Secret = ID).
                for (field, issue) in [
                    (NightbotField::ClientId, id_issue),
                    (NightbotField::ClientSecret, secret_issue),
                ] {
                    if let Some((blocking, msg)) = issue {
                        ui.label("");
                        let color = if blocking { theme::error() } else { theme::text_dim() };
                        ui.add(egui::Label::new(egui::RichText::new(format!("{}: {msg}", field.label())).font(theme::font(12.0)).color(color)).wrap());
                        ui.end_row();
                    }
                }
                let l = ui.label("Redirect URI").id;
                let id = egui::Id::unique(NIGHTBOT_REDIRECT_FIELD);
                ui.add(egui::TextEdit::singleline(&mut draft.nightbot_redirect).id(id).desired_width(field_w).char_limit(300)).labelled_by(l);
                ui.end_row();
            });
            let redirect_error = crate::nightbot::oauth::validate_redirect(&draft.nightbot_redirect).err();
            ui.horizontal(|ui| {
                if ui.add(egui::Button::new(egui::RichText::new(NIGHTBOT_COPY_REDIRECT).strong())).clicked() {
                    action = Some(DialogAction::CopyNightbotRedirect(draft.nightbot_redirect.trim().to_owned()));
                }
                if draft.nightbot_redirect.trim() != crate::models::NIGHTBOT_REDIRECT && ui.button("Usar o padrão").clicked() {
                    draft.nightbot_redirect = crate::models::NIGHTBOT_REDIRECT.into();
                }
            });
            if let Some(e) = &redirect_error {
                ui.add(egui::Label::new(egui::RichText::new(e.to_string()).font(theme::font(12.0)).color(theme::error())).wrap());
            }
            ui.horizontal(|ui| {
                if nb.busy {
                    ui.add(egui::Spinner::new().size(16.0));
                    ui.label(egui::RichText::new("Autorize no navegador que abriu…").font(theme::font(13.0)).color(theme::text_dim()));
                    if ui.button(NIGHTBOT_CANCEL).clicked() {
                        action = Some(DialogAction::NightbotCancel);
                    }
                } else {
                    let ready = !draft.nightbot_client_id.trim().is_empty() && !nb.secret.trim().is_empty() && redirect_error.is_none() && creds_ok;
                    if ui.add_enabled(ready, egui::Button::new(NIGHTBOT_CONNECT)).clicked() {
                        action = Some(DialogAction::NightbotConnect {
                            client_id: draft.nightbot_client_id.trim().to_owned(),
                            client_secret: nb.secret.trim().to_owned(),
                            redirect: draft.nightbot_redirect.trim().to_owned(),
                            scopes: crate::nightbot::api::scopes_for(draft.nightbot_now_command, draft.nightbot_announce),
                        });
                    }
                    if ui.button(NIGHTBOT_CREATE_APP).clicked() {
                        action = Some(DialogAction::OpenNightbotApps);
                    }
                }
            });
        }
    }
    if let Some(e) = &nb.error {
        ui.add(egui::Label::new(egui::RichText::new(e).font(theme::font(12.0)).color(theme::error())).wrap());
    }
    ui.add_enabled_ui(nb.user.is_some(), |ui| {
        labeled_row(ui, "Consultar a fila a cada", |ui| {
            widgets::slider(ui, egui::Slider::new(&mut draft.nightbot_poll_secs, 5..=30).show_value(false));
            slider_value(ui, format!("{:>2} s", draft.nightbot_poll_secs));
        });
        labeled_row(ui, "Sem pedidos", |ui| {
            let label = |f: NightbotFallback| match f {
                NightbotFallback::Radio => "continuar a fila/rádio do YouTube Music",
                NightbotFallback::Playlist => "tocar a playlist reserva do Nightbot",
            };
            egui::ComboBox::from_id_salt("nightbot-fallback").selected_text(label(draft.nightbot_fallback)).show_ui(ui, |ui| {
                for f in [NightbotFallback::Radio, NightbotFallback::Playlist] {
                    ui.selectable_value(&mut draft.nightbot_fallback, f, label(f));
                }
            });
        });
        labeled_row(ui, "Pular pedidos com mais de", |ui| {
            ui.add(egui::DragValue::new(&mut draft.nightbot_max_minutes).range(0..=MAX_REQUEST_MINUTES).suffix(" min"));
        });
        hint(ui, "0 = sem limite. Vale para os pedidos do chat (pulados também no Nightbot) e para o pool.");
        ui.checkbox(&mut draft.nightbot_pool, POOL_TOGGLE);
        hint(ui, format!("{} (pedidos que tocaram até o fim; pulados não entram)", pool_count_label(nb.pool)));
        if nb.pool > 0 {
            let (text, fill, color) = if nb.confirm_clear {
                (format!("Apagar {} do pool", nb.pool), theme::danger(), theme::on_dark())
            } else {
                (POOL_CLEAR.to_owned(), theme::surface(), theme::text())
            };
            let btn = egui::Button::new(egui::RichText::new(text).font(theme::font(13.0)).color(color)).fill(fill);
            if ui.add(btn).clicked() {
                if nb.confirm_clear {
                    nb.confirm_clear = false;
                    action = Some(DialogAction::NightbotPoolClear);
                } else {
                    nb.confirm_clear = true;
                }
            }
        }
    });
    action
}

/// v1.7: moderação dos pedidos (cooldown, anti-repetição e blacklist).
fn moderation_section(ui: &mut egui::Ui, draft: &mut Settings, nb: &NightbotPanel) -> Option<DialogAction> {
    section(ui, "Moderação de pedidos");
    let mut action = None;
    ui.add_enabled_ui(nb.user.is_some(), |ui| {
        labeled_row(ui, COOLDOWN_LABEL, |ui| {
            ui.add(egui::DragValue::new(&mut draft.nightbot_user_cooldown_min).range(0..=MAX_USER_COOLDOWN_MINUTES).suffix(" min"));
        });
        labeled_row(ui, REPEAT_LABEL, |ui| {
            ui.add(egui::DragValue::new(&mut draft.nightbot_repeat_min).range(0..=MAX_REPEAT_MINUTES).suffix(" min"));
        });
        hint(
            ui,
            "0 = desligado. Pedido recusado sai do Nightbot e aparece na tela Song Request com o motivo; o dono do canal fica fora dessas duas regras.",
        );
    });
    let n = nb.blocked.len();
    ui.label(egui::RichText::new(match n {
        0 => "Nada bloqueado".to_owned(),
        1 => "1 bloqueio".to_owned(),
        n => format!("{n} bloqueios"),
    }).font(theme::font_bold(13.0)));
    if n == 0 {
        hint(ui, "Use \"Pular e bloquear\" na tela Song Request para bloquear uma música ou o artista/canal dela (vale para todos, inclusive o pool).");
    } else {
        egui::ScrollArea::vertical().id_salt("nightbot-blocked").max_height(150.0).show(ui, |ui| {
            for e in &nb.blocked {
                ui.horizontal(|ui| {
                    let kind = match e.kind {
                        BlockKind::Video => "Música",
                        BlockKind::Artist => "Artista",
                    };
                    let r = ui.add(egui::Button::new(egui::RichText::new(NIGHTBOT_UNBLOCK).font(theme::font(12.0))).small());
                    let name = format!("{NIGHTBOT_UNBLOCK} {}", e.label);
                    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &name));
                    if r.clicked() {
                        action = Some(DialogAction::NightbotUnblock { kind: e.kind, value: e.value.clone() });
                    }
                    ui.label(egui::RichText::new(kind).font(theme::font(12.0)).color(theme::text_dim()));
                    ui.add(egui::Label::new(egui::RichText::new(&e.label).font(theme::font(13.0))).truncate());
                });
            }
        });
    }
    action
}

/// Arquivos do OBS e o servidor local do overlay (v1.7, desligado por padrão).
fn obs_section(ui: &mut egui::Ui, draft: &mut Settings) -> Option<DialogAction> {
    let mut action = None;
    section(ui, "OBS");
    ui.checkbox(&mut draft.now_playing_file, "Gravar a faixa atual em now_playing.txt (overlays do OBS)");
    hint(ui, "%APPDATA%\\ytmusic-rs\\now_playing.txt: \"Música - Artista (Pedido por @usuario)\". Feche o player do Nightbot no navegador para não tocar em dobro.");
    ui.checkbox(&mut draft.obs_files, "Também gravar now_playing.json e now_playing_cover.jpg");
    hint(ui, "Na mesma pasta, sem abrir porta: título, artista, duração, @usuario, origem (chat/pool) e estado (playing/paused), mais a capa.");
    ui.add_space(6.0);
    ui.checkbox(&mut draft.obs_server, OBS_SERVER_TOGGLE);
    ui.add_enabled_ui(draft.obs_server, |ui| {
        labeled_row(ui, OBS_PORT, |ui| {
            ui.add(egui::DragValue::new(&mut draft.obs_server_port).range(1024..=65535).speed(1.0));
        });
    });
    use crate::ext::obs_server::ServerState;
    let port = draft.obs_server_port;
    match (draft.obs_server, crate::ext::obs_server::state()) {
        (true, ServerState::Running(p)) if p == port => {
            ui.label(egui::RichText::new(format!("No ar em 127.0.0.1:{p} (só este computador)")).font(theme::font(13.0)).color(theme::offline()));
        }
        (true, ServerState::Failed(p, e)) if p == port => {
            ui.add(egui::Label::new(egui::RichText::new(format!("Não foi possível abrir: {e}")).font(theme::font(13.0)).color(theme::error())).wrap());
        }
        (true, _) => hint(ui, "Salve para ligar o servidor."),
        (false, ServerState::Running(_)) => hint(ui, "Salve para desligar o servidor."),
        (false, _) => hint(ui, "Desligado: nenhuma porta aberta."),
    }
    if draft.obs_server {
        for (name, url) in crate::ext::obs_server::overlay_urls(port) {
            ui.horizontal(|ui| {
                let r = ui.add(egui::Button::new(egui::RichText::new(OBS_COPY).font(theme::font(12.0))).small());
                let label = format!("{OBS_COPY} URL {name}");
                r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &label));
                if r.clicked() {
                    action = Some(DialogAction::CopyObsUrl(url.clone()));
                }
                ui.label(egui::RichText::new(name).font(theme::font_bold(13.0)));
                ui.add(egui::Label::new(egui::RichText::new(&url).font(theme::font(12.0)).color(theme::text_dim())).truncate());
            });
        }
        hint(
            ui,
            "No OBS: Fontes › + › Navegador, cole a URL (cartão 600 × 200, barra 1280 × 80). Acrescente &tema=claro para o fundo claro, \
             &autohide=5 para sumir 5 s depois de pausar e &cores=capa para usar as cores da capa. \
             Só leitura em 127.0.0.1: capa, título, artista, progresso e quem pediu — nada da conta nem dos tokens.",
        );
    }
    action
}

/// v1.7: assistente do áudio separado para o VOD da Twitch (música fora da faixa do VOD).
fn vod_section(ui: &mut egui::Ui, draft: &mut Settings, system: &SystemPanel) -> Option<DialogAction> {
    let mut action = None;
    section(ui, "Áudio separado para o VOD (Twitch)");
    let current = if draft.audio_device.is_empty() { DEFAULT_DEVICE } else { draft.audio_device.as_str() };
    let cable = virtual_cable_kind(&draft.audio_device);
    let line = match cable {
        Some(kind) => format!("Saída atual: {current} ({kind}) — pronta para separar a música"),
        None => format!("Saída atual: {current}"),
    };
    let color = if cable.is_some() { theme::offline() } else { theme::text() };
    ui.add(egui::Label::new(egui::RichText::new(line).font(theme::font(13.0)).color(color)).wrap());
    hint(
        ui,
        "1) Instale um cabo virtual (VB-Audio Virtual Cable, Voicemeeter ou SteelSeries Sonar). \
         2) Escolha o cabo como saída do ytmusic-rs aqui (ou em Áudio & Equalizador). \
         3) No OBS, adicione \"Captura de entrada de áudio\" com o cabo; em Propriedades avançadas de áudio, marque essa fonte só nas faixas da live e desmarque a faixa do VOD (Twitch VOD Track). \
         4) Para ouvir, ative \"Monitorar e reproduzir\" nessa fonte.",
    );
    let cables: Vec<&String> = system.devices.iter().filter(|d| virtual_cable_kind(d).is_some() && **d != draft.audio_device).collect();
    if cables.is_empty() && cable.is_none() {
        hint(ui, "Nenhum cabo virtual encontrado entre as saídas do Windows.");
    }
    ui.horizontal_wrapped(|ui| {
        for d in cables {
            if ui.button(format!("Usar {d}")).clicked() {
                draft.audio_device = d.clone();
                action = Some(DialogAction::PreviewDevice(d.clone()));
            }
        }
        if cable.is_some() && ui.button(format!("Voltar para {DEFAULT_DEVICE}")).clicked() {
            draft.audio_device.clear();
            action = Some(DialogAction::PreviewDevice(String::new()));
        }
    });
    action
}

/// Versão do yt-dlp + botão de atualização com retorno na própria tela.
fn ytdlp_section(ui: &mut egui::Ui, st: &YtdlpPanel) -> bool {
    section(ui, "Extração de áudio (yt-dlp)");
    let mut clicked = false;
    match &st.path {
        None => hint(ui, "yt-dlp não encontrado: coloque o yt-dlp.exe na pasta bin ao lado do ytmusic-rs.exe."),
        Some(path) => {
            let version = st.version.as_deref().unwrap_or("consultando…");
            let origin = st.origin.as_deref().map(|o| format!(" — {o}")).unwrap_or_default();
            ui.label(egui::RichText::new(format!("Versão {version}{origin}")).font(theme::font(13.0)));
            hint(ui, path);
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if st.updating {
                    ui.add(egui::Spinner::new().size(16.0));
                    ui.label(egui::RichText::new("Atualizando o yt-dlp…").font(theme::font(13.0)).color(theme::text_dim()));
                } else if ui.button(UPDATE_YTDLP).on_hover_text("O YouTube muda o player com frequência: atualize se as músicas pararem de tocar.").clicked() {
                    clicked = true;
                }
            });
            if let Some((ok, msg)) = &st.result {
                let color = if *ok { theme::offline() } else { theme::error() };
                ui.add(egui::Label::new(egui::RichText::new(msg).font(theme::font(12.0)).color(color)).wrap());
            }
        }
    }
    clicked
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
    let modal = egui::Modal::new(egui::Id::unique("playlist-dialog")).show(ctx, |ui| {
        // Configurações têm geometria própria (fixa, 2 colunas); os demais, 420 px.
        if !matches!(dialog, Dialog::Settings { .. }) {
            ui.set_width(match dialog {
                Dialog::AppUpdate { .. } => 460.0,
                Dialog::Import(_) => 560.0_f32.min(ui.ctx().content_rect().width() - 64.0),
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
                action = settings_form(ui, draft, storage, ytdlp, nightbot, themes, system, about, tab)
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
