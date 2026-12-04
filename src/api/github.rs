//! Verificador de atualização do ytmusic-rs (v1.3), metadados do pacote para o
//! atualizador assistido (v1.4, `crate::update`) e diagnóstico por etapa (v2.0.1).
//!
//! Cliente próprio ([`client`]): HTTPS, sem cookies, sem `Referer`, sem seguir
//! redirecionamento, `User-Agent` `ytmusic-rs/<versão>` (a API exige UA).
//!
//! 1. `GET` em [`UPDATE_URL`] (a release mais recente do próprio repositório),
//!    só depois de conferir a allowlist exata (`is_allowed_update_url`). O corpo é
//!    lido com teto; usa `tag_name`/`draft`/`prerelease` e, dos `assets`, só o
//!    `.zip` Windows x64 desta versão e o `.sha256` dele (nome exato, URL de
//!    download na allowlist `is_allowed_update_asset_url`, tamanho limitado e o
//!    `digest` SHA-256 que a API informa).
//! 2. v2.0.1 (causa do "HTTP 403" relatado): sem login, a API aceita 60 consultas
//!    por hora **por IP**. Atrás de CGNAT (comum em operadoras) o IP é dividido com
//!    muita gente e a API responde 403 com `x-ratelimit-remaining: 0` (ou 429). Em
//!    403/429 o verificador lê a página [`RELEASES_PAGE`] (`github.com`, fora da
//!    cota da API): ela responde 302 para `/releases/tag/<tag>` e só o `Location` é
//!    lido (mesma origem, caminho exato, sem query, por parser). O pacote sai dos
//!    nomes fixos do `package-windows.ps1`, sem tamanho nem `digest`: o `.sha256`
//!    oficial continua obrigatório e o tamanho vem do download (com teto).
//!
//! Erro HTTP vira [`HttpFailure`] (etapa, host e status; nunca caminho, query
//! assinada ou corpo — o 403 da API traz o IP do usuário no corpo) e
//! [`user_message`] dá o texto da UI. Nada é baixado aqui: quem baixa, confere e
//! aplica é o `crate::update`, só depois de o usuário pedir.

use std::fmt;
use std::time::Duration;

use anyhow::{anyhow, ensure, Context, Result};
use serde::Deserialize;

pub use crate::util::validate::UPDATE_URL;

/// Página da release mais recente: aviso de versão nova, botão "Abrir página da
/// versão" e, desde a v2.0.1, a consulta sem a API (URL fixa).
pub const RELEASES_PAGE: &str = "https://github.com/pedrobarbosa9/ytmusic-rs/releases/latest";
/// Versão deste executável.
pub const CURRENT: &str = env!("CARGO_PKG_VERSION");
/// Checagem passiva: no máximo uma vez a cada 24 h (carimbo `update_checked_at`).
pub const PASSIVE_INTERVAL_SECS: u64 = 24 * 3600;
const MAX_BODY: usize = 512 * 1024;
/// Do corpo de um 403/429 da API só se procura "rate limit" (nunca guardado: traz o IP).
const MAX_ERROR_BODY: usize = 4096;
/// Teto do `.zip` da release (v1.3.5 tem ~75 MB: exe + yt-dlp + deno).
pub const MAX_PACKAGE_BYTES: u64 = 400 * 1024 * 1024;
/// Teto do arquivo `.sha256` (uma linha: hash + nome).
pub const MAX_SUM_BYTES: u64 = 4096;
const MAX_ASSETS: usize = 64;

/// Asset de release usado pelo atualizador (já validado).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asset {
    pub name: String,
    /// `browser_download_url` (github.com → redireciona para o CDN de releases).
    pub url: String,
    /// Tamanho anunciado pela API. `None` = release lida pela página (v2.0.1): o
    /// download usa o `Content-Length` com o teto [`MAX_PACKAGE_BYTES`]/[`MAX_SUM_BYTES`].
    pub size: Option<u64>,
    /// SHA-256 informado pela própria API (`digest: "sha256:<hex>"`), em minúsculas.
    pub sha256: Option<String>,
}

/// Pacote portátil Windows x64 da release: `.zip` + `.zip.sha256`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Package {
    pub zip: Asset,
    pub sum: Asset,
}

/// Nome do pacote da versão (`ytmusic-rs-v1.4.0-windows-x64.zip`), o mesmo que o
/// `scripts/package-windows.ps1` gera.
pub fn package_name(version: (u64, u64, u64)) -> String {
    let (a, b, c) = version;
    format!("ytmusic-rs-v{a}.{b}.{c}-windows-x64.zip")
}

/// `sha256:<64 hex>` → hex em minúsculas.
fn parse_digest(d: &str) -> Option<String> {
    let hex = d.strip_prefix("sha256:")?;
    (hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit())).then(|| hex.to_ascii_lowercase())
}

/// Release publicada no GitHub.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    /// Tag como publicada (`v1.3.1`), já validada.
    pub tag: String,
    pub version: (u64, u64, u64),
    /// Pacote Windows x64 (`None` = a release não tem o `.zip` + `.sha256` esperados).
    pub package: Option<Package>,
}

impl Release {
    /// "1.3.1"
    pub fn version_label(&self) -> String {
        let (a, b, c) = self.version;
        format!("{a}.{b}.{c}")
    }

    /// Mais nova que este executável?
    pub fn is_newer(&self) -> bool {
        parse_version(CURRENT).is_some_and(|cur| self.version > cur)
    }
}

#[derive(Deserialize)]
struct RawRelease {
    #[serde(default)]
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<RawAsset>,
}

#[derive(Deserialize)]
struct RawAsset {
    #[serde(default)]
    name: String,
    #[serde(default)]
    browser_download_url: String,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    digest: Option<String>,
}

impl RawAsset {
    /// Asset `name` desta tag, com URL na allowlist (o caminho termina exatamente
    /// em `/<tag>/<name>`) e tamanho em (0, `max`].
    fn validated(&self, tag: &str, name: &str, max: u64) -> Option<Asset> {
        let url = self.browser_download_url.trim();
        let tail = format!("{}{tag}/{name}", crate::util::validate::UPDATE_ASSET_PREFIX);
        let path_ok = reqwest::Url::parse(url).is_ok_and(|u| u.path() == tail);
        if self.name != name || !crate::util::validate::is_allowed_update_asset_url(url) || !path_ok {
            return None;
        }
        if self.size == 0 || self.size > max {
            return None;
        }
        Some(Asset { name: name.to_owned(), url: url.to_owned(), size: Some(self.size), sha256: self.digest.as_deref().and_then(parse_digest) })
    }
}

/// `v1.3.0` / `1.3.0` → (1, 3, 0). Sufixos (`-beta`) e lixo são recusados.
pub fn parse_version(s: &str) -> Option<(u64, u64, u64)> {
    let s = s.trim();
    let s = s.strip_prefix('v').unwrap_or(s);
    let mut it = s.split('.');
    let mut num = || -> Option<u64> {
        let p = it.next()?;
        (!p.is_empty() && p.len() <= 6 && p.bytes().all(|b| b.is_ascii_digit())).then(|| p.parse().ok())?
    };
    let v = (num()?, num()?, num()?);
    it.next().is_none().then_some(v)
}

/// Tag aceitável: `[A-Za-z0-9.-]{1,32}` (vira texto na UI e segmento de URL).
fn valid_tag(tag: &str) -> bool {
    !tag.is_empty() && tag.len() <= 32 && tag.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
}

/// Lê a resposta da API (rascunho/pré-lançamento = sem atualização).
pub fn parse_release(json: &[u8]) -> Result<Option<Release>> {
    let raw: RawRelease = serde_json::from_slice(json).context("resposta do GitHub inválida")?;
    if raw.draft || raw.prerelease {
        return Ok(None);
    }
    let tag = raw.tag_name.trim();
    ensure!(valid_tag(tag), "tag de release inválida");
    let version = parse_version(tag).context("tag de release sem versão X.Y.Z")?;
    let zip_name = package_name(version);
    let sum_name = format!("{zip_name}.sha256");
    let assets = &raw.assets[..raw.assets.len().min(MAX_ASSETS)];
    let find = |name: &str, max: u64| assets.iter().find(|a| a.name == name).and_then(|a| a.validated(tag, name, max));
    let package = match (find(&zip_name, MAX_PACKAGE_BYTES), find(&sum_name, MAX_SUM_BYTES)) {
        (Some(zip), Some(sum)) => Some(Package { zip, sum }),
        _ => None,
    };
    Ok(Some(Release { tag: tag.to_owned(), version, package }))
}

// ---- diagnóstico por etapa (v2.0.1) ------------------------------------------

/// Etapa do verificador/atualizador em que algo falhou.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    /// `GET` na API REST (`api.github.com`).
    Api,
    /// `GET` na página `releases/latest` (consulta sem a cota da API).
    Page,
    /// Download do `.sha256`.
    Sum,
    /// Download do `.zip`.
    Package,
}

impl Stage {
    /// Nome da etapa nas mensagens ("download do pacote (.zip)").
    pub fn describe(self) -> &'static str {
        match self {
            Stage::Api => "consulta à API do GitHub",
            Stage::Page => "consulta à página de releases do GitHub",
            Stage::Sum => "download da soma SHA-256 (.sha256)",
            Stage::Package => "download do pacote (.zip)",
        }
    }
}

/// Resposta HTTP de erro de uma etapa. Só o host entra no texto (nunca caminho,
/// query assinada do CDN, corpo ou IP).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpFailure {
    pub stage: Stage,
    /// [`host_label`] da URL que respondeu (depois dos redirecionamentos).
    pub host: String,
    pub status: u16,
    /// Limite de taxa: 429, ou 403 com `x-ratelimit-remaining: 0`, `retry-after`
    /// ou "rate limit" no corpo.
    pub rate_limited: bool,
    /// Segundos até liberar (`retry-after` ou `x-ratelimit-reset`), quando informado.
    pub retry_in: Option<u64>,
    /// Código de erro do servidor (`x-ms-error-code` do CDN, ex.: `AuthenticationFailed`).
    pub code: Option<String>,
    /// A consulta pela página também falhou ([`user_message`] dela).
    pub fallback: Option<String>,
}

impl HttpFailure {
    /// Status e cabeçalhos de diagnóstico de `resp` (o corpo fica com quem chama).
    pub fn from_response(stage: Stage, resp: &reqwest::Response) -> Self {
        let headers = resp.headers();
        let header = |k: &str| headers.get(k).and_then(|v| v.to_str().ok()).map(str::trim);
        let status = resp.status().as_u16();
        let retry_after = header("retry-after").and_then(|v| v.parse::<u64>().ok());
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let reset = header("x-ratelimit-reset").and_then(|v| v.parse::<u64>().ok()).map(|t| t.saturating_sub(now));
        let exhausted = header("x-ratelimit-remaining") == Some("0");
        let rate_limited = status == 429 || (status == 403 && (exhausted || retry_after.is_some()));
        let code = header("x-ms-error-code")
            .filter(|c| !c.is_empty() && c.len() <= 64 && c.bytes().all(|b| b.is_ascii_alphanumeric()))
            .map(str::to_owned);
        HttpFailure {
            stage,
            host: host_label(resp.url()),
            status,
            rate_limited,
            retry_in: if rate_limited { retry_after.or(reset) } else { None },
            code,
            fallback: None,
        }
    }
}

impl fmt::Display for HttpFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let reason = match self.status {
            _ if self.rate_limited && self.stage == Stage::Api => "limite temporário de consultas da sua rede, comum com IP compartilhado",
            429 => "requisições demais",
            403 => "acesso negado",
            404 => "não encontrado",
            500..=599 => "erro no servidor do GitHub",
            _ => "resposta inesperada",
        };
        write!(f, "{}: {reason} (HTTP {} em {}", self.stage.describe(), self.status, self.host)?;
        if let Some(code) = &self.code {
            write!(f, ", código {code}")?;
        }
        if let Some(secs) = self.retry_in {
            write!(f, ", libera em ~{} min", secs.div_ceil(60).max(1))?;
        }
        f.write_str(")")?;
        if self.status == 404 && matches!(self.stage, Stage::Sum | Stage::Package) {
            f.write_str(", talvez esta versão não tenha publicado o pacote Windows x64")?;
        }
        if let Some(page) = &self.fallback {
            write!(f, "; {page}")?;
        }
        Ok(())
    }
}

impl std::error::Error for HttpFailure {}

/// Host de uma URL para mensagens e log: o domínio (com a porta, se não for a
/// padrão). IP literal só o de loopback (servidor dos testes); outro IP nunca.
pub(crate) fn host_label(u: &reqwest::Url) -> String {
    let host = match (u.domain(), u.host_str()) {
        (Some(d), _) => d.chars().take(100).collect(),
        (None, Some(h)) if h.trim_matches(['[', ']']).parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback()) => h.to_owned(),
        _ => return "um endereço IP".to_owned(),
    };
    match u.port() {
        Some(p) => format!("{host}:{p}"),
        None => host,
    }
}

/// Texto do erro do verificador/atualizador para a UI: etapa e host de uma
/// [`HttpFailure`]; falha de rede com a causa em palavras (e a etapa); o resto,
/// redigido. Nunca usa `util::net::friendly`, que fala do YouTube.
pub fn user_message(e: &anyhow::Error) -> String {
    use crate::util::net::{classify, NetIssue};
    use crate::util::redact;
    if let Some(f) = e.chain().find_map(|c| c.downcast_ref::<HttpFailure>()) {
        return f.to_string();
    }
    let full = redact::error(e);
    let Some(net) = e.chain().find_map(|c| c.downcast_ref::<reqwest::Error>()) else { return full };
    let issue = if net.is_timeout() { Some(NetIssue::Timeout) } else { classify(&full) };
    let cause = match issue {
        Some(NetIssue::Offline) => "sem conexão com o GitHub (confira a internet)",
        Some(NetIssue::Timeout) => "o GitHub demorou demais para responder",
        Some(NetIssue::Proxy) => "o proxy do sistema (HTTPS_PROXY) recusou ou não respondeu",
        Some(NetIssue::Certificate) => "certificado inválido recusado (VPN, proxy ou antivírus interceptando a conexão?)",
        Some(NetIssue::Gateway) => "o GitHub está instável (erro de gateway)",
        None => return full,
    };
    format!("{}: {cause}", redact::redact(&e.to_string()))
}

// ---- consulta ----------------------------------------------------------------

/// Cliente só do verificador: HTTPS, sem cookies nem `Referer`, sem seguir
/// redirecionamento (a API não redireciona; a página `releases/latest` responde
/// 302 e só o `Location` é lido), UA `ytmusic-rs/<versão>`, 15 s.
pub fn client() -> Result<reqwest::Client> {
    client_with(true)
}

/// `https_only` só é falso no servidor mock dos testes.
pub(crate) fn client_with(https_only: bool) -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .user_agent(format!("ytmusic-rs/{CURRENT}"))
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(15))
        .https_only(https_only)
        .redirect(reqwest::redirect::Policy::none())
        .referer(false)
        .build()?)
}

/// Endereços da consulta: produção = [`Endpoints::github`]; os testes apontam
/// para servidores HTTP locais.
#[derive(Debug, Clone)]
pub(crate) struct Endpoints {
    /// API REST ([`UPDATE_URL`]).
    pub api: String,
    /// Página `releases/latest` ([`RELEASES_PAGE`]); o `Location` dela tem de ter
    /// a mesma origem, e os assets montados também.
    pub page: String,
    /// Allowlist das URLs de asset montadas pela página (produção:
    /// `validate::is_allowed_update_asset_url`).
    pub asset_ok: fn(&str) -> bool,
}

impl Endpoints {
    pub fn github() -> Self {
        Endpoints { api: UPDATE_URL.into(), page: RELEASES_PAGE.into(), asset_ok: crate::util::validate::is_allowed_update_asset_url }
    }
}

/// Consulta a release mais recente (API; em 403/429, a página).
pub async fn latest() -> Result<Option<Release>> {
    use crate::util::validate::{is_allowed_update_page_url, is_allowed_update_url};
    ensure!(is_allowed_update_url(UPDATE_URL) && is_allowed_update_page_url(RELEASES_PAGE), "endpoint fora da allowlist");
    latest_at(&client()?, &Endpoints::github()).await
}

pub(crate) async fn latest_at(http: &reqwest::Client, ep: &Endpoints) -> Result<Option<Release>> {
    let refused = match from_api(http, &ep.api).await? {
        Ok(release) => return Ok(release),
        Err(refused) => refused,
    };
    match from_page(http, ep).await {
        Ok(release) => {
            let tag = release.as_ref().map_or("nenhuma release", |r| r.tag.as_str());
            tracing::info!("atualizador: {refused}; versão lida pela página de releases ({tag})");
            Ok(release)
        }
        Err(e) => Err(HttpFailure { fallback: Some(user_message(&e)), ..refused }.into()),
    }
}

/// `Ok(Ok(release))` = resposta da API; `Ok(Err(recusa))` = 403/429 (vale tentar
/// a página); `Err` = outra falha.
async fn from_api(http: &reqwest::Client, url: &str) -> Result<std::result::Result<Option<Release>, HttpFailure>> {
    let mut resp = http
        .get(url)
        .header(reqwest::header::ACCEPT, "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28")
        .send()
        .await
        .map_err(|e| e.without_url())
        .context(Stage::Api.describe())?;
    let status = resp.status();
    if status == reqwest::StatusCode::NOT_FOUND {
        return Ok(Ok(None)); // nenhuma release publicada
    }
    if !status.is_success() {
        let mut failure = HttpFailure::from_response(Stage::Api, &resp);
        if !matches!(status.as_u16(), 403 | 429) {
            return Err(failure.into());
        }
        if !failure.rate_limited {
            // O limite secundário às vezes só aparece no corpo, que traz o IP do
            // usuário: lido com teto, procurado e descartado.
            let mut head = Vec::new();
            while let Ok(Some(chunk)) = resp.chunk().await {
                head.extend_from_slice(&chunk[..chunk.len().min(MAX_ERROR_BODY - head.len())]);
                if head.len() >= MAX_ERROR_BODY {
                    break;
                }
            }
            failure.rate_limited = String::from_utf8_lossy(&head).to_ascii_lowercase().contains("rate limit");
        }
        return Ok(Err(failure));
    }
    let mut body = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| e.without_url()).context(Stage::Api.describe())? {
        ensure!(body.len() + chunk.len() <= MAX_BODY, "resposta do GitHub grande demais");
        body.extend_from_slice(&chunk);
    }
    parse_release(&body).map(Ok)
}

/// Release mais recente pela página `releases/latest` (sem a cota da API).
pub(crate) async fn from_page(http: &reqwest::Client, ep: &Endpoints) -> Result<Option<Release>> {
    let page = reqwest::Url::parse(&ep.page).context("página de releases inválida")?;
    let resp = http
        .get(page.clone())
        .header(reqwest::header::ACCEPT, "text/html")
        .send()
        .await
        .map_err(|e| e.without_url())
        .context(Stage::Page.describe())?;
    if !resp.status().is_redirection() {
        return Err(HttpFailure::from_response(Stage::Page, &resp).into());
    }
    let location = resp.headers().get(reqwest::header::LOCATION).and_then(|v| v.to_str().ok()).unwrap_or_default();
    match tag_from_location(&page, location)? {
        Some(tag) => release_from_tag(&tag, &page, ep.asset_ok).map(Some),
        None => Ok(None),
    }
}

/// `Location` da página `releases/latest` → tag. Só a mesma origem da página
/// (parser WHATWG), caminho exato `<…>/releases/tag/<tag>`, sem credenciais, query
/// nem fragmento; `<…>/releases` (repositório sem release) = `None`.
fn tag_from_location(page: &reqwest::Url, location: &str) -> Result<Option<String>> {
    let unexpected = || anyhow!("{}: o GitHub redirecionou para um endereço inesperado", Stage::Page.describe());
    if location.is_empty() || location.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(unexpected());
    }
    let u = page.join(location).map_err(|_| unexpected())?;
    if u.origin() != page.origin() || !u.username().is_empty() || u.password().is_some() || u.query().is_some() || u.fragment().is_some() {
        return Err(unexpected());
    }
    let releases = page.path().strip_suffix("/latest").ok_or_else(unexpected)?;
    if u.path() == releases {
        return Ok(None);
    }
    match u.path().strip_prefix(releases).and_then(|rest| rest.strip_prefix("/tag/")) {
        Some(tag) if valid_tag(tag) => Ok(Some(tag.to_owned())),
        _ => Err(unexpected()),
    }
}

/// Release montada só pela tag: o pacote pelos nomes fixos do
/// `package-windows.ps1`, sem tamanho nem `digest`.
fn release_from_tag(tag: &str, page: &reqwest::Url, asset_ok: fn(&str) -> bool) -> Result<Release> {
    let version = parse_version(tag).context("tag de release sem versão X.Y.Z")?;
    let origin = page.origin().ascii_serialization();
    let zip_name = package_name(version);
    let asset = |name: String| -> Result<Asset> {
        let url = format!("{origin}{}{tag}/{name}", crate::util::validate::UPDATE_ASSET_PREFIX);
        ensure!(asset_ok(&url), "URL do pacote fora da allowlist");
        Ok(Asset { name, url, size: None, sha256: None })
    };
    let sum = asset(format!("{zip_name}.sha256"))?;
    let zip = asset(zip_name)?;
    Ok(Release { tag: tag.to_owned(), version, package: Some(Package { zip, sum }) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_and_release_parsing() {
        assert_eq!(parse_version("v1.3.0"), Some((1, 3, 0)));
        assert_eq!(parse_version("1.10.2"), Some((1, 10, 2)));
        for bad in ["", "v1.3", "1.3.0-beta", "1.3.0.1", "v1..0", "vx.y.z", "1.3.9999999"] {
            assert_eq!(parse_version(bad), None, "{bad}");
        }
        let r = parse_release(br#"{"tag_name":"v9.0.0","name":"x","draft":false,"prerelease":false,"assets":[]}"#).unwrap().unwrap();
        assert_eq!((r.tag.as_str(), r.version_label().as_str()), ("v9.0.0", "9.0.0"));
        assert!(r.is_newer());
        let old = parse_release(br#"{"tag_name":"v1.0.0"}"#).unwrap().unwrap();
        assert!(!old.is_newer());
        let same = parse_release(format!(r#"{{"tag_name":"v{CURRENT}"}}"#).as_bytes()).unwrap().unwrap();
        assert!(!same.is_newer(), "a mesma versão não é atualização");
        assert_eq!(parse_release(br#"{"tag_name":"v9.0.0","prerelease":true}"#).unwrap(), None);
        assert_eq!(parse_release(br#"{"tag_name":"v9.0.0","draft":true}"#).unwrap(), None);
        assert!(parse_release(br#"{"tag_name":"v9.0.0<script>"}"#).is_err());
        assert!(parse_release(br#"{"tag_name":"latest"}"#).is_err());
        assert!(parse_release(b"<html>rate limited</html>").is_err());
        assert_eq!(r.package, None, "sem assets: sem pacote (o aviso só abre a página)");
    }

    /// v1.4: o pacote só é aceito com nome exato da versão, URL do próprio
    /// repositório/tag e tamanho dentro do teto; o `digest` da API é guardado.
    #[test]
    fn release_package_assets() {
        let base = "https://github.com/pedrobarbosa9/ytmusic-rs/releases/download/v1.4.0";
        let hex = "b99bdee8b35d4f098e7ef6efcf09d403fdccd933d1fe20305731af062a549d0d";
        let json = |zip_url: &str, zip_size: u64, digest: &str| {
            serde_json::json!({
                "tag_name": "v1.4.0",
                "assets": [
                    {"name": "ytmusic-rs-v1.4.0-windows-x64.zip", "browser_download_url": zip_url, "size": zip_size, "digest": digest},
                    {"name": "ytmusic-rs-v1.4.0-windows-x64.zip.sha256", "browser_download_url": format!("{base}/ytmusic-rs-v1.4.0-windows-x64.zip.sha256"), "size": 99},
                    {"name": "outra-coisa.zip", "browser_download_url": format!("{base}/outra-coisa.zip"), "size": 10}
                ]
            })
            .to_string()
        };
        let good = format!("{base}/ytmusic-rs-v1.4.0-windows-x64.zip");
        let r = parse_release(json(&good, 74_935_123, &format!("sha256:{}", hex.to_uppercase())).as_bytes()).unwrap().unwrap();
        let p = r.package.expect("pacote");
        assert_eq!((p.zip.name.as_str(), p.zip.size, p.zip.sha256.as_deref()), ("ytmusic-rs-v1.4.0-windows-x64.zip", Some(74_935_123), Some(hex)));
        assert_eq!(p.sum.url, format!("{good}.sha256"));
        assert_eq!(p.sum.sha256, None);
        // Digest malformado: ignorado (o .sha256 continua obrigatório).
        let r = parse_release(json(&good, 10, "md5:abc").as_bytes()).unwrap().unwrap();
        assert_eq!(r.package.unwrap().zip.sha256, None);
        for bad in [
            json(&format!("{base}/ytmusic-rs-v1.4.0-windows-x64.zip"), 0, ""),
            json(&format!("{base}/ytmusic-rs-v1.4.0-windows-x64.zip"), MAX_PACKAGE_BYTES + 1, ""),
            json("https://evil.com/ytmusic-rs-v1.4.0-windows-x64.zip", 10, ""),
            json("https://github.com/pedrobarbosa9/ytmusic-rs/releases/download/v1.3.5/ytmusic-rs-v1.4.0-windows-x64.zip", 10, ""),
            json("https://github.com/pedrobarbosa9/ytmusic-rs/releases/download/v1.4.0/outro.zip", 10, ""),
            json("http://github.com/pedrobarbosa9/ytmusic-rs/releases/download/v1.4.0/ytmusic-rs-v1.4.0-windows-x64.zip", 10, ""),
        ] {
            assert_eq!(parse_release(bad.as_bytes()).unwrap().unwrap().package, None, "{bad}");
        }
        assert_eq!(package_name((1, 10, 2)), "ytmusic-rs-v1.10.2-windows-x64.zip");
    }

    /// v2.0.1: o `Location` da página `releases/latest` só vale na mesma origem,
    /// no caminho exato da tag, sem query/fragmento/credenciais; o pacote montado
    /// passa pela allowlist de produção.
    #[test]
    fn v201_page_location_is_validated_and_builds_the_package() {
        let page = reqwest::Url::parse(RELEASES_PAGE).unwrap();
        let tag = |loc: &str| tag_from_location(&page, loc);
        assert_eq!(tag("https://github.com/pedrobarbosa9/ytmusic-rs/releases/tag/v2.0.1").unwrap().as_deref(), Some("v2.0.1"));
        assert_eq!(tag("/pedrobarbosa9/ytmusic-rs/releases/tag/v2.0.1").unwrap().as_deref(), Some("v2.0.1"), "relativo à página");
        assert_eq!(tag("https://github.com:443/pedrobarbosa9/ytmusic-rs/releases/tag/v2.0.1").unwrap().as_deref(), Some("v2.0.1"));
        assert_eq!(tag("https://github.com/pedrobarbosa9/ytmusic-rs/releases").unwrap(), None, "sem release publicada");
        for bad in [
            "",
            "http://github.com/pedrobarbosa9/ytmusic-rs/releases/tag/v2.0.1",
            "https://github.com.evil.com/pedrobarbosa9/ytmusic-rs/releases/tag/v2.0.1",
            "https://evil.com\\github.com/pedrobarbosa9/ytmusic-rs/releases/tag/v2.0.1",
            "https://u:p@github.com/pedrobarbosa9/ytmusic-rs/releases/tag/v2.0.1",
            "https://github.com:8443/pedrobarbosa9/ytmusic-rs/releases/tag/v2.0.1",
            "https://api.github.com/pedrobarbosa9/ytmusic-rs/releases/tag/v2.0.1",
            "https://github.com/outro/ytmusic-rs/releases/tag/v2.0.1",
            "https://github.com/pedrobarbosa9/ytmusic-rs/releases/tag/v2.0.1?x=1",
            "https://github.com/pedrobarbosa9/ytmusic-rs/releases/tag/v2.0.1#a",
            "https://github.com/pedrobarbosa9/ytmusic-rs/releases/tag/v2.0.1/x",
            "https://github.com/pedrobarbosa9/ytmusic-rs/releases/tag/",
            "https://github.com/pedrobarbosa9/ytmusic-rs/releases/tag/v2%2F..%2Fx",
            "https://github.com/pedrobarbosa9/ytmusic-rs/releases/tag/<script>",
            "https://github.com/pedrobarbosa9/ytmusic-rs/releases/tag/v2.0.1 x",
            "https://github.com/login?return_to=%2Fpedrobarbosa9",
        ] {
            assert!(tag(bad).is_err(), "{bad}");
        }
        let r = release_from_tag("v2.0.1", &page, crate::util::validate::is_allowed_update_asset_url).unwrap();
        assert_eq!(r.version, (2, 0, 1));
        let p = r.package.unwrap();
        assert_eq!(p.zip.url, "https://github.com/pedrobarbosa9/ytmusic-rs/releases/download/v2.0.1/ytmusic-rs-v2.0.1-windows-x64.zip");
        assert_eq!(p.sum.url, format!("{}.sha256", p.zip.url));
        assert_eq!((p.zip.size, p.sum.size, p.zip.sha256), (None, None, None), "sem a API: tamanho e digest desconhecidos");
        assert!(release_from_tag("latest", &page, crate::util::validate::is_allowed_update_asset_url).is_err());
    }

    /// v2.0.1: a mensagem diz a etapa, o motivo e o host; nunca caminho, query ou IP.
    #[test]
    fn v201_failure_messages_name_stage_and_host() {
        let f = |stage, host: &str, status, rate_limited, retry_in, code: Option<&str>| HttpFailure {
            stage,
            host: host.into(),
            status,
            rate_limited,
            retry_in,
            code: code.map(Into::into),
            fallback: None,
        };
        let api = f(Stage::Api, "api.github.com", 403, true, Some(541), None);
        assert_eq!(
            api.to_string(),
            "consulta à API do GitHub: limite temporário de consultas da sua rede, comum com IP compartilhado (HTTP 403 em api.github.com, libera em ~10 min)"
        );
        let both = HttpFailure { fallback: Some("consulta à página de releases do GitHub: erro no servidor do GitHub (HTTP 503 em github.com)".into()), ..api };
        assert!(both.to_string().ends_with("; consulta à página de releases do GitHub: erro no servidor do GitHub (HTTP 503 em github.com)"));
        assert_eq!(
            f(Stage::Package, "release-assets.githubusercontent.com", 403, false, None, Some("AuthenticationFailed")).to_string(),
            "download do pacote (.zip): acesso negado (HTTP 403 em release-assets.githubusercontent.com, código AuthenticationFailed)"
        );
        assert!(f(Stage::Sum, "github.com", 404, false, None, None).to_string().contains("não tenha publicado o pacote Windows x64"));
        assert_eq!(f(Stage::Api, "api.github.com", 403, false, None, None).to_string(), "consulta à API do GitHub: acesso negado (HTTP 403 em api.github.com)");
        // A mensagem da UI sai da falha tipada mesmo com contexto por cima.
        let e = anyhow::Error::new(f(Stage::Sum, "github.com", 500, false, None, None)).context("x");
        assert!(user_message(&e).starts_with("download da soma SHA-256 (.sha256): erro no servidor do GitHub (HTTP 500 em github.com)"));
        // Host: domínio (+ porta não padrão); IP só o de loopback.
        let host = |u: &str| host_label(&reqwest::Url::parse(u).unwrap());
        assert_eq!(host("https://release-assets.githubusercontent.com/a?sig=x"), "release-assets.githubusercontent.com");
        assert_eq!(host("https://github.com:8443/x"), "github.com:8443");
        assert_eq!(host("http://127.0.0.1:5000/x"), "127.0.0.1:5000");
        assert_eq!(host("https://203.0.113.7/x"), "um endereço IP");
        assert_eq!(host("https://[2001:db8::1]/x"), "um endereço IP");
    }

    #[test]
    #[ignore = "rede: consulta a API do GitHub"]
    fn live_update_check() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let r = rt.block_on(latest()).unwrap();
        println!("release mais recente: {r:?} (este exe: {CURRENT})");
        assert!(r.is_some());
    }

    /// v2.0.1, ao vivo: a página `releases/latest` real (sem a cota da API) leva à
    /// mesma tag que a API. `cargo test live_update_page_fallback -- --ignored --nocapture`
    #[test]
    #[ignore = "rede: consulta github.com e a API do GitHub"]
    fn live_update_page_fallback() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let http = client().unwrap();
        let page = rt.block_on(from_page(&http, &Endpoints::github())).unwrap().expect("release publicada");
        println!("pela página: {} {:?}", page.tag, page.package.as_ref().map(|p| &p.zip.url));
        let api = rt.block_on(from_api(&http, UPDATE_URL)).unwrap();
        match api {
            Ok(Some(r)) => assert_eq!(r.tag, page.tag, "API e página concordam"),
            Ok(None) => panic!("a API não vê release"),
            Err(f) => println!("API recusou agora ({f}); a página respondeu"),
        }
    }
}
