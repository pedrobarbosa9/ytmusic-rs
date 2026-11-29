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

/// Só baixa miniaturas por HTTPS dos CDNs de imagem do Google/YouTube.
pub fn is_allowed_image_url(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else { return false };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = host.split(':').next().unwrap_or("");
    const ALLOWED: &[&str] = &["googleusercontent.com", "ggpht.com", "ytimg.com", "gstatic.com"];
    !host.is_empty() && ALLOWED.iter().any(|d| host == *d || host.ends_with(&format!(".{d}")))
}

/// URLs de mídia devolvidas pelo yt-dlp devem ser HTTPS do googlevideo.
pub fn is_allowed_stream_url(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else { return false };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    host.ends_with(".googlevideo.com") || host.ends_with(".youtube.com")
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert!(is_safe_token("VLPLB7ytXqZFMkM"));
        assert!(!is_safe_token("a b"));
    }
}
