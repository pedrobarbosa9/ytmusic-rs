//! Validação de identificadores e URLs antes de usá-los em processos externos
//! (`yt-dlp`) ou requisições de rede.

/// videoId do YouTube: exatamente 11 caracteres `[A-Za-z0-9_-]`.
pub fn is_video_id(id: &str) -> bool {
    id.len() == 11 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// browseId/playlistId/params: alfabeto restrito (base64url + `%`, `=`).
pub fn is_safe_token(s: &str) -> bool {
    !s.is_empty() && s.len() <= 4096 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_=%.".contains(&b))
}

/// Host de uma URL `https://` interpretada como o reqwest a interpretaria
/// (WHATWG: `\` vira `/`, host em minúsculas, IDNA). Recusa credenciais na
/// URL e portas diferentes de 443. Cortar a string à mão deixava passar
/// `https://evil.com\.googlevideo.com/` (o host real é evil.com).
pub(crate) fn https_host(url: &str) -> Option<String> {
    // O parser corrige espaços/controles silenciosamente; aqui é recusa.
    if url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    let u = reqwest::Url::parse(url).ok()?;
    if u.scheme() != "https" || !u.username().is_empty() || u.password().is_some() || u.port().is_some_and(|p| p != 443) {
        return None;
    }
    // `domain()` é None para IP literal: nunca é um CDN permitido.
    u.domain().map(str::to_owned)
}

fn host_in(host: &str, domains: &[&str]) -> bool {
    domains.iter().any(|d| host == *d || host.strip_suffix(d).is_some_and(|p| p.ends_with('.')))
}

const IMAGE_HOSTS: &[&str] = &["googleusercontent.com", "ggpht.com", "ytimg.com", "gstatic.com"];
const STREAM_HOSTS: &[&str] = &["googlevideo.com", "youtube.com"];

/// Só baixa miniaturas por HTTPS dos CDNs de imagem do Google/YouTube. Exceção:
/// a arte gerada dos mixes personalizados ("Minha Supermix", "Mix de descobertas",
/// mixes por tema) vem de `https://music.youtube.com/image/mixart?r=…`; nesse host
/// só o caminho `/image/` é imagem.
pub fn is_allowed_image_url(url: &str) -> bool {
    match https_host(url) {
        Some(h) if h == "music.youtube.com" => {
            reqwest::Url::parse(url).is_ok_and(|u| u.path().starts_with("/image/") && !u.path().contains(".."))
        }
        Some(h) => host_in(&h, IMAGE_HOSTS),
        None => false,
    }
}

/// URLs de mídia devolvidas pelo yt-dlp devem ser HTTPS do googlevideo
/// (ou manifestos em `*.youtube.com`).
pub fn is_allowed_stream_url(url: &str) -> bool {
    https_host(url).is_some_and(|h| h != "googlevideo.com" && host_in(&h, STREAM_HOSTS))
}

/// Redirecionamentos que o cliente HTTP aceita seguir: só HTTPS para os
/// domínios que o app já usa (YouTube, CDNs do Google, LRCLIB).
pub fn is_allowed_redirect(url: &reqwest::Url) -> bool {
    const HOSTS: &[&str] =
        &["youtube.com", "googlevideo.com", "google.com", "googleusercontent.com", "ggpht.com", "ytimg.com", "gstatic.com", "lrclib.net"];
    https_host(url.as_str()).is_some_and(|h| host_in(&h, HOSTS))
}

/// Único endpoint do GitHub que o app consulta (verificador de atualização, v1.3).
pub const UPDATE_URL: &str = "https://api.github.com/repos/pedrobarbosa9/ytmusic-rs/releases/latest";

/// Allowlist do verificador de atualização: exatamente [`UPDATE_URL`] (HTTPS,
/// host `api.github.com`, esse caminho, sem query/fragmento/credenciais).
pub fn is_allowed_update_url(url: &str) -> bool {
    if https_host(url).as_deref() != Some("api.github.com") {
        return false;
    }
    reqwest::Url::parse(url).is_ok_and(|u| {
        u.path() == "/repos/pedrobarbosa9/ytmusic-rs/releases/latest" && u.query().is_none() && u.fragment().is_none()
    })
}

/// Páginas que o app abre no navegador padrão (v1.3.3): só HTTPS e só estes hosts
/// exatos (apps do Nightbot, releases do app/yt-dlp no GitHub, download do Node.js,
/// playlist no YouTube Music). Sem credenciais nem porta diferente de 443.
pub fn is_allowed_browser_url(url: &str) -> bool {
    const HOSTS: &[&str] = &["nightbot.tv", "github.com", "nodejs.org", "music.youtube.com"];
    https_host(url).is_some_and(|h| HOSTS.contains(&h.as_str()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_url_allowlist() {
        for ok in [
            crate::nightbot::APPS_URL,
            crate::api::github::RELEASES_PAGE,
            crate::ui::YTDLP_RELEASES,
            crate::ui::NODE_DOWNLOAD,
            "https://music.youtube.com/playlist?list=PLabc",
        ] {
            assert!(is_allowed_browser_url(ok), "{ok}");
        }
        for bad in [
            "http://nightbot.tv/settings/connections",
            "https://nightbot.tv.evil.com/settings/connections",
            "https://evil.com\\nightbot.tv/settings/connections",
            "https://u:p@nightbot.tv/settings/connections",
            "https://nightbot.tv:8443/settings/connections",
            "https://api.nightbot.tv/1/me",
            "file:///C:/Windows/System32/calc.exe",
            "C:\\Windows\\System32\\calc.exe",
            "calc",
            "https://github.com/x y",
            "javascript:alert(1)",
            "",
        ] {
            assert!(!is_allowed_browser_url(bad), "{bad}");
        }
    }

    #[test]
    fn update_url_allowlist_is_exact() {
        assert!(is_allowed_update_url(UPDATE_URL));
        for bad in [
            "http://api.github.com/repos/pedrobarbosa9/ytmusic-rs/releases/latest",
            "https://api.github.com/repos/pedrobarbosa9/ytmusic-rs/releases/latest?x=1",
            "https://api.github.com/repos/pedrobarbosa9/ytmusic-rs/releases/latest#a",
            "https://api.github.com/repos/outro/ytmusic-rs/releases/latest",
            "https://api.github.com/repos/pedrobarbosa9/ytmusic-rs/releases",
            "https://api.github.com.evil.com/repos/pedrobarbosa9/ytmusic-rs/releases/latest",
            "https://evil.com\\api.github.com/repos/pedrobarbosa9/ytmusic-rs/releases/latest",
            "https://u:p@api.github.com/repos/pedrobarbosa9/ytmusic-rs/releases/latest",
            "https://api.github.com:8443/repos/pedrobarbosa9/ytmusic-rs/releases/latest",
            "https://api.github.com/repos/pedrobarbosa9/ytmusic-rs/releases/latest/../../../x",
        ] {
            assert!(!is_allowed_update_url(bad), "{bad}");
        }
        // Redirecionamentos nunca levam ao GitHub (a API não redireciona; um 3xx é erro).
        assert!(!is_allowed_redirect(&reqwest::Url::parse("https://api.github.com/x").unwrap()));
    }

    #[test]
    fn video_ids() {
        assert!(is_video_id("dQw4w9WgXcQ"));
        assert!(!is_video_id("dQw4w9WgXc"));
        assert!(!is_video_id("--exec=calc"));
        assert!(!is_video_id("dQw4w9WgXc;"));
    }

    #[test]
    fn urls() {
        assert!(is_allowed_image_url("https://lh3.googleusercontent.com/abc=w226"));
        assert!(is_allowed_image_url("https://i.ytimg.com/vi/x/hq.jpg"));
        assert!(!is_allowed_image_url("http://i.ytimg.com/vi/x/hq.jpg"));
        assert!(!is_allowed_image_url("https://evil.com/googleusercontent.com/x"));
        assert!(!is_allowed_image_url("https://googleusercontent.com.evil.com/x"));
        assert!(is_allowed_stream_url("https://rr1---sn-x.googlevideo.com/videoplayback?a=1"));
        assert!(!is_allowed_stream_url("file:///etc/passwd"));
        // Truques de parsing: o host real precisa estar na lista.
        for bad in [
            "https://evil.com\\.googlevideo.com/videoplayback",
            "https://evil.com\\@x.googlevideo.com/",
            "https://x.googlevideo.com@evil.com/",
            "https://user:pw@x.googlevideo.com/",
            "https://x.googlevideo.com.evil.com/",
            "https://xgooglevideo.com/",
            "https://googlevideo.com/",
            "https://x.googlevideo.com:8443/",
            "https://142.250.0.1/videoplayback",
            "http://x.googlevideo.com/",
            "https://evil.com/#.googlevideo.com",
            " https://x.googlevideo.com/ evil",
        ] {
            assert!(!is_allowed_stream_url(bad), "{bad}");
        }
        assert!(is_allowed_stream_url("https://RR1---SN-X.GOOGLEVIDEO.COM/videoplayback"), "host normalizado");
        assert!(is_allowed_stream_url("https://x.googlevideo.com:443/a"));
        assert!(!is_allowed_image_url("https://evil.com\\.ytimg.com/x.jpg"));
        assert!(!is_allowed_image_url("https://i.ytimg.com@evil.com/x.jpg"));
        assert!(is_allowed_redirect(&reqwest::Url::parse("https://consent.youtube.com/m?x").unwrap()));
        assert!(!is_allowed_redirect(&reqwest::Url::parse("https://evil.com/").unwrap()));
        assert!(!is_allowed_redirect(&reqwest::Url::parse("http://www.youtube.com/").unwrap()));
        // Arte dos mixes personalizados: só `music.youtube.com/image/…`.
        assert!(is_allowed_image_url("https://music.youtube.com/image/mixart?r=EMgBGMgBMh4ICBAFGgkvbS8wMmt4N3Qa"));
        assert!(is_allowed_image_url("https://yt3.googleusercontent.com/abc=w544-h544"));
        assert!(is_allowed_image_url("https://lh3.googleusercontent.com/abc=w226"));
        for bad in [
            "https://music.youtube.com/youtubei/v1/browse",
            "https://music.youtube.com/watch?v=x",
            "http://music.youtube.com/image/mixart?r=x",
            "https://www.youtube.com/image/mixart?r=x",
            "https://music.youtube.com.evil.com/image/x",
            "https://music.youtube.com/image/../youtubei/v1/browse",
        ] {
            assert!(!is_allowed_image_url(bad), "{bad}");
        }
        assert!(is_safe_token("VLPLB7ytXqZFMkM"));
        assert!(!is_safe_token("a b"));
    }
}
