//! Atualizador assistido do próprio app (v1.4).
//!
//! Fluxo (só depois de o usuário clicar em "Baixar e instalar"):
//! 1. a release mais recente (`api::github::latest`) traz o pacote Windows x64
//!    validado ([`Package`]: `.zip` + `.zip.sha256`, URLs do próprio repositório);
//! 2. [`prepare`] baixa o `.sha256` (≤ 4 KB) e o `.zip` para
//!    `%APPDATA%\ytmusic-rs\updates\v<versão>\` (pasta com ACL só do usuário),
//!    com um cliente HTTP próprio: HTTPS, cada salto (inclusive redirecionamentos)
//!    em `validate::is_allowed_update_download` — `github.com` no caminho exato do
//!    asset e os CDNs de release do GitHub —, tamanho igual ao anunciado;
//! 3. calcula o SHA-256 do `.zip` **em disco** e compara em tempo constante com o
//!    `.sha256` oficial (e com o `digest` da API, quando houver) **antes** de
//!    extrair; divergência = aborta e apaga tudo o que foi baixado;
//! 4. extrai para `staging\` com as defesas de [`zip`] (Zip Slip, links, bombas);
//! 5. [`apply::apply`] troca os binários da pasta da instalação (`.exe` → `.old`,
//!    novo no lugar, com rollback) e [`apply::restart`] abre a nova versão.
//!
//! Progresso e cancelamento por [`Progress`] (atômicos lidos pela UI a cada
//! frame). Nada é executado do pacote além do novo `ytmusic-rs.exe`, por caminho
//! absoluto, depois da troca.
//!
//! v2.0.1: cada falha diz a etapa (`.sha256` ou `.zip`) e o host que respondeu
//! (`api::github::HttpFailure`, texto da UI por `api::github::user_message`); um
//! redirecionamento recusado diz para onde ia. Release lida pela página (API do
//! GitHub limitada) não traz tamanho: vale o `Content-Length`, com o teto.

pub mod apply;
pub mod zip;

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{bail, ensure, Context, Result};
use sha2::{Digest, Sha256};

use crate::api::github::{Asset, HttpFailure, Release, Stage, CURRENT, MAX_PACKAGE_BYTES, MAX_SUM_BYTES};

/// `ytmusic-rs.exe --after-update <pid>`: a nova versão espera a antiga sair.
pub const AFTER_UPDATE_ARG: &str = "--after-update";
pub const EXE_NAME: &str = "ytmusic-rs.exe";
/// Arquivos do pacote portátil que a atualização troca (caminhos com `/`).
/// Qualquer outra entrada do `.zip` é ignorada.
pub const PACKAGE_FILES: &[&str] = &["ytmusic-rs.exe", "bin/yt-dlp.exe", "bin/deno.exe", "README.md", "LICENSE", "THIRD_PARTY_NOTICES.txt"];
/// Erro de cancelamento pedido pelo usuário (a UI não mostra como falha).
pub const CANCELLED: &str = "atualização cancelada";

/// `%APPDATA%\ytmusic-rs\updates` (ou `<YTMUSIC_DATA_DIR>\config\updates`).
pub fn updates_dir() -> PathBuf {
    crate::cache::paths::config_dir().join("updates")
}

/// Fase do preparo (a UI mostra texto e barra conforme a fase).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Download,
    Verify,
    Extract,
}

/// Progresso compartilhado entre a tarefa e a UI.
#[derive(Debug, Default)]
pub struct Progress {
    done: AtomicU64,
    total: AtomicU64,
    phase: AtomicU8,
    cancel: AtomicBool,
}

impl Progress {
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
    pub fn phase(&self) -> Phase {
        match self.phase.load(Ordering::Relaxed) {
            1 => Phase::Verify,
            2 => Phase::Extract,
            _ => Phase::Download,
        }
    }
    fn set_phase(&self, p: Phase) {
        self.phase.store(p as u8, Ordering::Relaxed);
    }
    /// (baixado, total) em bytes.
    pub fn bytes(&self) -> (u64, u64) {
        (self.done.load(Ordering::Relaxed), self.total.load(Ordering::Relaxed))
    }
}

/// Pacote baixado, conferido e extraído, pronto para [`apply::apply`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Staged {
    /// "1.4.0"
    pub version: String,
    /// Pasta de trabalho desta versão (apagada em erro e na próxima inicialização).
    pub work: PathBuf,
    /// `work\staging`: o conteúdo do `.zip`.
    pub root: PathBuf,
    /// Arquivos de [`PACKAGE_FILES`] presentes no pacote.
    pub files: Vec<String>,
}

/// Cliente HTTP só do download do pacote: HTTPS, ≤ 5 redirecionamentos e cada
/// salto em `validate::is_allowed_update_download` (fora disso = erro com o host
/// recusado, nunca a resposta 3xx). Sem cookies nem `Referer`; `User-Agent`
/// `ytmusic-rs/<versão>`; sem descompressão automática (os bytes contados e o
/// `Content-Length` são os do arquivo publicado).
pub fn client() -> Result<reqwest::Client> {
    client_with(crate::util::validate::is_allowed_update_download, true)
}

/// `hop` = allowlist de cada salto; `https_only` só é falso no servidor mock dos testes.
pub(crate) fn client_with(hop: fn(&str) -> bool, https_only: bool) -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .user_agent(format!("ytmusic-rs/{CURRENT}"))
        .connect_timeout(Duration::from_secs(10))
        .read_timeout(Duration::from_secs(30))
        .https_only(https_only)
        .referer(false)
        .no_gzip()
        .no_brotli()
        .no_deflate()
        .redirect(reqwest::redirect::Policy::custom(move |attempt| {
            if attempt.previous().len() >= 5 {
                attempt.error("o GitHub redirecionou vezes demais")
            } else if hop(attempt.url().as_str()) {
                attempt.follow()
            } else {
                let to = crate::api::github::host_label(attempt.url());
                let plain = if attempt.url().scheme() == "https" { "" } else { " sem HTTPS" };
                attempt.error(format!("o GitHub redirecionou para {to}{plain}, fora da allowlist de atualização (nada foi baixado de lá)"))
            }
        }))
        .build()?)
}

/// Comparação em tempo constante (percorre tudo; não para no 1º byte diferente).
pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let diff = a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y));
    std::hint::black_box(diff) == 0
}

fn hex_decode(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok()).collect()
}

/// Conteúdo do `.sha256` da release (`<hex>  <nome>`, como o
/// `package-windows.ps1` grava) → hash. O nome, se vier, tem de ser o do `.zip`.
pub fn parse_sum(text: &str, zip_name: &str) -> Result<[u8; 32]> {
    let mut it = text.split_whitespace();
    let hex = it.next().context("arquivo .sha256 vazio")?;
    let bytes = hex_decode(hex).filter(|b| b.len() == 32).context("arquivo .sha256 sem um hash SHA-256 válido")?;
    if let Some(file) = it.next() {
        let file = file.trim_start_matches('*');
        ensure!(file == zip_name, "o .sha256 é de outro arquivo ({file})");
    }
    ensure!(it.next().is_none(), "arquivo .sha256 com conteúdo inesperado");
    Ok(bytes.try_into().expect("32 bytes"))
}

/// SHA-256 de um arquivo em disco (blocos de 1 MB; respeita o cancelamento).
pub fn sha256_file(path: &Path, cancelled: &dyn Fn() -> bool) -> Result<[u8; 32]> {
    let mut f = fs::File::open(path).context("abrir o pacote baixado")?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1024 * 1024];
    loop {
        ensure!(!cancelled(), CANCELLED);
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().into())
}

/// Baixa, confere e extrai o pacote de `release` em `work`. Em erro ou
/// cancelamento, apaga `work` inteira (nada baixado fica para trás).
pub async fn prepare(client: &reqwest::Client, release: &Release, work: &Path, progress: Arc<Progress>, hop: fn(&str) -> bool) -> Result<Staged> {
    let result = prepare_inner(client, release, work, progress, hop).await;
    if result.is_err() {
        let _ = fs::remove_dir_all(work);
    }
    result
}

async fn prepare_inner(client: &reqwest::Client, release: &Release, work: &Path, progress: Arc<Progress>, hop: fn(&str) -> bool) -> Result<Staged> {
    let pkg = release.package.as_ref().context("esta versão não publicou o pacote Windows x64 (.zip + .sha256)")?;
    // Pasta de trabalho limpa, dentro de `updates\` com ACL só do usuário.
    if let Some(parent) = work.parent() {
        crate::auth::secure_store::create_private_dir(parent)?;
    }
    match fs::symlink_metadata(work) {
        Ok(m) if m.file_type().is_symlink() => bail!("a pasta de atualização é um link: recusado"),
        Ok(_) => fs::remove_dir_all(work).context("limpar a pasta de atualização")?,
        Err(_) => {}
    }
    fs::create_dir_all(work)?;
    progress.set_phase(Phase::Download);
    // Sem a API (release lida pela página) o tamanho entra com o `Content-Length`.
    progress.total.store(pkg.zip.size.unwrap_or(0) + pkg.sum.size.unwrap_or(0), Ordering::Relaxed);

    let sum = download(client, &pkg.sum, Stage::Sum, hop, None, &progress).await?;
    let text = std::str::from_utf8(&sum).context("arquivo .sha256 não é texto")?;
    let expected = parse_sum(text, &pkg.zip.name)?;
    if let Some(api) = pkg.zip.sha256.as_deref().and_then(hex_decode) {
        ensure!(ct_eq(&api, &expected), "o SHA-256 informado pela API do GitHub não bate com o .sha256 da release");
    }
    let zip_path = work.join(&pkg.zip.name);
    download(client, &pkg.zip, Stage::Package, hop, Some(&zip_path), &progress).await?;

    progress.set_phase(Phase::Verify);
    let (path, p) = (zip_path.clone(), progress.clone());
    let actual = tokio::task::spawn_blocking(move || sha256_file(&path, &|| p.cancelled())).await??;
    if !ct_eq(&actual, &expected) {
        let _ = fs::remove_file(&zip_path);
        bail!("o SHA-256 do pacote baixado não confere com o .sha256 oficial (download corrompido ou adulterado); os arquivos baixados foram apagados");
    }

    progress.set_phase(Phase::Extract);
    let root = work.join("staging");
    let (zp, dest, p) = (zip_path.clone(), root.clone(), progress.clone());
    tokio::task::spawn_blocking(move || zip::extract(&zp, &dest, &zip::Limits::default(), &|| p.cancelled())).await??;
    let _ = fs::remove_file(&zip_path); // já extraído: libera ~75 MB
    let files: Vec<String> = PACKAGE_FILES
        .iter()
        .filter(|f| fs::symlink_metadata(root.join(f)).is_ok_and(|m| m.is_file()))
        .map(|f| f.to_string())
        .collect();
    ensure!(files.iter().any(|f| f == EXE_NAME), "o pacote não tem o {EXE_NAME}");
    let mut mz = [0u8; 2];
    fs::File::open(root.join(EXE_NAME))?.read_exact(&mut mz)?;
    ensure!(&mz == b"MZ", "o {EXE_NAME} do pacote não é um executável do Windows");
    Ok(Staged { version: release.version_label(), work: work.to_owned(), root, files })
}

/// GET de um asset: `dest = None` → na memória (só o `.sha256`); senão grava em
/// `<dest>.part` (`create_new`) e renomeia no fim. O tamanho tem de ser
/// exatamente o anunciado pela API; sem ele (release lida pela página), o
/// `Content-Length`, dentro do teto.
async fn download(
    client: &reqwest::Client,
    asset: &Asset,
    stage: Stage,
    hop: fn(&str) -> bool,
    dest: Option<&Path>,
    progress: &Progress,
) -> Result<Vec<u8>> {
    ensure!(hop(&asset.url), "{}: URL fora da allowlist", stage.describe());
    let cap = if dest.is_some() { MAX_PACKAGE_BYTES } else { MAX_SUM_BYTES };
    let max = asset.size.map_or(cap, |s| s.min(cap));
    let mut resp = client
        .get(&asset.url)
        .header(reqwest::header::ACCEPT, "application/octet-stream")
        .send()
        .await
        .map_err(|e| send_error(e, stage))?;
    ensure!(hop(resp.url().as_str()), "{}: download terminou fora da allowlist", stage.describe());
    if resp.status() != reqwest::StatusCode::OK {
        return Err(HttpFailure::from_response(stage, &resp).into());
    }
    let expected = match (asset.size, resp.content_length()) {
        (Some(size), Some(len)) => {
            ensure!(len == size, "{}: tamanho ({len} bytes) diferente do anunciado ({size})", asset.name);
            Some(size)
        }
        (Some(size), None) => Some(size),
        (None, Some(len)) => {
            ensure!(len > 0 && len <= max, "{}: tamanho fora do permitido ({len} bytes)", asset.name);
            progress.total.fetch_add(len, Ordering::Relaxed);
            Some(len)
        }
        (None, None) => None,
    };
    let mut mem = Vec::new();
    let mut file = match dest {
        Some(d) => {
            let part = PathBuf::from(format!("{}.part", d.display()));
            Some((fs::OpenOptions::new().write(true).create_new(true).open(&part).context("criar o arquivo do download")?, part))
        }
        None => None,
    };
    let mut n = 0u64;
    let fail = |file: Option<(fs::File, PathBuf)>| {
        if let Some((f, part)) = file {
            drop(f);
            let _ = fs::remove_file(part);
        }
    };
    loop {
        if progress.cancelled() {
            fail(file);
            bail!(CANCELLED);
        }
        let chunk = match resp.chunk().await.map_err(|e| e.without_url()) {
            Ok(Some(c)) => c,
            Ok(None) => break,
            Err(e) => {
                fail(file);
                return Err(anyhow::Error::from(e).context(format!("download de {} interrompido", asset.name)));
            }
        };
        n += chunk.len() as u64;
        if n > max {
            fail(file);
            bail!("{}: maior que o anunciado ({max} bytes)", asset.name);
        }
        match &mut file {
            Some((f, _)) => {
                if let Err(e) = f.write_all(&chunk) {
                    fail(file);
                    return Err(anyhow::Error::from(e).context("gravar o download"));
                }
            }
            None => mem.extend_from_slice(&chunk),
        }
        progress.done.fetch_add(chunk.len() as u64, Ordering::Relaxed);
    }
    match expected {
        Some(size) if n != size => {
            fail(file);
            bail!("{}: download incompleto ({n} de {size} bytes)", asset.name);
        }
        None if n == 0 => {
            fail(file);
            bail!("{}: arquivo vazio", asset.name);
        }
        None => {
            progress.total.fetch_add(n, Ordering::Relaxed);
        }
        Some(_) => {}
    }
    if let (Some((f, part)), Some(d)) = (file, dest) {
        f.sync_all()?;
        drop(f);
        fs::rename(&part, d).context("finalizar o download")?;
    }
    Ok(mem)
}

/// Erro de envio → texto com a etapa (sem URL: a query do CDN é assinada). O
/// redirecionamento recusado pela allowlist vira a explicação da política.
fn send_error(e: reqwest::Error, stage: Stage) -> anyhow::Error {
    let e = e.without_url();
    if e.is_redirect() {
        let why = std::error::Error::source(&e).map_or_else(|| "redirecionamento recusado".to_owned(), |s| s.to_string());
        return anyhow::anyhow!("{}: {why}", stage.describe());
    }
    anyhow::Error::new(e).context(stage.describe())
}

/// Na inicialização (instância principal): apaga `.old`/`.new` da instalação e
/// a pasta `updates\` (downloads não sobrevivem a um reinício).
pub fn startup_cleanup() {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            apply::cleanup_old(dir);
        }
    }
    let dir = updates_dir();
    if fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink()) {
        if let Err(e) = fs::remove_dir_all(&dir) {
            tracing::warn!("pasta de atualizações não removida: {e}");
        }
    }
}

#[cfg(test)]
#[path = "mock_tests.rs"]
mod mock_tests;
