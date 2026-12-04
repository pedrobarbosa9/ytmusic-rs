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

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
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
/// Espera máxima entre duas tentativas durante uma queda.
const MAX_BACKOFF: Duration = Duration::from_secs(2);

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
    /// [`Self::start_with`] com a espera padrão (testes).
    #[cfg(test)]
    pub fn start(
        rt: &tokio::runtime::Handle,
        http: &reqwest::Client,
        url: String,
        dir: &Path,
        id: u64,
    ) -> io::Result<Arc<Self>> {
        let reconnect = Duration::from_secs(crate::models::DEFAULT_RECONNECT_SECS as u64);
        Self::start_with(rt, http, url, dir, id, reconnect)
    }

    /// `reconnect`: quanto esperar a rede voltar numa queda antes de falhar.
    pub fn start_with(
        rt: &tokio::runtime::Handle,
        http: &reqwest::Client,
        url: String,
        dir: &Path,
        id: u64,
        reconnect: Duration,
    ) -> io::Result<Arc<Self>> {
        std::fs::create_dir_all(dir)?;
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0);
        let path = dir.join(format!("{id}-{nonce}.part"));
        let file = File::create(&path)?;
        let sf = Arc::new(StreamFile { path, st: Mutex::new(DlState::default()), cv: Condvar::new(), keep: false });
        rt.spawn(download(http.clone(), url, file, Arc::downgrade(&sf), reconnect));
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
    /// As [`MAX_RETRIES`] primeiras valem sempre; depois, só dentro da janela e
    /// só para queda de rede (`network`: conexão recusada/derrubada, corpo
    /// parado). Erro HTTP (5xx, 429, 206 vazio) não melhora esperando a rede.
    async fn retry(&mut self, offset: u64, network: bool) -> bool {
        self.retries += 1;
        let since = *self.since.get_or_insert_with(Instant::now);
        if self.retries > MAX_RETRIES && (!network || since.elapsed() >= self.window) {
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

async fn download(http: reqwest::Client, url: String, file: File, weak: Weak<StreamFile>, reconnect: Duration) {
    let mut w = Writer::new(file);
    let mut total: Option<u64> = None;
    let mut outage = Outage::new(reconnect);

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
        let mut end = offset + RANGE_CHUNK - 1;
        if let Some(t) = total {
            end = end.min(t - 1);
        }
        super::trace::mark("http.pedido");
        let resp = http
            .get(&url)
            .header(RANGE, format!("bytes={offset}-{end}"))
            .send()
            .await
            .and_then(|r| r.error_for_status())
            // A URL do googlevideo (IP + assinatura) nunca entra em mensagens de erro.
            .map_err(|e| e.without_url());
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
        let ignored_range = resp.status() == reqwest::StatusCode::OK;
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
            let chunk = match tokio::time::timeout(STALL_TIMEOUT, resp.chunk()).await {
                Ok(c) => c.map_err(|e| e.without_url().to_string()),
                Err(_) => Err(format!("nenhum dado em {} s", STALL_TIMEOUT.as_secs())),
            };
            match chunk {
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
