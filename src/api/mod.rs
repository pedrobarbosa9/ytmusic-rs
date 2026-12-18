pub mod github;
pub mod import;
pub mod innertube;
pub mod lrclib;
pub mod lyrics;
pub mod lyrics_alt;
pub mod retry;

use std::time::Duration;

/// User-Agent de um Chrome desktop atual (o mesmo usado pela janela de login).
pub const USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/142.0.0.0 Safari/537.36";

/// Cliente HTTP compartilhado (rustls, pool pequeno para economizar memória).
///
/// Rede com VPN/proxy:
/// - TLS sempre verificado pelo rustls com as raízes do `webpki-roots` (Mozilla),
///   não o repositório do Windows: um certificado de interceptação (VPN, proxy,
///   antivírus) é recusado, nunca aceito em silêncio. Nada de `danger_accept_*`.
/// - Proxy: só as variáveis `HTTPS_PROXY`/`ALL_PROXY`/`NO_PROXY` (o recurso
///   `system-proxy` do reqwest fica desligado). HTTPS passa por túnel `CONNECT`, com
///   o TLS ponta a ponta até o YouTube.
/// - Conexões ociosas saem do pool em 20 s e têm keepalive TCP de 15 s: o túnel de
///   uma VPN que trocou de servidor derruba sockets sem avisar. O pedido que pegar
///   um socket morto é refeito por [`retry::send`].
/// - IPv6 sem rota (VPN que só leva IPv4): o conector do hyper faz "Happy Eyeballs"
///   (RFC 6555) e cai para o IPv4 em 300 ms.
pub fn build_http_client() -> anyhow::Result<reqwest::Client> {
    if let Some(p) = crate::util::net::env_proxy() {
        tracing::info!("proxy do ambiente em uso: {p}");
    }
    Ok(reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .connect_timeout(Duration::from_secs(10))
        .read_timeout(Duration::from_secs(30))
        .pool_idle_timeout(Duration::from_secs(20))
        .tcp_keepalive(Duration::from_secs(15))
        .pool_max_idle_per_host(2)
        // Nunca HTTP em claro; redirecionamentos só para os domínios do app.
        .https_only(true)
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= 5 {
                attempt.error("redirecionamentos demais")
            } else if crate::util::validate::is_allowed_redirect(attempt.url()) {
                attempt.follow()
            } else {
                attempt.stop()
            }
        }))
        .build()?)
}

#[cfg(test)]
mod tests {
    /// `https_only`: nem um pedido em claro sai do processo (sem rede: falha antes de conectar).
    #[tokio::test]
    async fn plain_http_is_refused_before_connecting() {
        let http = super::build_http_client().unwrap();
        let e = http.get("http://127.0.0.1:9/").send().await.unwrap_err();
        assert!(!e.is_connect(), "nem tentou conectar: {e}");
        assert!(e.is_builder() || e.to_string().contains("scheme"), "{e}");
    }

    /// Certificados inválidos (expirado, autoassinado, raiz desconhecida)
    /// nunca são aceitos, nem com proxy do ambiente. `cargo test live_tls -- --ignored --nocapture`
    #[tokio::test]
    #[ignore]
    async fn live_tls_rejects_invalid_certs() {
        let http = super::build_http_client().unwrap();
        for host in ["expired.badssl.com", "self-signed.badssl.com", "untrusted-root.badssl.com"] {
            let r = http.get(format!("https://{host}/")).send().await;
            let e = r.expect_err(host);
            let msg = crate::util::redact::error(&anyhow::Error::new(e));
            println!("{host}: recusado ({msg})");
            assert_eq!(crate::util::net::classify(&msg), Some(crate::util::net::NetIssue::Certificate), "{host}: {msg}");
        }
        let ok = http.get("https://badssl.com/").send().await.expect("certificado válido");
        assert!(ok.status().is_success());
    }
}
