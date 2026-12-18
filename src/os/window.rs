//! Janela principal vista pelo SO: ocultar/mostrar (bandeja), sempre no topo e
//! o "portão" de repaint que deixa o loop do egui totalmente parado enquanto a
//! janela está oculta (0% de GPU: nenhum frame é desenhado).
//!
//! Mostrar é feito direto pelo Win32 (de qualquer thread), porque com a janela
//! oculta o `update` do eframe não roda — não dá para depender de um
//! `ViewportCommand`. Ocultar acontece na thread da UI (libera as texturas antes).
//! "Oculta" = `SW_HIDE` (v1.5; antes minimizada + cloak + tool window); ver [`hide`].

use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering};

use eframe::egui;

/// Janela oculta na bandeja: nenhum repaint deve acordar o egui.
static HIDDEN: AtomicBool = AtomicBool::new(false);
/// HWND da janela principal (0 = ainda desconhecido / testes).
static HWND: AtomicIsize = AtomicIsize::new(0);
/// Frames desenhados (o `--soak` confere que fica parado com a janela oculta).
static FRAMES: AtomicU64 = AtomicU64::new(0);

pub fn set_hwnd(hwnd: isize) {
    HWND.store(hwnd, Ordering::Release);
}

pub fn hwnd() -> Option<isize> {
    let h = HWND.load(Ordering::Acquire);
    (h != 0).then_some(h)
}

pub fn is_hidden() -> bool {
    HIDDEN.load(Ordering::Acquire)
}

pub fn count_frame() {
    FRAMES.fetch_add(1, Ordering::Relaxed);
}

pub fn frames() -> u64 {
    FRAMES.load(Ordering::Relaxed)
}

/// `request_repaint` que respeita a bandeja: com a janela oculta não faz nada
/// (o trabalho em segundo plano continua; a UI se atualiza ao reaparecer).
pub fn request_repaint(ctx: &egui::Context) {
    if !is_hidden() {
        ctx.request_repaint();
    }
}

/// [`request_repaint`] daqui a `delay` (um quadro só, sem o segundo de acomodação do egui).
pub fn request_repaint_after(ctx: &egui::Context, delay: std::time::Duration) {
    if !is_hidden() {
        ctx.request_repaint_after(delay);
    }
}

/// Oculta a janela (chamar na thread da UI, depois de liberar texturas).
///
/// v1.5: só `SW_HIDE`. Janela invisível não tem botão na barra de tarefas nem
/// entra no Alt+Tab, e a posição (inclusive o Snap do Windows 11) fica intacta
/// porque nada muda além da visibilidade. Até a v1.4 a janela era minimizada +
/// "cloaked" pelo DWM + tool window: no eframe 0.31/winit 0.30 o `SW_HIDE`
/// deixava o laço em `ControlFlow::Poll` (100% de um núcleo). O eframe 0.37
/// corrigiu isso (egui#7776) e o `--soak` da v1.5 mediu as duas formas lado a
/// lado: `SW_HIDE` com CPU 0,4% em 15 s oculta, janela invisível para o SO e
/// posição normal igual antes/depois — o cloak e o estilo tool window deixaram
/// de ser necessários (e trocar estilos/minimizar mexia no arranjo do Snap).
pub fn hide() {
    HIDDEN.store(true, Ordering::Release);
    #[cfg(windows)]
    if let Some(h) = hwnd() {
        use windows_sys::Win32::UI::WindowsAndMessaging::{ShowWindow, SW_HIDE};
        // SAFETY: HWND da nossa janela (viva enquanto o processo roda); sem ponteiros.
        unsafe { ShowWindow(h as _, SW_HIDE) };
    }
}

/// Janela visível para o SO e estilo estendido (diagnóstico do soak).
pub fn debug_state() -> (bool, isize) {
    #[cfg(windows)]
    if let Some(h) = hwnd() {
        use windows_sys::Win32::UI::WindowsAndMessaging::{GetWindowLongPtrW, IsWindowVisible, GWL_EXSTYLE};
        // SAFETY: HWND da nossa janela; chamadas sem ponteiros.
        return unsafe { (IsWindowVisible(h as _) != 0, GetWindowLongPtrW(h as _, GWL_EXSTYLE)) };
    }
    (false, 0)
}

/// Posição "normal" da janela (pixels físicos, `GetWindowPlacement`), mesmo
/// oculta ou minimizada (diagnóstico do soak: o Snap/posição sobrevive à bandeja).
pub fn raw_rect() -> Option<[i32; 4]> {
    #[cfg(windows)]
    if let Some(h) = hwnd() {
        use windows_sys::Win32::Foundation::RECT;
        use windows_sys::Win32::UI::WindowsAndMessaging::{GetWindowPlacement, WINDOWPLACEMENT};
        // SAFETY: estrutura local com `length` correto.
        let mut wp: WINDOWPLACEMENT = unsafe { std::mem::zeroed() };
        wp.length = std::mem::size_of::<WINDOWPLACEMENT>() as u32;
        if unsafe { GetWindowPlacement(h as _, &mut wp) } != 0 {
            let r: RECT = wp.rcNormalPosition;
            return Some([r.left, r.top, r.right - r.left, r.bottom - r.top]);
        }
    }
    None
}

/// Mostra e traz para frente (de qualquer thread). Minimizada = restaura.
pub fn show(ctx: &egui::Context) {
    show_window(ctx, true);
}

/// `activate = false`: reaparece sem tirar o foco de outro programa (`--soak`).
pub fn show_window(ctx: &egui::Context, activate: bool) {
    HIDDEN.store(false, Ordering::Release);
    #[cfg(windows)]
    if let Some(h) = hwnd() {
        use windows_sys::Win32::UI::WindowsAndMessaging::{IsIconic, SetForegroundWindow, ShowWindow, SW_RESTORE, SW_SHOW, SW_SHOWNOACTIVATE};
        // SAFETY: HWND da nossa janela; chamadas sem ponteiros.
        unsafe {
            let cmd = match (IsIconic(h as _) != 0, activate) {
                (true, true) => SW_RESTORE,
                (_, false) => SW_SHOWNOACTIVATE,
                (false, true) => SW_SHOW,
            };
            ShowWindow(h as _, cmd);
            if activate {
                SetForegroundWindow(h as _);
            }
        }
    }
    ctx.request_repaint();
}

/// Tamanho do mini-player (pontos lógicos).
pub const MINI_SIZE: [f32; 2] = [420.0, 132.0];
/// Mínimo do mini-player (pontos lógicos).
pub const MINI_MIN: [f32; 2] = [320.0, 112.0];
/// Mínimo da janela completa (pontos lógicos).
pub const FULL_MIN: [f32; 2] = [900.0, 560.0];
/// Janela completa quando o tamanho anterior não é conhecido (ou era o maximizado).
pub const FULL_DEFAULT: [f32; 2] = [1200.0, 740.0];

/// Comandos da troca janela completa ↔ mini-player, na ordem em que o egui os aplica.
///
/// v1.8.1 (causa-raiz do "mini-player com a barra de título mais larga que o
/// conteúdo"): `InnerSize`/`MinInnerSize` viram só `SetWindowPos` no winit 0.30, que
/// **não restaura** uma janela maximizada — e o `pending_rect` do app também é um
/// `SetWindowPos`. A janela ficava com `WS_MAXIMIZE` e o tamanho do mini-player: o
/// Windows desenha a moldura de janela maximizada (sem cantos arredondados, com as
/// bordas de 8 px de cada lado e embaixo, que na maximizada ficam fora da tela),
/// então a barra de título ocupava 616 px e o conteúdo 600 px (medido a 100%,
/// `live_window_mini_from_maximized`); sem geometria salva do mini, ele abria do
/// tamanho da tela. Só acontecia quando a janela completa estava maximizada (ou
/// o mini-player tinha sido maximizado pela moldura), por isso parecia aleatório.
/// Correção: `maximized` = estado do Windows agora → restaura **antes** de mudar
/// o tamanho; `maximize_after` maximiza de novo ao voltar (o app só manda quando
/// não há geometria salva para aplicar antes; com ela, maximiza depois do
/// `SetWindowPos`, senão o mesmo problema voltaria).
pub fn mini_transition(on: bool, maximized: bool, on_top: bool, full: egui::Vec2, maximize_after: bool) -> Vec<egui::ViewportCommand> {
    use egui::{ViewportCommand as Cmd, WindowLevel};
    let mut cmds = Vec::new();
    if maximized {
        cmds.push(Cmd::Maximized(false));
    }
    if on {
        cmds.push(Cmd::MinInnerSize(MINI_MIN.into()));
        cmds.push(Cmd::InnerSize(MINI_SIZE.into()));
        if on_top {
            cmds.push(Cmd::WindowLevel(WindowLevel::AlwaysOnTop));
        }
    } else {
        cmds.push(Cmd::WindowLevel(WindowLevel::Normal));
        cmds.push(Cmd::MinInnerSize(FULL_MIN.into()));
        cmds.push(Cmd::InnerSize(full.max(FULL_MIN.into())));
        if maximize_after {
            cmds.push(Cmd::Maximized(true));
        }
    }
    cmds
}

/// Mini-player ativo (a geometria salva no "Sair" da bandeja vai para a chave certa).
static MINI: AtomicBool = AtomicBool::new(false);
/// Opacidade aplicada (255 = opaca, sem `WS_EX_LAYERED`).
static ALPHA: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(255);

pub fn set_mini_flag(on: bool) {
    MINI.store(on, Ordering::Release);
}

pub fn is_mini() -> bool {
    MINI.load(Ordering::Acquire)
}

/// v2.1.0: vídeo em tela cheia (a geometria da tela não é a da janela).
static FULLSCREEN: AtomicBool = AtomicBool::new(false);

pub fn set_fullscreen_flag(on: bool) {
    FULLSCREEN.store(on, Ordering::Release);
}

/// Chave no banco da geometria da janela atual.
pub fn geometry_key() -> &'static str {
    if is_mini() {
        "window_mini"
    } else {
        "window_main"
    }
}

/// Retângulo da janela em pixels físicos (x, y, largura, altura), só com ela
/// visível, normal (nem minimizada, nem maximizada, nem em tela cheia, nem oculta).
pub fn outer_rect() -> Option<[i32; 4]> {
    #[cfg(windows)]
    if let Some(h) = hwnd() {
        use windows_sys::Win32::Foundation::RECT;
        use windows_sys::Win32::UI::WindowsAndMessaging::{GetWindowRect, IsIconic, IsZoomed};
        if is_hidden() || FULLSCREEN.load(Ordering::Acquire) {
            return None;
        }
        let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        // SAFETY: HWND da nossa janela; `r` é um RECT local gravável.
        let ok = unsafe { IsIconic(h as _) == 0 && IsZoomed(h as _) == 0 && GetWindowRect(h as _, &mut r) != 0 };
        let (w, hgt) = (r.right - r.left, r.bottom - r.top);
        return (ok && w > 0 && hgt > 0).then_some([r.left, r.top, w, hgt]);
    }
    None
}

/// O retângulo (salvo numa sessão anterior) ainda cabe num monitor conectado?
/// Exige tamanho plausível e a faixa da barra de título (40 px) visível em algum
/// monitor, para a janela nunca reabrir fora da tela.
pub fn rect_on_screen(r: [i32; 4]) -> bool {
    let [x, y, w, h] = r;
    if !(200..=16_384).contains(&w) || !(100..=16_384).contains(&h) || x.abs() > 100_000 || y.abs() > 100_000 {
        return false;
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::RECT;
        use windows_sys::Win32::Graphics::Gdi::{MonitorFromRect, MONITOR_DEFAULTTONULL};
        let title = RECT { left: x + 8, top: y, right: x + w - 8, bottom: y + 40.min(h) };
        // SAFETY: ponteiro para um RECT local válido durante a chamada.
        return !unsafe { MonitorFromRect(&title, MONITOR_DEFAULTTONULL) }.is_null();
    }
    #[allow(unreachable_code)]
    false
}

/// `r` (x, y, largura, altura) dentro da área útil `work` do monitor: encolhe o que
/// passar e traz para dentro, com o canto de cima à esquerda (barra de título)
/// sempre visível. Pura (testada sem monitor).
pub fn fit_rect(r: [i32; 4], work: [i32; 4]) -> [i32; 4] {
    let [x, y, w, h] = r;
    let [wx, wy, ww, wh] = work;
    if ww <= 0 || wh <= 0 {
        return r;
    }
    let (w, h) = (w.min(ww), h.min(wh));
    [x.clamp(wx, wx + ww - w), y.clamp(wy, wy + wh - h), w, h]
}

/// Auditoria v1.7.1: a janela nasce com 1200×740 pontos (+ barra de título) e a
/// geometria salva vem de outro monitor/escala. Em 1366×768 a 100%, ou 1920×1080 a
/// 150%, a barra do player ficava embaixo da barra de tarefas na 1ª execução (e ao
/// restaurar uma janela salva num monitor maior). Ajusta `r` à área útil (sem a
/// barra de tarefas) do monitor mais próximo; o mínimo da janela continua valendo
/// (o Windows o impõe no `SetWindowPos`).
pub fn fit_to_work_area(r: [i32; 4]) -> [i32; 4] {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::RECT;
        use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromRect, MONITORINFO, MONITOR_DEFAULTTONEAREST};
        let rect = RECT { left: r[0], top: r[1], right: r[0] + r[2], bottom: r[1] + r[3] };
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            rcMonitor: RECT { left: 0, top: 0, right: 0, bottom: 0 },
            rcWork: RECT { left: 0, top: 0, right: 0, bottom: 0 },
            dwFlags: 0,
        };
        // SAFETY: RECT e MONITORINFO locais válidos durante as chamadas; `cbSize` preenchido.
        let ok = unsafe {
            let mon = MonitorFromRect(&rect, MONITOR_DEFAULTTONEAREST);
            !mon.is_null() && GetMonitorInfoW(mon, &mut info) != 0
        };
        if ok {
            let w = info.rcWork;
            return fit_rect(r, [w.left, w.top, w.right - w.left, w.bottom - w.top]);
        }
    }
    r
}

/// Move/redimensiona (pixels físicos) sem ativar nem mudar a visibilidade.
pub fn set_outer_rect(r: [i32; 4]) {
    #[cfg(windows)]
    if let Some(h) = hwnd() {
        use windows_sys::Win32::UI::WindowsAndMessaging::{SetWindowPos, SWP_NOACTIVATE, SWP_NOOWNERZORDER, SWP_NOZORDER};
        // SAFETY: HWND da nossa janela; chamada sem ponteiros.
        unsafe { SetWindowPos(h as _, std::ptr::null_mut(), r[0], r[1], r[2], r[3], SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER) };
    }
    #[cfg(not(windows))]
    let _ = r;
}

/// Opacidade da janela (255 = opaca). Só mexe no estilo quando muda.
pub fn set_opacity(alpha: u8) {
    if ALPHA.swap(alpha, Ordering::AcqRel) == alpha {
        return;
    }
    #[cfg(windows)]
    if let Some(h) = hwnd() {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            GetWindowLongPtrW, SetLayeredWindowAttributes, SetWindowLongPtrW, GWL_EXSTYLE, LWA_ALPHA, WS_EX_LAYERED,
        };
        // SAFETY: HWND da nossa janela; só o bit WS_EX_LAYERED muda no estilo estendido.
        unsafe {
            let ex = GetWindowLongPtrW(h as _, GWL_EXSTYLE);
            if alpha == 255 {
                SetWindowLongPtrW(h as _, GWL_EXSTYLE, ex & !(WS_EX_LAYERED as isize));
            } else {
                SetWindowLongPtrW(h as _, GWL_EXSTYLE, ex | WS_EX_LAYERED as isize);
                SetLayeredWindowAttributes(h as _, 0, alpha, LWA_ALPHA);
            }
        }
    }
}

/// Maximizada agora, pelo Win32 (`IsZoomed`); `None` sem janela (testes headless).
/// v1.8.1: o estado do Windows, não o do egui (que só chega no frame seguinte).
pub fn is_maximized() -> Option<bool> {
    #[cfg(windows)]
    if let Some(h) = hwnd() {
        use windows_sys::Win32::UI::WindowsAndMessaging::IsZoomed;
        // SAFETY: HWND da nossa janela; chamada sem ponteiros.
        return Some(unsafe { IsZoomed(h as _) != 0 });
    }
    None
}

/// v1.8.1 (diagnóstico do `--shots`): retângulo da janela, tamanho do cliente
/// (pixels físicos), `IsZoomed` e o bit `WS_MAXIMIZE` do estilo. Numa janela normal
/// do Windows 11 a janela é 16 px mais larga que o cliente (bordas invisíveis de
/// redimensionamento); isso é a moldura, não defeito.
pub fn frame_report() -> Option<String> {
    #[cfg(windows)]
    if let Some(h) = hwnd() {
        use windows_sys::Win32::Foundation::RECT;
        use windows_sys::Win32::UI::WindowsAndMessaging::{GetClientRect, GetWindowLongPtrW, GetWindowRect, IsIconic, IsZoomed, GWL_STYLE, WS_MAXIMIZE};
        let (mut w, mut c) = (RECT { left: 0, top: 0, right: 0, bottom: 0 }, RECT { left: 0, top: 0, right: 0, bottom: 0 });
        // SAFETY: HWND da nossa janela; RECTs locais graváveis.
        let (zoomed, iconic, style) = unsafe {
            GetWindowRect(h as _, &mut w);
            GetClientRect(h as _, &mut c);
            (IsZoomed(h as _) != 0, IsIconic(h as _) != 0, GetWindowLongPtrW(h as _, GWL_STYLE))
        };
        let max_style = style & WS_MAXIMIZE as isize != 0;
        return Some(format!(
            "janela ({},{}) {}x{} | cliente {}x{} | zoomed={zoomed} WS_MAXIMIZE={max_style} iconic={iconic}",
            w.left,
            w.top,
            w.right - w.left,
            w.bottom - w.top,
            c.right,
            c.bottom
        ));
    }
    None
}

/// Minimizada (ícone na barra de tarefas)?
pub fn is_minimized() -> bool {
    #[cfg(windows)]
    if let Some(h) = hwnd() {
        use windows_sys::Win32::UI::WindowsAndMessaging::IsIconic;
        // SAFETY: HWND da nossa janela.
        return unsafe { IsIconic(h as _) != 0 };
    }
    false
}

/// Desenho do ícone (bandeja e janela): círculo vermelho com "play" branco, RGBA.
pub fn icon_rgba(size: u32) -> Vec<u8> {
    let mut px = vec![0u8; (size * size * 4) as usize];
    let s = size as f32;
    let (cx, cy, r) = (s / 2.0, s / 2.0, s / 2.0 - 0.5);
    // Triângulo do "play" (levemente deslocado para a direita, como no logotipo).
    let (ax, ay) = (s * 0.40, s * 0.30);
    let (bx, by) = (s * 0.40, s * 0.70);
    let (tx, ty) = (s * 0.72, s * 0.50);
    let edge = |x0: f32, y0: f32, x1: f32, y1: f32, x: f32, y: f32| (x1 - x0) * (y - y0) - (y1 - y0) * (x - x0);
    for y in 0..size {
        for x in 0..size {
            // 4×4 subamostras: borda suave sem depender de biblioteca de desenho.
            let (mut circle, mut tri) = (0u32, 0u32);
            for sy in 0..4 {
                for sx in 0..4 {
                    let fx = x as f32 + (sx as f32 + 0.5) / 4.0;
                    let fy = y as f32 + (sy as f32 + 0.5) / 4.0;
                    if (fx - cx).powi(2) + (fy - cy).powi(2) <= r * r {
                        circle += 1;
                        let e1 = edge(ax, ay, tx, ty, fx, fy);
                        let e2 = edge(tx, ty, bx, by, fx, fy);
                        let e3 = edge(bx, by, ax, ay, fx, fy);
                        if (e1 >= 0.0 && e2 >= 0.0 && e3 >= 0.0) || (e1 <= 0.0 && e2 <= 0.0 && e3 <= 0.0) {
                            tri += 1;
                        }
                    }
                }
            }
            let i = ((y * size + x) * 4) as usize;
            let c = crate::ui::accent_rgb();
            let t = tri as f32 / 16.0;
            let a = circle as f32 / 16.0;
            // Mistura vermelho → branco dentro do triângulo.
            let mix = |base: u8| (base as f32 * (1.0 - t / a.max(1e-6)) + 255.0 * (t / a.max(1e-6))).round() as u8;
            if circle > 0 {
                px[i] = mix(c[0]);
                px[i + 1] = mix(c[1]);
                px[i + 2] = mix(c[2]);
                px[i + 3] = (a * 255.0).round() as u8;
            }
        }
    }
    px
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Auditoria v1.7.1: janela maior que a área útil (1366×768 com barra de
    /// tarefas de 48 px; janela padrão 1200×740 + moldura) encolhe e entra inteira;
    /// a que cabe não muda; a que saiu pela direita/baixo volta para dentro.
    #[test]
    fn v171_window_fits_the_work_area() {
        let work = [0, 0, 1366, 720];
        assert_eq!(fit_rect([83, 14, 1216, 779], work), [83, 0, 1216, 720], "altura limitada e topo visível");
        assert_eq!(fit_rect([100, 50, 1000, 600], work), [100, 50, 1000, 600], "já cabe");
        assert_eq!(fit_rect([900, 500, 1000, 600], work), [366, 120, 1000, 600], "volta para dentro");
        assert_eq!(fit_rect([-3000, 10, 4000, 2000], work), [0, 0, 1366, 720], "maior que a tela inteira");
        // Monitor à esquerda do principal (coordenadas negativas).
        assert_eq!(fit_rect([-1900, 0, 1216, 1200], [-1920, 0, 1920, 1040]), [-1900, 0, 1216, 1040]);
        assert_eq!(fit_rect([1, 2, 3, 4], [0, 0, 0, 0]), [1, 2, 3, 4], "área inválida: não mexe");
    }

    /// v1.8.1: com a janela maximizada, restaurar vem ANTES de qualquer mudança de
    /// tamanho (ida e volta); maximizar de novo vem por último, depois do tamanho.
    #[test]
    fn v181_mini_transition_restores_before_resizing() {
        use egui::{ViewportCommand as Cmd, WindowLevel};
        let full = egui::vec2(1500.0, 900.0);
        let normal = mini_transition(true, false, true, full, false);
        assert_eq!(
            normal,
            vec![Cmd::MinInnerSize(MINI_MIN.into()), Cmd::InnerSize(MINI_SIZE.into()), Cmd::WindowLevel(WindowLevel::AlwaysOnTop)],
            "janela normal: como antes da v1.8.1"
        );
        let from_max = mini_transition(true, true, false, full, false);
        assert_eq!(from_max.first(), Some(&Cmd::Maximized(false)), "restaura primeiro: {from_max:?}");
        assert!(!from_max.contains(&Cmd::WindowLevel(WindowLevel::AlwaysOnTop)), "sem 'sempre no topo' se desligado");
        let back = mini_transition(false, false, true, full, true);
        assert_eq!(
            back,
            vec![Cmd::WindowLevel(WindowLevel::Normal), Cmd::MinInnerSize(FULL_MIN.into()), Cmd::InnerSize(full), Cmd::Maximized(true)],
            "volta: tamanho normal e só então maximiza"
        );
        // Mini-player maximizado pela moldura e volta à completa: restaura antes também.
        let back_max = mini_transition(false, true, true, egui::vec2(100.0, 100.0), false);
        assert_eq!(back_max.first(), Some(&Cmd::Maximized(false)));
        assert!(back_max.contains(&Cmd::InnerSize(FULL_MIN.into())), "nunca menor que o mínimo da janela completa");
        assert!(!back_max.contains(&Cmd::Maximized(true)));
    }

    /// v1.8.1, janela REAL (eframe + glow como o app, mas oculta pelo DWM: nada
    /// aparece na tela). Reproduz o mini-player aberto com a janela maximizada pelo
    /// caminho antigo (só tamanho + `SetWindowPos` da geometria salva) e pelo novo
    /// ([`mini_transition`]), e a volta para a janela maximizada. Mede janela,
    /// cliente, moldura composta pelo DWM (`DWMWA_EXTENDED_FRAME_BOUNDS`) e o estado.
    /// `cargo test live_window_mini_from_maximized -- --ignored --nocapture`
    /// (cria um event loop do winit: rode sozinho, nunca junto de outro teste de janela).
    #[cfg(windows)]
    #[test]
    #[ignore = "janela real do Windows"]
    fn live_window_mini_from_maximized() {
        use eframe::egui::ViewportCommand as Cmd;
        use egui_winit::winit::platform::windows::EventLoopBuilderExtWindows;
        use std::sync::{Arc, Mutex};
        use std::time::{Duration, Instant};
        use windows_sys::Win32::Foundation::RECT;
        use windows_sys::Win32::UI::WindowsAndMessaging::*;

        #[link(name = "dwmapi")]
        extern "system" {
            fn DwmGetWindowAttribute(h: isize, attr: u32, out: *mut core::ffi::c_void, size: u32) -> i32;
            fn DwmSetWindowAttribute(h: isize, attr: u32, v: *const core::ffi::c_void, size: u32) -> i32;
        }
        #[link(name = "user32")]
        extern "system" {
            fn GetDpiForWindow(h: isize) -> u32;
        }
        const DWMWA_EXTENDED_FRAME_BOUNDS: u32 = 9;
        const DWMWA_CLOAK: u32 = 13;

        #[derive(Debug, Clone, Copy, Default)]
        struct M {
            win: [i32; 4],
            frame: [i32; 4],
            client: [i32; 2],
            zoomed: bool,
            max_style: bool,
            normal: [i32; 4],
        }
        fn measure(h: isize) -> M {
            let r = |r: RECT| [r.left, r.top, r.right - r.left, r.bottom - r.top];
            // SAFETY: HWND da janela do teste; estruturas locais com tamanho correto.
            unsafe {
                let (mut w, mut c, mut f) = (std::mem::zeroed::<RECT>(), std::mem::zeroed::<RECT>(), std::mem::zeroed::<RECT>());
                GetWindowRect(h as _, &mut w);
                GetClientRect(h as _, &mut c);
                DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS, &mut f as *mut _ as _, 16);
                let mut wp: WINDOWPLACEMENT = std::mem::zeroed();
                wp.length = std::mem::size_of::<WINDOWPLACEMENT>() as u32;
                GetWindowPlacement(h as _, &mut wp);
                M {
                    win: r(w),
                    frame: r(f),
                    client: [c.right, c.bottom],
                    zoomed: IsZoomed(h as _) != 0,
                    max_style: GetWindowLongPtrW(h as _, GWL_STYLE) & WS_MAXIMIZE as isize != 0,
                    normal: r(wp.rcNormalPosition),
                }
            }
        }

        const TITLE: &str = "ytm-geom-v181";
        // Geometrias "salvas" em pixels físicos, derivadas da escala da janela (o
        // teste vale a 100%, 125%, 150%… sem depender do monitor desta máquina):
        // mini = 600 × ~130 pt de cliente (acima do mínimo do mini-player); completa =
        // o próprio retângulo normal inicial deslocado (sempre dentro do monitor).
        #[derive(Clone, Copy)]
        struct Saved {
            mini: [i32; 4],
            main: [i32; 4],
            dpi: u32,
        }
        struct Probe {
            hwnd: isize,
            step: usize,
            at: Instant,
            out: Arc<Mutex<Vec<(&'static str, M)>>>,
            saved: Arc<Mutex<Saved>>,
        }
        impl eframe::App for Probe {
            fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
                let ctx = ui.ctx().clone();
                egui::CentralPanel::default().show(ui, |ui| ui.label("geometria"));
                ctx.request_repaint_after(Duration::from_millis(30));
                if self.hwnd == 0 {
                    let t: Vec<u16> = TITLE.encode_utf16().chain([0]).collect();
                    // SAFETY: título terminado em zero; o cloak só esconde a janela do teste.
                    unsafe {
                        self.hwnd = FindWindowW(std::ptr::null(), t.as_ptr()) as isize;
                        let on: i32 = 1;
                        DwmSetWindowAttribute(self.hwnd, DWMWA_CLOAK, &on as *const _ as _, 4);
                    }
                    self.at = Instant::now();
                    return;
                }
                if self.at.elapsed() < Duration::from_millis(400) {
                    return;
                }
                self.at = Instant::now();
                let h = self.hwnd;
                let zoomed = || unsafe { IsZoomed(h as _) != 0 };
                let rec = |label| self.out.lock().unwrap().push((label, measure(h)));
                let (saved_mini, saved_main) = {
                    let s = self.saved.lock().unwrap();
                    (s.mini, s.main)
                };
                match self.step {
                    0 => {
                        // SAFETY: HWND da janela do teste; chamada sem ponteiros.
                        let dpi = unsafe { GetDpiForWindow(h) }.max(96);
                        let k = dpi as f32 / 96.0;
                        let n = measure(h).win;
                        *self.saved.lock().unwrap() = Saved {
                            mini: [n[0] + 40, n[1] + 60, (616.0 * k).round() as i32, (172.0 * k).round() as i32],
                            main: [n[0] + 20, n[1] + 20, n[2], n[3]],
                            dpi,
                        };
                        ctx.send_viewport_cmd(Cmd::Maximized(true));
                    }
                    1 => rec("completa maximizada"),
                    // Caminho antigo (v1.8.0): só os comandos de tamanho.
                    2 => {
                        for c in mini_transition(true, false, true, egui::Vec2::ZERO, false) {
                            ctx.send_viewport_cmd(c);
                        }
                    }
                    3 => set(h, saved_mini),
                    4 => rec("ANTIGO mini + geometria salva"),
                    5 => {
                        ctx.send_viewport_cmd(Cmd::Maximized(false));
                        for c in mini_transition(false, false, true, FULL_DEFAULT.into(), false) {
                            ctx.send_viewport_cmd(c);
                        }
                    }
                    6 => ctx.send_viewport_cmd(Cmd::Maximized(true)),
                    7 => rec("completa maximizada de novo"),
                    // Caminho novo (v1.8.1), com o estado real do Windows.
                    8 => {
                        for c in mini_transition(true, zoomed(), true, egui::Vec2::ZERO, false) {
                            ctx.send_viewport_cmd(c);
                        }
                    }
                    9 => set(h, saved_mini),
                    10 => rec("NOVO mini + geometria salva"),
                    // Volta: tamanho, geometria salva da completa e só então maximiza.
                    11 => {
                        for c in mini_transition(false, zoomed(), true, FULL_DEFAULT.into(), false) {
                            ctx.send_viewport_cmd(c);
                        }
                    }
                    12 => {
                        set(h, saved_main);
                        ctx.send_viewport_cmd(Cmd::Maximized(true));
                    }
                    13 => rec("NOVO volta maximizada"),
                    _ => ctx.send_viewport_cmd(Cmd::Close),
                }
                self.step += 1;
            }
        }
        fn set(h: isize, r: [i32; 4]) {
            // SAFETY: HWND da janela do teste; sem ponteiros.
            unsafe { SetWindowPos(h as _, std::ptr::null_mut(), r[0], r[1], r[2], r[3], SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER) };
        }

        let out = Arc::new(Mutex::new(Vec::new()));
        let saved = Arc::new(Mutex::new(Saved { mini: [0; 4], main: [0; 4], dpi: 96 }));
        let probe = Probe { hwnd: 0, step: 0, at: Instant::now(), out: out.clone(), saved: saved.clone() };
        let viewport = egui::ViewportBuilder::default().with_title(TITLE).with_inner_size(FULL_DEFAULT).with_min_inner_size(FULL_MIN).with_active(false);
        let opts = eframe::NativeOptions {
            viewport,
            renderer: eframe::Renderer::Glow,
            event_loop_builder: Some(Box::new(|b| {
                b.with_any_thread(true);
            })),
            ..Default::default()
        };
        eframe::run_native(TITLE, opts, Box::new(move |_| Ok(Box::new(probe)))).expect("janela");

        let out = out.lock().unwrap();
        let Saved { mini: saved_mini, main: saved_main, dpi } = *saved.lock().unwrap();
        println!("DPI da janela: {dpi} ({}%)", dpi * 100 / 96);
        for (label, m) in out.iter() {
            println!(
                "{label:<32} zoomed={} WS_MAXIMIZE={} janela {:?} | moldura DWM {:?} | cliente {}x{} | normal {:?}",
                m.zoomed, m.max_style, m.win, m.frame, m.client[0], m.client[1], m.normal
            );
        }
        let get = |l: &str| out.iter().find(|(x, _)| *x == l).map(|(_, m)| *m).unwrap_or_else(|| panic!("sem medida {l}"));
        let old = get("ANTIGO mini + geometria salva");
        assert!(old.zoomed && old.max_style, "o defeito antigo se reproduz: {old:?}");
        // Na maximizada as bordas (8 px de cada lado a 100%) são desenhadas: a barra
        // de título fica mais larga que o conteúdo (a 100%: 616 × 600).
        assert!(old.win[2] - old.client[0] >= 8, "barra de título mais larga que o conteúdo: {old:?}");
        let new = get("NOVO mini + geometria salva");
        assert!(!new.zoomed && !new.max_style, "mini-player nunca maximizado: {new:?}");
        assert_eq!(new.win, saved_mini, "geometria salva aplicada exatamente");
        // Moldura normal: o DWM compõe só a borda fina (1 px) de cada lado; as bordas
        // de redimensionamento são invisíveis — barra de título alinhada ao conteúdo.
        assert!(new.frame[2] - new.client[0] <= 4, "moldura alinhada ao conteúdo: {new:?}");
        assert!(new.win[2] > new.frame[2], "bordas de redimensionamento invisíveis (janela normal): {new:?}");
        let back = get("NOVO volta maximizada");
        assert!(back.zoomed && back.max_style, "volta maximizada: {back:?}");
        assert_eq!(back.normal[2..], saved_main[2..], "tamanho normal = geometria salva da janela completa: {back:?}");
    }

    #[test]
    fn icon_is_round_and_has_a_white_play_mark() {
        let s = 32;
        let px = icon_rgba(s);
        let at = |x: u32, y: u32| &px[((y * s + x) * 4) as usize..((y * s + x) * 4 + 4) as usize];
        assert_eq!(at(0, 0)[3], 0, "canto transparente");
        assert_eq!(at(16, 16), &[255, 255, 255, 255], "centro = play branco");
        assert_eq!(at(16, 3)[3], 255, "borda superior opaca");
        assert!(at(16, 3)[0] > 200 && at(16, 3)[1] < 60, "vermelho do tema");
    }

    #[test]
    fn hidden_window_never_requests_repaint() {
        let ctx = egui::Context::default();
        // egui 0.37: um contexto novo pede alguns frames iniciais (layout/fontes).
        for _ in 0..8 {
            if !ctx.has_requested_repaint() {
                break;
            }
            ctx.run_ui(Default::default(), |_| {}).textures_delta.clear();
        }
        assert!(!ctx.has_requested_repaint(), "contexto ocioso");
        HIDDEN.store(true, Ordering::Release);
        request_repaint(&ctx);
        let woke = ctx.has_requested_repaint();
        HIDDEN.store(false, Ordering::Release);
        assert!(!woke, "oculta: nada acorda o egui");
        HIDDEN.store(false, Ordering::Release);
        request_repaint(&ctx);
        assert!(ctx.has_requested_repaint());
    }
}

/// Gera `assets/icon.ico` (ícone do executável, embutido pelo `build.rs`) a
/// partir do mesmo desenho da janela/bandeja, em PNG por tamanho (Vista+).
/// `cargo test generate_exe_icon -- --ignored`
#[cfg(test)]
#[test]
#[ignore]
fn generate_exe_icon() {
    use image::ImageEncoder;
    let sizes = [16u32, 20, 24, 32, 40, 48, 64, 128, 256];
    let pngs: Vec<Vec<u8>> = sizes
        .iter()
        .map(|&s| {
            let mut out = Vec::new();
            image::codecs::png::PngEncoder::new(&mut out)
                .write_image(&icon_rgba(s), s, s, image::ExtendedColorType::Rgba8)
                .unwrap();
            out
        })
        .collect();
    let mut ico = Vec::new();
    ico.extend_from_slice(&[0, 0, 1, 0]);
    ico.extend_from_slice(&(sizes.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * sizes.len() as u32;
    for (s, png) in sizes.iter().zip(&pngs) {
        let dim = if *s >= 256 { 0 } else { *s as u8 };
        ico.extend_from_slice(&[dim, dim, 0, 0]);
        ico.extend_from_slice(&1u16.to_le_bytes()); // planos
        ico.extend_from_slice(&32u16.to_le_bytes()); // bits por pixel
        ico.extend_from_slice(&(png.len() as u32).to_le_bytes());
        ico.extend_from_slice(&offset.to_le_bytes());
        offset += png.len() as u32;
    }
    for png in &pngs {
        ico.extend_from_slice(png);
    }
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("icon.ico"), &ico).unwrap();
    println!("assets/icon.ico: {} bytes, {} tamanhos", ico.len(), sizes.len());
}

