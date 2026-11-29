//! Opção secundária de login: importar a sessão de um `cookies.txt` ou do
//! navegador instalado.
//!
//! - Firefox: leitura nativa do `cookies.sqlite` direto para um banco em memória
//!   (nenhuma cópia em disco), filtrando só domínios Google/YouTube.
//! - Navegadores Chromium: `yt-dlp --cookies-from-browser`. O yt-dlp só sabe
//!   gravar o cookie jar em arquivo; ele é criado numa pasta privada do app,
//!   lido, sobrescrito com zeros e apagado em seguida.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use zeroize::Zeroize;

use super::session::{Session, SessionSource, StoredCookie};

pub const BROWSERS: &[&str] = &["firefox", "chrome", "edge", "brave", "opera", "vivaldi", "chromium"];

pub fn from_cookies_file(path: &Path) -> Result<Session> {
    let meta = std::fs::metadata(path).with_context(|| format!("não foi possível ler {}", path.display()))?;
    anyhow::ensure!(meta.len() <= 4 * 1024 * 1024, "arquivo grande demais para um cookies.txt");
    let mut text = std::fs::read_to_string(path).with_context(|| format!("não foi possível ler {}", path.display()))?;
    let cookies = Session::parse_netscape(&text);
    text.zeroize();
    if cookies.is_empty() {
        bail!("nenhum cookie no formato Netscape encontrado no arquivo");
    }
    Session::new(cookies, SessionSource::CookiesFile)
}

pub async fn from_browser(ytdlp: Option<&Path>, browser: &str) -> Result<Session> {
    anyhow::ensure!(BROWSERS.contains(&browser), "navegador não suportado");
    if browser == "firefox" {
        return tokio::task::spawn_blocking(firefox_session).await?;
    }
    let ytdlp = ytdlp.context("yt-dlp não encontrado (necessário para navegadores Chromium)")?;
    via_ytdlp(ytdlp, browser).await
}

// ---------------------------------------------------------------------------
// Firefox (nativo)
// ---------------------------------------------------------------------------

fn firefox_profiles_dir() -> Option<PathBuf> {
    if cfg!(windows) {
        dirs::config_dir().map(|d| d.join("Mozilla").join("Firefox").join("Profiles"))
    } else if cfg!(target_os = "macos") {
        dirs::config_dir().map(|d| d.join("Firefox").join("Profiles"))
    } else {
        dirs::home_dir().map(|d| d.join(".mozilla").join("firefox"))
    }
}

/// Perfil cujo `cookies.sqlite` foi modificado mais recentemente.
fn newest_firefox_cookie_db() -> Result<PathBuf> {
    let dir = firefox_profiles_dir().context("pasta de perfis do Firefox não encontrada")?;
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    for entry in std::fs::read_dir(&dir).with_context(|| format!("Firefox não encontrado em {}", dir.display()))? {
        let db = entry?.path().join("cookies.sqlite");
        if let Ok(m) = std::fs::metadata(&db).and_then(|m| m.modified()) {
            if best.as_ref().is_none_or(|(t, _)| m > *t) {
                best = Some((m, db));
            }
        }
    }
    best.map(|(_, p)| p).context("nenhum perfil do Firefox com cookies")
}

fn firefox_session() -> Result<Session> {
    let db = newest_firefox_cookie_db()?;
    // O Firefox mantém o arquivo travado: lemos os bytes e abrimos em memória.
    let mut bytes = std::fs::read(&db).context("não foi possível ler os cookies do Firefox")?;
    let result = cookies_from_sqlite_bytes(&bytes);
    bytes.zeroize();
    Session::new(result?, SessionSource::Browser("firefox".into()))
}

fn cookies_from_sqlite_bytes(bytes: &[u8]) -> Result<Vec<StoredCookie>> {
    let mut conn = rusqlite::Connection::open_in_memory()?;
    conn.deserialize_read_exact(rusqlite::MAIN_DB, bytes, bytes.len(), true)?;
    let mut stmt = conn.prepare(
        "SELECT name, value, host, path, isSecure, isHttpOnly, expiry FROM moz_cookies
         WHERE host LIKE '%youtube.com' OR host LIKE '%google.com'",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(StoredCookie {
            name: r.get(0)?,
            value: r.get(1)?,
            domain: r.get(2)?,
            path: r.get(3)?,
            secure: r.get::<_, i64>(4)? != 0,
            http_only: r.get::<_, i64>(5)? != 0,
            expires: r.get::<_, Option<i64>>(6)?,
        })
    })?;
    Ok(rows.collect::<std::result::Result<_, _>>()?)
}

// ---------------------------------------------------------------------------
// Chromium via yt-dlp
// ---------------------------------------------------------------------------

async fn via_ytdlp(ytdlp: &Path, browser: &str) -> Result<Session> {
    let dir = crate::cache::paths::cache_dir().join("import");
    std::fs::create_dir_all(&dir)?;
    // O cookie jar fica em texto por alguns segundos: pasta só do usuário atual.
    super::secure_store::restrict_permissions(&dir);
    let tmp = dir.join(format!("jar-{}.txt", std::process::id()));
    let mut cmd = tokio::process::Command::new(ytdlp);
    cmd.args(["--ignore-config", "--cookies-from-browser", browser, "--cookies"])
        .arg(&tmp)
        .args(["--skip-download", "--no-warnings", "--quiet", "--no-playlist"])
        // Qualquer URL do YouTube serve: só precisamos que o yt-dlp grave o cookie jar.
        .arg("https://music.youtube.com/watch?v=jNQXAC9IVRw")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(crate::audio::resolver::CREATE_NO_WINDOW);

    let out = tokio::time::timeout(Duration::from_secs(90), cmd.output()).await;
    let result = (|| {
        let out = out.context("tempo esgotado lendo cookies do navegador")??;
        if !tmp.exists() {
            let err = String::from_utf8_lossy(&out.stderr);
            let line = err.lines().rev().find(|l| l.contains("ERROR")).unwrap_or("erro desconhecido");
            bail!(
                "yt-dlp não conseguiu ler os cookies do {browser}: {}",
                crate::util::redact::redact(line.trim())
            );
        }
        let mut text = std::fs::read_to_string(&tmp)?;
        let cookies = Session::parse_netscape(&text);
        text.zeroize();
        Session::new(cookies, SessionSource::Browser(browser.to_owned()))
    })();
    shred(&tmp);
    result
}

/// Sobrescreve com zeros e apaga (o jar tem cookies de todos os sites).
/// Cookie jar que sobrou de uma importação interrompida (app morto no meio):
/// sobrescrito e apagado na próxima abertura.
pub fn sweep_stale_jars() {
    let dir = crate::cache::paths::cache_dir().join("import");
    if let Ok(rd) = std::fs::read_dir(&dir) {
        for e in rd.flatten() {
            if e.path().is_file() {
                shred(&e.path());
            }
        }
    }
}

fn shred(path: &Path) {
    if let Ok(len) = std::fs::metadata(path).map(|m| m.len()) {
        let _ = std::fs::write(path, vec![0u8; len as usize]);
    }
    let _ = std::fs::remove_file(path);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_firefox_schema_from_memory() {
        // Banco no formato do Firefox, serializado em bytes como o arquivo real.
        let mut conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE moz_cookies(id INTEGER PRIMARY KEY, name TEXT, value TEXT, host TEXT, path TEXT,
                 expiry INTEGER, isSecure INTEGER, isHttpOnly INTEGER);
             INSERT INTO moz_cookies(name,value,host,path,expiry,isSecure,isHttpOnly) VALUES
                 ('SAPISID','s1','.youtube.com','/',9999999999,1,0),
                 ('SID','s2','.youtube.com','/',9999999999,1,1),
                 ('other','x','.example.com','/',0,0,0);",
        )
        .unwrap();
        let bytes = conn.serialize(rusqlite::MAIN_DB).unwrap();
        let cookies = cookies_from_sqlite_bytes(&bytes).unwrap();
        assert_eq!(cookies.len(), 2, "só domínios Google/YouTube");
        assert!(Session::new(cookies, SessionSource::Browser("firefox".into())).is_ok());
    }

    #[test]
    fn shred_removes_file() {
        let p = std::env::temp_dir().join(format!("ytm-shred-{}.txt", std::process::id()));
        std::fs::write(&p, b"SAPISID=segredo").unwrap();
        shred(&p);
        assert!(!p.exists());
    }

    #[test]
    fn rejects_unknown_browser() {
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        assert!(rt.block_on(from_browser(None, "../../etc")).is_err());
    }
}
