//! Download progressivo para arquivo temporário + leitor `Read + Seek` que
//! bloqueia (de forma cancelável) até os bytes pedidos chegarem.
//!
//! Usar disco em vez de RAM mantém o consumo de memória constante mesmo em
//! mixes de 1 hora. O download usa requisições `Range` em blocos, que é o
//! padrão aceito pelo googlevideo sem estrangulamento de velocidade.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::time::Duration;

use reqwest::header::{CONTENT_RANGE, RANGE};
use symphonia::core::io::MediaSource;

use super::engine::Shared;

const RANGE_CHUNK: u64 = 2 * 1024 * 1024;
const MAX_RETRIES: u32 = 4;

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
    pub fn start(
        rt: &tokio::runtime::Handle,
        http: &reqwest::Client,
        url: String,
        dir: &Path,
        id: u64,
    ) -> io::Result<Arc<Self>> {
        std::fs::create_dir_all(dir)?;
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0);
        let path = dir.join(format!("{id}-{nonce}.part"));
        let file = File::create(&path)?;
        let sf = Arc::new(StreamFile { path, st: Mutex::new(DlState::default()), cv: Condvar::new(), keep: false });
        rt.spawn(download(http.clone(), url, file, Arc::downgrade(&sf)));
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

async fn download(http: reqwest::Client, url: String, mut file: File, weak: Weak<StreamFile>) {
    let mut offset: u64 = 0;
    let mut total: Option<u64> = None;
    let mut retries = 0u32;

    let fail = |weak: &Weak<StreamFile>, msg: String| {
        if let Some(sf) = weak.upgrade() {
            sf.update(|s| s.error = Some(msg));
        }
    };

    'outer: loop {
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
                retries += 1;
                if fatal || retries > MAX_RETRIES {
                    fail(&weak, format!("download falhou: {e}"));
                    return;
                }
                tokio::time::sleep(Duration::from_millis(400 * retries as u64)).await;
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
            match resp.chunk().await {
                Ok(Some(bytes)) => {
                    if let Err(e) = file.write_all(&bytes) {
                        fail(&weak, format!("erro gravando cache de áudio: {e}"));
                        return;
                    }
                    offset += bytes.len() as u64;
                    let Some(sf) = weak.upgrade() else { return };
                    sf.update(|s| s.written = offset);
                }
                Ok(None) => break,
                Err(e) => {
                    let e = e.without_url();
                    retries += 1;
                    if retries > MAX_RETRIES {
                        fail(&weak, format!("conexão interrompida: {e}"));
                        return;
                    }
                    tokio::time::sleep(Duration::from_millis(400 * retries as u64)).await;
                    continue 'outer; // retoma do offset atual
                }
            }
        }
        if ignored_range {
            break; // corpo completo recebido numa única resposta
        }
        if offset == before {
            // 206 sem bytes: fim do arquivo (sem tamanho conhecido) ou servidor
            // com defeito — nunca repetir o mesmo pedido para sempre.
            if offset > 0 && total.is_none() {
                break;
            }
            retries += 1;
            if retries > MAX_RETRIES {
                fail(&weak, "o servidor de mídia não enviou dados".into());
                return;
            }
            tokio::time::sleep(Duration::from_millis(400 * retries as u64)).await;
            continue;
        }
        retries = 0;
    }
    let _ = file.flush();
    if let Some(sf) = weak.upgrade() {
        sf.update(|s| {
            s.done = true;
            s.total = Some(offset);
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
