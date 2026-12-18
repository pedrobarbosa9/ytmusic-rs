"""Gera assets/ja-readings.bin: leituras do japonês para a romanização local (v2.1.0).

Fonte: mecab-ipadic 2.7.0 (NAIST; licença em assets/ja-readings.NOTICE.txt), o mesmo
arquivo que o crate `lindera-ipadic` 7.4.2 usa e confere. Só é preciso rodar isto para
trocar o dicionário; o .bin fica versionado e o build do app não acessa a rede.

    python scripts/build-ja-readings.py <mecab-ipadic-2.7.0-20250920.tar.gz>

Formato (tudo little-endian): b"YJR1" + u32 tamanho descomprimido + fluxo zlib com
    u32 n, u16 contextos, u32 bytes de sufixos, u32 bytes de leituras
    u8[n] prefixo em comum com o verbete anterior, u8[n] bytes do sufixo, sufixos UTF-8
    u16[n] contexto (dois planos: baixo, alto), i16[n] custo (dois planos)
    u8[n] tamanho da leitura (0 = a própria grafia), leituras (katakana - 0x30A0)
    u8[contextos] classe, i8[contextos²] custo de conexão / 64
Os verbetes vêm em ordem de bytes UTF-8 (busca binária no app).
"""

import csv
import hashlib
import io
import pathlib
import struct
import sys
import tarfile
import zlib

SHA256 = "a7ba9f645ffe7094e56ae1c4a81d100df8fbb1e28bbe1792622e9728e162db3d"
OUT = pathlib.Path(__file__).resolve().parent.parent / "assets" / "ja-readings.bin"
# Nomes próprios raros só ocupam espaço (aldeias, empresas, sobrenomes incomuns).
MAX_COST = {"Noun.org.csv": 4000, "Noun.place.csv": 6000, "Noun.name.csv": 7000, "Noun.proper.csv": 7000}
STEP = 64

# Classes usadas para juntar as palavras na escrita em romaji.
WORD, SUFFIX, PREFIX, SYMBOL, AUX_VERB = range(5)

# Grafias comuns em letras que o IPADIC não tem: a nova herda os verbetes da antiga
# (mesma gramática e leitura). (grafia nova, grafia conhecida, o que pode vir depois.)
KANA = "".join(map(chr, range(0x3041, 0x3097)))
ALIASES = [
    ("昏", "暗", KANA), ("嗤", "笑", KANA), ("識", "知", "らりるれろっん"), ("疾", "走", "らりるれろっん"),
    ("奔", "走", "らりるれろっん"), ("騒め", "ざわめ", KANA), ("煌", "煌め", KANA), ("燈", "灯", ""), ("霙", "みぞれ", ""),
    ("此処", "ここ", ""), ("其処", "そこ", ""), ("其れ", "それ", ""), ("此れ", "これ", ""), ("此方", "こちら", ""),
    ("彷徨", "さまよ", KANA), ("千切", "ちぎ", KANA), ("愛お", "いとお", KANA), ("揺蕩", "たゆた", KANA),
]
# Leituras trocadas pelas usuais em letras; None = a leitura sai (fica a outra do IPADIC).
READINGS = {
    "一人": "ヒトリ", "二人": "フタリ", "貴女": "アナタ", "傍": "ソバ", "隙": "スキ", "狐": "キツネ", "獣": "ケモノ", "罰": "バツ",
    "百合": "ユリ", "蒲公英": "タンポポ", "秋桜": "コスモス", "春風": "ハルカゼ", "明後日": "アサッテ", "僕等": "ボクラ", "側": "ソバ",
}
# Palavras novas (ou que o IPADIC corta em duas): (grafia, leitura, custo), com a gramática
# de um substantivo comum.
NOUNS = [("霙", "ミゾレ", 4000), ("一人", "ヒトリ", 1000), ("二人", "フタリ", 1000), ("僕等", "ボクラ", 2000), ("塗れ", "マミレ", 3000)]
DROP = [("瞬", "シバタ"), ("弾け", "ヒケ"), ("弾ける", "ヒケ")]


def tune(best):
    """Aplica as tabelas acima sobre {(grafia, contexto, leitura): custo}."""
    out = {}
    for (raw, ctx, pron), cost in best.items():
        s = raw.decode()
        if any(s.startswith(a) and (pron or kata(s)).startswith(b) for a, b in DROP):
            continue
        out[(raw, ctx, READINGS.get(s, pron))] = min(cost, out.get((raw, ctx, READINGS.get(s, pron)), 1 << 30))
        for new, old, after in ALIASES:
            if s.startswith(old) and (s == old or s[len(old)] in after) and not (after and s == old):
                key = ((new + s[len(old):]).encode(), ctx, pron or kata(s))
                out[key] = min(cost, out.get(key, 1 << 30))
    noun = next(ctx for (raw, ctx, _) in best if raw.decode() == "涙")
    for s, pron, cost in NOUNS:
        out[(s.encode(), noun, pron)] = cost
    return out


def klass(r):
    pos, sub = r[4], r[5]
    if pos == "記号":
        return SYMBOL
    if pos == "接頭詞":
        return PREFIX
    # だ/です ficam separados (yokatta deshō), como na escrita usual.
    if pos == "助動詞" and r[8] in ("特殊・ダ", "特殊・デス"):
        return WORD
    if pos == "助動詞" or sub == "接尾":
        return SUFFIX
    if pos == "助詞" and sub == "接続助詞" and r[0] in ("て", "で", "ば", "ちゃ", "じゃ", "たり", "だり", "つつ", "ながら"):
        return SUFFIX
    if pos == "動詞" and sub == "非自立":
        return AUX_VERB
    return WORD


def kata(s):
    return "".join(chr(ord(c) + 0x60) if "\u3041" <= c <= "\u3096" else c for c in s)


def main():
    raw = pathlib.Path(sys.argv[1]).read_bytes()
    if hashlib.sha256(raw).hexdigest() != SHA256:
        sys.exit("arquivo diferente do esperado (SHA-256)")
    tar = tarfile.open(fileobj=io.BytesIO(raw))
    read = lambda m: tar.extractfile(m).read().decode("utf-8")
    best, classes, matrix = {}, {}, None
    for m in tar.getmembers():
        name = m.name.split("/")[-1]
        if name == "matrix.def":
            matrix = [int(l.split()[2]) for l in read(m).splitlines()[1:] if l.strip()]
        if not name.endswith(".csv"):
            continue
        for r in csv.reader(io.StringIO(read(m))):
            ctx, cost, pron = int(r[1]), int(r[3]), r[12]
            assert r[1] == r[2], "contextos esquerdo e direito iguais no IPADIC"
            votes = classes.setdefault(ctx, {})
            votes[klass(r)] = votes.get(klass(r), 0) + 1
            if cost > MAX_COST.get(name, 1 << 30) or len(r[0].encode()) > 90:
                continue
            if not all("\u30a1" <= c <= "\u30fc" for c in pron):
                if klass(r) != SYMBOL:
                    continue
                pron = ""
            key = (r[0].encode(), ctx, pron)
            best[key] = min(cost, best.get(key, 1 << 30))
    best = tune(best)
    n_ctx = int(len(matrix) ** 0.5)
    assert n_ctx * n_ctx == len(matrix)
    entries = sorted((s, c, p, w) for (s, c, p), w in best.items())
    shared, lens, suffixes, plen, prons, prev = bytearray(), bytearray(), bytearray(), bytearray(), bytearray(), b""
    for s, _, p, _ in entries:
        k = 0
        while k < min(len(s), len(prev), 255) and s[k] == prev[k]:
            k += 1
        shared.append(k)
        lens.append(len(s) - k)
        suffixes += s[k:]
        prev = s
        if p == kata(s.decode()):
            plen.append(0)
        else:
            plen.append(len(p))
            prons += bytes(ord(c) - 0x30A0 for c in p)
    ctx = struct.pack(f"<{len(entries)}H", *(e[1] for e in entries))
    cost = struct.pack(f"<{len(entries)}h", *(max(-32768, min(32767, e[3])) for e in entries))
    table = bytes(max(classes.get(i, {WORD: 1}), key=classes.get(i, {WORD: 1}).get) for i in range(n_ctx))
    conn = struct.pack(f"<{len(matrix)}b", *(max(-128, min(127, round(v / STEP))) for v in matrix))
    body = struct.pack("<IHII", len(entries), n_ctx, len(suffixes), len(prons))
    body += bytes(shared + lens + suffixes) + ctx[0::2] + ctx[1::2] + cost[0::2] + cost[1::2] + bytes(plen + prons) + table + conn
    packed = zlib.compress(body, 9)
    OUT.write_bytes(b"YJR1" + struct.pack("<I", len(body)) + packed)
    print(f"{len(entries)} verbetes, {len(body)} bytes, {len(packed)} comprimidos -> {OUT}")


main()
