//! Erros de rede vistos pelo usuário: classificação (gateway, tempo esgotado,
//! proxy, certificado, sem internet) e textos em português.
//!
//! As mensagens chegam de três fontes: `reqwest` (InnerTube, LRCLIB, Nightbot,
//! download do áudio), o `bail!` do InnerTube (`respondeu HTTP 502: …`) e a linha
//! `ERROR:` do yt-dlp (`HTTP Error 504: Gateway Time-out`, `<urlopen error [WinError
//! 10060]>`, `ProxyError`, `CERTIFICATE_VERIFY_FAILED`). Toda entrada já passou por
//! [`super::redact`] (sem query de URL, cookies, tokens nem IPs); a saída nunca
//! repete o detalhe técnico quando há um texto amigável para ele.

/// Tipo de falha de rede reconhecida.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetIssue {
    /// 502/503/504: um intermediário (gateway, proxy, VPN, CDN) não obteve resposta.
    Gateway,
    /// Conexão ou leitura que demorou demais.
    Timeout,
    /// Proxy do ambiente (`HTTPS_PROXY`/`ALL_PROXY`) recusou ou não respondeu.
    Proxy,
    /// Certificado TLS inválido/não confiável (nunca aceito).
    Certificate,
    /// Sem rota/DNS/conexão recusada ou derrubada.
    Offline,
}

const GATEWAY: &[&str] = &[
    "http 502",
    "http 503",
    "http 504",
    "http error 502",
    "http error 503",
    "http error 504",
    "502 bad gateway",
    "bad gateway",
    "gateway timeout",
    "gateway time-out",
    "service unavailable",
];
const CERTIFICATE: &[&str] = &[
    "certificate",
    "certificado",
    "unknownissuer",
    "unknown issuer",
    "badsignature",
    "notvalidforname",
    "invalidcertificate",
];
const PROXY: &[&str] = &["proxyerror", "proxy error", "unable to connect to proxy", "proxy connect", "tunnel"];
const TIMEOUT: &[&str] = &[
    "timed out",
    "timeout",
    "tempo esgotado",
    "deadline has elapsed",
    "os error 10060",
    "winerror 10060",
];
const OFFLINE: &[&str] = &[
    "dns",
    "error sending request",
    "connect",
    "conexão",
    "os error 10051",
    "os error 10065",
    "os error 11001",
    "winerror 10051",
    "winerror 10065",
    "getaddrinfo failed",
    "name resolution",
    "network",
    "unreachable",
    "connection reset",
    "connection aborted",
    "connection closed",
    "remote end closed",
    "os error 10054",
    "winerror 10054",
    "unexpected eof",
];

fn has(lower: &str, markers: &[&str]) -> bool {
    markers.iter().any(|m| lower.contains(m))
}

/// Reconhece a falha de rede numa mensagem (já redigida). A ordem importa:
/// "504 Gateway Time-out" é gateway, não tempo esgotado; "proxy connect" é proxy.
pub fn classify(msg: &str) -> Option<NetIssue> {
    let lower = msg.to_lowercase();
    if has(&lower, GATEWAY) {
        Some(NetIssue::Gateway)
    } else if has(&lower, CERTIFICATE) {
        Some(NetIssue::Certificate)
    } else if has(&lower, PROXY) {
        Some(NetIssue::Proxy)
    } else if has(&lower, TIMEOUT) {
        Some(NetIssue::Timeout)
    } else if has(&lower, OFFLINE) {
        Some(NetIssue::Offline)
    } else {
        None
    }
}

/// Vale tentar de novo sozinho (gateway, tempo esgotado, conexão derrubada)?
/// Certificado e proxy recusado não melhoram repetindo.
pub fn is_transient(msg: &str) -> bool {
    matches!(classify(msg), Some(NetIssue::Gateway | NetIssue::Timeout | NetIssue::Offline))
}

const VPN_HINT: &str = "Se você usa VPN ou proxy, ele pode estar bloqueando ou atrasando a conexão com o YouTube: \
troque de servidor, desligue-o por um momento ou tente de novo.";

/// Título e explicação para a tela de erro.
pub fn describe(issue: NetIssue) -> (&'static str, String) {
    match issue {
        NetIssue::Gateway => (
            "O YouTube não respondeu (erro de gateway)",
            format!("Um servidor intermediário devolveu erro 502/503/504 depois de novas tentativas. {VPN_HINT}"),
        ),
        NetIssue::Timeout => ("A conexão demorou demais", format!("O YouTube não respondeu a tempo. {VPN_HINT}")),
        NetIssue::Proxy => (
            "Falha no proxy",
            "O proxy configurado nas variáveis HTTPS_PROXY/ALL_PROXY recusou ou não respondeu. \
Confira o endereço do proxy ou remova a variável e abra o app de novo."
                .to_owned(),
        ),
        NetIssue::Certificate => (
            "Conexão segura recusada",
            "O certificado apresentado não é confiável. Uma VPN, proxy ou antivírus pode estar interceptando \
o tráfego; por segurança, o app nunca aceita certificados inválidos."
                .to_owned(),
        ),
        NetIssue::Offline => (
            "Sem conexão com a internet",
            "Verifique a conexão e tente de novo. As músicas baixadas continuam tocando sem internet.".to_owned(),
        ),
    }
}

/// Texto curto para toasts: a explicação amigável quando a falha é de rede,
/// senão a própria mensagem (já redigida).
pub fn friendly(msg: &str) -> String {
    match classify(msg) {
        Some(NetIssue::Offline) => "sem conexão com a internet".to_owned(),
        Some(NetIssue::Gateway) => {
            "o YouTube não respondeu (erro de gateway). Se usa VPN ou proxy, troque de servidor ou desligue-o".to_owned()
        }
        Some(NetIssue::Timeout) => {
            "a conexão demorou demais. Se usa VPN ou proxy, ele pode estar atrasando o YouTube".to_owned()
        }
        Some(NetIssue::Proxy) => "o proxy do sistema (HTTPS_PROXY) recusou ou não respondeu".to_owned(),
        Some(NetIssue::Certificate) => {
            "certificado inválido recusado (VPN, proxy ou antivírus interceptando a conexão?)".to_owned()
        }
        None => msg.to_owned(),
    }
}

/// v2.1.1: o que dizer enquanto o player espera a rede voltar.
pub fn waiting_text(issue: NetIssue) -> &'static str {
    match issue {
        NetIssue::Offline => "Sem conexão com a internet",
        NetIssue::Timeout => "A conexão com o YouTube está lenta demais",
        NetIssue::Gateway => "O YouTube não está respondendo (erro de gateway)",
        NetIssue::Proxy => "O proxy do sistema recusou a conexão",
        NetIssue::Certificate => "Conexão segura recusada (VPN, antivírus ou página de login do Wi-Fi?)",
    }
}

/// [`friendly`] de um `anyhow::Error` (redige antes).
pub fn friendly_err(e: &anyhow::Error) -> String {
    friendly(&super::redact::error(e))
}

/// Proxy do ambiente que o `reqwest` vai usar (só `host:porta`, para o log).
/// `HTTP_PROXY` não conta: o app só faz HTTPS.
pub fn env_proxy() -> Option<String> {
    ["HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy"].iter().find_map(|k| {
        let v = std::env::var(k).ok()?;
        let v = v.trim();
        if v.is_empty() {
            return None;
        }
        Some(proxy_host(v))
    })
}

/// `esquema://usuário:senha@host:porta/…` → `host:porta` (credenciais nunca vão para o log).
pub fn proxy_host(v: &str) -> String {
    let rest = v.split_once("://").map_or(v, |(_, r)| r);
    let rest = rest.rsplit_once('@').map_or(rest, |(_, h)| h);
    rest.split(['/', '?', '#']).next().unwrap_or_default().to_owned()
}

/// Teto das respostas do InnerTube e das páginas/JS do YouTube Music (as maiores medidas:
/// ~3 MB numa biblioteca grande, ~2,5 MB no player JS).
pub const MAX_YOUTUBE_BODY: usize = 32 * 1024 * 1024;
/// Teto de uma capa baixada.
pub const MAX_IMAGE_BODY: usize = 4 * 1024 * 1024;

/// Corpo de resposta maior que o teto de [`read_capped`].
pub const TOO_LARGE: &str = "resposta grande demais";

/// Lê o corpo inteiro com teto de `max` bytes (auditoria v1.7.1: LRCLIB e Nightbot
/// liam sem limite — só o prazo da requisição segurava um corpo gigante, até
/// dezenas de MB de RAM numa conexão rápida). `Content-Length` acima do teto falha
/// antes de baixar; sem ele, falha no pedaço que passar.
pub async fn read_capped(mut resp: reqwest::Response, max: usize) -> Result<Vec<u8>, CappedError> {
    if resp.content_length().is_some_and(|n| n > max as u64) {
        return Err(CappedError::TooLarge);
    }
    let mut body = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| CappedError::Net(e.without_url()))? {
        if body.len() + chunk.len() > max {
            return Err(CappedError::TooLarge);
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// Erro de [`read_capped`].
#[derive(Debug)]
pub enum CappedError {
    Net(reqwest::Error),
    TooLarge,
}

impl std::fmt::Display for CappedError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Net(e) => write!(f, "{e}"),
            Self::TooLarge => f.write_str(TOO_LARGE),
        }
    }
}

impl std::error::Error for CappedError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_gateway_from_every_source() {
        for m in [
            "InnerTube /browse respondeu HTTP 502: ",
            "InnerTube /next respondeu HTTP 504: ",
            "yt-dlp: ERROR: [youtube] abc: Unable to download API page: HTTP Error 504: Gateway Time-out",
            "download falhou: HTTP status server error (503 Service Unavailable)",
            "HTTP status server error (502 Bad Gateway)",
        ] {
            assert_eq!(classify(m), Some(NetIssue::Gateway), "{m}");
            assert!(is_transient(m));
        }
    }

    #[test]
    fn classifies_other_network_failures() {
        assert_eq!(classify("error sending request: operation timed out"), Some(NetIssue::Timeout));
        assert_eq!(classify("yt-dlp: <urlopen error [WinError 10060] ...>"), Some(NetIssue::Timeout));
        assert_eq!(classify("yt-dlp: ERROR: ... ProxyError('Unable to connect to proxy')"), Some(NetIssue::Proxy));
        assert_eq!(
            classify("error sending request: invalid peer certificate: UnknownIssuer"),
            Some(NetIssue::Certificate)
        );
        assert_eq!(classify("yt-dlp: [SSL: CERTIFICATE_VERIFY_FAILED] certificate verify failed"), Some(NetIssue::Certificate));
        assert_eq!(classify("falha de rede em /browse: dns error"), Some(NetIssue::Offline));
        assert_eq!(classify("yt-dlp: [WinError 10054] connection reset"), Some(NetIssue::Offline));
        assert_eq!(classify("InnerTube /browse respondeu HTTP 400: Request contains an invalid argument."), None);
        assert!(!is_transient("invalid peer certificate: UnknownIssuer"));
        assert!(!is_transient("HTTP 403"));
    }

    #[test]
    fn friendly_texts_hide_details_and_mention_vpn() {
        let f = friendly("InnerTube /browse respondeu HTTP 502: ");
        assert!(f.contains("gateway") && f.contains("VPN"), "{f}");
        assert!(!f.contains("InnerTube"));
        assert_eq!(friendly("Playlist não encontrada"), "Playlist não encontrada");
        let (title, detail) = describe(NetIssue::Gateway);
        assert!(title.contains("gateway") && detail.contains("VPN"));
        assert!(describe(NetIssue::Certificate).1.contains("nunca aceita"));
    }

    #[test]
    fn proxy_host_drops_credentials() {
        assert_eq!(proxy_host("http://user:s3nha@proxy.corp:3128"), "proxy.corp:3128");
        assert_eq!(proxy_host("socks5h://10.0.0.1:1080/"), "10.0.0.1:1080");
        assert_eq!(proxy_host("proxy:8080"), "proxy:8080");
    }

    /// Auditoria v1.7.1: corpo acima do teto falha (anunciado pelo
    /// `Content-Length` sem baixar nada, ou contado pedaço a pedaço sem ele).
    #[tokio::test]
    async fn v171_read_capped_refuses_oversized_bodies() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for (i, conn) in listener.incoming().take(3).enumerate() {
                let Ok(mut s) = conn else { continue };
                let mut buf = [0u8; 2048];
                let _ = s.read(&mut buf);
                let _ = match i {
                    // Anuncia 50 MB e não manda nada.
                    0 => s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 50000000\r\n\r\n"),
                    // Sem Content-Length: 3 MB até fechar.
                    1 => s.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n").and_then(|_| {
                        let block = vec![b'x'; 64 * 1024];
                        (0..48).try_for_each(|_| s.write_all(&block))
                    }),
                    _ => s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 7\r\n\r\n{\"a\":1}"),
                };
            }
        });
        let http = reqwest::Client::new();
        let url = format!("http://127.0.0.1:{port}/");
        for want_err in [true, true, false] {
            let resp = http.get(&url).send().await.unwrap();
            let r = read_capped(resp, 1024 * 1024).await;
            match (want_err, r) {
                (true, Err(CappedError::TooLarge)) => {}
                (false, Ok(b)) => assert_eq!(b, b"{\"a\":1}"),
                (w, other) => panic!("esperava erro={w}: {other:?}"),
            }
        }
    }
}
