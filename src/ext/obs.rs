//! Arquivos para o OBS sem abrir porta HTTP: `now_playing.json` (faixa, quem
//! pediu, origem e estado) e `now_playing_cover.jpg` (capa), na mesma pasta do
//! `now_playing.txt` (`%APPDATA%\ytmusic-rs`). Gravados de forma atômica
//! (`util::fsx`) pela thread `ytm-os` quando a faixa, o estado ou a posição
//! (seek) mudam — nunca a cada segundo.
//!
//! 2.0.2: a capa (arquivo e servidor local) vive num [`CoverSlot`] ligado à faixa:
//! na troca de faixa a anterior é invalidada na hora, um download atrasado de uma
//! faixa antiga é descartado pela geração e o servidor só entrega a capa da faixa
//! pedida (`/cover.jpg?v=<videoId>&r=<geração>`, que o `status.json` anuncia em
//! `cover_url` quando está pronta).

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

/// Grava a capa em `dest` (sem capa = apaga o arquivo; nunca deixa a de outra faixa).
pub fn store_cover_file(dest: &Path, jpeg: Option<&[u8]>) {
    match jpeg {
        Some(j) => {
            if let Err(e) = fsx::write_atomic(dest, j) {
                tracing::debug!("{COVER_NAME}: {e}");
                fsx::remove_plain(dest);
            }
        }
        None => fsx::remove_plain(dest),
    }
}

/// 2.0.2: `videoId` como valor de query (`local:<hash>` → `local%3A<hash>`). O
/// servidor compara o `v` pedido com este texto: nada da requisição é decodificado.
pub fn cover_param(video_id: &str) -> String {
    let mut out = String::with_capacity(video_id.len());
    for b in video_id.bytes() {
        if b.is_ascii_alphanumeric() || b == b'_' || b == b'-' {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Situação da capa da faixa do [`CoverSlot`].
#[derive(Debug, Clone, Default)]
pub enum CoverState {
    /// Baixando (ou a faixa acabou de mudar).
    #[default]
    Pending,
    Ready(Arc<Vec<u8>>),
    /// Sem capa (sem miniatura, URL fora da allowlist ou download falhou).
    Missing,
}

/// O que fazer depois de [`CoverSlot::begin`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoverJob {
    /// A mesma capa da faixa anterior (faixas do mesmo álbum): nada muda.
    Keep,
    /// Sem capa: o arquivo sai.
    Clear,
    /// Baixar `url`; o resultado só vale se a geração ainda for `generation`.
    Fetch { generation: u64, url: String },
}

/// 2.0.2: capa do OBS sempre ligada à faixa que está tocando. Até a 2.0.1 a capa
/// do servidor só mudava no tique de 1 s da `ytm-os` e o `status.json` (lido na hora
/// do player) já trazia a faixa nova: o overlay pedia `/cover.jpg?v=<nova>` e
/// recebia a capa **anterior** (o `v` era ignorado), que ficava a faixa inteira — ou
/// 404 durante o download, e ficava sem capa. O arquivo `now_playing_cover.jpg`
/// também ficava com a anterior durante o download (ou de vez, se ele falhasse) e um
/// download atrasado de uma faixa antiga podia sobrescrever o da atual.
#[derive(Debug, Default)]
pub struct CoverSlot {
    generation: u64,
    /// Faixa a que a capa pertence.
    video_id: Option<String>,
    /// URL (da allowlist) da capa atual: faixa nova com a mesma = nada a baixar.
    thumb: Option<String>,
    state: CoverState,
    /// v2.0: cores da capa para o overlay (`?cores=capa`).
    colors: Option<serde_json::Value>,
}

impl CoverSlot {
    /// A faixa mudou: a capa anterior deixa de valer na hora (o servidor responde
    /// "pendente" e o arquivo sai, a menos que a capa seja a mesma).
    pub fn begin(&mut self, track: Option<&Track>) -> CoverJob {
        let thumb = track.and_then(|t| t.thumbnail.clone()).filter(|u| is_allowed_image_url(u));
        self.video_id = track.map(|t| t.video_id.clone());
        if thumb.is_some() && thumb == self.thumb && !matches!(self.state, CoverState::Missing) {
            return CoverJob::Keep;
        }
        self.generation += 1;
        self.thumb = thumb.clone();
        self.colors = None;
        match thumb {
            Some(url) => {
                self.state = CoverState::Pending;
                CoverJob::Fetch { generation: self.generation, url }
            }
            None => {
                self.state = CoverState::Missing;
                CoverJob::Clear
            }
        }
    }

    /// O download da geração `generation` terminou (`None` = falhou). De uma faixa
    /// que já não é a atual: descartado (`false`).
    pub fn finish(&mut self, generation: u64, jpeg: Option<Arc<Vec<u8>>>, colors: Option<serde_json::Value>) -> bool {
        if generation != self.generation {
            return false;
        }
        self.state = jpeg.map_or(CoverState::Missing, CoverState::Ready);
        self.colors = colors;
        true
    }

    /// A geração ainda é a atual (o arquivo só é gravado se for).
    pub fn is_current(&self, generation: u64) -> bool {
        generation == self.generation
    }

    /// Esquece a capa (opções do OBS mudaram): a próxima `begin` baixa de novo.
    pub fn invalidate(&mut self) {
        self.generation += 1;
        self.video_id = None;
        self.thumb = None;
        self.state = CoverState::Pending;
        self.colors = None;
    }

    /// Capa de `/cover.jpg`: com `?v=`, só a da faixa pedida; sem, só a da faixa que
    /// está tocando (`current`). Nunca a de outra faixa.
    pub fn serve(&self, requested: Option<&str>, current: Option<&str>) -> Option<Arc<Vec<u8>>> {
        let CoverState::Ready(jpeg) = &self.state else { return None };
        let mine = self.video_id.as_deref()?;
        let ok = match requested {
            Some(v) => v == cover_param(mine),
            None => current == Some(mine),
        };
        ok.then(|| jpeg.clone())
    }

    /// Campos da capa no `status.json` do servidor para a faixa `current`:
    /// `cover_state` (`pending`/`ready`/`none`), `cover_url` (com o `videoId` e a
    /// geração: endereço novo a cada capa, o Chromium do OBS nunca reaproveita a
    /// anterior) e as cores dela. Capa de outra faixa = `pending`.
    pub fn annotate(&self, v: &mut serde_json::Value, current: Option<&str>) {
        let Some(cur) = current else { return };
        let mine = self.video_id.as_deref() == Some(cur);
        let state = match (&self.state, mine) {
            (CoverState::Ready(_), true) => "ready",
            (CoverState::Missing, true) => "none",
            _ => "pending",
        };
        v["cover_state"] = json!(state);
        if state == "ready" {
            v["cover_url"] = json!(format!("/cover.jpg?v={}&r={}", cover_param(cur), self.generation));
            if let Some(c) = &self.colors {
                v["colors"] = c.clone();
            }
        }
    }
}

/// `status.json` do servidor local: o JSON do arquivo + a capa da faixa (2.0.2).
pub fn server_status(
    track: Option<&Track>,
    state: PlaybackState,
    position: Duration,
    duration: Option<Duration>,
    now_ms: u64,
    slot: &CoverSlot,
) -> String {
    let mut v = status_value(track, state, position, duration, now_ms);
    slot.annotate(&mut v, track.map(|t| t.video_id.as_str()));
    serde_json::to_string(&v).unwrap_or_default()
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

    const THUMB_A: &str = "https://lh3.googleusercontent.com/capa-a=w120-h120";
    const THUMB_B: &str = "https://i.ytimg.com/vi/bbbbbbbbbbb/hqdefault.jpg";

    fn track(id: &str, thumb: Option<&str>) -> Track {
        Track { video_id: id.into(), title: format!("Faixa {id}"), artist: "Artista".into(), thumbnail: thumb.map(str::to_owned), ..Default::default() }
    }

    fn status(t: &Track, slot: &CoverSlot) -> serde_json::Value {
        serde_json::from_str(&server_status(Some(t), PlaybackState::Playing, Duration::ZERO, None, 0, slot)).unwrap()
    }

    /// 2.0.2 (capa atrasada no overlay): a troca de faixa invalida a capa anterior na
    /// hora (antes de a nova baixar), um download atrasado de uma faixa antiga é
    /// descartado pela geração e a capa só sai para a faixa dela — com `?v=`, só a
    /// pedida; sem `v`, só a da faixa que está tocando. O `status.json` anuncia a
    /// capa pronta em `cover_url` (videoId + geração) e mostra `pending` enquanto a
    /// capa guardada é de outra faixa (a `ytm-os` ainda não viu a troca).
    #[test]
    fn v202_cover_slot_never_hands_out_the_previous_track_cover() {
        let (a, b, c) = (track("aaaaaaaaaaa", Some(THUMB_A)), track("bbbbbbbbbbb", Some(THUMB_B)), track("ccccccccccc", Some(THUMB_A)));
        let (ja, jb) = (Arc::new(vec![0xFF, 0xD8, 0xFF, 0xAA]), Arc::new(vec![0xFF, 0xD8, 0xFF, 0xBB]));
        let mut slot = CoverSlot::default();
        let CoverJob::Fetch { generation: ga, url } = slot.begin(Some(&a)) else { panic!("A baixa a capa") };
        assert_eq!(url, THUMB_A);
        assert_eq!(status(&a, &slot)["cover_state"], "pending");
        assert!(slot.finish(ga, Some(ja.clone()), Some(json!({ "dark": { "bg": "#112233" } }))));
        let s = status(&a, &slot);
        assert_eq!((s["cover_state"].as_str(), s["cover_url"].as_str()), (Some("ready"), Some(&*format!("/cover.jpg?v=aaaaaaaaaaa&r={ga}"))));
        assert!(s["colors"].is_object());
        assert_eq!(slot.serve(Some("aaaaaaaaaaa"), None), Some(ja.clone()));
        assert_eq!(slot.serve(None, Some("aaaaaaaaaaa")), Some(ja.clone()));

        // O player já está em B, a `ytm-os` ainda não: o status (lido na hora) é de B
        // e a capa guardada ainda é a de A — nada de capa nem cores de A para B.
        let s = status(&b, &slot);
        assert_eq!((s["title"].as_str(), s["cover_state"].as_str()), (Some("Faixa bbbbbbbbbbb"), Some("pending")));
        assert!(s.get("cover_url").is_none() && s.get("colors").is_none(), "{s}");
        assert_eq!(slot.serve(Some("bbbbbbbbbbb"), None), None, "o `v` da faixa nova nunca recebe a capa anterior");
        assert_eq!(slot.serve(None, Some("bbbbbbbbbbb")), None);

        // A `ytm-os` vê a troca: a capa de A deixa de valer antes do download de B.
        let CoverJob::Fetch { generation: gb, url } = slot.begin(Some(&b)) else { panic!("B baixa a capa") };
        assert!(gb > ga && url == THUMB_B);
        assert_eq!(slot.serve(Some("aaaaaaaaaaa"), None), None);
        assert_eq!(status(&b, &slot)["cover_state"], "pending");
        // Download atrasado de A (rede lenta) chega depois: descartado.
        assert!(!slot.finish(ga, Some(ja.clone()), None) && !slot.is_current(ga));
        assert_eq!(slot.serve(None, Some("bbbbbbbbbbb")), None);
        assert!(slot.finish(gb, Some(jb.clone()), None));
        let s = status(&b, &slot);
        assert_eq!(s["cover_url"], format!("/cover.jpg?v=bbbbbbbbbbb&r={gb}"));
        assert_eq!(slot.serve(Some("bbbbbbbbbbb"), None), Some(jb.clone()));
        assert_eq!(slot.serve(None, Some("aaaaaaaaaaa")), None, "sem `v`: só a faixa que está tocando");

        // Mesma capa (faixa do mesmo álbum): nada a baixar nem a apagar, já pronta.
        assert_eq!(slot.begin(Some(&c)), CoverJob::Fetch { generation: gb + 1, url: THUMB_A.into() }, "C tem a capa de A, não a de B");
        let gc = gb + 1;
        assert!(slot.finish(gc, Some(ja.clone()), None));
        let d = track("ddddddddddd", Some(THUMB_A));
        assert_eq!(slot.begin(Some(&d)), CoverJob::Keep);
        assert_eq!(status(&d, &slot)["cover_url"], format!("/cover.jpg?v=ddddddddddd&r={gc}"));
        assert_eq!(slot.serve(Some("ddddddddddd"), None), Some(ja.clone()));
        assert_eq!(slot.serve(Some("ccccccccccc"), None), None);

        // Sem miniatura (ou fora da allowlist): "none" e o arquivo sai.
        for thumb in [None, Some("https://evil.example/capa.jpg")] {
            let e = track("eeeeeeeeeee", thumb);
            assert_eq!(slot.begin(Some(&e)), CoverJob::Clear);
            assert_eq!(status(&e, &slot)["cover_state"], "none");
            assert_eq!(slot.serve(None, Some("eeeeeeeeeee")), None);
        }
        // Download que falhou: "none" (o overlay esconde a imagem); a mesma capa de novo tenta outra vez.
        let CoverJob::Fetch { generation: gf, .. } = slot.begin(Some(&a)) else { panic!() };
        assert!(slot.finish(gf, None, None));
        assert_eq!(status(&a, &slot)["cover_state"], "none");
        assert!(matches!(slot.begin(Some(&c)), CoverJob::Fetch { .. }));
        // Opções do OBS mudaram: tudo de novo.
        slot.invalidate();
        assert!(matches!(slot.begin(Some(&c)), CoverJob::Fetch { .. }));
        // Arquivo do PC: o `:` vai codificado na URL e o `v` cru é comparado com ele.
        assert_eq!(cover_param("local:3f9a"), "local%3A3f9a");
        assert_eq!(cover_param("dQw4w9WgXcQ"), "dQw4w9WgXcQ");
    }

    /// 2.0.2: o arquivo `now_playing_cover.jpg` nunca fica com a capa de outra faixa:
    /// sem capa (ou download que falhou) ele sai em vez de continuar com a anterior.
    #[test]
    fn v202_cover_file_is_replaced_or_removed() {
        let dir = std::env::temp_dir().join(format!("ytm-v202-cover-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let dest = dir.join(COVER_NAME);
        store_cover_file(&dest, Some(&[0xFF, 0xD8, 0xFF, 0x01]));
        assert_eq!(std::fs::read(&dest).unwrap(), [0xFF, 0xD8, 0xFF, 0x01]);
        store_cover_file(&dest, Some(&[0xFF, 0xD8, 0xFF, 0x02]));
        assert_eq!(std::fs::read(&dest).unwrap(), [0xFF, 0xD8, 0xFF, 0x02]);
        store_cover_file(&dest, None);
        assert!(!dest.exists(), "sem capa: o arquivo da anterior sai");
        std::fs::remove_dir_all(&dir).unwrap();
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
