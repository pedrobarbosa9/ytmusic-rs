//! Leitor mínimo do MP4 fragmentado (DASH) que o YouTube serve para vídeo H.264
//! (`avc1`): `ftyp` + `moov` + `sidx` e, depois, um par `moof`/`mdat` por segmento
//! (~5 s, sempre começando num quadro-chave).
//!
//! Por que um leitor próprio e não o symphonia (que já abre o áudio): com o `sidx` o
//! app baixa **só** os segmentos que vão aparecer — ligar o vídeo aos 3 min da
//! música, pular de faixa ou minimizar para a bandeja não custa o arquivo inteiro.
//!
//! Tudo aqui é dado da rede: nenhuma indexação direta (só [`Cur`]), tetos para
//! contagens e recusa por `None`/`Err`, nunca pânico (`v210_fmp4_*`).

use anyhow::{bail, ensure, Context, Result};

/// Teto do que se baixa para achar `moov` + `sidx` (na prática, ~2–20 KB).
pub const MAX_INIT: usize = 1024 * 1024;
/// Segmentos no índice (5 s cada: 16 h de vídeo).
const MAX_SEGMENTS: usize = 12_000;
/// Amostras num segmento (60 fps × 60 s).
const MAX_SAMPLES: usize = 3_600;
/// Maior segmento aceito (1080p60 de 5 s fica abaixo de 10 MB).
pub const MAX_SEGMENT_BYTES: u64 = 32 * 1024 * 1024;

/// v2.1.1: maior quadro aceito (4096×2304, o máximo do decodificador do Windows). Só o
/// limite por lado (8192) deixava um cabeçalho hostil pedir 268 MB por imagem RGBA.
pub const MAX_PIXELS: u32 = 4096 * 2304;

/// Cursor com leitura verificada (big-endian).
#[derive(Clone, Copy)]
struct Cur<'a>(&'a [u8]);

impl<'a> Cur<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (a, b) = self.0.split_at_checked(n)?;
        self.0 = b;
        Some(a)
    }
    fn u8(&mut self) -> Option<u8> {
        self.take(1).map(|b| b[0])
    }
    fn u16(&mut self) -> Option<u16> {
        self.take(2).and_then(|b| b.try_into().ok()).map(u16::from_be_bytes)
    }
    fn u32(&mut self) -> Option<u32> {
        self.take(4).and_then(|b| b.try_into().ok()).map(u32::from_be_bytes)
    }
    fn u64(&mut self) -> Option<u64> {
        self.take(8).and_then(|b| b.try_into().ok()).map(u64::from_be_bytes)
    }
    /// Versão e flags de uma caixa "full".
    fn full(&mut self) -> Option<(u8, u32)> {
        let v = self.u32()?;
        Some(((v >> 24) as u8, v & 0x00ff_ffff))
    }
}

/// Caixa MP4: tipo, início no buffer, tamanho do cabeçalho e tamanho total declarado.
struct BoxHead {
    kind: [u8; 4],
    header: usize,
    size: u64,
}

fn box_head(b: &[u8]) -> Option<BoxHead> {
    let mut c = Cur(b);
    let size = c.u32()? as u64;
    let kind: [u8; 4] = c.take(4)?.try_into().ok()?;
    let (header, size) = match size {
        1 => (16, c.u64()?),
        0 => (8, b.len() as u64),
        s => (8, s),
    };
    (size >= header as u64).then_some(BoxHead { kind, header, size })
}

/// Filhos inteiros contidos em `b`: `(tipo, conteúdo)`.
fn boxes(b: &[u8]) -> impl Iterator<Item = ([u8; 4], &[u8])> {
    let mut rest = b;
    std::iter::from_fn(move || {
        let h = box_head(rest)?;
        let size = usize::try_from(h.size).ok()?;
        let body = rest.get(h.header..size)?;
        rest = rest.get(size..)?;
        Some((h.kind, body))
    })
}

fn child<'a>(b: &'a [u8], kind: &[u8; 4]) -> Option<&'a [u8]> {
    boxes(b).find(|(k, _)| k == kind).map(|(_, c)| c)
}

/// Um segmento do índice (`sidx`): onde está no arquivo e quando começa.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Segment {
    pub offset: u64,
    pub size: u64,
    pub start_ms: u64,
    pub end_ms: u64,
}

/// Cabeçalho do vídeo: o que o decodificador precisa e o índice de segmentos.
#[derive(Debug, Clone)]
pub struct Init {
    pub width: u32,
    pub height: u32,
    pub timescale: u32,
    /// Bytes do comprimento de cada NAL dentro das amostras (1, 2 ou 4).
    pub nal_len: usize,
    /// SPS + PPS em Annex B (vão antes de cada quadro-chave).
    pub headers: Vec<u8>,
    /// `elst`: tempo de mídia que corresponde ao instante 0 (quadros B).
    pub media_start: i64,
    default_dur: u32,
    default_size: u32,
    default_flags: u32,
    pub segments: Vec<Segment>,
}

/// Resultado de [`parse_init`] com um começo de arquivo possivelmente incompleto.
pub enum InitProbe {
    Ready(Box<Init>),
    /// Faltam bytes: baixe ao menos até aqui e tente de novo.
    NeedBytes(u64),
}

/// Lê `moov` e `sidx` do começo do arquivo.
pub fn parse_init(b: &[u8]) -> Result<InitProbe> {
    let (mut moov, mut sidx) = (None, None);
    let mut at = 0u64;
    while moov.is_none() || sidx.is_none() {
        let rest = usize::try_from(at).ok().and_then(|a| b.get(a..)).unwrap_or(&[]);
        if rest.len() < 16 {
            return need(at + 16);
        }
        let h = box_head(rest).context("caixa MP4 inválida")?;
        if matches!(&h.kind, b"moof" | b"mdat") {
            bail!("vídeo sem índice de segmentos (sidx)");
        }
        let end = at.checked_add(h.size).context("caixa MP4 grande demais")?;
        let Some(body) = usize::try_from(h.size).ok().and_then(|s| rest.get(h.header..s)) else { return need(end) };
        match &h.kind {
            b"moov" => moov = Some(body),
            b"sidx" => sidx = Some((body, end)),
            _ => {}
        }
        at = end;
    }
    let (moov, (sidx, anchor)) = (moov.context("sem moov")?, sidx.context("sem sidx")?);
    let mut init = parse_moov(moov).context("cabeçalho do vídeo não reconhecido (moov)")?;
    init.segments = parse_sidx(sidx, anchor).context("índice de segmentos inválido (sidx)")?;
    ensure!(!init.segments.is_empty(), "índice de segmentos vazio");
    ensure!((16..=8192).contains(&init.width) && (16..=8192).contains(&init.height), "dimensões de vídeo inválidas");
    ensure!(init.width * init.height <= MAX_PIXELS, "vídeo grande demais ({}×{})", init.width, init.height);
    Ok(InitProbe::Ready(Box::new(init)))
}

fn need(upto: u64) -> Result<InitProbe> {
    ensure!(upto <= MAX_INIT as u64, "cabeçalho do vídeo grande demais");
    Ok(InitProbe::NeedBytes(upto))
}

fn parse_moov(moov: &[u8]) -> Option<Init> {
    let trak = boxes(moov).filter(|(k, _)| k == b"trak").map(|(_, t)| t).find(|t| {
        // `hdlr`: versão/flags (4) + pre_defined (4) + tipo.
        child(t, b"mdia").and_then(|m| child(m, b"hdlr")).and_then(|h| h.get(8..12)) == Some(b"vide".as_slice())
    })?;
    let mdia = child(trak, b"mdia")?;
    let mut c = Cur(child(mdia, b"mdhd")?);
    let (version, _) = c.full()?;
    c.take(if version == 1 { 16 } else { 8 })?;
    let timescale = c.u32().filter(|t| *t > 0)?;
    let stsd = child(child(child(mdia, b"minf")?, b"stbl")?, b"stsd")?;
    let (kind, entry) = boxes(stsd.get(8..)?).next()?;
    if !matches!(&kind, b"avc1" | b"avc3") {
        return None;
    }
    // VisualSampleEntry: 24 bytes até largura/altura; as caixas filhas vêm depois de 78.
    let mut c = Cur(entry.get(24..)?);
    let (width, height) = (c.u16()? as u32, c.u16()? as u32);
    let (nal_len, headers) = parse_avcc(child(entry.get(78..)?, b"avcC")?)?;
    let media_start = child(trak, b"edts").and_then(|e| child(e, b"elst")).and_then(edit_start).unwrap_or(0);
    let (mut default_dur, mut default_size, mut default_flags) = (0, 0, 0);
    if let Some(trex) = child(moov, b"mvex").and_then(|m| child(m, b"trex")) {
        let mut c = Cur(trex.get(12..)?);
        (default_dur, default_size, default_flags) = (c.u32()?, c.u32()?, c.u32()?);
    }
    Some(Init { width, height, timescale, nal_len, headers, media_start, default_dur, default_size, default_flags, segments: Vec::new() })
}

/// Primeira edição com mídia (`media_time` ≥ 0).
fn edit_start(elst: &[u8]) -> Option<i64> {
    let mut c = Cur(elst);
    let (version, _) = c.full()?;
    let n = c.u32()?.min(16);
    for _ in 0..n {
        let start = if version == 1 {
            c.take(8)?;
            c.u64()? as i64
        } else {
            c.take(4)?;
            c.u32()? as i32 as i64
        };
        c.take(4)?;
        if start >= 0 {
            return Some(start);
        }
    }
    None
}

/// `avcC` → (bytes do comprimento da NAL, SPS/PPS em Annex B).
fn parse_avcc(b: &[u8]) -> Option<(usize, Vec<u8>)> {
    let mut c = Cur(b);
    c.take(4)?;
    let nal_len = (c.u8()? & 3) as usize + 1;
    let mut out = Vec::new();
    for mask in [0x1f, 0xff] {
        for _ in 0..(c.u8()? & mask) {
            let n = c.u16()? as usize;
            out.extend_from_slice(&[0, 0, 0, 1]);
            out.extend_from_slice(c.take(n)?);
        }
    }
    (nal_len != 3 && !out.is_empty()).then_some((nal_len, out))
}

fn parse_sidx(b: &[u8], anchor: u64) -> Option<Vec<Segment>> {
    let mut c = Cur(b);
    let (version, _) = c.full()?;
    c.take(4)?;
    let scale = c.u32().filter(|s| *s > 0)? as u64;
    let (mut time, first) = if version == 0 { (c.u32()? as u64, c.u32()? as u64) } else { (c.u64()?, c.u64()?) };
    c.take(2)?;
    let n = c.u16()? as usize;
    let mut offset = anchor.checked_add(first)?;
    let mut out = Vec::with_capacity(n.min(MAX_SEGMENTS));
    for _ in 0..n.min(MAX_SEGMENTS) {
        let reference = c.u32()?;
        let dur = c.u32()? as u64;
        c.take(4)?;
        // Índice de índices (bit 31) não existe nos arquivos do YouTube.
        if reference >> 31 == 1 {
            return None;
        }
        let size = (reference & 0x7fff_ffff) as u64;
        let end = time.checked_add(dur)?;
        let ms = |t: u64| t.checked_mul(1000).map(|t| t / scale);
        out.push(Segment { offset, size, start_ms: ms(time)?, end_ms: ms(end)? });
        offset = offset.checked_add(size)?;
        time = end;
    }
    Some(out)
}

/// Uma amostra (quadro comprimido) dentro do segmento baixado.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sample {
    /// Instante de exibição em ms (já com o `elst`; pode ser negativo).
    pub pts_ms: i64,
    pub range: std::ops::Range<usize>,
}

impl Init {
    /// Segmento que contém `ms` (o último, depois do fim).
    pub fn segment_at(&self, ms: u64) -> usize {
        self.segments.partition_point(|s| s.start_ms <= ms).saturating_sub(1)
    }

    #[cfg(test)]
    pub fn duration_ms(&self) -> u64 {
        self.segments.last().map_or(0, |s| s.end_ms)
    }

    /// Quadros de um segmento (`moof` + `mdat`, um ou mais pares), em ordem de decodificação.
    pub fn samples(&self, seg: &[u8]) -> Result<Vec<Sample>> {
        let mut out = Vec::new();
        let mut at = 0usize;
        while let Some(rest) = seg.get(at..).filter(|r| r.len() >= 8) {
            let h = box_head(rest).context("segmento inválido")?;
            let size = usize::try_from(h.size).ok().filter(|s| *s <= rest.len()).context("segmento truncado")?;
            if &h.kind == b"moof" {
                let moof = rest.get(h.header..size).context("moof truncado")?;
                self.fragment(moof, at, seg.len(), &mut out).context("moof inválido")?;
            }
            at += size;
        }
        Ok(out)
    }

    fn fragment(&self, moof: &[u8], moof_at: usize, len: usize, out: &mut Vec<Sample>) -> Option<()> {
        for (_, traf) in boxes(moof).filter(|(k, _)| k == b"traf") {
            let mut c = Cur(child(traf, b"tfhd")?);
            let (_, flags) = c.full()?;
            c.take(4)?;
            // `base-data-offset` absoluto não combina com segmentos avulsos.
            if flags & 0x1 != 0 {
                return None;
            }
            if flags & 0x2 != 0 {
                c.take(4)?;
            }
            let def_dur = if flags & 0x8 != 0 { c.u32()? } else { self.default_dur };
            let def_size = if flags & 0x10 != 0 { c.u32()? } else { self.default_size };
            let _def_flags = if flags & 0x20 != 0 { c.u32()? } else { self.default_flags };
            let mut c = Cur(child(traf, b"tfdt")?);
            let (version, _) = c.full()?;
            let mut dts = if version == 1 { i64::try_from(c.u64()?).ok()? } else { c.u32()? as i64 };
            let mut pos = moof_at;
            for (_, trun) in boxes(traf).filter(|(k, _)| k == b"trun") {
                let mut c = Cur(trun);
                let (version, flags) = c.full()?;
                let n = c.u32()? as usize;
                if n > MAX_SAMPLES || out.len() + n > MAX_SAMPLES {
                    return None;
                }
                if flags & 0x1 != 0 {
                    pos = moof_at.checked_add_signed(c.u32()? as i32 as isize)?;
                }
                if flags & 0x4 != 0 {
                    c.take(4)?;
                }
                for _ in 0..n {
                    let dur = if flags & 0x100 != 0 { c.u32()? } else { def_dur };
                    let size = if flags & 0x200 != 0 { c.u32()? } else { def_size } as usize;
                    if flags & 0x400 != 0 {
                        c.take(4)?;
                    }
                    let cto = match (flags & 0x800 != 0, version) {
                        (false, _) => 0,
                        (true, 0) => c.u32()? as i64,
                        (true, _) => c.u32()? as i32 as i64,
                    };
                    let end = pos.checked_add(size).filter(|e| *e <= len)?;
                    let pts = dts.checked_add(cto)?.checked_sub(self.media_start)?;
                    out.push(Sample { pts_ms: pts.checked_mul(1000)?.div_euclid(self.timescale as i64), range: pos..end });
                    pos = end;
                    dts = dts.checked_add(dur as i64)?;
                }
            }
        }
        Some(())
    }

    /// Amostra (NALs com comprimento) → Annex B em `out`; devolve se é quadro-chave.
    /// SPS/PPS entram antes dos quadros-chave.
    pub fn annex_b(&self, sample: &[u8], out: &mut Vec<u8>) -> Result<bool> {
        out.clear();
        let nals = || {
            let mut c = Cur(sample);
            let n = self.nal_len;
            std::iter::from_fn(move || {
                let len = c.take(n)?.iter().fold(0usize, |a, b| (a << 8) | *b as usize);
                c.take(len)
            })
        };
        let key = nals().any(|n| n.first().is_some_and(|b| b & 0x1f == 5));
        if key {
            out.extend_from_slice(&self.headers);
        }
        for n in nals().filter(|n| !n.is_empty()) {
            out.extend_from_slice(&[0, 0, 0, 1]);
            out.extend_from_slice(n);
        }
        ensure!(!out.is_empty(), "quadro vazio");
        Ok(key)
    }
}
