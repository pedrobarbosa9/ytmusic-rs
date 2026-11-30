//! Cache de miniaturas em dois níveis:
//! - RAM/VRAM: LRU estrito de [`MAX_TEXTURES`] texturas; as despejadas são
//!   descartadas (o `TextureHandle` cai e o egui libera a textura na GPU).
//! - Disco: bytes comprimidos no SQLite ([`Store`]), teto de 250 MB.
//!
//! Só baixa o que está visível, no tamanho exato de exibição, apenas de CDNs
//! permitidos, e cancela downloads pendentes ao trocar de tela.

use std::collections::HashMap;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;

use eframe::egui::{self, ColorImage, TextureHandle, TextureOptions};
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
    Ready { tex: TextureHandle, last_used: u64 },
    Failed,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct ThumbStats {
    pub textures: usize,
    pub pending: usize,
}

pub struct ThumbCache {
    entries: HashMap<Key, Entry>,
    frame: u64,
    tx: Sender<(Key, Option<ColorImage>)>,
    rx: Receiver<(Key, Option<ColorImage>)>,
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
                Some(img) => Entry::Ready {
                    tex: ctx.load_texture("thumb", img, TextureOptions::LINEAR),
                    last_used: self.frame,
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

    /// Textura para `url` com `px` pixels físicos; agenda o download se preciso.
    pub fn get(&mut self, ctx: &egui::Context, url: &str, px: u32, shape: Shape) -> Option<egui::TextureId> {
        let px = px.clamp(32, 1280).next_multiple_of(16);
        let key = (url.to_owned(), px, shape);
        match self.entries.get_mut(&key) {
            Some(Entry::Ready { tex, last_used }) => {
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
            let _ = tx.send((task_key, img.ok()));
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
    let bytes = http
        .get(&sized)
        .send()
        .await
        .map_err(|e| e.without_url())?
        .error_for_status()
        .map_err(|e| e.without_url())?
        .bytes()
        .await
        .map_err(|e| e.without_url())?
        .to_vec();
    anyhow::ensure!(bytes.len() <= 4 * 1024 * 1024, "imagem grande demais");
    // Só vai para o cache o que decodifica (resposta cortada da CDN não fica salva).
    let (img, bytes) = tokio::task::spawn_blocking(move || (decode(&bytes, px, shape), bytes)).await?;
    let img = img?;
    let store = store.clone();
    tokio::task::spawn_blocking(move || store.cover_put(&key, &bytes)).await??;
    Ok(img)
}

fn decode(bytes: &[u8], px: u32, shape: Shape) -> anyhow::Result<ColorImage> {
    let img = image::load_from_memory(bytes)?;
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
            cache.entries.insert(key, Entry::Ready { tex, last_used: cache.frame });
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
