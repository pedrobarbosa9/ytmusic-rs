//! Discord Rich Presence (opcional, desligado por padrão): "Ouvindo" com
//! música, artista, capa e barra de tempo. A IPC (pipe nomeado) é bloqueante,
//! então roda numa thread própria que só existe enquanto a opção está ligada.
//!
//! Sai do processo: título, artista, álbum, URL da capa (CDN do YouTube) e os
//! instantes de início/fim — só para o cliente local do Discord.

use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::audio::PlaybackState;
use crate::models::Track;
use crate::util::validate::is_allowed_image_url;

/// Atividade a publicar (`None` = limpar).
#[derive(Debug, Clone, PartialEq)]
pub struct Activity {
    pub title: String,
    pub artist: String,
    pub album: Option<String>,
    pub cover: Option<String>,
    pub link: String,
    /// (início, fim) em segundos Unix: o Discord desenha a barra de tempo.
    pub span: Option<(i64, i64)>,
    pub paused: bool,
}

enum Msg {
    Set(Option<Activity>),
    Stop,
}

#[derive(Default)]
pub struct Presence {
    tx: Option<Sender<Msg>>,
    app_id: String,
}

/// Application ID do ytmusic-rs embutido no build (variável `YTMUSIC_DISCORD_APP_ID`
/// em tempo de compilação): o Rich Presence funciona sem o usuário criar um app.
pub const DEFAULT_APP_ID: Option<&str> = option_env!("YTMUSIC_DISCORD_APP_ID");

/// ID efetivo: o do usuário (se preenchido) ou o embutido.
pub fn effective_app_id(custom: &str) -> String {
    let custom = custom.trim();
    if custom.is_empty() {
        DEFAULT_APP_ID.filter(|d| valid_app_id(d)).unwrap_or_default().to_owned()
    } else {
        custom.to_owned()
    }
}

/// Application IDs do Discord são snowflakes numéricos.
pub fn valid_app_id(id: &str) -> bool {
    (17..=20).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_digit())
}

/// Monta a atividade a partir do estado do player.
pub fn activity(track: Option<&Track>, state: PlaybackState, position: Duration, duration: Option<Duration>, now_unix: i64) -> Option<Activity> {
    let t = track?;
    if state == PlaybackState::Stopped {
        return None;
    }
    let paused = state == PlaybackState::Paused;
    let span = match (paused, duration) {
        (false, Some(d)) if d > position => {
            let start = now_unix - position.as_secs() as i64;
            Some((start, start + d.as_secs() as i64))
        }
        _ => None,
    };
    Some(Activity {
        title: t.title.clone(),
        artist: t.artist.clone(),
        album: t.album.clone(),
        cover: t.thumbnail.as_deref().filter(|u| is_allowed_image_url(u)).map(|u| crate::models::sized_thumb(u, 300)),
        link: t.link(),
        span,
        paused,
    })
}

impl Presence {
    /// Liga/desliga (e troca o Application ID). Desligado = nenhuma thread.
    pub fn configure(&mut self, enabled: bool, app_id: &str) {
        let want = enabled && valid_app_id(app_id);
        if want && self.tx.is_some() && self.app_id == app_id {
            return;
        }
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(Msg::Stop);
        }
        if !want {
            if enabled {
                tracing::warn!("Discord: Application ID inválido; Rich Presence desligado");
            }
            return;
        }
        let (tx, rx) = channel::<Msg>();
        let id = app_id.to_owned();
        let spawned = std::thread::Builder::new().name("ytm-discord".into()).spawn(move || run(&id, rx));
        match spawned {
            Ok(_) => {
                self.tx = Some(tx);
                self.app_id = app_id.to_owned();
            }
            Err(e) => tracing::warn!("Discord: thread não iniciou: {e}"),
        }
    }

    pub fn update(&self, track: Option<&Track>, state: PlaybackState, position: Duration, duration: Option<Duration>) {
        let Some(tx) = &self.tx else { return };
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
        let _ = tx.send(Msg::Set(activity(track, state, position, duration, now)));
    }
}

fn run(app_id: &str, rx: std::sync::mpsc::Receiver<Msg>) {
    use discord_rich_presence::activity as dact;
    use discord_rich_presence::{DiscordIpc, DiscordIpcClient};

    let mut client = DiscordIpcClient::new(app_id);
    let mut connected = false;
    let mut pending: Option<Option<Activity>> = None;
    loop {
        // Sem Discord aberto: tenta de novo a cada 15 s (só se houver o que publicar).
        let msg = match rx.recv_timeout(Duration::from_secs(15)) {
            Ok(m) => Some(m),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => break,
        };
        match msg {
            Some(Msg::Stop) => break,
            Some(Msg::Set(a)) => pending = Some(a),
            None => {}
        }
        let Some(act) = pending.clone() else { continue };
        if !connected {
            connected = client.connect().is_ok();
            if !connected {
                continue;
            }
            tracing::info!("Discord Rich Presence conectado");
        }
        let res = match &act {
            None => client.clear_activity(),
            Some(a) => {
                let state = if a.paused { format!("⏸ {}", a.artist) } else { a.artist.clone() };
                let mut assets = dact::Assets::new();
                if let Some(c) = &a.cover {
                    assets = assets.large_image(c.as_str());
                }
                if let Some(al) = &a.album {
                    assets = assets.large_text(al.as_str());
                }
                let mut payload =
                    dact::Activity::new().activity_type(dact::ActivityType::Listening).details(a.title.as_str()).state(state).assets(assets);
                // Arquivo do PC (v1.6) não tem link.
                if !a.link.is_empty() {
                    payload = payload.details_url(a.link.as_str());
                }
                if let Some((start, end)) = a.span {
                    payload = payload.timestamps(dact::Timestamps::new().start(start).end(end));
                }
                client.set_activity(payload)
            }
        };
        match res {
            Ok(()) => pending = None,
            Err(e) => {
                tracing::debug!("Discord: {e}");
                let _ = client.close();
                connected = false;
            }
        }
    }
    if connected {
        let _ = client.clear_activity();
        let _ = client.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_id_must_be_a_snowflake() {
        assert!(valid_app_id("1234567890123456789"));
        assert!(!valid_app_id(""));
        assert!(!valid_app_id("abc"));
        assert!(!valid_app_id("12345678901234567890123"));
    }

    #[test]
    fn activity_time_bar_and_pause() {
        let t = Track {
            video_id: "dQw4w9WgXcQ".into(),
            title: "Música".into(),
            artist: "Artista".into(),
            thumbnail: Some("https://evil.example/x.jpg".into()),
            ..Default::default()
        };
        let s = Duration::from_secs;
        let a = activity(Some(&t), PlaybackState::Playing, s(30), Some(s(200)), 1_000).unwrap();
        assert_eq!(a.span, Some((970, 1170)), "início = agora - posição; fim = início + duração");
        assert_eq!(a.cover, None, "capa fora dos CDNs permitidos não sai");
        assert_eq!(a.link, "https://music.youtube.com/watch?v=dQw4w9WgXcQ");
        let p = activity(Some(&t), PlaybackState::Paused, s(30), Some(s(200)), 1_000).unwrap();
        assert!(p.paused && p.span.is_none(), "pausado: sem barra");
        assert!(activity(Some(&t), PlaybackState::Stopped, s(0), None, 0).is_none());
        assert!(activity(None, PlaybackState::Playing, s(0), None, 0).is_none());
    }
}
