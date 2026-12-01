//! Verificador de atualização do ytmusic-rs (v1.3) e metadados do pacote para o
//! atualizador assistido (v1.4, `crate::update`).
//!
//! Um único `GET` em [`UPDATE_URL`] (a release mais recente do próprio
//! repositório), só depois de conferir a allowlist exata
//! (`util::validate::is_allowed_update_url`). Sem cookies nem dados do usuário:
//! só o `User-Agent` `ytmusic-rs/<versão>` que a API do GitHub exige. A API não
//! redireciona; um 3xx é recusado pela política do cliente e vira erro. O corpo é
//! lido com teto de tamanho; usa `tag_name`/`draft`/`prerelease` e, dos `assets`,
//! só o `.zip` Windows x64 desta versão e o `.sha256` dele (nome exato, URL de
//! download na allowlist `is_allowed_update_asset_url`, tamanho limitado e o
//! `digest` SHA-256 que a API informa). Nada é baixado aqui: quem baixa, confere
//! e aplica é o `crate::update`, só depois de o usuário pedir.

use std::time::Duration;

use anyhow::{bail, ensure, Context, Result};
use serde::Deserialize;

pub use crate::util::validate::UPDATE_URL;

/// Página aberta pelo aviso de versão nova (URL fixa).
pub const RELEASES_PAGE: &str = "https://github.com/pedrobarbosa9/ytmusic-rs/releases/latest";
/// Versão deste executável.
pub const CURRENT: &str = env!("CARGO_PKG_VERSION");
/// Checagem passiva: no máximo uma vez a cada 24 h (carimbo `update_checked_at`).
pub const PASSIVE_INTERVAL_SECS: u64 = 24 * 3600;
const MAX_BODY: usize = 512 * 1024;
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
    pub size: u64,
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
        Some(Asset { name: name.to_owned(), url: url.to_owned(), size: self.size, sha256: self.digest.as_deref().and_then(parse_digest) })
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

/// Lê a resposta da API (rascunho/pré-lançamento = sem atualização).
pub fn parse_release(json: &[u8]) -> Result<Option<Release>> {
    let raw: RawRelease = serde_json::from_slice(json).context("resposta do GitHub inválida")?;
    if raw.draft || raw.prerelease {
        return Ok(None);
    }
    let tag = raw.tag_name.trim();
    ensure!(
        !tag.is_empty() && tag.len() <= 32 && tag.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-'),
        "tag de release inválida"
    );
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

/// Consulta a release mais recente.
pub async fn latest(http: &reqwest::Client) -> Result<Option<Release>> {
    ensure!(crate::util::validate::is_allowed_update_url(UPDATE_URL), "endpoint fora da allowlist");
    let mut resp = http
        .get(UPDATE_URL)
        .header(reqwest::header::USER_AGENT, format!("ytmusic-rs/{CURRENT}"))
        .header(reqwest::header::ACCEPT, "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28")
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .map_err(|e| e.without_url())
        .context("sem resposta do GitHub")?;
    let status = resp.status();
    if status == reqwest::StatusCode::NOT_FOUND {
        return Ok(None); // nenhuma release publicada
    }
    if !status.is_success() {
        bail!("GitHub respondeu HTTP {}", status.as_u16());
    }
    let mut body = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| e.without_url())? {
        ensure!(body.len() + chunk.len() <= MAX_BODY, "resposta do GitHub grande demais");
        body.extend_from_slice(&chunk);
    }
    parse_release(&body)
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
        assert_eq!((p.zip.name.as_str(), p.zip.size, p.zip.sha256.as_deref()), ("ytmusic-rs-v1.4.0-windows-x64.zip", 74_935_123, Some(hex)));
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

    #[test]
    #[ignore = "rede: consulta a API do GitHub"]
    fn live_update_check() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let http = crate::api::build_http_client().unwrap();
        let r = rt.block_on(latest(&http)).unwrap();
        println!("release mais recente: {r:?} (este exe: {CURRENT})");
        assert!(r.is_some());
    }
}
