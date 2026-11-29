//! Login efêmero com a conta Google.
//!
//! O app principal executa o próprio binário com `--login-webview <perfil>`.
//! Esse processo filho abre uma janela WebView2 (wry/tao) em
//! accounts.google.com -> music.youtube.com, consulta periodicamente os cookies
//! (incluindo HttpOnly, via CookieManager do WebView2) e, assim que a sessão do
//! YouTube existe, escreve os cookies em stdout e encerra. Com o fim do processo
//! toda a memória da WebView é devolvida ao sistema; o perfil temporário é
//! apagado pelo processo pai.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};

use super::session::{Session, SessionSource, StoredCookie};

pub const LOGIN_ARG: &str = "--login-webview";
const OUTPUT_MARKER: &str = "YTM_COOKIES:";
const CHECK_URL: &str = "https://music.youtube.com";
const LOGIN_URL: &str = "https://accounts.google.com/ServiceLogin?ltmpl=music&service=youtube&uilel=3&passive=true\
&continue=https%3A%2F%2Fwww.youtube.com%2Fsignin%3Faction_handle_signin%3Dtrue%26app%3Ddesktop%26next%3Dhttps%253A%252F%252Fmusic.youtube.com%252F";

// ---------------------------------------------------------------------------
// Lado do processo filho
// ---------------------------------------------------------------------------

pub fn run_login_window(profile_dir: PathBuf) -> Result<()> {
    use tao::dpi::LogicalSize;
    use tao::event::{Event, StartCause, WindowEvent};
    use tao::event_loop::{ControlFlow, EventLoop};
    use tao::window::WindowBuilder;
    use wry::{WebContext, WebViewBuilder};

    let event_loop = EventLoop::new();
    let window = WindowBuilder::new()
        .with_title("Entrar com a conta Google — YT Music")
        .with_inner_size(LogicalSize::new(520.0, 760.0))
        .build(&event_loop)
        .context("não foi possível criar a janela de login")?;

    let mut web_context = WebContext::new(Some(profile_dir));
    let webview = WebViewBuilder::with_web_context(&mut web_context)
        .with_url(LOGIN_URL)
        // UA de Chrome desktop: o Google recusa logins em UAs de WebView "embutida".
        .with_user_agent(crate::api::USER_AGENT)
        .build(&window)
        .context("não foi possível iniciar o WebView2 (o runtime está instalado?)")?;
    // Garante que a janela de login apareça na frente da janela principal.
    window.set_focus();

    let poll = Duration::from_millis(700);
    event_loop.run(move |event, _, control_flow| {
        // Mantém o contexto vivo enquanto a janela existir.
        let _ = &web_context;
        *control_flow = ControlFlow::WaitUntil(Instant::now() + poll);
        match event {
            Event::NewEvents(StartCause::ResumeTimeReached { .. }) => {
                let on_music = webview.url().map(|u| u.starts_with(CHECK_URL)).unwrap_or(false);
                if !on_music {
                    return;
                }
                let Ok(raw) = webview.cookies_for_url(CHECK_URL) else { return };
                let cookies: Vec<StoredCookie> = raw
                    .iter()
                    .map(|c| StoredCookie {
                        name: c.name().to_owned(),
                        value: c.value().to_owned(),
                        domain: c.domain().unwrap_or(".youtube.com").to_owned(),
                        path: c.path().unwrap_or("/").to_owned(),
                        secure: c.secure().unwrap_or(true),
                        http_only: c.http_only().unwrap_or(false),
                        expires: None,
                    })
                    .collect();
                if Session::new(cookies.clone(), SessionSource::Webview).is_ok() {
                    if let Ok(json) = serde_json::to_string(&cookies) {
                        use std::io::Write;
                        let mut out = std::io::stdout().lock();
                        let _ = writeln!(out, "{OUTPUT_MARKER}{json}");
                        let _ = out.flush();
                    }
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
// Lado do processo pai
// ---------------------------------------------------------------------------

/// Abre a janela de login em um processo isolado e aguarda a sessão.
pub async fn login_via_webview() -> Result<Session> {
    let exe = std::env::current_exe().context("caminho do executável")?;
    let profile = std::env::temp_dir().join(format!("ytmusic-rs-login-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&profile);

    let output = tokio::process::Command::new(exe)
        .arg(LOGIN_ARG)
        .arg(&profile)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .output()
        .await
        .context("falha ao abrir a janela de login")?;

    // O WebView2 pode segurar arquivos do perfil por alguns instantes após sair.
    let profile_clone = profile.clone();
    tokio::task::spawn_blocking(move || remove_dir_with_retry(&profile_clone));

    let stdout = String::from_utf8_lossy(&output.stdout);
    let Some(line) = stdout.lines().find_map(|l| l.strip_prefix(OUTPUT_MARKER)) else {
        if output.status.code() == Some(2) {
            bail!("login cancelado");
        }
        return Err(anyhow!("a janela de login terminou sem capturar a sessão ({})", output.status));
    };
    let cookies: Vec<StoredCookie> = serde_json::from_str(line).context("cookies inválidos")?;
    Session::new(cookies, SessionSource::Webview)
}

fn remove_dir_with_retry(path: &Path) {
    for _ in 0..20 {
        if std::fs::remove_dir_all(path).is_ok() || !path.exists() {
            return;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    tracing::warn!("não foi possível apagar o perfil temporário {}", path.display());
}
