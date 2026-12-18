//! ytmusic-rs: cliente desktop nativo do YouTube Music (InnerTube `WEB_REMIX`).
//! Mapa da arquitetura e decisões técnicas: ver `CLAUDE.md`.

// Em release no Windows, sem console.
#![cfg_attr(all(not(debug_assertions), target_os = "windows"), windows_subsystem = "windows")]

mod api;
mod audio;
mod auth;
mod cache;
mod ext;
mod models;
mod nightbot;
mod offline;
mod os;
mod ui;
mod update;
mod video;
#[cfg(test)]
mod live_auth;
#[cfg(test)]
mod qa_tests;
mod util;

use std::path::PathBuf;

#[global_allocator]
static ALLOC: util::sysinfo::CountingAlloc = util::sysinfo::CountingAlloc;

/// Contra DLL search order hijacking: daqui em diante o carregador do Windows só
/// procura DLLs no System32 (nem a pasta do exe, nem o diretório atual — ex.: um
/// `version.dll` plantado em Downloads ao lado do zip extraído). O exe usa CRT
/// estático e não traz DLL própria; o GPU e o WebView2 carregam por caminho completo.
#[cfg(windows)]
fn harden_dll_search() {
    use windows_sys::Win32::System::LibraryLoader::{SetDefaultDllDirectories, LOAD_LIBRARY_SEARCH_SYSTEM32};
    // SAFETY: chamada sem ponteiros; falha só em Windows sem o KB2533623 (pré-8).
    unsafe {
        SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32);
    }
}

fn main() -> anyhow::Result<()> {
    #[cfg(windows)]
    harden_dll_search();
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        // Processo filho: janela de login efêmera (WebView2). Termina assim que
        // os cookies de sessão são capturados, liberando toda a memória da WebView.
        Some(auth::webview::LOGIN_ARG) => {
            let profile = args
                .next()
                .map(PathBuf::from)
                .ok_or_else(|| anyhow::anyhow!("diretório de perfil ausente"))?;
            auth::webview::run_login_window(profile)
        }
        // Fluxo de teste dedicado: abre a janela de login do Google, salva a sessão
        // com DPAPI e termina (nenhum cookie é impresso).
        Some("--login") => {
            init_logging();
            login_and_save()
        }
        // Teste de estresse de navegação/memória: `--soak 5` (`--soak 5 video` = com o
        // modo vídeo tocando clipes reais).
        Some("--soak") => {
            isolate_automated_run("soak");
            // Reservas de memória que já existem antes da janela/OpenGL (relatório).
            util::sysinfo::mark_startup();
            let cycles = args.next().and_then(|n| n.parse().ok()).unwrap_or(5);
            let soak_video = args.next().as_deref() == Some("video");
            run_app(ui::StartOptions { soak_cycles: Some(cycles), soak_video, ..Default::default() })
        }
        // Auditoria visual: percorre telas/tamanhos/temas e sinaliza cada captura em `<pasta>\ready.txt`.
        Some("--shots") => {
            isolate_automated_run("shots");
            let dir = args.next().map(PathBuf::from).ok_or_else(|| anyhow::anyhow!("pasta das capturas ausente"))?;
            // v1.8.1: `--shots <pasta> foco` = roteiro curto (mini-player, Tocando agora,
            // geometria); v2.0: `v20` = os elementos novos da 2.0; `v21` = os da 2.1.
            let shots_script = ui::shots::Script::from_arg(args.next().as_deref());
            run_app(ui::StartOptions { shots_dir: Some(dir), shots_script, ..Default::default() })
        }
        // Inicialização com o Windows (valor em HKCU\...\Run): abre escondido na bandeja.
        Some(os::shell::TRAY_ARG) => run_app(ui::StartOptions { start_in_tray: true, ..Default::default() }),
        // Aberto pelo atualizador assistido (v1.4): espera a versão antiga sair
        // (até 20 s) antes de pegar a instância única; os `.old` saem no início.
        Some(update::AFTER_UPDATE_ARG) => {
            if let Some(pid) = args.next().and_then(|p| p.parse::<u32>().ok()) {
                update::apply::wait_for_exit(pid, std::time::Duration::from_secs(20));
            }
            run_app(ui::StartOptions::default())
        }
        _ => run_app(ui::StartOptions::default()),
    }
}

/// Pasta de dados de uma execução automática (`--soak`/`--shots`) sem
/// `YTMUSIC_DATA_DIR`: uma pasta temporária nova. `None` = a variável já escolhe.
fn automated_data_dir(current: Option<std::ffi::OsString>, tag: &str, pid: u32) -> Option<PathBuf> {
    if current.is_some_and(|v| !v.is_empty()) {
        return None;
    }
    Some(std::env::temp_dir().join(format!("ytmusic-rs-{tag}-{pid}")))
}

/// Auditoria v1.7.1: o `--soak` grava e **esvazia o pool do Nightbot** (passos
/// `NightbotPool`/`NightbotClear`), toca faixas (histórico local/Estatísticas) e
/// enche o cache de capas; o `--shots` grava preferências de teste. Sem
/// `YTMUSIC_DATA_DIR` eles rodavam no `library.db` real do usuário. Agora usam uma
/// pasta temporária própria (relatório em `<pasta>\cache\soak-report.txt`).
/// Chamado na 1ª linha do braço, com o processo ainda em uma thread só.
fn isolate_automated_run(tag: &str) {
    if let Some(dir) = automated_data_dir(std::env::var_os("YTMUSIC_DATA_DIR"), tag, std::process::id()) {
        std::env::set_var("YTMUSIC_DATA_DIR", &dir);
    }
}

/// Abre a interface, a menos que outra instância já use a mesma pasta de
/// dados — nesse caso ela é trazida para a frente e este processo sai.
fn run_app(opts: ui::StartOptions) -> anyhow::Result<()> {
    if let os::instance::Instance::AlreadyRunning = os::instance::acquire() {
        return Ok(());
    }
    init_logging();
    install_panic_log();
    tracing::info!("ytmusic-rs {}", env!("CARGO_PKG_VERSION"));
    // Sobras de uma execução encerrada à força (login/importação interrompidos).
    auth::webview::sweep_stale_profiles();
    auth::import::sweep_stale_jars();
    // session.dat/nightbot.dat de versões antigas: ACL só do usuário, sem novo login.
    auth::session::harden_stored_files();
    // Sobras do atualizador: `*.old` da troca anterior e downloads em `updates\`.
    update::startup_cleanup();
    ui::run(opts)
}

fn login_and_save() -> anyhow::Result<()> {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    println!("Janela de login aberta: entre com a conta Google e aguarde o YouTube Music carregar.");
    let session = rt.block_on(auth::webview::login_via_webview())?;
    // v1.5: endurece a pasta/arquivos antigos e grava já com a ACL restrita.
    auth::session::save_login(&session)?;
    // Só metadados: quantidade de cookies e origem (nunca nomes de valor nem valores).
    println!(
        "Sessão salva com DPAPI em {} ({} cookies, origem {:?}).",
        cache::paths::config_dir().join("session.dat").display(),
        session.cookies.len(),
        session.source
    );
    Ok(())
}

/// Auditoria v1.7.1: pânico em qualquer thread vai para o log. O app de GUI não
/// tem console (o stderr do hook padrão some) e um pânico numa thread de fundo
/// (decodificador, saída, servidor do OBS) não deixava rastro. Mensagem redigida;
/// do caminho só os 3 últimos componentes (sem a pasta do usuário). Depois segue o
/// hook padrão.
fn install_panic_log() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let thread = std::thread::current().name().unwrap_or("sem nome").to_owned();
        let place = info
            .location()
            .map(|l| {
                let parts: Vec<_> = std::path::Path::new(l.file()).components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
                format!("{}:{}", parts[parts.len().saturating_sub(3)..].join("/"), l.line())
            })
            .unwrap_or_default();
        let payload = info.payload();
        let msg = payload.downcast_ref::<&str>().map(|s| (*s).to_owned()).or_else(|| payload.downcast_ref::<String>().cloned()).unwrap_or_default();
        let msg: String = util::redact::redact(&msg).chars().take(300).collect();
        tracing::error!("pânico na thread {thread} em {place}: {msg}");
        default(info);
    }));
}

fn init_logging() {
    use tracing_subscriber::EnvFilter;
    // Nunca há segredos nos logs: erros passam por `util::redact` antes de serem registrados.
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("ytmusic_rs=info"));
    let log_path = cache::paths::cache_dir().join("ytmusic-rs.log");
    match std::fs::File::create(&log_path) {
        Ok(file) => {
            let _ = tracing_subscriber::fmt()
                .with_env_filter(filter)
                .with_ansi(false)
                .with_writer(std::sync::Mutex::new(file))
                .try_init();
        }
        Err(_) => {
            let _ = tracing_subscriber::fmt().with_env_filter(filter).try_init();
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn v171_automated_runs_never_use_the_real_data_dir() {
        let tmp = std::env::temp_dir();
        let dir = super::automated_data_dir(None, "soak", 42).expect("pasta isolada");
        assert!(dir.starts_with(&tmp) && dir.ends_with("ytmusic-rs-soak-42"), "{dir:?}");
        assert!(super::automated_data_dir(Some("".into()), "shots", 7).is_some(), "variável vazia = não escolhida");
        assert_eq!(super::automated_data_dir(Some("C:\\dados".into()), "soak", 1), None, "a escolhida vale");
    }
}
