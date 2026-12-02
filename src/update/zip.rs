//! Extração segura do pacote `.zip` da release (v1.4), sem crate novo: lê o
//! diretório central e descompacta entradas *stored*/*deflate* com o `flate2` que
//! já estava no `Cargo.lock`. O `.zip` só chega aqui **depois** de o SHA-256 bater
//! com o `.sha256` oficial; mesmo assim cada entrada é tratada como hostil:
//!
//! - **Zip Slip**: nome validado por [`safe_entry_path`] — separador só `/`, sem
//!   `\`, `:` (unidade/ADS), raiz, `.`/`..`, caracteres de controle, nomes
//!   reservados do Windows (`CON`, `NUL`, `COM1`…) nem ponto/espaço no fim de um
//!   componente (o Windows os descartaria e dois nomes cairiam no mesmo arquivo).
//! - **Links**: entrada marcada como link simbólico (modo Unix `S_IFLNK`) ou como
//!   reparse point (atributo DOS `0x400`) é recusada; nada é criado fora de uma
//!   pasta de staging **nova** e vazia, e só com `create_new`.
//! - **Bombas**: teto de entradas, de tamanho por entrada e total, razão de
//!   compressão; o descompactado é contado e nunca passa do declarado; CRC-32
//!   conferido. ZIP64, criptografia, multivolume e métodos além de 0/8 = recusa.
//! - Nomes repetidos (sem diferenciar maiúsculas, como o NTFS) = recusa.

use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use anyhow::{bail, ensure, Context, Result};

/// Limites da extração (o pacote real tem 6 arquivos e ~200 MB descompactado).
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub max_entries: usize,
    pub max_entry: u64,
    pub max_total: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self { max_entries: 256, max_entry: 512 * 1024 * 1024, max_total: 1024 * 1024 * 1024 }
    }
}

const EOCD_SIG: u32 = 0x0605_4b50;
const ZIP64_LOCATOR_SIG: u32 = 0x0706_4b50;
const CDH_SIG: u32 = 0x0201_4b50;
const LFH_SIG: u32 = 0x0403_4b50;
const MAX_CENTRAL_DIR: u64 = 1024 * 1024;
/// Nomes de dispositivo do Win32 (inclusive `CONIN$`/`CONOUT$`, `COM0`/`LPT0` e os
/// dígitos sobrescritos `¹²³`, que o Windows também trata como dispositivo).
pub(crate) const RESERVED: [&str; 32] = [
    "CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$", "COM0", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7",
    "COM8", "COM9", "COM¹", "COM²", "COM³", "LPT0", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8",
    "LPT9", "LPT¹", "LPT²", "LPT³",
];

/// O componente (sem extensão, sem espaço no fim) é um nome de dispositivo?
pub(crate) fn is_reserved_name(comp: &str) -> bool {
    let stem = comp.split('.').next().unwrap_or_default().trim().to_ascii_uppercase();
    RESERVED.contains(&stem.as_str())
}

fn le16(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

fn le32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

/// Nome de entrada → caminho relativo seguro (`None` = recusado). Diretórios
/// terminam em `/`.
pub fn safe_entry_path(name: &str) -> Option<PathBuf> {
    if name.is_empty() || name.len() > 255 || name.starts_with('/') {
        return None;
    }
    if name.chars().any(|c| c.is_control() || matches!(c, '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')) {
        return None;
    }
    let trimmed = name.strip_suffix('/').unwrap_or(name);
    let mut out = PathBuf::new();
    for comp in trimmed.split('/') {
        if comp.is_empty() || comp == "." || comp == ".." || comp.ends_with('.') || comp.ends_with(' ') || comp.starts_with(' ') {
            return None;
        }
        if is_reserved_name(comp) {
            return None;
        }
        out.push(comp);
    }
    Some(out)
}

struct Entry {
    name: String,
    rel: PathBuf,
    dir: bool,
    method: u16,
    crc: u32,
    csize: u64,
    usize: u64,
    offset: u64,
}

/// Extrai `zip` para `dest` (que **não pode existir**: é criada aqui). Devolve os
/// arquivos extraídos (caminhos relativos). `cancelled` é consultado entre e
/// durante as entradas. Em erro, o que foi criado fica para quem chamou apagar
/// (a pasta de trabalho inteira some).
pub fn extract(zip: &Path, dest: &Path, limits: &Limits, cancelled: &dyn Fn() -> bool) -> Result<Vec<PathBuf>> {
    ensure!(fs::symlink_metadata(dest).is_err(), "a pasta de extração já existe");
    let mut f = File::open(zip).context("abrir o pacote")?;
    let len = f.metadata()?.len();
    ensure!(len >= 22, "pacote .zip vazio ou truncado");
    let entries = read_central_dir(&mut f, len, limits)?;
    fs::create_dir_all(dest).context("criar a pasta de extração")?;
    let mut files = Vec::new();
    for e in &entries {
        ensure!(!cancelled(), super::CANCELLED);
        let out = dest.join(&e.rel);
        if e.dir {
            fs::create_dir_all(&out)?;
            continue;
        }
        if let Some(parent) = out.parent() {
            fs::create_dir_all(parent)?;
        }
        extract_entry(&mut f, e, &out, cancelled).with_context(|| format!("extrair {}", e.name))?;
        files.push(e.rel.clone());
    }
    Ok(files)
}

fn read_central_dir(f: &mut File, len: u64, limits: &Limits) -> Result<Vec<Entry>> {
    // Fim do diretório central: nos últimos 22 + 65535 bytes (comentário máximo).
    let tail_len = len.min(22 + 65_535);
    let tail_start = len - tail_len;
    f.seek(SeekFrom::Start(tail_start))?;
    let mut tail = vec![0u8; tail_len as usize];
    f.read_exact(&mut tail)?;
    // Estrito: o comentário tem de ir exatamente até o fim (nada anexado depois).
    let pos = (0..=tail.len() - 22)
        .rev()
        .find(|&i| le32(&tail, i) == EOCD_SIG && i + 22 + le16(&tail, i + 20) as usize == tail.len())
        .context("pacote .zip inválido (sem diretório central)")?;
    let e = &tail[pos..];
    let (disk, cd_disk, n_disk, n_total) = (le16(e, 4), le16(e, 6), le16(e, 8), le16(e, 10));
    let (cd_size, cd_off) = (le32(e, 12) as u64, le32(e, 16) as u64);
    ensure!(disk == 0 && cd_disk == 0 && n_disk == n_total, "zip em vários volumes não é aceito");
    ensure!(n_total != 0xFFFF && cd_size != 0xFFFF_FFFF && cd_off != 0xFFFF_FFFF, "ZIP64 não é aceito");
    if pos >= 20 {
        ensure!(le32(&tail, pos - 20) != ZIP64_LOCATOR_SIG, "ZIP64 não é aceito");
    }
    let eocd_abs = tail_start + pos as u64;
    ensure!(cd_off + cd_size <= eocd_abs, "diretório central fora do arquivo");
    ensure!(cd_size <= MAX_CENTRAL_DIR, "diretório central grande demais");
    ensure!(n_total as usize <= limits.max_entries, "entradas demais no pacote ({n_total})");
    f.seek(SeekFrom::Start(cd_off))?;
    let mut cd = vec![0u8; cd_size as usize];
    f.read_exact(&mut cd)?;

    let mut entries = Vec::with_capacity(n_total as usize);
    let mut seen = HashSet::new();
    let mut total = 0u64;
    let mut off = 0usize;
    for _ in 0..n_total {
        ensure!(off + 46 <= cd.len() && le32(&cd, off) == CDH_SIG, "diretório central corrompido");
        let made_by = le16(&cd, off + 4);
        let flags = le16(&cd, off + 8);
        let method = le16(&cd, off + 10);
        let crc = le32(&cd, off + 16);
        let csize = le32(&cd, off + 20) as u64;
        let usize = le32(&cd, off + 24) as u64;
        let (nlen, xlen, clen) = (le16(&cd, off + 28) as usize, le16(&cd, off + 30) as usize, le16(&cd, off + 32) as usize);
        let disk_start = le16(&cd, off + 34);
        let ext_attr = le32(&cd, off + 38);
        let offset = le32(&cd, off + 42) as u64;
        ensure!(off + 46 + nlen + xlen + clen <= cd.len(), "diretório central corrompido");
        let raw_name = &cd[off + 46..off + 46 + nlen];
        off += 46 + nlen + xlen + clen;

        ensure!(flags & 0x0041 == 0, "entrada criptografada não é aceita");
        ensure!(disk_start == 0, "zip em vários volumes não é aceito");
        ensure!(csize != 0xFFFF_FFFF && usize != 0xFFFF_FFFF && offset != 0xFFFF_FFFF, "ZIP64 não é aceito");
        // Nome: UTF-8 declarado (bit 11) ou ASCII puro (CP437 com acentos = recusa).
        let name = if flags & 0x0800 != 0 {
            std::str::from_utf8(raw_name).ok().map(str::to_owned)
        } else {
            raw_name.is_ascii().then(|| String::from_utf8_lossy(raw_name).into_owned())
        }
        .context("nome de entrada inválido")?;
        let rel = safe_entry_path(&name).with_context(|| format!("entrada com caminho perigoso recusada: {name:?}"))?;
        // Link simbólico (Unix) ou reparse point (DOS/NTFS): nunca extrai.
        let host = made_by >> 8;
        if host == 3 && (ext_attr >> 16) & 0o170_000 == 0o120_000 {
            bail!("entrada que é link simbólico recusada: {name:?}");
        }
        ensure!(ext_attr & 0x400 == 0, "entrada que é reparse point recusada: {name:?}");
        let dir = name.ends_with('/');
        ensure!(!dir || usize == 0, "pasta com conteúdo no pacote: {name:?}");
        ensure!(method == 0 || method == 8, "método de compressão {method} não suportado");
        ensure!(method != 0 || csize == usize, "tamanhos inconsistentes em {name:?}");
        ensure!(usize <= limits.max_entry, "entrada grande demais: {name:?}");
        // Deflate não passa de ~1032:1; acima disso é bomba.
        ensure!(usize <= csize.saturating_mul(1100) + 65_536, "taxa de compressão suspeita em {name:?}");
        total += usize;
        ensure!(total <= limits.max_total, "pacote descompactado grande demais");
        ensure!(offset + 30 + csize <= cd_off, "dados da entrada fora do arquivo: {name:?}");
        ensure!(seen.insert(name.trim_end_matches('/').to_lowercase()), "entrada repetida no pacote: {name:?}");
        entries.push(Entry { name, rel, dir, method, crc, csize, usize, offset });
    }
    Ok(entries)
}

fn extract_entry(f: &mut File, e: &Entry, out: &Path, cancelled: &dyn Fn() -> bool) -> Result<()> {
    f.seek(SeekFrom::Start(e.offset))?;
    let mut lfh = [0u8; 30];
    f.read_exact(&mut lfh)?;
    ensure!(le32(&lfh, 0) == LFH_SIG, "cabeçalho local corrompido");
    ensure!(le16(&lfh, 8) == e.method, "método diverge do diretório central");
    let (nlen, xlen) = (le16(&lfh, 26) as u64, le16(&lfh, 28) as u64);
    let mut lname = vec![0u8; nlen as usize];
    f.read_exact(&mut lname)?;
    ensure!(lname == e.name.as_bytes(), "nome local diverge do diretório central");
    f.seek(SeekFrom::Current(xlen as i64))?;
    let data = Read::by_ref(f).take(e.csize);
    let mut reader: Box<dyn Read + '_> = match e.method {
        0 => Box::new(data),
        _ => Box::new(flate2::read::DeflateDecoder::new(data)),
    };
    // `create_new`: nunca sobrescreve nem segue um link (a pasta é nova).
    let mut file = OpenOptions::new().write(true).create_new(true).open(out).context("criar arquivo extraído")?;
    let mut crc = flate2::Crc::new();
    let mut buf = vec![0u8; 256 * 1024];
    let mut written = 0u64;
    loop {
        ensure!(!cancelled(), super::CANCELLED);
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        written += n as u64;
        ensure!(written <= e.usize, "entrada maior que o declarado");
        crc.update(&buf[..n]);
        file.write_all(&buf[..n])?;
    }
    ensure!(written == e.usize, "entrada truncada ({written} de {} bytes)", e.usize);
    ensure!(crc.sum() == e.crc, "CRC-32 não confere");
    file.flush()?;
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Entrada do zip de teste: (nome, conteúdo, deflate?, (made_by, ext_attr)).
    pub(crate) type TestEntry<'a> = (&'a str, &'a [u8], bool, (u16, u32));

    /// Monta um .zip mínimo (stored ou deflate) com entradas arbitrárias — inclusive
    /// as hostis que o empacotador nunca gera.
    pub(crate) fn build_zip(entries: &[TestEntry<'_>]) -> Vec<u8> {
        use std::io::Write as _;
        let mut out = Vec::new();
        let mut central = Vec::new();
        for (name, data, deflate, (made_by, ext_attr)) in entries {
            let mut crc = flate2::Crc::new();
            crc.update(data);
            let body = if *deflate {
                let mut enc = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
                enc.write_all(data).unwrap();
                enc.finish().unwrap()
            } else {
                data.to_vec()
            };
            let method: u16 = if *deflate { 8 } else { 0 };
            let offset = out.len() as u32;
            let flags: u16 = 0x0800;
            out.extend_from_slice(&LFH_SIG.to_le_bytes());
            out.extend_from_slice(&20u16.to_le_bytes());
            out.extend_from_slice(&flags.to_le_bytes());
            out.extend_from_slice(&method.to_le_bytes());
            out.extend_from_slice(&[0; 4]); // hora/data
            out.extend_from_slice(&crc.sum().to_le_bytes());
            out.extend_from_slice(&(body.len() as u32).to_le_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(name.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(name.as_bytes());
            out.extend_from_slice(&body);
            central.extend_from_slice(&CDH_SIG.to_le_bytes());
            central.extend_from_slice(&made_by.to_le_bytes());
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&flags.to_le_bytes());
            central.extend_from_slice(&method.to_le_bytes());
            central.extend_from_slice(&[0; 4]);
            central.extend_from_slice(&crc.sum().to_le_bytes());
            central.extend_from_slice(&(body.len() as u32).to_le_bytes());
            central.extend_from_slice(&(data.len() as u32).to_le_bytes());
            central.extend_from_slice(&(name.len() as u16).to_le_bytes());
            central.extend_from_slice(&[0; 4]); // extra + comentário
            central.extend_from_slice(&[0; 4]); // disco + atributos internos
            central.extend_from_slice(&ext_attr.to_le_bytes());
            central.extend_from_slice(&offset.to_le_bytes());
            central.extend_from_slice(name.as_bytes());
        }
        let cd_off = out.len() as u32;
        out.extend_from_slice(&central);
        out.extend_from_slice(&EOCD_SIG.to_le_bytes());
        out.extend_from_slice(&[0; 4]);
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(central.len() as u32).to_le_bytes());
        out.extend_from_slice(&cd_off.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    pub(crate) const PLAIN: (u16, u32) = (20, 0x20);

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ytm-zip-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn run(tag: &str, zip: &[u8]) -> (Result<Vec<PathBuf>>, PathBuf) {
        let d = tmp(tag);
        let z = d.join("p.zip");
        fs::write(&z, zip).unwrap();
        (extract(&z, &d.join("out"), &Limits::default(), &|| false), d)
    }

    #[test]
    fn zip_extracts_package_layout_with_crc() {
        let exe = b"MZ\x90\x00 fake exe".repeat(5000);
        let zip = build_zip(&[
            ("ytmusic-rs.exe", &exe, true, PLAIN),
            ("bin/", b"", false, (20, 0x10)),
            ("bin/yt-dlp.exe", b"MZ yt-dlp", false, PLAIN),
            ("README.md", b"# leia-me", true, PLAIN),
        ]);
        let (r, d) = run("ok", &zip);
        let files = r.unwrap();
        assert_eq!(files, [PathBuf::from("ytmusic-rs.exe"), PathBuf::from("bin").join("yt-dlp.exe"), PathBuf::from("README.md")]);
        assert_eq!(fs::read(d.join("out/ytmusic-rs.exe")).unwrap(), exe);
        assert_eq!(fs::read(d.join("out/bin/yt-dlp.exe")).unwrap(), b"MZ yt-dlp");
        let _ = fs::remove_dir_all(d);
    }

    #[test]
    fn zip_slip_and_hostile_names_are_refused() {
        for bad in [
            "../evil.exe",
            "bin/../../evil.exe",
            "/abs.exe",
            "C:/Windows/evil.exe",
            "C:evil.exe",
            "bin\\..\\evil.exe",
            "..\\evil.exe",
            "a/./b.exe",
            "a//b.exe",
            "evil.exe.",
            "evil.exe ",
            "CON",
            "nul.txt",
            "bin/COM1.exe",
            "file.txt:ads",
            "a\u{0}b",
            "",
            // v1.7.1: dispositivos que a lista antiga deixava passar.
            "CONIN$",
            "bin/conout$.txt",
            "COM0.exe",
            "lpt0",
            "COM¹",
            "bin/LPT³.dll",
            "CON .txt",
        ] {
            assert!(safe_entry_path(bad).is_none(), "{bad:?}");
            if bad.is_empty() || bad.contains('\u{0}') {
                continue;
            }
            let (r, d) = run("slip", &build_zip(&[("ok.txt", b"x", false, PLAIN), (bad, b"pwned", false, PLAIN)]));
            assert!(r.is_err(), "{bad:?} extraído");
            assert!(!d.join("evil.exe").exists() && !d.parent().unwrap().join("evil.exe").exists());
            assert!(!d.join("out").exists(), "{bad:?}: nada extraído antes de validar todas as entradas");
            let _ = fs::remove_dir_all(d);
        }
        assert_eq!(safe_entry_path("bin/deno.exe"), Some(PathBuf::from("bin").join("deno.exe")));
        assert_eq!(safe_entry_path("bin/"), Some(PathBuf::from("bin")));
    }

    #[test]
    fn zip_symlinks_reparse_points_and_bombs_are_refused() {
        // Link simbólico Unix (made_by host 3, S_IFLNK) e reparse point (0x400).
        let unix_link = (3 << 8 | 20, 0o120_777u32 << 16);
        for attrs in [unix_link, (20, 0x400 | 0x20), (10 << 8 | 20, 0x400)] {
            let (r, d) = run("link", &build_zip(&[("ytmusic-rs.exe", b"C:/Windows/System32/cmd.exe", false, attrs)]));
            let e = format!("{:#}", r.unwrap_err());
            assert!(e.contains("link simbólico") || e.contains("reparse point"), "{e}");
            let _ = fs::remove_dir_all(d);
        }
        // Repetido (NTFS não diferencia maiúsculas).
        let (r, d) = run("dup", &build_zip(&[("README.md", b"a", false, PLAIN), ("readme.MD", b"b", false, PLAIN)]));
        assert!(format!("{:#}", r.unwrap_err()).contains("repetida"));
        let _ = fs::remove_dir_all(d);
        // Bomba: limite por entrada e total.
        let big = vec![0u8; 3 * 1024 * 1024];
        let d = tmp("bomb");
        let z = d.join("p.zip");
        fs::write(&z, build_zip(&[("a.bin", &big, true, PLAIN)])).unwrap();
        let tight = Limits { max_entries: 4, max_entry: 1024 * 1024, max_total: 1024 * 1024 };
        assert!(extract(&z, &d.join("out"), &tight, &|| false).is_err());
        // Tamanho declarado mentiroso (2 GB para ~3 KB comprimidos): razão > 1100:1,
        // acima do máximo do deflate, é recusada antes de descompactar.
        let mut lie = fs::read(&z).unwrap();
        let cdh = lie.windows(4).position(|w| w == CDH_SIG.to_le_bytes()).unwrap();
        lie[cdh + 24..cdh + 28].copy_from_slice(&0x7FFF_FFFFu32.to_le_bytes());
        fs::write(&z, &lie).unwrap();
        let ratio = Limits { max_entries: 4, max_entry: u64::MAX / 4, max_total: u64::MAX / 4 };
        assert!(format!("{:#}", extract(&z, &d.join("out2"), &ratio, &|| false).unwrap_err()).contains("taxa de compressão"));
        let _ = fs::remove_dir_all(d);
        // CRC adulterado (byte trocado no dado stored).
        let mut zip = build_zip(&[("x.txt", b"conteudo original", false, PLAIN)]);
        let at = 30 + "x.txt".len();
        zip[at] ^= 0x20;
        let (r, d) = run("crc", &zip);
        assert!(format!("{:#}", r.unwrap_err()).contains("CRC"));
        let _ = fs::remove_dir_all(d);
        // Lixo anexado depois do diretório central / arquivo truncado.
        let mut zip = build_zip(&[("x.txt", b"x", false, PLAIN)]);
        zip.extend_from_slice(b"lixo");
        let (r, d) = run("trail", &zip);
        assert!(r.is_err());
        let _ = fs::remove_dir_all(d);
        let zip = build_zip(&[("x.txt", b"x", false, PLAIN)]);
        let (r, d) = run("trunc", &zip[..zip.len() - 5]);
        assert!(r.is_err());
        let _ = fs::remove_dir_all(d);
        // Pasta de destino existente: nunca extrai por cima.
        let d = tmp("exists");
        fs::write(d.join("p.zip"), build_zip(&[("x.txt", b"x", false, PLAIN)])).unwrap();
        fs::create_dir_all(d.join("out")).unwrap();
        assert!(extract(&d.join("p.zip"), &d.join("out"), &Limits::default(), &|| false).is_err());
        let _ = fs::remove_dir_all(d);
    }
}
