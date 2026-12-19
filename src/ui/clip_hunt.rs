//! v2.1.4: a busca do clipe da faixa atual, só com **Vídeo** escolhido e à vista.
//!
//! Uma tarefa por vez, presa à faixa: trocar de faixa, voltar para **Música**, fechar a tela
//! ou ir para a bandeja a derruba, e uma resposta que já tinha saído é descartada pelo
//! número dela. Em *Música* nada existe: nem pedido, nem leitura do banco. Os critérios
//! ficam em `api::clip`.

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
    /// Achado e entregue ao player: falta a faixa atual virar o clipe.
    Switching,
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

    /// Nova busca: o número que a resposta precisa trazer.
    pub fn start(&mut self) -> u64 {
        self.stop();
        self.state = State::Searching;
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
        if self.state != State::Searching || ticket != self.ticket {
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
            let clip = rt.block_on(clip::ready(src.clone(), store.clone(), song.clone(), Duration::from_secs(513))).unwrap().expect("clipe oficial");
            println!("{round}: {} em {} ms", clip.video_id, t.elapsed().as_millis());
            assert_eq!(clip.video_id, "fBYVlFXsEME");
            assert!(t.elapsed() < Duration::from_millis(limit), "{round}");
        }
    }
}
