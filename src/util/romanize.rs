//! Romanização local (v2.1.0): o que dá para fazer bem por regra, sem dicionário nem
//! rede. Coreano (Romanização Revisada, com ligação e assimilação), kana (Hepburn),
//! cirílico (russo, ucraniano, búlgaro, sérvio) e grego.
//!
//! Kanji e hanzi não saem por regra (a leitura depende do contexto): japonês com kanji
//! usa o dicionário de [`super::japanese`] e chinês, o ICU do Windows (`os::icu`).

/// Escrita predominante de uma letra (decide o caminho da romanização).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Script {
    Japanese,
    Korean,
    Chinese,
    Cyrillic,
    Greek,
    /// Tailandês, hindi, árabe, hebraico…
    Other,
}

pub fn is_hangul(c: char) -> bool {
    matches!(c, '\u{AC00}'..='\u{D7A3}' | '\u{1100}'..='\u{11FF}' | '\u{3130}'..='\u{318F}')
}

pub fn is_kana(c: char) -> bool {
    matches!(c, '\u{3041}'..='\u{3096}' | '\u{309D}'..='\u{309F}' | '\u{30A1}'..='\u{30FA}' | '\u{30FC}'..='\u{30FF}' | '\u{FF66}'..='\u{FF9D}')
}

pub fn is_han(c: char) -> bool {
    matches!(c, '\u{3400}'..='\u{4DBF}' | '\u{4E00}'..='\u{9FFF}' | '\u{F900}'..='\u{FAFF}' | '\u{20000}'..='\u{2FA1F}' | '々')
}

fn is_cyrillic(c: char) -> bool {
    matches!(c, '\u{0400}'..='\u{052F}')
}

fn is_greek(c: char) -> bool {
    matches!(c, '\u{0370}'..='\u{03FF}' | '\u{1F00}'..='\u{1FFF}')
}

/// Letra do alfabeto latino (com qualquer acento, inclusive os do vietnamita e do pinyin).
pub fn is_latin(c: char) -> bool {
    c.is_alphabetic() && matches!(c, '\0'..='\u{024F}' | '\u{1E00}'..='\u{1EFF}' | '\u{FB00}'..='\u{FB06}' | '\u{FF21}'..='\u{FF5A}')
}

/// O verso tem letra fora do alfabeto latino (candidato a romanização)?
pub fn needs_romaji(line: &str) -> bool {
    line.chars().any(|c| c.is_alphabetic() && !is_latin(c))
}

/// Escrita predominante fora do alfabeto latino; `None` = nada a romanizar (letra
/// latina, ou só um símbolo perdido como o "Ω" de um título).
pub fn detect<'a>(lines: impl Iterator<Item = &'a str>) -> Option<Script> {
    let (mut latin, mut hangul, mut kana, mut han, mut cyr, mut greek, mut other) = (0u32, 0u32, 0u32, 0u32, 0u32, 0u32, 0u32);
    for c in lines.flat_map(str::chars).filter(|c| c.is_alphabetic()) {
        let n = if is_latin(c) {
            &mut latin
        } else if is_hangul(c) {
            &mut hangul
        } else if is_kana(c) {
            &mut kana
        } else if is_han(c) {
            &mut han
        } else if is_cyrillic(c) {
            &mut cyr
        } else if is_greek(c) {
            &mut greek
        } else {
            &mut other
        };
        *n += 1;
    }
    // Um caractere asiático vale uma sílaba inteira (pesa como 3 letras).
    let foreign = (hangul + kana + han) * 3 + cyr + greek + other;
    if foreign < 4 && latin > foreign {
        return None;
    }
    // Qualquer kana de verdade = japonês (chinês não tem); hanja em letra coreana é raro.
    let japanese = if kana >= 3 || (kana > 0 && han > 0) { kana + han } else { 0 };
    let chinese = if japanese > 0 { 0 } else { han };
    [
        (japanese, Script::Japanese),
        (hangul, Script::Korean),
        (chinese, Script::Chinese),
        (cyr, Script::Cyrillic),
        (greek, Script::Greek),
        (other, Script::Other),
    ]
    .into_iter()
    .filter(|(n, _)| *n > 0)
    .max_by_key(|(n, _)| *n)
    .map(|(_, s)| s)
}

/// Romanização por regra da letra inteira, um texto por verso (vazio = verso já
/// latino). `None` = esta escrita precisa de dicionário ([`super::japanese`]) ou do ICU.
pub fn local(script: Script, lines: &[&str]) -> Option<Vec<String>> {
    let map = |f: &dyn Fn(&str) -> String| Some(lines.iter().map(|l| if needs_romaji(l) { tidy(&f(l)) } else { String::new() }).collect());
    match script {
        Script::Korean => map(&korean),
        // Só com a letra toda em kana: um verso com kanji ficaria pela metade.
        Script::Japanese if !lines.iter().any(|l| l.chars().any(is_han)) => map(&kana),
        Script::Cyrillic => {
            let variant = Cyrillic::of(lines);
            map(&|l| cyrillic(l, variant))
        }
        Script::Greek => map(&greek),
        _ => None,
    }
}

/// Apresentação comum: espaços simples, e inicial maiúscula.
pub fn tidy(s: &str) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = String::with_capacity(s.len());
    let mut done = false;
    for c in s.chars() {
        if !done && c.is_alphabetic() {
            out.extend(c.to_uppercase());
            done = true;
        } else {
            out.push(c);
        }
    }
    out
}

// ---- coreano -----------------------------------------------------------------

const L: [&str; 19] = ["g", "kk", "n", "d", "tt", "r", "m", "b", "pp", "s", "ss", "", "j", "jj", "ch", "k", "t", "p", "h"];
const V: [&str; 21] =
    ["a", "ae", "ya", "yae", "eo", "e", "yeo", "ye", "o", "wa", "wae", "oe", "yo", "u", "wo", "we", "wi", "yu", "eu", "ui", "i"];
/// Final no fim da palavra ou antes de consoante.
const T_END: [&str; 28] = [
    "", "k", "k", "k", "n", "n", "n", "t", "l", "k", "m", "l", "l", "l", "p", "l", "m", "p", "p", "t", "t", "ng", "t", "t", "k", "t", "p", "",
];
/// Final que passa para a sílaba seguinte, quando ela começa por vogal (`ㅇ`).
const T_LINK: [&str; 28] = [
    "", "g", "kk", "ks", "n", "nj", "n", "d", "r", "lg", "lm", "lb", "ls", "lt", "lp", "r", "m", "b", "ps", "s", "ss", "ng", "j", "ch", "k",
    "t", "p", "",
];
const L_G: usize = 0;
const L_N: usize = 2;
const L_D: usize = 3;
const L_R: usize = 5;
const L_M: usize = 6;
const L_VOWEL: usize = 11;
const L_J: usize = 12;
const L_H: usize = 18;

fn syllable(c: char) -> Option<(usize, usize, usize)> {
    let s = (c as u32).checked_sub(0xAC00).filter(|s| *s < 11_172)? as usize;
    Some((s / 588, s % 588 / 28, s % 28))
}

/// Romanização Revisada pela pronúncia: 좋은 → joeun, 독립문 → dongnimmun, 같이 → gachi.
fn korean(line: &str) -> String {
    let chars: Vec<char> = line.chars().collect();
    let mut out = String::with_capacity(line.len());
    // Consoante inicial da próxima sílaba já trocada pela assimilação.
    let mut lead: Option<&str> = None;
    for (i, &c) in chars.iter().enumerate() {
        let Some((l, v, t)) = syllable(c) else {
            lead = None;
            out.push(c);
            continue;
        };
        out.push_str(lead.take().unwrap_or(L[l]));
        out.push_str(V[v]);
        let Some((nl, nv, _)) = chars.get(i + 1).and_then(|n| syllable(*n)) else {
            out.push_str(T_END[t]);
            continue;
        };
        let end = T_END[t];
        let (tail, next): (&str, Option<&str>) = match (t, nl) {
            (0, _) => ("", None),
            // Palatalização: ㄷ/ㅌ + 이 → j/ch.
            (7, L_VOWEL) if nv == 20 => ("", Some("j")),
            (25, L_VOWEL) if nv == 20 => ("", Some("ch")),
            // ㅇ final continua nasal; os outros se ligam à vogal.
            (_, L_VOWEL) => (T_LINK[t], Some("")),
            // ㅎ (sozinho ou em ㄶ/ㅀ) aspira a consoante seguinte ou some.
            (27 | 6 | 15, L_G) => (end, Some("k")),
            (27 | 6 | 15, L_D) => (end, Some("t")),
            (27 | 6 | 15, L_J) => (end, Some("ch")),
            (15, L_N) => ("l", Some("l")),
            (27 | 6, L_N) => ("n", Some("n")),
            (27, _) => ("", None),
            // Oclusiva + ㅎ → aspirada.
            (1 | 2 | 3 | 9 | 24, L_H) => ("", Some("k")),
            (22, L_H) => ("", Some("ch")),
            (7 | 19 | 20 | 23 | 25, L_H) => ("", Some("t")),
            (17 | 18 | 26, L_H) => ("", Some("p")),
            // Nasalização e lateralização.
            (_, L_N | L_M) if end == "k" => ("ng", None),
            (_, L_N | L_M) if end == "t" => ("n", None),
            (_, L_N | L_M) if end == "p" => ("m", None),
            (_, L_R) if end == "k" => ("ng", Some("n")),
            (_, L_R) if end == "t" => ("n", Some("n")),
            (_, L_R) if end == "p" => ("m", Some("n")),
            (_, L_R) if end == "m" || end == "ng" => (end, Some("n")),
            (_, L_R) if end == "n" || end == "l" => ("l", Some("l")),
            (_, L_N) if end == "l" => ("l", Some("l")),
            _ => (end, None),
        };
        out.push_str(tail);
        lead = next;
    }
    out
}

// ---- kana ----------------------------------------------------------------------

const KANA: &[(&str, &str)] = &[
    ("きゃ", "kya"), ("きゅ", "kyu"), ("きょ", "kyo"), ("しゃ", "sha"), ("しゅ", "shu"), ("しょ", "sho"), ("しぇ", "she"),
    ("ちゃ", "cha"), ("ちゅ", "chu"), ("ちょ", "cho"), ("ちぇ", "che"), ("にゃ", "nya"), ("にゅ", "nyu"), ("にょ", "nyo"),
    ("ひゃ", "hya"), ("ひゅ", "hyu"), ("ひょ", "hyo"), ("みゃ", "mya"), ("みゅ", "myu"), ("みょ", "myo"), ("りゃ", "rya"),
    ("りゅ", "ryu"), ("りょ", "ryo"), ("ぎゃ", "gya"), ("ぎゅ", "gyu"), ("ぎょ", "gyo"), ("じゃ", "ja"), ("じゅ", "ju"),
    ("じょ", "jo"), ("じぇ", "je"), ("びゃ", "bya"), ("びゅ", "byu"), ("びょ", "byo"), ("ぴゃ", "pya"), ("ぴゅ", "pyu"),
    ("ぴょ", "pyo"), ("ふぁ", "fa"), ("ふぃ", "fi"), ("ふぇ", "fe"), ("ふぉ", "fo"), ("てぃ", "ti"), ("でぃ", "di"),
    ("とぅ", "tu"), ("どぅ", "du"), ("うぃ", "wi"), ("うぇ", "we"), ("うぉ", "wo"), ("ゔぁ", "va"), ("ゔぃ", "vi"),
    ("ゔぇ", "ve"), ("ゔぉ", "vo"), ("つぁ", "tsa"), ("でゅ", "dyu"),
    ("あ", "a"), ("い", "i"), ("う", "u"), ("え", "e"), ("お", "o"), ("か", "ka"), ("き", "ki"), ("く", "ku"), ("け", "ke"),
    ("こ", "ko"), ("さ", "sa"), ("し", "shi"), ("す", "su"), ("せ", "se"), ("そ", "so"), ("た", "ta"), ("ち", "chi"),
    ("つ", "tsu"), ("て", "te"), ("と", "to"), ("な", "na"), ("に", "ni"), ("ぬ", "nu"), ("ね", "ne"), ("の", "no"),
    ("は", "ha"), ("ひ", "hi"), ("ふ", "fu"), ("へ", "he"), ("ほ", "ho"), ("ま", "ma"), ("み", "mi"), ("む", "mu"),
    ("め", "me"), ("も", "mo"), ("や", "ya"), ("ゆ", "yu"), ("よ", "yo"), ("ら", "ra"), ("り", "ri"), ("る", "ru"),
    ("れ", "re"), ("ろ", "ro"), ("わ", "wa"), ("ゐ", "i"), ("ゑ", "e"), ("を", "o"), ("が", "ga"), ("ぎ", "gi"),
    ("ぐ", "gu"), ("げ", "ge"), ("ご", "go"), ("ざ", "za"), ("じ", "ji"), ("ず", "zu"), ("ぜ", "ze"), ("ぞ", "zo"),
    ("だ", "da"), ("ぢ", "ji"), ("づ", "zu"), ("で", "de"), ("ど", "do"), ("ば", "ba"), ("び", "bi"), ("ぶ", "bu"),
    ("べ", "be"), ("ぼ", "bo"), ("ぱ", "pa"), ("ぴ", "pi"), ("ぷ", "pu"), ("ぺ", "pe"), ("ぽ", "po"), ("ゔ", "vu"),
    ("ぁ", "a"), ("ぃ", "i"), ("ぅ", "u"), ("ぇ", "e"), ("ぉ", "o"), ("ゃ", "ya"), ("ゅ", "yu"), ("ょ", "yo"), ("ゎ", "wa"),
    ("ゕ", "ka"), ("ゖ", "ke"),
];

/// Katakana → hiragana (mesmo desenho da tabela Unicode, 0x60 de distância).
fn to_hiragana(c: char) -> char {
    match c {
        '\u{30A1}'..='\u{30F6}' => char::from_u32(c as u32 - 0x60).unwrap_or(c),
        _ => c,
    }
}

/// Hepburn de um texto sem kanji. `ー` alonga a vogal (ō); `っ` dobra a consoante.
pub(super) fn kana(line: &str) -> String {
    let s: Vec<char> = line.chars().map(to_hiragana).collect();
    let mut out = String::with_capacity(line.len());
    let (mut i, mut geminate) = (0, false);
    while i < s.len() {
        match s[i] {
            'っ' => {
                geminate = true;
                i += 1;
                continue;
            }
            'ん' => {
                out.push('n');
                // "n'" separa de vogal e y (しんよう → shin'you).
                if s.get(i + 1).is_some_and(|c| "あいうえおやゆよ".contains(*c)) {
                    out.push('\'');
                }
                i += 1;
                continue;
            }
            'ー' => {
                let long = out.pop().map(|v| match v {
                    'a' => 'ā',
                    'i' => 'ī',
                    'u' => 'ū',
                    'e' => 'ē',
                    'o' => 'ō',
                    v => v,
                });
                out.extend(long);
                i += 1;
                continue;
            }
            '\u{3000}' => {
                out.push(' ');
                i += 1;
                continue;
            }
            _ => {}
        }
        let hit = [2, 1].into_iter().find_map(|n| {
            let key: String = s.get(i..i + n)?.iter().collect();
            KANA.iter().find(|(k, _)| *k == key).map(|(_, r)| (n, *r))
        });
        match hit {
            Some((n, r)) => {
                if std::mem::take(&mut geminate) {
                    out.push(if r.starts_with("ch") { 't' } else { r.chars().next().unwrap_or('t') });
                }
                out.push_str(r);
                i += n;
            }
            None => {
                geminate = false;
                out.push(s[i]);
                i += 1;
            }
        }
    }
    out
}

// ---- cirílico --------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Cyrillic {
    Russian,
    Ukrainian,
    Bulgarian,
    Serbian,
}

impl Cyrillic {
    /// Pelas letras que só existem em cada língua (a letra inteira, não o verso).
    fn of(lines: &[&str]) -> Self {
        let text: Vec<char> = lines.iter().flat_map(|l| l.chars().chain(['\n'])).flat_map(char::to_lowercase).collect();
        let has = |set: &str| text.iter().any(|c| set.contains(*c));
        if has("ђјљњћџ") {
            Cyrillic::Serbian
        } else if has("іїєґ") {
            Cyrillic::Ukrainian
        } else if !has("ыэё") && text.windows(2).any(|w| w[0] == 'ъ' && !"еёюя".contains(w[1])) {
            Cyrillic::Bulgarian // em russo, ъ só aparece antes de е/ё/ю/я
        } else {
            Cyrillic::Russian
        }
    }
}

fn cyrillic(line: &str, v: Cyrillic) -> String {
    use Cyrillic::*;
    let mut out = String::with_capacity(line.len());
    let mut prev: Option<char> = None;
    for c in line.chars() {
        let low = c.to_lowercase().next().unwrap_or(c);
        let r: &str = match (low, v) {
            ('ж', Serbian) => "ž",
            ('ц', Serbian) => "c",
            ('ч', Serbian) => "č",
            ('ш', Serbian) => "š",
            ('х', Serbian | Bulgarian) => "h",
            ('ј', _) => "j",
            ('ђ', _) => "đ",
            ('љ', _) => "lj",
            ('њ', _) => "nj",
            ('ћ', _) => "ć",
            ('џ', _) => "dž",
            ('г', Ukrainian) => "h",
            ('и', Ukrainian) => "y",
            ('ъ', Bulgarian) => "a",
            ('щ', Bulgarian) => "sht",
            ('ґ', _) => "g",
            ('і', _) => "i",
            ('ї', _) => "yi",
            ('є', _) => "ye",
            ('ў', _) => "w",
            // "Ye" no começo da palavra e depois de vogal, ъ ou ь (Есть, моего).
            ('е', Russian) if prev.is_none_or(|p| !p.is_alphabetic() || "аеёиоуыэюяъь".contains(p)) => "ye",
            ('а', _) => "a",
            ('б', _) => "b",
            ('в', _) => "v",
            ('г', _) => "g",
            ('д', _) => "d",
            ('е' | 'э', _) => "e",
            ('ё', _) => "yo",
            ('ж', _) => "zh",
            ('з', _) => "z",
            ('и', _) => "i",
            ('й' | 'ы', _) => "y",
            ('к', _) => "k",
            ('л', _) => "l",
            ('м', _) => "m",
            ('н', _) => "n",
            ('о', _) => "o",
            ('п', _) => "p",
            ('р', _) => "r",
            ('с', _) => "s",
            ('т', _) => "t",
            ('у', _) => "u",
            ('ф', _) => "f",
            ('х', _) => "kh",
            ('ц', _) => "ts",
            ('ч', _) => "ch",
            ('ш', _) => "sh",
            ('щ', _) => "shch",
            ('ъ' | 'ь', _) => "",
            ('ю', _) => "yu",
            ('я', _) => "ya",
            _ => {
                prev = Some(low);
                out.push(c);
                continue;
            }
        };
        prev = Some(low);
        push_cased(&mut out, r, c.is_uppercase());
    }
    out
}

fn push_cased(out: &mut String, r: &str, upper: bool) {
    let mut it = r.chars();
    if upper {
        out.extend(it.next().into_iter().flat_map(char::to_uppercase));
    }
    out.extend(it);
}

// ---- grego -------------------------------------------------------------------------

/// Letra grega sem acento e se tem trema (que desfaz o ditongo).
fn greek_base(c: char) -> (char, bool) {
    let low = c.to_lowercase().next().unwrap_or(c);
    match low {
        'ά' => ('α', false),
        'έ' => ('ε', false),
        'ή' => ('η', false),
        'ί' => ('ι', false),
        'ϊ' | 'ΐ' => ('ι', true),
        'ό' => ('ο', false),
        'ύ' => ('υ', false),
        'ϋ' | 'ΰ' => ('υ', true),
        'ώ' => ('ω', false),
        'ς' => ('σ', false),
        c => (c, false),
    }
}

/// ELOT 743 simplificado (Η αγάπη μου → I agapi mou).
fn greek(line: &str) -> String {
    let s: Vec<(char, char, bool)> = line
        .chars()
        .map(|c| {
            let (base, split) = greek_base(c);
            (c, base, split)
        })
        .collect();
    let mut out = String::with_capacity(line.len());
    let mut i = 0;
    while i < s.len() {
        let (c, b, _) = s[i];
        let start = i == 0 || !s[i - 1].0.is_alphabetic();
        let next = s.get(i + 1).filter(|n| !n.2).map(|n| n.1);
        let voiceless = s.get(i + 2).is_none_or(|a| "θκξπστφχψ".contains(a.1) || !a.1.is_alphabetic());
        let (r, n): (&str, usize) = match (b, next) {
            ('ο', Some('υ')) => ("ou", 2),
            ('α', Some('υ')) => (if voiceless { "af" } else { "av" }, 2),
            ('ε', Some('υ')) => (if voiceless { "ef" } else { "ev" }, 2),
            ('μ', Some('π')) if start => ("b", 2),
            ('ν', Some('τ')) if start => ("d", 2),
            ('γ', Some('κ')) if start => ("g", 2),
            ('γ', Some('γ')) => ("ng", 2),
            ('α', _) => ("a", 1),
            ('β', _) => ("v", 1),
            ('γ', _) => ("g", 1),
            ('δ', _) => ("d", 1),
            ('ε', _) => ("e", 1),
            ('ζ', _) => ("z", 1),
            ('η' | 'ι', _) => ("i", 1),
            ('θ', _) => ("th", 1),
            ('κ', _) => ("k", 1),
            ('λ', _) => ("l", 1),
            ('μ', _) => ("m", 1),
            ('ν', _) => ("n", 1),
            ('ξ', _) => ("x", 1),
            ('ο' | 'ω', _) => ("o", 1),
            ('π', _) => ("p", 1),
            ('ρ', _) => ("r", 1),
            ('σ', _) => ("s", 1),
            ('τ', _) => ("t", 1),
            ('υ', _) => ("y", 1),
            ('φ', _) => ("f", 1),
            ('χ', _) => ("ch", 1),
            ('ψ', _) => ("ps", 1),
            _ => {
                out.push(c);
                i += 1;
                continue;
            }
        };
        push_cased(&mut out, r, c.is_uppercase());
        i += n;
    }
    out
}

// ---- reconhecimento de romanização pronta ----------------------------------------

/// Letra latina sem acento, minúscula (só as marcas usadas em romaji/pinyin/RR).
fn plain(c: char) -> char {
    match c.to_lowercase().next().unwrap_or(c) {
        'ā' | 'á' | 'ǎ' | 'à' | 'â' => 'a',
        'ē' | 'é' | 'ě' | 'è' | 'ê' => 'e',
        'ī' | 'í' | 'ǐ' | 'ì' | 'î' => 'i',
        'ō' | 'ó' | 'ǒ' | 'ò' | 'ô' => 'o',
        'ū' | 'ú' | 'ǔ' | 'ù' | 'û' | 'ü' | 'ǖ' | 'ǘ' | 'ǚ' | 'ǜ' => 'u',
        c => c,
    }
}

/// Palavra formada só por sílabas do japonês (consoante + vogal, n, consoante dobrada)?
fn is_romaji_word(w: &str) -> bool {
    let c: Vec<char> = w.chars().filter(|c| *c != '\'').collect();
    let vowel = |c: Option<&char>| c.is_some_and(|c| "aiueo".contains(*c));
    let mut i = 0;
    while i < c.len() {
        if vowel(c.get(i)) {
            i += 1;
            continue;
        }
        let heads = ["sh", "ch", "ts", "ky", "gy", "ny", "hy", "my", "ry", "by", "py", "tch"];
        let rest: String = c[i..].iter().take(3).collect();
        let n = heads.iter().filter(|h| rest.starts_with(**h)).map(|h| h.len()).max().unwrap_or(1);
        if vowel(c.get(i + n)) && "kgsztdnhbpmyrwjfcv".contains(c[i]) {
            i += n + 1;
        } else if c[i] == 'n' || (c.get(i + 1) == Some(&c[i]) && "kstpgdbjz".contains(c[i])) {
            i += 1;
        } else {
            return false;
        }
    }
    !c.is_empty()
}

/// Palavra no formato de uma ou mais sílabas do pinyin?
fn is_pinyin_word(w: &str) -> bool {
    let mut rest: &str = w;
    while !rest.is_empty() {
        let head = ["zh", "ch", "sh"]
            .into_iter()
            .find(|h| rest.starts_with(h))
            .map_or_else(|| usize::from(rest.starts_with(|c: char| "bpmfdtnlgkhjqxrzcsyw".contains(c))), str::len);
        let tail = &rest[head..];
        let vowels = tail.bytes().take_while(|b| b"aeiou".contains(b)).count();
        if vowels == 0 || vowels > 3 {
            return false;
        }
        let after = &tail[vowels..];
        // `n`/`ng`/`r` fecham a sílaba, menos quando abrem a próxima.
        let closes = |p: &str| after.strip_prefix(p).is_some_and(|a| !a.starts_with(|c: char| "aeiou".contains(c)));
        let end = if closes("ng") {
            2
        } else if closes("n") || closes("r") {
            1
        } else {
            0
        };
        rest = &after[end..];
    }
    !w.is_empty()
}

/// `alts` são a romanização de `mains` (e não uma tradução)? Usado para letras que já
/// trazem a 2ª versão com o mesmo tempo.
pub fn looks_romanized(script: Script, mains: &[&str], alts: &[&str]) -> bool {
    let words = |s: &str| -> Vec<String> {
        s.split(|c: char| !c.is_alphabetic() && c != '\'').filter(|w| !w.is_empty()).map(|w| w.chars().map(plain).collect()).collect()
    };
    let share = |f: &dyn Fn(&str) -> bool| {
        let all: Vec<String> = alts.iter().flat_map(|a| words(a)).collect();
        all.len() >= 4 && all.iter().filter(|w| f(w)).count() * 100 >= all.len() * 85
    };
    match script {
        Script::Japanese => share(&is_romaji_word),
        Script::Chinese => share(&is_pinyin_word),
        _ => {
            // Com regra local: as consoantes das duas versões batem.
            let Some(own) = local(script, mains) else { return false };
            let skeleton = |s: &str| -> Vec<char> {
                s.chars().map(plain).filter(|c| c.is_ascii_alphabetic() && !"aeiouyw".contains(*c)).collect()
            };
            let (mut same, mut total) = (0usize, 0usize);
            for (a, b) in own.iter().zip(alts) {
                let (a, b) = (skeleton(a), skeleton(b));
                total += a.len().max(b.len());
                let mut rest = b.as_slice();
                for c in a {
                    if let Some(p) = rest.iter().take(4).position(|x| *x == c) {
                        same += 1;
                        rest = &rest[p + 1..];
                    }
                }
            }
            total >= 6 && same * 100 >= total * 60
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(s: &str) -> String {
        let script = detect([s].into_iter()).expect("outra escrita");
        local(script, &[s]).expect("regra local")[0].clone()
    }

    #[test]
    fn v210_korean_follows_pronunciation() {
        for (ko, want) in [
            ("사랑해요", "Saranghaeyo"),
            ("좋은 날", "Joeun nal"),
            ("독립문", "Dongnimmun"),
            ("같이 가자", "Gachi gaja"),
            ("괜찮아", "Gwaenchana"),
            ("싫어요", "Sireoyo"),
            ("없나봐", "Eomnabwa"),
            ("있어", "Isseo"),
            ("못해", "Motae"),
            ("신라", "Silla"),
            ("한국말", "Hangungmal"),
            ("좋다 좋고", "Jota joko"),
            ("입니다", "Imnida"),
            ("안녕하세요", "Annyeonghaseyo"),
            ("강남스타일", "Gangnamseutail"),
            ("Just don't 울지마", "Just don't uljima"),
        ] {
            assert_eq!(one(ko), want, "{ko}");
        }
    }

    #[test]
    fn v210_kana_hepburn() {
        for (ja, want) in [
            ("さくら さくら", "Sakura sakura"),
            ("スーパーマン", "Sūpāman"),
            ("ずっといっしょ", "Zuttoissho"),
            ("マッチ", "Matchi"),
            ("きゃりーぱみゅぱみゅ", "Kyarīpamyupamyu"),
            ("しんよう", "Shin'you"),
            ("フェスティバル", "Fesutibaru"),
            ("ありがとう、Baby", "Arigatou、Baby"),
        ] {
            assert_eq!(one(ja), want, "{ja}");
        }
        // Kanji em qualquer verso: a letra toda vai para o dicionário.
        assert!(local(Script::Japanese, &["さくら", "海まで"]).is_none());
        assert!(local(Script::Chinese, &["今天的天气很好"]).is_none());
    }

    #[test]
    fn v210_cyrillic_and_greek() {
        assert_eq!(one("Я помню чудное мгновенье"), "Ya pomnyu chudnoye mgnovenye");
        assert_eq!(one("Есть ещё моего счастье, щит и объект"), "Yest yeshchyo moyego schastye, shchit i obyekt");
        assert_eq!(one("Ой у лузі червона калина, її гай"), "Oy u luzi chervona kalyna, yiyi hay");
        assert_eq!(one("България, обичам те щастие"), "Balgariya, obicham te shtastie");
        assert_eq!(one("Ђурђевдан љубави моја, њен џеп"), "Đurđevdan ljubavi moja, njen džep");
        assert_eq!(one("Η αγάπη μου"), "I agapi mou");
        assert_eq!(one("Μπαμπά, ευχαριστώ και αύριο"), "Bampa, efcharisto kai avrio");
    }

    #[test]
    fn v210_script_detection() {
        let d = |s: &str| detect(s.lines());
        assert_eq!(d("夢を見るのも"), Some(Script::Japanese));
        assert_eq!(d("新聞 写真\nカメラ"), Some(Script::Japanese), "kana em um verso basta");
        assert_eq!(d("今天的天气很好"), Some(Script::Chinese));
        assert_eq!(d("사랑해 baby baby baby baby"), Some(Script::Korean));
        assert_eq!(d("รักเธอ"), Some(Script::Other));
        assert_eq!(d("Não quero ser só mais um Ω"), None);
        assert_eq!(d("Good morning everyone"), None);
        assert_eq!(d("♪"), None);
        assert_eq!(d(""), None);
        assert!(!needs_romaji("Tình yêu ơi — ção ñ ß ō"), "latim com acento não é romanizado");
    }

    #[test]
    fn v210_recognizes_an_embedded_romanization() {
        let ja = ["夢を見るのも悪くないでしょう", "今でも海のことを思い出す"];
        assert!(looks_romanized(Script::Japanese, &ja, &["Yume o miru no mo warukunai deshō", "Ima demo umi no koto o omoidasu"]));
        assert!(!looks_romanized(Script::Japanese, &ja, &["Dreaming is not so bad after all", "Even now I remember the sea"]));
        assert!(!looks_romanized(Script::Japanese, &ja, &["Mơ mộng một chút cũng không tệ", "Bây giờ tôi vẫn nhớ biển"]));
        let zh = ["今天的天气很好", "我们一起去看海"];
        assert!(looks_romanized(Script::Chinese, &zh, &["Jīntiān de tiānqì hěn hǎo", "Wǒmen yīqǐ qù kàn hǎi"]));
        assert!(!looks_romanized(Script::Chinese, &zh, &["The weather is very nice today", "We go to see the sea together"]));
        let ko = ["오늘은 하늘이 정말 맑아요", "내일은 바다에 갈 거예요"];
        assert!(looks_romanized(Script::Korean, &ko, &["oneureun haneuri jeongmal malgayo", "naeireun badae gal geoyeyo"]));
        assert!(!looks_romanized(Script::Korean, &ko, &["The sky is really clear today", "Tomorrow I will go to the sea"]));
    }

    /// Entrada qualquer (mistura de escritas, sinais soltos, jamo avulso) nunca entra em pânico.
    #[test]
    fn v210_romanize_is_total() {
        let pool: Vec<char> = "っんーゃ゛ァヴ가힣ㅏㄱ각뷁ъьЄҐΰϊΣς々漢\u{3000}'~ aZß\u{0}\u{FFFD}🙂".chars().collect();
        let mut seed = 7u64;
        for _ in 0..3_000 {
            let s: String = (0..(seed % 9) as usize + 1)
                .map(|_| {
                    seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
                    pool[(seed >> 33) as usize % pool.len()]
                })
                .collect();
            for sc in [Script::Japanese, Script::Korean, Script::Cyrillic, Script::Greek, Script::Chinese, Script::Other] {
                let _ = local(sc, &[&s]);
                let _ = looks_romanized(sc, &[&s], &[&s]);
            }
            let _ = (detect([s.as_str()].into_iter()), tidy(&s));
        }
    }
}
