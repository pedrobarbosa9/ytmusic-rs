//! 2.0.0: marcas de tempo do início da reprodução (clique → som), só nos testes ao
//! vivo `live_startup_*`. No app (fora de `cfg(test)`) `mark` é vazio: nenhum custo no
//! caminho de áudio.
//!
//! Etapas marcadas: `clique` (controlador escolhe a faixa), `resolve` (tarefa de
//! resolução começa), `ytdlp.início` (subprocesso), `url` (URL pronta: cache ou
//! yt-dlp), `meta` (loudness do `player`), `pronto` (motor recebe a fonte),
//! `http.pedido`/`http.cabeçalho`/`http.16k` (download do stream), `sonda` (contêiner e
//! codec abertos), `pcm` (1º bloco decodificado), `saída.abrir`/`saída.aberta`
//! (dispositivo) e `som` (1º bloco entregue ao dispositivo).

#[cfg(test)]
static ON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
#[cfg(test)]
static MARKS: std::sync::Mutex<Vec<(&'static str, std::time::Instant)>> = std::sync::Mutex::new(Vec::new());

#[cfg(test)]
pub fn mark(label: &'static str) {
    if ON.load(std::sync::atomic::Ordering::Relaxed) {
        MARKS.lock().unwrap_or_else(|p| p.into_inner()).push((label, std::time::Instant::now()));
    }
}

#[cfg(not(test))]
#[inline(always)]
pub fn mark(_: &'static str) {}

/// Começa uma medição (apaga as marcas anteriores).
#[cfg(test)]
pub fn start() {
    MARKS.lock().unwrap_or_else(|p| p.into_inner()).clear();
    ON.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// Já houve a marca `label` desde o `start`?
#[cfg(test)]
pub fn seen(label: &str) -> bool {
    MARKS.lock().unwrap_or_else(|p| p.into_inner()).iter().any(|m| m.0 == label)
}

/// Termina e devolve as marcas, em ordem.
#[cfg(test)]
pub fn take() -> Vec<(&'static str, std::time::Instant)> {
    ON.store(false, std::sync::atomic::Ordering::Relaxed);
    std::mem::take(&mut *MARKS.lock().unwrap_or_else(|p| p.into_inner()))
}
