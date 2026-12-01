use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

use super::secure_store;
use crate::cache::{paths, url_cache::now_unix};

/// Cookie de sessão. O `Debug` manual nunca imprime o valor.
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StoredCookie {
    pub name: String,
    pub value: String,
    pub domain: String,
    #[serde(default = "default_path")]
    pub path: String,
    #[serde(default)]
    pub secure: bool,
    #[serde(default)]
    pub http_only: bool,
    #[serde(default)]
    pub expires: Option<i64>,
}

impl std::fmt::Debug for StoredCookie {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StoredCookie")
            .field("name", &self.name)
            .field("domain", &self.domain)
            .field("value", &"[oculto]")
            .finish()
    }
}

impl Drop for StoredCookie {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        self.value.zeroize();
    }
}

fn default_path() -> String {
    "/".into()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum SessionSource {
    Webview,
    CookiesFile,
    Browser(String),
}

/// Sessão do Google (cookies de music.youtube.com). Persistida só via DPAPI.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Session {
    pub cookies: Vec<StoredCookie>,
    pub created_at: u64,
    pub source: SessionSource,
}

const SAPISID_NAMES: &[&str] = &["SAPISID", "__Secure-3PAPISID"];
const SID_NAMES: &[&str] = &["SID", "__Secure-3PSID", "__Secure-1PSID"];

fn is_relevant_domain(domain: &str) -> bool {
    let d = domain.trim_start_matches('.');
    d == "youtube.com" || d.ends_with(".youtube.com") || d == "google.com" || d.ends_with(".google.com")
}

fn is_youtube_domain(domain: &str) -> bool {
    let d = domain.trim_start_matches('.');
    d == "youtube.com" || d.ends_with(".youtube.com")
}

impl Session {
    /// Valida e normaliza os cookies capturados (mantém só domínios Google/YouTube).
    pub fn new(cookies: Vec<StoredCookie>, source: SessionSource) -> Result<Self> {
        let cookies: Vec<StoredCookie> = cookies
            .into_iter()
            .filter(|c| is_relevant_domain(&c.domain) && !c.value.is_empty())
            .collect();
        let s = Self { cookies, created_at: now_unix(), source };
        if s.sapisid().is_none() || !s.youtube_cookies().any(|c| SID_NAMES.contains(&c.name.as_str())) {
            bail!("cookies de sessão do YouTube (SAPISID/SID) não encontrados — a conta está logada em music.youtube.com?");
        }
        Ok(s)
    }

    fn youtube_cookies(&self) -> impl Iterator<Item = &StoredCookie> {
        self.cookies.iter().filter(|c| is_youtube_domain(&c.domain))
    }

    /// Header `Cookie` para music.youtube.com (sem duplicar nomes).
    pub fn cookie_header(&self) -> String {
        let mut seen = std::collections::HashSet::new();
        let mut out = String::with_capacity(2048);
        // Cookies mais específicos (music.youtube.com) primeiro.
        let mut list: Vec<&StoredCookie> = self.youtube_cookies().collect();
        list.sort_by_key(|c| std::cmp::Reverse(c.domain.trim_start_matches('.').len()));
        for c in list {
            if seen.insert(c.name.as_str()) {
                if !out.is_empty() {
                    out.push_str("; ");
                }
                out.push_str(&c.name);
                out.push('=');
                out.push_str(&c.value);
            }
        }
        out
    }

    pub fn sapisid(&self) -> Option<&str> {
        SAPISID_NAMES
            .iter()
            .find_map(|n| self.youtube_cookies().find(|c| c.name == *n))
            .map(|c| c.value.as_str())
    }

    /// Exporta no formato Netscape `cookies.txt` (só em testes: nunca gravamos
    /// cookies em texto puro no disco).
    #[cfg(test)]
    pub fn to_netscape(&self) -> String {
        let mut out = String::from("# Netscape HTTP Cookie File\n");
        for c in &self.cookies {
            let domain = if c.domain.starts_with('.') { c.domain.clone() } else { format!(".{}", c.domain) };
            let prefix = if c.http_only { "#HttpOnly_" } else { "" };
            out.push_str(&format!(
                "{prefix}{domain}\tTRUE\t{}\t{}\t{}\t{}\t{}\n",
                c.path,
                if c.secure { "TRUE" } else { "FALSE" },
                c.expires.unwrap_or(0).max(0),
                c.name,
                c.value
            ));
        }
        out
    }

    pub fn parse_netscape(text: &str) -> Vec<StoredCookie> {
        let mut out = Vec::new();
        for line in text.lines() {
            let (http_only, line) = match line.strip_prefix("#HttpOnly_") {
                Some(rest) => (true, rest),
                None => (false, line),
            };
            if line.trim().is_empty() || line.starts_with('#') {
                continue;
            }
            let f: Vec<&str> = line.split('\t').collect();
            if f.len() < 7 {
                continue;
            }
            out.push(StoredCookie {
                domain: f[0].to_owned(),
                path: f[2].to_owned(),
                secure: f[3].eq_ignore_ascii_case("TRUE"),
                expires: f[4].parse().ok().filter(|e: &i64| *e > 0),
                name: f[5].to_owned(),
                value: f[6].trim_end_matches('\r').to_owned(),
                http_only,
            });
        }
        out
    }
}

const SESSION_FILE: &str = "session.dat";

fn session_path() -> PathBuf {
    paths::config_dir().join(SESSION_FILE)
}

/// Salva a sessão criptografada (DPAPI no Windows, vinculada ao usuário).
pub fn save(session: &Session) -> Result<()> {
    save_to(&session_path(), session)
}

/// v1.5: pasta criada/endurecida e temporário criado **já** com a ACL só do
/// usuário (`secure_store::write_private`): nada existe com a ACL herdada, nem
/// por um instante.
pub(crate) fn save_to(path: &Path, session: &Session) -> Result<()> {
    use zeroize::Zeroize;
    let mut json = serde_json::to_vec(session)?;
    let blob = secure_store::protect(&json);
    json.zeroize();
    let blob = blob?;
    secure_store::write_private(path, &blob).context("falha ao gravar a sessão")
}

/// Fluxo `--login` (v1.5): endurece o que versões antigas deixaram na pasta de
/// configuração (pasta, `session.dat`, `nightbot.dat`) **antes** de gravar a
/// sessão nova — o processo do `--login` não passa pelo início do app, onde o
/// `harden_stored_files` rodava, e antes deixava a pasta com a ACL herdada.
pub fn save_login(session: &Session) -> Result<()> {
    save_login_in(&paths::config_dir(), session)
}

pub(crate) fn save_login_in(dir: &Path, session: &Session) -> Result<()> {
    harden_in(dir);
    save_to(&dir.join(SESSION_FILE), session)
}

pub fn load() -> Option<Session> {
    let blob = std::fs::read(session_path()).ok()?;
    let mut json = match secure_store::unprotect(&blob) {
        Ok(j) => j,
        Err(e) => {
            tracing::warn!("sessão salva ilegível: {}", crate::util::redact::error(&e));
            return None;
        }
    };
    let session = serde_json::from_slice(&json).ok();
    zeroize::Zeroize::zeroize(&mut json);
    session
}

pub fn delete() {
    let _ = std::fs::remove_file(session_path());
}

/// Arquivos sensíveis gravados por versões anteriores à v1.0 (ACL herdada):
/// endurece a pasta de configuração, `session.dat` e `nightbot.dat` na abertura,
/// sem exigir novo login.
pub fn harden_stored_files() {
    harden_in(&paths::config_dir());
}

fn harden_in(dir: &Path) {
    // A pasta sempre (v1.5: mesmo sem segredo ainda; ela guarda os dois arquivos).
    if dir.is_dir() {
        secure_store::harden_existing(dir);
    }
    for p in [dir.join(SESSION_FILE), dir.join(crate::nightbot::token::FILE_NAME)] {
        if p.exists() {
            secure_store::harden_existing(&p);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(name: &str, domain: &str) -> StoredCookie {
        StoredCookie {
            name: name.into(),
            value: format!("v_{name}"),
            domain: domain.into(),
            path: "/".into(),
            secure: true,
            http_only: false,
            expires: None,
        }
    }

    /// v1.5: fluxo do `--login` numa pasta de configuração deixada por uma versão
    /// antiga (pasta, `session.dat` e `nightbot.dat` com a ACL herdada): tudo sai
    /// só do usuário + SYSTEM sem reabrir o app, e a sessão nova é legível.
    #[test]
    #[cfg(windows)]
    fn login_flow_leaves_owner_only_acl() {
        use crate::auth::secure_store::is_owner_only;
        let base = std::env::temp_dir().join(format!("ytm-login-acl-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let dir = base.join("ytmusic-rs");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(SESSION_FILE), b"antigo").unwrap();
        std::fs::write(dir.join(crate::nightbot::token::FILE_NAME), b"antigo").unwrap();
        assert!(!is_owner_only(&dir).unwrap() && !is_owner_only(&dir.join(SESSION_FILE)).unwrap(), "herdadas do %TEMP%");

        let s = Session::new(vec![c("SAPISID", ".youtube.com"), c("SID", ".youtube.com")], SessionSource::Webview).unwrap();
        save_login_in(&dir, &s).unwrap();
        for p in [dir.clone(), dir.join(SESSION_FILE), dir.join(crate::nightbot::token::FILE_NAME)] {
            assert!(is_owner_only(&p).unwrap(), "{} restrito logo no --login", p.display());
        }
        let blob = std::fs::read(dir.join(SESSION_FILE)).unwrap();
        assert!(!String::from_utf8_lossy(&blob).contains("SAPISID"), "DPAPI, nunca texto puro");
        let json = secure_store::unprotect(&blob).unwrap();
        let back: Session = serde_json::from_slice(&json).unwrap();
        assert_eq!(back.cookies.len(), 2);

        // Pasta que ainda não existe: nasce restrita junto com o arquivo.
        let fresh = base.join("nova").join("ytmusic-rs");
        save_login_in(&fresh, &s).unwrap();
        assert!(is_owner_only(&fresh).unwrap() && is_owner_only(&fresh.join(SESSION_FILE)).unwrap());
        assert!(!fresh.join("session.tmp").exists(), "sem sobra do temporário");
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn validates_and_builds_header() {
        let s = Session::new(
            vec![c("SAPISID", ".youtube.com"), c("SID", ".youtube.com"), c("SAPISID", ".google.com"), c("X", ".example.com")],
            SessionSource::Webview,
        )
        .unwrap();
        assert_eq!(s.sapisid(), Some("v_SAPISID"));
        assert_eq!(s.cookies.len(), 3);
        let h = s.cookie_header();
        assert!(h.contains("SAPISID=v_SAPISID") && h.contains("SID=v_SID"));
        assert!(Session::new(vec![c("SID", ".youtube.com")], SessionSource::Webview).is_err());
    }

    #[test]
    fn debug_never_prints_values() {
        let s = Session::new(vec![c("SAPISID", ".youtube.com"), c("SID", ".youtube.com")], SessionSource::Webview).unwrap();
        let dbg = format!("{s:?}");
        assert!(!dbg.contains("v_SAPISID") && !dbg.contains("v_SID"), "{dbg}");
        assert!(dbg.contains("[oculto]"));
    }

    #[test]
    fn netscape_roundtrip() {
        let s = Session::new(vec![c("SAPISID", ".youtube.com"), c("SID", ".youtube.com")], SessionSource::CookiesFile)
            .unwrap();
        let parsed = Session::parse_netscape(&s.to_netscape());
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].name, "SAPISID");
        assert_eq!(parsed[0].value, "v_SAPISID");
    }
}
