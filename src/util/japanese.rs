//! Romaji do japonês com kanji, offline (v2.1.0).
//!
//! `assets/ja-readings.bin` (1,6 MB, gerado por `scripts/build-ja-readings.py` a partir
//! do IPADIC) traz grafia, leitura e custos; aqui fica só o necessário do analisador
//! morfológico: busca por prefixo e Viterbi. A leitura sai pela pronúncia do dicionário
//! (は partícula → wa, 今日 → kyō) e as palavras são separadas por espaço, com auxiliares
//! e sufixos juntos do verbo (忘れ + た → wasureta).
//!
//! Custo: nada fica na memória. O dicionário é aberto para uma letra (~6 MB por alguns
//! milissegundos, fora da thread da UI) e solto em seguida; o resultado vai para o SQLite.

use std::io::Read;

use anyhow::{ensure, Context, Result};

use super::romanize::{is_han, is_kana, kana};

static DATA: &[u8] = include_bytes!("../../assets/ja-readings.bin");
/// Teto do conteúdo descomprimido (o arquivo é nosso; o teto só evita surpresa).
const MAX_RAW: usize = 32 * 1024 * 1024;
/// Contexto "substantivo comum" do IPADIC, usado em palavras desconhecidas.
const NOUN: u16 = 1285;
/// Custo de palavra fora do dicionário (katakana e letras: nomes e estrangeirismos).
const UNKNOWN: i32 = 6_000;
/// Grafia mais longa testada em cada posição (em caracteres).
const MAX_WORD: usize = 16;
/// Os custos de conexão foram divididos por isto na geração.
const STEP: i32 = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Class {
    Word,
    /// Junta na palavra anterior (auxiliar, sufixo, て/ば).
    Suffix,
    /// Junta na próxima (お, ご).
    Prefix,
    Symbol,
    /// Verbo auxiliar (いる, しまう, てる): junta só quando começa por て/で/ちゃ/と.
    AuxVerb,
}

pub struct Reader {
    /// Grafias em ordem de bytes, coladas; `ends[i]` fecha a `i`-ésima.
    text: Vec<u8>,
    ends: Vec<u32>,
    ctx: Vec<u16>,
    cost: Vec<i16>,
    pron: Vec<u8>,
    pron_ends: Vec<u32>,
    class: Vec<Class>,
    conn: Vec<i8>,
}

/// Fatia verificada do conteúdo descomprimido.
struct Cut<'a>(&'a [u8]);

impl<'a> Cut<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let (a, b) = self.0.split_at_checked(n).context("dicionário truncado")?;
        self.0 = b;
        Ok(a)
    }
    fn u32(&mut self) -> Result<usize> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into()?) as usize)
    }
}

impl Reader {
    /// Abre o dicionário embutido.
    pub fn open() -> Result<Self> {
        Self::parse(DATA)
    }

    fn parse(file: &[u8]) -> Result<Self> {
        let mut head = Cut(file);
        ensure!(head.take(4)? == b"YJR1", "dicionário de leituras desconhecido");
        let size = head.u32()?;
        ensure!(size <= MAX_RAW, "dicionário de leituras grande demais");
        let mut raw = Vec::with_capacity(size);
        flate2::read::ZlibDecoder::new(head.0).take(size as u64 + 1).read_to_end(&mut raw)?;
        ensure!(raw.len() == size, "dicionário de leituras incompleto");
        let mut c = Cut(&raw);
        let n = c.u32()?;
        let n_ctx = u16::from_le_bytes(c.take(2)?.try_into()?) as usize;
        let (suffixes, prons) = (c.u32()?, c.u32()?);
        let (shared, lens) = (c.take(n)?, c.take(n)?);
        let mut suffixes = Cut(c.take(suffixes)?);
        let (lo, hi) = (c.take(n)?, c.take(n)?);
        let ctx: Vec<u16> = lo.iter().zip(hi).map(|(l, h)| u16::from_le_bytes([*l, *h])).collect();
        let (lo, hi) = (c.take(n)?, c.take(n)?);
        let cost = lo.iter().zip(hi).map(|(l, h)| i16::from_le_bytes([*l, *h])).collect();
        let plen = c.take(n)?;
        let pron = c.take(prons)?.to_vec();
        let class = c
            .take(n_ctx)?
            .iter()
            .map(|b| match b {
                1 => Class::Suffix,
                2 => Class::Prefix,
                3 => Class::Symbol,
                4 => Class::AuxVerb,
                _ => Class::Word,
            })
            .collect();
        let conn = c.take(n_ctx * n_ctx)?.iter().map(|b| *b as i8).collect();
        ensure!(n_ctx > NOUN as usize && ctx.iter().all(|x| (*x as usize) < n_ctx), "contexto fora da tabela");

        let mut text: Vec<u8> = Vec::with_capacity(n * 10);
        let mut ends = Vec::with_capacity(n);
        let mut last = 0usize;
        for (k, len) in shared.iter().zip(lens) {
            let keep = last..last + *k as usize;
            ensure!(keep.end <= text.len(), "dicionário de leituras inválido");
            last = text.len();
            text.extend_from_within(keep);
            text.extend_from_slice(suffixes.take(*len as usize)?);
            ends.push(text.len() as u32);
        }
        let pron_ends: Vec<u32> = plen
            .iter()
            .scan(0u32, |at, n| {
                *at += *n as u32;
                Some(*at)
            })
            .collect();
        ensure!(pron_ends.last().copied().unwrap_or(0) as usize <= pron.len(), "leituras truncadas");
        Ok(Self { text, ends, ctx, cost, pron, pron_ends, class, conn })
    }

    fn surface(&self, i: usize) -> &[u8] {
        let start = i.checked_sub(1).map_or(0, |p| self.ends[p] as usize);
        &self.text[start..self.ends[i] as usize]
    }

    /// Verbetes com a grafia exata (a mesma palavra pode ter várias leituras).
    fn find(&self, word: &[u8]) -> std::ops::Range<usize> {
        let bound = |after: bool| {
            let (mut lo, mut hi) = (0, self.ends.len());
            while lo < hi {
                let mid = (lo + hi) / 2;
                let s = self.surface(mid);
                if s < word || (after && s == word) {
                    lo = mid + 1;
                } else {
                    hi = mid;
                }
            }
            lo
        };
        bound(false)..bound(true)
    }

    /// Leitura do verbete em kana (`None` = a própria grafia).
    fn reading(&self, i: usize) -> Option<String> {
        let start = i.checked_sub(1).map_or(0, |p| self.pron_ends[p]) as usize;
        let p = &self.pron[start..self.pron_ends[i] as usize];
        (!p.is_empty()).then(|| p.iter().filter_map(|b| char::from_u32(0x30A0 + *b as u32)).collect())
    }

    /// Palavras do verso: (leitura em kana ou a grafia, classe).
    fn words(&self, line: &str) -> Vec<(String, Class)> {
        struct Node {
            start: usize,
            ctx: u16,
            entry: Option<usize>,
            total: i32,
            prev: usize,
        }
        let at: Vec<usize> = line.char_indices().map(|(i, _)| i).chain([line.len()]).collect();
        let chars: Vec<char> = line.chars().collect();
        let n_ctx = self.class.len();
        // Espaço separa frases: sem isto, "baby 心" lia 心 como sufixo (shin).
        let space = self.find("\u{3000}".as_bytes()).next().map_or(NOUN, |e| self.ctx[e]);
        let link = |a: u16, b: u16| self.conn[a as usize * n_ctx + b as usize] as i32 * STEP;
        let mut nodes = vec![Node { start: 0, ctx: 0, entry: None, total: 0, prev: usize::MAX }];
        // Nós que terminam em cada caractere.
        let mut ending: Vec<Vec<usize>> = vec![Vec::new(); chars.len() + 1];
        ending[0].push(0);
        for i in 0..chars.len() {
            if ending[i].is_empty() {
                continue;
            }
            let mut found: Vec<(usize, u16, i32, Option<usize>)> = Vec::new();
            for len in 1..=MAX_WORD.min(chars.len() - i) {
                let r = self.find(&line.as_bytes()[at[i]..at[i + len]]);
                found.extend(r.map(|e| (i + len, self.ctx[e], self.cost[e] as i32, Some(e))));
            }
            // Fora do dicionário: a sequência do mesmo tipo (katakana, latino, número…);
            // kanji desconhecido fica sozinho.
            let kind = |c: char| match c {
                c if is_han(c) => 0,
                '\u{30A0}'..='\u{30FF}' => 1,
                c if is_kana(c) => 2,
                c if c.is_alphanumeric() || c == '\'' || c == '’' => 3,
                c if c.is_whitespace() => 4,
                _ => 5,
            };
            let k = kind(chars[i]);
            let run = if k == 0 || k == 5 { 1 } else { chars[i..].iter().take_while(|c| kind(**c) == k).count() };
            if k == 4 {
                found = vec![(i + run, space, 0, None)];
            } else if found.is_empty() || matches!(k, 1 | 3) {
                found.push((i + run, NOUN, UNKNOWN + if matches!(k, 0 | 2) { 8_000 } else { 0 }, None));
            }
            for (end, ctx, cost, entry) in found {
                let best = ending[i].iter().map(|p| (nodes[*p].total + link(nodes[*p].ctx, ctx), *p)).min();
                let Some((total, prev)) = best else { continue };
                nodes.push(Node { start: i, ctx, entry, total: total.saturating_add(cost), prev });
                ending[end].push(nodes.len() - 1);
            }
        }
        let mut cur = ending[chars.len()].iter().copied().min_by_key(|p| nodes[*p].total + link(nodes[*p].ctx, 0)).unwrap_or(0);
        let (mut out, mut end) = (Vec::new(), chars.len());
        while cur != 0 {
            let n = &nodes[cur];
            let word = &line[at[n.start]..at[end]];
            let reading = n.entry.and_then(|e| self.reading(e)).unwrap_or_else(|| word.to_owned());
            let class = match n.entry {
                Some(_) => self.class[n.ctx as usize],
                None if word.chars().all(|c| !c.is_alphanumeric()) => Class::Symbol,
                None => Class::Word,
            };
            out.push((reading, class));
            end = n.start;
            cur = n.prev;
        }
        out.reverse();
        out
    }

    /// Um verso em romaji. Kanji fora do dicionário continua kanji (quem chama descarta).
    pub fn romaji(&self, line: &str) -> String {
        let mut out = String::new();
        // Kana acumulado de uma palavra com os sufixos: só vira romaji inteiro (言っ + て).
        let mut group = String::new();
        let mut glue = true;
        let flush = |group: &mut String, out: &mut String| {
            out.push_str(&kana(group));
            group.clear();
        };
        for (reading, class) in self.words(line) {
            let joins = match class {
                Class::Suffix => true,
                Class::AuxVerb => ["テ", "デ", "チャ", "チマ", "ジャ", "ト", "て", "で", "ちゃ", "じゃ", "と"].iter().any(|p| reading.starts_with(p)),
                _ => group.ends_with(['ッ', 'っ']),
            };
            if class == Class::Symbol {
                flush(&mut group, &mut out);
                for c in reading.chars() {
                    match c {
                        '\u{3000}' => out.push(' '),
                        '、' | '，' => out.push_str(", "),
                        '。' => out.push_str(". "),
                        '！' => out.push('!'),
                        '？' => out.push('?'),
                        '「' | '『' | '“' => out.push_str(" \""),
                        '」' | '』' | '”' => out.push_str("\" "),
                        '（' => out.push_str(" ("),
                        '）' => out.push_str(") "),
                        '…' => out.push_str("… "),
                        '・' | '〜' | '～' => out.push(' '),
                        c => out.push(c),
                    }
                }
                glue = out.ends_with([' ', '"', '(']) || out.is_empty();
                continue;
            }
            if !joins && !glue {
                flush(&mut group, &mut out);
                out.push(' ');
            } else if !joins {
                flush(&mut group, &mut out);
            }
            // Volitivo (でしょ + う, 行こ + う): o "o" se alonga.
            if class == Class::Suffix && matches!(reading.as_str(), "ウ" | "う") && kana(&group).ends_with('o') {
                group.push('ー');
            } else {
                group.push_str(&reading);
            }
            glue = class == Class::Prefix;
        }
        flush(&mut group, &mut out);
        // Espaço nunca fica antes da pontuação.
        out.split_whitespace().collect::<Vec<_>>().join(" ").replace(" ,", ",").replace(" .", ".").replace(" !", "!").replace(" ?", "?")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn v210_japanese_readings_in_context() {
        let r = Reader::open().expect("dicionário embutido");
        for (ja, want) in [
            ("夢を見るのも悪くないでしょう", "yume o miru no mo warukunai deshō"),
            ("今でも海のことを思い出す", "ima demo umi no koto o omoidasu"),
            ("荷物を取りに戻るように", "nimotsu o tori ni modoru yō ni"),
            ("今日は東京へ行った", "kyō wa tōkyō e itta"),
            ("君の名は", "kimi no na wa"),
            ("僕は君を愛してる", "boku wa kimi o aishiteru"),
            ("光と闇の中で、泣かないで", "hikari to yami no naka de, nakanai de"),
            ("Oh baby 心が痛い", "Oh baby kokoro ga itai"),
            // Grafias e leituras de letras que o IPADIC não tem (scripts/build-ja-readings.py).
            ("昏い過去も隠してた", "kurai kako mo kakushiteta"),
            ("一人で笑う二人", "hitori de warau futari"),
            ("僕等は彷徨って騒めく", "bokura wa samayotte zawameku"),
            ("君の側にいたい", "kimi no soba ni itai"),
            ("右側を歩く", "migigawa o aruku"),
        ] {
            assert_eq!(r.romaji(ja), want, "{ja}");
        }
    }

    /// Dicionário cortado ou trocado: erro, nunca pânico (o app fica sem romaji).
    #[test]
    fn v210_broken_dictionary_is_refused() {
        for n in [0, 3, 8, 100, DATA.len() / 2, DATA.len() - 1] {
            assert!(Reader::parse(&DATA[..n]).is_err(), "{n}");
        }
        let mut b = DATA.to_vec();
        b[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(Reader::parse(&b).is_err());
    }

    /// Qualquer texto termina, sem pânico, e não perde o que é latino.
    #[test]
    fn v210_japanese_reader_is_total() {
        let r = Reader::open().unwrap();
        let pool: Vec<char> = "夢っんーて々漢𠮟る。「（ a1é한\u{3000}\u{0}🙂ァ".chars().collect();
        let mut seed = 11u64;
        for _ in 0..400 {
            let s: String = (0..(seed % 24) as usize)
                .map(|_| {
                    seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
                    pool[(seed >> 33) as usize % pool.len()]
                })
                .collect();
            let _ = r.romaji(&s);
            seed = seed.wrapping_add(0x9E37_79B9);
        }
        assert_eq!(r.romaji(""), "");
        assert_eq!(r.romaji("Hello world"), "Hello world");
    }

    /// Tempo e memória de uma letra inteira: `cargo test --release live_japanese_cost -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_japanese_cost() {
        let t = std::time::Instant::now();
        let r = Reader::open().unwrap();
        let open = t.elapsed();
        let t = std::time::Instant::now();
        let lines = ["朝の駅で新聞を買う", "窓の外は静かな雨", "友達と映画を見に行った", "新しい靴で坂道を歩く", "台所でお湯を沸かして", "古い写真を机に並べる", "来週は山へ登るつもり", "猫が屋根の上で眠っている", "電車の中で本を読み終えた", "冷たい水で顔を洗う", "隣の部屋から音楽が聞こえる", "明日の天気を調べておこう", "夏休みの計画を立てよう"];
        for _ in 0..6 {
            for l in lines {
                std::hint::black_box(r.romaji(l));
            }
        }
        println!("abrir {open:?}; {} versos {:?}", lines.len() * 6, t.elapsed());
        for l in lines {
            println!("{l}\n  {}", r.romaji(l));
        }
        let bytes = r.text.capacity() + r.ends.capacity() * 4 + r.ctx.capacity() * 2 + r.cost.capacity() * 2 + r.pron.capacity() + r.pron_ends.capacity() * 4 + r.class.capacity() + r.conn.capacity();
        println!("{:.1} MB enquanto aberto", bytes as f64 / 1048576.0);
    }
}
