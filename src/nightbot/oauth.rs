//! "Conectar Nightbot": OAuth 2 (authorization code) numa janela WebView2
//! efêmera, no mesmo padrão do login do Google.
//!
//! O app executa o próprio binário com `--nightbot-webview <perfil> <url> <redirect>`.
//! O filho abre a página de autorização do Nightbot e **intercepta a navegação**
//! para o Redirect URI cadastrado (nenhum servidor local escuta a porta): escreve
//! só a query (`code`, `state` ou `error`) em stdout e fecha. O pai confere o
//! `state` (anti-CSRF, 128 bits do `BCryptGenRandom`), troca o código pelos
//! tokens com o `client_secret` e grava tudo com DPAPI. O perfil temporário do
//! WebView2 (cookies da Twitch/YouTube) tem ACL só do usuário e é apagado ao fim.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use zeroize::Zeroize;

use super::api::{authorize_url, NightbotApi, AUTHORIZE_URL};
use super::token::NightbotAuth;
use crate::util::validate::is_safe_token;

pub const NIGHTBOT_ARG: &str = "--nightbot-webview";
const OUTPUT_MARKER: &str = "YTM_NIGHTBOT:";
/// Só em builds de depuração (testes E2E): página de autorização num servidor
/// local `http://127.0.0.1:<porta>/…`. O executável de release ignora a variável.
pub const TEST_AUTHORIZE_ENV: &str = "YTMUSIC_TEST_NIGHTBOT_AUTHORIZE";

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

/// O filho só abre a página de autorização do Nightbot (ou, em depuração, a do
/// servidor de teste local indicado pelo pai).
pub fn authorize_allowed(url: &str) -> bool {
    let Ok(u) = reqwest::Url::parse(url) else { return false };
    if same_endpoint(&u, &reqwest::Url::parse(AUTHORIZE_URL).expect("URL fixa")) {
        return true;
    }
    #[cfg(debug_assertions)]
    if let Some(base) = std::env::var(TEST_AUTHORIZE_ENV).ok().and_then(|b| reqwest::Url::parse(&b).ok()) {
        return base.scheme() == "http" && base.host_str() == Some("127.0.0.1") && same_endpoint(&u, &base);
    }
    false
}

fn test_mode() -> bool {
    cfg!(debug_assertions) && std::env::var_os(TEST_AUTHORIZE_ENV).is_some()
}

/// Redirect URI aceito: `http://localhost`/`127.0.0.1` (qualquer porta) ou HTTPS,
/// sem credenciais nem fragmento.
pub fn validate_redirect(s: &str) -> Result<String> {
    let s = s.trim();
    if s.chars().any(|c| c.is_whitespace() || c.is_control()) || s.len() > 300 {
        bail!("Redirect URI inválido");
    }
    let u = reqwest::Url::parse(s).map_err(|_| anyhow!("Redirect URI inválido"))?;
    let local = matches!(u.host_str(), Some("localhost") | Some("127.0.0.1"));
    let ok_scheme = u.scheme() == "https" || (u.scheme() == "http" && local);
    if !ok_scheme || !u.username().is_empty() || u.password().is_some() || u.fragment().is_some() || u.host_str().is_none() {
        bail!("Redirect URI deve ser http://localhost:<porta>/… ou https://…");
    }
    Ok(s.to_owned())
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

/// A URL navegada é o Redirect URI (mesmo esquema, host, porta e caminho)?
pub fn is_redirect(uri: &str, redirect: &str) -> bool {
    let (Ok(a), Ok(b)) = (reqwest::Url::parse(uri), reqwest::Url::parse(redirect)) else { return false };
    a.scheme() == b.scheme()
        && a.host_str() == b.host_str()
        && a.port_or_known_default() == b.port_or_known_default()
        && a.path().trim_end_matches('/') == b.path().trim_end_matches('/')
}

/// `state` anti-CSRF: 16 bytes aleatórios do sistema em hex.
pub fn random_state() -> String {
    let mut buf = [0u8; 16];
    #[cfg(windows)]
    {
        use windows_sys::Win32::Security::Cryptography::{BCryptGenRandom, BCRYPT_USE_SYSTEM_PREFERRED_RNG};
        // SAFETY: buffer válido de 16 bytes; sem handle de algoritmo (RNG preferido do sistema).
        let st = unsafe { BCryptGenRandom(std::ptr::null_mut(), buf.as_mut_ptr(), buf.len() as u32, BCRYPT_USE_SYSTEM_PREFERRED_RNG) };
        if st != 0 {
            tracing::warn!("BCryptGenRandom falhou ({st:#x}); usando fonte alternativa");
            fallback_random(&mut buf);
        }
    }
    #[cfg(not(windows))]
    fallback_random(&mut buf);
    buf.iter().map(|b| format!("{b:02x}")).collect()
}

fn fallback_random(buf: &mut [u8; 16]) {
    use sha1::{Digest, Sha1};
    let mut h = Sha1::new();
    h.update(crate::api::innertube::client::new_cpn());
    h.update(format!("{:?}", Instant::now()));
    h.update(std::process::id().to_le_bytes());
    buf.copy_from_slice(&h.finalize()[..16]);
}

/// Query do redirect → (`code`, `state`) ou erro do Nightbot (`access_denied`).
pub fn parse_callback(query: &str, expected_state: &str) -> Result<String> {
    let mut code = None;
    let mut state = None;
    let mut error = None;
    for (k, v) in reqwest::Url::parse(&format!("http://x/?{query}")).map_err(|_| anyhow!("resposta inválida"))?.query_pairs() {
        match k.as_ref() {
            "code" => code = Some(v.into_owned()),
            "state" => state = Some(v.into_owned()),
            "error" => error = Some(v.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '_').take(40).collect::<String>()),
            _ => {}
        }
    }
    if let Some(e) = error {
        if e == "access_denied" {
            bail!("autorização negada no Nightbot");
        }
        bail!("o Nightbot recusou a autorização ({e})");
    }
    if state.as_deref() != Some(expected_state) {
        bail!("resposta do Nightbot não confere (state inválido)");
    }
    let code = code.filter(|c| !c.is_empty() && c.len() <= 512 && !c.chars().any(|ch| ch.is_whitespace() || ch.is_control()));
    code.ok_or_else(|| anyhow!("o Nightbot não enviou o código de autorização"))
}

// ---------------------------------------------------------------------------
// Processo filho
// ---------------------------------------------------------------------------

pub fn run_auth_window(profile_dir: PathBuf, url: String, redirect: String) -> Result<()> {
    use tao::dpi::LogicalSize;
    use tao::event::{Event, StartCause, WindowEvent};
    use tao::event_loop::{ControlFlow, EventLoop};
    use tao::window::WindowBuilder;
    use wry::{WebContext, WebViewBuilder};

    if !authorize_allowed(&url) || validate_redirect(&redirect).is_err() {
        bail!("argumentos inválidos");
    }
    // Teste E2E (só depuração): janela invisível e sem foco, para não atrapalhar quem usa o PC.
    let quiet = test_mode();
    let event_loop = EventLoop::new();
    let window = WindowBuilder::new()
        .with_title("Conectar Nightbot — YT Music")
        .with_inner_size(LogicalSize::new(560.0, 760.0))
        .with_visible(!quiet)
        .with_focused(!quiet)
        .build(&event_loop)
        .context("não foi possível criar a janela do Nightbot")?;

    let captured: Arc<Mutex<Option<String>>> = Arc::default();
    let sink = captured.clone();
    let target = redirect.clone();
    let mut web_context = WebContext::new(Some(profile_dir));
    let _webview = WebViewBuilder::with_web_context(&mut web_context)
        .with_url(&url)
        .with_user_agent(crate::api::USER_AGENT)
        // Chegou ao Redirect URI: guarda a query e cancela a navegação (nada sai para a porta local).
        .with_navigation_handler(move |mut uri: String| {
            if is_redirect(&uri, &target) {
                let query = reqwest::Url::parse(&uri).ok().and_then(|u| u.query().map(str::to_owned)).unwrap_or_default();
                uri.zeroize(); // tem o código de autorização
                if let Ok(mut c) = sink.lock() {
                    *c = Some(query);
                }
                return false;
            }
            true
        })
        .build(&window)
        .context("não foi possível iniciar o WebView2 (o runtime está instalado?)")?;
    if !quiet {
        window.set_focus();
    }

    let poll = Duration::from_millis(200);
    event_loop.run(move |event, _, control_flow| {
        let _ = &web_context;
        *control_flow = ControlFlow::WaitUntil(Instant::now() + poll);
        match event {
            Event::NewEvents(StartCause::ResumeTimeReached { .. }) => {
                let taken = captured.lock().ok().and_then(|mut c| c.take());
                if let Some(mut q) = taken {
                    use std::io::Write;
                    let mut out = std::io::stdout().lock();
                    let _ = writeln!(out, "{OUTPUT_MARKER}{q}");
                    let _ = out.flush();
                    q.zeroize();
                    *control_flow = ControlFlow::Exit;
                }
            }
            Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => {
                *control_flow = ControlFlow::ExitWithCode(2);
            }
            _ => {}
        }
    })
}

// ---------------------------------------------------------------------------
// Processo pai
// ---------------------------------------------------------------------------

/// Abre a janela de autorização e devolve as credenciais prontas para salvar.
pub async fn connect(api: &NightbotApi, client_id: &str, client_secret: &str, redirect_uri: &str) -> Result<NightbotAuth> {
    let exe = std::env::current_exe().context("caminho do executável")?;
    connect_via(api, &exe, AUTHORIZE_URL, client_id, client_secret, redirect_uri).await
}

/// [`connect`] com o executável do filho e a página de autorização escolhidos
/// (o teste E2E usa o binário de depuração e um servidor OAuth local).
pub(crate) async fn connect_via(
    api: &NightbotApi,
    exe: &Path,
    authorize: &str,
    client_id: &str,
    client_secret: &str,
    redirect_uri: &str,
) -> Result<NightbotAuth> {
    validate_client(client_id, client_secret)?;
    let redirect = validate_redirect(redirect_uri)?;
    let client_id = client_id.trim();
    let state = random_state();
    let url = authorize_url(authorize, client_id, &redirect, &state);

    let profile = crate::auth::webview::temp_profile("nb")?;
    let mut cmd = tokio::process::Command::new(exe);
    cmd.arg(NIGHTBOT_ARG)
        .arg(profile.path())
        .arg(&url)
        .arg(&redirect)
        .env_remove(TEST_AUTHORIZE_ENV)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    if authorize != AUTHORIZE_URL {
        cmd.env(TEST_AUTHORIZE_ENV, authorize);
    }
    let mut output = cmd.output().await.context("falha ao abrir a janela do Nightbot")?;
    let query = output
        .stdout
        .split(|&b| b == b'\n')
        .find_map(|l| l.strip_prefix(OUTPUT_MARKER.as_bytes()))
        .map(|l| String::from_utf8_lossy(l.trim_ascii()).into_owned());
    output.stdout.zeroize();
    let Some(mut query) = query else {
        if output.status.code() == Some(2) {
            bail!("conexão com o Nightbot cancelada");
        }
        bail!("a janela do Nightbot terminou sem autorizar ({})", output.status);
    };
    let code = parse_callback(&query, &state);
    query.zeroize();
    let mut code = code?;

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

    #[test]
    fn redirect_rules() {
        assert!(validate_redirect("http://localhost:53682/callback").is_ok());
        assert!(validate_redirect("http://127.0.0.1:8080/").is_ok());
        assert!(validate_redirect("https://exemplo.com/cb").is_ok());
        for bad in ["http://exemplo.com/cb", "ftp://localhost/", "http://user:pw@localhost/", "http://localhost/#x", "javascript:alert(1)", "http://local host/", ""] {
            assert!(validate_redirect(bad).is_err(), "{bad}");
        }
        assert!(is_redirect("http://localhost:53682/callback?code=abc&state=x", "http://localhost:53682/callback"));
        assert!(is_redirect("http://localhost:53682/callback/?code=abc", "http://localhost:53682/callback"));
        assert!(!is_redirect("http://localhost:53683/callback?code=abc", "http://localhost:53682/callback"));
        assert!(!is_redirect("https://nightbot.tv/callback?code=abc", "http://localhost:53682/callback"));
        assert!(!is_redirect("http://localhost.evil.com:53682/callback", "http://localhost:53682/callback"));
    }

    #[test]
    fn callback_checks_state_and_errors() {
        assert_eq!(parse_callback("code=ABC123&state=s1", "s1").unwrap(), "ABC123");
        assert!(parse_callback("code=ABC123&state=s2", "s1").unwrap_err().to_string().contains("state"));
        assert!(parse_callback("code=ABC123", "s1").is_err(), "sem state");
        assert!(parse_callback("error=access_denied&state=s1", "s1").unwrap_err().to_string().contains("negada"));
        assert!(parse_callback("state=s1", "s1").is_err(), "sem código");
        assert!(parse_callback("code=a%20b&state=s1", "s1").is_err(), "espaço no código");
    }

    #[test]
    fn child_only_opens_the_nightbot_authorize_page() {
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
        }
    }

    #[test]
    fn state_is_random_hex() {
        let (a, b) = (random_state(), random_state());
        assert_eq!(a.len(), 32);
        assert!(a.bytes().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a, b);
        assert!(validate_client("abc-123", "segredo").is_ok());
        assert!(validate_client("abc 123", "segredo").is_err());
        assert!(validate_client("abc", "").is_err());
        assert!(validate_client("abc", "com espaço").is_err());
    }
}
