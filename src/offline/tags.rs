//! v1.7: metadados embutidos na exportação offline, sem crates novos.
//!
//! - **M4A (AAC)**: o `moov` ganha `udta/meta/ilst` com `©nam`, `©ART`, `aART`,
//!   `©alb`, `trkn` e `covr` (JPEG). Qualquer `udta` antigo sai. Se o `moov` vem
//!   antes dos dados (`mdat`/`moof`), os deslocamentos absolutos (`stco`, `co64`,
//!   `tfhd.base_data_offset`) são corrigidos pela diferença de tamanho; o `mfra`
//!   (índice opcional com deslocamentos absolutos) é descartado. O áudio não é
//!   tocado (cópia byte a byte).
//! - **Opus (WebM)**: remux para Ogg Opus (`.opus`): os pacotes Opus saem do WebM
//!   pelo demuxer do symphonia e vão para páginas Ogg (CRC, lacing, granule pela
//!   duração de cada pacote no TOC — RFC 6716/7845); `OpusTags` com `TITLE`,
//!   `ARTIST`, `ALBUM`, `TRACKNUMBER` e a capa em `METADATA_BLOCK_PICTURE`. Sem
//!   recodificar (nenhuma perda).

use anyhow::{bail, ensure, Context, Result};

/// Metadados da faixa exportada.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrackTags {
    pub title: String,
    pub artist: String,
    pub album: String,
    /// (posição, total) na playlist exportada.
    pub track: Option<(u16, u16)>,
    /// Capa JPEG.
    pub cover: Option<Vec<u8>>,
}

// ---------------------------------------------------------------------------------
// MP4
// ---------------------------------------------------------------------------------

/// Caixa MP4: (tipo, início do cabeçalho, início do conteúdo, fim).
#[derive(Debug, Clone, Copy)]
struct BoxRef {
    kind: [u8; 4],
    start: usize,
    body: usize,
    end: usize,
}

fn boxes(buf: &[u8], from: usize, to: usize) -> Result<Vec<BoxRef>> {
    let mut out = Vec::new();
    let mut pos = from;
    while pos < to {
        ensure!(to - pos >= 8, "caixa MP4 truncada");
        let size32 = u32::from_be_bytes(buf[pos..pos + 4].try_into()?) as u64;
        let kind: [u8; 4] = buf[pos + 4..pos + 8].try_into()?;
        let (size, header) = match size32 {
            0 => ((to - pos) as u64, 8),
            1 => {
                ensure!(to - pos >= 16, "caixa MP4 truncada");
                (u64::from_be_bytes(buf[pos + 8..pos + 16].try_into()?), 16)
            }
            n => (n, 8),
        };
        ensure!(size >= header as u64 && size <= (to - pos) as u64, "tamanho de caixa MP4 inválido");
        let end = pos + size as usize;
        out.push(BoxRef { kind, start: pos, body: pos + header, end });
        pos = end;
    }
    Ok(out)
}

fn put_box(out: &mut Vec<u8>, kind: &[u8; 4], body: &[u8]) {
    out.extend_from_slice(&((body.len() + 8) as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(body);
}

const CONTAINERS: [&[u8; 4]; 10] = [b"moov", b"trak", b"mdia", b"minf", b"stbl", b"edts", b"dinf", b"mvex", b"moof", b"traf"];

/// Aninhamento máximo de caixas contêiner (o M4A real tem 5: moov/trak/mdia/minf/stbl).
/// Sem teto, um arquivo com milhares de `trak` dentro de `trak` estourava a pilha
/// da thread — e estouro de pilha encerra o processo (não é pânico capturável).
const MAX_DEPTH: usize = 16;

/// Copia a caixa `b` corrigindo deslocamentos absolutos por `delta`. Contêineres
/// saem com cabeçalho de 32 bits (o tamanho final vem da própria cópia). v1.8.0:
/// `udta` dentro de `trak` fica (antes saía de qualquer nível, e o tamanho previsto
/// do `moov` só descontava o do próprio `moov`: a etiquetagem falhava).
fn rewrite(buf: &[u8], b: BoxRef, delta: i64, out: &mut Vec<u8>, in_moov: bool) -> Result<()> {
    rewrite_at(buf, b, delta, out, in_moov, 0)
}

fn rewrite_at(buf: &[u8], b: BoxRef, delta: i64, out: &mut Vec<u8>, in_moov: bool, depth: usize) -> Result<()> {
    if CONTAINERS.contains(&&b.kind) {
        ensure!(depth < MAX_DEPTH, "caixas MP4 aninhadas demais");
        let mut body = Vec::with_capacity(b.end - b.body);
        for c in boxes(buf, b.body, b.end)? {
            rewrite_at(buf, c, delta, &mut body, in_moov || &b.kind == b"moov", depth + 1)?;
        }
        put_box(out, &b.kind, &body);
        return Ok(());
    }
    let mut body = buf[b.body..b.end].to_vec();
    if delta != 0 {
        match &b.kind {
            b"stco" => {
                ensure!(body.len() >= 8, "stco inválido");
                let n = u32::from_be_bytes(body[4..8].try_into()?) as usize;
                ensure!(body.len() >= 8 + 4 * n, "stco truncado");
                for i in 0..n {
                    let at = 8 + 4 * i;
                    let v = i64::from(u32::from_be_bytes(body[at..at + 4].try_into()?)) + delta;
                    let v = u32::try_from(v).context("deslocamento do stco fora da faixa")?;
                    body[at..at + 4].copy_from_slice(&v.to_be_bytes());
                }
            }
            b"co64" => {
                ensure!(body.len() >= 8, "co64 inválido");
                let n = u32::from_be_bytes(body[4..8].try_into()?) as usize;
                ensure!(body.len() >= 8 + 8 * n, "co64 truncado");
                for i in 0..n {
                    let at = 8 + 8 * i;
                    let v = u64::from_be_bytes(body[at..at + 8].try_into()?).checked_add_signed(delta).context("co64 fora da faixa")?;
                    body[at..at + 8].copy_from_slice(&v.to_be_bytes());
                }
            }
            b"tfhd" => {
                ensure!(body.len() >= 8, "tfhd inválido");
                let flags = u32::from_be_bytes([0, body[1], body[2], body[3]]);
                if flags & 1 != 0 {
                    ensure!(body.len() >= 16, "tfhd truncado");
                    let v = u64::from_be_bytes(body[8..16].try_into()?).checked_add_signed(delta).context("tfhd fora da faixa")?;
                    body[8..16].copy_from_slice(&v.to_be_bytes());
                }
            }
            // v1.8.0: `saio` no `stbl` (informação auxiliar, ex. criptografia comum) tem
            // deslocamentos absolutos no arquivo; no `traf` eles são relativos à base do
            // `tfhd` (já corrigida acima) e ficam como estão.
            b"saio" if in_moov => {
                ensure!(body.len() >= 8, "saio inválido");
                let version = body[0];
                let flags = u32::from_be_bytes([0, body[1], body[2], body[3]]);
                let mut at = 4 + if flags & 1 != 0 { 8 } else { 0 };
                ensure!(body.len() >= at + 4, "saio truncado");
                let n = u32::from_be_bytes(body[at..at + 4].try_into()?) as usize;
                at += 4;
                let w = if version == 0 { 4 } else { 8 };
                ensure!(body.len() >= at + w * n, "saio truncado");
                for i in 0..n {
                    let p = at + w * i;
                    if w == 4 {
                        let v = i64::from(u32::from_be_bytes(body[p..p + 4].try_into()?)) + delta;
                        body[p..p + 4].copy_from_slice(&u32::try_from(v).context("saio fora da faixa")?.to_be_bytes());
                    } else {
                        let v = u64::from_be_bytes(body[p..p + 8].try_into()?).checked_add_signed(delta).context("saio fora da faixa")?;
                        body[p..p + 8].copy_from_slice(&v.to_be_bytes());
                    }
                }
            }
            _ => {}
        }
    }
    put_box(out, &b.kind, &body);
    Ok(())
}

fn data_atom(kind: &[u8; 4], type_code: u32, payload: &[u8], out: &mut Vec<u8>) {
    let mut data = Vec::with_capacity(payload.len() + 8);
    data.extend_from_slice(&type_code.to_be_bytes());
    data.extend_from_slice(&0u32.to_be_bytes()); // locale
    data.extend_from_slice(payload);
    let mut item = Vec::with_capacity(data.len() + 8);
    put_box(&mut item, b"data", &data);
    put_box(out, kind, &item);
}

/// `udta/meta(hdlr mdir + ilst)` com os metadados.
fn udta(tags: &TrackTags) -> Vec<u8> {
    let mut ilst = Vec::new();
    let text = |s: &str| s.chars().filter(|c| !c.is_control()).take(255).collect::<String>();
    for (kind, value) in [(b"\xA9nam", &tags.title), (b"\xA9ART", &tags.artist), (b"aART", &tags.artist), (b"\xA9alb", &tags.album)] {
        let v = text(value);
        if !v.is_empty() {
            data_atom(kind, 1, v.as_bytes(), &mut ilst);
        }
    }
    if let Some((n, total)) = tags.track {
        let mut p = vec![0, 0];
        p.extend_from_slice(&n.to_be_bytes());
        p.extend_from_slice(&total.to_be_bytes());
        p.extend_from_slice(&[0, 0]);
        data_atom(b"trkn", 0, &p, &mut ilst);
    }
    if let Some(c) = &tags.cover {
        data_atom(b"covr", 13, c, &mut ilst);
    }
    let mut hdlr = vec![0u8; 8]; // versão/flags + pre_defined
    hdlr.extend_from_slice(b"mdirappl");
    hdlr.extend_from_slice(&[0u8; 9]); // reservado (8) + nome vazio
    let mut meta = vec![0u8; 4]; // versão/flags (FullBox)
    put_box(&mut meta, b"hdlr", &hdlr);
    put_box(&mut meta, b"ilst", &ilst);
    let mut udta = Vec::new();
    put_box(&mut udta, b"meta", &meta);
    let mut out = Vec::new();
    put_box(&mut out, b"udta", &udta);
    out
}

/// Conteúdo novo do `moov`: os filhos copiados (deslocamentos + `delta`), sem o
/// `udta` antigo do próprio `moov`, e o `udta` novo no fim.
fn moov_body(src: &[u8], moov: BoxRef, delta: i64, extra: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(moov.end - moov.body + extra.len());
    for c in boxes(src, moov.body, moov.end)? {
        if &c.kind != b"udta" {
            rewrite(src, c, delta, &mut out, true)?;
        }
    }
    out.extend_from_slice(extra);
    Ok(out)
}

/// M4A com os metadados embutidos (o áudio é copiado sem mudança).
pub fn tag_mp4(src: &[u8], tags: &TrackTags) -> Result<Vec<u8>> {
    let top = boxes(src, 0, src.len())?;
    let moov = *top.iter().find(|b| &b.kind == b"moov").context("arquivo MP4 sem moov")?;
    ensure!(top.iter().any(|b| &b.kind == b"ftyp"), "arquivo MP4 sem ftyp");
    let extra = udta(tags);
    // v1.8.0: o tamanho novo do moov vem de uma 1ª cópia (sem corrigir nada), não de
    // uma previsão — antes, `udta` dentro de `trak` ou um contêiner interno com
    // cabeçalho de 64 bits faziam a previsão errar e o arquivo ia sem metadados. Os
    // deslocamentos têm largura fixa: a 2ª cópia (com a correção) tem o mesmo tamanho.
    let first = moov_body(src, moov, 0, &extra)?;
    let new_len = first.len() + 8;
    ensure!(u32::try_from(new_len).is_ok(), "moov grande demais");
    let delta = new_len as i64 - (moov.end - moov.start) as i64;
    // Dados depois do moov se deslocam junto; antes dele, ficam onde estão.
    let shift = |b: &BoxRef| if b.start > moov.start { delta } else { 0 };
    let data_after = top.iter().filter(|b| &b.kind == b"mdat" || &b.kind == b"moof").all(|b| b.start > moov.start);
    let data_before = top.iter().filter(|b| &b.kind == b"mdat" || &b.kind == b"moof").all(|b| b.start < moov.start);
    ensure!(data_after || data_before, "layout MP4 não suportado (dados antes e depois do moov)");
    let moov_delta = if data_after { delta } else { 0 };
    let moov_body = if moov_delta == 0 { first } else { moov_body(src, moov, moov_delta, &extra)? };
    ensure!(moov_body.len() + 8 == new_len, "tamanho do moov inconsistente");
    let mut out = Vec::with_capacity(src.len() + extra.len());
    for b in &top {
        match &b.kind {
            b"moov" => put_box(&mut out, b"moov", &moov_body),
            b"mfra" => {} // índice opcional com deslocamentos absolutos
            b"moof" => rewrite(src, *b, shift(b), &mut out, false)?,
            _ => out.extend_from_slice(&src[b.start..b.end]),
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------------
// Ogg Opus
// ---------------------------------------------------------------------------------

fn crc_table() -> &'static [u32; 256] {
    static T: std::sync::OnceLock<[u32; 256]> = std::sync::OnceLock::new();
    T.get_or_init(|| {
        let mut t = [0u32; 256];
        for (i, e) in t.iter_mut().enumerate() {
            let mut r = (i as u32) << 24;
            for _ in 0..8 {
                r = if r & 0x8000_0000 != 0 { (r << 1) ^ 0x04C1_1DB7 } else { r << 1 };
            }
            *e = r;
        }
        t
    })
}

/// CRC-32 das páginas Ogg (polinômio 0x04C11DB7, sem reflexão, início 0).
pub fn ogg_crc(data: &[u8]) -> u32 {
    let t = crc_table();
    data.iter().fold(0u32, |crc, &b| (crc << 8) ^ t[((crc >> 24) as u8 ^ b) as usize])
}

/// Amostras a 48 kHz de um pacote Opus (TOC, RFC 6716 §3.1). `None` = pacote inválido.
pub fn opus_packet_samples(p: &[u8]) -> Option<u64> {
    let toc = *p.first()?;
    let config = toc >> 3;
    // Duração do quadro em 1/400 s (2,5 ms) para não usar frações.
    let units: u64 = match config {
        0..=11 => [4, 8, 16, 24][(config % 4) as usize],
        12..=15 => [4, 8][(config % 2) as usize],
        _ => [1, 2, 4, 8][(config % 4) as usize],
    };
    let frames: u64 = match toc & 3 {
        0 => 1,
        1 | 2 => 2,
        _ => u64::from(*p.get(1)? & 0x3F),
    };
    let samples = frames * units * 120; // 2,5 ms = 120 amostras a 48 kHz
    (frames > 0 && samples <= 5760).then_some(samples)
}

struct OggWriter {
    out: Vec<u8>,
    serial: u32,
    seq: u32,
    segs: Vec<u8>,
    data: Vec<u8>,
    /// Granule da última página com pacote terminado nela (-1 = nenhum).
    granule: i64,
    /// A próxima página começa no meio de um pacote.
    continued: bool,
    first: bool,
}

impl OggWriter {
    fn new(serial: u32) -> Self {
        Self { out: Vec::new(), serial, seq: 0, segs: Vec::new(), data: Vec::new(), granule: -1, continued: false, first: true }
    }

    fn emit(&mut self, eos: bool, continued_next: bool) {
        let mut flags = 0u8;
        if self.continued {
            flags |= 1;
        }
        if self.first {
            flags |= 2;
        }
        if eos {
            flags |= 4;
        }
        let start = self.out.len();
        self.out.extend_from_slice(b"OggS");
        self.out.push(0);
        self.out.push(flags);
        self.out.extend_from_slice(&self.granule.to_le_bytes());
        self.out.extend_from_slice(&self.serial.to_le_bytes());
        self.out.extend_from_slice(&self.seq.to_le_bytes());
        self.out.extend_from_slice(&[0, 0, 0, 0]);
        self.out.push(self.segs.len() as u8);
        self.out.extend_from_slice(&self.segs);
        self.out.extend_from_slice(&self.data);
        let crc = ogg_crc(&self.out[start..]);
        self.out[start + 22..start + 26].copy_from_slice(&crc.to_le_bytes());
        self.seq += 1;
        self.first = false;
        self.continued = continued_next;
        self.segs.clear();
        self.data.clear();
        self.granule = -1;
    }

    /// Acrescenta um pacote terminando com `granule`; `alone` = o pacote fecha a página.
    fn packet(&mut self, p: &[u8], granule: i64, alone: bool) {
        if !self.segs.is_empty() && (alone || self.data.len() >= 4096) {
            self.emit(false, false);
        }
        let mut rest = p;
        loop {
            if self.segs.len() == 255 {
                self.emit(false, true);
            }
            let n = rest.len().min(255);
            self.segs.push(n as u8);
            self.data.extend_from_slice(&rest[..n]);
            rest = &rest[n..];
            if n < 255 {
                break;
            }
        }
        self.granule = granule;
        if alone {
            self.emit(false, false);
        }
    }

    fn finish(mut self) -> Vec<u8> {
        self.emit(true, false);
        self.out
    }
}

fn picture_block(jpg: &[u8]) -> Vec<u8> {
    let (w, h) = image::ImageReader::with_format(std::io::Cursor::new(jpg), image::ImageFormat::Jpeg).into_dimensions().unwrap_or((0, 0));
    let mut b = Vec::with_capacity(jpg.len() + 64);
    b.extend_from_slice(&3u32.to_be_bytes()); // capa (frente)
    b.extend_from_slice(&10u32.to_be_bytes());
    b.extend_from_slice(b"image/jpeg");
    b.extend_from_slice(&0u32.to_be_bytes()); // descrição vazia
    for v in [w, h, 24, 0] {
        b.extend_from_slice(&v.to_be_bytes());
    }
    b.extend_from_slice(&(jpg.len() as u32).to_be_bytes());
    b.extend_from_slice(jpg);
    b
}

/// Pacote `OpusTags` (RFC 7845 §5.2).
pub fn opus_tags(tags: &TrackTags) -> Vec<u8> {
    let vendor = format!("ytmusic-rs {}", env!("CARGO_PKG_VERSION"));
    let text = |s: &str| s.chars().filter(|c| !c.is_control()).take(255).collect::<String>();
    let mut comments: Vec<String> = Vec::new();
    for (k, v) in [("TITLE", &tags.title), ("ARTIST", &tags.artist), ("ALBUM", &tags.album)] {
        let v = text(v);
        if !v.is_empty() {
            comments.push(format!("{k}={v}"));
        }
    }
    if let Some((n, total)) = tags.track {
        comments.push(format!("TRACKNUMBER={n}"));
        comments.push(format!("TRACKTOTAL={total}"));
    }
    if let Some(c) = &tags.cover {
        comments.push(format!("METADATA_BLOCK_PICTURE={}", crate::util::b64::encode(&picture_block(c))));
    }
    let mut p = b"OpusTags".to_vec();
    p.extend_from_slice(&(vendor.len() as u32).to_le_bytes());
    p.extend_from_slice(vendor.as_bytes());
    p.extend_from_slice(&(comments.len() as u32).to_le_bytes());
    for c in &comments {
        p.extend_from_slice(&(c.len() as u32).to_le_bytes());
        p.extend_from_slice(c.as_bytes());
    }
    p
}

/// Ogg Opus a partir do `OpusHead` e dos pacotes de áudio na ordem.
pub fn ogg_opus(head: &[u8], packets: impl IntoIterator<Item = Vec<u8>>, tags: &TrackTags, serial: u32) -> Result<Vec<u8>> {
    ensure!(head.len() >= 19 && head.starts_with(b"OpusHead"), "OpusHead inválido");
    let mut w = OggWriter::new(serial);
    w.packet(head, 0, true);
    w.packet(&opus_tags(tags), 0, true);
    let mut granule: i64 = 0;
    let mut any = false;
    for p in packets {
        let Some(n) = opus_packet_samples(&p) else { continue };
        granule += n as i64;
        w.packet(&p, granule, false);
        any = true;
    }
    ensure!(any, "nenhum pacote Opus no arquivo");
    Ok(w.finish())
}

/// `OpusHead` padrão (quando o WebM não traz o CodecPrivate).
fn default_head(channels: u8) -> Vec<u8> {
    let mut h = b"OpusHead".to_vec();
    h.push(1);
    h.push(channels.clamp(1, 2));
    h.extend_from_slice(&312u16.to_le_bytes());
    h.extend_from_slice(&48_000u32.to_le_bytes());
    h.extend_from_slice(&0i16.to_le_bytes());
    h.push(0);
    h
}

/// WebM (Opus) → Ogg Opus com metadados.
pub fn webm_to_ogg_opus(src: Vec<u8>, tags: &TrackTags) -> Result<Vec<u8>> {
    use symphonia::core::codecs::CODEC_TYPE_OPUS;
    use symphonia::core::formats::{FormatOptions, FormatReader};
    use symphonia::core::io::MediaSourceStream;
    let mss = MediaSourceStream::new(Box::new(std::io::Cursor::new(src)), Default::default());
    let mut reader = symphonia::default::formats::MkvReader::try_new(mss, &FormatOptions::default()).context("WebM inválido")?;
    let track = reader.tracks().iter().find(|t| t.codec_params.codec == CODEC_TYPE_OPUS).context("o WebM não tem faixa Opus")?;
    let id = track.id;
    let head = match track.codec_params.extra_data.as_deref() {
        Some(h) if h.starts_with(b"OpusHead") => h.to_vec(),
        _ => default_head(track.codec_params.channels.map_or(2, |c| c.count() as u8)),
    };
    let mut packets = Vec::new();
    loop {
        match reader.next_packet() {
            Ok(p) if p.track_id() == id => packets.push(p.data.to_vec()),
            Ok(_) => {}
            Err(symphonia::core::errors::Error::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(e) => bail!("WebM: {e}"),
        }
    }
    let serial = (tags.title.len() as u32).wrapping_mul(0x9E37_79B9) ^ 0x7974_6D75;
    ogg_opus(&head, packets, tags, serial)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn bx(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut v = Vec::new();
        put_box(&mut v, kind, body);
        v
    }

    /// MP4 mínimo: ftyp + moov(trak/mdia/minf/stbl/stco → payload do mdat) + mdat.
    pub(crate) fn tiny_mp4(moov_first: bool, old_udta: bool) -> (Vec<u8>, &'static [u8]) {
        const PAYLOAD: &[u8] = b"AUDIO-PAYLOAD-123";
        let ftyp = bx(b"ftyp", b"M4A \0\0\0\0isomM4A ");
        let build_moov = |offset: u32| {
            let mut stco = vec![0, 0, 0, 0, 0, 0, 0, 1];
            stco.extend_from_slice(&offset.to_be_bytes());
            let stbl = bx(b"stbl", &bx(b"stco", &stco));
            let minf = bx(b"minf", &stbl);
            let mdia = bx(b"mdia", &minf);
            let trak = bx(b"trak", &mdia);
            let mut body = bx(b"mvhd", &[0u8; 20]);
            body.extend(trak);
            if old_udta {
                body.extend(bx(b"udta", b"lixo-antigo"));
            }
            bx(b"moov", &body)
        };
        let mdat = bx(b"mdat", PAYLOAD);
        let moov_len = build_moov(0).len();
        let mut out = ftyp.clone();
        if moov_first {
            let off = (ftyp.len() + moov_len + 8) as u32;
            out.extend(build_moov(off));
            out.extend(mdat);
        } else {
            let off = (ftyp.len() + 8) as u32;
            out.extend(mdat);
            out.extend(build_moov(off));
        }
        (out, PAYLOAD)
    }

    fn find_path<'a>(buf: &'a [u8], path: &[&[u8; 4]]) -> Option<&'a [u8]> {
        let (mut from, mut to) = (0, buf.len());
        let mut found = None;
        for (i, k) in path.iter().enumerate() {
            let b = boxes(buf, from, to).ok()?.into_iter().find(|b| &b.kind == *k)?;
            // `meta` é FullBox: os filhos começam 4 bytes depois.
            from = if &b.kind == b"meta" { b.body + 4 } else { b.body };
            to = b.end;
            if i == path.len() - 1 {
                found = Some(&buf[b.body..b.end]);
            }
        }
        found
    }

    fn stco_offset(buf: &[u8]) -> usize {
        let stco = find_path(buf, &[b"moov", b"trak", b"mdia", b"minf", b"stbl", b"stco"]).unwrap();
        u32::from_be_bytes(stco[8..12].try_into().unwrap()) as usize
    }

    fn tags() -> TrackTags {
        TrackTags {
            title: "Música Ç".into(),
            artist: "Artista".into(),
            album: "Álbum".into(),
            track: Some((3, 12)),
            cover: Some(vec![0xFF, 0xD8, 0xFF, 0xE0, 1, 2, 3]),
        }
    }

    /// Auditoria v1.7.1: 100 mil `trak` aninhados (800 KB) eram reescritos por
    /// recursão sem teto: estouro de pilha encerra o processo inteiro (não há
    /// `catch_unwind` para isso). Agora é um erro comum ("sem metadados" na exportação).
    #[test]
    fn v171_mp4_deep_nesting_is_an_error_not_a_stack_overflow() {
        const N: usize = 100_000;
        let mut src = bx(b"ftyp", b"M4A \0\0\0\0isomM4A ");
        src.extend_from_slice(&((8 + 8 * N) as u32).to_be_bytes());
        src.extend_from_slice(b"moov");
        for i in 0..N {
            src.extend_from_slice(&((8 * (N - i)) as u32).to_be_bytes());
            src.extend_from_slice(b"trak");
        }
        src.extend(bx(b"mdat", b"x"));
        let e = tag_mp4(&src, &tags()).expect_err("aninhamento absurdo recusado");
        assert!(format!("{e:#}").contains("aninhadas demais"), "{e:#}");
        // O arquivo real (5 níveis) continua sendo etiquetado.
        assert!(tag_mp4(&tiny_mp4(true, false).0, &tags()).is_ok());
    }

    /// Caixa com cabeçalho de 64 bits (`size` = 1 + `largesize`).
    fn bx64(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut v = 1u32.to_be_bytes().to_vec();
        v.extend_from_slice(kind);
        v.extend_from_slice(&((body.len() + 16) as u64).to_be_bytes());
        v.extend_from_slice(body);
        v
    }

    /// Leitor independente do `boxes` (para não conferir o resultado com o próprio
    /// parser): (caminho "moov/trak/…", início do conteúdo, fim) de cada caixa.
    fn walk(buf: &[u8], from: usize, to: usize, prefix: &str, out: &mut Vec<(String, usize, usize)>) {
        let mut p = from;
        while p + 8 <= to {
            let mut size = u32::from_be_bytes(buf[p..p + 4].try_into().unwrap()) as usize;
            let kind = String::from_utf8_lossy(&buf[p + 4..p + 8]).into_owned();
            let mut hdr = 8;
            if size == 1 {
                size = u64::from_be_bytes(buf[p + 8..p + 16].try_into().unwrap()) as usize;
                hdr = 16;
            }
            assert!(size >= hdr && p + size <= to, "caixa {kind} fora do pai em {p}");
            let path = if prefix.is_empty() { kind.clone() } else { format!("{prefix}/{kind}") };
            out.push((path.clone(), p + hdr, p + size));
            if ["moov", "trak", "mdia", "minf", "stbl", "udta", "moof", "traf"].contains(&kind.as_str()) {
                walk(buf, p + hdr, p + size, &path, out);
            }
            p += size;
        }
        assert_eq!(p, to, "sobras no fim de {prefix:?}");
    }

    fn body_of<'a>(buf: &'a [u8], path: &str) -> &'a [u8] {
        let mut all = Vec::new();
        walk(buf, 0, buf.len(), "", &mut all);
        let (_, s, e) = all.into_iter().find(|(p, _, _)| p == path).unwrap_or_else(|| panic!("sem {path}"));
        &buf[s..e]
    }

    /// v1.8.0 (hipótese 2.4, parcial): o tamanho novo do `moov` era **previsto**
    /// (filhos − `udta` do `moov` + novo). Com `udta` dentro do `trak` (que a cópia
    /// também tirava) ou um contêiner interno de 64 bits, a previsão errava e o
    /// arquivo ia "sem metadados" (nunca corrompido: o `ensure!` final pegava). Agora
    /// o tamanho vem da cópia, o `udta` da faixa fica, e `saio` do `stbl` (deslocamento
    /// absoluto) também é corrigido. Conferido com um leitor independente.
    #[test]
    fn v18_mp4_nested_udta_largesize_co64_and_saio_keep_offsets() {
        const AUDIO: &[u8] = b"AUDIO-DATA-0001";
        const AUX: &[u8] = b"AUX-SENC-0002";
        // (nome, trak com udta, trak de 64 bits, moov de 64 bits, co64, saio)
        let cases = [
            ("udta no trak", true, false, false, false, false),
            ("trak de 64 bits", false, true, false, false, false),
            ("moov de 64 bits", false, false, true, false, false),
            ("co64", false, false, false, true, false),
            ("saio no stbl", false, false, false, false, true),
            ("tudo junto", true, true, true, true, true),
        ];
        for (name, trak_udta, trak64, moov64, co64, saio) in cases {
            let build = |audio_at: u64, aux_at: u64| {
                let mut stbl = Vec::new();
                if co64 {
                    let mut b = vec![0, 0, 0, 0, 0, 0, 0, 1];
                    b.extend_from_slice(&audio_at.to_be_bytes());
                    stbl.extend(bx(b"co64", &b));
                } else {
                    let mut b = vec![0, 0, 0, 0, 0, 0, 0, 1];
                    b.extend_from_slice(&(audio_at as u32).to_be_bytes());
                    stbl.extend(bx(b"stco", &b));
                }
                if saio {
                    let mut b = vec![1, 0, 0, 0, 0, 0, 0, 1]; // versão 1 (64 bits), 1 entrada
                    b.extend_from_slice(&aux_at.to_be_bytes());
                    stbl.extend(bx(b"saio", &b));
                }
                let mdia = bx(b"mdia", &bx(b"minf", &bx(b"stbl", &stbl)));
                let mut trak = bx(b"tkhd", &[0u8; 16]);
                if trak_udta {
                    trak.extend(bx(b"udta", &bx(b"name", b"faixa-1")));
                }
                trak.extend(mdia);
                let trak = if trak64 { bx64(b"trak", &trak) } else { bx(b"trak", &trak) };
                let mut moov = bx(b"mvhd", &[0u8; 20]);
                moov.extend(trak);
                moov.extend(bx(b"udta", b"antigo"));
                if moov64 {
                    bx64(b"moov", &moov)
                } else {
                    bx(b"moov", &moov)
                }
            };
            let ftyp = bx(b"ftyp", b"M4A \0\0\0\0isomM4A ");
            let moov_len = build(0, 0).len();
            let mdat_body = [AUDIO, AUX].concat();
            let audio_at = (ftyp.len() + moov_len + 8) as u64;
            let src = [ftyp.clone(), build(audio_at, audio_at + AUDIO.len() as u64), bx(b"mdat", &mdat_body)].concat();
            let out = tag_mp4(&src, &tags()).unwrap_or_else(|e| panic!("{name}: {e:#}"));
            let mut all = Vec::new();
            walk(&out, 0, out.len(), "", &mut all); // estrutura inteira consistente
            let tbl = "moov/trak/mdia/minf/stbl";
            let off = if co64 {
                u64::from_be_bytes(body_of(&out, &format!("{tbl}/co64"))[8..16].try_into().unwrap()) as usize
            } else {
                u32::from_be_bytes(body_of(&out, &format!("{tbl}/stco"))[8..12].try_into().unwrap()) as usize
            };
            assert_eq!(&out[off..off + AUDIO.len()], AUDIO, "{name}: o áudio continua no deslocamento");
            if saio {
                let s = body_of(&out, &format!("{tbl}/saio"));
                let aux = u64::from_be_bytes(s[8..16].try_into().unwrap()) as usize;
                assert_eq!(&out[aux..aux + AUX.len()], AUX, "{name}: saio aponta para a informação auxiliar");
            }
            if trak_udta {
                assert_eq!(body_of(&out, "moov/trak/udta/name"), b"faixa-1", "{name}: udta da faixa preservado");
            }
            assert!(!all.iter().any(|(p, s, e)| p == "moov/udta" && &out[*s..*e] == b"antigo"), "{name}: udta antigo do moov saiu");
            assert_eq!(all.iter().filter(|(p, _, _)| p == "moov/udta").count(), 1, "{name}");
            assert_eq!(body_of(&out, "mdat"), &mdat_body[..], "{name}: mdat intacto");
        }
    }

    /// v1.8.0, conferência com leitor externo: etiqueta um M4A real (`YTM_M4A`, ex. um
    /// arquivo offline do app) e grava em `YTM_M4A_OUT`, para abrir no Explorer/Media
    /// Foundation (propriedades Título/Artista/Álbum/Duração) ou num player.
    /// `$env:YTM_M4A=...; $env:YTM_M4A_OUT=...; cargo test live_v18_tag_real_m4a -- --ignored --nocapture`
    #[test]
    #[ignore = "precisa de um M4A real em YTM_M4A"]
    fn live_v18_tag_real_m4a() {
        let src = std::fs::read(std::env::var("YTM_M4A").expect("YTM_M4A")).expect("ler o M4A");
        let tags = TrackTags { title: "Faixa de teste Ç".into(), artist: "Artista Teste".into(), album: "Álbum Teste".into(), track: Some((3, 12)), cover: None };
        let out = tag_mp4(&src, &tags).expect("etiquetar");
        println!("{} → {} bytes (+{})", src.len(), out.len(), out.len() - src.len());
        // O áudio continua decodificável do começo ao fim, com os mesmos quadros.
        let frames = |bytes: Vec<u8>| -> (u64, u64) {
            use symphonia::core::formats::FormatOptions;
            use symphonia::core::io::MediaSourceStream;
            use symphonia::core::meta::MetadataOptions;
            let mss = MediaSourceStream::new(Box::new(std::io::Cursor::new(bytes)), Default::default());
            let mut hint = symphonia::core::probe::Hint::new();
            hint.with_extension("m4a");
            let mut f = symphonia::default::get_probe().format(&hint, mss, &FormatOptions::default(), &MetadataOptions::default()).unwrap().format;
            let track = f.default_track().unwrap().clone();
            let mut dec = crate::audio::decoder::codecs().make(&track.codec_params, &Default::default()).unwrap();
            let (mut n, mut packets) = (0u64, 0u64);
            while let Ok(p) = f.next_packet() {
                n += dec.decode(&p).map(|b| b.frames() as u64).unwrap_or(0);
                packets += 1;
            }
            (packets, n)
        };
        let (a, b) = (frames(src.clone()), frames(out.clone()));
        println!("original: {} pacotes / {} quadros; etiquetado: {} / {}", a.0, a.1, b.0, b.1);
        assert_eq!(a, b, "mesmo áudio decodificado");
        std::fs::write(std::env::var("YTM_M4A_OUT").expect("YTM_M4A_OUT"), out).unwrap();
    }

    #[test]
    fn v17_mp4_tags_keep_audio_offsets() {
        for (moov_first, old_udta) in [(true, false), (true, true), (false, true), (false, false)] {
            let (src, payload) = tiny_mp4(moov_first, old_udta);
            assert_eq!(&src[stco_offset(&src)..stco_offset(&src) + payload.len()], payload, "fixture");
            let out = tag_mp4(&src, &tags()).unwrap();
            let off = stco_offset(&out);
            assert_eq!(&out[off..off + payload.len()], payload, "stco aponta para o mesmo áudio (moov_first={moov_first})");
            let nam = find_path(&out, &[b"moov", b"udta", b"meta", b"ilst", b"\xA9nam", b"data"]).unwrap();
            assert_eq!(&nam[8..], "Música Ç".as_bytes());
            assert_eq!(u32::from_be_bytes(nam[..4].try_into().unwrap()), 1, "UTF-8");
            let covr = find_path(&out, &[b"moov", b"udta", b"meta", b"ilst", b"covr", b"data"]).unwrap();
            assert_eq!(u32::from_be_bytes(covr[..4].try_into().unwrap()), 13, "JPEG");
            let trkn = find_path(&out, &[b"moov", b"udta", b"meta", b"ilst", b"trkn", b"data"]).unwrap();
            assert_eq!(&trkn[8..], &[0, 0, 0, 3, 0, 12, 0, 0]);
            let hdlr = find_path(&out, &[b"moov", b"udta", b"meta", b"hdlr"]).unwrap();
            assert_eq!(&hdlr[8..12], b"mdir");
            let udtas = boxes(&out, 0, out.len()).unwrap();
            let moov = udtas.iter().find(|b| &b.kind == b"moov").unwrap();
            assert_eq!(boxes(&out, moov.body, moov.end).unwrap().iter().filter(|b| &b.kind == b"udta").count(), 1, "udta antigo saiu");
            // Etiquetar de novo não acumula.
            let again = tag_mp4(&out, &tags()).unwrap();
            assert_eq!(again.len(), out.len());
        }
        assert!(tag_mp4(b"lixo", &tags()).is_err());
        assert!(tag_mp4(&bx(b"ftyp", b"x"), &tags()).is_err(), "sem moov");
        let mut bad = bx(b"ftyp", b"M4A ");
        bad.extend_from_slice(&[0, 0, 0, 200, b'm', b'o', b'o', b'v']);
        assert!(tag_mp4(&bad, &tags()).is_err(), "tamanho além do arquivo");
    }

    /// Lê as páginas Ogg conferindo CRC/sequência; devolve (flags, granule, pacotes completos).
    pub(crate) fn read_ogg(buf: &[u8]) -> Vec<(u8, i64, Vec<Vec<u8>>)> {
        let mut pages = Vec::new();
        let (mut pos, mut seq, mut partial) = (0usize, 0u32, Vec::new());
        while pos < buf.len() {
            assert_eq!(&buf[pos..pos + 4], b"OggS");
            let flags = buf[pos + 5];
            let granule = i64::from_le_bytes(buf[pos + 6..pos + 14].try_into().unwrap());
            assert_eq!(u32::from_le_bytes(buf[pos + 18..pos + 22].try_into().unwrap()), seq);
            let n = buf[pos + 26] as usize;
            let segs = &buf[pos + 27..pos + 27 + n];
            let len: usize = segs.iter().map(|&s| s as usize).sum();
            let end = pos + 27 + n + len;
            let mut page = buf[pos..end].to_vec();
            let crc = u32::from_le_bytes(page[22..26].try_into().unwrap());
            page[22..26].fill(0);
            assert_eq!(ogg_crc(&page), crc, "CRC da página {seq}");
            assert_eq!(flags & 1 != 0, !partial.is_empty(), "flag de continuação da página {seq}");
            let mut data = &buf[pos + 27 + n..end];
            let mut done = Vec::new();
            for &s in segs {
                partial.extend_from_slice(&data[..s as usize]);
                data = &data[s as usize..];
                if s < 255 {
                    done.push(std::mem::take(&mut partial));
                }
            }
            pages.push((flags, granule, done));
            pos = end;
            seq += 1;
        }
        pages
    }

    #[test]
    fn v17_ogg_opus_pages_crc_granule_and_tags() {
        assert_eq!(ogg_crc(b"123456789"), 0x89A1_897F, "CRC-32/MPEG-2 sem xor final = CRC do Ogg");
        // TOC: config 31 (CELT 20 ms), c=0 → 960; config 1 (SILK 20 ms) c=1 → 1920; c=3 com 3 quadros de 10 ms (config 16 = 2,5 ms → não, 18 = 10 ms) → 1440.
        assert_eq!(opus_packet_samples(&[0xF8]), Some(960));
        assert_eq!(opus_packet_samples(&[0x09, 0]), Some(1920));
        assert_eq!(opus_packet_samples(&[(18 << 3) | 3, 3]), Some(1440));
        assert_eq!(opus_packet_samples(&[]), None);
        assert_eq!(opus_packet_samples(&[0x03, 0]), None, "c=3 sem quadros");
        let head = default_head(2);
        let mut t = tags();
        t.cover = Some(vec![7u8; 70_000]); // capa grande: OpusTags atravessa páginas
        let packets: Vec<Vec<u8>> = (0..300).map(|i| [vec![0xF8], vec![i as u8; 120]].concat()).collect();
        let ogg = ogg_opus(&head, packets.clone(), &t, 42).unwrap();
        let pages = read_ogg(&ogg);
        assert_eq!(pages[0].0, 2, "BOS só na 1ª");
        assert_eq!(pages[0].2, vec![head.clone()]);
        assert_eq!(pages.last().unwrap().0 & 4, 4, "EOS na última");
        let all: Vec<Vec<u8>> = pages.iter().flat_map(|p| p.2.clone()).collect();
        assert_eq!(all.len(), 2 + 300);
        let tags_pkt = &all[1];
        assert!(tags_pkt.starts_with(b"OpusTags"));
        let s = String::from_utf8_lossy(tags_pkt);
        assert!(s.contains("TITLE=Música Ç") && s.contains("ARTIST=Artista") && s.contains("TRACKNUMBER=3") && s.contains("METADATA_BLOCK_PICTURE="));
        // O áudio começa numa página nova, depois das tags (RFC 7845 §3).
        let audio_start = pages.iter().position(|p| p.2.first().is_some_and(|x| x.first() == Some(&0xF8))).unwrap();
        assert!(pages[..audio_start].iter().all(|p| p.1 == 0 || p.1 == -1));
        assert_eq!(&all[2..], &packets[..]);
        assert_eq!(pages.last().unwrap().1, 300 * 960, "granule final = amostras a 48 kHz");
        let granules: Vec<i64> = pages[audio_start..].iter().map(|p| p.1).collect();
        assert!(granules.windows(2).all(|w| w[0] < w[1]), "granule crescente");
        assert!(ogg_opus(b"x", Vec::<Vec<u8>>::new(), &t, 1).is_err());
        assert!(ogg_opus(&head, Vec::<Vec<u8>>::new(), &t, 1).is_err(), "sem áudio");
    }

    #[test]
    fn v17_picture_block_layout() {
        let img = image::RgbImage::from_pixel(5, 3, image::Rgb([1, 2, 3]));
        let mut jpg = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(img).write_to(&mut jpg, image::ImageFormat::Jpeg).unwrap();
        let jpg = jpg.into_inner();
        let b = picture_block(&jpg);
        assert_eq!(&b[..4], &3u32.to_be_bytes());
        assert_eq!(&b[8..18], b"image/jpeg");
        assert_eq!(u32::from_be_bytes(b[22..26].try_into().unwrap()), 5, "largura");
        assert_eq!(u32::from_be_bytes(b[26..30].try_into().unwrap()), 3, "altura");
        assert_eq!(&b[42..], &jpg[..]);
    }
}
