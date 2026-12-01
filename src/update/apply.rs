//! Aplicação da atualização no Windows (v1.4): troca de binários e reinício.
//!
//! O Windows deixa **renomear** um executável em uso, mas não sobrescrevê-lo.
//! Então, para cada arquivo do pacote ([`super::PACKAGE_FILES`]):
//!
//! 1. o novo é copiado para `<destino>.new` **na pasta da instalação** (mesmo
//!    volume: o `rename` seguinte é atômico) — nada do app atual muda ainda;
//! 2. `ytmusic-rs.exe` → `ytmusic-rs.exe.old` (idem `bin\yt-dlp.exe`,
//!    `bin\deno.exe`, docs) e `<destino>.new` → `<destino>`;
//! 3. qualquer falha desfaz o que já foi trocado (`.old` volta) e apaga os `.new`.
//!
//! Depois, [`restart`] abre o novo exe com `--after-update <pid>` (ele espera este
//! processo sair antes de pegar a instância única) e o app fecha; os `.old` saem
//! na inicialização seguinte ([`cleanup_old`]). `%APPDATA%\ytmusic-rs\` (sessão,
//! banco, downloads, temas) nunca é tocado. Nada segue link simbólico/junção:
//! destino e pastas são conferidos com `symlink_metadata`.

use std::fs::{self, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{bail, ensure, Context, Result};

use super::{AFTER_UPDATE_ARG, EXE_NAME, PACKAGE_FILES};

/// Arquivo comum (não link simbólico/junção, não pasta)?
fn is_plain_file(p: &Path) -> bool {
    fs::symlink_metadata(p).is_ok_and(|m| m.is_file() && !m.file_type().is_symlink())
}

/// `x.exe` → `x.exe.old` / `x.exe.new`.
fn sibling(p: &Path, suffix: &str) -> PathBuf {
    let mut s = p.as_os_str().to_owned();
    s.push(suffix);
    PathBuf::from(s)
}

fn remove_plain(p: &Path) {
    crate::util::fsx::remove_plain(p);
}

/// Pasta de um pacote portátil: tem `bin\` ou `THIRD_PARTY_NOTICES.txt` ao lado do exe.
pub fn is_packaged(dir: &Path) -> bool {
    fs::symlink_metadata(dir.join("bin")).is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink())
        || is_plain_file(&dir.join("THIRD_PARTY_NOTICES.txt"))
}

/// Pasta da instalação deste exe, ou o motivo (em pt-BR) de não atualizar sozinho.
pub fn install_dir() -> std::result::Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| format!("não foi possível localizar o executável: {e}"))?;
    let name = exe.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    if !name.eq_ignore_ascii_case(EXE_NAME) {
        return Err(format!("o executável foi renomeado para \"{name}\": atualize manualmente pela página da versão"));
    }
    let dir = exe.parent().map(Path::to_path_buf).ok_or("pasta do executável desconhecida")?;
    if !is_packaged(&dir) {
        return Err("esta cópia não é o pacote portátil (sem bin\\ nem THIRD_PARTY_NOTICES.txt ao lado do exe): baixe o .zip pela página da versão".into());
    }
    Ok(dir)
}

/// A pasta aceita escrita? (arquivo de teste `create_new` + remoção). Pastas
/// protegidas (`C:\Program Files\…` sem elevação) devolvem `PermissionDenied`.
pub fn check_writable(dir: &Path) -> io::Result<()> {
    let probe = dir.join(format!(".ytmusic-rs-update-{}.tmp", std::process::id()));
    remove_plain(&probe);
    let f = OpenOptions::new().write(true).create_new(true).open(&probe)?;
    drop(f);
    fs::remove_file(&probe)
}

/// Mensagem da UI para uma pasta sem permissão de escrita.
pub fn not_writable_message(dir: &Path, e: &io::Error) -> String {
    let why = if e.kind() == io::ErrorKind::PermissionDenied { "sem permissão de escrita".to_owned() } else { e.to_string() };
    format!(
        "A pasta de instalação não aceita a atualização ({why}): {}. Abra a pasta e extraia o .zip da página da versão manualmente, ou mova o app para uma pasta sua (ex.: Documentos).",
        dir.display()
    )
}

/// Cria `dir` (só dentro da instalação) ou confere que é uma pasta de verdade.
fn ensure_plain_dir(dir: &Path) -> Result<()> {
    match fs::symlink_metadata(dir) {
        Ok(m) if m.is_dir() && !m.file_type().is_symlink() => Ok(()),
        Ok(_) => bail!("{} não é uma pasta comum (link/junção recusado)", dir.display()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => fs::create_dir(dir).with_context(|| format!("criar {}", dir.display())),
        Err(e) => Err(e.into()),
    }
}

/// Cópia para um arquivo novo (`create_new`, nunca através de link) + `sync`.
fn copy_new(src: &Path, dst: &Path) -> Result<()> {
    let mut from = fs::File::open(src)?;
    let mut to = OpenOptions::new().write(true).create_new(true).open(dst)?;
    let n = io::copy(&mut from, &mut to)?;
    to.sync_all()?;
    ensure!(n == fs::metadata(src)?.len(), "cópia incompleta de {}", src.display());
    Ok(())
}

/// Troca os arquivos de `install` pelos de `staged` (relativos, com `/`). Em
/// erro, desfaz tudo e a instalação fica como estava.
pub fn apply(install: &Path, staged: &Path, files: &[String]) -> Result<()> {
    ensure!(files.iter().any(|f| f == EXE_NAME), "o pacote não tem o {EXE_NAME}");
    // 1) Cópias `.new` (o app atual continua intacto).
    let mut news: Vec<(PathBuf, PathBuf)> = Vec::new();
    let staged_copies = (|| -> Result<()> {
        for f in files {
            ensure!(PACKAGE_FILES.contains(&f.as_str()), "arquivo fora do pacote esperado: {f}");
            let src = staged.join(f);
            ensure!(is_plain_file(&src), "{f} não está no pacote extraído");
            let dst = install.join(f);
            if let Some(parent) = dst.parent().filter(|p| *p != install) {
                ensure_plain_dir(parent)?;
            }
            let new = sibling(&dst, ".new");
            remove_plain(&new);
            ensure!(fs::symlink_metadata(&new).is_err(), "{} já existe e não é um arquivo comum", new.display());
            news.push((dst, new.clone()));
            copy_new(&src, &new).with_context(|| format!("copiar {f} para a pasta da instalação"))?;
        }
        Ok(())
    })();
    if let Err(e) = staged_copies {
        for (_, n) in &news {
            remove_plain(n);
        }
        return Err(e);
    }
    // 2) Troca: atual → .old, .new → atual (o exe em uso pode ser renomeado).
    let mut done: Vec<(PathBuf, Option<PathBuf>)> = Vec::new();
    for (dst, new) in &news {
        let step = (|| -> Result<Option<PathBuf>> {
            let old = sibling(dst, ".old");
            let had = match fs::symlink_metadata(dst) {
                Ok(m) if m.is_file() && !m.file_type().is_symlink() => true,
                Ok(_) => bail!("{} não é um arquivo comum", dst.display()),
                Err(e) if e.kind() == io::ErrorKind::NotFound => false,
                Err(e) => return Err(e.into()),
            };
            if had {
                remove_plain(&old);
                fs::rename(dst, &old).with_context(|| format!("renomear {} para .old", dst.display()))?;
            }
            if let Err(e) = fs::rename(new, dst) {
                if had {
                    let _ = fs::rename(&old, dst);
                }
                return Err(e).with_context(|| format!("colocar o novo {}", dst.display()));
            }
            Ok(had.then_some(old))
        })();
        match step {
            Ok(old) => done.push((dst.clone(), old)),
            Err(e) => {
                rollback(&done);
                for (_, n) in &news {
                    remove_plain(n);
                }
                return Err(e);
            }
        }
    }
    Ok(())
}

/// Desfaz as trocas já feitas (ordem inversa): `.old` volta ao lugar.
fn rollback(done: &[(PathBuf, Option<PathBuf>)]) {
    for (dst, old) in done.iter().rev() {
        match old {
            Some(o) => {
                if let Err(e) = fs::rename(o, dst) {
                    tracing::warn!("desfazer atualização de {}: {e}", dst.display());
                }
            }
            None => remove_plain(dst),
        }
    }
}

/// Apaga sobras de uma atualização (`*.old` da troca anterior e `*.new` de uma
/// cópia interrompida). Só nomes do pacote, só arquivos comuns.
pub fn cleanup_old(install: &Path) {
    for f in PACKAGE_FILES {
        let p = install.join(f);
        for suffix in [".old", ".new"] {
            let s = sibling(&p, suffix);
            if is_plain_file(&s) {
                match fs::remove_file(&s) {
                    Ok(()) => tracing::info!("sobra da atualização removida: {f}{suffix}"),
                    Err(e) => tracing::warn!("não foi possível remover {f}{suffix}: {e}"),
                }
            }
        }
    }
}

/// Abre o novo `ytmusic-rs.exe` (caminho absoluto, argumentos em array) avisando
/// que ele deve esperar este processo sair.
pub fn restart(install: &Path) -> Result<()> {
    let exe = install.join(EXE_NAME);
    ensure!(exe.is_absolute() && is_plain_file(&exe), "novo executável não encontrado");
    std::process::Command::new(&exe)
        .arg(AFTER_UPDATE_ARG)
        .arg(std::process::id().to_string())
        .current_dir(install)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .context("abrir a nova versão")?;
    Ok(())
}

/// `--after-update <pid>`: espera o processo antigo sair (até `timeout`) para a
/// instância única não confundir os dois.
#[cfg(windows)]
pub fn wait_for_exit(pid: u32, timeout: Duration) {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE};
    if pid == 0 || pid == std::process::id() {
        return;
    }
    // SAFETY: handle de processo aberto só com SYNCHRONIZE e fechado em seguida.
    unsafe {
        let h = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if h.is_null() {
            return; // já saiu
        }
        WaitForSingleObject(h, timeout.as_millis().min(u32::MAX as u128) as u32);
        CloseHandle(h);
    }
}

#[cfg(not(windows))]
pub fn wait_for_exit(_pid: u32, _timeout: Duration) {}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ytm-apply-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    /// Instalação "antiga" + pacote "novo" em pastas temporárias.
    fn layout(tag: &str) -> (PathBuf, PathBuf, PathBuf) {
        let root = tmp(tag);
        let (install, staged) = (root.join("app"), root.join("staging"));
        for (dir, v) in [(&install, "velho"), (&staged, "novo")] {
            fs::create_dir_all(dir.join("bin")).unwrap();
            fs::write(dir.join(EXE_NAME), format!("MZ exe {v}")).unwrap();
            fs::write(dir.join("bin/yt-dlp.exe"), format!("MZ yt-dlp {v}")).unwrap();
            fs::write(dir.join("bin/deno.exe"), format!("MZ deno {v}")).unwrap();
            fs::write(dir.join("THIRD_PARTY_NOTICES.txt"), v).unwrap();
        }
        (root, install, staged)
    }

    fn files() -> Vec<String> {
        [EXE_NAME, "bin/yt-dlp.exe", "bin/deno.exe", "THIRD_PARTY_NOTICES.txt"].iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn update_apply_swaps_exe_to_old_and_cleans_up_next_start() {
        let (root, install, staged) = layout("ok");
        // Exe "em uso": aberto com compartilhamento de leitura/exclusão, como o
        // carregador do Windows faz com a imagem (renomear funciona, sobrescrever não).
        #[cfg(windows)]
        let running = {
            use std::os::windows::fs::OpenOptionsExt;
            fs::OpenOptions::new().read(true).share_mode(0x1 | 0x4).open(install.join(EXE_NAME)).unwrap()
        };
        assert!(is_packaged(&install));
        check_writable(&install).unwrap();
        apply(&install, &staged, &files()).unwrap();
        assert_eq!(fs::read_to_string(install.join(EXE_NAME)).unwrap(), "MZ exe novo");
        assert_eq!(fs::read_to_string(install.join("ytmusic-rs.exe.old")).unwrap(), "MZ exe velho");
        assert_eq!(fs::read_to_string(install.join("bin/yt-dlp.exe")).unwrap(), "MZ yt-dlp novo");
        assert_eq!(fs::read_to_string(install.join("bin/deno.exe.old")).unwrap(), "MZ deno velho");
        assert!(!install.join("ytmusic-rs.exe.new").exists(), "nenhum .new sobra");
        #[cfg(windows)]
        drop(running);
        // Próxima inicialização: .old (e .new perdidos) somem; o resto fica.
        fs::write(install.join("bin/deno.exe.new"), "sobra").unwrap();
        fs::write(install.join("meus-dados.txt"), "do usuário").unwrap();
        cleanup_old(&install);
        assert!(!install.join("ytmusic-rs.exe.old").exists() && !install.join("bin/deno.exe.old").exists());
        assert!(!install.join("bin/deno.exe.new").exists());
        assert!(install.join("meus-dados.txt").exists(), "só nomes do pacote");
        assert_eq!(fs::read_to_string(install.join(EXE_NAME)).unwrap(), "MZ exe novo");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn update_apply_rolls_back_when_a_swap_fails() {
        let (root, install, staged) = layout("rollback");
        // O deno de destino é uma pasta (algo estranho na instalação): a troca falha
        // no meio e tudo o que já foi trocado volta.
        fs::remove_file(install.join("bin/deno.exe")).unwrap();
        fs::create_dir_all(install.join("bin/deno.exe")).unwrap();
        let err = apply(&install, &staged, &files()).unwrap_err();
        assert!(format!("{err:#}").contains("não é um arquivo comum"), "{err:#}");
        assert_eq!(fs::read_to_string(install.join(EXE_NAME)).unwrap(), "MZ exe velho", "exe original de volta");
        assert_eq!(fs::read_to_string(install.join("bin/yt-dlp.exe")).unwrap(), "MZ yt-dlp velho");
        for f in files() {
            assert!(!sibling(&install.join(&f), ".new").exists(), "{f}.new apagado");
            assert!(!sibling(&install.join(&f), ".old").exists(), "{f}.old desfeito");
        }
        // Arquivo fora da lista do pacote nunca é copiado.
        let err = apply(&install, &staged, &[EXE_NAME.to_string(), "../fora.exe".into()]).unwrap_err();
        assert!(format!("{err:#}").contains("fora do pacote"));
        assert!(!install.join("ytmusic-rs.exe.new").exists());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn update_install_detection_and_read_only_folder() {
        let root = tmp("detect");
        assert!(!is_packaged(&root), "pasta solta não é o pacote");
        fs::write(root.join("THIRD_PARTY_NOTICES.txt"), "x").unwrap();
        assert!(is_packaged(&root));
        let missing = root.join("nao-existe");
        let e = check_writable(&missing).unwrap_err();
        let msg = not_writable_message(&missing, &e);
        assert!(msg.contains("não aceita a atualização") && msg.contains("nao-existe"), "{msg}");
        let denied = not_writable_message(Path::new(r"C:\Program Files\ytmusic-rs"), &io::Error::from(io::ErrorKind::PermissionDenied));
        assert!(denied.contains("sem permissão de escrita") && denied.contains("Program Files"), "{denied}");
        let _ = fs::remove_dir_all(root);
    }
}
