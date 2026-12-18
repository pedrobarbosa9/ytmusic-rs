//! v2.1.1: os dois relatos de uso real, com o controlador de verdade (só o som é
//! simulado): "música indisponível parou o player" e "conexão indisponível até
//! reiniciar". `cargo test v211_`

use super::tests::{ids, item, request, rig, rt, t, Rig, UNAVAILABLE};
use super::*;

const REFUSED: &str = "download falhou: HTTP status client error (403 Forbidden)";
const RATE_LIMITED: &str =
    "yt-dlp: ERROR: [youtube] x: Video unavailable. This content isn't available, try again later. The current session has been rate-limited by YouTube for up to an hour.";
const DNS: &str = "yt-dlp: ERROR: [youtube] x: Unable to download API page: <urlopen error [Errno 11001] getaddrinfo failed>";

impl Rig {
    fn play(&mut self, list: &[String], start: usize) {
        let tracks = list.iter().map(|i| t(i)).collect();
        self.ctl.on_cmd(PlayerCmd::PlayTracks { tracks, start, shuffle: false, playlist_id: None });
    }

    /// A faixa em carregamento abre e **soa** (`Started`), como no app.
    fn sound(&mut self) -> u64 {
        let id = self.start();
        self.ctl.on_audio(AudioEvent::Started(id));
        id
    }

    fn message(&self) -> String {
        self.ctl.view().error.clone().map(|(_, m)| m).unwrap_or_default()
    }

    fn probe(&mut self, ok: bool) {
        let epoch = self.ctl.net.epoch;
        self.ctl.on_probe(epoch, ok);
    }

    fn waiting(&self) -> bool {
        self.ctl.view().waiting.is_some()
    }
}

/// Relato 1: 1 a 5 (e 12) indisponíveis seguidas no meio da playlist. Na v2.1.0 a 3ª
/// parava o player.
#[test]
fn v211_unavailable_tracks_in_a_row_never_stop_the_queue() {
    let rt = rt();
    let _g = rt.enter();
    for n in [1usize, 2, 3, 4, 5, 12] {
        let mut r = rig(&rt, false, &format!("gone-{n}"));
        let list = ids('a', n + 2);
        r.play(&list, 0);
        let first = r.sound();
        r.events();
        r.ctl.on_audio(AudioEvent::Finished(first));
        for dead in &list[1..=n] {
            assert_eq!(r.loading_video().as_ref(), Some(dead), "{n}: tenta cada uma, uma vez");
            r.fail_loading(UNAVAILABLE);
        }
        assert_eq!(r.loading_video().as_deref(), Some(list[n + 1].as_str()), "{n} indisponíveis: chegou à que toca");
        r.sound();
        let ev = r.events();
        assert_eq!(ev.iter().filter(|e| e.starts_with("Unavailable:")).count(), n, "{ev:?}");
        assert!(!ev.contains(&"Stopped".to_owned()), "{n}: nunca parou: {ev:?}");
        let msg = r.message();
        if n == 1 {
            assert!(msg.contains("é privada") && msg.contains("pulei para a próxima"), "{msg}");
        } else {
            assert!(msg.contains(&format!("{n} faixas não tocaram: {n} privadas")), "quantas e por quê: {msg}");
        }
        assert_eq!(net::friendly(&msg), msg, "o aviso não fala de rede");
    }
}

/// Fila inteira indisponível: cada faixa é tentada uma vez e o player para com o
/// resumo, também com "repetir a fila" (sem laço). O play seguinte é uma tentativa
/// nova, não a repetição da parada.
#[test]
fn v211_a_fully_unavailable_queue_stops_once_with_a_summary() {
    let rt = rt();
    let _g = rt.enter();
    for repeat in [Repeat::Off, Repeat::All, Repeat::One] {
        let mut r = rig(&rt, false, &format!("all-gone-{repeat:?}"));
        let list = ids('a', 6);
        r.play(&list, 0);
        r.ctl.view().queue.repeat = repeat;
        let mut tried = 0;
        while r.ctl.loading.is_some() {
            r.fail_loading(UNAVAILABLE);
            tried += 1;
            assert!(tried <= 6, "{repeat:?}: laço");
        }
        assert_eq!(tried, 6, "{repeat:?}: todas, uma vez");
        let ev = r.events();
        assert_eq!(ev.last().map(String::as_str), Some("Stopped"));
        assert_eq!(ev.iter().filter(|e| *e == "Stopped").count(), 1, "{ev:?}");
        assert!(r.message().contains("6 faixas não tocaram: 6 privadas"), "{}", r.message());
        // O usuário insiste: tenta de verdade (a rede/região pode ter mudado) e toca.
        r.ctl.on_cmd(PlayerCmd::PlayIndex(2));
        assert_eq!(r.loading_video(), Some(list[2].clone()));
        r.sound();
        assert!(!r.ctl.failed.iter().any(|f| f.video_id == list[2]), "voltou a tocar: sai da lista");
    }
}

/// O teto de [`MAX_SKIPPED`] segura um rádio sem fim de faixas mortas; o play seguinte
/// continua **depois** delas (antes repetia a última e parava de novo).
#[test]
fn v211_skip_cap_stops_and_play_moves_on() {
    let rt = rt();
    let _g = rt.enter();
    let mut r = rig(&rt, false, "cap");
    let list = ids('a', MAX_SKIPPED + 10);
    r.play(&list, 0);
    for _ in 0..MAX_SKIPPED {
        r.fail_loading(UNAVAILABLE);
    }
    assert!(r.ctl.loading.is_none(), "parou no teto");
    assert!(r.message().contains("Reprodução parada"), "{}", r.message());
    r.ctl.on_cmd(PlayerCmd::Play);
    assert_eq!(r.loading_video(), Some(list[MAX_SKIPPED].clone()), "segue da seguinte, não da que falhou");
    r.fail_loading(UNAVAILABLE);
    assert_eq!(r.loading_video(), Some(list[MAX_SKIPPED + 1].clone()), "uma falha depois do play não para tudo");
}

/// Recusas do YouTube (403, limite temporário) não são "indisponível": nada de
/// `Unavailable` (o Nightbot concluía o pedido e bloqueava o vídeo até reiniciar), o
/// aviso diz o que houve, 3 seguidas param e o play seguinte vale de verdade.
#[test]
fn v211_refusals_are_not_unavailable_and_do_not_stick() {
    let rt = rt();
    let _g = rt.enter();
    for (tag, err, hint) in [("403", REFUSED, "recusando"), ("429", RATE_LIMITED, "limitou")] {
        let mut r = rig(&rt, false, tag);
        let list = ids('a', 8);
        r.play(&list, 0);
        r.events();
        for _ in 0..3 {
            r.fail_loading(err);
        }
        assert!(r.ctl.loading.is_none(), "{tag}: parou sem rajada");
        assert_eq!(r.events(), ["Stopped"], "{tag}: nenhum Unavailable");
        let msg = r.message();
        assert!(msg.contains("3 recusadas pelo YouTube") && msg.contains(hint), "{msg}");
        assert_eq!(net::friendly(&msg), msg, "{tag}: não vira \"sem internet\"");
        // Passou: o play toca na primeira, e uma falha isolada depois não para.
        r.ctl.on_cmd(PlayerCmd::Play);
        assert_eq!(r.loading_video(), Some(list[3].clone()));
        r.fail_loading(err);
        assert_eq!(r.loading_video(), Some(list[4].clone()), "{tag}: a conta recomeçou");
        r.sound();
        assert!(r.ctl.run.is_empty());
    }
}

/// Pedido do chat recusado pelo YouTube: volta depois de um tempo que dobra a cada
/// recusa; indisponível de verdade continua fora por 30 min.
#[test]
fn v211_refused_request_comes_back_with_growing_delay() {
    let mut f = FailedTrack { video_id: "x".into(), at: Instant::now(), unavailable: false, times: 1 };
    let mut ttls = Vec::new();
    for n in 1..=6 {
        f.times = n;
        ttls.push(f.ttl().as_secs() / 60);
    }
    assert_eq!(ttls, [2, 4, 8, 16, 30, 30]);
    f.unavailable = true;
    f.times = 1;
    assert_eq!(f.ttl(), UNAVAILABLE_TTL);
}

/// Relato 2: a rede cai com a música tocando. A faixa fica na fila e na posição, nada é
/// pulado nem dado como indisponível, e ela retoma sozinha quando a sonda responde.
#[test]
fn v211_network_drop_waits_and_resumes_the_same_track_at_the_same_point() {
    let rt = rt();
    let _g = rt.enter();
    let mut r = rig(&rt, false, "drop");
    let list = ids('a', 5);
    r.play(&list, 1);
    let id = r.sound();
    r.ctl.engine.load(id, MediaSource::File(std::env::temp_dir().join("ytm-nao-existe.m4a")), None, 1.0);
    r.ctl.engine.seek(Duration::from_secs(83));
    r.events();
    r.ctl.on_audio(AudioEvent::Error(id, "conexão interrompida: nenhum dado em 8 s".into()));
    assert!(r.waiting() && r.ctl.loading.is_none(), "espera, sem yt-dlp às cegas");
    assert!(r.events().is_empty(), "nem Unavailable nem Stopped: o pedido do chat continua valendo");
    let at = r.ctl.view().resume_at.expect("posição guardada");
    assert!((82..=84).contains(&at.as_secs()), "{at:?}");
    assert!(r.message().contains("Retomo sozinho"), "{}", r.message());
    // SMTC, barra de tarefas, OBS e Discord: pausada ali, não "parada em 0:00".
    let st = r._handle.public_status();
    assert_eq!((st.state, st.position), (PlaybackState::Paused, at));
    let seq = r.ctl.view().error.as_ref().unwrap().0;
    // Meia hora fora: só sondas (2, 4, 8, 15, 30… s), nenhum aviso repetido.
    for _ in 0..NET_BLIND_EVERY - 1 {
        r.probe(false);
        assert!(r.waiting());
    }
    assert_eq!(r.ctl.view().error.as_ref().unwrap().0, seq, "um aviso por queda");
    // A cada [`NET_BLIND_EVERY`] sondas, uma tentativa real (a sonda pode estar bloqueada).
    r.probe(false);
    assert_eq!(r.loading_video(), Some(list[1].clone()));
    r.fail_loading(DNS);
    assert!(r.waiting(), "segue esperando, na mesma faixa");
    assert!(r.ctl.view().resume_at.is_some_and(|p| (82..=84).contains(&p.as_secs())), "e na mesma posição");
    // Voltou.
    r.probe(true);
    assert!(!r.waiting());
    assert_eq!(r.loading_video(), Some(list[1].clone()), "a mesma faixa");
    assert!(r.ctl.pending_seek.is_some_and(|(_, p)| (82..=84).contains(&p.as_secs())), "do mesmo ponto");
    assert_eq!(r.ctl.view().queue.index, Some(1));
    r.sound();
    assert!(r.ctl.net.since.is_none(), "queda encerrada");
    assert_eq!(r.events(), [format!("TrackChanged:{}", list[1])]);
}

/// A rede cai entre duas faixas (a próxima nem resolve): mesma espera. Play = tenta já;
/// Pausar = desiste de voltar sozinho; Próxima = outra faixa.
#[test]
fn v211_user_commands_while_waiting_for_the_network() {
    let rt = rt();
    let _g = rt.enter();
    let list = ids('a', 5);
    let offline = |tag: &str| {
        let mut r = rig(&rt, false, tag);
        r.play(&list, 2);
        r.fail_loading(DNS);
        assert!(r.waiting(), "{tag}");
        r
    };
    let mut r = offline("w-play");
    r.ctl.on_cmd(PlayerCmd::TogglePause);
    assert!(!r.waiting() && r.loading_video() == Some(list[2].clone()), "play tenta agora");
    let mut r = offline("w-pause");
    r.ctl.on_cmd(PlayerCmd::Pause);
    r.probe(true);
    assert!(!r.waiting() && r.ctl.loading.is_none(), "pausado: não volta sozinho");
    let mut r = offline("w-next");
    let old = r.ctl.net.epoch;
    r.ctl.on_cmd(PlayerCmd::Next);
    assert_eq!(r.loading_video(), Some(list[3].clone()));
    r.ctl.on_probe(old, true);
    assert_eq!(r.loading_video(), Some(list[3].clone()), "resposta atrasada da sonda não troca a faixa");
    let mut r = offline("w-prev");
    r.ctl.on_cmd(PlayerCmd::Prev);
    assert!(r.loading_video().is_some() && !r.waiting());
    let mut r = offline("w-stop");
    r.ctl.on_cmd(PlayerCmd::Stop);
    r.probe(true);
    assert!(r.ctl.loading.is_none() && !r.waiting());
    // Uma fila nova não herda a espera.
    let mut r = offline("w-new");
    let other = ids('b', 2);
    r.play(&other, 0);
    assert!(!r.waiting() && r.loading_video() == Some(other[0].clone()));
}

/// A internet funciona mas o servidor de mídia **desta** faixa não: 3 tentativas e
/// segue a fila — nunca um laço de retomada no mesmo byte.
#[test]
fn v211_one_dead_media_server_does_not_hold_the_queue() {
    let rt = rt();
    let _g = rt.enter();
    let mut r = rig(&rt, false, "cdn");
    let list = ids('a', 4);
    r.play(&list, 0);
    let mut tries = 0;
    while r.loading_video() == Some(list[0].clone()) {
        tries += 1;
        assert!(tries <= NET_TRIES + 1, "laço");
        r.fail_loading("connection reset by peer (os error 10054)");
        if r.waiting() {
            r.probe(true);
        }
    }
    assert_eq!(tries, NET_TRIES + 1);
    assert_eq!(r.loading_video(), Some(list[1].clone()));
    let ev = r.events();
    assert!(!ev.iter().any(|e| e.starts_with("Unavailable")), "{ev:?}");
}

/// Sem rede e com músicas baixadas adiante: passa para elas depois de confirmar a queda.
#[test]
fn v211_offline_queue_goes_on_with_local_files() {
    let rt = rt();
    let _g = rt.enter();
    let mut r = rig(&rt, false, "local");
    let mut tracks: Vec<Track> = ids('a', 3).iter().map(|i| t(i)).collect();
    tracks.push(Track { local_path: Some("C:\\musicas\\x.mp3".into()), ..t("local:1234") });
    r.ctl.on_cmd(PlayerCmd::PlayTracks { tracks, start: 0, shuffle: false, playlist_id: None });
    r.fail_loading(DNS);
    r.probe(false);
    assert!(r.waiting(), "uma sonda perdida ainda não é queda");
    r.probe(false);
    assert_eq!(r.loading_video().as_deref(), Some("local:1234"));
    assert!(!r.waiting());
}

/// A próxima se mostra morta **antes** de chegar a vez dela (pré-resolução ou
/// pré-carga): a pré-carga pula para a que toca e a transição não tem silêncio.
#[test]
fn v211_dead_next_is_replaced_before_the_transition() {
    let rt = rt();
    let _g = rt.enter();
    let mut r = rig(&rt, false, "dead-next");
    let list = ids('a', 5);
    r.play(&list, 0);
    r.sound();
    r.events();
    // A pré-resolução da 2ª e a da 3ª descobrem vídeos removidos.
    let gone = Failure::Gone(failure::Gone::Removed);
    r.ctl.on_dead(&list[3], gone);
    assert!(r.events().is_empty(), "não é a próxima: espera a vez");
    r.ctl.on_dead(&list[1], gone);
    // A pré-carga da 3ª falha ao resolver.
    r.preload_at(90, 2);
    r.ctl.on_resolved(90, 2, true, list[2].clone(), Err(anyhow::anyhow!(UNAVAILABLE)));
    assert_eq!(r.events(), [format!("Unavailable:{}", list[1]), format!("Unavailable:{}", list[2])]);
    assert_eq!(r.ctl.next_playable(true), Some(3));
    // Transição gapless direto para a 4ª.
    r.ctl.preload = None;
    r.preload_at(91, 3);
    r.ctl.on_resolved(91, 3, true, list[3].clone(), Ok(super::tests::missing_file()));
    r.ctl.on_audio(AudioEvent::Started(91));
    assert_eq!(r.current_video(), Some(list[3].clone()));
    assert_eq!(r.events(), [format!("Finished:{}", list[0]), format!("TrackChanged:{}", list[3])]);
    assert!(r.message().contains("2 faixas não tocaram: 1 removida, 1 privada"), "{}", r.message());
}

/// O caso intermitente da v2.1.0: a 1ª URL da pré-carga é recusada. Antes a URL ruim
/// continuava no cache e era tentada a cada segundo até o fim da faixa.
#[test]
fn v211_refused_preload_drops_the_url_and_backs_off() {
    let rt = rt();
    let _g = rt.enter();
    let mut r = rig(&rt, false, "preload-403");
    let list = ids('a', 3);
    r.play(&list, 0);
    r.sound();
    r.events();
    let q = r.ctl.settings.quality;
    let url = "https://rr1---sn-x.googlevideo.com/videoplayback?expire=99999999999&itag=251";
    for n in 1..=PRELOAD_TRIES {
        r.ctl.resolver.cache_for_test(&list[1], q, url);
        r.preload_at(50 + n as u64, 1);
        r.ctl.on_audio(AudioEvent::Error(50 + n as u64, REFUSED.into()));
        assert!(r.ctl.preload.is_none() && !r.ctl.resolver.is_cached(&list[1], q), "URL recusada sai do cache");
        assert_eq!(r.ctl.preload_fail.as_ref().map(|f| f.1), Some(n));
        r.ctl.preload_next();
        assert!(r.ctl.preload.is_none(), "espera antes de tentar de novo");
        if let Some(f) = r.ctl.preload_fail.as_mut() {
            f.2 = Instant::now();
        }
    }
    r.ctl.preload_next();
    assert!(r.ctl.preload.is_none(), "no máximo {PRELOAD_TRIES}; o fim da faixa tenta pelo caminho normal");
    assert!(r.events().is_empty() && r.message().is_empty(), "a atual segue tocando, sem aviso");
    assert_eq!(r.ctl.next_playable(true), Some(1), "recusada não é indisponível");
}

/// A saída de áudio que não abre não é culpa da música (v2.1.0: três músicas boas
/// puladas, pedidos do chat concluídos e "sem conexão com a internet").
#[test]
fn v211_missing_output_device_keeps_the_track() {
    let rt = rt();
    let _g = rt.enter();
    let mut r = rig(&rt, false, "no-device");
    let list = ids('a', 5);
    r.play(&list, 0);
    r.sound();
    r.events();
    for paused in [false, true] {
        r.ctl.on_audio(AudioEvent::OutputUnavailable("nenhum dispositivo de saída".into(), paused));
        assert_eq!(r.current_video(), Some(list[0].clone()));
        assert!(r.ctl.current.is_some() && r.ctl.loading.is_none() && r.events().is_empty(), "a faixa não muda");
        let msg = r.message();
        assert!(msg.contains("saída de áudio") && net::friendly(&msg) == msg, "{msg}");
    }
}

/// Plano B e retomada não perdem a posição pedida (Música ↔ Vídeo, queda no meio).
#[test]
fn v211_fallback_keeps_the_requested_position() {
    let rt = rt();
    let _g = rt.enter();
    let mut r = rig(&rt, false, "pos");
    let list = ids('a', 2);
    r.play(&list, 0);
    let l = r.ctl.loading.unwrap();
    r.ctl.pending_seek = Some((l.id, Duration::from_secs(40)));
    r.ctl.on_resolved(l.id, 0, false, list[0].clone(), Err(anyhow::anyhow!("ERROR: Requested format is not available")));
    let l2 = r.ctl.loading.expect("plano B");
    assert_ne!(l.id, l2.id);
    assert_eq!(r.ctl.pending_seek, Some((l2.id, Duration::from_secs(40))));
}

/// Cinco indisponíveis do chat com o provedor reenviando tudo a cada ciclo: cada uma é
/// tentada uma vez, o pedido bom toca e nada volta em laço.
#[test]
fn v211_chat_requests_survive_a_streak_of_dead_ones() {
    use crate::models::RequestSource::Queue as Chat;
    let rt = rt();
    let _g = rt.enter();
    let mut r = rig(&rt, true, "chat");
    let mut reqs: Vec<Track> = (0..5).map(|i| request(&format!("r{i}"), &format!("rbad000000{i}"), Chat)).collect();
    reqs.push(request("ok", "rgood000000", Chat));
    r.ctl.on_cmd(PlayerCmd::Requests(reqs.clone()));
    for i in 0..5 {
        assert_eq!(r.loading_video(), Some(format!("rbad000000{i}")));
        r.fail_loading(UNAVAILABLE);
        r.ctl.on_cmd(PlayerCmd::Requests(reqs[i + 1..].to_vec()));
    }
    assert_eq!(r.loading_video().as_deref(), Some("rgood000000"));
    r.sound();
    let ev = r.events();
    assert_eq!(ev.iter().filter(|e| e.starts_with("Unavailable:")).count(), 5, "{ev:?}");
    assert!(!ev.contains(&"Stopped".to_owned()));
}

/// Rajadas de comandos com falhas, sondas e respostas atrasadas no meio: nunca fica com
/// duas coisas acontecendo (carregando **e** esperando), e o índice é sempre válido.
#[test]
fn v211_random_failures_and_commands_keep_the_state_consistent() {
    let rt = rt();
    let _g = rt.enter();
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    let mut rnd = move |n: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % n
    };
    let errors = [UNAVAILABLE, REFUSED, RATE_LIMITED, DNS, "formato de áudio não suportado", "operation timed out"];
    for round in 0..40 {
        let mut r = rig(&rt, rnd(2) == 0, &format!("fuzz-{round}"));
        let list = ids('a', 3 + rnd(12) as usize);
        r.play(&list, 0);
        for step in 0..250 {
            match rnd(16) {
                0 => r.ctl.on_cmd(PlayerCmd::Next),
                1 => r.ctl.on_cmd(PlayerCmd::Prev),
                2 => r.ctl.on_cmd(PlayerCmd::TogglePause),
                3 => r.ctl.on_cmd(PlayerCmd::Pause),
                4 => r.ctl.on_cmd(PlayerCmd::CycleRepeat),
                5 => r.ctl.on_cmd(PlayerCmd::PlayIndex(rnd(list.len() as u64) as usize)),
                6 => r.ctl.on_cmd(PlayerCmd::ToggleShuffle),
                7 => r.ctl.on_cmd(PlayerCmd::Stop),
                8 => {
                    let ok = rnd(2) == 0;
                    r.probe(ok);
                }
                9 => {
                    let old = rnd(r.ctl.net.epoch + 1);
                    r.ctl.on_probe(old, true);
                }
                10 | 11 if r.ctl.loading.is_some() => {
                    r.sound();
                }
                12 => {
                    if let Some(c) = r.ctl.current {
                        r.ctl.on_audio(AudioEvent::Finished(c.id));
                    }
                }
                13 => {
                    if let Some(c) = r.ctl.current {
                        r.ctl.on_audio(AudioEvent::Error(c.id, errors[rnd(errors.len() as u64) as usize].into()));
                    }
                }
                _ => r.fail_loading(errors[rnd(errors.len() as u64) as usize]),
            }
            let v = r.ctl.view().clone();
            let ctx = format!("rodada {round}, passo {step}");
            assert_eq!(v.waiting.is_some(), r.ctl.net.wait.is_some(), "{ctx}");
            assert!(!(r.ctl.net.wait.is_some() && (r.ctl.loading.is_some() || r.ctl.current.is_some())), "{ctx}");
            assert!(!(r.ctl.loading.is_some() && r.ctl.current.is_some()), "{ctx}");
            assert!(v.queue.index.is_none_or(|i| i < v.queue.len()), "{ctx}");
            assert!(r.ctl.run.len() <= MAX_SKIPPED && r.ctl.failed.len() <= FAILED_CAP, "{ctx}");
        }
        // Por pior que tenha sido, um play numa faixa boa toca.
        r.ctl.on_cmd(PlayerCmd::PlayIndex(0));
        r.sound();
        assert!(r.ctl.current.is_some() && !r.waiting());
    }
}

/// Rádio/álbum: a falha de rede ao carregar a fila é um aviso legível, sem mexer no
/// que toca (`item` garante o caminho do clique num cartão).
#[test]
fn v211_queue_load_error_is_readable() {
    let rt = rt();
    let _g = rt.enter();
    let mut r = rig(&rt, true, "queue-err");
    let target = PlayTarget { video_id: None, playlist_id: Some("PLx".into()), params: None };
    r.ctl.on_cmd(PlayerCmd::PlayItem(Box::new(item(ItemKind::Playlist, None, target))));
    let epoch = r.ctl.queue_epoch;
    r.ctl.on_queue(epoch, None, Err(anyhow::anyhow!("falha de rede em music.youtube.com/next: dns error")));
    assert_eq!(r.message(), "não foi possível carregar a fila: sem conexão com a internet");
}
