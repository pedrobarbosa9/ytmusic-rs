//! Protótipo isolado da v2.0 (não faz parte do app), três decodificadores nos mesmos
//! arquivos:
//! - `05`  = **symphonia 0.5.5** + libopus (`symphonia-adapter-libopus` 0.2.9) — v1.8;
//! - `06`  = **symphonia 0.6.1** + libopus (adaptador 0.3.0) — o que a 2.0 usa;
//! - `06r` = **symphonia 0.6.1** + Opus 100% Rust (`symphonia-opus` 0.1.3) — avaliado.
//!
//! - `compare <arquivo>...` — decodifica com os três e mostra quadros, taxa, canais,
//!   tempo (melhor de 3) e a diferença amostra a amostra contra o `05` (máx. e SNR).
//! - `fuzz <arquivo> <n>` — `n` mutações determinísticas (bytes trocados no
//!   cabeçalho/corpo, campos de tamanho de 32 bits, truncamento) decodificadas por
//!   cada um, num processo filho por bloco (aborto não derruba a contagem). Um
//!   alocador com teto (256 MB por alocação, 1 GB no total) transforma o pedido de
//!   memória gigante de um arquivo hostil em aborto contado — e protege a máquina.
//!   Cada aborto é refeito sozinho e classificado pela saída de erro do filho
//!   (`memória` = alocação recusada pelo teto, `pilha` = estouro de pilha, `outro`).
//!
//! `cargo run --release -- compare a.m4a b.webm` (com `CARGO_TARGET_DIR` fora daqui).

use std::alloc::{GlobalAlloc, Layout, System};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

/// Teto de memória do protótipo (o app não tem: é isto que o CVE explora).
struct Capped;
static LIVE: AtomicUsize = AtomicUsize::new(0);
const MAX_ONE: usize = 256 << 20;
const MAX_TOTAL: usize = 1 << 30;

unsafe impl GlobalAlloc for Capped {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        if l.size() > MAX_ONE || LIVE.load(Ordering::Relaxed) + l.size() > MAX_TOTAL {
            return std::ptr::null_mut(); // → handle_alloc_error → aborto (contado pelo pai)
        }
        let p = unsafe { System.alloc(l) };
        if !p.is_null() {
            LIVE.fetch_add(l.size(), Ordering::Relaxed);
        }
        p
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        unsafe { System.dealloc(p, l) };
        LIVE.fetch_sub(l.size(), Ordering::Relaxed);
    }
}

#[global_allocator]
static A: Capped = Capped;

struct Decoded {
    rate: u32,
    channels: usize,
    samples: Vec<f32>,
}

fn decode05(bytes: &[u8], ext: &str) -> Result<Decoded, String> {
    use sym05::core::audio::SampleBuffer;
    use sym05::core::codecs::{CodecRegistry, DecoderOptions, CODEC_TYPE_NULL};
    use sym05::core::errors::Error;
    use sym05::core::formats::FormatOptions;
    use sym05::core::io::MediaSourceStream;
    use sym05::core::meta::MetadataOptions;
    use sym05::core::probe::Hint;
    let mss = MediaSourceStream::new(Box::new(std::io::Cursor::new(bytes.to_vec())), Default::default());
    let mut hint = Hint::new();
    hint.with_extension(ext);
    let probed = sym05::default::get_probe()
        .format(&hint, mss, &FormatOptions { enable_gapless: true, ..Default::default() }, &MetadataOptions::default())
        .map_err(|e| e.to_string())?;
    let mut format = probed.format;
    let track = format.tracks().iter().find(|t| t.codec_params.codec != CODEC_TYPE_NULL).ok_or("sem trilha")?;
    let (tid, params) = (track.id, track.codec_params.clone());
    let mut reg = CodecRegistry::new();
    sym05::default::register_enabled_codecs(&mut reg);
    reg.register_all::<opus05::OpusDecoder>();
    let mut dec = reg.make(&params, &DecoderOptions::default()).map_err(|e| e.to_string())?;
    let (mut rate, mut channels, mut samples) = (0, 0, Vec::new());
    let mut sbuf: Option<(SampleBuffer<f32>, usize)> = None;
    loop {
        let p = match format.next_packet() {
            Ok(p) => p,
            Err(Error::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(Error::ResetRequired) => {
                dec.reset();
                continue;
            }
            Err(e) => return Err(e.to_string()),
        };
        if p.track_id() != tid {
            continue;
        }
        match dec.decode(&p) {
            Ok(d) => {
                let spec = *d.spec();
                rate = spec.rate;
                channels = spec.channels.count();
                if sbuf.as_ref().is_none_or(|(_, cap)| *cap < d.capacity()) {
                    sbuf = Some((SampleBuffer::new(d.capacity() as u64, spec), d.capacity()));
                }
                let (s, _) = sbuf.as_mut().unwrap();
                s.copy_interleaved_ref(d);
                samples.extend_from_slice(s.samples());
            }
            Err(Error::DecodeError(_)) => continue,
            Err(e) => return Err(e.to_string()),
        }
    }
    Ok(Decoded { rate, channels, samples })
}

fn decode06(bytes: &[u8], ext: &str, rust_opus: bool) -> Result<Decoded, String> {
    use sym06::core::codecs::audio::AudioDecoderOptions;
    use sym06::core::codecs::registry::CodecRegistry;
    use sym06::core::common::Tier;
    use sym06::core::errors::Error;
    use sym06::core::formats::probe::Hint;
    use sym06::core::formats::{FormatOptions, TrackType};
    use sym06::core::io::MediaSourceStream;
    use sym06::core::meta::MetadataOptions;
    let mss = MediaSourceStream::new(Box::new(std::io::Cursor::new(bytes.to_vec())), Default::default());
    let mut hint = Hint::new();
    hint.with_extension(ext);
    let mut format = sym06::default::get_probe()
        .probe(&hint, mss, FormatOptions::default(), MetadataOptions::default())
        .map_err(|e| e.to_string())?;
    let track = format.default_track(TrackType::Audio).ok_or("sem trilha")?;
    let tid = track.id;
    let params = track.codec_params.as_ref().and_then(|c| c.audio()).ok_or("sem parâmetros de áudio")?.clone();
    let mut reg = CodecRegistry::new();
    sym06::default::register_enabled_codecs(&mut reg);
    if rust_opus {
        reg.register_audio_decoder_at_tier::<symphonia_opus::OpusDecoder>(Tier::Fallback);
    } else {
        reg.register_audio_decoder::<opus06::OpusDecoder>();
    }
    let mut dec = reg.make_audio_decoder(&params, &AudioDecoderOptions::default()).map_err(|e| e.to_string())?;
    let (mut rate, mut channels, mut samples) = (0, 0, Vec::new());
    let mut tmp: Vec<f32> = Vec::new();
    loop {
        let p = match format.next_packet() {
            Ok(Some(p)) => p,
            Ok(None) => break,
            // Como o app (`decoder::decode_chunk`): arquivo truncado = fim do áudio.
            Err(Error::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(Error::ResetRequired) => {
                dec.reset();
                continue;
            }
            Err(e) => return Err(e.to_string()),
        };
        if p.track_id != tid {
            continue;
        }
        match dec.decode(&p) {
            Ok(d) => {
                rate = d.spec().rate();
                channels = d.spec().channels().count();
                tmp.clear();
                d.copy_to_vec_interleaved(&mut tmp);
                samples.extend_from_slice(&tmp);
            }
            Err(Error::DecodeError(_)) => continue,
            Err(e) => return Err(e.to_string()),
        }
    }
    Ok(Decoded { rate, channels, samples })
}

fn ext_of(path: &str) -> String {
    std::path::Path::new(path).extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase()
}

fn timed(f: impl Fn() -> Result<Decoded, String>) -> (Result<Decoded, String>, Duration) {
    let mut best = Duration::MAX;
    let mut last = Err("não rodou".to_owned());
    for _ in 0..3 {
        let t0 = Instant::now();
        last = f();
        best = best.min(t0.elapsed());
    }
    (last, best)
}

/// Diferença entre as duas saídas: (amostras comparadas, desvio máximo, SNR em dB),
/// alinhando pelo melhor deslocamento até ±4096 amostras (atrasos de decodificador).
fn diff(a: &[f32], b: &[f32], channels: usize) -> (usize, f32, f64) {
    let ch = channels.max(1);
    let probe = |lag: isize| -> f64 {
        let (mut num, mut den) = (0.0f64, 0.0f64);
        let n = a.len().min(b.len()).min(48_000 * ch * 4);
        for i in (0..n).step_by(ch) {
            let j = i as isize + lag;
            if j < 0 || j as usize >= b.len() {
                continue;
            }
            let (x, y) = (a[i] as f64, b[j as usize] as f64);
            num += x * x;
            den += (x - y) * (x - y);
        }
        if den == 0.0 { f64::INFINITY } else { 10.0 * (num / den).log10() }
    };
    let mut best = (0isize, f64::MIN);
    for lag in (-4096isize..=4096).step_by(ch) {
        let s = probe(lag);
        if s > best.1 {
            best = (lag, s);
        }
    }
    let lag = best.0;
    let (mut max, mut sig, mut err, mut n) = (0.0f32, 0.0f64, 0.0f64, 0usize);
    for (i, x) in a.iter().enumerate() {
        let j = i as isize + lag;
        if j < 0 || j as usize >= b.len() {
            continue;
        }
        let y = b[j as usize];
        max = max.max((x - y).abs());
        sig += (*x as f64).powi(2);
        err += ((x - y) as f64).powi(2);
        n += 1;
    }
    (n, max, if err == 0.0 { f64::INFINITY } else { 10.0 * (sig / err).log10() })
}

fn compare(files: &[String]) {
    for f in files {
        let bytes = std::fs::read(f).expect("lendo arquivo");
        let ext = ext_of(f);
        let (r5, t5) = timed(|| decode05(&bytes, &ext));
        let (r6, t6) = timed(|| decode06(&bytes, &ext, false));
        let (r6r, t6r) = timed(|| decode06(&bytes, &ext, true));
        println!("== {f} ({} KB)", bytes.len() / 1024);
        let show = |name: &str, r: &Result<Decoded, String>, t: Duration| match r {
            Ok(d) => println!(
                "   {name}: {} quadros, {} Hz, {} canais, {:.1} ms ({:.0}× tempo real)",
                d.samples.len() / d.channels.max(1),
                d.rate,
                d.channels,
                t.as_secs_f64() * 1000.0,
                (d.samples.len() / d.channels.max(1)) as f64 / d.rate.max(1) as f64 / t.as_secs_f64()
            ),
            Err(e) => println!("   {name}: ERRO {e}"),
        };
        show("0.5.5 + libopus 0.2.9", &r5, t5);
        show("0.6.1 + libopus 0.3.0", &r6, t6);
        show("0.6.1 + symphonia-opus", &r6r, t6r);
        for (name, r) in [("0.6.1 + libopus", &r6), ("0.6.1 + Rust", &r6r)] {
            if let (Ok(a), Ok(b)) = (&r5, r) {
                let (n, max, snr) = diff(&a.samples, &b.samples, a.channels);
                let extra = b.samples.len() as i64 / b.channels.max(1) as i64 - a.samples.len() as i64 / a.channels.max(1) as i64;
                println!("   {name} × 0.5.5: {extra:+} quadros, {n} amostras alinhadas, desvio máx. {max:.2e}, SNR {snr:.1} dB");
            }
        }
    }
}

/// Gerador determinístico (xorshift) para as mutações.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

fn mutate(seed: &[u8], i: u64) -> Vec<u8> {
    let mut r = Rng(0x9E37_79B9_7F4A_7C15 ^ (i.wrapping_mul(0x2545_F491_4F6C_DD1D) | 1));
    let mut b = seed.to_vec();
    let head = b.len().min(4096);
    match r.below(4) {
        0 => {
            for _ in 0..1 + r.below(8) {
                let k = r.below(head);
                b[k] = r.next() as u8;
            }
        }
        1 => {
            for _ in 0..1 + r.below(16) {
                let k = r.below(b.len());
                b[k] ^= 1 << r.below(8);
            }
        }
        2 => {
            // Campo de tamanho/contagem gigante (o que dispara alocações enormes).
            let k = r.below(head.saturating_sub(4));
            let v = [0xFFFF_FFFFu32, 0x7FFF_FFFF, 0x1000_0000, r.next() as u32][r.below(4)];
            b[k..k + 4].copy_from_slice(&v.to_be_bytes());
        }
        _ => {
            let keep = r.below(b.len());
            b.truncate(keep);
        }
    }
    b
}

fn child(version: &str, seed_path: &str, start: u64, count: u64) {
    let seed = std::fs::read(seed_path).expect("semente");
    let ext = ext_of(seed_path);
    let (mut ok, mut err, mut panic) = (0, 0, 0);
    std::panic::set_hook(Box::new(|_| {}));
    for i in start..start + count {
        let m = mutate(&seed, i);
        let r = catch_unwind(AssertUnwindSafe(|| match version {
            "05" => decode05(&m, &ext).map(|_| ()),
            "06" => decode06(&m, &ext, false).map(|_| ()),
            _ => decode06(&m, &ext, true).map(|_| ()),
        }));
        match r {
            Ok(Ok(())) => ok += 1,
            Ok(Err(_)) => err += 1,
            Err(_) => panic += 1,
        }
    }
    println!("{ok} {err} {panic}");
}

/// Motivo do aborto pelo stderr do filho.
fn abort_kind(stderr: &[u8]) -> &'static str {
    let e = String::from_utf8_lossy(stderr);
    if e.contains("memory allocation") {
        "memória"
    } else if e.contains("stack overflow") || e.contains("has overflowed its stack") {
        "pilha"
    } else {
        "outro"
    }
}

fn fuzz(seed: &str, n: u64) {
    const CHUNK: u64 = 100;
    let exe = std::env::current_exe().unwrap();
    for version in ["05", "06", "06r"] {
        let (mut ok, mut err, mut panic, mut abort) = (0u64, 0u64, 0u64, 0u64);
        let mut kinds = std::collections::BTreeMap::<&str, u64>::new();
        let t0 = Instant::now();
        let mut start = 0;
        while start < n {
            let count = CHUNK.min(n - start);
            let out = std::process::Command::new(&exe).args(["child", version, seed, &start.to_string(), &count.to_string()]).output().unwrap();
            let line = String::from_utf8_lossy(&out.stdout);
            let nums: Vec<u64> = line.split_whitespace().filter_map(|x| x.parse().ok()).collect();
            if out.status.success() && nums.len() == 3 {
                ok += nums[0];
                err += nums[1];
                panic += nums[2];
                start += count;
            } else if count == 1 {
                abort += 1; // este caso derrubou o processo (aborto/estouro)
                *kinds.entry(abort_kind(&out.stderr)).or_default() += 1;
                start += 1;
            } else {
                // Refaz o bloco um a um para isolar o caso que aborta.
                for k in start..start + count {
                    let o = std::process::Command::new(&exe).args(["child", version, seed, &k.to_string(), "1"]).output().unwrap();
                    let v: Vec<u64> = String::from_utf8_lossy(&o.stdout).split_whitespace().filter_map(|x| x.parse().ok()).collect();
                    if o.status.success() && v.len() == 3 {
                        ok += v[0];
                        err += v[1];
                        panic += v[2];
                    } else {
                        abort += 1;
                        *kinds.entry(abort_kind(&o.stderr)).or_default() += 1;
                    }
                }
                start += count;
            }
        }
        println!(
            "{} ({version}): {n} mutações de {seed} → ok {ok}, erro limpo {err}, PÂNICO {panic}, ABORTO {abort} {kinds:?} ({:.1} s)",
            match version {
                "05" => "0.5.5 + libopus 0.2.9",
                "06" => "0.6.1 + libopus 0.3.0",
                _ => "0.6.1 + symphonia-opus",
            },
            t0.elapsed().as_secs_f64()
        );
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("compare") => compare(&args[1..]),
        Some("fuzz") => fuzz(&args[1], args.get(2).and_then(|n| n.parse().ok()).unwrap_or(1000)),
        Some("child") => child(&args[1], &args[2], args[3].parse().unwrap(), args[4].parse().unwrap()),
        _ => eprintln!("uso: compare <arquivo>... | fuzz <arquivo> <n>"),
    }
}
