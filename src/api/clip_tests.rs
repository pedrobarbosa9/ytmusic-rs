//! v2.1.4: correspondência do clipe. Os casos vêm de respostas reais de 18/12/2026.
//!
//! `cargo test v214_` · ao vivo e sem conta:
//! `cargo test --release live_v214 -- --ignored --nocapture --test-threads=1`

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use serde_json::json;

use super::*;
use crate::api::innertube::parser;

/// Sem rede: o padrão dos testes do app inteiro.
pub(crate) struct Offline;

impl Source for Offline {
    fn search(&self, _: String) -> Boxed<Vec<Candidate>> {
        Box::pin(async { Err(anyhow!("sem rede no teste")) })
    }
    fn upload(&self, _: String) -> Boxed<Upload> {
        Box::pin(async { Err(anyhow!("sem rede no teste")) })
    }
    fn prepare(&self, _: String) -> Boxed<()> {
        Box::pin(async { Err(anyhow!("sem rede no teste")) })
    }
}

/// Catálogo de mentira que conta os pedidos. A busca espera `gate` (quando há) para
/// responder: é assim que os testes do app criam a resposta atrasada.
#[derive(Default)]
pub(crate) struct Fake {
    pub list: Mutex<Vec<Candidate>>,
    pub uploads: Mutex<HashMap<String, Upload>>,
    /// Texto do erro da etapa: `search`, `upload` ou `prepare`.
    pub fail: Mutex<HashMap<&'static str, String>>,
    pub gate: Mutex<Option<Arc<tokio::sync::Semaphore>>>,
    pub searches: AtomicUsize,
    pub checks: AtomicUsize,
    pub prepared: Mutex<Vec<String>>,
}

impl Fake {
    pub fn with(c: Candidate, up: Upload) -> Arc<Self> {
        let f = Self::default();
        f.add(c, up);
        Arc::new(f)
    }

    pub fn add(&self, c: Candidate, up: Upload) {
        self.uploads.lock().unwrap().insert(c.video_id.clone(), up);
        self.list.lock().unwrap().push(c);
    }

    fn error(&self, step: &str) -> Option<anyhow::Error> {
        self.fail.lock().unwrap().get(step).map(|m| anyhow!(m.clone()))
    }

    pub fn calls(&self) -> (usize, usize, usize) {
        (self.searches.load(Ordering::SeqCst), self.checks.load(Ordering::SeqCst), self.prepared.lock().unwrap().len())
    }
}

impl Source for Fake {
    fn search(&self, _: String) -> Boxed<Vec<Candidate>> {
        self.searches.fetch_add(1, Ordering::SeqCst);
        let r = self.error("search").map_or_else(|| Ok(self.list.lock().unwrap().clone()), Err);
        let gate = self.gate.lock().unwrap().clone();
        Box::pin(async move {
            if let Some(g) = gate {
                g.acquire().await.unwrap().forget();
            }
            r
        })
    }
    fn upload(&self, id: String) -> Boxed<Upload> {
        self.checks.fetch_add(1, Ordering::SeqCst);
        let r = self.error("upload").map_or_else(|| Ok(self.uploads.lock().unwrap()[&id].clone()), Err);
        Box::pin(async move { r })
    }
    fn prepare(&self, id: String) -> Boxed<()> {
        self.prepared.lock().unwrap().push(id);
        let r = self.error("prepare").map_or(Ok(()), Err);
        Box::pin(async move { r })
    }
}

fn artists(list: &[(&str, &str)]) -> Vec<ArtistRef> {
    list.iter().map(|(n, id)| ArtistRef { name: (*n).into(), id: (!id.is_empty()).then(|| (*id).to_owned()) }).collect()
}

fn secs(s: u64) -> Duration {
    Duration::from_secs(s)
}

fn song(title: &str, by: &[(&str, &str)], s: u64) -> Track {
    let names: Vec<&str> = by.iter().map(|a| a.0).collect();
    Track { video_id: "ssssssssss1".into(), title: title.into(), artist: names.join(", "), artists: artists(by), duration: Some(secs(s)), ..Default::default() }
}

fn video(id: &str, title: &str, by: &[(&str, &str)], s: u64) -> Candidate {
    Candidate { video_id: id.into(), title: title.into(), artists: artists(by), duration: Some(secs(s)), thumbnail: None, omv: true }
}

fn upload(title: &str, channel: &str, badge: Badge) -> Upload {
    Upload { title: title.into(), channel: channel.into(), badge }
}

/// [`find`] e [`cached`] sem adiantar nada.
async fn seek(src: &dyn Source, t: &Track, d: Duration) -> Result<Option<Track>> {
    find(src, t, d, &mut |_, _| {}).await
}

async fn keep(src: &dyn Source, s: &Store, t: &Track, d: Duration) -> Result<Option<Track>> {
    cached(src, s, t, d, &mut |_, _| {}).await
}

/// Os dois passos num candidato só.
fn judge(t: &Track, c: &Candidate, up: &Upload) -> Result<(), Reject> {
    let s = Song::of(t, t.duration.unwrap()).expect("faixa com dados");
    screen(&s, c)?;
    confirm(&s, up)?;
    if feats_are_there(&s, c, up) { Ok(()) } else { Err(Reject::OtherTitle) }
}

fn block<T>(f: impl Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(f)
}

const A7X: (&str, &str) = ("Avenged Sevenfold", "UCJls2FMEbRYxi28jcuKe2vA");
const WEEKND: (&str, &str) = ("The Weeknd", "UCweeknd");

fn the_stage() -> Track {
    song("The Stage", &[A7X], 513)
}

/// Clipes oficiais de verdade, com os títulos e canais como o YouTube os devolve.
#[test]
fn v214_accepts_the_official_clip() {
    use Badge::{Artist, Verified};
    type Case = (&'static str, &'static [(&'static str, &'static str)], u64, &'static str, u64, &'static str, &'static str, Badge);
    let cases: &[Case] = &[
        ("The Stage", &[A7X], 513, "The Stage", 511, "Avenged Sevenfold - The Stage", "Avenged Sevenfold", Artist),
        ("Never Gonna Give You Up", &[("Rick Astley", "UCr")], 214, "Never Gonna Give You Up", 214, "Rick Astley - Never Gonna Give You Up (Official Video) (4K Remaster)", "Rick Astley", Artist),
        ("In the End", &[("Linkin Park", "UClp")], 217, "In the End", 219, "In The End [Official HD Music Video] - Linkin Park", "Linkin Park", Artist),
        ("Bohemian Rhapsody", &[("Queen", "UCq")], 355, "Bohemian Rhapsody", 360, "Queen – Bohemian Rhapsody (Official Video Remastered)", "Queen Official", Artist),
        ("Lose Yourself", &[("Eminem", "UCe")], 323, "Lose Yourself", 328, "Eminem - Lose Yourself", "EminemMusic", Artist),
        ("Eye of the Tiger", &[("Survivor", "UCs")], 244, "Eye Of The Tiger", 245, "Survivor - Eye Of The Tiger (Official HD Video)", "Survivor Band", Artist),
        ("Du hast", &[("Rammstein", "UCra")], 235, "Rammstein - Du Hast (Official 4K Video)", 236, "Rammstein - Du Hast (Official 4K Video)", "Rammstein Official", Artist),
        ("Anna Júlia", &[("Los Hermanos", "UCh")], 213, "Anna Júlia", 212, "Los Hermanos - Anna Júlia (Video Clipe)", "Los Hermanos", Artist),
        ("Lemon", &[("Kenshi Yonezu", "UCk")], 257, "Lemon", 259, "米津玄師  Kenshi Yonezu  - Lemon", "Kenshi Yonezu  米津玄師", Artist),
        ("夜に駆ける", &[("YOASOBI", "UCy")], 262, "夜に駆ける", 262, "YOASOBI「夜に駆ける」 Official Music Video", "Ayase / YOASOBI", Artist),
        ("Dynamite", &[("BTS (방탄소년단)", "UCb")], 200, "Dynamite", 203, "BTS (방탄소년단) 'Dynamite' Official MV", "HYBE LABELS", Verified),
        ("Mulher de fases", &[("Raimundos", "UCrm")], 214, "Mulher de fases", 217, "Raimundos - Mulher de Fases (Clipe Oficial)", "Warner Music Brasil", Verified),
        ("Iron Maiden", &[("Iron Maiden", "UCim")], 216, "Iron Maiden", 216, "Iron Maiden - Iron Maiden (Official Video)", "Iron Maiden", Artist),
        ("Stairway to Heaven (2012 Remaster)", &[("Led Zeppelin", "UCl")], 483, "Stairway To Heaven", 483, "Led Zeppelin - Stairway To Heaven (Official Video)", "Led Zeppelin", Artist),
        ("Despacito", &[("Luis Fonsi", "UCf"), ("Daddy Yankee", "UCd")], 229, "Despacito", 229, "Luis Fonsi - Despacito ft. Daddy Yankee", "Luis Fonsi", Artist),
        ("Another Brick in the Wall, Pt. 2", &[("Pink Floyd", "UCp")], 239, "Another Brick in the Wall, Pt. 2", 240, "Pink Floyd - Another Brick In The Wall, Pt. 2 (Official Music Video)", "Pink Floyd", Artist),
        // O termo já está na faixa: a gravação ao vivo tem o clipe ao vivo dela.
        ("Infiel (Ao Vivo)", &[("Marília Mendonça", "UCmm")], 205, "Infiel (Ao Vivo)", 210, "Marília Mendonça - Infiel (Ao Vivo) (Clipe Oficial)", "Marília Mendonça", Artist),
        ("Live and Let Die", &[("Wings", "UCw")], 193, "Live and Let Die", 193, "Wings - Live And Let Die (Official Music Video)", "Wings", Artist),
    ];
    let mut wrong = Vec::new();
    for (title, by, s, t2, s2, original, channel, badge) in cases {
        let r = judge(&song(title, by, *s), &video("vvvvvvvvvv1", t2, by, *s2), &upload(original, channel, *badge));
        match *title {
            // "Ayase / YOASOBI" não é só o nome da dupla: na dúvida, sem clipe.
            "夜に駆ける" => assert_eq!(r, Err(Reject::Channel)),
            _ if r.is_err() => wrong.push((title, r)),
            _ => {}
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// O que nunca pode passar. Os dois primeiros blocos são reais: o YouTube Music marca esses
/// vídeos como clipe oficial (`OMV`) do artista, com o título limpo.
#[test]
fn v214_rejects_everything_else() {
    use Badge::{Artist, None as NoBadge, Verified};
    let t = the_stage();
    let ok = video("vvvvvvvvvv1", "The Stage", &[A7X], 511);
    let up = upload("Avenged Sevenfold - The Stage", "Avenged Sevenfold", Artist);
    assert_eq!(judge(&t, &ok, &up), Ok(()), "a base dos casos passa");

    // Envios de terceiros com cara de clipe oficial.
    for (title, by, original, channel, badge) in [
        ("Vamos Fugir", ("Skank", "UCsk"), "Vamos Fugir- Skank", "melódica", NoBadge),
        ("In the End", ("Linkin Park", "UClp"), "Linkin Park – In The End [Official Video]", "Song des Tages", NoBadge),
        ("Envolver", ("Anitta", "UCan"), "Anitta - Envolver", "LatinHype", NoBadge),
        ("Mulher de fases", ("Raimundos", "UCrm"), "Raimundos - Mulher de Fases", "Raimundos Não Oficial", NoBadge),
        ("Eye of the Tiger", ("Survivor", "UCs"), "Survivor - Eye Of The Tiger", "RockHype", NoBadge),
        // Nome igual ao do artista, sem o selo.
        ("Anna Júlia", ("Los Hermanos", "UCh"), "Los hermanos - Anna Júlia", "Los Hermanos", NoBadge),
        // Verificado, mas nem artista nem gravadora.
        ("Don't Stop Me Now", ("Queen", "UCq"), "Queen - Don't Stop Me Now (Official Video)", "sweetblue.", Verified),
        // Selo de artista, de outro artista.
        ("Creep", ("Radiohead", "UCrh"), "Radiohead - Creep", "Scary Pockets", Artist),
        // Gravadora que não diz que é o clipe oficial.
        ("Mulher de fases", ("Raimundos", "UCrm"), "Raimundos - Mulher de Fases", "Warner Music Brasil", Verified),
    ] {
        let r = judge(&song(title, &[by], 210), &video("vvvvvvvvvv1", title, &[by], 210), &upload(original, channel, badge));
        assert_eq!(r, Err(Reject::Channel), "{channel}: {original}");
    }

    // Do canal oficial, mas outra coisa: só o título original conta.
    for (original, want) in [
        ("The Weeknd - Blinding Lights (Official Lyric Video)", Reject::Version("lyric")),
        ("The Weeknd - Blinding Lights (Time100 Live Performance)", Reject::Version("live")),
        ("The Weeknd - \"Blinding Lights\" (Live on Saturday Night Live / 2020)", Reject::Version("live")),
        ("The Weeknd - Blinding Lights (Official Audio)", Reject::Version("audio")),
        ("The Weeknd, ROSALÍA - Blinding Lights (Remix) (Official Video)", Reject::Version("remix")),
        ("The Weeknd - Blinding Lights (Official Visualizer)", Reject::Version("visualizer")),
        ("The Weeknd performs “Blinding Lights” | Hello 2021", Reject::OtherTitle),
        ("The Weeknd - Blinding Lights (Dance Practice)", Reject::OtherTitle),
        ("The Weeknd - Save Your Tears (Official Music Video)", Reject::OtherTitle),
    ] {
        let t = song("Blinding Lights", &[WEEKND], 202);
        let r = judge(&t, &video("vvvvvvvvvv1", "Blinding Lights", &[WEEKND], 204), &upload(original, "The Weeknd", Artist));
        assert_eq!(r, Err(want), "{original}");
    }

    // Na própria linha da busca (nem chega a conferir o canal).
    let with = |f: &dyn Fn(&mut Candidate)| {
        let mut c = ok.clone();
        f(&mut c);
        judge(&t, &c, &up)
    };
    assert_eq!(with(&|c| c.omv = false), Err(Reject::NotOmv), "UGC, mesmo com tudo igual");
    assert_eq!(with(&|c| c.video_id = t.video_id.clone()), Err(Reject::NotOmv));
    assert_eq!(with(&|c| c.title = "Until the End".into()), Err(Reject::OtherTitle), "outra música do mesmo artista");
    assert_eq!(with(&|c| c.title = "The Stage of Love".into()), Err(Reject::OtherTitle));
    assert_eq!(with(&|c| c.title = "Stage".into()), Err(Reject::OtherTitle));
    assert_eq!(with(&|c| c.artists = artists(&[("Fatin Majidi", "UCoutro")])), Err(Reject::OtherArtist), "a mesma música, de outro artista");
    assert_eq!(with(&|c| c.artists = artists(&[("Avenged Sevenfold", "UChomonimo")])), Err(Reject::OtherArtist), "homônimo com outro canal");
    assert_eq!(with(&|c| c.artists = artists(&[A7X, ("Outro Convidado", "UCx")])), Err(Reject::OtherArtist), "convidado que a faixa não cita");
    assert_eq!(with(&|c| c.artists.clear()), Err(Reject::OtherArtist));
    for (s, dif) in [(240, -273), (384, -129), (634, 121), (3600, 3087)] {
        assert_eq!(with(&|c| c.duration = Some(secs(s))), Err(Reject::Duration(Some(dif))));
    }
    assert_eq!(with(&|c| c.duration = None), Err(Reject::Duration(None)));
}

/// Cada termo da lista derruba o candidato, no título da busca ou no original; se a faixa já
/// o tem, vale. "Alive" não é "live" e "Edition" não é "edit".
#[test]
fn v214_divergent_versions() {
    let up = |t: &str| upload(t, "Avenged Sevenfold", Badge::Artist);
    for term in [
        "Live", "Ao Vivo", "Cover", "Remix", "Acoustic", "Acústico", "Karaoke", "Instrumental", "Slowed", "Reverb", "Nightcore", "Sped Up", "8D",
        "Lyric", "Lyrics", "Legendado", "Reaction", "React", "Review", "Tutorial", "Lesson", "Guitar", "Drum", "Bass", "Tab", "Teaser", "Trailer",
        "Shorts", "Making Of", "Behind The Scenes", "Parody", "Demo", "Extended", "Tiny Desk", "Mashup", "Edit",
    ] {
        let (plain, title) = (the_stage(), format!("The Stage ({term})"));
        let versioned = song(&title, &[A7X], 513);
        let (c, v) = (video("vvvvvvvvvv1", "The Stage", &[A7X], 511), video("vvvvvvvvvv1", &title, &[A7X], 511));
        assert!(matches!(judge(&plain, &v, &up("Avenged Sevenfold - The Stage")), Err(Reject::Version(_))), "{term} na busca");
        assert!(matches!(judge(&plain, &c, &up(&format!("Avenged Sevenfold - {title}"))), Err(Reject::Version(_))), "{term} no original");
        assert!(matches!(judge(&plain, &c, &up(&format!("Avenged Sevenfold - The Stage {}", term.to_uppercase()))), Err(Reject::Version(_))), "{term} solto");
        assert_eq!(judge(&versioned, &v, &up(&format!("Avenged Sevenfold - {title}"))), Ok(()), "{term} já está na faixa");
        assert_eq!(judge(&versioned, &c, &up("Avenged Sevenfold - The Stage")), Err(Reject::OtherTitle), "a faixa é {term}, o clipe não");
    }
    for title in ["Buried Alive", "Deliverance", "Edition", "Discovery", "Basses"] {
        let r = judge(&song(title, &[A7X], 400), &video("vvvvvvvvvv1", title, &[A7X], 400), &up(&format!("Avenged Sevenfold - {title} (Official Video)")));
        assert_eq!(r, Ok(()), "{title}");
    }
    // O termo na faixa não libera a versão ao vivo dela.
    let t = song("Live and Let Die", &[("Wings", "UCw")], 193);
    let c = video("vvvvvvvvvv1", "Live and Let Die", &[("Wings", "UCw")], 193);
    let r = judge(&t, &c, &upload("Wings - Live And Let Die (Live)", "Wings", Badge::Artist));
    assert_eq!(r, Err(Reject::OtherTitle));
}

/// Participações: as da faixa precisam aparecer no clipe, e o clipe não pode trazer outra.
#[test]
fn v214_featured_artists() {
    let dua = ("Dua Lipa", "UCdl");
    let plain = song("Levitating", &[dua], 203);
    let feat = song("Levitating (feat. DaBaby)", &[dua], 203);
    let c = |t: &str, by: &[(&str, &str)]| video("vvvvvvvvvv1", t, by, 203);
    let up = |t: &str| upload(t, "Dua Lipa", Badge::Artist);
    let with_dababy = "Dua Lipa - Levitating Featuring DaBaby (Official Music Video)";
    assert_eq!(judge(&feat, &c("Levitating (feat. DaBaby)", &[dua]), &up(with_dababy)), Ok(()));
    assert_eq!(judge(&feat, &c("Levitating (part. DaBaby)", &[dua, ("DaBaby", "UCdb")]), &up(with_dababy)), Ok(()));
    assert_eq!(judge(&feat, &c("Levitating", &[dua]), &up("Dua Lipa - Levitating (Official Music Video)")), Err(Reject::OtherTitle), "sem o DaBaby é outra gravação");
    assert_eq!(judge(&plain, &c("Levitating (part. DaBaby)", &[dua]), &up(with_dababy)), Err(Reject::OtherTitle));
    assert_eq!(judge(&plain, &c("Levitating", &[dua]), &up(with_dababy)), Err(Reject::OtherTitle));
    // "Part 2" é a parte da música, não participação.
    let t = Title::of("Another Brick in the Wall (Part 2)");
    assert_eq!((t.core.join(" "), t.feats.len()), ("another brick in the wall part 2".to_owned(), 0));
    assert_eq!(Title::of("Vai malandra (part. DJ Yuri Martins e Tropkillaz)").feats.join(" "), "dj yuri martins e tropkillaz");
}

/// Leitura de títulos: só o que é neutro sai, e um título só de palavras neutras fica.
#[test]
fn v214_titles() {
    for (s, want) in [
        ("The Stage [HD]", "the stage"),
        ("Smells Like Teen Spirit (Official Music Video) [Explicit]", "smells like teen spirit"),
        ("Time - 2011 Remaster", "time"),
        ("Ação (Remasterizado 2008)", "acao"),
        ("1979 (Remastered 2012)", "1979"),
        ("Summer of '69", "summer of 69"),
        ("Don’t Stop Me Now", "dont stop me now"),
        ("Primeiros Erros (Chove) (Ao Vivo)", "primeiros erros chove ao vivo"),
        ("Video", "video"),
        ("Video Games (Official Video)", "video games"),
        ("Wonderwall 2014", "wonderwall 2014"),
        ("Song (2014)", "song 2014"),
        ("Wall (Part II) (M/V)", "wall part ii"),
        ("a (b [c] d) e", "a b c d e"),
        (")(][", ""),
        ("", ""),
    ] {
        assert_eq!(Title::of(s).core.join(" "), want, "{s}");
    }
}

fn source(list: &[(Candidate, Upload)]) -> Fake {
    let f = Fake::default();
    for (c, up) in list {
        f.add(c.clone(), up.clone());
    }
    f
}

/// Um só confirmado = ele. Dois = só se um deles disser "clipe oficial" e o outro não;
/// empate de verdade, nenhum ou candidatos demais = sem clipe.
#[test]
fn v214_ambiguity_means_no_clip() {
    let t = the_stage();
    let up = |s: &str| upload(s, "Avenged Sevenfold", Badge::Artist);
    let (plain, official) = (up("Avenged Sevenfold - The Stage"), up("Avenged Sevenfold - The Stage (Official Music Video)"));
    let c = |i: usize| video(&format!("vvvvvvvvvv{i}"), "The Stage", &[A7X], 511);
    let id = |list: &[(Candidate, Upload)]| block(seek(&source(list), &t, secs(513))).unwrap().map(|t| t.video_id);
    assert_eq!(id(&[]), None);
    assert_eq!(id(&[(c(1), plain.clone())]).as_deref(), Some("vvvvvvvvvv1"));
    assert_eq!(id(&[(c(1), plain.clone()), (c(2), official.clone())]).as_deref(), Some("vvvvvvvvvv2"));
    assert_eq!(id(&[(c(1), official.clone()), (c(2), official.clone())]), None, "dois oficiais iguais");
    assert_eq!(id(&[(c(1), plain.clone()), (c(2), plain.clone())]), None);
    let fan = upload("Avenged Sevenfold - The Stage (Official Music Video)", "Canal de fã", Badge::None);
    assert_eq!(id(&[(c(1), fan.clone()), (c(2), plain.clone())]).as_deref(), Some("vvvvvvvvvv2"), "o de fã nem conta");
    assert_eq!(id(&[(c(1), plain.clone()), (c(1), plain.clone())]).as_deref(), Some("vvvvvvvvvv1"), "linha repetida");
    let many: Vec<_> = (1..=7).map(|i| (c(i), if i == 1 { plain.clone() } else { fan.clone() })).collect();
    let f = source(&many);
    assert_eq!(block(seek(&f, &t, secs(513))).unwrap(), None);
    assert_eq!(f.calls(), (1, 0, 0), "candidatos demais: nem confere");
    // Faixa sem artista ou sem duração: não há o que conferir, nem pedido.
    let f = source(&[(c(1), plain)]);
    let nobody = Track { title: "The Stage".into(), ..Default::default() };
    assert_eq!(block(seek(&f, &nobody, secs(513))).unwrap(), None);
    assert_eq!(block(seek(&f, &t, Duration::ZERO)).unwrap(), None);
    assert_eq!(f.calls(), (0, 0, 0));
}

/// Achado e "nenhum" ficam guardados; erro em qualquer etapa, nunca. "Nenhum" vence em 14
/// dias, o achado em 90, e mudar os critérios invalida os dois.
#[test]
fn v214_cache_never_keeps_a_failure() {
    let t = the_stage();
    let good = || Fake::with(video("vvvvvvvvvv1", "The Stage", &[A7X], 511), upload("Avenged Sevenfold - The Stage", "Avenged Sevenfold", Badge::Artist));
    let run = |f: &Fake, s: &Store| block(keep(f, s, &t, secs(513)));
    for (step, msg) in [
        ("search", "InnerTube /search respondeu HTTP 429: "),
        ("search", "InnerTube /search respondeu HTTP 403: "),
        ("search", "falha de rede em music.youtube.com/search: operation timed out"),
        ("upload", "InnerTube /next respondeu HTTP 429: "),
        ("upload", "o YouTube não informou o canal do vídeo"),
    ] {
        let (f, s) = (good(), Store::in_memory(1).unwrap());
        f.fail.lock().unwrap().insert(step, msg.into());
        assert!(run(&f, &s).is_err(), "{step}: {msg}");
        assert_eq!(s.clip_get(&t.video_id, RULES), None, "{step}: {msg} não vira \"sem clipe\"");
        f.fail.lock().unwrap().clear();
        assert_eq!(run(&f, &s).unwrap().unwrap().video_id, "vvvvvvvvvv1", "a tentativa seguinte acha");
        assert_eq!(f.searches.load(Ordering::SeqCst), 2);
    }
    // Uma conferência que falha deixa tudo desconhecido, mesmo com outro candidato aceito.
    struct Half(Arc<Fake>);
    impl Source for Half {
        fn search(&self, q: String) -> Boxed<Vec<Candidate>> {
            self.0.search(q)
        }
        fn upload(&self, id: String) -> Boxed<Upload> {
            if id.ends_with('2') { Box::pin(async { Err(anyhow!("InnerTube /next respondeu HTTP 503: ")) }) } else { self.0.upload(id) }
        }
        fn prepare(&self, id: String) -> Boxed<()> {
            self.0.prepare(id)
        }
    }
    let f = good();
    f.add(video("vvvvvvvvvv2", "The Stage", &[A7X], 513), Upload::default());
    assert!(block(seek(&Half(f), &t, secs(513))).is_err());

    let (f, s) = (good(), Store::in_memory(1).unwrap());
    let clip = run(&f, &s).unwrap().unwrap();
    assert!(clip.is_video && clip.artist == "Avenged Sevenfold" && clip.duration == Some(secs(511)));
    assert_eq!(run(&f, &s).unwrap().unwrap(), clip);
    assert_eq!(f.calls(), (1, 1, 0), "a segunda vez não vai à rede");
    assert_eq!(s.clip_get(&t.video_id, RULES + 1), None, "critérios novos: busca de novo");
    s.clip_age_for_test(&t.video_id, 89 * 86_400);
    assert!(s.clip_get(&t.video_id, RULES).is_some());
    s.clip_age_for_test(&t.video_id, 2 * 86_400);
    assert_eq!(s.clip_get(&t.video_id, RULES), None);

    let (f, s) = (Fake::default(), Store::in_memory(1).unwrap());
    assert_eq!(run(&f, &s).unwrap(), None);
    assert_eq!(s.clip_get(&t.video_id, RULES), Some(None));
    assert_eq!(run(&f, &s).unwrap(), None);
    assert_eq!(f.calls(), (1, 0, 0));
    s.clip_age_for_test(&t.video_id, 13 * 86_400);
    assert_eq!(s.clip_get(&t.video_id, RULES), Some(None));
    s.clip_age_for_test(&t.video_id, 2 * 86_400);
    assert_eq!(s.clip_get(&t.video_id, RULES), None, "nova tentativa depois de 14 dias");
}

/// Clipe que não abre: fora do ar = sem clipe (e guardado assim); rede ou recusa = tenta de
/// novo depois, com o achado mantido. O clipe vinculado pelo YouTube não passa pela busca.
#[test]
fn v214_clip_must_be_playable() {
    let t = the_stage();
    let good = || Fake::with(video("vvvvvvvvvv1", "The Stage", &[A7X], 511), upload("Avenged Sevenfold - The Stage", "Avenged Sevenfold", Badge::Artist));
    let run = |f: &Arc<Fake>, s: &Arc<Store>, t: &Track| block(ready(f.clone(), s.clone(), t.clone(), secs(513), false)).map(|a| match a {
        Answer::Clip(t) => Some(*t),
        Answer::Missing => None,
        Answer::Offer(gap) => panic!("oferta de {gap} s"),
    });
    let store = || Arc::new(Store::in_memory(1).unwrap());

    let (f, s) = (good(), store());
    assert_eq!(run(&f, &s, &t).unwrap().unwrap().video_id, "vvvvvvvvvv1");
    assert_eq!(f.calls(), (1, 1, 1));

    let (f, s) = (good(), store());
    f.fail.lock().unwrap().insert("prepare", "yt-dlp: ERROR: Video unavailable. The uploader has not made this video available in your country".into());
    assert_eq!(run(&f, &s, &t).unwrap(), None);
    assert_eq!(s.clip_get(&t.video_id, RULES), Some(None));

    for msg in ["HTTP Error 429: Too Many Requests", "Unable to download webpage: timed out", "HTTP Error 403: Forbidden"] {
        let (f, s) = (good(), store());
        f.fail.lock().unwrap().insert("prepare", msg.into());
        assert!(run(&f, &s, &t).is_err(), "{msg}");
        assert!(matches!(s.clip_get(&t.video_id, RULES), Some(Some(_))), "{msg}: o clipe achado continua valendo");
    }

    let cp = Track { video_id: "llllllllll1".into(), is_video: true, ..Default::default() };
    let linked = Track { counterpart: Some(Box::new(crate::models::Counterpart { track: cp, segments: Vec::new() })), ..t.clone() };
    let (f, s) = (good(), store());
    assert_eq!(run(&f, &s, &linked).unwrap().unwrap().video_id, "llllllllll1");
    assert_eq!(f.calls(), (0, 0, 1));
    assert_eq!(s.clip_get(&t.video_id, RULES), None);
}

/// v2.1.5: a duração separa três casos. Os números são de músicas reais (a faixa do álbum e o
/// clipe oficial dela, 18/12/2026); as outras regras não mudam com ela.
#[test]
fn v215_duration_tiers() {
    for (what, song, clip, want) in [
        ("Never Gonna Give You Up", 214, 214, Some(Fit::Close)),
        ("Bohemian Rhapsody", 355, 360, Some(Fit::Close)),
        ("Toxicity", 219, 225, Some(Fit::Far)),
        ("Hello (Adele)", 296, 367, Some(Fit::Far)),
        ("Anti-Hero", 201, 310, Some(Fit::Far)),
        ("Show das Poderosas", 151, 175, Some(Fit::Far)),
        ("Halo", 262, 225, Some(Fit::Far)),
        ("Relicário", 348, 285, Some(Fit::Far)),
        ("Thriller (curta-metragem)", 358, 822, None),
        ("Get Lucky (versão de rádio)", 370, 248, None),
        ("trecho", 240, 30, None),
        ("show inteiro", 240, 5400, None),
    ] {
        assert_eq!(fit(secs(song), secs(clip)), want, "{what}");
    }
    assert_eq!([42, -63, 109, 6].map(gap_label), ["+0:42", "−1:03", "+1:49", "+0:06"]);

    // O que a faixa na fila sabe dela mesma: só um clipe no lugar de uma música.
    let clip = Track { is_video: true, ..song("Hello", &[A7X], 367) };
    let of = |t: &Track, back: Track| gap_of(&Track { counterpart: Some(Box::new(crate::models::Counterpart { track: back, segments: Vec::new() })), ..t.clone() });
    assert_eq!(of(&clip, song("Hello", &[A7X], 296)), Some(71));
    assert_eq!(of(&clip, song("Hello", &[A7X], 365)), None, "até 5 s não desloca nada");
    assert_eq!(of(&song("Hello", &[A7X], 296), clip.clone()), None, "tocando a música");
    assert_eq!(of(&clip, Track { duration: None, ..song("Hello", &[A7X], 1) }), None);
    assert_eq!(gap_of(&clip), None, "vídeo avulso");
}

fn hello() -> Track {
    song("Hello", &[("Adele", "UCa")], 296)
}

/// O clipe oficial real: 1:11 a mais, por causa da cena de abertura.
fn hello_clip(id: &str) -> (Candidate, Upload) {
    (video(id, "Hello", &[("Adele", "UCa")], 367), upload("Adele - Hello (Official Music Video)", "Adele", Badge::Artist))
}

/// v2.1.5: clipe oficial com outra duração: sem pedido, só a oferta, sem resolver nada; com
/// pedido, abre. Nos dois casos fica guardado como achado, nunca como "sem clipe".
#[test]
fn v215_far_clip_waits_for_a_request() {
    let run = |f: &Arc<Fake>, s: &Arc<Store>, asked| block(ready(f.clone(), s.clone(), hello(), secs(296), asked));
    let store = || Arc::new(Store::in_memory(1).unwrap());
    let new = || { let (c, up) = hello_clip("vvvvvvvvvv1"); Fake::with(c, up) };

    let (f, s) = (new(), store());
    assert_eq!(run(&f, &s, false).unwrap(), Answer::Offer(71));
    assert_eq!(f.calls(), (1, 1, 0), "oferecer não abre o yt-dlp");
    assert!(matches!(s.clip_get("ssssssssss1", RULES), Some(Some(_))));
    assert_eq!(run(&f, &s, false).unwrap(), Answer::Offer(71), "do cache");
    assert!(matches!(run(&f, &s, true).unwrap(), Answer::Clip(c) if c.video_id == "vvvvvvvvvv1"));
    assert_eq!(f.calls(), (1, 1, 1), "o clique só prepara");
    let (f, s) = (new(), store());
    assert!(matches!(run(&f, &s, true).unwrap(), Answer::Clip(_)), "clique em Vídeo: direto");
    assert_eq!(f.calls(), (1, 1, 1));

    // O "nenhum" da v2.1.4 (critérios antigos) não vale mais.
    let (f, s) = (new(), store());
    s.clip_put("ssssssssss1", 1, None);
    assert_eq!(run(&f, &s, false).unwrap(), Answer::Offer(71));

    // Envio de fã, letra, ao vivo e outra música continuam barrados, pedindo ou não.
    for (title, channel, badge) in [
        ("Adele - Hello (Official Music Video)", "Canal de fã", Badge::None),
        ("Adele - Hello (Official Lyric Video)", "Adele", Badge::Artist),
        ("Adele - Hello (Live at the NRJ Awards)", "Adele", Badge::Artist),
        ("Adele - Hello (Extended)", "Adele", Badge::Artist),
        ("Adele - Skyfall", "Adele", Badge::Artist),
    ] {
        let f = Fake::with(hello_clip("vvvvvvvvvv1").0, upload(title, channel, badge));
        assert_eq!(run(&f, &store(), true).unwrap(), Answer::Missing, "{title} por {channel}");
    }
    // Vinculado pelo próprio YouTube: ele garante o par (e o mapa de trechos): nunca pergunta.
    let cp = Track { video_id: "llllllllll1".into(), is_video: true, duration: Some(secs(400)), ..Default::default() };
    let linked = Track { counterpart: Some(Box::new(crate::models::Counterpart { track: cp, segments: Vec::new() })), ..hello() };
    assert!(matches!(block(ready(new(), store(), linked, secs(296), false)).unwrap(), Answer::Clip(_)));
}

/// Responde na hora só para os vídeos liberados; os outros nunca respondem.
struct Slow {
    fake: Arc<Fake>,
    answers: &'static [&'static str],
    fails: &'static [&'static str],
}

impl Source for Slow {
    fn search(&self, q: String) -> Boxed<Vec<Candidate>> {
        self.fake.search(q)
    }
    fn upload(&self, id: String) -> Boxed<Upload> {
        if self.fails.contains(&id.as_str()) {
            return Box::pin(async { Err(anyhow!("InnerTube /next respondeu HTTP 503: ")) });
        }
        if self.answers.contains(&id.as_str()) { self.fake.upload(id) } else { Box::pin(std::future::pending()) }
    }
    fn prepare(&self, id: String) -> Boxed<()> {
        self.fake.prepare(id)
    }
}

/// v2.1.5: um clipe confirmado na duração da faixa encerra a busca sem esperar os de outra
/// duração; sem ele, todos precisam responder, e empate continua sendo "nenhum".
#[test]
fn v215_close_clip_settles_the_search() {
    let near = |id: &str| (Candidate { duration: Some(secs(298)), ..hello_clip(id).0 }, hello_clip(id).1);
    let fan = |id: &str| (near(id).0, upload("Adele - Hello", "Canal de fã", Badge::None));
    let id = |list: &[(Candidate, Upload)], answers, fails| {
        let src = Slow { fake: Arc::new(source(list)), answers, fails };
        block(async { tokio::time::timeout(secs(2), seek(&src, &hello(), secs(296))).await.expect("esperou quem não precisava") }).map(|c| c.map(|c| c.video_id))
    };
    const A: &str = "aaaaaaaaaaa";
    const B: &str = "bbbbbbbbbbb";
    let some = |s: &str| Some(s.to_owned());
    assert_eq!(id(&[hello_clip(A), near(B)], &[B], &[]).unwrap(), some(B), "o mais longo nem respondeu");
    assert_eq!(id(&[hello_clip(A), near(B)], &[B], &[A]).unwrap(), some(B), "ou falhou");
    assert_eq!(id(&[fan(A), hello_clip(B)], &[A, B], &[]).unwrap(), some(B), "o de fã não conta");
    assert!(id(&[fan(A), hello_clip(B)], &[A], &[B]).is_err(), "sem resposta do que decidiria: desconhecido");
    assert!(id(&[near(A), near(B)], &[A], &[B]).is_err());
    assert_eq!(id(&[near(A), near(B)], &[A, B], &[]).unwrap(), None, "empate perto");
    assert_eq!(id(&[near(A), near(B), hello_clip("ccccccccccc")], &[A, B, "ccccccccccc"], &[]).unwrap(), None, "empate perto não cai no mais longo");
    assert_eq!(id(&[hello_clip(A), hello_clip(B)], &[A, B], &[]).unwrap(), None, "empate longe");
}

/// v2.1.5: o áudio do candidato mais provável começa a ser preparado antes de as conferências
/// terminarem. Aposta errada é derrubada e nunca vira resultado.
#[test]
fn v215_audio_is_prepared_while_checking() {
    #[derive(Default)]
    struct Log(Mutex<Vec<String>>);
    impl Log {
        fn add(&self, s: String) {
            self.0.lock().unwrap().push(s);
        }
    }
    struct Guard(Arc<Log>, String, bool);
    impl Drop for Guard {
        fn drop(&mut self) {
            self.0.add(format!("{} {}", if self.2 { "pronto" } else { "derrubado" }, self.1));
        }
    }
    struct Timed(Arc<Fake>, Arc<Log>);
    impl Source for Timed {
        fn search(&self, q: String) -> Boxed<Vec<Candidate>> {
            self.0.search(q)
        }
        fn upload(&self, id: String) -> Boxed<Upload> {
            let (f, log) = (self.0.upload(id.clone()), self.1.clone());
            Box::pin(async move {
                tokio::time::sleep(Duration::from_millis(40)).await;
                log.add(format!("conferido {id}"));
                f.await
            })
        }
        fn prepare(&self, id: String) -> Boxed<()> {
            let log = self.1.clone();
            Box::pin(async move {
                log.add(format!("preparando {id}"));
                let mut g = Guard(log, id, false);
                tokio::time::sleep(Duration::from_millis(120)).await;
                g.2 = true;
                Ok(())
            })
        }
    }
    let run = |list: &[(Candidate, Upload)], asked| {
        let log = Arc::new(Log::default());
        let src = Arc::new(Timed(Arc::new(source(list)), log.clone()));
        let a = block(async {
            let a = ready(src, Arc::new(Store::in_memory(1).unwrap()), hello(), secs(296), asked).await.unwrap();
            tokio::task::yield_now().await;
            a
        });
        let l = log.0.lock().unwrap().clone();
        (a, l)
    };
    let near = |id: &str, up: Upload| (Candidate { duration: Some(secs(296)), ..hello_clip(id).0 }, up);
    let official = || hello_clip("").1;
    let fan = || upload("Adele - Hello", "Canal de fã", Badge::None);

    let (a, log) = run(&[near("aaaaaaaaaaa", official())], false);
    assert!(matches!(a, Answer::Clip(c) if c.video_id == "aaaaaaaaaaa"));
    assert_eq!(log, ["preparando aaaaaaaaaaa", "conferido aaaaaaaaaaa", "pronto aaaaaaaaaaa"], "uma vez só, e em paralelo");

    let (a, log) = run(&[near("aaaaaaaaaaa", fan()), near("bbbbbbbbbbb", official())], false);
    assert!(matches!(a, Answer::Clip(c) if c.video_id == "bbbbbbbbbbb"));
    assert_eq!(log[0], "preparando aaaaaaaaaaa");
    assert!(log.contains(&"derrubado aaaaaaaaaaa".to_owned()) && log.contains(&"pronto bbbbbbbbbbb".to_owned()), "{log:?}");

    let (a, log) = run(&[near("aaaaaaaaaaa", fan())], false);
    assert_eq!((a, log.last().unwrap().as_str()), (Answer::Missing, "derrubado aaaaaaaaaaa"));

    // Clipe com outra duração que ninguém pediu: nada é adiantado.
    let (a, log) = run(&[hello_clip("aaaaaaaaaaa")], false);
    assert_eq!((a, log), (Answer::Offer(71), vec!["conferido aaaaaaaaaaa".to_owned()]));
    let (a, log) = run(&[hello_clip("aaaaaaaaaaa")], true);
    assert!(matches!(a, Answer::Clip(_)) && log[0] == "preparando aaaaaaaaaaa", "{log:?}");
}

/// As respostas do YouTube, no formato real (só o que é lido).
#[test]
fn v214_parses_search_and_upload() {
    let run = |text: &str, id: &str| json!({"text": text, "navigationEndpoint": {"browseEndpoint": {"browseId": id,
        "browseEndpointContextSupportedConfigs": {"browseEndpointContextMusicConfig": {"pageType": "MUSIC_PAGE_TYPE_ARTIST"}}}}});
    let row = |id: &str, kind: &str, tail: &str| json!({"musicResponsiveListItemRenderer": {
        "playlistItemData": {"videoId": id},
        "overlay": {"musicItemThumbnailOverlayRenderer": {"content": {"musicPlayButtonRenderer": {"playNavigationEndpoint": {"watchEndpoint": {
            "videoId": id, "watchEndpointMusicSupportedConfigs": {"watchEndpointMusicConfig": {"musicVideoType": kind}}}}}}}},
        "flexColumns": [
            {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [{"text": "The Stage", "navigationEndpoint": {"watchEndpoint": {"videoId": id,
                "watchEndpointMusicSupportedConfigs": {"watchEndpointMusicConfig": {"musicVideoType": kind}}}}}]}}},
            {"musicResponsiveListItemFlexColumnRenderer": {"text": {"runs": [run("Avenged Sevenfold", "UCJls2FMEbRYxi28jcuKe2vA"), {"text": " • "},
                {"text": "57 mi de visualizações"}, {"text": " • "}, {"text": tail}]}}}]}});
    let page = |rows: serde_json::Value| json!({"contents": {"tabbedSearchResultsRenderer": {"tabs": [{"tabRenderer": {"content": {"sectionListRenderer": {
        "contents": [{"musicShelfRenderer": {"contents": rows}}]}}}}]}}});
    let v = page(json!([row("fBYVlFXsEME", "MUSIC_VIDEO_TYPE_OMV", "8:31"), row("El-Q0bt_KAY", "MUSIC_VIDEO_TYPE_UGC", "4:56"), row("inválido", "MUSIC_VIDEO_TYPE_OMV", "1:00"),
        row("aaaaaaaaaaa", "MUSIC_VIDEO_TYPE_OMV", "ontem")]));
    let list = parser::parse_clip_search(&v).unwrap();
    let got: Vec<_> = list.iter().map(|c| (c.video_id.as_str(), c.omv, c.duration)).collect();
    assert_eq!(got, [("fBYVlFXsEME", true, Some(secs(511))), ("El-Q0bt_KAY", false, Some(secs(296))), ("aaaaaaaaaaa", true, None)]);
    assert_eq!((list[0].title.as_str(), &list[0].artists), ("The Stage", &artists(&[A7X])));
    assert!(parser::parse_clip_search(&page(json!([]))).unwrap().is_empty(), "busca sem resultado é resposta válida");
    assert!(parser::parse_clip_search(&json!({"error": {"code": 429}})).is_err(), "outra coisa é erro, nunca \"nenhum\"");

    let page = |badges: serde_json::Value| json!({"contents": {"twoColumnWatchNextResults": {"results": {"results": {"contents": [{},
        {"videoPrimaryInfoRenderer": {"title": {"runs": [{"text": "Avenged Sevenfold - The Stage"}]}}},
        {"videoSecondaryInfoRenderer": {"owner": {"videoOwnerRenderer": {"title": {"runs": [{"text": "Avenged Sevenfold"}]}, "badges": badges}}}}]}}}}});
    let badge = |s: &str| json!([{"metadataBadgeRenderer": {"style": s}}]);
    for (b, want) in [
        (badge("BADGE_STYLE_TYPE_VERIFIED_ARTIST"), Badge::Artist),
        (badge("BADGE_STYLE_TYPE_VERIFIED"), Badge::Verified),
        (badge("BADGE_STYLE_TYPE_NOVO"), Badge::None),
        (serde_json::Value::Null, Badge::None),
    ] {
        assert_eq!(parser::parse_upload(&page(b)), Some(upload("Avenged Sevenfold - The Stage", "Avenged Sevenfold", want)));
    }
    assert_eq!(parser::parse_upload(&json!({"contents": {}})), None, "sem o canal não há veredito");
}

// ---- ao vivo (sem conta) ---------------------------------------------------------

fn api() -> Arc<crate::api::innertube::InnerTube> {
    Arc::new(crate::api::innertube::InnerTube::new(crate::api::build_http_client().unwrap(), "pt", "BR"))
}

/// Só a busca e as conferências, imprimindo o veredito de cada vídeo classificado como clipe.
struct Loud(Arc<crate::api::innertube::InnerTube>);

impl Source for Loud {
    fn search(&self, query: String) -> Boxed<Vec<Candidate>> {
        let api = self.0.clone();
        Box::pin(async move { api.clip_search(&query).await })
    }
    fn upload(&self, id: String) -> Boxed<Upload> {
        let api = self.0.clone();
        Box::pin(async move { api.video_upload(&id).await })
    }
    fn prepare(&self, _: String) -> Boxed<()> {
        Box::pin(async { Ok(()) })
    }
}

async fn report(src: &Loud, query: &str, verbose: bool) -> (Track, Option<Track>) {
    const SONGS: &str = "EgWKAQIIAWoMEA4QChADEAQQCRAF";
    let found = src.0.search(query, Some(SONGS)).await.unwrap();
    let item = found.items.iter().find(|i| i.video_id.is_some()).expect("música");
    let info = src.0.watch_queue(item.video_id.as_deref(), None, None).await.unwrap();
    let t = info.tracks.into_iter().find(|t| Some(&t.video_id) == item.video_id.as_ref()).expect("a faixa na fila dela");
    let d = t.duration.expect("duração");
    let s = Song::of(&t, d).unwrap();
    let mut bet = None;
    let clip = find(src, &t, d, &mut |id, _| bet = Some(id.to_owned())).await.unwrap();
    println!("\n{} — {} ({}, {}): vínculo no `next`: {}", t.artist, t.title, t.video_id, crate::models::fmt_duration(d), if t.counterpart.is_some() { "sim" } else { "não" });
    if verbose {
        for c in src.search(format!("{} {}", s.artists[0].name, t.title)).await.unwrap() {
            let by = c.artists.iter().map(|a| a.name.as_str()).collect::<Vec<_>>().join(", ");
            let len = c.duration.map(crate::models::fmt_duration).unwrap_or_default();
            match screen(&s, &c) {
                Err(why) => println!("    - {} [{}] {} · {by} · {len}: {why:?}", c.video_id, if c.omv { "OMV" } else { "outro" }, c.title),
                Ok(_) => {
                    let up = src.upload(c.video_id.clone()).await.unwrap();
                    println!("    + {} [OMV] {} · {len} · publicado como \"{}\" por \"{}\" ({:?}): {:?}", c.video_id, c.title, up.title, up.channel, up.badge, confirm(&s, &up));
                }
            }
        }
    }
    if !verbose {
        let (mut close, mut far) = (0, 0);
        for c in src.search(format!("{} {}", s.artists[0].name, t.title)).await.unwrap() {
            match screen(&s, &c) {
                Ok(Fit::Close) => close += 1,
                Ok(Fit::Far) => far += 1,
                // Fora do teto: a conta que justifica [`fit`].
                Err(Reject::Duration(Some(gap))) => {
                    let up = src.upload(c.video_id.clone()).await.unwrap();
                    if confirm(&s, &up).is_ok() {
                        println!("    fora do teto: {gap:+} s, \"{}\" por \"{}\"", up.title, up.channel);
                    }
                }
                Err(_) => {}
            }
        }
        println!("    candidatos: {close} perto, {far} longe; aposta {}", match (&bet, &clip) {
            (Some(b), Some(c)) if *b == c.video_id => "certa",
            (None, _) => "nenhuma",
            _ => "errada",
        });
    }
    println!("    => {}", clip.as_ref().map_or("sem clipe".into(), |c| format!("ACEITO {} ({:+} s)", c.video_id, gap_secs(d, c.duration.unwrap()))));
    (t, clip)
}

/// Os casos pedidos: Kickapoo (só há envios de terceiros), The Stage e Never Gonna Give You Up
/// (clipe oficial que o `next` anônimo não informa) e uma faixa de álbum sem clipe.
#[test]
#[ignore = "rede: busca real no YouTube Music, sem conta"]
fn live_v214_clips() {
    let src = Loud(api());
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        for (q, want) in [
            ("Tenacious D Kickapoo", None),
            ("Adele Hello", Some("YQHsXMglC9A")),
            ("Michael Jackson Thriller", None),
            ("Avenged Sevenfold The Stage", Some("fBYVlFXsEME")),
            ("Rick Astley Never Gonna Give You Up", Some("dQw4w9WgXcQ")),
            ("Tenacious D The Divide", None),
        ] {
            let (t, clip) = report(&src, q, true).await;
            assert!(t.counterpart.is_none(), "o `next` anônimo passou a informar o clipe: reveja o mapa técnico");
            assert_eq!(clip.map(|c| c.video_id).as_deref(), want, "{q}");
        }
    });
}

/// Amostra larga, para conferir a olho o que é aceito: `YTM_CLIP_LIST` = arquivo com uma
/// busca por linha.
#[test]
#[ignore = "rede: dezenas de buscas reais, sem conta"]
fn live_v214_survey() {
    let path = std::env::var("YTM_CLIP_LIST").expect("YTM_CLIP_LIST=<arquivo com uma busca por linha>");
    let src = Loud(api());
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (mut n, mut yes) = (0, 0);
    for q in std::fs::read_to_string(path).unwrap().lines().filter(|l| !l.trim().is_empty()) {
        n += 1;
        rt.block_on(async {
            let (_, clip) = report(&src, q, false).await;
            if let Some(c) = clip {
                yes += 1;
                let up = src.upload(c.video_id).await.unwrap();
                println!("       \"{}\" por \"{}\" ({:?})", up.title, up.channel, up.badge);
            }
        });
    }
    println!("\n{yes} de {n} com clipe");
}
