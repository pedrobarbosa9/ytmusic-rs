//! v1.7: "Importar lista de músicas" — texto colado (`Artista - Música` por linha)
//! ou arquivo `.csv`/`.txt` (inclusive o CSV do Exportify/Spotify), casado com o
//! YouTube Music pela busca de músicas e virando uma playlist nova na conta.
//!
//! Tudo aqui é puro (sem rede) exceto [`find`], que faz uma busca por linha.

use crate::api::innertube::InnerTube;
use crate::models::{ItemKind, MediaItem, Track};

/// Linhas aceitas por importação.
pub const MAX_ENTRIES: usize = 500;
/// Arquivo aceito (bytes).
pub const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024;
/// Nota mínima para aceitar um resultado sozinho.
pub const MIN_SCORE: f32 = 0.55;

/// Uma música pedida pela lista.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Entry {
    pub artist: String,
    pub title: String,
    pub album: Option<String>,
}

impl Entry {
    /// Texto da busca.
    pub fn query(&self) -> String {
        let q = if self.artist.is_empty() { self.title.clone() } else { format!("{} {}", self.artist, self.title) };
        q.chars().take(200).collect()
    }

    /// Como a linha aparece na revisão.
    pub fn label(&self) -> String {
        if self.artist.is_empty() {
            self.title.clone()
        } else {
            format!("{} - {}", self.artist, self.title)
        }
    }
}

fn clean_field(s: &str) -> String {
    // v2.0: o `'` que a exportação põe antes de = + - @ (proteção contra fórmula de planilha).
    let s = match s.trim_start().strip_prefix('\'') {
        Some(r) if r.starts_with(['=', '+', '-', '@']) => r,
        _ => s,
    };
    let s: String = s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    s.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(150).collect()
}

/// Divide uma linha CSV (aspas duplas, `""` escapado).
fn csv_fields(line: &str, sep: char) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => {
                cur.push('"');
                chars.next();
            }
            '"' => quoted = !quoted,
            c if c == sep && !quoted => out.push(std::mem::take(&mut cur)),
            c => cur.push(c),
        }
    }
    out.push(cur);
    out
}

/// Junta as linhas físicas de um registro CSV com quebra de linha entre aspas.
fn csv_records(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    // Paridade das aspas do registro, linha a linha: recontar o registro acumulado
    // a cada linha era quadrático com uma aspa sem par (o resto vira um registro só).
    let mut open = false;
    for line in text.lines() {
        if !cur.is_empty() {
            cur.push(' ');
        }
        cur.push_str(line);
        if !line.matches('"').count().is_multiple_of(2) {
            open = !open;
        }
        if !open {
            out.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn norm_header(h: &str) -> String {
    fold(h).replace(['(', ')', '_'], " ").split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Colunas reconhecidas de um cabeçalho CSV: (título, artista, álbum).
fn header_columns(fields: &[String]) -> Option<(usize, Option<usize>, Option<usize>)> {
    let names: Vec<String> = fields.iter().map(|f| norm_header(f)).collect();
    let find = |keys: &[&str]| names.iter().position(|n| keys.contains(&n.as_str()));
    let title = find(&["track name", "title", "titulo", "musica", "song", "song name", "name", "nome", "faixa", "track"])?;
    let artist = find(&["artist name s", "artist names", "artist name", "artist", "artists", "artista", "artistas", "interprete"]);
    let album = find(&["album name", "album", "disco"]);
    Some((title, artist, album))
}

/// Tira numeração e marcadores do começo da linha ("01 -", "1.", "3)", "•", "-").
fn strip_bullet(s: &str) -> &str {
    let t = s.trim_start_matches(['-', '*', '•', '·', '–', '—', ' ']);
    let digits = t.chars().take_while(|c| c.is_ascii_digit()).count();
    if digits > 0 && digits <= 4 {
        let rest = &t[digits..];
        for p in [". ", ") ", " - ", " – ", "- ", ".", ")"] {
            if let Some(r) = rest.strip_prefix(p) {
                return r.trim_start();
            }
        }
    }
    t
}

fn split_pair(line: &str) -> Option<(String, String)> {
    for sep in [" - ", " – ", " — ", " | "] {
        if let Some((a, t)) = line.split_once(sep) {
            let (a, t) = (a.trim(), t.trim());
            if !a.is_empty() && !t.is_empty() {
                return Some((a.to_owned(), t.to_owned()));
            }
        }
    }
    None
}

/// Uma linha de texto livre.
fn parse_line(raw: &str) -> Option<Entry> {
    // Duas colunas separadas por tabulação (planilha colada).
    if let Some((a, t)) = raw.split_once('\t') {
        let (a, t) = (clean_field(a), clean_field(t));
        if !a.is_empty() && !t.is_empty() && !a.starts_with('#') {
            return Some(Entry { artist: strip_bullet(&a).trim().to_owned(), title: t, album: None });
        }
    }
    let line = clean_field(raw);
    if line.is_empty() || line.starts_with('#') || line.starts_with("//") {
        return None;
    }
    let stripped = strip_bullet(&line).trim().to_owned();
    // "311 - Amber": o número era o artista (sem o separador, a linha não teria par).
    let pair = split_pair(&stripped).or_else(|| split_pair(&line).filter(|_| !stripped.is_empty()));
    match pair {
        Some((artist, title)) => Some(Entry { artist, title, album: None }),
        None if stripped.is_empty() => None,
        None => Some(Entry { artist: String::new(), title: stripped, album: None }),
    }
}

/// Lê a lista (texto colado ou conteúdo do arquivo). Duplicatas saem; no máximo
/// [`MAX_ENTRIES`] linhas. Devolve (entradas, linhas ignoradas).
pub fn parse(text: &str) -> (Vec<Entry>, usize) {
    let text = text.trim_start_matches('\u{feff}');
    let mut out: Vec<Entry> = Vec::new();
    let mut skipped = 0usize;
    let first = text.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
    let sep = [',', ';', '\t'].into_iter().max_by_key(|c| first.matches(*c).count()).filter(|c| first.contains(*c));
    let header = sep.and_then(|s| header_columns(&csv_fields(first, s)).map(|cols| (s, cols)));
    // Chaves já vistas: procurar a lista inteira (com `fold`) a cada linha pesava na
    // thread da UI, que reconta a cada tecla.
    let mut seen: std::collections::HashSet<(String, String)> = std::collections::HashSet::new();
    let mut push = |e: Entry, out: &mut Vec<Entry>| {
        if out.len() >= MAX_ENTRIES {
            return false;
        }
        if seen.insert((fold(&e.artist), fold(&e.title))) {
            out.push(e);
        }
        true
    };
    if let Some((sep, (ti, ai, al))) = header {
        for rec in csv_records(text).into_iter().skip_while(|l| l.trim().is_empty()).skip(1) {
            if rec.trim().is_empty() {
                continue;
            }
            let f = csv_fields(&rec, sep);
            let get = |i: Option<usize>| i.and_then(|i| f.get(i)).map(|s| clean_field(s)).unwrap_or_default();
            let title = get(Some(ti));
            if title.is_empty() {
                skipped += 1;
                continue;
            }
            // Exportify: vários artistas separados por vírgula → o primeiro.
            let artist = get(ai);
            let artist = artist.split(", ").next().unwrap_or("").trim().to_owned();
            let album = Some(get(al)).filter(|a| !a.is_empty());
            if !push(Entry { artist, title, album }, &mut out) {
                skipped += 1;
            }
        }
    } else {
        for line in text.lines() {
            match parse_line(line) {
                Some(e) => {
                    if !push(e, &mut out) {
                        skipped += 1;
                    }
                }
                None if !line.trim().is_empty() => skipped += 1,
                None => {}
            }
        }
    }
    (out, skipped)
}

/// Texto de um arquivo: UTF-8 (com ou sem BOM), UTF-16 com BOM (o "Texto Unicode"
/// do Excel) ou, se não for UTF-8 válido, Windows-1252/Latin-1.
pub fn decode_text(bytes: &[u8]) -> String {
    let utf16 = |b: &[u8], le: bool| {
        let units: Vec<u16> = b.as_chunks::<2>().0.iter().map(|c| if le { u16::from_le_bytes(*c) } else { u16::from_be_bytes(*c) }).collect();
        String::from_utf16_lossy(&units)
    };
    match bytes {
        [0xFF, 0xFE, rest @ ..] => utf16(rest, true),
        [0xFE, 0xFF, rest @ ..] => utf16(rest, false),
        [0xEF, 0xBB, 0xBF, rest @ ..] => String::from_utf8_lossy(rest).into_owned(),
        _ => match std::str::from_utf8(bytes) {
            Ok(s) => s.to_owned(),
            Err(_) => bytes.iter().map(|&b| char::from(b)).collect(),
        },
    }
}

/// A lista reconhecida como texto editável ("Artista - Música" por linha).
pub fn normalized(entries: &[Entry]) -> String {
    entries.iter().map(Entry::label).collect::<Vec<_>>().join("\n")
}

/// v2.1.2: álbum de cada música de um CSV, pela chave (artista, título). O texto que o
/// usuário revisa só tem "Artista - Música"; sem isto a coluna do álbum se perdia entre
/// ler o arquivo e buscar, e [`score`] descontava como "versão" uma palavra que era do
/// nome do álbum ("Ao Vivo", "Acústico", "Live at…").
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Albums(std::collections::HashMap<(String, String), String>);

impl Albums {
    fn key(e: &Entry) -> (String, String) {
        (fold(&e.artist), fold(&e.title))
    }

    pub fn of(entries: &[Entry]) -> Self {
        Self(entries.iter().filter_map(|e| Some((Self::key(e), e.album.clone()?))).collect())
    }

    /// Repõe o álbum nas linhas que continuam na lista (as editadas ficam sem).
    pub fn restore(&self, entries: &mut [Entry]) {
        for e in entries.iter_mut().filter(|e| e.album.is_none()) {
            e.album = self.0.get(&Self::key(e)).cloned();
        }
    }
}

/// O que o `.csv`/`.txt` escolhido trouxe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListFile {
    pub name: String,
    /// "Artista - Música" por linha.
    pub text: String,
    pub albums: Albums,
}

/// Lê o `.csv`/`.txt` escolhido (≤ [`MAX_FILE_BYTES`]). O caminho vem do seletor de
/// arquivos do Windows.
pub fn read_file(path: &std::path::Path) -> anyhow::Result<ListFile> {
    let meta = std::fs::metadata(path)?;
    anyhow::ensure!(meta.is_file(), "não é um arquivo");
    anyhow::ensure!(meta.len() <= MAX_FILE_BYTES, "arquivo grande demais (máximo de {} MB)", MAX_FILE_BYTES / 1_048_576);
    let text = decode_text(&std::fs::read(path)?);
    let (entries, _) = parse(&text);
    let name = path.file_name().map(|n| n.to_string_lossy().chars().filter(|c| !c.is_control()).take(80).collect()).unwrap_or_default();
    // Cada álbum na chave com que a linha volta do texto revisado.
    let back: Vec<Entry> = entries.iter().filter_map(|e| Some(Entry { album: e.album.clone(), ..parse_line(&e.label())? })).collect();
    Ok(ListFile { name, text: normalized(&entries), albums: Albums::of(&back) })
}

/// Minúsculas, sem acentos comuns.
pub fn fold(s: &str) -> String {
    s.chars()
        .flat_map(char::to_lowercase)
        .map(|c| match c {
            'á' | 'à' | 'â' | 'ã' | 'ä' | 'å' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'í' | 'ì' | 'î' | 'ï' => 'i',
            'ó' | 'ò' | 'ô' | 'õ' | 'ö' => 'o',
            'ú' | 'ù' | 'û' | 'ü' => 'u',
            'ç' => 'c',
            'ñ' => 'n',
            c => c,
        })
        .collect()
}

/// Título comparável: sem "(feat. …)", "[Remastered]", " - Remastered 2011"…
fn core_title(s: &str) -> String {
    let mut out = String::new();
    let mut depth = 0i32;
    for c in fold(s).chars() {
        match c {
            '(' | '[' => depth += 1,
            ')' | ']' => depth = (depth - 1).max(0),
            c if depth == 0 => out.push(c),
            _ => {}
        }
    }
    for cut in [" - ", " feat. ", " feat ", " ft. ", " ft "] {
        if let Some(i) = out.find(cut) {
            out.truncate(i);
        }
    }
    tokens(&out).join(" ")
}

fn tokens(s: &str) -> Vec<String> {
    fold(s).split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_owned).collect()
}

/// Semelhança de Dice entre conjuntos de palavras (0..1).
fn dice(a: &[String], b: &[String]) -> f32 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let common = a.iter().filter(|w| b.contains(w)).count();
    2.0 * common as f32 / (a.len() + b.len()) as f32
}

/// Versões que só valem se a linha pedir.
const VARIANTS: [&str; 12] = ["karaoke", "cover", "instrumental", "live", "vivo", "remix", "8d", "slowed", "sped", "acoustic", "acustico", "reverb"];

/// Nota (0..~1.1) de um resultado para a linha.
pub fn score(e: &Entry, title: &str, artists: &str, song: bool) -> f32 {
    let want = core_title(&e.title);
    let got = core_title(title);
    let t = if !want.is_empty() && want == got {
        1.0
    } else {
        let (w, g) = (tokens(&want), tokens(&got));
        let d = dice(&w, &g);
        if !want.is_empty() && (got.contains(&want) || want.contains(&got)) && !got.is_empty() {
            d.max(0.8)
        } else {
            d
        }
    };
    let a = if e.artist.is_empty() {
        0.6
    } else {
        let wa = tokens(&e.artist);
        let ga = tokens(artists);
        let fa = fold(artists);
        if fold(&e.artist).trim().is_empty() {
            0.6
        } else if fa.contains(fold(&e.artist).trim()) {
            1.0
        } else {
            // Só parte dos artistas bate ("Queen & David Bowie").
            let hit = wa.iter().filter(|w| ga.contains(w)).count() as f32 / wa.len().max(1) as f32;
            hit * 0.9
        }
    };
    let full_want = tokens(&format!("{} {}", e.title, e.album.as_deref().unwrap_or("")));
    let full_got = tokens(title);
    let penalty = VARIANTS.iter().filter(|v| full_got.iter().any(|w| w == *v) && !full_want.iter().any(|w| w == *v)).count() as f32 * 0.3;
    // Desempate: palavras a mais no título ("(Workout Mix)", "(Radio Edit)") custam pouco.
    let extra = full_got.iter().filter(|w| !full_want.contains(w)).count().min(8) as f32 * 0.01;
    0.6 * t + 0.4 * a + if song { 0.1 } else { 0.0 } - penalty - extra
}

/// Resultado casado.
#[derive(Debug, Clone, PartialEq)]
pub struct Match {
    pub track: Track,
    pub score: f32,
}

/// Melhor resultado (músicas e vídeos com videoId) com nota ≥ [`MIN_SCORE`].
pub fn best(e: &Entry, items: &[MediaItem]) -> Option<Match> {
    items
        .iter()
        .filter(|i| matches!(i.kind, ItemKind::Song | ItemKind::Video) && i.video_id.as_deref().is_some_and(crate::util::validate::is_video_id))
        .map(|i| {
            let artists = if i.artists.is_empty() { &i.subtitle } else { &i.artists };
            (i, score(e, &i.title, artists, i.kind == ItemKind::Song))
        })
        .filter(|(_, s)| *s >= MIN_SCORE)
        // Empate: fica o que a busca pôs primeiro.
        .fold(None::<(&MediaItem, f32)>, |acc, x| match acc {
            Some(a) if a.1 >= x.1 => Some(a),
            _ => Some(x),
        })
        .map(|(i, s)| Match {
            track: Track {
                video_id: i.video_id.clone().unwrap_or_default(),
                title: i.title.clone(),
                artist: if i.artists.is_empty() { i.subtitle.clone() } else { i.artists.clone() },
                thumbnail: i.thumbnail.clone(),
                is_video: i.kind == ItemKind::Video,
                ..Default::default()
            },
            score: s,
        })
}

/// Rótulo do chip "Músicas" da busca (pt-BR/inglês).
fn is_songs_chip(label: &str) -> bool {
    matches!(fold(label).trim(), "musicas" | "songs")
}

/// Busca de uma linha. `songs_params` guarda o filtro "Músicas" descoberto na
/// primeira busca (as seguintes já vão filtradas).
pub async fn find(api: &InnerTube, e: &Entry, songs_params: &mut Option<String>) -> anyhow::Result<Option<Match>> {
    let q = e.query();
    let res = api.search(&q, songs_params.as_deref()).await?;
    let mut items: Vec<MediaItem> = res.top.iter().map(|t| t.item.clone()).chain(res.items.iter().cloned()).collect();
    if songs_params.is_none() {
        if let Some(p) = res.chips.iter().find(|c| is_songs_chip(&c.label)).and_then(|c| c.params.clone()) {
            *songs_params = Some(p.clone());
            if let Ok(r) = api.search(&q, Some(&p)).await {
                items.extend(r.items);
            }
        }
    }
    Ok(best(e, &items))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(a: &str, t: &str) -> Entry {
        Entry { artist: a.into(), title: t.into(), album: None }
    }

    #[test]
    fn v17_import_parses_lines() {
        let text = "\u{feff}# minha lista\n1. Queen - Bohemian Rhapsody\n02 - Legião Urbana – Tempo Perdido\n• Daft Punk — Get Lucky\n\nImagine\nQueen - bohemian rhapsody\n   \nA\tB\n";
        let (v, skipped) = parse(text);
        assert_eq!(
            v,
            vec![e("Queen", "Bohemian Rhapsody"), e("Legião Urbana", "Tempo Perdido"), e("Daft Punk", "Get Lucky"), e("", "Imagine"), e("A", "B")]
        );
        assert_eq!(skipped, 1, "comentário");
        assert_eq!(v[0].query(), "Queen Bohemian Rhapsody");
        assert_eq!(v[3].query(), "Imagine");
        // Teto de linhas e campos.
        let big: String = (0..700).map(|i| format!("Artista {i} - Música {i}\n")).collect();
        let (v, skipped) = parse(&big);
        assert_eq!((v.len(), skipped), (MAX_ENTRIES, 200));
        let (v, _) = parse(&format!("A - {}\u{7}", "x".repeat(400)));
        assert!(v[0].title.chars().count() <= 150 && v[0].title.chars().all(|c| c == 'x'), "linha limitada, sem controle");
    }

    #[test]
    fn v17_import_decodes_files_and_round_trips() {
        let s = "Titãs - Epitáfio\nQueen - Love of My Life";
        let mut le = vec![0xFF, 0xFE];
        le.extend(s.encode_utf16().flat_map(u16::to_le_bytes));
        assert_eq!(decode_text(&le), s);
        let mut be = vec![0xFE, 0xFF];
        be.extend(s.encode_utf16().flat_map(u16::to_be_bytes));
        assert_eq!(decode_text(&be), s);
        assert_eq!(decode_text(&[&[0xEF, 0xBB, 0xBF][..], s.as_bytes()].concat()), s);
        assert_eq!(decode_text(b"Tit\xe3s - Epit\xe1fio"), "Titãs - Epitáfio", "Latin-1");
        // CSV → texto normalizado → mesma lista.
        let (v, _) = parse("Artist Name(s),Track Name\n\"Queen, David Bowie\",Under Pressure - Remastered 2011\nTitãs,Epitáfio\n");
        let text = normalized(&v);
        assert_eq!(text, "Queen - Under Pressure - Remastered 2011\nTitãs - Epitáfio");
        let (again, _) = parse(&text);
        assert_eq!(again.iter().map(|e| (&e.artist, &e.title)).collect::<Vec<_>>(), v.iter().map(|e| (&e.artist, &e.title)).collect::<Vec<_>>());
        // Arquivo real: limite de tamanho.
        let dir = std::env::temp_dir().join(format!("ytm-import-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("lista.txt");
        std::fs::write(&f, "1. A - B\n").unwrap();
        let got = read_file(&f).unwrap();
        assert_eq!((got.name.as_str(), got.text.as_str(), got.albums), ("lista.txt", "A - B", Albums::default()));
        std::fs::write(&f, vec![b'a'; MAX_FILE_BYTES as usize + 1]).unwrap();
        assert!(read_file(&f).is_err());
        assert!(read_file(&dir).is_err(), "pasta");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn v17_import_parses_csv_and_exportify() {
        let exportify = "\"Track URI\",\"Track Name\",\"Artist URI(s)\",\"Artist Name(s)\",\"Album URI\",\"Album Name\"\n\
            \"spotify:track:1\",\"Under Pressure - Remastered 2011\",\"x\",\"Queen, David Bowie\",\"y\",\"Hot Space\"\n\
            \"spotify:track:2\",\"Song \"\"Quoted\"\", with comma\",\"x\",\"Artist\",\"y\",\"\"\n";
        let (v, skipped) = parse(exportify);
        assert_eq!(skipped, 0);
        assert_eq!(v[0], Entry { artist: "Queen".into(), title: "Under Pressure - Remastered 2011".into(), album: Some("Hot Space".into()) });
        assert_eq!(v[1].title, "Song \"Quoted\", with comma");
        assert_eq!(v[1].album, None);
        let semi = "Artista;Música\nTitãs;Epitáfio\n;Sem artista\n;\n";
        let (v, skipped) = parse(semi);
        assert_eq!(v, vec![e("Titãs", "Epitáfio"), e("", "Sem artista")]);
        assert_eq!(skipped, 1, "linha sem título");
        // Vírgulas sem cabeçalho conhecido: texto comum.
        let (v, _) = parse("Kid Abelha - Fixação, versão 2\n311 - Amber\n");
        assert_eq!(v, vec![e("Kid Abelha", "Fixação, versão 2"), e("311", "Amber")]);
        // Quebra de linha entre aspas.
        let (v, _) = parse("title,artist\n\"Linha\nquebrada\",Banda\n");
        assert_eq!(v, vec![e("Banda", "Linha quebrada")]);
    }

    /// Auditoria v1.7.1: `parse` roda na thread da UI a cada mudança do texto
    /// (`ImportPanel::recount`). Antes, uma aspa sem par num CSV fazia cada linha
    /// recontar as aspas de todo o registro acumulado (quadrático) e as duplicatas
    /// eram procuradas lista inteira a cada linha com `fold` (alocando): um texto
    /// colado de 200 mil caracteres travava a janela. Agora é linear.
    #[test]
    fn v171_import_parse_is_linear_on_hostile_text() {
        let limit = 200_000; // `dialogs::IMPORT_TEXT_MAX`
        // CSV com cabeçalho e uma aspa que nunca fecha.
        let mut csv = String::from("Track Name,Artist\n\"sem fim,Banda\n");
        while csv.len() < limit {
            csv.push_str("x,y\n");
        }
        // 499 músicas distintas e depois só repetições.
        let mut dups: String = (0..499).map(|i| format!("Artista {i} - Música {i}\n")).collect();
        while dups.len() < limit {
            dups.push_str("Artista 1 - Música 1\n");
        }
        for (name, text) in [("aspa sem par", csv), ("repetidas", dups)] {
            let t0 = std::time::Instant::now();
            let (v, _) = parse(&text);
            let took = t0.elapsed();
            println!("{name}: {} entradas em {took:?}", v.len());
            assert!(took < std::time::Duration::from_millis(400), "{name}: {took:?}");
        }
    }

    /// v2.1.2: a coluna do álbum de um CSV chega à nota da busca, mesmo passando pelo texto
    /// editável "Artista - Música". Sem ela, a faixa de um disco ao vivo perdia 0,3 por ser
    /// "ao vivo" e a de estúdio ganhava.
    #[test]
    fn v212_import_keeps_the_album_of_a_csv() {
        let dir = std::env::temp_dir().join(format!("ytm-import-album-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("exportify.csv");
        std::fs::write(
            &f,
            "Track Name,Album Name,Artist Name(s)\nLove of My Life,Live at Wembley,Queen\n\"Hey Jude - Remastered 2015\",1 (One),The Beatles\nImagine,,John Lennon\n",
        )
        .unwrap();
        let file = read_file(&f).unwrap();
        assert_eq!(file.text, "Queen - Love of My Life\nThe Beatles - Hey Jude - Remastered 2015\nJohn Lennon - Imagine");
        // O usuário tira uma linha e acrescenta outra antes de buscar.
        let edited = format!("{}\nAdele - Hello", file.text.replace("John Lennon - Imagine\n", ""));
        let (mut entries, _) = parse(&edited);
        assert!(entries.iter().all(|e| e.album.is_none()), "o texto não tem álbum");
        file.albums.restore(&mut entries);
        let albums: Vec<_> = entries.iter().map(|e| e.album.as_deref()).collect();
        assert_eq!(albums, [Some("Live at Wembley"), Some("1 (One)"), None, None]);
        let items = [item("Love of My Life", "Queen", ItemKind::Song, "aaaaaaaaaaa"), item("Love of My Life (Live)", "Queen", ItemKind::Song, "bbbbbbbbbbb")];
        let live = |e: &Entry| score(e, &items[1].title, "Queen", true);
        let plain = Entry { album: None, ..entries[0].clone() };
        assert!(live(&entries[0]) > live(&plain) + 0.25, "sem o álbum, \"Live\" era descontado");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Busca real (anônima) de uma lista típica. `cargo test live_import -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_import_matching() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let api = InnerTube::new(crate::api::build_http_client().unwrap(), "pt", "BR");
        rt.block_on(api.bootstrap()).expect("bootstrap");
        let (entries, _) = parse(
            "Queen - Bohemian Rhapsody\nLegião Urbana - Tempo Perdido\nDaft Punk - Get Lucky\nAdele - Hello\nImagine Dragons - Believer\nxqzv - kkkqwpz nada 9182\n",
        );
        let mut params = None;
        let mut hits = 0;
        for e in &entries {
            let m = rt.block_on(find(&api, e, &mut params)).expect("busca");
            println!("{:<35} → {:?}", e.label(), m.as_ref().map(|m| (&m.track.title, &m.track.artist, &m.track.video_id, m.score)));
            if let Some(m) = m {
                if fold(&m.track.artist).contains(&fold(&e.artist)) {
                    hits += 1;
                }
            }
        }
        assert!(params.is_some(), "chip Músicas descoberto");
        assert!(hits >= 5, "{hits} de 5 casadas");
    }

    fn item(title: &str, artists: &str, kind: ItemKind, id: &str) -> MediaItem {
        MediaItem {
            title: title.into(),
            subtitle: String::new(),
            artists: artists.into(),
            thumbnail: None,
            kind,
            video_id: Some(id.into()),
            browse: None,
            play: None,
            explicit: false,
            color: None,
            artist_refs: Vec::new(),
            album_id: None,
            like: None,
        }
    }

    #[test]
    fn v17_import_matching_prefers_the_right_song() {
        let q = e("Queen", "Bohemian Rhapsody");
        let items = vec![
            item("Bohemian Rhapsody (Karaoke Version)", "Sing King", ItemKind::Song, "aaaaaaaaaaa"),
            item("Bohemian Rhapsody", "Queen", ItemKind::Video, "bbbbbbbbbbb"),
            item("Bohemian Rhapsody (Remastered 2011)", "Queen", ItemKind::Song, "ccccccccccc"),
            item("Bohemian Rhapsody", "Queen", ItemKind::Album, "ddddddddddd"),
            item("Bohemian Rhapsody", "Queen", ItemKind::Song, "inválido"),
        ];
        let m = best(&q, &items).unwrap();
        assert_eq!(m.track.video_id, "ccccccccccc", "música oficial ganha de vídeo e karaokê");
        assert!(m.score > 1.05);
        // "Remastered" da lista e acentos não atrapalham.
        assert!(score(&e("Legiao Urbana", "Tempo Perdido - Remastered"), "Tempo Perdido", "Legião Urbana", true) > 1.0);
        // Ao vivo só quando pedido.
        assert!(score(&e("Queen", "Love of My Life"), "Love of My Life (Live)", "Queen", true) < score(&e("Queen", "Love of My Life"), "Love of My Life", "Queen", true) - 0.25);
        assert!(score(&e("Queen", "Love of My Life (Live)"), "Love of My Life (Live)", "Queen", true) > 1.0);
        // Nada parecido = sem casamento.
        assert!(best(&e("Queen", "Bohemian Rhapsody"), &[item("Outra Coisa", "Outro", ItemKind::Song, "eeeeeeeeeee")]).is_none());
        // Artista diferente com o mesmo título perde para o certo.
        let items = vec![item("Hello", "Lionel Richie", ItemKind::Song, "fffffffffff"), item("Hello", "Adele", ItemKind::Song, "ggggggggggg")];
        assert_eq!(best(&e("Adele", "Hello"), &items).unwrap().track.video_id, "ggggggggggg");
        // Sem artista na linha: o título decide.
        assert_eq!(best(&e("", "Hello"), &items[..1]).unwrap().track.video_id, "fffffffffff");
        // Featuring dos dois lados.
        assert!(score(&e("Daft Punk", "Get Lucky feat. Pharrell Williams"), "Get Lucky (feat. Pharrell Williams & Nile Rodgers)", "Daft Punk", true) > 1.0);
    }
}
