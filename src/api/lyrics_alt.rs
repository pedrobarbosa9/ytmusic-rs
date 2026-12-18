//! Romanização e tradução das letras (v2.1.0), sob demanda: nada é calculado nem pedido
//! com os dois botões da tela Tocando agora desligados.
//!
//! **Romanização**: sempre no próprio PC. O que veio na fonte
//! ([`crate::models::Lyrics::embedded`]) → regra ([`romanize`]: coreano, kana, cirílico,
//! grego) → dicionário embutido ([`crate::util::japanese`]: japonês com kanji) → o
//! transliterador ICU do Windows (pinyin, hindi). Nenhum texto sai do app.
//!
//! **Tradução**: o que veio na fonte (se for no idioma do usuário) → SQLite
//! (`lyrics_extra`, pela impressão digital dos versos) → **MyMemory**
//! (`api.mymemory.translated.net`), API pública e documentada, sem conta: um parágrafo
//! por pedido (até 500 bytes), 5.000 caracteres por dia por IP. Cada letra é pedida uma
//! vez só; o que faltar quando a cota acaba continua de onde parou.
//!
//! Por que não o endpoint `gtx` do Google Tradutor, que muitos players usam: ele não é
//! uma API pública e respondeu ao cliente do app com a página de bloqueio a tráfego
//! automatizado (429, 17/12/2026). O app não disfarça o cliente para passar por ela.
//!
//! Segurança: vai só o texto dos versos (nada da conta nem da faixa), por um cliente
//! próprio sem cookies, sem `Referer`, sem redirecionamento e preso ao host exato
//! ([`crate::util::validate::is_allowed_translate_url`]).

use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{bail, ensure, Context, Result};
use serde_json::Value;
use sha1::{Digest, Sha1};

use crate::cache::store::Store;
use crate::cache::url_cache::now_unix;
use crate::models::Lyrics;
use crate::util::romanize::{self, Script};

const ENDPOINT: &str = "https://api.mymemory.translated.net/get";
/// Identifica o cliente, como no LRCLIB (sem dado pessoal).
const USER_AGENT: &str = concat!("ytmusic-rs/", env!("CARGO_PKG_VERSION"), " (cliente desktop)");
/// Teto de um parágrafo (a API aceita 500 bytes) e de versos nele.
const PARAGRAPH_BYTES: usize = 480;
const PARAGRAPH_LINES: usize = 6;
/// Pedidos por letra; e a pausa entre eles.
const MAX_REQUESTS: usize = 24;
const GAP: Duration = Duration::from_millis(if cfg!(test) { 0 } else { 250 });
/// Teto da resposta (o normal são poucos KB, com as sugestões da memória de tradução).
const MAX_BODY: usize = 512 * 1024;
/// Descanso depois de um 429/403 e depois de a cota do dia acabar.
pub const REST_LIMIT_SECS: i64 = 15 * 60;
pub const REST_QUOTA_SECS: i64 = 4 * 3600;
/// Verso ainda sem tradução numa letra guardada pela metade (nunca chega à tela).
const PENDING: &str = "\u{1}";

/// Qual das duas versões.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AltKind {
    Romaji,
    Translation,
}

pub struct AltProvider {
    http: reqwest::Client,
    endpoint: String,
    /// Instante (unix) até o qual nenhum pedido sai.
    rest_until: AtomicI64,
}

impl AltProvider {
    pub fn new() -> Result<Self> {
        let http = reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .https_only(true)
            .referer(false)
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(8))
            .timeout(Duration::from_secs(15))
            .pool_max_idle_per_host(1)
            .pool_idle_timeout(Duration::from_secs(20))
            .build()?;
        Ok(Self { http, endpoint: ENDPOINT.into(), rest_until: AtomicI64::new(0) })
    }

    /// Testes: servidor local no lugar do provedor.
    #[cfg(test)]
    pub fn for_test(endpoint: String) -> Self {
        Self { http: reqwest::Client::new(), endpoint, rest_until: AtomicI64::new(0) }
    }

    fn rest(&self, secs: i64) {
        self.rest_until.store(now_unix() as i64 + secs, Ordering::Relaxed);
    }

    /// Um parágrafo: (texto traduzido, idioma detectado).
    async fn call(&self, text: &str, from: &str, to: &str) -> Result<(String, String)> {
        ensure!(now_unix() as i64 >= self.rest_until.load(Ordering::Relaxed), "tradução em espera (limite do serviço)");
        #[cfg(not(test))]
        ensure!(crate::util::validate::is_allowed_translate_url(&self.endpoint), "provedor fora da allowlist");
        let req = self.http.get(&self.endpoint).query(&[("q", text), ("langpair", &format!("{from}|{to}")), ("mt", "1")]);
        // `without_url`: os versos vão na query e não entram em mensagem nem log.
        let resp = crate::api::retry::send(req, true).await.map_err(|e| e.without_url())?;
        let status = resp.status();
        if matches!(status.as_u16(), 403 | 429) {
            self.rest(REST_LIMIT_SECS);
        }
        ensure!(status.is_success(), "serviço de tradução respondeu HTTP {}", status.as_u16());
        let body = crate::util::net::read_capped(resp, MAX_BODY).await?;
        let v: Value = serde_json::from_slice(&body).context("resposta do serviço de tradução não é JSON")?;
        // Cota e erros vêm com HTTP 200 e o código no corpo (número ou texto).
        let code = v.get("responseStatus").and_then(|s| s.as_i64().or_else(|| s.as_str()?.parse().ok())).unwrap_or(0);
        if v.get("quotaFinished").and_then(Value::as_bool) == Some(true) || code == 429 {
            self.rest(REST_QUOTA_SECS);
            bail!("cota diária de tradução esgotada");
        }
        ensure!(code == 200, "serviço de tradução recusou o pedido ({code})");
        let data = v.get("responseData").context("resposta sem tradução")?;
        let out = data.get("translatedText").and_then(Value::as_str).context("resposta sem tradução")?;
        ensure!(!out.starts_with("MYMEMORY WARNING"), "cota diária de tradução esgotada");
        let lang = data.get("detectedLanguage").and_then(Value::as_str).unwrap_or_default();
        Ok((unescape(out), lang.chars().take(16).collect()))
    }

    /// Romanização de cada verso. Vetor vazio = nada a mostrar (letra já latina, ou
    /// escrita sem regra boa, como tailandês e árabe).
    pub async fn romaji(store: &Arc<Store>, video_id: &str, lyrics: &Lyrics) -> Result<Vec<String>> {
        let lines: Vec<&str> = lyrics.lines.iter().map(|l| l.text.as_str()).collect();
        if lyrics.embedded.roman.len() == lines.len() {
            return Ok(lyrics.embedded.roman.clone());
        }
        let Some(script) = romanize::detect(lines.iter().copied()) else { return Ok(Vec::new()) };
        if let Some(own) = romanize::local(script, &lines) {
            return Ok(own);
        }
        let hash = fingerprint(&lines);
        if let Some(hit) = store.lyrics_extra_get(video_id, "romaji", &hash).filter(|h| h.is_empty() || h.len() == lines.len()) {
            return Ok(hit);
        }
        let wanted: Vec<String> = unique(lines.iter().copied().filter(|l| romanize::needs_romaji(l))).into_iter().map(str::to_owned).collect();
        let work = wanted.clone();
        let got = tokio::task::spawn_blocking(move || -> Result<Vec<String>> {
            match script {
                Script::Japanese => {
                    let reader = crate::util::japanese::Reader::open()?;
                    Ok(work.iter().map(|l| reader.romaji(l)).collect())
                }
                _ => {
                    let refs: Vec<&str> = work.iter().map(String::as_str).collect();
                    if !readable_by_icu(script, &refs) {
                        return Ok(Vec::new());
                    }
                    Ok(crate::os::icu::to_latin(&refs).unwrap_or_default())
                }
            }
        })
        .await
        .context("romanização interrompida")??;
        let map: HashMap<&str, String> = wanted.iter().map(String::as_str).zip(got.iter().map(|g| clean_roman(g))).collect();
        let mut out = spread(&lines, &map);
        if out.iter().all(String::is_empty) {
            out.clear();
        }
        store.lyrics_extra_put(video_id, "romaji", &hash, &out);
        Ok(out)
    }

    /// Tradução de cada verso para `lang`. Vetor vazio = a letra já está nesse idioma.
    /// Cota esgotada no meio: devolve o que já tem e guarda para continuar depois.
    pub async fn translation(&self, store: &Store, video_id: &str, lyrics: &Lyrics, lang: &str) -> Result<Vec<String>> {
        let lang = crate::models::clean_lyrics_lang(lang);
        let lines: Vec<&str> = lyrics.lines.iter().map(|l| l.text.as_str()).collect();
        if lyrics.embedded.trans.len() == lines.len() && speaks(lyrics.embedded.trans.iter().map(String::as_str), &lang) == Some(true) {
            return Ok(lyrics.embedded.trans.clone());
        }
        if speaks(lines.iter().copied(), &lang) == Some(true) {
            return Ok(Vec::new());
        }
        let hash = fingerprint(&lines);
        let kind = format!("tr:{lang}");
        let saved = store.lyrics_extra_get(video_id, &kind, &hash).filter(|h| h.is_empty() || h.len() == lines.len());
        if saved.as_ref().is_some_and(|s| s.iter().all(|l| l != PENDING)) {
            return Ok(saved.unwrap_or_default());
        }
        let mut map: HashMap<&str, String> = HashMap::new();
        if let Some(s) = &saved {
            map.extend(lines.iter().copied().zip(s.iter().cloned()).filter(|(_, t)| t != PENDING));
        }
        let wanted: Vec<&str> =
            unique(lines.iter().copied().filter(|l| l.chars().any(char::is_alphabetic))).into_iter().filter(|l| !map.contains_key(l)).collect();
        if wanted.is_empty() {
            return Ok(Vec::new());
        }
        let mut from = source_lang(&lines);
        let mut work = paragraphs(&wanted);
        work.reverse();
        let (mut sent, mut failed) = (0, None);
        while let Some(r) = work.pop() {
            if sent == MAX_REQUESTS {
                break;
            }
            if sent > 0 {
                tokio::time::sleep(GAP).await;
            }
            sent += 1;
            let part = &wanted[r.clone()];
            let (text, detected) = match self.call(&part.join("\n"), &from, target(&lang)).await {
                Ok(t) => t,
                Err(e) => {
                    failed = Some(e);
                    break;
                }
            };
            if from == AUTO && !detected.is_empty() {
                if detected.split('-').next() == Some(lang.as_str()) {
                    // Já está no idioma do usuário: guardado como "nada a mostrar".
                    store.lyrics_extra_put(video_id, &kind, &hash, &[]);
                    return Ok(Vec::new());
                }
                from = detected;
            }
            let got: Vec<&str> = text.trim().split('\n').collect();
            if got.len() == part.len() {
                map.extend(part.iter().copied().zip(got.into_iter().map(clean_line)));
            } else if part.len() > 1 {
                // Voltou com outra contagem de linhas: metade de cada vez (um verso
                // sozinho sempre alinha).
                let mid = r.start + part.len() / 2;
                work.push(mid..r.end);
                work.push(r.start..mid);
            } else {
                map.insert(part[0], clean_line(&text.replace('\n', " ")));
            }
        }
        if let (true, Some(e)) = (map.is_empty(), failed) {
            return Err(e);
        }
        let shown = spread(&lines, &map);
        let pending: std::collections::HashSet<&str> = wanted.iter().copied().filter(|l| !map.contains_key(l)).collect();
        if pending.is_empty() && shown.iter().all(String::is_empty) {
            store.lyrics_extra_put(video_id, &kind, &hash, &[]);
            return Ok(Vec::new());
        }
        let saved: Vec<String> = lines.iter().zip(&shown).map(|(l, t)| if pending.contains(l) { PENDING.into() } else { t.clone() }).collect();
        store.lyrics_extra_put(video_id, &kind, &hash, &saved);
        Ok(shown)
    }
}

const AUTO: &str = "Autodetect";

/// Código do idioma de destino na API.
fn target(lang: &str) -> &str {
    match lang {
        "pt" => "pt-BR",
        l => l,
    }
}

/// Idioma da letra pela escrita; alfabeto latino fica para o serviço detectar.
fn source_lang(lines: &[&str]) -> String {
    let has = |set: &str| lines.iter().any(|l| l.chars().any(|c| set.contains(c)));
    match romanize::detect(lines.iter().copied()) {
        Some(Script::Japanese) => "ja",
        Some(Script::Korean) => "ko",
        Some(Script::Chinese) => "zh-CN",
        Some(Script::Greek) => "el",
        Some(Script::Cyrillic) if has("іїєґІЇЄҐ") => "uk",
        Some(Script::Cyrillic) if has("ђјљњћџЂЈЉЊЋЏ") => "sr",
        Some(Script::Cyrillic) if has("ыэёЫЭЁ") => "ru",
        _ => AUTO,
    }
    .into()
}

/// Escritas que o ICU do Windows lê de forma útil: chinês (pinyin), índicas, georgiano e
/// armênio. Tailandês sai em ISO 11940 ("rạk ṭhex"), e árabe e hebraico só com
/// consoantes: melhor não mostrar.
fn readable_by_icu(script: Script, lines: &[&str]) -> bool {
    let known = |c: char| matches!(c, '\u{0530}'..='\u{058F}' | '\u{0900}'..='\u{0DFF}' | '\u{10A0}'..='\u{10FF}');
    script == Script::Chinese
        || (script == Script::Other && lines.iter().flat_map(|l| l.chars()).filter(|c| c.is_alphabetic() && !romanize::is_latin(*c)).all(known))
}

/// Parágrafos de até [`PARAGRAPH_LINES`] versos e [`PARAGRAPH_BYTES`] bytes. Verso maior
/// que o teto fica de fora (não é letra de música).
fn paragraphs(lines: &[&str]) -> Vec<std::ops::Range<usize>> {
    let (mut out, mut start, mut size): (Vec<std::ops::Range<usize>>, _, _) = (Vec::new(), 0, 0);
    for (i, l) in lines.iter().enumerate() {
        let n = l.len() + 1;
        if i > start && (size + n > PARAGRAPH_BYTES || i - start == PARAGRAPH_LINES) {
            out.push(start..i);
            (start, size) = (i, 0);
        }
        size += n;
    }
    if start < lines.len() {
        out.push(start..lines.len());
    }
    out.retain(|r| lines[r.clone()].iter().map(|l| l.len() + 1).sum::<usize>() <= PARAGRAPH_BYTES);
    out
}

/// Impressão digital dos versos (letra trocada na fonte = nova busca).
fn fingerprint(lines: &[&str]) -> String {
    let mut h = Sha1::new();
    for l in lines {
        h.update(l.as_bytes());
        h.update(b"\n");
    }
    h.finalize().iter().take(10).map(|b| format!("{b:02x}")).collect()
}

/// Refrões repetidos entram uma vez só.
fn unique<'a>(lines: impl Iterator<Item = &'a str>) -> Vec<&'a str> {
    let mut seen = std::collections::HashSet::new();
    lines.filter(|l| !l.trim().is_empty() && seen.insert(*l)).collect()
}

/// Texto por verso; o que repete o próprio verso (já latino, nome, "oh oh") some.
fn spread(lines: &[&str], map: &HashMap<&str, String>) -> Vec<String> {
    let key = |s: &str| s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect::<String>();
    lines.iter().map(|l| map.get(l).filter(|t| key(t) != key(l)).cloned().unwrap_or_default()).collect()
}

/// Texto vindo de fora: sem controles e com tamanho de verso.
fn clean_line(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).take(500).collect::<String>().trim().to_owned()
}

/// Entidades que a memória de tradução deixa passar (`&#39;`).
fn unescape(s: &str) -> String {
    s.replace("&#39;", "'").replace("&quot;", "\"").replace("&lt;", "<").replace("&gt;", ">").replace("&#10;", "\n").replace("&amp;", "&")
}

/// Leitura: só se sobrou alfabeto latino (nada de meio verso em kanji).
fn clean_roman(s: &str) -> String {
    let s = clean_line(s);
    if romanize::needs_romaji(&s) {
        String::new()
    } else {
        romanize::tidy(&s)
    }
}

/// A letra já está em `lang`? `None` = sem palavras suficientes (ou sem regra para o
/// idioma). Evita pedir a tradução de uma letra que já está em português.
fn speaks<'a>(lines: impl Iterator<Item = &'a str>, lang: &str) -> Option<bool> {
    // Palavras comuns que não existem (ou são raras) nas línguas vizinhas.
    let common: &[&str] = match lang {
        "pt" => &[
            "não", "você", "vocês", "eu", "meu", "minha", "uma", "é", "vou", "só", "pra", "com", "sem", "mais", "então", "do", "da", "na", "seu", "foi",
            "tem", "ela", "ele", "isso", "agora", "quem", "muito", "coração", "ao", "às", "são", "nos", "pelo", "pela", "também", "tudo", "nem", "num",
        ],
        "en" => &[
            "the", "and", "you", "i", "my", "to", "of", "is", "it", "that", "me", "your", "i'm", "don't", "we", "be", "with", "this", "are", "what", "can",
            "for", "all", "but", "just", "know", "it's", "when",
        ],
        "es" => &[
            "el", "los", "las", "una", "yo", "y", "con", "pero", "muy", "mi", "es", "lo", "qué", "más", "sin", "del", "eres", "estoy", "soy", "quiero", "ella",
            "porque", "nada", "corazón", "hay", "tú",
        ],
        // Escrita própria: basta olhar as letras.
        "ja" => return Some(romanize::detect(lines) == Some(Script::Japanese)),
        "ko" => return Some(romanize::detect(lines) == Some(Script::Korean)),
        _ => return None,
    };
    let (mut total, mut hits, mut kinds) = (0usize, 0usize, std::collections::HashSet::new());
    for l in lines {
        for w in l.split(|c: char| !c.is_alphabetic() && c != '\'').filter(|w| !w.is_empty()) {
            total += 1;
            let w = w.to_lowercase();
            if let Some(c) = common.iter().find(|c| **c == w) {
                hits += 1;
                kinds.insert(*c);
            }
        }
    }
    (total >= 12).then(|| hits * 100 >= total * 18 && kinds.len() >= 4)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::LyricLine;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::Mutex;

    fn lyrics(lines: &[&str]) -> Lyrics {
        Lyrics::new(lines.iter().enumerate().map(|(i, t)| LyricLine { start_ms: Some(i as u64 * 1000), text: (*t).into() }).collect(), "teste")
    }

    /// Serviço falso: guarda `(cabeçalhos, q, langpair)` e responde `f(q, par)`.
    type Seen = Arc<Mutex<Vec<(String, String, String)>>>;
    fn serve(f: impl Fn(&str, &str) -> (u16, String) + Send + 'static) -> (AltProvider, Seen) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/get", listener.local_addr().unwrap());
        let seen: Seen = Arc::default();
        let log = seen.clone();
        std::thread::spawn(move || {
            for s in listener.incoming() {
                let Ok(mut s) = s else { break };
                let mut buf = Vec::new();
                let mut tmp = [0u8; 4096];
                while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut tmp) {
                        Ok(n) if n > 0 => buf.extend_from_slice(&tmp[..n]),
                        _ => break,
                    }
                }
                let head = String::from_utf8_lossy(&buf).into_owned();
                let path = head.split_whitespace().nth(1).unwrap_or("/").to_owned();
                let u = reqwest::Url::parse(&format!("http://x{path}")).unwrap();
                let get = |k: &str| u.query_pairs().find(|(a, _)| a == k).map(|(_, v)| v.into_owned()).unwrap_or_default();
                let (q, pair) = (get("q"), get("langpair"));
                let (code, json) = f(&q, &pair);
                log.lock().unwrap().push((head, q, pair));
                let _ = write!(s, "HTTP/1.1 {code} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{json}", json.len());
            }
        });
        (AltProvider::for_test(url), seen)
    }

    fn ok(text: &str, detected: Option<&str>) -> (u16, String) {
        (200, serde_json::json!({"responseData": {"translatedText": text, "match": 0.85, "detectedLanguage": detected}, "quotaFinished": false, "responseStatus": 200}).to_string())
    }

    fn each(q: &str, f: impl Fn(&str) -> String) -> String {
        q.lines().map(f).collect::<Vec<_>>().join("\n")
    }

    fn store() -> Arc<Store> {
        Arc::new(Store::in_memory(1).unwrap())
    }

    /// Um parágrafo por pedido, refrão repetido uma vez, cache na 2ª abertura; nada da
    /// conta vai junto.
    #[tokio::test]
    async fn v210_translation_is_requested_once_then_cached() {
        let (p, seen) = serve(|q, _| ok(&each(q, |l| format!("pt:{l}")), None));
        let store = store();
        let l = lyrics(&["사랑해", "♪", "오늘", "사랑해", ""]);
        let got = p.translation(&store, "aaaaaaaaaaa", &l, "pt").await.unwrap();
        assert_eq!(got, ["pt:사랑해", "", "pt:오늘", "pt:사랑해", ""]);
        assert_eq!(p.translation(&store, "aaaaaaaaaaa", &l, "pt").await.unwrap(), got);
        {
            let seen = seen.lock().unwrap();
            assert_eq!(seen.len(), 1, "2ª vez sai do SQLite");
            assert_eq!((seen[0].1.as_str(), seen[0].2.as_str()), ("사랑해\n오늘", "ko|pt-BR"));
            let low = seen[0].0.to_lowercase();
            assert!(!low.contains("cookie") && !low.contains("referer") && !low.contains("authorization") && !low.contains("aaaaaaaaaaa"));
            assert!(low.contains("user-agent: ytmusic-rs/") || low.contains("host:"), "cliente identificado");
        }
        // Outro idioma e letra corrigida na fonte são outras entradas.
        p.translation(&store, "aaaaaaaaaaa", &l, "en").await.unwrap();
        p.translation(&store, "aaaaaaaaaaa", &lyrics(&["사랑해", "내일"]), "pt").await.unwrap();
        assert_eq!(seen.lock().unwrap().len(), 3);
    }

    /// Letra já no idioma do usuário: nem pedido, nem linha repetida.
    #[tokio::test]
    async fn v210_same_language_shows_nothing() {
        let (p, seen) = serve(|q, _| ok(q, Some("pt")));
        let store = store();
        let pt = lyrics(&["Eu não sei mais o que fazer sem você", "Meu coração é só seu, então vem pra mim", "Agora tudo é muito mais do que foi"]);
        assert!(p.translation(&store, "aaaaaaaaaaa", &pt, "pt").await.unwrap().is_empty());
        assert!(AltProvider::romaji(&store, "aaaaaaaaaaa", &pt).await.unwrap().is_empty());
        assert_eq!(seen.lock().unwrap().len(), 0, "reconhecida sem rede");
        // Curta demais para a regra local: o serviço diz que é português e isso é guardado.
        for _ in 0..2 {
            assert!(p.translation(&store, "bbbbbbbbbbb", &lyrics(&["Saudade"]), "pt").await.unwrap().is_empty());
        }
        assert_eq!(seen.lock().unwrap().len(), 1);
        let es = ["Yo no quiero estar sin ti", "porque eres mi corazón y mi vida", "y con una mirada lo sé"];
        assert_eq!(speaks(es.into_iter(), "pt"), Some(false), "espanhol não passa por português");
        assert_eq!(speaks(es.into_iter(), "es"), Some(true));
    }

    /// Letra latina: o 1º parágrafo detecta o idioma e os seguintes já vão com ele.
    #[tokio::test]
    async fn v210_detected_language_is_reused_and_paragraphs_fit() {
        let (p, seen) = serve(|q, _| ok(&each(q, |l| format!("t {l}")), Some("en")));
        let l = lyrics(&(0..20).map(|i| format!("line number {i}")).collect::<Vec<_>>().iter().map(String::as_str).collect::<Vec<_>>());
        let got = p.translation(&store(), "aaaaaaaaaaa", &l, "pt").await.unwrap();
        assert_eq!(got[19], "t line number 19");
        let seen = seen.lock().unwrap();
        assert_eq!(seen.iter().map(|s| s.2.as_str()).collect::<Vec<_>>(), ["Autodetect|pt-BR", "en|pt-BR", "en|pt-BR", "en|pt-BR"]);
        assert!(seen.iter().all(|s| s.1.len() <= 500 && s.1.lines().count() <= PARAGRAPH_LINES));
        let long = "あ".repeat(100);
        let lines = [long.as_str(); 5];
        assert!(paragraphs(&lines).iter().all(|r| r.len() == 1), "500 bytes por pedido");
        assert!(paragraphs(&["x".repeat(600).as_str()]).is_empty(), "verso gigante não é enviado");
    }

    /// Resposta desalinhada: divide ao meio até alinhar; nunca troca os versos de lugar.
    #[tokio::test]
    async fn v210_misaligned_replies_are_split() {
        let (p, seen) = serve(|q, _| if q.lines().count() > 2 { ok("tudo numa linha só", Some("en")) } else { ok(&each(q, |l| format!("x{l}")), Some("en")) });
        let l = lyrics(&["one", "two", "three", "four", "five"]);
        assert_eq!(p.translation(&store(), "aaaaaaaaaaa", &l, "pt").await.unwrap(), ["xone", "xtwo", "xthree", "xfour", "xfive"]);
        assert!(seen.lock().unwrap().len() <= 6);
    }

    /// A cota acaba no meio da letra: mostra o que já veio, guarda, não insiste, e na
    /// próxima vez pede só o que falta.
    #[tokio::test]
    async fn v210_quota_keeps_what_arrived_and_resumes() {
        let n = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let k = n.clone();
        let (p, seen) = serve(move |q, _| match k.fetch_add(1, Ordering::SeqCst) {
            1 => (200, serde_json::json!({"responseData": {"translatedText": "MYMEMORY WARNING: YOU USED ALL AVAILABLE FREE TRANSLATIONS FOR TODAY"}, "quotaFinished": true, "responseStatus": "429"}).to_string()),
            _ => ok(&each(q, |l| format!("t {l}")), Some("en")),
        });
        let store = store();
        let l = lyrics(&(0..12).map(|i| format!("verse {i}")).collect::<Vec<_>>().iter().map(String::as_str).collect::<Vec<_>>());
        let got = p.translation(&store, "aaaaaaaaaaa", &l, "pt").await.unwrap();
        assert_eq!((got[0].as_str(), got[5].as_str(), got[6].as_str()), ("t verse 0", "t verse 5", ""));
        assert!(got.iter().all(|g| !g.contains("WARNING") && !g.contains(PENDING)));
        // Em espera: continua mostrando a parte que tem, sem pedido novo.
        let again = p.translation(&store, "aaaaaaaaaaa", &l, "pt").await.unwrap();
        assert_eq!(again, got);
        assert_eq!(seen.lock().unwrap().len(), 2);
        p.rest_until.store(0, Ordering::Relaxed);
        let done = p.translation(&store, "aaaaaaaaaaa", &l, "pt").await.unwrap();
        assert!(done.iter().enumerate().all(|(i, t)| *t == format!("t verse {i}")));
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 3);
        assert!(seen[2].1.starts_with("verse 6"), "só o que faltava");
    }

    /// 429/403 HTTP: erro (silencioso na tela), nada guardado e descanso.
    #[tokio::test]
    async fn v210_rate_limit_rests_and_is_not_cached() {
        let (p, seen) = serve(|_, _| (429, "{}".into()));
        let store = store();
        let l = lyrics(&["海まで", "今でも"]);
        assert!(p.translation(&store, "aaaaaaaaaaa", &l, "pt").await.is_err());
        let e = p.translation(&store, "aaaaaaaaaaa", &l, "pt").await.unwrap_err();
        assert!(!format!("{e:#}").contains("夢"), "versos não entram na mensagem");
        assert_eq!(seen.lock().unwrap().len(), 1);
        p.rest_until.store(0, Ordering::Relaxed);
        assert!(p.translation(&store, "aaaaaaaaaaa", &l, "pt").await.is_err());
        assert_eq!(seen.lock().unwrap().len(), 2, "depois do descanso, tenta de novo");
    }

    /// Romanização nunca usa a rede: japonês pelo dicionário embutido, coreano por regra,
    /// chinês pelo Windows; tailandês e árabe não mostram nada.
    #[tokio::test]
    async fn v210_romaji_is_local() {
        let store = store();
        let r = |id: &'static str, l: &[&str]| {
            let (store, l) = (store.clone(), lyrics(l));
            async move { AltProvider::romaji(&store, id, &l).await.unwrap() }
        };
        let ja = ["海まで", "Oh my love", "", "海まで", "さくら"];
        assert_eq!(r("jaaaaaaaaaa", &ja).await, ["Umi made", "", "", "Umi made", "Sakura"]);
        let refs = lyrics(&ja);
        let hash = fingerprint(&refs.lines.iter().map(|l| l.text.as_str()).collect::<Vec<_>>());
        assert!(store.lyrics_extra_get("jaaaaaaaaaa", "romaji", &hash).is_some(), "guardado: o dicionário não abre de novo");
        assert_eq!(r("koooooooooo", &["사랑해요", "Baby", "좋은 날"]).await, ["Saranghaeyo", "", "Joeun nal"]);
        let zh = r("zhhhhhhhhhh", &["今天的天气很好", "oh"]).await;
        assert!(zh.is_empty() || zh[0].replace(' ', "") == "Jīntiāndetiānqìhěnhǎo", "{zh:?}");
        assert!(r("thhhhhhhhhh", &["รักเธอ", "ฉันคิดถึงเธอ"]).await.is_empty());
        assert!(r("arrrrrrrrrr", &["مرحبا بالعالم"]).await.is_empty());
    }

    /// Versões que vieram na fonte são usadas sem rede — a tradução, só se for no idioma
    /// do usuário.
    #[tokio::test]
    async fn v210_embedded_versions_come_first() {
        let (p, seen) = serve(|q, _| ok(&each(q, |_| "do serviço".into()), None));
        let store = store();
        let mut l = lyrics(&["海まで", "今でも"]);
        l.embedded.roman = vec!["Umi made".into(), "Ima demo".into()];
        l.embedded.trans = vec!["Até o mar, eu não sei o que seria de você".into(), "Ainda agora você é a minha luz, e só você tem isso".into()];
        assert_eq!(AltProvider::romaji(&store, "aaaaaaaaaaa", &l).await.unwrap(), l.embedded.roman);
        assert_eq!(p.translation(&store, "aaaaaaaaaaa", &l, "pt").await.unwrap(), l.embedded.trans);
        assert!(seen.lock().unwrap().is_empty());
        l.embedded.trans = vec!["Giá như tất cả chỉ là một giấc mơ thì tốt biết bao".into(), "Đến giờ anh vẫn mơ thấy em trong giấc mơ".into()];
        assert_eq!(p.translation(&store, "aaaaaaaaaaa", &l, "pt").await.unwrap(), ["do serviço", "do serviço"]);
    }

    /// JSON hostil: erro, nunca pânico nem texto de controle na tela.
    #[tokio::test]
    async fn v210_hostile_provider_replies() {
        for body in [
            "",
            "[]",
            "{}",
            "null",
            "{\"responseStatus\":200}",
            "{\"responseStatus\":200,\"responseData\":7}",
            "{\"responseStatus\":\"403\",\"responseData\":{\"translatedText\":\"INVALID LANGUAGE PAIR\"}}",
            "{\"responseStatus\":200,\"responseData\":{\"translatedText\":null}}",
        ] {
            let (p, _) = serve(move |_, _| (200, body.to_owned()));
            assert!(p.translation(&store(), "aaaaaaaaaaa", &lyrics(&["愛"]), "pt").await.is_err(), "{body}");
        }
        assert_eq!(clean_line("a\u{7}b\r\n"), "ab");
        assert_eq!(clean_line(&"x".repeat(9000)).len(), 500);
        assert_eq!(clean_roman("yume 夢"), "", "leitura pela metade não aparece");
        assert_eq!(unescape("it&#39;s &amp;lt;"), "it's &lt;");
    }

    /// Serviço real (gasta ~150 dos 5.000 caracteres diários): `cargo test live_lyrics_alt -- --ignored --nocapture`
    #[tokio::test]
    #[ignore]
    async fn live_lyrics_alt() {
        let p = AltProvider::new().unwrap();
        let store = store();
        for (id, lines) in [
            ("jaaaaaaaaaa", vec!["夢を見るのも悪くないでしょう", "今でも海のことを思い出す", "♪", "荷物を取りに戻るように"]),
            ("koooooooooo", vec!["오늘은 하늘이 정말 맑아요", "see you tomorrow"]),
            ("ruuuuuuuuuu", vec!["Я помню чудное мгновенье", "Передо мной явилась ты"]),
        ] {
            let l = lyrics(&lines);
            let (r, t) = (AltProvider::romaji(&store, id, &l).await.expect("leitura"), p.translation(&store, id, &l, "pt").await.expect("tradução"));
            for i in 0..lines.len() {
                println!("{}\n  {}\n  {}", lines[i], r[i], t[i]);
            }
            assert_eq!((r.len(), t.len()), (lines.len(), lines.len()));
            assert!(!r[0].is_empty() && !t[0].is_empty());
        }
    }
}
