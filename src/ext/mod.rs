//! Extensões desacopladas do núcleo.
//!
//! Uma extensão implementa [`Extension`] e recebe os [`PlayerEvent`]s numa
//! thread própria (nunca bloqueia UI nem áudio). Para criar uma nova (letras
//! sincronizadas, Discord RPC, scrobbling, equalizador por faixa...), basta
//! implementar o trait e registrá-la em [`spawn_host`] na inicialização da UI.

pub mod history;
pub mod now_playing;
pub mod obs;
pub mod obs_server;
pub mod playlist_file;

use tokio::sync::broadcast::{self, error::RecvError};

use crate::audio::controller::PlayerEvent;

pub trait Extension: Send + 'static {
    fn name(&self) -> &'static str;
    fn on_player_event(&mut self, event: &PlayerEvent);
}

/// Distribui os eventos do player para as extensões registradas.
pub fn spawn_host(mut rx: broadcast::Receiver<PlayerEvent>, mut extensions: Vec<Box<dyn Extension>>) {
    if extensions.is_empty() {
        return;
    }
    for ext in &extensions {
        tracing::info!("extensão ativa: {}", ext.name());
    }
    let spawned = std::thread::Builder::new().name("ytm-ext".into()).spawn(move || loop {
        match rx.blocking_recv() {
            Ok(ev) => {
                for ext in &mut extensions {
                    ext.on_player_event(&ev);
                }
            }
            Err(RecvError::Lagged(n)) => tracing::debug!("extensões perderam {n} eventos"),
            Err(RecvError::Closed) => break,
        }
    });
    if let Err(e) = spawned {
        tracing::warn!("extensões desativadas: {e}");
    }
}
