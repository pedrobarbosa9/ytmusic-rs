use std::path::PathBuf;

const APP_DIR: &str = "ytmusic-rs";

fn ensure(dir: PathBuf) -> PathBuf {
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// `YTMUSIC_DATA_DIR` = uma pasta só para tudo (modo portátil / testes isolados).
fn data_override(sub: &str) -> Option<PathBuf> {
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
