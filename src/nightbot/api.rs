//! Cliente da API v1 do Nightbot (`https://api.nightbot.tv`): fila de pedidos,
//! playlist reserva, `me` e o fluxo OAuth 2 (troca/renovação/revogação do token).
//!
//! Contrato (api-docs.nightbot.tv, conferido em 29/11/2026):
//! - `GET /1/song_requests/queue` (escopo `song_requests_queue`) →
//!   `{_total, _currentSong, _requestsEnabled, queue: [{_id, track{providerId, provider,
//!   duration, title, artist?, url}, user{name, displayName, provider, providerId}, _position}]}`.
//! - `POST /1/song_requests/queue/skip` pula o `_currentSong`; `DELETE /1/song_requests/queue/:id`
//!   remove um item da fila.
//! - `GET /1/song_requests/playlist?limit&offset&sort_by=random` (escopo `song_requests_playlist`).
//! - `GET /1/me` (sem escopo) → `user.displayName`.
//! - Erros: status ≠ 200 com `{status, message}`; a documentação não publica limites
//!   de taxa (só 429 no `channel/send`), então 429 é tratado com `Retry-After`/30 s.
//!
//! O token vai só no header `Authorization: Bearer` marcado como sensível; nada
//! de token/código em logs (os erros carregam só status e a mensagem do servidor).

use std::time::Duration;

use reqwest::header::{HeaderValue, AUTHORIZATION};
use serde::Deserialize;
use serde_json::Value;
use zeroize::Zeroize;

use crate::models::{RequestSource, SongRequest, Track};
use crate::util::validate::{is_safe_token, is_video_id};

pub const API_BASE: &str = "https://api.nightbot.tv";
pub const AUTHORIZE_URL: &str = "https://api.nightbot.tv/oauth2/authorize";
/// Fila + playlist reserva; `song_requests` (configurações) para ler o estado do recurso.
pub const SCOPES: &str = "song_requests song_requests_queue song_requests_playlist";
/// v2.0: "View, add, edit, and remove channel custom commands" (api-docs.nightbot.tv)
/// — só pedido com "Atualizar o comando a cada música" ligado.
pub const COMMANDS_SCOPE: &str = "commands";
/// v2.0: "Ability to send messages to the channel as Nightbot" — só com o anúncio ligado.
pub const CHANNEL_SEND_SCOPE: &str = "channel_send";

/// v2.0: escopos pedidos na autorização: os do Song Request e, só se o recurso
/// estiver ligado, os do comando (`commands`) e do anúncio (`channel_send`). Nada é
/// ampliado sem o usuário reconectar.
pub fn scopes_for(command: bool, announce: bool) -> String {
    let mut s = SCOPES.to_owned();
    for (on, scope) in [(command, COMMANDS_SCOPE), (announce, CHANNEL_SEND_SCOPE)] {
        if on {
            s.push(' ');
            s.push_str(scope);
        }
    }
    s
}

/// v2.0: comando personalizado do canal (só o que o app usa).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomCommand {
    pub id: String,
    pub name: String,
}
/// Resposta do `/oauth2/token` (poucos KB).
const MAX_TOKEN_BODY: usize = 64 * 1024;
const TIMEOUT: Duration = Duration::from_secs(12);
/// Teto do corpo de uma resposta da API (a fila/playlist cabe em poucos KB).
const MAX_BODY: usize = 2 * 1024 * 1024;

#[derive(Debug)]
pub enum NbError {
    /// 401/403: token expirado ou revogado (tenta renovar uma vez).
    Unauthorized,
    /// 429: espera o `Retry-After` (ou 30 s).
    RateLimited(Duration),
    /// v2.0: 403 num endpoint de comando/chat — o token não tem este escopo. Não
    /// renova nem derruba a conexão do Song Request: pede reautorização.
    Scope(&'static str),
    Status(u16, String),
    Network(String),
}

impl std::fmt::Display for NbError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            NbError::Unauthorized => write!(f, "Nightbot recusou o token (reconecte em Configurações)"),
            NbError::RateLimited(d) => write!(f, "Nightbot pediu para esperar {} s", d.as_secs()),
            NbError::Scope(s) => write!(f, "a conexão com o Nightbot não tem a permissão \"{s}\" (reconecte em Configurações → Integrações)"),
            NbError::Status(c, m) if m.is_empty() => write!(f, "Nightbot respondeu HTTP {c}"),
            NbError::Status(c, m) => write!(f, "Nightbot respondeu HTTP {c}: {m}"),
            NbError::Network(m) => write!(f, "sem conexão com o Nightbot: {m}"),
        }
    }
}

impl std::error::Error for NbError {}

/// Item da fila/playlist do Nightbot já validado.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueItem {
    pub id: String,
    /// `providerId` de um item do YouTube (`None` = SoundCloud ou id inválido: não tocável).
    pub video_id: Option<String>,
    pub title: String,
    pub artist: String,
    pub duration: Option<Duration>,
    /// `user.displayName` (ou `name`); `None` em itens da playlist reserva.
    pub user: Option<String>,
    /// v1.7: `track.provider` em minúsculas (`youtube`, `soundcloud`…; ≤ 20 caracteres).
    pub provider: String,
}

impl QueueItem {
    /// Faixa do app com o pedido anexado (`None` se não for do YouTube).
    pub fn to_track(&self, source: RequestSource) -> Option<Track> {
        let video_id = self.video_id.clone()?;
        Some(Track {
            thumbnail: Some(format!("https://i.ytimg.com/vi/{video_id}/hqdefault.jpg")),
            video_id,
            title: self.title.clone(),
            artist: self.artist.clone(),
            duration: self.duration,
            // Pedidos do chat costumam ser links de vídeo: o seletor Música|Vídeo mostra "Vídeo".
            is_video: true,
            request: Some(SongRequest { id: self.id.clone(), user: self.user.clone(), source }),
            ..Default::default()
        })
    }
}

/// Estado da fila de pedidos.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct QueueState {
    pub current: Option<QueueItem>,
    pub queue: Vec<QueueItem>,
    pub requests_enabled: bool,
}

fn text(v: Option<&Value>, max: usize) -> String {
    let s = v.and_then(Value::as_str).unwrap_or_default();
    s.chars().filter(|c| !c.is_control()).take(max).collect::<String>().trim().to_owned()
}

/// Um item (`_currentSong`, `queue[i]` ou `playlist[i]`). Ids fora do alfabeto
/// seguro são descartados (viram parte de URL em `DELETE /queue/:id`).
pub fn parse_item(v: &Value) -> Option<QueueItem> {
    let id = v.get("_id").and_then(Value::as_str)?;
    if !is_safe_token(id) || id.len() > 64 {
        return None;
    }
    let track = v.get("track")?;
    let provider = track.get("provider").and_then(Value::as_str).unwrap_or_default();
    let video_id = track
        .get("providerId")
        .and_then(Value::as_str)
        .filter(|p| provider.eq_ignore_ascii_case("youtube") && is_video_id(p))
        .map(str::to_owned);
    let duration = track
        .get("duration")
        .and_then(Value::as_f64)
        .filter(|d| d.is_finite() && *d > 0.0 && *d < 24.0 * 3600.0)
        .map(Duration::from_secs_f64);
    let user = v.get("user").and_then(|u| {
        let name = text(u.get("displayName"), 40);
        let name = if name.is_empty() { text(u.get("name"), 40) } else { name };
        (!name.is_empty()).then_some(name)
    });
    let mut title = text(track.get("title"), 200);
    if title.is_empty() {
        title = video_id.clone().unwrap_or_else(|| "Pedido sem título".into());
    }
    let provider = provider.chars().filter(char::is_ascii_alphanumeric).take(20).collect::<String>().to_ascii_lowercase();
    Some(QueueItem { id: id.to_owned(), video_id, title, artist: text(track.get("artist"), 120), duration, user, provider })
}

/// Resposta de `GET /1/song_requests/queue` (tolerante a campos ausentes).
pub fn parse_queue(v: &Value) -> QueueState {
    QueueState {
        current: v.get("_currentSong").and_then(parse_item),
        queue: v.get("queue").and_then(Value::as_array).map(|a| a.iter().filter_map(parse_item).collect()).unwrap_or_default(),
        requests_enabled: v.get("_requestsEnabled").and_then(Value::as_bool).unwrap_or(false),
    }
}

/// Resposta de `GET /1/song_requests/playlist`.
pub fn parse_playlist(v: &Value) -> Vec<QueueItem> {
    v.get("playlist").and_then(Value::as_array).map(|a| a.iter().filter_map(parse_item).collect()).unwrap_or_default()
}

/// Tokens do OAuth. `Debug` manual e zerados ao sair de escopo.
#[derive(Deserialize, Default)]
pub struct TokenSet {
    pub access_token: String,
    #[serde(default)]
    pub refresh_token: String,
    #[serde(default)]
    pub expires_in: u64,
    #[serde(default)]
    pub scope: String,
}

impl std::fmt::Debug for TokenSet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TokenSet").field("expires_in", &self.expires_in).field("scope", &self.scope).finish_non_exhaustive()
    }
}

impl Drop for TokenSet {
    fn drop(&mut self) {
        self.access_token.zeroize();
        self.refresh_token.zeroize();
    }
}

/// Credenciais do app cadastrado pelo usuário em nightbot.tv/settings/connections.
pub struct ClientCreds<'a> {
    pub client_id: &'a str,
    pub client_secret: &'a str,
    pub redirect_uri: &'a str,
}

#[derive(Clone)]
pub struct NightbotApi {
    http: reqwest::Client,
    base: String,
}

fn bearer(token: &str) -> HeaderValue {
    let mut raw = format!("Bearer {token}");
    let mut v = HeaderValue::from_str(&raw).unwrap_or_else(|_| HeaderValue::from_static("Bearer invalid"));
    raw.zeroize();
    v.set_sensitive(true);
    v
}

fn net(e: reqwest::Error) -> NbError {
    NbError::Network(e.without_url().to_string())
}

async fn check(resp: reqwest::Response) -> Result<Value, NbError> {
    let status = resp.status().as_u16();
    let retry = resp
        .headers()
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok())
        .map(|s| Duration::from_secs(s.clamp(1, 600)));
    // Corpo 2xx que não é JSON (proxy/captive portal/resposta cortada) é erro:
    // tratá-lo como fila vazia tiraria os pedidos do app.
    // Teto do corpo (v1.7.1): a fila do Nightbot tem poucos KB. Corpo gigante num 2xx
    // é resposta inválida; num erro, só o status vale (429/5xx mantêm o sentido).
    let bytes = match crate::util::net::read_capped(resp, MAX_BODY).await {
        Ok(b) => b,
        Err(crate::util::net::CappedError::Net(e)) => return Err(NbError::Network(e.to_string())),
        Err(crate::util::net::CappedError::TooLarge) if (200..300).contains(&status) => {
            return Err(NbError::Status(status, "resposta inválida do Nightbot".into()))
        }
        Err(crate::util::net::CappedError::TooLarge) => Vec::new(),
    };
    let parsed = if bytes.iter().all(u8::is_ascii_whitespace) { Ok(Value::Null) } else { serde_json::from_slice::<Value>(&bytes) };
    let body = match parsed {
        Ok(v) => v,
        Err(_) if (200..300).contains(&status) => return Err(NbError::Status(status, "resposta inválida do Nightbot".into())),
        Err(_) => Value::Null,
    };
    match status {
        200..=299 => Ok(body),
        401 | 403 => Err(NbError::Unauthorized),
        429 => Err(NbError::RateLimited(retry.unwrap_or(Duration::from_secs(30)))),
        // A mensagem vem do servidor: passa pela remoção de segredos antes de ir para log/toast.
        _ => Err(NbError::Status(status, crate::util::redact::redact(&text(body.get("message"), 160)))),
    }
}

impl NightbotApi {
    /// `base` = [`API_BASE`] (testes usam um servidor local).
    pub fn new(http: reqwest::Client, base: impl Into<String>) -> Self {
        Self { http, base: base.into() }
    }

    async fn call(&self, method: reqwest::Method, path: &str, token: &str) -> Result<Value, NbError> {
        let resp = self
            .http
            .request(method, format!("{}{path}", self.base))
            .header(AUTHORIZATION, bearer(token))
            .timeout(TIMEOUT)
            .send()
            .await
            .map_err(net)?;
        check(resp).await
    }

    /// A resposta precisa ter `queue` como lista (senão é erro, não "fila vazia").
    pub async fn queue(&self, token: &str) -> Result<QueueState, NbError> {
        let v = self.call(reqwest::Method::GET, "/1/song_requests/queue", token).await?;
        if !v.get("queue").is_some_and(Value::is_array) {
            return Err(NbError::Status(200, "resposta inválida da fila".into()));
        }
        Ok(parse_queue(&v))
    }

    /// Pula o `_currentSong` (o Nightbot promove o próximo da fila).
    pub async fn skip(&self, token: &str) -> Result<(), NbError> {
        self.call(reqwest::Method::POST, "/1/song_requests/queue/skip", token).await.map(drop)
    }

    pub async fn delete_item(&self, token: &str, id: &str) -> Result<(), NbError> {
        if !is_safe_token(id) {
            return Err(NbError::Status(400, "id inválido".into()));
        }
        self.call(reqwest::Method::DELETE, &format!("/1/song_requests/queue/{id}"), token).await.map(drop)
    }

    /// Leva o item para o topo da fila (`POST /queue/:id/promote`).
    pub async fn promote(&self, token: &str, id: &str) -> Result<(), NbError> {
        if !is_safe_token(id) || id.len() > 64 {
            return Err(NbError::Status(400, "id inválido".into()));
        }
        self.call(reqwest::Method::POST, &format!("/1/song_requests/queue/{id}/promote"), token).await.map(drop)
    }

    /// Só no teste ao vivo da v1.6.0: pede uma música na fila do canal
    /// (`POST /1/song_requests/queue {q}`) e devolve o item criado.
    #[cfg(test)]
    pub async fn add_for_test(&self, token: &str, q: &str) -> Result<QueueItem, NbError> {
        let resp = self
            .http
            .post(format!("{}/1/song_requests/queue", self.base))
            .header(AUTHORIZATION, bearer(token))
            .form(&[("q", q)])
            .timeout(TIMEOUT)
            .send()
            .await
            .map_err(net)?;
        let v = check(resp).await?;
        v.get("item").and_then(parse_item).ok_or_else(|| NbError::Status(200, "resposta sem item".into()))
    }

    /// Só no diagnóstico ao vivo da v1.8.0: `POST /1/song_requests/queue/play`
    /// ("Resumes the current playing queue item") — começa a fila sem o player?
    #[cfg(test)]
    pub async fn play_for_test(&self, token: &str) -> Result<(), NbError> {
        self.call(reqwest::Method::POST, "/1/song_requests/queue/play", token).await.map(drop)
    }

    /// Itens aleatórios da playlist reserva (só os tocáveis, do YouTube).
    pub async fn playlist_random(&self, token: &str) -> Result<Vec<QueueItem>, NbError> {
        let v = self.call(reqwest::Method::GET, "/1/song_requests/playlist?sort_by=random&limit=10", token).await?;
        Ok(parse_playlist(&v).into_iter().filter(|i| i.video_id.is_some()).collect())
    }

    /// v1.7 ("Testar conexão"): nome de exibição e escopos concedidos ao token.
    pub async fn me_info(&self, token: &str) -> Result<(String, Vec<String>), NbError> {
        let v = self.call(reqwest::Method::GET, "/1/me", token).await?;
        let user = v.get("user");
        let mut name = text(user.and_then(|u| u.get("displayName")), 40);
        if name.is_empty() {
            name = text(user.and_then(|u| u.get("name")), 40);
        }
        let scopes = v
            .pointer("/authorization/scopes")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).map(|s| s.chars().filter(|c| !c.is_control()).take(40).collect()).take(20).collect())
            .unwrap_or_default();
        Ok((name, scopes))
    }

    /// Nome de exibição da conta conectada.
    pub async fn me(&self, token: &str) -> Result<String, NbError> {
        let v = self.call(reqwest::Method::GET, "/1/me", token).await?;
        let user = v.get("user");
        let name = text(user.and_then(|u| u.get("displayName")), 40);
        Ok(if name.is_empty() { text(user.and_then(|u| u.get("name")), 40) } else { name })
    }

    async fn token(&self, form: &[(&str, &str)]) -> Result<TokenSet, NbError> {
        let resp = self
            .http
            .post(format!("{}/oauth2/token", self.base))
            .form(form)
            .timeout(TIMEOUT)
            .send()
            .await
            .map_err(net)?;
        let status = resp.status().as_u16();
        if !(200..300).contains(&status) {
            let raw = crate::util::net::read_capped(resp, MAX_TOKEN_BODY).await.unwrap_or_default();
            let body: Value = serde_json::from_slice(&raw).unwrap_or(Value::Null);
            let msg = crate::util::redact::redact(&text(body.get("message").or(body.get("error_description")).or(body.get("error")), 160));
            return Err(if status == 401 { NbError::Unauthorized } else { NbError::Status(status, msg) });
        }
        // O corpo tem os tokens: a cópia em `Vec` é zerada depois do parse.
        let mut raw = match crate::util::net::read_capped(resp, MAX_TOKEN_BODY).await {
            Ok(b) => b,
            Err(crate::util::net::CappedError::Net(e)) => return Err(net(e)),
            Err(e) => return Err(NbError::Status(status, e.to_string())),
        };
        let parsed = serde_json::from_slice::<TokenSet>(&raw);
        raw.zeroize();
        let t = parsed.map_err(|_| NbError::Status(status, "resposta de token inválida".into()))?;
        if t.access_token.is_empty() {
            return Err(NbError::Status(status, "resposta sem access_token".into()));
        }
        Ok(t)
    }

    /// Código de autorização → tokens (`grant_type=authorization_code`).
    pub async fn exchange_code(&self, c: &ClientCreds<'_>, code: &str) -> Result<TokenSet, NbError> {
        self.token(&[
            ("client_id", c.client_id),
            ("client_secret", c.client_secret),
            ("grant_type", "authorization_code"),
            ("redirect_uri", c.redirect_uri),
            ("code", code),
        ])
        .await
    }

    /// Renova (o refresh token é de uso único: o novo substitui o antigo).
    pub async fn refresh(&self, c: &ClientCreds<'_>, refresh_token: &str) -> Result<TokenSet, NbError> {
        self.token(&[
            ("client_id", c.client_id),
            ("client_secret", c.client_secret),
            ("grant_type", "refresh_token"),
            ("redirect_uri", c.redirect_uri),
            ("refresh_token", refresh_token),
        ])
        .await
    }

    /// Revoga o token ao desconectar (melhor esforço).
    pub async fn revoke(&self, token: &str) {
        let r = self.http.post(format!("{}/oauth2/token/revoke", self.base)).form(&[("token", token)]).timeout(TIMEOUT).send().await;
        if let Err(e) = r {
            tracing::debug!("revogar token do Nightbot: {}", e.without_url());
        }
    }
}

/// v2.0: comando personalizado e envio ao chat (rotas e escopos documentados em
/// api-docs.nightbot.tv). O 403 destes endpoints é "falta o escopo" ([`NbError::Scope`]):
/// um token antigo, autorizado só para pedidos de música, continua valendo para o
/// Song Request.
impl NightbotApi {
    async fn scoped(&self, method: reqwest::Method, path: &str, token: &str, form: Option<&[(&str, &str)]>, scope: &'static str) -> Result<Value, NbError> {
        let mut req = self.http.request(method, format!("{}{path}", self.base)).header(AUTHORIZATION, bearer(token)).timeout(TIMEOUT);
        if let Some(form) = form {
            req = req.form(form);
        }
        let resp = req.send().await.map_err(net)?;
        if resp.status().as_u16() == 403 {
            return Err(NbError::Scope(scope));
        }
        check(resp).await
    }

    /// Comandos personalizados do canal (`GET /1/commands`, escopo `commands`); ids
    /// validados (viram caminho de URL), nomes sem controles, no máximo 1000.
    pub async fn commands(&self, token: &str) -> Result<Vec<CustomCommand>, NbError> {
        let v = self.scoped(reqwest::Method::GET, "/1/commands", token, None, COMMANDS_SCOPE).await?;
        let list = v.get("commands").and_then(Value::as_array).ok_or_else(|| NbError::Status(200, "resposta inválida dos comandos".into()))?;
        Ok(list
            .iter()
            .take(1000)
            .filter_map(|c| {
                let id = c.get("_id").and_then(Value::as_str).filter(|id| is_safe_token(id) && id.len() <= 64)?;
                Some(CustomCommand { id: id.to_owned(), name: text(c.get("name"), 64) })
            })
            .collect())
    }

    /// Cria o comando (`POST /1/commands`; os 4 campos são obrigatórios). Espera de
    /// 5 s entre usos (anti-spam no chat) e liberado para todos. Devolve o `_id`.
    pub async fn create_command(&self, token: &str, name: &str, message: &str) -> Result<String, NbError> {
        let form = [("name", name), ("message", message), ("coolDown", "5"), ("userLevel", "everyone")];
        let v = self.scoped(reqwest::Method::POST, "/1/commands", token, Some(&form), COMMANDS_SCOPE).await?;
        v.pointer("/command/_id")
            .and_then(Value::as_str)
            .filter(|id| is_safe_token(id) && id.len() <= 64)
            .map(str::to_owned)
            .ok_or_else(|| NbError::Status(200, "resposta sem o comando criado".into()))
    }

    /// Troca só o `message` do comando (`PUT /1/commands/:id`; atualização parcial).
    pub async fn update_command(&self, token: &str, id: &str, message: &str) -> Result<(), NbError> {
        if !is_safe_token(id) || id.len() > 64 {
            return Err(NbError::Status(400, "id inválido".into()));
        }
        self.scoped(reqwest::Method::PUT, &format!("/1/commands/{id}"), token, Some(&[("message", message)]), COMMANDS_SCOPE).await.map(drop)
    }

    /// Mensagem no chat como Nightbot (`POST /1/channel/send`, escopo `channel_send`;
    /// documentado: 1 pedido a cada 5 s, senão 429).
    pub async fn channel_send(&self, token: &str, message: &str) -> Result<(), NbError> {
        self.scoped(reqwest::Method::POST, "/1/channel/send", token, Some(&[("message", message)]), CHANNEL_SEND_SCOPE).await.map(drop)
    }
}

/// Só no teste ao vivo da v2.0 (`live_nightbot_v20_now_command`): ler a mensagem
/// gravada no servidor e apagar o comando de teste no fim.
#[cfg(test)]
impl NightbotApi {
    /// `GET /1/commands/:id` → (nome, mensagem).
    pub async fn command_for_test(&self, token: &str, id: &str) -> Result<(String, String), NbError> {
        assert!(is_safe_token(id) && id.len() <= 64, "id inválido");
        let v = self.scoped(reqwest::Method::GET, &format!("/1/commands/{id}"), token, None, COMMANDS_SCOPE).await?;
        let field = |k: &str| v.pointer(&format!("/command/{k}")).and_then(Value::as_str).map(str::to_owned);
        Ok((field("name").unwrap_or_default(), field("message").ok_or_else(|| NbError::Status(200, "resposta sem o comando".into()))?))
    }

    /// `DELETE /1/commands/:id`.
    pub async fn delete_command_for_test(&self, token: &str, id: &str) -> Result<(), NbError> {
        assert!(is_safe_token(id) && id.len() <= 64, "id inválido");
        self.scoped(reqwest::Method::DELETE, &format!("/1/commands/{id}"), token, None, COMMANDS_SCOPE).await.map(drop)
    }
}

/// URL de autorização (escopos pedidos + `state` anti-CSRF). `base` =
/// [`AUTHORIZE_URL`] (o teste E2E usa um servidor local); `scopes` =
/// [`scopes_for`] (v2.0: os extras só com o recurso ligado).
pub fn authorize_url(base: &str, client_id: &str, redirect_uri: &str, state: &str, scopes: &str) -> String {
    let mut u = reqwest::Url::parse(base).unwrap_or_else(|_| reqwest::Url::parse(AUTHORIZE_URL).expect("URL fixa"));
    u.query_pairs_mut()
        .append_pair("response_type", "code")
        .append_pair("client_id", client_id)
        .append_pair("redirect_uri", redirect_uri)
        .append_pair("scope", scopes)
        .append_pair("state", state);
    u.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> Value {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name);
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    #[test]
    fn parses_queue_fixture() {
        let q = parse_queue(&fixture("nightbot_queue.json"));
        assert!(q.requests_enabled);
        let cur = q.current.as_ref().unwrap();
        assert_eq!(cur.id, "56f2e6a18bc4c0c84fca9dd1");
        assert_eq!(cur.video_id.as_deref(), Some("dQw4w9WgXcQ"));
        assert_eq!(cur.user.as_deref(), Some("Espectador1"));
        assert_eq!(cur.duration, Some(Duration::from_secs(213)));
        // 4 itens: 1 SoundCloud (não tocável), 1 com id inválido (descartado), 1 sem usuário.
        assert_eq!(q.queue.len(), 3);
        assert_eq!(q.queue[0].user.as_deref(), Some("fulano_123"), "sem displayName usa name");
        assert!(q.queue[1].video_id.is_none(), "SoundCloud");
        assert_eq!(q.queue[2].title, "kJQP7kiw5Fk", "sem título usa o videoId");
        let t = cur.to_track(RequestSource::Current).unwrap();
        assert_eq!(t.request.as_ref().unwrap().label().as_deref(), Some("Pedido por @Espectador1"));
        assert_eq!(t.now_playing_line(), "Never Gonna Give You Up - Rick Astley (Pedido por @Espectador1)");
        assert!(crate::util::validate::is_allowed_image_url(t.thumbnail.as_deref().unwrap()));
        assert!(q.queue[1].to_track(RequestSource::Queue).is_none());
    }

    #[test]
    fn parses_playlist_fixture_and_hostile_values() {
        let p = parse_playlist(&fixture("nightbot_playlist.json"));
        assert_eq!(p.len(), 3);
        assert_eq!(p.iter().filter(|i| i.video_id.is_some()).count(), 2, "SoundCloud não toca");
        assert!(p.iter().all(|i| i.user.is_none()));
        for v in [
            serde_json::json!(null),
            serde_json::json!({"queue": "x", "_currentSong": 5}),
            serde_json::json!({"queue": [{"_id": "../x", "track": {}}, {"_id": "a", "track": {"duration": 1e300, "providerId": "dQw4w9WgXcQ", "provider": "youtube"}}]}),
            serde_json::json!({"queue": [{"_id": "b", "track": {"title": "\u{0}\u{202e}x", "duration": -5}, "user": {"displayName": 7}}]}),
        ] {
            let q = parse_queue(&v);
            for i in q.queue.iter().chain(q.current.iter()) {
                assert!(is_safe_token(&i.id));
                assert!(i.duration.is_none_or(|d| d < Duration::from_secs(86_400)));
                assert!(!i.title.chars().any(char::is_control));
            }
        }
    }

    #[test]
    fn authorize_url_is_encoded() {
        let u = authorize_url(AUTHORIZE_URL, "abc", "http://localhost:53682/callback", "st4te", SCOPES);
        assert!(u.starts_with("https://api.nightbot.tv/oauth2/authorize?response_type=code&client_id=abc&redirect_uri=http%3A%2F%2Flocalhost%3A53682%2Fcallback"));
        assert!(u.contains("scope=song_requests+song_requests_queue+song_requests_playlist&"));
        assert!(u.ends_with("state=st4te"));
        // v2.0: os escopos extras só entram com o recurso ligado.
        assert_eq!(scopes_for(false, false), SCOPES);
        assert_eq!(scopes_for(true, false), format!("{SCOPES} commands"));
        assert_eq!(scopes_for(false, true), format!("{SCOPES} channel_send"));
        let u = authorize_url(AUTHORIZE_URL, "abc", "http://localhost:53682/callback", "st4te", &scopes_for(true, true));
        assert!(u.contains("scope=song_requests+song_requests_queue+song_requests_playlist+commands+channel_send&"));
    }

    #[test]
    fn token_debug_hides_secrets() {
        let t = TokenSet { access_token: "SEGREDO".into(), refresh_token: "OUTRO".into(), expires_in: 10, scope: "s".into() };
        let d = format!("{t:?}");
        assert!(!d.contains("SEGREDO") && !d.contains("OUTRO"), "{d}");
        let h = bearer("abc");
        assert!(h.is_sensitive());
        assert!(!format!("{h:?}").contains("abc"));
    }
}
