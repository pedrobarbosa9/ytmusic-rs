//! Atualizador assistido de ponta a ponta contra um servidor HTTP local que imita
//! o GitHub Releases: asset em `/pedrobarbosa9/ytmusic-rs/releases/download/<tag>/…`
//! que redireciona (302) para um "CDN", `.sha256` oficial, e falhas injetadas
//! (hash adulterado, digest da API divergente, redirecionamento para fora da
//! allowlist, tamanho maior que o anunciado, Zip Slip dentro de um pacote com hash
//! válido, cancelamento). No fim, a troca `.exe → .old` numa instalação temporária.
//!
//! O cliente de produção (`update::client`) só fala HTTPS com a allowlist real;
//! aqui o mesmo código roda com `client_with(loopback, false)`.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

use sha2::{Digest, Sha256};

use super::zip::tests::{build_zip, PLAIN};
use super::*;
use crate::api::github::{Package, Release};

#[derive(Clone)]
enum Reply {
    Ok(Vec<u8>),
    Redirect(String),
    Status(u16),
}

struct Server {
    base: String,
    routes: Arc<Mutex<HashMap<String, Reply>>>,
    log: Arc<Mutex<Vec<String>>>,
}

fn serve() -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let routes: Arc<Mutex<HashMap<String, Reply>>> = Arc::default();
    let log: Arc<Mutex<Vec<String>>> = Arc::default();
    let (r, l) = (routes.clone(), log.clone());
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let (routes, log) = (r.clone(), l.clone());
            std::thread::spawn(move || {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                if reader.read_line(&mut line).is_err() || line.trim().is_empty() {
                    return;
                }
                let path = line.split_whitespace().nth(1).unwrap_or("/").to_owned();
                loop {
                    let mut h = String::new();
                    if reader.read_line(&mut h).is_err() || h.trim().is_empty() {
                        break;
                    }
                }
                log.lock().unwrap().push(path.clone());
                let reply = routes.lock().unwrap().get(&path).cloned().unwrap_or(Reply::Status(404));
                let mut s = stream;
                let _ = match reply {
                    Reply::Ok(body) => {
                        let head = format!("HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                        s.write_all(head.as_bytes()).and_then(|_| s.write_all(&body))
                    }
                    Reply::Redirect(to) => s.write_all(format!("HTTP/1.1 302 Found\r\nLocation: {to}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").as_bytes()),
                    Reply::Status(c) => s.write_all(format!("HTTP/1.1 {c} X\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").as_bytes()),
                };
            });
        }
    });
    Server { base, routes, log }
}

/// Allowlist dos testes: só HTTP no 127.0.0.1 (a de produção recusa isso).
fn loopback(url: &str) -> bool {
    reqwest::Url::parse(url).is_ok_and(|u| u.scheme() == "http" && u.host_str() == Some("127.0.0.1"))
}

const TAG: &str = "v9.9.9";
const ZIP: &str = "ytmusic-rs-v9.9.9-windows-x64.zip";

fn package_zip() -> Vec<u8> {
    let exe = b"MZ\x90\x00 nova versao ".repeat(4000);
    build_zip(&[
        ("ytmusic-rs.exe", &exe, true, PLAIN),
        ("README.md", b"# ytmusic-rs 9.9.9", true, PLAIN),
        ("LICENSE", b"Apache-2.0", false, PLAIN),
        ("THIRD_PARTY_NOTICES.txt", b"avisos", true, PLAIN),
        ("bin/yt-dlp.exe", b"MZ yt-dlp novo", false, PLAIN),
        ("bin/deno.exe", b"MZ deno novo", true, PLAIN),
    ])
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Publica `zip` (via redirecionamento para o "CDN") e o `.sha256` (`sum`).
fn publish(srv: &Server, zip: &[u8], sum: &str, api_digest: Option<String>) -> Release {
    let dl = format!("/pedrobarbosa9/ytmusic-rs/releases/download/{TAG}");
    let mut r = srv.routes.lock().unwrap();
    r.insert(format!("{dl}/{ZIP}"), Reply::Redirect(format!("{}/cdn/asset-1?sig=abc", srv.base)));
    r.insert("/cdn/asset-1?sig=abc".into(), Reply::Ok(zip.to_vec()));
    r.insert(format!("{dl}/{ZIP}.sha256"), Reply::Ok(sum.as_bytes().to_vec()));
    let asset = |name: &str, size: u64, sha256| Asset { name: name.into(), url: format!("{}{dl}/{name}", srv.base), size, sha256 };
    Release {
        tag: TAG.into(),
        version: (9, 9, 9),
        package: Some(Package { zip: asset(ZIP, zip.len() as u64, api_digest), sum: asset(&format!("{ZIP}.sha256"), sum.len() as u64, None) }),
    }
}

fn work(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("ytm-upd-{tag}-{}", std::process::id())).join("updates").join("v9.9.9");
    let _ = fs::remove_dir_all(d.parent().unwrap().parent().unwrap());
    d
}

fn rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap()
}

fn run(release: &Release, w: &Path, progress: Arc<Progress>) -> Result<Staged> {
    let client = client_with(loopback, false).unwrap();
    rt().block_on(prepare(&client, release, w, progress, loopback))
}

#[test]
fn update_mock_downloads_verifies_extracts_and_swaps_exe_to_old() {
    let srv = serve();
    let zip = package_zip();
    let sha = hex(&Sha256::digest(&zip));
    let release = publish(&srv, &zip, &format!("{sha}  {ZIP}"), Some(sha.clone()));
    let w = work("ok");
    let progress = Arc::new(Progress::default());
    let staged = run(&release, &w, progress.clone()).unwrap();
    assert_eq!(staged.version, "9.9.9");
    assert_eq!(staged.files, PACKAGE_FILES.iter().map(|s| s.to_string()).collect::<Vec<_>>());
    let (done, total) = progress.bytes();
    assert_eq!(done, total, "progresso completo");
    assert_eq!(progress.phase(), Phase::Extract);
    assert!(srv.log.lock().unwrap().iter().any(|p| p.starts_with("/cdn/")), "seguiu o redirecionamento para o CDN");
    assert!(!w.join(ZIP).exists(), "zip apagado depois de extrair");
    // Pasta `updates\` só do usuário atual (+ SYSTEM), sem herança.
    #[cfg(windows)]
    assert!(crate::auth::secure_store::is_owner_only(w.parent().unwrap()).unwrap(), "ACL restrita em updates\\");
    assert_eq!(fs::read(staged.root.join("bin/yt-dlp.exe")).unwrap(), b"MZ yt-dlp novo");

    // Instalação "antiga" numa pasta temporária: troca .exe → .old.
    let install = w.parent().unwrap().parent().unwrap().join("app");
    fs::create_dir_all(install.join("bin")).unwrap();
    for (f, body) in [(EXE_NAME, "MZ velho"), ("bin/yt-dlp.exe", "MZ yt-dlp velho"), ("bin/deno.exe", "MZ deno velho"), ("THIRD_PARTY_NOTICES.txt", "velho")] {
        fs::write(install.join(f), body).unwrap();
    }
    fs::write(install.join("meus-temas.json"), "{}").unwrap();
    apply::check_writable(&install).unwrap();
    apply::apply(&install, &staged.root, &staged.files).unwrap();
    assert!(fs::read(install.join(EXE_NAME)).unwrap().starts_with(b"MZ\x90\x00 nova versao"));
    assert_eq!(fs::read_to_string(install.join("ytmusic-rs.exe.old")).unwrap(), "MZ velho");
    assert_eq!(fs::read_to_string(install.join("bin/deno.exe.old")).unwrap(), "MZ deno velho");
    assert_eq!(fs::read_to_string(install.join("bin/deno.exe")).unwrap(), "MZ deno novo");
    assert_eq!(fs::read_to_string(install.join("LICENSE")).unwrap(), "Apache-2.0", "arquivo novo do pacote criado");
    assert!(install.join("meus-temas.json").exists(), "o resto da pasta fica intacto");
    apply::cleanup_old(&install);
    assert!(!install.join("ytmusic-rs.exe.old").exists());
    let _ = fs::remove_dir_all(w.parent().unwrap().parent().unwrap());
}

#[test]
fn update_mock_tampered_hash_aborts_and_deletes_download() {
    let srv = serve();
    let zip = package_zip();
    let mut wrong = Sha256::digest(&zip).to_vec();
    wrong[31] ^= 1;
    let release = publish(&srv, &zip, &format!("{}  {ZIP}", hex(&wrong)), None);
    let w = work("tamper");
    let err = format!("{:#}", run(&release, &w, Arc::default()).unwrap_err());
    assert!(err.contains("não confere") && err.contains("apagados"), "{err}");
    assert!(!w.exists(), "pasta da versão apagada (zip e .part)");
    // Pacote adulterado com o .sha256 oficial intacto: mesmo resultado.
    let mut evil = zip.clone();
    let at = evil.len() / 2;
    evil[at] ^= 0xFF;
    let release = publish(&srv, &evil, &format!("{}  {ZIP}", hex(&Sha256::digest(&zip))), None);
    assert!(format!("{:#}", run(&release, &w, Arc::default()).unwrap_err()).contains("não confere"));
    assert!(!w.exists());
    // Digest da API diferente do .sha256: aborta antes de baixar o zip.
    let sha = hex(&Sha256::digest(&zip));
    let release = publish(&srv, &zip, &format!("{sha}  {ZIP}"), Some(hex(&wrong)));
    srv.log.lock().unwrap().clear();
    assert!(format!("{:#}", run(&release, &w, Arc::default()).unwrap_err()).contains("API do GitHub"));
    assert!(!srv.log.lock().unwrap().iter().any(|p| p.ends_with(".zip") || p.starts_with("/cdn/")), "zip nem foi pedido");
    // .sha256 de outro arquivo / malformado.
    for bad in [format!("{sha}  outro.zip"), "nao-e-hash  x".into(), String::new()] {
        let release = publish(&srv, &zip, &bad, None);
        assert!(run(&release, &w, Arc::default()).is_err(), "{bad:?}");
        assert!(!w.exists());
    }
    let _ = fs::remove_dir_all(w.parent().unwrap().parent().unwrap());
}

#[test]
fn update_mock_redirect_size_and_zip_slip_are_refused() {
    let srv = serve();
    let zip = package_zip();
    let sha = hex(&Sha256::digest(&zip));
    let w = work("refuse");
    // Redirecionamento para fora da allowlist (outro host): erro, nada baixado.
    let release = publish(&srv, &zip, &format!("{sha}  {ZIP}"), None);
    let port = srv.base.rsplit(':').next().unwrap().to_owned();
    srv.routes.lock().unwrap().insert(
        format!("/pedrobarbosa9/ytmusic-rs/releases/download/{TAG}/{ZIP}"),
        Reply::Redirect(format!("http://localhost:{port}/cdn/asset-1?sig=abc")),
    );
    let err = format!("{:#}", run(&release, &w, Arc::default()).unwrap_err());
    assert!(err.contains("allowlist") || err.contains("redirecionamento"), "{err}");
    assert!(!w.exists());
    // Servidor manda mais bytes que o anunciado pela API.
    let mut release = publish(&srv, &zip, &format!("{sha}  {ZIP}"), None);
    release.package.as_mut().unwrap().zip.size -= 10;
    assert!(format!("{:#}", run(&release, &w, Arc::default()).unwrap_err()).contains("diferente do anunciado"));
    assert!(!w.exists());
    // HTTP de erro.
    let release = publish(&srv, &zip, &format!("{sha}  {ZIP}"), None);
    srv.routes.lock().unwrap().insert("/cdn/asset-1?sig=abc".into(), Reply::Status(500));
    assert!(format!("{:#}", run(&release, &w, Arc::default()).unwrap_err()).contains("HTTP 500"));
    // Zip Slip dentro de um pacote com hash válido: a extração recusa e apaga tudo.
    let slip = build_zip(&[("ytmusic-rs.exe", b"MZ x", false, PLAIN), ("../../fora.exe", b"MZ pwned", false, PLAIN)]);
    let release = publish(&srv, &slip, &format!("{}  {ZIP}", hex(&Sha256::digest(&slip))), None);
    let err = format!("{:#}", run(&release, &w, Arc::default()).unwrap_err());
    assert!(err.contains("caminho perigoso"), "{err}");
    assert!(!w.exists());
    assert!(!w.parent().unwrap().join("fora.exe").exists() && !w.parent().unwrap().parent().unwrap().join("fora.exe").exists());
    // Cancelado: para no download e apaga.
    let release = publish(&srv, &zip, &format!("{sha}  {ZIP}"), None);
    let p = Arc::new(Progress::default());
    p.cancel();
    assert!(format!("{:#}", run(&release, &w, p).unwrap_err()).contains(CANCELLED));
    assert!(!w.exists());
    // Release sem pacote.
    let empty = Release { package: None, ..release };
    assert!(format!("{:#}", run(&empty, &w, Arc::default()).unwrap_err()).contains("não publicou o pacote"));
    let _ = fs::remove_dir_all(w.parent().unwrap().parent().unwrap());
}

/// O cliente e a allowlist de produção nunca falam com o mock: HTTP em claro é
/// recusado antes de conectar e 127.0.0.1 não é um host permitido.
#[test]
fn update_production_client_is_https_only_with_github_allowlist() {
    let srv = serve();
    let client = client().unwrap();
    let e = rt().block_on(client.get(format!("{}/x", srv.base)).send()).unwrap_err();
    assert!(!e.is_connect(), "nem tentou conectar: {e}");
    assert!(!crate::util::validate::is_allowed_update_download(&format!("{}/pedrobarbosa9/ytmusic-rs/releases/download/v1/a.zip", srv.base)));
    assert!(srv.log.lock().unwrap().is_empty());
    // Comparação em tempo constante: igual só com bytes e tamanho idênticos.
    assert!(ct_eq(b"abc", b"abc"));
    assert!(!ct_eq(b"abc", b"abd") && !ct_eq(b"abc", b"ab") && !ct_eq(b"", b"a"));
    assert_eq!(parse_sum(&format!("{}  {ZIP}\n", "AB".repeat(32)), ZIP).unwrap(), [0xAB; 32]);
    assert_eq!(parse_sum(&format!("{} *{ZIP}", "00".repeat(32)), ZIP).unwrap(), [0; 32]);
    assert!(parse_sum(&"00".repeat(31), ZIP).is_err());
}

/// Ao vivo (rede, ~75 MB): baixa o pacote da release publicada mais recente pelo
/// cliente de produção (allowlist real, redirecionamento real para o CDN do
/// GitHub), confere o SHA-256 com o `.sha256` e o `digest` da API e extrai o
/// `.zip` gerado pelo `package-windows.ps1` (.NET `ZipArchive`). Nada é aplicado.
/// `cargo test live_update_prepare -- --ignored --nocapture`
#[test]
#[ignore = "rede: baixa o pacote da última release do GitHub"]
fn live_update_prepare_real_release() {
    let rt = rt();
    let http = crate::api::build_http_client().unwrap();
    let release = rt.block_on(crate::api::github::latest(&http)).unwrap().expect("release publicada");
    let pkg = release.package.clone().expect("release com o pacote Windows x64");
    println!("release {} — {} ({} bytes, digest da API: {})", release.tag, pkg.zip.name, pkg.zip.size, pkg.zip.sha256.is_some());
    let w = std::env::temp_dir().join(format!("ytm-live-upd-{}", std::process::id())).join("updates").join("v");
    let progress = Arc::new(Progress::default());
    let t0 = std::time::Instant::now();
    let staged = rt.block_on(prepare(&client().unwrap(), &release, &w, progress.clone(), crate::util::validate::is_allowed_update_download)).unwrap();
    println!("baixado, conferido e extraído em {:.1} s: {:?}", t0.elapsed().as_secs_f32(), staged.files);
    assert_eq!(progress.bytes().0, pkg.zip.size + pkg.sum.size);
    for f in [EXE_NAME, "bin/yt-dlp.exe", "bin/deno.exe", "THIRD_PARTY_NOTICES.txt"] {
        assert!(staged.files.iter().any(|x| x == f), "{f} no pacote");
    }
    let _ = fs::remove_dir_all(w.parent().unwrap().parent().unwrap());
}

/// Pacote local recém-gerado (`dist\…zip`): o extrator do atualizador lê o zip do
/// `package-windows.ps1` e confere o SHA-256 com o `.sha256` ao lado.
/// `$env:YTMUSIC_TEST_ZIP="dist\ytmusic-rs-vX.Y.Z-windows-x64.zip"; cargo test live_update_local_package -- --ignored --nocapture`
#[test]
#[ignore = "precisa de YTMUSIC_TEST_ZIP (pacote gerado pelo package-windows.ps1)"]
fn live_update_local_package() {
    let zip = PathBuf::from(std::env::var("YTMUSIC_TEST_ZIP").expect("YTMUSIC_TEST_ZIP"));
    let name = zip.file_name().unwrap().to_string_lossy().into_owned();
    let sum = fs::read_to_string(format!("{}.sha256", zip.display())).unwrap();
    let expected = parse_sum(&sum, &name).unwrap();
    assert!(ct_eq(&sha256_file(&zip, &|| false).unwrap(), &expected), "SHA-256 do pacote local");
    let out = std::env::temp_dir().join(format!("ytm-local-pkg-{}", std::process::id()));
    let _ = fs::remove_dir_all(&out);
    let files = zip::extract(&zip, &out, &zip::Limits::default(), &|| false).unwrap();
    println!("{name}: {files:?}");
    for f in PACKAGE_FILES {
        assert!(out.join(f).is_file(), "{f}");
    }
    let _ = fs::remove_dir_all(out);
}
