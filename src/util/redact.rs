//! Remoção de segredos de qualquer texto que vá para log, toast ou erro.
//!
//! Regras: valores de cookies de sessão, o header `SAPISIDHASH`, tokens
//! `Bearer`, a query string de URLs (as URLs do googlevideo carregam IP e
//! assinatura), credenciais em URLs (`http://usuário:senha@proxy`) e endereços IP
//! (servidor de VPN/proxy, IP público; loopback fica) nunca saem do processo.
//! Use [`error`] para formatar erros.

const COOKIE_NAMES: &[&str] = &[
    "__Secure-1PAPISID",
    "__Secure-3PAPISID",
    "__Secure-1PSIDTS",
    "__Secure-3PSIDTS",
    "__Secure-1PSIDCC",
    "__Secure-3PSIDCC",
    "__Secure-1PSID",
    "__Secure-3PSID",
    "__Secure-ROLLOUT_TOKEN",
    "LOGIN_INFO",
    "SAPISID",
    "APISID",
    "SIDCC",
    "HSID",
    "SSID",
    "SID",
    "VISITOR_INFO1_LIVE",
    "VISITOR_PRIVACY_METADATA",
];

/// Headers de autorização e campos OAuth (Nightbot): o valor depois da marca some.
const AUTH_MARKERS: &[&str] = &[
    "SAPISIDHASH ",
    "SAPISID1PHASH ",
    "SAPISID3PHASH ",
    "Bearer ",
    "access_token=",
    "refresh_token=",
    "client_secret=",
    "\"access_token\":\"",
    "\"refresh_token\":\"",
    "\"client_secret\":\"",
    // JSON formatado (espaço depois dos dois-pontos).
    "\"access_token\": \"",
    "\"refresh_token\": \"",
    "\"client_secret\": \"",
    // Código de autorização do OAuth na query/form (só com separador: "status code=500" fica).
    "?code=",
    "&code=",
    "\"code\":\"",
];

const MASK: &str = "[oculto]";

fn is_value_end(c: char) -> bool {
    c.is_whitespace() || matches!(c, ';' | '"' | '\'' | ',' | '&' | ')' | ']' | '}' | '>')
}

/// Mascara `NAME=valor` para os cookies sensíveis.
fn redact_cookies(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    'outer: while !rest.is_empty() {
        for name in COOKIE_NAMES {
            if let Some(after) = rest.strip_prefix(name).and_then(|r| r.strip_prefix('=')) {
                // Fronteira à esquerda: início ou separador (evita casar "XSID=").
                let boundary = out.chars().last().is_none_or(|c| !c.is_ascii_alphanumeric() && c != '_' && c != '-');
                if boundary {
                    out.push_str(name);
                    out.push('=');
                    out.push_str(MASK);
                    let end = after.find(is_value_end).unwrap_or(after.len());
                    rest = &after[end..];
                    continue 'outer;
                }
            }
        }
        let ch = rest.chars().next().expect("não vazio");
        out.push(ch);
        rest = &rest[ch.len_utf8()..];
    }
    out
}

fn redact_auth(input: &str) -> String {
    let mut s = input.to_owned();
    for marker in AUTH_MARKERS {
        let mut from = 0;
        while let Some(pos) = s[from..].find(marker) {
            let start = from + pos + marker.len();
            let end = s[start..].find(is_value_end).map_or(s.len(), |e| start + e);
            s.replace_range(start..end, MASK);
            from = start + MASK.len();
        }
    }
    s
}

/// Mantém esquema/host/caminho e oculta a query (`?...`).
fn redact_urls(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(pos) = rest.find("http") {
        out.push_str(&rest[..pos]);
        let candidate = &rest[pos..];
        if candidate.starts_with("http://") || candidate.starts_with("https://") {
            let end = candidate.find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ')' | '>')).unwrap_or(candidate.len());
            let url = &candidate[..end];
            // Credenciais na autoridade (`http://usuário:senha@proxy:3128`).
            let scheme_end = url.find("://").map_or(0, |i| i + 3);
            let auth_end = url[scheme_end..].find(['/', '?', '#']).map_or(url.len(), |i| scheme_end + i);
            let masked;
            let url = match url[scheme_end..auth_end].rfind('@') {
                Some(at) => {
                    masked = format!("{}{MASK}{}", &url[..scheme_end], &url[scheme_end + at..]);
                    masked.as_str()
                }
                None => url,
            };
            match url.find('?') {
                Some(q) => {
                    out.push_str(&url[..q]);
                    out.push('?');
                    out.push_str(MASK);
                }
                None => out.push_str(url),
            }
            rest = &candidate[end..];
        } else {
            out.push_str("http");
            rest = &candidate[4..];
        }
    }
    out.push_str(rest);
    out
}

const IP_MASK: &str = "[ip]";

fn is_ipv4(s: &str) -> bool {
    let parts: Vec<&str> = s.split('.').collect();
    parts.len() == 4
        && parts.iter().all(|p| !p.is_empty() && p.len() <= 3 && p.bytes().all(|b| b.is_ascii_digit()) && p.parse::<u16>().is_ok_and(|n| n <= 255))
}

fn is_ipv6(s: &str) -> bool {
    let colons = s.matches(':').count();
    let groups: Vec<&str> = s.split(':').collect();
    let filled = groups.iter().filter(|g| !g.is_empty()).count();
    (2..=7).contains(&colons)
        && (s.contains("::") || colons == 7)
        && filled >= 1
        && groups.iter().all(|g| g.len() <= 4 && g.bytes().all(|b| b.is_ascii_hexdigit()))
        && s.matches("::").count() <= 1
}

fn is_loopback(ip: &str) -> bool {
    ip.starts_with("127.") || ip == "::1"
}

/// Endereços IPv4/IPv6 viram `[ip]` (menos loopback). Só sequências isoladas: nada
/// colado em letra/dígito (`std::io`, horários `12:34:56` e versões `2026.11.23` ficam).
fn redact_ips(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    let mut last = 0;
    while i < bytes.len() {
        let b = bytes[i];
        let starts = b.is_ascii_hexdigit() || b == b':';
        let boundary = i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || matches!(bytes[i - 1], b'.' | b':' | b'_'));
        if !(starts && boundary) {
            i += 1;
            continue;
        }
        let mut j = i;
        while j < bytes.len() && (bytes[j].is_ascii_hexdigit() || matches!(bytes[j], b'.' | b':')) {
            j += 1;
        }
        // Ponto/dois-pontos final é pontuação da frase.
        let mut end = j;
        while end > i && matches!(bytes[end - 1], b'.' | b':') && !input[i..end].ends_with("::") {
            end -= 1;
        }
        // IPv4 com porta (`10.8.0.1:3128`): só o endereço.
        if let Some(c) = input[i..end].find(':') {
            if is_ipv4(&input[i..i + c]) {
                end = i + c;
            }
        }
        let next_ok = end >= bytes.len() || !(bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_');
        let cand = &input[i..end];
        if next_ok && (is_ipv4(cand) || is_ipv6(cand)) && !is_loopback(cand) {
            out.push_str(&input[last..i]);
            out.push_str(IP_MASK);
            last = end;
        }
        i = j.max(i + 1);
    }
    out.push_str(&input[last..]);
    out
}

/// Remove segredos de um texto arbitrário.
pub fn redact(input: &str) -> String {
    redact_ips(&redact_urls(&redact_auth(&redact_cookies(input))))
}

/// Formata um erro (com a cadeia de causas) já sem segredos.
pub fn error(e: &anyhow::Error) -> String {
    redact(&format!("{e:#}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks_cookies_and_headers() {
        let s = "Cookie: SAPISID=abc/DEF; __Secure-3PSID=g.a000xyz; PREF=f6=8; SID=zzz";
        let r = redact(s);
        assert!(!r.contains("abc/DEF") && !r.contains("g.a000xyz") && !r.contains("zzz"), "{r}");
        assert!(r.contains("PREF=f6=8"), "cookies não sensíveis ficam: {r}");
        let r = redact("authorization: SAPISIDHASH 1700000000_2bb813013bbb5ee768dd05c1e3dd320d7347cce4 x");
        assert_eq!(r, "authorization: SAPISIDHASH [oculto] x");
    }

    #[test]
    fn masks_url_queries() {
        let r = redact("erro em https://rr1.googlevideo.com/videoplayback?expire=1&ip=191.1.2.3&sig=AB (timeout)");
        assert_eq!(r, "erro em https://rr1.googlevideo.com/videoplayback?[oculto] (timeout)");
        assert_eq!(redact("sem url aqui"), "sem url aqui");
    }

    #[test]
    fn masks_oauth_tokens() {
        let r = redact("Authorization: Bearer abc.DEF-123 ok");
        assert_eq!(r, "Authorization: Bearer [oculto] ok");
        let r = redact("grant_type=refresh_token&refresh_token=R3fr&client_secret=S3cr&code=x");
        assert!(!r.contains("R3fr") && !r.contains("S3cr"), "{r}");
        let r = redact(r#"{"access_token":"tok123","refresh_token":"ref456","expires_in":10}"#);
        assert!(!r.contains("tok123") && !r.contains("ref456") && r.contains("expires_in"), "{r}");
        let r = redact("{\n  \"access_token\": \"tok789\",\n  \"client_secret\": \"sec000\"\n}");
        assert!(!r.contains("tok789") && !r.contains("sec000"), "{r}");
        let r = redact("redirect sem host: callback?code=C0D3&state=abc; form grant_type=x&code=C0D4");
        assert!(!r.contains("C0D3") && !r.contains("C0D4") && r.contains("state=abc"), "{r}");
        assert_eq!(redact("status code=500"), "status code=500");
    }

    #[test]
    fn masks_ips_and_proxy_credentials() {
        let r = redact("ProxyError: Unable to connect to proxy http://joao:s3nha@10.8.0.1:3128 (WinError 10061)");
        assert!(!r.contains("s3nha") && !r.contains("joao") && !r.contains("10.8.0.1"), "{r}");
        assert!(r.contains("WinError 10061"), "{r}");
        let r = redact("tcp connect error: 203.0.113.7:443, then [2001:db8::1]:443 and fe80::1%12.");
        assert!(!r.contains("203.0.113.7") && !r.contains("2001:db8::1") && !r.contains("fe80::1"), "{r}");
        // Loopback, versões, horários e caminhos de tipos ficam.
        let keep = "listener 127.0.0.1:48912 e [::1]; yt-dlp 2026.11.23; 12:34:56; std::io::Error; v1.1.3; HTTP 502";
        assert_eq!(redact(keep), keep);
        assert_eq!(redact("https://user@host.com/x"), "https://[oculto]@host.com/x");
    }

    #[test]
    fn word_boundary() {
        assert_eq!(redact("XSID=1"), "XSID=1");
        assert_eq!(redact("a SSID=2;"), "a SSID=[oculto];");
    }
}
