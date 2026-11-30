//! Diagnóstico (v1.3): versões exatas em uso e o resumo para "Copiar resumo de
//! diagnóstico" nas Configurações.
//!
//! O resumo é **totalmente sanitizado**: nada de conta, cookies, tokens, URLs com
//! query, IPs nem caminhos com o nome do usuário. Só versões, preferências
//! técnicas, contagens e as últimas linhas de aviso/erro do log, cada uma passada
//! por `util::redact::redact` e por [`sanitize`].

use std::path::Path;

/// Versão do libopus embutido (`opus_get_version_string`), com o recurso `opus`.
pub fn libopus_version() -> Option<String> {
    #[cfg(feature = "opus")]
    {
        // O símbolo vem do libopus estático linkado pelo `opusic-sys`
        // (via `symphonia-adapter-libopus`); a função só devolve uma string estática.
        extern "C" {
            fn opus_get_version_string() -> *const std::os::raw::c_char;
        }
        // SAFETY: função sem argumentos que devolve um ponteiro para uma string C
        // estática e terminada em NUL (documentação do libopus); nunca é liberada.
        let p = unsafe { opus_get_version_string() };
        if p.is_null() {
            return None;
        }
        // SAFETY: ponteiro não nulo para string C estática (ver acima).
        let s = unsafe { std::ffi::CStr::from_ptr(p) }.to_string_lossy();
        Some(s.chars().filter(|c| !c.is_control()).take(40).collect())
    }
    #[cfg(not(feature = "opus"))]
    {
        None
    }
}

/// "Windows 10.0 build 26300.1234 (24H2)" lido do Registro (só leitura).
#[cfg(windows)]
pub fn windows_version() -> String {
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RRF_RT_REG_SZ};
    let wide = |s: &str| s.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
    let key = wide(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion");
    let read_sz = |name: &str| -> Option<String> {
        let name = wide(name);
        let mut buf = [0u16; 64];
        let mut len = (buf.len() * 2) as u32;
        // SAFETY: chave/valor terminados em NUL; buffer e tamanho em bytes válidos.
        let rc = unsafe {
            RegGetValueW(HKEY_LOCAL_MACHINE, key.as_ptr(), name.as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), buf.as_mut_ptr().cast(), &mut len)
        };
        (rc == 0).then(|| {
            let n = (len as usize / 2).min(buf.len());
            String::from_utf16_lossy(&buf[..n]).trim_end_matches('\0').chars().filter(|c| c.is_ascii_graphic() || *c == ' ').take(24).collect()
        })
    };
    let read_dword = |name: &str| -> Option<u32> {
        let name = wide(name);
        let mut v = 0u32;
        let mut len = 4u32;
        // SAFETY: saída de 4 bytes para um REG_DWORD.
        let rc = unsafe {
            RegGetValueW(HKEY_LOCAL_MACHINE, key.as_ptr(), name.as_ptr(), RRF_RT_REG_DWORD, std::ptr::null_mut(), (&mut v as *mut u32).cast(), &mut len)
        };
        (rc == 0).then_some(v)
    };
    let build = read_sz("CurrentBuild").unwrap_or_else(|| "?".into());
    let ubr = read_dword("UBR").map(|u| format!(".{u}")).unwrap_or_default();
    let display = read_sz("DisplayVersion").map(|d| format!(" ({d})")).unwrap_or_default();
    format!("Windows build {build}{ubr}{display}, {}", std::env::consts::ARCH)
}

#[cfg(not(windows))]
pub fn windows_version() -> String {
    format!("{} {}", std::env::consts::OS, std::env::consts::ARCH)
}

/// Troca `needle` por `with` sem diferenciar maiúsculas (caminhos do Windows).
fn replace_ci(text: &str, needle: &str, with: &str) -> String {
    if needle.len() < 3 {
        return text.to_owned();
    }
    let lower = text.to_lowercase();
    let n = needle.to_lowercase();
    // Índices só batem quando a conversão não muda o tamanho em bytes (ASCII e a
    // maioria dos acentos); senão, devolve o texto já sem o trecho exato.
    if lower.len() != text.len() {
        return text.replace(needle, with);
    }
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while let Some(pos) = lower[i..].find(&n) {
        out.push_str(&text[i..i + pos]);
        out.push_str(with);
        i += pos + n.len();
    }
    out.push_str(&text[i..]);
    out
}

/// Tira de um texto os caminhos da conta do Windows e o nome do usuário, depois
/// de `redact` (cookies, tokens, query de URL, IPs, credenciais de proxy).
pub fn sanitize(text: &str) -> String {
    let mut s = super::redact::redact(text);
    for (var, label) in [("LOCALAPPDATA", "%LOCALAPPDATA%"), ("APPDATA", "%APPDATA%"), ("TEMP", "%TEMP%"), ("USERPROFILE", "%USERPROFILE%")] {
        if let Ok(v) = std::env::var(var) {
            let v = v.trim_end_matches(['\\', '/']);
            s = replace_ci(&s, v, label);
            s = replace_ci(&s, &v.replace('\\', "/"), label);
        }
    }
    if let Ok(user) = std::env::var("USERNAME") {
        s = replace_ci(&s, user.trim(), "<usuário>");
    }
    s.chars().filter(|c| !c.is_control() || *c == '\n').collect()
}

/// Onde o executável está, sem o caminho: "pasta do app", "winget" ou "PATH".
pub fn tool_location(path: &Path) -> &'static str {
    let app_dir = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf));
    if app_dir.as_deref().is_some_and(|d| path.parent() == Some(d)) {
        "pasta do app"
    } else if path.to_string_lossy().to_lowercase().contains("winget") {
        "winget"
    } else {
        "PATH"
    }
}

/// Últimas linhas de aviso/erro do log (já sanitizadas), no máximo `max`.
pub fn log_warnings(log: &Path, max: usize) -> Vec<String> {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut f) = std::fs::File::open(log) else { return Vec::new() };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let _ = f.seek(SeekFrom::Start(len.saturating_sub(64 * 1024)));
    let mut buf = Vec::new();
    let _ = f.take(64 * 1024).read_to_end(&mut buf);
    let text = String::from_utf8_lossy(&buf);
    let mut lines: Vec<String> = text
        .lines()
        .filter(|l| l.contains(" WARN ") || l.contains(" ERROR "))
        .map(|l| sanitize(l).chars().take(220).collect())
        .collect();
    let skip = lines.len().saturating_sub(max);
    lines.drain(..skip);
    lines
}

/// Entradas do resumo (coletadas pela UI).
#[derive(Debug, Clone, Default)]
pub struct DiagInputs {
    pub ytdlp: Option<String>,
    pub ytdlp_location: Option<&'static str>,
    pub js_runtime: Option<String>,
    pub logged_in: bool,
    pub nightbot_connected: bool,
    pub settings: crate::models::Settings,
    pub offline_bytes: u64,
    pub offline_tracks: usize,
    pub covers_bytes: u64,
    pub warnings: Vec<String>,
}

fn mb(b: u64) -> String {
    format!("{:.1} MB", b as f64 / 1_048_576.0)
}

fn yes(b: bool) -> &'static str {
    if b {
        "sim"
    } else {
        "não"
    }
}

/// Texto do "Copiar resumo de diagnóstico" (sanitizado de novo no fim).
pub fn summary(i: &DiagInputs) -> String {
    let s = &i.settings;
    let mem = super::sysinfo::process_memory();
    let mut out = String::new();
    let mut line = |t: String| {
        out.push_str(&t);
        out.push('\n');
    };
    line(format!("ytmusic-rs {} — {}", env!("CARGO_PKG_VERSION"), windows_version()));
    line(format!(
        "yt-dlp: {} ({})",
        i.ytdlp.as_deref().unwrap_or("não encontrado"),
        i.ytdlp_location.unwrap_or("-")
    ));
    line(format!("runtime JS: {}", i.js_runtime.as_deref().unwrap_or("nenhum (deno/node ausente)")));
    line(format!("libopus: {}", libopus_version().unwrap_or_else(|| "não incluído neste build".into())));
    line(format!("conta Google conectada: {}; Nightbot conectado: {}, modo {}", yes(i.logged_in), yes(i.nightbot_connected), if s.nightbot_mode { "ligado" } else { "desligado" }));
    line(format!(
        "áudio: qualidade {}, normalização {}, EQ {}, crossfade {} s, reconexão {} s, saída {}",
        s.quality.label(),
        yes(s.normalize),
        if s.eq.enabled { "ligado" } else { "desligado" },
        s.crossfade_secs,
        s.reconnect_secs,
        if s.audio_device.is_empty() { "padrão" } else { "escolhida" }
    ));
    line(format!(
        "offline: {} faixas, {} de {} MB, formato {}; cache de capas {}",
        i.offline_tracks,
        mb(i.offline_bytes),
        s.offline_limit_mb,
        s.offline_format.effective().key(),
        mb(i.covers_bytes)
    ));
    line(format!(
        "tema: {}{}; bandeja ao fechar: {}; atalhos globais: {}; Discord: {}; OBS: {}",
        s.theme.chars().take(40).collect::<String>(),
        if s.accent.is_empty() { String::new() } else { format!(" (destaque {})", s.accent) },
        s.close_action.key(),
        yes(s.global_hotkeys),
        yes(s.discord_rpc),
        yes(s.obs_files)
    ));
    line(format!("proxy do ambiente: {}", yes(super::net::env_proxy().is_some())));
    line(format!("memória: privada {}, working set {}", mb(mem.private), mb(mem.working_set)));
    if i.warnings.is_empty() {
        line("log: nenhum aviso recente".into());
    } else {
        line(format!("últimos avisos do log ({}):", i.warnings.len()));
        for w in &i.warnings {
            line(format!("  {w}"));
        }
    }
    sanitize(&out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_and_sanitize_leak_nothing() {
        let home = std::env::var("USERPROFILE").unwrap_or_else(|_| r"C:\Users\Fulano".into());
        let hostile = format!(
            "WARN x: falha em {home}\\AppData\\Local\\ytmusic-rs\\cache\\a.part SAPISID=abc123; __Secure-3PSID=zzz Bearer tok123 \
             https://rr1---sn.googlevideo.com/videoplayback?expire=1&sig=SECRET de 192.168.0.10 access_token=SEGREDO"
        );
        let clean = sanitize(&hostile);
        for leak in ["abc123", "zzz", "tok123", "SECRET", "192.168.0.10", "SEGREDO", "expire=1"] {
            assert!(!clean.contains(leak), "{leak} vazou: {clean}");
        }
        if let Ok(user) = std::env::var("USERNAME") {
            if user.len() >= 3 {
                assert!(!clean.to_lowercase().contains(&user.to_lowercase()), "usuário vazou: {clean}");
            }
        }
        let i = DiagInputs { warnings: vec![clean], ytdlp: Some("2026.11.23".into()), ..Default::default() };
        let s = summary(&i);
        assert!(s.contains(env!("CARGO_PKG_VERSION")));
        assert!(s.contains("yt-dlp: 2026.11.23"));
        assert!(!s.contains("SAPISID=abc"));
    }

    #[test]
    fn replace_is_case_insensitive() {
        assert_eq!(replace_ci(r"c:\users\ana\x", r"C:\Users\Ana", "%USERPROFILE%"), r"%USERPROFILE%\x");
        assert_eq!(replace_ci("ab", "ab", "x"), "ab", "agulha curta demais é ignorada");
    }

    #[cfg(feature = "opus")]
    #[test]
    fn libopus_reports_version() {
        let v = libopus_version().expect("libopus linkado");
        assert!(v.starts_with("libopus "), "{v}");
    }
}
