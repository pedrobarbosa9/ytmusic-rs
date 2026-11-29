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

#[cfg(windows)]
pub fn restrict_permissions(_path: &Path) {
    // O perfil do usuário (%APPDATA%) já é restrito por ACL; o blob é DPAPI.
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
    #[test]
    fn dpapi_roundtrip() {
        let secret = b"SAPISID=abc; SID=def";
        let enc = super::protect(secret).unwrap();
        assert_ne!(&enc[..], &secret[..]);
        assert_eq!(super::unprotect(&enc).unwrap(), secret);
    }
}
