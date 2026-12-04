//! Atualizador assistido de ponta a ponta contra um servidor HTTP local que imita
//! o GitHub Releases: asset em `/pedrobarbosa9/ytmusic-rs/releases/download/<tag>/…`
//! que redireciona (302) para um "CDN", `.sha256` oficial, e falhas injetadas
//! (hash adulterado, digest da API divergente, redirecionamento para fora da
//! allowlist, tamanho maior que o anunciado, Zip Slip dentro de um pacote com hash
//! válido, cancelamento). No fim, a troca `.exe → .old` numa instalação temporária.
//!
//! O cliente de produção (`update::client`) só fala HTTPS com a allowlist real;
//! aqui o mesmo código roda com `client_with(loopback, false)`.
//!
//! v2.0.1 (`update_v201_*`): cada servidor mock faz o papel de um host (API do
//! GitHub, `github.com`, CDN, host estranho); a allowlist dos testes aceita só as
//! origens registradas. Cobre o 403 por limite da API com a consulta pela página,
//! o 302 entre hosts permitidos com os cabeçalhos de cada salto, o salto recusado
//! antes de conectar e as mensagens com etapa e host.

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
    /// Status, cabeçalhos extras e corpo (v2.0.1: 403 da API, 403 do CDN).
    Full(u16, Vec<(&'static str, String)>, Vec<u8>),
}

/// Cabeçalhos de um pedido recebido (nomes em minúsculas).
type Seen = (String, HashMap<String, String>);

struct Server {
    base: String,
    routes: Arc<Mutex<HashMap<String, Reply>>>,
    log: Arc<Mutex<Vec<String>>>,
    /// Cabeçalhos de cada pedido, na ordem.
    headers: Arc<Mutex<Vec<Seen>>>,
}

fn serve() -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let routes: Arc<Mutex<HashMap<String, Reply>>> = Arc::default();
    let log: Arc<Mutex<Vec<String>>> = Arc::default();
    let headers: Arc<Mutex<Vec<Seen>>> = Arc::default();
    let (r, l, hd) = (routes.clone(), log.clone(), headers.clone());
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let (routes, log, heads) = (r.clone(), l.clone(), hd.clone());
            std::thread::spawn(move || {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                if reader.read_line(&mut line).is_err() || line.trim().is_empty() {
                    return;
                }
                let path = line.split_whitespace().nth(1).unwrap_or("/").to_owned();
                let mut seen = HashMap::new();
                loop {
                    let mut h = String::new();
                    if reader.read_line(&mut h).is_err() || h.trim().is_empty() {
                        break;
                    }
                    if let Some((k, v)) = h.split_once(':') {
                        seen.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
                    }
                }
                heads.lock().unwrap().push((path.clone(), seen));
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
                    Reply::Full(c, extra, body) => {
                        let extra: String = extra.iter().map(|(k, v)| format!("{k}: {v}\r\n")).collect();
                        let head = format!("HTTP/1.1 {c} X\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                        s.write_all(head.as_bytes()).and_then(|_| s.write_all(&body))
                    }
                };
            });
        }
    });
    Server { base, routes, log, headers }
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
    let asset = |name: &str, size: u64, sha256| Asset { name: name.into(), url: format!("{}{dl}/{name}", srv.base), size: Some(size), sha256 };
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
    let size = &mut release.package.as_mut().unwrap().zip.size;
    *size = size.map(|s| s - 10);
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
    let release = rt.block_on(crate::api::github::latest()).unwrap().expect("release publicada");
    let pkg = release.package.clone().expect("release com o pacote Windows x64");
    println!("release {} — {} ({:?} bytes, digest da API: {})", release.tag, pkg.zip.name, pkg.zip.size, pkg.zip.sha256.is_some());
    let w = std::env::temp_dir().join(format!("ytm-live-upd-{}", std::process::id())).join("updates").join("v");
    let progress = Arc::new(Progress::default());
    let t0 = std::time::Instant::now();
    let staged = rt.block_on(prepare(&client().unwrap(), &release, &w, progress.clone(), crate::util::validate::is_allowed_update_download)).unwrap();
    println!("baixado, conferido e extraído em {:.1} s: {:?}", t0.elapsed().as_secs_f32(), staged.files);
    let (done, total) = progress.bytes();
    assert_eq!(done, total, "progresso completo");
    if let (Some(z), Some(s)) = (pkg.zip.size, pkg.sum.size) {
        assert_eq!(done, z + s);
    }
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

// ---- v2.0.1: 403 da API, consulta pela página, saltos entre hosts, mensagens ----

use crate::api::github::{self, Endpoints};

const API_PATH: &str = "/repos/pedrobarbosa9/ytmusic-rs/releases/latest";
const PAGE_PATH: &str = "/pedrobarbosa9/ytmusic-rs/releases/latest";
const DL: &str = "/pedrobarbosa9/ytmusic-rs/releases/download/v9.9.9";

/// Origens ("hosts") aceitas pela allowlist dos testes v2.0.1: só as registradas.
/// Cada teste registra as suas; um servidor "estranho" nunca é registrado.
static ORIGINS: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn allow(srv: &Server) {
    ORIGINS.lock().unwrap().push(srv.base.clone());
}

/// Allowlist por origem exata (o papel de `is_allowed_update_download`).
fn registered(url: &str) -> bool {
    reqwest::Url::parse(url).is_ok_and(|u| {
        let origin = u.origin().ascii_serialization();
        ORIGINS.lock().unwrap().contains(&origin)
    })
}

fn endpoints(api: &Server, web: &Server) -> Endpoints {
    Endpoints { api: format!("{}{API_PATH}", api.base), page: format!("{}{PAGE_PATH}", web.base), asset_ok: registered }
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs()
}

fn port(srv: &Server) -> String {
    srv.base.rsplit(':').next().unwrap().to_owned()
}

/// Corpo real do 403 por limite da API: traz o IP de quem pediu.
fn rate_limit_body() -> Vec<u8> {
    br#"{"message":"API rate limit exceeded for 203.0.113.7. (But here's the good news: Authenticated requests get a higher rate limit.)","documentation_url":"https://docs.github.com/rest/overview/resources-in-the-rest-api#rate-limiting"}"#.to_vec()
}

fn rate_limited_403(reset_in: u64) -> Reply {
    Reply::Full(
        403,
        vec![
            ("x-ratelimit-limit", "60".into()),
            ("x-ratelimit-remaining", "0".into()),
            ("x-ratelimit-reset", (now() + reset_in).to_string()),
            ("content-type", "application/json; charset=utf-8".into()),
        ],
        rate_limit_body(),
    )
}

/// Publica o pacote em `gh` ("github.com") com 302 para `cdn` (o CDN de
/// releases), como o GitHub faz, e devolve (zip, conteúdo do .sha256).
fn publish_split(gh: &Server, cdn: &Server) -> (Vec<u8>, String) {
    let zip = package_zip();
    let sum = format!("{}  {ZIP}", hex(&Sha256::digest(&zip)));
    let mut g = gh.routes.lock().unwrap();
    g.insert(format!("{DL}/{ZIP}"), Reply::Redirect(format!("{}/release-asset/zip?sp=r&sig=SEGREDO-ZIP", cdn.base)));
    g.insert(format!("{DL}/{ZIP}.sha256"), Reply::Redirect(format!("{}/release-asset/sum?sp=r&sig=SEGREDO-SUM", cdn.base)));
    let mut c = cdn.routes.lock().unwrap();
    c.insert("/release-asset/zip?sp=r&sig=SEGREDO-ZIP".into(), Reply::Ok(zip.clone()));
    c.insert("/release-asset/sum?sp=r&sig=SEGREDO-SUM".into(), Reply::Ok(sum.as_bytes().to_vec()));
    (zip, sum)
}

/// Release como a API a descreve (tamanhos conhecidos), com os assets em `gh`.
fn api_release(gh: &Server, zip: &[u8], sum: &str) -> Release {
    let asset = |name: &str, size: usize| Asset { name: name.into(), url: format!("{}{DL}/{name}", gh.base), size: Some(size as u64), sha256: None };
    Release {
        tag: TAG.into(),
        version: (9, 9, 9),
        package: Some(Package { zip: asset(ZIP, zip.len()), sum: asset(&format!("{ZIP}.sha256"), sum.len()) }),
    }
}

fn check(api: &Server, web: &Server) -> Result<Option<Release>> {
    let http = github::client_with(false).unwrap();
    rt().block_on(github::latest_at(&http, &endpoints(api, web)))
}

fn run_split(release: &Release, w: &Path, progress: Arc<Progress>) -> Result<Staged> {
    let client = client_with(registered, false).unwrap();
    rt().block_on(prepare(&client, release, w, progress, registered))
}

/// Pedido (1): API com 403 por limite de taxa (cota de 60/h do IP esgotada, como atrás de
/// CGNAT): a consulta lê a página `releases/latest` (só o `Location`), monta o
/// pacote sem tamanho e o download atravessa o 302 para o CDN até o pacote
/// extraído. Cabeçalhos certos em cada pedido; nada de cookie/referer.
#[test]
fn update_v201_api_rate_limit_403_falls_back_to_releases_page_and_installs() {
    let (api, web, cdn) = (serve(), serve(), serve());
    allow(&web);
    allow(&cdn);
    api.routes.lock().unwrap().insert(API_PATH.into(), rate_limited_403(570));
    web.routes.lock().unwrap().insert(PAGE_PATH.into(), Reply::Redirect(format!("{}/pedrobarbosa9/ytmusic-rs/releases/tag/{TAG}", web.base)));
    let (zip, sum) = publish_split(&web, &cdn);

    let release = check(&api, &web).unwrap().expect("release lida pela página");
    assert_eq!((release.tag.as_str(), release.version), (TAG, (9, 9, 9)));
    assert!(release.is_newer());
    let pkg = release.package.clone().expect("pacote montado pelos nomes fixos");
    assert_eq!(pkg.zip.url, format!("{}{DL}/{ZIP}", web.base));
    assert_eq!(pkg.sum.url, format!("{}{DL}/{ZIP}.sha256", web.base));
    assert_eq!((pkg.zip.size, pkg.sum.size, pkg.zip.sha256.as_deref()), (None, None, None));
    assert_eq!(*web.log.lock().unwrap(), vec![PAGE_PATH.to_owned()], "só a página; a da tag nem é pedida");

    let ua = format!("ytmusic-rs/{}", github::CURRENT);
    {
        let heads = api.headers.lock().unwrap();
        let h = &heads[0].1;
        assert_eq!(h.get("user-agent"), Some(&ua));
        assert_eq!(h.get("accept").map(String::as_str), Some("application/vnd.github+json"));
        assert_eq!(h.get("x-github-api-version").map(String::as_str), Some("2022-11-28"));
        let heads = web.headers.lock().unwrap();
        let h = &heads[0].1;
        assert_eq!(h.get("user-agent"), Some(&ua));
        for k in ["cookie", "authorization", "referer"] {
            assert!(!h.contains_key(k), "página sem {k}");
        }
    }

    // O pacote da página baixa, confere e extrai como o da API.
    let w = work("v201-page");
    let progress = Arc::new(Progress::default());
    let staged = run_split(&release, &w, progress.clone()).unwrap();
    assert_eq!(staged.version, "9.9.9");
    assert!(staged.files.iter().any(|f| f == EXE_NAME));
    let (done, total) = progress.bytes();
    assert_eq!((done, total), ((zip.len() + sum.len()) as u64, (zip.len() + sum.len()) as u64), "total pelo Content-Length");
    assert_eq!(cdn.log.lock().unwrap().len(), 2, "os dois assets vieram do CDN");
    let _ = fs::remove_dir_all(w.parent().unwrap().parent().unwrap());

    // Outras formas de limite: 429 com Retry-After e 403 só com o texto no corpo
    // (limite secundário). Um 403 sem sinal de limite também tenta a página.
    let forbidden = br#"{"message":"Forbidden"}"#.to_vec();
    for reply in [
        Reply::Full(429, vec![("retry-after", "60".into())], Vec::new()),
        Reply::Full(403, Vec::new(), rate_limit_body()),
        Reply::Full(403, Vec::new(), forbidden),
    ] {
        api.routes.lock().unwrap().insert(API_PATH.into(), reply);
        web.log.lock().unwrap().clear();
        let r = check(&api, &web).unwrap().expect("pela página");
        assert_eq!(r.tag, TAG);
        assert_eq!(*web.log.lock().unwrap(), vec![PAGE_PATH.to_owned()]);
    }

    // API respondendo: a página nem é consultada (o pacote vem com tamanho e digest).
    let json = serde_json::json!({"tag_name": "v9.9.8", "assets": []}).to_string();
    api.routes.lock().unwrap().insert(API_PATH.into(), Reply::Ok(json.into_bytes()));
    web.log.lock().unwrap().clear();
    assert_eq!(check(&api, &web).unwrap().unwrap().tag, "v9.9.8");
    assert!(web.log.lock().unwrap().is_empty(), "sem consulta pela página");

    // Erro que não é limite (500): falha com etapa e host, sem tentar a página.
    api.routes.lock().unwrap().insert(API_PATH.into(), Reply::Status(500));
    let msg = github::user_message(&check(&api, &web).unwrap_err());
    assert_eq!(msg, format!("consulta à API do GitHub: erro no servidor do GitHub (HTTP 500 em 127.0.0.1:{})", port(&api)));
    assert!(web.log.lock().unwrap().is_empty());
}

/// Pedido (3), consulta: API limitada e a página também falhando: uma mensagem clara com
/// as duas etapas, os hosts e quando o limite libera — sem o IP que o GitHub põe
/// no corpo. `Location` fora da página (outra origem, outro repositório, query)
/// é recusado sem seguir.
#[test]
fn update_v201_rate_limited_api_and_failed_page_give_a_clear_message() {
    let (api, web, evil) = (serve(), serve(), serve());
    api.routes.lock().unwrap().insert(API_PATH.into(), rate_limited_403(570));
    web.routes.lock().unwrap().insert(PAGE_PATH.into(), Reply::Status(503));
    let e = check(&api, &web).unwrap_err();
    let msg = github::user_message(&e);
    assert_eq!(
        msg,
        format!(
            "consulta à API do GitHub: limite temporário de consultas da sua rede, comum com IP compartilhado (HTTP 403 em 127.0.0.1:{}, libera em ~10 min); \
             consulta à página de releases do GitHub: erro no servidor do GitHub (HTTP 503 em 127.0.0.1:{})",
            port(&api),
            port(&web)
        )
    );
    let logged = crate::util::redact::error(&e);
    for leak in [&msg, &logged] {
        assert!(!leak.contains("203.0.113.7") && !leak.contains("rate limit exceeded"), "corpo do 403 vazou: {leak}");
        assert!(!leak.contains(API_PATH), "caminho vazou: {leak}");
    }
    // Página com destino inesperado: recusado, nada seguido.
    let tag_path = format!("/pedrobarbosa9/ytmusic-rs/releases/tag/{TAG}");
    for to in [
        format!("{}{tag_path}", evil.base),
        format!("{}/outro/ytmusic-rs/releases/tag/{TAG}", web.base),
        format!("{}{tag_path}?x=1", web.base),
        format!("{}/login?return_to=%2Fpedrobarbosa9", web.base),
        format!("{}/pedrobarbosa9/ytmusic-rs/releases/tag/<script>", web.base),
    ] {
        web.routes.lock().unwrap().insert(PAGE_PATH.into(), Reply::Redirect(to.clone()));
        let msg = github::user_message(&check(&api, &web).unwrap_err());
        assert!(msg.contains("consulta à página de releases do GitHub: o GitHub redirecionou para um endereço inesperado"), "{to}: {msg}");
        assert!(msg.starts_with("consulta à API do GitHub: limite temporário"), "{msg}");
    }
    assert!(evil.log.lock().unwrap().is_empty(), "o destino estranho nunca foi pedido");
    // Página sem redirecionamento (200) e repositório sem release (→ /releases).
    web.routes.lock().unwrap().insert(PAGE_PATH.into(), Reply::Ok(b"<html>".to_vec()));
    assert!(github::user_message(&check(&api, &web).unwrap_err()).contains("resposta inesperada (HTTP 200 em 127.0.0.1:"));
    web.routes.lock().unwrap().insert(PAGE_PATH.into(), Reply::Redirect(format!("{}/pedrobarbosa9/ytmusic-rs/releases", web.base)));
    assert_eq!(check(&api, &web).unwrap(), None, "nenhuma release publicada");
}

/// Pedido (2): download do `.zip` + `.sha256` atravessando 302 entre hosts permitidos
/// ("github.com" → CDN, e um salto extra entre dois CDNs), com os cabeçalhos
/// certos em cada salto; redirecionamento para host fora da allowlist recusado
/// antes de conectar, em qualquer salto, com o host na mensagem.
#[test]
fn update_v201_download_crosses_302_between_allowed_hosts_and_refuses_others() {
    let (gh, cdn, cdn2, evil) = (serve(), serve(), serve(), serve());
    for s in [&gh, &cdn, &cdn2] {
        allow(s);
    }
    let (zip, sum) = publish_split(&gh, &cdn);
    // O .zip passa por dois CDNs: gh → cdn2 → cdn.
    gh.routes.lock().unwrap().insert(format!("{DL}/{ZIP}"), Reply::Redirect(format!("{}/hop?sig=SEGREDO-HOP", cdn2.base)));
    cdn2.routes.lock().unwrap().insert("/hop?sig=SEGREDO-HOP".into(), Reply::Redirect(format!("{}/release-asset/zip?sp=r&sig=SEGREDO-ZIP", cdn.base)));
    let release = api_release(&gh, &zip, &sum);
    let w = work("v201-hops");
    let staged = run_split(&release, &w, Arc::default()).unwrap();
    assert_eq!(staged.version, "9.9.9");
    assert_eq!(cdn2.log.lock().unwrap().len(), 1);
    let ua = format!("ytmusic-rs/{}", github::CURRENT);
    for (name, srv) in [("github", &gh), ("cdn", &cdn), ("cdn2", &cdn2)] {
        for (path, h) in srv.headers.lock().unwrap().iter() {
            assert_eq!(h.get("user-agent"), Some(&ua), "{name}{path}");
            assert_eq!(h.get("accept").map(String::as_str), Some("application/octet-stream"), "Accept preservado no salto: {name}{path}");
            for k in ["cookie", "authorization", "referer", "accept-encoding"] {
                assert!(!h.contains_key(k), "{name}{path} com {k}");
            }
        }
    }
    let _ = fs::remove_dir_all(w.parent().unwrap().parent().unwrap());

    // Fora da allowlist no 1º salto (github → estranho) e no 2º (cdn2 → estranho).
    let refused = format!("o GitHub redirecionou para 127.0.0.1:{} sem HTTPS, fora da allowlist de atualização", port(&evil));
    gh.routes.lock().unwrap().insert(format!("{DL}/{ZIP}"), Reply::Redirect(format!("{}/release-asset/zip?sig=SEGREDO-EVIL", evil.base)));
    let msg = github::user_message(&run_split(&release, &w, Arc::default()).unwrap_err());
    assert!(msg.starts_with(&format!("download do pacote (.zip): {refused}")), "{msg}");
    assert!(!w.exists(), "nada fica da versão");
    gh.routes.lock().unwrap().insert(format!("{DL}/{ZIP}"), Reply::Redirect(format!("{}/hop?sig=SEGREDO-HOP", cdn2.base)));
    cdn2.routes.lock().unwrap().insert("/hop?sig=SEGREDO-HOP".into(), Reply::Redirect(format!("{}/x?sig=SEGREDO-EVIL", evil.base)));
    let msg = github::user_message(&run_split(&release, &w, Arc::default()).unwrap_err());
    assert!(msg.starts_with(&format!("download do pacote (.zip): {refused}")), "{msg}");
    // O .sha256 também: a etapa certa na mensagem.
    gh.routes.lock().unwrap().insert(format!("{DL}/{ZIP}.sha256"), Reply::Redirect(format!("{}/s?sig=SEGREDO-EVIL", evil.base)));
    let msg = github::user_message(&run_split(&release, &w, Arc::default()).unwrap_err());
    assert!(msg.starts_with(&format!("download da soma SHA-256 (.sha256): {refused}")), "{msg}");
    assert!(!msg.contains("SEGREDO"), "query assinada nunca na mensagem: {msg}");
    assert!(evil.log.lock().unwrap().is_empty(), "o host recusado nunca recebeu pedido");
    // Laço de redirecionamentos entre hosts permitidos: para no 5º salto.
    gh.routes.lock().unwrap().insert(format!("{DL}/{ZIP}.sha256"), Reply::Redirect(format!("{}/loop", cdn.base)));
    cdn.routes.lock().unwrap().insert("/loop".into(), Reply::Redirect(format!("{}/loop", cdn.base)));
    let msg = github::user_message(&run_split(&release, &w, Arc::default()).unwrap_err());
    assert!(msg.starts_with("download da soma SHA-256 (.sha256): o GitHub redirecionou vezes demais"), "{msg}");
    let _ = fs::remove_dir_all(w.parent().unwrap().parent().unwrap());
}

/// Pedido (3), download: 403 do CDN ou do github.com: a mensagem diz a etapa, o motivo, o
/// host que respondeu e o código do CDN — nunca a query assinada nem o corpo.
#[test]
fn update_v201_download_403_names_stage_and_host() {
    let (gh, cdn) = (serve(), serve());
    allow(&gh);
    allow(&cdn);
    let (zip, sum) = publish_split(&gh, &cdn);
    let release = api_release(&gh, &zip, &sum);
    let w = work("v201-403");
    let azure = b"<?xml version=\"1.0\"?><Error><Code>AuthenticationFailed</Code><Message>Signature did not match. sig=SEGREDO-ZIP</Message></Error>".to_vec();
    cdn.routes.lock().unwrap().insert(
        "/release-asset/zip?sp=r&sig=SEGREDO-ZIP".into(),
        Reply::Full(403, vec![("x-ms-error-code", "AuthenticationFailed".into()), ("content-type", "application/xml".into())], azure),
    );
    let e = run_split(&release, &w, Arc::default()).unwrap_err();
    let msg = github::user_message(&e);
    assert_eq!(msg, format!("download do pacote (.zip): acesso negado (HTTP 403 em 127.0.0.1:{}, código AuthenticationFailed)", port(&cdn)));
    for text in [msg, crate::util::redact::error(&e), format!("{e:?}")] {
        assert!(!text.contains("SEGREDO") && !text.contains("release-asset") && !text.contains("Signature"), "{text}");
    }
    assert!(!w.exists(), "o .sha256 já baixado foi apagado");
    // 403 do próprio github.com no .sha256; 404 = talvez sem pacote.
    gh.routes.lock().unwrap().insert(format!("{DL}/{ZIP}.sha256"), Reply::Status(403));
    let msg = github::user_message(&run_split(&release, &w, Arc::default()).unwrap_err());
    assert_eq!(msg, format!("download da soma SHA-256 (.sha256): acesso negado (HTTP 403 em 127.0.0.1:{})", port(&gh)));
    gh.routes.lock().unwrap().insert(format!("{DL}/{ZIP}.sha256"), Reply::Status(404));
    let msg = github::user_message(&run_split(&release, &w, Arc::default()).unwrap_err());
    assert!(msg.contains("não encontrado (HTTP 404") && msg.contains("não tenha publicado o pacote Windows x64"), "{msg}");
    // Sem tamanho da API (release lida pela página): o teto continua valendo.
    gh.routes.lock().unwrap().insert(format!("{DL}/{ZIP}.sha256"), Reply::Ok(vec![b'a'; (MAX_SUM_BYTES + 1) as usize]));
    let mut page = release.clone();
    page.package.as_mut().unwrap().sum.size = None;
    let msg = github::user_message(&run_split(&page, &w, Arc::default()).unwrap_err());
    assert!(msg.contains("tamanho fora do permitido"), "{msg}");
    let _ = fs::remove_dir_all(w.parent().unwrap().parent().unwrap());
}

/// v2.0.1, ao vivo (rede, ~75 MB): a release lida só pela página `releases/latest`
/// (como quando a API limita o IP) baixa pelo cliente de produção — sem tamanho
/// da API, com o `Content-Length` do CDN real —, confere o SHA-256 e extrai.
/// `cargo test live_update_prepare_from_page -- --ignored --nocapture`
#[test]
#[ignore = "rede: baixa o pacote da última release do GitHub pela página"]
fn live_update_prepare_from_page() {
    let rt = rt();
    let page = rt.block_on(github::from_page(&github::client().unwrap(), &Endpoints::github())).unwrap().expect("release publicada");
    let pkg = page.package.clone().unwrap();
    assert_eq!((pkg.zip.size, pkg.sum.size), (None, None));
    let w = std::env::temp_dir().join(format!("ytm-live-page-{}", std::process::id())).join("updates").join("v");
    let progress = Arc::new(Progress::default());
    let t0 = std::time::Instant::now();
    let staged = rt.block_on(prepare(&client().unwrap(), &page, &w, progress.clone(), crate::util::validate::is_allowed_update_download)).unwrap();
    let (done, total) = progress.bytes();
    println!("{} pela página: {done}/{total} bytes, conferido e extraído em {:.1} s: {:?}", page.tag, t0.elapsed().as_secs_f32(), staged.files);
    assert_eq!(done, total);
    assert!(staged.files.iter().any(|f| f == EXE_NAME));
    let _ = fs::remove_dir_all(w.parent().unwrap().parent().unwrap());
}
