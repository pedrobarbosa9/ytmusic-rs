//! v1.6: modo claro/escuro do Windows ("Escolha o modo do app" em
//! Personalização › Cores), lido do Registro para "Seguir tema do Windows".
//!
//! `HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize\AppsUseLightTheme`
//! (DWORD: 1 = claro, 0 = escuro). A thread `ytm-os` consulta a cada 2 s (uma
//! leitura de Registro, também com a janela na bandeja) e avisa a UI só quando
//! muda; a UI aplica no próximo frame visível.

/// `Some(true)` = apps no modo claro; `None` = valor ausente/ilegível (Windows
/// antigo ou política): quem chama mantém o tema escolhido.
#[cfg(windows)]
pub fn system_prefers_light() -> Option<bool> {
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
    let key: Vec<u16> = "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize\0".encode_utf16().collect();
    let name: Vec<u16> = "AppsUseLightTheme\0".encode_utf16().collect();
    let mut data: u32 = 0;
    let mut size = std::mem::size_of::<u32>() as u32;
    // SAFETY: chave e nome são UTF-16 terminados em zero que vivem até o fim da
    // chamada; `data`/`size` apontam para um u32 local e o tamanho dele, e
    // `RRF_RT_REG_DWORD` garante que só um DWORD é escrito.
    let rc = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            (&mut data as *mut u32).cast(),
            &mut size,
        )
    };
    (rc == 0).then_some(data != 0)
}

#[cfg(not(windows))]
pub fn system_prefers_light() -> Option<bool> {
    None
}

#[cfg(test)]
mod tests {
    /// Lê o valor real sem pânico (o resultado depende da máquina).
    #[test]
    fn v16_system_theme_reads_without_panicking() {
        // Instalação nova pode não ter o valor ainda (padrão do Windows: claro).
        let v = super::system_prefers_light();
        println!("modo do Windows: {v:?}");
        assert_eq!(v, super::system_prefers_light(), "leitura estável");
    }
}
