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

/// Chave no banco da geometria da janela atual.
pub fn geometry_key() -> &'static str {
    if is_mini() {
        "window_mini"
    } else {
        "window_main"
    }
}

/// Retângulo da janela em pixels físicos (x, y, largura, altura), só com ela
/// visível, normal (nem minimizada, nem maximizada, nem oculta na bandeja).
pub fn outer_rect() -> Option<[i32; 4]> {
    #[cfg(windows)]
    if let Some(h) = hwnd() {
        use windows_sys::Win32::Foundation::RECT;
        use windows_sys::Win32::UI::WindowsAndMessaging::{GetWindowRect, IsIconic, IsZoomed};
        if is_hidden() {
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

