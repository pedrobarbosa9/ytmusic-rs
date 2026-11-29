use std::path::PathBuf;

const APP_DIR: &str = "ytmusic-rs";

fn ensure(dir: PathBuf) -> PathBuf {
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// Configuração persistente (sessão criptografada, preferências).
pub fn config_dir() -> PathBuf {
    ensure(dirs::config_dir().unwrap_or_else(std::env::temp_dir).join(APP_DIR))
}

/// Cache descartável (URLs resolvidas, log).
pub fn cache_dir() -> PathBuf {
    ensure(dirs::cache_dir().unwrap_or_else(std::env::temp_dir).join(APP_DIR))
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
