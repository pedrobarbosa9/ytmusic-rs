//! "Conectar Nightbot": OAuth 2 (authorization code) pelo **navegador padrão do
//! sistema** + um listener **loopback efêmero** em `127.0.0.1` (RFC 8252 §7.3).
//!
//! Por que não uma WebView embutida: o login da Twitch recusa o WebView2
//! ("Não há suporte para seu navegador no momento"). No navegador do usuário a
//! sessão da Twitch/YouTube já existe e nada dela passa pelo app.
//!
//! Fluxo: o app valida o Redirect URI (`http://127.0.0.1:<porta>/…` ou
//! `localhost`), abre o socket **antes** de abrir o navegador (porta ocupada =
//! erro claro), abre a página oficial de autorização e espera **uma** requisição
//! `GET <caminho>?code=…&state=…` com o `state` aleatório (128 bits do
//! `BCryptGenRandom`). Requisições com outro caminho, outro `Host` ou outro
//! `state` recebem 404/400 e não encerram a espera; o resto (erro do Nightbot ou
//! código válido) responde uma página curta e **fecha o listener na hora**.
//! Prazo de [`AUTH_TIMEOUT`]; "Cancelar" aborta a tarefa (o socket fecha junto).
//! O código vira tokens com o `client_secret` e tudo vai para o `nightbot.dat`
//! (DPAPI). Buffers com o código são zerados.

use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::Duration;

use anyhow::{anyhow, bail, ensure, Context, Result};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use zeroize::Zeroize;

use super::api::{authorize_url, NightbotApi, AUTHORIZE_URL};
use super::token::NightbotAuth;
use crate::util::validate::is_safe_token;

/// Tempo máximo esperando o usuário autorizar no navegador.
pub const AUTH_TIMEOUT: Duration = Duration::from_secs(300);
/// Tempo para cada conexão mandar a requisição inteira.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
/// Cabeçalho da requisição de retorno (o navegador manda bem menos).
const MAX_REQUEST: usize = 8 * 1024;

/// Mesmo esquema, host, porta e caminho, e nada de credenciais/fragmento.
fn same_endpoint(url: &reqwest::Url, base: &reqwest::Url) -> bool {
    url.scheme() == base.scheme()
        && url.host_str() == base.host_str()
        && url.port_or_known_default() == base.port_or_known_default()
        && url.path() == base.path()
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
}

/// O navegador só recebe a página de autorização oficial do Nightbot.
pub fn authorize_allowed(url: &str) -> bool {
    let Ok(u) = reqwest::Url::parse(url) else { return false };
    same_endpoint(&u, &reqwest::Url::parse(AUTHORIZE_URL).expect("URL fixa"))
}

/// Host do Redirect URI (define em que endereço o listener escuta).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoopHost {
    /// `127.0.0.1`: só IPv4.
    V4,
    /// `localhost`: IPv4 obrigatório e `[::1]` se houver (o navegador pode tentar IPv6 antes).
    Localhost,
    /// `[::1]` (v1.8.0): só IPv6. Antes era aceito no Redirect URI, mas o listener
    /// abria só `127.0.0.1` e o retorno do navegador nunca chegava (prazo esgotado).
    V6,
}

/// Destino de loopback de um Redirect URI válido.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Loopback {
    pub port: u16,
    /// Caminho sem a barra final (`/callback`).
    pub path: String,
    pub host: LoopHost,
}

/// Redirect URI aceito: `http://127.0.0.1:<porta>/<caminho>` (ou `localhost`/`[::1]`),
/// porta explícita ≥ 1024, sem credenciais, query nem fragmento. HTTPS não serve:
/// o retorno precisa chegar a este computador.
pub fn validate_redirect(s: &str) -> Result<String> {
    loopback_of(s).map(|_| s.trim().to_owned())
}

pub fn loopback_of(s: &str) -> Result<Loopback> {
    const HELP: &str = "Redirect URI deve ser http://127.0.0.1:<porta>/callback (copie o das Configurações)";
    let s = s.trim();
    if s.chars().any(|c| c.is_whitespace() || c.is_control()) || s.len() > 300 {
        bail!("{HELP}");
    }
    let u = reqwest::Url::parse(s).map_err(|_| anyhow!("{HELP}"))?;
    let host = match u.host_str() {
        Some("127.0.0.1") => Some(LoopHost::V4),
        Some("localhost") => Some(LoopHost::Localhost),
        Some("[::1]") => Some(LoopHost::V6),
        _ => None,
    };
    let port = u.port().filter(|&p| p >= 1024);
    if u.scheme() != "http"
        || host.is_none()
        || port.is_none()
        || !u.username().is_empty()
        || u.password().is_some()
        || u.query().is_some()
        || u.fragment().is_some()
    {
        bail!("{HELP}");
    }
    let path = u.path().trim_end_matches('/');
    let path = if path.is_empty() { "/".to_owned() } else { path.to_owned() };
    Ok(Loopback { port: port.unwrap_or_default(), path, host: host.unwrap_or(LoopHost::V4) })
}

pub fn validate_client(client_id: &str, client_secret: &str) -> Result<()> {
    if !is_safe_token(client_id.trim()) || client_id.len() > 128 {
        bail!("Client ID inválido");
    }
    let sec = client_secret.trim();
    if sec.is_empty() || sec.len() > 256 || sec.chars().any(|c| c.is_whitespace() || c.is_control()) {
        bail!("Client Secret inválido");
    }
    Ok(())
}

/// `state` anti-CSRF: 16 bytes aleatórios do gerador criptográfico do sistema, em hex.
///
/// v1.8.0: sem "fonte alternativa". Antes, se o `BCryptGenRandom` falhasse (e sempre
/// fora do Windows), o `state` vinha de SHA-1(hora + PID + contador) — previsível
/// para quem roda no mesmo computador. Agora a falha do gerador do sistema é erro e
/// a conexão não começa (falhar fechado); fora do Windows o gerador é o
/// `/dev/urandom` do sistema (nenhuma construção criptográfica própria).
pub fn random_state() -> Result<String> {
    let mut buf = [0u8; 16];
    #[cfg(windows)]
    {
        use windows_sys::Win32::Security::Cryptography::{BCryptGenRandom, BCRYPT_USE_SYSTEM_PREFERRED_RNG};
        // SAFETY: buffer válido de 16 bytes; sem handle de algoritmo (RNG preferido do sistema).
        let st = unsafe { BCryptGenRandom(std::ptr::null_mut(), buf.as_mut_ptr(), buf.len() as u32, BCRYPT_USE_SYSTEM_PREFERRED_RNG) };
        if st != 0 {
            bail!("o gerador aleatório do Windows falhou ({st:#x}); tente conectar de novo");
        }
    }
    #[cfg(not(windows))]
    {
        use std::io::Read;
        std::fs::File::open("/dev/urandom")
            .and_then(|mut f| f.read_exact(&mut buf))
            .context("gerador aleatório do sistema indisponível")?;
    }
    Ok(buf.iter().map(|b| format!("{b:02x}")).collect())
}

/// O que fazer com uma requisição recebida no listener.
#[derive(Debug, PartialEq, Eq)]
enum Callback {
    /// Não é o retorno esperado (outro caminho, `Host` estranho, `state` errado): segue esperando.
    Ignore(&'static str),
    /// Retorno do Nightbot com o `state` certo: código ou erro.
    Done(std::result::Result<String, String>),
}

/// Query do redirect com o `state` já conferido → código ou erro do Nightbot.
#[cfg(test)]
fn parse_callback(query: &str, expected_state: &str) -> Result<String> {
    match classify_query(query, expected_state) {
        Callback::Done(Ok(code)) => Ok(code),
        Callback::Done(Err(e)) => Err(anyhow!(e)),
        Callback::Ignore(_) => bail!("resposta do Nightbot não confere (state inválido)"),
    }
}

fn classify_query(query: &str, expected_state: &str) -> Callback {
    let mut code = None;
    let mut state = None;
    let mut error = None;
    let Ok(url) = reqwest::Url::parse(&format!("http://x/?{query}")) else { return Callback::Ignore("query inválida") };
    for (k, v) in url.query_pairs() {
        match k.as_ref() {
            "code" => code = Some(v.into_owned()),
            "state" => state = Some(v.into_owned()),
            "error" => error = Some(v.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_').take(40).collect::<String>()),
            _ => {}
        }
    }
    // Sem o `state` certo nada encerra a espera (nem um "erro" forjado por outra página).
    if state.as_deref() != Some(expected_state) {
        if let Some(c) = code.as_mut() {
            c.zeroize();
        }
        return Callback::Ignore("state inválido");
    }
    if let Some(e) = error {
        return Callback::Done(Err(if e == "access_denied" {
            "autorização negada no Nightbot".into()
        } else {
            format!("o Nightbot recusou a autorização ({e})")
        }));
    }
    let code = code.filter(|c| !c.is_empty() && c.len() <= 512 && !c.chars().any(|ch| ch.is_whitespace() || ch.is_control()));
    Callback::Done(code.ok_or_else(|| "o Nightbot não enviou o código de autorização".into()))
}

/// `Host` aceito pelo loopback: `127.0.0.1`, `localhost` ou `[::1]`, na porta do
/// Redirect URI. Nada de IPv4 mapeado em IPv6, ponto final, credenciais ou sufixos.
fn host_is_loopback(host: &str, port: u16) -> bool {
    if host.bytes().any(|b| b.is_ascii_control() || b == b' ' || b == b'@') {
        return false;
    }
    host.rsplit_once(':').is_some_and(|(name, p)| p == port.to_string() && matches!(name, "127.0.0.1" | "localhost" | "[::1]"))
}

/// Analisa a requisição HTTP crua do navegador.
fn classify_request(raw: &[u8], lb: &Loopback, expected_state: &str) -> Callback {
    let Ok(text) = std::str::from_utf8(raw) else { return Callback::Ignore("requisição inválida") };
    let mut lines = text.split("\r\n");
    let mut first = lines.next().unwrap_or("").split(' ');
    let (Some("GET"), Some(target), Some(version)) = (first.next(), first.next(), first.next()) else {
        return Callback::Ignore("método não suportado");
    };
    if !version.starts_with("HTTP/1.") || !target.starts_with('/') {
        return Callback::Ignore("requisição inválida");
    }
    // `Host` precisa ser o próprio loopback na porta certa (defesa contra DNS rebinding:
    // uma página em evil.com que passa a resolver para 127.0.0.1 manda `Host: evil.com`).
    // Exatamente um `Host`, sem caracteres de controle nem espaço no valor.
    let mut hosts = lines
        .take_while(|l| !l.is_empty())
        .filter_map(|l| l.split_once(':').filter(|(k, _)| k.eq_ignore_ascii_case("host")).map(|(_, v)| v.trim_matches([' ', '\t'])));
    let (Some(host), None) = (hosts.next(), hosts.next()) else { return Callback::Ignore("Host inválido") };
    if !host_is_loopback(host, lb.port) {
        return Callback::Ignore("Host inválido");
    }
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let path = path.trim_end_matches('/');
    let path = if path.is_empty() { "/" } else { path };
    if path != lb.path {
        return Callback::Ignore("caminho desconhecido");
    }
    classify_query(query, expected_state)
}

fn page(title: &str, body: &str) -> String {
    format!(
        "<!doctype html><html lang=\"pt-BR\"><head><meta charset=\"utf-8\"><title>{title}</title>\
         <style>body{{font-family:Segoe UI,sans-serif;background:#0f0f0f;color:#f1f1f1;display:flex;\
         align-items:center;justify-content:center;height:100vh;margin:0}}main{{max-width:440px;text-align:center}}\
         h1{{font-size:22px}}p{{color:#aaa}}</style></head><body><main><h1>{title}</h1><p>{body}</p></main></body></html>"
    )
}

async fn respond(stream: &mut TcpStream, status: &str, html: &str) {
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nX-Content-Type-Options: nosniff\r\n\
         Content-Security-Policy: default-src 'none'; style-src 'unsafe-inline'\r\nConnection: close\r\n\r\n",
        html.len()
    );
    let _ = stream.write_all(head.as_bytes()).await;
    let _ = stream.write_all(html.as_bytes()).await;
    let _ = stream.shutdown().await;
}

/// Lê uma requisição (até o fim do cabeçalho) e decide o que fazer com ela.
async fn handle(mut stream: TcpStream, lb: &Loopback, state: &str) -> Callback {
    let mut raw = Vec::with_capacity(1024);
    let mut buf = [0u8; 1024];
    let read = tokio::time::timeout(REQUEST_TIMEOUT, async {
        while !raw.windows(4).any(|w| w == b"\r\n\r\n") && raw.len() < MAX_REQUEST {
            match stream.read(&mut buf).await {
                Ok(0) | Err(_) => return false,
                Ok(n) => raw.extend_from_slice(&buf[..n]),
            }
        }
        true
    })
    .await
    .unwrap_or(false);
    buf.zeroize();
    if !read {
        raw.zeroize();
        return Callback::Ignore("requisição incompleta"); // conexão especulativa do navegador
    }
    let verdict = classify_request(&raw, lb, state);
    raw.zeroize();
    match &verdict {
        Callback::Ignore("caminho desconhecido") => {
            respond(&mut stream, "404 Not Found", &page("Página não encontrada", "Esta porta só recebe o retorno do Nightbot.")).await
        }
        Callback::Ignore(why) => respond(&mut stream, "400 Bad Request", &page("Requisição recusada", why)).await,
        Callback::Done(Ok(_)) => {
            respond(&mut stream, "200 OK", &page("Nightbot conectado", "Pode fechar esta aba e voltar ao YT Music.")).await
        }
        Callback::Done(Err(e)) => respond(&mut stream, "200 OK", &page("Nightbot não conectado", e)).await,
    }
    verdict
}

/// Abre o(s) socket(s) do loopback no endereço do Redirect URI: `127.0.0.1` (só
/// IPv4), `[::1]` (só IPv6, v1.8.0) ou `localhost` (IPv4 obrigatório + `[::1]` se
/// houver, porque o navegador pode preferir IPv6). Sempre só loopback.
async fn bind(lb: &Loopback) -> Result<(Option<TcpListener>, Option<TcpListener>)> {
    let port = lb.port;
    let fail = move |e: std::io::Error, addr: &str| {
        if e.kind() == std::io::ErrorKind::AddrInUse {
            anyhow!("a porta {port} já está em uso por outro programa; feche-o ou troque a porta do Redirect URI (aqui e no app do Nightbot)")
        } else {
            anyhow!("não foi possível escutar em {addr}:{port}: {e}")
        }
    };
    let v4 = || TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, port)));
    let v6 = || TcpListener::bind(SocketAddr::from((Ipv6Addr::LOCALHOST, port)));
    match lb.host {
        LoopHost::V4 => Ok((Some(v4().await.map_err(|e| fail(e, "127.0.0.1"))?), None)),
        LoopHost::Localhost => Ok((Some(v4().await.map_err(|e| fail(e, "127.0.0.1"))?), v6().await.ok())),
        LoopHost::V6 => {
            let l = v6().await.map_err(|e| match e.kind() {
                std::io::ErrorKind::AddrNotAvailable | std::io::ErrorKind::Unsupported => anyhow!(
                    "IPv6 indisponível neste computador: use o Redirect URI http://127.0.0.1:{port}/callback (aqui e no app do Nightbot)"
                ),
                _ => fail(e, "[::1]"),
            })?;
            Ok((None, Some(l)))
        }
    }
}

/// Espera o retorno válido no loopback (o socket fecha ao sair, com sucesso ou não).
async fn wait_callback(v4: Option<TcpListener>, v6: Option<TcpListener>, lb: &Loopback, state: &str, timeout: Duration) -> Result<String> {
    ensure!(v4.is_some() || v6.is_some(), "nenhum endereço de loopback aberto");
    let deadline = tokio::time::sleep(timeout);
    tokio::pin!(deadline);
    loop {
        let accepted = tokio::select! {
            _ = &mut deadline => bail!("tempo esgotado esperando a autorização no navegador"),
            r = async { v4.as_ref().expect("checado").accept().await }, if v4.is_some() => r,
            r = async { v6.as_ref().expect("checado").accept().await }, if v6.is_some() => r,
        };
        let Ok((stream, peer)) = accepted else { continue };
        if !peer.ip().is_loopback() {
            continue;
        }
        match handle(stream, lb, state).await {
            Callback::Done(Ok(code)) => return Ok(code),
            Callback::Done(Err(e)) => bail!("{e}"),
            Callback::Ignore(why) => tracing::debug!("loopback do Nightbot: requisição ignorada ({why})"),
        }
    }
}

/// Abre a página de autorização oficial no navegador padrão (`ShellExecuteW`, sem shell).
pub fn open_in_browser(url: &str) -> Result<()> {
    if !authorize_allowed(url) {
        bail!("URL de autorização inesperada");
    }
    crate::os::browser::shell_open(url)
}

/// Abre o navegador, espera a autorização e devolve as credenciais prontas para salvar.
/// `scopes` = [`super::api::scopes_for`]: os do Song Request e, v2.0, os do comando
/// e do anúncio só quando o usuário ligou o recurso.
pub async fn connect(api: &NightbotApi, client_id: &str, client_secret: &str, redirect_uri: &str, scopes: &str) -> Result<NightbotAuth> {
    connect_via(api, &open_in_browser, AUTHORIZE_URL, AUTH_TIMEOUT, client_id, client_secret, redirect_uri, scopes).await
}

/// [`connect`] com o "navegador" e a página de autorização escolhidos (os testes
/// usam um cliente HTTP que segue o 302 do servidor OAuth local até o loopback).
#[allow(clippy::too_many_arguments)] // o "navegador", a página e o prazo são trocados nos testes
pub(crate) async fn connect_via(
    api: &NightbotApi,
    open: &(dyn Fn(&str) -> Result<()> + Sync),
    authorize: &str,
    timeout: Duration,
    client_id: &str,
    client_secret: &str,
    redirect_uri: &str,
    scopes: &str,
) -> Result<NightbotAuth> {
    validate_client(client_id, client_secret)?;
    let redirect = validate_redirect(redirect_uri)?;
    let lb = loopback_of(&redirect)?;
    let client_id = client_id.trim();
    let state = random_state()?;
    let url = authorize_url(authorize, client_id, &redirect, &state, scopes);

    // Socket aberto antes do navegador: o retorno nunca encontra a porta fechada.
    let (v4, v6) = bind(&lb).await?;
    open(&url).context("abrindo a autorização do Nightbot")?;
    tracing::info!("autorização do Nightbot aberta no navegador; esperando o retorno na porta {} ({:?})", lb.port, lb.host);
    let mut code = wait_callback(v4, v6, &lb, &state, timeout).await?;

    let mut auth = NightbotAuth {
        client_id: client_id.to_owned(),
        client_secret: client_secret.trim().to_owned(),
        redirect_uri: redirect,
        access_token: String::new(),
        refresh_token: String::new(),
        expires_at: 0,
        user: String::new(),
    };
    let tokens = api.exchange_code(&auth.creds(), &code).await;
    code.zeroize();
    auth.apply(&tokens.map_err(|e| anyhow!("{e}"))?);
    auth.user = api.me(&auth.access_token).await.unwrap_or_default();
    if auth.user.is_empty() {
        auth.user = "conta conectada".into();
    }
    Ok(auth)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn redirect_rules() {
        assert_eq!(
            loopback_of("http://127.0.0.1:48912/callback").unwrap(),
            Loopback { port: 48912, path: "/callback".into(), host: LoopHost::V4 }
        );
        assert_eq!(loopback_of("http://localhost:53682/callback/").unwrap().host, LoopHost::Localhost);
        assert_eq!(loopback_of("http://[::1]:53682/callback").unwrap().host, LoopHost::V6);
        assert_eq!(loopback_of("http://127.0.0.1:8080/").unwrap().path, "/");
        assert!(validate_redirect(crate::models::NIGHTBOT_REDIRECT).is_ok());
        for bad in [
            "https://exemplo.com/cb",
            "http://exemplo.com:8080/cb",
            "https://127.0.0.1:48912/callback",
            "http://127.0.0.1/callback",
            "http://127.0.0.1:80/callback",
            "http://127.0.0.1:48912/callback?x=1",
            "ftp://localhost:2121/",
            "http://user:pw@localhost:8080/",
            "http://localhost:8080/#x",
            "http://localhost.evil.com:8080/",
            "http://127.0.0.2:8080/",
            "javascript:alert(1)",
            "http://local host:8080/",
            "",
        ] {
            assert!(validate_redirect(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn callback_checks_state_and_errors() {
        assert_eq!(parse_callback("code=ABC123&state=s1", "s1").unwrap(), "ABC123");
        assert!(parse_callback("code=ABC123&state=s2", "s1").unwrap_err().to_string().contains("state"));
        assert!(parse_callback("code=ABC123", "s1").is_err(), "sem state");
        assert!(parse_callback("error=access_denied&state=s1", "s1").unwrap_err().to_string().contains("negada"));
        assert!(parse_callback("state=s1", "s1").is_err(), "sem código");
        assert!(parse_callback("code=a%20b&state=s1", "s1").is_err(), "espaço no código");
        // Erro com state errado não encerra a espera (outra página não derruba o fluxo).
        assert_eq!(classify_query("error=access_denied&state=forjado", "s1"), Callback::Ignore("state inválido"));
    }

    #[test]
    fn loopback_request_filter() {
        let lb = loopback_of("http://127.0.0.1:48912/callback").unwrap();
        let req = |target: &str, host: &str| format!("GET {target} HTTP/1.1\r\nHost: {host}\r\nUser-Agent: x\r\n\r\n");
        let ok = req("/callback?code=C1&state=s1", "127.0.0.1:48912");
        assert_eq!(classify_request(ok.as_bytes(), &lb, "s1"), Callback::Done(Ok("C1".into())));
        assert_eq!(classify_request(req("/callback/?code=C1&state=s1", "localhost:48912").as_bytes(), &lb, "s1"), Callback::Done(Ok("C1".into())));
        assert_eq!(classify_request(req("/favicon.ico", "127.0.0.1:48912").as_bytes(), &lb, "s1"), Callback::Ignore("caminho desconhecido"));
        assert_eq!(classify_request(req("/callback?code=C1&state=s2", "127.0.0.1:48912").as_bytes(), &lb, "s1"), Callback::Ignore("state inválido"));
        // DNS rebinding: outro nome apontando para 127.0.0.1.
        assert_eq!(classify_request(req("/callback?code=C1&state=s1", "evil.com:48912").as_bytes(), &lb, "s1"), Callback::Ignore("Host inválido"));
        assert_eq!(classify_request(req("/callback?code=C1&state=s1", "127.0.0.1:1").as_bytes(), &lb, "s1"), Callback::Ignore("Host inválido"));
        // Variações de Host que não podem passar.
        for bad in [
            "127.0.0.1.evil.com:48912",
            "127.0.0.1:48912.evil.com",
            "evil.com@127.0.0.1:48912",
            "localhost.:48912",
            "LOCALHOST:48912x",
            "[::ffff:127.0.0.1]:48912",
            "127.0.0.1",
            "127.0.0.1:048912",
            "0.0.0.0:48912",
            "",
        ] {
            assert_eq!(classify_request(req("/callback?code=C1&state=s1", bad).as_bytes(), &lb, "s1"), Callback::Ignore("Host inválido"), "{bad:?}");
        }
        assert_eq!(classify_request(req("/callback?code=C1&state=s1", "[::1]:48912").as_bytes(), &lb, "s1"), Callback::Done(Ok("C1".into())));
        // Sem Host, Host duplicado (o segundo apontando para fora), Host no corpo, controle.
        let none = "GET /callback?code=C1&state=s1 HTTP/1.1\r\nUser-Agent: x\r\n\r\n";
        assert_eq!(classify_request(none.as_bytes(), &lb, "s1"), Callback::Ignore("Host inválido"));
        let dup = "GET /callback?code=C1&state=s1 HTTP/1.1\r\nHost: 127.0.0.1:48912\r\nhost: evil.com:48912\r\n\r\n";
        assert_eq!(classify_request(dup.as_bytes(), &lb, "s1"), Callback::Ignore("Host inválido"));
        let body = "GET /callback?code=C1&state=s1 HTTP/1.1\r\nX: y\r\n\r\nHost: 127.0.0.1:48912\r\n";
        assert_eq!(classify_request(body.as_bytes(), &lb, "s1"), Callback::Ignore("Host inválido"));
        let ctl = "GET /callback?code=C1&state=s1 HTTP/1.1\r\nHost: 127.0.0.1:48912\x0b\r\n\r\n";
        assert_eq!(classify_request(ctl.as_bytes(), &lb, "s1"), Callback::Ignore("Host inválido"));
        assert!(host_is_loopback("localhost:48912", 48912) && !host_is_loopback("localhost:48913", 48912));
        let post = "POST /callback?code=C1&state=s1 HTTP/1.1\r\nHost: 127.0.0.1:48912\r\n\r\n";
        assert_eq!(classify_request(post.as_bytes(), &lb, "s1"), Callback::Ignore("método não suportado"));
        assert_eq!(classify_request(b"\xff\xfe\r\n\r\n", &lb, "s1"), Callback::Ignore("requisição inválida"));
    }

    #[test]
    fn browser_only_gets_the_nightbot_authorize_page() {
        assert!(authorize_allowed("https://api.nightbot.tv/oauth2/authorize?response_type=code&client_id=x"));
        for bad in [
            "https://api.nightbot.tv/oauth2/authorize/../../1/me?x",
            "https://api.nightbot.tv.evil.com/oauth2/authorize?x",
            "http://api.nightbot.tv/oauth2/authorize?x",
            "https://user@api.nightbot.tv/oauth2/authorize?x",
            "https://api.nightbot.tv/oauth2/authorizeX?x",
            "https://api.nightbot.tv:444/oauth2/authorize?x",
            "file:///C:/Windows/win.ini",
            "http://127.0.0.1:9/oauth2/authorize?x",
            "",
        ] {
            assert!(!authorize_allowed(bad), "{bad}");
            assert!(open_in_browser(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn state_is_random_hex() {
        let (a, b) = (random_state().unwrap(), random_state().unwrap());
        assert_eq!(a.len(), 32);
        assert!(a.bytes().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a, b);
        assert!(validate_client("abc-123", "segredo").is_ok());
        assert!(validate_client("abc 123", "segredo").is_err());
        assert!(validate_client("abc", "").is_err());
        assert!(validate_client("abc", "com espaço").is_err());
    }

    /// Porta ocupada = erro claro antes de abrir o navegador; prazo esgotado = erro e porta livre.
    #[test]
    fn loopback_port_in_use_and_timeout() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let api = NightbotApi::new(reqwest::Client::new(), "http://127.0.0.1:9");
        let busy = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = busy.local_addr().unwrap().port();
        let redirect = format!("http://127.0.0.1:{port}/callback");
        let opened = std::sync::atomic::AtomicBool::new(false);
        let open = |_: &str| -> Result<()> {
            opened.store(true, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        };
        let e = rt.block_on(connect_via(&api, &open, AUTHORIZE_URL, Duration::from_secs(1), "cid", "s", &redirect, crate::nightbot::api::SCOPES)).unwrap_err();
        assert!(e.to_string().contains("já está em uso"), "{e}");
        assert!(!opened.load(std::sync::atomic::Ordering::SeqCst), "navegador não abre com a porta ocupada");
        drop(busy);
        let t0 = Instant::now();
        let e = rt.block_on(connect_via(&api, &open, AUTHORIZE_URL, Duration::from_millis(300), "cid", "s", &redirect, crate::nightbot::api::SCOPES)).unwrap_err();
        assert!(e.to_string().contains("tempo esgotado") && t0.elapsed() < Duration::from_secs(3), "{e}");
        std::net::TcpListener::bind(("127.0.0.1", port)).expect("porta liberada depois do prazo");
    }

    /// v1.8.0 (hipótese 2.3 confirmada): Redirect URI `http://[::1]:<porta>/…` era
    /// aceito, mas o listener abria só `127.0.0.1` — o navegador voltava para `::1`,
    /// encontrava a porta fechada e a conexão só terminava no prazo de 5 min. Agora
    /// `[::1]` escuta em IPv6 (e nada em IPv4); `127.0.0.1` continua só IPv4.
    #[test]
    fn v18_ipv6_redirect_listens_where_the_browser_returns() {
        let Ok(probe) = std::net::TcpListener::bind("[::1]:0") else {
            println!("IPv6 de loopback indisponível nesta máquina: teste ignorado");
            return;
        };
        let port = probe.local_addr().unwrap().port();
        drop(probe);
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let lb = loopback_of(&format!("http://[::1]:{port}/callback")).unwrap();
        let (v4, v6) = rt.block_on(bind(&lb)).expect("escuta em [::1]");
        assert!(v4.is_none() && v6.is_some(), "só IPv6");
        assert!(std::net::TcpStream::connect(("127.0.0.1", port)).is_err(), "nada em IPv4 para um Redirect [::1]");
        let browser = std::thread::spawn(move || {
            use std::io::{Read, Write};
            let mut s = std::net::TcpStream::connect(("::1", port)).expect("o navegador alcança [::1]");
            write!(s, "GET /callback?code=C6&state=s1 HTTP/1.1\r\nHost: [::1]:{port}\r\n\r\n").unwrap();
            let mut out = String::new();
            let _ = s.read_to_string(&mut out);
            out
        });
        let code = rt.block_on(wait_callback(v4, v6, &lb, "s1", Duration::from_secs(5))).expect("retorno recebido");
        assert_eq!(code, "C6");
        assert!(browser.join().unwrap().starts_with("HTTP/1.1 200"));
        // 127.0.0.1 continua só IPv4.
        let lb4 = loopback_of(&format!("http://127.0.0.1:{port}/callback")).unwrap();
        let (v4, v6) = rt.block_on(bind(&lb4)).unwrap();
        assert!(v4.is_some() && v6.is_none());
    }
}
