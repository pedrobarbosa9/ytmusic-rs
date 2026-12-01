//! Opção secundária de login: importar a sessão de um `cookies.txt` ou do
//! navegador instalado.
//!
//! - Firefox: leitura nativa do `cookies.sqlite`. Com o Firefox aberto o banco
//!   está em modo WAL (os cookies recentes ficam no `cookies.sqlite-wal`) e
//!   travado; abrir só os bytes do arquivo principal em memória dava "unable to
//!   open database file" (código 14). Agora `.sqlite` e `-wal` são copiados com
//!   leitura compartilhada (`FILE_SHARE_READ | WRITE | DELETE`) para a pasta
//!   privada do app (ACL só do usuário), a cópia é aberta, só os cookies
//!   Google/YouTube são lidos e os arquivos são sobrescritos com zeros e apagados.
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
    let dir = crate::cache::paths::cache_dir().join("import");
    let cookies = cookies_from_firefox_db(&db, &dir)?;
    Session::new(cookies, SessionSource::Browser("firefox".into()))
}

/// Abre um arquivo para leitura sem bloquear quem já o tem aberto (o Firefox
/// mantém `cookies.sqlite` e `-wal` abertos para escrita).
fn open_shared(path: &Path) -> std::io::Result<std::fs::File> {
    let mut o = std::fs::OpenOptions::new();
    o.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ: u32 = 0x1;
        const FILE_SHARE_WRITE: u32 = 0x2;
        const FILE_SHARE_DELETE: u32 = 0x4;
        o.share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE);
    }
    o.open(path)
}

/// Copia `src` para `dst` (criado só para o usuário atual) sem travar `src`.
fn copy_shared(src: &Path, dst: &Path) -> std::io::Result<u64> {
    let mut from = open_shared(src)?;
    // v1.5: a cópia (cookies em texto) já nasce com a ACL só do usuário.
    let mut to = super::secure_store::create_private_file(dst)?;
    std::io::copy(&mut from, &mut to)
}

/// Cookies Google/YouTube de um `cookies.sqlite` do Firefox, mesmo aberto e em WAL.
/// `work`: pasta privada onde a cópia vive por alguns milissegundos.
fn cookies_from_firefox_db(db: &Path, work: &Path) -> Result<Vec<StoredCookie>> {
    super::secure_store::create_private_dir(work)?;
    let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(0);
    let copy = work.join(format!("ff-{}-{nonce}.sqlite", std::process::id()));
    let side = |suffix: &str| {
        let mut p = copy.clone().into_os_string();
        p.push(suffix);
        PathBuf::from(p)
    };
    let (wal, shm, journal) = (side("-wal"), side("-shm"), side("-journal"));
    let result = (|| {
        copy_shared(db, &copy).context("não foi possível ler os cookies do Firefox")?;
        // O `-wal` tem as gravações ainda não consolidadas (ex.: o login recente).
        // O `-shm` não é copiado: é só um índice, o SQLite o recria a partir do WAL.
        let mut src_wal = db.as_os_str().to_owned();
        src_wal.push("-wal");
        match copy_shared(Path::new(&src_wal), &wal) {
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(anyhow::Error::new(e).context("não foi possível ler o cookies.sqlite-wal do Firefox")),
        }
        // Leitura e escrita só na cópia privada: necessárias para o SQLite aplicar o WAL.
        let conn = rusqlite::Connection::open_with_flags(
            &copy,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .context("não foi possível abrir a cópia dos cookies do Firefox")?;
        conn.busy_timeout(Duration::from_secs(2))?;
        let cookies = read_moz_cookies(&conn)?;
        conn.close().map_err(|(_, e)| e)?;
        Ok(cookies)
    })();
    for f in [&copy, &wal, &shm, &journal] {
        shred(f);
    }
    result
}

fn read_moz_cookies(conn: &rusqlite::Connection) -> Result<Vec<StoredCookie>> {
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
    // O cookie jar fica em texto por alguns segundos: pasta só do usuário atual
    // desde a criação (v1.5), para o arquivo do yt-dlp já herdar a ACL restrita.
    super::secure_store::create_private_dir(&dir)?;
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

    const SCHEMA: &str = "CREATE TABLE moz_cookies(id INTEGER PRIMARY KEY, name TEXT, value TEXT, host TEXT, path TEXT,
             expiry INTEGER, isSecure INTEGER, isHttpOnly INTEGER);";

    fn work_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ytm-ff-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn reads_firefox_schema() {
        let dir = work_dir("plain");
        let db = dir.join("cookies.sqlite");
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute_batch(SCHEMA).unwrap();
        conn.execute_batch(
            "INSERT INTO moz_cookies(name,value,host,path,expiry,isSecure,isHttpOnly) VALUES
                 ('SAPISID','s1','.youtube.com','/',9999999999,1,0),
                 ('SID','s2','.youtube.com','/',9999999999,1,1),
                 ('other','x','.example.com','/',0,0,0);",
        )
        .unwrap();
        drop(conn);
        let cookies = cookies_from_firefox_db(&db, &dir.join("work")).unwrap();
        assert_eq!(cookies.len(), 2, "só domínios Google/YouTube");
        assert!(Session::new(cookies, SessionSource::Browser("firefox".into())).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Firefox aberto: banco em WAL com os cookies só no `-wal` (sem checkpoint) e outra
    /// conexão segurando a trava exclusiva e uma transação aberta, como o Firefox faz.
    #[test]
    fn reads_locked_firefox_db_in_wal_mode() {
        let dir = work_dir("locked");
        let db = dir.join("cookies.sqlite");
        let firefox = rusqlite::Connection::open(&db).unwrap();
        firefox
            .execute_batch(&format!(
                "PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0; {SCHEMA}
                 INSERT INTO moz_cookies(name,value,host,path,expiry,isSecure,isHttpOnly) VALUES
                     ('__Secure-3PSID','v1','.youtube.com','/',9999999999,1,1),
                     ('SAPISID','v2','.google.com','/',9999999999,1,0),
                     ('other','x','.example.com','/',0,0,0);
                 PRAGMA locking_mode=EXCLUSIVE; BEGIN; SELECT count(*) FROM moz_cookies;"
            ))
            .unwrap();
        let wal = dir.join("cookies.sqlite-wal");
        assert!(std::fs::metadata(&wal).unwrap().len() > 0, "cookies só no -wal");
        // O jeito antigo (bytes do arquivo principal em memória) falha com o banco em WAL.
        let bytes = std::fs::read(&db).unwrap();
        let mut mem = rusqlite::Connection::open_in_memory().unwrap();
        let old = mem
            .deserialize_read_exact(rusqlite::MAIN_DB, &bytes[..], bytes.len(), true)
            .map_err(anyhow::Error::from)
            .and_then(|_| read_moz_cookies(&mem));
        println!("jeito antigo (bytes em memória): {:?}", old.as_ref().map(Vec::len).map_err(|e| e.to_string()));
        assert!(old.map_or(true, |c| c.is_empty()), "o jeito antigo não enxerga os cookies do WAL");

        let work = dir.join("work");
        let cookies = cookies_from_firefox_db(&db, &work).expect("lê com o Firefox aberto");
        let names: Vec<&str> = cookies.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names.len(), 2, "{names:?}");
        assert!(names.contains(&"__Secure-3PSID") && names.contains(&"SAPISID"));
        // Nada fica na pasta de trabalho; o banco do "Firefox" segue intacto e travado.
        assert_eq!(std::fs::read_dir(&work).unwrap().count(), 0, "cópias apagadas");
        assert_eq!(firefox.query_row("SELECT count(*) FROM moz_cookies", [], |r| r.get::<_, i64>(0)).unwrap(), 3);
        drop(firefox);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Firefox real desta máquina (pode estar aberto): só contagens no stdout.
    /// `cargo test live_firefox_import -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_firefox_import() {
        let db = newest_firefox_cookie_db().expect("perfil do Firefox");
        let mut wal = db.as_os_str().to_owned();
        wal.push("-wal");
        let wal_len = std::fs::metadata(&wal).map(|m| m.len()).unwrap_or(0);
        let dir = work_dir("live");
        let cookies = cookies_from_firefox_db(&db, &dir).expect("importação com o Firefox aberto");
        println!("cookies Google/YouTube: {} (wal com {wal_len} bytes)", cookies.len());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0, "cópias apagadas");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_firefox_db_is_a_clear_error() {
        let dir = work_dir("missing");
        let e = cookies_from_firefox_db(&dir.join("nao-existe.sqlite"), &dir.join("work")).unwrap_err();
        assert!(e.to_string().contains("cookies do Firefox"), "{e}");
        assert_eq!(std::fs::read_dir(dir.join("work")).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(&dir);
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
