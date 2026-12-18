//! Cache de miniaturas em dois níveis:
//! - RAM/VRAM: LRU estrito de [`MAX_TEXTURES`] texturas; as despejadas são
//!   descartadas (o `TextureHandle` cai e o egui libera a textura na GPU).
//! - Disco: bytes comprimidos no SQLite ([`Store`]), teto de 250 MB.
//!
//! - RAM (v2.1.2): imagens decodificadas que estão **para entrar** na tela ([`Warm`], até
//!   [`MAX_DECODED`] bytes): aparecem no mesmo quadro em que são pedidas. Quem vai para a
//!   GPU sai daqui, e o que ninguém pede mais por [`WARM_STALE`] quadros também. (Guardar
//!   também o que já foi mostrado custou +5,5 MB de heap e ~13 MB de WS no `--soak`, para
//!   ganhar o que as 80 texturas residentes já dão.)
//!
//! Baixa no tamanho exato de exibição, apenas de CDNs permitidos, e cancela downloads
//! pendentes ao trocar de tela.
//!
//! **Pré-busca** (v2.1.2, [`ThumbCache::prefetch`]): as telas pedem também as capas logo
//! fora da área visível e as das próximas faixas. Ela nunca cria textura (o teto de
//! [`MAX_TEXTURES`] continua só do que foi mostrado), anda em fila própria de
//! [`MAX_PREFETCH`] downloads, espera enquanto houver fila do que está na tela, não
//! redesenha a janela quando termina e é abandonada se a rolagem passou reto.
//!
//! **Um tamanho serve a outro**: uma textura até 2× maior é usada como está; uma maior
//! ainda na RAM é reduzida sem rede; e, enquanto a nítida não chega, aparece a que já
//! existe da mesma capa no lugar do retângulo cinza ([`ThumbCache::stand_in`]).
//!
//! v1.6: cada capa decodificada traz as cores dominantes ([`dominant_colors`],
//! amostra de 32×32 fora da thread da UI) para o degradê da tela Tocando agora.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, ColorImage, TextureHandle, TextureOptions};
use tokio::sync::Semaphore;
use tokio::task::AbortHandle;

use crate::cache::store::{cover_key, Store};
use crate::models::sized_thumb;
use crate::util::validate::is_allowed_image_url;

/// Máximo de texturas residentes. Texturas usadas no frame atual nunca são
/// despejadas, então o limite só é ultrapassado se mais que isso estiver visível.
pub const MAX_TEXTURES: usize = 80;
const MAX_CONCURRENT: usize = 6;
/// v2.1.2: pré-buscas simultâneas, à parte das [`MAX_CONCURRENT`] do que está na tela. Com 3,
/// uma rolagem de 60 linhas/s alcançava a pré-busca e quase nada chegava pronto.
const MAX_PREFETCH: usize = 6;
/// v2.1.2: teto das imagens decodificadas na RAM (~32 cards de 176 px, ou centenas de
/// linhas de lista, em 100% de escala).
pub const MAX_DECODED: usize = 4 * 1024 * 1024;
/// Imagem pronta que nenhum quadro pede por este tanto de quadros sai da RAM.
const WARM_STALE: u64 = 90;
/// Pré-busca que nenhum quadro pediu de novo por este tanto de quadros é abandonada.
const PREFETCH_STALE: u64 = 20;
/// O mesmo para uma capa que saiu da tela antes de a carga dela começar: numa rolagem
/// rápida, a fila ficava cheia de linhas que já tinham passado.
const LOADING_STALE: u64 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Shape {
    /// Recorte quadrado central (capas, avatares).
    Square,
    /// Mantém a proporção (banner de artista); `px` = largura.
    Banner,
}

type Key = (String, u32, Shape);

enum Entry {
    /// Na tela, sem imagem ainda (`since`: quando apareceu; `asked`: último quadro em que
    /// foi pedida).
    Loading { task: AbortHandle, state: Arc<LoadState>, since: Instant, asked: u64 },
    /// v2.1.2: pré-busca em andamento. `state` é dividido com a tarefa.
    Prefetch { task: AbortHandle, state: Arc<LoadState>, asked: u64 },
    Ready { tex: TextureHandle, last_used: u64, colors: [Color32; 2] },
    Failed,
}

#[derive(Default)]
struct LoadState {
    /// Já saiu da fila (baixando ou decodificando).
    started: AtomicBool,
    /// Pré-busca cuja capa entrou na tela antes de ficar pronta: redesenhar ao terminar.
    wanted: AtomicBool,
    /// Resultado já enviado (quem chegar depois de `wanted` pede o quadro).
    done: AtomicBool,
}

type Decoded = Option<(Arc<ColorImage>, [Color32; 2])>;

/// Uma carga do que está na tela. Vai dentro da tarefa: cancelada ou concluída, a conta cai.
struct OnScreen(Arc<AtomicUsize>);

impl OnScreen {
    fn new(count: &Arc<AtomicUsize>) -> Self {
        count.fetch_add(1, Ordering::SeqCst);
        Self(count.clone())
    }
}

impl Drop for OnScreen {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// v2.1.2: imagem decodificada guardada na RAM.
struct Warm {
    img: Arc<ColorImage>,
    colors: [Color32; 2],
    last_used: u64,
}

fn bytes_of(img: &ColorImage) -> usize {
    img.pixels.len() * 4
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ThumbStats {
    pub textures: usize,
    pub pending: usize,
    /// v2.1.2: pré-buscas em andamento e bytes decodificados na RAM.
    pub prefetching: usize,
    pub decoded: usize,
    /// v2.1.2, desde o início: capas que entraram na tela já prontas, as que fizeram
    /// esperar e quanto esperaram (soma e pior caso).
    pub instant: u64,
    pub waited: u64,
    pub wait: Duration,
    pub worst: Duration,
}

pub struct ThumbCache {
    entries: HashMap<Key, Entry>,
    /// v2.1.2: imagens decodificadas, e quanto elas ocupam.
    warm: HashMap<Key, Warm>,
    warm_bytes: usize,
    /// Bytes que a pré-busca já pediu neste quadro: passou do teto, o resto fica para
    /// depois (senão uma capa expulsaria a outra a cada quadro).
    reserved: usize,
    counters: ThumbStats,
    /// Esvaziado neste quadro ([`Self::clear`]): o quadro em que a janela vai para a bandeja
    /// ainda é desenhado até o fim, e baixava e subia de novo para a GPU a tela inteira.
    asleep: bool,
    frame: u64,
    tx: Sender<(Key, Decoded)>,
    rx: Receiver<(Key, Decoded)>,
    http: reqwest::Client,
    rt: tokio::runtime::Handle,
    store: Arc<Store>,
    permits: Arc<Semaphore>,
    prefetch_permits: Arc<Semaphore>,
    /// Cargas do que está na tela, na fila ou em andamento.
    on_screen: Arc<AtomicUsize>,
    /// Testes: demora de rede simulada em cada carga.
    #[cfg(test)]
    pub(crate) latency: Duration,
    /// Testes e medição A/B: sem pré-busca nem cópia na RAM (como até a v2.1.1).
    #[cfg(test)]
    pub(crate) plain: bool,
}

impl ThumbCache {
    pub fn new(http: reqwest::Client, rt: tokio::runtime::Handle, store: Arc<Store>) -> Self {
        let (tx, rx) = channel();
        Self {
            entries: HashMap::new(),
            warm: HashMap::new(),
            warm_bytes: 0,
            reserved: 0,
            counters: ThumbStats::default(),
            asleep: false,
            frame: 0,
            tx,
            rx,
            http,
            rt,
            store,
            permits: Arc::new(Semaphore::new(MAX_CONCURRENT)),
            prefetch_permits: Arc::new(Semaphore::new(MAX_PREFETCH)),
            on_screen: Arc::default(),
            #[cfg(test)]
            latency: Duration::ZERO,
            #[cfg(test)]
            plain: false,
        }
    }

    /// Recebe as imagens decodificadas: a que está na tela vai para a GPU, a da
    /// pré-busca espera na RAM.
    pub fn begin_frame(&mut self, ctx: &egui::Context) {
        self.frame += 1;
        self.reserved = 0;
        self.asleep = false;
        while let Ok((key, img)) = self.rx.try_recv() {
            let entry = match self.entries.get(&key) {
                // Saiu da tela enquanto baixava: fica pronta para a volta, sem ocupar a GPU.
                Some(Entry::Loading { asked, .. }) if asked + LOADING_STALE < self.frame => match img {
                    Some((img, colors)) => {
                        self.keep(key.clone(), img, colors);
                        self.entries.remove(&key);
                        continue;
                    }
                    None => Entry::Failed,
                },
                Some(Entry::Loading { since, .. }) => {
                    let waited = since.elapsed();
                    match img {
                        Some((img, colors)) => {
                            self.counters.waited += 1;
                            self.counters.wait += waited;
                            self.counters.worst = self.counters.worst.max(waited);
                            self.upload(ctx, img, colors)
                        }
                        None => Entry::Failed,
                    }
                }
                Some(Entry::Prefetch { .. }) => match img {
                    Some((img, colors)) => {
                        self.keep(key.clone(), img, colors);
                        self.entries.remove(&key);
                        continue;
                    }
                    None => Entry::Failed,
                },
                // Ignora resultados de downloads cancelados (entrada removida).
                _ => continue,
            };
            self.entries.insert(key, entry);
        }
    }

    /// Textura nova (a imagem é solta assim que o egui a envia).
    fn upload(&self, ctx: &egui::Context, img: Arc<ColorImage>, colors: [Color32; 2]) -> Entry {
        let tex = ctx.load_texture("thumb", egui::ImageData::Color(img), TextureOptions::LINEAR);
        Entry::Ready { tex, last_used: self.frame, colors }
    }

    /// Tira uma imagem da RAM.
    fn take_warm(&mut self, key: &Key) -> Option<Warm> {
        let w = self.warm.remove(key)?;
        self.warm_bytes -= bytes_of(&w.img);
        Some(w)
    }

    /// Guarda a imagem da pré-busca, tirando as pedidas há mais tempo se não couber.
    fn keep(&mut self, key: Key, img: Arc<ColorImage>, colors: [Color32; 2]) {
        let size = bytes_of(&img);
        #[cfg(test)]
        if self.plain {
            return;
        }
        if size > MAX_DECODED / 2 {
            return; // capa enorme (Tocando agora em 4K): só a textura
        }
        if let Some(old) = self.warm.insert(key, Warm { img, colors, last_used: self.frame }) {
            self.warm_bytes -= bytes_of(&old.img);
        }
        self.warm_bytes += size;
        while self.warm_bytes > MAX_DECODED {
            let Some(k) = self.warm.iter().min_by_key(|(_, w)| w.last_used).map(|(k, _)| k.clone()) else { break };
            self.take_warm(&k);
        }
    }

    /// Aplica o LRU: despeja as texturas menos usadas acima do limite.
    pub fn end_frame(&mut self) {
        let ready = self.entries.values().filter(|e| matches!(e, Entry::Ready { .. })).count();
        if ready > MAX_TEXTURES {
            let mut aged: Vec<(Key, u64)> = self
                .entries
                .iter()
                .filter_map(|(k, e)| match e {
                    Entry::Ready { last_used, .. } if *last_used < self.frame => Some((k.clone(), *last_used)),
                    _ => None,
                })
                .collect();
            aged.sort_by_key(|(_, t)| *t);
            for (k, _) in aged.into_iter().take(ready - MAX_TEXTURES) {
                self.entries.remove(&k); // drop do TextureHandle => textura liberada
            }
        }
        // Cargas ainda na fila que a rolagem deixou para trás.
        let frame = self.frame;
        self.entries.retain(|_, e| {
            let (task, state, stale) = match e {
                Entry::Prefetch { task, state, asked } => (task, state, *asked + PREFETCH_STALE < frame),
                Entry::Loading { task, state, asked, .. } => (task, state, *asked + LOADING_STALE < frame),
                _ => return true,
            };
            if !stale || state.started.load(Ordering::Relaxed) {
                return true;
            }
            task.abort();
            false
        });
        let old: Vec<Key> = self.warm.iter().filter(|(_, w)| w.last_used + WARM_STALE < frame).map(|(k, _)| k.clone()).collect();
        for k in old {
            self.take_warm(&k);
        }
        // Falhas não ficam para sempre (rede pode voltar).
        if self.entries.len() > MAX_TEXTURES * 4 {
            self.entries.retain(|_, e| !matches!(e, Entry::Failed));
        }
    }

    /// Cancela downloads em andamento (troca rápida de tela).
    pub fn cancel_pending(&mut self) {
        self.entries.retain(|_, e| match e {
            Entry::Loading { task, .. } | Entry::Prefetch { task, .. } => {
                task.abort();
                false
            }
            _ => true,
        });
    }

    /// Libera todas as texturas e as cópias na RAM (janela minimizada ou na bandeja).
    pub fn clear(&mut self) {
        self.cancel_pending();
        self.entries.clear();
        self.warm = HashMap::new();
        self.warm_bytes = 0;
        self.asleep = true;
    }

    pub fn stats(&self) -> ThumbStats {
        let mut s = ThumbStats { decoded: self.warm_bytes, ..self.counters };
        for e in self.entries.values() {
            match e {
                Entry::Ready { .. } => s.textures += 1,
                Entry::Loading { .. } => s.pending += 1,
                Entry::Prefetch { .. } => s.prefetching += 1,
                Entry::Failed => {}
            }
        }
        s
    }

    /// v1.6: cores dominantes ([principal, média]) da capa já carregada. v2.1.2: de
    /// qualquer tamanho dela — o fundo da tela Tocando agora já nasce com a cor.
    pub fn colors(&self, url: &str, px: u32, shape: Shape) -> Option<[Color32; 2]> {
        let key = (url.to_owned(), Self::bucket(px), shape);
        if let Some(Entry::Ready { colors, .. }) = self.entries.get(&key) {
            return Some(*colors);
        }
        let any = self.entries.iter().find_map(|(k, e)| match e {
            Entry::Ready { colors, .. } if k.0 == url && k.2 == shape => Some(*colors),
            _ => None,
        });
        any.or_else(|| self.warm.iter().find(|(k, _)| k.0 == url && k.2 == shape).map(|(_, w)| w.colors))
    }

    fn bucket(px: u32) -> u32 {
        // Capas grandes em degraus maiores: redimensionar a janela não pede uma nova a
        // cada 16 px.
        px.clamp(32, 1280).next_multiple_of(if px > 320 { 64 } else { 16 })
    }

    /// Textura para `url` com `px` pixels físicos; agenda o download se preciso.
    pub fn get(&mut self, ctx: &egui::Context, url: &str, px: u32, shape: Shape) -> Option<egui::TextureId> {
        if self.asleep {
            return None;
        }
        let px = Self::bucket(px);
        let key = (url.to_owned(), px, shape);
        match self.entries.get_mut(&key) {
            Some(Entry::Ready { tex, last_used, .. }) => {
                *last_used = self.frame;
                return Some(tex.id());
            }
            Some(Entry::Prefetch { task, state, .. }) => {
                // Já baixando: passa a ser da tela. Ainda na fila: vai para a da tela.
                state.wanted.store(true, Ordering::SeqCst);
                if state.done.load(Ordering::SeqCst) {
                    ctx.request_repaint();
                }
                if state.started.load(Ordering::Acquire) {
                    let (task, state) = (task.clone(), state.clone());
                    self.entries.insert(key, Entry::Loading { task, state, since: Instant::now(), asked: self.frame });
                    return None;
                }
                task.abort();
                self.entries.remove(&key);
            }
            Some(Entry::Loading { asked, .. }) => {
                *asked = self.frame;
                return None;
            }
            Some(Entry::Failed) => return None,
            None => {}
        }
        if let Some(w) = self.take_warm(&key) {
            let entry = self.upload(ctx, w.img, w.colors);
            let Entry::Ready { tex, .. } = &entry else { return None };
            let id = tex.id();
            self.counters.instant += 1;
            self.entries.insert(key, entry);
            return Some(id);
        }
        // A mesma capa numa textura um pouco maior serve como está.
        let frame = self.frame;
        let near = self.entries.iter_mut().find_map(|(k, e)| match e {
            Entry::Ready { tex, last_used, .. } if k.0 == url && k.2 == shape && k.1 > px && k.1 <= px * 2 => {
                *last_used = frame;
                Some(tex.id())
            }
            _ => None,
        });
        if near.is_some() {
            return near;
        }
        if !is_allowed_image_url(url) {
            self.entries.insert(key, Entry::Failed);
            return None;
        }
        let state = Arc::new(LoadState::default());
        let task = self.spawn(ctx, &key, state.clone(), true);
        self.entries.insert(key, Entry::Loading { task, state, since: Instant::now(), asked: self.frame });
        None
    }

    /// v2.1.2: traz para a RAM uma capa que deve entrar na tela logo. Sem efeito se ela já
    /// está na GPU, na RAM ou a caminho; nunca cria textura nem redesenha.
    pub fn prefetch(&mut self, ctx: &egui::Context, url: &str, px: u32, shape: Shape) {
        let px = Self::bucket(px);
        let size = (px * px * 4) as usize;
        if self.asleep || size > MAX_DECODED / 2 || self.reserved + size > MAX_DECODED / 4 * 3 {
            return;
        }
        #[cfg(test)]
        if self.plain {
            return;
        }
        let key = (url.to_owned(), px, shape);
        match self.entries.get_mut(&key) {
            Some(Entry::Prefetch { asked, .. }) => {
                self.reserved += size;
                *asked = self.frame;
                return;
            }
            Some(_) => return,
            None => {}
        }
        self.reserved += size;
        if let Some(w) = self.warm.get_mut(&key) {
            w.last_used = self.frame;
            return;
        }
        if !is_allowed_image_url(url) {
            return;
        }
        let state = Arc::new(LoadState::default());
        let task = self.spawn(ctx, &key, state.clone(), false);
        self.entries.insert(key, Entry::Prefetch { task, state, asked: self.frame });
    }

    /// v2.1.2: outra textura da mesma capa, para o lugar da que ainda não chegou (a da
    /// barra do player ampliada enquanto a grande vem). A maior que houver.
    pub fn stand_in(&mut self, url: &str, shape: Shape) -> Option<egui::TextureId> {
        let frame = self.frame;
        let best = self.entries.iter_mut().filter(|(k, e)| k.0 == url && k.2 == shape && matches!(e, Entry::Ready { .. })).max_by_key(|(k, _)| k.1);
        match best {
            Some((_, Entry::Ready { tex, last_used, .. })) => {
                *last_used = frame;
                Some(tex.id())
            }
            _ => None,
        }
    }

    /// Começa a carga de `key`: na fila da tela (`visible`) ou na da pré-busca.
    fn spawn(&self, ctx: &egui::Context, key: &Key, state: Arc<LoadState>, visible: bool) -> AbortHandle {
        let http = self.http.clone();
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        let permits = if visible { self.permits.clone() } else { self.prefetch_permits.clone() };
        let counted = visible.then(|| OnScreen::new(&self.on_screen));
        let on_screen = self.on_screen.clone();
        let store = self.store.clone();
        let key = key.clone();
        // Uma versão maior já decodificada: reduz sem rede nem disco.
        let source = self.warm.iter().filter(|(k, _)| k.0 == key.0 && k.2 == key.2 && k.1 > key.1).min_by_key(|(k, _)| k.1).map(|(_, w)| w.img.clone());
        #[cfg(test)]
        let latency = self.latency;
        let task = self.rt.spawn(async move {
            let _counted = counted;
            let _permit = permits.acquire_owned().await;
            // Com fila do que está na tela, a rede é dela.
            while !visible && on_screen.load(Ordering::SeqCst) >= MAX_CONCURRENT {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            state.started.store(true, Ordering::Release);
            #[cfg(test)]
            tokio::time::sleep(latency).await;
            let (px, shape) = (key.1, key.2);
            let img = match source {
                Some(src) => tokio::task::spawn_blocking(move || shrink(&src, px, shape)).await.map_err(anyhow::Error::from),
                None => load(&http, &store, &key.0, px, shape).await,
            };
            if let Err(e) = &img {
                tracing::debug!("miniatura falhou: {}", crate::util::redact::error(e));
            }
            let decoded = img.ok().map(|i| {
                let c = dominant_colors(&i);
                (Arc::new(i), c)
            });
            let _ = tx.send((key, decoded));
            // A pré-busca não acorda a janela, a não ser que a capa já tenha entrado nela.
            state.done.store(true, Ordering::SeqCst);
            let wanted = visible || state.wanted.load(Ordering::SeqCst);
            if wanted {
                crate::os::window::request_repaint(&ctx);
            }
        });
        task.abort_handle()
    }
}

/// Reduz uma capa já decodificada.
fn shrink(src: &ColorImage, px: u32, shape: Shape) -> ColorImage {
    let [w, h] = src.size;
    let raw: Vec<u8> = src.pixels.iter().flat_map(|c| c.to_array()).collect();
    let Some(img) = image::RgbaImage::from_raw(w as u32, h as u32, raw) else { return src.clone() };
    let out_h = if shape == Shape::Square { px } else { (px * h as u32 / (w as u32).max(1)).max(1) };
    if (w as u32) <= px {
        return src.clone();
    }
    let out = image::imageops::resize(&img, px, out_h, image::imageops::FilterType::Triangle);
    ColorImage::from_rgba_premultiplied([px as usize, out_h as usize], out.as_raw())
}

async fn load(http: &reqwest::Client, store: &Arc<Store>, url: &str, px: u32, shape: Shape) -> anyhow::Result<ColorImage> {
    let sized = sized_thumb(url, px);
    let key = cover_key(&sized, px);
    let cached = {
        let store = store.clone();
        let key = key.clone();
        tokio::task::spawn_blocking(move || store.cover_get(&key)).await?
    };
    if let Some(b) = cached {
        let decoded = tokio::task::spawn_blocking(move || decode(&b, px, shape)).await?;
        match decoded {
            Ok(img) => return Ok(img),
            Err(e) => {
                // Capa truncada/corrompida no SQLite (queda de energia, disco cheio):
                // sem isto ela falharia para sempre até "Limpar cache de capas".
                tracing::debug!("capa do cache inválida, baixando de novo: {e}");
                let store = store.clone();
                let key = key.clone();
                tokio::task::spawn_blocking(move || store.cover_remove(&key)).await?;
            }
        }
    }
    let resp = http.get(&sized).send().await.map_err(|e| e.without_url())?.error_for_status().map_err(|e| e.without_url())?;
    let bytes = crate::util::net::read_capped(resp, crate::util::net::MAX_IMAGE_BODY).await?;
    // Só vai para o cache o que decodifica (resposta cortada da CDN não fica salva).
    let (img, bytes) = tokio::task::spawn_blocking(move || (decode(&bytes, px, shape), bytes)).await?;
    let img = img?;
    let store = store.clone();
    tokio::task::spawn_blocking(move || store.cover_put(&key, &bytes)).await??;
    Ok(img)
}

/// Cores dominantes da capa: [a mais "marcante" (matiz com mais peso de
/// saturação × brilho), a média geral]. Amostra 32×32 pontos (custo fixo).
pub fn dominant_colors(img: &ColorImage) -> [Color32; 2] {
    const GRID: usize = 32;
    const BINS: usize = 13; // 12 matizes + cinzas
    let [w, h] = img.size;
    if w == 0 || h == 0 || img.pixels.is_empty() {
        return [Color32::from_gray(40); 2];
    }
    let mut sums = [[0.0f32; 4]; BINS]; // r, g, b, peso
    let mut all = [0.0f32; 3];
    let mut n = 0.0f32;
    for gy in 0..GRID {
        for gx in 0..GRID {
            let (x, y) = ((gx * w) / GRID, (gy * h) / GRID);
            let Some(c) = img.pixels.get(y * w + x) else { continue };
            let (r, g, b) = (c.r() as f32, c.g() as f32, c.b() as f32);
            all[0] += r;
            all[1] += g;
            all[2] += b;
            n += 1.0;
            let max = r.max(g).max(b);
            let min = r.min(g).min(b);
            let sat = if max > 0.0 { (max - min) / max } else { 0.0 };
            let val = max / 255.0;
            let bin = if sat < 0.18 || val < 0.12 {
                BINS - 1
            } else {
                let d = max - min;
                let hue = if max == r {
                    ((g - b) / d).rem_euclid(6.0)
                } else if max == g {
                    (b - r) / d + 2.0
                } else {
                    (r - g) / d + 4.0
                };
                ((hue / 6.0 * 12.0) as usize).min(11)
            };
            // Cores vivas pesam mais; cinzas contam pouco (capas P&B continuam cinzas).
            let wgt = if bin == BINS - 1 { 0.15 } else { 0.2 + sat * val };
            let s = &mut sums[bin];
            s[0] += r * wgt;
            s[1] += g * wgt;
            s[2] += b * wgt;
            s[3] += wgt;
        }
    }
    let avg = |s: [f32; 3], k: f32| Color32::from_rgb((s[0] / k) as u8, (s[1] / k) as u8, (s[2] / k) as u8);
    let mean = avg(all, n.max(1.0));
    let best = sums.iter().max_by(|a, b| a[3].total_cmp(&b[3])).copied().unwrap_or([0.0; 4]);
    let main = if best[3] > 0.0 { avg([best[0], best[1], best[2]], best[3]) } else { mean };
    [main, mean]
}

/// v2.1.1: decodifica uma imagem da rede com teto de tamanho (4096 px por lado, 64 MB).
/// Sem ele, 4 MB de PNG comprimido viravam até 512 MB de pixels (o padrão do `image`).
pub fn load_limited(bytes: &[u8]) -> image::ImageResult<image::DynamicImage> {
    let mut r = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format()?;
    let mut l = image::Limits::default();
    l.max_image_width = Some(4096);
    l.max_image_height = Some(4096);
    l.max_alloc = Some(64 * 1024 * 1024);
    r.limits(l);
    r.decode()
}

fn decode(bytes: &[u8], px: u32, shape: Shape) -> anyhow::Result<ColorImage> {
    let img = load_limited(bytes)?;
    let img = match shape {
        Shape::Square => {
            // Recorta 16:9 (vídeos) para quadrado e reduz ao tamanho exibido.
            let (w, h) = (img.width(), img.height());
            let side = w.min(h);
            let img = img.crop_imm((w - side) / 2, (h - side) / 2, side, side);
            if side > px {
                img.resize_exact(px, px, image::imageops::FilterType::Triangle)
            } else {
                img
            }
        }
        Shape::Banner if img.width() > px => img.resize(px, u32::MAX, image::imageops::FilterType::Triangle),
        Shape::Banner => img,
    };
    let rgba = img.to_rgba8();
    Ok(ColorImage::from_rgba_unmultiplied([rgba.width() as usize, rgba.height() as usize], rgba.as_raw()))
}

#[cfg(test)]
mod tests {
    use super::*;

    // ---- v2.1.2: pré-busca e cópia na RAM ------------------------------------------------

    struct Rig {
        cache: ThumbCache,
        store: Arc<Store>,
        ctx: egui::Context,
        _rt: tokio::runtime::Runtime,
    }

    fn rig() -> Rig {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let store = Arc::new(Store::in_memory(50 << 20).unwrap());
        let cache = ThumbCache::new(reqwest::Client::new(), rt.handle().clone(), store.clone());
        Rig { cache, store, ctx: egui::Context::default(), _rt: rt }
    }

    fn url(i: usize) -> String {
        format!("https://lh3.googleusercontent.com/v212-{i}=w60-h60-l90-rj")
    }

    impl Rig {
        /// Capa `i` já no SQLite, para `px` (nenhum teste usa a rede).
        fn seed(&self, i: usize, px: u32) {
            let px = ThumbCache::bucket(px);
            let mut png = Vec::new();
            let hue = (i * 37 % 200) as u8;
            image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(px, px, image::Rgb([hue, 80, 200 - hue])))
                .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
                .unwrap();
            self.store.cover_put(&cover_key(&sized_thumb(&url(i), px), px), &png).unwrap();
        }

        /// Um quadro: recebe, usa e despeja.
        fn frame<R>(&mut self, f: impl FnOnce(&mut ThumbCache, &egui::Context) -> R) -> R {
            self.cache.begin_frame(&self.ctx);
            let r = f(&mut self.cache, &self.ctx);
            self.cache.end_frame();
            r
        }

        fn until(&mut self, what: &str, f: impl Fn(&ThumbStats) -> bool) {
            self.until_showing(what, &[], f);
        }

        /// Quadros com `shown` (capa, px) na tela até `f` valer.
        fn until_showing(&mut self, what: &str, shown: &[(usize, u32)], f: impl Fn(&ThumbStats) -> bool) {
            let t = Instant::now();
            while !f(&self.cache.stats()) {
                assert!(t.elapsed() < Duration::from_secs(10), "{what}: {:?}", self.cache.stats());
                std::thread::sleep(Duration::from_millis(3));
                self.cache.begin_frame(&self.ctx);
                for (i, px) in shown {
                    self.cache.get(&self.ctx, &url(*i), *px, Shape::Square);
                }
            }
        }
    }

    /// A pré-busca não cria textura; a capa pré-buscada entra na tela no mesmo quadro em que
    /// é pedida, e aí a cópia da RAM é solta. A que ninguém pede também não fica.
    #[test]
    fn v212_prefetched_covers_show_up_without_waiting() {
        let mut r = rig();
        (0..6).for_each(|i| r.seed(i, 48));
        r.frame(|c, ctx| (0..6).for_each(|i| c.prefetch(ctx, &url(i), 48, Shape::Square)));
        r.until("pré-busca", |s| s.prefetching == 0);
        let s = r.cache.stats();
        assert_eq!((s.textures, s.pending), (0, 0), "nada na GPU antes de aparecer");
        assert_eq!(s.decoded, 6 * 48 * 48 * 4);
        r.frame(|c, ctx| (0..6).for_each(|i| assert!(c.get(ctx, &url(i), 48, Shape::Square).is_some(), "capa {i} no mesmo quadro")));
        let s = r.cache.stats();
        assert_eq!((s.textures, s.instant, s.waited, s.decoded), (6, 6, 0, 0), "na GPU: a RAM é devolvida");
        r.seed(8, 48);
        r.frame(|c, ctx| c.prefetch(ctx, &url(8), 48, Shape::Square));
        r.until("outra pré-busca", |s| s.prefetching == 0 && s.decoded > 0);
        for _ in 0..WARM_STALE + 2 {
            r.frame(|_, _| {});
        }
        assert_eq!(r.cache.stats().decoded, 0, "a tela mudou: o que não foi usado sai da RAM");
        // Sem pré-busca (como na 2.1.1) a primeira vez espera.
        r.seed(9, 48);
        r.frame(|c, ctx| assert!(c.get(ctx, &url(9), 48, Shape::Square).is_none()));
        r.until_showing("carga normal", &[(9, 48)], |s| s.waited == 1);
        assert!(r.frame(|c, ctx| c.get(ctx, &url(9), 48, Shape::Square)).is_some());
    }

    /// Rolagem por 400 capas com pré-busca: nunca mais de 80 texturas nem mais que o teto de
    /// RAM; na bandeja (`clear`), nada sobra.
    #[test]
    fn v212_prefetch_respects_texture_and_memory_ceilings() {
        let mut r = rig();
        (0..400).for_each(|i| r.seed(i, 176));
        for top in (0..390).step_by(2) {
            let t = Instant::now();
            while t.elapsed() < Duration::from_millis(12) {
                r.frame(|c, ctx| {
                    (top..top + 10).for_each(|i| {
                        c.get(ctx, &url(i), 176, Shape::Square);
                    });
                    (top + 10..top + 40).for_each(|i| c.prefetch(ctx, &url(i), 176, Shape::Square));
                });
                std::thread::sleep(Duration::from_millis(3));
            }
            let s = r.cache.stats();
            assert!(s.textures <= MAX_TEXTURES, "{s:?}");
            assert!(s.decoded <= MAX_DECODED, "{s:?}");
            assert!(r.cache.warm.values().map(|w| bytes_of(&w.img)).sum::<usize>() == s.decoded, "a conta bate com o que há");
        }
        let s = r.cache.stats();
        assert!(s.instant > s.waited, "a maioria já estava pronta: {s:?}");
        r.cache.clear();
        let s = r.cache.stats();
        assert_eq!((s.textures, s.decoded, s.pending, s.prefetching), (0, 0, 0, 0), "na bandeja não sobra nada");
        // O resto do quadro em que a janela se esconde não recomeça as cargas.
        let ctx = r.ctx.clone();
        assert!(r.cache.get(&ctx, &url(1), 176, Shape::Square).is_none());
        r.cache.prefetch(&ctx, &url(2), 176, Shape::Square);
        let s = r.cache.stats();
        assert_eq!((s.pending, s.prefetching), (0, 0), "{s:?}");
        r.frame(|c, ctx| c.get(ctx, &url(1), 176, Shape::Square));
        assert_eq!(r.cache.stats().pending, 1, "de volta, carrega");
    }

    /// Pedir mais do que cabe num quadro não faz uma capa expulsar a outra em círculo, e o que
    /// a rolagem deixou para trás sai da fila.
    #[test]
    fn v212_prefetch_gives_up_on_what_scrolled_past() {
        let mut r = rig();
        r.cache.latency = Duration::from_millis(400);
        (0..200).for_each(|i| r.seed(i, 176));
        r.frame(|c, ctx| (0..200).for_each(|i| c.prefetch(ctx, &url(i), 176, Shape::Square)));
        let asked = r.cache.stats().prefetching;
        assert!((10..30).contains(&asked), "limitado pelo orçamento de RAM: {asked}");
        std::thread::sleep(Duration::from_millis(40));
        for _ in 0..PREFETCH_STALE + 2 {
            r.frame(|_, _| {});
        }
        let left = r.cache.stats().prefetching;
        assert!(left <= MAX_PREFETCH, "só o que já estava baixando termina: {left}");
        // Capa pedida de novo enquanto carrega vira da tela, sem segundo download.
        let k = (0..200).find(|i| matches!(r.cache.entries.get(&(url(*i), 176, Shape::Square)), Some(Entry::Prefetch { .. }))).unwrap();
        r.frame(|c, ctx| assert!(c.get(ctx, &url(k), 176, Shape::Square).is_none()));
        assert_eq!(r.cache.stats().pending, 1);
        r.until_showing("promovida", &[(k, 176)], |s| s.textures == 1);
        // Endereço fora da lista de hosts nunca sai do app.
        r.frame(|c, ctx| c.prefetch(ctx, "https://exemplo.com/capa.png", 48, Shape::Square));
        assert!(!r.cache.entries.keys().any(|k| k.0.contains("exemplo.com")));
    }

    /// O que está na tela vem primeiro: com fila dela, a pré-busca espera.
    #[test]
    fn v212_visible_covers_go_before_the_prefetch() {
        let mut r = rig();
        r.cache.latency = Duration::from_millis(60);
        (0..20).for_each(|i| r.seed(i, 48));
        r.frame(|c, ctx| {
            (0..10).for_each(|i| {
                c.get(ctx, &url(i), 48, Shape::Square);
            });
            (10..20).for_each(|i| c.prefetch(ctx, &url(i), 48, Shape::Square));
        });
        let t = Instant::now();
        while r.cache.stats().textures < 10 {
            let s = r.cache.stats();
            assert!(s.pending < MAX_CONCURRENT || s.decoded == 0, "pré-busca na frente da fila da tela: {s:?}");
            assert!(t.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(5));
            r.frame(|c, ctx| {
                (0..10).for_each(|i| {
                    c.get(ctx, &url(i), 48, Shape::Square);
                });
                (10..20).for_each(|i| c.prefetch(ctx, &url(i), 48, Shape::Square));
            });
        }
        r.until("depois, a pré-busca", |s| s.prefetching == 0 && s.decoded == 10 * 48 * 48 * 4);
        assert_eq!(r.cache.on_screen.load(Ordering::SeqCst), 0);
        // Cancelada (troca de tela), a conta também volta a zero.
        (30..40).for_each(|i| r.seed(i, 48));
        r.frame(|c, ctx| {
            (30..40).for_each(|i| {
                c.get(ctx, &url(i), 48, Shape::Square);
            })
        });
        r.cache.cancel_pending();
        let t = Instant::now();
        while r.cache.on_screen.load(Ordering::SeqCst) > 0 {
            assert!(t.elapsed() < Duration::from_secs(5), "carga cancelada ainda conta");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Rolagem rápida: a linha que saiu da tela antes de a carga começar sai da fila, e a que já
    /// baixava fica na RAM, sem virar textura.
    #[test]
    fn v212_rows_that_scrolled_away_leave_the_queue() {
        let mut r = rig();
        r.cache.latency = Duration::from_millis(80);
        (0..60).for_each(|i| r.seed(i, 48));
        r.frame(|c, ctx| {
            (0..40).for_each(|i| {
                c.get(ctx, &url(i), 48, Shape::Square);
            })
        });
        std::thread::sleep(Duration::from_millis(20));
        for _ in 0..LOADING_STALE + 2 {
            r.frame(|c, ctx| {
                (50..55).for_each(|i| {
                    c.get(ctx, &url(i), 48, Shape::Square);
                })
            });
        }
        let s = r.cache.stats();
        assert!(s.pending <= MAX_CONCURRENT + 5, "a fila só tem o que já começou e o que está na tela: {s:?}");
        let t = Instant::now();
        while r.cache.stats().textures < 5 {
            assert!(t.elapsed() < Duration::from_secs(5), "{:?}", r.cache.stats());
            std::thread::sleep(Duration::from_millis(5));
            r.frame(|c, ctx| {
                (50..55).for_each(|i| {
                    c.get(ctx, &url(i), 48, Shape::Square);
                })
            });
        }
        let s = r.cache.stats();
        assert_eq!((s.textures, s.waited), (5, 5), "nenhuma textura para o que já passou: {s:?}");
        assert!(s.decoded > 0, "o que já baixava não se perde: {s:?}");
    }

    /// A mesma capa em outro tamanho: a maior serve como está (até 2×), a pré-buscada é
    /// reduzida sem rede nem disco, e enquanto a nítida não chega aparece a que existe.
    #[test]
    fn v212_one_cover_size_serves_another() {
        let mut r = rig();
        r.seed(2, 320);
        r.frame(|c, ctx| c.prefetch(ctx, &url(2), 320, Shape::Square));
        r.until("grande na RAM", |s| s.decoded > 0);
        // 48 px não está no SQLite nem há rede: só pode vir da cópia na RAM.
        assert!(r.frame(|c, ctx| c.get(ctx, &url(2), 48, Shape::Square)).is_none());
        r.until_showing("48 px reduzida da RAM", &[(2, 48)], |s| s.textures == 1);
        r.cache.clear();

        r.seed(1, 320);
        r.frame(|c, ctx| c.get(ctx, &url(1), 320, Shape::Square));
        r.until_showing("320 px", &[(1, 320)], |s| s.textures == 1);
        let big = r.frame(|c, ctx| c.get(ctx, &url(1), 320, Shape::Square)).unwrap();
        assert_eq!(r.frame(|c, ctx| c.get(ctx, &url(1), 240, Shape::Square)), Some(big), "até 2×: a própria textura");
        r.seed(1, 48);
        assert!(r.frame(|c, ctx| c.get(ctx, &url(1), 48, Shape::Square)).is_none());
        assert_eq!(r.cache.stand_in(&url(1), Shape::Square), Some(big));
        r.until_showing("48 px", &[(1, 48)], |s| s.textures == 2);
        // Capa maior que a que existe: a menor fica no lugar até ela chegar.
        assert!(r.frame(|c, ctx| c.get(ctx, &url(1), 640, Shape::Square)).is_none());
        assert_eq!(r.cache.stand_in(&url(1), Shape::Square), Some(big));
        assert!(r.cache.colors(&url(1), 640, Shape::Square).is_some(), "cores antes da capa grande");
        assert_eq!(r.cache.stand_in(&url(2), Shape::Square), None);
    }

    /// Medição (release): rolar uma lista de 300 faixas a três velocidades e voltar, com 60 ms de
    /// espera por capa (CDN), com e sem pré-busca.
    #[test]
    #[ignore = "mede tempo: cargo test --release live_v212_cover_popin -- --ignored --nocapture"]
    fn live_v212_cover_popin() {
        const ROWS: usize = 300;
        const VISIBLE: usize = 10;
        for (name, per_sec) in [("leitura (6 linhas/s)", 6.0), ("roda do mouse (20 linhas/s)", 20.0), ("rolagem rápida (60 linhas/s)", 60.0)] {
            for plain in [true, false] {
                let mut r = rig();
                r.cache.plain = plain;
                r.cache.latency = Duration::from_millis(60);
                (0..ROWS).for_each(|i| r.seed(i, 48));
                let (mut gray, mut shown, mut worst_tex, mut worst_ram) = (0u64, 0u64, 0, 0);
                let span = (ROWS - VISIBLE) as f64;
                let secs = (span / per_sec).min(6.0);
                for leg in 0..2 {
                    let t0 = Instant::now();
                    loop {
                        let t = t0.elapsed().as_secs_f64();
                        if t >= secs {
                            break;
                        }
                        let at = if leg == 0 { t * per_sec } else { (secs - t) * per_sec };
                        let top = at as usize;
                        r.frame(|c, ctx| {
                            for i in top..top + VISIBLE {
                                shown += 1;
                                gray += u64::from(c.get(ctx, &url(i), 48, Shape::Square).is_none());
                            }
                            for i in (top + VISIBLE..(top + 2 * VISIBLE).min(ROWS)).chain((top.saturating_sub(VISIBLE / 2)..top).rev()) {
                                c.prefetch(ctx, &url(i), 48, Shape::Square);
                            }
                        });
                        let s = r.cache.stats();
                        worst_tex = worst_tex.max(s.textures);
                        worst_ram = worst_ram.max(s.decoded);
                        std::thread::sleep(Duration::from_millis(15));
                    }
                }
                let s = r.cache.stats();
                println!(
                    "{name:<30} {} | capa cinza em {:>5.2}% do que foi desenhado | entraram prontas {:>4} | esperaram {:>4} (média {:>5.1} ms, pior {:>5.1} ms) | texturas máx. {worst_tex} | RAM máx. {:.2} MB",
                    if plain { "sem pré-busca" } else { "com pré-busca" },
                    gray as f64 * 100.0 / shown as f64,
                    s.instant,
                    s.waited,
                    s.wait.as_secs_f64() * 1000.0 / s.waited.max(1) as f64,
                    s.worst.as_secs_f64() * 1000.0,
                    worst_ram as f64 / 1048576.0,
                );
            }
        }
    }

    /// v2.1.1: "bomba" de imagem (poucos KB que viram centenas de MB) é recusada.
    #[test]
    fn v211_image_bombs_are_refused() {
        let png = |w: u32, h: u32| {
            let mut out = std::io::Cursor::new(Vec::new());
            image::GrayImage::new(w, h).write_to(&mut out, image::ImageFormat::Png).unwrap();
            out.into_inner()
        };
        assert!(load_limited(&png(1200, 1200)).is_ok(), "capa grande normal");
        let bomb = png(12_000, 12_000);
        assert!(bomb.len() < crate::util::net::MAX_IMAGE_BODY, "{} bytes passam no teto do download", bomb.len());
        assert!(load_limited(&bomb).is_err() && decode(&bomb, 120, Shape::Square).is_err());
    }

    #[test]
    fn v16_dominant_colors_prefer_vivid_hues() {
        // 3/4 cinza-escuro + 1/4 vermelho vivo: o principal é o vermelho, a média é escura.
        let mut img = ColorImage::new([64, 64], vec![Color32::from_gray(30); 64 * 64]);
        for y in 0..64 {
            for x in 0..16 {
                img.pixels[y * 64 + x] = Color32::from_rgb(220, 30, 40);
            }
        }
        let [main, mean] = dominant_colors(&img);
        assert!(main.r() > 180 && main.g() < 60, "principal vermelho: {main:?}");
        assert!(mean.r() < 100, "média escura: {mean:?}");
        let gray = ColorImage::new([8, 8], vec![Color32::from_gray(128); 64]);
        assert_eq!(dominant_colors(&gray)[0], Color32::from_gray(128), "capa sem cor fica cinza");
        let empty = ColorImage::new([0, 0], Vec::new());
        let _ = dominant_colors(&empty);
    }

    #[test]
    fn decode_shapes() {
        let mut png = Vec::new();
        image::DynamicImage::new_rgba8(400, 200)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let sq = decode(&png, 100, Shape::Square).unwrap();
        assert_eq!(sq.size, [100, 100]);
        let banner = decode(&png, 200, Shape::Banner).unwrap();
        assert_eq!(banner.size, [200, 100]);
    }

    /// Caos: capa truncada em todos os tamanhos e com bytes trocados nunca entra em
    /// pânico (só erro), e uma capa corrompida no cache é apagada e baixada de novo.
    #[test]
    fn corrupt_covers_fail_cleanly_and_leave_cache() {
        let mut png = Vec::new();
        image::DynamicImage::new_rgba8(64, 64).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        let mut jpg = Vec::new();
        image::DynamicImage::new_rgb8(64, 64).write_to(&mut std::io::Cursor::new(&mut jpg), image::ImageFormat::Jpeg).unwrap();
        for img in [&png, &jpg] {
            for cut in (0..img.len()).step_by(7) {
                let r = std::panic::catch_unwind(|| decode(&img[..cut], 32, Shape::Square));
                assert!(r.is_ok(), "pânico com {cut} bytes");
            }
            let mut x = img.clone();
            for i in (8..x.len()).step_by(13) {
                x[i] ^= 0x5A;
            }
            assert!(std::panic::catch_unwind(|| decode(&x, 32, Shape::Banner)).is_ok());
        }
        // Capa cortada no SQLite: removida (o tamanho do cache volta) e baixada de novo;
        // aqui o download falha (porta fechada), mas a entrada ruim não fica.
        let store = Arc::new(Store::in_memory(1 << 20).unwrap());
        let url = "https://127.0.0.1:1/vi/x/hq.jpg"; // porta fechada: download falha sem rede
        let key = cover_key(&sized_thumb(url, 64), 64);
        store.cover_put(&key, &png[..20]).unwrap();
        assert!(store.covers_bytes() > 0);
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let http = reqwest::Client::builder().timeout(std::time::Duration::from_millis(300)).build().unwrap();
        let r = rt.block_on(load(&http, &store, url, 64, Shape::Square));
        assert!(r.is_err());
        assert!(store.cover_get(&key).is_none(), "capa corrompida apagada do cache");
        assert_eq!(store.covers_bytes(), 0);
    }

    #[test]
    fn lru_caps_textures_and_releases_them() {
        let ctx = egui::Context::default();
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let store = Arc::new(Store::in_memory(1).unwrap());
        let mut cache = ThumbCache::new(reqwest::Client::new(), rt.handle().clone(), store);
        // Simula 300 miniaturas carregadas (rolagem longa), cada uma vista em um frame.
        for i in 0..300u32 {
            let key: Key = (format!("https://i.ytimg.com/{i}"), 64, Shape::Square);
            cache.frame += 1;
            let tex = ctx.load_texture("t", ColorImage::filled([4, 4], egui::Color32::RED), TextureOptions::LINEAR);
            cache.entries.insert(key, Entry::Ready { tex, last_used: cache.frame, colors: [egui::Color32::RED; 2] });
            cache.frame += 1;
            cache.end_frame();
        }
        assert!(cache.stats().textures <= MAX_TEXTURES, "{:?}", cache.stats());
        // As texturas despejadas foram de fato liberadas no gerenciador do egui.
        let live = ctx.tex_manager().read().num_allocated();
        assert!(live <= MAX_TEXTURES + 2, "texturas vivas no egui: {live}");
    }

    #[test]
    fn rejects_foreign_hosts() {
        let ctx = egui::Context::default();
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let store = Arc::new(Store::in_memory(1).unwrap());
        let mut cache = ThumbCache::new(reqwest::Client::new(), rt.handle().clone(), store);
        assert!(cache.get(&ctx, "https://evil.example/x.png", 64, Shape::Square).is_none());
        assert_eq!(cache.stats().pending, 0, "nenhum download para host não permitido");
    }
}
