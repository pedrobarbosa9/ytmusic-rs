//! Extensão embutida: grava metadados e histórico local de reprodução no SQLite
//! (base para modo offline/estatísticas futuras).

use std::sync::Arc;

use super::Extension;
use crate::audio::controller::PlayerEvent;
use crate::cache::store::Store;

pub struct LocalHistory {
    store: Arc<Store>,
    /// Última faixa registrada.
    last: Option<String>,
}

impl LocalHistory {
    pub fn new(store: Arc<Store>) -> Self {
        Self { store, last: None }
    }
}

impl Extension for LocalHistory {
    fn name(&self) -> &'static str {
        "histórico local"
    }

    fn on_player_event(&mut self, event: &PlayerEvent) {
        if let PlayerEvent::TrackChanged(t) = event {
            // v1.6: arquivos do PC ficam fora (as Estatísticas tocariam um id que não existe).
            // v2.1.4: Música ↔ Vídeo é a mesma reprodução: conta uma vez só.
            let switched = t.counterpart.as_ref().is_some_and(|c| Some(&c.track.video_id) == self.last.as_ref());
            if !t.is_local() && !switched {
                self.store.record_play(t);
            }
            self.last = Some(t.video_id.clone());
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

    /// v2.1.4: a música que vira o clipe dela (e volta) é uma reprodução só; tocar de novo, outra.
    #[test]
    fn v214_switching_to_the_clip_is_one_play() {
        use crate::models::Counterpart;
        let store = Arc::new(Store::in_memory(1).unwrap());
        let mut ext = LocalHistory::new(store.clone());
        let t = |id: &str, is_video| Track { video_id: id.into(), title: "t".into(), artist: "a".into(), is_video, ..Default::default() };
        let song = Track { counterpart: Some(Box::new(Counterpart { track: t("cccccccccc1", true), segments: Vec::new() })), ..t("ssssssssss1", false) };
        let clip = song.swapped().unwrap();
        for (track, plays) in [(&song, 1), (&clip, 1), (&song, 1), (&t("ooooooooo01", false), 2), (&song, 3)] {
            ext.on_player_event(&PlayerEvent::TrackChanged(Box::new(track.clone())));
            assert_eq!(store.play_count(), plays, "{}", track.video_id);
        }
    }
}
