//! Modo `--shots <pasta>`: auditoria visual com capturas reais da janela.
//!
//! O app percorre sozinho telas × tamanhos de janela × temas (Início, Explorar,
//! Busca, A seguir com o cartão do Song Request, Letras sincronizadas, a tela
//! Song Request (com pedidos, aba do pool, fila vazia, inativa com o catálogo
//! tocando e desconectada), Configurações, o atualizador assistido, Estatísticas,
//! Downloads em lote e mini-player) e, a cada tela estável, grava `<pasta>\ready.txt`
//! com o nome da captura (v1.8.1: `--shots <pasta> foco` = roteiro curto do
//! mini-player, da Tocando agora e da geometria da janela, ver [`focus_script`]).
//! Um script externo tira a captura só da janela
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
    /// v1.8.1 (geometria): maximiza/restaura a janela pelo egui (como o botão da moldura).
    Maximize(bool),
    /// v1.8.1 (geometria): minimiza e restaura sozinha 1,5 s depois (minimizada,
    /// o eframe não chama `App::ui`: quem restaura é uma thread, pelo Win32).
    Minimize,
    /// v1.8.1 (geometria): oculta na bandeja e reaparece sozinha 1,5 s depois
    /// (o egui não roda com a janela oculta, então quem reabre é uma thread).
    Tray,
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

/// v1.8.1: roteiro curto (`--shots <pasta> foco`) para comparar antes/depois o
/// mini-player, a Tocando agora e a barra do player, mais a geometria da janela
/// nativa (normal, maximizada, minimizada, bandeja) com o mini-player. O script
/// externo grava as medidas da janela (`geometria.txt`) em toda captura.
pub fn focus_script() -> Vec<ShotStep> {
    use ShotStep::*;
    let mut s = vec![Size(1280.0, 720.0), Theme(0), Search("queen bohemian rhapsody"), PlayFirstAndPark(62), Panel(None)];
    for (w, h) in [(900.0, 560.0), (1366.0, 768.0), (1920.0, 1080.0)] {
        let tag = format!("{}x{}", w as u32, h as u32);
        s.extend([Size(w, h), Home, Capture(format!("{tag}-inicio")), NowPlaying(true), Capture(format!("{tag}-tocando-agora")), NowPlaying(false)]);
    }
    s.push(Size(1280.0, 720.0));
    for (t, name) in THEME_NAMES.iter().enumerate() {
        s.extend([Theme(t), Mini(true), Capture(format!("mini-{name}")), Mini(false)]);
    }
    s.push(Theme(0));
    // Mini-player redimensionado: mínimo, largo e baixo, e alto.
    s.extend([
        Mini(true),
        Size(320.0, 112.0),
        Capture("mini-320x112".into()),
        Size(600.0, 112.0),
        Capture("mini-600x112".into()),
        Size(420.0, 220.0),
        Capture("mini-420x220".into()),
        Mini(false),
    ]);
    // Geometria: janela normal → mini → completa; maximizada → mini → completa;
    // minimizar/restaurar e bandeja com o mini aberto.
    s.extend([
        Size(1280.0, 720.0),
        Capture("geo-1-completa-normal".into()),
        Mini(true),
        Capture("geo-2-mini-da-normal".into()),
        Mini(false),
        Capture("geo-3-completa-de-volta".into()),
        Maximize(true),
        Capture("geo-4-completa-maximizada".into()),
        Mini(true),
        Capture("geo-5-mini-da-maximizada".into()),
        Capture("moldura-mini-da-maximizada".into()),
        Mini(false),
        Capture("geo-6-completa-de-volta-da-maximizada".into()),
        Maximize(false),
        Size(1280.0, 720.0),
        Mini(true),
        Minimize,
        Capture("geo-7-mini-minimizado-e-restaurado".into()),
        Tray,
        Capture("geo-8-mini-depois-da-bandeja".into()),
        Capture("moldura-mini-normal".into()),
        Mini(false),
        Capture("geo-9-completa-final".into()),
    ]);
    // Tom da capa no mini-player com uma capa colorida (a da Queen é quase branca:
    // sem saturação, o fundo do tema não muda), no escuro e no Claro.
    s.extend([
        Search("the weeknd blinding lights"),
        PlayFirstAndPark(40),
        Mini(true),
        Capture("mini-capa-colorida".into()),
        Theme(4),
        Capture("mini-capa-colorida-claro".into()),
        Theme(0),
        Mini(false),
    ]);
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
    /// `focus` = roteiro curto ([`focus_script`]) em vez do completo.
    pub fn new(dir: PathBuf, focus: bool) -> Self {
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::remove_file(dir.join("ready.txt"));
        let _ = std::fs::remove_file(dir.join("done.txt"));
        Self {
            dir,
            steps: if focus { focus_script() } else { script() },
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

    /// v1.8.1: o roteiro curto cobre o mini-player nos 5 temas e 3 tamanhos, a
    /// Tocando agora em 3 tamanhos e a troca mini ↔ completa a partir da maximizada.
    #[test]
    fn focus_script_covers_mini_now_playing_and_geometry() {
        let s = focus_script();
        let caps: Vec<String> = s.iter().filter_map(|s| if let ShotStep::Capture(n) = s { Some(n.clone()) } else { None }).collect();
        for t in THEME_NAMES {
            assert!(caps.contains(&format!("mini-{t}")), "{t}");
        }
        for n in ["mini-320x112", "mini-600x112", "mini-420x220", "900x560-tocando-agora", "1920x1080-tocando-agora", "geo-5-mini-da-maximizada"] {
            assert!(caps.iter().any(|c| c == n), "{n}");
        }
        let max = s.iter().position(|x| *x == ShotStep::Maximize(true)).expect("maximiza");
        let geo5 = s.iter().position(|x| *x == ShotStep::Capture("geo-5-mini-da-maximizada".into())).unwrap();
        assert!(s[max..geo5].contains(&ShotStep::Mini(true)), "mini aberto a partir da janela maximizada");
        let mut uniq = caps.clone();
        uniq.sort();
        uniq.dedup();
        assert_eq!(uniq.len(), caps.len(), "nomes repetidos");
    }
}
