//! `mfplat.dll` e `d3d11.dll` carregadas **na hora do primeiro vídeo** (só do System32).
//!
//! O crate `windows` liga essas funções na tabela de importação do executável. Assim o
//! Windows N (sem o Media Feature Pack, não há `mfplat.dll`) recusaria abrir o app
//! inteiro, e as duas DLLs seriam carregadas mesmo com o vídeo desligado. Aqui só entram as
//! oito funções usadas; os tipos e interfaces continuam os do crate, que não criam
//! importação. O teste `v210_video_dlls_are_not_linked` confere o executável.

use std::ffi::c_void;
use std::sync::OnceLock;

use windows::core::{Interface, Result, HRESULT};
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::{ID3D11Device, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SDK_VERSION};
use windows::Win32::Media::MediaFoundation::{IMFDXGIDeviceManager, IMFMediaBuffer, IMFMediaType, IMFSample, MFSTARTUP_LITE, MF_VERSION};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32};

type Out = *mut *mut c_void;
type Raw = unsafe extern "system" fn() -> isize;

/// Media Foundation.
pub struct Mf {
    startup: unsafe extern "system" fn(u32, u32) -> HRESULT,
    shutdown: unsafe extern "system" fn() -> HRESULT,
    media_type: unsafe extern "system" fn(Out) -> HRESULT,
    sample: unsafe extern "system" fn(Out) -> HRESULT,
    buffer: unsafe extern "system" fn(u32, Out) -> HRESULT,
    aligned_buffer: unsafe extern "system" fn(u32, u32, Out) -> HRESULT,
    device_manager: unsafe extern "system" fn(*mut u32, Out) -> HRESULT,
}

type CreateDevice = unsafe extern "system" fn(*mut c_void, i32, *mut c_void, u32, *const i32, u32, u32, Out, *mut i32, Out) -> HRESULT;

/// Endereços das funções `names` de uma DLL do System32, que fica carregada até o app sair.
fn load<const N: usize>(dll: &str, names: [&std::ffi::CStr; N]) -> Option<[Raw; N]> {
    let wide: Vec<u16> = dll.encode_utf16().chain([0]).collect();
    // SAFETY: nomes terminados em zero; só o System32 é procurado.
    unsafe {
        let h = LoadLibraryExW(wide.as_ptr(), std::ptr::null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32);
        if h.is_null() {
            return None;
        }
        let mut found = [None; N];
        for (slot, name) in found.iter_mut().zip(names) {
            *slot = Some(GetProcAddress(h, name.as_ptr().cast())?);
        }
        Some(found.map(|f| f.expect("todas achadas")))
    }
}

/// `None` = este Windows não tem o Media Foundation.
pub fn mf() -> Option<&'static Mf> {
    static MF: OnceLock<Option<Mf>> = OnceLock::new();
    MF.get_or_init(|| {
        let [a, b, c, d, e, f, g] = load(
            "mfplat.dll",
            [c"MFStartup", c"MFShutdown", c"MFCreateMediaType", c"MFCreateSample", c"MFCreateMemoryBuffer", c"MFCreateAlignedMemoryBuffer", c"MFCreateDXGIDeviceManager"],
        )?;
        // SAFETY: assinaturas de `mfapi.h`, na ordem dos nomes acima.
        Some(unsafe {
            Mf {
                startup: std::mem::transmute::<Raw, unsafe extern "system" fn(u32, u32) -> HRESULT>(a),
                shutdown: std::mem::transmute::<Raw, unsafe extern "system" fn() -> HRESULT>(b),
                media_type: std::mem::transmute::<Raw, unsafe extern "system" fn(Out) -> HRESULT>(c),
                sample: std::mem::transmute::<Raw, unsafe extern "system" fn(Out) -> HRESULT>(d),
                buffer: std::mem::transmute::<Raw, unsafe extern "system" fn(u32, Out) -> HRESULT>(e),
                aligned_buffer: std::mem::transmute::<Raw, unsafe extern "system" fn(u32, u32, Out) -> HRESULT>(f),
                device_manager: std::mem::transmute::<Raw, unsafe extern "system" fn(*mut u32, Out) -> HRESULT>(g),
            }
        })
    })
    .as_ref()
}

/// Chama `f` com o ponteiro de saída e assume a referência devolvida.
///
/// # Safety
/// `f` segue a convenção COM: sucesso = ponteiro válido de `T` com uma referência.
unsafe fn made<T: Interface>(f: impl FnOnce(Out) -> HRESULT) -> Result<T> {
    let mut p = std::ptr::null_mut();
    f(&mut p).ok()?;
    if p.is_null() {
        return Err(windows::Win32::Foundation::E_POINTER.into());
    }
    Ok(T::from_raw(p))
}

/// As chamadas abaixo são as de mesmo nome do `mfapi.h`.
///
/// # Safety
/// `startup` antes de todas e `shutdown` pareado, na mesma thread.
impl Mf {
    pub unsafe fn startup(&self) -> Result<()> {
        (self.startup)(MF_VERSION, MFSTARTUP_LITE).ok()
    }
    pub unsafe fn shutdown(&self) {
        let _ = (self.shutdown)();
    }
    pub unsafe fn media_type(&self) -> Result<IMFMediaType> {
        made(|p| (self.media_type)(p))
    }
    pub unsafe fn sample(&self) -> Result<IMFSample> {
        made(|p| (self.sample)(p))
    }
    pub unsafe fn buffer(&self, len: u32) -> Result<IMFMediaBuffer> {
        made(|p| (self.buffer)(len, p))
    }
    pub unsafe fn aligned_buffer(&self, len: u32, align: u32) -> Result<IMFMediaBuffer> {
        made(|p| (self.aligned_buffer)(len, align, p))
    }
    pub unsafe fn device_manager(&self, token: &mut u32) -> Result<IMFDXGIDeviceManager> {
        made(|p| (self.device_manager)(token, p))
    }
}

/// Dispositivo D3D11 da GPU com decodificação de vídeo. `None` = sem D3D11 ou sem GPU.
///
/// # Safety
/// COM iniciado nesta thread.
pub unsafe fn d3d11_device() -> Option<ID3D11Device> {
    static CREATE: OnceLock<Option<CreateDevice>> = OnceLock::new();
    let create = (*CREATE.get_or_init(|| {
        let [f] = load("d3d11.dll", [c"D3D11CreateDevice"])?;
        // SAFETY: assinatura de `d3d11.h`.
        Some(unsafe { std::mem::transmute::<Raw, CreateDevice>(f) })
    }))?;
    let flags = (D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT).0;
    let none = std::ptr::null_mut();
    made(|p| create(none, D3D_DRIVER_TYPE_HARDWARE.0, none, flags, std::ptr::null(), 0, D3D11_SDK_VERSION, p, std::ptr::null_mut(), std::ptr::null_mut())).ok()
}

#[cfg(test)]
mod tests {
    /// DLLs da tabela de importação de um executável PE de 64 bits.
    fn imports(b: &[u8]) -> Vec<String> {
        let u16_at = |o: usize| u16::from_le_bytes(b[o..o + 2].try_into().unwrap()) as usize;
        let u32_at = |o: usize| u32::from_le_bytes(b[o..o + 4].try_into().unwrap()) as usize;
        let pe = u32_at(0x3c);
        assert_eq!(&b[pe..pe + 4], b"PE\0\0");
        let (count, opt) = (u16_at(pe + 6), pe + 24);
        let sections = opt + u16_at(pe + 20);
        let file = |rva: usize| {
            (0..count).map(|i| sections + i * 40).find_map(|s| {
                let (size, va, raw) = (u32_at(s + 8), u32_at(s + 12), u32_at(s + 20));
                (va..va + size).contains(&rva).then(|| rva - va + raw)
            })
        };
        // Diretório 1 = importação; cada descritor tem 20 bytes, com o nome no 4º campo.
        let mut d = file(u32_at(opt + 112 + 8)).expect("tabela de importação");
        let mut out = Vec::new();
        while let Some(name) = Some(u32_at(d + 12)).filter(|n| *n != 0).and_then(file) {
            out.push(b[name..].iter().take_while(|c| **c != 0).map(|c| c.to_ascii_lowercase() as char).collect());
            d += 20;
        }
        out
    }

    /// Sem vídeo, o app não depende do Media Foundation nem do D3D11: abre no Windows N e
    /// não carrega nenhuma das duas DLLs.
    #[test]
    fn v210_video_dlls_are_not_linked() {
        let exe = std::fs::read(std::env::current_exe().unwrap()).unwrap();
        let dlls = imports(&exe);
        assert!(dlls.iter().any(|d| d == "kernel32.dll"), "{dlls:?}");
        for bad in ["mfplat.dll", "mf.dll", "mfreadwrite.dll", "d3d11.dll", "dxgi.dll", "icu.dll"] {
            assert!(!dlls.iter().any(|d| d == bad), "{bad} ligada ao executável: {dlls:?}");
        }
    }
}
