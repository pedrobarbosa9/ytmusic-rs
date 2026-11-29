//! Armazenamento seguro da sessão.
//! Windows: DPAPI (`CryptProtectData`), dados vinculados à conta do usuário.

use anyhow::Result;
use std::path::Path;

/// Entropia adicional: impede que outro app que use DPAPI "por acaso" leia o blob.
#[cfg(windows)]
const ENTROPY: &[u8] = b"ytmusic-rs/session/v1";

#[cfg(windows)]
pub fn protect(data: &[u8]) -> Result<Vec<u8>> {
    dpapi(data, true)
}

#[cfg(windows)]
pub fn unprotect(data: &[u8]) -> Result<Vec<u8>> {
    dpapi(data, false)
}

#[cfg(windows)]
fn dpapi(data: &[u8], encrypt: bool) -> Result<Vec<u8>> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    let input = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 };
    let entropy = CRYPT_INTEGER_BLOB { cbData: ENTROPY.len() as u32, pbData: ENTROPY.as_ptr() as *mut u8 };
    let mut output = CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() };

    // SAFETY: ponteiros válidos durante a chamada; o buffer de saída é alocado
    // pelo sistema (LocalAlloc) e liberado com LocalFree logo após a cópia.
    let ok = unsafe {
        if encrypt {
            CryptProtectData(
                &input,
                std::ptr::null(),
                &entropy,
                std::ptr::null(),
                std::ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        } else {
            CryptUnprotectData(
                &input,
                std::ptr::null_mut(),
                &entropy,
                std::ptr::null(),
                std::ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        }
    };
    if ok == 0 || output.pbData.is_null() {
        anyhow::bail!("DPAPI falhou: {}", std::io::Error::last_os_error());
    }
    let out = unsafe { std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec() };
    unsafe {
        LocalFree(output.pbData as _);
    }
    Ok(out)
}

/// ACL explícita só para o usuário atual (+ SYSTEM), sem herança da pasta-mãe.
/// O blob já é DPAPI; isto protege também quando `YTMUSIC_DATA_DIR` aponta
/// para uma pasta compartilhada/permissiva. Falha vira aviso (ex.: FAT32).
#[cfg(windows)]
pub fn restrict_permissions(path: &Path) {
    if let Err(e) = set_owner_only_dacl(path) {
        tracing::warn!("não foi possível restringir a ACL de {}: {e:#}", path.display());
    }
}

#[cfg(windows)]
pub fn set_owner_only_dacl(path: &Path) -> Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
    };
    use windows_sys::Win32::Security::{
        SetFileSecurityW, DACL_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR,
    };

    let sid = current_user_sid()?;
    // Pastas: os ACEs valem para tudo que for criado dentro (OI/CI).
    let inherit = if path.is_dir() { "OICI" } else { "" };
    let sddl = format!("D:P(A;{inherit};FA;;;{sid})(A;{inherit};FA;;;SY)");
    let wide = |s: &std::ffi::OsStr| s.encode_wide().chain(Some(0)).collect::<Vec<u16>>();
    let sddl_w = wide(std::ffi::OsStr::new(&sddl));
    let path_w = wide(path.as_os_str());
    let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    // SAFETY: strings terminadas em NUL vivas durante as chamadas; o descritor é
    // alocado pelo sistema (LocalAlloc) e liberado com LocalFree.
    unsafe {
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(sddl_w.as_ptr(), SDDL_REVISION_1, &mut sd, std::ptr::null_mut())
            == 0
        {
            anyhow::bail!("SDDL inválido: {}", std::io::Error::last_os_error());
        }
        let ok = SetFileSecurityW(path_w.as_ptr(), DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION, sd);
        let err = std::io::Error::last_os_error();
        LocalFree(sd as _);
        if ok == 0 {
            anyhow::bail!("SetFileSecurityW: {err}");
        }
    }
    Ok(())
}

/// SID do usuário do processo ("S-1-5-21-…").
#[cfg(windows)]
fn current_user_sid() -> Result<String> {
    use windows_sys::Win32::Foundation::{CloseHandle, LocalFree, HANDLE};
    use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows_sys::Win32::Security::{GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    // SAFETY: handle do token fechado em todos os caminhos; o buffer (alinhado a 8)
    // tem o tamanho pedido pelo sistema; a string do SID é liberada com LocalFree.
    unsafe {
        let mut token: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            anyhow::bail!("OpenProcessToken: {}", std::io::Error::last_os_error());
        }
        let mut len = 0u32;
        GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut len);
        let mut buf = vec![0u64; (len as usize).div_ceil(8).max(1)];
        let ok = GetTokenInformation(token, TokenUser, buf.as_mut_ptr().cast(), len, &mut len);
        CloseHandle(token);
        if ok == 0 {
            anyhow::bail!("GetTokenInformation: {}", std::io::Error::last_os_error());
        }
        let user = &*(buf.as_ptr() as *const TOKEN_USER);
        let mut s: *mut u16 = std::ptr::null_mut();
        if ConvertSidToStringSidW(user.User.Sid, &mut s) == 0 {
            anyhow::bail!("ConvertSidToStringSidW: {}", std::io::Error::last_os_error());
        }
        let n = (0..).take_while(|&i| *s.add(i) != 0).count();
        let sid = String::from_utf16_lossy(std::slice::from_raw_parts(s, n));
        LocalFree(s as _);
        Ok(sid)
    }
}

// Outras plataformas: arquivo com permissão 0600 (sem keyring nativo nesta fase).
#[cfg(not(windows))]
pub fn protect(data: &[u8]) -> Result<Vec<u8>> {
    Ok(data.to_vec())
}

#[cfg(not(windows))]
pub fn unprotect(data: &[u8]) -> Result<Vec<u8>> {
    Ok(data.to_vec())
}

#[cfg(not(windows))]
pub fn restrict_permissions(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    let _ = path;
}

#[cfg(all(test, windows))]
mod tests {
    /// Depois de restringir: só o usuário atual e SYSTEM, sem ACEs herdados.
    #[test]
    fn owner_only_acl() {
        let dir = std::env::temp_dir().join(format!("ytm-acl-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("session.dat");
        std::fs::write(&file, b"x").unwrap();
        super::set_owner_only_dacl(&file).unwrap();
        super::set_owner_only_dacl(&dir).unwrap();
        let sid = super::current_user_sid().unwrap();
        assert!(sid.starts_with("S-1-5-"), "{sid}");
        for (p, inherit) in [(&file, false), (&dir, true)] {
            let out = std::process::Command::new("icacls").arg(p).output().unwrap();
            let text = String::from_utf8_lossy(&out.stdout).to_string();
            let aces: Vec<&str> = text.lines().filter(|l| l.contains(":(")).collect();
            assert_eq!(aces.len(), 2, "só usuário + SYSTEM: {text}");
            assert!(!text.contains("(I)"), "nenhum ACE herdado: {text}");
            assert_eq!(text.contains("(OI)(CI)"), inherit, "{text}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn dpapi_roundtrip() {
        let secret = b"SAPISID=abc; SID=def";
        let enc = super::protect(secret).unwrap();
        assert_ne!(&enc[..], &secret[..]);
        assert_eq!(super::unprotect(&enc).unwrap(), secret);
    }
}
