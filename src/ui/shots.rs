//! Modo `--shots <pasta>`: auditoria visual com capturas reais da janela.
//!
//! O app percorre sozinho telas × tamanhos de janela × temas (Início, Explorar,
//! Busca, A seguir com o cartão do Song Request, Letras sincronizadas, a tela
//! Song Request (com pedidos, aba do pool, fila vazia, inativa com o catálogo
//! tocando e desconectada), Configurações, o atualizador assistido, Estatísticas,
//! Downloads em lote e mini-player) e, a cada tela estável, grava `<pasta>\ready.txt`
//! com o nome da captura. Um script externo tira a captura só da janela
//! (`PrintWindow` com `PW_RENDERFULLCONTENT`), salva `<nome>.png` e apaga o
//! `ready.txt`; o app então segue. No fim grava `done.txt` e fecha.
//! Como no `--soak`: sem sessão, sem token do Nightbot (o status do Nightbot é
//! fictício, só para desenhar), sem gravar a fila e com volume 0.

use std::path::PathBuf;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq)]
pub enum ShotStep {
    /// Tamanho interno da janela (pontos; a 100% de escala = pixels).
    Size(f32, f32),
    /// Preset de tema (0 = padrão, 1 = OLED, 2 = Meia-Noite, 3 = Alto Contraste).
    Theme(usize),
    Home,
    Explore,
    Search(&'static str),
    /// Toca a 1ª música da busca, vai para `secs` e pausa (letra parada no mesmo verso).
    PlayFirstAndPark(u64),
    /// Pedidos fictícios do chat + um do pool logo depois da atual; a faixa atual
    /// vira pedido do chat ("Tocando agora") e o pool ganha músicas fictícias.
    Requests,
    /// Tira os pedidos pendentes (fila do chat vazia; a atual continua pedido).
    ClearRequests,
    /// Conta do Nightbot fictícia conectada (`false` = estado desconectado).
    NightbotConnected(bool),
    /// Tela Song Request.
    SongRequest,
    /// Aba da tela Song Request em janelas compactas.
    SongRequestTab(super::song_request::SrTab),
    /// v1.4: Song Request desativado pelo catálogo (a faixa atual deixa de ser
    /// pedido e os pendentes saem): indicador "Inativo" + "Retomar".
    SongRequestInactive,
    /// Liga o Song Request de novo (o `Requests` seguinte repõe os pedidos).
    SongRequestActive,
    /// Modal do aviso ⬆ (atualizador assistido) com um download fictício a 44%.
    AppUpdateModal,
    /// "Gostei" fictício nas 2 primeiras músicas da tela (sem conta não há curtidas).
    SeedLikes,
    /// Painel lateral: `None` fecha; senão abre na aba.
    Panel(Option<super::soak::SoakTab>),
    /// Abre as Configurações (`true` = rolada até a seção do Nightbot).
    Settings(bool),
    /// Configurações roladas até "Áudio" (saída, equalizador, crossfade).
    SettingsAudio,
    /// Equalizador ligado com o preset Bass Boost e crossfade de 3 s no rascunho.
    SeedEq,
    /// Diálogo do X (1ª vez).
    AskClose,
    /// Abre um álbum/playlist (browseId).
    Album(&'static str),
    /// Filtro da lista com o texto e ordenação por duração.
    Filter(&'static str),
    /// Biblioteca › Estatísticas (histórico local desta execução).
    Stats,
    /// Biblioteca › Downloads com um lote fictício ("Baixando 14 de 80…").
    DownloadsBatch,
    /// Encerra o lote fictício.
    CancelBatch,
    /// Configurações roladas até "Sistema e diagnóstico", com uma versão nova
    /// fictícia (aviso na seção e na barra superior).
    SettingsSystem,
    /// Troca a categoria das Configurações abertas.
    SettingsTab(super::dialogs::SettingsTab),
    /// Destaque roxo no rascunho das Configurações (prévia aplicada).
    SeedAccent,
    /// Seção do Nightbot desconectada com o formulário do app preenchido
    /// (Client ID/Secret, botões "Colar" e "Criar app no Nightbot"; v1.3.3).
    NightbotForm,
    CloseDialog,
    Mini(bool),
    /// v1.5: pula para a 4ª faixa da fila, abre "Mostrar N faixas anteriores" na
    /// aba A seguir e marca "Gostei" fictício em duas faixas da fila.
    QueueHistory,
    /// v1.6: tela Tocando agora (capa grande + letra sincronizada) aberta/fechada.
    NowPlaying(bool),
    /// v1.6: paleta de comandos aberta com o texto (`None` fecha).
    Palette(Option<&'static str>),
    Capture(String),
}

pub const RESOLUTIONS: [(f32, f32); 4] = [(900.0, 560.0), (1280.0, 720.0), (1920.0, 1080.0), (2560.0, 1440.0)];
/// Álbum público (anônimo) usado na captura do filtro.
pub const SHOTS_ALBUM: &str = "MPREb_0Zt5RTN8i8L";
pub const THEME_NAMES: [&str; 5] = ["padrao", "oled", "meia-noite", "alto-contraste", "claro"];

/// Roteiro completo: todas as telas em 4 tamanhos (tema padrão), as telas
/// principais nos outros 3 temas a 1280×720 e o mini-player nos 4 temas.
pub fn script() -> Vec<ShotStep> {
    use super::soak::SoakTab;
    use ShotStep::*;
    let mut s = vec![
        Size(1280.0, 720.0),
        Theme(0),
        Search("queen bohemian rhapsody"),
        PlayFirstAndPark(62),
        Requests,
    ];
    for (w, h) in RESOLUTIONS {
        let tag = format!("{}x{}", w as u32, h as u32);
        s.extend([
            Size(w, h),
            Panel(None),
            Home,
            Capture(format!("{tag}-inicio")),
            Explore,
            Capture(format!("{tag}-explorar")),
            Search("queen"),
            SeedLikes,
            Capture(format!("{tag}-busca")),
            Panel(Some(SoakTab::Queue)),
            Capture(format!("{tag}-a-seguir")),
            Panel(Some(SoakTab::Lyrics)),
            Capture(format!("{tag}-letras")),
            Panel(None),
            NowPlaying(true),
            Capture(format!("{tag}-tocando-agora")),
            NowPlaying(false),
            Palette(Some("")),
            Capture(format!("{tag}-paleta")),
            Palette(Some("veloc")),
            Capture(format!("{tag}-paleta-busca")),
            Palette(None),
            SongRequest,
            Capture(format!("{tag}-song-request")),
            Panel(Some(SoakTab::Queue)),
            Capture(format!("{tag}-song-request-painel")),
            Panel(None),
            SongRequestTab(super::song_request::SrTab::Pool),
            Capture(format!("{tag}-song-request-pool")),
            SongRequestTab(super::song_request::SrTab::Chat),
            ClearRequests,
            Capture(format!("{tag}-song-request-vazia")),
            SongRequestInactive,
            Capture(format!("{tag}-song-request-inativo")),
            SongRequestActive,
            NightbotConnected(false),
            Capture(format!("{tag}-song-request-desconectado")),
            NightbotConnected(true),
            Requests,
            Settings(false),
            Capture(format!("{tag}-config")),
            SettingsTab(super::dialogs::SettingsTab::Playback),
            Capture(format!("{tag}-config-reproducao")),
            SettingsTab(super::dialogs::SettingsTab::Appearance),
            SeedAccent,
            Capture(format!("{tag}-config-destaque")),
            CloseDialog,
            Settings(true),
            Capture(format!("{tag}-config-nightbot")),
            NightbotForm,
            Capture(format!("{tag}-config-nightbot-app")),
            CloseDialog,
            SettingsAudio,
            SeedEq,
            Capture(format!("{tag}-config-audio")),
            CloseDialog,
            AskClose,
            Capture(format!("{tag}-fechar")),
            CloseDialog,
            Album(SHOTS_ALBUM),
            Filter("love"),
            Capture(format!("{tag}-filtro")),
            Stats,
            Capture(format!("{tag}-estatisticas")),
            DownloadsBatch,
            Capture(format!("{tag}-downloads-lote")),
            CancelBatch,
            SettingsSystem,
            Capture(format!("{tag}-config-sistema")),
            CloseDialog,
            AppUpdateModal,
            Capture(format!("{tag}-atualizar")),
            CloseDialog,
        ]);
    }
    s.push(Size(1280.0, 720.0));
    s.extend([QueueHistory, Capture("1280x720-a-seguir-anteriores".into()), Size(900.0, 560.0), Capture("900x560-a-seguir-anteriores".into())]);
    s.extend([Size(1280.0, 720.0), Panel(None)]);
    for (t, name) in THEME_NAMES.iter().enumerate().skip(1) {
        s.extend([
            Theme(t),
            Home,
            Capture(format!("tema-{name}-inicio")),
            Panel(Some(SoakTab::Queue)),
            Capture(format!("tema-{name}-a-seguir")),
            Panel(Some(SoakTab::Lyrics)),
            Capture(format!("tema-{name}-letras")),
            Panel(None),
            NowPlaying(true),
            Capture(format!("tema-{name}-tocando-agora")),
            NowPlaying(false),
            Palette(Some("tema")),
            Capture(format!("tema-{name}-paleta")),
            Palette(None),
            SongRequest,
            Capture(format!("tema-{name}-song-request")),
            Settings(true),
            Capture(format!("tema-{name}-config-nightbot")),
            CloseDialog,
            Stats,
            Capture(format!("tema-{name}-estatisticas")),
        ]);
    }
    for (t, name) in THEME_NAMES.iter().enumerate() {
        s.extend([Theme(t), Mini(true), Capture(format!("mini-{name}")), Mini(false)]);
    }
    s.push(Theme(0));
    s
}

/// Espera mínima com a tela pronta antes da captura (capas e animações).
const SETTLE: Duration = Duration::from_millis(2000);
const CAPTURE_TIMEOUT: Duration = Duration::from_secs(30);
/// Tempo entre passos que não capturam (layout do novo tamanho/tema).
const STEP_GAP: Duration = Duration::from_millis(400);

pub struct Shots {
    pub dir: PathBuf,
    steps: Vec<ShotStep>,
    next: usize,
    last_step: Instant,
    /// Captura aguardando a tela estabilizar.
    waiting: Option<(String, Instant)>,
    ready_since: Option<Instant>,
    /// Passo bloqueante em andamento (tocar/estacionar a faixa).
    pub busy_until: Option<Instant>,
    pub finished: bool,
    pub taken: Vec<String>,
}

impl Shots {
    pub fn new(dir: PathBuf) -> Self {
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::remove_file(dir.join("ready.txt"));
        let _ = std::fs::remove_file(dir.join("done.txt"));
        Self {
            dir,
            steps: script(),
            next: 0,
            last_step: Instant::now(),
            waiting: None,
            ready_since: None,
            busy_until: None,
            finished: false,
            taken: Vec::new(),
        }
    }

    fn ready_file(&self) -> PathBuf {
        self.dir.join("ready.txt")
    }

    /// Próximo passo a executar (`None` = esperando). `stable` = tela pronta
    /// (página carregada, capas baixadas, nada carregando).
    pub fn tick(&mut self, stable: bool) -> Option<ShotStep> {
        if self.finished || self.ready_file().exists() {
            return None; // captura em andamento no script externo
        }
        let now = Instant::now();
        if let Some(until) = self.busy_until {
            if now < until {
                return None;
            }
            self.busy_until = None;
        }
        if let Some((name, since)) = self.waiting.clone() {
            let ok = if stable { now.duration_since(*self.ready_since.get_or_insert(now)) >= SETTLE } else {
                self.ready_since = None;
                false
            };
            if ok || now.duration_since(since) > CAPTURE_TIMEOUT {
                if !ok {
                    tracing::warn!("shots: {name} capturada sem estabilizar");
                }
                let _ = std::fs::write(self.ready_file(), &name);
                self.taken.push(name);
                self.waiting = None;
                self.ready_since = None;
                self.last_step = now;
            }
            return None;
        }
        // Todo passo espera a tela anterior assentar (ex.: tocar a 1ª da busca
        // só depois de a busca carregar).
        if now.duration_since(self.last_step) < STEP_GAP || (!stable && now.duration_since(self.last_step) < CAPTURE_TIMEOUT) {
            return None;
        }
        let Some(step) = self.steps.get(self.next).cloned() else {
            let _ = std::fs::write(self.dir.join("done.txt"), self.taken.join("\n"));
            self.finished = true;
            return None;
        };
        self.next += 1;
        self.last_step = now;
        if let ShotStep::Capture(name) = step {
            self.waiting = Some((name, now));
            self.ready_since = None;
            return None;
        }
        Some(step)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn script_covers_every_screen_size_and_theme() {
        let caps: Vec<String> = script()
            .into_iter()
            .filter_map(|s| if let ShotStep::Capture(n) = s { Some(n) } else { None })
            .collect();
        // v1.5: + a fila com as faixas anteriores abertas em 1280×720 e 900×560.
        // v1.6: + Tocando agora e paleta (vazia e com busca) por tamanho; + Tocando
        // agora e paleta por tema; + o tema Claro (8 telas + mini).
        assert_eq!(caps.len(), 4 * 26 + 4 * 8 + 5 + 2);
        assert!(caps.iter().any(|c| c == "1280x720-a-seguir-anteriores") && caps.iter().any(|c| c == "900x560-a-seguir-anteriores"));
        for (w, h) in RESOLUTIONS {
            for screen in [
                "inicio",
                "explorar",
                "busca",
                "a-seguir",
                "letras",
                "config",
                "config-nightbot",
                "config-nightbot-app",
                "config-audio",
                "fechar",
                "filtro",
                "estatisticas",
                "downloads-lote",
                "config-destaque",
                "config-sistema",
                "config-reproducao",
                "song-request",
                "song-request-painel",
                "song-request-pool",
                "song-request-vazia",
                "song-request-inativo",
                "song-request-desconectado",
                "atualizar",
                "tocando-agora",
                "paleta",
                "paleta-busca",
            ] {
                let n = format!("{}x{}-{screen}", w as u32, h as u32);
                assert!(caps.contains(&n), "{n}");
            }
        }
        for t in THEME_NAMES {
            assert!(caps.contains(&format!("mini-{t}")));
        }
        let mut uniq = caps.clone();
        uniq.sort();
        uniq.dedup();
        assert_eq!(uniq.len(), caps.len(), "nomes repetidos");
    }
}
