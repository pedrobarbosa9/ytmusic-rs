//! v2.1.1: queda de rede de ponta a ponta, com o player inteiro — controlador na tarefa
//! dele, motor, decodificador, saída real (volume 0) e HTTP de verdade contra um servidor
//! local que cai e volta. Sem internet e sem conta; precisa de um dispositivo de áudio.
//!
//! `cargo test live_v211_outage -- --ignored --nocapture --test-threads=1`

use std::io::{Read, Write};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::controller::{PlayerCmd, PlayerEvent, PlayerHandle};
use super::resolver::{Resolver, Tools};
use super::PlaybackState;
use crate::api::innertube::InnerTube;
use crate::models::{Settings, Track};
use crate::offline::Offline;

/// Como o servidor de mídia se comporta agora.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Net {
    Up,
    /// Aceita e derruba na hora (RST).
    Reset,
    /// Corta no meio do corpo.
    Cut,
    /// Aceita e não responde.
    Mute,
}

/// WAV de 60 s a 48 kHz, servido por `Range` e devagar o bastante para a queda pegar o
/// download no meio (~2 s de música por pedaço).
fn media_server(state: Arc<Mutex<Net>>, hits: Arc<AtomicUsize>) -> String {
    let rate = 48_000u32;
    let data = rate * 4 * 60;
    let mut wav = Vec::with_capacity(data as usize + 44);
    for part in [&b"RIFF"[..], &(36 + data).to_le_bytes(), b"WAVEfmt ", &16u32.to_le_bytes(), &1u16.to_le_bytes(), &2u16.to_le_bytes()] {
        wav.extend_from_slice(part);
    }
    for part in [&rate.to_le_bytes()[..], &(rate * 4).to_le_bytes(), &4u16.to_le_bytes(), &16u16.to_le_bytes(), b"data", &data.to_le_bytes()] {
        wav.extend_from_slice(part);
    }
    wav.resize(data as usize + 44, 0);
    let wav = Arc::new(wav);
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/audio.wav", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            let Ok(mut s) = conn else { continue };
            hits.fetch_add(1, Ordering::SeqCst);
            let (state, wav) = (state.clone(), wav.clone());
            std::thread::spawn(move || {
                let mut buf = [0u8; 4096];
                let n = s.read(&mut buf).unwrap_or(0);
                let now = *state.lock().unwrap();
                match now {
                    Net::Reset => return,
                    Net::Mute => return std::thread::sleep(Duration::from_secs(30)),
                    Net::Up | Net::Cut => {}
                }
                let req = String::from_utf8_lossy(&buf[..n]).to_lowercase();
                let from = req.split("range: bytes=").nth(1).and_then(|r| r.split('-').next()).and_then(|v| v.parse::<usize>().ok()).unwrap_or(0);
                let from = from.min(wav.len() - 1);
                let head = format!(
                    "HTTP/1.1 206 Partial Content\r\nContent-Type: audio/wav\r\nContent-Range: bytes {from}-{}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    wav.len() - 1,
                    wav.len(),
                    wav.len() - from
                );
                if s.write_all(head.as_bytes()).is_err() {
                    return;
                }
                for block in wav[from..].chunks(384 * 1024) {
                    if *state.lock().unwrap() != Net::Up || s.write_all(block).is_err() {
                        return; // caiu no meio do corpo
                    }
                    std::thread::sleep(Duration::from_millis(700));
                }
            });
        }
    });
    url
}

fn wait(what: &str, secs: u64, cond: &dyn Fn() -> bool) -> f32 {
    let t0 = Instant::now();
    while !cond() {
        assert!(t0.elapsed() < Duration::from_secs(secs), "timeout: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
    let s = t0.elapsed().as_secs_f32();
    println!("    {what}: {s:.1} s");
    s
}

#[test]
#[ignore = "dispositivo de áudio (volume 0); servidor local, sem internet"]
fn live_v211_outage_resumes_by_itself() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (state, hits) = (Arc::new(Mutex::new(Net::Up)), Arc::new(AtomicUsize::new(0)));
    let url = media_server(state.clone(), hits.clone());
    // O cliente do app só fala HTTPS com os domínios dele; o resto é igual.
    let api = Arc::new(InnerTube::new(crate::api::plain_client_for_tests(), "pt", "BR"));
    *api.reachable_for_test.write().unwrap() = Some(true);
    let store = Arc::new(crate::cache::store::Store::in_memory(1).unwrap());
    let resolver = Arc::new(Resolver::with_tools(store.clone(), Tools::default()));
    resolver.set_primary_override(Some(url));
    let dir = std::env::temp_dir().join(format!("ytm-outage-{}", std::process::id()));
    let offline = Offline::new(store, dir.clone(), api.clone(), resolver.clone(), rt.handle().clone(), Arc::new(|| {}));
    // Espera de reconexão mínima: a queda passa dela e cai na espera do controlador.
    let settings = Settings { report_history: false, normalize: false, autoplay: false, reconnect_secs: 5, ..Default::default() };
    let p = PlayerHandle::spawn(rt.handle(), api.clone(), resolver, offline, settings, Arc::new(|| {}));
    p.engine().set_volume(0.0);
    let mut events = p.subscribe();
    let t = |id: &str| Track { video_id: id.into(), title: id.into(), duration: Some(Duration::from_secs(60)), ..Default::default() };
    let tracks = vec![t("aaaaaaaaaaa"), t("bbbbbbbbbbb"), t("ccccccccccc"), t("ddddddddddd")];
    let playing = || p.engine().status().state == PlaybackState::Playing;
    let pos = || p.engine().status().position;

    for down in [Net::Reset, Net::Cut, Net::Mute] {
        println!("queda: {down:?}");
        *state.lock().unwrap() = Net::Up;
        *api.reachable_for_test.write().unwrap() = Some(true);
        p.send(PlayerCmd::PlayTracks { tracks: tracks.clone(), start: 1, shuffle: false, playlist_id: None });
        wait("tocando", 10, &|| playing() && pos() > Duration::from_secs(1) && pos() < Duration::from_secs(5));
        while events.try_recv().is_ok() {}
        let before = hits.load(Ordering::SeqCst);
        *state.lock().unwrap() = down;
        *api.reachable_for_test.write().unwrap() = Some(false);
        wait("o que estava no buffer acaba e o player espera", 60, &|| p.view().waiting.is_some());
        let stopped = p.view().resume_at.expect("posição");
        println!("    parou em {:.1} s", stopped.as_secs_f32());
        assert!(stopped > Duration::from_secs(1), "{stopped:?}");
        std::thread::sleep(Duration::from_secs(4));
        assert!(p.view().waiting.is_some() && p.view().queue.index == Some(1), "continua nela");
        let tries = hits.load(Ordering::SeqCst) - before;
        assert!(tries < 25, "sem rajada na queda: {tries} conexões");
        // A rede volta: nada de clicar, nada de reiniciar.
        *state.lock().unwrap() = Net::Up;
        *api.reachable_for_test.write().unwrap() = Some(true);
        wait("retomou sozinho", 25, &|| playing() && p.view().waiting.is_none());
        wait("e a música anda", 5, &|| pos() > stopped + Duration::from_secs(1));
        assert!(pos() < stopped + Duration::from_secs(6), "do ponto em que parou: {:?}", pos());
        let mut seen = Vec::new();
        while let Ok(e) = events.try_recv() {
            seen.push(match e {
                PlayerEvent::TrackChanged(t) => format!("TrackChanged:{}", t.video_id),
                PlayerEvent::Finished(_) => "Finished".into(),
                PlayerEvent::Unavailable(_) => "Unavailable".into(),
                PlayerEvent::Stopped => "Stopped".into(),
            });
        }
        assert_eq!(seen, ["TrackChanged:bbbbbbbbbbb"], "a mesma faixa, sem Finished, Stopped nem Unavailable");
    }
    p.send(PlayerCmd::Stop);
    std::thread::sleep(Duration::from_millis(200));
    let _ = std::fs::remove_dir_all(dir);
}

/// Rajada de comandos com o motor e a saída reais: Próxima, Anterior, pausa, seek, fila
/// nova, velocidade e troca de dispositivo a cada poucos milissegundos, com crossfade e a
/// rede caindo no meio. No fim: nenhuma thread a mais, temporários apagados e o player
/// ainda toca.
#[test]
#[ignore = "dispositivo de áudio (volume 0); servidor local, sem internet"]
fn live_v211_command_storm_leaves_nothing_behind() {
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let (state, hits) = (Arc::new(Mutex::new(Net::Up)), Arc::new(AtomicUsize::new(0)));
    let url = media_server(state.clone(), hits);
    let api = Arc::new(InnerTube::new(crate::api::plain_client_for_tests(), "pt", "BR"));
    *api.reachable_for_test.write().unwrap() = Some(true);
    let store = Arc::new(crate::cache::store::Store::in_memory(1).unwrap());
    let resolver = Arc::new(Resolver::with_tools(store.clone(), Tools::default()));
    resolver.set_primary_override(Some(url));
    let dir = std::env::temp_dir().join(format!("ytm-storm-{}", std::process::id()));
    let offline = Offline::new(store, dir.clone(), api.clone(), resolver.clone(), rt.handle().clone(), Arc::new(|| {}));
    let settings = Settings { report_history: false, normalize: false, autoplay: false, reconnect_secs: 5, crossfade_secs: 6, crossfade_playlists: true, ..Default::default() };
    let p = PlayerHandle::spawn(rt.handle(), api.clone(), resolver, offline, settings, Arc::new(|| {}));
    p.engine().set_volume(0.0);
    let tracks: Vec<Track> =
        (0..12).map(|i| Track { video_id: format!("v{i:010}"), title: i.to_string(), duration: Some(Duration::from_secs(60)), ..Default::default() }).collect();
    let play = |start| p.send(PlayerCmd::PlayTracks { tracks: tracks.clone(), start, shuffle: false, playlist_id: Some("PLx".into()) });
    let playing = || p.engine().status().state == PlaybackState::Playing;
    play(0);
    wait("tocando", 10, &playing);
    let threads = crate::util::sysinfo::memory_breakdown().threads;
    let devices = super::output::output_devices();
    println!("    {threads} threads; {} dispositivos", devices.len());
    let mut seed = 42u64;
    let mut rnd = move |n: u64| {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (seed >> 33) % n
    };
    let (t0, mut sent) = (Instant::now(), 0);
    while t0.elapsed() < Duration::from_secs(25) {
        match rnd(16) {
            0..=2 => p.send(PlayerCmd::Next),
            3 => p.send(PlayerCmd::Prev),
            4 | 5 => p.send(PlayerCmd::TogglePause),
            6 | 7 => p.send(PlayerCmd::SeekTo(Duration::from_millis(rnd(60_000)))),
            8 => p.send(PlayerCmd::SeekBy(rnd(40_000) as i64 - 20_000)),
            9 => play(rnd(12) as usize),
            10 => p.engine().set_speed([0.5, 1.0, 1.5, 2.0][rnd(4) as usize]),
            11 => p.engine().set_device(if rnd(2) == 0 { "" } else { devices.first().map_or("", String::as_str) }),
            12 => p.send(PlayerCmd::ToggleShuffle),
            13 => p.send(PlayerCmd::CycleRepeat),
            14 => p.send(PlayerCmd::Stop),
            _ => {
                let down = rnd(3) == 0;
                *state.lock().unwrap() = if down { [Net::Reset, Net::Cut, Net::Mute][rnd(3) as usize] } else { Net::Up };
                *api.reachable_for_test.write().unwrap() = Some(!down);
            }
        }
        sent += 1;
        std::thread::sleep(Duration::from_millis([1, 3, 10, 40, 150][rnd(5) as usize]));
    }
    println!("    {sent} comandos em {:?}", t0.elapsed());
    *state.lock().unwrap() = Net::Up;
    *api.reachable_for_test.write().unwrap() = Some(true);
    p.engine().set_device("");
    p.engine().set_speed(1.0);
    play(3);
    wait("ainda toca", 20, &|| playing() && p.view().queue.index == Some(3) && p.engine().status().position > Duration::from_secs(1));
    p.send(PlayerCmd::Stop);
    wait("temporários apagados", 15, &|| std::fs::read_dir(crate::cache::paths::audio_tmp_dir()).map_or(0, |d| d.count()) == 0);
    // O servidor simulado vive no mesmo processo e segura as conexões "mudas" por 30 s.
    let count = || crate::util::sysinfo::memory_breakdown().threads;
    println!("    threads: {threads} no começo, {} logo depois", count());
    wait("threads de volta ao começo", 45, &|| count() <= threads + 1);
    let _ = std::fs::remove_dir_all(dir);
}
