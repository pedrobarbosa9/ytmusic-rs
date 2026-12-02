//! Extensão embutida: grava metadados e histórico local de reprodução no SQLite
//! (base para modo offline/estatísticas futuras).

use std::sync::Arc;

use super::Extension;
use crate::audio::controller::PlayerEvent;
use crate::cache::store::Store;

pub struct LocalHistory {
    store: Arc<Store>,
}

impl LocalHistory {
    pub fn new(store: Arc<Store>) -> Self {
        Self { store }
    }
}

impl Extension for LocalHistory {
    fn name(&self) -> &'static str {
        "histórico local"
    }

    fn on_player_event(&mut self, event: &PlayerEvent) {
        if let PlayerEvent::TrackChanged(t) = event {
            // v1.6: arquivos do PC ficam fora (as Estatísticas tocariam um id que não existe).
            if !t.is_local() {
                self.store.record_play(t);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::Track;

    #[test]
    fn records_plays() {
        let store = Arc::new(Store::in_memory(1).unwrap());
        let mut ext = LocalHistory::new(store.clone());
        let t = Track { video_id: "dQw4w9WgXcQ".into(), title: "t".into(), artist: "a".into(), ..Default::default() };
        ext.on_player_event(&PlayerEvent::TrackChanged(Box::new(t)));
        ext.on_player_event(&PlayerEvent::Stopped);
        assert_eq!(store.play_count(), 1);
        let local = Track { video_id: "local:0011223344556677".into(), local_path: Some("C:\\a.mp3".into()), ..Default::default() };
        ext.on_player_event(&PlayerEvent::TrackChanged(Box::new(local)));
        assert_eq!(store.play_count(), 1, "arquivo do PC não entra no histórico local");
    }
}
