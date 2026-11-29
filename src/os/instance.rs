//! Instância única por pasta de dados.
//!
//! Duas instâncias com os mesmos dados brigariam pela bandeja, pelos atalhos
//! globais e pelo SMTC, e a segunda apagaria ao iniciar os arquivos temporários
//! de áudio que a primeira está tocando. A segunda abertura só sinaliza um
//! evento nomeado; a thread `ytm-os` da primeira mostra a janela (≤ 1 s).
//!
//! Os nomes levam um hash da pasta de cache: `YTMUSIC_DATA_DIR` diferente
//! (testes, modo portátil) = instância independente.

use std::sync::OnceLock;

/// Evento "mostre a janela" da instância principal (handle Win32 como `isize`).
static SHOW_EVENT: OnceLock<isize> = OnceLock::new();

pub enum Instance {
    /// Esta é a instância principal (o mutex fica aberto até o processo sair).
    First,
    /// Já havia outra: ela foi avisada para aparecer.
    AlreadyRunning,
}

fn names() -> (Vec<u16>, Vec<u16>) {
    use sha1::{Digest, Sha1};
    let dir = crate::cache::paths::cache_dir();
    let key = dir.to_string_lossy().to_lowercase();
    let hash: String = Sha1::digest(key.as_bytes()).iter().take(8).map(|b| format!("{b:02x}")).collect();
    let wide = |s: String| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
    (wide(format!("Local\\ytmusic-rs-{hash}")), wide(format!("Local\\ytmusic-rs-show-{hash}")))
}

#[cfg(windows)]
pub fn acquire() -> Instance {
    use windows_sys::Win32::Foundation::{GetLastError, SetLastError, ERROR_ALREADY_EXISTS};
    use windows_sys::Win32::System::Threading::{CreateEventW, CreateMutexW, OpenEventW, SetEvent, EVENT_MODIFY_STATE};

    let (mutex_name, event_name) = names();
    // SAFETY: nomes terminados em NUL vivos durante as chamadas. Os handles da
    // instância principal ficam abertos de propósito até o fim do processo
    // (o sistema os fecha ao sair, inclusive em queda).
    unsafe {
        SetLastError(0);
        let mutex = CreateMutexW(std::ptr::null(), 0, mutex_name.as_ptr());
        if mutex.is_null() {
            // Sem objeto nomeado (sessão restrita): segue sem a proteção.
            tracing::warn!("instância única indisponível: {}", std::io::Error::last_os_error());
            return Instance::First;
        }
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let ev = OpenEventW(EVENT_MODIFY_STATE, 0, event_name.as_ptr());
            if !ev.is_null() {
                SetEvent(ev);
            }
            return Instance::AlreadyRunning;
        }
        // Auto-reset, começa desligado.
        let ev = CreateEventW(std::ptr::null(), 0, 0, event_name.as_ptr());
        if !ev.is_null() {
            let _ = SHOW_EVENT.set(ev as isize);
        }
        Instance::First
    }
}

#[cfg(not(windows))]
pub fn acquire() -> Instance {
    let _ = names();
    Instance::First
}

/// Outra abertura pediu para mostrar a janela desde a última consulta?
pub fn show_requested() -> bool {
    #[cfg(windows)]
    if let Some(&h) = SHOW_EVENT.get() {
        use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
        use windows_sys::Win32::System::Threading::WaitForSingleObject;
        // SAFETY: handle de evento válido enquanto o processo existir (nunca fechado).
        return unsafe { WaitForSingleObject(h as _, 0) } == WAIT_OBJECT_0;
    }
    false
}
