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
    current: Mutex<String>,
    pos: AtomicU64,
    slot: AtomicU64,
    playing: AtomicBool,
}

struct Fake(Arc<World>);

impl Source for Fake {
    fn formats(&self, id: &str, _fresh: bool) -> Boxed<Vec<Format>> {
        self.0.resolved.fetch_add(1, Ordering::SeqCst);
        let known = self.0.files.iter().any(|(k, _)| k == id);
        let f = Format { url: id.to_owned(), width: W, height: H, fps: FPS };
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
            let f = &w.files.iter().find(|(k, _)| *k == url).unwrap().1;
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
    pub(crate) fn seek(&self, ms: u64) {
        self.0.pos.store(ms, Ordering::SeqCst);
    }
    /// (faixas resolvidas, intervalos baixados).
    pub(crate) fn traffic(&self) -> (u64, usize) {
        (self.0.resolved.load(Ordering::SeqCst), self.0.log.lock().unwrap().len())
    }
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
    for ms in (0..3_900u64).step_by(100) {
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
    assert_eq!((st.seeks, st.shown), (0, 39), "{st:?}");
    assert!(st.segments <= 2 && s.requests() <= 4, "só os segmentos necessários (e o seguinte)");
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
