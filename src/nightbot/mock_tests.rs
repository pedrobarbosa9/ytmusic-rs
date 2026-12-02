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
use super::sync::{NbCmd, NightbotHandle};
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
    /// v1.6.0: `skip` sem música atual não faz nada (servidor que não deixa um
    /// cliente externo começar a fila).
    skip_needs_current: bool,
    authorize: Authorize,
    /// Query recebida em /oauth2/authorize.
    authorize_queries: Vec<String>,
    /// v1.7: escopos devolvidos em `GET /1/me` (`authorization.scopes`).
    scopes: Vec<&'static str>,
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
            skip_needs_current: false,
            authorize: Authorize::Grant,
            authorize_queries: Vec::new(),
            scopes: vec!["song_requests", "song_requests_queue", "song_requests_playlist"],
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
                    if path.starts_with("/1/song_requests/queue") && method == "GET" { m.queue_delay } else { Duration::ZERO }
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
            None => Reply::Json(
                200,
                json!({"_total": m.queue.len(), "_currentSong": m.current, "_requestsEnabled": true, "status": 200, "queue": m.queue}),
            ),
        },
        ("DELETE", _) | ("POST", "/1/song_requests/queue/skip") if m.fail_finish.is_some() => {
            let code = m.fail_finish.take().unwrap_or(403);
            Reply::Json(code, json!({"status": code, "message": "Recusado"}))
        }
        ("POST", "/1/song_requests/queue/skip") if m.skip_needs_current && m.current.is_none() => {
            Reply::Json(200, json!({"status": 200, "item": null}))
        }
        ("POST", "/1/song_requests/queue/skip") => {
            m.current = if m.queue.is_empty() { None } else { Some(m.queue.remove(0)) };
            Reply::Json(200, json!({"status": 200, "item": m.current}))
        }
        ("POST", p) if p.starts_with("/1/song_requests/queue/") && p.ends_with("/promote") => {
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
    // v1.6.0: o pedido da fila vira a música atual do Nightbot ao começar (3º skip).
    r.wait("c3 é a música atual no Nightbot", |r| current_id(r).as_deref() == Some("c3"));
    r.finish(&live);
    r.handle.send(NbCmd::Settings(Box::new(settings(NightbotFallback::Radio, false))));
    r.play(plain("pMt0tVdInfc"));
    r.wait("c3 concluído", |r| r.count("/skip") == 4 && current_id(r).is_none());
    assert!(!r.log_has("DELETE /1/song_requests/queue/c3"), "era a atual: concluído por skip");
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
        rt.block_on(super::oauth::connect_via(&api, &fake_browser, &authorize, timeout, "cid", "segredo-123", &redirect))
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
    let bad = rt.block_on(super::oauth::connect_via(&api, &fake_browser, &authorize, Duration::from_secs(1), "cid", "s", "https://exemplo.com/cb"));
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

/// v1.6.0 (causa-raiz do "nada tocando" no painel e no `!songs current`): sem o
/// player do Nightbot aberto, os pedidos ficam na `queue` com o `_currentSong`
/// vazio; o app tocava cada um e só o apagava (`DELETE`) no fim. Agora o pedido
/// que começa a tocar vira a música atual (`skip` = "Next Song", sem `promote`
/// porque já é o 1º), e terminar/pular avança o Nightbot pelo `skip` (o próximo
/// pedido vira o atual). Nenhum `DELETE`: a fila do Nightbot anda como com o
/// player dele.
#[test]
fn nightbot_v16_queue_request_becomes_the_current_song() {
    let mut mock = Mock::new();
    mock.queue = vec![item("a1", "dQw4w9WgXcQ", Some("Fulano")), item("b2", "fJ9rUzIMcZQ", Some("Ciclano"))];
    let r = rig(mock, auth("tok1", "ref1"), settings(NightbotFallback::Radio, false));
    r.wait("pedidos entregues", |r| r.last_sent() == Some(vec!["dQw4w9WgXcQ".into(), "fJ9rUzIMcZQ".into()]));
    let reqs = r.last_tracks();
    assert!(reqs.iter().all(|t| t.request.as_ref().unwrap().source == RequestSource::Queue));
    assert_eq!(current_id(&r), None, "Nightbot sem música atual (player dele fechado)");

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
/// promovido antes do `skip`, sem tirar os outros da fila; com a atual sendo o
/// pedido de outra pessoa que ainda vai tocar, nada é pulado nem promovido.
#[test]
fn nightbot_v16_out_of_order_request_is_promoted_and_someone_elses_current_is_kept() {
    let mut mock = Mock::new();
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

/// v1.6.0: servidor que não deixa o cliente começar a fila (o `_currentSong` não é
/// documentado na API v1): o app tenta uma vez, avisa, desliga a tentativa na
/// sessão e conclui os pedidos como antes (`DELETE` de quem ficou na fila).
#[test]
fn nightbot_v16_claim_gives_up_when_the_server_ignores_it() {
    let mut mock = Mock::new();
    mock.skip_needs_current = true;
    mock.queue = vec![item("a1", "dQw4w9WgXcQ", Some("Fulano")), item("b2", "fJ9rUzIMcZQ", Some("Ciclano"))];
    let r = rig(mock, auth("tok1", "ref1"), settings(NightbotFallback::Radio, false));
    r.wait("pedidos entregues", |r| r.last_sent().is_some_and(|v| v.len() == 2));
    let reqs = r.last_tracks();
    r.play(reqs[0].clone());
    r.wait("aviso na tela", |r| r.handle.status().notice_text(Instant::now()).is_some_and(|n| n.contains("música atual")));
    assert_eq!(r.count("/skip"), 1);
    r.play(reqs[1].clone());
    r.wait("a1 concluído por DELETE", |r| r.log_has("DELETE /1/song_requests/queue/a1"));
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(r.count("/skip"), 1, "não insiste na sessão");
    assert_eq!(queue_ids(&r), ["b2"]);
}

/// v1.6.0, AO VIVO na conta do Nightbot conectada no app (`nightbot.dat`): confere
/// no servidor real o que a API v1 não documenta — se o pedido da fila vira o
/// `_currentSong` com `promote` + `skip` e se concluir com `skip` avança para o
/// próximo. Só roda com a fila do canal vazia (nunca mexe em pedidos reais), pede 2
/// músicas como o dono do canal e as remove no fim. Tokens renovados são salvos.
/// `cargo test live_nightbot_v16_current_song -- --ignored --nocapture`
#[test]
#[ignore = "mexe na fila real de pedidos do canal do Nightbot conectado"]
fn live_nightbot_v16_current_song_on_the_real_api() {
    use super::provider::{NightbotProvider, SongRequestProvider};
    use super::sync::{claim_plan, Claim};
    let auth = super::token::load().expect("conecte o Nightbot no app antes (Configurações > Integrações)");
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let http = crate::api::build_http_client().expect("cliente HTTP");
    let save: super::provider::TokenSaver = Box::new(|a| {
        super::token::save(a).expect("salvar o token renovado");
    });
    let mut nb = NightbotProvider::new(NightbotApi::new(http, super::api::API_BASE), save, Some(auth));
    rt.block_on(async {
        let current = |s: &super::api::QueueState| s.current.as_ref().map(|c| (c.id.clone(), c.user.clone()));
        let st = nb.queue().await.expect("fila do canal");
        println!("antes: atual = {:?}, fila = {}, pedidos ligados = {}", current(&st), st.queue.len(), st.requests_enabled);
        assert!(st.requests_enabled, "ligue os pedidos de música no painel do Nightbot");
        assert!(st.queue.is_empty(), "a fila do canal precisa estar vazia (o teste não mexe em pedidos reais)");
        assert!(st.current.as_ref().is_none_or(|c| c.user.is_none()), "há um pedido real como atual: rode com a fila parada");

        let a = nb.add_for_test("https://youtu.be/dQw4w9WgXcQ").await.expect("pedir a 1ª música");
        let b = nb.add_for_test("https://youtu.be/fJ9rUzIMcZQ").await.expect("pedir a 2ª música");
        let st = nb.queue().await.unwrap();
        println!("depois de pedir 2: atual = {:?}, fila = {:?}", current(&st), st.queue.iter().map(|q| &q.id).collect::<Vec<_>>());
        let auto_current = st.current.as_ref().is_some_and(|c| c.id == a.id);

        // O app toca a 2ª primeiro (fora de ordem): promote + skip.
        let claim = claim_plan(&st, &b.id, &|_| false);
        println!("decisão para a 2ª: {claim:?}");
        if let Claim::Take { promote } = claim {
            nb.make_current(&b.id, promote).await.expect("promote + skip");
        }
        let st = nb.queue().await.unwrap();
        let claimed = st.current.as_ref().is_some_and(|c| c.id == b.id);
        println!("depois do claim: atual = {:?}, fila = {:?}", current(&st), st.queue.iter().map(|q| &q.id).collect::<Vec<_>>());

        // Concluir a 2ª (como o app faz no fim): o skip avança para a 1ª?
        nb.finish(&b.id).await.expect("concluir a 2ª");
        let st = nb.queue().await.unwrap();
        let advanced = st.current.as_ref().is_some_and(|c| c.id == a.id);
        println!("depois de concluir a 2ª: atual = {:?}, fila = {}", current(&st), st.queue.len());

        // Limpeza: tira as duas (skip se atual, DELETE se na fila).
        for id in [&a.id, &b.id] {
            nb.finish(id).await.expect("limpar");
        }
        let st = nb.queue().await.unwrap();
        println!("limpo: atual = {:?}, fila = {}", current(&st), st.queue.len());
        println!("RESULTADO: 1º pedido virou atual sozinho = {auto_current}; claim = {claimed}; skip avança = {advanced}");
        assert!(!st.queue.iter().any(|q| q.id == a.id || q.id == b.id), "itens de teste ficaram na fila");
        assert!(claimed, "o Nightbot não fez do pedido a música atual com promote + skip");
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

