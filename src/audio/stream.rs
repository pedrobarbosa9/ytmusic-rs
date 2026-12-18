//! Download progressivo para arquivo temporário + leitor `Read + Seek` que
//! bloqueia (de forma cancelável) até os bytes pedidos chegarem.
//!
//! Usar disco em vez de RAM mantém o consumo de memória constante mesmo em
//! mixes de 1 hora. O download usa requisições `Range` de até 10 MB (o mesmo
//! `http_chunk_size` do yt-dlp para o YouTube: o googlevideo não estrangula a
//! velocidade), e o corpo de cada uma chega em fluxo contínuo: os pedaços da
//! rede são copiados para UM buffer de 128 KB reutilizado durante todo o
//! download e gravados no arquivo a cada 64 KB (16 KB no começo, para a
//! sondagem do decodificador começar com os primeiros bytes). Até a v1.1.3
//! eram blocos de 2 MB, cada um um pedido novo e uma escrita/notificação por
//! pedaço da rede.
//!
//! Reconexão (v1.3): queda de rede (troca de Wi-Fi, micro-queda, VPN) não falha a
//! faixa na 4ª tentativa: o download espera a conexão voltar por até
//! `Settings::reconnect_secs` (padrão 20 s) com novas tentativas espaçadas
//! (máx. 2 s) e retoma do byte exato onde parou (`Range: bytes=<gravado>-`). Um
//! corpo parado por [`STALL_TIMEOUT`] conta como queda (o socket morto de um
//! Wi-Fi que trocou não avisa; esperar o `read_timeout` de 30 s seria pior).
//!
//! URL limitada (v2.1.1): cerca de 1 em cada 5 URLs anônimas do googlevideo só entrega o
//! primeiro minuto do arquivo e responde 403 a todo o resto, para sempre (medido em
//! 18/12/2026: 23 de 112; em algumas músicas, mais da metade). Um pedido de 10 MB leva
//! 403 já no começo, e a música parecia indisponível. Agora o começo é baixado em pedaços
//! de [`HEAD_CHUNK`] — o som sai na hora — enquanto [`Renew`] busca outra URL do **mesmo
//! arquivo**, e o download segue por ela a partir do byte em que estava.

use std::fs::File;
use std::future::Future;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::time::{Duration, Instant};

use reqwest::header::{CONTENT_RANGE, RANGE};
use symphonia::core::io::MediaSource;

use super::engine::Shared;

const RANGE_CHUNK: u64 = 10 * 1024 * 1024;
const MAX_RETRIES: u32 = 4;
/// Buffer de escrita (alocado uma vez por download).
const WRITE_BUF: usize = 128 * 1024;
/// Grava quando o buffer passa disto...
const FLUSH_AT: usize = 64 * 1024;
/// ...ou disto no começo do arquivo (o decodificador já pode sondar o formato).
const FIRST_FLUSH_AT: usize = 16 * 1024;
/// Corpo sem nenhum byte por este tempo = conexão perdida (retoma do offset).
const STALL_TIMEOUT: Duration = Duration::from_secs(8);
/// v2.1.1: idem esperando o cabeçalho da resposta (conexão, TLS e 1º byte). Só o corpo
/// tinha prazo curto: um servidor que aceita e não responde segurava a faixa em
/// "carregando" por 5 × 30 s (o `read_timeout` do cliente) antes de qualquer reação.
const HEADER_TIMEOUT: Duration = Duration::from_secs(10);
/// Pedaço pedido a uma URL que recusou o trecho inteiro: ~15 s em 140 kbps, bem dentro
/// do minuto que a limitada entrega.
const HEAD_CHUNK: u64 = 256 * 1024;
/// Outras URLs buscadas por faixa depois de a primeira entregar algum byte (~2,5 s cada:
/// cabem todas no minuto já baixado). Antes do primeiro byte vale [`Renew::empty`].
const MAX_RENEW: u32 = 5;
/// Espera máxima entre duas tentativas durante uma queda.
const MAX_BACKOFF: Duration = Duration::from_secs(2);

type RenewFuture = Pin<Box<dyn Future<Output = Result<String, String>> + Send>>;

/// v2.1.1: como conseguir outra URL da mesma faixa no mesmo formato (recebe a recusada).
#[derive(Clone)]
pub struct Renew {
    get: Arc<dyn Fn(String) -> RenewFuture + Send + Sync>,
    /// Tentativas para uma URL que não entregou nem o começo: aí o controlador tem outros
    /// planos (AAC, pular), e cada uma custa ~2,5 s de silêncio.
    empty: u32,
}

impl Renew {
    pub fn new<F: Future<Output = Result<String, String>> + Send + 'static>(empty: u32, get: impl Fn(String) -> F + Send + Sync + 'static) -> Self {
        Self { get: Arc::new(move |url| Box::pin(get(url))), empty }
    }
}

impl std::fmt::Debug for Renew {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Renew")
    }
}

/// As duas URLs são do mesmo arquivo, byte a byte? (Formato, tamanho e data de geração,
/// que o googlevideo põe na URL.) Sem isso o download não pode continuar no meio.
pub(crate) fn same_file(a: &str, b: &str) -> bool {
    let key = |u: &str| {
        let u = reqwest::Url::parse(u).ok()?;
        let get = |k: &str| u.query_pairs().find(|(n, _)| n == k).map(|(_, v)| v.into_owned());
        Some((get("itag")?, get("clen")?, get("lmt")?))
    };
    key(a).is_some_and(|k| Some(k) == key(b))
}

/// Busca de outra URL em andamento (uma por vez). Faixa descartada = busca abortada.
struct Renewal {
    source: Option<Renew>,
    task: Option<tokio::task::JoinHandle<Result<String, String>>>,
    used: u32,
}

impl Drop for Renewal {
    fn drop(&mut self) {
        if let Some(t) = &self.task {
            t.abort();
        }
    }
}

impl Renewal {
    /// `true` = há uma busca em andamento (esta ou a anterior). `served`: a URL atual
    /// entregou (ou está entregando) o começo.
    fn start(&mut self, refused: &str, served: bool) -> bool {
        if self.task.is_some() {
            return true;
        }
        let Some(r) = &self.source else { return false };
        if self.used >= if served { MAX_RENEW } else { r.empty } {
            return false;
        }
        self.used += 1;
        tracing::info!("streaming: URL {}; buscando outra do mesmo arquivo ({})", if served { "limitada ao começo" } else { "recusada" }, self.used);
        self.task = Some(tokio::spawn((r.get)(refused.to_owned())));
        true
    }

    /// A URL nova, se já chegou.
    async fn ready(&mut self) -> Option<Result<String, String>> {
        self.task.as_ref().filter(|t| t.is_finished())?;
        self.wait(&|| true).await
    }

    /// Espera a busca terminar; `None` = a faixa foi descartada.
    async fn wait(&mut self, alive: &(dyn Fn() -> bool + Sync)) -> Option<Result<String, String>> {
        let task = self.task.as_mut()?;
        loop {
            match tokio::time::timeout(Duration::from_millis(200), &mut *task).await {
                Ok(r) => {
                    self.task = None;
                    return Some(r.unwrap_or_else(|e| Err(format!("busca de outra URL interrompida: {e}"))));
                }
                Err(_) if alive() => {}
                Err(_) => return None,
            }
        }
    }
}

#[derive(Default)]
struct DlState {
    written: u64,
    total: Option<u64>,
    done: bool,
    error: Option<String>,
}

pub struct StreamFile {
    path: PathBuf,
    st: Mutex<DlState>,
    cv: Condvar,
    /// Arquivo offline: nunca é apagado ao descartar a faixa.
    keep: bool,
}

impl StreamFile {
    /// [`Self::start_with`] com a espera padrão (testes ao vivo).
    #[cfg(test)]
    pub fn start(
        rt: &tokio::runtime::Handle,
        http: &reqwest::Client,
        url: String,
        dir: &Path,
        id: u64,
        renew: Renew,
    ) -> io::Result<Arc<Self>> {
        let reconnect = Duration::from_secs(crate::models::DEFAULT_RECONNECT_SECS as u64);
        Self::start_with(rt, http, url, dir, id, reconnect, Some(renew))
    }

    /// `reconnect`: quanto esperar a rede voltar numa queda antes de falhar. `renew`:
    /// de onde vem outra URL se esta for recusada.
    pub fn start_with(
        rt: &tokio::runtime::Handle,
        http: &reqwest::Client,
        url: String,
        dir: &Path,
        id: u64,
        reconnect: Duration,
        renew: Option<Renew>,
    ) -> io::Result<Arc<Self>> {
        std::fs::create_dir_all(dir)?;
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0);
        let path = dir.join(format!("{id}-{nonce}.part"));
        let file = File::create(&path)?;
        let sf = Arc::new(StreamFile { path, st: Mutex::new(DlState::default()), cv: Condvar::new(), keep: false });
        rt.spawn(download(http.clone(), url, file, Arc::downgrade(&sf), reconnect, renew));
        Ok(sf)
    }

    /// Faixa baixada (modo offline): já completa, sem rede.
    pub fn local(path: PathBuf) -> io::Result<Arc<Self>> {
        let len = std::fs::metadata(&path)?.len();
        let st = DlState { written: len, total: Some(len), done: true, error: None };
        Ok(Arc::new(StreamFile { path, st: Mutex::new(st), cv: Condvar::new(), keep: true }))
    }

    fn update(&self, f: impl FnOnce(&mut DlState)) {
        let mut g = self.st.lock().unwrap();
        f(&mut g);
        self.cv.notify_all();
    }

    /// v2.0 (inspetor de áudio): bytes gravados, tamanho total (se conhecido) e se terminou.
    pub fn progress(&self) -> (u64, Option<u64>, bool) {
        let g = self.st.lock().unwrap_or_else(|p| p.into_inner());
        (g.written, g.total, g.done)
    }

    /// Arquivo do disco (offline/PC), não um download.
    pub fn is_local(&self) -> bool {
        self.keep
    }

    /// v2.1.2: extensão de um arquivo do disco, para a sondagem do formato; vazia num
    /// download (pode ser M4A ou WebM: quem decide é o conteúdo). Ia sempre `m4a`.
    pub fn extension(&self) -> &str {
        self.path.extension().and_then(|e| e.to_str()).filter(|_| self.keep).unwrap_or("")
    }

    /// Erro do download (HTTP 403, conexão perdida...), se houve.
    pub fn download_error(&self) -> Option<String> {
        self.st.lock().unwrap().error.clone()
    }

    pub fn reader(self: &Arc<Self>, shared: Arc<Shared>, epoch: u64) -> io::Result<StreamReader> {
        Ok(StreamReader { file: File::open(&self.path)?, file_pos: 0, pos: 0, sf: self.clone(), shared, epoch })
    }
}

impl Drop for StreamFile {
    fn drop(&mut self) {
        // std abre arquivos com FILE_SHARE_DELETE no Windows: a remoção funciona
        // mesmo se o download ainda estiver com o handle aberto.
        if !self.keep {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

fn parse_total(resp: &reqwest::Response) -> Option<u64> {
    if resp.status() == reqwest::StatusCode::PARTIAL_CONTENT {
        resp.headers()
            .get(CONTENT_RANGE)?
            .to_str()
            .ok()?
            .rsplit('/')
            .next()?
            .parse()
            .ok()
    } else {
        resp.content_length()
    }
}

/// Áudio/vídeo ou binário genérico. HTML/JSON/texto = página de erro ou de
/// consentimento no lugar do arquivo de mídia.
fn is_media_type(v: Option<&reqwest::header::HeaderValue>) -> bool {
    let Some(ct) = v.and_then(|v| v.to_str().ok()) else { return true };
    let ct = ct.trim().to_ascii_lowercase();
    ct.starts_with("audio/") || ct.starts_with("video/") || ct.starts_with("application/octet-stream") || ct.is_empty()
}

/// Buffer de escrita reutilizado: acumula os pedaços da rede e grava em blocos.
/// `written` = bytes já no arquivo (visíveis para o leitor).
struct Writer {
    file: File,
    buf: Vec<u8>,
    written: u64,
}

impl Writer {
    fn new(file: File) -> Self {
        Self { file, buf: Vec::with_capacity(WRITE_BUF), written: 0 }
    }

    /// Bytes recebidos (no arquivo ou ainda no buffer).
    fn received(&self) -> u64 {
        self.written + self.buf.len() as u64
    }

    /// Acrescenta; devolve `true` se gravou (há bytes novos para o leitor).
    fn push(&mut self, bytes: &[u8]) -> io::Result<bool> {
        let mut flushed = false;
        let mut rest = bytes;
        while !rest.is_empty() {
            let room = WRITE_BUF - self.buf.len();
            let n = room.min(rest.len());
            self.buf.extend_from_slice(&rest[..n]);
            rest = &rest[n..];
            let threshold = if self.written == 0 { FIRST_FLUSH_AT } else { FLUSH_AT };
            if self.buf.len() >= threshold {
                self.flush()?;
                flushed = true;
            }
        }
        Ok(flushed)
    }

    fn flush(&mut self) -> io::Result<()> {
        if !self.buf.is_empty() {
            self.file.write_all(&self.buf)?;
            self.written += self.buf.len() as u64;
            self.buf.clear(); // mantém a capacidade: nenhuma alocação nova
        }
        Ok(())
    }
}

/// Queda de rede em andamento: decide se tenta de novo (e espera antes).
struct Outage {
    window: Duration,
    since: Option<Instant>,
    retries: u32,
}

impl Outage {
    fn new(window: Duration) -> Self {
        Self { window, since: None, retries: 0 }
    }

    /// Falha transitória: `true` = tentar de novo (já esperou o intervalo).
    /// As [`MAX_RETRIES`] primeiras valem sempre (as que esgotam o prazo, só duas:
    /// cada uma já esperou bastante); depois, só dentro da janela e só para queda de
    /// rede (`network`: conexão recusada/derrubada, resposta ou corpo parado). Erro
    /// HTTP (5xx, 429, 206 vazio) não melhora esperando a rede.
    async fn retry(&mut self, offset: u64, network: bool) -> bool {
        self.retries += 1;
        let since = *self.since.get_or_insert_with(Instant::now);
        let over = since.elapsed() >= self.window;
        let give_up = if network { over && (self.retries > MAX_RETRIES || since.elapsed() >= STALL_TIMEOUT) } else { self.retries > MAX_RETRIES };
        if give_up {
            return false;
        }
        if self.retries == MAX_RETRIES + 1 {
            tracing::info!("streaming: rede instável; aguardando reconexão por até {} s (byte {offset})", self.window.as_secs());
        }
        tokio::time::sleep(Duration::from_millis(400 * self.retries as u64).min(MAX_BACKOFF)).await;
        true
    }

    /// Chegaram bytes: a queda (se houve) acabou.
    fn recovered(&mut self, offset: u64) {
        if let Some(since) = self.since.take() {
            if self.retries > MAX_RETRIES {
                tracing::info!("streaming: conexão retomada após {:.1} s no byte {offset}", since.elapsed().as_secs_f32());
            }
        }
        self.retries = 0;
    }
}

async fn download(http: reqwest::Client, mut url: String, file: File, weak: Weak<StreamFile>, reconnect: Duration, renew: Option<Renew>) {
    let mut w = Writer::new(file);
    let mut total: Option<u64> = None;
    let mut outage = Outage::new(reconnect);
    let mut renewal = Renewal { source: renew, task: None, used: 0 };
    let mut chunk = RANGE_CHUNK;

    let fail = |weak: &Weak<StreamFile>, msg: String| {
        if let Some(sf) = weak.upgrade() {
            sf.update(|s| s.error = Some(msg));
        }
    };

    'outer: loop {
        // Bytes ainda no buffer entram no arquivo antes de cada novo pedido
        // (a retomada parte do que está gravado).
        if let Err(e) = w.flush() {
            fail(&weak, format!("erro gravando cache de áudio: {e}"));
            return;
        }
        let offset = w.written;
        if let Some(sf) = weak.upgrade() {
            sf.update(|s| s.written = offset);
        }
        if total.is_some_and(|t| offset >= t) {
            break;
        }
        if weak.strong_count() == 0 {
            return; // faixa descartada
        }
        // A outra URL chegou enquanto o começo vinha pela limitada.
        if let Some(Ok(new)) = renewal.ready().await {
            // v2.1.2: a mesma de volta continua limitada; pedir os 10 MB de novo era um 403
            // certo (uma ida e volta) a cada busca.
            if new != url && same_file(&url, &new) {
                (url, chunk) = (new, RANGE_CHUNK);
            }
        }
        let mut end = offset + chunk - 1;
        if let Some(t) = total {
            end = end.min(t - 1);
        }
        super::trace::mark("http.pedido");
        let send = http.get(&url).header(RANGE, format!("bytes={offset}-{end}")).send();
        let Ok(resp) = tokio::time::timeout(HEADER_TIMEOUT, send).await else {
            if weak.strong_count() == 0 || !outage.retry(offset, true).await {
                fail(&weak, format!("download falhou: o servidor de mídia não respondeu em {} s (tempo esgotado)", HEADER_TIMEOUT.as_secs()));
                return;
            }
            continue;
        };
        // A URL do googlevideo (IP + assinatura) nunca entra em mensagens de erro.
        let resp = resp.and_then(|r| r.error_for_status()).map_err(|e| e.without_url());
        let mut resp = match resp {
            Ok(r) => r,
            Err(e) => {
                let status = e.status();
                // Servidor sem Content-Range: o fim do arquivo aparece como 416.
                if status == Some(reqwest::StatusCode::RANGE_NOT_SATISFIABLE) && offset > 0 && total.is_none() {
                    break;
                }
                // 401/403/404/410 (URL expirada ou recusada) não melhoram tentando de
                // novo: falha logo para o controlador resolver outra URL. 408/429/5xx
                // e quedas de conexão têm novas tentativas com espera crescente.
                let fatal = status.is_some_and(|s| {
                    s.is_client_error()
                        && s != reqwest::StatusCode::TOO_MANY_REQUESTS
                        && s != reqwest::StatusCode::REQUEST_TIMEOUT
                });
                let refused = status.is_some_and(|s| matches!(s.as_u16(), 401 | 403 | 404 | 410));
                if refused && chunk > HEAD_CHUNK && renewal.source.is_some() {
                    // Pode ser só o limite do primeiro minuto: pede menos à mesma URL.
                    chunk = HEAD_CHUNK;
                    continue;
                }
                if refused && weak.strong_count() > 0 && renewal.start(&url, offset > 0) {
                    let Some(new) = renewal.wait(&|| weak.strong_count() > 0).await else { return };
                    match new {
                        // Sem nenhum byte gravado, qualquer arquivo serve.
                        Ok(new) if new != url && (offset == 0 || same_file(&url, &new)) => (url, chunk) = (new, RANGE_CHUNK),
                        // Veio a mesma, ou a de outro arquivo: conta como tentativa.
                        Ok(_) => {}
                        Err(e) => {
                            fail(&weak, format!("download falhou: {e}"));
                            return;
                        }
                    }
                    continue;
                }
                if fatal || weak.strong_count() == 0 || !outage.retry(offset, status.is_none()).await {
                    fail(&weak, format!("download falhou: {e}"));
                    return;
                }
                continue;
            }
        };
        // Redirecionamento que a política recusou (host fora da allowlist) chega aqui
        // como resposta 3xx sem corpo: antes virava "arquivo vazio" e a sondagem do
        // symphonia acusava "formato não suportado". Agora é erro do download.
        if !resp.status().is_success() {
            let to = resp
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|l| l.to_str().ok())
                .and_then(crate::util::validate::https_host)
                .unwrap_or_else(|| "destino desconhecido".into());
            fail(&weak, format!("download falhou: HTTP {} (redirecionamento para {to} recusado)", resp.status().as_u16()));
            return;
        }
        if offset == 0 && !is_media_type(resp.headers().get(reqwest::header::CONTENT_TYPE)) {
            fail(&weak, "download falhou: o servidor de mídia não respondeu com áudio".into());
            return;
        }
        super::trace::mark("http.cabeçalho");
        if chunk == HEAD_CHUNK {
            // Recusou o trecho inteiro e aceitou o curto: só serve o começo. O som sai com
            // ele enquanto a outra URL vem.
            renewal.start(&url, true);
        }
        let ignored_range = resp.status() == reqwest::StatusCode::OK;
        if renewal.used > 0 && total.is_some() && parse_total(&resp) != total {
            fail(&weak, "download falhou: a outra URL é de um arquivo diferente".into());
            return;
        }
        if total.is_none() {
            total = parse_total(&resp).filter(|&t| t > 0);
            if let (Some(sf), Some(t)) = (weak.upgrade(), total) {
                sf.update(|s| s.total = Some(t));
            }
        }
        if ignored_range && offset > 0 {
            fail(&weak, "o servidor ignorou o cabeçalho Range".into());
            return;
        }
        let before = offset;
        loop {
            let got = match tokio::time::timeout(STALL_TIMEOUT, resp.chunk()).await {
                Ok(c) => c.map_err(|e| e.without_url().to_string()),
                Err(_) => Err(format!("nenhum dado em {} s", STALL_TIMEOUT.as_secs())),
            };
            match got {
                Ok(Some(bytes)) => {
                    if outage.since.is_some() {
                        outage.recovered(w.received());
                    }
                    match w.push(&bytes) {
                        Ok(true) => {
                            super::trace::mark("http.16k");
                            let Some(sf) = weak.upgrade() else { return };
                            let written = w.written;
                            sf.update(|s| s.written = written);
                        }
                        Ok(false) => {
                            if weak.strong_count() == 0 {
                                return; // faixa descartada no meio do corpo
                            }
                        }
                        Err(e) => {
                            fail(&weak, format!("erro gravando cache de áudio: {e}"));
                            return;
                        }
                    }
                }
                Ok(None) => break,
                Err(e) => {
                    if weak.strong_count() == 0 {
                        return;
                    }
                    if !outage.retry(w.received(), true).await {
                        fail(&weak, format!("conexão interrompida: {e}"));
                        return;
                    }
                    continue 'outer; // retoma do byte exato onde parou
                }
            }
        }
        if ignored_range {
            break; // corpo completo recebido numa única resposta
        }
        if w.received() == before {
            // 206 sem bytes: fim do arquivo (sem tamanho conhecido) ou servidor
            // com defeito — nunca repetir o mesmo pedido para sempre.
            if offset > 0 && total.is_none() {
                break;
            }
            if !outage.retry(offset, false).await {
                fail(&weak, "o servidor de mídia não enviou dados".into());
                return;
            }
            continue;
        }
        outage.recovered(w.received());
    }
    if let Err(e) = w.flush() {
        fail(&weak, format!("erro gravando cache de áudio: {e}"));
        return;
    }
    let end = w.written;
    if let Some(sf) = weak.upgrade() {
        sf.update(|s| {
            s.written = end;
            s.done = true;
            s.total = Some(end);
        });
    }
}

pub struct StreamReader {
    // `file` antes de `sf`: o handle fecha antes do Drop que apaga o arquivo.
    file: File,
    file_pos: u64,
    pos: u64,
    sf: Arc<StreamFile>,
    shared: Arc<Shared>,
    epoch: u64,
}

impl StreamReader {
    fn cancelled(&self) -> bool {
        self.shared.epoch.load(Ordering::Acquire) != self.epoch
    }

    fn aborted() -> io::Error {
        io::Error::new(io::ErrorKind::ConnectionAborted, "carregamento cancelado")
    }

    fn wait_total(&self) -> io::Result<Option<u64>> {
        let mut g = self.sf.st.lock().unwrap();
        loop {
            if g.total.is_some() || g.done {
                return Ok(g.total);
            }
            if let Some(e) = &g.error {
                return Err(io::Error::other(e.clone()));
            }
            if self.cancelled() {
                return Err(Self::aborted());
            }
            g = self.sf.cv.wait_timeout(g, Duration::from_millis(100)).unwrap().0;
        }
    }
}

impl Read for StreamReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let avail = {
            let mut g = self.sf.st.lock().unwrap();
            loop {
                if g.written > self.pos {
                    break g.written;
                }
                if g.done {
                    return Ok(0);
                }
                if let Some(e) = &g.error {
                    return Err(io::Error::other(e.clone()));
                }
                if self.cancelled() {
                    return Err(Self::aborted());
                }
                g = self.sf.cv.wait_timeout(g, Duration::from_millis(100)).unwrap().0;
            }
        };
        let want = ((avail - self.pos) as usize).min(buf.len());
        if self.file_pos != self.pos {
            self.file.seek(SeekFrom::Start(self.pos))?;
            self.file_pos = self.pos;
        }
        let n = self.file.read(&mut buf[..want])?;
        self.pos += n as u64;
        self.file_pos = self.pos;
        Ok(n)
    }
}

impl Seek for StreamReader {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let new = match to {
            SeekFrom::Start(n) => n as i128,
            SeekFrom::Current(d) => self.pos as i128 + d as i128,
            SeekFrom::End(d) => {
                let total = self.wait_total()?.ok_or_else(|| io::Error::other("tamanho desconhecido"))?;
                total as i128 + d as i128
            }
        };
        if new < 0 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "seek antes do início"));
        }
        self.pos = new as u64;
        Ok(self.pos)
    }
}

impl MediaSource for StreamReader {
    fn is_seekable(&self) -> bool {
        true
    }

    fn byte_len(&self) -> Option<u64> {
        self.wait_total().ok().flatten()
    }
}
