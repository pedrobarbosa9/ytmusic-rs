//! v2.1.4: clipe oficial de uma música quando o YouTube não informa o vínculo.
//!
//! Regra única: **na dúvida, sem vídeo**. A busca do YouTube Music não basta: ele marca
//! como `MUSIC_VIDEO_TYPE_OMV` ("clipe oficial") até envios de fãs ("Vamos Fugir- Skank
//! [letra]", do canal "melódica") e reescreve o título e o artista de todos eles com os da
//! música, então um *lyric video* ou uma apresentação ao vivo chegam com o nome limpo
//! (medido em 18/12/2026, 72 músicas). Por isso são duas etapas, e tudo precisa passar:
//!
//! 1. [`screen`] na linha da busca: `OMV`, mesmo artista (pelo `browseId` quando há),
//!    título igual, nenhuma versão divergente, duração plausível ([`fit`]).
//! 2. [`confirm`] na página do vídeo: **título original** de novo pelas mesmas regras e
//!    **canal oficial do artista** (o selo do YouTube), ou gravadora conhecida e verificada
//!    que diz "clipe oficial".
//!
//! O modo vídeo troca a faixa inteira pelo clipe (som e imagem dele), então som e imagem
//! nunca se desencontram. A duração decide outra coisa (v2.1.5): a ≤ [`MAX_GAP`] a troca é
//! imediata; acima disso o clipe é o certo, mas tem cena, introdução ou corte que desloca a
//! letra e a posição, e só abre a pedido ([`Answer::Offer`]); fora do teto de [`fit`] é outra
//! coisa (show inteiro, curta-metragem, trecho) e nem conta.
//!
//! Só roda a pedido do modo Vídeo (`ui::clip_hunt`), sem cookies nem conta, e só para uma
//! **música** do catálogo: faixa que já é um vídeo (pedido do Nightbot, busca de vídeos, envio
//! de fã) toca o próprio vídeo (`YtmApp::video_view`) e nunca chega aqui.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, Context, Result};

use crate::cache::store::Store;
use crate::models::{ArtistRef, Track};

/// Muda quando os critérios mudam: o que foi guardado com outra regra é buscado de novo.
pub const RULES: i64 = 2;

/// Até aqui o clipe entra no lugar da música sem perguntar. 5 s = a mesma folga com que a
/// letra sincronizada do LRCLIB é aceita (`lrclib::search`): acima disso ela sairia do lugar.
pub const MAX_GAP: Duration = Duration::from_secs(5);

/// v2.1.5: teto para cima. Em 92 músicas, os clipes oficiais com cena ou introdução vão até
/// +1:49; curtas-metragens ("Thriller", +7:44) e shows ficam de fora.
const MAX_LONGER: Duration = Duration::from_secs(120);

/// Vídeos conferidos por busca, em cada faixa de duração. Mais que isso empatados = ambíguo.
const MAX_CHECKS: usize = 6;

/// Prazo da busca com as conferências.
const DEADLINE: Duration = Duration::from_secs(20);

/// Linha da busca filtrada em Vídeos.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Candidate {
    pub video_id: String,
    pub title: String,
    pub artists: Vec<ArtistRef>,
    pub duration: Option<Duration>,
    pub thumbnail: Option<String>,
    /// `MUSIC_VIDEO_TYPE_OMV`.
    pub omv: bool,
}

/// Selo do canal que publicou.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Badge {
    #[default]
    None,
    /// `BADGE_STYLE_TYPE_VERIFIED` (empresas, gravadoras, criadores).
    Verified,
    /// `BADGE_STYLE_TYPE_VERIFIED_ARTIST`: "Canal oficial do artista".
    Artist,
}

/// O que a página do vídeo diz: título como foi publicado e quem publicou.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Upload {
    pub title: String,
    pub channel: String,
    pub badge: Badge,
}

/// Por que um candidato foi recusado (log e testes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reject {
    /// Não é um clipe na classificação do YouTube Music (`UGC` e outros).
    NotOmv,
    OtherArtist,
    /// Ao vivo, cover, remix, letra…: o termo encontrado.
    Version(&'static str),
    OtherTitle,
    /// Fora do teto de [`fit`], em segundos a mais (ou a menos) que a faixa; `None` =
    /// duração desconhecida.
    Duration(Option<i64>),
    /// Nem canal oficial do artista, nem gravadora verificada.
    Channel,
}

/// A duração do clipe perto da da faixa.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fit {
    /// Até [`MAX_GAP`].
    Close,
    /// v2.1.5: o mesmo clipe com cena, introdução ou corte.
    Far,
}

/// `None` = longe demais para ser o clipe desta gravação: mais de [`MAX_LONGER`] a mais, ou
/// menos de ¾ da faixa (trecho, versão de rádio).
fn fit(song: Duration, clip: Duration) -> Option<Fit> {
    if clip.abs_diff(song) <= MAX_GAP {
        Some(Fit::Close)
    } else {
        (clip <= song + MAX_LONGER && clip * 4 >= song * 3).then_some(Fit::Far)
    }
}

fn gap_secs(song: Duration, clip: Duration) -> i64 {
    (clip.as_secs_f64() - song.as_secs_f64()).round() as i64
}

/// v2.1.5: `t` é um clipe no lugar de uma música com outra duração? Quantos segundos ele tem a
/// mais (ou a menos); `None` = a diferença não desloca nada (ou `t` não é um clipe).
pub fn gap_of(t: &Track) -> Option<i64> {
    let song = t.counterpart.as_ref().map(|c| &c.track).filter(|s| t.is_video && !s.is_video)?;
    let (song, clip) = (song.duration?, t.duration?);
    (clip.abs_diff(song) > MAX_GAP).then(|| gap_secs(song, clip))
}

/// "+0:42" / "−1:03".
pub fn gap_label(gap: i64) -> String {
    format!("{}{}", if gap < 0 { "−" } else { "+" }, crate::models::fmt_duration(Duration::from_secs(gap.unsigned_abs())))
}

pub type Boxed<T> = Pin<Box<dyn Future<Output = Result<T>> + Send>>;

/// De onde vêm os dados (o app usa `ui::clip_hunt::Live`; os testes, um dublê).
pub trait Source: Send + Sync {
    /// `query` = "Artista Título".
    fn search(&self, query: String) -> Boxed<Vec<Candidate>>;
    fn upload(&self, video_id: String) -> Boxed<Upload>;
    /// Deixa o áudio do clipe pronto para a troca não abrir um buraco no som.
    fn prepare(&self, video_id: String) -> Boxed<()>;
}

/// Termos que fazem de um vídeo outra versão, a menos que já estejam no título da música.
/// Valem também quando fazem parte do nome do artista (a banda Live fica sem clipe).
const OTHER_VERSIONS: &[&str] = &[
    "live", "ao vivo", "en vivo", "cover", "remix", "acoustic", "acustico", "karaoke", "instrumental", "slowed", "reverb", "nightcore",
    "sped up", "8d", "lyric", "lyrics", "letra", "legendado", "reaction", "react", "review", "tutorial", "lesson", "guitar", "drum",
    "bass", "tab", "teaser", "trailer", "shorts", "making of", "behind the scenes", "parody", "demo", "extended", "tiny desk", "mashup",
    "edit", "audio", "visualizer", "visualiser",
];

/// Palavras que só dizem "isto é o clipe": não mudam a música.
const NEUTRAL: &[&str] = &[
    "official", "oficial", "officiel", "offizielles", "ufficiale", "music", "musical", "video", "videoclip", "videoclipe", "clip", "clipe",
    "mv", "vevo", "hd", "hq", "uhd", "4k", "8k", "explicit", "remaster", "remastered", "remasterizado", "remasterizada",
];
const OFFICIAL: &[&str] = &["official", "oficial", "officiel", "offizielles", "ufficiale"];
const VIDEO: &[&str] = &["video", "videoclip", "videoclipe", "clip", "clipe", "mv"];
const REMASTER: &[&str] = &["remaster", "remastered", "remasterizado", "remasterizada"];

const FEAT: &[&str] = &["feat", "ft", "featuring", "part", "participacao"];
const JOINERS: &[&str] = &["e", "and", "y", "et", "x", "com", "with"];

/// O que pode sobrar no nome do canal oficial além do artista ("EminemMusic", "Queen Official").
const CHANNEL_EXTRA: &[&str] = &["official", "oficial", "music", "musica", "vevo", "band", "banda", "tv", "channel", "canal", "the"];

/// Gravadoras: só contam com o canal verificado (o selo cai se o canal trocar de nome).
const LABELS: &[&str] = &[
    "warner music", "warner records", "sony music", "universal music", "som livre", "deckdisc", "emi music", "atlantic records",
    "columbia records", "rca records", "republic records", "interscope", "def jam", "island records", "roadrunner records", "nuclear blast",
    "napalm records", "century media", "epitaph records", "hybe labels", "smtown", "jyp entertainment", "yg entertainment",
];

/// Palavras comparáveis: minúsculas, sem acento nem pontuação.
fn words(s: &str) -> Vec<String> {
    let s: String = super::import::fold(s).replace("m/v", "mv").chars().filter(|c| !matches!(c, '\'' | '’' | '‘' | 'ʼ' | '`' | '´')).collect();
    s.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_owned).collect()
}

fn is(list: &[&str], w: &str) -> bool {
    list.contains(&w)
}

/// Onde `part` aparece inteira em `all`.
fn positions<'a>(all: &'a [String], part: &'a [String]) -> impl Iterator<Item = usize> + 'a {
    let n = part.len().max(1);
    all.windows(n).enumerate().filter(move |(_, w)| *w == part).map(|(i, _)| i)
}

fn has_phrase(all: &[String], phrase: &str) -> bool {
    positions(all, &words(phrase)).next().is_some()
}

fn is_year(w: &str) -> bool {
    w.len() == 4 && (w.starts_with("19") || w.starts_with("20")) && w.bytes().all(|b| b.is_ascii_digit())
}

/// Só palavras neutras; um ano conta como neutro ao lado de "remaster".
fn all_neutral(part: &[String]) -> bool {
    let remaster = part.iter().any(|w| is(REMASTER, w));
    part.iter().all(|w| is(NEUTRAL, w) || (remaster && is_year(w)))
}

/// Título lido: o nome da música, sem "(Official Video)" e com as participações à parte.
#[derive(Debug, Default, PartialEq)]
struct Title {
    core: Vec<String>,
    feats: Vec<String>,
}

impl Title {
    fn of(s: &str) -> Self {
        let mut t = Title::default();
        let mut dropped = Vec::new();
        for (group, text) in pieces(s) {
            let mut w = words(&text);
            if w.is_empty() {
                continue;
            }
            if all_neutral(&w) {
                dropped.push(w);
                continue;
            }
            if group && is(FEAT, &w[0]) && !is_part_number(&w) {
                t.feats.extend(w.drain(1..));
                continue;
            }
            // "Despacito ft. Daddy Yankee", sem parênteses ("part" aí costuma ser "Part 2").
            if let Some(i) = w.iter().position(|x| is(&FEAT[..3], x)).filter(|i| *i > 0) {
                t.feats.extend(w.split_off(i).into_iter().skip(1));
            }
            t.core.append(&mut w);
        }
        // Música que se chama só "Video" ou "Remastered".
        if t.core.is_empty() {
            t.core = dropped.into_iter().next().unwrap_or_default();
        }
        t
    }
}

/// "(Part 2)", "(Part II)": número da parte, não participação.
fn is_part_number(w: &[String]) -> bool {
    w[0] == "part" && w.get(1).is_none_or(|n| n.chars().all(|c| c.is_ascii_digit()) || n.chars().all(|c| "ivx".contains(c)))
}

/// Pedaços do título na ordem em que aparecem: `(true, texto)` = entre parênteses ou
/// colchetes; fora deles, separado por " - " e " | ".
fn pieces(s: &str) -> Vec<(bool, String)> {
    let mut out = vec![(false, String::new())];
    let mut depth = 0usize;
    for c in s.chars() {
        match c {
            '(' | '[' | '{' | '【' | '（' => {
                depth += 1;
                out.push((true, String::new()));
            }
            ')' | ']' | '}' | '】' | '）' => {
                depth = depth.saturating_sub(1);
                out.push((depth > 0, String::new()));
            }
            c => out.last_mut().expect("sempre há um pedaço").1.push(c),
        }
    }
    let split = |(group, text): (bool, String)| -> Vec<(bool, String)> {
        if group {
            return vec![(true, text)];
        }
        text.replace(" – ", " | ").replace(" — ", " | ").replace(" - ", " | ").split(" | ").map(|p| (false, p.to_owned())).collect()
    };
    out.into_iter().flat_map(split).collect()
}

/// A música procurada, já em palavras.
struct Song {
    id: String,
    title: Title,
    /// Todas as palavras do título (o que já está nele não é "outra versão").
    all: Vec<String>,
    artists: Vec<ArtistRef>,
    /// Formas do nome de cada artista ("BTS (방탄소년단)" = as três).
    names: Vec<Vec<String>>,
    duration: Duration,
}

impl Song {
    /// `None` = sem dados para ter certeza de nada.
    fn of(t: &Track, duration: Duration) -> Option<Self> {
        let artists = t.linked_artists();
        let mut names = Vec::new();
        for a in &artists {
            let mut forms = vec![words(&a.name)];
            forms.extend(pieces(&a.name).into_iter().map(|(_, p)| words(&p)));
            names.extend(forms.into_iter().filter(|f| !f.is_empty()));
        }
        let title = Title::of(&t.title);
        let known = !title.core.is_empty() && !names.is_empty() && !duration.is_zero();
        known.then(|| Song { id: t.video_id.clone(), title, all: words(&t.title), artists, names, duration })
    }

    /// Alguém já citado na faixa (artistas ou participações)?
    fn knows(&self, w: &str) -> bool {
        is(JOINERS, w) || self.title.feats.iter().any(|f| f == w) || self.names.iter().flatten().any(|n| n == w)
    }

    /// O texto nomeia esta música e nada além dela, do artista e de "clipe oficial"?
    fn is_named_by(&self, text: &Title, channel: &[Vec<String>]) -> bool {
        let names: Vec<&[String]> = self.names.iter().chain(channel).map(Vec::as_slice).collect();
        let n = self.title.core.len();
        let here = positions(&text.core, &self.title.core).any(|i| only_known(&text.core[..i], &names) && only_known(&text.core[i + n..], &names));
        here && text.feats.iter().all(|w| self.knows(w))
    }

    fn other_version(&self, text: &str) -> Option<&'static str> {
        let w = words(text);
        OTHER_VERSIONS.iter().copied().find(|t| has_phrase(&w, t) && !has_phrase(&self.all, t))
    }
}

/// Só nomes conhecidos (inteiros), ligações e palavras neutras.
fn only_known(part: &[String], names: &[&[String]]) -> bool {
    let remaster = part.iter().any(|w| is(REMASTER, w));
    let mut i = 0;
    while i < part.len() {
        let name = names.iter().filter(|n| part[i..].starts_with(n)).map(|n| n.len()).max().unwrap_or(0);
        let w = part[i].as_str();
        i += match name {
            0 if is(NEUTRAL, w) || is(JOINERS, w) || (remaster && is_year(w)) => 1,
            0 => return false,
            n => n,
        };
    }
    true
}

/// 1ª etapa, na linha da busca.
fn screen(song: &Song, c: &Candidate) -> Result<Fit, Reject> {
    if !c.omv || c.video_id == song.id {
        return Err(Reject::NotOmv);
    }
    let ids = |list: &[ArtistRef]| -> Vec<String> { list.iter().filter_map(|a| a.id.clone()).collect() };
    let (mine, theirs) = (ids(&song.artists), ids(&c.artists));
    let same_name = |a: &ArtistRef| song.names.contains(&words(&a.name));
    let same = if mine.is_empty() || theirs.is_empty() { c.artists.iter().any(same_name) } else { theirs.iter().any(|i| mine.contains(i)) };
    // Convidado que a faixa não cita = outra gravação.
    let stranger = |a: &ArtistRef| !a.id.as_ref().is_some_and(|i| mine.contains(i)) && !words(&a.name).iter().all(|w| song.knows(w));
    if !same || c.artists.iter().any(stranger) {
        return Err(Reject::OtherArtist);
    }
    if let Some(t) = song.other_version(&c.title) {
        return Err(Reject::Version(t));
    }
    if !song.is_named_by(&Title::of(&c.title), &[]) {
        return Err(Reject::OtherTitle);
    }
    let fits = c.duration.and_then(|d| fit(song.duration, d));
    fits.ok_or(Reject::Duration(c.duration.map(|d| gap_secs(song.duration, d))))
}

/// O canal com o selo de artista é o **deste** artista?
fn is_artist_channel(song: &Song, channel: &str) -> bool {
    let w = words(channel);
    let joined = w.concat();
    song.names.iter().any(|name| {
        // "Survivor Band", "Kenshi Yonezu 米津玄師" (o resto é neutro ou o nome na escrita original).
        let spaced = positions(&w, name).any(|i| {
            w[..i].iter().chain(&w[i + name.len()..]).all(|x| is(CHANNEL_EXTRA, x) || x.chars().all(|c| !c.is_ascii()))
        });
        // "EminemMusic", "acdcVEVO".
        spaced || joined.strip_prefix(&name.concat()).is_some_and(|rest| rest.is_empty() || is(CHANNEL_EXTRA, rest))
    })
}

/// 2ª etapa, na página do vídeo.
fn confirm(song: &Song, up: &Upload) -> Result<(), Reject> {
    if let Some(t) = song.other_version(&up.title) {
        return Err(Reject::Version(t));
    }
    let title = words(&up.title);
    let by_artist = up.badge == Badge::Artist && is_artist_channel(song, &up.channel);
    let by_label = up.badge == Badge::Verified
        && LABELS.iter().any(|l| words(&up.channel).starts_with(&words(l)))
        && says_official(&title)
        && song.names.iter().any(|n| positions(&title, n).next().is_some());
    if !by_artist && !by_label {
        return Err(Reject::Channel);
    }
    // O nome do canal oficial também pode estar no título ("米津玄師  Kenshi Yonezu  - Lemon").
    let mut channel = Vec::new();
    if by_artist {
        channel = words(&up.channel).into_iter().filter(|w| !w.is_ascii()).map(|w| vec![w]).collect();
        channel.push(words(&up.channel));
    }
    let read = Title::of(&up.title);
    if !song.is_named_by(&read, &channel) {
        return Err(Reject::OtherTitle);
    }
    Ok(())
}

fn says_official(title: &[String]) -> bool {
    title.iter().any(|w| is(OFFICIAL, w)) && title.iter().any(|w| is(VIDEO, w))
}

/// Participação citada só na faixa ("Levitating (feat. DaBaby)"): o clipe precisa citá-la.
fn feats_are_there(song: &Song, c: &Candidate, up: &Upload) -> bool {
    let mut there = words(&c.title);
    there.extend(words(&up.title));
    there.extend(c.artists.iter().flat_map(|a| words(&a.name)));
    song.title.feats.iter().all(|f| is(JOINERS, f) || there.contains(f))
}

/// O que a busca decidiu para o modo Vídeo.
#[derive(Debug, Clone, PartialEq)]
pub enum Answer {
    /// Nenhum clipe oficial desta música.
    Missing,
    /// v2.1.5: o clipe oficial existe, com estes segundos a mais (ou a menos): só abre a pedido.
    Offer(i64),
    /// Pronto para tocar no lugar da música.
    Clip(Box<Track>),
}

/// Recebe o id do candidato mais provável e se ele tem a duração da faixa.
type Likely<'a> = dyn FnMut(&str, bool) + Send + 'a;

/// O clipe oficial desta música, ou `None` se nenhum (ou mais de um) passar em tudo.
/// `Err` = não deu para saber (rede, 403, 429, resposta estranha): nunca é "sem clipe".
///
/// `likely` recebe, antes das conferências, o vídeo que tem mais chance de ser o escolhido
/// (v2.1.5): quem chama pode adiantar trabalho, que só vale se ele for confirmado.
pub async fn find(src: &dyn Source, track: &Track, duration: Duration, likely: &mut Likely<'_>) -> Result<Option<Track>> {
    tokio::time::timeout(DEADLINE, search(src, track, duration, likely)).await.context("a busca do clipe demorou demais")?
}

async fn search(src: &dyn Source, track: &Track, duration: Duration, likely: &mut Likely<'_>) -> Result<Option<Track>> {
    let Some(song) = Song::of(track, duration) else { return Ok(None) };
    let query: String = format!("{} {}", song.artists[0].name, track.title).chars().take(150).collect();
    let mut seen = std::collections::HashSet::new();
    let (mut close, mut far) = (Vec::new(), Vec::new());
    for c in src.search(query).await? {
        match screen(&song, &c) {
            Ok(_) if !seen.insert(c.video_id.clone()) => {}
            Ok(Fit::Close) => close.push(c),
            Ok(Fit::Far) => far.push(c),
            Err(why) => tracing::debug!("clipe de {}: {} recusado ({why:?})", song.id, c.video_id),
        }
    }
    // Candidatos demais = ambíguo: nem confere.
    if close.len() > MAX_CHECKS {
        tracing::debug!("clipe de {}: {} candidatos, demais para conferir", song.id, close.len());
        return Ok(None);
    }
    if far.len() > MAX_CHECKS {
        far.clear();
    }
    if let Some(c) = close.first().or(far.first()) {
        likely(&c.video_id, !close.is_empty());
    }
    // Tudo em paralelo; abandonar a busca derruba as conferências junto.
    let near = close.len();
    let list: Vec<Candidate> = close.into_iter().chain(far).collect();
    let mut checks = tokio::task::JoinSet::new();
    for (i, c) in list.iter().enumerate() {
        let up = src.upload(c.video_id.clone());
        checks.spawn(async move { (i, up.await) });
    }
    let (mut good_close, mut good_far) = (Vec::new(), Vec::new());
    let (mut waiting, mut unknown) = (near, None);
    // Um clipe na duração da faixa encerra o assunto: o resto não precisa responder.
    while waiting > 0 || good_close.is_empty() {
        let Some(done) = checks.join_next().await else { break };
        let (i, up) = done.map_err(|_| anyhow!("conferência do clipe interrompida"))?;
        let (c, is_near) = (&list[i], i < near);
        waiting -= usize::from(is_near);
        let up = match up {
            Ok(up) => up,
            // Uma conferência que falhou deixa o resultado desconhecido, mesmo com outro aceito.
            Err(e) if is_near => return Err(e),
            Err(e) => {
                unknown = Some(e);
                continue;
            }
        };
        match confirm(&song, &up) {
            Ok(()) if feats_are_there(&song, c, &up) => if is_near { &mut good_close } else { &mut good_far }.push((c, says_official(&words(&up.title)))),
            verdict => tracing::debug!("clipe de {}: {} recusado ({:?})", song.id, c.video_id, verdict.err().unwrap_or(Reject::OtherTitle)),
        }
    }
    let mut good = good_close;
    if good.is_empty() {
        if let Some(e) = unknown {
            return Err(e);
        }
        good = good_far;
    }
    if good.len() > 1 && good.iter().filter(|g| g.1).count() == 1 {
        good.retain(|g| g.1);
    }
    let [(c, _)] = good[..] else {
        tracing::debug!("clipe de {}: {} confirmados", song.id, good.len());
        return Ok(None);
    };
    tracing::debug!("clipe de {}: {}", song.id, c.video_id);
    Ok(Some(Track {
        video_id: c.video_id.clone(),
        title: c.title.clone(),
        artist: c.artists.iter().map(|a| a.name.as_str()).collect::<Vec<_>>().join(", "),
        artists: c.artists.clone(),
        duration: c.duration,
        thumbnail: c.thumbnail.clone(),
        is_video: true,
        ..Default::default()
    }))
}

/// [`find`] com o resultado guardado (tabela `clip_links`). Erro nunca é guardado.
pub async fn cached(src: &dyn Source, store: &Store, track: &Track, duration: Duration, likely: &mut Likely<'_>) -> Result<Option<Track>> {
    if let Some(hit) = store.clip_get(&track.video_id, RULES) {
        return Ok(hit);
    }
    let found = find(src, track, duration, likely).await?;
    store.clip_put(&track.video_id, RULES, found.as_ref());
    Ok(found)
}

/// O clipe da faixa (o vinculado pelo YouTube ou o da busca) já pronto para tocar. Clipe
/// que o YouTube tirou do ar ou bloqueou aqui = sem clipe: a música continua.
///
/// `asked` = o usuário pediu o vídeo **desta** faixa (clique em Vídeo ou na oferta): um clipe
/// com outra duração entra também. Sem isso ele só é oferecido, e nada é resolvido (v2.1.5).
pub async fn ready(src: Arc<dyn Source>, store: Arc<Store>, track: Track, duration: Duration, asked: bool) -> Result<Answer> {
    use crate::audio::failure::Failure;
    let linked = track.counterpart.as_ref().map(|c| c.track.clone());
    let searched = linked.is_none();
    // v2.1.5: o áudio do candidato mais provável começa a ser resolvido junto com as
    // conferências (o yt-dlp é ~70% da espera). Só é usado se ele for o confirmado; senão a
    // tarefa é derrubada, quase sempre antes de o yt-dlp terminar de abrir.
    let mut early = None;
    let found = match linked {
        Some(t) => Some(t),
        None => {
            let mut bet = |id: &str, close: bool| {
                if asked || close {
                    let mut task = tokio::task::JoinSet::new();
                    task.spawn(src.prepare(id.to_owned()));
                    early = Some((id.to_owned(), task));
                }
            };
            cached(&*src, &store, &track, duration, &mut bet).await?
        }
    };
    let Some(clip) = found else { return Ok(Answer::Missing) };
    let gap = clip.duration.filter(|d| searched && d.abs_diff(duration) > MAX_GAP).map(|d| gap_secs(duration, d));
    if let Some(gap) = gap.filter(|_| !asked) {
        return Ok(Answer::Offer(gap));
    }
    let prepared = match early.filter(|(id, _)| *id == clip.video_id) {
        Some((_, mut task)) => task.join_next().await.and_then(Result::ok).unwrap_or_else(|| Err(anyhow!("preparo do clipe interrompido"))),
        None => src.prepare(clip.video_id.clone()).await,
    };
    let Err(e) = prepared else { return Ok(Answer::Clip(Box::new(clip))) };
    match Failure::of(&crate::util::redact::error(&e)) {
        Failure::Gone(_) => {
            if searched {
                store.clip_put(&track.video_id, RULES, None);
            }
            Ok(Answer::Missing)
        }
        Failure::NeedsLogin => Ok(Answer::Missing),
        _ => Err(e),
    }
}

#[cfg(test)]
#[path = "clip_tests.rs"]
pub(crate) mod tests;
