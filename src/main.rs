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
        // Teste de estresse de navegação/memória: `--soak 5`.
        Some("--soak") => {
            // Reservas de memória que já existem antes da janela/OpenGL (relatório).
            util::sysinfo::mark_startup();
            let cycles = args.next().and_then(|n| n.parse().ok()).unwrap_or(5);
            run_app(ui::StartOptions { soak_cycles: Some(cycles), ..Default::default() })
        }
        // Auditoria visual: percorre telas/tamanhos/temas e sinaliza cada captura em `<pasta>\ready.txt`.
        Some("--shots") => {
            let dir = args.next().map(PathBuf::from).ok_or_else(|| anyhow::anyhow!("pasta das capturas ausente"))?;
            run_app(ui::StartOptions { shots_dir: Some(dir), ..Default::default() })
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

/// Abre a interface, a menos que outra instância já use a mesma pasta de
/// dados — nesse caso ela é trazida para a frente e este processo sai.
fn run_app(opts: ui::StartOptions) -> anyhow::Result<()> {
    if let os::instance::Instance::AlreadyRunning = os::instance::acquire() {
        return Ok(());
    }
    init_logging();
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
