pub mod clip;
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
    Ok(client_builder(&Timings::default()).https_only(true).build()?)
}

/// Prazos do cliente compartilhado (os testes usam os mesmos, em escala menor).
struct Timings {
    connect: Duration,
    read: Duration,
    idle: Duration,
    tcp_keepalive: Duration,
    /// v2.1.1: PING do HTTP/2 com pedido em andamento e nenhum quadro neste tempo...
    ping_after: Duration,
    /// ...e sem resposta ao PING neste prazo = conexão morta, sai do pool.
    ping_timeout: Duration,
}

impl Default for Timings {
    fn default() -> Self {
        Self {
            connect: Duration::from_secs(10),
            read: Duration::from_secs(30),
            idle: Duration::from_secs(20),
            tcp_keepalive: Duration::from_secs(15),
            ping_after: Duration::from_secs(8),
            ping_timeout: Duration::from_secs(5),
        }
    }
}

fn client_builder(t: &Timings) -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .connect_timeout(t.connect)
        .read_timeout(t.read)
        .pool_idle_timeout(t.idle)
        .tcp_keepalive(t.tcp_keepalive)
        // v2.1.1: sem isto, uma conexão HTTP/2 viva no TCP mas muda (túnel de VPN,
        // NAT, antivírus que termina o TCP na própria máquina, volta da suspensão)
        // ficava no pool enquanto chegassem pedidos: cada tentativa renovava o prazo de
        // ociosidade dela e também expirava. Só saía depois de `idle` sem pedido nenhum
        // ou reiniciando o app. O PING só sai com pedido em andamento: parado, o app não
        // gera tráfego nenhum.
        .http2_keep_alive_interval(t.ping_after)
        .http2_keep_alive_timeout(t.ping_timeout)
        .pool_max_idle_per_host(2)
        // Nunca HTTP em claro; redirecionamentos só para os domínios do app.
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= 5 {
                attempt.error("redirecionamentos demais")
            } else if crate::util::validate::is_allowed_redirect(attempt.url()) {
                attempt.follow()
            } else {
                attempt.stop()
            }
        }))
}

/// Testes: o cliente do app sem a exigência de HTTPS (servidores simulados no loopback).
#[cfg(test)]
pub(crate) fn plain_client_for_tests() -> reqwest::Client {
    client_builder(&Timings::default()).build().unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    /// Servidor HTTP/2 mínimo. A 1ª conexão responde ao 1º pedido e depois emudece:
    /// continua lendo (o TCP confirma tudo), mas não manda mais nenhum quadro. As
    /// seguintes funcionam. Devolve o endereço e o número de conexões aceitas.
    fn black_hole_server() -> (String, Arc<AtomicUsize>) {
        fn frame(kind: u8, flags: u8, stream: u32, body: &[u8]) -> Vec<u8> {
            let n = body.len() as u32;
            let mut f = vec![(n >> 16) as u8, (n >> 8) as u8, n as u8, kind, flags];
            f.extend_from_slice(&stream.to_be_bytes());
            f.extend_from_slice(body);
            f
        }
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let conns = Arc::new(AtomicUsize::new(0));
        let count = conns.clone();
        std::thread::spawn(move || {
            for conn in listener.incoming() {
                let Ok(mut s) = conn else { continue };
                let first = count.fetch_add(1, Ordering::SeqCst) == 0;
                std::thread::spawn(move || {
                    let mut preface = [0u8; 24];
                    if s.read_exact(&mut preface).is_err() || s.write_all(&frame(4, 0, 0, &[])).is_err() {
                        return;
                    }
                    let mut answered = 0;
                    loop {
                        let mut h = [0u8; 9];
                        if s.read_exact(&mut h).is_err() {
                            return;
                        }
                        let len = u32::from_be_bytes([0, h[0], h[1], h[2]]) as usize;
                        let mut body = vec![0u8; len];
                        if s.read_exact(&mut body).is_err() {
                            return;
                        }
                        if first && answered > 0 {
                            continue; // muda, mas viva no TCP
                        }
                        let stream = u32::from_be_bytes([h[5], h[6], h[7], h[8]]);
                        let reply = match h[3] {
                            // HEADERS: `:status 200` (índice 8 da tabela estática do HPACK).
                            1 => {
                                answered += 1;
                                frame(1, 0x5, stream, &[0x88])
                            }
                            4 if h[4] & 1 == 0 => frame(4, 1, 0, &[]),
                            6 if h[4] & 1 == 0 => frame(6, 1, 0, &body),
                            _ => continue,
                        };
                        if s.write_all(&reply).is_err() {
                            return;
                        }
                    }
                });
            }
        });
        (url, conns)
    }

    /// v2.1.1 ("conexão indisponível" até reiniciar): conexão HTTP/2 que emudeceu sem
    /// fechar. Sem o PING, cada tentativa renova o prazo dela no pool; com ele, o pedido
    /// seguinte já sai por uma conexão nova — sem recriar o cliente.
    #[tokio::test]
    async fn v211_dead_http2_connection_leaves_the_pool() {
        let ms = Duration::from_millis;
        let fast = Timings { read: ms(400), ping_after: ms(100), ping_timeout: ms(100), ..Default::default() };
        let old = Timings { read: ms(400), ping_after: Duration::from_secs(3600), ..Default::default() };
        for (timings, recovers) in [(old, false), (fast, true)] {
            let (url, conns) = black_hole_server();
            let http = client_builder(&timings).http2_prior_knowledge().build().unwrap();
            assert!(http.get(&url).send().await.unwrap().status().is_success(), "antes da queda");
            let mut ok = 0;
            for _ in 0..6 {
                ok += usize::from(http.get(&url).send().await.is_ok());
            }
            let n = conns.load(Ordering::SeqCst);
            if recovers {
                assert!(ok >= 4 && n == 2, "com PING: {ok}/6 ok em {n} conexões");
            } else {
                assert!(ok == 0 && n == 1, "sem PING, presa na morta: {ok}/6 ok em {n} conexões");
            }
        }
    }

    /// Nome que não resolve nas primeiras `fails` consultas (Wi-Fi voltando, VPN trocando).
    struct FlakyDns {
        fails: AtomicUsize,
        addr: std::net::SocketAddr,
    }

    impl reqwest::dns::Resolve for FlakyDns {
        fn resolve(&self, _: reqwest::dns::Name) -> reqwest::dns::Resolving {
            let fail = self.fails.try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1)).is_ok();
            let addr = self.addr;
            Box::pin(async move {
                if fail {
                    return Err("dns error: failed to lookup address information".into());
                }
                Ok(Box::new(std::iter::once(addr)) as reqwest::dns::Addrs)
            })
        }
    }

    /// v2.1.1: o **mesmo** cliente, sem reiniciar nada, volta a funcionar no pedido
    /// seguinte a cada tipo de queda — RST, conexão fechada sem resposta, corpo cortado
    /// no meio, servidor mudo e DNS fora —, e cada uma é dita pelo nome.
    #[tokio::test]
    async fn v211_the_same_client_recovers_from_every_kind_of_drop() {
        use crate::util::net::{classify, NetIssue};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        // "ok" | "rst" | "fecha" | "corta" | "mudo", por conexão (a última vale para as demais).
        let plan = Arc::new(std::sync::Mutex::new(std::collections::VecDeque::<&str>::new()));
        let p = plan.clone();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = listener.accept().await {
                let what = p.lock().unwrap().pop_front().unwrap_or("ok");
                tokio::spawn(async move {
                    let mut buf = [0u8; 2048];
                    let _ = s.read(&mut buf).await;
                    match what {
                        "ok" => {
                            let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok").await;
                        }
                        "corta" => {
                            let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5000\r\n\r\nmetade").await;
                        }
                        #[allow(deprecated)]
                        "rst" => {
                            let _ = s.set_linger(Some(Duration::ZERO));
                        }
                        "mudo" => tokio::time::sleep(Duration::from_secs(5)).await,
                        _ => {}
                    }
                });
            }
        });
        let dns = Arc::new(FlakyDns { fails: AtomicUsize::new(0), addr });
        let fast = Timings { read: Duration::from_millis(250), ..Default::default() };
        let http = client_builder(&fast).dns_resolver(dns.clone()).build().unwrap();
        let url = format!("http://musica.teste:{}/", addr.port());
        // Uma tentativa só por pedido: aqui interessa o estado do cliente, não o `retry`.
        let ask = || async {
            let r = http.get(&url).send().await.map_err(|e| e.without_url())?;
            r.text().await.map_err(|e| e.without_url())
        };
        assert_eq!(ask().await.unwrap(), "ok");
        for (what, want) in [
            ("rst", Some(NetIssue::Offline)),
            ("fecha", Some(NetIssue::Offline)),
            ("corta", None),
            ("mudo", Some(NetIssue::Timeout)),
            ("dns", Some(NetIssue::Offline)),
        ] {
            for burst in [1, 4] {
                if what == "dns" {
                    dns.fails.store(burst, Ordering::SeqCst);
                } else {
                    plan.lock().unwrap().extend(std::iter::repeat_n(what, burst));
                }
                for _ in 0..burst {
                    let e = ask().await.expect_err(what);
                    let msg = crate::util::redact::error(&anyhow::Error::new(e));
                    if want.is_some() {
                        assert_eq!(classify(&msg), want, "{what}: {msg}");
                    }
                    assert!(!msg.contains("musica.teste"), "sem URL na mensagem: {msg}");
                }
                assert_eq!(ask().await.unwrap(), "ok", "{what} ×{burst}: o pedido seguinte já funciona");
            }
        }
        // E com as novas tentativas do app a queda curta nem aparece.
        plan.lock().unwrap().extend(["rst", "fecha"]);
        let ms = Duration::from_millis;
        let r = retry::send_with(http.get(&url), true, &[ms(5), ms(10)]).await.unwrap();
        assert!(r.status().is_success());
    }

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
