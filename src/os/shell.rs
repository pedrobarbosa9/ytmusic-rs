//! Integração com o shell do Windows: "Iniciar com o Windows" (valor no
//! `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`) e atalho no Menu
//! Iniciar (`.lnk` em `%APPDATA%\Microsoft\Windows\Start Menu\Programs`).
//!
//! Segurança: só a chave `Run` do usuário atual (nada em HKLM, sem elevação);
//! o valor é `"<caminho absoluto do exe>" --tray`, com o caminho entre aspas
//! (pastas com espaço não viram outro programa) e recusado se tiver aspas,
//! quebras de linha ou não for absoluto. O atalho é criado pela API do shell
//! (`IShellLinkW` + `IPersistFile`), sem PowerShell/`cmd`, e nunca sobrescreve
//! um link simbólico.

use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};

/// Nome do valor em `...\Run` e do atalho.
pub const RUN_VALUE: &str = "ytmusic-rs";
pub const SHORTCUT_NAME: &str = "YT Music (ytmusic-rs).lnk";
/// Argumento da inicialização automática: abre escondido na bandeja.
pub const TRAY_ARG: &str = "--tray";
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

/// Linha de comando gravada no Registro para `exe` (validada).
pub fn run_command(exe: &Path) -> Result<String> {
    let s = exe.to_str().context("caminho do programa com caracteres inválidos")?;
    if !exe.is_absolute() {
        bail!("caminho do programa não é absoluto");
    }
    if s.chars().any(|c| c == '"' || c.is_control()) {
        bail!("caminho do programa com aspas ou caracteres de controle");
    }
    if !s.to_ascii_lowercase().ends_with(".exe") {
        bail!("o programa não é um .exe");
    }
    // `\\?\C:\…` (caminho canônico) vira o caminho comum que o Explorer entende.
    let plain = s.strip_prefix(r"\\?\").unwrap_or(s);
    Ok(format!("\"{plain}\" {TRAY_ARG}"))
}

fn current_exe() -> Result<PathBuf> {
    std::env::current_exe().context("caminho do programa indisponível")
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// A inicialização automática está ligada para ESTE exe?
#[cfg(windows)]
pub fn autostart_enabled() -> bool {
    let Ok(exe) = current_exe() else { return false };
    let Ok(want) = run_command(&exe) else { return false };
    read_run_value().is_some_and(|v| v.eq_ignore_ascii_case(&want))
}

#[cfg(windows)]
fn read_run_value() -> Option<String> {
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_SZ};
    let key = wide(RUN_KEY);
    let name = wide(RUN_VALUE);
    let mut buf = vec![0u16; 1024];
    let mut bytes = (buf.len() * 2) as u32;
    // SAFETY: chave/valor terminados em zero; `buf` tem `bytes` bytes graváveis e
    // o tipo é restrito a REG_SZ (a API garante o terminador).
    let rc = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buf.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    if rc != 0 {
        return None;
    }
    let len = (bytes as usize / 2).min(buf.len());
    let end = buf[..len].iter().position(|&c| c == 0).unwrap_or(len);
    String::from_utf16(&buf[..end]).ok()
}

/// Liga/desliga a inicialização automática (só o usuário atual).
#[cfg(windows)]
pub fn set_autostart(on: bool) -> Result<()> {
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_SZ,
    };
    let key_path = wide(RUN_KEY);
    let mut key: HKEY = std::ptr::null_mut();
    // SAFETY: caminho terminado em zero; `key` recebe o handle (fechado abaixo).
    let rc = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, key_path.as_ptr(), 0, KEY_SET_VALUE, &mut key) };
    if rc != 0 {
        bail!("Registro indisponível (erro {rc})");
    }
    let name = wide(RUN_VALUE);
    let result = if on {
        let cmd = run_command(&current_exe()?)?;
        let data = wide(&cmd);
        // SAFETY: `key` aberto acima; `data` é REG_SZ com o terminador incluído no tamanho.
        let rc = unsafe { RegSetValueExW(key, name.as_ptr(), 0, REG_SZ, data.as_ptr().cast(), (data.len() * 2) as u32) };
        if rc == 0 {
            Ok(())
        } else {
            Err(anyhow::anyhow!("não foi possível gravar no Registro (erro {rc})"))
        }
    } else {
        // SAFETY: `key` aberto acima; nome terminado em zero. "Não existe" (2) é sucesso.
        let rc = unsafe { RegDeleteValueW(key, name.as_ptr()) };
        if rc == 0 || rc == 2 {
            Ok(())
        } else {
            Err(anyhow::anyhow!("não foi possível remover do Registro (erro {rc})"))
        }
    };
    // SAFETY: handle válido aberto por RegOpenKeyExW.
    unsafe { RegCloseKey(key) };
    result
}

/// Pasta "Programas" do Menu Iniciar do usuário.
#[cfg(windows)]
fn programs_dir() -> Result<PathBuf> {
    use windows_sys::Win32::System::Com::CoTaskMemFree;
    use windows_sys::Win32::UI::Shell::{FOLDERID_Programs, SHGetKnownFolderPath};
    let mut p: windows_sys::core::PWSTR = std::ptr::null_mut();
    // SAFETY: GUID estático; `p` recebe uma string alocada pelo shell, liberada abaixo.
    let hr = unsafe { SHGetKnownFolderPath(&FOLDERID_Programs, 0, std::ptr::null_mut(), &mut p) };
    if hr < 0 || p.is_null() {
        bail!("pasta do Menu Iniciar indisponível");
    }
    // SAFETY: `p` é uma string UTF-16 terminada em zero devolvida pelo shell.
    let path = unsafe {
        let len = (0..).take_while(|&i| *p.add(i) != 0).count();
        let s = String::from_utf16_lossy(std::slice::from_raw_parts(p, len));
        CoTaskMemFree(p.cast());
        s
    };
    Ok(PathBuf::from(path))
}

/// Cria (ou atualiza) o atalho no Menu Iniciar. Devolve o caminho do `.lnk`.
#[cfg(windows)]
pub fn create_start_menu_shortcut() -> Result<PathBuf> {
    let exe = current_exe()?;
    run_command(&exe)?; // mesmas regras de caminho
    let dest = programs_dir()?.join(SHORTCUT_NAME);
    if std::fs::symlink_metadata(&dest).is_ok_and(|m| m.file_type().is_symlink()) {
        bail!("já existe um link simbólico com o nome do atalho");
    }
    let workdir = exe.parent().map(Path::to_path_buf).unwrap_or_default();
    // COM numa thread própria (STA limpa, sem depender do estado da thread da UI).
    let d = dest.clone();
    std::thread::Builder::new()
        .name("ytm-shortcut".into())
        .spawn(move || com::save_shortcut(&exe, &workdir, &d))
        .context("thread do atalho")?
        .join()
        .map_err(|_| anyhow::anyhow!("falha ao criar o atalho"))??;
    Ok(dest)
}

#[cfg(windows)]
mod com {
    //! `IShellLinkW`/`IPersistFile` chamados pela vtable (o windows-sys não traz
    //! os wrappers COM). Ordem dos métodos conforme `ShObjIdl_core.h`/`ObjIdl.h`.
    use std::ffi::c_void;
    use std::path::Path;

    use anyhow::{bail, Result};
    use windows_sys::core::{GUID, HRESULT};
    use windows_sys::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED};

    const CLSID_SHELL_LINK: GUID = GUID::from_u128(0x00021401_0000_0000_c000_000000000046);
    const IID_ISHELL_LINK_W: GUID = GUID::from_u128(0x000214f9_0000_0000_c000_000000000046);
    const IID_IPERSIST_FILE: GUID = GUID::from_u128(0x0000010b_0000_0000_c000_000000000046);

    type Release = unsafe extern "system" fn(*mut c_void) -> u32;
    type QueryInterface = unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT;
    type SetStr = unsafe extern "system" fn(*mut c_void, *const u16) -> HRESULT;
    type SetIcon = unsafe extern "system" fn(*mut c_void, *const u16, i32) -> HRESULT;
    type Save = unsafe extern "system" fn(*mut c_void, *const u16, i32) -> HRESULT;

    /// Função `index` da vtable do objeto COM `obj`.
    ///
    /// SAFETY (de quem chama): `obj` é um ponteiro COM válido cuja interface tem
    /// pelo menos `index + 1` métodos, e `T` é a assinatura certa desse método.
    unsafe fn method<T: Copy>(obj: *mut c_void, index: usize) -> T {
        let vtable = *(obj as *const *const *const c_void);
        std::mem::transmute_copy::<*const c_void, T>(&*vtable.add(index))
    }

    fn wide(p: &Path) -> Vec<u16> {
        use std::os::windows::ffi::OsStrExt;
        p.as_os_str().encode_wide().chain(std::iter::once(0)).collect()
    }

    fn check(hr: HRESULT, what: &str) -> Result<()> {
        if hr < 0 {
            bail!("{what} falhou (0x{:08X})", hr as u32);
        }
        Ok(())
    }

    pub fn save_shortcut(exe: &Path, workdir: &Path, dest: &Path) -> Result<()> {
        // SAFETY: inicializa COM nesta thread (própria); desfeito no fim se deu certo.
        let init = unsafe { CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32) };
        let result = (|| -> Result<()> {
            let mut link: *mut c_void = std::ptr::null_mut();
            // SAFETY: GUIDs constantes; `link` recebe uma IShellLinkW com referência própria.
            check(
                unsafe { CoCreateInstance(&CLSID_SHELL_LINK, std::ptr::null_mut(), CLSCTX_INPROC_SERVER, &IID_ISHELL_LINK_W, &mut link) },
                "CoCreateInstance(ShellLink)",
            )?;
            let (exe_w, dir_w) = (wide(exe), wide(workdir));
            let desc: Vec<u16> = "YT Music — cliente desktop do YouTube Music".encode_utf16().chain([0]).collect();
            // SAFETY: `link` é IShellLinkW válida; índices: SetDescription 7,
            // SetWorkingDirectory 9, SetIconLocation 17, SetPath 20; strings terminadas em zero.
            let r = unsafe {
                check(method::<SetStr>(link, 20)(link, exe_w.as_ptr()), "SetPath")
                    .and_then(|_| check(method::<SetStr>(link, 9)(link, dir_w.as_ptr()), "SetWorkingDirectory"))
                    .and_then(|_| check(method::<SetStr>(link, 7)(link, desc.as_ptr()), "SetDescription"))
                    .and_then(|_| check(method::<SetIcon>(link, 17)(link, exe_w.as_ptr(), 0), "SetIconLocation"))
                    .and_then(|_| {
                        let mut file: *mut c_void = std::ptr::null_mut();
                        check(method::<QueryInterface>(link, 0)(link, &IID_IPERSIST_FILE, &mut file), "QueryInterface(IPersistFile)")?;
                        let dest_w = wide(dest);
                        // IPersistFile::Save = índice 6 (IUnknown 0–2, GetClassID 3, IsDirty 4, Load 5).
                        let saved = check(method::<Save>(file, 6)(file, dest_w.as_ptr(), 1), "IPersistFile::Save");
                        method::<Release>(file, 2)(file);
                        saved
                    })
            };
            // SAFETY: libera a referência criada por CoCreateInstance.
            unsafe { method::<Release>(link, 2)(link) };
            r
        })();
        if init >= 0 {
            // SAFETY: par do CoInitializeEx bem-sucedido acima, na mesma thread.
            unsafe { CoUninitialize() };
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_command_quotes_and_validates() {
        let ok = run_command(Path::new(r"C:\Program Files\ytmusic-rs\ytmusic-rs.exe")).unwrap();
        assert_eq!(ok, r#""C:\Program Files\ytmusic-rs\ytmusic-rs.exe" --tray"#);
        let canon = run_command(Path::new(r"\\?\C:\Apps\ytmusic-rs.exe")).unwrap();
        assert_eq!(canon, r#""C:\Apps\ytmusic-rs.exe" --tray"#, "prefixo \\?\\ removido");
        assert!(run_command(Path::new(r"ytmusic-rs.exe")).is_err(), "relativo");
        assert!(run_command(Path::new("C:\\a\"b\\x.exe")).is_err(), "aspas");
        assert!(run_command(Path::new("C:\\a\nb\\x.exe")).is_err(), "quebra de linha");
        assert!(run_command(Path::new(r"C:\a\script.bat")).is_err(), "só .exe");
    }

    /// Liga, confere e desliga no Registro de verdade (HKCU, só este valor).
    /// `cargo test live_autostart -- --ignored`
    #[test]
    #[ignore]
    #[cfg(windows)]
    fn live_autostart_roundtrip() {
        let before = read_run_value();
        set_autostart(true).unwrap();
        assert!(autostart_enabled());
        assert!(read_run_value().unwrap().ends_with(TRAY_ARG));
        set_autostart(false).unwrap();
        assert!(!autostart_enabled());
        set_autostart(false).unwrap(); // idempotente
        if let Some(v) = before {
            // Restaura o que havia (o app instalado do usuário).
            let exe_ok = v.contains("ytmusic-rs");
            assert!(exe_ok, "valor anterior inesperado");
            use windows_sys::Win32::System::Registry::*;
            let key_path = wide(RUN_KEY);
            let mut key: HKEY = std::ptr::null_mut();
            unsafe {
                RegOpenKeyExW(HKEY_CURRENT_USER, key_path.as_ptr(), 0, KEY_SET_VALUE, &mut key);
                let data = wide(&v);
                RegSetValueExW(key, wide(RUN_VALUE).as_ptr(), 0, REG_SZ, data.as_ptr().cast(), (data.len() * 2) as u32);
                RegCloseKey(key);
            }
        }
    }

    /// Cria o atalho numa pasta temporária pela mesma API e confere o arquivo.
    /// `cargo test live_shortcut -- --ignored`
    #[test]
    #[ignore]
    #[cfg(windows)]
    fn live_shortcut_file() {
        let dir = std::env::temp_dir().join(format!("ytm-lnk-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let dest = dir.join(SHORTCUT_NAME);
        let exe = current_exe().unwrap();
        com::save_shortcut(&exe, exe.parent().unwrap(), &dest).unwrap();
        let bytes = std::fs::read(&dest).unwrap();
        assert_eq!(&bytes[..4], &[0x4C, 0, 0, 0], "cabeçalho de .lnk");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
