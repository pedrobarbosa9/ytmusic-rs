//! Novas tentativas curtas para falhas transitórias de HTTP (VPN, proxy, CDN).
//!
//! - `502`/`503`/`504` (gateway que não obteve resposta a tempo): 2 novas tentativas
//!   com espera crescente ([`DELAYS`]), só em pedidos idempotentes — uma criação de
//!   playlist que o gateway "perdeu" pode ter sido feita, e repetir a duplicaria.
//! - Falha de conexão (`is_connect`: nada saiu da máquina): sempre pode repetir.
//! - Conexão derrubada/tempo esgotado depois do envio: só idempotentes. Cobre a
//!   conexão ociosa do pool que a VPN matou ao trocar de servidor.

use std::time::Duration;

use reqwest::{RequestBuilder, Response, StatusCode};

/// Espera antes da 2ª e da 3ª tentativa.
pub const DELAYS: [Duration; 2] = [Duration::from_millis(400), Duration::from_millis(1200)];

/// Respostas de gateway que costumam passar sozinhas.
pub fn is_transient_status(s: StatusCode) -> bool {
    matches!(s.as_u16(), 502..=504)
}

fn retryable_error(e: &reqwest::Error, idempotent: bool) -> bool {
    // Certificado recusado também chega como erro de conexão: repetir não muda nada.
    let mut chain = e.to_string();
    let mut src = std::error::Error::source(e);
    while let Some(s) = src {
        chain.push_str(": ");
        chain.push_str(&s.to_string());
        src = s.source();
    }
    if crate::util::net::classify(&chain) == Some(crate::util::net::NetIssue::Certificate) {
        return false;
    }
    e.is_connect() || (idempotent && (e.is_timeout() || e.is_request()))
}

/// Envia `req` com as novas tentativas acima. Corpo que não dá para clonar
/// (stream) = uma tentativa só.
pub async fn send(req: RequestBuilder, idempotent: bool) -> reqwest::Result<Response> {
    send_with(req, idempotent, &DELAYS).await
}

pub async fn send_with(req: RequestBuilder, idempotent: bool, delays: &[Duration]) -> reqwest::Result<Response> {
    let mut attempt = 0;
    loop {
        let next = delays.get(attempt).and_then(|_| req.try_clone());
        let Some(retry_req) = next else {
            return req.send().await;
        };
        let result = retry_req.send().await;
        let again = match &result {
            Ok(r) => idempotent && is_transient_status(r.status()),
            Err(e) => retryable_error(e, idempotent),
        };
        if !again {
            return result;
        }
        let why = match &result {
            Ok(r) => format!("HTTP {}", r.status().as_u16()),
            Err(e) => crate::util::redact::redact(&e.to_string()),
        };
        tracing::debug!("falha transitória ({why}); nova tentativa {} de {}", attempt + 2, delays.len() + 1);
        tokio::time::sleep(delays[attempt]).await;
        attempt += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    /// Servidor HTTP mínimo que responde com os status em ordem (o último se repete).
    fn serve(statuses: Vec<u16>) -> (String, Arc<AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let h = hits.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut s) = stream else { break };
                let mut buf = [0u8; 2048];
                let _ = s.read(&mut buf);
                let n = h.fetch_add(1, Ordering::SeqCst);
                let code = statuses[n.min(statuses.len() - 1)];
                let body = if code == 200 { "{\"ok\":true}" } else { "gateway" };
                let reason = match code {
                    200 => "OK",
                    502 => "Bad Gateway",
                    503 => "Service Unavailable",
                    504 => "Gateway Timeout",
                    _ => "Other",
                };
                let _ = write!(
                    s,
                    "HTTP/1.1 {code} {reason}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        (format!("http://{addr}/"), hits)
    }

    const FAST: [Duration; 2] = [Duration::from_millis(5), Duration::from_millis(10)];

    fn rt() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap()
    }

    #[test]
    fn retry_502_then_504_then_ok() {
        let (url, hits) = serve(vec![502, 504, 200]);
        let http = reqwest::Client::new();
        let r = rt().block_on(send_with(http.post(&url).body("{}"), true, &FAST)).unwrap();
        assert_eq!(r.status(), 200);
        assert_eq!(hits.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn gives_up_after_two_retries() {
        let (url, hits) = serve(vec![503]);
        let http = reqwest::Client::new();
        let r = rt().block_on(send_with(http.get(&url), true, &FAST)).unwrap();
        assert_eq!(r.status(), 503);
        assert_eq!(hits.load(Ordering::SeqCst), 3, "1 tentativa + 2 novas");
    }

    #[test]
    fn non_idempotent_and_client_errors_are_not_repeated() {
        let (url, hits) = serve(vec![502, 200]);
        let http = reqwest::Client::new();
        let r = rt().block_on(send_with(http.post(&url).body("{}"), false, &FAST)).unwrap();
        assert_eq!(r.status(), 502, "criação de playlist não pode duplicar");
        assert_eq!(hits.load(Ordering::SeqCst), 1);

        let (url, hits) = serve(vec![404, 200]);
        let r = rt().block_on(send_with(http.get(&url), true, &FAST)).unwrap();
        assert_eq!(r.status(), 404);
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn connection_refused_is_retried_then_reported() {
        // Porta fechada: falha de conexão (nada enviado) repete até mesmo sem idempotência.
        let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let http = reqwest::Client::new();
        let started = std::time::Instant::now();
        let r = rt().block_on(send_with(http.post(format!("http://127.0.0.1:{port}/")).body("x"), false, &FAST));
        let e = r.unwrap_err();
        assert!(e.is_connect(), "{e}");
        assert!(started.elapsed() >= Duration::from_millis(15), "esperou as duas pausas");
    }

    #[test]
    fn transient_statuses() {
        for s in [502, 503, 504] {
            assert!(is_transient_status(StatusCode::from_u16(s).unwrap()));
        }
        for s in [200, 400, 401, 403, 404, 429, 500] {
            assert!(!is_transient_status(StatusCode::from_u16(s).unwrap()));
        }
    }
}
