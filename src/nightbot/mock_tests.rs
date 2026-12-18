//! Modo Nightbot de ponta a ponta contra um servidor HTTP local que imita a API
//! v1 e o OAuth 2 (fila com `_currentSong`, skip, delete, playlist, autorização
//! com redirect, troca de código e refresh de uso único), com falhas injetadas
//! (500, 429 com `Retry-After`, JSON quebrado, conexão derrubada).

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tokio::sync::broadcast;

use super::api::{ClientCreds, NightbotApi};
use super::now_command::NowDraft;
use super::sync::{NativeSong, NbCmd, NightbotHandle};
use super::token::NightbotAuth;
use crate::audio::controller::PlayerEvent;
use crate::cache::store::Store;
use crate::cache::url_cache::now_unix;
use crate::models::{NightbotFallback, RequestSource, Settings, Track};

/// Falha forçada na próxima consulta à fila.
#[derive(Debug, Clone, Copy)]
enum Fail {
    Status(u16),
    /// 200 com corpo que não é JSON.
    Malformed,
    /// Fecha a conexão sem responder.
    Drop,
}

/// Comportamento de `GET /oauth2/authorize`.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
enum Authorize {
    #[default]
    Grant,
    WrongState,
    Denied,
}

struct Mock {
    current: Option<Value>,
    queue: Vec<Value>,
    playlist: Vec<Value>,
    /// "MÉTODO caminho" de cada pedido.
    log: Vec<String>,
    /// Instante de cada pedido (mesma ordem do `log`).
    times: Vec<Instant>,
    valid_token: String,
    /// Refresh token que vale agora (uso único: o servidor gira a cada renovação).
    valid_refresh: String,
    rotations: u32,
    /// Refresh já usado reapresentado: o servidor revoga tudo (detecção de reuso).
    reuse_detected: bool,
    /// Próximas respostas forçadas para a fila (pop = a próxima).
    fail_queue: Vec<Fail>,
    /// Corpos recebidos em /oauth2/token.
    token_bodies: Vec<String>,
    /// Atraso de cada `GET /queue` (para sobrepor eventos à consulta).
    queue_delay: Duration,
    /// Próximo `skip`/`DELETE` recusado com este status (v1.5).
    fail_finish: Option<u16>,
    authorize: Authorize,
    /// Query recebida em /oauth2/authorize.
    authorize_queries: Vec<String>,
    /// v1.7: escopos devolvidos em `GET /1/me` (`authorization.scopes`).
    scopes: Vec<&'static str>,
    /// v1.8.0: leitura atrasada — depois de cada mutação (`skip`/`promote`/`DELETE`),
    /// as próximas `lag_reads` leituras da fila devolvem o estado de antes dela.
    lag_reads: u32,
    stale: Option<(Option<Value>, Vec<Value>, u32)>,
    /// v1.8.0: `skip` com a fila vazia põe um item da playlist como atual (AutoDJ, sem `user`).
    autodj_on_empty: bool,
    /// v1.8.0: próximo `promote` recusado com este status.
    fail_promote: Option<u16>,
    /// v1.8.0: próximo `promote`/`skip` responde erro (status) sem mexer na fila.
    fail_claim_skip: Option<u16>,
    /// v2.0: comandos do canal e mensagens enviadas ao chat.
    commands: Vec<Value>,
    chat: Vec<(String, Instant)>,
    /// v2.0: escopos que o servidor exige de verdade (403 nos comandos/chat sem
    /// eles); `scopes` é só o que `GET /1/me` informa.
    enforce: Option<Vec<&'static str>>,
    /// v2.0: próximas respostas forçadas em `/1/commands*` (pop = a próxima).
    fail_commands: Vec<Fail>,
    /// v2.0: atraso de cada `PUT /1/commands/:id` (resposta atrasada).
    commands_delay: Duration,
    /// v2.0: próximo `channel/send` recusado com este status.
    fail_chat: Option<u16>,
}

impl Mock {
    fn new() -> Self {
        Mock {
            current: None,
            queue: Vec::new(),
            playlist: Vec::new(),
            log: Vec::new(),
            times: Vec::new(),
            valid_token: "tok1".into(),
            valid_refresh: "ref1".into(),
            rotations: 0,
            reuse_detected: false,
            fail_queue: Vec::new(),
            token_bodies: Vec::new(),
            queue_delay: Duration::ZERO,
            fail_finish: None,
            authorize: Authorize::Grant,
            authorize_queries: Vec::new(),
            scopes: vec!["song_requests", "song_requests_queue", "song_requests_playlist"],
            lag_reads: 0,
            stale: None,
            autodj_on_empty: false,
            fail_promote: None,
            fail_claim_skip: None,
            commands: Vec::new(),
            chat: Vec::new(),
            enforce: None,
            fail_commands: Vec::new(),
            commands_delay: Duration::ZERO,
            fail_chat: None,
        }
    }

    /// Escopos efetivos do token (os informados, salvo `enforce`).
    fn has_scope(&self, s: &str) -> bool {
        self.enforce.as_ref().unwrap_or(&self.scopes).contains(&s)
    }

    /// Mutação: com `lag_reads`, as próximas leituras veem o estado de antes.
    fn mutating(&mut self) {
        if self.lag_reads == 0 {
            return;
        }
        let keep = self.stale.as_ref().is_some_and(|s| s.2 > 0);
        if keep {
            if let Some(s) = self.stale.as_mut() {
                s.2 = self.lag_reads;
            }
        } else {
            self.stale = Some((self.current.clone(), self.queue.clone(), self.lag_reads));
        }
    }
}

enum Reply {
    Json(u16, Value),
    Raw(u16, &'static str),
    Redirect(String),
    Drop,
}

fn item(id: &str, video: &str, user: Option<&str>) -> Value {
    let mut v = json!({"_id": id, "track": {"providerId": video, "provider": "youtube", "duration": 200, "title": format!("Faixa {id}"), "artist": "Artista"}});
    if let Some(u) = user {
        v["user"] = json!({"name": u.to_lowercase(), "displayName": u, "provider": "twitch", "providerId": "1"});
    }
    v
}

fn form_value(body: &str, key: &str) -> Option<String> {
    reqwest::Url::parse(&format!("http://x/?{body}")).ok()?.query_pairs().find(|(k, _)| k == key).map(|(_, v)| v.into_owned())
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
                // Conexão aberta e fechada sem pedido (pré-conexão especulativa do WebView2).
                if reader.read_line(&mut line).is_err() || line.trim().is_empty() {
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
                let delay = {
                    let m = state.lock().unwrap();
                    if path.starts_with("/1/song_requests/queue") && method == "GET" {
                        m.queue_delay
                    } else if path.starts_with("/1/commands/") && method == "PUT" {
                        m.commands_delay
                    } else {
                        Duration::ZERO
                    }
                };
                std::thread::sleep(delay);
                let reply = route(&mut state.lock().unwrap(), &method, &path, &auth, &body);
                let mut out = stream;
                let (status, text, extra) = match reply {
                    Reply::Drop => return, // conexão fechada sem resposta
                    Reply::Redirect(loc) => (302, String::new(), format!("Location: {loc}\r\n")),
                    Reply::Raw(s, t) => (s, t.to_owned(), String::new()),
                    Reply::Json(s, v) => (s, v.to_string(), if s == 429 { "Retry-After: 2\r\n".into() } else { String::new() }),
                };
                let _ = write!(
                    out,
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n{extra}\r\n{text}",
                    text.len(),
                );
            });
        }
    });
    base
}

fn route(m: &mut Mock, method: &str, path: &str, auth: &str, body: &str) -> Reply {
    let bare = path.split('?').next().unwrap_or(path).to_owned();
    m.log.push(format!("{method} {bare}"));
    m.times.push(Instant::now());
    if bare == "/oauth2/authorize" {
        let query = path.split_once('?').map(|(_, q)| q.to_owned()).unwrap_or_default();
        m.authorize_queries.push(query.clone());
        let redirect = form_value(&query, "redirect_uri").unwrap_or_default();
        let state = form_value(&query, "state").unwrap_or_default();
        return Reply::Redirect(match m.authorize {
            Authorize::Grant => format!("{redirect}?code=code1&state={state}"),
            Authorize::WrongState => format!("{redirect}?code=code1&state=forjado"),
            Authorize::Denied => format!("{redirect}?error=access_denied&state={state}"),
        });
    }
    if bare.starts_with("/oauth2/token") {
        assert!(auth.is_empty(), "o endpoint de token não recebe Bearer");
        m.token_bodies.push(body.to_owned());
        if bare.ends_with("/revoke") {
            return Reply::Json(200, json!({"status": 200}));
        }
        let grant = form_value(body, "grant_type").unwrap_or_default();
        if grant == "refresh_token" {
            let presented = form_value(body, "refresh_token").unwrap_or_default();
            if !m.valid_refresh.is_empty() && presented == m.valid_refresh {
                // Uso único: o refresh apresentado deixa de valer.
                m.rotations += 1;
                let n = m.rotations + 1;
                m.valid_token = format!("tok{n}");
                m.valid_refresh = format!("ref{n}");
                return Reply::Json(
                    200,
                    json!({"access_token": m.valid_token, "refresh_token": m.valid_refresh, "token_type": "bearer", "expires_in": 2_592_000}),
                );
            }
            if presented.starts_with("ref") {
                // Refresh velho reapresentado (corrida entre duas renovações): revoga a família.
                m.reuse_detected = true;
                m.valid_token.clear();
                m.valid_refresh.clear();
            }
            return Reply::Json(400, json!({"status": 400, "message": "invalid_grant"}));
        }
        return if grant == "authorization_code" && form_value(body, "code").as_deref() == Some("code1") {
            m.valid_token = "tok1".into();
            m.valid_refresh = "ref1".into();
            Reply::Json(200, json!({"access_token": "tok1", "refresh_token": "ref1", "token_type": "bearer", "expires_in": 2_592_000}))
        } else {
            Reply::Json(400, json!({"status": 400, "message": "invalid_grant"}))
        };
    }
    if m.valid_token.is_empty() || auth != format!("Bearer {}", m.valid_token) {
        return Reply::Json(401, json!({"status": 401, "message": "Unauthorized"}));
    }
    match (method, bare.as_str()) {
        ("GET", "/1/song_requests/queue") => match m.fail_queue.pop() {
            Some(Fail::Status(code)) => Reply::Json(code, json!({"status": code, "message": "falha simulada"})),
            Some(Fail::Malformed) => Reply::Raw(200, "{\"_total\": 2, \"queue\": [{\"_id\": "),
            Some(Fail::Drop) => Reply::Drop,
            None => {
                let (current, queue) = match m.stale.as_mut().filter(|s| s.2 > 0) {
                    Some(s) => {
                        s.2 -= 1; // leitura atrasada: estado de antes da última mutação
                        (s.0.clone(), s.1.clone())
                    }
                    None => (m.current.clone(), m.queue.clone()),
                };
                Reply::Json(200, json!({"_total": queue.len(), "_currentSong": current, "_requestsEnabled": true, "status": 200, "queue": queue}))
            }
        },
        ("DELETE", _) | ("POST", "/1/song_requests/queue/skip") if m.fail_finish.is_some() => {
            let code = m.fail_finish.take().unwrap_or(403);
            Reply::Json(code, json!({"status": code, "message": "Recusado"}))
        }
        ("POST", "/1/song_requests/queue/skip") if m.fail_claim_skip.is_some() => {
            let code = m.fail_claim_skip.take().unwrap_or(500);
            Reply::Json(code, json!({"status": code, "message": "falha simulada"}))
        }
        // Como o servidor real (medido em 02/12/2026 com o player do Nightbot fechado):
        // `skip` sem música atual é recusado e a fila não começa.
        ("POST", "/1/song_requests/queue/skip") if m.current.is_none() => {
            Reply::Json(400, json!({"status": 400, "message": "no song currently playing"}))
        }
        ("POST", "/1/song_requests/queue/skip") => {
            m.mutating();
            m.current = if !m.queue.is_empty() {
                Some(m.queue.remove(0))
            } else if m.autodj_on_empty && !m.playlist.is_empty() {
                Some(m.playlist[0].clone()) // AutoDJ: item da playlist, sem `user`
            } else {
                None
            };
            Reply::Json(200, json!({"status": 200, "item": m.current}))
        }
        ("POST", p) if p.ends_with("/promote") && m.fail_promote.is_some() => {
            let code = m.fail_promote.take().unwrap_or(404);
            if code == 404 {
                // Corrida com um moderador: o item saiu da fila logo antes do promote.
                let id = p["/1/song_requests/queue/".len()..p.len() - "/promote".len()].to_owned();
                m.mutating();
                m.queue.retain(|i| i["_id"] != id.as_str());
            }
            Reply::Json(code, json!({"status": code, "message": "falha simulada"}))
        }
        ("POST", p) if p.starts_with("/1/song_requests/queue/") && p.ends_with("/promote") => {
            m.mutating();
            let id = &p["/1/song_requests/queue/".len()..p.len() - "/promote".len()];
            match m.queue.iter().position(|i| i["_id"] == id) {
                Some(pos) => {
                    let it = m.queue.remove(pos);
                    m.queue.insert(0, it);
                    Reply::Json(200, json!({"status": 200}))
                }
                None => Reply::Json(404, json!({"status": 404, "message": "not found"})),
            }
        }
        ("DELETE", p) if p.starts_with("/1/song_requests/queue/") => {
            m.mutating();
            let id = &p["/1/song_requests/queue/".len()..];
            let before = m.queue.len();
            m.queue.retain(|i| i["_id"] != id);
            if m.queue.len() < before {
                Reply::Json(200, json!({"status": 200}))
            } else {
                Reply::Json(404, json!({"status": 404, "message": "not found"}))
            }
        }
        ("GET", "/1/song_requests/playlist") => Reply::Json(200, json!({"status": 200, "playlist": m.playlist})),
        (_, p) if p.starts_with("/1/commands") && !m.has_scope("commands") => Reply::Json(403, json!({"status": 403, "message": "Forbidden"})),
        (_, "/1/channel/send") if !m.has_scope("channel_send") => Reply::Json(403, json!({"status": 403, "message": "Forbidden"})),
        (_, p) if p.starts_with("/1/commands") && !m.fail_commands.is_empty() => match m.fail_commands.pop() {
            Some(Fail::Status(code)) => Reply::Json(code, json!({"status": code, "message": "falha simulada"})),
            Some(Fail::Malformed) => Reply::Raw(200, "{\"commands\": [{\"_id\": "),
            _ => Reply::Drop,
        },
        ("GET", "/1/commands") => Reply::Json(200, json!({"status": 200, "_total": m.commands.len(), "commands": m.commands})),
        ("POST", "/1/commands") => {
            let name = form_value(body, "name").unwrap_or_default();
            let msg = form_value(body, "message").unwrap_or_default();
            if m.commands.iter().any(|c| c["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(&name))) {
                Reply::Json(400, json!({"status": 400, "message": "command already exists"}))
            } else if msg.chars().count() > 400 || name.is_empty() {
                Reply::Json(400, json!({"status": 400, "message": "invalid command"}))
            } else {
                let id = format!("cmdnovo{:04}", m.commands.len() + 1);
                let c = json!({"_id": id, "name": name, "message": msg,
                    "coolDown": form_value(body, "coolDown").and_then(|v| v.parse::<u64>().ok()),
                    "userLevel": form_value(body, "userLevel")});
                m.commands.push(c.clone());
                Reply::Json(200, json!({"status": 200, "command": c}))
            }
        }
        ("PUT", p) if p.starts_with("/1/commands/") => {
            let id = &p["/1/commands/".len()..];
            let msg = form_value(body, "message").unwrap_or_default();
            match m.commands.iter_mut().find(|c| c["_id"] == id) {
                Some(c) if msg.chars().count() <= 400 => {
                    c["message"] = json!(msg);
                    Reply::Json(200, json!({"status": 200, "command": c.clone()}))
                }
                Some(_) => Reply::Json(400, json!({"status": 400, "message": "message too long"})),
                None => Reply::Json(404, json!({"status": 404, "message": "command not found"})),
            }
        }
        ("POST", "/1/channel/send") if m.fail_chat.is_some() => {
            let code = m.fail_chat.take().unwrap_or(500);
            Reply::Json(code, json!({"status": code, "message": "falha simulada"}))
        }
        ("POST", "/1/channel/send") => {
            // Documentado: 1 pedido a cada 5 s.
            if m.chat.last().is_some_and(|(_, at)| at.elapsed() < Duration::from_secs(5)) {
                Reply::Json(429, json!({"status": 429, "message": "Too Many Requests"}))
            } else {
                m.chat.push((form_value(body, "message").unwrap_or_default(), Instant::now()));
                Reply::Json(200, json!({"status": 200}))
            }
        }
        ("GET", "/1/me") => Reply::Json(
            200,
            json!({"status": 200, "authorization": {"scopes": m.scopes}, "user": {"displayName": "MeuCanal", "name": "meucanal"}}),
        ),
        _ => Reply::Json(404, json!({"status": 404, "message": "rota desconhecida"})),
    }
}

struct Rig {
    mock: Arc<Mutex<Mock>>,
    handle: NightbotHandle,
    events: broadcast::Sender<PlayerEvent>,
    sent: Arc<Mutex<Vec<Vec<Track>>>>,
    /// Faixas tocadas já (`PlayerCmd::PlayRequest`).
    played: Arc<Mutex<Vec<Track>>>,
    saved: Arc<Mutex<Vec<(String, String)>>>,
    pool: Arc<Store>,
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

fn settings(fallback: NightbotFallback, pool: bool) -> Settings {
    Settings { nightbot_fallback: fallback, nightbot_pool: pool, nightbot_poll_secs: 5, ..Default::default() }
}

fn rig(mock: Mock, a: NightbotAuth, settings: Settings) -> Rig {
    let mock = Arc::new(Mutex::new(mock));
    let base = serve(mock.clone());
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let api = NightbotApi::new(reqwest::Client::new(), base);
    let (events, rx) = broadcast::channel(64);
    let sent: Arc<Mutex<Vec<Vec<Track>>>> = Arc::default();
    let saved: Arc<Mutex<Vec<(String, String)>>> = Arc::default();
    let played: Arc<Mutex<Vec<Track>>> = Arc::default();
    let (s1, s2, s3) = (sent.clone(), saved.clone(), played.clone());
    let pool = Arc::new(Store::in_memory(1).unwrap());
    let handle = NightbotHandle::spawn(
        rt.handle(),
        api,
        rx,
        Box::new(move |reqs| s1.lock().unwrap().push(reqs)),
        Box::new(move |t| s3.lock().unwrap().push(t)),
        Box::new(move |a| s2.lock().unwrap().push((a.access_token.clone(), a.refresh_token.clone()))),
        &settings,
        Some(a),
        pool.clone(),
        Arc::new(|| {}),
    );
    // v1.4: cada sessão começa inativa; a UI ativa ao entrar na tela Song Request.
    handle.send(NbCmd::Activate(true));
    Rig { mock, handle, events, sent, played, saved, pool, _rt: rt }
}

impl Rig {
    fn wait(&self, what: &str, cond: impl Fn(&Rig) -> bool) {
        let t0 = Instant::now();
        while !cond(self) {
            assert!(
                t0.elapsed() < Duration::from_secs(9),
                "{what}; log = {:?}; enviado = {:?}; status = {:?}",
                self.mock.lock().unwrap().log,
                self.last_sent(),
                self.handle.status()
            );
            std::thread::sleep(Duration::from_millis(25));
        }
    }
    fn last_sent(&self) -> Option<Vec<String>> {
        self.sent.lock().unwrap().last().map(|v| v.iter().map(|t| t.video_id.clone()).collect())
    }
    fn last_tracks(&self) -> Vec<Track> {
        self.sent.lock().unwrap().last().cloned().unwrap_or_default()
    }
    fn log_has(&self, entry: &str) -> bool {
        self.mock.lock().unwrap().log.iter().any(|l| l == entry)
    }
    fn count(&self, suffix: &str) -> usize {
        self.mock.lock().unwrap().log.iter().filter(|l| l.ends_with(suffix)).count()
    }
    fn play(&self, t: Track) {
        self.events.send(PlayerEvent::TrackChanged(Box::new(t))).unwrap();
    }
    /// A faixa tocou até o fim (o controlador manda antes da próxima começar).
    fn finish(&self, t: &Track) {
        self.events.send(PlayerEvent::Finished(Box::new(t.clone()))).unwrap();
    }
    fn pool_ids(&self) -> Vec<String> {
        self.pool.pool_list().into_iter().map(|e| e.video_id).collect()
    }
}

fn plain(video: &str) -> Track {
    Track { video_id: video.into(), ..Default::default() }
}

/// v1.2: "Promover" leva o pedido ao topo do Nightbot e o app reordena no ciclo
/// seguinte; pedido acima do limite de duração sai do Nightbot (DELETE) sem tocar;
/// o pool não sorteia músicas acima do limite.
#[test]
fn nightbot_promote_and_duration_limit() {
    let mut mock = Mock::new();
    mock.current = Some(item("a1", "dQw4w9WgXcQ", Some("Fulano")));
    let mut long = item("l9", "kJQP7kiw5Fk", Some("Longo"));
    long["track"]["duration"] = json!(1200); // 20 min
    mock.queue = vec![item("b2", "fJ9rUzIMcZQ", Some("Ciclano")), long, item("c3", "9bZkp7q19f0", Some("Beltrano"))];
    let mut s = settings(NightbotFallback::Radio, false);
    s.nightbot_max_minutes = 10;
    let r = rig(mock, auth("tok1", "ref1"), s.clone());
    r.wait("1ª consulta sem o pedido longo", |r| r.last_sent() == Some(vec!["dQw4w9WgXcQ".into(), "fJ9rUzIMcZQ".into(), "9bZkp7q19f0".into()]));
    r.wait("pedido longo removido do Nightbot", |r| r.log_has("DELETE /1/song_requests/queue/l9"));

    r.handle.send(NbCmd::Promote("c3".into()));
    r.wait("promovido no Nightbot", |r| r.log_has("POST /1/song_requests/queue/c3/promote"));
    r.wait("app reordenado", |r| r.last_sent() == Some(vec!["dQw4w9WgXcQ".into(), "9bZkp7q19f0".into(), "fJ9rUzIMcZQ".into()]));
    assert!(r.handle.status().error.is_none());

    // Id inválido nunca vira caminho de URL.
    r.handle.send(NbCmd::Promote("../../x".into()));
    r.wait("erro na UI", |r| r.handle.status().error.is_some());
    assert!(!r.mock.lock().unwrap().log.iter().any(|l| l.contains("..")));

    // Pool: com a fila vazia só sorteia o que cabe no limite.
    {
        let mut m = r.mock.lock().unwrap();
        m.current = None;
        m.queue.clear();
    }
    let mut short = plain("XnQJbp5JpUs");
    short.duration = Some(Duration::from_secs(200));
    let mut huge = plain("jNQXAC9IVRw");
    huge.duration = Some(Duration::from_secs(3600));
    r.pool.pool_add(&short, Some("a"));
    r.pool.pool_add(&huge, Some("b"));
    s.nightbot_pool = true;
    r.handle.send(NbCmd::Settings(Box::new(s)));
    for _ in 0..3 {
        r.wait("sorteio do pool", |r| r.last_sent().is_some_and(|v| v.len() == 1));
        assert_eq!(r.last_sent().unwrap(), ["XnQJbp5JpUs"], "música longa nunca sai do pool");
        let t = r.last_tracks().remove(0);
        r.play(t);
        r.wait("próximo ciclo", |r| r.sent.lock().unwrap().len() > 2);
    }
}

/// Pedido atual + fila: tocam em ordem; trocar de faixa avança o Nightbot com
/// `skip` (era o `_currentSong`), e a fila vazia esvazia os pedidos do app.
#[test]
fn nightbot_queue_plays_in_order_and_skips_when_done() {
    let mut mock = Mock::new();
    mock.current = Some(item("a1", "dQw4w9WgXcQ", Some("Fulano")));
    mock.queue = vec![item("b2", "fJ9rUzIMcZQ", Some("Ciclano"))];
    let r = rig(mock, auth("tok1", "ref1"), settings(NightbotFallback::Radio, false));
    r.wait("pedidos entregues ao player", |r| r.last_sent() == Some(vec!["dQw4w9WgXcQ".into(), "fJ9rUzIMcZQ".into()]));
    let first = r.last_tracks();
    assert_eq!(first[0].request.as_ref().unwrap().source, RequestSource::Current);
    assert_eq!(first[1].request.as_ref().unwrap().label().as_deref(), Some("Pedido por @Ciclano"));
    let st = r.handle.status();
    assert_eq!((st.pending, st.active, st.user.as_deref()), (2, true, Some("MeuCanal")));

    // Toca o 1º pedido e passa para o 2º ("Próxima" ou fim da faixa).
    r.play(first[0].clone());
    r.play(first[1].clone());
    r.wait("skip do _currentSong", |r| r.log_has("POST /1/song_requests/queue/skip"));
    r.wait("fila atualizada: só o 2º pedido", |r| r.last_sent() == Some(vec!["fJ9rUzIMcZQ".into()]));
    // O 2º terminou e entrou uma faixa normal da fila do app.
    r.play(plain("pMt0tVdInfc"));
    r.wait("2º skip", |r| r.count("/skip") == 2);
    r.wait("sem pedidos: lista vazia", |r| r.last_sent() == Some(Vec::new()));
    assert!(r.mock.lock().unwrap().current.is_none());
    assert!(!r.mock.lock().unwrap().log.iter().any(|l| l.starts_with("DELETE")), "nada removido por engano");
    assert!(r.pool_ids().is_empty(), "nada terminou sozinho: pool vazio");
}

/// Pedido removido na fila do app sai do Nightbot (DELETE); desativar o Song
/// Request tira os pendentes; 401 renova o token (refresh de uso único salvo em DPAPI).
#[test]
fn nightbot_remove_refresh_and_mode_off() {
    let mut mock = Mock::new();
    mock.queue = vec![item("c3", "kJQP7kiw5Fk", Some("Beltrano")), item("d4", "9bZkp7q19f0", Some("Fulano"))];
    mock.valid_token = "tok-velho".into(); // o token salvo ("expirado") é recusado
    let r = rig(mock, auth("expirado", "ref1"), settings(NightbotFallback::Radio, false));
    r.wait("renovou e entregou", |r| r.last_sent().is_some_and(|v| v.len() == 2));
    assert_eq!(r.saved.lock().unwrap().as_slice(), [("tok2".to_owned(), "ref2".to_owned())], "tokens novos gravados");
    let bodies = r.mock.lock().unwrap().token_bodies.clone();
    assert!(bodies[0].contains("client_secret=segredo") && bodies[0].contains("grant_type=refresh_token"));

    let c3 = r.last_tracks().into_iter().find(|t| t.request.as_ref().is_some_and(|q| q.id == "c3")).expect("pedido c3 entregue");
    r.handle.send(NbCmd::Remove(Box::new(c3)));
    r.wait("DELETE do item", |r| r.log_has("DELETE /1/song_requests/queue/c3"));
    r.wait("só o restante", |r| r.last_sent() == Some(vec!["9bZkp7q19f0".into()]));

    r.handle.send(NbCmd::Activate(false));
    r.wait("inativo limpa", |r| r.last_sent() == Some(Vec::new()) && !r.handle.status().active);
    let polls = r.count("/queue");
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(r.count("/queue"), polls, "sem polling com o Song Request inativo");
}

/// v1.4 (contexto): com o Song Request ativo e o pool assumindo, tocar um álbum do
/// YouTube Music desativa (`Activate(false)`): o sorteado pendente sai da fila do
/// player, nenhum pedido/pool volta a ser injetado — nem quando a 1ª faixa do
/// álbum termina sozinha (`Finished`) e a 2ª começa — e a API não é consultada.
/// Entrar de novo na tela (`Activate(true)`) retoma o sorteio.
#[test]
fn nightbot_v14_catalog_playback_deactivates_and_album_continues() {
    let mut mock = Mock::new();
    mock.current = Some(item("a1", "dQw4w9WgXcQ", Some("Fulano")));
    let r = rig(mock, auth("tok1", "ref1"), settings(NightbotFallback::Radio, true));
    r.pool.pool_add(&plain("XnQJbp5JpUs"), Some("antigo"));
    r.wait("pedido do chat entregue", |r| r.last_sent() == Some(vec!["dQw4w9WgXcQ".into()]));
    let req = r.last_tracks().remove(0);
    r.play(req.clone());
    {
        let mut m = r.mock.lock().unwrap();
        m.current = None; // o pedido foi o último
    }
    r.wait("pool assume como próximo", |r| r.last_sent() == Some(vec!["XnQJbp5JpUs".into()]));
    assert!(r.handle.status().active);

    // O usuário clica num álbum: a UI desativa antes de mandar o PlayTracks.
    r.handle.send(NbCmd::Activate(false));
    r.wait("sorteado tirado da fila", |r| r.last_sent() == Some(Vec::new()) && !r.handle.status().active);
    let (sends, polls) = (r.sent.lock().unwrap().len(), r.count("/queue"));
    let (album1, album2) = (plain("jNQXAC9IVRw"), plain("9bZkp7q19f0"));
    r.play(album1.clone());
    // O pedido que tocava é concluído (o provedor confere a fila 1× antes).
    r.wait("pedido concluído", |r| r.count("/queue") == polls + 1);
    let polls = r.count("/queue");
    r.finish(&album1); // 1ª faixa do álbum terminou sozinha
    r.play(album2); // o player seguiu para a 2ª faixa do álbum
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(r.sent.lock().unwrap().len(), sends, "nada injetado na fila do álbum");
    assert!(r.played.lock().unwrap().is_empty(), "nenhum resgate do pool tocado");
    assert_eq!(r.count("/queue"), polls, "inativo: sem consultar a fila do chat");

    // Voltar ao Song Request retoma o sorteio.
    r.handle.send(NbCmd::Activate(true));
    r.wait("pool de volta", |r| r.last_sent() == Some(vec!["XnQJbp5JpUs".into()]) && r.handle.status().active);
}

/// Fila vazia + playlist reserva: um item aleatório da playlist vira o próximo.
/// Erro do servidor aparece no status (backoff) sem derrubar a tarefa.
#[test]
fn nightbot_playlist_fallback_and_errors() {
    let mut mock = Mock::new();
    mock.playlist = vec![item("p9", "OPf0YbXqDm0", None)];
    mock.fail_queue = vec![Fail::Status(500)];
    let r = rig(mock, auth("tok1", "ref1"), settings(NightbotFallback::Playlist, false));
    r.wait("erro 500 no status", |r| r.handle.status().error.is_some_and(|e| e.contains("500")));
    // Backoff mínimo = intervalo (5 s): a 2ª consulta já vem com a playlist.
    r.wait("reserva entregue", |r| r.last_sent() == Some(vec!["OPf0YbXqDm0".into()]));
    let reserve = r.last_tracks()[0].clone();
    let req = reserve.request.as_ref().unwrap();
    assert_eq!(req.source, RequestSource::Playlist);
    assert!(req.id.starts_with("pl.p9.") && req.user.is_none() && req.label().is_none());
    assert!(r.handle.status().error.is_none(), "erro some depois de uma consulta boa");
    // Reserva tirada da fila do app não volta na consulta seguinte.
    r.handle.send(NbCmd::Remove(Box::new(reserve.clone())));
    r.finish(&reserve); // terminar sozinha não põe a reserva no pool
    std::thread::sleep(Duration::from_millis(300));
    assert!(r.pool_ids().is_empty());
}

/// Troca do código de autorização: segredo só no corpo (form), nunca na URL.
#[test]
fn nightbot_code_exchange_and_me() {
    let mock = Arc::new(Mutex::new(Mock::new()));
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

/// Pool comunitário: só o pedido que terminou sozinho entra; o pulado não.
/// Com a fila do chat vazia o pool sorteia (selo "Pool Nightbot • Pedido antes
/// por @…"), sem chamar a API para concluir; um pedido novo fura o pool.
#[test]
fn nightbot_pool_finished_vs_skipped_and_live_priority() {
    let mut mock = Mock::new();
    mock.current = Some(item("a1", "dQw4w9WgXcQ", Some("Fulano")));
    mock.queue = vec![item("b2", "fJ9rUzIMcZQ", Some("Ciclano"))];
    let r = rig(mock, auth("tok1", "ref1"), settings(NightbotFallback::Radio, true));
    r.wait("pedidos entregues", |r| r.last_sent() == Some(vec!["dQw4w9WgXcQ".into(), "fJ9rUzIMcZQ".into()]));
    let reqs = r.last_tracks();
    assert_eq!(r.handle.status().pool, 0);

    // a1 tocou até o fim (Finished antes do TrackChanged seguinte).
    r.play(reqs[0].clone());
    r.finish(&reqs[0]);
    r.play(reqs[1].clone());
    r.wait("a1 concluído no Nightbot", |r| r.count("/skip") == 1);
    r.wait("a1 no pool", |r| r.handle.status().pool == 1);
    let entry = r.pool.pool_list().remove(0);
    assert_eq!((entry.video_id.as_str(), entry.requested_by.as_deref()), ("dQw4w9WgXcQ", Some("Fulano")));

    // b2 foi pulado ("Próxima"/tecla de mídia/atalho/bandeja = outra faixa sem Finished).
    r.play(plain("pMt0tVdInfc"));
    r.wait("b2 removido do Nightbot", |r| r.count("/skip") == 2);
    // Fila do chat vazia: o pool entra como próximo.
    r.wait("pool sorteado", |r| r.last_tracks().first().and_then(|t| t.request.as_ref()).is_some_and(|q| q.source == RequestSource::Pool));
    assert_eq!(r.pool_ids(), ["dQw4w9WgXcQ"], "pulado não entra no pool");
    let drawn = r.last_tracks().remove(0);
    let req = drawn.request.clone().unwrap();
    assert_eq!(drawn.video_id, "dQw4w9WgXcQ");
    assert_eq!(req.label().as_deref(), Some("Pool Nightbot  •  Pedido antes por @Fulano"));
    let st = r.handle.status();
    assert!(st.pool_active && st.pool_on && st.pending == 0, "{st:?}");

    // O sorteado começa e termina: nada é chamado no Nightbot e o pool não duplica.
    let calls = r.mock.lock().unwrap().log.len();
    r.play(drawn.clone());
    r.wait("novo sorteio depois de consumir", |r| {
        r.last_tracks().first().and_then(|t| t.request.as_ref()).is_some_and(|q| q.source == RequestSource::Pool && q.id != req.id)
    });
    r.finish(&drawn);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(r.pool.pool_count(), 1);
    assert!(
        r.mock.lock().unwrap().log[calls..].iter().all(|l| l == "GET /1/song_requests/queue"),
        "pool não chama skip/DELETE: {:?}",
        &r.mock.lock().unwrap().log[calls..]
    );

    // Pedido novo do chat: substitui o sorteado pendente.
    r.mock.lock().unwrap().queue.push(item("c3", "kJQP7kiw5Fk", Some("Beltrano")));
    r.wait("pedido ao vivo fura o pool", |r| r.last_sent() == Some(vec!["kJQP7kiw5Fk".into()]));
    assert!(!r.handle.status().pool_active);

    // Desligar o pool com a fila vazia: nada de sorteio.
    let live = r.last_tracks().remove(0);
    r.play(live.clone());
    // v1.8.0: depois dos 2 skips o Nightbot ficou sem atual (player fechado, sem
    // AutoDJ): a API não começa a fila, então c3 toca aqui e sai por DELETE (antes o
    // app tentava promote+skip, levava 400 e desligava a música atual na sessão).
    r.wait("Nightbot sem atual", |r| r.handle.status().native == NativeSong::Idle);
    r.finish(&live);
    r.handle.send(NbCmd::Settings(Box::new(settings(NightbotFallback::Radio, false))));
    r.play(plain("pMt0tVdInfc"));
    r.wait("c3 concluído por DELETE", |r| r.log_has("DELETE /1/song_requests/queue/c3"));
    assert_eq!(r.count("/skip"), 2, "nenhum skip com o Nightbot sem atual");
    assert_eq!(current_id(&r), None);
    r.wait("pool desligado: fila vazia", |r| r.last_sent() == Some(Vec::new()));
    assert_eq!(r.pool.pool_count(), 2, "c3 terminou sozinho: entra mesmo com o sorteio desligado");

    // Limpar/remover pelo app.
    r.handle.send(NbCmd::PoolRemove("kJQP7kiw5Fk".into()));
    r.wait("removido do pool", |r| r.handle.status().pool == 1);
    r.handle.send(NbCmd::PoolClear);
    r.wait("pool limpo", |r| r.handle.status().pool == 0);
}

fn titled(video: &str, title: &str) -> Track {
    Track { video_id: video.into(), title: title.into(), duration: Some(Duration::from_secs(200)), ..Default::default() }
}

fn pool_track(r: &Rig) -> Option<Track> {
    r.last_tracks().into_iter().find(|t| t.request.as_ref().is_some_and(|q| q.source == RequestSource::Pool))
}

/// v1.3.5 (bug do uso real): o último pedido do chat termina sozinho e o pool
/// assume sem silêncio. Antes o pedido que tocava ainda contava como "fila do
/// chat" (`_currentSong`), o sorteio só vinha depois do fim e o rádio do pedido
/// entrava no lugar. Agora o sorteado já é o próximo enquanto o último pedido
/// toca.
fn last_request_hands_over_to_pool(pool_before: &[&str], request_video: &str) -> Rig {
    let mut mock = Mock::new();
    mock.current = Some(item("a1", request_video, Some("Fulano")));
    let r = rig(mock, auth("tok1", "ref1"), settings(NightbotFallback::Radio, true));
    for v in pool_before {
        r.pool.pool_add(&titled(v, "do pool"), Some("antigo"));
    }
    r.wait("pedido entregue", |r| r.last_sent() == Some(vec![request_video.into()]));
    let req = r.last_tracks().remove(0);
    // O pedido começa: é o último do chat → o sorteado entra como próximo já.
    r.play(req.clone());
    r.wait("sorteado na fila enquanto o último pedido toca", |r| pool_track(r).is_some());
    let next = pool_track(&r).unwrap();
    assert_eq!(r.last_sent().unwrap().len(), 1, "só o sorteado (o pedido atual não é reenviado como pendente)");
    if pool_before.len() > 1 || pool_before.first() != Some(&request_video) {
        assert_ne!(next.video_id, request_video, "não repete a música que está tocando");
    }
    let st = r.handle.status();
    assert!(st.pool_active && st.pool_on, "{st:?}");
    // Fim natural: Finished antes da troca; o player já segue para o sorteado.
    r.finish(&req);
    r.play(next.clone());
    r.wait("pedido concluído no Nightbot", |r| r.count("/skip") == 1);
    assert!(r.played.lock().unwrap().is_empty(), "nada de resgate: o sorteado já estava na fila");
    r.wait("pedido entrou no pool", |r| r.pool_ids().contains(&request_video.to_owned()));
    // Sorteio contínuo: cada sorteado que começa traz o seguinte, sem parar.
    let mut cur = next;
    for k in 0..4 {
        r.wait("próximo sorteio", |r| pool_track(r).is_some_and(|t| t.request.as_ref().map(|q| &q.id) != cur.request.as_ref().map(|q| &q.id)));
        let nx = pool_track(&r).unwrap();
        if r.pool.pool_count() > 1 {
            assert_ne!(nx.video_id, cur.video_id, "volta {k}: sem repetir a atual com 2+ músicas");
        }
        r.finish(&cur);
        r.play(nx.clone());
        cur = nx;
    }
    assert_eq!(r.count("/skip"), 1, "pool não chama a API ao concluir");
    r
}

#[test]
fn nightbot_v135_pool_takes_over_with_one_song() {
    // Pool de 1 música (o próprio pedido): ela volta sorteada sem silêncio, sempre.
    let r = last_request_hands_over_to_pool(&["dQw4w9WgXcQ"], "dQw4w9WgXcQ");
    assert_eq!(r.pool_ids(), ["dQw4w9WgXcQ"]);
}

#[test]
fn nightbot_v135_pool_takes_over_with_two_songs() {
    // O cenário do uso real: 1 no pool enquanto o 2º pedido toca; 2 depois que ele termina.
    let r = last_request_hands_over_to_pool(&["fJ9rUzIMcZQ"], "dQw4w9WgXcQ");
    let mut ids = r.pool_ids();
    ids.sort();
    assert_eq!(ids, ["dQw4w9WgXcQ", "fJ9rUzIMcZQ"]);
}

/// Pool vazio até o fim do último pedido (ele é a 1ª música do pool): o player
/// puxa o rádio sozinho e essa faixa vira um sorteado na hora. Fim da fila
/// (`Stopped`) não é resgatado aqui: o ciclo entrega o sorteado ao player ocioso.
/// Pulado nunca dispara nada.
#[test]
fn nightbot_v135_pool_rescue_after_natural_end_with_empty_pool() {
    let mut mock = Mock::new();
    mock.current = Some(item("a1", "dQw4w9WgXcQ", Some("Fulano")));
    let r = rig(mock, auth("tok1", "ref1"), settings(NightbotFallback::Radio, true));
    r.wait("pedido entregue", |r| r.last_sent() == Some(vec!["dQw4w9WgXcQ".into()]));
    let req = r.last_tracks().remove(0);
    r.play(req.clone());
    r.wait("pool vazio: nada sorteado", |r| r.sent.lock().unwrap().len() >= 2);
    assert!(pool_track(&r).is_none());
    r.finish(&req);
    r.play(plain("pMt0tVdInfc")); // rádio do pedido
    r.wait("resgate tocou o pool já", |r| !r.played.lock().unwrap().is_empty());
    let t = r.played.lock().unwrap()[0].clone();
    assert_eq!((t.video_id.as_str(), t.request.as_ref().unwrap().source), ("dQw4w9WgXcQ", RequestSource::Pool));
    r.wait("pedido concluído", |r| r.count("/skip") == 1);
    assert!(r.handle.status().pool_active);

    // Pulado (sem Finished) com o pool cheio de novo: nenhum resgate.
    r.play(t.clone());
    r.mock.lock().unwrap().current = Some(item("b2", "fJ9rUzIMcZQ", Some("Ciclano")));
    r.wait("pedido novo fura o pool", |r| r.last_sent() == Some(vec!["fJ9rUzIMcZQ".into()]));
    let b2 = r.last_tracks().remove(0);
    r.play(b2.clone());
    r.play(plain("kJQP7kiw5Fk"));
    r.wait("b2 pulado", |r| r.count("/skip") == 2);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(r.played.lock().unwrap().len(), 1, "pulado não dispara o resgate");
    assert_eq!(r.pool_ids(), ["dQw4w9WgXcQ"], "pulado não entra no pool");
}

/// "Tocar pool agora": sorteia e toca já, segue sorteando, e um pedido novo do
/// chat assume logo depois da faixa atual. Pool vazio = erro visível, nada toca.
#[test]
fn nightbot_v135_pool_play_now_and_live_priority() {
    let r = rig(Mock::new(), auth("tok1", "ref1"), settings(NightbotFallback::Radio, true));
    r.wait("1º ciclo (fila vazia)", |r| r.last_sent() == Some(Vec::new()));
    r.handle.send(NbCmd::PoolPlayNow);
    r.wait("erro de pool vazio", |r| r.handle.status().error.as_deref() == Some("O pool da comunidade está vazio"));
    assert!(r.played.lock().unwrap().is_empty());

    for v in ["dQw4w9WgXcQ", "fJ9rUzIMcZQ", "kJQP7kiw5Fk"] {
        r.pool.pool_add(&titled(v, "do pool"), Some("chat"));
    }
    r.play(plain("pMt0tVdInfc")); // tocando algo da fila normal
    r.handle.send(NbCmd::PoolPlayNow);
    r.wait("sorteado tocado já", |r| !r.played.lock().unwrap().is_empty());
    let first = r.played.lock().unwrap()[0].clone();
    assert_eq!(first.request.as_ref().unwrap().source, RequestSource::Pool);
    assert!(r.handle.status().pool_active);
    // Começou: o ciclo seguinte já põe outro sorteado como próximo.
    r.play(first.clone());
    r.wait("sorteio contínuo", |r| pool_track(r).is_some_and(|t| t.video_id != first.video_id));
    // Pedido ao vivo: assume logo depois da atual (o sorteado pendente sai).
    r.mock.lock().unwrap().queue.push(item("c3", "9bZkp7q19f0", Some("Beltrano")));
    r.wait("pedido ao vivo na frente", |r| r.last_sent() == Some(vec!["9bZkp7q19f0".into()]));
    assert!(!r.handle.status().pool_active);
    assert_eq!(r.played.lock().unwrap().len(), 1, "o clique toca uma vez só");

    // Duplo clique numa música do pool: toca exatamente ela, já.
    r.handle.send(NbCmd::PoolPlay("kJQP7kiw5Fk".into()));
    r.wait("escolhida tocada", |r| r.played.lock().unwrap().len() == 2);
    let chosen = r.played.lock().unwrap()[1].clone();
    assert_eq!((chosen.video_id.as_str(), chosen.request.as_ref().unwrap().source), ("kJQP7kiw5Fk", RequestSource::Pool));
    // Já saiu do pool: erro visível, nada toca.
    r.handle.send(NbCmd::PoolPlay("XnQJbp5JpUs".into()));
    r.wait("erro de música fora do pool", |r| r.handle.status().error.as_deref() == Some("Essa música não está mais no pool"));
    assert_eq!(r.played.lock().unwrap().len(), 2);
}

/// Refresh de uso único sob carga: eventos e comandos chegando juntos de várias
/// threads enquanto a consulta está lenta nunca disparam duas renovações com o
/// mesmo refresh (o servidor revogaria tudo), nem marcam a sessão como quebrada.
#[test]
fn nightbot_refresh_rotation_is_single_flight() {
    let mut mock = Mock::new();
    mock.valid_token = "tok-do-servidor".into(); // o token salvo já não vale: 401 → refresh
    mock.queue = vec![item("c3", "kJQP7kiw5Fk", Some("Beltrano")), item("d4", "9bZkp7q19f0", Some("Fulano"))];
    mock.queue_delay = Duration::from_millis(120);
    let r = Arc::new(rig(mock, auth("expirado", "ref1"), settings(NightbotFallback::Radio, false)));
    let flood = |r: &Arc<Rig>| {
        let threads: Vec<_> = (0..4)
            .map(|k| {
                let r = r.clone();
                std::thread::spawn(move || {
                    for i in 0..5 {
                        let id = if (k + i) % 2 == 0 { "c3" } else { "d4" };
                        let mut t = plain(if id == "c3" { "kJQP7kiw5Fk" } else { "9bZkp7q19f0" });
                        t.request = Some(crate::models::SongRequest { id: id.into(), user: Some("X".into()), source: RequestSource::Queue });
                        r.play(t);
                        r.play(plain("pMt0tVdInfc"));
                    }
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
    };
    flood(&r);
    r.wait("1ª renovação", |r| r.saved.lock().unwrap().len() == 1);
    r.wait("fila esvaziada pelas conclusões", |r| r.mock.lock().unwrap().queue.is_empty());

    // O servidor invalida o access token no meio (revogado/expirado antes da hora).
    r.mock.lock().unwrap().valid_token = "outro".into();
    r.mock.lock().unwrap().queue.push(item("e5", "OPf0YbXqDm0", Some("Ciclano")));
    flood(&r);
    r.wait("2ª renovação", |r| r.saved.lock().unwrap().len() == 2);
    r.wait("pedido novo entregue com o token novo", |r| r.last_sent() == Some(vec!["OPf0YbXqDm0".into()]));

    let m = r.mock.lock().unwrap();
    assert!(!m.reuse_detected, "refresh reapresentado (corrida): {:?}", m.token_bodies);
    let used = |tok: &str| m.token_bodies.iter().filter(|b| b.contains(&format!("refresh_token={tok}"))).count();
    assert_eq!((used("ref1"), used("ref2"), m.rotations), (1, 1, 2), "{:?}", m.token_bodies);
    assert_eq!(
        r.saved.lock().unwrap().as_slice(),
        [("tok2".to_owned(), "ref2".to_owned()), ("tok3".to_owned(), "ref3".to_owned())],
        "cada par novo gravado (DPAPI no app)"
    );
    drop(m);
    assert!(r.handle.status().error.is_none(), "{:?}", r.handle.status());
}

/// 429 com `Retry-After`: nada sai antes do prazo (nem consulta, nem conclusão).
/// JSON quebrado não vira "fila vazia" (os pedidos ficam no app) e conexão
/// derrubada ao concluir é refeita no ciclo seguinte. Nada disso derruba a tarefa.
#[test]
fn nightbot_rate_limit_malformed_json_and_dropped_connection() {
    let mut mock = Mock::new();
    mock.current = Some(item("a1", "dQw4w9WgXcQ", Some("Fulano")));
    // pop: 1ª consulta = 429; 2ª = JSON quebrado; depois normal.
    mock.fail_queue = vec![Fail::Malformed, Fail::Status(429)];
    let r = rig(mock, auth("tok1", "ref1"), settings(NightbotFallback::Radio, false));
    r.wait("2 consultas (429 e JSON quebrado)", |r| r.count("/queue") >= 2);
    {
        let m = r.mock.lock().unwrap();
        let gap = m.times[1] - m.times[0];
        assert!(gap >= Duration::from_millis(1900), "consultou {gap:?} depois do 429 (Retry-After: 2)");
    }
    r.wait("erro de resposta inválida", |r| r.handle.status().error.is_some_and(|e| e.contains("inválida")));
    assert!(r.sent.lock().unwrap().iter().all(|v| !v.is_empty()) , "JSON quebrado não limpa a fila do app");
    r.wait("recupera e entrega", |r| r.last_sent() == Some(vec!["dQw4w9WgXcQ".into()]));
    let a1 = r.last_tracks().remove(0);

    // Concluir sob 429: adiado até o fim do prazo.
    r.mock.lock().unwrap().fail_queue = vec![Fail::Status(429)];
    let calls = r.mock.lock().unwrap().log.len();
    r.play(a1.clone());
    r.play(plain("pMt0tVdInfc"));
    r.wait("skip depois do prazo", |r| r.count("/skip") == 1);
    {
        let m = r.mock.lock().unwrap();
        let t429 = m.times[calls];
        let after: Vec<_> = m.times[calls + 1..].iter().map(|t| *t - t429).collect();
        assert!(after.iter().all(|d| *d >= Duration::from_millis(1900)), "chamada dentro do Retry-After: {after:?}");
    }

    // Conexão derrubada ao concluir: refeita no ciclo seguinte.
    r.mock.lock().unwrap().current = Some(item("b2", "fJ9rUzIMcZQ", Some("Ciclano")));
    r.wait("b2 entregue", |r| r.last_sent() == Some(vec!["fJ9rUzIMcZQ".into()]));
    let b2 = r.last_tracks().remove(0);
    r.mock.lock().unwrap().fail_queue = vec![Fail::Drop];
    r.play(b2);
    r.play(plain("pMt0tVdInfc"));
    r.wait("skip refeito depois da queda", |r| r.count("/skip") == 2);
    assert!(r.mock.lock().unwrap().current.is_none());
    r.wait("sem erro no fim", |r| r.handle.status().error.is_none());
}

/// "Navegador" de teste: segue o 302 do servidor OAuth local até o listener loopback
/// do app (como o navegador padrão faria) numa thread separada.
fn fake_browser(url: &str) -> anyhow::Result<()> {
    let url = url.to_owned();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let _ = rt.block_on(async { reqwest::Client::new().get(&url).send().await?.text().await });
    });
    Ok(())
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

/// OAuth de ponta a ponta pelo loopback: o navegador (de teste) segue o 302 do
/// servidor OAuth local até `127.0.0.1:<porta>/callback`, o `state` confere, o
/// código vira tokens, a gravação DPAPI não tem texto puro e a porta fica livre.
/// `state` forjado não encerra a espera (só o prazo) e negação falha sem trocar código.
#[test]
fn nightbot_oauth_loopback_end_to_end() {
    let mock = Arc::new(Mutex::new(Mock::new()));
    mock.lock().unwrap().valid_token.clear();
    let base = serve(mock.clone());
    let authorize = format!("{base}/oauth2/authorize");
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let api = NightbotApi::new(reqwest::Client::new(), base.clone());
    let port = free_port();
    let redirect = format!("http://127.0.0.1:{port}/callback");
    let connect = |timeout: Duration| {
        rt.block_on(super::oauth::connect_via(&api, &fake_browser, &authorize, timeout, "cid", "segredo-123", &redirect, super::api::SCOPES))
    };

    let t0 = Instant::now();
    let a = connect(Duration::from_secs(20)).unwrap();
    println!("autorizado em {:?}", t0.elapsed());
    assert_eq!((a.access_token.as_str(), a.refresh_token.as_str(), a.user.as_str()), ("tok1", "ref1", "MeuCanal"));
    assert_eq!((a.client_id.as_str(), a.client_secret.as_str(), a.redirect_uri.as_str()), ("cid", "segredo-123", redirect.as_str()));
    {
        let m = mock.lock().unwrap();
        let q = &m.authorize_queries[0];
        let state = form_value(q, "state").unwrap();
        assert!(state.len() == 32 && state.bytes().all(|b| b.is_ascii_hexdigit()), "state {state}");
        assert_eq!(form_value(q, "scope").as_deref(), Some(super::api::SCOPES));
        assert_eq!(form_value(q, "redirect_uri").as_deref(), Some(redirect.as_str()));
        assert!(!q.contains("segredo"), "segredo nunca vai para a URL de autorização");
        assert_eq!(m.token_bodies.len(), 1);
        assert!(m.token_bodies[0].contains("code=code1") && m.token_bodies[0].contains("client_secret=segredo-123"));
        let log: Vec<&String> = m.log.iter().filter(|l| !l.contains("favicon")).collect();
        assert_eq!(log, ["GET /oauth2/authorize", "POST /oauth2/token", "GET /1/me"]);
    }
    // Listener encerrado logo depois do retorno válido.
    std::net::TcpListener::bind(("127.0.0.1", port)).expect("porta do loopback liberada");

    // Gravação DPAPI do resultado.
    let dir = std::env::temp_dir().join(format!("ytm-nb-e2e-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join(super::token::FILE_NAME);
    super::token::save_to(&file, &a).unwrap();
    let raw = std::fs::read(&file).unwrap();
    for secret in ["segredo-123", "tok1", "ref1"] {
        assert!(!raw.windows(secret.len()).any(|w| w == secret.as_bytes()), "{secret} em texto no disco");
    }
    assert!(crate::auth::secure_store::is_owner_only(&file).unwrap());
    assert_eq!(super::token::load_from(&file).as_ref(), Some(&a));
    std::fs::remove_dir_all(&dir).unwrap();

    // `state` forjado: ignorado (400), a espera continua até o prazo; negação com o
    // `state` certo encerra na hora. Nenhum dos dois troca código.
    mock.lock().unwrap().authorize = Authorize::WrongState;
    let err = connect(Duration::from_secs(2)).unwrap_err();
    assert!(err.to_string().contains("tempo esgotado"), "state forjado: {err}");
    mock.lock().unwrap().authorize = Authorize::Denied;
    let t0 = Instant::now();
    let err = connect(Duration::from_secs(20)).unwrap_err();
    assert!(err.to_string().contains("negada") && t0.elapsed() < Duration::from_secs(5), "negação: {err}");
    assert_eq!(mock.lock().unwrap().token_bodies.len(), 1, "nenhuma troca de código depois da 1ª");
    // Redirect URI que não é loopback: recusado antes de abrir o navegador.
    let bad = rt.block_on(super::oauth::connect_via(&api, &fake_browser, &authorize, Duration::from_secs(1), "cid", "s", "https://exemplo.com/cb", super::api::SCOPES));
    assert!(bad.unwrap_err().to_string().contains("127.0.0.1"));
}

/// v1.4 de ponta a ponta com o **controlador real** (sem yt-dlp: a resolução falha
/// e o player para, mas a fila é a de verdade): o Song Request ativo põe o
/// sorteado do pool logo depois da atual; o usuário toca um álbum (a UI manda
/// `Activate(false)` e depois o `PlayTracks`): a fila do player vira exatamente o
/// álbum, continua assim depois de mais que um ciclo de consulta, e a próxima
/// faixa é a 2ª do álbum — nunca o pool.
#[test]
fn nightbot_v14_real_player_album_runs_without_pool_after_catalog_play() {
    use crate::audio::controller::{PlayerCmd, PlayerHandle};
    use crate::audio::resolver::{Resolver, Tools};
    let mock = Arc::new(Mutex::new(Mock::new()));
    let base = serve(mock.clone());
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let store = Arc::new(Store::in_memory(1).unwrap());
    let api = Arc::new(crate::api::innertube::InnerTube::new(crate::api::build_http_client().unwrap(), "pt", "BR"));
    let resolver = Arc::new(Resolver::with_tools(store.clone(), Tools::default()));
    let dir = std::env::temp_dir().join(format!("ytm-v14-ctx-{}", std::process::id()));
    let offline = crate::offline::Offline::new(store.clone(), dir.clone(), api.clone(), resolver.clone(), rt.handle().clone(), Arc::new(|| {}));
    let player = PlayerHandle::spawn(rt.handle(), api, resolver, offline, Settings { normalize: false, report_history: false, ..Default::default() }, Arc::new(|| {}));
    let (p1, p2) = (player.clone(), player.clone());
    store.pool_add(&plain("XnQJbp5JpUs"), Some("antigo"));
    let nb = NightbotHandle::spawn(
        rt.handle(),
        NightbotApi::new(reqwest::Client::new(), base),
        player.subscribe(),
        Box::new(move |reqs| p1.send(PlayerCmd::Requests(reqs))),
        Box::new(move |t| p2.send(PlayerCmd::PlayRequest(Box::new(t)))),
        Box::new(|_| {}),
        &settings(NightbotFallback::Radio, true),
        Some(auth("tok1", "ref1")),
        store.clone(),
        Arc::new(|| {}),
    );
    let ids = |p: &PlayerHandle| p.view().queue.items.iter().map(|t| t.video_id.clone()).collect::<Vec<_>>();
    let wait = |what: &str, cond: &dyn Fn() -> bool| {
        let t0 = Instant::now();
        while !cond() {
            assert!(t0.elapsed() < Duration::from_secs(9), "{what}: fila = {:?}", ids(&player));
            std::thread::sleep(Duration::from_millis(25));
        }
    };
    let t = |id: &str| Track { video_id: id.into(), title: id.into(), ..Default::default() };
    player.send(PlayerCmd::Restore(Box::new(crate::models::SavedPlayer {
        tracks: vec![t("pMt0tVdInfc"), t("kJQP7kiw5Fk")],
        index: Some(0),
        ..Default::default()
    })));
    wait("fila restaurada", &|| ids(&player).len() == 2);
    // Entrou na tela Song Request: ativa; com o chat vazio o pool assume como próximo.
    nb.send(NbCmd::Activate(true));
    wait("sorteado depois da atual", &|| ids(&player) == ["pMt0tVdInfc", "XnQJbp5JpUs", "kJQP7kiw5Fk"]);

    // Clique em "Reproduzir" num álbum: a UI desativa e depois toca.
    nb.send(NbCmd::Activate(false));
    let album = ["jNQXAC9IVRw", "9bZkp7q19f0", "fJ9rUzIMcZQ"];
    player.send(PlayerCmd::PlayTracks { tracks: album.iter().map(|id| t(id)).collect(), start: 0, shuffle: false, playlist_id: None });
    wait("fila = álbum", &|| ids(&player) == album && player.view().queue.index == Some(0));
    wait("tarefa inativa", &|| !nb.status().active);
    let polls = mock.lock().unwrap().log.iter().filter(|l| l.ends_with("/queue")).count();
    // Mais que um ciclo de consulta (5 s): nada volta para a fila do álbum.
    std::thread::sleep(Duration::from_millis(5600));
    assert_eq!(ids(&player), album, "nenhum pedido/pool injetado no álbum");
    assert_eq!(mock.lock().unwrap().log.iter().filter(|l| l.ends_with("/queue")).count(), polls, "inativo: sem consultar o chat");
    // A seguir vem a 2ª faixa do álbum.
    player.send(PlayerCmd::Next);
    wait("2ª faixa do álbum", &|| player.view().queue.index == Some(1));
    assert_eq!(player.view().current().map(|t| t.video_id.clone()).as_deref(), Some("9bZkp7q19f0"));
    let _ = std::fs::remove_dir_all(dir);
}

/// v1.5 (loop no Song Request): o player avisa que o pedido do chat não toca
/// (`PlayerEvent::Unavailable`). O pedido sai do Nightbot na hora (skip, era o
/// atual), não volta no ciclo seguinte, nunca entra no pool e a tela ganha um
/// aviso curto. Outro pedido da mesma música é pulado (DELETE) sem ir ao player.
#[test]
fn nightbot_v15_unavailable_request_is_finished_and_never_resent() {
    let mut mock = Mock::new();
    mock.current = Some(item("a1", "dQw4w9WgXcQ", Some("Fulano")));
    mock.queue = vec![item("b2", "fJ9rUzIMcZQ", Some("Ciclano"))];
    let r = rig(mock, auth("tok1", "ref1"), settings(NightbotFallback::Radio, true));
    r.wait("pedidos entregues", |r| r.last_sent() == Some(vec!["dQw4w9WgXcQ".into(), "fJ9rUzIMcZQ".into()]));
    let bad = r.last_tracks().remove(0);
    let before = r.sent.lock().unwrap().len();
    r.events.send(PlayerEvent::Unavailable(Box::new(bad.clone()))).unwrap();
    r.wait("skip do pedido indisponível", |r| r.log_has("POST /1/song_requests/queue/skip"));
    r.wait("ciclo seguinte sem ele", |r| r.last_sent() == Some(vec!["fJ9rUzIMcZQ".into()]));
    let notice = r.handle.status().notice_text(Instant::now()).map(str::to_owned).expect("aviso na tela");
    assert!(notice.contains("Pedido indisponível pulado") && notice.contains("@Fulano"), "{notice}");
    assert!(r.pool_ids().is_empty(), "indisponível nunca entra no pool");

    // Alguém pede a mesma música de novo: concluída no Nightbot sem voltar ao player.
    r.mock.lock().unwrap().queue.push(item("c3", "dQw4w9WgXcQ", Some("Beltrano")));
    r.wait("pedido repetido removido", |r| r.log_has("DELETE /1/song_requests/queue/c3"));
    let sends = r.sent.lock().unwrap().len();
    std::thread::sleep(Duration::from_millis(5_600)); // mais um ciclo de consulta
    let sent = r.sent.lock().unwrap().clone();
    assert!(sent.len() > sends, "consultou de novo");
    for batch in &sent[before..] {
        assert!(!batch.iter().any(|t| t.video_id == "dQw4w9WgXcQ"), "a música indisponível nunca voltou: {:?}", r.last_sent());
    }
    assert_eq!(r.count("/skip"), 1, "uma conclusão só: {:?}", r.mock.lock().unwrap().log);
}

/// v1.5: sorteado do pool que não toca é descartado e o próximo sorteio escolhe
/// outra música; com todas indisponíveis, o pool para de sortear (lista vazia) em
/// vez de reenviar a mesma em loop.
#[test]
fn nightbot_v15_unavailable_pool_track_is_dropped_from_the_draw() {
    let r = rig(Mock::new(), auth("tok1", "ref1"), settings(NightbotFallback::Radio, true));
    r.pool.pool_add(&plain("XnQJbp5JpUs"), Some("a"));
    r.pool.pool_add(&plain("jNQXAC9IVRw"), Some("b"));
    r.wait("1º sorteio", |r| r.last_sent().is_some_and(|v| v.len() == 1));
    let first = r.last_tracks().remove(0);
    assert_eq!(first.request.as_ref().unwrap().source, RequestSource::Pool);
    r.events.send(PlayerEvent::Unavailable(Box::new(first.clone()))).unwrap();
    r.wait("outro sorteado", |r| r.last_sent().is_some_and(|v| v.len() == 1 && v[0] != first.video_id));
    let second = r.last_tracks().remove(0);
    r.events.send(PlayerEvent::Unavailable(Box::new(second.clone()))).unwrap();
    r.wait("pool sem músicas tocáveis: nada a enviar", |r| r.last_sent() == Some(Vec::new()));
    let notice = r.handle.status().notice_text(Instant::now()).map(str::to_owned).unwrap_or_default();
    assert!(notice.contains("pool indisponível"), "{notice}");
    let n = r.sent.lock().unwrap().len();
    std::thread::sleep(Duration::from_millis(5_600));
    let sent = r.sent.lock().unwrap().clone();
    assert!(sent[n..].iter().all(|b| b.is_empty()), "nenhum reenvio das indisponíveis: {:?}", &sent[n..]);
    assert_eq!(r.pool_ids().len(), 2, "o pool continua com as duas (podem voltar a tocar noutra sessão)");
    assert!(!r.mock.lock().unwrap().log.iter().any(|l| l.contains("skip") || l.starts_with("DELETE")), "pool não chama a API");
}

/// Todo envio ao player desde o lote `from` (para conferir que nada volta).
fn sent_since(r: &Rig, from: usize) -> Vec<Vec<String>> {
    r.sent.lock().unwrap()[from..].iter().map(|b| b.iter().map(|t| t.video_id.clone()).collect()).collect()
}

/// v1.5: remover à mão um pedido do chat tira o item **do servidor** (DELETE na fila
/// do Nightbot) e o ciclo seguinte de polling, logo depois, não o traz de volta.
/// Se a API recusar, o aviso aparece na tela e o item mesmo assim não volta ao app.
#[test]
fn nightbot_v15_manual_removal_reaches_the_server_and_polling_does_not_bring_it_back() {
    let mut mock = Mock::new();
    mock.current = Some(item("a1", "dQw4w9WgXcQ", Some("Fulano")));
    mock.queue = vec![item("b2", "fJ9rUzIMcZQ", Some("Ciclano")), item("c3", "9bZkp7q19f0", Some("Beltrano"))];
    let r = rig(mock, auth("tok1", "ref1"), settings(NightbotFallback::Radio, false));
    r.wait("pedidos entregues", |r| r.last_sent().is_some_and(|v| v.len() == 3));
    let tracks = r.last_tracks();
    let from = r.sent.lock().unwrap().len();
    r.handle.send(NbCmd::Remove(Box::new(tracks[1].clone())));
    r.wait("DELETE no servidor", |r| r.log_has("DELETE /1/song_requests/queue/b2"));
    assert!(!r.mock.lock().unwrap().queue.iter().any(|i| i["_id"] == "b2"), "saiu da fila do Nightbot");
    // O polling roda logo depois (≈1 s) e de novo no intervalo normal.
    r.wait("ciclo logo após a remoção", |r| r.sent.lock().unwrap().len() > from);
    std::thread::sleep(Duration::from_millis(5_600));
    let after = sent_since(&r, from);
    assert!(after.len() >= 2, "pelo menos dois ciclos depois: {after:?}");
    assert!(after.iter().all(|b| !b.contains(&"fJ9rUzIMcZQ".to_owned())), "o removido nunca voltou: {after:?}");

    // API recusa o DELETE de vez (400; 401/403 renovam o token e refazem): aviso
    // claro na tela; o item continua fora do app.
    r.mock.lock().unwrap().fail_finish = Some(400);
    let from = r.sent.lock().unwrap().len();
    r.handle.send(NbCmd::Remove(Box::new(tracks[2].clone())));
    r.wait("aviso da recusa", |r| r.handle.status().notice_text(Instant::now()).is_some_and(|n| n.contains("recusou")));
    assert!(r.mock.lock().unwrap().queue.iter().any(|i| i["_id"] == "c3"), "o servidor recusou: segue lá");
    std::thread::sleep(Duration::from_millis(5_600));
    let after = sent_since(&r, from);
    assert!(!after.is_empty() && after.iter().all(|b| !b.contains(&"9bZkp7q19f0".to_owned())), "nem assim voltou: {after:?}");
}

/// v1.5: pedido indisponível com o Nightbot fora do ar na hora: a conclusão é
/// adiada (aviso na tela), refeita no ciclo seguinte (skip no servidor) e o pedido
/// não volta ao player em nenhum ciclo.
#[test]
fn nightbot_v15_unavailable_completion_is_retried_after_a_network_drop() {
    let mut mock = Mock::new();
    mock.current = Some(item("a1", "dQw4w9WgXcQ", Some("Fulano")));
    mock.queue = vec![item("b2", "fJ9rUzIMcZQ", Some("Ciclano"))];
    let r = rig(mock, auth("tok1", "ref1"), settings(NightbotFallback::Radio, false));
    r.wait("pedidos entregues", |r| r.last_sent().is_some_and(|v| v.len() == 2));
    let bad = r.last_tracks().remove(0);
    let from = r.sent.lock().unwrap().len();
    r.mock.lock().unwrap().fail_queue = vec![Fail::Drop]; // o GET do `finish` cai
    r.events.send(PlayerEvent::Unavailable(Box::new(bad))).unwrap();
    r.wait("aviso de conclusão adiada", |r| r.handle.status().notice_text(Instant::now()).is_some_and(|n| n.contains("conexão")));
    r.wait("skip refeito no servidor", |r| r.log_has("POST /1/song_requests/queue/skip"));
    std::thread::sleep(Duration::from_millis(5_600));
    let after = sent_since(&r, from);
    assert!(!after.is_empty() && after.iter().all(|b| !b.contains(&"dQw4w9WgXcQ".to_owned())), "{after:?}");
    assert_eq!(r.count("/skip"), 1, "um skip só (o da conclusão adiada)");
}

/// v1.5: sorteado do pool removido à mão não volta com outro id no sorteio
/// seguinte, nem com o pool de uma música só.
#[test]
fn nightbot_v15_removed_pool_track_is_not_drawn_again() {
    let r = rig(Mock::new(), auth("tok1", "ref1"), settings(NightbotFallback::Radio, true));
    r.pool.pool_add(&plain("XnQJbp5JpUs"), Some("a"));
    r.wait("sorteado entregue", |r| r.last_sent() == Some(vec!["XnQJbp5JpUs".into()]));
    let drawn = r.last_tracks().remove(0);
    let from = r.sent.lock().unwrap().len();
    r.handle.send(NbCmd::Remove(Box::new(drawn)));
    r.wait("nada a sortear", |r| r.last_sent() == Some(Vec::new()));
    std::thread::sleep(Duration::from_millis(5_600));
    let after = sent_since(&r, from);
    assert!(after.iter().all(|b| b.is_empty()), "o pool não devolveu a removida: {after:?}");
    assert_eq!(r.pool_ids(), ["XnQJbp5JpUs"], "continua salva no pool (só não volta nesta sessão)");
}

fn current_id(r: &Rig) -> Option<String> {
    r.mock.lock().unwrap().current.as_ref().and_then(|c| c["_id"].as_str().map(str::to_owned))
}

fn queue_ids(r: &Rig) -> Vec<String> {
    r.mock.lock().unwrap().queue.iter().filter_map(|i| i["_id"].as_str().map(str::to_owned)).collect()
}

/// v1.6.0, revisto na v1.8.0 com o servidor real: com o player do Nightbot
/// **aberto** tocando um item do AutoDJ (playlist, sem quem pediu), o pedido que
/// começa a tocar no app vira a música atual (`skip` = "Next Song", sem `promote`
/// porque já é o 1º), e terminar/pular avança o Nightbot pelo `skip` (o próximo
/// pedido vira o atual). Nenhum `DELETE`: a fila do Nightbot anda como com o
/// player dele. (Com o player fechado não há atual e a API não começa a fila:
/// `nightbot_v18_closed_player_*`.)
#[test]
fn nightbot_v16_queue_request_becomes_the_current_song() {
    let mut mock = Mock::new();
    mock.current = Some(item("p0", "OPf0YbXqDm0", None)); // AutoDJ tocando no player do Nightbot
    mock.queue = vec![item("a1", "dQw4w9WgXcQ", Some("Fulano")), item("b2", "fJ9rUzIMcZQ", Some("Ciclano"))];
    let r = rig(mock, auth("tok1", "ref1"), settings(NightbotFallback::Radio, false));
    r.wait("pedidos entregues", |r| r.last_sent() == Some(vec!["dQw4w9WgXcQ".into(), "fJ9rUzIMcZQ".into()]));
    let reqs = r.last_tracks();
    assert!(reqs.iter().all(|t| t.request.as_ref().unwrap().source == RequestSource::Queue));
    assert_eq!(current_id(&r).as_deref(), Some("p0"), "Nightbot tocando o AutoDJ");

    r.play(reqs[0].clone());
    r.wait("a1 é a música atual no Nightbot", |r| current_id(r).as_deref() == Some("a1"));
    assert_eq!(queue_ids(&r), ["b2"]);
    assert!(!r.log_has("POST /1/song_requests/queue/a1/promote"), "já era o 1º da fila");

    // Fim/"Próxima": o skip da conclusão já faz de b2 a atual; o claim só confere.
    r.play(reqs[1].clone());
    r.wait("b2 é a música atual", |r| current_id(r).as_deref() == Some("b2"));
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(r.count("/skip"), 2, "um skip para começar a1 e um para concluí-lo");

    // O último pedido terminou e entrou uma faixa normal: o Nightbot fica sem atual.
    r.play(plain("pMt0tVdInfc"));
    r.wait("Nightbot sem música atual", |r| r.count("/skip") == 3 && current_id(r).is_none());
    let log = r.mock.lock().unwrap().log.clone();
    assert!(!log.iter().any(|l| l.starts_with("DELETE")), "nada apagado da fila: {log:?}");
    assert!(r.handle.status().notice.is_none());
}

/// v1.6.0: pedido tocado fora de ordem (duplo clique na tela Song Request) é
/// promovido antes do `skip`, sem tirar os outros da fila (atual = AutoDJ, player do
/// Nightbot aberto); com a atual sendo o pedido de outra pessoa que ainda vai tocar,
/// nada é pulado nem promovido.
#[test]
fn nightbot_v16_out_of_order_request_is_promoted_and_someone_elses_current_is_kept() {
    let mut mock = Mock::new();
    mock.current = Some(item("p0", "OPf0YbXqDm0", None));
    mock.queue = vec![
        item("a1", "dQw4w9WgXcQ", Some("Fulano")),
        item("b2", "fJ9rUzIMcZQ", Some("Ciclano")),
        item("c3", "9bZkp7q19f0", Some("Beltrano")),
    ];
    let r = rig(mock, auth("tok1", "ref1"), settings(NightbotFallback::Radio, false));
    r.wait("pedidos entregues", |r| r.last_sent().is_some_and(|v| v.len() == 3));
    let c3 = r.last_tracks().remove(2);
    r.play(c3);
    r.wait("c3 é a música atual", |r| current_id(r).as_deref() == Some("c3"));
    assert!(r.log_has("POST /1/song_requests/queue/c3/promote"), "promovido antes do skip");
    assert_eq!(queue_ids(&r), ["a1", "b2"], "os outros pedidos continuam na fila, na ordem");

    // Outra sessão: a atual do Nightbot é o pedido de Fulano (ainda vai tocar), mas o
    // usuário tocou antes o de Ciclano: o de Fulano não é pulado.
    let mut mock = Mock::new();
    mock.current = Some(item("a1", "dQw4w9WgXcQ", Some("Fulano")));
    mock.queue = vec![item("b2", "fJ9rUzIMcZQ", Some("Ciclano"))];
    let r = rig(mock, auth("tok1", "ref1"), settings(NightbotFallback::Radio, false));
    r.wait("pedidos entregues", |r| r.last_sent().is_some_and(|v| v.len() == 2));
    let b2 = r.last_tracks().remove(1);
    let gets = r.count("/1/song_requests/queue");
    r.play(b2);
    r.wait("claim conferiu a fila", |r| r.count("/1/song_requests/queue") > gets);
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(current_id(&r).as_deref(), Some("a1"), "atual de outra pessoa mantida");
    assert_eq!(r.count("/skip"), 0);
    assert!(!r.mock.lock().unwrap().log.iter().any(|l| l.ends_with("/promote")));
}

/// v1.8.0 — causa-raiz do "o Nightbot não recebe a música atual", medida na conta
/// real em 02/12/2026: com o player do Nightbot fechado não há `_currentSong` e a API
/// v1 não começa a fila (`skip` = 400 "no song currently playing"). Antes o app
/// mandava `promote`+`skip`, recebia o 400 e desligava a música atual na sessão
/// inteira, sem aviso — nem abrindo o player depois ela voltava. Agora: nenhum
/// `promote`/`skip`, um aviso só, conclusão por `DELETE`, e quando o player abre
/// (há uma atual, do AutoDJ) o pedido seguinte vira a atual.
#[test]
fn nightbot_v18_closed_player_no_current_song_calls_and_recovers_when_it_opens() {
    let mut mock = Mock::new();
    mock.queue = vec![item("a1", "dQw4w9WgXcQ", Some("Fulano")), item("b2", "fJ9rUzIMcZQ", Some("Ciclano"))];
    let r = rig(mock, auth("tok1", "ref1"), settings(NightbotFallback::Radio, false));
    r.wait("pedidos entregues", |r| r.last_sent().is_some_and(|v| v.len() == 2));
    let reqs = r.last_tracks();
    r.play(reqs[0].clone());
    r.wait("situação nas Configurações", |r| r.handle.status().native == NativeSong::Idle);
    assert!(r.handle.status().notice.is_none(), "v2.1.2: nada na tela Song Request");
    r.play(reqs[1].clone());
    r.wait("a1 concluído por DELETE", |r| r.log_has("DELETE /1/song_requests/queue/a1"));
    std::thread::sleep(Duration::from_millis(400));
    {
        let log = r.mock.lock().unwrap().log.clone();
        assert!(!log.iter().any(|l| l.ends_with("/skip") || l.ends_with("/promote")), "nenhum skip/promote inútil: {log:?}");
    }
    assert_eq!(queue_ids(&r), ["b2"]);

    // O streamer abre o player do Nightbot (AutoDJ tocando) e chega um pedido novo:
    // a tentativa não ficou desligada na sessão.
    {
        let mut m = r.mock.lock().unwrap();
        m.current = Some(item("p0", "OPf0YbXqDm0", None));
        m.queue.push(item("c3", "9bZkp7q19f0", Some("Beltrano")));
    }
    r.wait("c3 entregue", |r| r.last_sent().is_some_and(|v| v.iter().any(|x| x == "9bZkp7q19f0")));
    let c3 = r.last_tracks().into_iter().find(|t| t.video_id == "9bZkp7q19f0").unwrap();
    r.play(c3);
    r.wait("c3 é a música atual", |r| current_id(r).as_deref() == Some("c3"));
    assert!(r.log_has("DELETE /1/song_requests/queue/b2"), "b2 (fila de lá) concluído por DELETE");
    assert_eq!(r.count("/skip"), 1, "um skip só: o que trocou o AutoDJ por c3");
}

/// v1.8.0, DIAGNÓSTICO AO VIVO na conta do Nightbot conectada no app (`nightbot.dat`):
/// mede o que a API v1 não documenta e o que os mocks supõem — se um pedido vira a
/// música atual sozinho (Q1), com `skip` e em quanto tempo a leitura reflete (Q2), com
/// `play` (Q3); se o `_id` da fila é o mesmo na atual (Q5, os itens são reconhecidos);
/// o que `DELETE` faz com a atual (Q8); e o que fica como atual depois do último
/// `skip` com a fila vazia: nada ou AutoDJ (Q7). Só roda com a fila do canal vazia e
/// sem pedido real como atual; pede 2 músicas como o dono do canal e as tira no fim.
/// **Feche o player do Nightbot (navegador/OBS) antes**: aberto, ele tocaria as
/// músicas de teste. Tokens renovados são salvos (feche o app antes também).
/// Com `YTM_NB_PARK_FILE=<arquivo>` (só com autorização do dono), pedidos **do próprio
/// dono do canal** que estiverem na fila são anotados no arquivo, tirados antes e
/// pedidos de novo no fim, na mesma ordem (mesmo se o diagnóstico falhar); pedido de
/// outra pessoa ou uma atual real continuam recusando o teste.
/// `cargo test live_nightbot_v18_current_song_diagnostics -- --ignored --nocapture`
#[test]
#[ignore = "mexe na fila real de pedidos do canal do Nightbot conectado"]
fn live_nightbot_v18_current_song_diagnostics() {
    use super::api::QueueState;
    use super::provider::{Finish, NightbotProvider, SongRequestProvider};

    /// Tira da fila os pedidos do dono do canal (anotados antes em `YTM_NB_PARK_FILE`);
    /// `parked` recebe o videoId de cada um que saiu de fato, em ordem.
    async fn park(nb: &mut NightbotProvider, parked: &mut Vec<String>) {
        let Ok(file) = std::env::var("YTM_NB_PARK_FILE") else { return };
        let st = nb.queue().await.expect("ler a fila");
        if st.queue.is_empty() {
            return;
        }
        let channel = nb.verify().await.expect("ler o canal (GET /1/me)");
        assert!(st.current.as_ref().is_none_or(|c| c.user.is_none()), "há um pedido como atual: não estaciono");
        let videos: Vec<String> = st
            .queue
            .iter()
            .map(|i| {
                assert!(i.user.as_deref().is_some_and(|u| u.eq_ignore_ascii_case(&channel)), "só estaciono pedidos do dono do canal");
                i.video_id.clone().expect("só estaciono pedidos do YouTube")
            })
            .collect();
        std::fs::write(&file, videos.join("\n")).expect("anotar os pedidos estacionados");
        for (i, v) in st.queue.iter().zip(&videos) {
            assert_eq!(nb.finish(&i.id).await.expect("tirar o pedido estacionado"), Finish::Deleted);
            parked.push(v.clone());
        }
        println!("estacionados: {} pedido(s) do dono do canal", parked.len());
        tokio::time::sleep(Duration::from_secs(1)).await;
    }

    /// Pede de novo, na ordem, o que [`park`] tirou. `true` = todos voltaram.
    async fn unpark(nb: &mut NightbotProvider, parked: &[String]) -> bool {
        if parked.is_empty() {
            return true;
        }
        let mut ok = true;
        for v in parked {
            if let Err(e) = nb.add_for_test(&format!("https://youtu.be/{v}")).await {
                println!("devolver {v}: recusado ({e})");
                ok = false;
            }
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
        match nb.queue().await {
            Ok(st) => {
                let back: Vec<&str> = st.queue.iter().filter_map(|i| i.video_id.as_deref()).collect();
                let cur = st.current.as_ref().and_then(|c| c.video_id.as_deref());
                println!("devolvidos: atual = {cur:?}, fila = {back:?} (antes: {parked:?})");
            }
            Err(e) => println!("devolvidos: não consegui reler a fila ({e})"),
        }
        if ok {
            if let Ok(file) = std::env::var("YTM_NB_PARK_FILE") {
                let _ = std::fs::remove_file(file);
            }
        }
        ok
    }

    async fn snap(nb: &mut NightbotProvider, label: &str, ours: &[String]) -> QueueState {
        let st = nb.queue().await.expect("ler a fila");
        let tag = |id: &str| ours.iter().position(|x| x == id).map(|i| ["A", "B"][i].to_owned()).unwrap_or_else(|| "outro".into());
        let cur = match &st.current {
            None => "nenhuma".to_owned(),
            Some(c) => format!("{} ({})", tag(&c.id), if c.user.is_some() { "com quem pediu" } else { "sem user/AutoDJ" }),
        };
        let q: Vec<String> = st.queue.iter().map(|i| tag(&i.id)).collect();
        println!("{label:<42} atual = {cur:<26} fila = {q:?}");
        st
    }

    let auth = super::token::load().expect("conecte o Nightbot no app antes (Configurações > Integrações)");
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let http = crate::api::build_http_client().expect("cliente HTTP");
    let save: super::provider::TokenSaver = Box::new(|a| {
        super::token::save(a).expect("salvar o token renovado");
    });
    let mut nb = NightbotProvider::new(NightbotApi::new(http, super::api::API_BASE), save, Some(auth));
    let mut parked = Vec::new();
    let mut added: Vec<String> = Vec::new(); // ids de A e B: saem no fim mesmo se o diagnóstico falhar
    let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| rt.block_on(async {
        park(&mut nb, &mut parked).await;
        let wait = |s: u64| tokio::time::sleep(Duration::from_secs(s));
        let st = snap(&mut nb, "antes", &[]).await;
        assert!(st.requests_enabled, "ligue os pedidos de música no painel do Nightbot");
        assert!(st.queue.is_empty(), "a fila do canal precisa estar vazia (o teste não mexe em pedidos reais)");
        assert!(st.current.as_ref().is_none_or(|c| c.user.is_none()), "há um pedido real como atual: rode com a fila parada");

        // Q1: pedido com a fila parada vira a atual sozinho?
        let a = nb.add_for_test("https://youtu.be/dQw4w9WgXcQ").await.expect("pedir a 1ª música");
        added.push(a.id.clone());
        let b = nb.add_for_test("https://youtu.be/fJ9rUzIMcZQ").await.expect("pedir a 2ª música");
        added.push(b.id.clone());
        let ours = vec![a.id.clone(), b.id.clone()];
        snap(&mut nb, "Q1 logo depois de pedir A e B", &ours).await;
        wait(2).await;
        let st = snap(&mut nb, "Q1 +2 s", &ours).await;
        let mut via = "sozinho";
        let mut a_current = st.current.as_ref().is_some_and(|c| c.id == a.id);

        // Q2: `skip` com a atual vazia (ou AutoDJ) começa a fila? Em quanto tempo aparece?
        // (02/12/2026: com a atual vazia o Nightbot recusa — 400 "no song currently playing".)
        let mut skip_err = "nenhum".to_owned();
        if !a_current && st.current.as_ref().is_none_or(|c| c.user.is_none()) {
            via = "skip";
            if let Err(e) = nb.make_current(&a.id, st.queue.first().is_some_and(|q| q.id != a.id)).await {
                println!("Q2 promote+skip: recusado ({e})");
                skip_err = e.to_string();
            }
            snap(&mut nb, "Q2 skip: leitura imediata", &ours).await;
            wait(1).await;
            snap(&mut nb, "Q2 skip: +1 s", &ours).await;
            wait(2).await;
            let st = snap(&mut nb, "Q2 skip: +3 s", &ours).await;
            a_current = st.current.as_ref().is_some_and(|c| c.id == a.id);
        }
        // Q3: o skip não começou a fila — `play` começa?
        if !a_current {
            via = "play";
            match nb.play_for_test().await {
                Ok(()) => println!("Q3 play: aceito (200)"),
                Err(e) => println!("Q3 play: recusado ({e})"),
            }
            wait(2).await;
            let st = snap(&mut nb, "Q3 play: +2 s", &ours).await;
            a_current = st.current.as_ref().is_some_and(|c| c.id == a.id);
        }

        // Q8: `DELETE` na atual: esvazia a atual sem avançar, avança para B, ou recusa?
        let mut delete_on_current = "não medido".to_owned();
        if a_current {
            let r = nb.delete_for_test(&a.id).await;
            wait(1).await;
            let st = snap(&mut nb, "Q8 depois do DELETE na atual", &ours).await;
            delete_on_current = match (&r, &st.current) {
                (Err(e), _) => format!("recusado ({e})"),
                (Ok(()), None) => "esvazia a atual (não avança)".into(),
                (Ok(()), Some(c)) if c.id == b.id => "avança para o próximo".into(),
                (Ok(()), Some(c)) if c.id == a.id => "não muda nada".into(),
                (Ok(()), Some(_)) => "outra atual".into(),
            };
        }

        // Q6/Q7: B como atual e o último `skip` (fila vazia): sobra nada ou o AutoDJ?
        let st = nb.queue().await.unwrap();
        let free = st.current.as_ref().is_none_or(|c| c.user.is_none() || ours.contains(&c.id));
        if st.queue.iter().any(|q| q.id == b.id) && free {
            if let Err(e) = nb.make_current(&b.id, st.queue.first().is_some_and(|q| q.id != b.id)).await {
                println!("Q6 promote+skip de B: recusado ({e})");
            }
            wait(1).await;
            snap(&mut nb, "Q6 B depois de promote+skip", &ours).await;
        }
        let st = nb.queue().await.unwrap();
        let mut after_last = "não medido".to_owned();
        if st.current.as_ref().is_some_and(|c| c.id == b.id) && st.queue.is_empty() {
            if let Err(e) = nb.finish(&b.id).await {
                println!("Q7 skip de B com a fila vazia: recusado ({e})");
            }
            wait(1).await;
            let st = snap(&mut nb, "Q7 depois do último skip", &ours).await;
            after_last = match &st.current {
                None => "nenhuma".into(),
                Some(c) if c.user.is_none() => "item do AutoDJ (playlist)".into(),
                Some(_) => "outro pedido".into(),
            };
        }

        println!(
            "RESULTADO: A virou a atual = {a_current} (via {via}; erro do skip = {skip_err}); DELETE na atual = {delete_on_current}; depois do último skip = {after_last}"
        );
    })));
    // Limpeza sempre (mesmo com o diagnóstico falhando no meio): tira A e B (skip se
    // atual, DELETE se na fila) ANTES de devolver os estacionados, que voltam na frente.
    let clean = rt.block_on(async {
        for id in &added {
            if let Err(e) = nb.finish(id).await {
                println!("limpeza: tirar item de teste falhou ({e})");
            }
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
        let st = snap(&mut nb, "limpo", &added).await;
        !st.queue.iter().any(|q| added.contains(&q.id)) && !st.current.as_ref().is_some_and(|c| added.contains(&c.id))
    });
    let restored = rt.block_on(unpark(&mut nb, &parked));
    if let Err(p) = run {
        std::panic::resume_unwind(p);
    }
    assert!(clean, "item de teste ficou na fila ou como atual");
    assert!(restored, "algum pedido estacionado não voltou: veja YTM_NB_PARK_FILE");
}

/// v1.8.0, LEITURA AO VIVO (não muda nada): o estado da fila de pedidos do canal
/// conectado — atual, itens na fila, quem pediu (dono do canal ou outra pessoa) e o
/// provedor. Serve para ver por que o diagnóstico acima se recusou a rodar.
/// `cargo test live_nightbot_v18_queue_snapshot -- --ignored --nocapture`
#[test]
#[ignore = "lê a fila real de pedidos do canal do Nightbot conectado"]
fn live_nightbot_v18_queue_snapshot() {
    use super::api::QueueItem;
    use super::provider::{NightbotProvider, SongRequestProvider};

    let auth = super::token::load().expect("conecte o Nightbot no app antes (Configurações > Integrações)");
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let http = crate::api::build_http_client().expect("cliente HTTP");
    let save: super::provider::TokenSaver = Box::new(|a| {
        super::token::save(a).expect("salvar o token renovado");
    });
    let mut nb = NightbotProvider::new(NightbotApi::new(http, super::api::API_BASE), save, Some(auth));
    rt.block_on(async {
        let channel = nb.verify().await.expect("ler o canal (GET /1/me)");
        let st = nb.queue().await.expect("ler a fila");
        let who = |i: &QueueItem| match i.user.as_deref() {
            None => "sem quem pediu (playlist/AutoDJ)",
            Some(u) if u.eq_ignore_ascii_case(&channel) => "dono do canal",
            Some(_) => "outra pessoa",
        };
        let line = |i: &QueueItem| {
            let secs = i.duration.map(|d| d.as_secs()).unwrap_or(0);
            format!("{} — {} [{}, {}:{:02}, {}]", i.title, i.artist, i.provider, secs / 60, secs % 60, who(i))
        };
        println!("pedidos ligados = {}", st.requests_enabled);
        println!("atual = {}", st.current.as_ref().map(line).unwrap_or_else(|| "nenhuma".into()));
        for (n, i) in st.queue.iter().enumerate() {
            println!("fila {}: {}", n + 1, line(i));
        }
    });
}

/// v1.7: moderação de ponta a ponta — blacklist (música e artista), cooldown por
/// pessoa e anti-repetição recusam o pedido (DELETE no Nightbot, aviso na tela, nunca
/// no player); o dono do canal fica fora do cooldown; SoundCloud fica no Nightbot com
/// um aviso só; o pool não sorteia música bloqueada.
#[test]
fn nightbot_v17_moderation_blacklist_cooldown_repeat_and_foreign() {
    let mut mock = Mock::new();
    let mut sc = item("s2", "123456789", Some("Beltrano"));
    sc["track"]["provider"] = json!("soundcloud");
    let mut bad_artist = item("r9", "kJQP7kiw5Fk", Some("Ana"));
    bad_artist["track"]["artist"] = json!("Banda Proibida - Topic");
    mock.queue = vec![
        item("b1", "dQw4w9WgXcQ", Some("Fulano")),  // música bloqueada
        sc,                                         // SoundCloud
        item("c1", "fJ9rUzIMcZQ", Some("Ciclano")), // ok
        item("c2", "9bZkp7q19f0", Some("Ciclano")), // cooldown
        item("e1", "XnQJbp5JpUs", Some("Eva")),     // tocou há pouco
        item("o1", "jNQXAC9IVRw", Some("MeuCanal")), // dono: fora do cooldown
        item("o2", "OPf0YbXqDm0", Some("MeuCanal")),
        bad_artist, // artista bloqueado
    ];
    let mut s = settings(NightbotFallback::Radio, true);
    s.nightbot_user_cooldown_min = 10;
    s.nightbot_repeat_min = 30;
    let mock = Arc::new(Mutex::new(mock));
    let base = serve(mock.clone());
    // Banco preparado antes da tarefa começar (blacklist + histórico).
    let store = Arc::new(Store::in_memory(1).unwrap());
    assert!(store.blacklist_add(crate::models::BlockKind::Video, "dQw4w9WgXcQ", "Never Gonna"));
    assert!(store.blacklist_add(crate::models::BlockKind::Artist, "Banda Proibida", "Banda Proibida"));
    assert!(!store.blacklist_add(crate::models::BlockKind::Video, "../x", "lixo"), "videoId inválido recusado");
    store.record_play(&plain("XnQJbp5JpUs"));
    let mut old = plain("fJ9rUzIMcZQ");
    old.title = "antiga".into();
    store.record_play_at(&old, (now_unix() - 3 * 3600) as i64); // fora da janela de 30 min
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let (events, rx) = broadcast::channel(64);
    let sent: Arc<Mutex<Vec<Vec<Track>>>> = Arc::default();
    let s1 = sent.clone();
    let handle = NightbotHandle::spawn(
        rt.handle(),
        NightbotApi::new(reqwest::Client::new(), base),
        rx,
        Box::new(move |reqs| s1.lock().unwrap().push(reqs)),
        Box::new(|_| {}),
        Box::new(|_| {}),
        &s,
        Some(auth("tok1", "ref1")),
        store.clone(),
        Arc::new(|| {}),
    );
    handle.send(NbCmd::Activate(true));
    let r = Rig { mock, handle, events, sent, played: Arc::default(), saved: Arc::default(), pool: store, _rt: rt };
    r.wait("só os aceitos chegam ao player", |r| {
        r.last_sent() == Some(vec!["fJ9rUzIMcZQ".into(), "jNQXAC9IVRw".into(), "OPf0YbXqDm0".into()])
    });
    for id in ["b1", "c2", "e1", "r9"] {
        r.wait("recusado sai do Nightbot", |r| r.log_has(&format!("DELETE /1/song_requests/queue/{id}")));
    }
    assert!(!r.log_has("DELETE /1/song_requests/queue/s2"), "SoundCloud fica no Nightbot");
    for id in ["c1", "o1", "o2"] {
        assert!(!r.log_has(&format!("DELETE /1/song_requests/queue/{id}")), "{id} foi aceito");
    }
    let st = r.handle.status();
    let texts: Vec<&str> = st.ignored_recent(Instant::now()).collect();
    assert_eq!(texts.len(), 5, "{texts:?}");
    assert!(texts.iter().any(|t| t.contains("@Beltrano") && t.contains("SoundCloud")), "{texts:?}");
    assert!(texts.iter().any(|t| t.contains("@Fulano") && t.contains("bloqueada")));
    assert!(texts.iter().any(|t| t.contains("@Ciclano") && t.contains("pode pedir de novo em 10 min")));
    assert!(texts.iter().any(|t| t.contains("@Eva") && t.contains("últimos 30 min")));
    assert!(texts.iter().any(|t| t.contains("@Ana") && t.contains("Banda Proibida")));
    // Ciclos seguintes: nada é reavaliado nem avisado de novo.
    let n = r.sent.lock().unwrap().len();
    r.wait("outro ciclo", |r| r.sent.lock().unwrap().len() > n + 1);
    assert_eq!(r.handle.status().ignored.len(), 5, "aviso do SoundCloud não repete");
    assert_eq!(r.last_sent(), Some(vec!["fJ9rUzIMcZQ".into(), "jNQXAC9IVRw".into(), "OPf0YbXqDm0".into()]));

    // Pool com uma música bloqueada: só a outra é sorteada.
    {
        let mut m = r.mock.lock().unwrap();
        m.queue.retain(|i| i["track"]["provider"] != "youtube");
    }
    let mut ok = plain("CevxZvSJLk8");
    ok.duration = Some(Duration::from_secs(200));
    r.pool.pool_add(&plain("dQw4w9WgXcQ"), Some("x"));
    r.pool.pool_add(&ok, Some("y"));
    r.handle.send(NbCmd::BlacklistChanged);
    for _ in 0..3 {
        r.wait("sorteio", |r| r.last_sent().is_some_and(|v| v.len() == 1));
        assert_eq!(r.last_sent().unwrap(), ["CevxZvSJLk8"], "bloqueada nunca sai do pool");
        let t = r.last_tracks().remove(0);
        r.play(t);
        let n = r.sent.lock().unwrap().len();
        r.wait("próximo ciclo", |r| r.sent.lock().unwrap().len() > n);
    }
    let removed = r.pool.blacklist_list();
    assert_eq!(removed.len(), 2);
    r.pool.blacklist_remove(crate::models::BlockKind::Video, "dQw4w9WgXcQ");
    assert_eq!(r.pool.blacklist_list().len(), 1);
}

/// v1.7: "Testar conexão" usa a mesma tarefa (token atual, 401 renova uma vez) e
/// mostra o canal; escopo faltando e token recusado viram mensagens claras.
#[test]
fn nightbot_v17_test_connection() {
    let r = rig(Mock::new(), auth("tok1", "ref1"), settings(NightbotFallback::Radio, false));
    r.handle.send(NbCmd::Test);
    r.wait("teste ok", |r| r.handle.status().test == Some(super::ConnTest::Ok("MeuCanal".into())));
    assert!(r.log_has("GET /1/me"));
    // Escopo da fila ausente.
    r.mock.lock().unwrap().scopes = vec!["song_requests"];
    r.handle.send(NbCmd::Test);
    r.wait("escopo faltando", |r| {
        matches!(&r.handle.status().test, Some(super::ConnTest::Failed(m)) if m.contains("song_requests_queue"))
    });
    // Token expirado: renova uma vez e o teste passa com o novo.
    {
        let mut m = r.mock.lock().unwrap();
        m.scopes = vec![];
        m.valid_token = "tok-novo".into();
    }
    r.handle.send(NbCmd::Test);
    r.wait("renovou e passou", |r| r.handle.status().test == Some(super::ConnTest::Ok("MeuCanal".into())));
    assert_eq!(r.mock.lock().unwrap().rotations, 1, "uma renovação só");
    // Refresh recusado = falha clara (sem segredo na mensagem).
    {
        let mut m = r.mock.lock().unwrap();
        m.valid_token = "outro".into();
        m.valid_refresh = "x-nada".into();
    }
    r.handle.send(NbCmd::Test);
    r.wait("token recusado", |r| matches!(&r.handle.status().test, Some(super::ConnTest::Failed(m)) if m.contains("recusou o token")));
    let st = format!("{:?}", r.handle.status());
    for secret in ["tok1", "tok-novo", "outro", "ref1", "ref2", "x-nada", "segredo"] {
        assert!(!st.contains(secret), "nada de token no estado: {st}");
    }
}

// ---------------------------------------------------------------------------------
// v1.8.0: "música atual" do Nightbot de ponta a ponta com o controlador REAL
// ---------------------------------------------------------------------------------

use std::collections::VecDeque;

use crate::audio::controller::driver::Driver;
use crate::audio::controller::PlayerCmd;

/// Tarefa do Song Request + mock do Nightbot + **controlador real** (fila, slots,
/// `set_requests`, "Próxima" e a ordem `Finished`/`TrackChanged`/`Stopped` de
/// verdade; só o áudio é simulado pelo [`Driver`]). O que a tarefa manda ao player
/// (`Requests`/`PlayRequest`) é entregue ao controlador por [`Duo::pump`].
struct Duo {
    mock: Arc<Mutex<Mock>>,
    nb: NightbotHandle,
    ctl: Driver,
    cmds: Arc<Mutex<VecDeque<PlayerCmd>>>,
    pool: Arc<Store>,
    _rt: tokio::runtime::Runtime,
}

/// Runtime do controlador (as tarefas dele nunca rodam: sem yt-dlp nem rede).
fn ctl_rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap()
}

fn duo(ctl_rt: &tokio::runtime::Runtime, mock: Mock, s: Settings, tag: &str) -> Duo {
    let mock = Arc::new(Mutex::new(mock));
    let base = serve(mock.clone());
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let ctl = Driver::new(ctl_rt, false, tag);
    let cmds: Arc<Mutex<VecDeque<PlayerCmd>>> = Arc::default();
    let (c1, c2) = (cmds.clone(), cmds.clone());
    let pool = Arc::new(Store::in_memory(1).unwrap());
    let nb = NightbotHandle::spawn(
        rt.handle(),
        NightbotApi::new(reqwest::Client::new(), base),
        ctl.subscribe(),
        Box::new(move |reqs| c1.lock().unwrap().push_back(PlayerCmd::Requests(reqs))),
        Box::new(move |t| c2.lock().unwrap().push_back(PlayerCmd::PlayRequest(Box::new(t)))),
        Box::new(|_| {}),
        &s,
        Some(auth("tok1", "ref1")),
        pool.clone(),
        Arc::new(|| {}),
    );
    nb.send(NbCmd::Activate(true));
    Duo { mock, nb, ctl, cmds, pool, _rt: rt }
}

impl Duo {
    fn pump(&mut self) {
        loop {
            let next = self.cmds.lock().unwrap().pop_front();
            match next {
                Some(c) => self.ctl.cmd(c),
                None => return,
            }
        }
    }

    fn wait(&mut self, what: &str, cond: impl Fn(&Duo) -> bool) {
        let t0 = Instant::now();
        loop {
            self.pump();
            if cond(self) {
                return;
            }
            if t0.elapsed() < Duration::from_secs(12) {
                std::thread::sleep(Duration::from_millis(20));
                continue;
            }
            // Cada leitura do mock trava o `Mutex` sozinha (o `assert!` com a trava do
            // log viva enquanto `current()` trava de novo era um deadlock na falha).
            let log = self.mock.lock().unwrap().log.clone();
            panic!(
                "{what}; log = {:?}; fila do app = {:?}; atual no mock = {:?}; fila no mock = {:?}; status = {:?}",
                log,
                self.ctl.queue(),
                self.current(),
                self.queue_ids(),
                self.nb.status()
            );
        }
    }

    /// Espera sem condição, mas continua entregando os comandos ao controlador.
    fn settle(&mut self, d: Duration) {
        let t0 = Instant::now();
        while t0.elapsed() < d {
            self.pump();
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn current(&self) -> Option<String> {
        self.mock.lock().unwrap().current.as_ref().and_then(|c| c["_id"].as_str().map(str::to_owned))
    }

    fn queue_ids(&self) -> Vec<String> {
        self.mock.lock().unwrap().queue.iter().filter_map(|i| i["_id"].as_str().map(str::to_owned)).collect()
    }

    fn count(&self, suffix: &str) -> usize {
        self.mock.lock().unwrap().log.iter().filter(|l| l.ends_with(suffix)).count()
    }

    fn loading(&self) -> Option<String> {
        self.ctl.loading_video()
    }

    /// A faixa em carregamento começa a tocar (`TrackChanged`).
    fn start(&mut self) {
        assert!(self.ctl.start(), "nada carregando; fila = {:?}", self.ctl.queue());
    }

    fn notice(&self) -> Option<String> {
        self.nb.status().notice_text(Instant::now()).map(str::to_owned)
    }
}

const VA: &str = "dQw4w9WgXcQ";
const VB: &str = "fJ9rUzIMcZQ";
const VC: &str = "9bZkp7q19f0";
const VD: &str = "kJQP7kiw5Fk";

fn three() -> Vec<Value> {
    vec![item("a1", VA, Some("Fulano")), item("b2", VB, Some("Ciclano")), item("c3", VC, Some("Beltrano"))]
}

/// Player do Nightbot **aberto** com a playlist (AutoDJ) tocando: sempre há uma
/// atual sem quem pediu, que o pedido do chat pode substituir (`promote`+`skip`), e
/// o último `skip` devolve a vez ao AutoDJ. Com o player fechado não há atual e a
/// API não começa a fila (`skip` = 400, medido em 02/12/2026): `Claim::Idle`.
fn player_open(mut m: Mock) -> Mock {
    m.current = Some(item("p0", "OPf0YbXqDm0", None));
    if m.playlist.is_empty() {
        m.playlist = vec![item("p1", "OPf0YbXqDm0", None)];
    }
    m.autodj_on_empty = true;
    m
}

/// v1.8.0 — o caso real medido na conta (player do Nightbot fechado, sem atual) de
/// ponta a ponta com o controlador real: cada pedido toca aqui, nenhum `promote`/
/// `skip` (seriam 400), um aviso só, e cada pedido sai do Nightbot por `DELETE` —
/// no fim natural, no "Pular" e no "Pular" do último. O pool recebe só o que
/// terminou sozinho.
#[test]
fn nightbot_v18_e2e_closed_player_requests_play_and_leave_by_delete() {
    let crt = ctl_rt();
    let _g = crt.enter();
    let mut mock = Mock::new();
    mock.queue = three();
    let mut d = duo(&crt, mock, settings(NightbotFallback::Radio, false), "closed");
    d.wait("1º pedido começa sozinho", |d| d.loading().as_deref() == Some(VA));
    d.start();
    d.wait("Nightbot sem atual", |d| d.nb.status().native == NativeSong::Idle);
    assert!(d.notice().is_none(), "v2.1.2: nada na tela Song Request");
    d.ctl.finish();
    d.start();
    d.wait("a1 (fim natural) sai por DELETE", |d| d.mock.lock().unwrap().log.iter().any(|l| l == "DELETE /1/song_requests/queue/a1"));
    d.ctl.cmd(PlayerCmd::Next);
    d.start();
    d.wait("b2 (pulado) sai por DELETE", |d| d.mock.lock().unwrap().log.iter().any(|l| l == "DELETE /1/song_requests/queue/b2"));
    d.ctl.cmd(PlayerCmd::Next); // último pedido: fim da fila
    assert!(d.ctl.ended());
    d.wait("c3 (pulado no fim) sai por DELETE", |d| d.queue_ids().is_empty());
    d.settle(Duration::from_millis(400));
    let log = d.mock.lock().unwrap().log.clone();
    assert!(!log.iter().any(|l| l.ends_with("/skip") || l.ends_with("/promote")), "nenhum skip/promote: {log:?}");
    assert_eq!(d.current(), None);
    let pool: Vec<String> = d.pool.pool_list().into_iter().map(|e| e.video_id).collect();
    assert_eq!(pool, [VA], "só a1 terminou sozinho");
}

/// v1.8.0 — caminho feliz de ponta a ponta com o controlador real e o player do
/// Nightbot aberto (AutoDJ): 1º pedido substitui o AutoDJ (`skip`), fim natural (o
/// `skip` da conclusão já faz do próximo a atual, sem 2º `skip`), "Pular" no meio,
/// "Pular" no **último** pedido (antes não fazia nada e o pedido entrava no pool; o
/// AutoDJ volta lá) e pedido novo depois disso. Um `skip` por transição, nenhum
/// `DELETE`.
#[test]
fn nightbot_v18_e2e_current_song_follows_the_real_player() {
    let crt = ctl_rt();
    let _g = crt.enter();
    let mut mock = Mock::new();
    mock.queue = three();
    let mut d = duo(&crt, player_open(mock),settings(NightbotFallback::Radio, false), "e2e");
    d.wait("1º pedido começa sozinho", |d| d.loading().as_deref() == Some(VA));
    d.start();
    d.wait("a1 é a música atual no Nightbot", |d| d.current().as_deref() == Some("a1"));
    assert_eq!(d.queue_ids(), ["b2", "c3"]);
    // Fim natural de a1.
    d.ctl.finish();
    assert_eq!(d.loading().as_deref(), Some(VB));
    d.start();
    d.wait("b2 é a atual", |d| d.current().as_deref() == Some("b2"));
    d.wait("a1 (fim natural) no pool", |d| d.pool.pool_list().iter().any(|e| e.video_id == VA));
    // "Pular" no meio de b2.
    d.ctl.cmd(PlayerCmd::Next);
    d.start();
    d.wait("c3 é a atual", |d| d.current().as_deref() == Some("c3"));
    // "Pular" no último pedido: fim da fila sem `Finished`; o AutoDJ volta lá.
    d.ctl.cmd(PlayerCmd::Next);
    assert!(d.ctl.ended(), "o controlador parou");
    d.wait("AutoDJ volta como atual", |d| d.current().as_deref() == Some("p1") && d.count("/skip") == 4);
    d.settle(Duration::from_millis(400));
    let pool: Vec<String> = d.pool.pool_list().into_iter().map(|e| e.video_id).collect();
    assert_eq!(pool, [VA], "pulados (b2 no meio, c3 no fim) nunca entram no pool");
    // Pedido novo com o player do app parado: começa sozinho e substitui o AutoDJ.
    d.mock.lock().unwrap().queue.push(item("d4", VD, Some("Dora")));
    d.wait("d4 começa sozinho", |d| d.loading().as_deref() == Some(VD));
    d.start();
    d.wait("d4 é a atual", |d| d.current().as_deref() == Some("d4"));
    let log = d.mock.lock().unwrap().log.clone();
    assert!(!log.iter().any(|l| l.starts_with("DELETE")), "nada apagado: {log:?}");
    assert_eq!(d.count("/skip"), 5, "um skip por transição: {log:?}");
    assert!(d.notice().is_none());
}

/// 2.0.2 — o caso relatado (Pantera → K-pop) de ponta a ponta com a `SyncTask` e o
/// controlador reais: a próxima já está pré-carregada no motor quando um pedido novo
/// do chat chega (o ciclo reenvia a lista) nos últimos segundos da atual. Antes a
/// pré-carga era refeita e o `Started` dela ignorado: o som ia para b2 e o app, o
/// overlay e o Nightbot continuavam em a1 (que nem era concluído). Agora a troca vale
/// na hora: b2 é a atual no app e no Nightbot, a1 saiu por fim natural (pool) e o
/// pedido novo continua na fila.
#[test]
fn nightbot_v202_request_arriving_during_the_gapless_transition_keeps_everything_in_sync() {
    let crt = ctl_rt();
    let _g = crt.enter();
    let mut mock = Mock::new();
    mock.queue = vec![item("a1", VA, Some("Fulano")), item("b2", VB, Some("Ciclano"))];
    let mut d = duo(&crt, player_open(mock), settings(NightbotFallback::Radio, false), "v202");
    let mut events = d.ctl.subscribe();
    d.wait("1º pedido começa sozinho", |d| d.loading().as_deref() == Some(VA));
    d.start();
    d.wait("a1 é a música atual no Nightbot", |d| d.current().as_deref() == Some("a1"));
    let pre = d.ctl.preload_ready(); // b2 pré-carregado a ~20 s do fim de a1
    // Pedido novo do chat nos últimos segundos de a1 (o decodificador já está em b2).
    d.mock.lock().unwrap().queue.push(item("c3", VC, Some("Beltrano")));
    d.wait("o pedido novo chega ao player", |d| d.ctl.queue().iter().any(|v| v == VC));
    while events.try_recv().is_ok() {}
    d.ctl.started(pre); // a saída começa a tocar b2
    assert_eq!(d.ctl.current().map(|t| t.video_id).as_deref(), Some(VB), "o app mostra o que está soando");
    let mut seen = Vec::new();
    while let Ok(ev) = events.try_recv() {
        seen.push(match ev {
            PlayerEvent::Finished(t) => format!("Finished:{}", t.video_id),
            PlayerEvent::TrackChanged(t) => format!("TrackChanged:{}", t.video_id),
            other => format!("{other:?}"),
        });
    }
    assert_eq!(seen, [format!("Finished:{VA}"), format!("TrackChanged:{VB}")], "now_playing.txt/OBS/SMTC recebem a troca na hora");
    d.wait("b2 é a atual no Nightbot", |d| d.current().as_deref() == Some("b2"));
    d.wait("a1 terminou sozinho: entra no pool", |d| d.pool.pool_list().iter().any(|e| e.video_id == VA));
    assert_eq!(d.queue_ids(), ["c3"], "o pedido novo segue esperando a vez");
    assert_eq!(d.ctl.queue().iter().filter(|v| *v == VB).count(), 1);
}

/// v1.8.0 — leitura atrasada da fila (o mock devolve o estado de antes da última
/// mutação na leitura seguinte). Antes: (1) a conferência logo depois do `skip`
/// desligava a música atual na sessão inteira; (2) o `claim` do pedido seguinte relia
/// a fila velha e mandava um **segundo** `skip`, que tirava do Nightbot o pedido que
/// acabara de virar o atual (o seguinte virava "atual" sem tocar).
#[test]
fn nightbot_v18_lagged_reads_never_skip_the_request_that_just_became_current() {
    let crt = ctl_rt();
    let _g = crt.enter();
    let mut mock = Mock::new();
    mock.queue = three();
    mock.lag_reads = 1;
    let mut d = duo(&crt, player_open(mock),settings(NightbotFallback::Radio, false), "lag");
    d.wait("1º pedido", |d| d.loading().as_deref() == Some(VA));
    d.start();
    d.wait("a1 é a atual lá", |d| d.current().as_deref() == Some("a1"));
    d.settle(Duration::from_millis(1500)); // a conferência atrasada passa por um ciclo
    assert!(d.notice().is_none(), "uma leitura atrasada não desliga a música atual: {:?}", d.notice());
    d.ctl.finish();
    d.start();
    d.wait("b2 é a atual", |d| d.current().as_deref() == Some("b2"));
    d.settle(Duration::from_millis(1500));
    assert_eq!(d.current().as_deref(), Some("b2"), "nenhum skip a mais tirou b2");
    assert_eq!(d.queue_ids(), ["c3"], "c3 continua esperando a vez");
    assert_eq!(d.count("/skip"), 2);
    // A música atual continua ligada: c3 também vira a atual.
    d.ctl.finish();
    d.start();
    d.wait("c3 é a atual", |d| d.current().as_deref() == Some("c3"));
    d.settle(Duration::from_millis(1500));
    assert_eq!(d.count("/skip"), 3);
    assert!(d.notice().is_none(), "nenhum aviso de falha: {:?}", d.notice());
}

/// v1.8.0 — falhas no caminho da música atual: 500 e 429 no `skip`, conexão
/// derrubada na leitura e token expirado (401 → renova uma vez). Em todas o pedido
/// acaba como a atual, sem aviso e sem desligar a tentativa.
#[test]
fn nightbot_v18_current_song_survives_500_429_dropped_connection_and_401() {
    let crt = ctl_rt();
    let _g = crt.enter();
    for case in ["500", "429", "queda", "401"] {
        let mut mock = Mock::new();
        mock.queue = vec![item("a1", VA, Some("Fulano"))];
        let mut d = duo(&crt, player_open(mock),settings(NightbotFallback::Radio, false), &format!("fail-{case}"));
        d.wait("1º pedido", |d| d.loading().as_deref() == Some(VA));
        {
            let mut m = d.mock.lock().unwrap();
            match case {
                "500" => m.fail_claim_skip = Some(500),
                "429" => m.fail_claim_skip = Some(429),
                "queda" => m.fail_queue = vec![Fail::Drop],
                _ => m.valid_token = "tok-novo".into(),
            }
        }
        d.start();
        d.wait(&format!("{case}: a1 vira a atual"), |d| d.current().as_deref() == Some("a1"));
        assert!(d.notice().is_none(), "{case}: {:?}", d.notice());
        if case == "401" {
            assert_eq!(d.mock.lock().unwrap().rotations, 1, "uma renovação só");
        }
    }
}

/// v1.8.0 — pedido removido por um moderador entre a leitura e o `promote` (404):
/// antes desligava a música atual na sessão; agora só é ignorado e o pedido
/// seguinte ainda vira a atual. Pedido tocado fora de ordem ("Tocar" na lista).
#[test]
fn nightbot_v18_request_removed_before_promote_does_not_disable_current_song() {
    let crt = ctl_rt();
    let _g = crt.enter();
    let mut mock = Mock::new();
    mock.queue = three();
    let mut d = duo(&crt, player_open(mock),settings(NightbotFallback::Radio, false), "promote404");
    d.wait("pedidos entregues", |d| d.ctl.queue().len() == 3);
    d.ctl.cmd(PlayerCmd::Stop);
    d.mock.lock().unwrap().fail_promote = Some(404);
    d.ctl.cmd(PlayerCmd::PlayIndex(2)); // c3 fora de ordem: precisa de promote
    d.start();
    d.wait("promote recusado (c3 removido lá)", |d| d.count("/promote") == 1 && !d.queue_ids().contains(&"c3".to_owned()));
    d.settle(Duration::from_millis(600));
    assert_eq!(d.count("/skip"), 0, "sem skip depois do 404");
    assert!(d.notice().is_none(), "sem aviso: {:?}", d.notice());
    // O próximo pedido tocado ainda vira a atual (a tentativa não foi desligada).
    d.ctl.cmd(PlayerCmd::PlayIndex(0));
    d.start();
    d.wait("a1 é a atual", |d| d.current().as_deref() == Some("a1"));
}

/// v1.8.0 — a atual (AutoDJ) acaba entre a leitura e o `skip` (400 "no song
/// currently playing"): vale como "sem atual" (aviso, sem desligar a tentativa na
/// sessão) e o pedido seguinte ainda substitui o AutoDJ.
#[test]
fn nightbot_v18_skip_400_race_does_not_disable_current_song() {
    let crt = ctl_rt();
    let _g = crt.enter();
    let mut mock = Mock::new();
    mock.queue = vec![item("a1", VA, Some("Fulano")), item("b2", VB, Some("Ciclano"))];
    let mut d = duo(&crt, player_open(mock), settings(NightbotFallback::Radio, false), "skip400");
    d.wait("1º pedido", |d| d.loading().as_deref() == Some(VA));
    d.mock.lock().unwrap().fail_claim_skip = Some(400);
    d.start();
    d.wait("sem atual", |d| d.nb.status().native == NativeSong::Idle);
    assert_eq!(d.current().as_deref(), Some("p0"));
    d.ctl.cmd(PlayerCmd::Next);
    d.start();
    d.wait("b2 substitui o AutoDJ", |d| d.current().as_deref() == Some("b2"));
    assert!(d.mock.lock().unwrap().log.iter().any(|l| l == "DELETE /1/song_requests/queue/a1"), "a1 saiu da fila de lá");
}

/// v1.8.0 — transições rápidas com respostas lentas (300 ms por leitura): o pedido
/// deixa de tocar antes de a API confirmar que ele virou a atual. No fim o Nightbot
/// mostra o que toca, cada pedido saiu uma vez só e nenhum foi apagado por engano.
#[test]
fn nightbot_v18_fast_transitions_with_slow_responses_end_consistent() {
    let crt = ctl_rt();
    let _g = crt.enter();
    let mut mock = Mock::new();
    mock.queue = vec![
        item("a1", VA, Some("Fulano")),
        item("b2", VB, Some("Ciclano")),
        item("c3", VC, Some("Beltrano")),
        item("d4", VD, Some("Dora")),
    ];
    mock.queue_delay = Duration::from_millis(300);
    let mut d = duo(&crt, player_open(mock),settings(NightbotFallback::Radio, false), "fast");
    d.wait("1º pedido", |d| d.loading().as_deref() == Some(VA));
    d.start();
    d.ctl.cmd(PlayerCmd::Next);
    d.start();
    d.ctl.cmd(PlayerCmd::Next);
    d.start();
    assert_eq!(d.ctl.current().map(|t| t.video_id).as_deref(), Some(VC));
    d.wait("c3 é a atual", |d| d.current().as_deref() == Some("c3"));
    d.settle(Duration::from_millis(1500));
    assert_eq!(d.current().as_deref(), Some("c3"));
    assert_eq!(d.queue_ids(), ["d4"], "d4 intacto");
    assert_eq!(d.count("/skip"), 3, "claim de a1 + conclusão de a1 e b2");
    assert!(!d.mock.lock().unwrap().log.iter().any(|l| l.starts_with("DELETE")));
}

/// v1.8.0 — conta desconectada no meio da reprodução: a conclusão e a música atual
/// esperam; ao reconectar, o Nightbot alcança o que o app toca.
#[test]
fn nightbot_v18_disconnect_during_playback_catches_up_on_reconnect() {
    let crt = ctl_rt();
    let _g = crt.enter();
    let mut mock = Mock::new();
    mock.queue = vec![item("a1", VA, Some("Fulano")), item("b2", VB, Some("Ciclano"))];
    let mut d = duo(&crt, player_open(mock),settings(NightbotFallback::Radio, false), "disc");
    d.wait("1º pedido", |d| d.loading().as_deref() == Some(VA));
    d.start();
    d.wait("a1 é a atual", |d| d.current().as_deref() == Some("a1"));
    d.nb.send(NbCmd::Disconnect);
    d.wait("desconectado", |d| d.nb.status().user.is_none());
    // Sem conta, os pedidos pendentes saem do player; "Pular" no a1 (agora o último).
    d.ctl.cmd(PlayerCmd::Next);
    d.settle(Duration::from_millis(500));
    assert_eq!(d.current().as_deref(), Some("a1"), "sem conta: nada muda lá");
    d.nb.send(NbCmd::Connected(Box::new(auth("tok1", "ref1"))));
    d.wait("a1 concluído ao reconectar; b2 começa", |d| d.loading().as_deref() == Some(VB));
    d.start();
    d.wait("b2 é a atual", |d| d.current().as_deref() == Some("b2"));
    assert!(d.queue_ids().is_empty());
}

/// v1.8.0 (hipótese 2.7 confirmada): baixar `nightbot_max_minutes` com um pedido
/// longo **tocando** não o pula no Nightbot (antes o `skip` avançava lá para o
/// próximo com este ainda tocando aqui); o pendente acima do limite sai (`DELETE`).
#[test]
fn nightbot_v18_lowering_max_minutes_keeps_the_playing_request() {
    let crt = ctl_rt();
    let _g = crt.enter();
    let mut mock = Mock::new();
    let long = |id: &str, v: &str| {
        let mut i = item(id, v, Some("Longo"));
        i["track"]["duration"] = json!(1200); // 20 min
        i
    };
    mock.queue = vec![long("l1", VA), long("l2", VB)];
    let mut s = settings(NightbotFallback::Radio, false);
    let mut d = duo(&crt, player_open(mock),s.clone(), "maxlen");
    d.wait("1º pedido", |d| d.loading().as_deref() == Some(VA));
    d.start();
    d.wait("l1 é a atual", |d| d.current().as_deref() == Some("l1"));
    s.nightbot_max_minutes = 10;
    d.nb.send(NbCmd::Settings(Box::new(s)));
    d.wait("l2 (pendente) removido", |d| d.mock.lock().unwrap().log.iter().any(|l| l == "DELETE /1/song_requests/queue/l2"));
    d.settle(Duration::from_millis(1200));
    assert_eq!(d.current().as_deref(), Some("l1"), "o que toca termina");
    assert_eq!(d.count("/skip"), 1, "só o skip que fez de l1 a atual");
    assert_eq!(d.ctl.current().map(|t| t.video_id).as_deref(), Some(VA));
}

/// v1.8.0 — player do Nightbot aberto com AutoDJ (o `skip` com a fila vazia põe um
/// item da playlist como atual): o app nunca toca esse item (playlist reserva
/// desligada) e o próximo pedido do chat o substitui como música atual.
#[test]
fn nightbot_v18_autodj_current_is_replaced_by_the_next_request() {
    let crt = ctl_rt();
    let _g = crt.enter();
    let mut mock = Mock::new();
    mock.queue = vec![item("a1", VA, Some("Fulano"))];
    mock.playlist = vec![item("p1", "OPf0YbXqDm0", None)];
    mock.autodj_on_empty = true;
    let mut d = duo(&crt, player_open(mock),settings(NightbotFallback::Radio, false), "autodj");
    d.wait("1º pedido", |d| d.loading().as_deref() == Some(VA));
    d.start();
    d.wait("a1 é a atual", |d| d.current().as_deref() == Some("a1"));
    d.ctl.finish();
    d.wait("AutoDJ como atual lá", |d| d.current().as_deref() == Some("p1"));
    d.settle(Duration::from_millis(600));
    assert!(d.ctl.loading_video().is_none() && d.ctl.current().is_none(), "o app não toca o AutoDJ: {:?}", d.ctl.queue());
    d.mock.lock().unwrap().queue.push(item("d4", VD, Some("Dora")));
    d.wait("d4 começa", |d| d.loading().as_deref() == Some(VD));
    d.start();
    d.wait("d4 substitui o AutoDJ", |d| d.current().as_deref() == Some("d4"));
}

// ---- v2.0: música atual no chat (comando e anúncio) com o servidor simulado ----

const NOW_SCOPES: [&str; 5] = ["song_requests", "song_requests_queue", "song_requests_playlist", "commands", "channel_send"];

fn now_settings(command: bool, announce: bool) -> Settings {
    Settings {
        nightbot_now_command: command,
        nightbot_announce: announce,
        nightbot_announce_gap_secs: crate::nightbot::now_command::MIN_ANNOUNCE_GAP_SECS,
        ..settings(NightbotFallback::Radio, false)
    }
}

fn now_mock(commands: Vec<Value>) -> Mock {
    let mut m = Mock::new();
    m.scopes = NOW_SCOPES.to_vec();
    m.commands = commands;
    m
}

fn third_party() -> Value {
    json!({"_id": "cmd0001", "name": "!uptime", "message": "$(twitch $(channel) \"{{uptimeLength}}\")", "coolDown": 5, "userLevel": "everyone"})
}

fn song(video: &str, title: &str) -> Track {
    Track { video_id: video.into(), title: title.into(), artist: "Banda".into(), ..Default::default() }
}

impl Rig {
    fn command_message(&self, name: &str) -> Option<String> {
        let m = self.mock.lock().unwrap();
        m.commands.iter().find(|c| c["name"] == name).and_then(|c| c["message"].as_str().map(str::to_owned))
    }
    fn now(&self) -> crate::nightbot::now_command::NowStatus {
        self.handle.status().now
    }
}

/// Primeira música cria `!musica` (uma vez só, sem duplicar), as seguintes só
/// reescrevem a mensagem; pulos rápidos ficam só com a última; parar escreve
/// "nada tocando"; o comando de terceiros nunca muda; título hostil neutralizado.
#[test]
fn nightbot_v20_now_command_first_next_skipped_and_stopped() {
    use crate::nightbot::now_command::{NowState, NOTHING};
    let r = rig(now_mock(vec![third_party()]), auth("tok1", "ref1"), now_settings(true, false));
    r.play(song(VA, "Primeira $(urlfetch https://evil.example)"));
    r.wait("comando criado", |r| r.command_message("!musica").is_some_and(|m| m.contains("Primeira")));
    let msg = r.command_message("!musica").unwrap();
    assert!(!msg.contains("$(") && msg.starts_with("Tocando agora: Banda — Primeira $ (urlfetch"), "{msg}");
    assert!(msg.ends_with(&format!("https://youtu.be/{VA}")), "{msg}");
    r.wait("id publicado", |r| r.now().command_id.is_some_and(|id| id.starts_with("cmdnovo")));
    assert!(matches!(r.now().command, NowState::Synced { .. }));
    // Pulos rápidos: B e logo C — o servidor termina com C.
    r.play(song(VB, "Segunda"));
    r.play(song(VC, "Terceira"));
    r.wait("última faixa no comando", |r| r.command_message("!musica").is_some_and(|m| m.contains("Terceira")));
    std::thread::sleep(Duration::from_millis(400));
    assert!(r.count(" /1/commands/cmdnovo0002") <= 2, "pulos rápidos não viram rajada: {:?}", r.mock.lock().unwrap().log);
    r.events.send(PlayerEvent::Stopped).unwrap();
    r.wait("nada tocando", |r| r.command_message("!musica").as_deref() == Some(NOTHING));
    assert_eq!(r.count("POST /1/commands"), 1, "o comando nunca é duplicado");
    assert_eq!(r.command_message("!uptime").as_deref(), Some("$(twitch $(channel) \"{{uptimeLength}}\")"), "comando de terceiros intacto");
    assert!(r.handle.status().error.is_none());
}

/// Já existe um `!musica` que não é do app: nada é alterado nem criado até o
/// usuário escolher "Usar este comando"; aí ele passa a ser atualizado.
#[test]
fn nightbot_v20_now_command_never_touches_an_existing_command_until_adopted() {
    use crate::nightbot::now_command::NowState;
    let theirs = json!({"_id": "cmd0042", "name": "!Musica", "message": "comando do moderador", "coolDown": 5, "userLevel": "everyone"});
    let r = rig(now_mock(vec![theirs]), auth("tok1", "ref1"), now_settings(true, false));
    r.play(song(VA, "Faixa A"));
    r.wait("conflito avisado", |r| matches!(r.now().command, NowState::Conflict(_)));
    assert_eq!(r.command_message("!Musica").as_deref(), Some("comando do moderador"));
    assert_eq!(r.count("POST /1/commands"), 0);
    assert_eq!(r.count("PUT /1/commands/cmd0042"), 0);
    r.handle.send(NbCmd::NowAdopt);
    r.wait("comando escolhido atualizado", |r| r.command_message("!Musica").is_some_and(|m| m.contains("Faixa A")));
    assert_eq!(r.now().command_id.as_deref(), Some("cmd0042"));
    assert_eq!(r.count("POST /1/commands"), 0, "nada duplicado");
}

/// Sem o escopo `commands` (conexão antiga): nenhum endpoint de comando é chamado,
/// a tela pede reconexão e o Song Request segue funcionando (nada de `broken`).
/// Com o servidor sem informar os escopos, o 403 dá o mesmo aviso.
#[test]
fn nightbot_v20_missing_scope_asks_to_reconnect_and_keeps_song_requests() {
    use crate::nightbot::now_command::NowState;
    let mut m = Mock::new();
    m.queue = vec![item("q1", VA, Some("fã"))];
    let r = rig(m, auth("tok1", "ref1"), now_settings(true, false));
    r.wait("pedido entregue", |r| r.last_sent().is_some_and(|v| v == [VA]));
    r.play(song(VB, "Faixa"));
    r.wait("pede a permissão", |r| r.now().command == NowState::NeedsScope("commands"));
    assert_eq!(r.count(" /1/commands"), 0, "nenhuma chamada sem a permissão");
    assert!(r.handle.status().error.is_none(), "a conexão dos pedidos continua boa");
    // Servidor que não informa os escopos: tenta e o 403 vira o mesmo aviso.
    let mut m = Mock::new();
    m.scopes = Vec::new();
    m.enforce = Some(vec!["song_requests", "song_requests_queue", "song_requests_playlist"]);
    let r = rig(m, auth("tok1", "ref1"), now_settings(true, false));
    r.play(song(VB, "Faixa"));
    r.wait("403 = falta permissão", |r| r.now().command == NowState::NeedsScope("commands"));
    assert!(r.handle.status().error.is_none());
    assert!(r.saved.lock().unwrap().is_empty(), "403 não renova o token");
}

/// Token expirado (401): renova uma vez e grava; 5xx e queda: tenta de novo
/// depois; 429: espera o Retry-After; comando apagado no painel (404): recria.
#[test]
fn nightbot_v20_now_command_recovers_from_401_5xx_429_and_404() {
    let mut m = now_mock(vec![third_party()]);
    m.valid_token = "tok-novo".into(); // o token do app expirou no servidor
    // `pop` = a última primeiro: 503 (espera 5 s), depois 429 (Retry-After 2 s).
    m.fail_commands = vec![Fail::Status(429), Fail::Status(503)];
    let mut s = now_settings(true, false);
    s.nightbot_now_command_id = "cmdapagado".into(); // id salvo de um comando apagado no painel
    let r = rig(m, auth("tok1", "ref1"), s);
    r.mock.lock().unwrap().valid_refresh = "ref1".into();
    r.play(song(VA, "Resiliente"));
    let t0 = Instant::now();
    while !r.command_message("!musica").is_some_and(|m| m.contains("Resiliente")) {
        assert!(t0.elapsed() < Duration::from_secs(15), "recuperou; log = {:?}; {:?}", r.mock.lock().unwrap().log, r.now());
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(t0.elapsed() >= Duration::from_secs(6), "esperou o 5xx (5 s) e o 429 (2 s), sem rajada");
    assert!(!r.saved.lock().unwrap().is_empty(), "token renovado e gravado");
    let log = r.mock.lock().unwrap().log.clone();
    assert!(log.iter().any(|l| l == "PUT /1/commands/cmdapagado"), "{log:?}");
    assert_eq!(r.count("POST /1/commands"), 1, "recriado uma vez: {log:?}");
    assert!(r.now().command_id.is_some_and(|id| id != "cmdapagado"));
    assert!(r.handle.status().error.is_none());
}

/// Resposta atrasada: o `PUT` da faixa A demora; a B chega no meio. O servidor
/// termina com B (A nunca sobrescreve a mais nova).
#[test]
fn nightbot_v20_late_response_never_overwrites_a_newer_song() {
    let mut m = now_mock(vec![json!({"_id": "cmd0007", "name": "!musica", "message": "-", "coolDown": 5, "userLevel": "everyone"})]);
    m.commands_delay = Duration::from_millis(1200);
    let mut s = now_settings(true, false);
    s.nightbot_now_command_id = "cmd0007".into();
    let r = rig(m, auth("tok1", "ref1"), s);
    r.play(song(VA, "Antiga"));
    std::thread::sleep(Duration::from_millis(300)); // o PUT de A está no ar
    r.play(song(VB, "Nova"));
    r.wait("termina com a nova", |r| r.command_message("!musica").is_some_and(|m| m.contains("Nova")));
    std::thread::sleep(Duration::from_millis(1500));
    assert!(r.command_message("!musica").unwrap().contains("Nova"), "nada chega depois para sobrescrever");
}

/// Desligar para de atualizar (cancelamento); desconectar não chama a API.
#[test]
fn nightbot_v20_disable_and_disconnect_stop_future_updates() {
    use crate::nightbot::now_command::NowState;
    let r = rig(now_mock(Vec::new()), auth("tok1", "ref1"), now_settings(true, false));
    r.play(song(VA, "Antes"));
    r.wait("sincronizado", |r| r.command_message("!musica").is_some_and(|m| m.contains("Antes")));
    r.handle.send(NbCmd::Settings(Box::new(now_settings(false, false))));
    r.wait("desligado", |r| r.now().command == NowState::Off);
    let calls = r.count(" /1/commands") + r.count(" /1/commands/cmdnovo0001");
    r.play(song(VB, "Depois"));
    std::thread::sleep(Duration::from_millis(600));
    assert!(r.command_message("!musica").unwrap().contains("Antes"), "desligado não escreve mais");
    assert_eq!(r.count(" /1/commands") + r.count(" /1/commands/cmdnovo0001"), calls);
    r.handle.send(NbCmd::Settings(Box::new(now_settings(true, false))));
    r.handle.send(NbCmd::Disconnect);
    r.play(song(VC, "Desconectado"));
    r.wait("avisa desconectado", |r| matches!(&r.now().command, NowState::Failed(e) if e.contains("desconectado")));
    assert!(!r.command_message("!musica").unwrap().contains("Desconectado"));
}

/// Mensagem longa: cortada em 400 (o servidor aceita) com reticências.
#[test]
fn nightbot_v20_long_titles_fit_the_400_char_limit() {
    let r = rig(now_mock(Vec::new()), auth("tok1", "ref1"), now_settings(true, false));
    r.play(song(VA, &"Título muito longo ".repeat(60)));
    r.wait("aceito", |r| r.command_message("!musica").is_some());
    let m = r.command_message("!musica").unwrap();
    assert_eq!(m.chars().count(), crate::nightbot::now_command::MAX_MESSAGE);
    assert!(m.ends_with('…'));
}

/// Anúncio: só depois de "firmar" (300 ms nos testes, 10 s no app), uma vez por
/// música; trocas rápidas dentro do intervalo = só a última; 429 = uma nova
/// tentativa depois; o anúncio é independente do comando.
#[test]
fn nightbot_v20_announcements_settle_skip_fast_changes_and_retry_429_once() {
    use crate::nightbot::now_command::NowState;
    let mut m = now_mock(Vec::new());
    m.fail_chat = Some(429);
    let r = rig(m, auth("tok1", "ref1"), now_settings(false, true));
    let chat = |r: &Rig| r.mock.lock().unwrap().chat.iter().map(|(m, _)| m.clone()).collect::<Vec<_>>();
    r.play(song(VA, "Anunciada"));
    std::thread::sleep(Duration::from_millis(150));
    assert!(chat(&r).is_empty(), "ainda não firmou");
    // 429 no 1º envio: espera o Retry-After/5 s e manda uma vez.
    let t0 = Instant::now();
    while chat(&r).is_empty() {
        assert!(t0.elapsed() < Duration::from_secs(12), "anúncio depois do 429: {:?}", r.now());
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(chat(&r), ["Tocando agora: Banda — Anunciada"]);
    assert!(matches!(r.now().announce, NowState::Synced { .. }));
    // Trocas rápidas: B e C dentro do intervalo (10 s): só C vai, quando ele vence.
    r.play(song(VB, "Pulada"));
    std::thread::sleep(Duration::from_millis(100));
    r.play(song(VC, "Firme"));
    let t1 = Instant::now();
    while chat(&r).len() < 2 {
        assert!(t1.elapsed() < Duration::from_secs(15), "segundo anúncio: {:?}", r.now());
        std::thread::sleep(Duration::from_millis(50));
    }
    let c = chat(&r);
    assert_eq!(c[1], "Tocando agora: Banda — Firme");
    assert!(!c.iter().any(|m| m.contains("Pulada")), "a pulada nunca é anunciada");
    let at = r.mock.lock().unwrap().chat.iter().map(|(_, t)| *t).collect::<Vec<_>>();
    assert!(at[1].duration_since(at[0]) >= Duration::from_secs(9), "intervalo mínimo respeitado");
    assert_eq!(r.count(" /1/commands"), 0, "o anúncio não mexe em comandos");
}

/// "Testar" só lê: permissões, situação do comando e nada enviado ao chat.
#[test]
fn nightbot_v20_now_test_is_read_only() {
    let r = rig(now_mock(vec![third_party()]), auth("tok1", "ref1"), now_settings(true, true));
    r.handle.send(NbCmd::NowTest(Box::new(NowDraft { command: true, name: "!musica".into(), announce: true })));
    r.wait("resultado", |r| r.now().test.is_some_and(|t| t != "Testando…"));
    let t = r.now().test.unwrap();
    assert!(t.contains("ainda não existe") && t.contains("Anúncio: permissão ok"), "{t}");
    let log = r.mock.lock().unwrap().log.clone();
    assert!(log.iter().all(|l| l.starts_with("GET ")), "só leituras: {log:?}");
    assert!(r.mock.lock().unwrap().chat.is_empty());
}

/// v2.1.2: marcar o comando, reconectar e testar **antes** de salvar: o teste vale para o
/// que está na tela (nome incluído) e lembra de salvar. Antes respondia "Ligue o comando".
#[test]
fn nightbot_v212_now_test_uses_the_options_on_screen() {
    let r = rig(now_mock(vec![third_party()]), auth("tok1", "ref1"), now_settings(false, false));
    let test = |d: NowDraft| {
        r.handle.send(NbCmd::NowTest(Box::new(d)));
        std::thread::sleep(Duration::from_millis(50));
        r.wait("resultado", |r| r.now().test.is_some_and(|t| t != "Testando…"));
        r.now().test.unwrap()
    };
    let draft = |command, name: &str, announce| NowDraft { command, name: name.into(), announce };
    let t = test(draft(true, "!tocando", false));
    assert!(t.contains("Comando !tocando: ainda não existe") && t.contains("Clique em Salvar"), "{t}");
    let t = test(draft(false, "!musica", true));
    assert!(t.contains("Anúncio: permissão ok") && !t.contains("Comando"), "{t}");
    let t = test(draft(true, "musica", false));
    assert!(t.contains("o nome começa com !"), "{t}");
    // O que já está salvo (tudo desligado) continua respondendo como antes.
    assert_eq!(test(draft(false, "!musica", false)), "Ligue o comando ou o anúncio para testar.");
    assert!(matches!(r.now().command, crate::nightbot::now_command::NowState::Off), "testar não liga nada");
    let log = r.mock.lock().unwrap().log.clone();
    assert!(log.iter().all(|l| l.starts_with("GET ")), "só leituras: {log:?}");
}

/// API direta: comandos e chat com escopo; 403 vira `Scope` (sem renovar); id
/// inválido nunca vira caminho.
#[test]
fn nightbot_v20_api_commands_and_chat_map_403_to_scope() {
    use super::api::NbError;
    let state = Arc::new(Mutex::new(now_mock(vec![third_party()])));
    let base = serve(state.clone());
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let api = NightbotApi::new(reqwest::Client::new(), base);
    rt.block_on(async {
        let list = api.commands("tok1").await.unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].name, "!uptime");
        let id = api.create_command("tok1", "!musica", "Tocando agora: x").await.unwrap();
        api.update_command("tok1", &id, "Tocando agora: y").await.unwrap();
        assert!(matches!(api.update_command("tok1", "../me", "z").await, Err(NbError::Status(400, _))), "id inválido nunca vira caminho");
        assert!(matches!(api.update_command("tok-errado", &id, "z").await, Err(NbError::Unauthorized)));
        api.channel_send("tok1", "oi").await.unwrap();
        assert!(matches!(api.channel_send("tok1", "de novo").await, Err(NbError::RateLimited(_))), "documentado: 1 a cada 5 s");
        state.lock().unwrap().scopes = vec!["song_requests"];
        assert!(matches!(api.commands("tok1").await, Err(NbError::Scope("commands"))));
        assert!(matches!(api.channel_send("tok1", "x").await, Err(NbError::Scope("channel_send"))));
    });
    let m = state.lock().unwrap();
    assert_eq!(m.commands[1]["coolDown"], 5);
    assert_eq!(m.commands[1]["userLevel"], "everyone");
    assert_eq!(m.commands[1]["message"], "Tocando agora: y");
}

/// v2.0, AO VIVO na conta do Nightbot conectada no app (`nightbot.dat`), só com
/// autorização do dono do canal: a música atual no comando pela `SyncTask` e pela API
/// reais — o que os mocks supõem. Usa um comando de teste com nome próprio
/// (`!ytmteste` + 4 dígitos; o `!musica` nunca é tocado) e confere no servidor
/// (`GET /1/commands/:id`) cada mensagem: criação, UTF-8 e `$(` neutralizado, conflito
/// (uma 2ª tarefa sem o id não mexe no comando que já existe), pulos rápidos (fica a
/// última), 400 caracteres com acentos, "Testar" (só leitura), "nada tocando" e
/// desligar. O comando de teste é apagado no fim, mesmo se algo falhar. As faixas não
/// têm pedido e o Song Request fica inativo: a fila de pedidos do canal não é lida nem
/// alterada. Sem o escopo `commands` o teste para antes de mudar qualquer coisa; com
/// `YTM_NB_REAUTH=1` abre o navegador para o dono aprovar (o mesmo fluxo do
/// "Reconectar autorizando"; o token novo é salvo com DPAPI). `YTM_NB_ANNOUNCE=1`
/// manda também UM anúncio no chat do canal (escopo `channel_send`; público).
/// Feche o app antes (o token é um só).
/// `cargo test live_nightbot_v20_now_command -- --ignored --nocapture`
#[test]
#[ignore = "cria, altera e apaga um comando de teste no canal do Nightbot conectado"]
fn live_nightbot_v20_now_command() {
    use super::api::{scopes_for, CHANNEL_SEND_SCOPE, COMMANDS_SCOPE};
    use super::provider::{NightbotProvider, SongRequestProvider, TokenSaver};
    use crate::nightbot::now_command::{render, NowState, NowStatus, DEFAULT_ANNOUNCE, DEFAULT_COMMAND, DEFAULT_TEMPLATE, MAX_MESSAGE, MIN_ANNOUNCE_GAP_SECS, NOTHING};

    fn synced(want: String) -> impl Fn(&NowStatus) -> bool {
        move |st| matches!(&st.command, NowState::Synced { text, .. } if *text == want)
    }
    fn wait(h: &NightbotHandle, what: &str, cond: &dyn Fn(&NowStatus) -> bool) -> NowStatus {
        let t0 = Instant::now();
        loop {
            let st = h.status().now;
            if cond(&st) {
                println!("{what}: {} ms", t0.elapsed().as_millis());
                return st;
            }
            assert!(t0.elapsed() < Duration::from_secs(30), "{what}: {st:?}");
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    fn track(video: &str, title: &str) -> Track {
        Track { video_id: video.into(), title: title.into(), artist: "Banda de Teste".into(), ..Default::default() }
    }
    fn changed(t: Track) -> PlayerEvent {
        PlayerEvent::TrackChanged(Box::new(t))
    }

    let flag = |k: &str| std::env::var(k).is_ok_and(|v| v == "1");
    let announce = flag("YTM_NB_ANNOUNCE");
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let api = NightbotApi::new(crate::api::build_http_client().expect("cliente HTTP"), super::api::API_BASE);
    let saver = || -> TokenSaver { Box::new(|a| super::token::save(a).expect("salvar o token renovado")) };
    let load = || super::token::load().expect("conecte o Nightbot no app antes (Configurações > Integrações)");
    let provider = || NightbotProvider::new(api.clone(), saver(), Some(load()));

    // 1. Permissões (só leitura). Faltou alguma: para aqui, ou reautoriza no navegador.
    let mut nb = provider();
    let granted = rt.block_on(nb.granted()).expect("ler as permissões (GET /1/me)");
    println!("permissões do token: {granted:?}");
    let need: Vec<&str> = [(true, COMMANDS_SCOPE), (announce, CHANNEL_SEND_SCOPE)]
        .into_iter()
        .filter(|(on, s)| *on && !granted.iter().any(|g| g == s))
        .map(|(_, s)| s)
        .collect();
    if !need.is_empty() {
        assert!(flag("YTM_NB_REAUTH"), "o token não tem {need:?} — nada foi alterado; YTM_NB_REAUTH=1 abre o navegador para aprovar");
        let saved = load();
        let (id, redirect) = (saved.client_id.clone(), saved.redirect_uri.clone());
        let secret = zeroize::Zeroizing::new(saved.client_secret.clone());
        drop(saved);
        let scopes = scopes_for(true, announce);
        println!("abrindo o navegador: aprove as permissões \"{scopes}\" na página do Nightbot (até 5 min)");
        let fresh = rt.block_on(super::oauth::connect(&api, &id, &secret, &redirect, &scopes)).expect("reautorizar no Nightbot");
        super::token::save(&fresh).expect("salvar o token novo (DPAPI)");
        drop(fresh);
        nb = provider();
        let granted = rt.block_on(nb.granted()).expect("ler as permissões de novo");
        println!("permissões depois de reautorizar: {granted:?}");
        assert!(need.iter().all(|s| granted.iter().any(|g| g == s)), "o Nightbot não concedeu {need:?}");
    }

    // 2. Comandos do canal (só leitura): nome de teste livre; o `!musica` só é contado.
    let list = rt.block_on(nb.commands()).expect("listar os comandos (GET /1/commands)");
    let theirs = list.iter().any(|c| c.name.eq_ignore_ascii_case(DEFAULT_COMMAND));
    println!("comandos do canal: {} (já existe {DEFAULT_COMMAND}: {theirs})", list.len());
    let name = format!("!ytmteste{:04}", now_unix() % 10_000);
    assert!(!list.iter().any(|c| c.name.eq_ignore_ascii_case(&name)), "o nome de teste {name} já existe");

    let settings = |command: bool, announce: bool| Settings {
        nightbot_now_command: command,
        nightbot_now_name: name.clone(),
        nightbot_announce: announce,
        nightbot_announce_gap_secs: MIN_ANNOUNCE_GAP_SECS,
        ..Default::default()
    };
    // A tarefa real com a API real; Song Request inativo (sem `Activate`): nada de fila.
    let spawn = |s: &Settings| {
        let (events, rx) = broadcast::channel(16);
        let pool = Arc::new(Store::in_memory(1).unwrap());
        let h = NightbotHandle::spawn(rt.handle(), api.clone(), rx, Box::new(|_| {}), Box::new(|_| {}), saver(), s, Some(load()), pool, Arc::new(|| {}));
        (h, events)
    };
    let on_server = |nb: &mut NightbotProvider, id: &str| rt.block_on(nb.command_for_test(id)).expect("ler o comando no servidor").1;

    let (handle, events) = spawn(&settings(true, false));
    let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        // A: a 1ª música cria o comando; UTF-8 e `$(` neutralizado gravados como enviados.
        let a = track(VA, "Teste ytmusic-rs — ação 日本語 $(urlfetch https://exemplo.invalid)");
        let want = render(DEFAULT_TEMPLATE, DEFAULT_TEMPLATE, Some(&a));
        events.send(changed(a)).unwrap();
        let st = wait(&handle, "A: comando criado e aceito", &synced(want.clone()));
        let id = st.command_id.expect("id do comando criado");
        let got = on_server(&mut nb, &id);
        println!("A no servidor: {got}");
        assert_eq!(got, want);

        // Conflito: outra tarefa sem o id (como quem não criou o comando) não mexe nele.
        let (other, other_events) = spawn(&settings(true, false));
        other_events.send(changed(track(VD, "Não pode aparecer"))).unwrap();
        wait(&other, "conflito detectado", &|st| matches!(st.command, NowState::Conflict(_)));
        drop((other, other_events));
        assert_eq!(on_server(&mut nb, &id), want, "conflito: o comando existente ficou intacto");

        // Pulos rápidos: B e logo C — o servidor termina com C.
        events.send(changed(track(VB, "Segunda (pulada)"))).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        let c = track(VC, "Terceira");
        let want = render(DEFAULT_TEMPLATE, DEFAULT_TEMPLATE, Some(&c));
        events.send(changed(c)).unwrap();
        wait(&handle, "C: pulos rápidos", &synced(want.clone()));
        assert_eq!(on_server(&mut nb, &id), want);

        // 400 caracteres com acentos (mais de 400 bytes): o servidor aceita inteiro?
        let long = track(VB, &"Canção de ação ".repeat(40));
        let want = render(DEFAULT_TEMPLATE, DEFAULT_TEMPLATE, Some(&long));
        assert_eq!(want.chars().count(), MAX_MESSAGE);
        events.send(changed(long)).unwrap();
        wait(&handle, "texto longo aceito", &synced(want.clone()));
        let got = on_server(&mut nb, &id);
        println!("longo no servidor: {} caracteres, {} bytes", got.chars().count(), got.len());
        assert_eq!(got, want);

        // "Testar" só lê.
        handle.send(NbCmd::NowTest(Box::new(NowDraft { command: true, name: "!musica".into(), announce: false })));
        let st = wait(&handle, "Testar", &|st| st.test.as_deref().is_some_and(|t| t != "Testando…"));
        let test = st.test.unwrap_or_default();
        println!("Testar: {test}");
        assert!(test.contains("ok, atualizado pelo app"), "{test}");
        assert_eq!(on_server(&mut nb, &id), want, "Testar não escreve");

        // Anúncio (só com YTM_NB_ANNOUNCE=1): UMA mensagem no chat do canal.
        if announce {
            handle.send(NbCmd::Settings(Box::new(settings(true, true))));
            wait(&handle, "anúncio ligado", &|st| st.announce == NowState::Waiting);
            let e = track(VD, "Anúncio de teste do ytmusic-rs");
            let want = render(DEFAULT_ANNOUNCE, DEFAULT_ANNOUNCE, Some(&e));
            events.send(changed(e)).unwrap();
            wait(&handle, "anúncio aceito pelo Nightbot", &|st| matches!(&st.announce, NowState::Synced { text, .. } if *text == want));
            handle.send(NbCmd::Settings(Box::new(settings(true, false))));
        }

        // Parado: "nada tocando".
        events.send(PlayerEvent::Stopped).unwrap();
        wait(&handle, "parado", &synced(NOTHING.to_owned()));
        assert_eq!(on_server(&mut nb, &id), NOTHING);

        // Desligado: a próxima música não chega ao servidor.
        handle.send(NbCmd::Settings(Box::new(settings(false, false))));
        wait(&handle, "desligado", &|st| st.command == NowState::Off);
        events.send(changed(track(VA, "Depois de desligar"))).unwrap();
        std::thread::sleep(Duration::from_secs(6));
        assert_eq!(on_server(&mut nb, &id), NOTHING, "desligado não escreve mais");
        assert!(handle.status().error.is_none(), "{:?}", handle.status().error);
    }));

    // Limpeza sempre: apaga todo comando com o nome de teste e confere.
    drop((handle, events));
    std::thread::sleep(Duration::from_millis(300));
    let mut nb = provider();
    let clean = rt.block_on(async {
        let mut ok = true;
        match nb.commands().await {
            Ok(list) => {
                for c in list.iter().filter(|c| c.name.eq_ignore_ascii_case(&name)) {
                    if let Err(e) = nb.delete_command_for_test(&c.id).await {
                        println!("limpeza: apagar {} falhou ({e})", c.name);
                        ok = false;
                    }
                }
            }
            Err(e) => {
                println!("limpeza: listar os comandos falhou ({e})");
                ok = false;
            }
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
        ok && nb.commands().await.is_ok_and(|l| !l.iter().any(|c| c.name.eq_ignore_ascii_case(&name)))
    });
    println!("limpeza: comando {name} {}", if clean { "apagado" } else { "FICOU NO CANAL" });
    if let Err(p) = run {
        std::panic::resume_unwind(p);
    }
    assert!(clean, "o comando de teste {name} ficou no canal: apague no painel do Nightbot");
}

/// 2.0.0 (hipótese 4.5 confirmada): "Desconectar" não limpava a música atual — a
/// tela seguia "Sincronizado" (e o resultado do Testar) da conta que saiu, o id do
/// comando ficava nas preferências e, ao conectar outra conta, o app reescrevia por
/// esse id o comando da conta anterior (no mock compartilhado, um `PUT` no comando
/// alheio). Agora desconectar e trocar de conta esquecem tudo; reautorizar a mesma
/// conta mantém o comando.
#[test]
fn nightbot_v200_disconnect_and_account_switch_forget_the_now_command() {
    use crate::nightbot::now_command::NowState;
    let r = rig(now_mock(Vec::new()), auth("tok1", "ref1"), now_settings(true, false));
    r.play(song(VA, "Antes"));
    r.wait("sincronizado", |r| matches!(r.now().command, NowState::Synced { .. }));
    let id = r.now().command_id.expect("id do comando criado");
    r.handle.send(NbCmd::NowTest(Box::new(NowDraft { command: true, name: "!musica".into(), announce: false })));
    r.wait("testado", |r| r.now().test.is_some_and(|t| t != "Testando…"));
    r.handle.send(NbCmd::Disconnect);
    r.wait("nada da conta que saiu", |r| {
        let n = r.now();
        n.command_id.is_none() && n.test.is_none() && !matches!(n.command, NowState::Synced { .. })
    });
    // Outra conta: o comando da anterior nunca é reescrito pelo id antigo.
    let mut other = auth("tok1", "ref1");
    other.user = "OutraConta".into();
    r.handle.send(NbCmd::Connected(Box::new(other)));
    r.play(song(VB, "Depois"));
    r.wait("comando com o nome já existe: conflito, nada alterado", |r| matches!(r.now().command, NowState::Conflict(_)));
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(r.count(&format!("PUT /1/commands/{id}")), 0, "nenhum PUT no comando da conta anterior: {:?}", r.mock.lock().unwrap().log);
    assert!(r.command_message("!musica").unwrap().contains("Antes"), "o comando da outra conta ficou intacto");

    // A mesma conta reautorizada (sem desconectar): o comando continua o mesmo.
    let r = rig(now_mock(Vec::new()), auth("tok1", "ref1"), now_settings(true, false));
    r.play(song(VA, "Primeira"));
    r.wait("sincronizado", |r| matches!(r.now().command, NowState::Synced { .. }));
    let id = r.now().command_id.expect("id");
    r.handle.send(NbCmd::Connected(Box::new(auth("tok1", "ref1"))));
    r.play(song(VB, "Segunda"));
    r.wait("atualizado pelo mesmo id", |r| r.command_message("!musica").is_some_and(|m| m.contains("Segunda")));
    assert_eq!(r.now().command_id.as_deref(), Some(id.as_str()));
    assert_eq!(r.count("POST /1/commands"), 1, "nada recriado");
}
