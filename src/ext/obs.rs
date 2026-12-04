//! Arquivos para o OBS sem abrir porta HTTP: `now_playing.json` (faixa, quem
//! pediu, origem e estado) e `now_playing_cover.jpg` (capa), na mesma pasta do
//! `now_playing.txt` (`%APPDATA%\ytmusic-rs`). Gravados de forma atômica
//! (`util::fsx`) pela thread `ytm-os` quando a faixa, o estado ou a posição
//! (seek) mudam — nunca a cada segundo.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde_json::json;

use crate::audio::PlaybackState;
use crate::cache::store::{cover_key, Store};
use crate::models::{sized_thumb, RequestSource, Track};
use crate::util::fsx;
use crate::util::validate::is_allowed_image_url;

pub const JSON_NAME: &str = "now_playing.json";
pub const COVER_NAME: &str = "now_playing_cover.jpg";
/// Lado da capa gravada (px).
const COVER_PX: u32 = 544;
/// Capas maiores que isso não são aceitas da rede.
const COVER_MAX_BYTES: usize = 4 * 1024 * 1024;

pub fn json_path() -> PathBuf {
    crate::cache::paths::config_dir().join(JSON_NAME)
}

pub fn cover_path() -> PathBuf {
    crate::cache::paths::config_dir().join(COVER_NAME)
}

/// "chat" (pedido do Nightbot), "pool" (sorteado do pool), "playlist" (reserva) ou nulo.
fn source(t: &Track) -> Option<&'static str> {
    t.request.as_ref().map(|r| match r.source {
        RequestSource::Current | RequestSource::Queue => "chat",
        RequestSource::Pool => "pool",
        RequestSource::Playlist => "playlist",
    })
}

/// Conteúdo do JSON. `updated_at` (ms Unix) permite ao overlay extrapolar a posição.
pub fn json_for(track: Option<&Track>, state: PlaybackState, position: Duration, duration: Option<Duration>, now_ms: u64) -> String {
    serde_json::to_string_pretty(&status_value(track, state, position, duration, now_ms)).unwrap_or_default()
}

/// v2.0: o mesmo conteúdo como valor (o servidor acrescenta `colors` da capa).
pub fn status_value(track: Option<&Track>, state: PlaybackState, position: Duration, duration: Option<Duration>, now_ms: u64) -> serde_json::Value {
    let state_s = match (track, state) {
        (None, _) | (_, PlaybackState::Stopped) => "stopped",
        (_, PlaybackState::Paused) => "paused",
        _ => "playing",
    };
    let v = match track {
        None => json!({ "state": "stopped", "updated_at": now_ms }),
        Some(t) => json!({
            "title": t.title,
            "artist": t.artist,
            "album": t.album,
            "video_id": t.video_id,
            "url": Some(t.link()).filter(|l| !l.is_empty()),
            "duration": duration.or(t.duration).map(|d| d.as_secs()),
            "position": position.as_secs(),
            "requested_by": t.request.as_ref().and_then(|r| r.user.as_deref()).filter(|u| !u.is_empty()).map(|u| format!("@{u}")),
            "source": source(t),
            "state": state_s,
            "cover": COVER_NAME,
            "updated_at": now_ms,
        }),
    };
    v
}

fn rgb(c: egui::Color32) -> String {
    format!("#{:02x}{:02x}{:02x}", c.r(), c.g(), c.b())
}

fn mix(a: egui::Color32, b: egui::Color32, t: f32) -> egui::Color32 {
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round().clamp(0.0, 255.0) as u8;
    egui::Color32::from_rgb(l(a.r(), b.r()), l(a.g(), b.g()), l(a.b(), b.b()))
}

/// Saturação (0–1) de uma cor.
fn saturation(c: egui::Color32) -> f32 {
    let (mx, mn) = (c.r().max(c.g()).max(c.b()) as f32, c.r().min(c.g()).min(c.b()) as f32);
    if mx <= 0.0 {
        0.0
    } else {
        (mx - mn) / mx
    }
}

/// v2.0 (`?cores=capa` no overlay): fundo e destaque tirados da cor dominante da
/// capa, para o modelo escuro e o claro, **sempre** com o texto legível: fundo com
/// título ≥ 7:1 e texto secundário ≥ 4,5:1, destaque (barra/pílula) ≥ 3:1 sobre o
/// fundo. Capa sem cor (cinza, branca, preta) não inventa destaque: só o fundo
/// ganha o tom, e o destaque fica o do modelo. Nada da imagem sai daqui além de 4 cores.
pub fn overlay_colors(jpeg: &[u8]) -> Option<serde_json::Value> {
    use crate::ui::theme::contrast_ratio;
    use egui::Color32;
    let img = image::load_from_memory(jpeg).ok()?.thumbnail(64, 64).to_rgba8();
    let (w, h) = img.dimensions();
    let ci = egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], img.as_raw());
    let dom = crate::ui::thumbs::dominant_colors(&ci)[0];
    let colorful = saturation(dom) >= 0.25;
    let variant = |base: Color32, text: Color32, dim: Color32| {
        let mut bg = mix(base, dom, 0.45);
        for _ in 0..16 {
            if contrast_ratio(text, bg) >= 7.0 && contrast_ratio(dim, bg) >= 4.5 {
                break;
            }
            bg = mix(bg, base, 0.3);
        }
        let accent = colorful.then(|| {
            // Clareia (fundo escuro) ou escurece (fundo claro) até 3:1 sobre o fundo.
            let mut a = dom;
            for _ in 0..16 {
                if contrast_ratio(a, bg) >= 3.0 {
                    break;
                }
                a = mix(a, text, 0.25);
            }
            a
        });
        let mut v = json!({ "bg": rgb(bg) });
        if let Some(a) = accent.filter(|a| contrast_ratio(*a, bg) >= 3.0) {
            v["accent"] = json!(rgb(a));
        }
        v
    };
    // As mesmas cores do CSS do overlay (`--bg`/texto/`--dim` de cada modelo).
    let dark = variant(Color32::from_rgb(15, 15, 18), Color32::WHITE, Color32::from_rgb(188, 188, 189));
    let light = variant(Color32::WHITE, Color32::from_rgb(17, 17, 17), Color32::from_rgb(97, 97, 97));
    Some(json!({ "dark": dark, "light": light }))
}

pub fn write_json(path: &Path, text: &str) {
    if let Err(e) = fsx::write_atomic(path, text.as_bytes()) {
        tracing::debug!("{JSON_NAME}: {e}");
    }
}

/// Garante JPEG (as capas do YouTube às vezes vêm em WebP/PNG).
pub fn to_jpeg(bytes: Vec<u8>) -> anyhow::Result<Vec<u8>> {
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Ok(bytes);
    }
    let img = image::load_from_memory(&bytes)?.to_rgb8();
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 90).encode_image(&img)?;
    Ok(out)
}

/// Capa da faixa em JPEG (cache SQLite; senão baixa do CDN permitido, ≤ 4 MB).
/// `None` = sem capa (URL fora da allowlist) ou falha. Usada pelos arquivos do OBS,
/// pelo servidor local (v1.7) e pela exportação offline.
pub async fn cover_jpeg(http: &reqwest::Client, store: &Arc<Store>, thumbnail: Option<&str>) -> Option<Vec<u8>> {
    let url = thumbnail.filter(|u| is_allowed_image_url(u))?;
    let sized = sized_thumb(url, COVER_PX);
    let key = cover_key(&sized, COVER_PX);
    let cached = {
        let (s, k) = (Arc::clone(store), key.clone());
        tokio::task::spawn_blocking(move || s.cover_get(&k)).await.ok().flatten()
    };
    let bytes = match cached {
        Some(b) => b,
        None => {
            let fetched = async {
                let resp = http.get(&sized).send().await?.error_for_status()?;
                anyhow::ensure!(resp.content_length().is_none_or(|n| n as usize <= COVER_MAX_BYTES), "capa grande demais");
                let b = resp.bytes().await?;
                anyhow::ensure!(b.len() <= COVER_MAX_BYTES, "capa grande demais");
                anyhow::Ok(b.to_vec())
            }
            .await;
            match fetched {
                Ok(b) => {
                    let _ = store.cover_put(&key, &b);
                    b
                }
                Err(e) => {
                    tracing::debug!("capa: {}", crate::util::redact::error(&e));
                    return None;
                }
            }
        }
    };
    match tokio::task::spawn_blocking(move || to_jpeg(bytes)).await {
        Ok(Ok(jpg)) => Some(jpg),
        Ok(Err(e)) => {
            tracing::debug!("capa: {e}");
            None
        }
        Err(_) => None,
    }
}

/// Copia a capa da faixa para `dest` (sem capa = apaga o arquivo antigo).
pub async fn write_cover(http: reqwest::Client, store: Arc<Store>, thumbnail: Option<String>, dest: PathBuf) {
    if thumbnail.as_deref().is_none_or(|u| !is_allowed_image_url(u)) {
        fsx::remove_plain(&dest);
        return;
    }
    let Some(jpg) = cover_jpeg(&http, &store, thumbnail.as_deref()).await else { return };
    let done = tokio::task::spawn_blocking(move || fsx::write_atomic(&dest, &jpg)).await;
    if let Ok(Err(e)) = done {
        tracing::debug!("{COVER_NAME}: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::SongRequest;

    #[test]
    fn json_has_requester_source_and_state() {
        let mut t = Track { video_id: "dQw4w9WgXcQ".into(), title: "Música \"x\"".into(), artist: "Artista".into(), ..Default::default() };
        t.duration = Some(Duration::from_secs(213));
        t.request = Some(SongRequest { id: "1".into(), user: Some("fulano".into()), source: RequestSource::Queue });
        let s = json_for(Some(&t), PlaybackState::Playing, Duration::from_secs(12), None, 1_000);
        let v: serde_json::Value = serde_json::from_str(&s).unwrap();
        assert_eq!(v["title"], "Música \"x\"", "aspas escapadas pelo serde");
        assert_eq!(v["requested_by"], "@fulano");
        assert_eq!(v["source"], "chat");
        assert_eq!(v["state"], "playing");
        assert_eq!(v["duration"], 213);
        assert_eq!(v["position"], 12);
        t.request.as_mut().unwrap().source = RequestSource::Pool;
        let v: serde_json::Value = serde_json::from_str(&json_for(Some(&t), PlaybackState::Paused, Duration::ZERO, None, 0)).unwrap();
        assert_eq!((v["source"].as_str(), v["state"].as_str()), (Some("pool"), Some("paused")));
        t.request = None;
        let v: serde_json::Value = serde_json::from_str(&json_for(Some(&t), PlaybackState::Buffering, Duration::ZERO, None, 0)).unwrap();
        assert!(v["source"].is_null() && v["requested_by"].is_null());
        let v: serde_json::Value = serde_json::from_str(&json_for(None, PlaybackState::Playing, Duration::ZERO, None, 0)).unwrap();
        assert_eq!(v["state"], "stopped");
    }

    #[test]
    fn cover_is_always_jpeg() {
        let png = {
            let img = image::RgbImage::from_pixel(4, 4, image::Rgb([200, 10, 10]));
            let mut out = std::io::Cursor::new(Vec::new());
            image::DynamicImage::ImageRgb8(img).write_to(&mut out, image::ImageFormat::Png).unwrap();
            out.into_inner()
        };
        let jpg = to_jpeg(png).unwrap();
        assert!(jpg.starts_with(&[0xFF, 0xD8, 0xFF]));
        assert!(to_jpeg(b"lixo".to_vec()).is_err());
    }

    /// v2.0: `?cores=capa` — capa colorida vira fundo + destaque com contraste
    /// garantido nos dois modelos; capa cinza não inventa destaque.
    #[test]
    fn v20_overlay_colors_from_cover_keep_contrast() {
        use crate::ui::theme::contrast_ratio;
        let jpeg = |r: u8, g: u8, b: u8| {
            let img = image::RgbImage::from_pixel(96, 96, image::Rgb([r, g, b]));
            let mut out = Vec::new();
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 90).encode_image(&img).unwrap();
            out
        };
        let hex = |v: &serde_json::Value| {
            let s = v.as_str().unwrap();
            assert!(s.len() == 7 && s.starts_with('#'), "{s}");
            let n = u32::from_str_radix(&s[1..], 16).unwrap();
            egui::Color32::from_rgb((n >> 16) as u8, (n >> 8) as u8, n as u8)
        };
        for (r, g, b) in [(220, 30, 40), (250, 230, 40), (20, 60, 200), (30, 200, 90)] {
            let c = overlay_colors(&jpeg(r, g, b)).expect("cores");
            let (dbg, lbg) = (hex(&c["dark"]["bg"]), hex(&c["light"]["bg"]));
            assert!(contrast_ratio(egui::Color32::WHITE, dbg) >= 7.0, "escuro: título legível ({r},{g},{b})");
            assert!(contrast_ratio(egui::Color32::from_rgb(17, 17, 17), lbg) >= 7.0, "claro: título legível ({r},{g},{b})");
            for (mode, bg) in [("dark", dbg), ("light", lbg)] {
                let a = hex(&c[mode]["accent"]);
                assert!(contrast_ratio(a, bg) >= 3.0, "{mode}: destaque visível sobre o fundo ({r},{g},{b})");
            }
        }
        let gray = overlay_colors(&jpeg(128, 128, 128)).unwrap();
        assert!(gray["dark"].get("accent").is_none() && gray["light"].get("accent").is_none(), "capa sem cor: destaque do modelo");
        assert!(overlay_colors(b"nao e imagem").is_none());
    }
}
