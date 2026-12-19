//! Cliente HTTP do InnerTube `WEB_REMIX`: leitura (browse/search/next) e
//! mutações da conta (playlists, curtidas, biblioteca, inscrições).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};

use anyhow::{anyhow, bail, ensure, Context, Result};
use reqwest::header::{HeaderValue, ACCEPT_LANGUAGE, AUTHORIZATION, COOKIE, ORIGIN, REFERER};
use serde_json::{json, Value};

use super::auth_header::sapisid_hash;
use super::context::{ClientConfig, CLIENT_ID};
use super::parser;
use crate::auth::session::Session;
use crate::cache::url_cache::now_unix;
use crate::models::{
    AccountInfo, BrowseTarget, Continuation, LibrarySort, LibraryTab, LikeStatus, Lyrics, Page, PageChunk, PlayerMeta,
    Privacy, Related, SearchResults, Suggestions, WatchInfo, WatchQueue,
};
use crate::util::validate::{is_safe_token, is_video_id};

pub const YTM_ORIGIN: &str = "https://music.youtube.com";

/// `params` do `playlist/create` (valores do `createPlaylistDialogRenderer` de 29/11/2026).
const COLLAB_ENABLED_PARAMS: &str = "KAE=";
const COLLAB_DISABLED_PARAMS: &str = "KAA=";

/// Cliente InnerTube compartilhado (thread-safe; a sessão pode ser trocada em runtime).
pub struct InnerTube {
    http: reqwest::Client,
    session: RwLock<Option<Arc<Session>>>,
    cfg: RwLock<ClientConfig>,
    /// `signatureTimestamp` do player JS atual (o endpoint `player` exige).
    sts: tokio::sync::Mutex<Option<u32>>,
    /// Há sessão, mas o YouTube passou a tratar os pedidos como visitante
    /// (`logged_in=0`) ou recusou a autenticação (HTTP 401): cookies expirados.
    session_expired: AtomicBool,
    /// Testes: resposta fixa de [`Self::reachable`].
    #[cfg(test)]
    pub(crate) reachable_for_test: RwLock<Option<bool>>,
}

/// Corpo em UTF-8 com teto ([`crate::util::net::MAX_YOUTUBE_BODY`]).
async fn read_text(resp: reqwest::Response) -> Result<String> {
    let body = crate::util::net::read_capped(resp, crate::util::net::MAX_YOUTUBE_BODY).await?;
    Ok(String::from_utf8(body).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()))
}

/// Cliente usado num request. O móvel só serve para letras com tempo.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ClientKind {
    WebRemix,
    /// Anônimo (sem cookies): `timedLyricsModel` só vem para clientes móveis.
    AndroidMusic,
    /// v2.1.4: `WEB_REMIX` sem cookies nem `visitorData`: a busca do clipe não entra no
    /// histórico de buscas da conta.
    Visitor,
    /// v2.1.4: site do YouTube, também anônimo: título original e selo do canal.
    Web,
}

/// `params` da busca filtrada em **Vídeos**.
const VIDEOS_FILTER: &str = "EgWKAQIQAWoMEA4QChADEAQQCRAF";
/// Só o título e quem publicou: ~2 KB no lugar dos ~450 KB do `next` inteiro.
const UPLOAD_FIELDS: &str = "contents.twoColumnWatchNextResults.results.results.contents.videoPrimaryInfoRenderer.title,\
contents.twoColumnWatchNextResults.results.results.contents.videoSecondaryInfoRenderer.owner.videoOwnerRenderer.title,\
contents.twoColumnWatchNextResults.results.results.contents.videoSecondaryInfoRenderer.owner.videoOwnerRenderer.badges";

const ANDROID_MUSIC_VERSION: &str = "7.21.50";

/// Prazo da sonda de conexão ([`InnerTube::reachable`]).
const PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(6);

impl InnerTube {
    pub fn new(http: reqwest::Client, hl: &str, gl: &str) -> Self {
        Self {
            http,
            session: RwLock::new(None),
            cfg: RwLock::new(ClientConfig::new(hl, gl)),
            sts: tokio::sync::Mutex::new(None),
            session_expired: AtomicBool::new(false),
            #[cfg(test)]
            reachable_for_test: RwLock::default(),
        }
    }

    /// A sessão salva deixou de valer (a UI oferece renovar o login).
    pub fn session_expired(&self) -> bool {
        self.session_expired.load(Ordering::Acquire) && self.logged_in()
    }

    fn mark_expired(&self, endpoint: &str) {
        if self.logged_in() && !self.session_expired.swap(true, Ordering::AcqRel) {
            tracing::warn!("sessão expirada detectada em /{endpoint}");
        }
    }

    pub fn http(&self) -> &reqwest::Client {
        &self.http
    }

    pub fn set_session(&self, session: Option<Arc<Session>>) {
        *self.session.write().unwrap() = session;
        self.session_expired.store(false, Ordering::Release);
        // visitorData pertence à identidade anterior.
        self.cfg.write().unwrap().visitor_data = None;
    }

    pub fn session(&self) -> Option<Arc<Session>> {
        self.session.read().unwrap().clone()
    }

    pub fn logged_in(&self) -> bool {
        self.session.read().unwrap().is_some()
    }

    fn accept_language(&self) -> String {
        let cfg = self.cfg.read().unwrap();
        format!("{}-{},{};q=0.9,en;q=0.8", cfg.hl, cfg.gl, cfg.hl)
    }

    fn cookie_header(&self) -> HeaderValue {
        match self.session() {
            Some(s) => sensitive(s.cookie_header()),
            // Sem conta: evita a tela de consentimento (EU) para o visitante anônimo.
            None => HeaderValue::from_static("SOCS=CAI"),
        }
    }

    /// v2.1.1: o YouTube Music responde? (`generate_204`, sem corpo, cookies nem conta.)
    /// Qualquer resposta HTTP vale: a pergunta é sobre a rede, não sobre o conteúdo.
    pub async fn reachable(&self) -> bool {
        #[cfg(test)]
        if let Some(ok) = *self.reachable_for_test.read().unwrap() {
            return ok;
        }
        let req = self.http.get(format!("{YTM_ORIGIN}/generate_204")).timeout(PROBE_TIMEOUT);
        match req.send().await {
            Ok(_) => true,
            Err(e) => {
                tracing::debug!("sonda de conexão: {}", crate::util::redact::error(&anyhow::Error::new(e.without_url())));
                false
            }
        }
    }

    /// Lê `INNERTUBE_CLIENT_VERSION` e `VISITOR_DATA` do `ytcfg` da página,
    /// para não depender de uma versão de cliente fixa no código.
    pub async fn bootstrap(&self) -> Result<()> {
        let resp = self
            .http
            .get(YTM_ORIGIN)
            .header(ACCEPT_LANGUAGE, self.accept_language())
            .header(COOKIE, self.cookie_header())
            .send()
            .await
            .map_err(|e| e.without_url())?
            .error_for_status()
            .map_err(|e| e.without_url())?;
        let html = read_text(resp).await?;
        let mut cfg = self.cfg.write().unwrap();
        if let Some(v) = extract_ytcfg_str(&html, "INNERTUBE_CLIENT_VERSION") {
            cfg.client_version = v;
        }
        if let Some(v) = extract_ytcfg_str(&html, "VISITOR_DATA") {
            cfg.visitor_data = Some(v);
        }
        cfg.player_js = extract_ytcfg_str(&html, "jsUrl").filter(|u| u.starts_with("/s/player/") && !u.contains(".."));
        tracing::info!(client_version = %cfg.client_version, has_visitor = cfg.visitor_data.is_some(), "InnerTube bootstrap");
        Ok(())
    }

    /// Lê o `signatureTimestamp` do player JS (baixado uma vez por execução).
    async fn signature_timestamp(&self) -> Result<u32> {
        let mut guard = self.sts.lock().await;
        if let Some(s) = *guard {
            return Ok(s);
        }
        if self.cfg.read().unwrap().player_js.is_none() {
            self.bootstrap().await?;
        }
        let js = self.cfg.read().unwrap().player_js.clone().context("ytcfg sem jsUrl")?;
        let resp = self
            .http
            .get(format!("{YTM_ORIGIN}{js}"))
            .send()
            .await
            .map_err(|e| e.without_url())?
            .error_for_status()
            .map_err(|e| e.without_url())?;
        let body = read_text(resp).await?;
        let sts = extract_signature_timestamp(&body).context("signatureTimestamp não encontrado no player JS")?;
        *guard = Some(sts);
        Ok(sts)
    }

    async fn post(&self, endpoint: &str, body: Value, query: &[(&str, &str)]) -> Result<Value> {
        self.post_as(ClientKind::WebRemix, endpoint, body, query).await
    }

    fn auth_headers(&self, mut req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        let (version, visitor) = {
            let cfg = self.cfg.read().unwrap();
            (cfg.client_version.clone(), cfg.visitor_data.clone())
        };
        req = req
            .header("X-Youtube-Client-Name", CLIENT_ID)
            .header("X-Youtube-Client-Version", version)
            .header(ORIGIN, YTM_ORIGIN)
            .header("X-Origin", YTM_ORIGIN)
            .header(REFERER, format!("{YTM_ORIGIN}/"))
            .header(ACCEPT_LANGUAGE, self.accept_language())
            .header(COOKIE, self.cookie_header());
        if let Some(vd) = visitor {
            req = req.header("X-Goog-Visitor-Id", vd);
        }
        if let Some(sapisid) = self.session().as_deref().and_then(Session::sapisid) {
            req = req
                .header(AUTHORIZATION, sensitive(sapisid_hash(sapisid, YTM_ORIGIN, now_unix())))
                .header("X-Goog-AuthUser", "0");
        }
        req
    }

    async fn post_as(&self, client: ClientKind, endpoint: &str, mut body: Value, query: &[(&str, &str)]) -> Result<Value> {
        let mut q: Vec<(&str, &str)> = vec![("prettyPrint", "false")];
        q.extend_from_slice(query);
        let url = format!("{YTM_ORIGIN}/youtubei/v1/{endpoint}");

        let req = match client {
            ClientKind::WebRemix => {
                body["context"] = self.cfg.read().unwrap().context_json();
                self.auth_headers(self.http.post(url).query(&q).json(&body))
            }
            ClientKind::AndroidMusic => {
                let (hl, gl) = {
                    let cfg = self.cfg.read().unwrap();
                    (cfg.hl.clone(), cfg.gl.clone())
                };
                body["context"] = json!({ "client": {
                    "clientName": "ANDROID_MUSIC", "clientVersion": ANDROID_MUSIC_VERSION,
                    "androidSdkVersion": 34, "hl": hl, "gl": gl,
                } });
                self.http
                    .post(url)
                    .query(&q)
                    .json(&body)
                    .header(reqwest::header::USER_AGENT, format!("com.google.android.apps.youtube.music/{ANDROID_MUSIC_VERSION} (Linux; U; Android 14) gzip"))
                    .header("X-Youtube-Client-Name", "21")
                    .header("X-Youtube-Client-Version", ANDROID_MUSIC_VERSION)
                    .header(ACCEPT_LANGUAGE, self.accept_language())
            }
            ClientKind::Visitor | ClientKind::Web => {
                let (hl, gl, version) = {
                    let cfg = self.cfg.read().unwrap();
                    (cfg.hl.clone(), cfg.gl.clone(), cfg.client_version.clone())
                };
                // O site usa a mesma numeração por data, com "2." na frente.
                let (name, id, version) = match client {
                    ClientKind::Web => ("WEB", "1", format!("2.{}", version.split_once('.').map_or("20261201.01.00", |v| v.1))),
                    _ => (super::context::CLIENT_NAME, CLIENT_ID, version),
                };
                body["context"] = json!({ "client": { "clientName": name, "clientVersion": version, "hl": hl, "gl": gl } });
                let req = self
                    .http
                    .post(url)
                    .query(&q)
                    .json(&body)
                    .header(ORIGIN, YTM_ORIGIN)
                    .header("X-Youtube-Client-Name", id)
                    .header("X-Youtube-Client-Version", version)
                    .header(COOKIE, HeaderValue::from_static("SOCS=CAI"))
                    .header(ACCEPT_LANGUAGE, self.accept_language());
                if client == ClientKind::Web { req.header("X-Goog-FieldMask", UPLOAD_FIELDS) } else { req }
            }
        };

        // `without_url`: tokens de continuação na query não vão para mensagens de erro.
        // 502/503/504 e conexão derrubada: 2 novas tentativas curtas (só idempotentes).
        let resp = crate::api::retry::send(req, idempotent(endpoint))
            .await
            .map_err(|e| e.without_url())
            .with_context(|| format!("falha de rede em music.youtube.com/{endpoint}"))?;
        let status = resp.status();
        let text = read_text(resp).await?;
        if status == reqwest::StatusCode::UNAUTHORIZED && client == ClientKind::WebRemix {
            self.mark_expired(endpoint);
        }
        if !status.is_success() {
            // Só a mensagem do servidor (nunca o corpo inteiro).
            let msg = serde_json::from_str::<Value>(&text)
                .ok()
                .and_then(|v| v.pointer("/error/message").and_then(Value::as_str).map(str::to_owned))
                .unwrap_or_default();
            bail!("InnerTube /{endpoint} respondeu HTTP {}: {msg}", status.as_u16());
        }
        let v: Value = serde_json::from_str(&text).with_context(|| format!("JSON inválido em /{endpoint}"))?;
        if client == ClientKind::WebRemix && self.logged_in() && parser::logged_in_flag(&v) == Some(false) {
            self.mark_expired(endpoint);
        }
        Ok(v)
    }

    fn require_auth(&self) -> Result<()> {
        ensure!(self.logged_in(), "faça login para usar a biblioteca");
        Ok(())
    }

    // ---- leitura -------------------------------------------------------------

    /// Qualquer página navegável (Início, Explorar, artista, álbum, playlist...).
    pub async fn browse(&self, target: &BrowseTarget) -> Result<Page> {
        ensure!(is_safe_token(&target.browse_id), "browseId inválido");
        let mut body = json!({ "browseId": target.browse_id });
        if let Some(p) = &target.params {
            ensure!(is_safe_token(p), "params inválido");
            body["params"] = json!(p);
        }
        let v = self.post("browse", body, &[]).await?;
        parser::parse_page(&v)
    }

    /// Testes ao vivo: resposta crua de `browse` (para inspecionar estruturas novas).
    #[cfg(test)]
    pub(crate) async fn browse_raw(&self, browse_id: &str, params: Option<&str>) -> Result<Value> {
        let mut body = json!({ "browseId": browse_id });
        if let Some(p) = params {
            body["params"] = json!(p);
        }
        self.post("browse", body, &[]).await
    }

    /// Página inicial; `params` = chip de humor/atividade selecionado.
    pub async fn home(&self, params: Option<&str>) -> Result<Page> {
        self.browse(&BrowseTarget::with_params("FEmusic_home", params.map(str::to_owned))).await
    }

    async fn continue_raw(&self, endpoint: &str, c: &Continuation) -> Result<Value> {
        match c {
            Continuation::Legacy(t) => {
                self.post(endpoint, json!({}), &[("ctoken", t), ("continuation", t), ("type", "next")]).await
            }
            Continuation::Command(t) => self.post(endpoint, json!({ "continuation": t }), &[]).await,
        }
    }

    /// Próxima página de seções/faixas/itens de uma página de `browse`.
    pub async fn browse_continuation(&self, c: &Continuation) -> Result<PageChunk> {
        Ok(parser::parse_continuation(&self.continue_raw("browse", c).await?))
    }

    /// Busca; `params` = chip de filtro (Músicas, Vídeos, Álbuns...).
    pub async fn search(&self, query: &str, params: Option<&str>) -> Result<SearchResults> {
        let query = query.trim();
        ensure!(!query.is_empty() && query.len() <= 300, "busca vazia ou longa demais");
        let mut body = json!({ "query": query });
        if let Some(p) = params {
            ensure!(is_safe_token(p), "params inválido");
            body["params"] = json!(p);
        }
        parser::parse_search(&self.post("search", body, &[]).await?)
    }

    /// v2.1.4: vídeos para `query` ("Artista Título"), com a classificação do YouTube Music
    /// (sempre anônimo).
    ///
    /// v2.1.5: duas consultas em paralelo, juntas numa lista só. A mesma busca repetida devolve
    /// listas diferentes, e o clipe oficial faltava em 4 de cada 10 vezes (12 músicas, 4 vezes
    /// cada: 29 de 48); com "official video" no fim vem em 44 de 48, mas algumas músicas
    /// brasileiras só aparecem sem isso. Nada aqui é critério: quem decide é `api::clip`.
    pub async fn clip_search(&self, query: &str) -> Result<Vec<crate::api::clip::Candidate>> {
        let query = query.trim();
        ensure!(!query.is_empty() && query.len() <= 600, "busca vazia ou longa demais");
        let ask = |query: String| async move {
            let body = json!({ "query": query, "params": VIDEOS_FILTER });
            parser::parse_clip_search(&self.post_as(ClientKind::Visitor, "search", body, &[]).await?)
        };
        let (mut list, plain) = tokio::try_join!(ask(format!("{query} official video")), ask(query.to_owned()))?;
        list.extend(plain);
        Ok(list)
    }

    /// v2.1.4: título original do vídeo, canal que publicou e o selo dele (sempre anônimo).
    pub async fn video_upload(&self, video_id: &str) -> Result<crate::api::clip::Upload> {
        ensure!(is_video_id(video_id), "videoId inválido");
        let v = self.post_as(ClientKind::Web, "next", json!({ "videoId": video_id }), &[]).await?;
        parser::parse_upload(&v).context("o YouTube não informou o canal do vídeo")
    }

    #[cfg(test)]
    pub(crate) async fn search_raw(&self, query: &str) -> Result<Value> {
        self.post("search", json!({ "query": query }), &[]).await
    }

    pub async fn search_continuation(&self, c: &Continuation) -> Result<SearchResults> {
        Ok(parser::parse_search_continuation(&self.continue_raw("search", c).await?))
    }

    /// Autocomplete (`music/get_search_suggestions`).
    pub async fn suggestions(&self, input: &str) -> Result<Suggestions> {
        let input = input.trim();
        if input.is_empty() {
            return Ok(Suggestions::default());
        }
        let v = self.post("music/get_search_suggestions", json!({ "input": input }), &[]).await?;
        Ok(parser::parse_suggestions(&v))
    }

    /// Abas da biblioteca sincronizadas com a conta.
    pub async fn library(&self, tab: LibraryTab, sort: LibrarySort) -> Result<Page> {
        self.require_auth()?;
        let params = tab.sortable().then(|| sort.params().to_owned());
        self.browse(&BrowseTarget::with_params(tab.browse_id(), params)).await
    }

    fn next_body(video_id: Option<&str>, playlist_id: Option<&str>, params: Option<&str>) -> Result<Value> {
        let mut body = json!({
            "enablePersistentPlaylistPanel": true,
            "isAudioOnly": true,
            "tunerSettingValue": "AUTOMIX_SETTING_NORMAL",
            "watchEndpointMusicSupportedConfigs": { "watchEndpointMusicConfig": {
                "hasPersistentPlaylistPanel": true, "musicVideoType": "MUSIC_VIDEO_TYPE_ATV" } },
        });
        match (video_id, playlist_id) {
            (None, None) => bail!("nada para reproduzir"),
            (Some(v), None) => {
                ensure!(is_video_id(v), "videoId inválido");
                body["videoId"] = json!(v);
                // Faixa avulsa = rádio/automix da faixa, como no site.
                body["playlistId"] = json!(format!("RDAMVM{v}"));
            }
            (v, Some(p)) => {
                if let Some(v) = v {
                    ensure!(is_video_id(v), "videoId inválido");
                    body["videoId"] = json!(v);
                }
                let p = p.strip_prefix("VL").unwrap_or(p);
                ensure!(is_safe_token(p), "playlistId inválido");
                body["playlistId"] = json!(p);
            }
        }
        if let Some(p) = params {
            ensure!(is_safe_token(p), "params inválido");
            body["params"] = json!(p);
        }
        Ok(body)
    }

    /// Fila de reprodução ("A seguir") via endpoint `next`, igual ao site.
    /// Sem playlist, usa o rádio da faixa (`RDAMVM<videoId>`).
    pub async fn watch_queue(
        &self,
        video_id: Option<&str>,
        playlist_id: Option<&str>,
        params: Option<&str>,
    ) -> Result<WatchQueue> {
        let v = self.post("next", Self::next_body(video_id, playlist_id, params)?, &[]).await?;
        let q = parser::parse_watch_queue(&v);
        if q.tracks.is_empty() {
            bail!("a fila retornada está vazia");
        }
        Ok(q)
    }

    /// Mais faixas do rádio/mix (fila infinita).
    pub async fn watch_continuation(&self, token: &str) -> Result<WatchQueue> {
        ensure!(is_safe_token(token), "continuação inválida");
        let body = json!({
            "enablePersistentPlaylistPanel": true,
            "isAudioOnly": true,
            "continuation": token,
        });
        Ok(parser::parse_watch_continuation(&self.post("next", body, &[]).await?))
    }

    /// Abas (letras/relacionados), avaliação na conta e versão Música/Vídeo da faixa.
    pub async fn watch_info(&self, video_id: &str, playlist_id: Option<&str>) -> Result<WatchInfo> {
        let v = self.post("next", Self::next_body(Some(video_id), playlist_id, None)?, &[]).await?;
        Ok(parser::parse_watch_info(&v, video_id))
    }

    /// Letra da faixa (`browse` com `MPLY…`): primeiro a versão com tempo
    /// (cliente móvel), depois o texto puro do `WEB_REMIX`.
    pub async fn lyrics(&self, browse_id: &str) -> Result<Option<Lyrics>> {
        ensure!(browse_id.starts_with("MPLY") && is_safe_token(browse_id), "browseId de letra inválido");
        let body = json!({ "browseId": browse_id });
        let timed = match self.post_as(ClientKind::AndroidMusic, "browse", body.clone(), &[]).await {
            Ok(v) => parser::parse_lyrics_timed(&v),
            Err(e) => {
                tracing::debug!("letra com tempo indisponível: {}", crate::util::redact::error(&e));
                None
            }
        };
        if timed.as_ref().is_some_and(|l| l.synced) {
            return Ok(timed);
        }
        let plain = parser::parse_lyrics_plain(&self.post("browse", body, &[]).await?);
        Ok(plain.or(timed))
    }

    /// Aba "Relacionados" (`browse` com `MPTR…`).
    pub async fn related(&self, browse_id: &str) -> Result<Related> {
        ensure!(browse_id.starts_with("MPTR") && is_safe_token(browse_id), "browseId de relacionados inválido");
        Ok(parser::parse_related(&self.post("browse", json!({ "browseId": browse_id }), &[]).await?))
    }

    /// Metadados do `player`: `loudnessDb` e URLs de telemetria (o stream vem do yt-dlp).
    pub async fn player_meta(&self, video_id: &str) -> Result<PlayerMeta> {
        ensure!(is_video_id(video_id), "videoId inválido");
        let sts = self.signature_timestamp().await?;
        let body = json!({
            "videoId": video_id,
            "playbackContext": { "contentPlaybackContext": { "signatureTimestamp": sts } },
            "racyCheckOk": true,
            "contentCheckOk": true,
        });
        let v = self.post("player", body, &[]).await?;
        if let Err(reason) = parser::playability_ok(&v) {
            // Áudio ainda pode vir do yt-dlp; só a telemetria/normalização ficam sem dados.
            tracing::debug!("player {video_id}: {reason}");
        }
        Ok(parser::parse_player_meta(&v))
    }

    /// Envia `stats/playback` (entra no histórico do YouTube Music da conta).
    pub async fn report_playback(&self, meta: &PlayerMeta, cpn: &str) -> Result<()> {
        self.require_auth()?;
        let url = meta.playback_url.as_deref().context("sem URL de telemetria")?;
        let cver = self.cfg.read().unwrap().client_version.clone();
        self.stats_ping(url, &[("ver", "2"), ("c", "WEB_REMIX"), ("cver", &cver), ("cpn", cpn), ("cmt", "0"), ("fmt", "140")])
            .await
    }

    /// Envia `stats/watchtime` com o tempo ouvido (alimenta as recomendações).
    pub async fn report_watchtime(&self, meta: &PlayerMeta, cpn: &str, listened_secs: f64, finished: bool) -> Result<()> {
        self.require_auth()?;
        let url = meta.watchtime_url.as_deref().context("sem URL de telemetria")?;
        let cver = self.cfg.read().unwrap().client_version.clone();
        let et = format!("{:.3}", listened_secs.max(0.0));
        let mut q: Vec<(&str, &str)> =
            vec![("ver", "2"), ("c", "WEB_REMIX"), ("cver", &cver), ("cpn", cpn), ("st", "0"), ("et", &et), ("cmt", &et)];
        q.push(("state", if finished { "ended" } else { "playing" }));
        if finished {
            q.push(("final", "1"));
        }
        self.stats_ping(url, &q).await
    }

    async fn stats_ping(&self, base: &str, query: &[(&str, &str)]) -> Result<()> {
        let url = stats_url(base).context("URL de telemetria fora do domínio esperado")?;
        let resp = self.auth_headers(self.http.get(url).query(query)).send().await.map_err(|e| e.without_url())?;
        ensure!(resp.status().is_success(), "telemetria respondeu HTTP {}", resp.status().as_u16());
        Ok(())
    }

    pub async fn account_info(&self) -> Result<AccountInfo> {
        let v = self.post("account/account_menu", json!({}), &[]).await?;
        parser::parse_account(&v).ok_or_else(|| {
            self.mark_expired("account/account_menu");
            anyhow!("sessão não reconhecida pelo YouTube Music")
        })
    }

    // ---- mutações (sincronizadas com a conta) ---------------------------------

    async fn mutate(&self, endpoint: &str, body: Value) -> Result<Value> {
        self.require_auth()?;
        let v = self.post(endpoint, body, &[]).await?;
        ensure!(parser::mutation_ok(&v), "o YouTube Music recusou a alteração");
        Ok(v)
    }

    /// `collaborative`: playlist conjunta (o diálogo oficial manda `params` =
    /// `createPlaylistParamsCollaborationEnabled`, "KAE=", em vez de "KAA=").
    pub async fn create_playlist(
        &self,
        title: &str,
        description: &str,
        privacy: Privacy,
        video_ids: &[String],
        collaborative: bool,
    ) -> Result<String> {
        let title = validate_title(title)?;
        let mut body = json!({
            "title": title,
            "description": strip_tags(description),
            "privacyStatus": privacy.api(),
            "params": if collaborative { COLLAB_ENABLED_PARAMS } else { COLLAB_DISABLED_PARAMS },
        });
        if !video_ids.is_empty() {
            ensure!(video_ids.iter().all(|v| is_video_id(v)), "videoId inválido");
            body["videoIds"] = json!(video_ids);
        }
        let v = self.mutate("playlist/create", body).await?;
        parser::parse_created_playlist(&v).ok_or_else(|| anyhow!("playlist criada sem id"))
    }

    /// Página da playlist no site (o painel "Colaborar" com o link de convite só
    /// existe lá: o conteúdo dele é carregado sob demanda pelo cliente web).
    pub fn playlist_web_url(playlist_id: &str) -> Option<String> {
        let id = playlist_id.strip_prefix("VL").unwrap_or(playlist_id);
        is_safe_token(id).then(|| format!("https://music.youtube.com/playlist?list={id}"))
    }

    pub async fn edit_playlist(
        &self,
        playlist_id: &str,
        title: Option<&str>,
        description: Option<&str>,
        privacy: Option<Privacy>,
    ) -> Result<()> {
        let mut actions = Vec::new();
        if let Some(t) = title {
            actions.push(json!({ "action": "ACTION_SET_PLAYLIST_NAME", "playlistName": validate_title(t)? }));
        }
        if let Some(d) = description {
            actions.push(json!({ "action": "ACTION_SET_PLAYLIST_DESCRIPTION", "playlistDescription": strip_tags(d) }));
        }
        if let Some(p) = privacy {
            actions.push(json!({ "action": "ACTION_SET_PLAYLIST_PRIVACY", "playlistPrivacy": p.api() }));
        }
        ensure!(!actions.is_empty(), "nada para alterar");
        self.edit_playlist_actions(playlist_id, actions).await
    }

    pub async fn add_to_playlist(&self, playlist_id: &str, video_ids: &[String]) -> Result<()> {
        ensure!(!video_ids.is_empty() && video_ids.iter().all(|v| is_video_id(v)), "videoId inválido");
        let actions = video_ids
            .iter()
            .map(|v| json!({ "action": "ACTION_ADD_VIDEO", "addedVideoId": v, "dedupeOption": "DEDUPE_OPTION_SKIP" }))
            .collect();
        self.edit_playlist_actions(playlist_id, actions).await
    }

    /// `items`: (videoId, setVideoId) — o setVideoId vem da página da playlist.
    pub async fn remove_from_playlist(&self, playlist_id: &str, items: &[(String, String)]) -> Result<()> {
        ensure!(!items.is_empty(), "nada para remover");
        let mut actions = Vec::with_capacity(items.len());
        for (video, set) in items {
            ensure!(is_video_id(video) && is_safe_token(set), "item de playlist inválido");
            actions.push(json!({ "action": "ACTION_REMOVE_VIDEO", "removedVideoId": video, "setVideoId": set }));
        }
        self.edit_playlist_actions(playlist_id, actions).await
    }

    async fn edit_playlist_actions(&self, playlist_id: &str, actions: Vec<Value>) -> Result<()> {
        let id = playlist_id.strip_prefix("VL").unwrap_or(playlist_id);
        ensure!(is_safe_token(id), "playlistId inválido");
        self.mutate("browse/edit_playlist", json!({ "playlistId": id, "actions": actions })).await?;
        Ok(())
    }

    pub async fn delete_playlist(&self, playlist_id: &str) -> Result<()> {
        let id = playlist_id.strip_prefix("VL").unwrap_or(playlist_id);
        ensure!(is_safe_token(id), "playlistId inválido");
        self.mutate("playlist/delete", json!({ "playlistId": id })).await?;
        Ok(())
    }

    /// Salvar/remover álbum ou playlist da biblioteca.
    pub async fn set_in_library(&self, playlist_id: &str, saved: bool) -> Result<()> {
        let id = playlist_id.strip_prefix("VL").unwrap_or(playlist_id);
        ensure!(is_safe_token(id), "playlistId inválido");
        let ep = if saved { "like/like" } else { "like/removelike" };
        self.mutate(ep, json!({ "target": { "playlistId": id } })).await?;
        Ok(())
    }

    /// Gostei / Não gostei / neutro (`like/like`, `like/dislike`, `like/removelike`).
    /// "Gostei" coloca a faixa em "Músicas curtidas".
    pub async fn set_like(&self, video_id: &str, status: LikeStatus) -> Result<()> {
        ensure!(is_video_id(video_id), "videoId inválido");
        let ep = match status {
            LikeStatus::Like => "like/like",
            LikeStatus::Dislike => "like/dislike",
            LikeStatus::Indifferent => "like/removelike",
        };
        self.mutate(ep, json!({ "target": { "videoId": video_id } })).await?;
        Ok(())
    }

    /// Voto numa faixa de playlist colaborativa (`feedbackToken` do `votingViewModel`):
    /// `POST feedback {feedbackTokens: [token]}`, o mesmo do cliente web.
    pub async fn send_feedback(&self, token: &str) -> Result<()> {
        ensure!(is_safe_token(token), "token de voto inválido");
        let v = self.mutate("feedback", json!({ "feedbackTokens": [token], "isFeedbackTokenUnencrypted": false, "shouldMerge": false })).await?;
        // `feedbackResponses[].isProcessed = false` = o servidor recusou.
        let refused = v
            .get("feedbackResponses")
            .and_then(Value::as_array)
            .is_some_and(|a| a.iter().any(|r| r.get("isProcessed").and_then(Value::as_bool) == Some(false)));
        ensure!(!refused, "o YouTube Music não registrou o voto");
        Ok(())
    }

    pub async fn set_subscribed(&self, channel_id: &str, subscribed: bool) -> Result<()> {
        ensure!(is_safe_token(channel_id), "channelId inválido");
        let ep = if subscribed { "subscription/subscribe" } else { "subscription/unsubscribe" };
        self.mutate(ep, json!({ "channelIds": [channel_id] })).await?;
        Ok(())
    }
}

/// O YouTube Music quebra com `<`/`>` no título (mesma regra do ytmusicapi).
/// Pode repetir depois de um 502/503/504? Criar playlist e editar (adicionar faixa)
/// não: o gateway pode ter repassado o pedido, e repetir duplicaria.
pub(crate) fn idempotent(endpoint: &str) -> bool {
    // `feedback` alterna o voto: repetir depois de um 502 poderia desfazê-lo.
    !matches!(endpoint, "playlist/create" | "browse/edit_playlist" | "feedback")
}

fn validate_title(t: &str) -> Result<String> {
    let t = t.trim();
    ensure!(!t.is_empty(), "o título não pode ficar vazio");
    ensure!(t.chars().count() <= 150, "título longo demais (máx. 150)");
    ensure!(!t.contains(['<', '>']), "o título não pode conter < ou >");
    Ok(t.to_owned())
}

/// Descrições não aceitam HTML.
fn strip_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for c in s.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    out.chars().take(5000).collect()
}

/// `signatureTimestamp:20779` no player JS.
fn extract_signature_timestamp(js: &str) -> Option<u32> {
    ["signatureTimestamp:", "sts:"].iter().find_map(|needle| {
        js.match_indices(needle).find_map(|(i, _)| {
            let digits: String = js[i + needle.len()..].chars().take_while(char::is_ascii_digit).collect();
            (digits.len() == 5).then(|| digits.parse().ok()).flatten()
        })
    })
}

/// URLs de telemetria do `player` (s.youtube.com) vão para music.youtube.com,
/// onde valem os cookies da sessão. Qualquer outro host é recusado.
fn stats_url(base: &str) -> Option<String> {
    const PREFIXES: &[&str] = &["https://s.youtube.com/api/stats/", "https://www.youtube.com/api/stats/"];
    let rest = PREFIXES.iter().find_map(|p| base.strip_prefix(p))?;
    let path = rest.split('?').next().unwrap_or("");
    if !matches!(path, "playback" | "watchtime") || rest.contains('#') {
        return None;
    }
    Some(format!("{YTM_ORIGIN}/api/stats/{rest}"))
}

/// Client Playback Nonce: 16 caracteres do alfabeto base64url, um por reprodução.
pub fn new_cpn() -> String {
    use sha1::{Digest, Sha1};
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let mut h = Sha1::new();
    h.update(nanos.to_le_bytes());
    h.update(COUNTER.fetch_add(1, Ordering::Relaxed).to_le_bytes());
    h.update(std::process::id().to_le_bytes());
    h.finalize().iter().take(16).map(|b| ALPHABET[(*b & 63) as usize] as char).collect()
}

/// Extrai `"KEY":"valor"` do HTML (ytcfg.set({...})) tratando escapes JSON.
fn extract_ytcfg_str(html: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\":\"");
    let start = html.find(&needle)? + needle.len() - 1; // inclui a aspa de abertura
    let bytes = html.as_bytes();
    let mut i = start + 1;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            b'"' => break,
            _ => i += 1,
        }
    }
    serde_json::from_str::<String>(html.get(start..=i)?).ok().filter(|s| !s.is_empty())
}

/// Header com segredo (Cookie, SAPISIDHASH): marcado como sensível (fora do
/// `Debug` e da tabela HPACK do HTTP/2) e a `String` de origem é zerada.
fn sensitive(mut s: String) -> HeaderValue {
    use zeroize::Zeroize;
    let v = HeaderValue::from_bytes(s.as_bytes()).map(|mut v| {
        v.set_sensitive(true);
        v
    });
    s.zeroize();
    // Bytes inválidos num header só aconteceriam com cookies corrompidos: vai vazio.
    v.unwrap_or_else(|_| HeaderValue::from_static(""))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ytcfg() {
        let html = r#"ytcfg.set({"VISITOR_DATA":"Cgt=abc","INNERTUBE_CLIENT_VERSION":"1.20261124.01.00"});"#;
        assert_eq!(extract_ytcfg_str(html, "INNERTUBE_CLIENT_VERSION").as_deref(), Some("1.20261124.01.00"));
        assert_eq!(extract_ytcfg_str(html, "VISITOR_DATA").as_deref(), Some("Cgt=abc"));
        assert_eq!(extract_ytcfg_str(html, "MISSING"), None);
    }

    #[test]
    fn signature_timestamp_and_stats_urls() {
        assert_eq!(extract_signature_timestamp("var a={x:1,signatureTimestamp:20779,y:2}"), Some(20779));
        assert_eq!(extract_signature_timestamp("sts:123456 sts:20001"), Some(20001));
        assert_eq!(extract_signature_timestamp("nada"), None);
        assert_eq!(
            stats_url("https://s.youtube.com/api/stats/playback?docid=x&ei=y").as_deref(),
            Some("https://music.youtube.com/api/stats/playback?docid=x&ei=y")
        );
        assert!(stats_url("https://s.youtube.com/api/stats/qoe?x").is_none(), "só playback/watchtime");
        assert!(stats_url("https://evil.com/api/stats/playback").is_none());
        assert!(stats_url("https://s.youtube.com.evil.com/api/stats/playback").is_none());
        let a = new_cpn();
        assert_eq!(a.len(), 16);
        assert!(a.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'));
        assert_ne!(a, new_cpn());
    }

    #[test]
    fn next_body_validates_ids() {
        assert!(InnerTube::next_body(None, None, None).is_err());
        assert!(InnerTube::next_body(Some("--exec=calc"), None, None).is_err());
        let b = InnerTube::next_body(Some("dQw4w9WgXcQ"), None, None).unwrap();
        assert_eq!(b["playlistId"], "RDAMVMdQw4w9WgXcQ", "faixa avulsa vira rádio");
        let b = InnerTube::next_body(None, Some("VLPL123"), Some("wAEB")).unwrap();
        assert_eq!(b["playlistId"], "PL123");
        assert!(InnerTube::next_body(None, Some("PL 1"), None).is_err());
    }

    #[test]
    fn titles_and_descriptions() {
        assert!(validate_title("  ").is_err());
        assert!(validate_title("a<b").is_err());
        assert_eq!(validate_title(" Minha playlist ").unwrap(), "Minha playlist");
        assert_eq!(strip_tags("oi <b>mundo</b>"), "oi mundo");
    }

    #[tokio::test]
    async fn mutations_require_login() {
        let api = InnerTube::new(reqwest::Client::new(), "pt", "BR");
        let err = api.delete_playlist("PL123").await.unwrap_err();
        assert!(err.to_string().contains("login"));
        assert!(api.library(LibraryTab::Albums, LibrarySort::AToZ).await.is_err());
    }
}

/// Testes contra o serviço real (anônimos): `cargo test -- --ignored live_`
#[cfg(test)]
mod live_tests {
    use super::*;
    use crate::models::{ItemKind, PageKind};

    async fn api() -> InnerTube {
        let api = InnerTube::new(crate::api::build_http_client().unwrap(), "pt", "BR");
        api.bootstrap().await.expect("bootstrap");
        api
    }

    /// Cookies falsos: o YouTube responde 200 como visitante (`logged_in=0`) e o
    /// cliente marca a sessão como expirada. `cargo test live_expired -- --ignored`
    #[tokio::test]
    #[ignore]
    async fn live_expired_session_detected() {
        use crate::auth::session::{SessionSource, StoredCookie};
        let api = api().await;
        let cookie = |name: &str| StoredCookie {
            name: name.into(),
            value: "invalido".into(),
            domain: ".youtube.com".into(),
            path: "/".into(),
            secure: true,
            http_only: false,
            expires: None,
        };
        let fake = Session::new(vec![cookie("SAPISID"), cookie("SID")], SessionSource::CookiesFile).unwrap();
        api.set_session(Some(Arc::new(fake)));
        assert!(!api.session_expired());
        let home = api.home(None).await.expect("home responde mesmo assim");
        assert!(!home.sections.is_empty(), "conteúdo de visitante continua chegando");
        assert!(api.session_expired(), "logged_in=0 com sessão = expirada");
        api.set_session(None);
        assert!(!api.session_expired(), "sem sessão não há aviso");
    }

    #[tokio::test]
    #[ignore]
    async fn live_home_chips_and_queue() {
        let api = api().await;
        let home = api.home(None).await.expect("home");
        println!("home: {} seções, {} chips", home.sections.len(), home.chips.len());
        assert!(!home.chips.is_empty());
        let chip = &home.chips[0];
        let filtered = api.home(chip.params.as_deref()).await.expect("home filtrada");
        println!("chip '{}': {} seções", chip.label, filtered.sections.len());
        assert!(filtered.chips.iter().any(|c| c.selected), "chip selecionado volta marcado");
        let mut cont = home.continuation.clone();
        let mut pages = 0;
        while let Some(c) = cont.take() {
            let more = api.browse_continuation(&c).await.expect("continuação");
            pages += 1;
            cont = more.continuation;
            if pages >= 2 {
                break;
            }
        }
        let song = home.sections.iter().flat_map(|s| &s.items).find(|i| i.video_id.is_some());
        if let Some(song) = song {
            let q = api.watch_queue(song.video_id.as_deref(), None, None).await.expect("rádio");
            assert!(q.tracks.len() > 1);
        }
    }

    /// v2.1.0: "Mais" de *Top músicas* de artistas reais, até a última página:
    /// `cargo test live_v210_artist -- --ignored --nocapture`
    #[tokio::test]
    #[ignore]
    async fn live_v210_artist_top_songs_every_page() {
        let api = api().await;
        for (name, id) in [("Oasis", "UCmMUZbaYdNH0bEd1PAlAqsA"), ("Queen", "UCEPMVbUzImPl4p8k4LkGevA")] {
            let artist = api.browse(&BrowseTarget::new(id)).await.expect("artista");
            let top = artist.sections.iter().find(|s| s.items.iter().any(|i| i.kind == ItemKind::Song) && s.more.is_some()).expect("Top músicas com Mais");
            let shown: Vec<&str> = top.items.iter().filter_map(|i| i.video_id.as_deref()).collect();
            let list = api.browse(top.more.as_ref().unwrap()).await.expect("lista");
            let first = list.tracks.len();
            assert!(first >= shown.len(), "{name}: {first} faixas");
            assert_eq!(list.tracks[0].video_id, shown[0], "{name}: mesma ordem da página do artista");
            let mut ids: Vec<String> = list.tracks.iter().map(|t| t.video_id.clone()).collect();
            let (mut cont, mut pages) = (list.tracks_continuation.clone(), 1);
            while let Some(c) = cont.take().filter(|_| pages < 12) {
                let more = api.browse_continuation(&c).await.expect("página seguinte");
                assert!(!more.tracks.is_empty(), "{name}: página {pages} vazia");
                ids.extend(more.tracks.iter().map(|t| t.video_id.clone()));
                cont = more.continuation;
                pages += 1;
            }
            println!("{name}: {first} + {} faixas em {pages} páginas ({})", ids.len() - first, list.header.as_ref().map_or("?", |h| h.title.as_str()));
            assert!(list.tracks.iter().all(|t| !t.artist.is_empty() && t.duration.is_some()), "{name}: linhas completas");
        }
    }

    #[tokio::test]
    #[ignore]
    async fn live_explore_search_and_pages() {
        let api = api().await;
        let explore = api.browse(&BrowseTarget::new("FEmusic_explore")).await.expect("explorar");
        let buttons: Vec<_> = explore.sections.iter().flat_map(|s| &s.items).filter(|i| i.kind == ItemKind::Category).collect();
        println!("explorar: {} seções, {} atalhos", explore.sections.len(), buttons.len());
        for b in buttons.iter().take(3) {
            let p = api.browse(b.browse.as_ref().unwrap()).await.expect("atalho do explorar");
            println!("  {} -> {} seções", b.title, p.sections.len());
            assert!(!p.sections.is_empty());
        }

        let sugg = api.suggestions("queen bo").await.expect("sugestões");
        println!("sugestões: {:?}", &sugg.queries[..sugg.queries.len().min(3)]);
        assert!(!sugg.queries.is_empty());

        let s = api.search("queen", None).await.expect("busca");
        let top = s.top.as_ref().expect("melhor resultado");
        println!("busca: top = {} ({:?}), {} itens, {} chips", top.item.title, top.item.kind, s.items.len(), s.chips.len());
        let songs_chip = s.chips.iter().find(|c| c.label == "Músicas").expect("chip Músicas");
        let songs = api.search("queen", songs_chip.params.as_deref()).await.expect("busca filtrada");
        let more = api.search_continuation(songs.continuation.as_ref().expect("continuação")).await.expect("mais músicas");
        println!("músicas: {} + {}", songs.items.len(), more.items.len());
        assert!(!more.items.is_empty());

        let artist = api.browse(top.item.browse.as_ref().expect("artista")).await.expect("artista");
        assert_eq!(artist.kind, PageKind::Artist);
        let album = artist.sections.iter().flat_map(|s| &s.items).find(|i| i.kind == ItemKind::Album).expect("álbum");
        let album = api.browse(album.browse.as_ref().unwrap()).await.expect("página do álbum");
        println!("álbum: {} ({} faixas)", album.title.as_deref().unwrap_or("?"), album.tracks.len());
        assert_eq!(album.kind, PageKind::Album);
        assert!(!album.tracks.is_empty());

        // Playlist grande: força a paginação de faixas (formato 2025).
        let big = api.browse(&BrowseTarget::new("VLPLgVLQgm4lkANkwLnIYZiwf6o2jKIc5Th3")).await;
        let pl = big.expect("playlist da comunidade (500 faixas)");
        let mut total = pl.tracks.len();
        let mut cont = pl.tracks_continuation.clone();
        let mut pages = 0;
        while let Some(c) = cont.take() {
            let more = api.browse_continuation(&c).await.expect("faixas seguintes");
            assert!(!more.tracks.is_empty());
            total += more.tracks.len();
            cont = more.continuation;
            pages += 1;
        }
        println!("playlist grande: {total} faixas em {} páginas", pages + 1);
        assert!(total > 300, "paginação incompleta: {total}");
    }
}
