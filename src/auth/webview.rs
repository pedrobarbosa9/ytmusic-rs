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
                    if let Ok(mut json) = serde_json::to_string(&cookies) {
                        use std::io::Write;
                        use zeroize::Zeroize;
                        let mut out = std::io::stdout().lock();
                        let _ = writeln!(out, "{OUTPUT_MARKER}{json}");
                        let _ = out.flush();
                        json.zeroize();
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
    use zeroize::Zeroize;
    let exe = std::env::current_exe().context("caminho do executável")?;
    let profile = temp_profile("")?;

    let mut output = tokio::process::Command::new(exe)
        .arg(LOGIN_ARG)
        .arg(profile.path())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .output()
        .await
        .context("falha ao abrir a janela de login")?;

    let parsed = {
        let line = output
            .stdout
            .split(|&b| b == b'\n')
            .find_map(|l| l.strip_prefix(OUTPUT_MARKER.as_bytes()));
        line.map(|l| serde_json::from_slice::<Vec<StoredCookie>>(l.trim_ascii()))
    };
    // Os cookies em texto (stdout do filho) não ficam no heap.
    output.stdout.zeroize();
    let Some(parsed) = parsed else {
        if output.status.code() == Some(2) {
            bail!("login cancelado");
        }
        return Err(anyhow!("a janela de login terminou sem capturar a sessão ({})", output.status));
    };
    let cookies = parsed.context("cookies inválidos")?;
    Session::new(cookies, SessionSource::Webview)
}

const PROFILE_PREFIX: &str = "ytmusic-rs-login-";

/// Remove o perfil temporário do WebView2 ao sair de escopo (em outra thread:
/// o WebView2 pode segurar arquivos por alguns instantes após o processo sair).
pub struct ProfileGuard(PathBuf);

impl ProfileGuard {
    pub fn path(&self) -> &Path {
        &self.0
    }
}

/// Perfil do WebView2 em `%TEMP%` (cookies do Google/Twitch) só legível pelo
/// usuário atual e apagado em qualquer saída: sucesso, erro ou janela cancelada
/// (a tarefa abortada derruba o guard no meio do `.await`). `tag` separa o
/// login do Google ("") do Nightbot ("nb").
pub fn temp_profile(tag: &str) -> Result<ProfileGuard> {
    let profile = std::env::temp_dir().join(format!("{PROFILE_PREFIX}{tag}{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&profile);
    // v1.5: nasce com a ACL só do usuário (cookies do Google/Twitch dentro).
    super::secure_store::create_private_dir(&profile).context("perfil temporário do WebView2")?;
    Ok(ProfileGuard(profile))
}

impl Drop for ProfileGuard {
    fn drop(&mut self) {
        let path = std::mem::take(&mut self.0);
        let _ = std::thread::Builder::new().name("ytm-login-cleanup".into()).spawn(move || remove_dir_with_retry(&path));
    }
}

/// Perfis de login deixados por uma execução que terminou à força (processo
/// morto, queda de energia): apagados na próxima abertura do app.
pub fn sweep_stale_profiles() {
    let mine = format!("{PROFILE_PREFIX}{}", std::process::id());
    let Ok(rd) = std::fs::read_dir(std::env::temp_dir()) else { return };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let old = e
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age > Duration::from_secs(30 * 60));
        if name.starts_with(PROFILE_PREFIX) && name != mine && old && e.path().is_dir() {
            tracing::info!("apagando perfil de login antigo");
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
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
