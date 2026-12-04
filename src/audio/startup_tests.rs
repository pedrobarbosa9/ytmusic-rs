//! 2.0.0: medição do clique até o som, etapa por etapa (marcas de [`super::trace`]),
//! com o controlador, o motor e a saída reais (volume 0), rede e yt-dlp.
//!
//! `cargo test --release live_startup_breakdown -- --ignored --nocapture --test-threads=1`
//!
//! Cenários: música avulsa a frio (yt-dlp na hora), com a URL em cache (sem os
//! metadados pré-buscados), pré-resolvida (`Prewarm`: URL + `player`), "Próxima" sem
//! pré-carga, "Próxima" pré-carregada e arquivo do PC. Cada um várias vezes; mostra a
//! mediana, o mínimo e o máximo de cada etapa (ms desde o clique).

use std::sync::Arc;
use std::time::{Duration, Instant};

use super::controller::{PlayerCmd, PlayerHandle};
use super::resolver::Resolver;
use super::trace;
use super::PlaybackState;
use crate::api::innertube::InnerTube;
use crate::models::{AudioQuality, Settings, Track};
use crate::offline::Offline;

const STAGES: [&str; 14] = [
    "resolve",
    "ytdlp.início",
    "url",
    "meta",
    "pronto",
    "saída.abrir",
    "saída.aberta",
    "http.pedido",
    "http.cabeçalho",
    "http.16k",
    "sonda",
    "pcm",
    "som",
    "tocando",
];

struct Rig {
    rt: tokio::runtime::Runtime,
    p: PlayerHandle,
    resolver: Arc<Resolver>,
    dir: std::path::PathBuf,
}

fn rig() -> Rig {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let api = Arc::new(InnerTube::new(crate::api::build_http_client().unwrap(), "pt", "BR"));
    rt.block_on(api.bootstrap()).expect("bootstrap");
    let store = Arc::new(crate::cache::store::Store::in_memory(1).unwrap());
    let resolver = Arc::new(Resolver::new(store.clone()));
    let dir = std::env::temp_dir().join(format!("ytm-startup-{}", std::process::id()));
    let offline = Offline::new(store, dir.clone(), api.clone(), resolver.clone(), rt.handle().clone(), Arc::new(|| {}));
    // Como no app: normalização ligada (o `player` com o loudness entra no caminho).
    let settings = Settings { report_history: false, ..Default::default() };
    let p = PlayerHandle::spawn(rt.handle(), api, resolver.clone(), offline, settings, Arc::new(|| {}));
    p.engine().set_volume(0.0);
    Rig { rt, p, resolver, dir }
}

fn t(id: &str) -> Track {
    Track { video_id: id.into(), title: id.into(), ..Default::default() }
}

fn playing(p: &PlayerHandle) -> bool {
    p.engine().status().state == PlaybackState::Playing
}

/// Uma medição: dispara `go`, espera tocar e devolve ms desde o clique por etapa.
fn measure(r: &Rig, go: impl FnOnce(&PlayerHandle)) -> Result<Vec<(&'static str, f64)>, String> {
    trace::start();
    let t0 = Instant::now();
    go(&r.p);
    // O 1º bloco da faixa NOVA no dispositivo (na "Próxima", a anterior ainda está
    // "tocando" quando o comando chega).
    while !(trace::seen("som") && playing(&r.p)) {
        let err = r.p.view().error.clone();
        if err.is_some() || t0.elapsed() > Duration::from_secs(60) {
            let marks: Vec<&str> = trace::take().iter().map(|m| m.0).collect();
            let err: String = err.map(|e| e.1).unwrap_or_default().chars().take(120).collect();
            return Err(format!("não tocou: erro {err:?}, marcas {marks:?}"));
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    let playing_at = Instant::now();
    std::thread::sleep(Duration::from_millis(30));
    let marks = trace::take();
    let click = marks.iter().find(|m| m.0 == "clique").map_or(t0, |m| m.1);
    let mut out: Vec<(&'static str, f64)> = STAGES
        .iter()
        .filter_map(|s| marks.iter().find(|m| m.0 == *s && m.1 >= click).map(|m| (*s, m.1.duration_since(click).as_secs_f64() * 1000.0)))
        .collect();
    out.retain(|(s, _)| *s != "tocando");
    out.push(("tocando", playing_at.duration_since(click).as_secs_f64() * 1000.0));
    Ok(out)
}

fn stop(r: &Rig) {
    r.p.send(PlayerCmd::Stop);
    std::thread::sleep(Duration::from_millis(400));
}

fn report(name: &str, runs: &[Vec<(&'static str, f64)>]) -> f64 {
    println!("\n== {name} ({} execuções) — ms desde o clique: mediana [mín–máx]", runs.len());
    let mut total = 0.0;
    for s in STAGES {
        let mut v: Vec<f64> = runs.iter().filter_map(|r| r.iter().find(|m| m.0 == s).map(|m| m.1)).collect();
        if v.is_empty() {
            continue;
        }
        v.sort_by(f64::total_cmp);
        let med = v[v.len() / 2];
        if s == "som" {
            total = med;
        }
        println!("  {s:<15} {med:>7.0}  [{:.0}–{:.0}]  ({} de {})", v[0], v[v.len() - 1], v.len(), runs.len());
    }
    total
}

/// WAV PCM 16 bits estéreo de `secs` segundos (seno de 440 Hz).
fn wav(path: &std::path::Path, secs: u32) {
    let rate = 44_100u32;
    let frames = rate * secs;
    let mut b = Vec::with_capacity(44 + frames as usize * 4);
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(36 + frames * 4).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&2u16.to_le_bytes());
    b.extend_from_slice(&rate.to_le_bytes());
    b.extend_from_slice(&(rate * 4).to_le_bytes());
    b.extend_from_slice(&4u16.to_le_bytes());
    b.extend_from_slice(&16u16.to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&(frames * 4).to_le_bytes());
    for i in 0..frames {
        let s = ((i as f32 * 440.0 * std::f32::consts::TAU / rate as f32).sin() * 8000.0) as i16;
        b.extend_from_slice(&s.to_le_bytes());
        b.extend_from_slice(&s.to_le_bytes());
    }
    std::fs::write(path, b).unwrap();
}

/// Uma execução medida: entra na lista ou, se falhar, nas falhas registradas.
type Marks = Vec<(&'static str, f64)>;
fn run(name: &str, f: &mut dyn FnMut() -> Result<Marks, String>, runs: &mut Vec<Marks>, failures: &mut Vec<String>) {
    match f() {
        Ok(m) => runs.push(m),
        Err(e) => failures.push(format!("{name}: {e}")),
    }
}

/// Cenários escolhidos por `YTM_STARTUP` (lista: `frio,cache,pre,proxima,precarga,local`;
/// vazio = todos).
fn wants(name: &str) -> bool {
    std::env::var("YTM_STARTUP").map_or(true, |v| v.trim().is_empty() || v.split(',').any(|x| x.trim() == name))
}

/// Toca `tracks` e espera a 1ª tocar (sem medir).
fn play_and_wait(r: &Rig, tracks: Vec<Track>) -> Result<(), String> {
    r.p.send(PlayerCmd::PlayTracks { tracks, start: 0, shuffle: false, playlist_id: None });
    let t0 = Instant::now();
    while !playing(&r.p) {
        if let Some(e) = r.p.view().error.clone() {
            return Err(e.1.chars().take(120).collect());
        }
        if t0.elapsed() > Duration::from_secs(60) {
            return Err("não começou".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(())
}

#[test]
#[ignore = "rede, yt-dlp e dispositivo de áudio (volume 0)"]
fn live_startup_breakdown() {
    let r = rig();
    // Vídeos distintos por cenário: "a frio" nunca acerta o cache.
    let cold = ["dQw4w9WgXcQ", "fJ9rUzIMcZQ", "kJQP7kiw5Fk", "9bZkp7q19f0", "OPf0YbXqDm0"];
    let pre = ["RgKAFK5djSk", "JGwWNGJdvx8", "60ItHLz5WEA", "hT_nvWreIhg", "YQHsXMglC9A"];
    // "Próxima": pares do conjunto "a frio" (menos chamadas ao yt-dlp anônimo, que o
    // YouTube passa a barrar com "confirme que não é um robô" depois de muitas seguidas).
    let next = [(cold[0], cold[1]), (cold[2], cold[3]), (cold[4], cold[0])];
    let mut summary = Vec::new();
    let mut failures = Vec::new();

    if wants("frio") {
        let mut runs = Vec::new();
        for id in cold {
            run(
                "frio",
                &mut || measure(&r, |p| p.send(PlayerCmd::PlayTracks { tracks: vec![t(id)], start: 0, shuffle: false, playlist_id: None })),
                &mut runs,
                &mut failures,
            );
            stop(&r);
        }
        summary.push(("Música avulsa a frio", report("Música avulsa a frio (yt-dlp na hora)", &runs)));
    }

    if wants("cache") {
        let mut runs = Vec::new();
        for id in cold {
            // Garante a URL em cache (sem medir) e mede o clique seguinte.
            if !r.resolver.is_cached(id, AudioQuality::Medium) {
                let _ = play_and_wait(&r, vec![t(id)]);
                stop(&r);
            }
            run(
                "cache",
                &mut || measure(&r, |p| p.send(PlayerCmd::PlayTracks { tracks: vec![t(id)], start: 0, shuffle: false, playlist_id: None })),
                &mut runs,
                &mut failures,
            );
            stop(&r);
        }
        summary.push(("Música avulsa com a URL em cache", report("Música avulsa com a URL em cache (sem metadados pré-buscados)", &runs)));
    }

    if wants("pre") {
        let mut runs = Vec::new();
        for id in pre {
            r.p.send(PlayerCmd::Prewarm(vec![id.to_owned()]));
            let t0 = Instant::now();
            while !r.resolver.is_cached(id, AudioQuality::Medium) && t0.elapsed() < Duration::from_secs(60) {
                std::thread::sleep(Duration::from_millis(50));
            }
            std::thread::sleep(Duration::from_millis(2000)); // o `player` em paralelo também chega
            run(
                "pre",
                &mut || measure(&r, |p| p.send(PlayerCmd::PlayTracks { tracks: vec![t(id)], start: 0, shuffle: false, playlist_id: None })),
                &mut runs,
                &mut failures,
            );
            stop(&r);
        }
        summary.push(("Faixa pré-resolvida", report("Faixa pré-resolvida (Prewarm: URL + player)", &runs)));
    }

    if wants("proxima") {
        let mut runs = Vec::new();
        for (a, b) in next {
            // "Próxima" no meio da faixa: o `warm_next` (5 s depois de começar) já
            // aqueceu a URL da seguinte; a pré-carga (últimos 20 s) ainda não.
            match play_and_wait(&r, vec![t(a), t(b)]) {
                Ok(()) => {
                    let t0 = Instant::now();
                    while !r.resolver.is_cached(b, AudioQuality::Medium) && t0.elapsed() < Duration::from_secs(60) {
                        std::thread::sleep(Duration::from_millis(50));
                    }
                    std::thread::sleep(Duration::from_millis(7000));
                    run("proxima", &mut || measure(&r, |p| p.send(PlayerCmd::Next)), &mut runs, &mut failures);
                }
                Err(e) => failures.push(format!("proxima (1ª faixa): {e}")),
            }
            stop(&r);
        }
        summary.push(("Próxima manual (URL aquecida, sem pré-carga)", report("Próxima manual (URL aquecida pelo warm_next, sem pré-carga)", &runs)));
    }

    if wants("precarga") {
        let mut runs = Vec::new();
        for (a, b) in next {
            match play_and_wait(&r, vec![t(a), t(b)]) {
                Ok(()) => {
                    let t0 = Instant::now();
                    while r.p.engine().status().duration.is_none() && t0.elapsed() < Duration::from_secs(10) {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    let dur = r.p.engine().status().duration.unwrap_or(Duration::from_secs(200));
                    r.p.send(PlayerCmd::SeekTo(dur.saturating_sub(Duration::from_secs(15))));
                    std::thread::sleep(Duration::from_millis(6000)); // tique de 1 s do controlador + pré-carga aberta
                    run("precarga", &mut || measure(&r, |p| p.send(PlayerCmd::Next)), &mut runs, &mut failures);
                }
                Err(e) => failures.push(format!("precarga (1ª faixa): {e}")),
            }
            stop(&r);
        }
        summary.push(("Próxima pré-carregada", report("Próxima pré-carregada", &runs)));
    }

    if wants("local") {
        let mut runs = Vec::new();
        std::fs::create_dir_all(&r.dir).unwrap();
        for i in 0..5 {
            let path = r.dir.join(format!("local{i}.wav"));
            wav(&path, 30);
            let track = Track {
                video_id: format!("local:{i:016x}"),
                title: format!("Arquivo {i}"),
                local_path: Some(path.display().to_string()),
                duration: Some(Duration::from_secs(30)),
                ..Default::default()
            };
            run(
                "local",
                &mut || measure(&r, |p| p.send(PlayerCmd::PlayTracks { tracks: vec![track.clone()], start: 0, shuffle: false, playlist_id: None })),
                &mut runs,
                &mut failures,
            );
            stop(&r);
        }
        summary.push(("Arquivo do PC (WAV)", report("Arquivo do PC (WAV)", &runs)));
    }

    println!("\n== RESUMO (mediana clique → 1º bloco no dispositivo)");
    for (name, ms) in summary {
        println!("  {name:<46} {ms:>6.0} ms");
    }
    for f in &failures {
        println!("  FALHA EXTERNA/EXECUÇÃO: {f}");
    }
    r.p.engine().stop();
    let _ = std::fs::remove_dir_all(&r.dir);
    drop(r.rt);
}
