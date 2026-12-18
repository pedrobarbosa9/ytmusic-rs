//! Ícone na bandeja (menu de contexto) e atalhos globais. Ambos dependem do
//! loop de mensagens da thread que os cria, então são instalados na thread da
//! UI (o loop do winit também despacha as mensagens deles — mesmo com a janela
//! oculta, porque o loop continua bloqueado em `GetMessage`, sem desenhar).

use std::cell::RefCell;
use std::collections::HashMap;
use std::str::FromStr;
use std::sync::{Arc, Mutex};

use global_hotkey::hotkey::HotKey;
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

use super::{OsCmd, OsHandle};
use crate::models::Hotkeys as HotkeyConfig;

thread_local! {
    // O ícone vive na thread da UI; "Sair" (mesma thread) o remove antes de encerrar.
    static TRAY: RefCell<Option<TrayIcon>> = const { RefCell::new(None) };
    // Itens que mudam de texto: faixa atual (desabilitado, só informa) e Pausar/Reproduzir.
    static NOW_ITEM: RefCell<Option<MenuItem>> = const { RefCell::new(None) };
    static PLAY_ITEM: RefCell<Option<MenuItem>> = const { RefCell::new(None) };
    static LAST: RefCell<(String, bool)> = const { RefCell::new((String::new(), false)) };
}

/// Estado mostrado no menu: (faixa atual, tocando).
pub type TrayState = Arc<dyn Fn() -> (Option<String>, bool) + Send + Sync>;

pub const NOTHING_PLAYING: &str = "Nada tocando";
pub const PAUSE: &str = "Pausar";
pub const PLAY: &str = "Reproduzir";
/// Itens de menu do Windows: limite visual e `&` vira atalho de teclado se não dobrado.
const MENU_TEXT_MAX: usize = 60;

/// Texto do item informativo (uma linha, `&` escapado, com reticências).
pub fn menu_label(track: Option<&str>) -> String {
    let t = track.map(str::trim).filter(|t| !t.is_empty()).unwrap_or(NOTHING_PLAYING);
    let mut s: String = t.chars().filter(|c| !c.is_control()).take(MENU_TEXT_MAX).collect();
    if t.chars().count() > MENU_TEXT_MAX {
        s.push('…');
    }
    s.replace('&', "&&")
}

/// Atualiza o item da faixa e o Pausar/Reproduzir (thread da UI; só se mudou).
pub fn refresh_menu(track: Option<&str>, playing: bool) {
    let label = menu_label(track);
    let changed = LAST.with(|l| {
        let mut l = l.borrow_mut();
        let changed = l.0 != label || l.1 != playing;
        *l = (label.clone(), playing);
        changed
    });
    if !changed {
        return;
    }
    NOW_ITEM.with(|i| {
        if let Some(item) = i.borrow().as_ref() {
            item.set_text(&label);
        }
    });
    PLAY_ITEM.with(|i| {
        if let Some(item) = i.borrow().as_ref() {
            item.set_text(if playing { PAUSE } else { PLAY });
        }
    });
}

/// Ações do menu da bandeja, na ordem exibida (abaixo da faixa atual).
const ITEMS: [(&str, &str); 8] = [
    ("toggle", "Abrir/Ocultar"),
    ("mini", "Mini-player"),
    ("play", PLAY),
    ("next", "Próxima"),
    ("prev", "Anterior"),
    ("like", "Curtir faixa atual"),
    // v2.0: alterna (o aviso na janela diz o estado; o atalho global faz o mesmo).
    ("duck", "Modo Falar (abaixar/voltar a música)"),
    ("quit", "Sair"),
];

/// Comando de um item do menu (`quit` é tratado à parte).
pub fn menu_cmd(id: &str) -> Option<OsCmd> {
    Some(match id {
        "toggle" => OsCmd::ToggleWindow,
        "mini" => OsCmd::MiniPlayer,
        "play" => OsCmd::TogglePause,
        "next" => OsCmd::Next,
        "prev" => OsCmd::Prev,
        "like" => OsCmd::Like,
        "duck" => OsCmd::ToggleDuck,
        _ => return None,
    })
}

/// Cria o ícone. `quit` roda na thread da UI (grava o estado e encerra);
/// `state` dá a faixa atual e se está tocando (lido ao abrir o menu, inclusive
/// com a janela oculta, quando o `update` do egui não roda).
pub fn install(os: OsHandle, quit: Arc<dyn Fn() + Send + Sync>, state: TrayState) -> anyhow::Result<()> {
    let menu = Menu::new();
    let now = MenuItem::with_id("now", NOTHING_PLAYING, false, None);
    menu.append(&now)?;
    menu.append(&PredefinedMenuItem::separator())?;
    for (i, (id, label)) in ITEMS.iter().enumerate() {
        if matches!(i, 2 | 7) {
            menu.append(&PredefinedMenuItem::separator())?;
        }
        let item = MenuItem::with_id(*id, *label, true, None);
        menu.append(&item)?;
        if *id == "play" {
            PLAY_ITEM.with(|p| *p.borrow_mut() = Some(item));
        }
    }
    NOW_ITEM.with(|n| *n.borrow_mut() = Some(now));
    let icon = tray_icon::Icon::from_rgba(super::window::icon_rgba(32), 32, 32)?;
    let tray = TrayIconBuilder::new()
        .with_icon(icon)
        .with_tooltip("YT Music")
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(false)
        .build()?;
    tracing::info!("ícone na bandeja ativo (posição na área de notificação: {})", tray.rect().is_some());
    TRAY.with(|t| *t.borrow_mut() = Some(tray));

    let os_menu = os.clone();
    MenuEvent::set_event_handler(Some(move |e: MenuEvent| {
        let id = e.id.0.as_str();
        if id == "quit" {
            quit();
            leave();
            #[allow(clippy::exit)]
            std::process::exit(0);
        }
        if let Some(cmd) = menu_cmd(id) {
            os_menu.send(cmd);
        }
    }));
    // O evento chega (na thread da UI) antes de o menu abrir: dá tempo de atualizar os textos.
    TrayIconEvent::set_event_handler(Some(move |e: TrayIconEvent| match e {
        TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } => os.send(OsCmd::ToggleWindow),
        TrayIconEvent::Click { button: MouseButton::Right, button_state: MouseButtonState::Down, .. } | TrayIconEvent::Enter { .. } => {
            let (track, playing) = state();
            refresh_menu(track.as_deref(), playing);
            set_tooltip(track.as_deref().unwrap_or("YT Music"));
        }
        _ => {}
    }));
    Ok(())
}

/// Dica do ícone (faixa atual).
pub fn set_tooltip(text: &str) {
    TRAY.with(|t| {
        if let Some(tray) = t.borrow().as_ref() {
            let _ = tray.set_tooltip(Some(text));
        }
    });
}

/// Remove o ícone (antes de o processo terminar, para não deixar "fantasma"). Nunca de
/// dentro de um evento do menu: ver [`leave`].
pub fn remove() {
    TRAY.with(|t| drop(t.borrow_mut().take()));
}

/// Tira o ícone da tela **sem destruir o menu**, para sair de dentro do clique em "Sair".
///
/// v2.1.1: o `muda` chama o tratador com o item clicado emprestado (`RefCell`), e o `Drop`
/// do menu o empresta de novo: "RefCell already borrowed" dentro de uma função do Windows,
/// que não pode desenrolar — o processo era abortado a cada "Sair" da bandeja (o estado já
/// estava salvo; sobravam o registro de falha do Windows e os arquivos temporários). O
/// `forget` também o livra do destrutor da `thread_local`, que roda no `ExitProcess`.
fn leave() {
    TRAY.with(|t| {
        if let Some(tray) = t.try_borrow_mut().ok().and_then(|mut t| t.take()) {
            let _ = tray.set_visible(false);
            std::mem::forget(tray);
        }
    });
}

/// Atalhos globais registrados no Windows (`RegisterHotKey`).
pub struct GlobalHotkeys {
    manager: GlobalHotKeyManager,
    registered: Vec<HotKey>,
    actions: Arc<Mutex<HashMap<u32, OsCmd>>>,
}

/// Interpreta as combinações configuradas: (atalho, comando) ou erro legível.
pub fn parse_hotkeys(cfg: &HotkeyConfig) -> Result<Vec<(HotKey, OsCmd)>, String> {
    let cmds = [OsCmd::TogglePause, OsCmd::Next, OsCmd::Prev, OsCmd::Like, OsCmd::ToggleWindow, OsCmd::ToggleDuck];
    let mut out = Vec::new();
    for ((_, label, text), cmd) in cfg.entries().into_iter().zip(cmds) {
        if text.trim().is_empty() {
            continue;
        }
        let hk = HotKey::from_str(text.trim()).map_err(|e| format!("{label}: \"{text}\" inválido ({e})"))?;
        if out.iter().any(|(h, _): &(HotKey, OsCmd)| h.id() == hk.id()) {
            return Err(format!("{label}: \"{text}\" repetido"));
        }
        out.push((hk, cmd));
    }
    Ok(out)
}

impl GlobalHotkeys {
    pub fn new(os: OsHandle) -> anyhow::Result<Self> {
        let manager = GlobalHotKeyManager::new()?;
        let actions: Arc<Mutex<HashMap<u32, OsCmd>>> = Arc::default();
        let map = actions.clone();
        GlobalHotKeyEvent::set_event_handler(Some(move |e: GlobalHotKeyEvent| {
            if e.state() != HotKeyState::Pressed {
                return;
            }
            let cmd = map.lock().ok().and_then(|m| m.get(&e.id()).cloned());
            if let Some(cmd) = cmd {
                os.send(cmd);
            }
        }));
        Ok(Self { manager, registered: Vec::new(), actions })
    }

    /// Troca os atalhos registrados. Retorna avisos (combinação inválida/ocupada).
    pub fn apply(&mut self, enabled: bool, cfg: &HotkeyConfig) -> Vec<String> {
        let _ = self.manager.unregister_all(&self.registered);
        self.registered.clear();
        if let Ok(mut m) = self.actions.lock() {
            m.clear();
        }
        if !enabled {
            return Vec::new();
        }
        let parsed = match parse_hotkeys(cfg) {
            Ok(p) => p,
            Err(e) => return vec![e],
        };
        let mut warnings = Vec::new();
        for (hk, cmd) in parsed {
            match self.manager.register(hk) {
                Ok(()) => {
                    if let Ok(mut m) = self.actions.lock() {
                        m.insert(hk.id(), cmd);
                    }
                    self.registered.push(hk);
                }
                Err(e) => warnings.push(format!("Atalho {hk:?} indisponível: {e}")),
            }
        }
        tracing::info!("{} atalho(s) global(is) ativo(s)", self.registered.len());
        warnings
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_hotkeys_parse_and_map() {
        let parsed = parse_hotkeys(&HotkeyConfig::default()).unwrap();
        assert_eq!(parsed.len(), 6);
        assert_eq!(parsed[5].1, OsCmd::ToggleDuck, "v2.0: Modo Falar");
        assert_eq!(parsed[0].1, OsCmd::TogglePause);
        assert_eq!(parsed[3].1, OsCmd::Like);
        let bad = HotkeyConfig { next: "ctrl+banana".into(), ..Default::default() };
        assert!(parse_hotkeys(&bad).unwrap_err().contains("Próxima"));
        let d = HotkeyConfig::default();
        let dup = HotkeyConfig { prev: d.next.clone(), ..d };
        assert!(parse_hotkeys(&dup).unwrap_err().contains("repetido"));
        let off = HotkeyConfig { like: String::new(), ..Default::default() };
        assert_eq!(parse_hotkeys(&off).unwrap().len(), 5, "vazio = sem atalho");
    }

    #[test]
    fn tray_menu_items() {
        assert_eq!(menu_cmd("toggle"), Some(OsCmd::ToggleWindow));
        assert_eq!(menu_cmd("like"), Some(OsCmd::Like));
        assert_eq!(menu_cmd("duck"), Some(OsCmd::ToggleDuck), "v2.0: Modo Falar na bandeja");
        assert_eq!(menu_cmd("quit"), None, "Sair é tratado na thread da UI");
        assert_eq!(menu_cmd("now"), None, "faixa atual só informa");
        assert_eq!(ITEMS.len(), 8);
    }

    #[test]
    fn tray_now_playing_label() {
        assert_eq!(menu_label(None), NOTHING_PLAYING);
        assert_eq!(menu_label(Some("  ")), NOTHING_PLAYING);
        assert_eq!(menu_label(Some("Rock & Roll — Led Zeppelin")), "Rock && Roll — Led Zeppelin", "& não vira atalho");
        let long = "x".repeat(200);
        let l = menu_label(Some(&long));
        assert_eq!(l.chars().count(), MENU_TEXT_MAX + 1, "cortado com reticências");
        assert!(!menu_label(Some("a\tb\nc")).contains(['\t', '\n']));
    }

    /// Registra os atalhos padrão no Windows (`RegisterHotKey`) e os libera.
    /// Falha se outro programa já usa a combinação. `cargo test live_hotkeys -- --ignored`
    #[test]
    #[ignore]
    fn live_hotkeys_register_defaults() {
        let mut h = GlobalHotkeys::new(OsHandle { tx: crossbeam_channel::unbounded().0 }).expect("gerenciador");
        let warnings = h.apply(true, &HotkeyConfig::default());
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(h.registered.len(), 5);
        assert!(h.apply(false, &HotkeyConfig::default()).is_empty());
        assert!(h.registered.is_empty(), "desligar libera todos");
    }

    /// v2.1.1: "Sair" da bandeja termina com código 0 (na v2.1.0: abort 0xC0000409).
    /// O filho cria o ícone de verdade e recebe o mesmo `WM_COMMAND` do clique.
    /// `cargo test live_v211_tray_quit -- --ignored`
    #[test]
    #[ignore = "cria um ícone na bandeja por um instante"]
    fn live_v211_tray_quit_does_not_abort() {
        const CHILD: &str = "YTM_TRAY_QUIT_CHILD";
        if std::env::var_os(CHILD).is_some() {
            use windows_sys::Win32::UI::WindowsAndMessaging::{SendMessageW, WM_COMMAND};
            let (tx, _rx) = crossbeam_channel::unbounded();
            install(OsHandle { tx }, Arc::new(|| {}), Arc::new(|| (Some("Faixa".into()), true))).expect("ícone");
            let hwnd = TRAY.with(|t| t.borrow().as_ref().expect("ícone").window_handle());
            // Ids internos do `muda`: sequenciais a partir de 1000; "Sair" é o último.
            for id in 1000..1064usize {
                // SAFETY: janela desta thread, mensagem sem ponteiros.
                unsafe { SendMessageW(hwnd, WM_COMMAND, id, 0) };
            }
            panic!("\"Sair\" não encerrou o processo");
        }
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["live_v211_tray_quit_does_not_abort", "--ignored", "--nocapture", "--test-threads=1"])
            .env(CHILD, "1")
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(0), "{}", err.lines().take(6).collect::<Vec<_>>().join("\n"));
        assert!(!err.contains("already borrowed"), "{err}");
    }
}
