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

/// v2.1.0: serviço de tradução das letras (MyMemory). Host e caminho exatos, sem
/// credenciais, query nem fragmento (os parâmetros entram depois da conferência).
pub fn is_allowed_translate_url(url: &str) -> bool {
    https_host(url).as_deref() == Some("api.mymemory.translated.net")
        && reqwest::Url::parse(url).is_ok_and(|u| u.path() == "/get" && u.query().is_none() && u.fragment().is_none())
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

/// Página `releases/latest` do próprio repositório (v2.0.1): consulta do
/// verificador quando a API limita (403/429). HTTPS, host exato `github.com`,
/// esse caminho, sem query/fragmento/credenciais/porta.
pub fn is_allowed_update_page_url(url: &str) -> bool {
    if https_host(url).as_deref() != Some("github.com") {
        return false;
    }
    reqwest::Url::parse(url)
        .is_ok_and(|u| u.path() == "/pedrobarbosa9/ytmusic-rs/releases/latest" && u.query().is_none() && u.fragment().is_none())
}

/// Caminho dos assets das releases do próprio repositório (atualizador, v1.4).
pub const UPDATE_ASSET_PREFIX: &str = "/pedrobarbosa9/ytmusic-rs/releases/download/";
/// CDNs para onde o GitHub redireciona o download de um asset de release (URL
/// assinada e de vida curta). Desde 2025 é `release-assets…`; `objects…` é o
/// anterior. v2.0.1: `objects-origin…` e `github-releases…` (já usado em 2021)
/// também estão na lista oficial de domínios de download do GitHub
/// (`api.github.com/meta`, conferida em 04/12/2026) — hosts exatos, nunca sufixo.
pub const UPDATE_CDN_HOSTS: &[&str] = &[
    "release-assets.githubusercontent.com",
    "objects.githubusercontent.com",
    "objects-origin.githubusercontent.com",
    "github-releases.githubusercontent.com",
];

/// Segmento de caminho de tag/arquivo de release: `[A-Za-z0-9._-]`, sem `.`/`..`.
fn is_asset_segment(s: &str) -> bool {
    !s.is_empty() && s.len() <= 128 && s != "." && s != ".." && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

/// `browser_download_url` de um asset da release (v1.4): HTTPS, host exato
/// `github.com`, caminho exatamente `/pedrobarbosa9/ytmusic-rs/releases/download/<tag>/<arquivo>`,
/// sem query, fragmento, credenciais nem porta diferente de 443.
pub fn is_allowed_update_asset_url(url: &str) -> bool {
    if https_host(url).as_deref() != Some("github.com") {
        return false;
    }
    let Ok(u) = reqwest::Url::parse(url) else { return false };
    if u.query().is_some() || u.fragment().is_some() {
        return false;
    }
    let Some(rest) = u.path().strip_prefix(UPDATE_ASSET_PREFIX) else { return false };
    let mut parts = rest.split('/');
    matches!((parts.next(), parts.next(), parts.next()), (Some(tag), Some(file), None) if is_asset_segment(tag) && is_asset_segment(file))
}

/// Cada salto do download de uma atualização (URL inicial e redirecionamentos):
/// o próprio asset em `github.com` ([`is_allowed_update_asset_url`]) ou um dos
/// CDNs de release do GitHub ([`UPDATE_CDN_HOSTS`], host exato, HTTPS/443, sem
/// credenciais; a query assinada é permitida). Nada mais — nem outros
/// `*.githubusercontent.com`.
pub fn is_allowed_update_download(url: &str) -> bool {
    match https_host(url) {
        Some(h) if h == "github.com" => is_allowed_update_asset_url(url),
        Some(h) => UPDATE_CDN_HOSTS.contains(&h.as_str()),
        None => false,
    }
}

/// Páginas que o app abre no navegador padrão (v1.3.3): só HTTPS e só estes hosts
/// exatos (apps do Nightbot, releases do app/yt-dlp no GitHub, download do Node.js,
/// playlist no YouTube Music). Sem credenciais nem porta diferente de 443.
pub fn is_allowed_browser_url(url: &str) -> bool {
    const HOSTS: &[&str] = &["nightbot.tv", "github.com", "nodejs.org", "music.youtube.com"];
    https_host(url).is_some_and(|h| HOSTS.contains(&h.as_str()))
}

/// Link do YouTube Music/YouTube colado na barra de busca (v1.5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MusicLink {
    /// `watch?v=…` ou `youtu.be/…` (com a playlist de contexto do `list=`, se houver).
    Track { video_id: String, playlist_id: Option<String> },
    /// `playlist?list=…` (`PL…`, `OLAK5uy_…` = álbum, `RD…` = mix, `LM`).
    Playlist(String),
    /// `browse/…`: álbum (`MPREb_…`), playlist (`VL…`) e outras páginas.
    Browse(String),
    /// `channel/UC…`.
    Artist(String),
}

/// Hosts aceitos nos links colados (exatos; `music.` e o YouTube comum).
const LINK_HOSTS: &[&str] = &["music.youtube.com", "youtube.com", "www.youtube.com", "m.youtube.com", "youtu.be"];

/// Id de playlist/página vindo de um link: alfabeto seguro e tamanho curto.
fn is_link_id(s: &str) -> bool {
    s.len() <= 128 && is_safe_token(s)
}

/// Identifica um link colado (com ou sem `https://`) pelo parser real de URL:
/// host exato em [`LINK_HOSTS`], sem credenciais nem porta estranha, e ids
/// validados (`is_video_id`/`is_safe_token`). Nenhuma requisição é feita à URL:
/// só os ids viram `PlayTarget`/`BrowseTarget`. Texto que não é link = `None`
/// (a busca normal segue).
pub fn parse_music_link(text: &str) -> Option<MusicLink> {
    let t = text.trim();
    if t.is_empty() || t.len() > 2048 || t.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    // "music.youtube.com/watch?v=…" sem esquema; nada de outro esquema (`file:`, `javascript:`).
    let full = if t.contains("://") { t.to_owned() } else { format!("https://{t}") };
    let u = reqwest::Url::parse(&full).ok()?;
    if !matches!(u.scheme(), "https" | "http") || !u.username().is_empty() || u.password().is_some() {
        return None;
    }
    if u.port().is_some_and(|p| p != 443 && p != 80) {
        return None;
    }
    let host = u.domain()?;
    if !LINK_HOSTS.contains(&host) {
        return None;
    }
    let query = |key: &str| u.query_pairs().find(|(k, _)| k == key).map(|(_, v)| v.into_owned());
    let list = query("list").filter(|l| is_link_id(l));
    let segs: Vec<&str> = u.path_segments().map(|s| s.filter(|x| !x.is_empty()).collect()).unwrap_or_default();
    let track = |id: &str| is_video_id(id).then(|| MusicLink::Track { video_id: id.to_owned(), playlist_id: list.clone() });
    if host == "youtu.be" {
        return match segs.as_slice() {
            [id] => track(id),
            _ => None,
        };
    }
    match segs.as_slice() {
        ["watch"] => track(&query("v")?),
        ["shorts" | "embed" | "live", id] => track(id),
        ["playlist"] => list.map(MusicLink::Playlist),
        ["browse", id] if is_link_id(id) => Some(MusicLink::Browse((*id).to_owned())),
        ["channel", id] if id.starts_with("UC") && is_link_id(id) => Some(MusicLink::Artist((*id).to_owned())),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// v2.1.0: só o endpoint de tradução exato; e ele não entra na allowlist de
    /// redirecionamento do cliente principal.
    #[test]
    fn v210_translate_allowlist_is_exact() {
        assert!(is_allowed_translate_url("https://api.mymemory.translated.net/get"));
        for bad in [
            "http://api.mymemory.translated.net/get",
            "https://mymemory.translated.net/get",
            "https://x.api.mymemory.translated.net/get",
            "https://api.mymemory.translated.net.evil.com/get",
            "https://api.mymemory.translated.net:8443/get",
            "https://u:p@api.mymemory.translated.net/get",
            "https://api.mymemory.translated.net/set",
            "https://api.mymemory.translated.net/get?key=x",
            r"https://evil.com\.api.mymemory.translated.net/get",
        ] {
            assert!(!is_allowed_translate_url(bad), "{bad}");
        }
        assert!(!is_allowed_redirect(&reqwest::Url::parse("https://api.mymemory.translated.net/").unwrap()));
    }

    #[test]
    fn pasted_links_are_parsed_by_the_real_url_parser() {
        let track = |v: &str, l: Option<&str>| Some(MusicLink::Track { video_id: v.into(), playlist_id: l.map(Into::into) });
        for (text, want) in [
            ("https://music.youtube.com/watch?v=dQw4w9WgXcQ", track("dQw4w9WgXcQ", None)),
            ("  music.youtube.com/watch?v=dQw4w9WgXcQ&si=abc  ", track("dQw4w9WgXcQ", None)),
            ("https://music.youtube.com/watch?v=dQw4w9WgXcQ&list=OLAK5uy_mAtgy6sw0rcFYFED3seFZcUsF4wwLCGJQ", track("dQw4w9WgXcQ", Some("OLAK5uy_mAtgy6sw0rcFYFED3seFZcUsF4wwLCGJQ"))),
            ("https://youtu.be/dQw4w9WgXcQ?si=xyz", track("dQw4w9WgXcQ", None)),
            ("youtu.be/dQw4w9WgXcQ?list=PL4fGSI1pDJn4Gs2meaJRo9O8PNYvhjHIg", track("dQw4w9WgXcQ", Some("PL4fGSI1pDJn4Gs2meaJRo9O8PNYvhjHIg"))),
            ("https://www.youtube.com/watch?v=dQw4w9WgXcQ&t=42s", track("dQw4w9WgXcQ", None)),
            ("https://m.youtube.com/shorts/dQw4w9WgXcQ", track("dQw4w9WgXcQ", None)),
            ("HTTPS://MUSIC.YOUTUBE.COM/watch?v=dQw4w9WgXcQ", track("dQw4w9WgXcQ", None)),
            ("https://music.youtube.com/playlist?list=PL4fGSI1pDJn4Gs2meaJRo9O8PNYvhjHIg", Some(MusicLink::Playlist("PL4fGSI1pDJn4Gs2meaJRo9O8PNYvhjHIg".into()))),
            ("https://music.youtube.com/playlist?list=OLAK5uy_mAtgy6sw0rcFYFED3seFZcUsF4wwLCGJQ", Some(MusicLink::Playlist("OLAK5uy_mAtgy6sw0rcFYFED3seFZcUsF4wwLCGJQ".into()))),
            ("https://music.youtube.com/browse/MPREb_9nqEki4ZDpp", Some(MusicLink::Browse("MPREb_9nqEki4ZDpp".into()))),
            ("https://music.youtube.com/channel/UCuAXFkgsw1L7xaCfnd5JJOw", Some(MusicLink::Artist("UCuAXFkgsw1L7xaCfnd5JJOw".into()))),
        ] {
            assert_eq!(parse_music_link(text), want, "{text}");
        }
        for bad in [
            "",
            "rick astley",
            "dQw4w9WgXcQ",
            "https://evil.com/watch?v=dQw4w9WgXcQ",
            "https://music.youtube.com.evil.com/watch?v=dQw4w9WgXcQ",
            r"https://evil.com\@music.youtube.com/watch?v=dQw4w9WgXcQ",
            "https://user:pw@music.youtube.com/watch?v=dQw4w9WgXcQ",
            "https://music.youtube.com:8443/watch?v=dQw4w9WgXcQ",
            "file:///C:/music.youtube.com/watch?v=dQw4w9WgXcQ",
            "javascript:alert(1)//music.youtube.com/watch?v=dQw4w9WgXcQ",
            "https://music.youtube.com/watch?v=short",
            "https://music.youtube.com/watch?v=dQw4w9WgXc%22",
            "https://music.youtube.com/playlist?list=PL<script>",
            "https://music.youtube.com/playlist",
            "https://music.youtube.com/browse/../etc",
            "https://music.youtube.com/channel/notachannel",
            "https://music.youtube.com/watch?v=dQw4w9WgXcQ extra",
            "https://youtu.be/a/b",
        ] {
            assert_eq!(parse_music_link(bad), None, "{bad:?}");
        }
        // `list=` inválido some sem derrubar o link da música.
        assert_eq!(parse_music_link("https://youtu.be/dQw4w9WgXcQ?list=a%2Fb"), track("dQw4w9WgXcQ", None));
    }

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
        // v2.0.1: a página `releases/latest` (consulta sem a cota da API), exata.
        assert!(is_allowed_update_page_url(crate::api::github::RELEASES_PAGE));
        for bad in [
            "http://github.com/pedrobarbosa9/ytmusic-rs/releases/latest",
            "https://github.com/pedrobarbosa9/ytmusic-rs/releases/latest?x=1",
            "https://github.com/pedrobarbosa9/ytmusic-rs/releases/latest#a",
            "https://github.com/outro/ytmusic-rs/releases/latest",
            "https://github.com/pedrobarbosa9/ytmusic-rs/releases",
            "https://github.com.evil.com/pedrobarbosa9/ytmusic-rs/releases/latest",
            "https://evil.com\\github.com/pedrobarbosa9/ytmusic-rs/releases/latest",
            "https://u:p@github.com/pedrobarbosa9/ytmusic-rs/releases/latest",
            "https://github.com:8443/pedrobarbosa9/ytmusic-rs/releases/latest",
            "https://api.github.com/pedrobarbosa9/ytmusic-rs/releases/latest",
            UPDATE_URL,
        ] {
            assert!(!is_allowed_update_page_url(bad), "{bad}");
        }
    }

    /// v1.4: o atualizador só baixa assets do próprio repositório em github.com e
    /// segue redirecionamentos só para os CDNs de release do GitHub.
    #[test]
    fn update_download_allowlist() {
        let ok = "https://github.com/pedrobarbosa9/ytmusic-rs/releases/download/v1.4.0/ytmusic-rs-v1.4.0-windows-x64.zip";
        assert!(is_allowed_update_asset_url(ok));
        assert!(is_allowed_update_download(ok));
        assert!(is_allowed_update_asset_url(&format!("{ok}.sha256")));
        for cdn in [
            "https://release-assets.githubusercontent.com/github-production-release-asset/1476723634/c7fd?sp=r&sv=2018&sig=abc",
            "https://objects.githubusercontent.com/github-production-release-asset-2e65be/1/2?X-Amz-Signature=x",
            // v2.0.1: os outros hosts de download de release da lista oficial (`api.github.com/meta`).
            "https://objects-origin.githubusercontent.com/github-production-release-asset-2e65be/1/2?X-Amz-Signature=x",
            "https://github-releases.githubusercontent.com/1476723634/abc?X-Amz-Signature=x",
        ] {
            assert!(is_allowed_update_download(cdn), "{cdn}");
            assert!(!is_allowed_update_asset_url(cdn), "CDN nunca é a URL inicial: {cdn}");
        }
        for bad in [
            "http://github.com/pedrobarbosa9/ytmusic-rs/releases/download/v1.4.0/a.zip",
            "https://github.com/outro/ytmusic-rs/releases/download/v1.4.0/a.zip",
            "https://github.com/pedrobarbosa9/ytmusic-rs/releases/download/v1.4.0/a.zip?x=1",
            "https://github.com/pedrobarbosa9/ytmusic-rs/releases/download/v1.4.0/a.zip#f",
            "https://github.com/pedrobarbosa9/ytmusic-rs/releases/download/v1.4.0/sub/a.zip",
            "https://github.com/pedrobarbosa9/ytmusic-rs/releases/download/a.zip",
            "https://github.com/pedrobarbosa9/ytmusic-rs/releases/download/v1.4.0/",
            "https://github.com/pedrobarbosa9/ytmusic-rs/releases/download/v1.4.0/a%2F..%2Fb.zip",
            "https://github.com/pedrobarbosa9/ytmusic-rs/releases/download/../../../evil/x/y/a.zip",
            "https://github.com/pedrobarbosa9/ytmusic-rs/archive/refs/tags/v1.4.0.zip",
            "https://github.com.evil.com/pedrobarbosa9/ytmusic-rs/releases/download/v1.4.0/a.zip",
            "https://evil.com\\github.com/pedrobarbosa9/ytmusic-rs/releases/download/v1.4.0/a.zip",
            "https://u:p@github.com/pedrobarbosa9/ytmusic-rs/releases/download/v1.4.0/a.zip",
            "https://github.com:8443/pedrobarbosa9/ytmusic-rs/releases/download/v1.4.0/a.zip",
            "https://raw.githubusercontent.com/pedrobarbosa9/ytmusic-rs/main/x.zip",
            "https://evil.githubusercontent.com/x",
            "https://release-assets.githubusercontent.com.evil.com/x",
            "http://release-assets.githubusercontent.com/x",
            "https://release-assets.githubusercontent.com:444/x",
            "https://u:p@objects.githubusercontent.com/x",
            "https://objects-origin.githubusercontent.com.evil.com/x",
            "http://github-releases.githubusercontent.com/x",
            "https://github-releases.githubusercontent.com:8443/x",
            "https://github-registry-files.githubusercontent.com/x",
            "https://pkg-containers.githubusercontent.com/x",
            "https://api.github.com/repos/pedrobarbosa9/ytmusic-rs/releases/latest",
            "file:///C:/x.zip",
            "",
        ] {
            assert!(!is_allowed_update_download(bad), "{bad}");
        }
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
