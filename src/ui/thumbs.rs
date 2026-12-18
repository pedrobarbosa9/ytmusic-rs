//! Cache de miniaturas em dois níveis:
//! - RAM/VRAM: LRU estrito de [`MAX_TEXTURES`] texturas; as despejadas são
//!   descartadas (o `TextureHandle` cai e o egui libera a textura na GPU).
//! - Disco: bytes comprimidos no SQLite ([`Store`]), teto de 250 MB.
//!
//! Só baixa o que está visível, no tamanho exato de exibição, apenas de CDNs
//! permitidos, e cancela downloads pendentes ao trocar de tela.
//!
//! v1.6: cada capa decodificada traz as cores dominantes ([`dominant_colors`],
//! amostra de 32×32 fora da thread da UI) para o degradê da tela Tocando agora.

use std::collections::HashMap;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;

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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Shape {
    /// Recorte quadrado central (capas, avatares).
    Square,
    /// Mantém a proporção (banner de artista); `px` = largura.
    Banner,
}

type Key = (String, u32, Shape);

enum Entry {
    Loading(AbortHandle),
    Ready { tex: TextureHandle, last_used: u64, colors: [Color32; 2] },
    Failed,
}

type Decoded = Option<(ColorImage, [Color32; 2])>;

#[derive(Debug, Clone, Copy, Default)]
pub struct ThumbStats {
    pub textures: usize,
    pub pending: usize,
}

pub struct ThumbCache {
    entries: HashMap<Key, Entry>,
    frame: u64,
    tx: Sender<(Key, Decoded)>,
    rx: Receiver<(Key, Decoded)>,
    http: reqwest::Client,
    rt: tokio::runtime::Handle,
    store: Arc<Store>,
    permits: Arc<Semaphore>,
}

impl ThumbCache {
    pub fn new(http: reqwest::Client, rt: tokio::runtime::Handle, store: Arc<Store>) -> Self {
        let (tx, rx) = channel();
        Self {
            entries: HashMap::new(),
            frame: 0,
            tx,
            rx,
            http,
            rt,
            store,
            permits: Arc::new(Semaphore::new(MAX_CONCURRENT)),
        }
    }

    /// Envia para a GPU as imagens decodificadas que chegaram.
    pub fn begin_frame(&mut self, ctx: &egui::Context) {
        self.frame += 1;
        while let Ok((key, img)) = self.rx.try_recv() {
            // Ignora resultados de downloads cancelados (entrada removida).
            if !matches!(self.entries.get(&key), Some(Entry::Loading(_))) {
                continue;
            }
            let entry = match img {
                Some((img, colors)) => Entry::Ready {
                    tex: ctx.load_texture("thumb", img, TextureOptions::LINEAR),
                    last_used: self.frame,
                    colors,
                },
                None => Entry::Failed,
            };
            self.entries.insert(key, entry);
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
        // Falhas não ficam para sempre (rede pode voltar).
        if self.entries.len() > MAX_TEXTURES * 4 {
            self.entries.retain(|_, e| !matches!(e, Entry::Failed));
        }
    }

    /// Cancela downloads em andamento (troca rápida de tela).
    pub fn cancel_pending(&mut self) {
        self.entries.retain(|_, e| match e {
            Entry::Loading(h) => {
                h.abort();
                false
            }
            _ => true,
        });
    }

    /// Libera todas as texturas (janela minimizada).
    pub fn clear(&mut self) {
        self.cancel_pending();
        self.entries.clear();
    }

    pub fn stats(&self) -> ThumbStats {
        let mut s = ThumbStats::default();
        for e in self.entries.values() {
            match e {
                Entry::Ready { .. } => s.textures += 1,
                Entry::Loading(_) => s.pending += 1,
                Entry::Failed => {}
            }
        }
        s
    }

    /// v1.6: cores dominantes ([principal, média]) da capa já carregada.
    pub fn colors(&self, url: &str, px: u32, shape: Shape) -> Option<[Color32; 2]> {
        let key = (url.to_owned(), Self::bucket(px), shape);
        match self.entries.get(&key) {
            Some(Entry::Ready { colors, .. }) => Some(*colors),
            _ => None,
        }
    }

    fn bucket(px: u32) -> u32 {
        px.clamp(32, 1280).next_multiple_of(16)
    }

    /// Textura para `url` com `px` pixels físicos; agenda o download se preciso.
    pub fn get(&mut self, ctx: &egui::Context, url: &str, px: u32, shape: Shape) -> Option<egui::TextureId> {
        let px = Self::bucket(px);
        let key = (url.to_owned(), px, shape);
        match self.entries.get_mut(&key) {
            Some(Entry::Ready { tex, last_used, .. }) => {
                *last_used = self.frame;
                return Some(tex.id());
            }
            Some(_) => return None,
            None => {}
        }
        if !is_allowed_image_url(url) {
            self.entries.insert(key, Entry::Failed);
            return None;
        }
        let http = self.http.clone();
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        let permits = self.permits.clone();
        let store = self.store.clone();
        let task_key = key.clone();
        let handle = self.rt.spawn(async move {
            let _permit = permits.acquire_owned().await;
            let img = load(&http, &store, &task_key.0, px, shape).await;
            if let Err(e) = &img {
                tracing::debug!("miniatura falhou: {}", crate::util::redact::error(e));
            }
            let decoded = img.ok().map(|i| {
                let c = dominant_colors(&i);
                (i, c)
            });
            let _ = tx.send((task_key, decoded));
            crate::os::window::request_repaint(&ctx);
        });
        self.entries.insert(key, Entry::Loading(handle.abort_handle()));
        None
    }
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
