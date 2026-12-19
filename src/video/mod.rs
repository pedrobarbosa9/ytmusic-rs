//! Modo vídeo (v2.1.0, opcional e desligado por padrão).
//!
//! O **áudio não muda em nada**: continua no `AudioEngine` (EQ, crossfade, velocidade,
//! dispositivo, Song Request). Aqui entra só a imagem, escrava do relógio dele: a thread
//! `ytm-video` pergunta a posição do áudio, baixa o segmento de ~5 s que a contém,
//! decodifica ([`mf`]) e publica o quadro da vez; a UI copia esse quadro para **uma**
//! textura, sempre a mesma.
//!
//! - **Desligado** = nada existe: sem thread, yt-dlp, Media Foundation, buffer nem textura
//!   ([`Video::started`] continua em 0; teste `v210_video_off_costs_nothing`).
//! - **Oculto** (bandeja, minimizado, tela fechada) = a thread solta decodificador e
//!   buffers e dorme até a tela voltar; a retomada entra na posição atual do áudio.
//! - **Seek, troca de faixa, gapless** = quadros e segmentos antigos são descartados na
//!   hora. O quadro só aparece se o vídeo é o da faixa atual ([`Video::texture`]), e o
//!   relógio só vale para o mesmo "slot" do motor (repetir/gapless trocam o slot).
//! - **Falha** (sem vídeo, rede, Windows sem decodificador) = a capa volta; o áudio segue.

pub mod fmp4;
#[cfg(windows)]
pub mod mf;
#[cfg(windows)]
mod mfdll;
#[cfg(all(test, windows))]
pub(crate) mod tests;

use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Duration;

use anyhow::{bail, ensure, Context, Result};
use eframe::egui::{self, Color32, ColorImage, TextureHandle, Vec2};

use fmp4::{Init, InitProbe};

use crate::audio::failure::Failure;
use crate::audio::stream::same_file;

/// Um arquivo de vídeo H.264 progressivo da faixa (yt-dlp).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Format {
    pub url: String,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
}

/// Melhor formato até `max_height` (a menor dimensão: vídeo vertical de 1080×1920 é
/// 1080p). A 30 fps sempre que houver: 60 fps dobra decodificação, cópia e desenho.
/// Nada dentro do teto = o menor que existir.
pub fn pick(formats: &[Format], max_height: u32) -> Option<&Format> {
    let side = |f: &Format| f.width.min(f.height);
    let fit = formats.iter().filter(|f| side(f) <= max_height).max_by_key(|f| (side(f), f.fps <= 30, std::cmp::Reverse(f.fps)));
    fit.or_else(|| formats.iter().min_by_key(|f| side(f)))
}

/// Relógio do áudio num instante.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Clock {
    /// Posição na mídia (já na velocidade escolhida).
    pub pos_ms: u64,
    pub playing: bool,
    pub speed: f32,
    /// Slot do motor: muda a cada faixa carregada, mesmo que seja a mesma de novo.
    pub slot: u64,
}

/// `None` = a faixa `id` não é a atual (ou o motor está parado).
pub type ClockFn = Arc<dyn Fn(&str) -> Option<Clock> + Send + Sync>;

type Boxed<T> = Pin<Box<dyn Future<Output = Result<T>> + Send>>;

/// De onde vêm os formatos e os bytes (o `Resolver` + HTTP; memória nos testes).
pub trait Source: Send + Sync {
    /// Formatos da faixa; `fresh` = ignora o que está guardado (URL recusada).
    fn formats(&self, id: &str, fresh: bool) -> Boxed<Vec<Format>>;
    /// `bytes=start-(end-1)`.
    fn range(&self, url: &str, start: u64, end: u64) -> Boxed<Vec<u8>>;
}

/// Situação para a interface.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Phase {
    #[default]
    Off,
    Loading,
    Playing,
    /// Sem vídeo para esta faixa; a capa fica (o texto vai na dica do botão).
    Unavailable(String),
}

/// Quadros prontos na fila da thread (além do que está na tela).
const AHEAD: usize = 2;
/// Segmento seguinte já pedido enquanto o atual toca.
const RETRY: [Duration; 3] = [Duration::from_millis(400), Duration::from_millis(1500), Duration::from_secs(4)];
/// v2.1.1: esgotadas as rápidas, a capa volta e o vídeo continua tentando de longe em
/// longe enquanto a tela está aberta (a rede voltou, a recusa passou). Antes ficava
/// "indisponível" até a próxima faixa.
#[cfg(not(test))]
const SLOW_RETRY: [Duration; 4] = [Duration::from_secs(15), Duration::from_secs(30), Duration::from_secs(60), Duration::from_secs(120)];
#[cfg(test)]
const SLOW_RETRY: [Duration; 4] = [Duration::from_millis(200); 4];
/// v2.1.1: outras URLs buscadas por segmento recusado (ver [`Worker::fetch`]).
const MAX_RENEW: usize = 3;
/// Sem quadro novo por este tempo tocando = mostra até os atrasados.
const STARVING: Duration = Duration::from_millis(1_200);
/// Salto do relógio tratado como seek (para trás; para a frente, além do segmento).
const BACK_MS: i64 = 250;

/// Contadores para o `--soak`, o diagnóstico e os testes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Stats {
    pub shown: u64,
    /// Decodificados tarde demais (não convertidos).
    pub skipped: u64,
    pub segments: u64,
    pub bytes: u64,
    /// Reposicionamentos (seek, volta da bandeja).
    pub seeks: u64,
    pub hardware: bool,
}

#[derive(Default)]
struct State {
    cancel: bool,
    visible: bool,
    /// Vezes que saiu da tela: esconder e mostrar antes de a thread perceber também
    /// precisa repor o quadro (a textura foi embora).
    hides: u32,
    /// A thread soltou tudo e dorme até a tela voltar.
    asleep: bool,
    max_height: u32,
    /// Quadro mais novo, esperando a UI.
    frame: Option<Arc<ColorImage>>,
    phase: Phase,
    /// Algo chegou (bytes, cancelamento, visibilidade): a espera da thread termina.
    poked: bool,
    stats: Stats,
}

struct Shared {
    st: Mutex<State>,
    cv: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.st.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn poke(&self) {
        self.lock().poked = true;
        self.cv.notify_all();
    }

    /// Dorme até `for_` ou até alguém chamar [`Self::poke`].
    fn wait(&self, for_: Duration) {
        let mut g = self.lock();
        if !g.poked && !g.cancel {
            g = self.cv.wait_timeout(g, for_).unwrap_or_else(|p| p.into_inner()).0;
        }
        g.poked = false;
    }
}

struct Job {
    id: String,
    shared: Arc<Shared>,
}

impl Drop for Job {
    fn drop(&mut self) {
        let mut g = self.shared.lock();
        g.cancel = true;
        g.frame = None;
        drop(g);
        self.shared.cv.notify_all();
    }
}

/// Lado da UI: no máximo um trabalho e uma textura.
pub struct Video {
    rt: tokio::runtime::Handle,
    source: Arc<dyn Source>,
    clock: ClockFn,
    repaint: Arc<dyn Fn() + Send + Sync>,
    job: Option<Job>,
    tex: Option<TextureHandle>,
    /// A textura tem um quadro do trabalho atual.
    fresh: bool,
    started: u64,
}

impl Video {
    pub fn new(rt: tokio::runtime::Handle, source: Arc<dyn Source>, clock: ClockFn, repaint: Arc<dyn Fn() + Send + Sync>) -> Self {
        Self { rt, source, clock, repaint, job: None, tex: None, fresh: false, started: 0 }
    }

    /// Chamado a cada quadro da UI: `Some((id, altura máxima))` = este vídeo está na
    /// tela; `None` = vídeo desligado ou faixa sem vídeo (encerra tudo).
    pub fn show(&mut self, want: Option<(&str, u32)>) {
        let Some((id, max_height)) = want else {
            self.stop();
            return;
        };
        if self.job.as_ref().is_none_or(|j| j.id != id) {
            self.stop();
            self.start(id, max_height);
        }
        if let Some(j) = &self.job {
            let mut g = j.shared.lock();
            if !g.visible || g.max_height != max_height {
                g.visible = true;
                g.max_height = max_height;
                g.poked = true;
                drop(g);
                j.shared.cv.notify_all();
            }
        }
    }

    /// A área do vídeo saiu de vista (bandeja, minimizado, tela fechada): para de
    /// decodificar já e devolve a textura; o trabalho continua pronto para voltar.
    pub fn hide(&mut self) {
        if let Some(j) = &self.job {
            let mut g = j.shared.lock();
            if g.visible {
                g.visible = false;
                g.hides += 1;
                g.frame = None;
                g.poked = true;
                drop(g);
                j.shared.cv.notify_all();
            }
        }
        self.tex = None;
        self.fresh = false;
    }

    /// [`Self::hide`] esperando (até `limit`) a thread soltar decodificador e buffers: a
    /// bandeja devolve a memória ao Windows logo depois.
    pub fn hide_and_wait(&mut self, limit: Duration) {
        self.hide();
        let Some(j) = &self.job else { return };
        let g = j.shared.lock();
        // Sem decodificador (resolvendo ou encerrada), não há o que esperar.
        if matches!(g.phase, Phase::Playing) {
            drop(j.shared.cv.wait_timeout_while(g, limit, |g| !g.asleep && !g.cancel));
        }
    }

    /// Fora da tela com a faixa `id` ainda valendo (`None` = outra faixa ou vídeo
    /// desligado): guarda o trabalho parado ou o encerra.
    pub fn park(&mut self, id: Option<&str>) {
        if id.is_some() && self.job.as_ref().map(|j| j.id.as_str()) == id {
            self.hide();
        } else {
            self.stop();
        }
    }

    /// Encerra o trabalho (a thread sai sozinha) e solta a textura.
    pub fn stop(&mut self) {
        self.job = None;
        self.tex = None;
        self.fresh = false;
    }

    /// Threads de vídeo já criadas (0 com o recurso desligado).
    pub fn started(&self) -> u64 {
        self.started
    }

    /// v2.1.4: o motor tem posição para `id` (tocando, pausado ou carregando)? Parado, não há
    /// quadro a mostrar.
    pub fn has_clock(&self, id: &str) -> bool {
        (self.clock)(id).is_some()
    }

    pub fn phase(&self) -> Phase {
        self.job.as_ref().map_or(Phase::Off, |j| j.shared.lock().phase.clone())
    }

    pub fn stats(&self) -> Stats {
        self.job.as_ref().map_or_else(Stats::default, |j| j.shared.lock().stats)
    }

    /// Textura (sempre a mesma) com o quadro mais novo do vídeo de `id`. `None` = ainda
    /// sem quadro, ou a faixa atual é outra: mostra a capa.
    pub fn texture(&mut self, ctx: &egui::Context, id: &str) -> Option<(egui::TextureId, Vec2)> {
        let job = self.job.as_ref().filter(|j| j.id == id)?;
        let frame = job.shared.lock().frame.take();
        if let Some(img) = frame {
            let opts = egui::TextureOptions::LINEAR;
            match &mut self.tex {
                // Mesmo tamanho: atualiza no lugar (o driver não realoca).
                Some(t) if t.size() == img.size => t.set_partial([0, 0], egui::ImageData::Color(img), opts),
                Some(t) => t.set(egui::ImageData::Color(img), opts),
                None => self.tex = Some(ctx.load_texture("video", egui::ImageData::Color(img), opts)),
            }
            self.fresh = true;
        }
        self.tex.as_ref().filter(|_| self.fresh).map(|t| (t.id(), t.size_vec2()))
    }

    fn start(&mut self, id: &str, max_height: u32) {
        let state = State { visible: true, max_height, phase: Phase::Loading, ..Default::default() };
        let shared = Arc::new(Shared { st: Mutex::new(state), cv: Condvar::new() });
        let worker = Worker {
            id: id.to_owned(),
            shared: shared.clone(),
            rt: self.rt.clone(),
            source: self.source.clone(),
            clock: self.clock.clone(),
            repaint: self.repaint.clone(),
        };
        self.started += 1;
        match std::thread::Builder::new().name("ytm-video".into()).spawn(move || worker.run()) {
            Ok(_) => self.job = Some(Job { id: id.to_owned(), shared }),
            Err(e) => tracing::warn!("thread de vídeo: {e}"),
        }
    }
}

/// Pedido de rede em andamento; largado = cancelado.
struct Pending<T> {
    rx: std::sync::mpsc::Receiver<Result<T>>,
    task: tokio::task::AbortHandle,
}

impl<T> Drop for Pending<T> {
    fn drop(&mut self) {
        self.task.abort();
    }
}

struct Worker {
    id: String,
    shared: Arc<Shared>,
    rt: tokio::runtime::Handle,
    source: Arc<dyn Source>,
    clock: ClockFn,
    repaint: Arc<dyn Fn() + Send + Sync>,
}

/// Por que o laço saiu sem erro.
enum Exit {
    Cancelled,
    /// A qualidade máxima mudou: abre outro formato.
    Quality,
}

/// Segmento na memória e a próxima amostra a decodificar.
struct Loaded {
    index: usize,
    bytes: Vec<u8>,
    samples: Vec<fmp4::Sample>,
    next: usize,
    /// Instantes de exibição em ordem (as amostras vêm em ordem de decodificação).
    order: Vec<i64>,
    end_ms: i64,
}

/// Até quando o quadro de `pts` fica na tela: o instante do próximo.
fn on_air_until(order: &[i64], end_ms: i64, pts: i64) -> i64 {
    order.get(order.partition_point(|p| *p <= pts)).copied().unwrap_or(end_ms)
}

/// Quadro pronto, esperando a vez.
struct Ready {
    pts: i64,
    until: i64,
    img: Arc<ColorImage>,
}

/// Imagens reutilizadas (a do quadro na tela volta quando o egui a solta).
#[derive(Default)]
struct Pool(Vec<Arc<ColorImage>>);

impl Pool {
    fn fill(&mut self, size: [usize; 2], f: impl FnOnce(&mut [Color32]) -> bool) -> Option<Arc<ColorImage>> {
        self.0.retain(|i| i.size == size);
        let slot = self.0.iter().position(|i| Arc::strong_count(i) == 1);
        let slot = slot.unwrap_or_else(|| {
            self.0.push(Arc::new(ColorImage::filled(size, Color32::BLACK)));
            self.0.len() - 1
        });
        let ok = f(&mut Arc::get_mut(&mut self.0[slot])?.pixels);
        ok.then(|| self.0[slot].clone())
    }
}

impl Worker {
    fn spawn<T: Send + 'static>(&self, fut: Boxed<T>) -> Pending<T> {
        let (tx, rx) = std::sync::mpsc::channel();
        let shared = self.shared.clone();
        let task = self.rt.spawn(async move {
            let _ = tx.send(fut.await);
            shared.poke();
        });
        Pending { rx, task: task.abort_handle() }
    }

    /// Espera um pedido; cancelar a faixa interrompe na hora.
    fn join<T: Send + 'static>(&self, fut: Boxed<T>) -> Option<Result<T>> {
        let p = self.spawn(fut);
        loop {
            match p.rx.try_recv() {
                Ok(r) => return Some(r),
                Err(std::sync::mpsc::TryRecvError::Disconnected) => return Some(Err(anyhow::anyhow!("pedido interrompido"))),
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
            if self.shared.lock().cancel {
                return None;
            }
            self.shared.wait(Duration::from_secs(1));
        }
    }

    fn set_phase(&self, phase: Phase) {
        let mut g = self.shared.lock();
        if g.phase != phase {
            g.phase = phase;
            drop(g);
            (self.repaint)();
        }
    }

    fn run(self) {
        // Erro de rede ou URL recusada: novas tentativas espaçadas, a 1ª já com URL nova.
        let mut failures = 0usize;
        let mut hardware = true;
        loop {
            let before = self.shared.lock().stats.shown;
            match self.play(failures > 0, &mut hardware) {
                Ok(Exit::Cancelled) => return,
                Ok(Exit::Quality) => failures = 0,
                Err(e) => {
                    let msg = crate::util::redact::error(&e);
                    if self.shared.lock().stats.shown > before {
                        failures = 0;
                    }
                    let permanent = e.downcast_ref::<NoVideo>().is_some() || msg.contains("decodificador");
                    let slow = failures.checked_sub(RETRY.len());
                    let delay = RETRY.get(failures).or_else(|| SLOW_RETRY.get(slow?));
                    let Some(delay) = delay.filter(|_| !permanent) else {
                        tracing::info!("vídeo indisponível: {msg}");
                        self.shared.lock().frame = None;
                        self.set_phase(Phase::Unavailable(msg));
                        return;
                    };
                    if slow == Some(0) {
                        // A capa volta; o áudio nunca soube de nada.
                        tracing::info!("vídeo fora do ar por ora: {msg}");
                        self.shared.lock().frame = None;
                        self.set_phase(Phase::Unavailable(msg));
                    } else {
                        tracing::debug!("vídeo: {msg}; nova tentativa");
                    }
                    failures += 1;
                    if !self.rest(*delay, slow.is_some()) {
                        return;
                    }
                }
            }
        }
    }

    /// Espera antes de tentar de novo; `false` = cancelado. `slow`: o prazo só corre com a
    /// tela aberta, e o áudio recarregado (o player retomou depois de uma queda) encerra a
    /// espera — a rede voltou.
    fn rest(&self, delay: Duration, slow: bool) -> bool {
        let slot = (self.clock)(&self.id).map(|c| c.slot);
        let mut until = std::time::Instant::now() + delay;
        loop {
            let visible = {
                let g = self.shared.lock();
                if g.cancel {
                    return false;
                }
                g.visible
            };
            let now = std::time::Instant::now();
            if slow {
                if !visible {
                    until = now + delay;
                } else if slot.is_some() && (self.clock)(&self.id).is_some_and(|c| Some(c.slot) != slot && c.playing) {
                    return true;
                }
            }
            let Some(left) = until.checked_duration_since(now).filter(|l| !l.is_zero()) else { return true };
            self.shared.wait(left.min(Duration::from_secs(1)));
        }
    }

    /// Cabeçalho + índice do arquivo (2–20 KB).
    fn open(&self, url: &str) -> Option<Result<Box<Init>>> {
        let (mut buf, mut upto) = (Vec::new(), 24 * 1024u64);
        for _ in 0..6 {
            let part = match self.join(self.source.range(url, buf.len() as u64, upto))? {
                Ok(p) => p,
                Err(e) => return Some(Err(e)),
            };
            if part.is_empty() {
                break;
            }
            buf.extend_from_slice(&part);
            match fmp4::parse_init(&buf) {
                Ok(InitProbe::Ready(i)) => return Some(Ok(i)),
                Ok(InitProbe::NeedBytes(n)) => upto = n.max(buf.len() as u64 + 1),
                Err(e) => return Some(Err(e)),
            }
        }
        Some(Err(anyhow::anyhow!("cabeçalho do vídeo incompleto")))
    }

    #[cfg(not(windows))]
    fn play(&self, _fresh: bool, _hardware: &mut bool) -> Result<Exit> {
        bail!("sem decodificador de vídeo nesta plataforma")
    }

    #[cfg(windows)]
    fn play(&self, fresh: bool, hardware: &mut bool) -> Result<Exit> {
        let Some(formats) = self.join(self.source.formats(&self.id, fresh)) else { return Ok(Exit::Cancelled) };
        let formats = formats?;
        let max_height = self.shared.lock().max_height;
        let format = pick(&formats, max_height).ok_or(NoVideo)?;
        let Some(init) = self.open(&format.url) else { return Ok(Exit::Cancelled) };
        let init = init?;
        // Trocada em andamento se o servidor recusar um segmento.
        let url = Arc::new(Mutex::new(format.url.clone()));

        let mut pool = Pool::default();
        let mut decoder: Option<mf::Decoder> = None;
        let mut queue: VecDeque<Ready> = VecDeque::new();
        let mut cur: Option<Loaded> = None;
        let mut ahead: Option<(usize, Pending<Vec<u8>>)> = None;
        // Quadro na tela e quando ele entrou.
        let mut shown = i64::MIN;
        let mut shown_at = std::time::Instant::now();
        let mut slot: Option<u64> = None;
        let mut slot_since = std::time::Instant::now();
        let (mut finished, mut annex) = (false, Vec::new());
        let mut hides = self.shared.lock().hides;

        loop {
            let (cancel, visible, want_height) = {
                let g = self.shared.lock();
                (g.cancel, g.visible && g.hides == hides, g.max_height)
            };
            if cancel {
                return Ok(Exit::Cancelled);
            }
            if want_height != max_height && pick(&formats, want_height) != Some(format) {
                return Ok(Exit::Quality);
            }
            if !visible {
                // Oculto: nada fica alocado (decodificador, GPU, imagens, segmentos) e a
                // thread dorme sem prazo até a tela voltar ou a faixa mudar.
                (decoder, cur, ahead) = (None, None, None);
                queue.clear();
                pool.0.clear();
                (shown, finished) = (i64::MIN, false);
                let mut g = self.shared.lock();
                g.frame = None;
                g.asleep = true;
                self.shared.cv.notify_all();
                while !g.visible && !g.cancel {
                    g = self.shared.cv.wait(g).unwrap_or_else(|p| p.into_inner());
                }
                g.asleep = false;
                hides = g.hides;
                g.poked = false;
                continue;
            }

            let Some(clock) = (self.clock)(&self.id) else {
                // Outra faixa (a UI vai encerrar este trabalho) ou motor parado: nada na tela.
                queue.clear();
                self.shared.lock().frame = None;
                slot = None;
                self.shared.wait(Duration::from_millis(120));
                continue;
            };
            if slot != Some(clock.slot) {
                // O motor trocou de faixa um instante antes de o app saber (gapless): o
                // relógio novo só vale depois de um tempo ainda apontando para este id
                // (repetir a faixa), para não mostrar o vídeo antigo na música nova.
                if slot.is_none() {
                    slot = Some(clock.slot);
                } else {
                    queue.clear();
                    if slot_since.elapsed() < Duration::from_millis(300) {
                        self.shared.wait(Duration::from_millis(40));
                        continue;
                    }
                    slot = Some(clock.slot);
                }
            }
            slot_since = std::time::Instant::now();

            let now = clock.pos_ms as i64;
            let target = init.segment_at(clock.pos_ms);
            let loaded = cur.as_ref().map(|c| c.index);
            let back = now + BACK_MS < shown.max(queue.front().map_or(i64::MIN, |q| q.pts - 2_000));
            let far = loaded.is_some_and(|i| target > i + 1);
            if back || far || loaded.is_none() {
                // Seek (ou começo/volta): tudo o que era da posição antiga vai embora.
                if loaded.is_some() || back {
                    self.shared.lock().stats.seeks += 1;
                }
                queue.clear();
                (shown, finished) = (i64::MIN, false);
                if let Some(d) = &mut decoder {
                    d.flush()?;
                }
                let reuse = cur.take().filter(|c| c.index == target).map(|c| Loaded { next: 0, ..c });
                if ahead.as_ref().is_some_and(|(i, _)| *i != target) {
                    ahead = None;
                }
                match reuse {
                    Some(c) => cur = Some(c),
                    None => {
                        let p = ahead.take().map_or_else(|| self.fetch(&url, &init, target), |(_, p)| Ok(p))?;
                        match self.receive(p) {
                            Some(b) => cur = Some(self.load(&init, target, b?)?),
                            None => continue,
                        }
                    }
                }
                shown_at = std::time::Instant::now();
                continue;
            }

            // Máquina lenta: sem quadro novo há um tempo, aceita um atrasado em vez de
            // congelar a imagem tentando alcançar o som.
            let starving = clock.playing && shown_at.elapsed() > STARVING;
            // O quadro da vez é o que está no ar agora; os vencidos são descartados.
            while !starving && queue.front().is_some_and(|q| q.until <= now) {
                queue.pop_front();
                self.shared.lock().stats.skipped += 1;
            }
            if queue.front().is_some_and(|q| q.pts <= now) {
                let Some(Ready { pts, img, .. }) = queue.pop_front() else { continue };
                (shown, shown_at) = (pts, std::time::Instant::now());
                let mut g = self.shared.lock();
                if !g.visible || g.hides != hides {
                    continue;
                }
                g.frame = Some(img);
                g.stats.shown += 1;
                g.stats.hardware = decoder.as_ref().is_some_and(mf::Decoder::is_hardware);
                g.phase = Phase::Playing;
                drop(g);
                (self.repaint)();
            }

            // Decodifica até ter quadros à frente.
            if queue.len() < AHEAD && !finished {
                let c = cur.as_mut().context("segmento ausente")?;
                if ahead.is_none() && c.index + 1 < init.segments.len() {
                    ahead = Some((c.index + 1, self.fetch(&url, &init, c.index + 1)?));
                }
                let d = match &mut decoder {
                    Some(d) => d,
                    None => decoder.insert(self.decoder(&init, hardware)?),
                };
                let mut skipped = 0;
                let (order, end_ms) = (&c.order, c.end_ms);
                let mut sink = |pts: i64, f: &mf::FrameView| {
                    // Já passou da hora (logo depois de um seek, ou CPU ocupada):
                    // decodifica, mas não converte nem mostra.
                    let until = on_air_until(order, end_ms, pts);
                    if until <= now && !starving {
                        skipped += 1;
                        return;
                    }
                    let (w, h) = f.size();
                    if let Some(img) = pool.fill([w, h], |px| f.to_rgba(px)) {
                        let at = queue.partition_point(|q| q.pts < pts);
                        queue.insert(at, Ready { pts, until, img });
                    }
                };
                let step = match c.samples.get(c.next) {
                    Some(s) => {
                        c.next += 1;
                        init.annex_b(&c.bytes[s.range.clone()], &mut annex)?;
                        d.decode(&annex, s.pts_ms, &mut sink)
                    }
                    None if c.index + 1 < init.segments.len() => {
                        let next = c.index + 1;
                        let (_, p) = ahead.take().context("próximo segmento não pedido")?;
                        match self.receive(p) {
                            Some(b) => cur = Some(self.load(&init, next, b?)?),
                            None => continue,
                        }
                        Ok(())
                    }
                    None => {
                        finished = true;
                        d.finish(&mut sink)
                    }
                };
                if skipped > 0 {
                    self.shared.lock().stats.skipped += skipped;
                }
                if let Err(e) = step {
                    // A GPU recusou no meio (driver reiniciado, modo não suportado): segue
                    // em software a partir do começo do segmento.
                    if std::mem::take(hardware) {
                        tracing::debug!("vídeo: GPU falhou ({e}); decodificando em software");
                        (decoder, cur) = (None, None);
                        continue;
                    }
                    return Err(e);
                }
                continue;
            }

            // Pausado: só um seek ou a volta do play importam (a UI nos acorda a cada
            // quadro dela; o prazo cobre o resto).
            let next = queue.front().map_or(250, |q| q.pts - now);
            let ms = if clock.playing { (next as f32 / clock.speed.max(0.1)).clamp(1.0, 250.0) as u64 } else { 100 };
            self.shared.wait(Duration::from_millis(ms));
        }
    }

    /// Decodificador para este arquivo. v2.1.2: se com a GPU ele nem abre (driver que
    /// recusa o formato ou o tamanho), segue em software — antes só a recusa no meio do
    /// vídeo tinha essa saída, e a da criação virava "vídeo indisponível" até trocar de faixa.
    #[cfg(windows)]
    fn decoder(&self, init: &Init, hardware: &mut bool) -> Result<mf::Decoder> {
        let open = |gpu: bool| {
            #[cfg(test)]
            if gpu && tests::gpu_refuses(&self.id) {
                bail!("o decodificador recusou o formato do vídeo");
            }
            mf::Decoder::new(init.width, init.height, gpu)
        };
        match open(*hardware) {
            Err(e) if std::mem::take(hardware) => {
                tracing::debug!("vídeo: a GPU não abriu o decodificador ({e}); tentando em software");
                open(false)
            }
            r => r,
        }
    }

    /// v2.1.1: cerca de 1 em cada 5 URLs só entrega o primeiro minuto (ver
    /// `audio/stream.rs`). Segmento recusado = outra URL do mesmo arquivo, dentro do
    /// próprio pedido: o seguinte é pedido um segmento antes, e a imagem nem percebe.
    /// Antes o vídeo parava ali e recomeçava do cabeçalho.
    fn fetch(&self, url: &Arc<Mutex<String>>, init: &Init, index: usize) -> Result<Pending<Vec<u8>>> {
        let s = init.segments.get(index).context("segmento inexistente")?;
        ensure!(s.size > 0 && s.size <= fmp4::MAX_SEGMENT_BYTES, "segmento de vídeo com tamanho inesperado");
        let (source, id, url, range) = (self.source.clone(), self.id.clone(), url.clone(), (s.offset, s.offset + s.size));
        Ok(self.spawn(Box::pin(async move {
            let mut left = MAX_RENEW;
            loop {
                let from = url.lock().unwrap_or_else(|p| p.into_inner()).clone();
                let e = match source.range(&from, range.0, range.1).await {
                    Ok(b) => return Ok(b),
                    Err(e) => e,
                };
                let refused = matches!(Failure::of(&crate::util::redact::error(&e)), Failure::Refused(_));
                if !refused || left == 0 {
                    return Err(e);
                }
                left -= 1;
                let formats = source.formats(&id, true).await?;
                let Some(new) = formats.into_iter().find(|f| same_file(&f.url, &from)) else { return Err(e) };
                tracing::info!("vídeo: URL recusada; seguindo por outra do mesmo arquivo");
                *url.lock().unwrap_or_else(|p| p.into_inner()) = new.url;
            }
        })))
    }

    /// Espera o segmento; `None` = cancelado ou escondido enquanto esperava.
    fn receive(&self, p: Pending<Vec<u8>>) -> Option<Result<Vec<u8>>> {
        loop {
            match p.rx.try_recv() {
                Ok(r) => return Some(r),
                Err(std::sync::mpsc::TryRecvError::Disconnected) => return Some(Err(anyhow::anyhow!("pedido interrompido"))),
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
            {
                let g = self.shared.lock();
                if g.cancel || !g.visible {
                    return None;
                }
            }
            self.shared.wait(Duration::from_secs(1));
        }
    }

    fn load(&self, init: &Init, index: usize, bytes: Vec<u8>) -> Result<Loaded> {
        let samples = init.samples(&bytes)?;
        ensure!(!samples.is_empty(), "segmento de vídeo vazio");
        let mut g = self.shared.lock();
        g.stats.segments += 1;
        g.stats.bytes += bytes.len() as u64;
        let mut order: Vec<i64> = samples.iter().map(|s| s.pts_ms).collect();
        order.sort_unstable();
        let end_ms = init.segments.get(index).map_or(i64::MAX, |s| s.end_ms as i64);
        Ok(Loaded { index, bytes, samples, next: 0, order, end_ms })
    }
}

/// A faixa não tem vídeo H.264 progressivo.
#[derive(Debug)]
pub struct NoVideo;

impl std::fmt::Display for NoVideo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("esta faixa não tem vídeo disponível")
    }
}

impl std::error::Error for NoVideo {}

/// Fonte real: formatos pelo yt-dlp (em memória, até a URL vencer) e bytes por HTTPS do
/// googlevideo, com o mesmo cliente do áudio.
pub struct Online {
    pub resolver: Arc<crate::audio::resolver::Resolver>,
    pub api: Arc<crate::api::innertube::InnerTube>,
}

impl Source for Online {
    fn formats(&self, id: &str, fresh: bool) -> Boxed<Vec<Format>> {
        let (resolver, api, id) = (self.resolver.clone(), self.api.clone(), id.to_owned());
        Box::pin(async move { resolver.resolve_video(&id, api.session().as_deref(), fresh).await })
    }

    fn range(&self, url: &str, start: u64, end: u64) -> Boxed<Vec<u8>> {
        let (http, url) = (self.api.http().clone(), url.to_owned());
        Box::pin(async move {
            ensure!(crate::util::validate::is_allowed_stream_url(&url), "endereço de vídeo fora da allowlist");
            ensure!(start < end && end - start <= fmp4::MAX_SEGMENT_BYTES, "intervalo de vídeo inválido");
            let resp = http
                .get(&url)
                .header(reqwest::header::RANGE, format!("bytes={start}-{}", end - 1))
                .timeout(Duration::from_secs(30))
                .send()
                .await
                .map_err(|e| e.without_url())?;
            let status = resp.status();
            if status != reqwest::StatusCode::PARTIAL_CONTENT {
                bail!("o servidor de vídeo respondeu HTTP {}", status.as_u16());
            }
            let len = (end - start) as usize;
            let body = crate::util::net::read_capped(resp, len).await?;
            // O fim do arquivo pode vir antes no 1º pedido (cabeçalho de vídeo curto).
            ensure!(body.len() == len || start == 0, "segmento de vídeo incompleto");
            Ok(body)
        })
    }
}
