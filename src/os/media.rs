//! Windows SMTC (System Media Transport Controls) via `souvlaki`: overlay de
//! mídia/volume do Windows e teclas físicas (Play/Pause, Próxima, Anterior,
//! Stop), com título, artista, álbum, duração, posição e capa.

use std::ffi::c_void;
use std::time::Duration;

use anyhow::anyhow;
use souvlaki::{MediaControlEvent, MediaControls, MediaMetadata, MediaPlayback, MediaPosition, PlatformConfig, SeekDirection};

use super::{OsCmd, OsHandle};
use crate::audio::PlaybackState;
use crate::models::Track;
use crate::util::validate::is_allowed_image_url;

/// Pulo das teclas "avançar/retroceder" sem quantidade definida.
const SEEK_STEP_MS: i64 = 10_000;

pub struct Smtc {
    controls: MediaControls,
}

/// Evento do SMTC → comando do app (`None` = ignorado).
pub fn map_event(e: MediaControlEvent) -> Option<OsCmd> {
    Some(match e {
        MediaControlEvent::Play => OsCmd::Play,
        MediaControlEvent::Pause => OsCmd::Pause,
        MediaControlEvent::Toggle => OsCmd::TogglePause,
        MediaControlEvent::Next => OsCmd::Next,
        MediaControlEvent::Previous => OsCmd::Prev,
        MediaControlEvent::Stop => OsCmd::Stop,
        MediaControlEvent::Seek(SeekDirection::Forward) => OsCmd::SeekBy(SEEK_STEP_MS),
        MediaControlEvent::Seek(SeekDirection::Backward) => OsCmd::SeekBy(-SEEK_STEP_MS),
        MediaControlEvent::SeekBy(dir, d) => {
            let ms = d.as_millis().min(i64::MAX as u128) as i64;
            OsCmd::SeekBy(if dir == SeekDirection::Forward { ms } else { -ms })
        }
        MediaControlEvent::SetPosition(MediaPosition(pos)) => OsCmd::SeekTo(pos),
        MediaControlEvent::Raise => OsCmd::ShowWindow,
        _ => return None,
    })
}

impl Smtc {
    pub fn new(hwnd: isize, os: OsHandle) -> anyhow::Result<Self> {
        let config = PlatformConfig { display_name: "YT Music", dbus_name: "ytmusic_rs", hwnd: Some(hwnd as *mut c_void) };
        let mut controls = MediaControls::new(config).map_err(|e| anyhow!("SMTC: {e:?}"))?;
        controls
            .attach(move |e| {
                if let Some(cmd) = map_event(e) {
                    os.send(cmd);
                }
            })
            .map_err(|e| anyhow!("SMTC attach: {e:?}"))?;
        controls.set_playback(MediaPlayback::Stopped).map_err(|e| anyhow!("SMTC: {e:?}"))?;
        tracing::info!("SMTC ativo (teclas de mídia e overlay do Windows)");
        Ok(Self { controls })
    }

    pub fn set_track(&mut self, track: Option<&Track>, duration: Option<Duration>) {
        let Some(t) = track else {
            let _ = self.controls.set_playback(MediaPlayback::Stopped);
            return;
        };
        // A capa vem do mesmo CDN que o app já usa (lh3/i.ytimg); o SMTC a baixa.
        let cover = t.thumbnail.as_deref().filter(|u| is_allowed_image_url(u)).map(|u| crate::models::sized_thumb(u, 300));
        let meta = MediaMetadata {
            title: Some(&t.title),
            artist: Some(&t.artist),
            album: t.album.as_deref(),
            cover_url: cover.as_deref(),
            duration,
        };
        if let Err(e) = self.controls.set_metadata(meta) {
            tracing::debug!("SMTC metadados: {e:?}");
        }
    }

    pub fn set_state(&mut self, state: PlaybackState, position: Duration) {
        let progress = Some(MediaPosition(position));
        let playback = match state {
            PlaybackState::Playing | PlaybackState::Buffering | PlaybackState::Loading => MediaPlayback::Playing { progress },
            PlaybackState::Paused => MediaPlayback::Paused { progress },
            PlaybackState::Stopped => MediaPlayback::Stopped,
        };
        if let Err(e) = self.controls.set_playback(playback) {
            tracing::debug!("SMTC estado: {e:?}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_keys_map_to_player_commands() {
        assert_eq!(map_event(MediaControlEvent::Toggle), Some(OsCmd::TogglePause));
        assert_eq!(map_event(MediaControlEvent::Next), Some(OsCmd::Next));
        assert_eq!(map_event(MediaControlEvent::Previous), Some(OsCmd::Prev));
        assert_eq!(map_event(MediaControlEvent::Stop), Some(OsCmd::Stop));
        assert_eq!(map_event(MediaControlEvent::Seek(SeekDirection::Backward)), Some(OsCmd::SeekBy(-10_000)));
        assert_eq!(
            map_event(MediaControlEvent::SeekBy(SeekDirection::Forward, Duration::from_secs(5))),
            Some(OsCmd::SeekBy(5_000))
        );
        assert_eq!(
            map_event(MediaControlEvent::SetPosition(MediaPosition(Duration::from_secs(42)))),
            Some(OsCmd::SeekTo(Duration::from_secs(42)))
        );
        assert_eq!(map_event(MediaControlEvent::SetVolume(0.5)), None);
    }
}
