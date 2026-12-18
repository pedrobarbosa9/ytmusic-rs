//! v2.1.1: URL do googlevideo que só entrega o começo do arquivo (cerca de 1 em 5, medido
//! em 18/12/2026). O som sai com o começo, outra URL do mesmo arquivo assume no byte exato
//! e nada se mistura. Servidor local; `cargo test v211_limited`

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::engine::Shared;
use super::stream::{Renew, StreamFile};

const SIZE: usize = 3 * 1024 * 1024;

fn payload() -> Vec<u8> {
    (0..SIZE as u32).flat_map(|i| (i.wrapping_mul(2_654_435_761) >> 24).to_le_bytes()[..1].to_vec()).collect()
}

/// `/u<n>`: entrega até `limits[n]` bytes; pedido que passa disso = 403 (como o
/// googlevideo). O registro guarda (n, começo, fim, status).
type Log = Arc<Mutex<Vec<(usize, u64, u64, u16)>>>;

fn server(limits: Vec<u64>) -> (String, Log) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let (data, log) = (Arc::new(payload()), Log::default());
    let log2 = log.clone();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { break };
            let (data, log, limits) = (data.clone(), log2.clone(), limits.clone());
            std::thread::spawn(move || {
                let mut b = [0u8; 4096];
                let n = s.read(&mut b).unwrap_or(0);
                let req = String::from_utf8_lossy(&b[..n]).to_lowercase();
                let path: usize = req.split("/u").nth(1).and_then(|r| r.split('?').next()).and_then(|v| v.parse().ok()).unwrap_or(0);
                let range = req.split("range: bytes=").nth(1).and_then(|r| r.split("\r\n").next()).unwrap_or("0-").to_owned();
                let (a, z) = range.split_once('-').unwrap();
                let a: u64 = a.parse().unwrap();
                let z = z.parse().unwrap_or(u64::MAX).min(SIZE as u64 - 1);
                let ok = z < limits[path];
                log.lock().unwrap().push((path, a, z, if ok { 206 } else { 403 }));
                if !ok {
                    let _ = s.write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    return;
                }
                let head = format!("HTTP/1.1 206 Partial Content\r\nContent-Type: audio/webm\r\nContent-Range: bytes {a}-{z}/{SIZE}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", z - a + 1);
                let _ = s.write_all(head.as_bytes()).and_then(|_| s.write_all(&data[a as usize..=z as usize]));
            });
        }
    });
    (base, log)
}

fn url(base: &str, n: usize) -> String {
    format!("{base}/u{n}?itag=251&clen={SIZE}&lmt=1700000000")
}

struct Run {
    out: Result<Vec<u8>, String>,
    /// Até o 1º byte chegar ao leitor (o decodificador começa aqui).
    first: Duration,
    renewals: u32,
    log: Vec<(usize, u64, u64, u16)>,
}

/// Baixa e lê tudo; cada busca de outra URL leva `delay` e devolve `next(n)`.
fn run(limits: Vec<u64>, empty: u32, delay: u64, next: impl Fn(&str, usize) -> Result<String, String> + Send + Sync + 'static) -> Run {
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let http = reqwest::Client::new();
    let (base, log) = server(limits);
    let calls = Arc::new(AtomicU32::new(0));
    let (c, b) = (calls.clone(), base.clone());
    let next = Arc::new(next);
    let renew = Renew::new(empty, move |refused| {
        assert!(refused.contains("/u"), "recebe a URL recusada");
        let n = c.fetch_add(1, Ordering::SeqCst) as usize + 1;
        let (next, b) = (next.clone(), b.clone());
        async move {
            tokio::time::sleep(Duration::from_millis(delay)).await;
            next(&b, n)
        }
    });
    let dir = std::env::temp_dir().join(format!("ytm-renew-{}-{:p}", std::process::id(), &log));
    let t0 = Instant::now();
    let sf = StreamFile::start_with(rt.handle(), &http, url(&base, 0), &dir, 1, Duration::from_secs(1), Some(renew)).unwrap();
    let mut reader = sf.reader(Arc::new(Shared::for_tests()), 0).unwrap();
    let mut out = vec![0u8; 1];
    let r = reader.read_exact(&mut out);
    let first = t0.elapsed();
    let out = r.and_then(|_| reader.read_to_end(&mut out)).map(|_| out).map_err(|e| e.to_string());
    drop(reader);
    drop(sf);
    let _ = std::fs::remove_dir_all(&dir);
    let log = log.lock().unwrap().clone();
    Run { out, first, renewals: calls.load(Ordering::SeqCst), log }
}

const MINUTE: u64 = 1_000_000;
const ALL: u64 = SIZE as u64;

#[test]
fn v211_limited_url_plays_at_once_and_continues_on_another() {
    // URL boa: nenhum pedido a mais.
    let r = run(vec![ALL], 1, 0, |_, _| unreachable!("não precisa de outra"));
    assert_eq!((r.out.unwrap() == payload(), r.renewals, r.log.len()), (true, 0, 1));

    // Limitada: o som não espera a outra URL, e o arquivo sai idêntico.
    let r = run(vec![MINUTE, ALL], 1, 900, |b, n| Ok(url(b, n)));
    assert!(r.out.unwrap() == payload(), "byte a byte");
    assert!(r.first < Duration::from_millis(600), "1º byte em {:?}, antes da outra URL", r.first);
    assert_eq!(r.renewals, 1);
    let second: Vec<_> = r.log.iter().filter(|l| l.0 == 1).collect();
    assert!(second[0].1 > 0 && second[0].2 == ALL - 1, "continua de onde parou, num pedido só: {second:?}");

    // Três limitadas seguidas antes da boa.
    let r = run(vec![MINUTE, MINUTE, 700_000, ALL], 1, 50, |b, n| Ok(url(b, n)));
    assert!(r.out.unwrap() == payload());
    assert_eq!(r.renewals, 3);
    // No plano B (`empty` = 0) o começo também é aproveitado.
    let r = run(vec![MINUTE, ALL], 0, 50, |b, n| Ok(url(b, n)));
    assert!(r.out.is_ok() && r.renewals == 1);
}

#[test]
fn v211_limited_url_gives_up_within_bounds() {
    // Todas limitadas: entrega o começo, tenta 5 outras e falha como recusa.
    let r = run(vec![MINUTE; 8], 1, 0, |b, n| Ok(url(b, n)));
    let e = r.out.unwrap_err();
    assert!(e.contains("403") && !e.contains("itag"), "{e}");
    assert!(matches!(super::failure::Failure::of(&e), super::failure::Failure::Refused(_)), "nunca \"indisponível\": {e}");
    assert_eq!(r.renewals, 5);
    assert!(r.log.len() < 40, "sem rajada: {}", r.log.len());

    // Recusada por inteiro: só as tentativas combinadas (o controlador tem outros planos).
    let r = run(vec![0, ALL], 1, 0, |b, n| Ok(url(b, n)));
    assert!(r.out.unwrap() == payload() && r.renewals == 1, "URL vencida: a outra toca a faixa");
    let r = run(vec![0; 3], 1, 0, |b, n| Ok(url(b, n)));
    assert!(r.out.is_err() && r.renewals == 1);
    let r = run(vec![0, ALL], 0, 0, |b, n| Ok(url(b, n)));
    assert!(r.out.unwrap_err().contains("403") && r.renewals == 0, "no plano B, falha logo");

    // O yt-dlp disse por que não há outra: é o motivo que aparece.
    let r = run(vec![MINUTE], 1, 0, |_, _| Err("yt-dlp: ERROR: [youtube] x: Private video".into()));
    assert!(r.out.unwrap_err().contains("Private video"));
}

/// Nunca continua no meio de outro arquivo: formato, tamanho ou geração diferentes.
#[test]
fn v211_limited_url_never_mixes_files() {
    for other in ["itag=250&clen=3145728&lmt=1700000000", "itag=251&clen=3145700&lmt=1700000000", "itag=251&clen=3145728&lmt=1700000001", "x=1"] {
        let r = run(vec![MINUTE, ALL], 1, 0, move |b, _| Ok(format!("{b}/u1?{other}")));
        assert!(r.out.is_err(), "{other}");
        assert!(r.log.iter().all(|l| l.0 == 0), "{other}: nenhum byte da outra");
    }
    // A mesma URL de volta não vira laço.
    let r = run(vec![MINUTE], 1, 0, |b, _| Ok(url(b, 0)));
    assert!(r.out.is_err() && r.renewals == 5 && r.log.len() < 40, "{} pedidos", r.log.len());
}

/// v2.1.2: a busca que devolve a mesma URL limitada não volta ao pedido de 10 MB, que já
/// levou 403: cada busca custava uma ida e volta a mais ao servidor.
#[test]
fn v212_same_limited_url_is_not_asked_for_everything_again() {
    let r = run(vec![MINUTE], 1, 0, |b, _| Ok(url(b, 0)));
    assert!(r.out.is_err());
    assert_eq!(r.renewals, 5);
    let big = r.log.iter().filter(|l| l.2 - l.1 >= 256 * 1024).count();
    assert_eq!(big, 1, "só o 1º pedido é grande: {:?}", r.log);
}

/// Faixa descartada ("Próxima") durante a busca: ela é abortada na hora (o yt-dlp morre).
#[test]
fn v211_limited_url_search_dies_with_the_track() {
    struct Flag(Arc<AtomicBool>);
    impl Drop for Flag {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let (base, _) = server(vec![MINUTE]);
    let (started, dropped) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
    let (s, d) = (started.clone(), dropped.clone());
    let renew = Renew::new(1, move |_| {
        let (s, d) = (s.clone(), d.clone());
        async move {
            let _flag = Flag(d);
            s.store(true, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_secs(60)).await;
            Err("nunca".into())
        }
    });
    let dir = std::env::temp_dir().join(format!("ytm-renew-drop-{}", std::process::id()));
    let sf = StreamFile::start_with(rt.handle(), &reqwest::Client::new(), url(&base, 0), &dir, 1, Duration::from_secs(1), Some(renew)).unwrap();
    let until = |what: &str, f: &AtomicBool| {
        let t = Instant::now();
        while !f.load(Ordering::SeqCst) {
            assert!(t.elapsed() < Duration::from_secs(3), "{what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    until("a busca começou", &started);
    std::thread::sleep(Duration::from_millis(150));
    drop(sf);
    until("a busca foi abortada", &dropped);
    let _ = std::fs::remove_dir_all(&dir);
}

/// YouTube real: músicas em que a URL limitada aparece mais. Cada rodada resolve do zero,
/// baixa o arquivo inteiro e mostra quantas trocas foram precisas e quando saiu o 1º byte.
/// `cargo test live_v211_limited -- --ignored --nocapture`
#[test]
#[ignore = "rede e yt-dlp"]
fn live_v211_limited_urls_play_whole_songs() {
    use crate::models::AudioQuality;
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let store = Arc::new(crate::cache::store::Store::in_memory(1).unwrap());
    let resolver = Arc::new(super::resolver::Resolver::new(store));
    let http = crate::api::build_http_client().unwrap();
    let dir = std::env::temp_dir().join(format!("ytm-renew-live-{}", std::process::id()));
    let (mut limited, mut failed, mut runs) = (0, 0, 0);
    for round in 0..5 {
        for id in ["3NNhrqHZqlI", "SX_ViT4Ra7k", "YQHsXMglC9A"] {
            resolver.invalidate(id);
            let q = AudioQuality::High;
            let r = rt.block_on(resolver.resolve(id, q, None)).expect("resolve");
            let calls = Arc::new(AtomicU32::new(0));
            let (c, res) = (calls.clone(), resolver.clone());
            let renew = Renew::new(1, move |refused: String| {
                c.fetch_add(1, Ordering::SeqCst);
                let res = res.clone();
                async move { res.renew(id, q, false, None, &refused).await.map(|r| r.url).map_err(|e| crate::util::redact::error(&e)) }
            });
            let t0 = Instant::now();
            let sf = StreamFile::start_with(rt.handle(), &http, r.url, &dir, 1, Duration::from_secs(20), Some(renew)).unwrap();
            let mut reader = sf.reader(Arc::new(Shared::for_tests()), 0).unwrap();
            let mut out = vec![0u8; 1];
            let first = reader.read_exact(&mut out).map(|_| t0.elapsed().as_millis());
            let end = reader.read_to_end(&mut out).map(|_| (out.len(), t0.elapsed().as_millis()));
            let n = calls.load(Ordering::SeqCst);
            println!("{round} {id}: 1º byte {first:?} ms; {n} troca(s); arquivo {end:?} ms");
            runs += 1;
            limited += usize::from(n > 0);
            failed += usize::from(end.is_err());
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
    println!("{runs} músicas: {limited} começaram numa URL limitada, {failed} não chegaram ao fim");
    assert_eq!(failed, 0);
}
