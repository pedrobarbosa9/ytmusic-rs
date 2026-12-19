//! v2.1.4: a busca do clipe da faixa atual, só com **Vídeo** escolhido e à vista.
//!
//! Uma tarefa por vez, presa à faixa: trocar de faixa, voltar para **Música**, fechar a tela
//! ou ir para a bandeja a derruba, e uma resposta que já tinha saído é descartada pelo
//! número dela. Em *Música* nada existe: nem pedido, nem leitura do banco. Os critérios
//! ficam em `api::clip`.
//!
//! v2.1.5: um clipe oficial com outra duração só é **oferecido** quando a faixa chegou sozinha
//! ao modo Vídeo; o clique em **Vídeo** (ou na oferta) vale como pedido ([`Hunt::ask`]).

use std::sync::Arc;

use tokio::task::AbortHandle;

use crate::api::clip::{Boxed, Candidate, Source, Upload};
use crate::api::innertube::client::InnerTube;
use crate::audio::resolver::Resolver;
use crate::models::AudioQuality;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum State {
    #[default]
    Idle,
    Searching,
    /// v2.1.5: já se sabe qual é; o áudio dele está sendo preparado.
    Opening,
    /// Achado e entregue ao player: falta a faixa atual virar o clipe.
    Switching,
    /// v2.1.5: existe, com estes segundos a mais (ou a menos) que a música: espera o clique.
    Offer(i64),
    NotFound,
    /// Não deu para saber (rede, recusa): outro clique em **Vídeo** tenta de novo.
    Failed,
}

#[derive(Default)]
pub struct Hunt {
    track: Option<String>,
    state: State,
    /// Número da busca em curso: a resposta de outra é descartada.
    ticket: u64,
    task: Option<AbortHandle>,
    /// v2.1.5: o usuário pediu o vídeo desta faixa.
    asked: bool,
    /// v2.1.5: o pedido foi um clique na oferta: o clipe já é conhecido.
    known: bool,
}

impl Hunt {
    /// A faixa na tela é esta; outra faixa zera tudo.
    pub fn aim(&mut self, video_id: &str) {
        if self.track.as_deref() != Some(video_id) {
            self.reset();
            self.track = Some(video_id.to_owned());
        }
    }

    pub fn reset(&mut self) {
        self.stop();
        self.track = None;
        self.state = State::Idle;
        self.asked = false;
        self.known = false;
    }

    /// v2.1.5: clique em **Vídeo** (`true`) ou em **Música** com esta faixa na tela.
    pub fn ask(&mut self, video_id: &str, on: bool) {
        self.aim(video_id);
        self.known = on && matches!(self.state, State::Offer(_));
        self.asked = on;
    }

    pub fn asked(&self) -> bool {
        self.asked
    }

    /// Derruba a busca em curso. "Sem clipe" continua valendo enquanto a faixa for a mesma.
    pub fn cancel(&mut self) {
        self.stop();
        if self.state != State::NotFound {
            self.state = State::Idle;
        }
    }

    fn stop(&mut self) {
        if let Some(t) = self.task.take() {
            t.abort();
        }
    }

    pub fn state(&self) -> State {
        self.state
    }

    /// Há uma busca de verdade no ar (o `--shots` espera por ela).
    pub fn busy(&self) -> bool {
        self.task.is_some()
    }

    /// Nova busca: o número que a resposta precisa trazer. `linked` =
    /// o YouTube já informou o clipe: só falta abrir.
    pub fn start(&mut self, linked: bool) -> u64 {
        self.stop();
        self.state = if linked || self.known { State::Opening } else { State::Searching };
        self.ticket += 1;
        self.ticket
    }

    pub fn follow(&mut self, task: AbortHandle) {
        self.task = Some(task);
    }

    /// A troca desta faixa foi pedida direto (clipe já vinculado).
    pub fn switching(&mut self, video_id: &str) {
        self.aim(video_id);
        self.state = State::Switching;
    }

    /// A resposta `ticket` ainda vale? Devolve a faixa da busca e muda para `to`.
    pub fn finish(&mut self, ticket: u64, to: State) -> Option<String> {
        if !matches!(self.state, State::Searching | State::Opening) || ticket != self.ticket {
            return None;
        }
        self.task = None;
        self.state = to;
        self.track.clone()
    }

    /// `--shots` e testes: só o desenho.
    pub fn pretend(&mut self, video_id: &str, state: State) {
        self.aim(video_id);
        self.state = state;
    }
}

impl Drop for Hunt {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Busca no YouTube Music e resolução pelo yt-dlp.
pub struct Live {
    pub api: Arc<InnerTube>,
    pub resolver: Arc<Resolver>,
    pub quality: AudioQuality,
}

impl Source for Live {
    fn search(&self, query: String) -> Boxed<Vec<Candidate>> {
        let api = self.api.clone();
        Box::pin(async move { api.clip_search(&query).await })
    }

    fn upload(&self, video_id: String) -> Boxed<Upload> {
        let api = self.api.clone();
        Box::pin(async move { api.video_upload(&video_id).await })
    }

    fn prepare(&self, video_id: String) -> Boxed<()> {
        let (api, resolver, quality) = (self.api.clone(), self.resolver.clone(), self.quality);
        Box::pin(async move {
            let session = api.session();
            resolver.resolve_ahead(api.http(), &video_id, quality, session.as_deref()).await.map(|_| ())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::clip;
    use crate::cache::store::Store;
    use crate::models::{ArtistRef, Track};
    use std::time::{Duration, Instant};

    /// v2.1.5: o pedido é da faixa (sobrevive a uma busca derrubada, não à troca de faixa), e
    /// o clique na oferta só abre, sem "procurando".
    #[test]
    fn v215_a_request_belongs_to_its_track() {
        let mut h = Hunt::default();
        h.aim("a");
        assert_eq!((h.start(false), h.state(), h.asked()), (1, State::Searching, false));
        assert_eq!(h.finish(1, State::Offer(42)).as_deref(), Some("a"));
        assert_eq!(h.finish(1, State::Switching), None, "a mesma resposta duas vezes");
        h.ask("a", true);
        h.cancel();
        assert_eq!((h.start(false), h.state(), h.asked()), (2, State::Opening, true));
        assert_eq!(h.finish(2, State::Switching).as_deref(), Some("a"));
        h.ask("a", true);
        h.cancel();
        assert_eq!((h.start(false), h.state()), (3, State::Searching));
        h.cancel();
        assert!(h.asked(), "a janela foi para a bandeja e voltou");
        h.aim("b");
        assert_eq!((h.start(false), h.state(), h.asked()), (4, State::Searching, false));
        h.ask("b", false);
        assert!(!h.asked());
        assert_eq!((h.start(true), h.state()), (5, State::Opening), "vinculado pelo YouTube");
    }

    /// O caminho inteiro sem conta: busca, conferência e áudio resolvido pelo yt-dlp. A segunda
    /// vez sai do banco e da URL em cache. `cargo test live_v214_ready -- --ignored --nocapture`
    #[test]
    #[ignore = "rede e yt-dlp: clipe real pronto para tocar, sem conta"]
    fn live_v214_ready() {
        let store = Arc::new(Store::in_memory(1).unwrap());
        let api = Arc::new(InnerTube::new(crate::api::build_http_client().unwrap(), "pt", "BR"));
        let src: Arc<dyn Source> = Arc::new(Live { api, resolver: Arc::new(Resolver::new(store.clone())), quality: AudioQuality::Medium });
        let by = vec![ArtistRef { name: "Avenged Sevenfold".into(), id: Some("UCJls2FMEbRYxi28jcuKe2vA".into()) }];
        let song = Track { video_id: "LOQ3pKnbC5U".into(), title: "The Stage".into(), artist: "Avenged Sevenfold".into(), artists: by, ..Default::default() };
        let rt = tokio::runtime::Runtime::new().unwrap();
        for (round, limit) in [("1ª vez", 40_000), ("do cache", 2_500)] {
            let t = Instant::now();
            let clip = rt.block_on(clip::ready(src.clone(), store.clone(), song.clone(), Duration::from_secs(513), true)).unwrap();
            let clip::Answer::Clip(clip) = clip else { panic!("clipe oficial: {clip:?}") };
            println!("{round}: {} em {} ms", clip.video_id, t.elapsed().as_millis());
            assert_eq!(clip.video_id, "fBYVlFXsEME");
            assert!(t.elapsed() < Duration::from_millis(limit), "{round}");
        }
    }

    /// (etapa, início, fim), em ms desde o clique.
    type Laps = Arc<std::sync::Mutex<Vec<(&'static str, u128, u128)>>>;

    /// Cronometra cada pedido da busca.
    struct Timed {
        live: Live,
        t0: Instant,
        log: Laps,
    }

    impl Timed {
        fn lap<T: Send + 'static>(&self, what: &'static str, f: Boxed<T>) -> Boxed<T> {
            let (t0, log) = (self.t0, self.log.clone());
            Box::pin(async move {
                let a = t0.elapsed().as_millis();
                let r = f.await;
                log.lock().unwrap().push((what, a, t0.elapsed().as_millis()));
                r
            })
        }
    }

    impl Source for Timed {
        fn search(&self, query: String) -> Boxed<Vec<Candidate>> {
            self.lap("busca", self.live.search(query))
        }
        fn upload(&self, id: String) -> Boxed<Upload> {
            self.lap("conferência", self.live.upload(id))
        }
        fn prepare(&self, id: String) -> Boxed<()> {
            self.lap("yt-dlp + URL", self.live.prepare(id))
        }
    }

    /// Tempo da primeira busca por etapa, sem conta, até o primeiro quadro do clipe.
    /// `cargo test --release live_v215_stages -- --ignored --nocapture` (`YTM_CLIP_SONG` = só uma)
    #[test]
    #[ignore = "rede e yt-dlp: cronômetro da busca do clipe, sem conta"]
    fn live_v215_stages() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let api = Arc::new(InnerTube::new(crate::api::build_http_client().unwrap(), "pt", "BR"));
        let one = std::env::var("YTM_CLIP_SONG").ok();
        let songs = ["Rick Astley Never Gonna Give You Up", "Michael Jackson Billie Jean", "Linkin Park In the End", "Survivor Eye of the Tiger", "AC/DC Thunderstruck", "Avenged Sevenfold The Stage"];
        let mut totals = Vec::new();
        for q in one.as_deref().map_or(songs.to_vec(), |q| vec![q]) {
            let store = Arc::new(Store::in_memory(1).unwrap());
            let resolver = Arc::new(Resolver::new(store.clone()));
            resolver.set_want_video(true);
            let found = rt.block_on(api.search(q, Some("EgWKAQIIAWoMEA4QChADEAQQCRAF"))).unwrap();
            let id = found.items.iter().find_map(|i| i.video_id.clone()).expect("música");
            let info = rt.block_on(api.watch_queue(Some(&id), None, None)).unwrap();
            let t = info.tracks.into_iter().find(|t| t.video_id == id).expect("faixa");
            let d = t.duration.unwrap();
            let log = Laps::default();
            let live = Live { api: api.clone(), resolver: resolver.clone(), quality: AudioQuality::Medium };
            let t0 = Instant::now();
            let src: Arc<dyn Source> = Arc::new(Timed { live, t0, log: log.clone() });
            let clip = rt.block_on(clip::ready(src, store.clone(), t, d, true));
            let total = t0.elapsed().as_millis();
            println!("\n{q}: {} em {total} ms, yt-dlp {}x", match &clip {
                Ok(clip::Answer::Clip(c)) => c.video_id.clone(),
                Ok(other) => format!("{other:?}"),
                Err(e) => crate::util::redact::error(e),
            }, resolver.runs());
            for (what, a, b) in log.lock().unwrap().iter() {
                println!("    {what}: {a} → {b} ({} ms)", b - a);
            }
            let Ok(clip::Answer::Clip(c)) = clip else { continue };
            totals.push(total);
            // Daqui em diante tudo está em cache: o áudio (medido à parte) e o vídeo.
            let online = Arc::new(crate::video::Online { resolver: resolver.clone(), api: api.clone() });
            let clock: crate::video::ClockFn = Arc::new(|_| Some(crate::video::Clock { pos_ms: 60_000, playing: true, speed: 1.0, slot: 1 }));
            let mut v = crate::video::Video::new(rt.handle().clone(), online, clock, Arc::new(|| {}));
            let t1 = Instant::now();
            v.show(Some((&c.video_id, 720)));
            while v.phase() != crate::video::Phase::Playing && t1.elapsed() < Duration::from_secs(30) {
                std::thread::sleep(Duration::from_millis(5));
            }
            println!("    1º quadro do vídeo: {} ms depois da troca ({:?}), yt-dlp {}x", t1.elapsed().as_millis(), v.phase(), resolver.runs());
        }
        totals.sort_unstable();
        println!("\nmediana {} ms, {totals:?}", totals[totals.len() / 2]);
    }
}
