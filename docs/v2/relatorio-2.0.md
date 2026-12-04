# ytmusic-rs 2.0 — relatório da etapa de planejamento e desenvolvimento

> **Atualização (04/12/2026):** o fechamento técnico — tom preservado por padrão, migração para o symphonia 0.6.1, música atual do Nightbot integrada, README novo e as validações — está em [`fechamento-2.0.md`](fechamento-2.0.md). As pendências 1 e 2 da seção I abaixo foram concluídas lá; as medições daqui são o registro da primeira etapa.

> Data: 03/12/2026. Nada foi commitado, enviado ou publicado; a versão oficial continua
> **1.8.1** (`Cargo.toml`). Todo o trabalho está na árvore de trabalho do `main`, pronto
> para revisão. Referências de código no formato `arquivo:símbolo`.

---

## A. Estado inicial

| Item | Situação real |
|---|---|
| Versão no código | `1.8.1` (`Cargo.toml`) |
| Último commit | `145c9ab` — "v1.8.1: mini-player aberto da janela maximizada corrigido e auditoria visual" |
| Branch | `main`, sincronizado com `origin/main` |
| Árvore de trabalho | limpa no início |
| Tags | `v1.0.0` … `v1.8.1` (não existe `v1.7.2`: a sequência é 1.7.0 → 1.7.1 → 1.8.0 → 1.8.1) |
| Releases | `v1.8.1` publicada em 03/12/2026 16:47 UTC (Latest), com zip + `.sha256` |
| Testes | 462 offline ok + 58 `#[ignore]` (rede, yt-dlp, dispositivo, conta real) |
| Ferramentas | rustc/cargo 1.100.1; `cargo audit` 0.23: 689 crates, 0 vulnerabilidades, 7 avisos permitidos |
| Documentação | `CLAUDE.md`, `docs/ai/technical-map.md` (§1–§10), regras `.claude/rules/{audio,nightbot,security,ui}.md`, skills `release-windows` e `security-audit` |

**Funcionalidades relevantes já existentes**: motor próprio (symphonia 0.5.5 + libopus,
reamostragem Hermite, EQ de 10 bandas, crossfade até 12 s, velocidade 0,5–2,0×, rampa de
~12 ms em pausar/retomar, limitador suave, normalização por LUFS do YouTube), fila com
pré-carga/gapless/pré-resolução, offline AAC/Opus com exportação e tags, arquivos do PC,
Tocando agora com letra sincronizada, temas JSON + Claro + destaque, paleta Ctrl+K,
Nightbot Song Request completo (pool, moderação, música atual medida no servidor real),
servidor local do OBS só leitura, atualizador assistido, integração profunda com o Windows.

**Pendências herdadas** (mapa §10): migração para o symphonia 0.6 (DoS por alocação);
janela mínima em telas pequenas com escala alta; limpeza de capas/avulsas na thread da UI;
música atual do Nightbot com o player dele fechado; caminho com o player aberto não medido
ao vivo; fade do timer; `.lrc` ao lado do arquivo; geometria salva em monitor de outro DPI;
protótipos visuais do mini-player.

**Maturidade por área** (para receber recursos novos):

- **Madura**: saída de áudio (`Consumer`), controlador de fila, decodificador (com
  `guarded`), OBS, Nightbot (`SyncTask` única), persistência (`Settings`/SQLite), UI
  (kittest com auditoria de layout e acessibilidade). Recebem recursos sem mudança de
  arquitetura — e foi o que esta etapa fez.
- **Precisa de base antes**: decodificação (symphonia 0.5.5 aborta o processo com
  arquivo hostil — medido abaixo); identidade estável de dispositivo (cpal só dá o nome);
  listas virtualizadas sem modelo de seleção; biblioteca local (não há índice).
- **Não existe**: qualquer backend/servidor (pré-requisito do Listen Together), API local
  de escrita (pré-requisito de Stream Deck/Touch Portal).

---

## B. Arquitetura proposta para a 2.0

Princípio: **evoluir os componentes existentes** — nenhuma camada nova onde uma existente
serve, contratos do §3 preservados.

```
                 ┌──────────── UI (egui) ─────────────┐
 Action / DialogAction / palette / atalhos / bandeja / OsCmd
                 │                                    │
     PlayerCmd (+UndoQueue)                 AudioEngine (atômicos)
                 ▼                                    ▼
 Controlador (Ctl)                          Shared: duck, fade, balanço, mono,
  ├ save_undo / undo_queue (retrato 1 nível)        preserve_pitch, out_rate, queued_ms,
  ├ sleep_fade (fade 8 s do timer)                  sources (SourceInfo por faixa)
  ├ TechInfo por slot (origem, itag, LUFS)          │
  └ spawn_resolve: arquivo do PC → ReplayGain/R128  │
                 ▼                                   │
 Decodificador (ytm-decoder) ── mixagem > 2 canais ─▶│ Chunk{gain}
                 ▼                                   ▼
 Saída (Consumer, callback cpal): [WSOLA opcional] → Hermite → EQ → mono/balanço
   → volume × normalização × Modo Falar × fade do timer → limitador
   (+ fade-out de 8 ms do áudio cortado por seek/troca/Stop)
```

- **Áudio**: todos os ganhos novos são multiplicadores suavizados no callback, lidos por
  atômicos `Relaxed`, sem alocação nem trava; um estado único (o motor) para Modo Falar,
  consultado pela UI, bandeja, atalho global e paleta.
- **Controlador**: o "Desfazer" é um retrato da `Queue` + fontes de continuação, um nível,
  com prazo; pedidos do Song Request nunca entram no retrato.
- **Inspetor**: só lê estado real (`TechInfo` do controlador, `SourceInfo` do
  decodificador, taxa/nome do dispositivo da saída, fila de PCM medida).
- **OBS**: o overlay ganha parâmetros (`autohide`, `cores`) no próprio script; o JSON ganha
  `colors`. Nenhuma rota nova; o servidor continua só leitura.
- **Nightbot**: música atual por comando personalizado/anúncio passa pela `SyncTask` (a
  única que chama a API) — hoje só protótipo em testes.
- **Futuro (2.x)**: biblioteca local = tabela nova no `library.db` + varredura em
  `spawn_blocking`; API local de controle = servidor **separado** do OBS (porta própria,
  token, só `POST`); Listen Together = relay externo + clientes que tocam com a própria conta.

---

## C. Roadmap priorizado — matriz

Notas de 1 a 5. **Complexidade, risco, manutenção, infraestrutura e desempenho: 5 = pior.**

| # | Funcionalidade | Benef. | Compl. | Risco | Manut. | Infra | Desemp. | Dependências | Decisão |
|---|---|---|---|---|---|---|---|---|---|
| 1 | Fade sem estalo em seek/troca/Stop | 4 | 1 | 2 | 1 | 1 | 1 | — | **2.0 — feito** |
| 2 | Fade-out do timer (8 s) | 3 | 1 | 1 | 1 | 1 | 1 | — | **2.0 — feito** |
| 3 | Modo Falar (ducking) | 5 | 2 | 1 | 1 | 1 | 1 | atalhos, bandeja | **2.0 — feito** |
| 4 | Balanço L/R e mono | 3 | 1 | 1 | 1 | 1 | 1 | — | **2.0 — feito** |
| 5 | Mixagem estéreo de arquivos multicanal | 3 | 2 | 2 | 1 | 1 | 1 | — | **2.0 — feito** (bug achado) |
| 6 | ReplayGain/R128 de arquivos do PC | 4 | 2 | 1 | 1 | 1 | 1 | — | **2.0 — feito** |
| 7 | Velocidade com tom preservado (WSOLA) | 4 | 3 | 3 | 2 | 1 | 1 | — | **2.0 — feito, opcional** |
| 8 | Desfazer fila substituída | 5 | 2 | 2 | 2 | 1 | 1 | Song Request | **2.0 — feito** |
| 9 | Inspetor de áudio | 3 | 2 | 1 | 2 | 1 | 1 | — | **2.0 — feito** |
| 10 | Limpezas de armazenamento fora da UI | 3 | 1 | 1 | 1 | 1 | 1 | — | **2.0 — feito** |
| 11 | `.lrc` ao lado do arquivo do PC | 3 | 1 | 1 | 1 | 1 | 1 | — | **2.0 — feito** |
| 12 | Exportar listas (M3U8/CSV/TXT) | 4 | 2 | 1 | 1 | 1 | 1 | importação | **2.0 — feito** |
| 13 | Overlay do OBS: autohide e cores da capa | 4 | 2 | 1 | 1 | 1 | 1 | servidor do OBS | **2.0 — feito** |
| 14 | Migração para symphonia 0.6.1 + Opus em Rust | 4 | 4 | 3 | 2 ↓ | 1 | 1 ↑ | — | **2.0 — fase dedicada** (protótipo medido) |
| 15 | Música atual no Nightbot por comando/anúncio | 5 | 3 | 2 | 2 | 1 | 1 | reautorização (escopos) | **2.0** (protótipo pronto) |
| 16 | EQ/volume por dispositivo | 3 | 3 | 2 | 2 | 1 | 1 | ID estável do endpoint | 2.x |
| 17 | Seleção múltipla nas listas | 4 | 4 | 2 | 3 | 1 | 1 | listas virtualizadas | 2.x |
| 18 | Biblioteca local (pastas monitoradas, capas, LRC) | 4 | 5 | 3 | 4 | 1 | 2 | #14 recomendado antes | 2.x (projeto próprio) |
| 19 | Assistente de transferência de playlists | 4 | 3 | 2 | 2 | 1 | 1 | importação v1.7 | 2.x |
| 20 | Romanização local (Hangul, kana, cirílico) | 3 | 3 | 2 | 2 | 1 | 1 | — | 2.x |
| 21 | Tradução de letras | 3 | 4 | 4 | 3 | 3 | 1 | provedor/licença | protótipo só com chave do usuário |
| 22 | Estilos de letra / Tocando agora | 3 | 3 | 2 | 2 | 1 | 2 | #20/#21 | 2.x |
| 23 | Galeria e temas comunitários | 3 | 3 | 2 | 2 | 1 | 1 | `parse_theme` | 2.x |
| 24 | API local (Stream Deck/Touch Portal) | 4 | 3 | 4 | 2 | 1 | 1 | revisão de segurança | protótipo + revisão antes |
| 25 | Janela mínima dinâmica (telas pequenas) | 3 | 3 | 3 | 2 | 1 | 1 | layout_tests | 2.x |
| 26 | Listen Together / Jam | 3 | 5 | 5 | 5 | 5 | 2 | servidor hospedado | **estudo; fora da 2.0** |

---

## D. Funcionalidades implementadas (não commitadas)

Todas com testes; nenhuma dependência nova no app; comportamento antigo preservado (o
que é novo e muda o som é opcional ou só atua quando o usuário pede).

1. **Fade sem estalo em seek, troca manual e Stop** — `audio/output.rs:Consumer::start_declick`.
   O bloco cortado sai em ~8 ms (sem reescrever a posição do seek) e o áudio novo entra
   pela rampa de ~12 ms desde zero. Pior caso (+0,5 → −0,5) caiu de um degrau de 1,0 para
   passos < 0,005 por amostra. Seek com o player **pausado** descarta o bloco antigo em
   silêncio (senão a retomada tocaria ~8 ms do trecho anterior); com o tom preservado o
   WSOLA recomeça depois do fade-out (nada do trecho antigo sobra no buffer dele).
2. **Fade-out do timer de desligamento** — `audio/controller.rs:Ctl::sleep_fade`. Últimos
   8 s antes de pausar (horário ou fim da faixa, em tempo real mesmo a 2×); cancelar ou
   adiar volta o volume em 0,6 s; o próximo play nunca começa abafado (`Consumer::settle`).
3. **Modo Falar** — `AudioEngine::toggle_duck` (estado único). Tecla **T**, item do ⋮ da
   barra, 🎤 aceso ao lado do volume (clique desliga), bandeja, **atalho global**
   (`ctrl+alt+M`, configurável) e paleta. Volume do modo em Configurações › Áudio (5–50%,
   padrão 20%). Não altera o volume salvo; mexer no volume durante o modo ajusta a base.
4. **Balanço L/R e saída mono** — Configurações › Áudio › Canais (prévia ao vivo,
   "Cancelar" desfaz), paleta ("Saída mono", "Balanço no centro"). Rampa de 20 ms.
5. **Mixagem estéreo de arquivos com mais de 2 canais** — `audio/decoder.rs:downmix_matrix`.
   *Bug encontrado na investigação*: até a v1.8.1 um FLAC/WAV 5.1 tocava só FL/FR (o
   centro, onde fica a voz, sumia). Agora ITU (centro e surround a −3 dB, LFE fora),
   normalizado pela energia.
6. **ReplayGain/R128 de arquivos do PC** — `audio/replaygain.rs`. ID3 `TXXX`, Vorbis/FLAC,
   MP4 `----:com.apple.iTunes:`, Opus `R128_*` (+ *output gain* do `OpusHead`, que o
   symphonia descarta). Cada referência convertida para LUFS integrado (RG 2.0 = −18, R128
   = −23) e normalizada pela mesma regra do YouTube (−14, +4/−15 dB); o pico declarado
   limita o reforço. Sem tags = sem ajuste (como antes).
7. **Velocidade com o tom preservado** — `audio/stretch.rs` (WSOLA próprio) integrado ao
   `Consumer`, opção "Preservar o tom ao mudar a velocidade" (desligada por padrão).
8. **Desfazer fila substituída** — `Ctl::save_undo`/`undo_queue`, aviso "Fila de N músicas
   substituída — Desfazer" (20 s), **Ctrl+Z**, paleta. Restaura faixas, ordem/aleatório,
   repetir, origem, continuações e posição; pedidos do Song Request/pool nunca voltam.
9. **Inspetor de áudio** (Stats for Nerds) — `ui/inspector.rs`, tecla **I** ou paleta:
   origem, codec + itag + contêiner, taxa de bits, taxa/canais/bits do arquivo, saída
   (taxa + dispositivo aberto), reamostragem, velocidade, buffer em segundos, download,
   normalização (LUFS de onde → alvo, ganho), processamento, Modo Falar, fade do timer.
10. **Limpezas fora da thread da UI** — "Limpar cache de capas" e "Remover avulsas" em
    `spawn_blocking` (pendência v1.7.1 (c)).
11. **`.lrc` local** — `api/lyrics.rs:sidecar_lrc`: `musica.flac` → `musica.lrc`, prioridade
    sobre cache e LRCLIB, UTF-8/UTF-16/Latin-1, ≤ 512 KB, nunca escrito nem cacheado.
12. **Exportação de listas** — `ext/playlist_file.rs`: fila ("Exportar…" na aba A seguir)
    e menu ⋮ de álbum/playlist ("Exportar lista (M3U8, CSV, TXT)…"). CSV no formato do
    Exportify reimportável pelo próprio app; proteção contra fórmula de planilha.
13. **Overlay do OBS** — `&autohide=N` (some N s depois de pausar, volta com fade) e
    `&cores=capa` (fundo/destaque da capa com contraste garantido calculado no app).

Menores: item "Modo Falar" na bandeja; paleta com Desfazer, Modo Falar, Inspetor,
Canais e tom preservado; textos e nomes acessíveis em pt-BR.

---

## E. Protótipos (explorados; ainda não são produto)

### E.1 symphonia 0.6.1 + Opus 100% Rust (`protos/symphonia06`)

Crate isolado (workspace próprio, build em `target/protos`), que decodifica os mesmos
arquivos com o **0.5.5 do app (+ libopus)** e com o **0.6.1 (+ `symphonia-opus` 0.1.3)**.

| Medida (arquivos reais de 19 s) | 0.5.5 | 0.6.1 |
|---|---|---|
| AAC-LC/M4A (itag 140) | 13,4 ms | 12,4 ms, **saída idêntica bit a bit** |
| Opus/WebM (itag 251) | 79,0 ms (libopus) | **28,2 ms** (Rust), SNR 135 dB vs libopus |
| Fuzzing WebM (1500 mutações) | 10 pânicos | **0** |
| Fuzzing M4A (1500 mutações) | 5 pânicos + **123 abortos** | **0** |

"Aborto" = processo derrubado (alocação > 256 MB recusada pelo teto do protótipo ou
estouro). No app não há teto: o mesmo arquivo derrubaria o ytmusic-rs inteiro (o
`guarded` da v1.7.1 só pega pânico). `cargo audit` não acusa o 0.5.5 — o risco é medido.

**Decisão**: migrar na 2.0 numa fase própria. Ganhos: segurança (arquivos do PC e
`.m4a` exportados), Opus sem cmake/libopus (build mais simples), Opus ~2,8× mais rápido.
Custos/atenções: API nova (`probe()`, `next_packet() -> Option`, `make_audio_decoder`,
`copy_to_vec_interleaved`), o 0.6 não tem `enable_gapless` (entregou os 312 quadros de
pre-skip do Opus — tratar na migração para o gapless não regredir), `symphonia-opus` é um
crate de terceiro jovem (empacota o PR #398 do upstream) — manter o adaptador libopus
0.3 como plano B até o Opus oficial, e rodar `live_pipeline`/`live_controller` completos.

### E.2 Preservação de tom (WSOLA) — virou opção do produto

Comparação objetiva (`audio/stretch.rs` e `output.rs`, testes `v20_wsola_*` e
`v20_consumer_preserves_pitch_only_when_enabled`):

| Velocidade | Método atual (passo) | WSOLA |
|---|---|---|
| 0,75× | 330 Hz | 440 Hz (±1%) |
| 1,5× | 660 Hz | 440 Hz (±1%) |
| 2,0× | 880 Hz | 440 Hz (±1%) |
| Custo (release) | ~0 | **0,43–0,45% de um núcleo** |

Limite conhecido: em música polifônica há leve "eco" de transientes (próprio do WSOLA).
Signalsmith Stretch soaria melhor em música, mas traz C++ — avaliar só se usuários pedirem
qualidade musical em velocidade ≠ 1×.

### E.3 Música atual no Nightbot sem o player dele (`nightbot/now_command.rs`, só testes)

- Pesquisa (api-docs.nightbot.tv, 03/12/2026): `PUT /1/commands/:id` (escopo `commands`,
  atualização parcial, `message` ≤ 400) e `POST /1/channel/send` (escopo `channel_send`,
  **1 pedido / 5 s**, ≤ 400 caracteres). Nenhuma rota privada.
- Protótipo: `render` (modelo com `{titulo}`, `{artista}`, `{pedido}`, `{link}`),
  `neutralize`, `validate_template`, `Throttle` (só a última de várias trocas, nada
  repetido) e `NightbotApi::{find_command, update_command, channel_send}` contra o mock
  (comando achado pelo nome, reescrito, outros intactos, 429 no 2º envio em < 5 s).
- **Achado de segurança**: comandos do Nightbot interpretam `$(…)` — um título como
  `$(urlfetch https://…)` faria o Nightbot buscar uma URL. `neutralize` troca `$(` por
  `$ (`; mensagem nunca começa com `/ . !`.
- Para virar produto: reautorizar (o app pede só os 3 escopos de song request hoje),
  tela de configuração (nome do comando, modelo, anúncio opcional, "Testar"), e ligar a
  `Throttle` na `SyncTask` (única tarefa que chama a API; refresh de uso único).

### E.4 Estudos sem código

- **Listen Together / Jam**: cada participante toca com a própria conta (só metadados
  trafegam; nunca áudio). Arquitetura recomendada: *relay* autoritativo por sala via
  WebSocket TLS (Cloudflare Workers + Durable Objects ~US$ 5/mês com folga, ou VM pequena
  ~US$ 2–5/mês); P2P/WebRTC ainda exigiria sinalização e TURN. Sincronia: anfitrião como
  relógio; mensagens `{seq, videoId, pos_ms, server_ts, playing, speed}`; offset de relógio
  por ping (RTT/2, mediana); erro < 150 ms ignorado, até 1 s corrigido com velocidade
  ±2% (com o WSOLA o tom não muda), acima disso seek. Segurança: código de convite de
  ≥ 40 bits, expiração (12 h), token de anfitrião, revogação, limite de taxa, sem arquivos
  do PC. **Fica fora da 2.0** até alguém decidir quem hospeda e paga.
- **Stream Deck / Touch Portal**: o Touch Portal tem ações HTTP nativas com cabeçalho
  `Authorization` — uma API local resolve sem plugin. O Stream Deck não manda cabeçalho na
  ação "Website" (só abre o navegador): exige plugin (SDK Node.js) ou um plugin
  comunitário de requisições. Desenho: servidor **separado** do OBS, desligado por padrão,
  `127.0.0.1`, porta própria, `POST /v1/acoes/<nome>` sem corpo, `Authorization: Bearer`
  (token de 32 bytes em DPAPI, rotação/revogação), recusa pedido com `Origin` (CSRF de
  páginas do navegador), `Host` exato, sem CORS, limite de taxa, ações liberadas uma a uma,
  logs sem token. Precisa de revisão de segurança antes de implementar.
- **Tradução e romanização**: LRCLIB e as letras do YouTube não trazem tradução; Musixmatch
  exige plano comercial e restringe cache/exibição; APIs não oficiais (NetEase/QQ) seriam
  scraping — descartadas. Plano: romanização **local** (Hangul → Revised Romanization por
  decomposição de sílabas; kana → Hepburn; cirílico/grego por tabela; kanji/hanzi exigem
  dicionário → "indisponível"); tradução por `.lrc` do usuário (`musica.pt-BR.lrc`) e,
  opcionalmente, serviço com **chave do próprio usuário** (envia a letra a terceiros:
  opt-in explícito). Os modos de exibição compartilham a mesma linha ativa (`Lyrics`).
- **Transferência do Spotify**: desde fev/2026 o Development Mode exige Premium do
  desenvolvedor, 5 usuários por Client ID e devolve itens só das playlists do próprio
  usuário — inviável como integração distribuída. Caminho sustentável: arquivos (CSV do
  Exportify, exportação de dados da conta, TXT, M3U) + o assistente de correspondência.
- **Temas**: o formato JSON atual já tem limites (50 arquivos, 64 KB, sem link); a galeria
  precisa de `"versao": 2`, chaves desconhecidas recusadas, checagem de contraste (texto
  ≥ 4,5:1) e prévia por amostras — sem catálogo remoto na 2.0.

---

## F. Segurança

| Superfície nova | Risco | Decisão |
|---|---|---|
| Arquivos do PC (tags ReplayGain, multicanal) | symphonia 0.5.5 aborta com arquivo hostil | leitura passa por `guarded`; **migração para o 0.6** (0 abortos no fuzzing) |
| `.lrc` local | arquivo gigante/binário | só leitura, ≤ 512 KB, ≤ 5000 linhas, sem controles, nunca vai ao SQLite |
| Exportação CSV/M3U8/TXT | fórmula de planilha; vazamento de caminho | `'` antes de `= + - @`; caminho só no M3U8; `fsx::write_atomic` (não segue link) |
| Inspetor de áudio | URL assinada, caminho | itag/kbps extraídos e a URL descartada; nenhum caminho exibido |
| Overlay do OBS | nova rota/escrita | nenhuma rota nova; `colors` = 4 cores `#rrggbb` validadas também no script; CSP por hash mantida |
| Nightbot (protótipo) | `$(…)` no comando, comandos de chat, spam, escopos | `neutralize`, sem `/ . !`, `Throttle` + limite documentado, reautorização explícita |
| Atalho global novo | conflito | desligado por padrão (como os demais), combinação validada |
| API local de controle (futuro) | página do navegador controlar o app | só com token + recusa de `Origin` + `Host` exato; desligada por padrão; revisão antes |
| Listen Together (futuro) | dados do usuário, abuso | só metadados, convites que expiram, revogação; fora da 2.0 |

Atualizador, TLS/allowlists, DPAPI/ACL, subprocessos: **inalterados**. `cargo audit`:
689 crates, 0 vulnerabilidades, os mesmos 7 avisos (nenhuma dependência nova no app).

**Causa-raiz encontrada e corrigida durante o trabalho**: dois `self.player.view()` no
mesmo literal travam a thread da UI (o `Mutex` não é reentrante) — registrado no mapa §7.

---

## G. Desempenho

| Medida | v1.8.1 | v2.0 (dev) |
|---|---|---|
| Exe (release) | 25.337.344 bytes | 25.714.688 bytes (+377 KB, +1,5%) |
| Callback de saída (`live_consumer_cost`, release, 48 kHz) | — | 0,190% de um núcleo com tudo desligado, 0,189% com balanço + mono + Modo Falar + fade ligados (diferença no ruído), 0,580% com WSOLA a 1,5× |
| Suíte offline | 462 testes | 496 testes em ~21 s |
| Soak A/B (`--soak 3`, release, mesmos `bin\`, dados isolados) | ver tabela abaixo | ver tabela abaixo |

Soak A/B: os dois executáveis em release, `--soak 3`, com os mesmos `bin\yt-dlp.exe` e
`deno.exe` e pastas de dados isoladas; os dois terminaram com código 0, todas as
evidências `true`, 9/9 fontes e 80/80 texturas.

| Ciclo 1 / 2 / 3 | v1.8.1 | v2.0 (dev) |
|---|---|---|
| Working set (MB) | 56,4 / 56,6 / 59,6 | 55,8 / 57,1 / 59,4 |
| Privado (MB) | 118,0 / 115,3 / 121,4 | 117,5 / 121,8 / 125,8 |
| Heap Rust (MB) | 7,6 / 7,5 / 7,6 | 7,7 / 7,6 / 7,6 |
| Heap do processo alocado (MB) | 14,3 | 14,3–14,4 |
| Working set na bandeja (MB) | 25,1 / 23,1 / 23,6 | 25,6 / 23,3 / 23,0 |
| Frames na bandeja | 4 / 1 / 1 | 4 / 1 / 1 |
| CPU na bandeja | 3,54 / 0,42 / 0,31% | 4,69 / 1,77 / 0,83% |
| Handles | 690–700 | 687–712 |
| Variação ciclo 2→3 | WS +2,98, privado +6,08, heap Rust +0,05 MB | WS +2,37, privado +4,05, heap Rust +0,03 MB |

Leitura: memória equivalente (a 2.0 cresce menos entre os ciclos 2 e 3, dentro do
ruído de uma execução). A CPU na bandeja oscila entre execuções — os frames desenhados são
os mesmos (4/1/1) e o custo do callback medido à parte é idêntico com os recursos novos
desligados —, então é ruído do agendador, não regressão; vale repetir o A/B na máquina de
release antes de publicar. O ciclo 3 da 2.0 registrou 3 pedidos na fila contra 4 da
v1.8.1 (tempo do pool simulado, não comportamento novo).

---

## H. Testes

- `cargo test`: **496 ok**, 0 falhas, 60 ignorados (58 de antes + `live_wsola_cost` e
  `live_consumer_cost`).
- `cargo clippy --all-targets -- -D warnings`: limpo. `cargo check --no-default-features`: ok.
- Novos (`cargo test v20_` e `nightbot_v20_`, 34 testes):
  - áudio: corte sem estalo (tocando, pausado e com o tom preservado), balanço/mono com rampa, Modo Falar/fade com `settle`,
    tom preservado no `Consumer` real, WSOLA (tom, duração, energia), mixagem 5.1 com WAV
    sintético pelo decodificador real, ReplayGain (parsers, referências, prioridade, pico,
    `OpusHead`);
  - controlador: desfazer (pedidos fora, sem `Finished`, prazo, fila trivial), fade do timer
    (janela, cancelar, adiar), `stream_facts`;
  - UI com o app inteiro (kittest): aviso + botão + Ctrl+Z, Modo Falar (T, 🎤, %),
    inspetor (I), Canais (prévia/Cancelar/paleta), limpeza fora da UI, auditoria de layout
    em 900×560 e 1280×720;
  - exportação (M3U8, CSV reimportado pelo importador, nomes), `.lrc` (codificações,
    limite), overlay (cores com contraste em 4 capas + capa cinza), Nightbot (mensagem
    hostil, modelo, `Throttle`, mock com comando/429), menu da bandeja, `settings_roundtrip`.
- Medições fora da suíte: `live_wsola_cost` e `live_consumer_cost` (release), `--soak 3` A/B
  contra a v1.8.1, protótipo do symphonia (comparação + fuzzing de 6000 decodificações).
- **Não verificado nesta etapa**: os `live_*` com rede/dispositivo (`live_controller`,
  `live_engine_*`), escuta humana do fade/WSOLA no dispositivo real, `--shots`, conta real
  do Nightbot (o protótipo não chama o servidor real).

---

## I. Pendências

**Para fechar a 2.0**
1. Migração para symphonia 0.6.1 + `symphonia-opus` (com o adaptador libopus 0.3 como
   plano B), gapless do Opus sem regressão, `live_pipeline`/`live_controller` completos.
2. Comando `!musica` + anúncio opcional do Nightbot ligados à `SyncTask`, com
   reautorização e tela de configuração; medir no servidor real com autorização.
3. Validação manual: ouvir fade de seek, Modo Falar, fade do timer e WSOLA em fone e
   alto-falante; `--shots` com os elementos novos (🎤, aviso de Desfazer, inspetor).
4. Atualizar `README.md`/`CLAUDE.md` e §9 com as medições da release; release pela skill.

**2.x**
- EQ/volume por dispositivo (ID do endpoint via `IMMDevice`), seleção múltipla, biblioteca
  local (pastas monitoradas, índice SQLite, capas embutidas), assistente de transferência,
  romanização local + `.lrc` de tradução, estilos de letra, galeria de temas, janela
  mínima dinâmica, API local de controle (depois da revisão de segurança).

**Estudo / decisão do dono do projeto**
- Listen Together: quem hospeda o relay e o custo.
- Tradução online: aceitar um serviço com chave do usuário (envio da letra a terceiros).
