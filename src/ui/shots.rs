//! Modo `--shots <pasta>`: auditoria visual com capturas reais da janela.
//!
//! O app percorre sozinho telas × tamanhos de janela × temas (Início, Explorar,
//! Busca, A seguir com o cartão do Song Request, Letras sincronizadas, a tela
//! Song Request (com pedidos, aba do pool, fila vazia, inativa com o catálogo
//! tocando e desconectada), Configurações, o atualizador assistido, Estatísticas,
//! Downloads em lote e mini-player) e, a cada tela estável, grava `<pasta>\ready.txt`
//! com o nome da captura (v1.8.1: `--shots <pasta> foco` = roteiro curto do
//! mini-player, da Tocando agora e da geometria da janela, ver [`focus_script`];
//! v2.0: `--shots <pasta> v20` = os elementos novos da 2.0, ver [`v20_script`]).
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
    /// v2.1.0: toca um clipe oficial (com letra sincronizada), vai para `secs` e pausa.
    ClipAndPark(u64),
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
    /// v2.0: Modo Falar ligado/desligado (🎤 na barra).
    Duck(bool),
    /// v2.0: inspetor de áudio aberto/fechado.
    Inspector(bool),
    /// v2.0: rola a aba aberta das Configurações até a seção com este título.
    SettingsAnchor(&'static str),
    /// v2.0: Integrações com a música atual ligada (situação fictícia, só desenho).
    NightbotNowDemo,
    /// v2.0 (2.0.0): tira os avisos (toasts) da tela antes de uma captura.
    ClearToasts,
    /// v2.0 (2.0.0): escala da interface (como o DPI do Windows: 1,25 = 125%). Com
    /// `Size` em pontos, a janela em pixels cresce junto.
    Zoom(f32),
    /// v1.8.1 (geometria): maximiza/restaura a janela pelo egui (como o botão da moldura).
    Maximize(bool),
    /// v1.8.1 (geometria): minimiza e restaura sozinha 1,5 s depois (minimizada,
    /// o eframe não chama `App::ui`: quem restaura é uma thread, pelo Win32).
    Minimize,
    /// v1.8.1 (geometria): oculta na bandeja e reaparece sozinha 1,5 s depois
    /// (o egui não roda com a janela oculta, então quem reabre é uma thread).
    Tray,
    /// v2.1.0: versões e estilo da letra (só nesta execução).
    Lyrics { romaji: bool, translate: bool, style: crate::models::LyricsStyle },
    /// v2.1.0: modo vídeo: `None` = opção desligada; `Some(false)` = permitido, na capa;
    /// `Some(true)` = vídeo na tela.
    Video(Option<bool>),
    /// v2.1.0: desenho da tela cheia do vídeo, no tamanho atual da janela.
    FullLayout(bool),
    /// v2.1.0 (imagem do README): [`SHOTS_LYRICS`] no lugar da letra da faixa atual.
    PublicDomainLyrics,
    /// v2.1.2: [`SHOTS_WORLD`] no lugar da letra; `true` = com tempo por palavra.
    DemoLyrics(bool),
    /// v2.1.0: "Mais" da 1ª seção que tiver (Top músicas, na página de artista).
    MoreSongs,
    /// v2.1.1: estado de erro fictício na tela (`None` = volta ao normal).
    Trouble(Option<Trouble>),
    /// v2.1.3: conta conectada só no desenho, com playlists fictícias na barra lateral.
    DemoAccount(bool),
    /// v2.1.3: abre ou fecha os ajustes da letra (tamanho e sincronia).
    LyricsAdjust(bool),
    /// v2.1.4: Vídeo escolhido com a busca do clipe neste estado (só o desenho).
    Clip(super::clip_hunt::State),
    /// v2.1.5: a letra na tela passa a ser a da faixa do álbum sobre um clipe de outra duração.
    AlbumTimes,
    Capture(String),
}

/// v2.1.1: o que deu errado nas capturas dos estados de erro.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Trouble {
    /// Player esperando a rede (faixa de aviso; no mini, a linha do artista).
    Network,
    /// Faixas indisponíveis puladas (aviso com o resumo).
    Skipped,
    /// A página não carregou.
    Page,
    /// "Carregar mais" falhou no fim da lista.
    More,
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

/// Qual roteiro o `--shots` percorre.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Script {
    #[default]
    Full,
    /// v1.8.1: `foco`.
    Focus,
    /// v2.0: `v20`.
    V20,
    /// v2.1.0: `v21`.
    V21,
    /// v2.1.1: `v211` — auditoria em 8 tamanhos, 4 escalas e 5 temas, com os estados de erro.
    V211,
    /// v2.1.2: `v212` — tela Tocando agora, estilos da letra, Song Request e Configurações.
    V212(Part),
    /// v2.1.3: `v213` — varredura de alinhamento em todas as telas, painel lateral e letras.
    V213(Part),
    /// v2.1.4: `v214` — estados da busca do clipe, e a busca de verdade em duas faixas.
    V214,
    /// v2.1.5: `v215` — clipe oficial com outra duração: oferta, abertura e aviso na letra.
    V215,
}

impl Script {
    pub fn from_arg(a: Option<&str>) -> Self {
        match a {
            Some("foco") => Script::Focus,
            Some("v20") => Script::V20,
            Some("v21") => Script::V21,
            Some("v211") => Script::V211,
            Some("v212") => Script::V212(Part::All),
            Some("v212-letras") => Script::V212(Part::Lyrics),
            Some("v212-config") => Script::V212(Part::Settings),
            Some("v212-tela") => Script::V212(Part::Screen),
            Some("v213") => Script::V213(Part::All),
            Some("v213-letras") => Script::V213(Part::Lyrics),
            Some("v213-tela") => Script::V213(Part::Screen),
            Some("v214") => Script::V214,
            Some("v215") => Script::V215,
            Some("readme") => Script::V212(Part::Readme),
            _ => Script::Full,
        }
    }
}

/// v2.0 (`--shots <pasta> v20`): os elementos novos em 900×560 e 1280×720, nos temas
/// Padrão, Claro e Alto Contraste — barra com o Modo Falar (🎤 aceso), inspetor de
/// áudio, aviso "Fila substituída — Desfazer", Configurações › Áudio nas seções
/// Canais, Velocidade (tom preservado) e Modo Falar, Integrações com a música atual,
/// Tocando agora e mini-player.
pub fn v20_script() -> Vec<ShotStep> {
    use super::dialogs::SettingsTab;
    use ShotStep::*;
    // Captura sem avisos de passos anteriores por cima (os que a tela quer mostrar —
    // Modo Falar, Desfazer — usam `Capture` direto).
    let cap = |name: String| [ClearToasts, Capture(name)];
    let mut s = vec![Size(1280.0, 720.0), Theme(0), Search("queen bohemian rhapsody"), PlayFirstAndPark(62)];
    for (t, theme) in [(0usize, "padrao"), (4, "claro"), (3, "alto-contraste")] {
        s.push(Theme(t));
        for (w, h) in [(900.0, 560.0), (1280.0, 720.0)] {
            let tag = format!("{}x{}-{theme}", w as u32, h as u32);
            s.extend([Size(w, h), Home]);
            s.extend(cap(format!("{tag}-inicio")));
            s.extend([Duck(true), Capture(format!("{tag}-modo-falar")), Duck(false), Inspector(true)]);
            s.extend(cap(format!("{tag}-inspetor")));
            s.extend([Inspector(false), Settings(false), SettingsTab(SettingsTab::Audio), SettingsAnchor("Canais")]);
            s.extend(cap(format!("{tag}-config-canais-velocidade")));
            s.push(SettingsAnchor(super::dialogs::DUCK_TITLE));
            s.extend(cap(format!("{tag}-config-modo-falar")));
            s.extend([SettingsTab(SettingsTab::Integrations), NightbotNowDemo, SettingsAnchor(super::dialogs::NOW_TITLE)]);
            s.extend(cap(format!("{tag}-config-musica-atual")));
            s.extend([CloseDialog, NowPlaying(true)]);
            s.extend(cap(format!("{tag}-tocando-agora")));
            s.extend([NowPlaying(false), Mini(true)]);
            s.extend(cap(format!("{tag}-mini")));
            s.push(Mini(false));
        }
    }
    // 2.0.0: as telas novas nos outros tamanhos pedidos (tema Padrão).
    s.push(Theme(0));
    for (w, h) in V20_EXTRA_SIZES {
        let tag = format!("{}x{}-padrao", w as u32, h as u32);
        s.extend([Size(w, h), Home]);
        s.extend(cap(format!("{tag}-inicio")));
        s.push(Inspector(true));
        s.extend(cap(format!("{tag}-inspetor")));
        s.extend([Inspector(false), Settings(false), SettingsTab(SettingsTab::Audio), SettingsAnchor("Canais")]);
        s.extend(cap(format!("{tag}-config-canais-velocidade")));
        s.extend([SettingsTab(SettingsTab::Integrations), NightbotNowDemo, SettingsAnchor(super::dialogs::NOW_TITLE)]);
        s.extend(cap(format!("{tag}-config-musica-atual")));
        s.extend([CloseDialog, NowPlaying(true)]);
        s.extend(cap(format!("{tag}-tocando-agora")));
        s.push(NowPlaying(false));
    }
    // 2.0.0: escala de 125% a 200% (como o DPI do Windows) na janela mínima (900×560 pt).
    for z in V20_ZOOMS {
        let tag = format!("escala{}-900x560", (z * 100.0).round() as u32);
        s.extend([Zoom(z), Size(900.0, 560.0), Home]);
        s.extend(cap(format!("{tag}-inicio")));
        s.push(Inspector(true));
        s.extend(cap(format!("{tag}-inspetor")));
        s.extend([Inspector(false), Settings(false), SettingsTab(SettingsTab::Integrations), NightbotNowDemo, SettingsAnchor(super::dialogs::NOW_TITLE)]);
        s.extend(cap(format!("{tag}-config-musica-atual")));
        s.extend([CloseDialog, NowPlaying(true)]);
        s.extend(cap(format!("{tag}-tocando-agora")));
        s.extend([NowPlaying(false), Mini(true)]);
        s.extend(cap(format!("{tag}-mini")));
        s.push(Mini(false));
    }
    s.extend([Zoom(1.0), Size(1280.0, 720.0)]);
    // 2.0.0: álbum com o painel lateral aberto na janela mínima (cabeçalho e linhas
    // estreitos: botões, colunas e filtro).
    s.extend([Size(900.0, 560.0), Panel(Some(super::soak::SoakTab::Queue)), Album(SHOTS_ALBUM)]);
    s.extend(cap("900x560-padrao-album-painel".into()));
    s.extend([Filter("love")]);
    s.extend(cap("900x560-padrao-album-painel-filtro".into()));
    s.extend([Panel(None), Size(1280.0, 720.0)]);
    // Song Request com pedidos fictícios (para o README e a auditoria).
    s.extend([Theme(0), Size(1280.0, 720.0), Requests, SongRequest]);
    s.extend(cap("1280x720-padrao-song-request".into()));
    s.extend([ClearRequests, Home]);
    // Fila substituída: tocar outra busca troca a fila e mostra o "Desfazer" (20 s).
    s.extend([Theme(0), Size(1280.0, 720.0), Search("the weeknd blinding lights"), PlayFirstAndPark(40), Capture("1280x720-padrao-desfazer".into())]);
    s.extend([Size(900.0, 560.0), Capture("900x560-padrao-desfazer".into())]);
    s
}

/// "Furusato" (Takano Tatsuyuki, 1914, domínio público): verso, romanização e tradução
/// próprias para a imagem do README.
pub const SHOTS_LYRICS: [[&str; 3]; 8] = [
    ["兎追いし彼の山", "Usagi oishi kano yama", "Aquela montanha onde eu corria atrás das lebres"],
    ["小鮒釣りし彼の川", "Kobuna tsurishi kano kawa", "Aquele rio onde eu pescava peixinhos"],
    ["夢は今も巡りて", "Yume wa ima mo megurite", "Os sonhos ainda hoje voltam a rondar"],
    ["忘れ難き故郷", "Wasure gataki furusato", "Minha terra natal, difícil de esquecer"],
    ["如何に在ます父母", "Ika ni imasu chichi haha", "Como estarão meu pai e minha mãe?"],
    ["恙無しや友垣", "Tsutsuga nashi ya tomogaki", "Estarão bem os meus amigos?"],
    ["雨に風につけても", "Ame ni kaze ni tsukete mo", "Quando chove e quando venta"],
    ["思い出づる故郷", "Omoi izuru furusato", "É dela que eu me lembro"],
];

/// v2.1.3: playlists fictícias da barra lateral nas capturas (nomes curtos, longos e o
/// bastante para a lista rolar).
pub const SHOTS_PLAYLISTS: [&str; 12] = [
    "Músicas que gostei",
    "Treino de força",
    "Rock clássico dos anos 70 e 80 para a estrada",
    "Metal japonês",
    "Para estudar",
    "Domingo de manhã",
    "Anisongs",
    "Trilhas de jogos",
    "Samba de roda",
    "Festa de fim de ano",
    "Jazz",
    "Descobertas da semana",
];

/// Clipe oficial usado nas capturas do modo vídeo: (id, título, artista).
pub const SHOTS_CLIP: (&str, &str, &str) = ("SX_ViT4Ra7k", "Lemon", "Kenshi Yonezu");
/// Artista público usado na captura da página de artista e do "Mais".
pub const SHOTS_ARTIST: &str = "UCmMUZbaYdNH0bEd1PAlAqsA";

/// v2.1.0 (`--shots <pasta> v21`): página de artista e a lista do "Mais", Tocando agora com
/// romanização, tradução, os seis estilos e o modo vídeo, aba Letras e as seções novas das
/// Configurações, em 900×560 e 1280×720 nos temas Padrão, Claro e Alto Contraste; mais
/// Full HD, QHD e as escalas de DPI.
pub fn v21_script() -> Vec<ShotStep> {
    use super::dialogs::{self, SettingsTab};
    use super::soak::SoakTab;
    use crate::models::LyricsStyle;
    use ShotStep::*;
    let cap = |name: String| [ClearToasts, Capture(name)];
    let lyrics = |on: bool, style| Lyrics { romaji: on, translate: on, style };
    let classic = LyricsStyle::Classic;
    // Letra em japonês, sincronizada, com clipe oficial.
    let mut s = vec![Size(1280.0, 720.0), Theme(0), Search("lemon 米津玄師"), PlayFirstAndPark(62)];
    for (t, theme) in [(0usize, "padrao"), (4, "claro"), (3, "alto-contraste")] {
        s.push(Theme(t));
        for (w, h) in [(900.0, 560.0), (1280.0, 720.0)] {
            let tag = format!("{}x{}-{theme}", w as u32, h as u32);
            s.extend([Size(w, h), Home]);
            s.extend(cap(format!("{tag}-inicio")));
            s.push(Album(SHOTS_ARTIST));
            s.extend(cap(format!("{tag}-artista")));
            s.push(MoreSongs);
            s.extend(cap(format!("{tag}-artista-mais")));
            s.extend([Panel(Some(SoakTab::Lyrics)), lyrics(true, classic)]);
            s.extend(cap(format!("{tag}-letras-painel")));
            s.extend([Panel(None), lyrics(false, classic), NowPlaying(true)]);
            s.extend(cap(format!("{tag}-tocando-agora")));
            s.extend([lyrics(true, classic), Video(Some(false))]);
            s.extend(cap(format!("{tag}-tocando-agora-versoes")));
            s.extend([ClipAndPark(75), Video(Some(true))]);
            s.extend(cap(format!("{tag}-tocando-agora-video")));
            s.extend([Video(None), NowPlaying(false), Settings(false), SettingsTab(SettingsTab::Playback), SettingsAnchor(dialogs::VIDEO_TITLE)]);
            s.extend(cap(format!("{tag}-config-video")));
            s.extend([SettingsTab(SettingsTab::Appearance), SettingsAnchor(dialogs::LYRICS_TITLE)]);
            s.extend(cap(format!("{tag}-config-letras")));
            s.push(CloseDialog);
        }
    }
    s.extend([Theme(0), Size(1280.0, 720.0), NowPlaying(true)]);
    for style in LyricsStyle::ALL {
        s.push(lyrics(true, style));
        s.extend(cap(format!("1280x720-padrao-estilo-{}", style.key())));
    }
    s.extend([lyrics(true, classic), Video(Some(true)), FullLayout(true)]);
    s.extend(cap("1280x720-padrao-video-tela-cheia".into()));
    s.extend([FullLayout(false), Video(Some(false))]);
    for (w, h) in [(1920.0, 1080.0), (2560.0, 1440.0)] {
        let tag = format!("{}x{}-padrao", w as u32, h as u32);
        s.push(Size(w, h));
        s.extend(cap(format!("{tag}-tocando-agora-versoes")));
        s.push(Video(Some(true)));
        s.extend(cap(format!("{tag}-tocando-agora-video")));
        s.push(Video(Some(false)));
    }
    for z in V20_ZOOMS {
        let tag = format!("escala{}-900x560", (z * 100.0).round() as u32);
        s.extend([Zoom(z), Size(900.0, 560.0)]);
        s.extend(cap(format!("{tag}-tocando-agora-versoes")));
        s.push(Video(Some(true)));
        s.extend(cap(format!("{tag}-tocando-agora-video")));
        s.push(Video(Some(false)));
    }
    // Imagem do README: letra em domínio público, com as duas versões.
    s.extend([Zoom(1.0), NowPlaying(false), Size(1280.0, 720.0), Search("故郷 ふるさと 唱歌"), PlayFirstAndPark(40)]);
    s.extend([NowPlaying(true), Video(None), lyrics(true, LyricsStyle::AppleMusic), PublicDomainLyrics]);
    s.extend(cap("1280x720-padrao-readme-tocando-agora".into()));
    s.extend([lyrics(false, classic), NowPlaying(false)]);
    s
}

/// v2.1.1 (`--shots <pasta> v211`): as telas principais nos oito tamanhos e nas quatro
/// escalas de DPI da auditoria (tema Padrão) e, em 1280×720, nos cinco temas — mais os
/// estados de erro novos (rede, faixas puladas, página e lista que não carregaram).
pub fn v211_script() -> Vec<ShotStep> {
    use super::dialogs::{self, SettingsTab};
    use super::soak::SoakTab;
    use crate::models::LyricsStyle;
    use ShotStep::*;
    let cap = |name: String| [ClearToasts, Capture(name)];
    let mut s = vec![Size(1280.0, 720.0), Theme(0), Search("lemon 米津玄師"), PlayFirstAndPark(62)];
    s.push(Lyrics { romaji: true, translate: true, style: LyricsStyle::Classic });
    let tour = |s: &mut Vec<ShotStep>, tag: &str| {
        s.extend([NowPlaying(false), Panel(None), Home]);
        s.extend(cap(format!("{tag}-inicio")));
        s.push(Album(SHOTS_ARTIST));
        s.extend(cap(format!("{tag}-artista")));
        s.extend([MoreSongs, Panel(Some(SoakTab::Queue))]);
        s.extend(cap(format!("{tag}-mais-a-seguir")));
        s.extend([Panel(None), NowPlaying(true)]);
        s.extend(cap(format!("{tag}-tocando-agora")));
        s.extend([NowPlaying(false), Settings(false), SettingsTab(SettingsTab::Playback), SettingsAnchor(dialogs::VIDEO_TITLE)]);
        s.extend(cap(format!("{tag}-config-reproducao")));
        s.push(CloseDialog);
    };
    for (w, h) in V211_SIZES {
        s.push(Size(w, h));
        tour(&mut s, &format!("{}x{}", w as u32, h as u32));
    }
    for z in [1.25, 1.5, 2.0] {
        s.extend([Zoom(z), Size(900.0, 560.0)]);
        tour(&mut s, &format!("escala{}", (z * 100.0).round() as u32));
    }
    s.extend([Zoom(1.0), Size(1280.0, 720.0)]);
    for (t, theme) in THEME_NAMES.iter().enumerate() {
        s.push(Theme(t));
        tour(&mut s, theme);
        s.extend([Palette(Some("veloc"))]);
        s.extend(cap(format!("{theme}-paleta")));
        s.extend([Palette(None), Requests, SongRequest]);
        s.extend(cap(format!("{theme}-song-request")));
        s.extend([ClearRequests, SongRequestInactive, DownloadsBatch]);
        s.extend(cap(format!("{theme}-downloads")));
        s.extend([CancelBatch, AskClose]);
        s.extend(cap(format!("{theme}-fechar")));
        s.extend([CloseDialog, Album(SHOTS_ARTIST), ClearToasts, Trouble(Some(self::Trouble::Network)), Trouble(Some(self::Trouble::Skipped)), Capture(format!("{theme}-sem-rede"))]);
        s.extend([Mini(true)]);
        s.extend(cap(format!("{theme}-mini-sem-rede")));
        s.extend([Mini(false), Trouble(None), MoreSongs, Trouble(Some(self::Trouble::More))]);
        s.extend(cap(format!("{theme}-mais-falhou")));
        s.extend([Trouble(None), Home, Trouble(Some(self::Trouble::Page))]);
        s.extend(cap(format!("{theme}-pagina-falhou")));
        s.push(Trouble(None));
    }
    s.push(Theme(0));
    s
}

/// Versos escritos para as capturas dos estilos da letra: CJK, Hangul, cirílico e latim,
/// com a romanização e a tradução.
pub const SHOTS_WORLD: [[&str; 3]; 9] = [
    ["朝の光が窓をたたく", "Asa no hikari ga mado o tataku", "A luz da manhã bate na janela"],
    ["まだ見ぬ町へ歩き出す", "Mada minu machi e arukidasu", "Saio a pé para uma cidade que ainda não vi"],
    ["봄바람이 노래를 부르면", "Bombarami noraereul bureumyeon", "Quando a brisa da primavera canta"],
    ["나는 너에게 달려갈게", "Naneun neoege dallyeogalge", "Eu vou correndo até você"],
    ["Тихий вечер над рекой", "Tikhiy vecher nad rekoy", "Noite calma sobre o rio"],
    ["И звезда горит для нас", "I zvezda gorit dlya nas", "E uma estrela brilha para nós"],
    ["Every road will lead us home", "", "Toda estrada vai nos levar para casa"],
    ["E o refrão volta devagar", "", ""],
    ["Até a última canção", "", ""],
];

/// Parte do roteiro [`v212_script`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    All,
    /// Os seis estilos da letra.
    Lyrics,
    /// Todas as abas das Configurações.
    Settings,
    /// Tocando agora (abas e vídeo) e Song Request.
    Screen,
    /// `readme`: as imagens do README e do guia (`scripts/readme-images.ps1`).
    Readme,
}

/// v2.1.2 (`--shots <pasta> v212`, ou só `v212-letras`, `v212-config`, `v212-tela`): os seis
/// estilos da letra com verso simples e com tempo por palavra, a tela Tocando agora com o
/// seletor e as três abas, o Song Request e as Configurações inteiras — em três tamanhos,
/// nas escalas de DPI e nos temas Padrão e Claro.
pub fn v212_script(part: Part) -> Vec<ShotStep> {
    use super::dialogs::SettingsTab;
    use super::soak::SoakTab;
    use crate::models::LyricsStyle;
    use ShotStep::*;
    let cap = |name: String| [ClearToasts, Capture(name)];
    let themes = [(0usize, "padrao"), (4, "claro")];
    let sizes = [(900.0, 560.0), (1280.0, 720.0), (1920.0, 1080.0)];
    if part == Part::Readme {
        // Letra em domínio público e pedidos fictícios.
        let mut s = vec![Size(1280.0, 720.0), Theme(0), Search("故郷 ふるさと 唱歌"), PlayFirstAndPark(40), NowPlaying(true), Panel(Some(SoakTab::Lyrics)), Panel(None)];
        s.extend([Lyrics { romaji: true, translate: true, style: LyricsStyle::AppleMusic }, PublicDomainLyrics]);
        s.extend(cap("readme-tocando-agora".into()));
        s.extend([NowPlaying(false), Lyrics { romaji: false, translate: false, style: LyricsStyle::Classic }, Home]);
        s.extend(cap("readme-inicio".into()));
        s.extend([Requests, SongRequest]);
        s.extend(cap("readme-song-request".into()));
        s.extend([ClearRequests, Home, Settings(false), SettingsTab(SettingsTab::Playback)]);
        s.extend(cap("readme-configuracoes".into()));
        s.extend([CloseDialog, Mini(true)]);
        s.extend(cap("readme-mini-player".into()));
        s.push(Mini(false));
        return s;
    }
    let mut s = vec![Size(1280.0, 720.0), Theme(0), Search("lemon 米津玄師"), PlayFirstAndPark(62)];
    if matches!(part, Part::All | Part::Lyrics) {
        s.extend([NowPlaying(true), Panel(Some(SoakTab::Lyrics)), Panel(None)]);
        for (t, theme) in themes {
            s.push(Theme(t));
            for words in [false, true] {
                for style in LyricsStyle::ALL {
                    s.extend([Lyrics { romaji: true, translate: true, style }, DemoLyrics(words)]);
                    s.extend(cap(format!("letra-{theme}-{}-{}", if words { "palavra" } else { "verso" }, style.key())));
                }
            }
        }
        s.push(Theme(3));
        for style in LyricsStyle::ALL {
            s.extend([Lyrics { romaji: false, translate: false, style }, DemoLyrics(false)]);
            s.extend(cap(format!("letra-alto-contraste-{}", style.key())));
        }
        s.extend([Theme(0), Lyrics { romaji: false, translate: false, style: LyricsStyle::Classic }, NowPlaying(false)]);
    }
    if matches!(part, Part::All | Part::Screen) {
        for (t, theme) in themes {
            s.push(Theme(t));
            for (w, h) in sizes {
                let tag = format!("{}x{}-{theme}", w as u32, h as u32);
                s.extend([Size(w, h), NowPlaying(true)]);
                for (tab, name) in [(SoakTab::Queue, "a-seguir"), (SoakTab::Lyrics, "letra"), (SoakTab::Related, "relacionados")] {
                    s.extend([Panel(Some(tab)), Panel(None)]);
                    s.extend(cap(format!("tela-{tag}-{name}")));
                }
                s.push(NowPlaying(false));
                s.extend([Requests, SongRequest]);
                s.extend(cap(format!("tela-{tag}-song-request")));
                s.extend([ClearRequests, Home]);
                s.extend(cap(format!("tela-{tag}-inicio")));
            }
        }
        s.extend([Theme(0), ClipAndPark(75)]);
        for (t, theme) in themes {
            for (w, h) in sizes {
                s.extend([Theme(t), Size(w, h), NowPlaying(true), Panel(Some(SoakTab::Queue)), Panel(None), Video(Some(true))]);
                s.extend(cap(format!("tela-{}x{}-{theme}-video", w as u32, h as u32)));
                s.extend([Video(Some(false)), NowPlaying(false)]);
            }
        }
        s.push(Theme(0));
    }
    if matches!(part, Part::All | Part::Settings) {
        let tour = |s: &mut Vec<ShotStep>, tag: &str| {
            s.push(Settings(false));
            for (tab, name) in SettingsTab::ALL.into_iter().zip(["geral", "reproducao", "audio", "aparencia", "integracoes", "sistema"]) {
                s.push(SettingsTab(tab));
                s.extend(cap(format!("config-{tag}-{name}")));
            }
            s.push(CloseDialog);
        };
        for (t, theme) in themes {
            s.push(Theme(t));
            for (w, h) in sizes {
                s.push(Size(w, h));
                tour(&mut s, &format!("{}x{}-{theme}", w as u32, h as u32));
            }
        }
        s.push(Theme(0));
        for z in [1.25, 1.5, 2.0] {
            s.extend([Zoom(z), Size(900.0, 560.0)]);
            tour(&mut s, &format!("escala{}", (z * 100.0).round() as u32));
        }
        s.extend([Zoom(1.0), Size(1280.0, 720.0)]);
        // Partes que só aparecem ligadas ou roladas.
        for (tab, name, anchors) in SETTINGS_DEEP {
            s.extend([Settings(true), SettingsTab(tab), NightbotNowDemo, SeedEq]);
            for a in anchors {
                s.push(SettingsAnchor(a));
                let file: String = a.chars().map(plain).collect();
                s.extend(cap(format!("config-rolada-{name}-{file}")));
            }
            s.push(CloseDialog);
        }
        s.extend([Settings(true), NightbotForm, SettingsAnchor("Nightbot Song Request")]);
        s.extend(cap("config-nightbot-desconectado".into()));
        s.push(CloseDialog);
    }
    s
}

/// v2.1.4 (`--shots <pasta> v214`): Música | Vídeo procurando, sem clipe e com falha, na tela
/// e no painel, em 900×560 e 1280×720, nos temas Padrão e Claro; depois a busca de verdade
/// numa faixa com clipe oficial (vira o clipe) e numa sem (fica a capa).
pub fn v214_script() -> Vec<ShotStep> {
    use super::clip_hunt::State;
    use super::soak::SoakTab;
    use ShotStep::*;
    let cap = |name: String| [ClearToasts, Capture(name)];
    let mut s = vec![Size(1280.0, 720.0), Theme(0), DemoAccount(true), Search("avenged sevenfold the stage"), PlayFirstAndPark(40)];
    for (t, theme) in [(0usize, "padrao"), (4, "claro")] {
        s.push(Theme(t));
        for (w, h) in [(1280.0, 720.0), (900.0, 560.0)] {
            s.push(Size(w, h));
            for (place, open) in [("tela", [Panel(None), NowPlaying(true)]), ("painel", [NowPlaying(false), Panel(Some(SoakTab::Queue))])] {
                // Em Música durante a mudança: com Vídeo, a busca de verdade começaria aqui.
                s.push(Video(Some(false)));
                s.extend(open);
                let tag = format!("{place}-{}x{}-{theme}", w as u32, h as u32);
                for (state, name) in [(State::NotFound, "sem-clipe"), (State::Failed, "falha"), (State::Searching, "procurando")] {
                    s.push(Clip(state));
                    s.extend(cap(format!("{tag}-{name}")));
                }
            }
        }
    }
    s.extend([Theme(0), Size(1280.0, 720.0), Video(Some(false)), Panel(None), NowPlaying(true), Video(Some(true))]);
    s.extend(cap("real-com-clipe".into()));
    s.extend([NowPlaying(false), Search("tenacious d kickapoo"), PlayFirstAndPark(40), NowPlaying(true)]);
    s.extend(cap("real-sem-clipe".into()));
    s.extend([Video(None), NowPlaying(false), DemoAccount(false)]);
    s
}

/// v2.1.5 (`--shots <pasta> v215`): a oferta do clipe com outra duração e "abrindo", na tela e
/// no painel, em 900×560 e 1280×720, nos temas Padrão e Claro; depois o clipe de verdade de
/// uma música com cena de abertura, com o aviso e os ajustes da letra.
pub fn v215_script() -> Vec<ShotStep> {
    use super::clip_hunt::State;
    use super::soak::SoakTab;
    use ShotStep::*;
    let cap = |name: String| [ClearToasts, Capture(name)];
    let sizes = [(1280.0, 720.0), (900.0, 560.0)];
    let themes = [(0usize, "padrao"), (4, "claro")];
    let mut s = vec![Size(1280.0, 720.0), Theme(0), DemoAccount(true), Search("adele hello"), PlayFirstAndPark(40)];
    for (t, theme) in themes {
        s.push(Theme(t));
        for (w, h) in sizes {
            s.push(Size(w, h));
            for (place, open) in [("tela", [Panel(None), NowPlaying(true)]), ("painel", [NowPlaying(false), Panel(Some(SoakTab::Queue))])] {
                s.push(Video(Some(false)));
                s.extend(open);
                for (state, name) in [(State::Offer(71), "oferta"), (State::Opening, "abrindo")] {
                    s.push(Clip(state));
                    s.extend(cap(format!("{place}-{}x{}-{theme}-{name}", w as u32, h as u32)));
                }
            }
        }
    }
    s.extend([Theme(0), Size(1280.0, 720.0), Video(Some(false)), Panel(None), NowPlaying(true), Video(Some(true))]);
    s.extend([Panel(Some(SoakTab::Lyrics)), Panel(None)]);
    s.extend(cap("real-clipe-mais-longo".into()));
    for (t, theme) in themes {
        s.push(Theme(t));
        for (w, h) in sizes {
            let tag = format!("{}x{}-{theme}", w as u32, h as u32);
            s.extend([Size(w, h), NowPlaying(true), DemoLyrics(false), AlbumTimes]);
            s.extend(cap(format!("letra-tela-{tag}")));
            s.push(LyricsAdjust(true));
            s.extend(cap(format!("letra-ajustes-{tag}")));
            s.extend([LyricsAdjust(false), NowPlaying(false), Panel(Some(SoakTab::Lyrics)), DemoLyrics(false), AlbumTimes]);
            s.extend(cap(format!("letra-painel-{tag}")));
            s.push(Panel(None));
        }
    }
    s.extend([Theme(0), Video(None), NowPlaying(false), DemoAccount(false)]);
    s
}

/// v2.1.3 (`--shots <pasta> v213`, ou só `v213-letras`, `v213-tela`): todas as telas em
/// 900×560 e 1280×720, nos temas Padrão e Claro, com a conta fictícia na barra lateral; o
/// painel lateral nas três abas (com faixas anteriores e com vídeo), a Tocando agora com os
/// ajustes abertos, e os seis estilos da letra com verso simples e palavra a palavra.
pub fn v213_script(part: Part) -> Vec<ShotStep> {
    use super::soak::SoakTab;
    use crate::models::LyricsStyle;
    use ShotStep::*;
    let cap = |name: String| [ClearToasts, Capture(name)];
    let themes = [(0usize, "padrao"), (4, "claro")];
    let sizes = [(1280.0, 720.0), (900.0, 560.0)];
    let plain = |style| Lyrics { romaji: false, translate: false, style };
    let mut s = vec![Size(1280.0, 720.0), Theme(0), DemoAccount(true)];
    if matches!(part, Part::All | Part::Screen) {
        s.extend([Search("tenacious d kickapoo"), PlayFirstAndPark(62)]);
        for (t, theme) in themes {
            s.push(Theme(t));
            for (w, h) in sizes {
                let tag = format!("{}x{}-{theme}", w as u32, h as u32);
                s.push(Size(w, h));
                for (step, name) in [
                    (Home, "inicio"),
                    (Explore, "explorar"),
                    (Search("linkin park numb"), "busca"),
                    (Album(SHOTS_ARTIST), "artista"),
                    (Album(SHOTS_ALBUM), "album"),
                    (Stats, "estatisticas"),
                    (DownloadsBatch, "downloads"),
                    (SongRequest, "song-request"),
                ] {
                    s.push(step);
                    s.extend(cap(format!("{tag}-{name}")));
                }
                s.extend([CancelBatch, Home, QueueHistory]);
                s.extend(cap(format!("{tag}-painel-anteriores")));
                for (tab, name) in [(SoakTab::Queue, "a-seguir"), (SoakTab::Lyrics, "letra"), (SoakTab::Related, "relacionados")] {
                    s.push(Panel(Some(tab)));
                    s.extend(cap(format!("{tag}-painel-{name}")));
                }
                s.extend([NowPlaying(true), Panel(Some(SoakTab::Lyrics)), Panel(None)]);
                s.extend(cap(format!("{tag}-tocando-letra")));
                s.push(LyricsAdjust(true));
                s.extend(cap(format!("{tag}-tocando-ajustes")));
                s.extend([LyricsAdjust(false), Panel(Some(SoakTab::Related)), Panel(None)]);
                s.extend(cap(format!("{tag}-tocando-relacionados")));
                s.extend([Panel(Some(SoakTab::Queue)), Panel(None)]);
                s.extend(cap(format!("{tag}-tocando-a-seguir")));
                s.extend([NowPlaying(false), Mini(true)]);
                s.extend(cap(format!("{tag}-mini")));
                s.push(Mini(false));
            }
        }
        s.extend([Theme(0), Size(1920.0, 1080.0), Home, Panel(Some(SoakTab::Queue))]);
        s.extend(cap("1920x1080-padrao-painel-a-seguir".into()));
        // Vídeo no painel e na tela.
        s.push(ClipAndPark(75));
        for (w, h) in sizes {
            s.extend([Size(w, h), Panel(Some(SoakTab::Queue)), Video(Some(true))]);
            s.extend(cap(format!("{}x{}-padrao-painel-video", w as u32, h as u32)));
            s.push(NowPlaying(true));
            s.extend(cap(format!("{}x{}-padrao-tocando-video", w as u32, h as u32)));
            s.extend([NowPlaying(false), Video(Some(false)), Panel(None)]);
        }
        s.push(Size(1280.0, 720.0));
    }
    if matches!(part, Part::All | Part::Lyrics) {
        // Uma capa clara e outra escura, com letra sincronizada de verdade por baixo.
        for (query, cover) in [("lemon 米津玄師", "clara"), ("linkin park numb", "escura")] {
            s.extend([Theme(0), Search(query), PlayFirstAndPark(62), NowPlaying(true), Panel(Some(SoakTab::Lyrics)), Panel(None)]);
            for (t, theme) in themes {
                s.push(Theme(t));
                for (mode, words, stacked) in [("verso", false, false), ("palavra", true, false), ("empilhada", false, true)] {
                    for style in LyricsStyle::ALL {
                        s.extend([if stacked { Lyrics { romaji: true, translate: true, style } } else { plain(style) }, DemoLyrics(words)]);
                        s.extend(cap(format!("letra-{cover}-{theme}-{mode}-{}", style.key())));
                    }
                }
            }
            s.push(NowPlaying(false));
        }
        s.extend([Theme(0), plain(LyricsStyle::Classic)]);
    }
    s.push(DemoAccount(false));
    s
}

/// Letra para nome de arquivo: minúscula, sem acento, e traço no resto.
fn plain(c: char) -> char {
    match c.to_lowercase().next().unwrap_or(c) {
        'á' | 'ã' | 'â' => 'a',
        'é' | 'ê' => 'e',
        'í' => 'i',
        'ó' | 'õ' => 'o',
        'ú' => 'u',
        'ç' => 'c',
        c if c.is_ascii_alphanumeric() => c,
        _ => '-',
    }
}

/// Seções fotografadas no meio das abas: (aba, nome, títulos).
const SETTINGS_DEEP: [(super::dialogs::SettingsTab, &str, &[&str]); 4] = {
    use super::dialogs::{self, SettingsTab as T};
    [
        (T::Playback, "reproducao", &[dialogs::VIDEO_TITLE, dialogs::OFFLINE_TITLE]),
        (T::Audio, "audio", &[dialogs::EQ_TITLE, dialogs::CHANNELS_TITLE, dialogs::DUCK_TITLE]),
        (T::Appearance, "aparencia", &[dialogs::LYRICS_TITLE, dialogs::HOTKEYS_TITLE, dialogs::SHORTCUTS_TITLE]),
        (T::Integrations, "integracoes", &[dialogs::NOW_TITLE, dialogs::MODERATION_TITLE, dialogs::OBS_TITLE, dialogs::VOD_TITLE, dialogs::DISCORD_TITLE]),
    ]
};

/// Tamanhos da auditoria v2.1.1 (800×600 fica no mínimo da janela: 900×600).
pub const V211_SIZES: [(f32, f32); 8] =
    [(800.0, 600.0), (900.0, 560.0), (1024.0, 768.0), (1280.0, 720.0), (1366.0, 768.0), (1600.0, 900.0), (1920.0, 1080.0), (2560.0, 1440.0)];

/// 2.0.0: tamanhos além de 900×560 e 1280×720 no roteiro `v20` (tema Padrão).
pub const V20_EXTRA_SIZES: [(f32, f32); 4] = [(1024.0, 768.0), (1366.0, 768.0), (1920.0, 1080.0), (2560.0, 1440.0)];
/// 2.0.0: escalas da interface no roteiro `v20` (125%, 150%, 175%, 200%).
pub const V20_ZOOMS: [f32; 4] = [1.25, 1.5, 1.75, 2.0];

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
    /// `script` = qual roteiro (completo, `foco` ou `v20`).
    pub fn new(dir: PathBuf, script: Script) -> Self {
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::remove_file(dir.join("ready.txt"));
        let _ = std::fs::remove_file(dir.join("done.txt"));
        Self {
            dir,
            steps: match script {
                Script::Full => self::script(),
                Script::Focus => focus_script(),
                Script::V20 => v20_script(),
                Script::V21 => v21_script(),
                Script::V211 => v211_script(),
                Script::V212(part) => v212_script(part),
                Script::V213(part) => v213_script(part),
                Script::V214 => v214_script(),
                Script::V215 => v215_script(),
            },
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

    /// v2.0: o roteiro `v20` captura cada elemento novo nos 2 tamanhos × 3 temas
    /// pedidos (Padrão, Claro, Alto Contraste) e o aviso de Desfazer.
    #[test]
    fn v20_script_covers_new_elements_sizes_and_themes() {
        let names: Vec<String> = v20_script().into_iter().filter_map(|s| if let ShotStep::Capture(n) = s { Some(n) } else { None }).collect();
        for size in ["900x560", "1280x720"] {
            for theme in ["padrao", "claro", "alto-contraste"] {
                for what in ["modo-falar", "inspetor", "config-canais-velocidade", "config-modo-falar", "config-musica-atual", "tocando-agora", "mini"] {
                    let n = format!("{size}-{theme}-{what}");
                    assert!(names.contains(&n), "falta {n}");
                }
            }
            assert!(names.contains(&format!("{size}-padrao-desfazer")));
        }
        // 2.0.0: os outros tamanhos e as escalas de DPI; álbum estreito com o painel.
        for (w, h) in V20_EXTRA_SIZES {
            for what in ["inicio", "inspetor", "config-canais-velocidade", "config-musica-atual", "tocando-agora"] {
                let n = format!("{}x{}-padrao-{what}", w as u32, h as u32);
                assert!(names.contains(&n), "falta {n}");
            }
        }
        for z in ["125", "150", "175", "200"] {
            for what in ["inicio", "inspetor", "config-musica-atual", "tocando-agora", "mini"] {
                let n = format!("escala{z}-900x560-{what}");
                assert!(names.contains(&n), "falta {n}");
            }
        }
        assert!(names.contains(&"900x560-padrao-album-painel".to_owned()) && names.contains(&"900x560-padrao-album-painel-filtro".to_owned()));
        let steps = v20_script();
        assert_eq!(steps.last(), Some(&ShotStep::Capture("900x560-padrao-desfazer".into())));
        assert!(steps.contains(&ShotStep::Zoom(1.0)), "a escala volta a 100%");
        // Avisos limpos antes das capturas (fora as que mostram um aviso de propósito).
        for (i, s) in steps.iter().enumerate() {
            if let ShotStep::Capture(n) = s {
                if !n.ends_with("modo-falar") && !n.ends_with("desfazer") {
                    assert_eq!(steps[i - 1], ShotStep::ClearToasts, "{n} sem limpar os avisos");
                }
            }
        }
        let mut uniq = names.clone();
        uniq.sort();
        uniq.dedup();
        assert_eq!(uniq.len(), names.len(), "nomes repetidos");
        assert_eq!(Script::from_arg(Some("v20")), Script::V20);
        assert_eq!(Script::from_arg(Some("foco")), Script::Focus);
        assert_eq!(Script::from_arg(None), Script::Full);
        assert_eq!(THEME_NAMES[3], "alto-contraste");
        assert_eq!(THEME_NAMES[4], "claro");
    }

    /// v2.1.0: o roteiro `v21` cobre cada elemento novo nos tamanhos e temas pedidos, os
    /// seis estilos e as escalas, e termina com tudo desligado.
    #[test]
    fn v210_script_covers_new_elements() {
        let steps = v21_script();
        let names: Vec<&String> = steps.iter().filter_map(|s| if let ShotStep::Capture(n) = s { Some(n) } else { None }).collect();
        let has = |n: String| assert!(names.contains(&&n), "falta {n}");
        for size in ["900x560", "1280x720"] {
            for theme in ["padrao", "claro", "alto-contraste"] {
                for what in ["inicio", "artista", "artista-mais", "letras-painel", "tocando-agora", "tocando-agora-versoes", "tocando-agora-video", "config-video", "config-letras"] {
                    has(format!("{size}-{theme}-{what}"));
                }
            }
        }
        for style in crate::models::LyricsStyle::ALL {
            has(format!("1280x720-padrao-estilo-{}", style.key()));
        }
        for z in ["125", "150", "175", "200"] {
            has(format!("escala{z}-900x560-tocando-agora-video"));
        }
        let mut uniq = names.clone();
        uniq.sort();
        uniq.dedup();
        assert_eq!(uniq.len(), names.len(), "nomes repetidos");
        assert_eq!(steps.iter().rev().find(|s| matches!(s, ShotStep::Video(_))), Some(&ShotStep::Video(None)));
        assert_eq!(Script::from_arg(Some("v21")), Script::V21);
    }

    #[test]
    fn v214_script_shows_every_search_state() {
        let steps = v214_script();
        let names: Vec<&String> = steps.iter().filter_map(|s| if let ShotStep::Capture(n) = s { Some(n) } else { None }).collect();
        assert_eq!(names.len(), 2 * 2 * 2 * 3 + 2);
        assert_eq!(names.iter().collect::<std::collections::HashSet<_>>().len(), names.len(), "nomes repetidos");
        assert_eq!(steps.iter().rev().find(|s| matches!(s, ShotStep::Video(_))), Some(&ShotStep::Video(None)));
        assert_eq!(Script::from_arg(Some("v214")), Script::V214);
    }

    #[test]
    fn v215_script_shows_the_offer_and_the_notice() {
        let steps = v215_script();
        let names: Vec<&String> = steps.iter().filter_map(|s| if let ShotStep::Capture(n) = s { Some(n) } else { None }).collect();
        assert_eq!(names.len(), 2 * 2 * 2 * 2 + 1 + 2 * 2 * 3);
        assert_eq!(names.iter().collect::<std::collections::HashSet<_>>().len(), names.len(), "nomes repetidos");
        assert_eq!(steps.iter().rev().find(|s| matches!(s, ShotStep::Video(_))), Some(&ShotStep::Video(None)));
        assert_eq!(Script::from_arg(Some("v215")), Script::V215);
    }

    /// v2.1.1: 8 tamanhos, 3 escalas além de 100% e 5 temas; os erros em todos os temas e
    /// nada fica ligado no fim.
    #[test]
    fn v211_script_covers_sizes_scales_themes_and_errors() {
        let steps = v211_script();
        let names: Vec<&String> = steps.iter().filter_map(|s| if let ShotStep::Capture(n) = s { Some(n) } else { None }).collect();
        let has = |n: String| assert!(names.contains(&&n), "falta {n}");
        let tags = V211_SIZES.iter().map(|(w, h)| format!("{w}x{h}")).chain(["escala125", "escala150", "escala200"].map(String::from)).chain(THEME_NAMES.map(String::from));
        for tag in tags {
            for what in ["inicio", "artista", "mais-a-seguir", "tocando-agora", "config-reproducao"] {
                has(format!("{tag}-{what}"));
            }
        }
        for theme in THEME_NAMES {
            for what in ["paleta", "song-request", "downloads", "fechar", "sem-rede", "mini-sem-rede", "mais-falhou", "pagina-falhou"] {
                has(format!("{theme}-{what}"));
            }
        }
        let mut uniq = names.clone();
        uniq.sort();
        uniq.dedup();
        assert_eq!(uniq.len(), names.len(), "nomes repetidos");
        assert_eq!(steps.iter().rev().find(|s| matches!(s, ShotStep::Trouble(_))), Some(&ShotStep::Trouble(None)));
        assert_eq!(Script::from_arg(Some("v211")), Script::V211);
    }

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
