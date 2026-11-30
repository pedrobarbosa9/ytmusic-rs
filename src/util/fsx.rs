//! Escrita atômica para arquivos lidos por outros programas (OBS): o leitor
//! nunca vê meio arquivo, e nada é escrito através de um link simbólico.
//!
//! O temporário é criado com `create_new` (falha se já existir — inclusive um
//! link plantado com o mesmo nome) na mesma pasta do destino e trocado por
//! `rename` (MoveFileEx com substituição). Se o destino é um link simbólico ou
//! uma pasta, a escrita é recusada. Se o leitor segura o arquivo e o `rename`
//! falha, grava direto no destino (que já foi conferido como arquivo comum).

use std::fs::OpenOptions;
use std::io::{self, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

static SEQ: AtomicU64 = AtomicU64::new(0);

/// O destino é aceitável: não existe ou é um arquivo comum (não link/pasta).
fn plain_or_missing(path: &Path) -> io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() || !m.is_file() => {
            Err(io::Error::new(io::ErrorKind::InvalidInput, "destino é um link simbólico ou uma pasta"))
        }
        Ok(_) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    plain_or_missing(path)?;
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("arquivo");
    let tmp = path.with_file_name(format!(
        ".{name}.{}.{}.tmp",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let written = (|| {
        let mut f = OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        f.write_all(bytes)?;
        f.flush()
    })();
    if let Err(e) = written {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    if std::fs::rename(&tmp, path).is_ok() {
        return Ok(());
    }
    let _ = std::fs::remove_file(&tmp);
    // O leitor (OBS) segura o destino: escreve direto, depois de conferir de novo.
    plain_or_missing(path)?;
    std::fs::write(path, bytes)
}

/// Remove o arquivo se ele for comum (nunca segue/apaga o alvo de um link).
pub fn remove_plain(path: &Path) {
    if std::fs::symlink_metadata(path).is_ok_and(|m| m.is_file()) {
        let _ = std::fs::remove_file(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_write_replaces_and_leaves_no_temp() {
        let dir = std::env::temp_dir().join(format!("ytm-fsx-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("now_playing.json");
        write_atomic(&p, b"{\"a\":1}").unwrap();
        write_atomic(&p, b"{\"a\":2}").unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"{\"a\":2}");
        let leftovers: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().ends_with(".tmp")).collect();
        assert!(leftovers.is_empty(), "temporários apagados");
        // Pasta no lugar do arquivo: recusado, nada é criado dentro dela.
        let d = dir.join("pasta.json");
        std::fs::create_dir_all(&d).unwrap();
        assert!(write_atomic(&d, b"x").is_err());
        remove_plain(&d);
        assert!(d.is_dir(), "remove_plain não apaga pastas");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Link simbólico no lugar do arquivo (precisa do modo desenvolvedor ou
    /// de privilégio para criar o link; sem isso o teste só confere o resto).
    #[test]
    fn refuses_to_write_through_symlink() {
        let dir = std::env::temp_dir().join(format!("ytm-fsx-link-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("alvo.txt");
        std::fs::write(&target, b"original").unwrap();
        let link = dir.join("now_playing.json");
        #[cfg(windows)]
        let made = std::os::windows::fs::symlink_file(&target, &link).is_ok();
        #[cfg(not(windows))]
        let made = std::os::unix::fs::symlink(&target, &link).is_ok();
        if made {
            assert!(write_atomic(&link, b"ataque").is_err(), "recusa link simbólico");
            remove_plain(&link);
            assert!(std::fs::symlink_metadata(&link).is_ok(), "remove_plain não mexe no link");
            assert_eq!(std::fs::read(&target).unwrap(), b"original", "alvo intacto");
        } else {
            println!("sem permissão para criar link simbólico; parte do link pulada");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
