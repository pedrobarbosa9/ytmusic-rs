use std::path::PathBuf;

const APP_DIR: &str = "ytmusic-rs";

fn ensure(dir: PathBuf) -> PathBuf {
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// `YTMUSIC_DATA_DIR` = uma pasta só para tudo (modo portátil / testes isolados).
fn data_override(sub: &str) -> Option<PathBuf> {
    #[cfg(test)]
    if let Some(dir) = isolated::current() {
        return Some(dir.join(sub));
    }
    std::env::var_os("YTMUSIC_DATA_DIR").filter(|v| !v.is_empty()).map(|v| PathBuf::from(v).join(sub))
}

/// Configuração persistente (sessão e token do Nightbot criptografados, temas,
/// arquivos do OBS). v1.5: criada **já** com a ACL só do usuário
/// (`secure_store::create_private_dir`) por qualquer processo que chegue
/// primeiro — app, `--login`, importação de cookies, testes —, nunca com a
/// herdada de `%APPDATA%`.
pub fn config_dir() -> PathBuf {
    let dir = data_override("config").unwrap_or_else(|| dirs::config_dir().unwrap_or_else(std::env::temp_dir).join(APP_DIR));
    if !dir.is_dir() {
        if let Err(e) = crate::auth::secure_store::create_private_dir(&dir) {
            tracing::warn!("pasta de configuração privada: {}", crate::util::redact::error(&e));
            let _ = std::fs::create_dir_all(&dir);
        }
    }
    dir
}

/// Cache descartável (URLs resolvidas, log).
pub fn cache_dir() -> PathBuf {
    ensure(data_override("cache").unwrap_or_else(|| dirs::cache_dir().unwrap_or_else(std::env::temp_dir).join(APP_DIR)))
}

/// Arquivos temporários de streaming de áudio (apagados ao trocar de faixa).
pub fn audio_tmp_dir() -> PathBuf {
    ensure(cache_dir().join("audio"))
}

/// Faixas baixadas para o modo offline (indexadas no SQLite; nunca limpas sozinhas).
pub fn offline_dir() -> PathBuf {
    ensure(cache_dir().join("offline"))
}

/// Remove sobras de execuções anteriores.
pub fn clean_audio_tmp() {
    if let Ok(rd) = std::fs::read_dir(audio_tmp_dir()) {
        for e in rd.flatten() {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// Testes com o app inteiro: cada um com a própria pasta. Antes dividiam uma só por
/// processo, e as preferências gravadas por um apareciam no outro (falha intermitente
/// vista em `v20_channels_preview_cancel_and_palette`).
#[cfg(test)]
pub mod isolated {
    use std::cell::RefCell;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Once;

    struct Dir(PathBuf);

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    thread_local!(static DIR: RefCell<Option<Dir>> = const { RefCell::new(None) });

    /// Pasta do teste desta thread, apagada quando ela termina. As threads que o app
    /// cria caem na pasta do processo: nunca na do usuário.
    pub fn this_test() -> PathBuf {
        static ENV: Once = Once::new();
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let root = std::env::temp_dir().join(format!("ytm-layout-{}", std::process::id()));
        ENV.call_once(|| std::env::set_var("YTMUSIC_DATA_DIR", root.join("processo")));
        DIR.with(|d| {
            let mut d = d.borrow_mut();
            d.get_or_insert_with(|| Dir(root.join(NEXT.fetch_add(1, Ordering::Relaxed).to_string()))).0.clone()
        })
    }

    pub(super) fn current() -> Option<PathBuf> {
        DIR.try_with(|d| d.borrow().as_ref().map(|d| d.0.clone())).ok().flatten()
    }
}
