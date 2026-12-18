//! Decodificador H.264 do próprio Windows (Media Foundation, `CLSID_MSH264DecoderMFT`).
//!
//! Usado como MFT **síncrono** na thread `ytm-video`: entra um quadro comprimido (Annex
//! B), saem quadros NV12 em ordem de exibição, convertidos para RGBA no buffer que a
//! textura do egui vai usar. Por hardware (D3D11/DXVA) quando há GPU; senão, em software.
//! Medido (1 núcleo, 25 fps, com a conversão): 720p 1,7 ms de CPU por quadro com GPU e
//! 5,7 ms sem; 1080p 3,1 ms e 12,7 ms.
//!
//! Nada do Media Foundation nem do D3D11 é carregado antes do primeiro vídeo ([`mfdll`]); ao
//! fechar, o `Drop` devolve os objetos.

use std::mem::ManuallyDrop;

use anyhow::{anyhow, bail, Context, Result};
use eframe::egui::Color32;
use windows::core::Interface;
use windows::Win32::Graphics::Direct3D11::ID3D11Multithread;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED};

use super::mfdll::{self, Mf};

/// Erro quando o Windows não tem o decodificador (edições N sem o Media Feature Pack).
pub const NO_DECODER: &str = "este Windows não tem o decodificador de vídeo H.264 (edição N: instale o Media Feature Pack)";

/// Geometria de saída: pode mudar no meio do fluxo (`MF_E_TRANSFORM_STREAM_CHANGE`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Layout {
    /// Altura codificada (múltiplo de 16: 1080 → 1088).
    coded_h: usize,
    stride: usize,
    /// Área visível.
    x: usize,
    y: usize,
    w: usize,
    h: usize,
    /// BT.601 (senão BT.709).
    bt601: bool,
    full_range: bool,
}

/// `CoInitializeEx`/`MFStartup` desta thread, devolvidos no `Drop`.
struct MfSession(&'static Mf);

impl MfSession {
    fn start() -> Result<Self> {
        let Some(mf) = mfdll::mf() else { bail!(NO_DECODER) };
        // SAFETY: chamadas pareadas no `Drop`, na mesma thread (o `Decoder` não é `Send`).
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok().map_err(|e| anyhow!("COM: {e}"))?;
            if mf.startup().is_err() {
                CoUninitialize();
                bail!(NO_DECODER);
            }
        }
        Ok(Self(mf))
    }
}

impl Drop for MfSession {
    fn drop(&mut self) {
        // SAFETY: par de `start`.
        unsafe {
            self.0.shutdown();
            CoUninitialize();
        }
    }
}

// A ordem dos campos é a ordem do `Drop`: os objetos COM saem antes do `MFShutdown`.
pub struct Decoder {
    /// Amostra de saída reutilizada (só em software; com GPU o MFT traz a dele).
    out: Option<(IMFSample, IMFMediaBuffer)>,
    mft: IMFTransform,
    _device: Option<IMFDXGIDeviceManager>,
    layout: Layout,
    mf: MfSession,
}

/// Gerente de dispositivo D3D11 para o decodificador usar a GPU.
///
/// # Safety
/// COM e Media Foundation iniciados nesta thread.
unsafe fn gpu(mf: &Mf) -> Result<IMFDXGIDeviceManager> {
    let device = mfdll::d3d11_device().context("sem dispositivo D3D11")?;
    let _ = device.cast::<ID3D11Multithread>()?.SetMultithreadProtected(true);
    let mut token = 0;
    let manager = mf.device_manager(&mut token)?;
    manager.ResetDevice(&device, token)?;
    Ok(manager)
}

impl Decoder {
    /// `hardware`: tenta a GPU; sem ela (ou recusada), o mesmo decodificador em software.
    pub fn new(width: u32, height: u32, hardware: bool) -> Result<Self> {
        let mf = MfSession::start()?;
        // SAFETY: COM iniciado nesta thread; interfaces com contagem de referência.
        unsafe {
            let mft: IMFTransform = CoCreateInstance(&CLSID_MSH264DecoderMFT, None, CLSCTX_INPROC_SERVER).map_err(|_| anyhow!(NO_DECODER))?;
            let device = if hardware { gpu(mf.0).map_err(|e| tracing::debug!("vídeo sem GPU: {e}")).ok() } else { None };
            let device = device.filter(|d| mft.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, d.as_raw() as usize).is_ok());
            // Sem isto o decodificador segura dezenas de quadros antes do primeiro (medido:
            // 37 em software, 14 na GPU) — memória e download adiantado à toa.
            if let Ok(a) = mft.GetAttributes() {
                let _ = a.SetUINT32(&MF_LOW_LATENCY, 1);
            }
            let input = mf.0.media_type()?;
            input.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            input.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
            input.SetUINT64(&MF_MT_FRAME_SIZE, ((width as u64) << 32) | height as u64)?;
            mft.SetInputType(0, &input, 0).context("o decodificador recusou o formato do vídeo")?;
            let mut d = Self { out: None, mft, _device: device, layout: Layout::default(), mf };
            d.select_output()?;
            d.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            d.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
            Ok(d)
        }
    }

    pub fn is_hardware(&self) -> bool {
        self._device.is_some()
    }

    /// Escolhe NV12 e lê a geometria (na criação e quando o fluxo muda).
    unsafe fn select_output(&mut self) -> Result<()> {
        for i in 0..64 {
            let t = self.mft.GetOutputAvailableType(0, i).context("decodificador sem saída NV12")?;
            if t.GetGUID(&MF_MT_SUBTYPE)? != MFVideoFormat_NV12 {
                continue;
            }
            self.mft.SetOutputType(0, &t, 0)?;
            let size = t.GetUINT64(&MF_MT_FRAME_SIZE)?;
            let (cw, ch) = ((size >> 32) as usize, (size & 0xffff_ffff) as usize);
            let stride = t.GetUINT32(&MF_MT_DEFAULT_STRIDE).map_or(cw as i32, |s| s as i32);
            if stride < cw as i32 || cw == 0 || ch == 0 || cw > 8192 || ch > 8192 || stride > 16384 {
                bail!("geometria de vídeo inesperada");
            }
            // O tamanho real vem do SPS, dentro do fluxo: pode não ser o do cabeçalho MP4.
            if cw * ch > super::fmp4::MAX_PIXELS as usize {
                bail!("decodificador com quadro grande demais ({cw}×{ch})");
            }
            let mut l = Layout { coded_h: ch, stride: stride as usize, x: 0, y: 0, w: cw, h: ch, bt601: false, full_range: false };
            let mut area = MFVideoArea::default();
            let bytes = std::slice::from_raw_parts_mut((&raw mut area).cast::<u8>(), std::mem::size_of::<MFVideoArea>());
            if t.GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, bytes, None).is_ok() {
                let (x, y) = (area.OffsetX.value.max(0) as usize, area.OffsetY.value.max(0) as usize);
                let (w, h) = (area.Area.cx.max(0) as usize, area.Area.cy.max(0) as usize);
                if w > 0 && h > 0 && x + w <= cw && y + h <= ch {
                    (l.x, l.y, l.w, l.h) = (x & !1, y & !1, w, h);
                }
            }
            l.bt601 = t.GetUINT32(&MF_MT_YUV_MATRIX).is_ok_and(|m| m == MFVideoTransferMatrix_BT601.0 as u32);
            l.full_range = t.GetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE).is_ok_and(|r| r == MFNominalRange_0_255.0 as u32);
            let info = self.mft.GetOutputStreamInfo(0)?;
            self.out = if info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32 != 0 {
                None
            } else {
                let sample = self.mf.0.sample()?;
                let buffer = self.mf.0.aligned_buffer(info.cbSize.max((l.stride * l.coded_h * 3 / 2) as u32), 31)?;
                sample.AddBuffer(&buffer)?;
                Some((sample, buffer))
            };
            self.layout = l;
            return Ok(());
        }
        bail!("decodificador sem saída NV12")
    }

    /// Entrega um quadro comprimido. `sink` recebe cada quadro pronto: instante em ms e o
    /// acesso aos pixels (quem não chama [`FrameView::to_rgba`] não paga a cópia).
    pub fn decode(&mut self, annex_b: &[u8], pts_ms: i64, sink: &mut dyn FnMut(i64, &FrameView)) -> Result<()> {
        // SAFETY: `Lock`/`Unlock` pareados; a cópia respeita o tamanho alocado.
        unsafe {
            let buffer = self.mf.0.buffer(annex_b.len() as u32)?;
            let mut p = std::ptr::null_mut();
            buffer.Lock(&mut p, None, None)?;
            std::ptr::copy_nonoverlapping(annex_b.as_ptr(), p, annex_b.len());
            buffer.Unlock()?;
            buffer.SetCurrentLength(annex_b.len() as u32)?;
            let sample = self.mf.0.sample()?;
            sample.AddBuffer(&buffer)?;
            sample.SetSampleTime(pts_ms.saturating_mul(10_000))?;
            match self.mft.ProcessInput(0, &sample, 0) {
                Ok(()) => {}
                Err(e) if e.code() == MF_E_NOTACCEPTING => {
                    self.drain_ready(sink)?;
                    self.mft.ProcessInput(0, &sample, 0)?;
                }
                Err(e) => return Err(e.into()),
            }
            self.drain_ready(sink)
        }
    }

    /// Fim do vídeo: os quadros que o decodificador ainda segura.
    pub fn finish(&mut self, sink: &mut dyn FnMut(i64, &FrameView)) -> Result<()> {
        // SAFETY: mensagens do contrato do MFT.
        unsafe {
            self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0)?;
            self.mft.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0)?;
            self.drain_ready(sink)
        }
    }

    /// Seek: descarta tudo o que estava no decodificador.
    pub fn flush(&mut self) -> Result<()> {
        // SAFETY: mensagens do contrato do MFT.
        unsafe {
            self.mft.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0)?;
            self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
        }
        Ok(())
    }

    unsafe fn drain_ready(&mut self, sink: &mut dyn FnMut(i64, &FrameView)) -> Result<()> {
        // Teto: o decodificador nunca segura mais que 16 quadros de referência.
        for _ in 0..64 {
            let own = self.out.clone();
            if let Some((_, buffer)) = &own {
                buffer.SetCurrentLength(0)?;
            }
            let mut data = [MFT_OUTPUT_DATA_BUFFER {
                dwStreamID: 0,
                pSample: ManuallyDrop::new(own.map(|(s, _)| s)),
                dwStatus: 0,
                pEvents: ManuallyDrop::new(None),
            }];
            let mut status = 0;
            let r = self.mft.ProcessOutput(0, &mut data, &mut status);
            let [d] = data;
            drop(ManuallyDrop::into_inner(d.pEvents));
            let sample = ManuallyDrop::into_inner(d.pSample);
            match r {
                Ok(()) => {
                    let Some(sample) = sample else { continue };
                    let pts = sample.GetSampleTime().unwrap_or(0) / 10_000;
                    sink(pts, &FrameView { buffer: sample.GetBufferByIndex(0)?, l: self.layout });
                }
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(()),
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => self.select_output()?,
                Err(e) => return Err(e.into()),
            }
        }
        Ok(())
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        // SAFETY: mensagens do contrato do MFT; ele solta as texturas da GPU já, em vez de
        // esperar a última referência do dispositivo.
        unsafe {
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
            if self._device.is_some() {
                let _ = self.mft.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, 0);
            }
        }
    }
}

/// Quadro decodificado (memória ou textura da GPU), válido só durante o `sink`.
pub struct FrameView {
    buffer: IMFMediaBuffer,
    l: Layout,
}

impl FrameView {
    pub fn size(&self) -> (usize, usize) {
        (self.l.w, self.l.h)
    }

    /// Converte para RGBA opaco em `out` (`w × h` pixels). `false` = dados inesperados.
    pub fn to_rgba(&self, out: &mut [Color32]) -> bool {
        // SAFETY: `Lock`/`Unlock` pareados; a fatia usa o comprimento devolvido pelo
        // próprio buffer, e `nv12_to_rgba` confere cada acesso.
        unsafe {
            if let Ok(b) = self.buffer.cast::<IMF2DBuffer2>() {
                let (mut scan, mut pitch, mut start, mut len) = (std::ptr::null_mut(), 0i32, std::ptr::null_mut(), 0u32);
                if b.Lock2DSize(MF2DBuffer_LockFlags_Read, &mut scan, &mut pitch, &mut start, &mut len).is_err() {
                    return false;
                }
                let ok = pitch > 0 && !scan.is_null() && scan == start && {
                    let stride = pitch as usize;
                    let l = Layout { stride, coded_h: len as usize / stride * 2 / 3, ..self.l };
                    nv12_to_rgba(std::slice::from_raw_parts(scan, len as usize), &l, out)
                };
                let _ = b.Unlock2D();
                return ok;
            }
            let (mut p, mut len) = (std::ptr::null_mut(), 0u32);
            if self.buffer.Lock(&mut p, None, Some(&mut len)).is_err() || p.is_null() {
                return false;
            }
            let ok = nv12_to_rgba(std::slice::from_raw_parts(p, len as usize), &self.l, out);
            let _ = self.buffer.Unlock();
            ok
        }
    }
}

/// NV12 → RGBA em ponto fixo (6 bits de fração). Duas passadas por par de linhas —
/// croma → três somas por pixel; luma + somas → RGBA — em `i16` com saturação, formato
/// que o compilador vetoriza sem `unsafe` (1080p: ~2,7 ms; pixel a pixel, 5,7 ms).
fn nv12_to_rgba(data: &[u8], l: &Layout, out: &mut [Color32]) -> bool {
    let y_len = l.stride * l.coded_h;
    let (Some(luma), Some(chroma)) = (data.get(..y_len), data.get(y_len..y_len + y_len / 2)) else { return false };
    if out.len() != l.w * l.h || l.w == 0 {
        return false;
    }
    // Coeficientes ×64: (ganho Y, R/V, G/U, G/V, B/U) e nível do preto.
    let (cy, rv, gu, gv, bu, black): (i16, i16, i16, i16, i16, i16) = match (l.bt601, l.full_range) {
        (false, false) => (75, 115, 14, 34, 135, 16),
        (false, true) => (64, 101, 12, 30, 119, 0),
        (true, false) => (75, 102, 25, 52, 129, 16),
        (true, true) => (64, 90, 22, 46, 113, 0),
    };
    let mut add = [vec![0i16; l.w + 1], vec![0i16; l.w + 1], vec![0i16; l.w + 1]];
    for (pair, dst) in out.chunks_mut(l.w * 2).enumerate() {
        let c0 = (l.y / 2 + pair) * l.stride + l.x;
        // Largura ímpar: o último par de croma serve a um pixel só.
        let Some(cs) = chroma.get(c0..c0 + l.w.next_multiple_of(2)) else { return false };
        let [ar, ag, ab] = &mut add;
        for (((uv, r), g), b) in cs.as_chunks::<2>().0.iter().zip(ar.chunks_mut(2)).zip(ag.chunks_mut(2)).zip(ab.chunks_mut(2)) {
            let (u, v) = (uv[0] as i16 - 128, uv[1] as i16 - 128);
            r.fill(rv * v + 32);
            g.fill(32 - gu * u - gv * v);
            b.fill(bu * u + 32);
        }
        for (k, dst) in dst.chunks_exact_mut(l.w).enumerate() {
            let y0 = (l.y + pair * 2 + k) * l.stride + l.x;
            let Some(ys) = luma.get(y0..y0 + l.w) else { return false };
            for ((((px, y), r), g), b) in dst.iter_mut().zip(ys).zip(ar.iter()).zip(ag.iter()).zip(ab.iter()) {
                let y = (*y as i16 - black) * cy;
                let c = |d: i16| (y.saturating_add(d) >> 6).clamp(0, 255) as u8;
                *px = Color32::from_rgb(c(*r), c(*g), c(*b));
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Cores de referência (BT.709 limitado) e largura/altura ímpares; dados curtos são
    /// recusados sem acesso fora do buffer.
    #[test]
    fn v210_nv12_conversion_and_bounds() {
        let l = Layout { coded_h: 4, stride: 8, x: 0, y: 0, w: 5, h: 3, bt601: false, full_range: false };
        let frame = |y: u8, u: u8, v: u8| -> Vec<u8> { [vec![y; 32], [u, v].repeat(8)].concat() };
        let mut out = vec![Color32::TRANSPARENT; 15];
        for (yuv, want) in [((16, 128, 128), [0, 0, 0]), ((235, 128, 128), [255, 255, 255]), ((63, 102, 240), [255, 0, 0]), ((173, 42, 26), [0, 255, 0]), ((32, 240, 118), [0, 0, 255])] {
            assert!(nv12_to_rgba(&frame(yuv.0, yuv.1, yuv.2), &l, &mut out));
            for p in &out {
                let c = p.to_array();
                assert!((0..3).all(|i| (c[i] as i32 - want[i]).abs() <= 6) && c[3] == 255, "{yuv:?} → {c:?}, esperado {want:?}");
            }
        }
        let good = frame(16, 128, 128);
        assert!(!nv12_to_rgba(&good[..40], &l, &mut out));
        assert!(!nv12_to_rgba(&good, &Layout { x: 7, ..l }, &mut out) || l.stride >= 12);
        assert!(!nv12_to_rgba(&good, &Layout { h: 40, ..l }, &mut vec![Color32::BLACK; 200]));
        assert!(!nv12_to_rgba(&good, &l, &mut out[..3]));
        assert!(!nv12_to_rgba(&[], &l, &mut out));
    }
}
