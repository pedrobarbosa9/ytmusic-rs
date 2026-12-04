//! v1.7: servidor HTTP local **opcional** para o Browser Source do OBS.
//!
//! O OBS carrega `file://` com CORS bloqueado: o overlay não consegue ler o
//! `now_playing.json` ao lado. Com a opção ligada (Configurações → Integrações,
//! desligada por padrão), a thread `ytm-obs-http` atende só em `127.0.0.1:<porta>`:
//!
//! - `GET /status.json` — o mesmo JSON do `now_playing.json`, calculado na hora
//!   (posição atual + `updated_at` para o overlay extrapolar);
//! - `GET /cover.jpg` — a capa da faixa atual (JPEG, da memória);
//! - `GET /overlay.html` — modelos prontos (`?modelo=cartao|barra`, `&tema=claro`;
//!   v2.0: `&autohide=N` some após N s pausado, `&cores=capa` usa as cores da capa
//!   que o `status.json` traz em `colors` — tudo no próprio script, sem rota nova).
//!
//! Superfície mínima e só leitura: bind exclusivo em `127.0.0.1` (nunca `0.0.0.0`),
//! peer conferido como loopback, **exatamente um** `Host` = `127.0.0.1:<porta>` ou
//! `localhost:<porta>` (DNS rebinding de uma página aberta no navegador não passa),
//! só `GET`/`HEAD` sem corpo, caminhos exatos, pedido ≤ 8 KB lido com prazo,
//! no máximo [`MAX_CONNS`] conexões ao mesmo tempo, `Connection: close`. Toda
//! resposta leva `Cache-Control: no-store`, `nosniff`, `no-referrer` e CSP (o HTML
//! só roda o próprio script/estilo, por hash); nenhum `Access-Control-Allow-Origin`
//! (outros sites não leem o JSON) e nada da requisição é refletido na resposta.

use std::io::{Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, SocketAddrV4, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::Duration;

use sha2::{Digest, Sha256};

/// Conexões atendidas ao mesmo tempo (o OBS consulta 1×/s; o resto é recusado).
pub const MAX_CONNS: usize = 8;
/// Teto do pedido (linha + cabeçalhos).
pub const MAX_REQUEST: usize = 8 * 1024;
const IO_TIMEOUT: Duration = Duration::from_secs(3);

const CSS: &str = include_str!("obs_overlay.css");
const JS: &str = include_str!("obs_overlay.js");

/// Endereço de cada modelo (mostrado nas Configurações).
pub fn overlay_urls(port: u16) -> [(&'static str, String); 2] {
    [
        ("Cartão (capa grande)", format!("http://127.0.0.1:{port}/overlay.html")),
        ("Barra (lower third)", format!("http://127.0.0.1:{port}/overlay.html?modelo=barra")),
    ]
}

fn sha256_b64(s: &str) -> String {
    crate::util::b64::encode(&Sha256::digest(s.as_bytes()))
}

/// HTML dos modelos e o CSP que só libera o script e o estilo embutidos (por hash).
fn overlay() -> &'static (String, String) {
    static PAGE: OnceLock<(String, String)> = OnceLock::new();
    PAGE.get_or_init(|| {
        let html = format!(
            "<!doctype html><html lang=\"pt-BR\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
             <title>ytmusic-rs — overlay</title><style>{CSS}</style></head><body>\
             <div id=\"np\"><div class=\"box\"><img id=\"cover\" alt=\"\"><div class=\"txt\"><div id=\"title\"></div><div id=\"artist\"></div>\
             <div id=\"req\"></div><div class=\"prog\"><span id=\"cur\"></span><div class=\"trk\"><div id=\"bar\"></div></div><span id=\"tot\"></span></div>\
             </div></div></div><script>{JS}</script></body></html>"
        );
        let csp = format!(
            "default-src 'none'; img-src 'self'; connect-src 'self'; style-src 'sha256-{}'; script-src 'sha256-{}'; \
             base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
            sha256_b64(CSS),
            sha256_b64(JS)
        );
        (html, csp)
    })
}

/// De onde vêm os dados (a thread `ytm-os` liga ao player; os testes, a valores fixos).
#[derive(Clone)]
pub struct Source {
    /// JSON do estado atual (o mesmo formato de [`super::obs::json_for`]).
    pub status: Arc<dyn Fn() -> String + Send + Sync>,
    /// Capa JPEG da faixa atual.
    pub cover: Arc<dyn Fn() -> Option<Arc<Vec<u8>>> + Send + Sync>,
}

/// Situação do servidor, mostrada nas Configurações.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ServerState {
    #[default]
    Off,
    Running(u16),
    Failed(u16, String),
}

fn state_slot() -> &'static Mutex<ServerState> {
    static S: OnceLock<Mutex<ServerState>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(ServerState::Off))
}

/// Estado atual (para a UI).
pub fn state() -> ServerState {
    state_slot().lock().unwrap_or_else(|p| p.into_inner()).clone()
}

pub fn set_state(s: ServerState) {
    *state_slot().lock().unwrap_or_else(|p| p.into_inner()) = s;
}

/// Servidor em execução; parar = `Drop` (fecha o socket e espera a thread).
pub struct ObsServer {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl ObsServer {
    /// Abre `127.0.0.1:<port>` (porta ocupada = erro legível). `port` 0 = qualquer (testes).
    pub fn start(port: u16, src: Source) -> std::io::Result<Self> {
        let listener = TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, port)).map_err(|e| {
            if e.kind() == std::io::ErrorKind::AddrInUse {
                std::io::Error::new(e.kind(), format!("a porta {port} já está em uso por outro programa"))
            } else {
                e
            }
        })?;
        let addr = listener.local_addr()?;
        let stop = Arc::new(AtomicBool::new(false));
        let stop2 = stop.clone();
        let thread = std::thread::Builder::new().name("ytm-obs-http".into()).spawn(move || accept_loop(listener, addr.port(), src, stop2))?;
        tracing::info!("servidor do OBS em http://127.0.0.1:{}/overlay.html", addr.port());
        Ok(Self { addr, stop, thread: Some(thread) })
    }

    pub fn port(&self) -> u16 {
        self.addr.port()
    }
}

impl Drop for ObsServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Acorda o `accept` bloqueado.
        let _ = TcpStream::connect_timeout(&self.addr, Duration::from_millis(300));
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        tracing::info!("servidor do OBS parado");
    }
}

fn accept_loop(listener: TcpListener, port: u16, src: Source, stop: Arc<AtomicBool>) {
    let active = Arc::new(AtomicUsize::new(0));
    for conn in listener.incoming() {
        if stop.load(Ordering::SeqCst) {
            break;
        }
        let Ok(stream) = conn else {
            // Erro persistente do `accept` (sem buffers/handles): sem a pausa o laço
            // giraria a 100% de um núcleo.
            std::thread::sleep(Duration::from_millis(50));
            continue;
        };
        // Bind em 127.0.0.1 já garante; confere de novo por defesa em profundidade.
        if !stream.peer_addr().is_ok_and(|a| a.ip().is_loopback()) {
            let _ = stream.shutdown(Shutdown::Both);
            continue;
        }
        if active.load(Ordering::SeqCst) >= MAX_CONNS {
            let _ = stream.shutdown(Shutdown::Both);
            continue;
        }
        active.fetch_add(1, Ordering::SeqCst);
        let (src, active2) = (src.clone(), active.clone());
        let spawned = std::thread::Builder::new().name("ytm-obs-conn".into()).spawn(move || {
            handle(stream, port, &src);
            active2.fetch_sub(1, Ordering::SeqCst);
        });
        if spawned.is_err() {
            active.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

/// Recurso pedido (caminho exato, query ignorada).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    Status,
    Cover,
    Overlay,
}

/// Resultado da validação do pedido (puro, testável).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Ok { route: Route, head: bool },
    Reject(u16),
}

/// `Host` aceito: `127.0.0.1:<porta>` ou `localhost:<porta>` (sem espaço/controle/`@`).
pub fn host_ok(value: &str, port: u16) -> bool {
    let v = value.trim();
    if v.chars().any(|c| c.is_control() || c.is_whitespace() || c == '@') {
        return false;
    }
    let Some((host, p)) = v.rsplit_once(':') else { return false };
    p == port.to_string() && (host == "127.0.0.1" || host.eq_ignore_ascii_case("localhost"))
}

/// Valida a requisição inteira (linha + cabeçalhos, sem o `\r\n\r\n` final).
pub fn classify(head: &str, port: u16) -> Verdict {
    let mut lines = head.split("\r\n");
    let line = lines.next().unwrap_or_default();
    let mut parts = line.split(' ');
    let (Some(method), Some(target), Some(version), None) = (parts.next(), parts.next(), parts.next(), parts.next()) else {
        return Verdict::Reject(400);
    };
    if version != "HTTP/1.1" && version != "HTTP/1.0" {
        return Verdict::Reject(400);
    }
    let mut hosts = 0;
    let mut host_valid = false;
    for h in lines {
        let Some((name, value)) = h.split_once(':') else { return Verdict::Reject(400) };
        if name.is_empty() || name.contains(|c: char| c.is_whitespace() || c.is_control()) {
            return Verdict::Reject(400);
        }
        if name.eq_ignore_ascii_case("host") {
            hosts += 1;
            host_valid = host_ok(value, port);
        } else if name.eq_ignore_ascii_case("transfer-encoding") || (name.eq_ignore_ascii_case("content-length") && value.trim() != "0") {
            return Verdict::Reject(400); // nenhum recurso aceita corpo
        }
    }
    if hosts != 1 || !host_valid {
        return Verdict::Reject(421);
    }
    let head_only = match method {
        "GET" => false,
        "HEAD" => true,
        _ => return Verdict::Reject(405),
    };
    if target.len() > 512 || !target.starts_with('/') || target.contains(|c: char| c.is_control() || c == '\\' || c == '#') {
        return Verdict::Reject(400);
    }
    let path = target.split_once('?').map_or(target, |(p, _)| p);
    let route = match path {
        "/status.json" => Route::Status,
        "/cover.jpg" => Route::Cover,
        "/overlay.html" => Route::Overlay,
        _ => return Verdict::Reject(404),
    };
    Verdict::Ok { route, head: head_only }
}

fn reason(code: u16) -> &'static str {
    match code {
        200 => "OK",
        400 => "Bad Request",
        404 => "Not Found",
        405 => "Method Not Allowed",
        408 => "Request Timeout",
        421 => "Misdirected Request",
        431 => "Request Header Fields Too Large",
        _ => "Error",
    }
}

/// Resposta completa (cabeçalhos de segurança sempre).
pub fn response(code: u16, ctype: &str, csp: &str, body: &[u8], head: bool) -> Vec<u8> {
    let allow = if code == 405 { "Allow: GET, HEAD\r\n" } else { "" };
    let mut out = format!(
        "HTTP/1.1 {code} {}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nCache-Control: no-store\r\n\
         X-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\nCross-Origin-Resource-Policy: same-origin\r\n\
         Content-Security-Policy: {csp}\r\n{allow}Connection: close\r\n\r\n",
        reason(code),
        body.len()
    )
    .into_bytes();
    if !head {
        out.extend_from_slice(body);
    }
    out
}

/// Resposta para um pedido já lido (sem tocar em socket; usada pelo `handle` e nos testes).
pub fn respond(head: &str, port: u16, src: &Source) -> Vec<u8> {
    const NONE: &str = "default-src 'none'; frame-ancestors 'none'";
    match classify(head, port) {
        Verdict::Reject(code) => response(code, "text/plain; charset=utf-8", NONE, reason(code).as_bytes(), false),
        Verdict::Ok { route: Route::Status, head } => {
            response(200, "application/json; charset=utf-8", NONE, (src.status)().as_bytes(), head)
        }
        Verdict::Ok { route: Route::Cover, head } => match (src.cover)() {
            Some(jpg) => response(200, "image/jpeg", NONE, &jpg, head),
            None => response(404, "text/plain; charset=utf-8", NONE, b"Not Found", head),
        },
        Verdict::Ok { route: Route::Overlay, head } => {
            let (html, csp) = overlay();
            response(200, "text/html; charset=utf-8", csp, html.as_bytes(), head)
        }
    }
}

fn handle(mut stream: TcpStream, port: u16, src: &Source) {
    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
    // Prazo do pedido inteiro (não por leitura): 1 byte a cada 2 s seguraria uma
    // das [`MAX_CONNS`] vagas por horas (auditoria v1.7.1).
    let deadline = std::time::Instant::now() + IO_TIMEOUT;
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 1024];
    let end = loop {
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break Some(i);
        }
        if buf.len() >= MAX_REQUEST {
            break None;
        }
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() || stream.set_read_timeout(Some(left)).is_err() {
            return;
        }
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => return,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    };
    let out = match end.and_then(|i| std::str::from_utf8(&buf[..i]).ok()) {
        Some(head) => respond(head, port, src),
        None => response(if end.is_none() { 431 } else { 400 }, "text/plain; charset=utf-8", "default-src 'none'", b"", false),
    };
    let _ = stream.write_all(&out);
    let _ = stream.flush();
    let _ = stream.shutdown(Shutdown::Both);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn src() -> Source {
        Source {
            status: Arc::new(|| r#"{"title":"Música","state":"playing"}"#.to_owned()),
            cover: Arc::new(|| Some(Arc::new(vec![0xFF, 0xD8, 0xFF, 0xE0]))),
        }
    }

    fn req(head: &str) -> String {
        format!("{head}\r\n\r\n")
    }

    fn header_block(resp: &[u8]) -> String {
        let s = String::from_utf8_lossy(resp);
        s.split("\r\n\r\n").next().unwrap_or_default().to_owned()
    }

    #[test]
    fn v17_obs_classify_accepts_only_exact_paths_and_hosts() {
        let p = 48913;
        let ok = |h: &str| classify(h, p);
        assert_eq!(ok("GET /status.json HTTP/1.1\r\nHost: 127.0.0.1:48913"), Verdict::Ok { route: Route::Status, head: false });
        assert_eq!(ok("HEAD /cover.jpg?v=abc HTTP/1.1\r\nHost: localhost:48913"), Verdict::Ok { route: Route::Cover, head: true });
        assert_eq!(ok("GET /overlay.html?modelo=barra HTTP/1.1\r\nHost: LOCALHOST:48913\r\nUser-Agent: OBS"), Verdict::Ok { route: Route::Overlay, head: false });
        // Host ausente, repetido, de outro nome (DNS rebinding), outra porta, com credencial.
        for bad in [
            "GET /status.json HTTP/1.1",
            "GET /status.json HTTP/1.1\r\nHost: 127.0.0.1:48913\r\nHost: 127.0.0.1:48913",
            "GET /status.json HTTP/1.1\r\nHost: evil.example:48913",
            "GET /status.json HTTP/1.1\r\nHost: 127.0.0.1:80",
            "GET /status.json HTTP/1.1\r\nHost: user@127.0.0.1:48913",
            "GET /status.json HTTP/1.1\r\nHost: 127.0.0.1",
            "GET /status.json HTTP/1.1\r\nHost: 192.168.0.10:48913",
        ] {
            assert_eq!(ok(bad), Verdict::Reject(421), "{bad}");
        }
        let h = "\r\nHost: 127.0.0.1:48913";
        assert_eq!(ok(&format!("POST /status.json HTTP/1.1{h}")), Verdict::Reject(405), "só leitura");
        assert_eq!(ok(&format!("PUT /overlay.html HTTP/1.1{h}")), Verdict::Reject(405));
        assert_eq!(ok(&format!("DELETE /cover.jpg HTTP/1.1{h}")), Verdict::Reject(405));
        assert_eq!(ok(&format!("GET /status.json HTTP/1.1{h}\r\nContent-Length: 5")), Verdict::Reject(400), "sem corpo");
        assert_eq!(ok(&format!("GET /status.json HTTP/1.1{h}\r\nTransfer-Encoding: chunked")), Verdict::Reject(400));
        for path in ["/", "/now_playing.json", "/../library.db", "/status.json/", "/STATUS.JSON", "/session.dat", "//status.json"] {
            assert_eq!(ok(&format!("GET {path} HTTP/1.1{h}")), Verdict::Reject(404), "{path}");
        }
        assert_eq!(ok(&format!("GET \\status.json HTTP/1.1{h}")), Verdict::Reject(400));
        assert_eq!(ok(&format!("GET /status.json HTTP/2{h}")), Verdict::Reject(400));
        assert_eq!(ok(&format!("GET  /status.json HTTP/1.1{h}")), Verdict::Reject(400));
        assert_eq!(ok(&format!("GET /{} HTTP/1.1{h}", "a".repeat(600))), Verdict::Reject(400));
    }

    #[test]
    fn v17_obs_responses_are_no_store_and_locked_down() {
        let s = src();
        let r = respond("GET /status.json HTTP/1.1\r\nHost: 127.0.0.1:1234", 1234, &s);
        let head = header_block(&r);
        assert!(head.starts_with("HTTP/1.1 200 OK"), "{head}");
        for h in ["Cache-Control: no-store", "X-Content-Type-Options: nosniff", "Referrer-Policy: no-referrer", "Connection: close", "Content-Type: application/json"] {
            assert!(head.contains(h), "falta {h}: {head}");
        }
        assert!(!head.to_ascii_lowercase().contains("access-control-allow-origin"), "sem CORS aberto");
        assert!(String::from_utf8_lossy(&r).ends_with(r#"{"title":"Música","state":"playing"}"#));
        // HEAD: só cabeçalhos, com o tamanho do corpo.
        let r = respond("HEAD /cover.jpg HTTP/1.1\r\nHost: 127.0.0.1:1234", 1234, &s);
        assert!(header_block(&r).contains("Content-Length: 4") && r.ends_with(b"\r\n\r\n"));
        // Overlay: CSP com os hashes do estilo e do script embutidos, nada de 'unsafe-inline'.
        let r = respond("GET /overlay.html?modelo=barra HTTP/1.1\r\nHost: localhost:1234", 1234, &s);
        let head = header_block(&r);
        assert!(head.contains(&format!("script-src 'sha256-{}'", sha256_b64(JS))), "{head}");
        assert!(head.contains(&format!("style-src 'sha256-{}'", sha256_b64(CSS))));
        assert!(!head.contains("unsafe-inline") && head.contains("frame-ancestors 'none'"));
        let body = String::from_utf8_lossy(&r);
        assert!(body.contains(&format!("<script>{JS}</script>")) && body.contains(&format!("<style>{CSS}</style>")));
        assert!(!JS.contains("innerHTML"), "textos do chat só por textContent");
        // Erros não refletem nada da requisição.
        let r = respond("GET /<script>alert(1)</script> HTTP/1.1\r\nHost: 127.0.0.1:1234", 1234, &s);
        assert!(header_block(&r).starts_with("HTTP/1.1 404") && !String::from_utf8_lossy(&r).contains("script"));
        let r = respond("POST /status.json HTTP/1.1\r\nHost: 127.0.0.1:1234", 1234, &s);
        assert!(header_block(&r).contains("Allow: GET, HEAD"));
        // Sem capa = 404.
        let none = Source { cover: Arc::new(|| None), ..src() };
        assert!(header_block(&respond("GET /cover.jpg HTTP/1.1\r\nHost: 127.0.0.1:1234", 1234, &none)).starts_with("HTTP/1.1 404"));
    }

    fn fetch(port: u16, raw: &[u8]) -> Vec<u8> {
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        s.write_all(raw).unwrap();
        let mut out = Vec::new();
        let _ = s.read_to_end(&mut out);
        out
    }

    #[test]
    fn v17_obs_server_binds_loopback_only_and_stops() {
        let server = ObsServer::start(0, src()).unwrap();
        let port = server.port();
        assert_eq!(server.addr.ip(), std::net::IpAddr::V4(Ipv4Addr::LOCALHOST), "nunca 0.0.0.0");
        let r = fetch(port, req(&format!("GET /status.json HTTP/1.1\r\nHost: 127.0.0.1:{port}")).as_bytes());
        assert!(String::from_utf8_lossy(&r).starts_with("HTTP/1.1 200"));
        let r = fetch(port, req(&format!("GET /cover.jpg HTTP/1.1\r\nHost: localhost:{port}")).as_bytes());
        assert!(r.ends_with(&[0xFF, 0xD8, 0xFF, 0xE0]));
        let r = fetch(port, req("GET /status.json HTTP/1.1\r\nHost: attacker.test").as_bytes());
        assert!(String::from_utf8_lossy(&r).starts_with("HTTP/1.1 421"));
        // Pedido gigante sem fim de cabeçalho: 431, sem travar o servidor.
        let r = fetch(port, &vec![b'A'; MAX_REQUEST + 100]);
        assert!(String::from_utf8_lossy(&r).starts_with("HTTP/1.1 431"));
        // Porta ocupada: erro legível.
        let err = ObsServer::start(port, src()).err().expect("porta em uso");
        assert!(err.to_string().contains("já está em uso"), "{err}");
        drop(server);
        assert!(TcpStream::connect_timeout(&SocketAddr::from((Ipv4Addr::LOCALHOST, port)), Duration::from_millis(500)).is_err(), "parou de ouvir");
        let urls = overlay_urls(48913);
        assert!(urls[0].1.starts_with("http://127.0.0.1:48913/overlay.html") && urls[1].1.ends_with("?modelo=barra"));
    }

    /// Auditoria v1.7.1: cliente lento (1 byte a cada 0,4 s, nunca termina o
    /// cabeçalho) é desligado no prazo total do pedido (antes, cada leitura tinha
    /// 3 s e ele ficava com a vaga indefinidamente).
    #[test]
    fn v171_obs_slow_client_is_cut_at_the_request_deadline() {
        let server = ObsServer::start(0, src()).unwrap();
        let port = server.port();
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(8))).unwrap();
        let mut w = s.try_clone().unwrap();
        let drip = std::thread::spawn(move || {
            for b in b"GET /status.json HTTP/1.1\r\nHost: 127.0.0.1:1\r\nX-Lento: aaaaaaaaaaaaaaaaaaaa" {
                if w.write_all(&[*b]).is_err() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(400));
            }
        });
        let t0 = std::time::Instant::now();
        let mut out = Vec::new();
        let _ = s.read_to_end(&mut out);
        let took = t0.elapsed();
        assert!(took < Duration::from_millis(4500), "conexão lenta ficou aberta {took:?}");
        assert!(out.is_empty(), "nada respondido a um pedido incompleto");
        // Um pedido normal continua sendo atendido.
        let r = fetch(port, req(&format!("GET /status.json HTTP/1.1\r\nHost: 127.0.0.1:{port}")).as_bytes());
        assert!(String::from_utf8_lossy(&r).starts_with("HTTP/1.1 200"));
        drop(s);
        let _ = drip.join();
    }
}
