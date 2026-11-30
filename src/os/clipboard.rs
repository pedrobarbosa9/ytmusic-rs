//! Área de transferência do Windows (texto), para os botões "Colar" (v1.3.3).
//!
//! O Ctrl+C/X/V dos campos é do próprio eframe (recurso `clipboard` = arboard);
//! este módulo usa o mesmo arboard para ler o texto sob demanda. Nos testes,
//! [`get_text`] lê de um dublê por thread ([`test_double`]); o teste real com a
//! área de transferência do Windows é `v133_live_windows_clipboard` (`--ignored`).

use anyhow::Result;

/// Texto atual da área de transferência (copiado em qualquer programa).
pub fn get_text() -> Result<String> {
    #[cfg(test)]
    return test_double::get();
    #[cfg(not(test))]
    system_get_text()
}

/// Lê direto do Windows (CF_UNICODETEXT via arboard, com novas tentativas se
/// outro programa estiver segurando a área de transferência).
#[cfg_attr(test, allow(dead_code))]
pub fn system_get_text() -> Result<String> {
    #[cfg(windows)]
    {
        let mut cb = arboard::Clipboard::new().map_err(friendly)?;
        cb.get_text().map_err(friendly)
    }
    #[cfg(not(windows))]
    anyhow::bail!("área de transferência só é suportada no Windows")
}

#[cfg(windows)]
fn friendly(e: arboard::Error) -> anyhow::Error {
    match e {
        arboard::Error::ContentNotAvailable => anyhow::anyhow!("a área de transferência não tem texto"),
        arboard::Error::ClipboardOccupied => anyhow::anyhow!("a área de transferência está em uso por outro programa; tente de novo"),
        _ => anyhow::anyhow!("não foi possível ler a área de transferência"),
    }
}

/// Dublê dos testes: o texto "copiado" desta thread (`None` = sem texto).
#[cfg(test)]
pub mod test_double {
    use std::cell::RefCell;

    thread_local! {
        static TEXT: RefCell<Option<String>> = const { RefCell::new(None) };
    }

    pub fn set(text: Option<&str>) {
        TEXT.with(|t| *t.borrow_mut() = text.map(str::to_owned));
    }

    pub(super) fn get() -> anyhow::Result<String> {
        match TEXT.with(|t| t.borrow().clone()) {
            Some(s) => Ok(s),
            None => anyhow::bail!("a área de transferência não tem texto"),
        }
    }
}
