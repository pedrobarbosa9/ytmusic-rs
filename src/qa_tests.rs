//! QA de pré-lançamento (v1.0): entradas hostis, concorrência no SQLite, falhas
//! de rede/processos externos e primeira execução. Tudo offline e determinístico:
//! `cargo test qa_`.
//!
//! (O crate é só binário: testes em `tests/` não enxergam os módulos internos,
//! por isso a suíte vive aqui.)

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::api::innertube::parser as p;
use crate::models::{fmt_duration, parse_duration, sized_thumb, Counterpart, Lyrics, Segment, Track};

// ---------------------------------------------------------------------------
// Utilitários
// ---------------------------------------------------------------------------

/// xorshift64*: reprodutível sem dependências.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

const FIXTURES: &[&str] = &[
    "album", "artist", "charts", "explore", "home", "lyrics", "lyrics_timed", "mood_cat", "moods", "new_releases",
    "next_album", "next_cont", "next_radio", "player", "playlist", "related", "search", "search_songs", "suggest",
];

fn fixture(name: &str) -> Value {
    let path = format!("{}/tests/fixtures/{name}.json", env!("CARGO_MANIFEST_DIR"));
    serde_json::from_str(&std::fs::read_to_string(path).expect("fixture")).expect("json")
}

/// Ponteiros JSON (RFC 6901) de todos os nós.
fn pointers(v: &Value, cur: &mut String, out: &mut Vec<String>) {
    out.push(cur.clone());
    let len = cur.len();
    match v {
        Value::Object(m) => {
            for (k, child) in m {
                cur.push('/');
                cur.push_str(&k.replace('~', "~0").replace('/', "~1"));
                pointers(child, cur, out);
                cur.truncate(len);
            }
        }
        Value::Array(a) => {
            for (i, child) in a.iter().enumerate() {
                cur.push('/');
                cur.push_str(&i.to_string());
                pointers(child, cur, out);
                cur.truncate(len);
            }
        }
        _ => {}
    }
}

/// Texto Unicode extremo: RTL/LTR override, ZWJ, combinantes, emoji, CJK,
/// árabe, não-caracteres, NUL e linhas longas.
fn extreme_text(rng: &mut Rng) -> String {
    const PIECES: &[&str] = &[
        "\u{202E}evil\u{202C}", "\u{200D}", "\u{200B}", "e\u{301}\u{302}\u{303}\u{304}\u{305}", "👨‍👩‍👧‍👦", "🏳️‍🌈",
        "音楽の時間", "موسيقى", "\u{FFFF}", "\u{FEFF}", "\0", "\r\n", "\t", "𝕸𝖚𝖘𝖎𝖈", "Z̷̢͈͓̈́a̸̛̱̓l̴͙̓g̶̙͝o̵̘͐", "ﷺ",
        "SAPISID=abc;", "https://x.googlevideo.com/v?sig=1", "%00%2F..%5C", "<script>", "'\"`$(calc)", "1:2:3",
    ];
    let mut s = String::new();
    for _ in 0..(1 + rng.below(40)) {
        s.push_str(PIECES[rng.below(PIECES.len())]);
    }
    if rng.below(8) == 0 {
        s.push_str(&"ã".repeat(20_000));
    }
    s
}

fn hostile_value(rng: &mut Rng, orig: &Value) -> (Value, &'static str) {
    match rng.below(22) {
        0 => (Value::Null, "null"),
        1 => (json!(true), "bool"),
        2 => (json!(-1), "-1"),
        3 => (json!(u64::MAX), "u64::MAX"),
        4 => (json!(i64::MIN), "i64::MIN"),
        5 => (json!(1e308), "1e308"),
        6 => (json!(""), "string vazia"),
        7 => (json!(extreme_text(rng)), "unicode extremo"),
        8 => (json!([]), "array vazio"),
        9 => (json!({}), "objeto vazio"),
        10 => (json!([null, {}, [], ""]), "array lixo"),
        11 => (json!({"runs": null, "text": 5, "simpleText": []}), "texto quebrado"),
        12 => (json!({"runs": [{}, {"text": null}, {"text": "\u{202E}"}]}), "runs quebrados"),
        13 => (json!("99999999999999999999:00"), "duração enorme"),
        14 => (json!("-1:-1"), "duração negativa"),
        15 => (json!("1:2:3:4:5:6"), "duração com partes demais"),
        16 => (json!("٣:٤٥"), "dígitos árabes"),
        17 => (json!("18446744073709551615"), "ms enormes"),
        18 => (json!([orig.clone()]), "embrulhado em array"),
        19 => (json!(orig.to_string()), "objeto virou string"),
        20 => (json!({"continuation": "!!@@##", "nextContinuationData": {"continuation": null}}), "continuation quebrada"),
        _ => (json!(":"), "dois-pontos"),
    }
}

/// Remove o nó (chave de objeto ou item de array).
fn delete_at(v: &mut Value, ptr: &str) -> bool {
    let Some((parent, last)) = ptr.rsplit_once('/') else { return false };
    let key = last.replace("~1", "/").replace("~0", "~");
    match v.pointer_mut(parent) {
        Some(Value::Object(m)) => m.remove(&key).is_some(),
        Some(Value::Array(a)) => match key.parse::<usize>() {
            Ok(i) if i < a.len() => {
                a.remove(i);
                true
            }
            _ => false,
        },
        _ => false,
    }
}

/// Campos que o parser lê de fato: metade das mutações mira neles.
const HOT: &[&str] = &[
    "text", "runs", "continuation", "videoId", "browseId", "playlistId", "thumbnails", "url", "contents", "items",
    "segment", "Milliseconds", "lengthText", "duration", "header", "tabs", "chips", "likeStatus", "params", "title",
    "subtitle", "endpoint", "Renderer", "lyricLine", "cueRange", "loudness", "videostats", "musicVideoType",
];

/// Todos os parsers e as funções de modelo que consomem o resultado.
fn exercise(v: &Value) {
    fn touch_track(t: &Track) {
        let _ = t.link();
        let _ = t.linked_artists();
        if let Some(d) = t.duration {
            let _ = fmt_duration(d);
        }
        if let Some(u) = &t.thumbnail {
            let _ = sized_thumb(u, 120);
        }
        if let Some(cp) = &t.counterpart {
            for pos in [0, 1, 61_234, u64::MAX / 2, u64::MAX] {
                let _ = cp.map_position(pos);
            }
            let _ = t.swapped();
        }
    }
    let touch_items = |items: &[crate::models::MediaItem]| {
        for it in items {
            if let Some(t) = Track::from_item(it) {
                touch_track(&t);
            }
            if let Some(u) = &it.thumbnail {
                let _ = sized_thumb(u, 226);
            }
        }
    };
    if let Ok(page) = p::parse_page(v) {
        page.tracks.iter().for_each(touch_track);
        page.sections.iter().for_each(|s| touch_items(&s.items));
        let _ = format!("{page:?}");
    }
    let chunk = p::parse_continuation(v);
    chunk.tracks.iter().for_each(touch_track);
    touch_items(&chunk.items);
    if let Ok(s) = p::parse_search(v) {
        touch_items(&s.items);
        let _ = format!("{s:?}");
    }
    touch_items(&p::parse_search_continuation(v).items);
    let _ = p::parse_suggestions(v);
    for q in [p::parse_watch_queue(v), p::parse_watch_continuation(v)] {
        q.tracks.iter().for_each(touch_track);
    }
    let _ = p::parse_watch_info(v, "dQw4w9WgXcQ");
    for l in [p::parse_lyrics_plain(v), p::parse_lyrics_timed(v)].into_iter().flatten() {
        for pos in [0, 30_000, u64::MAX] {
            let _ = l.active_line(pos);
        }
    }
    let r = p::parse_related(v);
    r.sections.iter().for_each(|s| touch_items(&s.items));
    let _ = p::parse_player_meta(v);
    let _ = p::playability_ok(v);
    let _ = p::parse_account(v);
    let _ = p::parse_created_playlist(v);
    let _ = p::mutation_ok(v);
    let _ = p::logged_in_flag(v);
}

// ---------------------------------------------------------------------------
// 1. Respostas hostis do InnerTube: zero panic
// ---------------------------------------------------------------------------

/// Milhares de mutações sobre os payloads reais (nulos, tipos trocados, chaves
/// removidas, Unicode extremo, durações e tokens inválidos, arrays vazios).
#[test]
fn qa_parsers_survive_hostile_innertube_json() {
    let mut rng = Rng(0x5EED_1234_ABCD_0001);
    let mut failures: Vec<String> = Vec::new();
    let mut mutants = 0usize;
    for name in FIXTURES {
        let base = fixture(name);
        let mut all = Vec::new();
        pointers(&base, &mut String::new(), &mut all);
        all.remove(0); // a raiz é testada à parte
        let hot: Vec<&String> = all.iter().filter(|p| HOT.iter().any(|h| p.rsplit('/').next().unwrap_or("").contains(h))).collect();
        for round in 0..220 {
            let mut v = base.clone();
            // Rodadas 0..180: uma mutação; 180..220: 25 mutações acumuladas.
            let n = if round < 180 { 1 } else { 25 };
            let mut desc = Vec::new();
            for _ in 0..n {
                let ptr = if rng.below(2) == 0 && !hot.is_empty() {
                    hot[rng.below(hot.len())].clone()
                } else {
                    all[rng.below(all.len())].clone()
                };
                if rng.below(5) == 0 {
                    if delete_at(&mut v, &ptr) {
                        desc.push(format!("remove {ptr}"));
                    }
                } else if let Some(slot) = v.pointer_mut(&ptr) {
                    let (new, what) = hostile_value(&mut rng, slot);
                    *slot = new;
                    desc.push(format!("{what} em {ptr}"));
                }
            }
            mutants += 1;
            if let Err(e) = catch_unwind(AssertUnwindSafe(|| exercise(&v))) {
                let msg = e.downcast_ref::<String>().cloned().or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string()));
                failures.push(format!("{name}: {} -> panic {msg:?}", desc.join("; ")));
            }
        }
        // Raiz trocada por cada valor hostil.
        for _ in 0..24 {
            let (root, what) = hostile_value(&mut rng, &base);
            mutants += 1;
            if catch_unwind(AssertUnwindSafe(|| exercise(&root))).is_err() {
                failures.push(format!("{name}: raiz = {what}"));
            }
        }
    }
    println!("{mutants} respostas mutantes, {} panic(s)", failures.len());
    assert!(failures.is_empty(), "parsers entraram em pânico:\n{}", failures.iter().take(15).cloned().collect::<Vec<_>>().join("\n"));
}

/// JSON truncado/lixo nunca chega aos parsers como `Value` válido, e um
/// documento vazio/escalar não quebra nada.
#[test]
fn qa_truncated_and_scalar_documents() {
    let raw = std::fs::read(format!("{}/tests/fixtures/home.json", env!("CARGO_MANIFEST_DIR"))).unwrap();
    for cut in [0, 1, 10, raw.len() / 3, raw.len() - 1] {
        assert!(serde_json::from_slice::<Value>(&raw[..cut]).is_err(), "corte em {cut} não deveria ser JSON");
    }
    for v in [json!(null), json!(0), json!("x"), json!([]), json!({}), json!({"contents": null}), json!({"contents": {"singleColumnBrowseResultsRenderer": {"tabs": []}}})] {
        exercise(&v);
        assert!(p::parse_page(&v).is_err() || p::parse_page(&v).is_ok_and(|pg| pg.sections.is_empty()));
    }
}

// ---------------------------------------------------------------------------
// Escalares hostis (durações, LRC, mapa Música↔Vídeo, saída do yt-dlp)
// ---------------------------------------------------------------------------

#[test]
fn qa_hostile_scalars() {
    for s in [
        "", ":", "::", "1:", ":1", "-1:00", "1:-1", "99999999999999999999:00", "18446744073709551615:59",
        "307445734561825860:00:00", "1:2:3:4", "٣:٤٥", "1.5:00", " 3 : 07 ", "3:07\u{200B}", "∞", "NaN",
    ] {
        let _ = parse_duration(s);
    }
    assert_eq!(parse_duration("3:07"), Some(Duration::from_secs(187)));
    assert_eq!(parse_duration("18446744073709551615:59"), None, "estouro vira None");

    let mut lrc = String::from("[99999999999999999999:00.00]x\n[18446744073709551615:00]y\n[00:59.99999999]z\n[-1:00]a\n[00:00\n[[[[\n]]]]\n[1:1e999]b\n");
    lrc.push_str(&"[00:01.00]".repeat(5_000));
    lrc.push_str("refrão\n");
    let (lines, _) = crate::api::lrclib::parse_lrc(&lrc);
    assert!(lines.iter().all(|l| l.start_ms.is_some()));

    let cp = Counterpart {
        track: Track::default(),
        segments: vec![
            Segment { primary_ms: u64::MAX - 5, counterpart_ms: u64::MAX, duration_ms: u64::MAX },
            Segment { primary_ms: 0, counterpart_ms: u64::MAX, duration_ms: 10 },
        ],
    };
    for pos in [0, 5, 9, 10, u64::MAX - 6, u64::MAX - 1, u64::MAX] {
        let _ = cp.map_position(pos);
    }
    let unsorted = Lyrics {
        lines: vec![
            crate::models::LyricLine { start_ms: Some(9_000), text: "b".into() },
            crate::models::LyricLine { start_ms: None, text: "a".into() },
            crate::models::LyricLine { start_ms: Some(u64::MAX), text: "c".into() },
        ],
        synced: true,
        source: String::new(),
        words: vec![
            vec![crate::models::LyricWord { start_ms: u64::MAX, at: u32::MAX }],
            vec![],
            vec![crate::models::LyricWord { start_ms: 0, at: 9 }],
        ],
        embedded: Default::default(),
        shifted: false,
    };
    for pos in [0, 9_000, u64::MAX] {
        let _ = unsorted.active_line(pos);
        for i in 0..4 {
            let _ = unsorted.sung(i, pos);
        }
    }
    let _ = fmt_duration(Duration::from_secs(u64::MAX));
    for u in ["=", "https://lh3.googleusercontent.com/=", "https://yt3.ggpht.com/a=s", "=w=s=", ""] {
        let _ = sized_thumb(u, 120);
    }
}

/// `redact` corta strings em vários pontos: nunca no meio de um caractere.
#[test]
fn qa_redact_unicode_boundaries() {
    let mut rng = Rng(42);
    for _ in 0..3_000 {
        let mut s = extreme_text(&mut rng);
        if rng.below(2) == 0 {
            s.insert_str(0, "Cookie: SAPISID=ção🎵; SID=x Authorization: SAPISIDHASH 1_ã ");
        }
        let out = crate::util::redact::redact(&s);
        assert!(!out.contains("SAPISID=ção"), "segredo vazou");
    }
}

// ---------------------------------------------------------------------------
// 2. SQLite sob concorrência (duas conexões = duas instâncias/processos)
// ---------------------------------------------------------------------------

#[test]
fn qa_sqlite_two_connections_no_busy_errors() {
    use crate::cache::store::{CachedStream, Store};
    let dir = std::env::temp_dir().join(format!("ytm-qa-db-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("library.db");
    let a = Arc::new(Store::open(&path).unwrap());
    let b = Arc::new(Store::open(&path).unwrap());
    let errors = Arc::new(AtomicU32::new(0));
    let t0 = Instant::now();
    let handles: Vec<_> = (0..8)
        .map(|n| {
            let s = if n % 2 == 0 { a.clone() } else { b.clone() };
            let errors = errors.clone();
            std::thread::spawn(move || {
                let mut rng = Rng(n as u64 + 7);
                for i in 0..150 {
                    let key = format!("{n:02}{i:04}");
                    if s.cover_put(&key, &vec![n as u8; 2048 + rng.below(4096)]).is_err() {
                        errors.fetch_add(1, Ordering::Relaxed);
                    }
                    let _ = s.cover_get(&key);
                    let vid = format!("{:0>11}", format!("v{n}{i}"));
                    s.url_put(&vid, &CachedStream { url: "https://x.googlevideo.com/a".into(), ext: "m4a".into(), duration_ms: Some(1), expires_at: u64::MAX / 4 });
                    let _ = s.url_get(&vid);
                    s.search_add(&format!("busca {n} {}", rng.below(30)));
                    let t = Track { video_id: vid.clone(), title: "ção 🎵".into(), artist: "\u{202E}x".into(), ..Default::default() };
                    s.record_play(&t);
                    if s.offline_put(&t, 10, Some(-14.0), false).is_err() {
                        errors.fetch_add(1, Ordering::Relaxed);
                    }
                    if i % 10 == 0 {
                        let mut st = s.settings();
                        st.offline_limit_mb = 1000 + i as u64;
                        s.save_settings(&st);
                        s.save_player(&crate::models::SavedPlayer { tracks: vec![t.clone()], index: Some(0), ..Default::default() });
                        let _ = s.load_player();
                        let _ = s.offline_remove(&vid);
                    }
                }
            })
        })
        .collect();
    for h in handles {
        h.join().expect("thread do SQLite entrou em pânico");
    }
    println!("8 threads × 150 iterações em 2 conexões: {:.1} s, {} erro(s)", t0.elapsed().as_secs_f32(), errors.load(Ordering::Relaxed));
    assert_eq!(errors.load(Ordering::Relaxed), 0, "SQLITE_BUSY/locked com busy_timeout configurado");
    assert!(a.load_player().is_some() && b.url_get(&format!("{:0>11}", "v0149")).is_some());
    drop((a, b));
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// 3. Rede: servidor HTTP local com falhas (Range, 4xx/5xx, queda no meio)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Debug)]
enum Fault {
    /// 2 primeiras respostas 500/429, depois normal.
    FlakyThenOk,
    /// Gateway de VPN/proxy: 502 e 504 antes de responder.
    GatewayThenOk,
    /// Primeira resposta cai no meio do corpo; depois normal.
    DropMidBody,
    /// Sempre 403 (URL do googlevideo expirada).
    Forbidden,
    /// Sempre 500.
    AlwaysError,
    /// 206 sem Content-Range; 416 ao pedir além do fim.
    NoContentRange,
    /// 206 sem corpo.
    Empty206,
    /// 302 para um host que a política de redirecionamento recusa (IP literal).
    RedirectRefused,
    /// 200 com uma página HTML (consentimento/erro) no lugar da mídia.
    HtmlPage,
    /// Troca de Wi-Fi: a 1ª resposta cai no meio do corpo e a rede some por
    /// [`OUTAGE`] (conexões aceitas e derrubadas sem resposta); depois volta.
    Outage,
    /// Wi-Fi instável: **toda** resposta cai depois de [`FLAP_BYTES`] (micro-quedas
    /// repetidas; cada retomada avança só um pouco).
    Flappy,
}

/// Bytes entregues por conexão em `Fault::Flappy`.
const FLAP_BYTES: usize = 384 * 1024;

/// Duração da queda simulada em `Fault::Outage`.
const OUTAGE: Duration = Duration::from_secs(6);

fn payload() -> Arc<Vec<u8>> {
    let mut rng = Rng(99);
    Arc::new((0..5 * 1024 * 1024 + 123).map(|_| rng.next() as u8).collect())
}

/// Servidor HTTP/1.1 mínimo (uma thread por conexão). Devolve a URL e o contador de pedidos.
fn serve(fault: Fault, data: Arc<Vec<u8>>) -> (String, Arc<AtomicU32>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/videoplayback", listener.local_addr().unwrap());
    let hits = Arc::new(AtomicU32::new(0));
    let h = hits.clone();
    let t0 = Instant::now();
    std::thread::spawn(move || {
        for conn in listener.incoming().flatten() {
            let n = h.fetch_add(1, Ordering::SeqCst);
            let data = data.clone();
            if fault == Fault::Outage && n > 0 && t0.elapsed() < OUTAGE {
                // Sem rede: a conexão cai antes de qualquer resposta.
                drop(conn);
                continue;
            }
            std::thread::spawn(move || handle(conn, fault, n, &data));
        }
    });
    (url, hits)
}

fn handle(mut c: TcpStream, fault: Fault, n: u32, data: &[u8]) {
    let mut req = Vec::new();
    let mut buf = [0u8; 1024];
    while !req.windows(4).any(|w| w == b"\r\n\r\n") {
        match c.read(&mut buf) {
            Ok(0) | Err(_) => return,
            Ok(k) => req.extend_from_slice(&buf[..k]),
        }
    }
    let text = String::from_utf8_lossy(&req).to_lowercase();
    let (start, end) = text
        .lines()
        .find_map(|l| l.strip_prefix("range: bytes="))
        .and_then(|r| r.trim().split_once('-'))
        .map(|(a, b)| (a.parse::<usize>().unwrap_or(0), b.parse::<usize>().unwrap_or(usize::MAX)))
        .unwrap_or((0, usize::MAX));
    let status = |c: &mut TcpStream, code: &str| {
        let _ = write!(c, "HTTP/1.1 {code}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
    };
    match fault {
        Fault::FlakyThenOk if n == 0 => return status(&mut c, "500 Internal Server Error"),
        Fault::FlakyThenOk if n == 1 => return status(&mut c, "429 Too Many Requests"),
        Fault::GatewayThenOk if n == 0 => return status(&mut c, "502 Bad Gateway"),
        Fault::GatewayThenOk if n == 1 => return status(&mut c, "504 Gateway Timeout"),
        Fault::Forbidden => return status(&mut c, "403 Forbidden"),
        Fault::AlwaysError => return status(&mut c, "500 Internal Server Error"),
        Fault::RedirectRefused => {
            let _ = write!(c, "HTTP/1.1 302 Found\r\nLocation: https://203.0.113.9/videoplayback?sig=x\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            return;
        }
        Fault::HtmlPage => {
            let body = "<html><body>consent</body></html>";
            let _ = write!(c, "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            return;
        }
        Fault::Empty206 => {
            let _ = write!(c, "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-0/{}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n", data.len());
            return;
        }
        _ => {}
    }
    if start >= data.len() {
        return status(&mut c, "416 Range Not Satisfiable");
    }
    let end = end.min(data.len() - 1);
    let body = &data[start..=end];
    let range = if fault == Fault::NoContentRange {
        String::new()
    } else {
        format!("Content-Range: bytes {start}-{end}/{}\r\n", data.len())
    };
    let _ = write!(c, "HTTP/1.1 206 Partial Content\r\n{range}Content-Length: {}\r\nConnection: close\r\n\r\n", body.len());
    if fault == Fault::Flappy {
        let _ = c.write_all(&body[..FLAP_BYTES.min(body.len())]);
        let _ = c.shutdown(std::net::Shutdown::Both);
        return;
    }
    if matches!(fault, Fault::DropMidBody | Fault::Outage) && n == 0 {
        let _ = c.write_all(&body[..100_000.min(body.len())]);
        let _ = c.shutdown(std::net::Shutdown::Both);
        return;
    }
    let _ = c.write_all(body);
}

fn shared() -> Arc<crate::audio::engine::Shared> {
    let s = crate::audio::engine::Shared::for_tests();
    s.volume_bits.store(0, std::sync::atomic::Ordering::Relaxed);
    s.state.store(0, std::sync::atomic::Ordering::Relaxed);
    s.track.store(1, std::sync::atomic::Ordering::Relaxed);
    Arc::new(s)
}

/// Baixa pelo `StreamFile` e lê tudo pelo leitor bloqueante (como o decodificador).
fn download(fault: Fault) -> (std::io::Result<Vec<u8>>, Duration, u32) {
    download_with(fault, Duration::from_secs(crate::models::DEFAULT_RECONNECT_SECS as u64))
}

fn download_with(fault: Fault, reconnect: Duration) -> (std::io::Result<Vec<u8>>, Duration, u32) {
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
    let data = payload();
    let (url, hits) = serve(fault, data.clone());
    let dir = std::env::temp_dir().join(format!("ytm-qa-stream-{}-{fault:?}-{}", std::process::id(), reconnect.as_secs()));
    // Cliente sem `https_only` (o servidor de teste é HTTP local) e sem seguir
    // redirecionamentos (o efeito da allowlist do app ao recusar um destino).
    let http = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap();
    let t0 = Instant::now();
    let sf = crate::audio::stream::StreamFile::start_with(rt.handle(), &http, url, &dir, 1, reconnect, None).unwrap();
    let mut reader = sf.reader(shared(), 0).unwrap();
    let mut out = Vec::new();
    let r = reader.read_to_end(&mut out).map(|_| out);
    let took = t0.elapsed();
    drop(reader);
    drop(sf);
    let _ = std::fs::remove_dir_all(&dir);
    let r = r.map(|bytes| {
        assert_eq!(bytes.len(), data.len(), "{fault:?}: tamanho");
        assert!(bytes == *data, "{fault:?}: conteúdo corrompido");
        bytes
    });
    (r, took, hits.load(Ordering::SeqCst))
}

#[test]
fn qa_stream_recovers_from_transient_failures() {
    for fault in [Fault::FlakyThenOk, Fault::GatewayThenOk, Fault::DropMidBody, Fault::NoContentRange] {
        let (r, took, hits) = download(fault);
        println!("{fault:?}: {} em {:.1} s, {hits} pedido(s)", if r.is_ok() { "completo" } else { "ERRO" }, took.as_secs_f32());
        assert!(r.is_ok(), "{fault:?} deveria se recuperar: {:?}", r.err());
    }
}

/// v1.3: queda de rede de 6 s no meio do corpo. Com a espera por reconexão a
/// faixa termina íntegra (retomada do byte exato); sem ela, falha nas 4 tentativas.
#[test]
fn qa_stream_waits_for_network_and_resumes() {
    let (r, took, hits) = download_with(Fault::Outage, Duration::from_secs(20));
    println!("queda de {} s com espera de 20 s: {} em {:.1} s, {hits} pedido(s)", OUTAGE.as_secs(), if r.is_ok() { "completo" } else { "ERRO" }, took.as_secs_f32());
    assert!(r.is_ok(), "deveria esperar a rede voltar: {:?}", r.err());
    assert!(took >= OUTAGE, "não esperou a queda");
    assert!(hits > 5, "tentou durante a queda ({hits})");
    let (r, took, _) = download_with(Fault::Outage, Duration::ZERO);
    println!("sem espera: {:?} em {:.1} s", r.as_ref().err().map(|e| e.to_string()), took.as_secs_f32());
    assert!(r.is_err(), "sem janela de reconexão a queda longa falha");
    assert!(took < OUTAGE, "falhou rápido ({:.1} s)", took.as_secs_f32());
}

/// v1.3.1 (caos): micro-quedas em toda conexão + seeks aleatórios simultâneos
/// (para frente, para trás, além do baixado). Cada trecho lido confere byte a byte e
/// o arquivo termina íntegro.
#[test]
fn qa_chaos_micro_drops_with_concurrent_seeks() {
    use std::io::{Seek, SeekFrom};
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let data = payload();
    let (url, hits) = serve(Fault::Flappy, data.clone());
    let dir = std::env::temp_dir().join(format!("ytm-qa-flappy-{}", std::process::id()));
    let http = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap();
    let t0 = Instant::now();
    let sf = crate::audio::stream::StreamFile::start_with(rt.handle(), &http, url, &dir, 1, Duration::from_secs(20), None).unwrap();
    let mut reader = sf.reader(shared(), 0).unwrap();
    let mut rng = Rng(7);
    let mut buf = vec![0u8; 48 * 1024];
    for i in 0..40 {
        let pos = rng.below(data.len() - buf.len()) as u64;
        // Metade dos seeks relativos (como o symphonia faz ao procurar o próximo quadro).
        if i % 2 == 0 {
            reader.seek(SeekFrom::Start(pos)).unwrap();
        } else {
            let cur = reader.stream_position().unwrap() as i64;
            reader.seek(SeekFrom::Current(pos as i64 - cur)).unwrap();
        }
        reader.read_exact(&mut buf).unwrap_or_else(|e| panic!("seek {i} em {pos}: {e}"));
        assert!(buf[..] == data[pos as usize..pos as usize + buf.len()], "seek {i}: trecho em {pos} corrompido");
    }
    reader.seek(SeekFrom::Start(0)).unwrap();
    let mut all = Vec::new();
    reader.read_to_end(&mut all).unwrap();
    let took = t0.elapsed();
    assert!(all == *data, "arquivo final íntegro");
    let n = hits.load(Ordering::SeqCst);
    println!("micro-quedas: {n} conexões (cada uma cai após {} KB), 40 seeks, íntegro em {:.1} s", FLAP_BYTES / 1024, took.as_secs_f32());
    assert!(n as usize >= data.len() / FLAP_BYTES, "o servidor de fato derrubou as conexões ({n})");
    drop(reader);
    drop(sf);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn qa_stream_fails_cleanly_without_hanging() {
    for (fault, max) in [
        (Fault::Forbidden, 2.0),
        (Fault::AlwaysError, 8.0),
        (Fault::Empty206, 8.0),
        (Fault::RedirectRefused, 2.0),
        (Fault::HtmlPage, 2.0),
    ] {
        let (r, took, hits) = download(fault);
        println!("{fault:?}: {:?} em {:.1} s, {hits} pedido(s)", r.as_ref().err().map(|e| e.to_string()), took.as_secs_f32());
        assert!(r.is_err(), "{fault:?} deveria falhar");
        assert!(took.as_secs_f32() < max, "{fault:?} demorou {:.1} s", took.as_secs_f32());
        if matches!(fault, Fault::Forbidden | Fault::RedirectRefused | Fault::HtmlPage) {
            assert_eq!(hits, 1, "{fault:?} não é repetido: o controlador resolve outra URL");
        }
        let msg = r.unwrap_err().to_string();
        if fault == Fault::RedirectRefused {
            assert!(msg.contains("302") && msg.contains("destino desconhecido"), "IP literal nunca vira host: {msg}");
            assert!(!msg.contains("203.0.113.9") && !msg.contains("sig="), "{msg}");
        }
        assert!(!msg.contains("127.0.0.1"), "URL fora das mensagens: {msg}");
    }
}

// ---------------------------------------------------------------------------
// Processos externos: yt-dlp ausente ou com erro
// ---------------------------------------------------------------------------

#[test]
fn qa_resolver_without_or_with_broken_ytdlp() {
    use crate::audio::resolver::{Resolver, Tools, YTDLP_MISSING};
    use crate::models::AudioQuality;
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let store = Arc::new(crate::cache::store::Store::in_memory(1).unwrap());

    let none = Resolver::with_tools(store.clone(), Tools::default());
    let e = rt.block_on(none.resolve("dQw4w9WgXcQ", AudioQuality::Medium, None)).unwrap_err().to_string();
    assert!(e.contains(YTDLP_MISSING) && e.contains("pasta do ytmusic-rs.exe"), "{e}");
    assert!(rt.block_on(none.resolve("../../etc/x", AudioQuality::Medium, None)).is_err(), "videoId inválido");

    // Um executável real que rejeita os argumentos e escreve "ERROR:" no stderr
    // faz o papel de um yt-dlp quebrado/desatualizado.
    let where_exe = std::path::PathBuf::from(std::env::var("SystemRoot").unwrap_or("C:\\Windows".into())).join("System32\\where.exe");
    if where_exe.is_file() {
        let broken = Resolver::with_tools(store, Tools { ytdlp: Some(where_exe), js_runtime: None, ..Default::default() });
        let t0 = Instant::now();
        let e = rt.block_on(broken.resolve("dQw4w9WgXcQ", AudioQuality::Medium, None)).unwrap_err().to_string();
        println!("yt-dlp quebrado -> {e} ({:.1} s)", t0.elapsed().as_secs_f32());
        assert!(e.starts_with("yt-dlp:"), "{e}");
        assert!(t0.elapsed() < Duration::from_secs(10));
    }
}

/// Fila com yt-dlp ausente: erro claro, nada de pular faixa por faixa nem travar.
#[test]
fn qa_controller_without_ytdlp_stops_with_clear_error() {
    use crate::audio::controller::{PlayerCmd, PlayerHandle};
    use crate::audio::resolver::{Resolver, Tools, YTDLP_MISSING};
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let store = Arc::new(crate::cache::store::Store::in_memory(1).unwrap());
    let api = Arc::new(crate::api::innertube::InnerTube::new(crate::api::build_http_client().unwrap(), "pt", "BR"));
    let resolver = Arc::new(Resolver::with_tools(store.clone(), Tools::default()));
    let dir = std::env::temp_dir().join(format!("ytm-qa-ctl-{}", std::process::id()));
    let offline = crate::offline::Offline::new(store, dir.clone(), api.clone(), resolver.clone(), rt.handle().clone(), Arc::new(|| {}));
    let settings = crate::models::Settings { normalize: false, report_history: false, ..Default::default() };
    let p = PlayerHandle::spawn(rt.handle(), api, resolver, offline, settings, Arc::new(|| {}));
    let t = |id: &str| Track { video_id: id.into(), title: id.into(), ..Default::default() };
    p.send(PlayerCmd::PlayTracks { tracks: vec![t("dQw4w9WgXcQ"), t("jNQXAC9IVRw"), t("pMt0tVdInfc")], start: 0, shuffle: false, playlist_id: None });
    let t0 = Instant::now();
    loop {
        {
            let v = p.view();
            if let Some((_, msg)) = &v.error {
                assert!(msg.contains(YTDLP_MISSING), "{msg}");
                assert!(!v.loading);
                assert_eq!(v.queue.index, Some(0), "não pulou a fila");
                break;
            }
        }
        assert!(t0.elapsed() < Duration::from_secs(5), "sem erro em 5 s");
        std::thread::sleep(Duration::from_millis(20));
    }
    // Cliques rápidos continuam respondendo (sem deadlock no controlador).
    for _ in 0..10 {
        p.send(PlayerCmd::Next);
    }
    std::thread::sleep(Duration::from_millis(500));
    let _ = p.view().queue.index;
    assert_eq!(p.engine().status().state, crate::audio::PlaybackState::Stopped);
    let _ = std::fs::remove_dir_all(dir);
}

/// Pedidos do Nightbot com o player ocioso (fila vazia): o primeiro começa na
/// hora; com a fila tocando, entram logo depois da atual sem trocar a faixa.
#[test]
fn qa_controller_requests_start_idle_player_and_take_priority() {
    use crate::audio::controller::{PlayerCmd, PlayerHandle};
    use crate::audio::resolver::{Resolver, Tools};
    use crate::models::{RequestSource, SongRequest};
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let store = Arc::new(crate::cache::store::Store::in_memory(1).unwrap());
    let api = Arc::new(crate::api::innertube::InnerTube::new(crate::api::build_http_client().unwrap(), "pt", "BR"));
    let resolver = Arc::new(Resolver::with_tools(store.clone(), Tools::default()));
    let dir = std::env::temp_dir().join(format!("ytm-qa-req-{}", std::process::id()));
    let offline = crate::offline::Offline::new(store, dir.clone(), api.clone(), resolver.clone(), rt.handle().clone(), Arc::new(|| {}));
    let settings = crate::models::Settings { normalize: false, report_history: false, ..Default::default() };
    let p = PlayerHandle::spawn(rt.handle(), api, resolver, offline, settings, Arc::new(|| {}));
    let req = |id: &str, rid: &str| Track {
        video_id: id.into(),
        title: id.into(),
        request: Some(SongRequest { id: rid.into(), user: Some("chat".into()), source: RequestSource::Queue }),
        ..Default::default()
    };
    let wait = |what: &str, cond: &dyn Fn(&crate::audio::controller::PlayerView) -> bool| {
        let t0 = Instant::now();
        while !cond(&p.view()) {
            assert!(t0.elapsed() < Duration::from_secs(5), "{what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    p.send(PlayerCmd::Requests(vec![req("dQw4w9WgXcQ", "a"), req("jNQXAC9IVRw", "b")]));
    // Sem yt-dlp a resolução falha, mas a tentativa prova que o 1º pedido começou.
    wait("1º pedido começou", &|v| v.queue.index == Some(0) && v.error.is_some());
    assert_eq!(p.view().queue.len(), 2);
    // Fila normal + pedidos: entram depois da atual, a atual não muda.
    let t = |id: &str| Track { video_id: id.into(), title: id.into(), ..Default::default() };
    p.send(PlayerCmd::Restore(Box::new(crate::models::SavedPlayer {
        tracks: vec![t("pMt0tVdInfc"), t("kJQP7kiw5Fk")],
        index: Some(0),
        position_secs: 30.0,
        ..Default::default()
    })));
    p.send(PlayerCmd::Requests(vec![req("fJ9rUzIMcZQ", "c")]));
    wait("pedido depois da atual", &|v| v.queue.items.get(1).is_some_and(|t| t.video_id == "fJ9rUzIMcZQ"));
    let v = p.view().clone();
    assert_eq!(v.queue.index, Some(0), "posição restaurada não vira autoplay");
    assert_eq!(v.queue.items.iter().map(|t| t.video_id.as_str()).collect::<Vec<_>>(), ["pMt0tVdInfc", "fJ9rUzIMcZQ", "kJQP7kiw5Fk"]);
    assert_eq!(p.engine().status().state, crate::audio::PlaybackState::Stopped);
    p.send(PlayerCmd::Requests(Vec::new()));
    wait("modo desligado tira os pendentes", &|v| v.queue.len() == 2);
    let _ = std::fs::remove_dir_all(dir);
}

/// v1.3.5: "Tocar pool agora" (`PlayerCmd::PlayRequest`) põe o sorteado logo
/// depois da atual e começa já, mesmo com a fila tocando; os pedidos pendentes
/// saem (o próximo ciclo do Nightbot repõe) e a troca manual nunca gera `Finished`.
#[test]
fn qa_controller_play_request_starts_now_without_finished() {
    use crate::audio::controller::{PlayerCmd, PlayerEvent, PlayerHandle};
    use crate::audio::resolver::{Resolver, Tools};
    use crate::models::{RequestSource, SongRequest};
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let store = Arc::new(crate::cache::store::Store::in_memory(1).unwrap());
    let api = Arc::new(crate::api::innertube::InnerTube::new(crate::api::build_http_client().unwrap(), "pt", "BR"));
    let resolver = Arc::new(Resolver::with_tools(store.clone(), Tools::default()));
    let dir = std::env::temp_dir().join(format!("ytm-qa-poolnow-{}", std::process::id()));
    let offline = crate::offline::Offline::new(store, dir.clone(), api.clone(), resolver.clone(), rt.handle().clone(), Arc::new(|| {}));
    let settings = crate::models::Settings { normalize: false, report_history: false, ..Default::default() };
    let p = PlayerHandle::spawn(rt.handle(), api, resolver, offline, settings, Arc::new(|| {}));
    let mut events = p.subscribe();
    let req = |id: &str, rid: &str, source: RequestSource| Track {
        video_id: id.into(),
        title: id.into(),
        request: Some(SongRequest { id: rid.into(), user: Some("chat".into()), source }),
        ..Default::default()
    };
    let wait = |what: &str, cond: &dyn Fn(&crate::audio::controller::PlayerView) -> bool| {
        let t0 = Instant::now();
        while !cond(&p.view()) {
            assert!(t0.elapsed() < Duration::from_secs(5), "{what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    let t = |id: &str| Track { video_id: id.into(), title: id.into(), ..Default::default() };
    p.send(PlayerCmd::Restore(Box::new(crate::models::SavedPlayer {
        tracks: vec![t("pMt0tVdInfc"), t("kJQP7kiw5Fk")],
        index: Some(0),
        position_secs: 30.0,
        ..Default::default()
    })));
    p.send(PlayerCmd::Requests(vec![req("fJ9rUzIMcZQ", "c", RequestSource::Queue)]));
    wait("pedido depois da atual", &|v| v.queue.items.get(1).is_some_and(|t| t.video_id == "fJ9rUzIMcZQ"));
    p.send(PlayerCmd::PlayRequest(Box::new(req("9bZkp7q19f0", "pool.9bZkp7q19f0.1", RequestSource::Pool))));
    // Sem yt-dlp a resolução falha, mas a tentativa prova que o sorteado começou já.
    wait("sorteado começou", &|v| v.queue.index == Some(1) && v.queue.items.get(1).is_some_and(|t| t.video_id == "9bZkp7q19f0"));
    let ids: Vec<String> = p.view().queue.items.iter().map(|t| t.video_id.clone()).collect();
    assert_eq!(ids, ["pMt0tVdInfc", "9bZkp7q19f0", "kJQP7kiw5Fk"], "a fila normal continua depois");
    // Sem pedido (id) não faz nada.
    p.send(PlayerCmd::PlayRequest(Box::new(t("XnQJbp5JpUs"))));
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(p.view().queue.len(), 3);
    while let Ok(ev) = events.try_recv() {
        assert!(!matches!(ev, PlayerEvent::Finished(_)), "troca manual nunca gera Finished");
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// v1.3.5: reprodução automática desligada — chegar ao fim de uma fila com
/// origem (rádio/automix) não busca nada; a fila fica exatamente como estava.
#[test]
fn qa_controller_autoplay_off_never_adds_tracks() {
    use crate::audio::controller::{PlayerCmd, PlayerHandle};
    use crate::audio::resolver::{Resolver, Tools};
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let store = Arc::new(crate::cache::store::Store::in_memory(1).unwrap());
    let api = Arc::new(crate::api::innertube::InnerTube::new(crate::api::build_http_client().unwrap(), "pt", "BR"));
    let resolver = Arc::new(Resolver::with_tools(store.clone(), Tools::default()));
    let dir = std::env::temp_dir().join(format!("ytm-qa-noauto-{}", std::process::id()));
    let offline = crate::offline::Offline::new(store, dir.clone(), api.clone(), resolver.clone(), rt.handle().clone(), Arc::new(|| {}));
    let settings = crate::models::Settings { normalize: false, report_history: false, autoplay: false, ..Default::default() };
    let p = PlayerHandle::spawn(rt.handle(), api, resolver, offline, settings, Arc::new(|| {}));
    let t = |id: &str| Track { video_id: id.into(), title: id.into(), ..Default::default() };
    p.send(PlayerCmd::Restore(Box::new(crate::models::SavedPlayer {
        tracks: vec![t("pMt0tVdInfc"), t("kJQP7kiw5Fk")],
        index: Some(0),
        playlist_id: Some("RDAMVMpMt0tVdInfc".into()),
        ..Default::default()
    })));
    p.send(PlayerCmd::PlayIndex(1));
    let t0 = Instant::now();
    while p.view().queue.index != Some(1) || p.view().error.is_none() {
        assert!(t0.elapsed() < Duration::from_secs(5), "última faixa não começou");
        std::thread::sleep(Duration::from_millis(20));
    }
    std::thread::sleep(Duration::from_millis(400));
    let v = p.view().clone();
    assert!(!v.loading_more, "não buscou automix/rádio");
    assert_eq!(v.queue.len(), 2, "nenhuma faixa nova");
    let _ = std::fs::remove_dir_all(dir);
}

// ---------------------------------------------------------------------------
// 4. Primeira execução ("máquina limpa")
// ---------------------------------------------------------------------------

#[test]
fn qa_clean_machine_store() {
    let dir = std::env::temp_dir().join(format!("ytm-qa-clean-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let store = crate::cache::store::Store::open(&dir.join("library.db")).expect("banco novo");
    let s = store.settings();
    assert_eq!(s, crate::models::Settings::default(), "configurações padrão");
    assert!(
        s.close_action == crate::models::CloseAction::Ask && !s.global_hotkeys && !s.discord_rpc && !s.obs_files && !s.eq.enabled,
        "padrões seguros"
    );
    assert!(store.load_player().is_none(), "sem fila salva");
    assert!(store.offline_tracks().is_empty() && store.search_history("", 10).is_empty());
    // Banco corrompido (lixo no arquivo): abrir falha com erro, sem pânico (o app cai para memória).
    let bad = dir.join("ruim.db");
    std::fs::write(&bad, b"isto nao e um banco sqlite".repeat(100)).unwrap();
    assert!(crate::cache::store::Store::open(&bad).is_err());
    // Fila salva corrompida (JSON inválido) = nenhuma fila, sem pânico.
    drop(store);
    let conn = rusqlite::Connection::open(dir.join("library.db")).unwrap();
    conn.execute("INSERT OR REPLACE INTO settings(key,value) VALUES('player_state','{\"tracks\":[{\"video_id\":5}]')", []).unwrap();
    drop(conn);
    let store = crate::cache::store::Store::open(&dir.join("library.db")).unwrap();
    assert!(store.load_player().is_none());
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// v1.3.1: caos nos recursos novos (estatísticas, temas, verificador de versão)
// ---------------------------------------------------------------------------

/// Trocar de período sem parar enquanto 4 threads gravam reproduções no mesmo
/// `library.db` (arquivo real, WAL): nenhum erro/pânico, contagens nunca diminuem e
/// o total final bate.
#[test]
fn qa_chaos_stats_periods_while_recording() {
    use crate::models::StatsPeriod;
    let dir = std::env::temp_dir().join(format!("ytm-qa-stats-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let store = Arc::new(crate::cache::store::Store::open(&dir.join("library.db")).unwrap());
    const WRITERS: usize = 4;
    const PLAYS: usize = 150;
    let writers: Vec<_> = (0..WRITERS)
        .map(|w| {
            let store = store.clone();
            std::thread::spawn(move || {
                for i in 0..PLAYS {
                    let t = Track {
                        video_id: format!("chaos{w}{:05}", i % 37),
                        title: format!("Faixa {w}-{}", i % 37),
                        artist: format!("Artista {}", i % 5),
                        duration: Some(Duration::from_secs(120)),
                        ..Default::default()
                    };
                    store.record_play(&t);
                }
            })
        })
        .collect();
    let now = || crate::cache::url_cache::now_unix() as i64;
    let mut last_all = 0;
    let mut queries = 0;
    while writers.iter().any(|w| !w.is_finished()) {
        for p in StatsPeriod::ALL {
            let s = store.local_stats(p, now());
            if p == StatsPeriod::All {
                assert!(s.plays >= last_all, "contagem voltou: {} < {last_all}", s.plays);
                last_all = s.plays;
            }
            queries += 1;
        }
    }
    for w in writers {
        w.join().expect("gravador sem pânico");
    }
    let s = store.local_stats(StatsPeriod::All, now());
    println!("{queries} consultas de período durante {} gravações; total {}", WRITERS * PLAYS, s.plays);
    assert_eq!(s.plays as usize, WRITERS * PLAYS);
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Tema JSON e resposta do GitHub truncados em todo byte e com bytes trocados:
/// só erro (ou um tema válido com avisos), nunca pânico; a pasta de temas com
/// arquivos corrompidos continua listando os presets.
#[test]
fn qa_chaos_truncated_theme_and_update_json() {
    use crate::ui::theme;
    let good = theme::theme_json("Caos", "dark", &theme::Palette::DEFAULT);
    assert!(theme::parse_theme(&good, "x").is_ok());
    let mut rng = Rng(31);
    for cut in 0..good.len() {
        if !good.is_char_boundary(cut) {
            continue;
        }
        let r = catch_unwind(|| theme::parse_theme(&good[..cut], "x"));
        assert!(r.is_ok(), "tema: pânico com {cut} bytes");
    }
    for _ in 0..300 {
        let mut b = good.clone().into_bytes();
        for _ in 0..1 + rng.below(4) {
            let i = rng.below(b.len());
            b[i] = rng.next() as u8;
        }
        let text = String::from_utf8_lossy(&b).into_owned();
        assert!(catch_unwind(|| theme::parse_theme(&text, "x")).is_ok(), "tema: pânico com bytes trocados");
    }
    let release = br#"{"tag_name":"v1.3.1","draft":false,"prerelease":false,"name":"v1.3.1","body":"notas"}"#;
    assert!(crate::api::github::parse_release(release).unwrap().is_some());
    for cut in 0..release.len() {
        let r = catch_unwind(|| crate::api::github::parse_release(&release[..cut]));
        assert!(r.is_ok(), "GitHub: pânico com {cut} bytes");
        assert!(r.unwrap().is_err(), "JSON cortado em {cut} não pode virar versão");
    }
    for bad in [&b"\xff\xfe\x00"[..], b"null", b"[]", br#"{"tag_name":"v99999999.0.0"}"#, br#"{"tag_name":"v1.2.3/../x"}"#, br#"{"tag_name":12}"#] {
        assert!(crate::api::github::parse_release(bad).map(|r| r.is_none()).unwrap_or(true), "{}", String::from_utf8_lossy(bad));
    }
    // Pasta de temas com lixo: os presets continuam disponíveis.
    let dir = std::env::temp_dir().join(format!("ytm-qa-themes-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("cortado.json"), &good[..good.len() / 2]).unwrap();
    std::fs::write(dir.join("binario.json"), [0xffu8, 0, 1, 2, 0x7b]).unwrap();
    std::fs::write(dir.join("vazio.json"), b"").unwrap();
    let list = catch_unwind(|| theme::available(&dir)).expect("listar temas sem pânico");
    assert!(list.len() >= 4, "presets continuam ({} temas)", list.len());
    let _ = std::fs::remove_dir_all(&dir);
}
