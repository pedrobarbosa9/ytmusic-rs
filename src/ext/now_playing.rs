//! Extensão embutida: grava a faixa atual em `%APPDATA%\ytmusic-rs\now_playing.txt`
//! ("Música - Artista (Pedido por @usuario)") para overlays (OBS "Texto de arquivo").
//! Ligada/desligada em runtime pelas Configurações (`now_playing_file`).

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use super::Extension;
use crate::audio::controller::PlayerEvent;

pub const FILE_NAME: &str = "now_playing.txt";

pub struct NowPlayingFile {
    enabled: Arc<AtomicBool>,
    path: PathBuf,
}

impl NowPlayingFile {
    pub fn new(enabled: Arc<AtomicBool>, path: PathBuf) -> Self {
        Self { enabled, path }
    }

    /// Caminho padrão (pasta de configuração do app).
    pub fn default_path() -> PathBuf {
        crate::cache::paths::config_dir().join(FILE_NAME)
    }
}

/// Grava de forma atômica (o OBS nunca lê meio arquivo); se o leitor segura o
/// arquivo e o rename falha, escreve direto.
pub fn write_atomic(path: &std::path::Path, text: &str) {
    let tmp = path.with_extension("txt.tmp");
    let ok = std::fs::write(&tmp, text.as_bytes()).is_ok() && std::fs::rename(&tmp, path).is_ok();
    if !ok {
        let _ = std::fs::remove_file(&tmp);
        if let Err(e) = std::fs::write(path, text.as_bytes()) {
            tracing::debug!("now_playing.txt: {e}");
        }
    }
}

impl Extension for NowPlayingFile {
    fn name(&self) -> &'static str {
        "now_playing.txt"
    }

    fn on_player_event(&mut self, event: &PlayerEvent) {
        if !self.enabled.load(Ordering::Relaxed) {
            return;
        }
        match event {
            PlayerEvent::TrackChanged(t) => write_atomic(&self.path, &t.now_playing_line()),
            PlayerEvent::Stopped => write_atomic(&self.path, ""),
            PlayerEvent::Finished(_) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{RequestSource, SongRequest, Track};

    #[test]
    fn writes_current_track_with_requester() {
        let dir = std::env::temp_dir().join(format!("ytm-np-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE_NAME);
        let on = Arc::new(AtomicBool::new(false));
        let mut ext = NowPlayingFile::new(on.clone(), path.clone());
        let mut t = Track { video_id: "dQw4w9WgXcQ".into(), title: "Música".into(), artist: "Artista".into(), ..Default::default() };
        ext.on_player_event(&PlayerEvent::TrackChanged(Box::new(t.clone())));
        assert!(!path.exists(), "desligado não grava");
        on.store(true, Ordering::Relaxed);
        ext.on_player_event(&PlayerEvent::TrackChanged(Box::new(t.clone())));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "Música - Artista");
        t.request = Some(SongRequest { id: "x".into(), user: Some("fulano".into()), source: RequestSource::Queue });
        ext.on_player_event(&PlayerEvent::TrackChanged(Box::new(t)));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "Música - Artista (Pedido por @fulano)");
        ext.on_player_event(&PlayerEvent::Stopped);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "");
        assert!(!dir.join("now_playing.txt.tmp").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
