//! "Impedir a suspensão durante a reprodução" (v1.5): enquanto o áudio toca de
//! verdade, `SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED)` diz ao
//! Windows que o sistema está em uso (a tela ainda pode apagar: nada de
//! `ES_DISPLAY_REQUIRED`). Pausar, parar, desligar a opção ou fechar o app
//! devolve `ES_CONTINUOUS` sozinho, liberando a suspensão.
//!
//! O pedido vale para a thread que chamou e some com ela: quem chama é sempre a
//! thread `ytm-os` (viva o processo inteiro), a cada sincronização (≤ 1 s depois
//! da mudança de estado) e só quando o desejado muda.

use crate::audio::PlaybackState;

/// O sistema deve ficar acordado? Só tocando (ou carregando a próxima faixa no
/// meio da reprodução) e com a opção ligada; pausado/parado nunca.
pub fn wanted(enabled: bool, state: PlaybackState) -> bool {
    enabled && matches!(state, PlaybackState::Playing | PlaybackState::Buffering | PlaybackState::Loading)
}

/// Aplica o pedido ao SO só quando muda (`apply` = `SetThreadExecutionState`;
/// trocado nos testes).
pub struct KeepAwake<F: FnMut(bool) = fn(bool)> {
    active: bool,
    apply: F,
}

impl KeepAwake {
    pub fn new() -> Self {
        Self { active: false, apply: set_system_required }
    }
}

impl Default for KeepAwake {
    fn default() -> Self {
        Self::new()
    }
}

impl<F: FnMut(bool)> KeepAwake<F> {
    #[cfg(test)]
    fn with(apply: F) -> Self {
        Self { active: false, apply }
    }

    pub fn update(&mut self, enabled: bool, state: PlaybackState) {
        let want = wanted(enabled, state);
        if want != self.active {
            self.active = want;
            (self.apply)(want);
        }
    }

    #[cfg(test)]
    pub fn is_active(&self) -> bool {
        self.active
    }
}

impl<F: FnMut(bool)> Drop for KeepAwake<F> {
    fn drop(&mut self) {
        if self.active {
            (self.apply)(false);
        }
    }
}

fn set_system_required(on: bool) {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Power::{SetThreadExecutionState, ES_CONTINUOUS, ES_SYSTEM_REQUIRED};
        let flags = if on { ES_CONTINUOUS | ES_SYSTEM_REQUIRED } else { ES_CONTINUOUS };
        // SAFETY: chamada sem ponteiros; vale para a thread atual.
        if unsafe { SetThreadExecutionState(flags) } == 0 {
            tracing::warn!("SetThreadExecutionState recusado");
        } else {
            tracing::debug!("impedir suspensão: {}", if on { "ligado" } else { "liberado" });
        }
    }
    #[cfg(not(windows))]
    let _ = on;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[test]
    fn keep_awake_only_while_playing_and_releases_immediately() {
        let calls = RefCell::new(Vec::new());
        {
            let mut k = KeepAwake::with(|on| calls.borrow_mut().push(on));
            k.update(true, PlaybackState::Stopped);
            k.update(true, PlaybackState::Playing);
            k.update(true, PlaybackState::Buffering);
            k.update(true, PlaybackState::Playing);
            assert!(k.is_active());
            k.update(true, PlaybackState::Paused);
            assert!(!k.is_active(), "pausar libera na hora");
            k.update(true, PlaybackState::Loading);
            k.update(false, PlaybackState::Playing);
            assert!(!k.is_active(), "opção desligada libera");
            k.update(true, PlaybackState::Playing);
        }
        // Liga, libera (pausa), liga (carregando), libera (opção), liga e libera ao sair.
        assert_eq!(*calls.borrow(), [true, false, true, false, true, false], "só chama o SO quando muda");
        assert!(!wanted(false, PlaybackState::Playing));
        assert!(!wanted(true, PlaybackState::Stopped));
    }

    /// Chamada real ao Windows (liga e desliga nesta thread).
    #[test]
    #[cfg(windows)]
    fn keep_awake_real_call_succeeds() {
        let mut k = KeepAwake::new();
        k.update(true, PlaybackState::Playing);
        assert!(k.is_active());
        k.update(true, PlaybackState::Stopped);
        assert!(!k.is_active());
    }
}
