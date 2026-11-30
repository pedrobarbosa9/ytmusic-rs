//! Verificador passivo de atualização do ytmusic-rs (v1.3).
//!
//! Um único `GET` em [`UPDATE_URL`] (a release mais recente do próprio
//! repositório), só depois de conferir a allowlist exata
//! (`util::validate::is_allowed_update_url`). Sem cookies nem dados do usuário:
//! só o `User-Agent` `ytmusic-rs/<versão>` que a API do GitHub exige. A API não
//! redireciona; um 3xx é recusado pela política do cliente e vira erro. O corpo é
//! lido com teto de tamanho e só `tag_name`/`draft`/`prerelease` são usados.
//! O app nunca baixa nem executa nada: o aviso só abre a página de releases.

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

/// Release publicada no GitHub.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    /// Tag como publicada (`v1.3.1`), já validada.
    pub tag: String,
    pub version: (u64, u64, u64),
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
    Ok(Some(Release { tag: tag.to_owned(), version }))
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
