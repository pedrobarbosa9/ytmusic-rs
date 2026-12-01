//! Barra de tarefas do Windows (v1.5): botões Anterior, Reproduzir/Pausar e
//! Próxima na miniatura que aparece ao passar o mouse no ícone
//! (`ITaskbarList3::ThumbBar*`) e a barra de progresso no próprio ícone
//! (verde tocando, amarela pausada).
//!
//! Tudo que toca a janela roda na thread da UI (dona dela): a janela é
//! subclassificada (`SetWindowSubclass`) para receber `TaskbarButtonCreated`
//! (o botão da barra passou a existir — de novo a cada volta da bandeja, que
//! tira o botão) e `WM_COMMAND`/`THBN_CLICKED` (clique num botão → [`OsCmd`]
//! para a thread `ytm-os`, como a bandeja e o SMTC). O estado do player chega
//! da thread `ytm-os` por [`publish`] (1×/s): fica num `Mutex` e, só quando
//! muda, um `PostMessageW` de [`WM_TASKBAR_SYNC`] pede à janela para atualizar
//! ícone/dica do botão do meio e o progresso. Funciona minimizada: o laço de
//! mensagens do winit continua rodando e nenhum frame do egui é pedido.
//!
//! O windows-sys não traz os wrappers COM: `ITaskbarList3` é chamado pela
//! vtable (ordem de `ShObjIdl_core.h`), como o `IShellLinkW` em `shell.rs`.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use crate::audio::PlaybackState;

use super::{OsCmd, OsHandle};

/// Mensagem privada: o estado publicado mudou (lida na thread da UI).
pub const WM_TASKBAR_SYNC: u32 = 0x8000 + 0x2B1; // WM_APP + n

const ID_PREV: u32 = 1;
const ID_PLAY: u32 = 2;
const ID_NEXT: u32 = 3;
pub const TIP_PREV: &str = "Anterior";
pub const TIP_PLAY: &str = "Reproduzir";
pub const TIP_PAUSE: &str = "Pausar";
pub const TIP_NEXT: &str = "Próxima";

/// Barra de progresso no ícone da barra de tarefas.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Progress {
    /// Sem barra (parado, sem faixa ou sem duração conhecida).
    None,
    /// Carregando/bufferizando a faixa (barra animada).
    Indeterminate,
    /// Verde, em milésimos da faixa.
    Playing(u16),
    /// Amarela (pausada), em milésimos da faixa.
    Paused(u16),
}

/// O que a barra de tarefas mostra.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskbarState {
    /// Há faixa na fila: os três botões ficam habilitados.
    pub has_track: bool,
    /// Tocando: o botão do meio mostra "Pausar".
    pub playing: bool,
    pub progress: Progress,
}

impl TaskbarState {
    pub const IDLE: TaskbarState = TaskbarState { has_track: false, playing: false, progress: Progress::None };
}

/// Estado da barra a partir do player (pura; testada sem janela).
pub fn state_for(state: PlaybackState, has_track: bool, position: Duration, duration: Option<Duration>) -> TaskbarState {
    if !has_track {
        return TaskbarState::IDLE;
    }
    let permille = duration
        .filter(|d| !d.is_zero())
        .map(|d| ((position.as_secs_f64() / d.as_secs_f64()).clamp(0.0, 1.0) * 1000.0).round() as u16);
    let (playing, progress) = match state {
        PlaybackState::Playing => (true, permille.map_or(Progress::None, Progress::Playing)),
        PlaybackState::Loading | PlaybackState::Buffering => (true, Progress::Indeterminate),
        PlaybackState::Paused => (false, permille.map_or(Progress::None, Progress::Paused)),
        PlaybackState::Stopped => (false, Progress::None),
    };
    TaskbarState { has_track, playing, progress }
}

/// Último estado publicado pela thread `ytm-os` (lido pela janela).
static STATE: Mutex<TaskbarState> = Mutex::new(TaskbarState::IDLE);
/// Para onde vão os cliques dos botões.
static COMMANDS: OnceLock<OsHandle> = OnceLock::new();
/// Id de `TaskbarButtonCreated` (registrado na instalação; 0 = não instalado).
static BUTTON_CREATED: AtomicU32 = AtomicU32::new(0);

/// Publica o estado do player (qualquer thread). Só acorda a janela se mudou.
pub fn publish(s: TaskbarState) {
    {
        let mut cur = STATE.lock().unwrap_or_else(|p| p.into_inner());
        if *cur == s {
            return;
        }
        *cur = s;
    }
    #[cfg(windows)]
    if BUTTON_CREATED.load(Ordering::Acquire) != 0 {
        if let Some(h) = super::window::hwnd() {
            // SAFETY: HWND da nossa janela; PostMessageW é seguro de qualquer thread.
            unsafe { windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW(h as _, WM_TASKBAR_SYNC, 0, 0) };
        }
    }
}

fn current() -> TaskbarState {
    *STATE.lock().unwrap_or_else(|p| p.into_inner())
}

/// Comando de cada botão da miniatura.
pub fn command_for(button_id: u32) -> Option<OsCmd> {
    match button_id {
        ID_PREV => Some(OsCmd::Prev),
        ID_PLAY => Some(OsCmd::TogglePause),
        ID_NEXT => Some(OsCmd::Next),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Ícones (desenhados aqui: o exe não traz recursos de ícone para os botões)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Glyph {
    Prev,
    Play,
    Pause,
    Next,
}

/// O ponto (em [0,1]², y para baixo) está dentro do desenho?
fn inside(g: Glyph, x: f32, y: f32) -> bool {
    // Triângulo apontando para a direita com a base em `x0` e a ponta em `x1`.
    let tri = |x0: f32, x1: f32, top: f32, bottom: f32| {
        if x < x0 || x > x1 {
            return false;
        }
        let mid = (top + bottom) / 2.0;
        let half = (bottom - top) / 2.0 * (1.0 - (x - x0) / (x1 - x0));
        (y - mid).abs() <= half
    };
    let rect = |x0: f32, y0: f32, x1: f32, y1: f32| x >= x0 && x <= x1 && y >= y0 && y <= y1;
    match g {
        Glyph::Play => tri(0.28, 0.82, 0.17, 0.83),
        Glyph::Pause => rect(0.24, 0.18, 0.42, 0.82) || rect(0.58, 0.18, 0.76, 0.82),
        Glyph::Next => tri(0.18, 0.64, 0.20, 0.80) || rect(0.66, 0.20, 0.81, 0.80),
        Glyph::Prev => inside(Glyph::Next, 1.0 - x, y),
    }
}

/// Pixels ARGB (alfa não pré-multiplicado, linha a linha de cima para baixo) de
/// um ícone `size`×`size`: desenho branco com contorno escuro de 1 px, legível
/// tanto na miniatura clara quanto na escura do Windows 11.
pub fn glyph_pixels(g: Glyph, size: usize) -> Vec<u32> {
    const SS: usize = 4; // supersampling 4×4
    let mut cov = vec![0f32; size * size];
    for py in 0..size {
        for px in 0..size {
            let mut hits = 0;
            for sy in 0..SS {
                for sx in 0..SS {
                    let x = (px as f32 + (sx as f32 + 0.5) / SS as f32) / size as f32;
                    let y = (py as f32 + (sy as f32 + 0.5) / SS as f32) / size as f32;
                    hits += usize::from(inside(g, x, y));
                }
            }
            cov[py * size + px] = hits as f32 / (SS * SS) as f32;
        }
    }
    let mut out = vec![0u32; size * size];
    for py in 0..size {
        for px in 0..size {
            let c = cov[py * size + px];
            // Contorno: maior cobertura na vizinhança 3×3.
            let mut o = 0f32;
            for dy in -1i32..=1 {
                for dx in -1i32..=1 {
                    let (x, y) = (px as i32 + dx, py as i32 + dy);
                    if x >= 0 && y >= 0 && (x as usize) < size && (y as usize) < size {
                        o = o.max(cov[y as usize * size + x as usize]);
                    }
                }
            }
            let outline = o * 0.55;
            let a = c + outline * (1.0 - c);
            if a <= 0.0 {
                continue;
            }
            const DARK: f32 = 24.0;
            let v = ((255.0 * c + DARK * outline * (1.0 - c)) / a).round().clamp(0.0, 255.0) as u32;
            let alpha = (a * 255.0).round().clamp(0.0, 255.0) as u32;
            out[py * size + px] = (alpha << 24) | (v << 16) | (v << 8) | v;
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Win32 / COM
// ---------------------------------------------------------------------------

#[cfg(windows)]
mod win {
    use std::cell::RefCell;
    use std::ffi::c_void;
    use std::sync::atomic::Ordering;

    use windows_sys::core::{GUID, HRESULT};
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass, THUMBBUTTON, THBN_CLICKED};
    use windows_sys::Win32::UI::WindowsAndMessaging::{HICON, WM_COMMAND};

    use super::*;

    const CLSID_TASKBAR_LIST: GUID = GUID::from_u128(0x56fdf344_fd6d_11d0_958a_006097c9a090);
    const IID_ITASKBAR_LIST3: GUID = GUID::from_u128(0xea1afb91_9e28_4b86_90e9_9e9f8a5eefaf);
    const SUBCLASS_ID: usize = 0x5954_4d42; // "YTMB"

    // Índices da vtable: IUnknown 0–2, ITaskbarList 3–7 (HrInit 3), ITaskbarList2 8,
    // ITaskbarList3: SetProgressValue 9, SetProgressState 10, …, ThumbBarAddButtons 15,
    // ThumbBarUpdateButtons 16.
    const HR_INIT: usize = 3;
    const SET_PROGRESS_VALUE: usize = 9;
    const SET_PROGRESS_STATE: usize = 10;
    const THUMB_BAR_ADD: usize = 15;
    const THUMB_BAR_UPDATE: usize = 16;

    const TBPF_NOPROGRESS: i32 = 0;
    const TBPF_INDETERMINATE: i32 = 1;
    const TBPF_NORMAL: i32 = 2;
    const TBPF_PAUSED: i32 = 8;
    const THB_ICON: i32 = 0x2;
    const THB_TOOLTIP: i32 = 0x4;
    const THB_FLAGS: i32 = 0x8;
    const THBF_ENABLED: i32 = 0;
    const THBF_DISABLED: i32 = 1;

    type HrInit = unsafe extern "system" fn(*mut c_void) -> HRESULT;
    type SetProgressValue = unsafe extern "system" fn(*mut c_void, HWND, u64, u64) -> HRESULT;
    type SetProgressState = unsafe extern "system" fn(*mut c_void, HWND, i32) -> HRESULT;
    type ThumbBar = unsafe extern "system" fn(*mut c_void, HWND, u32, *const THUMBBUTTON) -> HRESULT;

    /// SAFETY (de quem chama): `obj` é uma `ITaskbarList3` viva e `T` é a assinatura do método `index`.
    unsafe fn method<T: Copy>(obj: *mut c_void, index: usize) -> T {
        let vtable = *(obj as *const *const *const c_void);
        std::mem::transmute_copy::<*const c_void, T>(&*vtable.add(index))
    }

    struct Taskbar {
        list: *mut c_void,
        icons: [HICON; 4],
        /// Botões já adicionados ao botão atual da barra de tarefas.
        added: bool,
        /// Último estado aplicado na janela.
        applied: Option<TaskbarState>,
    }

    thread_local! {
        /// Só a thread da UI (dona da janela) usa a `ITaskbarList3`.
        static TASKBAR: RefCell<Option<Taskbar>> = const { RefCell::new(None) };
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn make_icon(g: Glyph) -> HICON {
        use windows_sys::Win32::Graphics::Gdi::{
            CreateBitmap, CreateDIBSection, DeleteObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
        };
        use windows_sys::Win32::UI::WindowsAndMessaging::{CreateIconIndirect, GetSystemMetrics, ICONINFO, SM_CXSMICON};
        // SAFETY: chamadas GDI com estruturas locais inicializadas; os bitmaps são
        // copiados pelo CreateIconIndirect e apagados em seguida.
        unsafe {
            let size = GetSystemMetrics(SM_CXSMICON).clamp(16, 64) as usize;
            let px = glyph_pixels(g, size);
            let mut bmi: BITMAPINFO = std::mem::zeroed();
            bmi.bmiHeader = BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: size as i32,
                biHeight: -(size as i32), // de cima para baixo
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..std::mem::zeroed()
            };
            let mut bits: *mut c_void = std::ptr::null_mut();
            let color = CreateDIBSection(std::ptr::null_mut(), &bmi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
            if color.is_null() || bits.is_null() {
                return std::ptr::null_mut();
            }
            std::ptr::copy_nonoverlapping(px.as_ptr(), bits as *mut u32, px.len());
            // Máscara AND toda zero: o alfa do bitmap colorido manda.
            let stride = size.div_ceil(16) * 2;
            let zeros = vec![0u8; stride * size];
            let mask = CreateBitmap(size as i32, size as i32, 1, 1, zeros.as_ptr().cast());
            let info = ICONINFO { fIcon: 1, xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: color };
            let icon = CreateIconIndirect(&info);
            DeleteObject(mask);
            DeleteObject(color);
            icon
        }
    }

    fn buttons(tb: &Taskbar, s: TaskbarState) -> [THUMBBUTTON; 3] {
        let flags = if s.has_track { THBF_ENABLED } else { THBF_DISABLED };
        let (play_icon, play_tip) = if s.playing { (tb.icons[2], TIP_PAUSE) } else { (tb.icons[1], TIP_PLAY) };
        let make = |id: u32, icon: HICON, tip: &str| {
            // SAFETY: THUMBBUTTON é POD; todos os campos são preenchidos abaixo.
            let mut b: THUMBBUTTON = unsafe { std::mem::zeroed() };
            b.dwMask = THB_ICON | THB_TOOLTIP | THB_FLAGS;
            b.iId = id;
            b.hIcon = icon;
            for (dst, src) in b.szTip.iter_mut().zip(tip.encode_utf16().take(259)) {
                *dst = src;
            }
            b.dwFlags = flags;
            b
        };
        [make(ID_PREV, tb.icons[0], TIP_PREV), make(ID_PLAY, play_icon, play_tip), make(ID_NEXT, tb.icons[3], TIP_NEXT)]
    }

    /// Botão da barra (re)criado: adiciona os botões e aplica o estado.
    /// O botão da barra foi (re)criado: os botões precisam ser adicionados de novo.
    static READD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

    /// Adiciona os botões (se preciso) e aplica o estado. O procedimento da janela
    /// pode ser reentrado durante uma chamada à `ITaskbarList3` (mensagens enviadas
    /// são despachadas enquanto o shell responde): nesse caso nada de `borrow_mut`
    /// duplo (pânico dentro de `extern "system"` aborta o processo) — a mensagem é
    /// postada de novo e a sincronização acontece logo depois.
    fn sync_window(hwnd: HWND) {
        let done = TASKBAR.with(|cell| match cell.try_borrow_mut() {
            Ok(mut tb) => {
                if let Some(tb) = tb.as_mut() {
                    if READD.swap(false, Ordering::AcqRel) {
                        tb.added = false;
                        tb.applied = None;
                    }
                    add_buttons(tb, hwnd);
                    apply(tb, hwnd);
                }
                true
            }
            Err(_) => false,
        });
        if !done {
            // SAFETY: HWND da nossa janela; PostMessageW não bloqueia.
            unsafe { windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW(hwnd, WM_TASKBAR_SYNC, 0, 0) };
        }
    }

    fn add_buttons(tb: &mut Taskbar, hwnd: HWND) {
        if tb.added {
            return;
        }
        let b = buttons(tb, current());
        // SAFETY: `list` é uma ITaskbarList3 viva desta thread; 3 botões válidos.
        let hr = unsafe { method::<ThumbBar>(tb.list, THUMB_BAR_ADD)(tb.list, hwnd, 3, b.as_ptr()) };
        tb.added = hr >= 0;
        if hr < 0 {
            tracing::debug!("barra de tarefas: botões ainda não aceitos (0x{:08X})", hr as u32);
        }
    }

    fn apply(tb: &mut Taskbar, hwnd: HWND) {
        let s = current();
        if !tb.added || tb.applied == Some(s) {
            return;
        }
        let b = buttons(tb, s);
        let (state, value) = match s.progress {
            Progress::None => (TBPF_NOPROGRESS, None),
            Progress::Indeterminate => (TBPF_INDETERMINATE, None),
            Progress::Playing(v) => (TBPF_NORMAL, Some(v)),
            Progress::Paused(v) => (TBPF_PAUSED, Some(v)),
        };
        // Botões só quando mudam (tocando, o progresso muda 1×/s e os botões não).
        let buttons_changed = tb.applied.map(|a| (a.has_track, a.playing)) != Some((s.has_track, s.playing));
        // SAFETY: `list` é uma ITaskbarList3 viva desta thread; HWND da nossa janela.
        unsafe {
            if buttons_changed {
                method::<ThumbBar>(tb.list, THUMB_BAR_UPDATE)(tb.list, hwnd, 3, b.as_ptr());
            }
            if let Some(v) = value {
                method::<SetProgressValue>(tb.list, SET_PROGRESS_VALUE)(tb.list, hwnd, v as u64, 1000);
            }
            method::<SetProgressState>(tb.list, SET_PROGRESS_STATE)(tb.list, hwnd, state);
        }
        tb.applied = Some(s);
    }

    unsafe extern "system" fn subclass_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM, _id: usize, _data: usize) -> LRESULT {
        let created = BUTTON_CREATED.load(Ordering::Acquire);
        if created != 0 && msg == created {
            READD.store(true, Ordering::Release);
            sync_window(hwnd);
        } else if msg == WM_TASKBAR_SYNC {
            sync_window(hwnd);
            return 0;
        } else if msg == WM_COMMAND && ((wparam >> 16) & 0xffff) as u32 == THBN_CLICKED {
            if let (Some(cmd), Some(os)) = (command_for((wparam & 0xffff) as u32), COMMANDS.get()) {
                os.send(cmd);
                return 0;
            }
        }
        // SAFETY: repassa a mensagem ao procedimento original da janela.
        unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
    }

    pub fn install(os: OsHandle) {
        use windows_sys::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED};
        use windows_sys::Win32::UI::WindowsAndMessaging::{ChangeWindowMessageFilterEx, RegisterWindowMessageW, MSGFLT_ALLOW};
        let Some(h) = super::super::window::hwnd() else { return };
        let hwnd = h as HWND;
        let _ = COMMANDS.set(os);
        // SAFETY: COM na thread da UI (o winit já pode ter iniciado: S_FALSE é ok e
        // nunca desfazemos); a ITaskbarList3 fica viva pelo processo inteiro.
        let list = unsafe {
            CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32);
            let mut list: *mut c_void = std::ptr::null_mut();
            let hr = CoCreateInstance(&CLSID_TASKBAR_LIST, std::ptr::null_mut(), CLSCTX_INPROC_SERVER, &IID_ITASKBAR_LIST3, &mut list);
            if hr < 0 || list.is_null() {
                tracing::warn!("barra de tarefas: ITaskbarList3 indisponível (0x{:08X})", hr as u32);
                return;
            }
            if method::<HrInit>(list, HR_INIT)(list) < 0 {
                tracing::warn!("barra de tarefas: HrInit falhou");
                return;
            }
            list
        };
        let icons = [make_icon(Glyph::Prev), make_icon(Glyph::Play), make_icon(Glyph::Pause), make_icon(Glyph::Next)];
        let name = wide("TaskbarButtonCreated");
        // SAFETY: string terminada em zero; HWND da nossa janela; o procedimento de
        // subclasse vive pelo processo (função estática).
        unsafe {
            let msg = RegisterWindowMessageW(name.as_ptr());
            // App rodando elevado: o Explorer (não elevado) ainda consegue avisar e clicar.
            ChangeWindowMessageFilterEx(hwnd, msg, MSGFLT_ALLOW, std::ptr::null_mut());
            ChangeWindowMessageFilterEx(hwnd, WM_COMMAND, MSGFLT_ALLOW, std::ptr::null_mut());
            TASKBAR.with_borrow_mut(|tb| *tb = Some(Taskbar { list, icons, added: false, applied: None }));
            if SetWindowSubclass(hwnd, Some(subclass_proc), SUBCLASS_ID, 0) == 0 {
                tracing::warn!("barra de tarefas: subclasse da janela falhou");
                return;
            }
            BUTTON_CREATED.store(msg, Ordering::Release);
        }
        // A janela já pode ter o botão (TaskbarButtonCreated chegou antes da subclasse).
        sync_window(hwnd);
    }
}

/// Instala os botões e o progresso na janela principal (thread da UI, depois
/// de `window::set_hwnd`). Sem janela (testes) não faz nada.
pub fn install(os: OsHandle) {
    #[cfg(windows)]
    win::install(os);
    #[cfg(not(windows))]
    drop(os);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn taskbar_state_follows_the_player() {
        let pos = Duration::from_secs(30);
        let dur = Some(Duration::from_secs(120));
        assert_eq!(state_for(PlaybackState::Playing, false, pos, dur), TaskbarState::IDLE, "fila vazia: botões desabilitados");
        let s = state_for(PlaybackState::Playing, true, pos, dur);
        assert_eq!(s, TaskbarState { has_track: true, playing: true, progress: Progress::Playing(250) });
        assert_eq!(state_for(PlaybackState::Paused, true, pos, dur).progress, Progress::Paused(250), "amarela pausada");
        assert!(!state_for(PlaybackState::Paused, true, pos, dur).playing, "botão do meio vira Reproduzir");
        assert_eq!(state_for(PlaybackState::Buffering, true, pos, dur).progress, Progress::Indeterminate);
        assert_eq!(state_for(PlaybackState::Stopped, true, pos, dur).progress, Progress::None);
        assert_eq!(state_for(PlaybackState::Playing, true, pos, None).progress, Progress::None, "sem duração");
        assert_eq!(state_for(PlaybackState::Playing, true, Duration::from_secs(999), dur).progress, Progress::Playing(1000), "limitado");
        assert_eq!(state_for(PlaybackState::Playing, true, pos, Some(Duration::ZERO)).progress, Progress::None);
    }

    #[test]
    fn taskbar_buttons_map_to_player_commands() {
        assert_eq!(command_for(ID_PREV), Some(OsCmd::Prev));
        assert_eq!(command_for(ID_PLAY), Some(OsCmd::TogglePause));
        assert_eq!(command_for(ID_NEXT), Some(OsCmd::Next));
        assert_eq!(command_for(0), None);
        assert_eq!(command_for(99), None);
    }

    #[test]
    fn taskbar_glyphs_are_drawn_with_outline() {
        let alpha = |p: u32| p >> 24;
        let white = |p: u32| p & 0xff;
        for size in [16, 20, 24, 32] {
            for g in [Glyph::Prev, Glyph::Play, Glyph::Pause, Glyph::Next] {
                let px = glyph_pixels(g, size);
                assert_eq!(px.len(), size * size);
                assert_eq!(alpha(px[0]), 0, "{g:?} {size}: canto transparente");
                let solid = px.iter().filter(|&&p| alpha(p) == 255 && white(p) == 255).count();
                let outline = px.iter().filter(|&&p| alpha(p) > 0 && white(p) < 128).count();
                assert!(solid >= size * size / 10, "{g:?} {size}: desenho visível ({solid} px)");
                assert!(outline > 0, "{g:?} {size}: contorno escuro para a miniatura clara");
            }
        }
        // Play: centro cheio; Pause: vão entre as barras.
        let s = 32;
        let play = glyph_pixels(Glyph::Play, s);
        assert_eq!(alpha(play[(s / 2) * s + s / 2]), 255);
        let pause = glyph_pixels(Glyph::Pause, s);
        assert_eq!(alpha(pause[(s / 2) * s + s / 2]), 0, "vão entre as barras");
        // Anterior = Próxima espelhada.
        let (next, prev) = (glyph_pixels(Glyph::Next, s), glyph_pixels(Glyph::Prev, s));
        for y in 0..s {
            for x in 0..s {
                assert_eq!(alpha(prev[y * s + x]), alpha(next[y * s + (s - 1 - x)]), "({x},{y})");
            }
        }
    }

    #[test]
    fn taskbar_publish_only_stores_changes() {
        publish(TaskbarState { has_track: true, playing: true, progress: Progress::Playing(10) });
        assert_eq!(current().progress, Progress::Playing(10));
        publish(TaskbarState::IDLE);
        assert_eq!(current(), TaskbarState::IDLE);
    }
}
