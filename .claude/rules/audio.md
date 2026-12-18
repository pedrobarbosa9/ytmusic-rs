---
paths:
  - "src/audio/**/*.rs"
---

# Regras do áudio (`src/audio/`)

Detalhes: `docs/ai/technical-map.md` §2 (`audio/`), §3 (`PlayerCmd`, `PlayerEvent`, `AudioEngine`, `Resolver`), §6 (pré-resolução, crossfade, saída/EQ) e §7 (codecs, causas-raiz). Leia só a seção com `offset`/`limit`.

## Eventos do controlador
- `PlayerEvent::Finished` significa **exclusivamente** término natural da faixa: troca gapless, transição de crossfade, `AudioEvent::Finished` no fim da fila e timer "fim da faixa".
- **Nunca** emitir `Finished` em Próxima, Anterior, Stop, erro, troca manual de faixa (`PlayIndex`, `PlayItem`, chips, Música↔Vídeo) ou fila substituída.
- `Finished` é emitido em `announce_finished` **antes** do `TrackChanged`/`Stopped` seguinte. O pool do Nightbot e os testes `live_controller`/`live_qa` (10× Próxima sem nenhum `Finished`) dependem dessa ordem.
- Extensões que fazem `match` em `PlayerEvent` precisam do braço `Finished`.
- `PlayerEvent::Unavailable` (v1.5) só em `fail` e só para defeito da própria faixa (`Failure::is_unavailable`), antes do `TrackChanged`/`Stopped` seguinte; nunca para rede, recusa do YouTube (403/429/"not a bot"), yt-dlp ausente ou dispositivo de áudio.
- **Falhas (v2.1.1)**: toda falha vira um `failure::Failure` (`Failure::of(msg)`), e a decisão sai dele, nunca de um `contains` novo no controlador:
  - `Gone`, `NeedsLogin`, `File` e `Track` = a faixa; pula para a próxima **tocável** (`next_playable`).
  - `Refused` = o YouTube recusou agora; pula, mas nunca é "indisponível" (o Nightbot não conclui o pedido).
  - `Network` = nada com a faixa: `wait_for_network` guarda faixa e posição e retoma sozinho. Não pula, não gasta o contador.
  - `MissingTool` = para, com o aviso do que falta.
  - Param: `MAX_FAIL_STREAK` (3) seguidas de `Track`/`Refused`; `MAX_SKIPPED` (30) no total. Faixas claramente indisponíveis **não** contam no limite de 3.
- `PlayerView.error` já é a frase final em português. Não passe por `net::friendly`: ela trocava qualquer texto com "conexão" por "sem conexão com a internet".
- Play do usuário (`PlayerCmd::is_user_playback`) zera a contagem; comando novo durante a espera da rede cancela a espera (`cancel_wait`).
- Saída de áudio que não abre é `AudioEvent::OutputUnavailable`, nunca erro da faixa.

- v1.8.0: `PlayerCmd::Next` sem próxima **num item de Song Request** (`request`) = `end_queue` (para sem `Finished`, `ended`, `Stopped`); em faixa comum continua no-op. Nunca deixe "Pular"/"Bloquear" sem efeito no último pedido (ele entraria no pool pelo fim natural).

## Transições e pré-carga
- Pré-carga da próxima faixa a ~20 s do fim (`PRELOAD_LEAD`); `warm_next` após 5 s; pré-resolução especulativa (`Prewarm`, até 2 ids, espera de 600 ms, a nova cancela a anterior) e `Resolver::dedup` (um yt-dlp por chave em voo).
- Álbuns (`OLAK5uy_…`) tocam **gapless** sempre (fora do aleatório); playlists em ordem também, a menos que `crossfade_playlists` esteja ligado (v1.5). Crossfade só quando `crossfade_secs_for` pede: `crossfade_secs` > 0 (máx. 12) **e** (aleatório ligado, `playlist_id` `RD…` ou playlist com a opção), nunca com repetir faixa nem na fila avulsa sem origem. No decodificador, crossfade sem pedido na pré-carga não existe, e a janela é limitada à metade da faixa que sai (`crossfade_window_ms`).
- Falha ao abrir a próxima no início do crossfade: a atual segue até o fim e o controlador resolve a próxima de novo; nunca interromper a faixa atual.
- Seek/Load/Stop/PlayPreloaded descartam o `Fade`.
- 2.0.2: o decodificador entra na pré-carga ~2,7 s antes do `Started` (fila da saída; com crossfade, até 12 s). Mexeu na fila: `keep_preload` antes de `reset_preload` (mesma próxima = só o índice). Pré-carga pronta descartada = `Orphan` até o próximo `load`/`stop`/`play_preloaded` — todo `engine.stop` do controlador por `stop_engine` — e o `Started` dela é seguido (`follow_orphan`); nunca ignore um `Started`/`Finished` de uma faixa que o motor ainda pode tocar. `PlayPreloaded{gen, id}` com a pré-carga já ativa reabre do início (nunca silêncio).

- **Ganho da normalização na entrada (v2.1.2)**: o `Consumer` aplica o ganho da faixa em cada amostra antes do reamostrador e do `Wsola`, com rampa por `Chunk.gen`; `Chunk.mixed` (crossfade, já com os dois ganhos) entra com ganho 1. Nunca volte a multiplicar na saída: na troca, o resto da faixa anterior ainda no reamostrador saía com o ganho da nova (degrau).
- `Wsola::pull` só correlaciona com `prev + hop + janela` de entrada pronta (v2.1.2).

## Formatos e plano B
- Perfis de `format_for` (§7): Alta `774/141/251/140`, Média `251/140`, Economia `250/249/…`; só formatos progressivos e `DECODABLE`; nunca HE-AAC (itag 139); offline sempre AAC/M4A.
- Fallback AAC-LC (`FALLBACK_FORMAT` 140, `aac_fallback`) **no máximo 1× por faixa**, só quando o stream escolhido falha na resolução, no download ou antes de 1 s de áudio decodificado.
- v1.8.0: arquivo do PC (`local_path`) nunca passa por plano B AAC nem pela recuperação "resolver de novo"; o plano B de um arquivo **baixado** pula o offline e vai ao stream. `PreloadSlot.local` acompanha a faixa (selo Offline no gapless/crossfade e na "Próxima" pré-carregada).
- Download quebrado nunca vira "formato não suportado": 3xx recusado, `Content-Type` HTML/texto ou tamanho 0 = erro do download; `open_track` devolve o erro do download.
- **URL limitada (v2.1.1)**: cerca de 1 em cada 5 URLs anônimas (cliente `VISIONOS`) só entrega o primeiro minuto do arquivo e responde 403 ao resto, para sempre. Consequências:
  - 403 num pedido grande **não** é "faixa indisponível" nem "URL morta": `stream.rs` pede o começo em pedaços de `HEAD_CHUNK` (o som sai na hora) e busca outra URL por `Renew`, que continua no byte exato só se `same_file` (itag + `clen` + `lmt`).
  - Para conferir uma URL, peça os **últimos** bytes (`resolver::refused`); os primeiros ela entrega.
  - Quem abre stream do YouTube passa um `Renew` (`MediaSource::Url(url, Some(renew))`); vídeo e offline têm a própria troca (`Worker::fetch`, `fetch_patiently`).
- yt-dlp sem cookies sempre com `--no-js-runtimes` (deno ao lado do exe troca o cliente para TVHTML → 403). Bugs de "funciona aqui" = reproduzir com os binários do pacote (`YTMUSIC_TEST_YTDLP`/`YTMUSIC_TEST_DENO`).

## Saída e reamostragem (v1.5)
- Reamostragem só pela `resample::Hermite` (saída e faixa que sai do crossfade); estado contínuo entre blocos/faixas; a faixa que sai começa com `Hermite::primed` (nunca do silêncio). Não volte para a linear.
- O `Consumer` bate `Shared.out_beat` em todo frame pedido pelo cpal (inclusive pausado); o supervisor (`Watchdog`, `STALL` 1,5 s) depende disso. Decisão de dispositivo sumido só por `device_action`/`handle_stall`: com `pause_on_device_loss` e o escolhido ausente → `pause_for_lost_device` (+ `AudioEvent::DeviceLost`, que **não** é `Finished` nem `Error`); senão reabre.

## Arquivos hostis (v1.7.1)
- Toda chamada ao symphonia (sondagem, `next_packet`, `decode`, `seek`, remux da exportação, sondagem de arquivos do PC) passa por `decoder::guarded`: o 0.5.5 entra em pânico com arquivo malformado mesmo em release (`mkv/ebml.rs`, `esds.rs`…) e um pânico na `ytm-decoder` matava o motor até reiniciar. Pânico = erro da faixa (`UNSUPPORTED_FORMAT: arquivo malformado`) e a faixa é descartada.
- `decode_chunk` entrega só amostras finitas (`sanitize`); recursão sobre estrutura de arquivo sempre com teto (`tags::MAX_DEPTH`): estouro de pilha encerra o processo.

## symphonia 0.6.1 (v2.0)
- Sondagem/trilha só por `decoder::probe(mss, ext)` e `decoder::audio_track(format)`; etiquetas por `decoder::tags_of(rev)` (mídia + por trilha).
- `next_packet` → `Ok(None)` no fim; **`IoError(UnexpectedEof)` = fim do áudio** (arquivo truncado toca o que tem), nunca erro da faixa.
- Timestamps podem ser **negativos** (atraso do codificador): `i64`, e frame negativo = 0.
- Gapless é do decodificador (`AudioDecoderOptions::gapless`, padrão ligado). O pre-skip do Opus é cortado pelo `symphonia-adapter-libopus` 0.3 (o leitor WebM do 0.6 não preenche `trim_start`). Trocar para o `symphonia-opus` exige cortar o pre-skip no app.
- O leitor WAV 0.6.1 descarta o `LIST/INFO`: título/artista/álbum de WAV vêm de `local::riff_info` (limitado).

## Tom preservado (WSOLA, v2.0)
- **Ligado por padrão** (`preserve_pitch`); em 1× o `Consumer` não chama o WSOLA. Entrada/saída de 1× contínuas (`Wsola::reset` com janela virtual; `leave`/`drain`); fim da fila por `finish`/`pull_finishing`; posição menos `lookahead`. Correlação sempre nos dois canais (antifase).
- Mudou o WSOLA ou o `Consumer`: `cargo test v20_` + `cargo test --release live_wsola_quality live_consumer_cost -- --ignored --nocapture`.

## Clique → som (2.0.0)
- Medido por etapa com `audio::trace::mark` (só em testes) e `live_startup_breakdown`. O caminho a frio é o yt-dlp (~2,5 s; ~0,9 s é só a inicialização do `yt-dlp.exe` de arquivo único); depois da URL, HTTP + sonda + 1º bloco levam ~20–50 ms.
- O `player` **só** segura o som quando a normalização precisa do loudness e ele é desconhecido (nem pré-buscado nem na tabela `loudness`). Loudness novo sempre por `Resolver::remember_loudness`; `warm_next`/`prewarm` buscam o que falta. Telemetria do histórico chega por `Msg::Meta`, nunca no caminho do som.
- "Próxima" pelo caminho rápido (`play_preloaded(id, hint)`) publica a ficha (`publish_tech`) e a duração da nova na hora.

## Memória
- `stream.rs`: `Range` de 10 MB, um único `Vec` de 128 KB reutilizado (`Writer`), gravação a cada 64 KB (16 KB no começo). Não volte a alocar/notificar por pedaço da rede.
- `sysinfo::compact_heap()` (`HeapCompact`) só em momentos ociosos: troca de faixa (thread `ytm-os`) e ida para a bandeja; nunca no caminho de áudio em tempo real.
- Callback de saída (`output.rs`): sem alocação nem bloqueio; EQ lido com `try_lock` quando `eq_gen` muda; ganhos limitados a ±12 dB, coeficientes `is_finite`, saída não finita zera o estado.

## Validação
- `cargo test` + `cargo clippy --all-targets -- -D warnings`. Mexeu em transição/pré-carga: `cargo test live_controller -- --ignored --nocapture --test-threads=1` e `live_engine_crossfade`. Mexeu em formatos/download: `live_pipeline` e `live_resolve_decode_seek`.
