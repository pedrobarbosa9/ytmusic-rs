pub mod innertube;
pub mod lrclib;
pub mod lyrics;

use std::time::Duration;

/// User-Agent de um Chrome desktop atual (o mesmo usado pela janela de login).
pub const USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/142.0.0.0 Safari/537.36";

/// Cliente HTTP compartilhado (rustls, pool pequeno para economizar memória).
pub fn build_http_client() -> anyhow::Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .connect_timeout(Duration::from_secs(10))
        .read_timeout(Duration::from_secs(30))
        .pool_idle_timeout(Duration::from_secs(60))
        .pool_max_idle_per_host(2)
        // Nunca HTTP em claro; redirecionamentos só para os domínios do app.
        .https_only(true)
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= 5 {
                attempt.error("redirecionamentos demais")
            } else if crate::util::validate::is_allowed_redirect(attempt.url()) {
                attempt.follow()
            } else {
                attempt.stop()
            }
        }))
        .build()?)
}
