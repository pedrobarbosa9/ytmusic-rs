//! Letras com cache local: oficial do YouTube Music (sincronizada) → LRCLIB
//! (sincronizada) → oficial em texto → LRCLIB em texto. O resultado fica no
//! SQLite por `videoId` (`Store::lyrics_*`): abre na hora na próxima vez e
//! funciona sem rede (modo offline). "Sem letra" só é gravado quando as duas
//! fontes responderam de fato (erro de rede não vira ausência permanente); v2.1.1:
//! idem uma letra só em texto com a fonte oficial (a que tem os tempos) fora do ar.
//!
//! v2.0: arquivo do PC com um `.lrc` ao lado (`musica.flac` → `musica.lrc`) usa
//! essa letra antes de tudo — lida a cada abertura (editar o `.lrc` vale na hora),
//! nunca gravada no cache nem alterada: a ordem é `.lrc` local → cache → fontes.

use crate::api::innertube::InnerTube;
use crate::cache::store::Store;
use crate::models::{Lyrics, Track};
use crate::util::redact;

/// Resultado de uma busca nas duas fontes.
#[derive(Debug, Default)]
pub struct Fetched {
    pub lyrics: Option<Lyrics>,
    /// As fontes consultadas responderam (sem falha de rede/HTTP): pode ir para o cache.
    pub definitive: bool,
}

/// Escolha entre a letra oficial e a do LRCLIB (função pura, testada).
pub fn pick(official: Option<Lyrics>, lrclib: Option<Lyrics>) -> Option<Lyrics> {
    if official.as_ref().is_some_and(|l| l.synced) {
        return official;
    }
    match (official, lrclib) {
        (_, Some(l)) if l.synced => Some(l),
        (Some(o), _) => Some(o),
        (None, l) => l,
    }
}

/// Nenhuma fonte respondeu: passageiro, vale tentar de novo.
pub const FETCH_FAILED: &str = "as fontes de letra não responderam (sem conexão?)";

/// De onde vem a letra oficial, segundo o `next` da faixa.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum OfficialId<'a> {
    /// O `next` trouxe a aba Letras.
    Known(&'a str),
    /// O `next` respondeu e a faixa não tem aba Letras (ou é um arquivo do PC).
    Absent,
    /// v2.1.1: o `next` falhou: pode haver letra oficial, e "sem letra" não vai para o
    /// cache. Antes, um tropeço da rede nesta hora deixava a faixa sem letra por dias.
    Unknown,
}

/// Busca nas fontes (sem cache).
pub async fn fetch(api: &InnerTube, official: OfficialId<'_>, track: &Track) -> Fetched {
    let mut ok = official != OfficialId::Unknown;
    let lyrics_id = match official {
        OfficialId::Known(id) => Some(id),
        OfficialId::Absent | OfficialId::Unknown => None,
    };
    let official = match lyrics_id {
        Some(id) => match api.lyrics(id).await {
            Ok(l) => l,
            Err(e) => {
                tracing::debug!("letra oficial: {}", redact::error(&e));
                ok = false;
                None
            }
        },
        None => None,
    };
    if official.as_ref().is_some_and(|l| l.synced) {
        return Fetched { lyrics: official, definitive: true };
    }
    let lrclib = match crate::api::lrclib::fetch(api.http(), track).await {
        Ok(l) => l,
        Err(e) => {
            tracing::debug!("lrclib: {}", redact::error(&e));
            ok = false;
            None
        }
    };
    let lyrics = pick(official, lrclib);
    Fetched { definitive: definitive(ok, lyrics.as_ref()), lyrics }
}

/// Pode ir para o cache? Todas as fontes responderam, ou já é a melhor possível (com
/// tempos). Texto puro com uma fonte fora do ar aparece agora, mas é buscado de novo.
fn definitive(all_answered: bool, lyrics: Option<&Lyrics>) -> bool {
    all_answered || lyrics.is_some_and(|l| l.synced)
}

/// Teto do `.lrc` local (uma letra com tempos tem poucos KB).
pub const MAX_LRC_BYTES: u64 = 512 * 1024;
/// Rótulo da fonte mostrado sob a letra.
pub const SOURCE_LOCAL: &str = "Fonte: arquivo .lrc ao lado da música";

/// Texto de um `.lrc`: UTF-8 (com ou sem BOM), UTF-16 com BOM ou, se não for
/// UTF-8 válido, Windows-1252/Latin-1 (`.lrc` antigos de players do Windows).
pub fn decode_text(b: &[u8]) -> String {
    if let Some(rest) = b.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(rest).into_owned();
    }
    let utf16 = |rest: &[u8], le: bool| {
        let units: Vec<u16> = rest.as_chunks::<2>().0.iter().map(|c| if le { u16::from_le_bytes(*c) } else { u16::from_be_bytes(*c) }).collect();
        String::from_utf16_lossy(&units)
    };
    if let Some(rest) = b.strip_prefix(&[0xFF, 0xFE]) {
        return utf16(rest, true);
    }
    if let Some(rest) = b.strip_prefix(&[0xFE, 0xFF]) {
        return utf16(rest, false);
    }
    match std::str::from_utf8(b) {
        Ok(s) => s.to_owned(),
        Err(_) => b.iter().map(|&c| c as char).collect(),
    }
}

/// v2.0: letra do `.lrc` com o mesmo nome do arquivo de áudio (só leitura; até
/// [`MAX_LRC_BYTES`]). Com tempos = sincronizada; sem tempos = texto.
pub fn sidecar_lrc(audio: &std::path::Path) -> Option<Lyrics> {
    let p = audio.with_extension("lrc");
    let meta = std::fs::metadata(&p).ok()?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_LRC_BYTES {
        return None;
    }
    let text = decode_text(&std::fs::read(&p).ok()?);
    let clean = |t: &str| t.chars().filter(|c| !c.is_control()).take(500).collect::<String>();
    let (mut synced, mut words) = crate::api::lrclib::parse_lrc(&text);
    synced.truncate(5000);
    words.truncate(5000);
    for (i, l) in synced.iter_mut().enumerate() {
        let t = clean(&l.text);
        if t != l.text {
            // Texto encurtado: as posições das palavras deixam de valer.
            if let Some(w) = words.get_mut(i) {
                w.clear();
            }
            l.text = t;
        }
    }
    if !synced.is_empty() {
        return Some(Lyrics { words, ..Lyrics::new(synced, SOURCE_LOCAL) });
    }
    let plain: Vec<crate::models::LyricLine> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !(l.starts_with('[') && l.ends_with(']')))
        .take(5000)
        .map(|l| crate::models::LyricLine { start_ms: None, text: clean(l) })
        .collect();
    (!plain.is_empty()).then(|| Lyrics::new(plain, SOURCE_LOCAL))
}

/// v2.1.0: letras que trazem a romanização e/ou a tradução como versos extras **com o
/// mesmo tempo** do original (comum em `.lrc` de músicas asiáticas e no LRCLIB) ficam só
/// com o original na lista; as outras versões vão para [`Lyrics::embedded`], mostradas
/// pelos botões Romaji/Translation. Só quando é o padrão da letra inteira: dois versos
/// cantados juntos uma vez ou outra (dueto) continuam como estão.
pub fn fold_alternates(l: Lyrics) -> Lyrics {
    if !l.synced || !l.embedded.is_empty() || l.lines.len() < 4 {
        return l;
    }
    // Grupos de versos no mesmo instante (repetição idêntica conta uma vez).
    let mut groups: Vec<Vec<usize>> = Vec::new();
    for (i, line) in l.lines.iter().enumerate() {
        match groups.last_mut() {
            Some(g) if l.lines[g[0]].start_ms == line.start_ms => {
                if g.iter().all(|k| l.lines[*k].text != line.text) {
                    g.push(i);
                }
            }
            _ => groups.push(vec![i]),
        }
    }
    let sung = groups.iter().filter(|g| !l.lines[g[0]].text.trim().is_empty()).count();
    let doubled = groups.iter().filter(|g| g.len() > 1).count();
    if doubled < 3 || doubled * 2 < sung || groups.iter().any(|g| g.len() > 4) {
        return l;
    }
    let text = |g: &[usize], k: usize| g.get(k).map_or("", |i| l.lines[*i].text.as_str());
    let main: Vec<&str> = groups.iter().map(|g| text(g, 0)).collect();
    let script = crate::util::romanize::detect(main.iter().copied());
    let mut embedded = crate::models::LyricsAlt::default();
    for k in 1..4 {
        let (mains, alts): (Vec<&str>, Vec<&str>) = groups.iter().filter(|g| g.len() > k).map(|g| (text(g, 0), text(g, k))).unzip();
        if alts.len() < 3 {
            continue;
        }
        let column = || groups.iter().map(|g| text(g, k).to_owned()).collect::<Vec<_>>();
        let roman = script.is_some_and(|s| crate::util::romanize::looks_romanized(s, &mains, &alts));
        if roman && embedded.roman.is_empty() {
            embedded.roman = column();
        } else if !roman && embedded.trans.is_empty() {
            embedded.trans = column();
        }
    }
    let lines = groups.iter().map(|g| l.lines[g[0]].clone()).collect();
    let words = if l.words.is_empty() { Vec::new() } else { groups.iter().map(|g| l.words.get(g[0]).cloned().unwrap_or_default()).collect() };
    Lyrics { words, embedded, ..Lyrics::new(lines, l.source) }
}

/// Cache primeiro; senão busca e grava. `lyrics_id` vem do `next` da faixa.
/// v2.0: arquivo do PC com `.lrc` ao lado = essa letra, antes do cache.
/// v2.1.0: sempre passada por [`fold_alternates`] (vale para o que já estava guardado).
pub async fn cached(api: &InnerTube, store: &Store, official: OfficialId<'_>, track: &Track) -> anyhow::Result<Option<Lyrics>> {
    Ok(load(api, store, official, track).await?.map(fold_alternates))
}

async fn load(api: &InnerTube, store: &Store, official: OfficialId<'_>, track: &Track) -> anyhow::Result<Option<Lyrics>> {
    if let Some(path) = track.local_path.clone() {
        let local = tokio::task::spawn_blocking(move || sidecar_lrc(std::path::Path::new(&path))).await.ok().flatten();
        if local.is_some() {
            return Ok(local);
        }
    }
    if let Some(hit) = store.lyrics_get(&track.video_id) {
        return Ok(hit);
    }
    let f = fetch(api, official, track).await;
    if f.definitive {
        store.lyrics_put(&track.video_id, f.lyrics.as_ref());
    } else if f.lyrics.is_none() {
        anyhow::bail!("{FETCH_FAILED}");
    }
    Ok(f.lyrics)
}

/// v2.1.5: letra de um clipe com outra duração (`clip::gap_of`) que a da música `song`. A dele
/// mesmo vale quando tem tempos: o LRCLIB guarda letras por duração, e as músicas com cena ou
/// introdução no clipe costumam ter a da versão em vídeo (o YouTube só dá o texto). Sem ela,
/// entram os tempos da faixa do álbum, marcados com [`Lyrics::shifted`].
pub async fn for_clip(api: &InnerTube, store: &Store, official: OfficialId<'_>, clip: &Track, song: &Track) -> anyhow::Result<Option<Lyrics>> {
    let own = cached(api, store, official, clip).await;
    if matches!(&own, Ok(Some(l)) if l.synced) {
        return own;
    }
    prefetch(api, store, song).await;
    match store.lyrics_get(&song.video_id).flatten().filter(|l| l.synced) {
        Some(l) => Ok(Some(Lyrics { shifted: true, ..fold_alternates(l) })),
        None => own,
    }
}

/// Para downloads offline: garante a letra no cache (descobre o `MPLY…` pelo `next`).
pub async fn prefetch(api: &InnerTube, store: &Store, track: &Track) {
    if store.lyrics_get(&track.video_id).is_some() {
        return;
    }
    let info = api.watch_info(&track.video_id, None).await;
    let official = match &info {
        Ok(info) => info.lyrics_id.as_deref().map_or(OfficialId::Absent, OfficialId::Known),
        Err(e) => {
            tracing::debug!("letra offline (next): {}", redact::error(e));
            OfficialId::Unknown
        }
    };
    let f = fetch(api, official, track).await;
    if f.definitive {
        store.lyrics_put(&track.video_id, f.lyrics.as_ref());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::LyricLine;

    fn l(synced: bool, src: &str) -> Lyrics {
        let line = LyricLine { start_ms: synced.then_some(1000), text: "a".into() };
        Lyrics::new(vec![line], src)
    }

    /// v2.1.5: clipe com outra duração: a letra dele com tempos vale como está; sem ela, entra
    /// a da música, marcada; sem nenhuma com tempos, fica o texto do clipe.
    #[tokio::test]
    async fn v215_clip_borrows_the_song_times() {
        let api = InnerTube::new(crate::api::build_http_client().unwrap(), "pt", "BR");
        let t = |id: &str| Track { video_id: id.into(), title: "t".into(), artist: "a".into(), ..Default::default() };
        let (clip, song) = (t("ccccccccc01"), t("sssssssss01"));
        for (own, album, want) in [
            (Some(l(true, "clipe")), Some(l(true, "álbum")), Some((true, "clipe", false))),
            (Some(l(false, "clipe")), Some(l(true, "álbum")), Some((true, "álbum", true))),
            (None, Some(l(true, "álbum")), Some((true, "álbum", true))),
            (Some(l(false, "clipe")), Some(l(false, "álbum")), Some((false, "clipe", false))),
            (Some(l(false, "clipe")), None, Some((false, "clipe", false))),
            (None, None, None),
        ] {
            // Tudo já em cache: nada vai à rede.
            let store = Store::in_memory(1).unwrap();
            store.lyrics_put(&clip.video_id, own.as_ref());
            store.lyrics_put(&song.video_id, album.as_ref());
            let got = for_clip(&api, &store, OfficialId::Absent, &clip, &song).await.unwrap();
            assert_eq!(got.as_ref().map(|l| (l.synced, l.source.as_str(), l.shifted)), want);
            assert_eq!(store.lyrics_get(&clip.video_id).flatten(), own, "a emprestada nunca vira a do clipe");
        }
    }

    /// v2.1.1: falha de rede no `next` ou na fonte oficial não vira "sem letra" (nem texto
    /// sem tempos) guardado: só o que é definitivo vai para o cache.
    #[test]
    fn v211_network_failures_never_poison_the_lyrics_cache() {
        let line = |t: Option<u64>| crate::models::LyricLine { start_ms: t, text: "verso".into() };
        let synced = Lyrics { synced: true, ..Lyrics::new(vec![line(Some(1000))], "x") };
        let plain = Lyrics { synced: false, ..Lyrics::new(vec![line(None)], "x") };
        assert!(definitive(true, None), "todas responderam: não tem letra mesmo");
        assert!(definitive(true, Some(&plain)) && definitive(true, Some(&synced)));
        assert!(!definitive(false, None), "antes: \"sem letra\" por dias");
        assert!(!definitive(false, Some(&plain)), "antes: a versão sem tempos ficava para sempre");
        assert!(definitive(false, Some(&synced)), "melhor que esta não há");
        assert_ne!(OfficialId::Unknown, OfficialId::Absent);
    }

    #[test]
    fn strategy_prefers_synced_then_official() {
        assert_eq!(pick(Some(l(true, "yt")), Some(l(true, "lrc"))).unwrap().source, "yt");
        assert_eq!(pick(Some(l(false, "yt")), Some(l(true, "lrc"))).unwrap().source, "lrc");
        assert_eq!(pick(Some(l(false, "yt")), Some(l(false, "lrc"))).unwrap().source, "yt");
        assert_eq!(pick(None, Some(l(false, "lrc"))).unwrap().source, "lrc");
        assert!(pick(None, None).is_none());
    }

    /// Cache: letra gravada volta idêntica (abre offline); "sem letra" expira em 7 dias.
    #[test]
    fn sqlite_cache_roundtrip_and_miss_ttl() {
        let store = Store::in_memory(1).unwrap();
        assert!(store.lyrics_get("aaaaaaaaaaa").is_none(), "nunca buscada");
        let lyr = Lyrics::new(
            vec![
                LyricLine { start_ms: Some(1500), text: "Primeira".into() },
                LyricLine { start_ms: Some(4000), text: "Ção — ✓ 日本".into() },
            ],
            "Fonte: LRCLIB",
        );
        store.lyrics_put("aaaaaaaaaaa", Some(&lyr));
        assert_eq!(store.lyrics_get("aaaaaaaaaaa"), Some(Some(lyr.clone())));
        store.lyrics_put("bbbbbbbbbbb", None);
        assert_eq!(store.lyrics_get("bbbbbbbbbbb"), Some(None), "ausência confirmada");
        assert_eq!(store.lyrics_count(), 2);
        // Ausência antiga: busca de novo.
        store.lyrics_put_at_for_test("bbbbbbbbbbb", crate::cache::url_cache::now_unix() as i64 - crate::cache::store::LYRICS_MISS_TTL - 1);
        assert!(store.lyrics_get("bbbbbbbbbbb").is_none());
        // Persistência real em disco (nova conexão = "próxima execução").
        let dir = std::env::temp_dir().join(format!("ytm-lyrics-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("library.db");
        Store::open(&db).unwrap().lyrics_put("ccccccccccc", Some(&lyr));
        assert_eq!(Store::open(&db).unwrap().lyrics_get("ccccccccccc"), Some(Some(lyr)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// v2.1.0: LRC com original, romaji e tradução no mesmo tempo vira uma lista só com o
    /// original; dueto ocasional fica como está.
    #[test]
    fn v210_same_time_lines_become_versions() {
        let lrc = |s: &str| {
            let (lines, words) = crate::api::lrclib::parse_lrc(s);
            fold_alternates(Lyrics { words, ..Lyrics::new(lines, "x") })
        };
        let l = lrc(
            "[00:00.85]夢を見るのも悪くないでしょう\n[00:00.85]Yume o miru no mo warukunai deshō\n[00:00.85]Sonhar também não faz mal\n\
             [00:06.65]今でも海のことを思い出す\n[00:06.65]Ima demo umi no koto o omoidasu\n[00:06.65]Ainda me lembro do mar\n\
             [00:12.34]荷物を取りに戻るように\n[00:12.34]Nimotsu o tori ni modoru yō ni\n[00:12.34]Como quem volta para buscar a mala\n\
             [00:18.00]\n[00:20.00]Oh my love\n",
        );
        assert_eq!(l.lines.len(), 5);
        assert_eq!(l.lines[1].text, "今でも海のことを思い出す");
        assert_eq!(l.embedded.roman[0], "Yume o miru no mo warukunai deshō");
        assert_eq!(l.embedded.trans[2], "Como quem volta para buscar a mala");
        assert_eq!((l.embedded.roman[4].as_str(), l.embedded.roman.len(), l.embedded.trans.len()), ("", 5, 5));
        assert!(l.synced);
        // Só a tradução (caso real do LRCLIB, em vietnamita).
        let l = lrc("[00:01.00]海へ行く\n[00:01.00]Chúng ta đi biển\n[00:02.00]今日は\n[00:02.00]Hôm nay trời đẹp\n[00:03.00]荷物\n[00:03.00]Hành lý ở đây\n");
        assert_eq!((l.lines.len(), l.embedded.roman.len(), l.embedded.trans.len()), (3, 0, 3));
        // Dueto: uma coincidência não muda a letra.
        let duet = "[00:01.00]a\n[00:02.00]b\n[00:02.00]c\n[00:03.00]d\n[00:04.00]e\n";
        let l = lrc(duet);
        assert_eq!(l.lines.len(), 5);
        assert!(l.embedded.is_empty());
        // Sem tempo, vazia ou gigante: intacta, sem pânico.
        for l in [Lyrics::new(vec![], ""), Lyrics::new(vec![LyricLine { start_ms: None, text: "x".into() }; 9], "")] {
            assert_eq!(fold_alternates(l.clone()), l);
        }
    }

    /// v2.0: `.lrc` ao lado do arquivo do PC — UTF-8 com BOM, UTF-16 e Latin-1;
    /// sincronizado ou só texto; grande demais ou ausente = nada.
    #[test]
    fn v20_sidecar_lrc_encodings_and_limits() {
        let dir = std::env::temp_dir().join(format!("ytm-lrc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let audio = dir.join("Canção.flac");
        assert!(sidecar_lrc(&audio).is_none(), "sem .lrc");

        let mut bom = vec![0xEF, 0xBB, 0xBF];
        bom.extend_from_slice("[ti:x]
[00:01.00]Olá
[00:03.50]Coração
".as_bytes());
        std::fs::write(dir.join("Canção.lrc"), &bom).unwrap();
        let l = sidecar_lrc(&audio).expect("letra local");
        assert!(l.synced);
        assert_eq!(l.source, SOURCE_LOCAL);
        assert_eq!(l.lines.iter().map(|x| x.text.as_str()).collect::<Vec<_>>(), ["Olá", "Coração"]);

        let mut utf16 = vec![0xFF, 0xFE];
        for u in "[00:02.00]さくら さくら".encode_utf16() {
            utf16.extend_from_slice(&u.to_le_bytes());
        }
        std::fs::write(dir.join("Canção.lrc"), &utf16).unwrap();
        assert_eq!(sidecar_lrc(&audio).unwrap().lines[0].text, "さくら さくら");

        std::fs::write(dir.join("Canção.lrc"), b"Linha sem tempo\n[ar:Banda]\nCora\xe7\xe3o\n").unwrap();
        let plain = sidecar_lrc(&audio).unwrap();
        assert!(!plain.synced);
        assert_eq!(plain.lines.iter().map(|x| x.text.as_str()).collect::<Vec<_>>(), ["Linha sem tempo", "Coração"], "Latin-1");

        std::fs::write(dir.join("Canção.lrc"), vec![b'a'; MAX_LRC_BYTES as usize + 1]).unwrap();
        assert!(sidecar_lrc(&audio).is_none(), "grande demais");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
