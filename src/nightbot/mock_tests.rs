//! Modo Nightbot de ponta a ponta contra um servidor HTTP local que imita a API
//! v1 (fila com `_currentSong`, skip, delete, playlist, OAuth com renovação).

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tokio::sync::broadcast;

use super::api::{ClientCreds, NightbotApi};
use super::sync::{NbCmd, NightbotHandle};
use super::token::NightbotAuth;
use crate::audio::controller::PlayerEvent;
use crate::cache::url_cache::now_unix;
use crate::models::{NightbotFallback, RequestSource, Settings, Track};

#[derive(Default)]
struct Mock {
    current: Option<Value>,
    queue: Vec<Value>,
    playlist: Vec<Value>,
    /// "MÉTODO caminho" de cada pedido.
    log: Vec<String>,
    valid_token: String,
    /// Próximas respostas forçadas para a fila (500/429...).
    fail_queue: Vec<u16>,
    /// Corpos recebidos em /oauth2/token.
    token_bodies: Vec<String>,
}

fn item(id: &str, video: &str, user: Option<&str>) -> Value {
    let mut v = json!({"_id": id, "track": {"providerId": video, "provider": "youtube", "duration": 200, "title": format!("Faixa {id}"), "artist": "Artista"}});
    if let Some(u) = user {
        v["user"] = json!({"name": u.to_lowercase(), "displayName": u, "provider": "twitch", "providerId": "1"});
    }
    v
}

fn serve(state: Arc<Mutex<Mock>>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let state = state.clone();
            std::thread::spawn(move || {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                if reader.read_line(&mut line).is_err() {
                    return;
                }
                let mut parts = line.split_whitespace();
                let (method, path) = (parts.next().unwrap_or("").to_owned(), parts.next().unwrap_or("").to_owned());
                let (mut len, mut auth) = (0usize, String::new());
                loop {
                    let mut h = String::new();
                    if reader.read_line(&mut h).is_err() || h == "\r\n" || h.is_empty() {
                        break;
                    }
                    let low = h.to_ascii_lowercase();
                    if let Some(v) = low.strip_prefix("content-length:") {
                        len = v.trim().parse().unwrap_or(0);
                    }
                    if low.starts_with("authorization:") {
                        auth = h["authorization:".len()..].trim().to_owned();
                    }
                }
                let mut body = vec![0u8; len];
                let _ = reader.read_exact(&mut body);
                let body = String::from_utf8_lossy(&body).into_owned();
                let (status, resp) = route(&mut state.lock().unwrap(), &method, &path, &auth, &body);
                let text = resp.to_string();
                let mut out = stream;
                let _ = write!(
                    out,
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n{}\r\n{text}",
                    text.len(),
                    if status == 429 { "Retry-After: 2\r\n" } else { "" }
                );
            });
        }
    });
    base
}

fn route(m: &mut Mock, method: &str, path: &str, auth: &str, body: &str) -> (u16, Value) {
    m.log.push(format!("{method} {}", path.split('?').next().unwrap_or(path)));
    if path.starts_with("/oauth2/token") {
        assert!(auth.is_empty(), "o endpoint de token não recebe Bearer");
        m.token_bodies.push(body.to_owned());
        if path.ends_with("/revoke") {
            return (200, json!({"status": 200}));
        }
        return if body.contains("grant_type=refresh_token") && body.contains("refresh_token=ref1") {
            m.valid_token = "tok2".into();
            (200, json!({"access_token": "tok2", "refresh_token": "ref2", "token_type": "bearer", "expires_in": 2_592_000, "scope": "song_requests_queue"}))
        } else if body.contains("grant_type=authorization_code") && body.contains("code=code1") {
            m.valid_token = "tok1".into();
            (200, json!({"access_token": "tok1", "refresh_token": "ref1", "token_type": "bearer", "expires_in": 2_592_000}))
        } else {
            (400, json!({"status": 400, "message": "invalid_grant"}))
        };
    }
    if auth != format!("Bearer {}", m.valid_token) {
        return (401, json!({"status": 401, "message": "Unauthorized"}));
    }
    match (method, path.split('?').next().unwrap_or(path)) {
        ("GET", "/1/song_requests/queue") => {
            if let Some(code) = m.fail_queue.pop() {
                return (code, json!({"status": code, "message": "falha simulada"}));
            }
            (200, json!({"_total": m.queue.len(), "_currentSong": m.current, "_requestsEnabled": true, "status": 200, "queue": m.queue}))
        }
        ("POST", "/1/song_requests/queue/skip") => {
            m.current = if m.queue.is_empty() { None } else { Some(m.queue.remove(0)) };
            (200, json!({"status": 200, "item": m.current}))
        }
        ("DELETE", p) if p.starts_with("/1/song_requests/queue/") => {
            let id = &p["/1/song_requests/queue/".len()..];
            let before = m.queue.len();
            m.queue.retain(|i| i["_id"] != id);
            if m.queue.len() < before {
                (200, json!({"status": 200}))
            } else {
                (404, json!({"status": 404, "message": "not found"}))
            }
        }
        ("GET", "/1/song_requests/playlist") => (200, json!({"status": 200, "playlist": m.playlist})),
        ("GET", "/1/me") => (200, json!({"status": 200, "user": {"displayName": "MeuCanal", "name": "meucanal"}})),
        _ => (404, json!({"status": 404, "message": "rota desconhecida"})),
    }
}

struct Rig {
    mock: Arc<Mutex<Mock>>,
    handle: NightbotHandle,
    events: broadcast::Sender<PlayerEvent>,
    sent: Arc<Mutex<Vec<Vec<Track>>>>,
    saved: Arc<Mutex<Vec<(String, String)>>>,
    _rt: tokio::runtime::Runtime,
}

fn auth(access: &str, refresh: &str) -> NightbotAuth {
    NightbotAuth {
        client_id: "cid".into(),
        client_secret: "segredo".into(),
        redirect_uri: "http://localhost:53682/callback".into(),
        access_token: access.into(),
        refresh_token: refresh.into(),
        expires_at: now_unix() + 10 * 24 * 3600,
        user: "MeuCanal".into(),
    }
}

fn rig(mock: Mock, a: NightbotAuth, fallback: NightbotFallback) -> Rig {
    let mock = Arc::new(Mutex::new(mock));
    let base = serve(mock.clone());
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let api = NightbotApi::new(reqwest::Client::new(), base);
    let (events, rx) = broadcast::channel(16);
    let sent: Arc<Mutex<Vec<Vec<Track>>>> = Arc::default();
    let saved: Arc<Mutex<Vec<(String, String)>>> = Arc::default();
    let (s1, s2) = (sent.clone(), saved.clone());
    let settings = Settings { nightbot_mode: true, nightbot_fallback: fallback, ..Default::default() };
    let handle = NightbotHandle::spawn(
        rt.handle(),
        api,
        rx,
        Box::new(move |reqs| s1.lock().unwrap().push(reqs)),
        Box::new(move |a| s2.lock().unwrap().push((a.access_token.clone(), a.refresh_token.clone()))),
        &settings,
        Some(a),
        Arc::new(|| {}),
    );
    Rig { mock, handle, events, sent, saved, _rt: rt }
}

impl Rig {
    fn wait(&self, what: &str, cond: impl Fn(&Rig) -> bool) {
        let t0 = Instant::now();
        while !cond(self) {
            assert!(t0.elapsed() < Duration::from_secs(8), "{what}; log = {:?}", self.mock.lock().unwrap().log);
            std::thread::sleep(Duration::from_millis(25));
        }
    }
    fn last_sent(&self) -> Option<Vec<String>> {
        self.sent.lock().unwrap().last().map(|v| v.iter().map(|t| t.video_id.clone()).collect())
    }
    fn log_has(&self, entry: &str) -> bool {
        self.mock.lock().unwrap().log.iter().any(|l| l == entry)
    }
    fn play(&self, t: Track) {
        self.events.send(PlayerEvent::TrackChanged(Box::new(t))).unwrap();
    }
}

/// Pedido atual + fila: tocam em ordem; trocar de faixa avança o Nightbot com
/// `skip` (era o `_currentSong`), e a fila vazia esvazia os pedidos do app.
#[test]
fn nightbot_queue_plays_in_order_and_skips_when_done() {
    let mock = Mock {
        current: Some(item("a1", "dQw4w9WgXcQ", Some("Fulano"))),
        queue: vec![item("b2", "fJ9rUzIMcZQ", Some("Ciclano"))],
        valid_token: "tok1".into(),
        ..Default::default()
    };
    let r = rig(mock, auth("tok1", "ref1"), NightbotFallback::Radio);
    r.wait("pedidos entregues ao player", |r| r.last_sent() == Some(vec!["dQw4w9WgXcQ".into(), "fJ9rUzIMcZQ".into()]));
    let first = r.sent.lock().unwrap().last().unwrap().clone();
    assert_eq!(first[0].request.as_ref().unwrap().source, RequestSource::Current);
    assert_eq!(first[1].request.as_ref().unwrap().label().as_deref(), Some("Pedido por @Ciclano"));
    let st = r.handle.status();
    assert_eq!((st.pending, st.mode, st.user.as_deref()), (2, true, Some("MeuCanal")));

    // Toca o 1º pedido e passa para o 2º ("Próxima" ou fim da faixa).
    r.play(first[0].clone());
    r.play(first[1].clone());
    r.wait("skip do _currentSong", |r| r.log_has("POST /1/song_requests/queue/skip"));
    r.wait("fila atualizada: só o 2º pedido", |r| r.last_sent() == Some(vec!["fJ9rUzIMcZQ".into()]));
    // O 2º terminou e entrou uma faixa normal da fila do app.
    r.play(Track { video_id: "pMt0tVdInfc".into(), ..Default::default() });
    r.wait("2º skip", |r| r.mock.lock().unwrap().log.iter().filter(|l| l.ends_with("/skip")).count() == 2);
    r.wait("sem pedidos: lista vazia", |r| r.last_sent() == Some(Vec::new()));
    assert!(r.mock.lock().unwrap().current.is_none());
    assert!(!r.mock.lock().unwrap().log.iter().any(|l| l.starts_with("DELETE")), "nada removido por engano");
}

/// Pedido removido na fila do app sai do Nightbot (DELETE); desligar o modo
/// tira os pendentes; 401 renova o token (refresh de uso único salvo em DPAPI).
#[test]
fn nightbot_remove_refresh_and_mode_off() {
    let mock = Mock {
        current: None,
        queue: vec![item("c3", "kJQP7kiw5Fk", Some("Beltrano")), item("d4", "9bZkp7q19f0", Some("Fulano"))],
        valid_token: "tok2".into(), // o token salvo ("expirado") é recusado
        ..Default::default()
    };
    let r = rig(mock, auth("expirado", "ref1"), NightbotFallback::Radio);
    r.wait("renovou e entregou", |r| r.last_sent().is_some_and(|v| v.len() == 2));
    assert_eq!(r.saved.lock().unwrap().as_slice(), [("tok2".to_owned(), "ref2".to_owned())], "tokens novos gravados");
    let bodies = r.mock.lock().unwrap().token_bodies.clone();
    assert!(bodies[0].contains("client_secret=segredo") && bodies[0].contains("grant_type=refresh_token"));

    r.handle.send(NbCmd::Remove("c3".into()));
    r.wait("DELETE do item", |r| r.log_has("DELETE /1/song_requests/queue/c3"));
    r.wait("só o restante", |r| r.last_sent() == Some(vec!["9bZkp7q19f0".into()]));

    r.handle.send(NbCmd::Settings(Box::new(Settings { nightbot_mode: false, ..Default::default() })));
    r.wait("modo desligado limpa", |r| r.last_sent() == Some(Vec::new()) && !r.handle.status().mode);
    let polls = r.mock.lock().unwrap().log.iter().filter(|l| l.ends_with("/queue")).count();
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(r.mock.lock().unwrap().log.iter().filter(|l| l.ends_with("/queue")).count(), polls, "sem polling com o modo desligado");
}

/// Fila vazia + playlist reserva: um item aleatório da playlist vira o próximo.
/// Erro do servidor aparece no status (backoff) sem derrubar a tarefa.
#[test]
fn nightbot_playlist_fallback_and_errors() {
    let mock = Mock {
        playlist: vec![item("p9", "OPf0YbXqDm0", None)],
        valid_token: "tok1".into(),
        fail_queue: vec![500],
        ..Default::default()
    };
    let r = rig(mock, auth("tok1", "ref1"), NightbotFallback::Playlist);
    r.wait("erro 500 no status", |r| r.handle.status().error.is_some_and(|e| e.contains("500")));
    // Backoff mínimo = intervalo (5 s): a 2ª consulta já vem com a playlist.
    r.wait("reserva entregue", |r| r.last_sent() == Some(vec!["OPf0YbXqDm0".into()]));
    let reserve = r.sent.lock().unwrap().last().unwrap()[0].clone();
    let req = reserve.request.as_ref().unwrap();
    assert_eq!(req.source, RequestSource::Playlist);
    assert!(req.id.starts_with("pl.p9.") && req.user.is_none() && req.label().is_none());
    assert!(r.handle.status().error.is_none(), "erro some depois de uma consulta boa");
}

/// Troca do código de autorização: segredo só no corpo (form), nunca na URL.
#[test]
fn nightbot_code_exchange_and_me() {
    let mock = Arc::new(Mutex::new(Mock::default()));
    let base = serve(mock.clone());
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let api = NightbotApi::new(reqwest::Client::new(), base);
    let creds = ClientCreds { client_id: "cid", client_secret: "segredo", redirect_uri: "http://localhost:53682/callback" };
    let t = rt.block_on(api.exchange_code(&creds, "code1")).unwrap();
    assert_eq!((t.access_token.as_str(), t.refresh_token.as_str(), t.expires_in), ("tok1", "ref1", 2_592_000));
    assert_eq!(rt.block_on(api.me("tok1")).unwrap(), "MeuCanal");
    assert!(rt.block_on(api.exchange_code(&creds, "errado")).is_err());
    assert!(matches!(rt.block_on(api.queue("outro")), Err(super::api::NbError::Unauthorized)));
    let m = mock.lock().unwrap();
    assert!(m.log.iter().all(|l| !l.contains("segredo") && !l.contains("code1")), "{:?}", m.log);
    assert!(m.token_bodies[0].contains("redirect_uri=http%3A%2F%2Flocalhost%3A53682%2Fcallback"));
}
