//! Credenciais do Nightbot em disco: `%APPDATA%\ytmusic-rs\nightbot.dat`,
//! JSON cifrado com DPAPI (entropia própria, diferente da sessão do Google),
//! pasta e arquivo com ACL só do usuário + SYSTEM, gravação atômica
//! (`.tmp` com ACL → rename). Em memória os segredos são zerados no `Drop`.

use std::path::PathBuf;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use zeroize::Zeroize;

use crate::auth::secure_store;
use crate::cache::{paths, url_cache::now_unix};

pub const FILE_NAME: &str = "nightbot.dat";

/// App do usuário + tokens. O `client_secret` só existe aqui (nunca no SQLite).
#[derive(Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct NightbotAuth {
    pub client_id: String,
    pub client_secret: String,
    pub redirect_uri: String,
    pub access_token: String,
    pub refresh_token: String,
    /// Unix (s) em que o access token expira.
    pub expires_at: u64,
    /// Nome de exibição da conta conectada (`/1/me`).
    pub user: String,
}

impl std::fmt::Debug for NightbotAuth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NightbotAuth")
            .field("client_id", &self.client_id)
            .field("user", &self.user)
            .field("expires_at", &self.expires_at)
            .finish_non_exhaustive()
    }
}

impl Drop for NightbotAuth {
    fn drop(&mut self) {
        self.client_secret.zeroize();
        self.access_token.zeroize();
        self.refresh_token.zeroize();
    }
}

/// Renova quando falta menos de 1 dia (o access token dura 30 dias).
const REFRESH_MARGIN: u64 = 24 * 3600;

impl NightbotAuth {
    pub fn needs_refresh(&self) -> bool {
        self.expires_at <= now_unix() + REFRESH_MARGIN
    }

    pub fn creds(&self) -> super::api::ClientCreds<'_> {
        super::api::ClientCreds {
            client_id: &self.client_id,
            client_secret: &self.client_secret,
            redirect_uri: &self.redirect_uri,
        }
    }

    /// Aplica tokens novos (troca de código ou renovação).
    pub fn apply(&mut self, t: &super::api::TokenSet) {
        self.access_token.zeroize();
        self.access_token = t.access_token.clone();
        if !t.refresh_token.is_empty() {
            self.refresh_token.zeroize();
            self.refresh_token = t.refresh_token.clone();
        }
        // Sem `expires_in`: assume 30 dias (documentação).
        let ttl = if t.expires_in == 0 { 30 * 24 * 3600 } else { t.expires_in.min(90 * 24 * 3600) };
        self.expires_at = now_unix() + ttl;
    }
}

fn path() -> PathBuf {
    paths::config_dir().join(FILE_NAME)
}

pub fn save(auth: &NightbotAuth) -> Result<()> {
    save_to(&path(), auth)
}

pub fn load() -> Option<NightbotAuth> {
    load_from(&path())
}

pub fn delete() {
    let _ = std::fs::remove_file(path());
}

pub(crate) fn save_to(path: &std::path::Path, auth: &NightbotAuth) -> Result<()> {
    let mut json = serde_json::to_vec(auth)?;
    let blob = secure_store::protect_with(&json, secure_store::NIGHTBOT_ENTROPY);
    json.zeroize();
    let blob = blob?;
    if let Some(dir) = path.parent() {
        secure_store::restrict_permissions(dir);
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, blob).context("falha ao gravar o token do Nightbot")?;
    secure_store::restrict_permissions(&tmp);
    std::fs::rename(&tmp, path).context("falha ao gravar o token do Nightbot")?;
    Ok(())
}

pub(crate) fn load_from(path: &std::path::Path) -> Option<NightbotAuth> {
    let blob = std::fs::read(path).ok()?;
    let mut json = match secure_store::unprotect_with(&blob, secure_store::NIGHTBOT_ENTROPY) {
        Ok(j) => j,
        Err(e) => {
            tracing::warn!("token do Nightbot ilegível: {}", crate::util::redact::error(&e));
            return None;
        }
    };
    let auth = serde_json::from_slice::<NightbotAuth>(&json).ok().filter(|a| !a.access_token.is_empty());
    json.zeroize();
    auth
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dpapi_file_roundtrip_without_plaintext() {
        let dir = std::env::temp_dir().join(format!("ytm-nb-token-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join(FILE_NAME);
        let auth = NightbotAuth {
            client_id: "cid".into(),
            client_secret: "SEGREDO-DO-APP".into(),
            redirect_uri: "http://localhost:53682/callback".into(),
            access_token: "TOKEN-DE-ACESSO".into(),
            refresh_token: "TOKEN-DE-RENOVACAO".into(),
            expires_at: now_unix() + 1000,
            user: "Canal".into(),
        };
        save_to(&file, &auth).unwrap();
        let raw = std::fs::read(&file).unwrap();
        for secret in ["SEGREDO-DO-APP", "TOKEN-DE-ACESSO", "TOKEN-DE-RENOVACAO"] {
            assert!(!raw.windows(secret.len()).any(|w| w == secret.as_bytes()), "{secret} em texto no disco");
        }
        assert_eq!(load_from(&file), Some(auth.clone()));
        #[cfg(windows)]
        assert!(secure_store::is_owner_only(&file).unwrap(), "ACL só do usuário");
        assert!(!dir.join("nightbot.tmp").exists());
        let dbg = format!("{auth:?}");
        assert!(!dbg.contains("SEGREDO") && !dbg.contains("TOKEN"), "{dbg}");
        assert!(auth.needs_refresh(), "expira em < 1 dia");
        std::fs::write(&file, b"lixo").unwrap();
        assert_eq!(load_from(&file), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
