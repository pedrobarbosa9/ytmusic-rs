//! Resolução das URLs de áudio via `yt-dlp` (assinaturas/cipher/PO token
//! ficam por conta dele), executado invisível em background e com cache.
//!
//! Segurança: o yt-dlp roda com `--ignore-config`, só recebe URLs montadas a
//! partir de um videoId validado e a URL devolvida precisa ser HTTPS do googlevideo.
//! Por padrão vai sem cookies. Só quando a faixa exige conta (restrição de idade,
//! Premium, "confirme que não é um robô") há uma nova tentativa autenticada: o
//! header `Cookie` vai pelo **stdin** como configuração (`--config-locations -`),
//! nunca em arquivo nem na linha de comando, e o buffer é zerado após o envio.
//!
//! Por que não `--cookies -`: testado no yt-dlp 2026.11.23, ele **não** lê stdin
//! e, ao sair, grava o cookie jar em texto puro num arquivo chamado `-`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use tokio::io::AsyncWriteExt;
use zeroize::Zeroize;

use crate::auth::Session;
use crate::cache::store::Store;
use crate::cache::url_cache::UrlCache;
use crate::models::AudioQuality;
use crate::util::redact::redact;
use crate::util::validate::{is_allowed_stream_url, is_video_id};

#[cfg(windows)]
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Início da mensagem de erro quando não há yt-dlp (o controlador não pula a fila).
pub const YTDLP_MISSING: &str = "yt-dlp não encontrado";

/// Prioridade natural por perfil: o melhor stream que o decodificador abre, sem
/// preferir um codec por costume. O YouTube entrega Opus/WebM (774 ≈ 256 kbps Premium,
/// 251 ≈ 130–160 kbps, 250 ≈ 70 kbps, 249 ≈ 50 kbps) e AAC-LC/M4A (141 = 256 kbps
/// Premium, 140 = 128 kbps); as alternativas genéricas aceitam qualquer codec
/// decodificável (`DECODABLE`: Opus, Vorbis, MP3, FLAC, AAC-LC). Únicas restrições:
/// - perfil: Média até ~170 kbps e Economia abaixo de 100 kbps (em algumas faixas
///   logadas o único Opus é o 774, maior que o próprio 140);
/// - `protocol=https` em toda alternativa genérica (download progressivo): os formatos
///   HLS 233/234 (`m3u8`) devolvem uma playlist de texto, que nenhum demuxer abre;
/// - nunca HE-AAC (itag 139, `mp4a.40.5`): o symphonia decodifica só o núcleo LC a
///   22,05 kHz, sem SBR.
///
/// Sem o recurso `opus`, os mesmos perfis sem Opus. Se o stream escolhido não abrir
/// (download ou sondagem), o controlador tenta uma vez o [`FALLBACK_FORMAT`].
pub(crate) fn format_for(q: AudioQuality, opus: bool) -> &'static str {
    match (q, opus) {
        (AudioQuality::High, true) => {
            "774/141/251/140/ba[acodec~='^(opus|vorbis|mp3|flac|mp4a\\.40\\.2)$'][protocol=https]"
        }
        (AudioQuality::High, false) => "141/140/ba[acodec~='^(vorbis|mp3|flac|mp4a\\.40\\.2)$'][protocol=https]",
        (AudioQuality::Medium, true) => {
            "251/140/ba[acodec~='^(opus|vorbis|mp3|flac|mp4a\\.40\\.2)$'][abr<=170][protocol=https]/ba[acodec~='^(opus|vorbis|mp3|flac|mp4a\\.40\\.2)$'][protocol=https]"
        }
        (AudioQuality::Medium, false) => {
            "140/ba[acodec~='^(vorbis|mp3|flac|mp4a\\.40\\.2)$'][abr<=170][protocol=https]/ba[acodec~='^(vorbis|mp3|flac|mp4a\\.40\\.2)$'][protocol=https]"
        }
        (AudioQuality::Low, true) => {
            "250/249/wa[acodec~='^(opus|vorbis|mp3|flac|mp4a\\.40\\.2)$'][abr<100][protocol=https]/140/wa[acodec~='^(opus|vorbis|mp3|flac|mp4a\\.40\\.2)$'][protocol=https]"
        }
        (AudioQuality::Low, false) => "140/wa[acodec~='^(vorbis|mp3|flac|mp4a\\.40\\.2)$'][protocol=https]",
    }
}

/// Codecs que o decodificador abre (filtro `acodec` do yt-dlp, regex).
#[cfg(test)]
pub(crate) const DECODABLE: &str = "^(opus|vorbis|mp3|flac|mp4a\\.40\\.2)$";

/// Formato do streaming na qualidade escolhida, com os codecs deste build.
fn stream_format(q: AudioQuality) -> &'static str {
    format_for(q, cfg!(feature = "opus"))
}

/// Downloads offline são sempre AAC-LC/M4A (`<videoId>.m4a`): Alta = 141 se a conta
/// tiver, senão 140; Média e Economia = o [`FALLBACK_FORMAT`].
const OFFLINE_HIGH_FORMAT: &str = "141/140/ba[ext=m4a][acodec^=mp4a.40.2][protocol=https]";

/// Downloads offline em Opus/WebM (v1.3, `OfflineFormat::Opus`): Alta = 251
/// (~130–160 kbps, metade do 141), Média = 250 (~70 kbps, metade do 140),
/// Economia = 249 (~50 kbps). Sem Opus na faixa, cai no AAC-LC 140 (M4A).
pub(crate) fn offline_opus_format(q: AudioQuality) -> &'static str {
    match q {
        AudioQuality::High => "251/250/ba[acodec=opus][protocol=https]/140",
        AudioQuality::Medium => "250/251/249/ba[acodec=opus][protocol=https]/140",
        AudioQuality::Low => "249/250/wa[acodec=opus][protocol=https]/140",
    }
}

/// Plano B quando o stream escolhido não abre (sondagem do symphonia recusou,
/// download devolveu algo que não é áudio): AAC-LC 128 kbps em M4A, o formato
/// que o symphonia sempre decodifica.
const FALLBACK_FORMAT: &str = "140/ba[ext=m4a][acodec^=mp4a.40.2][protocol=https]";

/// Contêineres que o decodificador abre (M4A/MP4 pelo `isomp4`, WebM pelo `mkv`,
/// Ogg (Opus/Vorbis), MP3 e FLAC nativos do symphonia).
fn is_supported_ext(ext: &str) -> bool {
    matches!(ext, "m4a" | "mp4" | "webm" | "weba" | "ogg" | "oga" | "opus" | "mp3" | "flac")
}

/// Espera antes da 2ª e da 3ª execução do yt-dlp quando a falha é de rede
/// (gateway 502/503/504, tempo esgotado, conexão derrubada).
const YTDLP_RETRY_DELAYS: [Duration; 2] = [Duration::from_millis(700), Duration::from_millis(1500)];

/// Prazo de uma execução inteira do yt-dlp (não repete: já esperou demais).
const YTDLP_DEADLINE: &str = "yt-dlp não terminou em 60 s";

/// Repetir a execução do yt-dlp depois deste erro? `attempt` = tentativas já feitas.
/// As novas tentativas usam `--force-ipv4` (VPN que só leva IPv4 deixa o IPv6 sem rota,
/// e o Python tenta os endereços em série, esperando o `--socket-timeout` em cada um).
fn ytdlp_retry_delay(msg: &str, attempt: usize) -> Option<Duration> {
    if msg.contains(YTDLP_DEADLINE) || !crate::util::net::is_transient(msg) {
        return None;
    }
    YTDLP_RETRY_DELAYS.get(attempt).copied()
}

/// URL de manifesto (HLS/DASH) no lugar do arquivo de mídia.
fn is_manifest_url(url: &str) -> bool {
    url.contains("/api/manifest/") || url.contains(".m3u8") || url.contains("/manifest/hls")
}

/// Erros do yt-dlp que só uma sessão logada resolve.
fn needs_auth(stderr: &str) -> bool {
    const MARKERS: &[&str] = &[
        "confirm your age",
        "age-restricted",
        "age restricted",
        "inappropriate for some users",
        "sign in to confirm",
        "--cookies",
        "members-only",
        "join this channel",
        "music premium",
        "private video",
        "login required",
    ];
    let lower = stderr.to_ascii_lowercase();
    MARKERS.iter().any(|m| lower.contains(m))
}

/// Configuração lida do stdin pelo yt-dlp: só o header Cookie (entre aspas
/// simples, o shlex do yt-dlp não interpreta nada).
fn stdin_config(cookie_header: &str) -> Result<Vec<u8>> {
    if cookie_header.is_empty() || cookie_header.contains(['\'', '\n', '\r']) {
        bail!("cookies da sessão em formato inesperado");
    }
    let mut buf = Vec::with_capacity(cookie_header.len() + 32);
    buf.extend_from_slice(b"--add-headers 'Cookie:");
    buf.extend_from_slice(cookie_header.as_bytes());
    buf.extend_from_slice(b"'\n");
    Ok(buf)
}

#[derive(Debug, Clone)]
pub struct ResolvedStream {
    pub url: String,
    pub ext: String,
    pub duration: Option<Duration>,
}

/// Resolução em andamento compartilhada por quem pedir a mesma chave.
type Inflight = Arc<tokio::sync::OnceCell<Result<ResolvedStream, String>>>;

/// Resolve `videoId` -> URL de áudio (yt-dlp em background + cache SQLite).
pub struct Resolver {
    tools: RwLock<Tools>,
    /// Programas fixados (testes): nunca procura de novo.
    fixed: bool,
    cache: UrlCache,
    /// Pedidos iguais em voo (pré-resolução especulativa + clique na mesma faixa)
    /// esperam o mesmo yt-dlp em vez de abrir outro processo.
    inflight: Mutex<HashMap<String, Inflight>>,
    /// Execuções do yt-dlp desde o início (testes e diagnóstico).
    runs: std::sync::atomic::AtomicU64,
    /// Testes: URL devolvida no lugar do stream da qualidade escolhida (simula um
    /// stream primário que não abre; o plano B continua real).
    #[cfg(test)]
    primary_override: std::sync::Mutex<Option<String>>,
}

/// Programas externos encontrados (procurados de novo por [`Resolver::rescan`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Tools {
    pub ytdlp: Option<PathBuf>,
    /// `--js-runtimes` para as execuções logadas (os clientes do YouTube que
    /// aceitam cookies exigem decifrar assinaturas em JS desde o yt-dlp 2025.11).
    pub js_runtime: Option<String>,
}

impl Tools {
    fn discover() -> Self {
        let t = Tools { ytdlp: find_ytdlp(), js_runtime: find_js_runtime() };
        match &t.ytdlp {
            Some(p) => tracing::info!("yt-dlp: {}", p.display()),
            None => tracing::warn!("yt-dlp não encontrado"),
        }
        match &t.js_runtime {
            Some(r) => tracing::info!("runtime JS do yt-dlp (modo logado): {}", r.split(':').next().unwrap_or(r)),
            None => tracing::warn!("sem deno/node: faixas que exigem conta não terão formatos no yt-dlp"),
        }
        t
    }
}

enum RunError {
    /// A faixa exige uma conta logada.
    Auth(String),
    Other(anyhow::Error),
}

impl RunError {
    fn into_anyhow(self) -> anyhow::Error {
        match self {
            RunError::Auth(m) => anyhow!("yt-dlp: {m}"),
            RunError::Other(e) => e,
        }
    }
}

/// Chave do plano B (AAC-LC) no cache de URLs.
fn fallback_key(video_id: &str) -> String {
    format!("{video_id}@aac")
}

/// Chave do arquivo offline na Alta (AAC 141/140).
fn offline_high_key(video_id: &str) -> String {
    format!("{video_id}@aachigh")
}

/// Chave do arquivo offline em Opus por qualidade (`id@opushigh`…).
fn offline_opus_key(video_id: &str, q: AudioQuality) -> String {
    format!("{video_id}@opus{}", q.key())
}

fn cache_key(video_id: &str, q: AudioQuality) -> String {
    match q {
        // Chave antiga (só o videoId) = qualidade padrão: o cache existente continua válido.
        AudioQuality::Medium => video_id.to_owned(),
        _ => format!("{video_id}@{}", q.key()),
    }
}

impl Resolver {
    pub fn new(store: Arc<Store>) -> Self {
        Self {
            tools: RwLock::new(Tools::discover()),
            fixed: false,
            cache: UrlCache::new(store),
            inflight: Mutex::default(),
            runs: Default::default(),
            #[cfg(test)]
            primary_override: Default::default(),
        }
    }

    /// Quantas vezes o yt-dlp foi executado (testes).
    #[cfg(test)]
    pub fn runs(&self) -> u64 {
        self.runs.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// A URL já está no cache (nenhum processo seria aberto)?
    pub fn is_cached(&self, video_id: &str, quality: AudioQuality) -> bool {
        self.cache.get(&cache_key(video_id, quality)).is_some()
    }

    /// Executa `f` uma vez por chave: quem chega enquanto ela roda espera o mesmo
    /// resultado. Se a tarefa que inicializa é cancelada (clique em outra faixa),
    /// a próxima que espera assume a execução.
    async fn dedup<F, Fut>(&self, key: &str, f: F) -> Result<ResolvedStream>
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = Result<ResolvedStream>>,
    {
        let cell: Inflight = self.inflight.lock().unwrap_or_else(|p| p.into_inner()).entry(key.to_owned()).or_default().clone();
        let result = cell.get_or_init(|| async { f().await.map_err(|e| format!("{e:#}")) }).await.clone();
        {
            let mut map = self.inflight.lock().unwrap_or_else(|p| p.into_inner());
            if map.get(key).is_some_and(|c| Arc::ptr_eq(c, &cell)) {
                map.remove(key);
            }
        }
        result.map_err(|e| anyhow!(e))
    }

    /// Programas fixos, sem nova procura (testes: máquina sem yt-dlp, yt-dlp com erro).
    #[cfg(test)]
    pub fn with_tools(store: Arc<Store>, tools: Tools) -> Self {
        Self {
            tools: RwLock::new(tools),
            fixed: true,
            cache: UrlCache::new(store),
            inflight: Mutex::default(),
            runs: Default::default(),
            primary_override: Default::default(),
        }
    }

    #[cfg(test)]
    pub(crate) fn set_primary_override(&self, url: Option<String>) {
        *self.primary_override.lock().unwrap() = url;
    }

    pub fn tools(&self) -> Tools {
        self.tools.read().unwrap_or_else(|p| p.into_inner()).clone()
    }

    /// Procura yt-dlp e deno/node de novo (o usuário acabou de instalar ou de
    /// copiar o `yt-dlp.exe` para a pasta do app). Devolve o novo estado.
    pub fn rescan(&self) -> Tools {
        if self.fixed {
            return self.tools();
        }
        let t = Tools::discover();
        *self.tools.write().unwrap_or_else(|p| p.into_inner()) = t.clone();
        t
    }

    pub fn ytdlp_path(&self) -> Option<PathBuf> {
        self.tools.read().unwrap_or_else(|p| p.into_inner()).ytdlp.clone()
    }

    pub fn invalidate(&self, video_id: &str) {
        for q in AudioQuality::ALL {
            self.cache.invalidate(&cache_key(video_id, q));
        }
        self.cache.invalidate(&fallback_key(video_id));
        self.cache.invalidate(&offline_high_key(video_id));
        for q in AudioQuality::ALL {
            self.cache.invalidate(&offline_opus_key(video_id, q));
        }
    }

    /// Plano B: AAC-LC (itag 140) em M4A, para quando o stream da qualidade
    /// escolhida não abriu. Mesma regra de sessão do [`Resolver::resolve`].
    pub async fn resolve_fallback(&self, video_id: &str, session: Option<&Session>) -> Result<ResolvedStream> {
        if !is_video_id(video_id) {
            bail!("videoId inválido");
        }
        let key = fallback_key(video_id);
        if let Some(c) = self.cache.get(&key) {
            return Ok(ResolvedStream { url: c.url, ext: c.ext, duration: c.duration_ms.map(Duration::from_millis) });
        }
        // Com sessão e runtime JS, o plano B vai primeiro pela conta (outro cliente do
        // YouTube, sem o 403 intermitente das URLs anônimas).
        if let (Some(s), true) = (session, self.tools().js_runtime.is_some()) {
            match self.run(video_id, FALLBACK_FORMAT, Some(s)).await {
                Ok(r) => {
                    self.cache.put(&key, &r.url, &r.ext, r.duration);
                    return Ok(r);
                }
                Err(e) => tracing::debug!("plano B com sessão falhou; tentando anônimo: {}", e.into_anyhow()),
            }
        }
        let r = match self.run(video_id, FALLBACK_FORMAT, None).await {
            Ok(r) => r,
            Err(RunError::Auth(msg)) => match session {
                Some(s) => self.run(video_id, FALLBACK_FORMAT, Some(s)).await.map_err(RunError::into_anyhow)?,
                None => bail!("yt-dlp: {msg} — faça login para tocar esta faixa"),
            },
            Err(e) => return Err(e.into_anyhow()),
        };
        self.cache.put(&key, &r.url, &r.ext, r.duration);
        Ok(r)
    }

    /// `session`: usada só se a faixa exigir conta (nova tentativa autenticada).
    pub async fn resolve(
        &self,
        video_id: &str,
        quality: AudioQuality,
        session: Option<&Session>,
    ) -> Result<ResolvedStream> {
        if !is_video_id(video_id) {
            bail!("videoId inválido");
        }
        #[cfg(test)]
        if let Some(url) = self.primary_override.lock().unwrap().clone() {
            return Ok(ResolvedStream { url, ext: "webm".into(), duration: None });
        }
        let key = cache_key(video_id, quality);
        if let Some(c) = self.cache.get(&key) {
            return Ok(ResolvedStream { url: c.url, ext: c.ext, duration: c.duration_ms.map(Duration::from_millis) });
        }
        self.dedup(&key, || self.resolve_format(video_id, stream_format(quality), &key, quality == AudioQuality::High, session))
            .await
    }

    /// Arquivo para o modo offline: sempre AAC-LC/M4A (ver [`OFFLINE_HIGH_FORMAT`]).
    pub async fn resolve_offline(&self, video_id: &str, quality: AudioQuality, session: Option<&Session>) -> Result<ResolvedStream> {
        if !is_video_id(video_id) {
            bail!("videoId inválido");
        }
        if quality == AudioQuality::High {
            self.resolve_format(video_id, OFFLINE_HIGH_FORMAT, &offline_high_key(video_id), true, session).await
        } else {
            self.resolve_fallback(video_id, session).await
        }
    }

    /// Arquivo offline no formato escolhido: `opus` = Opus/WebM
    /// ([`offline_opus_format`]; só com o recurso `opus`), senão AAC/M4A.
    pub async fn resolve_offline_as(
        &self,
        video_id: &str,
        quality: AudioQuality,
        session: Option<&Session>,
        opus: bool,
    ) -> Result<ResolvedStream> {
        if !opus || !cfg!(feature = "opus") {
            return self.resolve_offline(video_id, quality, session).await;
        }
        if !is_video_id(video_id) {
            bail!("videoId inválido");
        }
        let key = offline_opus_key(video_id, quality);
        self.resolve_format(video_id, offline_opus_format(quality), &key, false, session).await
    }

    /// `prefer_session`: Alta com conta (Premium) vai direto pela sessão, onde os
    /// formatos de 256 kbps (774/141) aparecem.
    async fn resolve_format(
        &self,
        video_id: &str,
        format: &str,
        key: &str,
        prefer_session: bool,
        session: Option<&Session>,
    ) -> Result<ResolvedStream> {
        let key = key.to_owned();
        if let Some(c) = self.cache.get(&key) {
            return Ok(ResolvedStream { url: c.url, ext: c.ext, duration: c.duration_ms.map(Duration::from_millis) });
        }
        if prefer_session && self.tools().js_runtime.is_some() {
            if let Some(s) = session {
                match self.run(video_id, format, Some(s)).await {
                    Ok(r) => {
                        self.cache.put(&key, &r.url, &r.ext, r.duration);
                        return Ok(r);
                    }
                    Err(e) => tracing::debug!("Alta com sessão falhou; tentando anônimo: {}", e.into_anyhow()),
                }
            }
        }
        let r = match self.run(video_id, format, None).await {
            Ok(r) => r,
            Err(RunError::Auth(msg)) => match session {
                Some(s) => {
                    tracing::info!("{video_id} exige conta; nova tentativa com a sessão (cookies via stdin)");
                    self.run(video_id, format, Some(s)).await.map_err(RunError::into_anyhow)?
                }
                None => bail!("yt-dlp: {msg} — faça login para tocar esta faixa"),
            },
            Err(e) => return Err(e.into_anyhow()),
        };
        self.cache.put(&key, &r.url, &r.ext, r.duration);
        Ok(r)
    }

    /// Testes ao vivo: uma execução direta do yt-dlp (anônima ou com a sessão), sem cache.
    #[cfg(test)]
    pub(crate) async fn run_for_test(
        &self,
        video_id: &str,
        quality: AudioQuality,
        session: Option<&Session>,
    ) -> Result<ResolvedStream> {
        self.run(video_id, stream_format(quality), session).await.map_err(RunError::into_anyhow)
    }

    /// [`Self::run_once`] com até 2 novas execuções para falhas de rede (gateway,
    /// tempo esgotado, conexão derrubada), já com `--force-ipv4`.
    async fn run(&self, video_id: &str, format: &str, session: Option<&Session>) -> Result<ResolvedStream, RunError> {
        let mut attempt = 0;
        loop {
            let r = self.run_once(video_id, format, session, attempt > 0).await;
            let delay = match &r {
                Err(RunError::Other(e)) => ytdlp_retry_delay(&format!("{e:#}"), attempt),
                _ => None,
            };
            let Some(delay) = delay else { return r };
            if let Err(RunError::Other(e)) = &r {
                tracing::info!("yt-dlp: falha de rede ({}); nova tentativa com IPv4", crate::util::redact::error(e));
            }
            tokio::time::sleep(delay).await;
            attempt += 1;
        }
    }

    async fn run_once(
        &self,
        video_id: &str,
        format: &str,
        session: Option<&Session>,
        force_ipv4: bool,
    ) -> Result<ResolvedStream, RunError> {
        let mut tools = self.tools();
        if tools.ytdlp.as_ref().is_none_or(|p| !p.is_file()) {
            // Instalado/copiado depois de abrir o app, ou apagado: procura de novo.
            tools = self.rescan();
        }
        let exe = tools.ytdlp.clone().ok_or_else(|| {
            RunError::Other(anyhow!(
                "{YTDLP_MISSING}: coloque o yt-dlp.exe na pasta do ytmusic-rs.exe ou instale com `winget install yt-dlp.yt-dlp`"
            ))
        })?;
        let mut stdin_buf = match session {
            Some(s) => {
                let mut header = s.cookie_header();
                let buf = stdin_config(&header);
                header.zeroize();
                Some(buf.map_err(RunError::Other)?)
            }
            None => None,
        };
        let authed = stdin_buf.is_some();

        let mut cmd = tokio::process::Command::new(exe);
        // `--socket-timeout`: uma rota morta (VPN caiu, IPv6 sem rota) falha em 15 s,
        // não nos 20 s padrão por endereço tentado.
        cmd.args(["--ignore-config", "--no-playlist", "--no-warnings", "--no-progress", "--socket-timeout", "15"]);
        if force_ipv4 {
            cmd.arg("--force-ipv4");
        }
        if authed {
            cmd.args(["--config-locations", "-"]);
            if let Some(rt) = &tools.js_runtime {
                cmd.args(["--js-runtimes", rt]);
            }
        } else {
            // Sem cookies, nada de runtime JS: o yt-dlp acha sozinho o `deno.exe` ao lado
            // dele (o pacote da Release traz os dois na mesma pasta), passa a usar o
            // cliente TVHTML e o googlevideo responde 403 em quase toda URL anônima
            // (14/15 em 29/11/2026). Era o "formato de áudio não suportado" da v1.1.1.
            cmd.arg("--no-js-runtimes");
        }
        cmd.args(["-f", format, "-O", "%(url)s", "-O", "%(ext)s", "-O", "%(duration)s", "--"])
            // Com cookies, `www`: o yt-dlp escopa o header Cookie ao host da URL e
            // chama a API em www.youtube.com.
            .arg(if authed {
                format!("https://www.youtube.com/watch?v={video_id}")
            } else {
                format!("https://music.youtube.com/watch?v={video_id}")
            })
            // Mensagens de erro em UTF-8 (o Python usaria a página de código do console).
            .env("PYTHONUTF8", "1")
            .env("PYTHONIOENCODING", "utf-8")
            .stdin(if authed { Stdio::piped() } else { Stdio::null() })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(windows)]
        cmd.creation_flags(CREATE_NO_WINDOW);

        self.runs.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut child = cmd.spawn().context("falha ao executar yt-dlp").map_err(RunError::Other)?;
        if let Some(buf) = stdin_buf.as_mut() {
            let write = async {
                let mut stdin = child.stdin.take().context("stdin do yt-dlp indisponível")?;
                stdin.write_all(buf).await?;
                stdin.shutdown().await?;
                anyhow::Ok(())
            }
            .await;
            buf.zeroize();
            write.map_err(RunError::Other)?;
        }
        let out = tokio::time::timeout(Duration::from_secs(60), child.wait_with_output())
            .await
            .context(YTDLP_DEADLINE)
            .map_err(RunError::Other)?
            .context("falha ao executar yt-dlp")
            .map_err(RunError::Other)?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            let line = err.lines().rev().find(|l| l.contains("ERROR")).or(err.lines().last()).unwrap_or("erro desconhecido");
            let msg = redact(line.trim());
            return Err(if !authed && needs_auth(&err) {
                RunError::Auth(msg)
            } else {
                RunError::Other(anyhow!("yt-dlp: {msg}"))
            });
        }
        let stdout = String::from_utf8_lossy(&out.stdout);
        let mut lines = stdout.lines().map(str::trim).filter(|l| !l.is_empty());
        let url = lines.next().ok_or_else(|| RunError::Other(anyhow!("yt-dlp não retornou URL")))?;
        if !is_allowed_stream_url(url) {
            return Err(RunError::Other(anyhow!("yt-dlp retornou uma URL de mídia inesperada")));
        }
        if is_manifest_url(url) {
            return Err(RunError::Other(anyhow!("yt-dlp escolheu um manifesto HLS/DASH em vez do arquivo de áudio")));
        }
        let ext = lines.next().unwrap_or("m4a").to_ascii_lowercase();
        if !is_supported_ext(&ext) {
            return Err(RunError::Other(anyhow!("yt-dlp escolheu um contêiner sem suporte ({ext})")));
        }
        let duration = lines.next().and_then(parse_ytdlp_duration);
        Ok(ResolvedStream { url: url.to_owned(), ext, duration })
    }
}

/// Executa o yt-dlp com argumentos fixos (sem cookies, sem shell) e devolve
/// (sucesso, stdout + stderr). Usado por `--version` e `-U`.
async fn run_plain(exe: &Path, args: &[&str], timeout: Duration) -> Result<(bool, String)> {
    let mut cmd = tokio::process::Command::new(exe);
    cmd.args(args)
        .env("PYTHONUTF8", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    let out = tokio::time::timeout(timeout, cmd.output()).await.context("yt-dlp: tempo esgotado")?.context("falha ao executar yt-dlp")?;
    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    text.push('\n');
    text.push_str(&String::from_utf8_lossy(&out.stderr));
    Ok((out.status.success(), text))
}

/// Linha mais útil da saída do `yt-dlp -U` (a última com conteúdo, sem segredos).
pub fn update_summary(output: &str) -> String {
    let lines: Vec<&str> = output.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let pick = lines
        .iter()
        .rev()
        .find(|l| l.contains("ERROR") || l.contains("Updated yt-dlp") || l.contains("up to date"))
        .or(lines.last())
        .copied()
        .unwrap_or("sem resposta do yt-dlp");
    redact(pick.trim_start_matches("ERROR:").trim())
}

impl Resolver {
    /// Versão do yt-dlp encontrado (`yt-dlp --version`).
    pub async fn ytdlp_version(&self) -> Option<String> {
        let exe = self.ytdlp_path()?;
        let (ok, out) = run_plain(&exe, &["--version"], Duration::from_secs(20)).await.ok()?;
        ok.then(|| out.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or_default().to_owned())
    }

    /// Runtime JS do yt-dlp e a versão (`deno 2.x.y` / `node v22.x`), para o
    /// diagnóstico. `None` = sem deno/node.
    pub async fn js_runtime_version(&self) -> Option<String> {
        let rt = self.tools().js_runtime?;
        let (kind, path) = rt.split_once(':')?;
        let exe = PathBuf::from(path);
        if !exe.is_absolute() {
            return None;
        }
        let (ok, out) = run_plain(&exe, &["--version"], Duration::from_secs(20)).await.ok()?;
        let first = out.lines().map(str::trim).find(|l| !l.is_empty())?;
        // deno: "deno 2.5.6 (stable, release, x86_64-pc-windows-msvc)"; node: "v22.11.0".
        let version = first.trim_start_matches("deno").split_whitespace().next().unwrap_or(first);
        let clean: String = version.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '.' || *c == '-').take(32).collect();
        (ok && !clean.is_empty()).then(|| format!("{kind} {clean}"))
    }

    /// `yt-dlp -U`: atualiza o executável standalone (o próprio yt-dlp baixa do
    /// GitHub e confere as somas assinadas). Instalações por winget/pip recusam e
    /// a mensagem explica o que fazer. URLs em cache continuam válidas.
    pub async fn update_ytdlp(&self) -> Result<String> {
        let exe = self.ytdlp_path().ok_or_else(|| anyhow!("{YTDLP_MISSING}"))?;
        let (ok, out) = run_plain(&exe, &["--ignore-config", "-U"], Duration::from_secs(180)).await?;
        let summary = update_summary(&out);
        if ok && !out.contains("ERROR") {
            Ok(summary)
        } else {
            bail!("{summary}")
        }
    }
}

/// `%(duration)s` do yt-dlp: "NA", negativo, `inf` ou `nan` = desconhecida
/// (`Duration::from_secs_f64` entra em pânico com esses valores).
fn parse_ytdlp_duration(s: &str) -> Option<Duration> {
    let d = s.trim().parse::<f64>().ok()?;
    (d.is_finite() && d > 0.0 && d < 1.0e7).then(|| Duration::from_secs_f64(d))
}

/// Pasta do `ytmusic-rs.exe` (modo portátil: yt-dlp.exe/deno.exe/node.exe ao lado).
fn exe_dir() -> Option<PathBuf> {
    std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf))
}

/// Pastas de busca: a do app primeiro, depois o PATH.
fn search_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = exe_dir().into_iter().collect();
    if let Some(path) = std::env::var_os("PATH") {
        dirs.extend(std::env::split_paths(&path).filter(|d| d.is_absolute()));
    }
    dirs
}

/// deno (padrão do yt-dlp) ou node: pasta do app, PATH e local do instalador do Node.
/// Sempre com caminho absoluto (`deno:<caminho>`/`node:<caminho>`): o yt-dlp não
/// precisa procurar nada no PATH.
fn find_js_runtime() -> Option<String> {
    let exe = |name: &str| if cfg!(windows) { format!("{name}.exe") } else { name.to_owned() };
    let dirs = search_dirs();
    if let Some(p) = dirs.iter().map(|d| d.join(exe("deno"))).find(|p| p.is_file()) {
        return Some(format!("deno:{}", p.display()));
    }
    let mut node: Vec<PathBuf> = dirs.iter().map(|d| d.join(exe("node"))).collect();
    if let Some(pf) = std::env::var_os("ProgramFiles") {
        node.push(PathBuf::from(pf).join("nodejs").join(exe("node")));
    }
    node.into_iter().find(|p| p.is_file()).map(|p| format!("node:{}", p.display()))
}

fn find_ytdlp() -> Option<PathBuf> {
    let exe_name = if cfg!(windows) { "yt-dlp.exe" } else { "yt-dlp" };
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(p) = std::env::var_os("YTMUSIC_YTDLP") {
        candidates.push(PathBuf::from(p));
    }
    // Pasta do app (uso portátil: os dois .exe juntos) e depois o PATH.
    candidates.extend(search_dirs().into_iter().map(|d| d.join(exe_name)));
    // O winget atualiza o PATH só para novos processos: procura direto nas pastas dele.
    if let Some(local) = dirs::data_local_dir() {
        let winget = local.join("Microsoft").join("WinGet");
        candidates.push(winget.join("Links").join(exe_name));
        if let Ok(rd) = std::fs::read_dir(winget.join("Packages")) {
            for e in rd.flatten() {
                if e.file_name().to_string_lossy().starts_with("yt-dlp.yt-dlp") {
                    candidates.push(e.path().join(exe_name));
                }
            }
        }
    }
    candidates.into_iter().find(|p| p.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Duas resoluções iguais ao mesmo tempo (pré-resolução + clique) = um yt-dlp só;
    /// a que inicializa cancelada passa a vez para a que espera.
    #[test]
    fn dedup_shares_one_run_and_survives_cancel() {
        use std::sync::atomic::{AtomicU32, Ordering};
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let store = Arc::new(Store::in_memory(1).unwrap());
        let r = Arc::new(Resolver::with_tools(store, Tools::default()));
        let calls = Arc::new(AtomicU32::new(0));
        let ok = |u: &str| ResolvedStream { url: u.into(), ext: "webm".into(), duration: None };
        let run = |r: Arc<Resolver>, calls: Arc<AtomicU32>, ms: u64| async move {
            r.dedup("k", || async {
                calls.fetch_add(1, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(ms)).await;
                Ok(ResolvedStream { url: "https://x".into(), ext: "webm".into(), duration: None })
            })
            .await
        };
        let (a, b) = rt.block_on(async {
            let a = tokio::spawn(run(r.clone(), calls.clone(), 150));
            tokio::time::sleep(Duration::from_millis(20)).await;
            let b = tokio::spawn(run(r.clone(), calls.clone(), 150));
            (a.await.unwrap(), b.await.unwrap())
        });
        assert_eq!(calls.load(Ordering::SeqCst), 1, "uma execução para os dois");
        assert_eq!(a.unwrap().url, ok("https://x").url);
        assert_eq!(b.unwrap().url, "https://x");
        assert!(r.inflight.lock().unwrap().is_empty(), "nada fica pendurado no mapa");

        // A primeira (pré-resolução) é abortada no meio: a segunda roda a sua.
        calls.store(0, Ordering::SeqCst);
        let b = rt.block_on(async {
            let a = tokio::spawn(run(r.clone(), calls.clone(), 400));
            tokio::time::sleep(Duration::from_millis(30)).await;
            let b = tokio::spawn(run(r.clone(), calls.clone(), 50));
            tokio::time::sleep(Duration::from_millis(30)).await;
            a.abort();
            b.await.unwrap()
        });
        assert!(b.is_ok());
        assert_eq!(calls.load(Ordering::SeqCst), 2, "quem esperava assumiu");
        // Erro também é compartilhado (e não fica em cache).
        let e = rt.block_on(r.dedup("erro", || async { Err(anyhow!("yt-dlp: falhou")) }));
        assert!(e.unwrap_err().to_string().contains("falhou"));
        assert!(r.inflight.lock().unwrap().is_empty());
        assert_eq!(r.runs(), 0, "nenhum yt-dlp de verdade");
    }

    #[test]
    fn stdin_config_quotes_and_rejects_injection() {
        let mut buf = stdin_config("SAPISID=abc/DEF+=; SID=x.y").unwrap();
        assert_eq!(buf, b"--add-headers 'Cookie:SAPISID=abc/DEF+=; SID=x.y'\n");
        buf.zeroize();
        assert!(buf.is_empty(), "zeroize limpa o conteúdo");
        assert!(stdin_config("a='; --exec calc").is_err(), "aspas encerrariam o argumento");
        assert!(stdin_config("a=1\n--exec calc").is_err(), "nova linha viraria outra opção");
        assert!(stdin_config("").is_err());
    }

    #[test]
    fn detects_auth_errors() {
        assert!(needs_auth("ERROR: [youtube] x: Sign in to confirm your age. This video may be inappropriate for some users."));
        assert!(needs_auth("ERROR: [youtube] x: Sign in to confirm you're not a bot. Use --cookies-from-browser or --cookies"));
        assert!(needs_auth("ERROR: [youtube] x: This video is only available to Music Premium members"));
        assert!(!needs_auth("ERROR: [youtube] x: Video unavailable"));
        assert!(!needs_auth("ERROR: Requested format is not available"));
    }

    #[test]
    fn update_messages() {
        let up = "Current version: stable@2026.11.23 from yt-dlp/yt-dlp\nLatest version: stable@2026.11.23 from yt-dlp/yt-dlp\nyt-dlp is up to date (stable@2026.11.23 from yt-dlp/yt-dlp)\n";
        assert_eq!(update_summary(up), "yt-dlp is up to date (stable@2026.11.23 from yt-dlp/yt-dlp)");
        let done = "Updating to stable@2026.12.01 from yt-dlp/yt-dlp ...\nUpdated yt-dlp to stable@2026.12.01 from yt-dlp/yt-dlp\n";
        assert_eq!(update_summary(done), "Updated yt-dlp to stable@2026.12.01 from yt-dlp/yt-dlp");
        let winget = "Current version: stable@2026.11.23\nERROR: You installed yt-dlp with winget; use that to update\n";
        assert_eq!(update_summary(winget), "You installed yt-dlp with winget; use that to update");
        assert_eq!(update_summary(""), "sem resposta do yt-dlp");
    }

    #[test]
    fn cache_keys_per_quality() {
        assert_eq!(cache_key("dQw4w9WgXcQ", AudioQuality::Medium), "dQw4w9WgXcQ");
        assert_eq!(cache_key("dQw4w9WgXcQ", AudioQuality::High), "dQw4w9WgXcQ@high");
        assert_ne!(stream_format(AudioQuality::Low), stream_format(AudioQuality::High));
        assert_eq!(fallback_key("dQw4w9WgXcQ"), "dQw4w9WgXcQ@aac");
    }

    /// Divide o seletor do yt-dlp nas alternativas (`/` fora dos filtros `[...]`).
    fn alternatives(f: &str) -> Vec<String> {
        let (mut out, mut cur, mut depth) = (Vec::new(), String::new(), 0);
        for c in f.chars() {
            match c {
                '[' => depth += 1,
                ']' => depth -= 1,
                '/' if depth == 0 => {
                    out.push(std::mem::take(&mut cur));
                    continue;
                }
                _ => {}
            }
            cur.push(c);
        }
        out.push(cur);
        out
    }

    #[test]
    fn formats_only_progressive_and_supported() {
        for opus in [true, false] {
            for q in AudioQuality::ALL {
                let f = format_for(q, opus);
                // Toda alternativa genérica é progressiva (nunca o HLS 233/234), aceita só
                // codecs decodificáveis e nunca é o HE-AAC 139.
                for alt in alternatives(f) {
                    let itag_only = alt.chars().all(|c| c.is_ascii_digit());
                    assert!(itag_only || alt.contains("[protocol=https]"), "{q:?}: {alt}");
                    assert!(itag_only || alt.contains("[acodec~='^("), "{q:?}: {alt}");
                    assert_ne!(alt, "139");
                    if !opus {
                        assert!(!alt.contains("opus") && !["774", "251", "250", "249"].contains(&alt.as_str()), "{q:?} sem libopus: {alt}");
                    }
                }
                assert!(f.contains("140"), "{q:?}: AAC-LC 140 como último recurso");
            }
        }
        assert!(FALLBACK_FORMAT.starts_with("140/"));
        assert!(OFFLINE_HIGH_FORMAT.starts_with("141/140/") && OFFLINE_HIGH_FORMAT.contains("ext=m4a"));
        for ext in ["m4a", "mp4", "webm", "weba", "ogg", "oga", "opus", "mp3", "flac"] {
            assert!(is_supported_ext(ext), "{ext}");
        }
        assert!(!is_supported_ext("mhtml") && !is_supported_ext("m3u8") && !is_supported_ext(""));
        assert!(is_manifest_url("https://manifest.googlevideo.com/api/manifest/hls_playlist/expire/1/x/index.m3u8"));
        assert!(!is_manifest_url("https://rr1---sn-x.googlevideo.com/videoplayback?itag=140"));
    }

    #[test]
    fn natural_codec_priority_per_profile() {
        let first = |q, opus| alternatives(format_for(q, opus))[0].clone();
        // Com libopus: o melhor de cada perfil, sem preferir AAC por costume.
        assert_eq!(first(AudioQuality::High, true), "774", "Opus 256 kbps (Premium) primeiro");
        assert_eq!(alternatives(format_for(AudioQuality::High, true))[..4], ["774", "141", "251", "140"]);
        assert_eq!(first(AudioQuality::Medium, true), "251", "Opus ~130-160 kbps antes do AAC 128");
        assert_eq!(alternatives(format_for(AudioQuality::Low, true))[..2], ["250", "249"]);
        // Sem libopus: os mesmos perfis em AAC-LC.
        assert_eq!(first(AudioQuality::High, false), "141");
        assert_eq!(first(AudioQuality::Medium, false), "140");
        assert_eq!(first(AudioQuality::Low, false), "140");
        // Teto só onde o perfil pede (Economia < 100 kbps, Média ≤ 170 kbps); Alta sem teto.
        assert!(format_for(AudioQuality::Low, true).contains("[abr<100]"));
        assert!(format_for(AudioQuality::Medium, true).contains("[abr<=170]"));
        assert!(!format_for(AudioQuality::High, true).contains("abr"));
        // O filtro de codecs lista todos os que o decodificador abre.
        assert!(format_for(AudioQuality::High, true).contains(DECODABLE));
        assert!(DECODABLE.contains("vorbis") && DECODABLE.contains("mp3") && DECODABLE.contains("flac"));
        assert!(!DECODABLE.contains("40\\.5"), "HE-AAC fora");
    }

    #[test]
    fn ytdlp_retries_only_network_failures() {
        let gw = "yt-dlp: ERROR: [youtube] abc: Unable to download API page: HTTP Error 502: Bad Gateway";
        assert_eq!(ytdlp_retry_delay(gw, 0), Some(YTDLP_RETRY_DELAYS[0]));
        assert_eq!(ytdlp_retry_delay(gw, 1), Some(YTDLP_RETRY_DELAYS[1]));
        assert_eq!(ytdlp_retry_delay(gw, 2), None, "2 novas tentativas no máximo");
        assert!(ytdlp_retry_delay("yt-dlp: ERROR: <urlopen error [WinError 10060] timed out>", 0).is_some());
        assert!(ytdlp_retry_delay("yt-dlp: ERROR: [youtube] abc: Video unavailable", 0).is_none());
        assert!(ytdlp_retry_delay("yt-dlp: ERROR: HTTP Error 403: Forbidden", 0).is_none());
        assert!(ytdlp_retry_delay("yt-dlp: [SSL: CERTIFICATE_VERIFY_FAILED]", 0).is_none(), "certificado nunca repete");
        assert!(ytdlp_retry_delay(&format!("{YTDLP_DEADLINE}: deadline has elapsed"), 0).is_none());
    }

    /// yt-dlp real com cookies falsos pelo stdin: nada pode ir para o disco.
    /// `cargo test live_ytdlp_stdin -- --ignored --nocapture`
    #[tokio::test]
    #[ignore]
    async fn live_ytdlp_stdin_cookies_leave_no_files() {
        use crate::auth::session::{SessionSource, StoredCookie};
        let resolver = Resolver::new(Arc::new(Store::in_memory(1).unwrap()));
        let fake = |n: &str| StoredCookie {
            name: n.into(),
            value: "teste-nao-secreto".into(),
            domain: ".youtube.com".into(),
            path: "/".into(),
            secure: true,
            http_only: false,
            expires: None,
        };
        let session = Session::new(vec![fake("SAPISID"), fake("SID")], SessionSource::CookiesFile).unwrap();
        let cwd = std::env::current_dir().unwrap();
        let count = || std::fs::read_dir(&cwd).unwrap().count();
        let before = count();
        // Cookies inválidos podem fazer o YouTube recusar; o que importa é não sobrar arquivo.
        let r = resolver.run("jNQXAC9IVRw", stream_format(AudioQuality::Medium), Some(&session)).await;
        println!("com cookies falsos: {}", if r.is_ok() { "URL resolvida" } else { "recusado (aceitável)" });
        assert_eq!(before, count(), "nenhum arquivo novo na pasta atual");
        assert!(!cwd.join("-").exists(), "sem cookie jar chamado '-'");
    }

    /// yt-dlp com a sessão **real** pelo stdin: resolve e não deixa arquivo.
    /// `cargo test live_auth_ytdlp -- --ignored --nocapture`
    #[tokio::test]
    #[ignore]
    async fn live_auth_ytdlp_stdin_real_session() {
        let session = crate::auth::session::load().expect("rode `ytmusic-rs.exe --login` antes");
        let resolver = Resolver::new(Arc::new(Store::in_memory(1).unwrap()));
        let cwd = std::env::current_dir().unwrap();
        let count = || std::fs::read_dir(&cwd).unwrap().count();
        let before = count();
        let r = resolver.run("pMt0tVdInfc", stream_format(AudioQuality::Medium), Some(&session)).await;
        assert_eq!(before, count(), "nenhum arquivo novo");
        assert!(!cwd.join("-").exists());
        let r = r.map_err(RunError::into_anyhow).expect("resolve autenticado");
        let itag = r.url.split(['?', '&']).find_map(|kv| kv.strip_prefix("itag=")).unwrap_or("?").to_owned();
        println!("resolvido com a sessão via stdin (itag {itag}, {}, HTTPS: {})", r.ext, r.url.starts_with("https://"));
        let high = resolver.resolve("pMt0tVdInfc", AudioQuality::High, Some(&session)).await.expect("Alta com sessão");
        let itag = high.url.split(['?', '&']).find_map(|kv| kv.strip_prefix("itag=")).unwrap_or("?").to_owned();
        println!("Alta com sessão -> itag {itag}");
    }

    /// `yt-dlp -U` num yt-dlp.exe standalone (copiado para uma pasta temporária):
    /// `YTMUSIC_TEST_YTDLP=<yt-dlp.exe> cargo test live_ytdlp_update -- --ignored --nocapture`
    #[tokio::test]
    #[ignore]
    async fn live_ytdlp_update() {
        let src = std::env::var("YTMUSIC_TEST_YTDLP").expect("YTMUSIC_TEST_YTDLP=<yt-dlp.exe standalone>");
        let dir = std::env::temp_dir().join(format!("ytm-ytdlp-upd-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("yt-dlp.exe");
        std::fs::copy(&src, &exe).unwrap();
        let r = Resolver::with_tools(Arc::new(Store::in_memory(1).unwrap()), Tools { ytdlp: Some(exe), js_runtime: None });
        let before = r.ytdlp_version().await.expect("versão");
        let t0 = std::time::Instant::now();
        let msg = r.update_ytdlp().await.expect("atualização");
        let after = r.ytdlp_version().await.expect("versão depois");
        println!("{before} -> {after}: {msg} ({:.1} s)", t0.elapsed().as_secs_f32());
        assert!(msg.contains("up to date") || msg.contains("Updated yt-dlp"), "{msg}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Par empacotado no zip (yt-dlp + deno da pasta do app): anônimo em Média e,
    /// com a sessão salva, Alta pelo modo logado (que exige o runtime JS).
    /// `YTMUSIC_TEST_YTDLP=<yt-dlp.exe> YTMUSIC_TEST_DENO=<deno.exe> cargo test live_bundle_tools -- --ignored --nocapture`
    #[tokio::test]
    #[ignore]
    async fn live_bundle_tools() {
        let ytdlp = PathBuf::from(std::env::var("YTMUSIC_TEST_YTDLP").expect("YTMUSIC_TEST_YTDLP"));
        let deno = std::env::var("YTMUSIC_TEST_DENO").expect("YTMUSIC_TEST_DENO");
        let tools = Tools { ytdlp: Some(ytdlp), js_runtime: Some(format!("deno:{deno}")) };
        let r = Resolver::with_tools(Arc::new(Store::in_memory(1).unwrap()), tools);
        let itag = |u: &str| u.split(['?', '&']).find_map(|kv| kv.strip_prefix("itag=")).unwrap_or("?").to_owned();
        let client = |u: &str| u.split(['?', '&']).find_map(|kv| kv.strip_prefix("c=")).unwrap_or("?").to_owned();
        let http = crate::api::build_http_client().unwrap();
        // Pacote real: o `deno.exe` fica ao lado do `yt-dlp.exe`. Anônimo precisa sair
        // sem runtime JS (cliente que não dá 403) e o começo do arquivo precisa baixar.
        let mut forbidden = 0;
        for id in ["jNQXAC9IVRw", "kJQP7kiw5Fk", "pMt0tVdInfc", "fJ9rUzIMcZQ", "dQw4w9WgXcQ"] {
            let anon = r.run(id, stream_format(AudioQuality::Medium), None).await.map_err(RunError::into_anyhow).expect("anônimo");
            let st = http.get(&anon.url).header("Range", "bytes=0-65535").send().await.map(|r| r.status().as_u16()).unwrap_or(0);
            println!("anônimo Média {id} -> itag {} cliente {} HTTP {st}", itag(&anon.url), client(&anon.url));
            assert_ne!(client(&anon.url), "TVHTML", "deno ao lado do yt-dlp não pode valer sem cookies");
            if st != 206 {
                forbidden += 1;
            }
        }
        assert!(forbidden <= 1, "{forbidden}/5 URLs anônimas recusadas");
        if let Some(session) = crate::auth::session::load() {
            let high = r.run("pMt0tVdInfc", stream_format(AudioQuality::High), Some(&session)).await.map_err(RunError::into_anyhow).expect("logado com deno");
            println!("logado Alta (deno) -> itag {}", itag(&high.url));
        } else {
            println!("sem sessão salva: modo logado não testado");
        }
    }

    /// Formatos por qualidade (prioridade natural: Opus/WebM quando o YouTube entrega)
    /// e os do modo offline (sempre AAC-LC/M4A).
    /// `cargo test live_quality -- --ignored --nocapture`
    #[tokio::test]
    #[ignore]
    async fn live_quality_formats() {
        let resolver = Resolver::new(Arc::new(Store::in_memory(1).unwrap()));
        let itag = |u: &str| u.split(['?', '&']).find_map(|kv| kv.strip_prefix("itag=")).unwrap_or("?").to_owned();
        for q in AudioQuality::ALL {
            let r = resolver.resolve("jNQXAC9IVRw", q, None).await.expect("resolve");
            println!("{:<8} -> itag {} ({})", q.label(), itag(&r.url), r.ext);
            assert!(is_supported_ext(&r.ext), "{}", r.ext);
            if cfg!(feature = "opus") {
                assert_eq!(r.ext, "webm", "{}: Opus disponível no anônimo", q.label());
            }
            let off = resolver.resolve_offline("jNQXAC9IVRw", q, None).await.expect("offline");
            println!("{:<8} offline -> itag {} ({})", q.label(), itag(&off.url), off.ext);
            assert_eq!(off.ext, "m4a", "offline é sempre M4A");
        }
    }
}
