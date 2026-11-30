//! Navegador padrão do Windows (v1.3.3).
//!
//! Todas as páginas externas do app (apps do Nightbot, releases, Node.js,
//! playlist no YouTube Music) saem por [`open`]: URL validada pela allowlist
//! [`crate::util::validate::is_allowed_browser_url`] e aberta com
//! `ShellExecuteW("open", url)`, sem shell. Até a v1.3.2 a UI usava
//! `ctx.open_url`, que o eframe ignora em silêncio sem o recurso `links`
//! ("Criar app no Nightbot" não fazia nada); aqui o erro volta para a UI.
//!
//! Nos testes, [`open`] não abre nada: registra a URL numa lista por thread
//! ([`test_double`]) e pode simular falha.

use anyhow::{bail, Result};

/// Abre uma página oficial no navegador padrão. Erro = URL fora da allowlist
/// ou o Windows recusou (sem navegador associado, política etc.).
pub fn open(url: &str) -> Result<()> {
    if !crate::util::validate::is_allowed_browser_url(url) {
        bail!("endereço não permitido para abrir no navegador");
    }
    launch(url)
}

#[cfg(not(test))]
fn launch(url: &str) -> Result<()> {
    shell_open(url)
}

#[cfg(test)]
fn launch(url: &str) -> Result<()> {
    test_double::launch(url)
}

/// `ShellExecuteW("open", url)`. Quem chama já validou a URL (allowlist).
pub(crate) fn shell_open(url: &str) -> Result<()> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::Shell::ShellExecuteW;
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
        let wide = |s: &str| s.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
        let (verb, target) = (wide("open"), wide(url));
        // SAFETY: strings UTF-16 terminadas em zero que vivem até o fim da chamada.
        let r = unsafe { ShellExecuteW(std::ptr::null_mut(), verb.as_ptr(), target.as_ptr(), std::ptr::null(), std::ptr::null(), SW_SHOWNORMAL) };
        if r as isize <= 32 {
            bail!("o Windows não abriu o navegador padrão (código {})", r as isize);
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = url;
        bail!("abrir o navegador só é suportado no Windows")
    }
}

/// Dublê dos testes: nada abre de verdade; cada thread (cada `Harness`) tem sua lista.
#[cfg(test)]
pub mod test_double {
    use std::cell::RefCell;

    thread_local! {
        static OPENED: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
        static FAIL: RefCell<bool> = const { RefCell::new(false) };
    }

    pub(super) fn launch(url: &str) -> anyhow::Result<()> {
        if FAIL.with(|f| *f.borrow()) {
            anyhow::bail!("o Windows não abriu o navegador padrão (código 31)");
        }
        OPENED.with(|o| o.borrow_mut().push(url.to_owned()));
        Ok(())
    }

    /// URLs "abertas" nesta thread (e limpa a lista).
    pub fn take() -> Vec<String> {
        OPENED.with(|o| std::mem::take(&mut *o.borrow_mut()))
    }

    /// Faz o próximo [`super::open`] desta thread falhar como o `ShellExecuteW`.
    pub fn set_fail(fail: bool) {
        FAIL.with(|f| *f.borrow_mut() = fail);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_validates_before_launching() {
        test_double::take();
        assert!(open(crate::nightbot::APPS_URL).is_ok());
        assert_eq!(test_double::take(), [crate::nightbot::APPS_URL]);
        for bad in ["http://nightbot.tv/settings/connections", "file:///C:/Windows/System32/calc.exe", "calc.exe", "https://evil.com/"] {
            assert!(open(bad).is_err(), "{bad}");
        }
        assert!(test_double::take().is_empty(), "URL recusada nunca chega ao ShellExecuteW");
        test_double::set_fail(true);
        let e = open(crate::nightbot::APPS_URL).unwrap_err().to_string();
        test_double::set_fail(false);
        assert!(e.contains("navegador"), "{e}");
    }
}
