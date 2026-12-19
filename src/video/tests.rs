//! Modo vídeo de ponta a ponta sem rede: um H.264 sintético (todo quadro é um IDR com
//! macroblocos I_PCM, cuja luminância é o número do quadro) num MP4 fragmentado com
//! `sidx`, decodificado pelo Media Foundation de verdade e mostrado pelo relógio falso
//! do áudio.
//!
//! `cargo test v210_video -- --nocapture`

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Instant;

use super::*;

// ---- H.264 mínimo ------------------------------------------------------------------

#[derive(Default)]
struct Bits {
    out: Vec<u8>,
    n: u8,
}

impl Bits {
    fn u(&mut self, v: u32, bits: u8) {
        for i in (0..bits).rev() {
            if self.n == 0 {
                self.out.push(0);
            }
            *self.out.last_mut().unwrap() |= ((v >> i & 1) as u8) << (7 - self.n);
            self.n = (self.n + 1) % 8;
        }
    }
    fn ue(&mut self, v: u32) {
        let len = 32 - (v + 1).leading_zeros() as u8;
        self.u(0, len - 1);
        self.u(v + 1, len);
    }
    fn align(&mut self) {
        self.n = 0;
    }
    /// NAL: cabeçalho + conteúdo com os bits finais e a prevenção de emulação (`03`).
    fn nal(mut self, head: u8) -> Vec<u8> {
        self.u(1, 1);
        self.align();
        let (mut v, mut zeros) = (vec![head], 0);
        for b in self.out {
            if zeros >= 2 && b <= 3 {
                v.push(3);
                zeros = 0;
            }
            zeros = if b == 0 { zeros + 1 } else { 0 };
            v.push(b);
        }
        v
    }
}

const W: u32 = 128;
const H: u32 = 96;

fn sps() -> Vec<u8> {
    let mut b = Bits::default();
    for (v, n) in [(66, 8), (0xC0, 8), (30, 8)] {
        b.u(v, n);
    }
    // id, log2_max_frame_num−4, tipo de POC 2 (exibição = decodificação), referências.
    for v in [0, 0, 2, 0] {
        b.ue(v);
    }
    b.u(0, 1);
    b.ue(W / 16 - 1);
    b.ue(H / 16 - 1);
    b.u(0b1100, 4); // só quadros, direct_8x8, sem corte, sem VUI
    b.nal(0x67)
}

fn pps() -> Vec<u8> {
    let mut b = Bits::default();
    b.ue(0);
    b.ue(0);
    b.u(0, 2);
    for _ in 0..3 {
        b.ue(0);
    }
    b.u(0, 3);
    for _ in 0..3 {
        b.ue(0);
    }
    b.u(0, 3);
    b.nal(0x68)
}

fn idr(y: u8, u: u8, v: u8, n: u32) -> Vec<u8> {
    let mut b = Bits::default();
    b.ue(0);
    b.ue(7);
    b.ue(0);
    b.u(0, 4);
    b.ue(n % 2);
    b.u(0, 2);
    b.ue(0);
    for _ in 0..(W / 16) * (H / 16) {
        b.ue(25); // I_PCM
        b.align();
        b.out.extend(std::iter::repeat_n(y, 256));
        b.out.extend(std::iter::repeat_n(u, 64));
        b.out.extend(std::iter::repeat_n(v, 64));
    }
    b.nal(0x65)
}

// ---- MP4 fragmentado ---------------------------------------------------------------

fn bx(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    [&(body.len() as u32 + 8).to_be_bytes()[..], kind, body].concat()
}

fn be(v: &[u32]) -> Vec<u8> {
    v.iter().flat_map(|x| x.to_be_bytes()).collect()
}

const FPS: u32 = 10;
const SEGMENT_SECS: u32 = 2;

/// Luminância do quadro `i` (2 níveis por quadro: distinguíveis depois da conversão).
fn luma(i: u32) -> u8 {
    (60 + i * 2) as u8
}

/// Vídeo de `secs` s com a cor `(u, v)`.
pub(super) fn movie(secs: u32, u: u8, v: u8) -> Vec<u8> {
    let (sps, pps) = (sps(), pps());
    let avcc = [&[1, 66, 0xC0, 30, 0xFF, 0xE1][..], &(sps.len() as u16).to_be_bytes(), &sps, &[1], &(pps.len() as u16).to_be_bytes(), &pps].concat();
    let mut entry = vec![0u8; 78];
    entry[24..26].copy_from_slice(&(W as u16).to_be_bytes());
    entry[26..28].copy_from_slice(&(H as u16).to_be_bytes());
    entry.extend(bx(b"avcC", &avcc));
    let stsd = bx(b"stsd", &[be(&[0, 1]), bx(b"avc1", &entry)].concat());
    let mdia = [
        bx(b"mdhd", &be(&[0, 0, 0, 1000, 0, 0])),
        bx(b"hdlr", &[be(&[0, 0]), b"vide".to_vec(), vec![0; 13]].concat()),
        bx(b"minf", &bx(b"stbl", &stsd)),
    ]
    .concat();
    // `elst`: a exibição começa 100 ms depois no tempo da mídia.
    let edts = bx(b"edts", &bx(b"elst", &be(&[0, 1, 0, 100, 0x10000])));
    let trak = bx(b"trak", &[edts, bx(b"mdia", &mdia)].concat());
    let trex = bx(b"mvex", &bx(b"trex", &be(&[0, 1, 1, 1000 / FPS, 0, 0])));
    let mut file = [bx(b"ftyp", b"dashiso6"), bx(b"moov", &[trak, trex].concat())].concat();

    let mut segments = Vec::new();
    for s in 0..secs / SEGMENT_SECS {
        let first = s * SEGMENT_SECS * FPS;
        let frames: Vec<Vec<u8>> = (first..first + SEGMENT_SECS * FPS)
            .map(|i| {
                let nal = idr(luma(i), u, v, i);
                [&(nal.len() as u32).to_be_bytes()[..], &nal].concat()
            })
            .collect();
        let moof = |offset: u32| {
            let mut trun = be(&[0x0000_0201, frames.len() as u32, offset]);
            trun.extend(be(&frames.iter().map(|f| f.len() as u32).collect::<Vec<_>>()));
            let traf = [bx(b"tfhd", &be(&[0x0002_0000, 1])), bx(b"tfdt", &be(&[0, 100 + first * 1000 / FPS])), bx(b"trun", &trun)].concat();
            bx(b"moof", &[bx(b"mfhd", &be(&[0, s + 1])), bx(b"traf", &traf)].concat())
        };
        let len = moof(0).len() as u32;
        segments.push([moof(len + 8), bx(b"mdat", &frames.concat())].concat());
    }
    let mut sidx = be(&[0, 1, 1000, 0, 0, segments.len() as u32]);
    for s in &segments {
        sidx.extend(be(&[s.len() as u32, SEGMENT_SECS * 1000, 0x9000_0000]));
    }
    file.extend(bx(b"sidx", &sidx));
    file.extend(segments.concat());
    file
}

fn init_of(file: &[u8]) -> Init {
    match fmp4::parse_init(file).unwrap() {
        InitProbe::Ready(i) => *i,
        InitProbe::NeedBytes(n) => panic!("faltou {n}"),
    }
}

// ---- mundo falso ---------------------------------------------------------------------

#[derive(Default)]
struct World {
    files: Vec<(String, Vec<u8>)>,
    /// (id, início, fim) de cada intervalo pedido.
    log: Mutex<Vec<(String, u64, u64)>>,
    resolved: AtomicU64,
    /// Próximos pedidos de bytes que falham.
    broken: AtomicU64,
    /// v2.1.1: a 1ª URL só entrega até este byte (0 = sem limite).
    limit: AtomicU64,
    current: Mutex<String>,
    pos: AtomicU64,
    slot: AtomicU64,
    playing: AtomicBool,
}

struct Fake(Arc<World>);

impl Source for Fake {
    fn formats(&self, id: &str, _fresh: bool) -> Boxed<Vec<Format>> {
        let n = self.0.resolved.fetch_add(1, Ordering::SeqCst);
        let known = self.0.files.iter().any(|(k, _)| k == id);
        let limited = self.0.limit.load(Ordering::SeqCst) > 0;
        let url = if limited { format!("https://video.teste/{id}?itag=134&clen=9&lmt=7&n={n}") } else { id.to_owned() };
        let f = Format { url, width: W, height: H, fps: FPS };
        Box::pin(async move { if known { Ok(vec![f]) } else { Err(NoVideo.into()) } })
    }
    fn range(&self, url: &str, start: u64, end: u64) -> Boxed<Vec<u8>> {
        self.0.log.lock().unwrap().push((url.to_owned(), start, end));
        let w = self.0.clone();
        let url = url.to_owned();
        Box::pin(async move {
            if w.broken.load(Ordering::SeqCst) > 0 {
                w.broken.fetch_sub(1, Ordering::SeqCst);
                bail!("HTTP 403");
            }
            let limit = w.limit.load(Ordering::SeqCst);
            if limit > 0 && url.ends_with("&n=0") && end > limit {
                bail!("o servidor de vídeo respondeu HTTP 403");
            }
            let f = &w.files.iter().find(|(k, _)| url.trim_start_matches("https://video.teste/").split('?').next() == Some(k.as_str())).unwrap().1;
            Ok(f[start as usize..(end as usize).min(f.len())].to_vec())
        })
    }
}

struct Stage {
    w: Arc<World>,
    v: Video,
    ctx: egui::Context,
    _rt: tokio::runtime::Runtime,
}

/// "a": 8 s cinza; "b": 8 s avermelhado; "c": faixa só de áudio.
fn stage(playing: bool, pos: u64) -> Stage {
    let w = Arc::new(World {
        files: vec![("a".into(), movie(8, 128, 128)), ("b".into(), movie(8, 110, 190))],
        current: Mutex::new("a".into()),
        playing: playing.into(),
        pos: pos.into(),
        slot: 1.into(),
        ..Default::default()
    });
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
    let c = w.clone();
    let clock: ClockFn = Arc::new(move |id| {
        (*c.current.lock().unwrap() == id).then(|| Clock {
            pos_ms: c.pos.load(Ordering::SeqCst),
            playing: c.playing.load(Ordering::SeqCst),
            speed: 1.0,
            slot: c.slot.load(Ordering::SeqCst),
        })
    });
    let v = Video::new(rt.handle().clone(), Arc::new(Fake(w.clone())), clock, Arc::new(|| {}));
    Stage { w, v, ctx: egui::Context::default(), _rt: rt }
}

/// O que o quadro mostra: (número do quadro, avermelhado?).
fn read(img: &ColorImage) -> (u32, bool) {
    let c = img.pixels[img.pixels.len() / 2 + 5].to_array();
    // Verde quase não muda com o croma do "b"; para o cinza, os três são iguais.
    let red = c[0] as i32 - c[2] as i32 > 40;
    let y = if red { (c[1] as f32 + 29.0) / 1.172 + 16.0 } else { c[1] as f32 / 1.172 + 16.0 };
    (((y - 60.0) / 2.0).round().max(0.0) as u32, red)
}

impl Stage {
    fn until(&self, what: &str, f: impl Fn(&Self) -> bool) {
        let t = Instant::now();
        while !f(self) {
            assert!(t.elapsed() < Duration::from_secs(8), "não aconteceu: {what} ({:?}, {:?})", self.v.phase(), self.v.stats());
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    /// Próximo quadro publicado.
    fn next(&self) -> (u32, bool) {
        let shared = &self.v.job.as_ref().expect("trabalho").shared;
        self.until("quadro", |_| shared.lock().frame.is_some());
        let img = shared.lock().frame.take().unwrap();
        assert_eq!(img.size, [W as usize, H as usize]);
        read(&img)
    }
    fn seek(&self, ms: u64) {
        self.w.pos.store(ms, Ordering::SeqCst);
    }
    fn requests(&self) -> usize {
        self.w.log.lock().unwrap().len()
    }
}

/// Vídeo de mentira para os testes do app inteiro: só os `ids` têm vídeo e o relógio é
/// `pos` (o motor de áudio dos testes fica parado).
pub(crate) struct Demo(Arc<World>);

impl Demo {
    pub(crate) fn new(ids: &[&str]) -> Self {
        let files = ids.iter().map(|id| (id.to_string(), movie(8, 128, 128))).collect();
        Self(Arc::new(World { files, playing: true.into(), slot: 1.into(), ..Default::default() }))
    }
    pub(crate) fn video(&self, rt: tokio::runtime::Handle) -> Video {
        let w = self.0.clone();
        let clock: ClockFn = Arc::new(move |_| Some(Clock { pos_ms: w.pos.load(Ordering::SeqCst), playing: true, speed: 1.0, slot: 1 }));
        Video::new(rt, Arc::new(Fake(self.0.clone())), clock, Arc::new(|| {}))
    }
    /// v2.1.4: o mesmo, com o motor de áudio parado (sessão restaurada).
    pub(crate) fn stopped(&self, rt: tokio::runtime::Handle) -> Video {
        Video::new(rt, Arc::new(Fake(self.0.clone())), Arc::new(|_| None), Arc::new(|| {}))
    }
    pub(crate) fn seek(&self, ms: u64) {
        self.0.pos.store(ms, Ordering::SeqCst);
    }
    /// (faixas resolvidas, intervalos baixados).
    pub(crate) fn traffic(&self) -> (u64, usize) {
        (self.0.resolved.load(Ordering::SeqCst), self.0.log.lock().unwrap().len())
    }
}

/// Faixas cujo decodificador com GPU falha ao abrir.
static NO_GPU: Mutex<Vec<String>> = Mutex::new(Vec::new());

pub(super) fn gpu_refuses(id: &str) -> bool {
    NO_GPU.lock().unwrap().iter().any(|x| x == id)
}

// ---- testes ----------------------------------------------------------------------------

#[test]
fn v210_fmp4_index_and_samples() {
    let file = movie(8, 128, 128);
    let init = init_of(&file);
    assert_eq!((init.width, init.height, init.timescale, init.nal_len, init.media_start), (W, H, 1000, 4, 100));
    assert_eq!(init.segments.len(), 4);
    assert_eq!((init.segments[1].start_ms, init.segments[1].end_ms, init.duration_ms()), (2000, 4000, 8000));
    let last = init.segments[3];
    assert_eq!(last.offset + last.size, file.len() as u64);
    assert_eq!([0, 1999, 2000, 7999, 99_999].map(|t| init.segment_at(t)), [0, 0, 1, 3, 3]);
    let seg = &file[init.segments[1].offset as usize..][..init.segments[1].size as usize];
    let s = init.samples(seg).unwrap();
    assert_eq!((s.len(), s[0].pts_ms, s[19].pts_ms), (20, 2000, 3900), "elst descontado");
    let mut out = Vec::new();
    assert!(init.annex_b(&seg[s[0].range.clone()], &mut out).unwrap(), "quadro-chave");
    assert!(out.starts_with(&[0, 0, 0, 1, 0x67]), "SPS/PPS na frente do IDR");
    // Começo incompleto: diz quanto falta.
    for n in [0, 7, 40, 200] {
        assert!(matches!(fmp4::parse_init(&file[..n]).unwrap(), InitProbe::NeedBytes(x) if x > n as u64), "{n}");
    }
}

/// Bytes trocados, cortados e tamanhos absurdos: erro ou resultado dentro dos limites,
/// nunca pânico nem leitura fora do segmento.
#[test]
fn v210_fmp4_hostile_files() {
    let file = movie(4, 128, 128);
    let init = init_of(&file);
    let head = init.segments[0].offset as usize;
    let seg = file[head..head + init.segments[0].size as usize].to_vec();
    let mut seed = 99u64;
    let mut rnd = move || {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (seed >> 33) as usize
    };
    let weird = [0u8, 1, 0x7f, 0x80, 0xff];
    for _ in 0..4_000 {
        let mut b = file[..head].to_vec();
        for _ in 0..1 + rnd() % 4 {
            let i = rnd() % b.len();
            b[i] = weird[rnd() % weird.len()];
        }
        b.truncate(head - rnd() % 32);
        if let Ok(InitProbe::Ready(i)) = fmp4::parse_init(&b) {
            let _ = (i.segment_at(rnd() as u64), i.duration_ms(), i.samples(&seg));
        }
        let mut s = seg.clone();
        for _ in 0..1 + rnd() % 4 {
            let i = rnd() % 200;
            s[i] = weird[rnd() % weird.len()];
        }
        if let Ok(list) = init.samples(&s) {
            assert!(list.iter().all(|x| x.range.end <= s.len() && x.range.start <= x.range.end));
            let mut out = Vec::new();
            for x in list {
                let _ = init.annex_b(&s[x.range], &mut out);
            }
        }
    }
    for b in [&[][..], &[0; 64], &[0xff; 64], b"\0\0\0\x01moov\xff\xff\xff\xff\xff\xff\xff\xff", b"<html>erro</html> proxy"] {
        assert!(!matches!(fmp4::parse_init(b), Ok(InitProbe::Ready(_))));
    }
}

/// Escolha do formato: teto pela menor dimensão, 30 fps antes de 60, e o menor quando
/// nada cabe.
#[test]
fn v210_video_format_choice() {
    let f = |w, h, fps| Format { url: format!("{w}x{h}@{fps}"), width: w, height: h, fps };
    let all = [f(640, 360, 30), f(854, 480, 30), f(1280, 720, 60), f(1280, 720, 30), f(1920, 1080, 60), f(1080, 1920, 30)];
    let p = |h| pick(&all, h).unwrap().url.clone();
    assert_eq!([p(480), p(720), p(1080)], ["854x480@30", "1280x720@30", "1080x1920@30"]);
    assert_eq!(p(240), "640x360@30", "nada cabe: o menor");
    assert_eq!(pick(&all[4..5], 1080).unwrap().fps, 60, "só há 60 fps");
    assert!(pick(&[], 720).is_none());
    use crate::models::VideoQuality as Q;
    assert_eq!([300, 700, 1300].map(|px| Q::Auto.max_height(px)), [480, 720, 1080]);
    assert_eq!(Q::P720.max_height(2000), 720);
}

/// Desligado: nenhum pedido, nenhuma thread, nenhuma textura.
#[test]
fn v210_video_off_costs_nothing() {
    let mut s = stage(true, 0);
    let before = s.ctx.tex_manager().read().num_allocated();
    for _ in 0..50 {
        s.v.show(None);
        assert!(s.v.texture(&s.ctx, "a").is_none());
    }
    assert_eq!((s.v.started(), s.requests(), s.w.resolved.load(Ordering::SeqCst)), (0, 0, 0));
    assert_eq!((s.v.phase(), s.v.stats()), (Phase::Off, Stats::default()));
    assert_eq!(s.ctx.tex_manager().read().num_allocated(), before);
}

/// O quadro segue o relógio do áudio, sempre na mesma textura e com poucas imagens.
#[test]
fn v210_video_follows_the_audio_clock_in_one_texture() {
    let mut s = stage(true, 0);
    let base = s.ctx.tex_manager().read().num_allocated();
    s.v.show(Some(("a", 480)));
    let mut id = None;
    // Para meio segundo antes do 3º segmento (4 s): com 2 quadros decodificados à frente,
    // parar em 3,8 s pedia ou não o segmento seguinte conforme a thread que chegasse antes.
    for ms in (0..3_500u64).step_by(100) {
        s.seek(ms + 20);
        let want = (ms / 100) as u32;
        let t = Instant::now();
        loop {
            let shared = s.v.job.as_ref().unwrap().shared.clone();
            let img = shared.lock().frame.clone();
            if let Some(img) = img {
                let (n, _) = read(&img);
                assert!(n <= want, "quadro {n} antes da hora ({want})");
                let (tex, size) = s.v.texture(&s.ctx, "a").expect("quadro na tela");
                assert_eq!(size, egui::vec2(W as f32, H as f32));
                assert_eq!(*id.get_or_insert(tex), tex, "a textura é sempre a mesma");
                // O pintor do egui consome as atualizações a cada quadro.
                drop(img);
                s.ctx.tex_manager().write().take_delta().clear();
                if n == want {
                    break;
                }
            }
            assert!(t.elapsed() < Duration::from_secs(8), "quadro {want} não chegou: {:?}", s.v.stats());
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    assert_eq!(s.ctx.tex_manager().read().num_allocated(), base + 1);
    assert_eq!(s.v.phase(), Phase::Playing);
    let st = s.v.stats();
    assert_eq!((st.seeks, st.shown), (0, 35), "{st:?}");
    assert!(st.segments <= 2 && s.requests() <= 4, "só os segmentos necessários (e o seguinte): {st:?}, {:?}", s.w.log.lock().unwrap());
}

/// Seek: quadros velhos são descartados e só o segmento de destino é baixado.
#[test]
fn v210_video_seek_drops_old_frames_and_skips_the_middle() {
    let mut s = stage(false, 300);
    s.v.show(Some(("a", 480)));
    assert_eq!(s.next().0, 3, "pausado: o quadro da posição");
    s.seek(6_500);
    assert_eq!(s.next().0, 65, "nada entre 3 e 65 aparece");
    let file = &s.w.files[0].1;
    let init = init_of(file);
    let skipped = init.segments[2];
    let log = s.w.log.lock().unwrap().clone();
    assert!(!log.iter().any(|r| r.1 == skipped.offset), "segmento 2 nunca foi pedido: {log:?} {:?}", init.segments);
    s.seek(1_000);
    assert_eq!(s.next().0, 10, "para trás também");
    s.seek(1_400);
    assert_eq!(s.next().0, 14, "dentro do mesmo segmento");
    assert!(s.v.stats().seeks >= 2);
}

/// Troca de faixa: o vídeo antigo some na hora e nunca aparece com a música nova; o
/// motor que troca antes do app (gapless) também não o mostra do começo.
#[test]
fn v210_video_never_shows_the_previous_song() {
    let mut s = stage(true, 7_500);
    s.v.show(Some(("a", 480)));
    assert_eq!(s.next(), (75, false));
    assert!(s.v.texture(&s.ctx, "b").is_none(), "outra faixa atual: capa");
    // Gapless: o slot muda e a posição volta a 0 enquanto o app ainda aponta para "a".
    s.seek(0);
    s.w.slot.store(2, Ordering::SeqCst);
    let shared = s.v.job.as_ref().unwrap().shared.clone();
    shared.lock().frame = None;
    std::thread::sleep(Duration::from_millis(180));
    assert!(shared.lock().frame.as_ref().is_none_or(|f| read(f).0 >= 75), "nada do começo do vídeo antigo");
    // O app fica sabendo.
    *s.w.current.lock().unwrap() = "b".into();
    s.v.show(Some(("b", 480)));
    assert!(shared.lock().cancel && shared.lock().frame.is_none(), "trabalho antigo encerrado");
    assert_eq!(s.next(), (0, true), "só o vídeo da faixa nova");
    // Repetir a mesma faixa (slot novo, mesmo id): volta do começo.
    s.seek(5_000);
    while s.next().0 < 50 {}
    s.w.slot.store(3, Ordering::SeqCst);
    s.seek(0);
    while s.next().0 != 0 {}
    s.v.show(None);
    assert_eq!(s.v.phase(), Phase::Off);
}

/// Bandeja/minimizado: para de baixar e decodificar, solta a textura e volta na posição
/// em que o áudio está.
#[test]
fn v210_video_hidden_stops_and_resumes_in_sync() {
    let mut s = stage(true, 500);
    s.v.show(Some(("a", 480)));
    assert_eq!(s.next().0, 5);
    s.seek(600);
    while s.v.texture(&s.ctx, "a").is_none() {
        std::thread::sleep(Duration::from_millis(5));
    }
    let one = s.ctx.tex_manager().read().num_allocated();
    s.v.hide();
    assert_eq!(s.ctx.tex_manager().read().num_allocated(), one - 1, "textura devolvida");
    std::thread::sleep(Duration::from_millis(60));
    let (shown, asked) = (s.v.stats().shown, s.requests());
    for ms in (700..4_700).step_by(400) {
        s.seek(ms);
        std::thread::sleep(Duration::from_millis(15));
    }
    assert_eq!((s.v.stats().shown, s.requests()), (shown, asked), "oculto: nenhum quadro, nenhum pedido");
    assert!(s.v.job.as_ref().unwrap().shared.lock().frame.is_none());
    s.v.show(Some(("a", 480)));
    assert_eq!(s.next().0, 43, "retoma na posição do áudio");
    // Bandeja: quando a chamada volta, a thread já soltou tudo e dorme.
    s.v.hide_and_wait(Duration::from_secs(5));
    assert!(s.v.job.as_ref().unwrap().shared.lock().asleep);
    s.v.show(Some(("a", 480)));
    assert_eq!(s.next().0, 43);
    // Esconder e voltar num piscar, com o áudio pausado: o quadro é reposto.
    s.v.hide();
    s.v.show(Some(("a", 480)));
    assert_eq!(s.next().0, 43, "sem tela preta ao reabrir pausado");
    assert_eq!((s.v.started(), s.w.resolved.load(Ordering::SeqCst)), (1, 1), "mesmo trabalho, sem resolver de novo");
}

/// Faixa sem vídeo: capa, sem insistir. Falha passageira: tenta de novo sozinho.
#[test]
fn v210_video_fallback_and_recovery() {
    let mut s = stage(true, 0);
    *s.w.current.lock().unwrap() = "c".into();
    s.v.show(Some(("c", 480)));
    s.until("indisponível", |s| matches!(s.v.phase(), Phase::Unavailable(_)));
    for _ in 0..20 {
        s.v.show(Some(("c", 480)));
        assert!(s.v.texture(&s.ctx, "c").is_none());
    }
    assert_eq!((s.w.resolved.load(Ordering::SeqCst), s.v.started(), s.requests()), (1, 1, 0));
    // 403 no meio (URL vencida): resolve de novo e segue.
    *s.w.current.lock().unwrap() = "a".into();
    s.w.broken.store(1, Ordering::SeqCst);
    s.v.show(Some(("a", 480)));
    assert_eq!(s.next().0, 0);
    assert_eq!(s.w.resolved.load(Ordering::SeqCst), 3);
}

/// v2.1.1: só o vídeo cai (rede ou recusa do googlevideo). A capa volta, o áudio segue
/// sem saber e, quando o servidor volta a responder, o vídeo reaparece na mesma faixa e
/// no ponto do áudio — na v2.1.0 ficava "indisponível" até a próxima música.
#[test]
fn v211_video_only_failure_recovers_in_the_same_track() {
    let mut s = stage(true, 0);
    s.w.broken.store(u64::MAX / 2, Ordering::SeqCst);
    s.v.show(Some(("a", 480)));
    s.until("capa no lugar", |s| matches!(s.v.phase(), Phase::Unavailable(_)));
    assert!(s.v.texture(&s.ctx, "a").is_none());
    // Fora da tela não insiste.
    s.v.hide();
    std::thread::sleep(Duration::from_millis(60));
    let idle = s.w.resolved.load(Ordering::SeqCst);
    std::thread::sleep(Duration::from_millis(900));
    assert!(s.w.resolved.load(Ordering::SeqCst) <= idle + 1, "escondido: nenhuma tentativa nova");
    s.w.broken.store(0, Ordering::SeqCst);
    s.w.pos.store(3_000, Ordering::SeqCst);
    s.v.show(Some(("a", 480)));
    s.until("voltou sozinho", |s| s.v.phase() == Phase::Playing);
    assert_eq!(s.v.started(), 1, "a mesma thread");
}

/// v2.1.1 (sincronia A/V): relógio do áudio correndo em tempo real, com rajadas de seek,
/// pausa, velocidade de 0,5× a 2×, esconder/mostrar (bandeja) e faixa recarregada no mesmo
/// vídeo. Todo quadro publicado é o do instante do som: nunca adiantado e atrasado no
/// máximo a duração dele mais a folga do agendador.
#[test]
fn v211_video_stays_in_sync_through_a_storm() {
    struct Audio {
        base: f64,
        at: Instant,
        speed: f64,
        playing: bool,
        slot: u64,
    }
    impl Audio {
        fn pos(&self) -> f64 {
            self.base + if self.playing { self.at.elapsed().as_secs_f64() * 1000.0 * self.speed } else { 0.0 }
        }
        fn set(&mut self, f: impl FnOnce(&mut Self)) {
            (self.base, self.at) = (self.pos(), Instant::now());
            f(self);
        }
    }
    let audio = Arc::new(Mutex::new(Audio { base: 0.0, at: Instant::now(), speed: 1.0, playing: true, slot: 1 }));
    let w = Arc::new(World { files: vec![("a".into(), movie(9, 128, 128))], ..Default::default() });
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
    let a = audio.clone();
    let clock: ClockFn = Arc::new(move |_| {
        let a = a.lock().unwrap();
        Some(Clock { pos_ms: a.pos().max(0.0) as u64, playing: a.playing, speed: a.speed as f32, slot: a.slot })
    });
    let mut v = Video::new(rt.handle().clone(), Arc::new(Fake(w.clone())), clock, Arc::new(|| {}));
    let mut seed = 7u64;
    let mut rnd = move |n: u64| {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (seed >> 33) % n
    };
    v.show(Some(("a", 480)));
    let mut lags: Vec<f64> = Vec::new();
    for round in 0..14 {
        // 1 a 3 comandos seguidos, sem esperar o anterior assentar.
        for _ in 0..=rnd(3) {
            let op = rnd(6);
            let (x, speeds) = (rnd(6_500) as f64, [0.5, 1.0, 1.25, 2.0]);
            let mut a = audio.lock().unwrap();
            match op {
                0..=2 => a.set(|a| a.base = x),
                3 => a.set(|a| a.playing = !a.playing),
                4 => a.set(|a| a.speed = speeds[x as usize % 4]),
                _ => {
                    a.set(|a| a.slot += 1);
                    drop(a);
                    v.hide();
                    v.show(Some(("a", 480)));
                }
            }
        }
        audio.lock().unwrap().set(|a| {
            a.playing = true;
            // O número do quadro é o brilho dele (8 bits): só os 9 primeiros segundos.
            if a.base > 6_500.0 {
                a.base = 500.0;
            }
        });
        // Assenta (a troca de faixa do motor espera 300 ms de propósito) e mede.
        let shared = v.job.as_ref().unwrap().shared.clone();
        let t = Instant::now();
        while t.elapsed() < Duration::from_millis(700) {
            if let Some(img) = shared.lock().frame.take() {
                let pos = audio.lock().unwrap().pos();
                if t.elapsed() > Duration::from_millis(450) {
                    lags.push(pos - read(&img).0 as f64 * 100.0);
                }
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(v.phase(), Phase::Playing, "rodada {round}: {:?}", v.stats());
    }
    lags.sort_by(f64::total_cmp);
    let (min, med, max) = (lags[0], lags[lags.len() / 2], lags[lags.len() - 1]);
    println!("{} quadros medidos; som − imagem: {min:.0} a {max:.0} ms (mediana {med:.0}); {:?}", lags.len(), v.stats());
    assert!(lags.len() > 20, "{}", lags.len());
    assert!(min >= -5.0, "imagem adiantada: {min}");
    assert!(max < 350.0 && med < 60.0, "imagem atrasada: mediana {med}, máximo {max}");
}

/// v2.1.1: H.264 corrompido no decodificador do Windows (cabeçalhos e quadros com bytes
/// trocados, cortados e inventados): erro ou quadro, nunca queda nem quadro além do teto.
#[test]
fn v211_hostile_h264_never_breaks_the_decoder() {
    let file = movie(2, 128, 128);
    let init = init_of(&file);
    let seg = init.segments[0];
    let bytes = &file[seg.offset as usize..(seg.offset + seg.size) as usize];
    let samples = init.samples(bytes).unwrap();
    let mut seed = 3u64;
    let mut rnd = move |n: usize| {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (seed >> 33) as usize % n.max(1)
    };
    let t = Instant::now();
    let (mut ok, mut refused) = (0, 0);
    for round in 0..60 {
        let mut d = mf::Decoder::new(W, H, false).expect("decodificador");
        let mut annex = Vec::new();
        for s in samples.iter().take(6) {
            init.annex_b(&bytes[s.range.clone()], &mut annex).unwrap();
            let mut bad = annex.clone();
            match round % 4 {
                // SPS/PPS (dimensões, perfis, referências).
                0 => (0..3).for_each(|_| {
                    let i = 4 + rnd(24);
                    bad[i] = rnd(256) as u8;
                }),
                1 => (0..20).for_each(|_| {
                    let i = rnd(bad.len());
                    bad[i] ^= 1 << rnd(8);
                }),
                2 => bad.truncate(1 + rnd(annex.len())),
                _ => bad = (0..2000).map(|i| if i % 97 < 4 { [0, 0, 0, 1][i % 97] } else { rnd(256) as u8 }).collect(),
            }
            let r = d.decode(&bad, s.pts_ms, &mut |_, f| {
                let (w, h) = f.size();
                assert!(w * h <= fmp4::MAX_PIXELS as usize);
                let mut img = vec![Color32::BLACK; w * h];
                f.to_rgba(&mut img);
            });
            if r.is_ok() { ok += 1 } else { refused += 1 }
        }
    }
    println!("{ok} aceitos, {refused} recusados em {:?}", t.elapsed());
    // Depois de tudo, um fluxo bom decodifica normalmente.
    let mut d = mf::Decoder::new(W, H, false).unwrap();
    let (mut annex, mut shown) = (Vec::new(), 0);
    for s in &samples {
        init.annex_b(&bytes[s.range.clone()], &mut annex).unwrap();
        d.decode(&annex, s.pts_ms, &mut |_, _| shown += 1).unwrap();
    }
    assert!(shown > 0);
}

/// v2.1.1: cabeçalho com quadro absurdo é recusado antes de qualquer alocação.
#[test]
fn v211_huge_frames_are_refused() {
    let good = movie(2, 128, 128);
    let at = good.windows(4).position(|w| w == b"avc1").unwrap() + 4 + 24;
    for (w, h, ok) in [(1920u16, 1080u16, true), (4096, 2304, true), (8192, 8192, false), (8192, 1200, false), (0, 0, false), (u16::MAX, 16, false)] {
        let mut f = good.clone();
        f[at..at + 2].copy_from_slice(&w.to_be_bytes());
        f[at + 2..at + 4].copy_from_slice(&h.to_be_bytes());
        assert_eq!(matches!(fmp4::parse_init(&f), Ok(InitProbe::Ready(_))), ok, "{w}×{h}");
    }
}

/// v2.1.1: com o vídeo permitido, a execução do yt-dlp para o áudio já traz os formatos de
/// vídeo: abrir o vídeo não executa nada. Desligado, nada é guardado.
#[test]
fn v211_audio_run_also_brings_the_video_formats() {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let store = Arc::new(crate::cache::store::Store::in_memory(1).unwrap());
    let r = crate::audio::resolver::Resolver::with_tools(store, Default::default());
    let host = "https://rr1---sn-x.googlevideo.com/videoplayback?expire=99999999999";
    let json = format!(
        r#"[{{"url":"{host}&itag=251","width":null,"height":null,"fps":null,"vcodec":"none","acodec":"opus","protocol":"https","ext":"webm"}},{{"url":"{host}&itag=136","width":1280,"height":720,"fps":25,"vcodec":"avc1.4d401f","acodec":"none","protocol":"https","ext":"mp4"}}]"#
    );
    let out = format!("{host}&itag=251
webm
212
{json}
");
    let audio = r.take_stdout_for_test("aaaaaaaaaaa", &out).expect("áudio");
    assert!(audio.url.ends_with("itag=251") && audio.ext == "webm" && audio.duration == Some(Duration::from_secs(212)));
    let v = rt.block_on(r.resolve_video("aaaaaaaaaaa", None, false)).expect("já conhecidos");
    assert_eq!((v.len(), v[0].height, r.runs()), (1, 720, 0), "nenhuma execução do yt-dlp");
    // Sem a 4ª linha (modo vídeo desligado), o áudio é o mesmo de sempre.
    assert!(r.take_stdout_for_test("bbbbbbbbbbb", &format!("{host}
webm
NA
")).is_ok());
    r.set_want_video(false);
    assert!(rt.block_on(r.resolve_video("aaaaaaaaaaa", None, false)).is_err(), "desligou: esquece (aqui sem yt-dlp)");
}

/// Clique → 1º quadro com o áudio já resolvido (o caso do app: a música toca e o vídeo
/// é ligado), com e sem os formatos colhidos: `cargo test --release live_v211_video_start
/// -- --ignored --nocapture`
#[test]
#[ignore = "rede e yt-dlp"]
fn live_v211_video_start() {
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    for harvest in [false, true] {
        let mut times = Vec::new();
        for id in ["fJ9rUzIMcZQ", "dQw4w9WgXcQ", "kJQP7kiw5Fk"] {
            let store = Arc::new(crate::cache::store::Store::in_memory(1).unwrap());
            let resolver = Arc::new(crate::audio::resolver::Resolver::new(store));
            resolver.set_want_video(harvest);
            let api = Arc::new(crate::api::innertube::InnerTube::new(crate::api::build_http_client().unwrap(), "pt", "BR"));
            rt.block_on(resolver.resolve(id, crate::models::AudioQuality::Medium, None)).expect("áudio");
            let clock: ClockFn = Arc::new(move |_| Some(Clock { pos_ms: 30_000, playing: true, speed: 1.0, slot: 1 }));
            let mut v = Video::new(rt.handle().clone(), Arc::new(Online { resolver: resolver.clone(), api }), clock, Arc::new(|| {}));
            let t = Instant::now();
            v.show(Some((id, 720)));
            while v.phase() != Phase::Playing {
                assert!(t.elapsed() < Duration::from_secs(40), "{:?}", v.phase());
                std::thread::sleep(Duration::from_millis(2));
            }
            times.push(t.elapsed().as_millis());
            println!("  {id}: {} ms, yt-dlp {}×", times[times.len() - 1], resolver.runs());
            assert_eq!(resolver.runs(), if harvest { 1 } else { 2 });
        }
        times.sort_unstable();
        println!("{}: mediana {} ms", if harvest { "formatos junto do áudio" } else { "execução própria (v2.1.0)" }, times[1]);
    }
}

/// v2.1.2: a GPU que recusa já na criação do decodificador (não no meio do vídeo) também
/// leva ao software, na mesma faixa e sem aviso. Antes era falha permanente.
#[test]
fn v212_gpu_that_refuses_to_open_falls_back_to_software() {
    let w = Arc::new(World { files: vec![("sem-gpu".into(), movie(4, 128, 128))], current: Mutex::new("sem-gpu".into()), playing: true.into(), slot: 1.into(), ..Default::default() });
    NO_GPU.lock().unwrap().push("sem-gpu".into());
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
    let clock: ClockFn = Arc::new(|_| Some(Clock { pos_ms: 1_000, playing: true, speed: 1.0, slot: 1 }));
    let mut v = Video::new(rt.handle().clone(), Arc::new(Fake(w.clone())), clock, Arc::new(|| {}));
    v.show(Some(("sem-gpu", 480)));
    let t = Instant::now();
    while v.phase() != Phase::Playing {
        assert!(!matches!(v.phase(), Phase::Unavailable(_)), "{:?}", v.phase());
        assert!(t.elapsed() < Duration::from_secs(8), "{:?}", v.phase());
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(!v.stats().hardware && v.stats().shown > 0);
    assert_eq!(w.resolved.load(Ordering::SeqCst), 1, "sem recomeçar a faixa");
}

/// Vídeo real do YouTube (rede + yt-dlp): `cargo test live_video -- --ignored --nocapture`
#[test]
#[ignore]
fn live_video_from_youtube() {
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let store = Arc::new(crate::cache::store::Store::in_memory(1).unwrap());
    let resolver = Arc::new(crate::audio::resolver::Resolver::new(store));
    let api = Arc::new(crate::api::innertube::InnerTube::new(crate::api::build_http_client().unwrap(), "pt", "BR"));
    let pos = Arc::new(AtomicU64::new(60_000));
    let c = pos.clone();
    let clock: ClockFn = Arc::new(move |_| Some(Clock { pos_ms: c.load(Ordering::SeqCst), playing: true, speed: 1.0, slot: 1 }));
    let mut v = Video::new(rt.handle().clone(), Arc::new(Online { resolver: resolver.clone(), api }), clock, Arc::new(|| {}));
    for max in [480, 720, 1080] {
        let t = Instant::now();
        v.show(Some(("fJ9rUzIMcZQ", max)));
        let shared = v.job.as_ref().unwrap().shared.clone();
        shared.lock().frame = None;
        let img = loop {
            v.show(Some(("fJ9rUzIMcZQ", max)));
            if let Some(i) = shared.lock().frame.take().filter(|i| i.size[1] == max as usize) {
                break i;
            }
            assert!(t.elapsed() < Duration::from_secs(40) && !matches!(v.phase(), Phase::Unavailable(_)), "{:?}", v.phase());
            std::thread::sleep(Duration::from_millis(10));
        };
        println!("{max}p: 1º quadro {:?} em {:?}; {:?}", img.size, t.elapsed(), v.stats());
        pos.fetch_add(20_000, Ordering::SeqCst);
    }
    let t = Instant::now();
    let before = v.stats().shown;
    while t.elapsed() < Duration::from_secs(6) {
        pos.fetch_add(10, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(10));
    }
    let st = v.stats();
    println!("tocando: {} quadros em {:?}; {st:?}; yt-dlp {}×", st.shown - before, t.elapsed(), resolver.runs());
    assert!(st.shown - before > 100);
    assert_eq!(resolver.runs(), 1, "uma execução para todas as qualidades");
}

/// Abrir e fechar o decodificador muitas vezes não acumula memória do app (o que sobra é
/// cache do driver de vídeo): `cargo test --release live_video_churn -- --ignored --nocapture`
#[test]
#[ignore]
fn live_video_churn() {
    let file = movie(4, 128, 128);
    let init = init_of(&file);
    let seg = init.segments[0];
    let bytes = &file[seg.offset as usize..(seg.offset + seg.size) as usize];
    let samples = init.samples(bytes).unwrap();
    let private = || crate::util::sysinfo::process_memory().private as f64 / 1048576.0;
    for hardware in [false, true] {
        let mut marks = Vec::new();
        for round in 0..=60 {
            let mut d = mf::Decoder::new(W, H, hardware).expect("decodificador");
            let (mut annex, mut shown, mut img) = (Vec::new(), 0, vec![Color32::BLACK; (W * H) as usize]);
            for s in &samples {
                init.annex_b(&bytes[s.range.clone()], &mut annex).unwrap();
                d.decode(&annex, s.pts_ms, &mut |_, f| shown += f.to_rgba(&mut img) as u32).unwrap();
            }
            assert!(shown > 0);
            if round % 10 == 0 {
                marks.push(private());
            }
        }
        println!("{}: privado a cada 10 aberturas: {:.1?} MB", if hardware { "GPU" } else { "software" }, marks);
    }
}

/// v2.1.1: a URL só entrega o começo do arquivo (1 em 5 no YouTube real). A imagem segue
/// quadro a quadro por outra URL, sem recomeçar, sem voltar à capa e sem seek.
#[test]
fn v211_video_limited_url_is_replaced_without_a_pause() {
    let mut s = stage(true, 0);
    let init = init_of(&s.w.files[0].1);
    s.w.limit.store(init.segments[1].offset + 10, Ordering::SeqCst);
    s.v.show(Some(("a", 480)));
    for ms in (0..5_500u64).step_by(100) {
        s.seek(ms + 20);
        let want = (ms / 100) as u32;
        s.until("quadro na hora", |s| {
            let img = s.v.job.as_ref().unwrap().shared.lock().frame.take();
            img.is_some_and(|i| read(&i).0 == want)
        });
        assert!(!matches!(s.v.phase(), Phase::Unavailable(_)));
    }
    let log = s.w.log.lock().unwrap().clone();
    assert_eq!(s.w.resolved.load(Ordering::SeqCst), 2, "uma busca a mais: {log:?}");
    assert_eq!(s.v.stats().seeks, 0, "nada recomeçou");
    let heads = s.w.log.lock().unwrap().iter().filter(|l| l.1 == 0).count();
    assert_eq!(heads, 1, "o cabeçalho não é baixado de novo");
}
