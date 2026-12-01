//! Armazenamento seguro da sessão.
//! Windows: DPAPI (`CryptProtectData`), dados vinculados à conta do usuário.

use anyhow::Result;
use std::path::Path;

/// Entropia adicional: impede que outro app que use DPAPI "por acaso" leia o blob.
#[cfg(windows)]
const ENTROPY: &[u8] = b"ytmusic-rs/session/v1";

/// Entropia do token do Nightbot (blob separado do da sessão do Google).
#[cfg(windows)]
pub const NIGHTBOT_ENTROPY: &[u8] = b"ytmusic-rs/nightbot/v1";
#[cfg(not(windows))]
pub const NIGHTBOT_ENTROPY: &[u8] = b"";

#[cfg(windows)]
pub fn protect(data: &[u8]) -> Result<Vec<u8>> {
    dpapi(data, true, ENTROPY)
}

#[cfg(windows)]
pub fn unprotect(data: &[u8]) -> Result<Vec<u8>> {
    dpapi(data, false, ENTROPY)
}

/// DPAPI com entropia própria (outro segredo, outro blob).
#[cfg(windows)]
pub fn protect_with(data: &[u8], entropy: &[u8]) -> Result<Vec<u8>> {
    dpapi(data, true, entropy)
}

#[cfg(windows)]
pub fn unprotect_with(data: &[u8], entropy: &[u8]) -> Result<Vec<u8>> {
    dpapi(data, false, entropy)
}

#[cfg(windows)]
fn dpapi(data: &[u8], encrypt: bool, entropy: &[u8]) -> Result<Vec<u8>> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    let input = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 };
    let entropy = CRYPT_INTEGER_BLOB { cbData: entropy.len() as u32, pbData: entropy.as_ptr() as *mut u8 };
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

// v1.5: o antigo `restrict_permissions` (restringir DEPOIS de criar) saiu do
// Windows: pastas e arquivos sensíveis nascem restritos ([`create_private_dir`],
// [`create_private_file`], [`write_private`]) e os de versões antigas são
// endurecidos por [`harden_existing`]. A ACL protege também quando
// `YTMUSIC_DATA_DIR` aponta para uma pasta compartilhada/permissiva; o blob já é DPAPI.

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

/// A DACL já é a de [`set_owner_only_dacl`]? (protegida, sem herança, só o
/// usuário atual + SYSTEM com controle total). Lê o SDDL atual do arquivo.
#[cfg(windows)]
pub fn is_owner_only(path: &Path) -> Result<bool> {
    let sddl = dacl_sddl(path)?;
    Ok(sddl_is_owner_only(&sddl, &current_user_sid()?, path.is_dir()))
}

/// Compara o SDDL de uma DACL com "só usuário + SYSTEM" (pura, testada).
pub fn sddl_is_owner_only(sddl: &str, sid: &str, dir: bool) -> bool {
    let Some(rest) = sddl.strip_prefix("D:") else { return false };
    let (flags, aces) = rest.split_at(rest.find('(').unwrap_or(rest.len()));
    if !flags.contains('P') {
        return false; // herda da pasta-mãe
    }
    let inherit = if dir { "OICI" } else { "" };
    let mut want = vec![format!("A;{inherit};FA;;;{sid}"), format!("A;{inherit};FA;;;SY")];
    let mut got: Vec<String> = aces
        .split(')')
        .filter_map(|a| a.strip_prefix('('))
        .map(str::to_owned)
        .collect();
    want.sort();
    got.sort();
    got == want
}

#[cfg(windows)]
fn dacl_sddl(path: &Path) -> Result<String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Authorization::{
        ConvertSecurityDescriptorToStringSecurityDescriptorW, SDDL_REVISION_1,
    };
    use windows_sys::Win32::Security::{GetFileSecurityW, DACL_SECURITY_INFORMATION};

    let path_w: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    // SAFETY: caminho terminado em NUL; buffer do descritor com o tamanho pedido
    // pelo sistema (alinhado a 8); a string SDDL é liberada com LocalFree.
    unsafe {
        let mut need = 0u32;
        GetFileSecurityW(path_w.as_ptr(), DACL_SECURITY_INFORMATION, std::ptr::null_mut(), 0, &mut need);
        if need == 0 {
            anyhow::bail!("GetFileSecurityW: {}", std::io::Error::last_os_error());
        }
        let mut buf = vec![0u64; (need as usize).div_ceil(8)];
        if GetFileSecurityW(path_w.as_ptr(), DACL_SECURITY_INFORMATION, buf.as_mut_ptr().cast(), need, &mut need) == 0 {
            anyhow::bail!("GetFileSecurityW: {}", std::io::Error::last_os_error());
        }
        let mut s: *mut u16 = std::ptr::null_mut();
        if ConvertSecurityDescriptorToStringSecurityDescriptorW(
            buf.as_ptr().cast_mut().cast(),
            SDDL_REVISION_1,
            DACL_SECURITY_INFORMATION,
            &mut s,
            std::ptr::null_mut(),
        ) == 0
        {
            anyhow::bail!("ConvertSecurityDescriptorToString: {}", std::io::Error::last_os_error());
        }
        let n = (0..).take_while(|&i| *s.add(i) != 0).count();
        let out = String::from_utf16_lossy(std::slice::from_raw_parts(s, n));
        LocalFree(s as _);
        Ok(out)
    }
}

/// Descritor de segurança "só o usuário atual + SYSTEM" (`D:P…`, OI/CI em pastas)
/// alocado pelo sistema e liberado no `Drop`.
#[cfg(windows)]
struct OwnerOnlySd(windows_sys::Win32::Security::PSECURITY_DESCRIPTOR);

#[cfg(windows)]
impl OwnerOnlySd {
    fn new(dir: bool) -> Result<Self> {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
        let sid = current_user_sid()?;
        let inherit = if dir { "OICI" } else { "" };
        let sddl = format!("D:P(A;{inherit};FA;;;{sid})(A;{inherit};FA;;;SY)");
        let w: Vec<u16> = std::ffi::OsStr::new(&sddl).encode_wide().chain(Some(0)).collect();
        let mut sd: windows_sys::Win32::Security::PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        // SAFETY: string terminada em NUL viva durante a chamada; o descritor volta
        // alocado pelo sistema e é liberado no Drop.
        if unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(w.as_ptr(), SDDL_REVISION_1, &mut sd, std::ptr::null_mut()) } == 0 {
            anyhow::bail!("SDDL inválido: {}", std::io::Error::last_os_error());
        }
        Ok(Self(sd))
    }

    fn attributes(&self) -> windows_sys::Win32::Security::SECURITY_ATTRIBUTES {
        windows_sys::Win32::Security::SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<windows_sys::Win32::Security::SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: self.0,
            bInheritHandle: 0,
        }
    }
}

#[cfg(windows)]
impl Drop for OwnerOnlySd {
    fn drop(&mut self) {
        // SAFETY: descritor alocado por ConvertStringSecurityDescriptorToSecurityDescriptorW.
        unsafe { windows_sys::Win32::Foundation::LocalFree(self.0 as _) };
    }
}

#[cfg(windows)]
fn wide_path(path: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    path.as_os_str().encode_wide().chain(Some(0)).collect()
}

/// Pasta privada (v1.5): criada **já** com a ACL só do usuário + SYSTEM
/// (`CreateDirectoryW` com descritor), nunca existindo com a herdada — nem por
/// um instante, nem num processo que morre antes de restringir (o `--login`
/// antigo criava a pasta pelo `create_dir_all` e só restringia ao gravar).
/// Pasta que já existe é endurecida se preciso ([`harden_existing`]); link
/// simbólico/junção é recusado. As pastas-mãe ausentes são criadas normalmente.
#[cfg(windows)]
pub fn create_private_dir(path: &Path) -> Result<()> {
    use windows_sys::Win32::Foundation::ERROR_ALREADY_EXISTS;
    use windows_sys::Win32::Storage::FileSystem::CreateDirectoryW;
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() => anyhow::bail!("{} é um link: recusado", path.display()),
        Ok(m) if m.is_dir() => {
            harden_existing(path);
            return Ok(());
        }
        Ok(_) => anyhow::bail!("{} existe e não é pasta", path.display()),
        Err(_) => {}
    }
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    let sd = OwnerOnlySd::new(true)?;
    let sa = sd.attributes();
    let w = wide_path(path);
    // SAFETY: caminho terminado em NUL e atributos válidos durante a chamada.
    if unsafe { CreateDirectoryW(w.as_ptr(), &sa) } == 0 {
        let e = std::io::Error::last_os_error();
        // Outro processo criou no meio do caminho: endurece a que existe.
        if e.raw_os_error() == Some(ERROR_ALREADY_EXISTS as i32) && path.is_dir() {
            harden_existing(path);
            return Ok(());
        }
        anyhow::bail!("CreateDirectoryW: {e}");
    }
    Ok(())
}

/// Arquivo novo (falha se já existir, inclusive link) criado **já** com a ACL só
/// do usuário + SYSTEM (`CreateFileW` com descritor e `CREATE_NEW`).
#[cfg(windows)]
pub fn create_private_file(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::windows::io::FromRawHandle;
    use windows_sys::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{CreateFileW, CREATE_NEW, FILE_ATTRIBUTE_NORMAL};
    let sd = OwnerOnlySd::new(false).map_err(std::io::Error::other)?;
    let sa = sd.attributes();
    let w = wide_path(path);
    // SAFETY: caminho terminado em NUL e atributos válidos durante a chamada; o
    // handle devolvido passa a ser dono do `File`.
    let h = unsafe {
        CreateFileW(w.as_ptr(), GENERIC_READ | GENERIC_WRITE, 0, &sa, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, std::ptr::null_mut())
    };
    if h == INVALID_HANDLE_VALUE {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: handle de arquivo válido e exclusivo, recém-aberto.
    Ok(unsafe { std::fs::File::from_raw_handle(h as _) })
}

/// Grava um segredo (blob DPAPI) em `path` sem que o arquivo final exista com
/// a ACL herdada: temporário privado ao lado ([`create_private_file`]) → `rename`.
/// A pasta é criada/endurecida antes ([`create_private_dir`]).
pub fn write_private(path: &Path, data: &[u8]) -> Result<()> {
    use std::io::Write;
    if let Some(dir) = path.parent() {
        create_private_dir(dir)?;
    }
    let tmp = path.with_extension("tmp");
    // Sobra de uma gravação interrompida: o CREATE_NEW recusaria (e um arquivo
    // existente nunca receberia o descritor novo).
    let _ = std::fs::remove_file(&tmp);
    let result = (|| -> Result<()> {
        let mut f = create_private_file(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// Arquivo/pasta sensível criado por uma versão antiga (sem ACL restrita):
/// aplica a ACL na hora, sem pedir novo login. Retorna `true` se mudou algo.
#[cfg(windows)]
pub fn harden_existing(path: &Path) -> bool {
    if !path.exists() {
        return false;
    }
    match is_owner_only(path) {
        Ok(true) => false,
        Ok(false) | Err(_) => match set_owner_only_dacl(path) {
            Ok(()) => {
                tracing::info!("ACL restrita aplicada a {}", path.file_name().map_or_else(Default::default, |n| n.to_string_lossy()));
                true
            }
            Err(e) => {
                tracing::warn!("não foi possível restringir a ACL de {}: {e:#}", path.display());
                false
            }
        },
    }
}

#[cfg(not(windows))]
pub fn harden_existing(path: &Path) -> bool {
    restrict_permissions(path);
    false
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
pub fn protect_with(data: &[u8], _entropy: &[u8]) -> Result<Vec<u8>> {
    Ok(data.to_vec())
}

#[cfg(not(windows))]
pub fn unprotect_with(data: &[u8], _entropy: &[u8]) -> Result<Vec<u8>> {
    Ok(data.to_vec())
}

#[cfg(not(windows))]
pub fn create_private_dir(path: &Path) -> Result<()> {
    std::fs::create_dir_all(path)?;
    restrict_permissions(path);
    Ok(())
}

#[cfg(not(windows))]
pub fn create_private_file(path: &Path) -> std::io::Result<std::fs::File> {
    let f = std::fs::OpenOptions::new().read(true).write(true).create_new(true).open(path)?;
    restrict_permissions(path);
    Ok(f)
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

    /// session.dat de uma versão antiga (ACL herdada da pasta): detectado e
    /// endurecido na abertura; a 2ª passada não mexe mais (idempotente).
    #[test]
    fn harden_legacy_session_file() {
        let dir = std::env::temp_dir().join(format!("ytm-acl-legacy-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("session.dat");
        std::fs::write(&file, b"blob").unwrap();
        assert!(!super::is_owner_only(&file).unwrap(), "arquivo novo herda a ACL do %TEMP%");
        assert!(super::harden_existing(&file), "aplicou");
        assert!(super::is_owner_only(&file).unwrap());
        assert!(!super::harden_existing(&file), "já estava restrito");
        assert!(super::harden_existing(&dir) && super::is_owner_only(&dir).unwrap(), "pasta com OI/CI");
        assert_eq!(std::fs::read(&file).unwrap(), b"blob", "conteúdo intacto (sem novo login)");
        assert!(!super::harden_existing(&dir.join("nao-existe.dat")));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// v1.5: pasta e arquivo privados já nascem com a ACL só do usuário (sem
    /// nenhum `restrict_permissions` depois), dentro de uma pasta-mãe herdável.
    #[test]
    fn private_dir_and_file_are_owner_only_at_creation() {
        let base = std::env::temp_dir().join(format!("ytm-acl-new-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let dir = base.join("config");
        super::create_private_dir(&dir).unwrap();
        assert!(super::is_owner_only(&dir).unwrap(), "pasta nasce restrita");
        assert!(!super::is_owner_only(&base).unwrap(), "a mãe continua herdando do %TEMP%");
        let f = dir.join("x.tmp");
        drop(super::create_private_file(&f).unwrap());
        assert!(super::is_owner_only(&f).unwrap(), "arquivo nasce restrito");
        assert!(super::create_private_file(&f).is_err(), "CREATE_NEW: nunca reabre um existente");
        // Pasta que já existia com a ACL herdada: endurecida na hora.
        let old = base.join("antiga");
        std::fs::create_dir_all(&old).unwrap();
        assert!(!super::is_owner_only(&old).unwrap());
        super::create_private_dir(&old).unwrap();
        assert!(super::is_owner_only(&old).unwrap());
        // write_private: final restrito, sem sobra do temporário, conteúdo certo.
        let secret = old.join("session.dat");
        std::fs::write(old.join("session.tmp"), b"sobra").unwrap();
        super::write_private(&secret, b"blob").unwrap();
        assert!(super::is_owner_only(&secret).unwrap());
        assert_eq!(std::fs::read(&secret).unwrap(), b"blob");
        assert!(!old.join("session.tmp").exists());
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn sddl_comparison() {
        let sid = "S-1-5-21-1-2-3-1001";
        assert!(super::sddl_is_owner_only(&format!("D:P(A;;FA;;;{sid})(A;;FA;;;SY)"), sid, false));
        assert!(super::sddl_is_owner_only(&format!("D:PAI(A;;FA;;;SY)(A;;FA;;;{sid})"), sid, false));
        assert!(super::sddl_is_owner_only(&format!("D:P(A;OICI;FA;;;{sid})(A;OICI;FA;;;SY)"), sid, true));
        assert!(!super::sddl_is_owner_only(&format!("D:AI(A;;FA;;;{sid})(A;;FA;;;SY)"), sid, false), "sem P");
        assert!(!super::sddl_is_owner_only(&format!("D:P(A;;FA;;;{sid})(A;;FA;;;SY)(A;;FR;;;BU)"), sid, false));
        assert!(!super::sddl_is_owner_only(&format!("D:P(A;ID;FA;;;{sid})(A;;FA;;;SY)"), sid, false));
        assert!(!super::sddl_is_owner_only("O:BA", sid, false));
    }

    #[test]
    fn dpapi_entropy_separates_secrets() {
        let enc = super::protect_with(b"token", super::NIGHTBOT_ENTROPY).unwrap();
        assert_eq!(super::unprotect_with(&enc, super::NIGHTBOT_ENTROPY).unwrap(), b"token");
        assert!(super::unprotect(&enc).is_err(), "a entropia da sessão não abre o blob do Nightbot");
    }

    #[test]
    fn dpapi_roundtrip() {
        let secret = b"SAPISID=abc; SID=def";
        let enc = super::protect(secret).unwrap();
        assert_ne!(&enc[..], &secret[..]);
        assert_eq!(super::unprotect(&enc).unwrap(), secret);
    }
}
