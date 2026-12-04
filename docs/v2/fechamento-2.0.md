# ytmusic-rs 2.0 — fechamento técnico

Etapa de 04/12/2026, depois da primeira etapa documentada em
[`relatorio-2.0.md`](relatorio-2.0.md). Nada foi commitado, enviado ou publicado; a
versão no `Cargo.toml` continua **1.8.1** (a 2.0 só muda na release).

Prioridades desta etapa: (1) tom preservado por padrão, (2) symphonia 0.6.1, (3)
música atual no chat do Nightbot, (4) README, (5) validações de áudio, interface e
desempenho, (6) documentação.

---

## A. Preservação do tom (WSOLA)

**Padrão alterado de verdade** — `Settings::default()` (`preserve_pitch: true`),
`Shared::new()` do motor e `Consumer::new()` da saída nascem ligados; o controlador
aplica a preferência no `build` e a cada `PlayerCmd::Settings`.

**Compatibilidade** — a chave `preserve_pitch` só existe no banco depois de salva:
banco novo e banco da v1.8.1 (sem a chave) = **ligado**; quem desligou (`0`) continua
desligado ao salvar outras preferências e ao reabrir; religar grava `1`. Não há
migração destrutiva. Teste: `v20_preserve_pitch_defaults_on_but_keeps_the_users_choice`.
A dica nas Configurações explica os dois modos ("Ligado (padrão)… Desligado: a
velocidade muda o tom junto… Em 1× os dois modos soam iguais e nada é processado").

**1,0× sem custo** — o `Consumer` nem chama o WSOLA em 1×: a saída é **idêntica bit
a bit** à da opção desligada (`v20_preserved_pitch_is_default_and_free_at_1x`). CPU do
callback em release: 0,190% de um núcleo desligado × **0,194%** ligado em 1× (ruído).

**Problemas encontrados e corrigidos ao tornar o padrão**
1. **Transição 1× ↔ outra velocidade**: o WSOLA recomeçava do zero — fade-in de meia
   janela (20 ms) e os 10 ms iniciais descartados ao sair de 1×; ~50 ms perdidos ao
   voltar. Agora `Wsola::reset` recomeça com uma janela "virtual" já sobreposta
   (saída = entrada desde o 1º frame) e `leave`/`drain` devolvem o resto da janela e a
   entrada guardada. Testes: `v20_wsola_restart_and_leave_are_continuous`,
   `v20_speed_changes_with_preserved_pitch_are_seamless` (1×→1,5×→1×→0,75×→1×→2×→1,25×
   no meio de janelas: nenhum degrau acima de 1,5× o passo natural do seno, envelope ≥ 0,45).
2. **Antifase** (L = −R): a correlação usava L+R, que zera — fidelidade 0 e −2,7 dB.
   Agora correlaciona os dois canais (fidelidade 1,000, 0 dB).
3. **Fim da fila**: os ~50 ms guardados no processador nunca saíam. Agora `finish` +
   `pull_finishing` completam com silêncio na velocidade certa
   (`v20_end_of_queue_flushes_the_stretched_tail`).
4. **Posição informada** ~50 ms **à frente** do que se ouvia (a 2×): agora desconta o
   `lookahead` e fica no máximo ~1 janela atrás (a entrada vem em rajadas).

**Qualidade** (`cargo test --release live_wsola_quality -- --ignored --nocapture`;
fidelidade = fração da energia a ±23 Hz das notas originais em quadros de 85 ms):

| Conteúdo | 0,5× | 0,75× | 1,25× | 1,5× | 1,75× | 2× | Modo tradicional |
|---|---|---|---|---|---|---|---|
| Voz (f0 140 Hz) | 0 cents | 0 | 0 | 0 | 0 | 0 | −1200 a +1200 cents |
| Acorde / mono / agudos 8–12 kHz / estéreo L≠R / antifase | 1,000 | 1,000 | 1,000 | 1,000 | 1,000 | 1,000 | tom muda |
| Graves 41–82 Hz | 0,997 | 0,997 | 0,997 | 0,997 | 0,994 | 0,990 | tom muda |
| Energia (todos) | ±0,1 dB (percussão −0,35) | ±0,3 | −1,3 (percussão) | +0,7 (graves) | ±0,6 | ±0,3 | — |
| Ataques de percussão (16 no original) | **20** (duplicados) | 16 | 16 | 16 | 15 | 15 | 16 |

Duração ÷ velocidade dentro de ±2% em tudo. **Limitação**: a 0,5× cerca de 25% dos
ataques de percussão aparecem duplicados (o "eco" típico do método em música; voz
não sofre). A interface avisa ("em música com muitos ataques pode surgir um leve eco").

**CPU** (release): callback completo 0,624% (0,5×) a 0,679% (2×) de um núcleo com o
tom preservado; 0,206% no modo tradicional a 1,5×. WSOLA isolado: 0,51–0,54% (eram
0,43–0,45%: a correlação nos dois canais dobrou a busca). Dentro do que a etapa
aceitou: o custo não justifica desligar por padrão.

**Testes de regressão** (além dos citados): seek com o tom preservado
(`v20_seek_with_preserved_pitch_drops_the_old_buffer`), troca gapless, pausa,
retomada e Stop (`v20_preserved_pitch_survives_track_change_pause_resume_and_stop`),
posição (`v20_consumer_preserves_pitch_only_when_enabled`), qualidade em 8 conteúdos
× 7 velocidades (`v20_wsola_quality_holds_across_speeds_and_content`). O teste da
v1.6 (consumo por velocidade) foi fixado no modo tradicional, que é o que ele descreve.

---

## B. Symphonia 0.6.1

**Versões**: `symphonia` **0.6.1** (aac, isomp4, mkv, ogg, vorbis, mp3, flac, wav,
pcm) + `symphonia-adapter-libopus` **0.3.0** (libopus de referência, CMake como
antes). O `symphonia-opus` 0.1.3 (100% Rust) foi avaliado e **não adotado**: um único
mantenedor, versão 0.1, e — o decisivo — **não corta o pre-skip no WebM** (espera
`trim_start` do contêiner, que o leitor MKV do 0.6 não preenche): 312 quadros
(~6,5 ms) de lixo do codificador no início de toda faixa Opus, quebrando o gapless.
Fica documentado como opção futura (eliminaria o CMake) se o app passar a cortar o
pre-skip ele mesmo.

**Mudanças no app** — `decoder.rs` (sondagem `probe`, `audio_track`,
`make_audio_decoder`, pacote `Ok(None)` no fim, timestamps `i64` que podem ser
negativos, `copy_to_vec_interleaved` num buffer reaproveitado, `Channels`/`Position`
na mixagem 5.1, gapless pelo decodificador), `local.rs` (etiquetas pela linha do tempo
única de metadados; leitor próprio do `LIST/INFO` do WAV), `replaygain.rs`
(`StandardTag` com valor), `offline/tags.rs` (remux WebM → Ogg Opus pela API nova).

**Diferenças de comportamento encontradas**
- O leitor **WAV do 0.6.1 descarta as etiquetas `LIST/INFO`** (monta o leitor com os
  metadados externos, `symphonia-format-riff` 0.6.1, `wave/mod.rs`): contornado com
  `local::riff_info` (≤ 256 blocos, ≤ 64 KB, UTF-8 ou Latin-1).
- O leitor **MKV exige `MuxingApp`/`WritingApp`** (obrigatórios no Matroska): os WebM
  do YouTube têm (conferido); o WebM sintético dos testes ganhou os dois.
- **Arquivo truncado** chega como `IoError(UnexpectedEof)` no meio: tratado como fim
  do áudio (`v20_truncated_wav_plays_what_it_has`).
- O mesmo WebM corrompido que fazia o 0.5.5 entrar em pânico agora é recusado com erro
  limpo (`v171_malformed_webm_does_not_kill_the_decoder_thread`, ajustado).

**Compatibilidade e gapless** (`protos/symphonia06`, `compare`): AAC/M4A, Opus/WebM e
WAV truncado da 0.6.1 + libopus 0.3 saem **idênticos bit a bit** aos da v1.8 (mesmo
número de quadros, desvio 0) — o pre-skip é cortado igual. Ao vivo, com streams e
arquivos reais: `live_quality_decode`, `live_resolve_decode_seek` (abre em 11–13 ms,
seek a 120 s em 0,5–1,9 ms), `live_pipeline_all_qualities` (3 faixas × 3 qualidades ×
anônimo/logado, inclusive itag 774: 18/18), `live_offline_formats` (AAC e Opus
offline), `live_offline_v17_parallel_export_convert`, `live_engine_crossfade` (AAC
44,1 kHz → Opus 48 kHz), `live_engine_play_seek_pause_gapless`, `live_controller_*`
(gapless com 0 ms fora de Playing, `Finished` antes do `TrackChanged`, plano B AAC em
3,9 s, timers) e `live_qa_*` (10× Próxima, 31 seeks seguidos). MP3, FLAC e
Ogg/Vorbis: cobertos pelos testes com arquivos gerados (WAV, WAV 5.1, FLAC/Ogg do
remux) e pelos decodificadores do próprio symphonia; **não houve arquivo real MP3/FLAC/
Vorbis nesta máquina** para a comparação bit a bit (ver H).

**Fuzzing** (1500 mutações determinísticas por semente, cada lote num processo filho,
alocador com teto de 256 MB por alocação / 1 GB no total; harness corrigido para tratar
truncamento como fim, como o app):

| Semente | 0.5.5 + libopus 0.2.9 | 0.6.1 + libopus 0.3.0 | 0.6.1 + symphonia-opus |
|---|---|---|---|
| M4A (19 s) | 514 ok · 858 erro · **5 pânicos · 123 abortos** | 1026 ok · 474 erro · 0 · 0 | igual ao 0.6.1 |
| WebM/Opus | 1038 ok · 452 erro · **10 pânicos** · 0 | 984 ok · 516 erro · 0 · 0 | 985 · 515 · 0 · 0 |
| WAV | 1488 ok · 12 erro · 0 · 0 | igual | igual |

Os 123 abortos do 0.5.5 foram **todos de memória**: o arquivo hostil pedia uma alocação
acima do teto do harness. No app (sem teto) isso vira uma alocação de centenas de MB a
GB ou o encerramento do processo. **Não é prova de segurança**: mutação simples, três
sementes; o `decoder::guarded` continua envolvendo toda chamada ao symphonia.

**Desempenho** (melhor de 3, 19 s de áudio): AAC 13,1 → 12,3 ms; Opus (libopus nos
dois) 78,8 → 78,1 ms; 0.6.1 + symphonia-opus 27,8 ms. Latência clique→som a frio
2,5 s (histórico 2,5–2,8 s). Memória e CPU de longa duração: soak (F).

---

## C. Nightbot — música atual no chat

**Implementado** (`nightbot/now_command.rs` + `SyncTask`; Configurações ›
Integrações › Música atual no chat):
- **Comando personalizado** (`!musica` por padrão, nome e mensagem configuráveis com
  `{titulo}` `{artista}` `{album}` `{pedido}` `{link}`): criado na 1ª música se o
  nome estiver livre; depois só o `message` é reescrito (`PUT`), no máximo a cada 3 s
  e sempre com a faixa mais nova; parar escreve "Nada tocando no momento.".
- **Nunca altera comando de terceiros**: nome já existente sem ser do app = aviso
  "Já existe um comando…", nada é tocado até o usuário clicar em **Usar este
  comando**. Nunca cria duplicado. O id do comando do app fica nas preferências.
- **Anúncio no chat** (separado, opcional): uma mensagem por música que toca ≥ 10 s,
  intervalo mínimo configurável (10 s–15 min, padrão 60 s; nunca < 5 s), trocas
  rápidas = só a última, um 429 = uma nova tentativa, falha = não repete.
- **Segurança do texto**: `$(…)` neutralizado em tudo que vem da faixa (inclusive
  aninhado), controles e quebras fora, nunca começa com `/ . !`, ≤ 400 caracteres;
  o modelo do usuário recusa `$(`, marcadores desconhecidos e prefixos de comando;
  configuração inválida impede salvar.
- **Indicador** por recurso: Aguardando / Sincronizado (texto e há quanto tempo) /
  Conflito / Falta permissão / Falhou. **Testar** (só leituras).

**Escopos** (conferidos de novo na documentação oficial em 04/12/2026): `commands`
("View, add, edit, and remove channel custom commands") e `channel_send` ("Ability to
send messages to the channel as Nightbot"; `POST /1/channel/send` limitado a 1 pedido
a cada 5 s). Pedidos **só** com o recurso ligado e por reconexão explícita.

**Reautorização**: o botão **Reconectar autorizando** reaproveita Client ID/Secret/
Redirect do `nightbot.dat` (DPAPI) e abre a autorização oficial no navegador pedindo
`song_requests song_requests_queue song_requests_playlist` + `commands` e/ou
`channel_send`. A tela explica por que, o que cada permissão permite, como desligar
(desmarcar) e como revogar (Desconectar ou remover o app nas conexões do Nightbot).
Nenhuma credencial nova é guardada. Um 403 nesses endpoints vira "falta a permissão"
(`NbError::Scope`) — **sem** renovar o token nem derrubar o Song Request (antes da
correção, o 403 seria tratado como token recusado e marcaria a conexão como quebrada).

**Testes com o mock** (`cargo test nightbot_v20`, 10 de integração + unitários):
primeira música (cria), próxima, pulada e consecutivas (só a última), parada,
comando de terceiros intocado e "Usar este comando", escopo ausente (sem nenhuma
chamada) e 403 (sem renovar), token expirado (401 → renova e grava), 5xx (espera 5 s),
429 (Retry-After), 404 (comando apagado → recria uma vez), **resposta atrasada**
(o `PUT` de A demora e B chega no meio: termina com B), desligar (para) e desconectar,
limite de 400, anúncio (firma, intervalo, só a última, 429 uma vez), "Testar" só lê,
API (403 → `Scope`, id inválido nunca vira caminho, `coolDown`/`userLevel`).

**Teste na conta real** (04/12/2026, com sua autorização;
`live_nightbot_v20_now_command`, 34 s, ok): o token tinha só as 3 permissões do Song
Request; a reautorização pelo mesmo fluxo do **Reconectar autorizando** (você aprovou
no navegador) concedeu `commands` e `channel_send`. Com a `SyncTask` e a API reais e
um comando de teste próprio (`!ytmteste7666`; seus 9 comandos não foram tocados e não
existe `!musica` no canal), conferido no servidor a cada passo:
- criado na 1ª música (2,8 s); a mensagem gravada é exatamente a enviada, com
  acentos e japonês intactos e o `$(` neutralizado;
- uma 2ª tarefa sem o id (como quem não criou o comando) acusou **conflito** na lista
  real e não escreveu nada;
- pulos rápidos: o servidor terminou com a última (a pulada nem foi enviada);
- **400 caracteres com acentos (502 bytes) aceitos**: o limite do Nightbot conta
  caracteres, como o app;
- **Testar** só leu e disse "ok, atualizado pelo app"; parado = "Nada tocando no
  momento."; desligado não escreveu mais;
- **um anúncio** foi aceito pelo Nightbot (200) — se apareceu no chat a API não
  informa: confira no chat do canal;
- o comando de teste foi **apagado** no fim (conferido). As faixas do teste não
  tinham pedido e o Song Request ficou inativo: a fila de pedidos não foi lida.

**Limitações**: ao fechar o app o comando fica com a última música; não foi medido o
que o servidor faz com um `POST` de nome repetido (o app nunca faz: confere a lista
antes) nem os limites de taxa dos comandos (nenhum 429 em ~12 chamadas). O token
salvo agora tem `commands` e `channel_send` (o app só os usa com os recursos ligados);
para voltar às 3 permissões, Desconectar e Conectar de novo sem os recursos ligados. O
token anterior não foi revogado, só deixou de ser guardado (o app também não revoga na
reautorização: revogar poderia derrubar a concessão nova — não medido).

---

## D. README

Reescrito do zero, em pt-BR: título e descrição curta, selos (versão estável vinda das
Releases, plataforma, Rust, licença), estado do projeto, sumário, **Destaques**,
**Capturas** (galeria 2 × 3), **Recursos** em 5 categorias (reprodução, experiência,
biblioteca, Windows, streaming), **Instalação** em 7 passos (com/sem login,
ferramentas auxiliares, Nightbot, OBS, atualizações, modo portátil), Atalhos (com T,
I, Ctrl+Z e Ctrl+Alt+M), Configurações, **Integrações para streamers** (Song Request
separado da nova música atual no chat, OBS com `&autohide`/`&cores=capa`, VOD,
Discord), **Privacidade e segurança** (o que fica no PC e o que vai para cada serviço,
sem dizer que nada sai), Solução de problemas (novas linhas), **Arquitetura e
tecnologia** (tabela curta) e Compilar (requisitos e comandos reais).

Corrigido: "~100 MB de RAM" virou a medição real com a ressalva; o `!currentsong`
agora aponta a solução; "o tom acompanha a velocidade" saiu; os novos recursos da 2.0
entraram; protótipos (Listen Together, tradução, galeria, symphonia-opus) **não**
aparecem como recurso.

**Capturas**: o README referencia 7 imagens em `docs/img/` que **ainda não existem**:
as capturas desta madrugada saíram pretas (monitor em repouso — ver H). Gere com
`powershell -ExecutionPolicy Bypass -File scripts\readme-images.ps1` com a tela ligada;
o script recusa captura preta e mostra de onde veio cada imagem.

---

## E. Testes e builds

- `cargo test`: **516 ok, 0 falhas, 63 ignorados** (eram 496 / 60 no início desta
  etapa). Novos, líquidos: 20 — tom preservado e WSOLA 7, symphonia 1, Nightbot 9
  (10 de integração com o mock no lugar do teste do protótipo; os 3 unitários foram
  reescritos), UI 2, `--shots` 1 — e 3 ignorados (`live_wsola_quality`,
  `live_v20_listening_samples`, `live_nightbot_v20_now_command`).
- `cargo clippy --all-targets -- -D warnings`: limpo.
- Release padrão: ok (25.822.720 bytes). Release `--no-default-features`: ok
  (25.518.080 bytes). `cargo audit`: 691 crates, **0 vulnerabilidades**, os mesmos 7
  avisos transitivos de antes.
- Ao vivo (rede, yt-dlp e motor reais, volume 0): os 15 listados em B — todos ok.
- Falhas no caminho, todas resolvidas: fixture WebM sem `MuxingApp`; mensagem do
  pânico contido no teste antigo; limiar estrito no seek pausado; contagem do menu da
  bandeja; corrida do teste de limpeza de capas sob carga (capa real baixada pela tela
  inicial); ritmo do teste de recuperação 5xx/429.

---

## F. Desempenho — comparação com a v1.8.1

`--soak 3` em release, um depois do outro, sozinhos na máquina: o pacote oficial da
**v1.8.1** (`dist\`) × o release desta etapa, com o **mesmo `bin\`** (yt-dlp/deno) e
pastas de dados isoladas. Os dois terminaram com código 0, todas as evidências
`true` (tocou, fila 50, chips, letra sincronizada, downloads, Song Request, Tocando
agora, paleta, visualizador), 9/9 tamanhos de fonte e 80/80 texturas; ~5 min 15 s cada.

| Ciclo 1 / 2 / 3 | v1.8.1 | 2.0 (fechamento) |
|---|---|---|
| Working set (MB) | 52,9 / 53,7 / 56,8 | 53,5 / 54,3 / 56,7 |
| Privado (MB) | 110,4 / 113,9 / 116,5 | 113,7 / 114,8 / 116,0 |
| Heap Rust (MB) | 7,7 / 7,6 / 7,7 | 7,7 / 7,7 / 7,7 |
| Heap do processo (MB) | 14,3–14,4 | 14,4 |
| Working set na bandeja (MB) | 20,9 / 19,7 / 19,7 | 20,8 / 19,8 / 20,1 |
| Frames desenhados na bandeja | 5 / 3 / 3 | 5 / 3 / 3 |
| CPU na bandeja | 0,10 / 0,42 / 0,21% | 0,31 / 0,10 / 2,71% |
| Handles | 684–692 | 679–709 |
| Variação ciclo 2 → 3 | WS +3,12, privado +2,64, heap Rust +0,05 MB | WS +2,42, privado +1,29, heap Rust +0,03 MB |

Leitura: memória equivalente (a 2.0 cresce um pouco menos entre os ciclos 2 e 3, dentro
do ruído de uma execução). A CPU na bandeja oscila entre ciclos nas duas versões (0,10% a
2,71% na mesma build) com os mesmos frames desenhados; o callback de áudio medido à parte
custa o mesmo com os recursos novos em 1× (0,190 × 0,194%) — não há evidência de
regressão. Os números absolutos desta madrugada são ~3 MB menores que os da primeira
etapa (03/12) **para as duas versões**, provavelmente pela tela em repouso; por isso só a
comparação lado a lado vale. Executável: 25.822.720 bytes (v1.8.1: 25.337.344; +485 KB,
+1,9%).

Outras medições desta etapa: decodificação (B), CPU do WSOLA e do callback (A),
latência clique→som a frio 2,5 s e plano B em 3,9 s (iguais ao histórico).

---

## G. Arquivos modificados nesta etapa (principais)

| Arquivo | Motivo |
|---|---|
| `Cargo.toml`, `Cargo.lock` | symphonia 0.6.1, adaptador libopus 0.3.0 |
| `src/audio/stretch.rs` | recomeço/saída contínuos, fim da fila, `lookahead`, correlação estéreo, investigação de qualidade |
| `src/audio/output.rs` | tom preservado por padrão, transições, posição, amostras de audição, testes |
| `src/audio/engine.rs` | padrão do motor; teste ao vivo em volume 0 |
| `src/audio/decoder.rs` | porte para o 0.6 (sondagem, trilha, pacotes, mixagem), testes |
| `src/audio/local.rs`, `src/audio/replaygain.rs`, `src/offline/tags.rs` | API de metadados/leitor do 0.6; `riff_info` |
| `src/models/mod.rs`, `src/cache/store.rs` | padrão do tom; 7 preferências da música atual |
| `src/nightbot/{api,provider,sync,oauth,now_command,mod,mock_tests}.rs` | endpoints de comando/chat com escopo, reautorização, integração na `SyncTask`, testes |
| `src/ui/{dialogs,app,shots,mod}.rs`, `src/main.rs` | seção Música atual, ações, `--shots v20`, âncora de seção |
| `src/ui/{v11,v132,v20_app}_tests.rs` | testes de UI |
| `protos/symphonia06/*` | comparação com a libopus 0.3, abortos classificados, truncamento |
| `README.md` | reescrito |
| `scripts/readme-images.ps1` | imagens reais do README |
| `docs/v2/{fechamento-2.0,roteiro-audicao}.md`, `docs/v2/relatorio-2.0.md` | relatório e roteiro de audição |
| `CLAUDE.md`, `docs/ai/technical-map.md`, `.claude/rules/{audio,nightbot,security,ui}.md` | documentação técnica |

---

## H. Pendências

1. **Imagens do README e auditoria visual por `--shots`** — as 51 capturas do roteiro
   `v20` (2 tamanhos × Padrão/Claro/Alto Contraste) saíram pretas: com o monitor em
   repouso, o PrintWindow não recebe o conteúdo OpenGL. A UI nova foi validada por
   kittest (nomes acessíveis, ações, layout em 900×560 e 1280×720), mas **não houve
   revisão visual**. Rodar `scripts\readme-images.ps1` com a tela ligada (gera as
   imagens do README e deixa todas as capturas para revisar).
2. **Audição** — amostras geradas (`target\v20-audicao`, 21 arquivos) e roteiro em
   `docs/v2/roteiro-audicao.md`; **ninguém ouviu ainda**. Nada sobre qualidade
   auditiva está aprovado.
3. **Nightbot real** — testado na API real com sua autorização (ver C). Falta só
   conferir no chat do canal se o anúncio de teste apareceu e, se quiser, usar o
   recurso pela tela do app (a UI foi validada por kittest, não à mão).
4. **MP3/FLAC/Vorbis reais** — não havia arquivos na máquina; a comparação bit a bit
   pode ser feita com qualquer arquivo seu:
   `target\protos\release\symphonia06-proto.exe compare <arquivos>` (depois de
   `cargo build --release` em `protos\symphonia06` com `CARGO_TARGET_DIR=..\..\target\protos`).
5. `symphonia-opus` (sem CMake) fica para quando o app cortar o pre-skip ele mesmo e a
   crate amadurecer.
6. Comando do Nightbot com a última música depois de fechar o app (limitação aceita).
7. Versão, tag, changelog e release: só quando você aprovar.

---

# Auditoria final e publicação da 2.0.0 (04/12/2026)

Rodada pedida depois da revisão acima: imagens reais do README, auditoria das 7
hipóteses de outra análise do código, tempo até o som, o `!currentsong` do Nightbot,
validação completa e a publicação. O texto acima (A–H) fica como o registro do
fechamento técnico; o que mudou daqui em diante está nesta parte.

## I. README e imagens

- As 7 imagens do README foram **capturadas do app real** (`scripts\readme-images.ps1`,
  build release 2.0.0, PrintWindow só da janela, dados isolados em `%TEMP%`, sem
  conta logada; o canal do Nightbot e os pedidos do Song Request são fictícios e o
  README diz isso). A captura preta da etapa anterior era o monitor em repouso: com a
  tela ativa, nenhuma veio preta. Todas em 1280×720, em `docs/img/`.
- Revisão visual das capturas (inspecionadas uma a uma, não só por kittest), que
  encontrou e corrigiu: campos de texto **sem fundo** nos temas escuros (o fundo do
  campo era o do modal; problema antigo, afetava toda tela com campo), o inspetor
  mostrando **"16 bits" em Opus/AAC** (o symphonia 0.6 informa; agora só em FLAC/PCM/
  ALAC) e, no roteiro de capturas, avisos por cima das telas e o estado de
  demonstração do Nightbot apagado a cada quadro.
- O roteiro `--shots v20` passou a cobrir 900×560, 1024×768, 1280×720, 1366×768,
  1920×1080 e 2560×1440, as escalas de 125%, 150%, 175% e 200% (zoom do egui, que
  equivale ao DPI do Windows; o monitor desta máquina é 1920×1080 a 100%) e o álbum
  com o painel aberto na janela mínima. Rodada final com o release 2.0.0: 93 capturas
  em 376 s, nenhuma recusada como preta. Em 2560×1440 e na escala de 200% a janela é
  maior que o monitor de 1920×1080 desta máquina e o PrintWindow de uma janela OpenGL
  só traz a parte que está na tela (o resto vem preto): **limite do ambiente de
  captura**, não do app — o tamanho do cliente foi conferido em `geometria.txt` e o
  layout dessas combinações é coberto pelos testes de layout do kittest.
- A revisão das capturas achou mais um problema, **confirmado e corrigido**: com o
  painel aberto na janela mínima (900×560), a barra do filtro (campo de 300 px fixos +
  "Ordenar por") e o cabeçalho passavam da área visível (~280 px), alargando a página
  por baixo do painel. Agora os botões do cabeçalho descem para baixo da capa quando
  não cabem ao lado e a barra do filtro quebra a linha com o campo na largura que cabe
  (`v200_narrow_page_with_panel_never_overflows`: linhas de 313 px numa área de 280 px
  antes; dentro da área depois, com o filtro fechado e aberto).
- README revisado: link direto de download, versão 2.0.0, nome do pacote, conferência
  do SHA-256, `!currentsong` × `!musica` explicado, histórico da conta e LRCLIB na
  seção de privacidade (o LRCLIB só é consultado quando o YouTube Music não tem letra
  sincronizada), legenda honesta das capturas.

## J. As 7 hipóteses

| Hipótese | Diagnóstico | Evidência | Ação |
|---|---|---|---|
| 4.1 Conversão offline × fixações | **Confirmado** | `v200_conversion_never_drops_the_entry_or_pins_under_concurrent_reads`: com a ordem antiga a fixação some já na 2ª conversão; com a nova, 200 conversões × 26.695 leituras concorrentes sem nenhuma perda | Índice aponta para o arquivo novo **antes** de o antigo sair (`Offline::commit`); remoção condicional (`offline_remove_if`); `local_file` relê o índice; a exportação relê se o arquivo sumiu entre a consulta e a leitura. Uma queda no meio agora deixa no máximo um arquivo órfão (antes: índice apontando para nada) |
| 4.2 Ficha técnica e duração na "Próxima" pré-carregada | **Confirmado** | `v200_preloaded_next_publishes_tech_and_duration`: sem a correção o inspetor mostra o itag 140 da anterior depois da troca | `publish_tech(id)` no caminho rápido; `play_preloaded(id, hint)` publica a duração da nova (0 = desconhecida, nunca a da anterior) |
| 4.3 Sobreposição em largura estreita | **Confirmado** (cabeçalho e linhas) | `v200_collection_header_buttons_never_cover_the_text`: pela regra antiga, botões até **122 px** sobre o texto (900 px com o painel), 85 px em 1024 px; `v200_track_row_columns_never_overlap`: colunas negativas abaixo de ~310 px | Botões abaixo do texto quando ele passa da capa (altura reservada depois); `row_columns`: saem o álbum, a coluna do artista (vai para baixo do título), a capa e a duração, nessa ordem; nenhuma largura negativa de 120 a 1600 px |
| 4.4 Escrita no SQLite com a faixa pausada | **Confirmado** | `v200_resume_position_is_not_rewritten_while_paused`: 1 h pausada = 1 gravação (antes ~3600) | `ResumeTracker`: tocando a cada 15 s, pausada uma vez e de novo só depois de um seek (≥ 1 s), troca/saída só se a última posição não foi gravada |
| 4.5 Desconectar o Nightbot | **Confirmado** | `nightbot_v200_disconnect_and_account_switch_forget_the_now_command`: sem a correção a tela segue "Sincronizado" com o id da conta que saiu | `now_forget` ao desconectar e ao conectar outra conta (id, preferências, Sincronizado, Testar, anúncios); a mesma conta reautorizada mantém o comando; reconectar não espera mais os 30 s agendados enquanto estava desconectado |
| 4.6 Estado do filtro entre páginas | **Confirmado** | `v200_track_filter_is_per_page`: o álbum B abria com o filtro da playlist A e **vazio** ("Nenhuma faixa com esse filtro") | Conteúdo da página em `push_id(("page-content", st.id))`; voltar para A mantém o filtro de A (a persistência por tela, intencional, continua) |
| 4.7 Cancelamento de download | **Dependente de contexto** | Medido aqui (Windows 11, NTFS): apagar o `.part` aberto libera o nome na hora (exclusão POSIX) e a colisão **não** acontece; em exFAT/FAT32/rede o arquivo fica em exclusão pendente e recriar falha | Corrigido para qualquer volume sem espera arbitrária: trava por vídeo + `PartFile` (fecha e apaga o `.part` antes de soltar a trava); `v200_cancel_and_restart_same_video_never_collide` (20 rodadas com uma conexão travada de verdade) |

Achado a mais, **confirmado e corrigido**: o laço do Nightbot **girava sem esperar**
(uma thread a 100%) sempre que uma atualização do comando era devida — `command_at()`
devolvia um `Instant::now()` novo, sempre depois do `now` de quem perguntava, e o
`at <= now` só valia quando os dois relógios coincidiam por acaso (de 1 a 9 s para a
1ª música chegar ao comando; explica os 2,8 s medidos na conta real). Os testes v20 do
Nightbot oscilavam por isso; agora passam estáveis (o mesmo teste em 6,04 s fixos).

## K. Tempo até o som

Medido com marcas de tempo em cada etapa (`audio::trace`, só em testes) e o
controlador, o motor e a saída reais (`live_startup_breakdown`, release, volume 0),
5 execuções por cenário (3 nos de "Próxima"), mediana [mín–máx] do clique ao 1º bloco
entregue ao dispositivo:

| Cenário | Antes | Depois | Diferença |
|---|---:|---:|---:|
| Música avulsa a frio (yt-dlp na hora) | 2.632 ms [2.338–2.718] | 2.548 ms [2.217–2.888] | ruído (rede/yt-dlp) |
| Música avulsa com a URL em cache | **219 ms** [218–229] | **17 ms** [8–18] | **−202 ms (−92%)** |
| Faixa pré-resolvida (Prewarm) | 22 ms [8–46] | 23 ms [18–39] | igual |
| "Próxima" com a URL já aquecida (`warm_next`) | ≈ 219 ms¹ | 23 ms [18–30] | ≈ −196 ms |
| "Próxima" pré-carregada | 11 ms [10–16] | 18 ms [17–18] | igual (ruído) |
| Arquivo do PC (WAV) | 8 ms [8–10] | 9 ms [7–9] | igual |

¹ Mesmo caminho do cenário com a URL em cache: o `warm_next` aquecia só a URL e a
"Próxima" esperava o `player`; a medição direta desse cenário com o código antigo
mediu errado (o estado ainda era "tocando" da faixa anterior) e foi corrigida.

Onde estava o tempo: **a frio**, o yt-dlp (URL em ~2,5 s; só a inicialização do
`yt-dlp.exe` de arquivo único leva ~890 ms, medido com `--version`); depois da URL,
HTTP + sonda do contêiner + 1º bloco decodificado + dispositivo somam ~20–50 ms.
**Com a URL em cache**, o som esperava a ida ao endpoint `player` (~210 ms) só para
saber o loudness da normalização.

Otimizações feitas: (1) loudness guardado por vídeo (tabela `loudness`, SQLite; vale
entre sessões); (2) o `player` só segura o som quando a normalização precisa do
loudness e ele é desconhecido — a telemetria do histórico chega depois; (3) o
`warm_next` e a pré-resolução também buscam o loudness que falta. Nada mudou no
buffer, na validação do formato, no plano B AAC nem na expiração das URLs.

Não feito (registrado): trocar o yt-dlp de arquivo único pela versão em pasta
(cortaria boa parte dos ~0,9 s de inicialização) muda o pacote, o atualizador do
yt-dlp e o atualizador do app; fica para uma versão própria. Uma execução da medição
falhou uma vez com tempo esgotado sem erro visível (não se repetiu); outra teve um
vídeo barrado pelo YouTube ("confirme que não é um robô") no yt-dlp anônimo — limite
externo, não do app.

## L. Nightbot: `!currentsong` × `!musica`

- O comando nativo é `!currentsong` (uma resposta no fórum da NightDev, de
  17/09/2025, diz que se digita `!currentsong` "se você toca as músicas pelo painel do
  Nightbot"). Ele lê a "música atual" da fila (`_currentSong`). As referências a outra
  forma do comando saíram do README, do mapa, das regras e do código.
- Quem define essa música é o **player do próprio Nightbot** (painel web ou app dele).
  A API pública **não tem** endpoint para outro programa definir a música atual (só
  adicionar, promover, pular, tocar, pausar e remover), e com o player fechado um
  pedido não vira o atual sozinho (medido na conta real na v1.8.0). Não há caminho
  oficialmente suportado para o `!currentsong` refletir o que toca no app com o
  player do Nightbot fechado.
- Por isso o `!musica` (comando personalizado atualizado pela API, escopo
  `commands`) continua sendo a alternativa; a tela de Integrações e o README agora
  dizem isso explicitamente, e os avisos do app citam `!currentsong`.
- Testes: os do mock (11) e o ao vivo de 04/12 (comando de teste criado, atualizado e
  apagado). **Nada foi executado na conta real nesta etapa.**

Procedimento para você conferir (conta real, quando quiser):

1. Feche o player do Nightbot (painel/app). No app, ligue **Atualizar um comando do
   chat a cada música** (`!musica`) em Integrações.
2. Toque uma música no app e digite no chat `!currentsong` → esperado: **não** mostra
   a música do app.
3. Digite `!musica` → "Tocando agora: Artista — Título … link".
4. Troque de música (Próxima) e espere ~3 s → `!musica` mostra a nova; `!currentsong`
   continua sem ela.
5. Pule um pedido do chat na tela Song Request → `!musica` acompanha a faixa seguinte.
6. Opcional: abra o player do Nightbot com um pedido na fila → o `!currentsong` mostra
   o que **o player do Nightbot** toca, não o que toca no app.

## M. Segurança

Checklist da skill `security-audit` em 04/12/2026:

- `cargo audit`: 691 crates, base com 1597 advisories, **0 vulnerabilidades**, 7 avisos
  (`fxhash`, `proc-macro-error`, `zbus_names`, `zvariant`, `zvariant_derive`, `glib`,
  `rand` 0.7.3 — sem manutenção/unsound). `cargo tree -i <crate> --target
  x86_64-pc-windows-msvc -e all` vazio para todos: vêm de GTK/zbus/`wry` no Linux e não
  chegam ao exe do Windows. Isso não é garantia de segurança: o `cargo audit` só
  conhece o que foi reportado.
- `reqwest` só com `rustls-tls` (sem `native-tls`, sem `system-proxy`); nenhum
  `danger_accept_invalid_*` nem `--no-check-certificates`.
- Varredura do código: `--cookies`, `cmd.exe` e `http://` só nos casos já justificados
  (marcador de erro do yt-dlp, jar temporário do Chromium na pasta privada, testes de
  junção, loopback e testes negativos de allowlist). Logs novos do Nightbot passam o
  erro já redigido (`NbError`); os `Debug` derivados novos não têm segredo (comando,
  mensagem, ficha técnica).
- Log real do app: 0 ocorrências de `SAPISID`, `__Secure-`, `Bearer `, tokens,
  `client_secret`, `code=`, `expire=` e endereços IP.
- Segredos em disco: `nightbot.dat` e a pasta de configuração com `D:P` só usuário +
  SYSTEM; os dois `.dat` sem texto puro (DPAPI); sem sobras de `cache\import` nem de
  perfis de login. **Achado**: o `session.dat` real estava com a ACL herdada de outra
  pasta (`D:AI`, com Administradores e um SID de AppContainer). Não vem do app: ele
  grava sempre num `.tmp` criado já com a ACL restrita e renomeia (testado em
  `login_flow_leaves_owner_only_acl`); a ACL é a de uma movimentação externa do arquivo,
  que preserva o descritor original. O conteúdo continua cifrado com DPAPI e a próxima
  abertura normal do app reaplica a ACL restrita (`harden_stored_files`, que exige o
  `P` de "protegida"). A auditoria não altera arquivos do usuário: fica a seu critério
  abrir o app uma vez para corrigir.
- TLS ao vivo (`live_tls`): numa das execuções os 3 certificados inválidos do badssl
  (expirado, autoassinado, raiz desconhecida) foram recusados como erro de
  certificado; nas outras, o badssl.com não respondeu a tempo (TCP expirando; o curl do
  Windows levou 17 s para abrir a página válida). **Limite externo**, não falha do app.
- Histórico Git: nenhum commit à frente do `origin/main` antes do commit desta versão;
  diff sem cookies, tokens, chaves nem o e-mail pessoal; nenhum `.dat`, `.db`, log,
  cookie ou `settings.local.json` versionado.
- O que mudou nesta etapa em superfícies sensíveis: tabela `loudness` (só videoId +
  número), `PartFile` (cria o `.part` novo na pasta offline do app e não segue link),
  marcas de tempo só em testes. Nenhuma dependência nova.

## N. Desempenho e memória

`--soak 3` (55 passos por ciclo, 317 s) com os **pacotes extraídos** da 2.0.0 e da
1.8.1, cada um com o seu `bin\` e dados isolados (`YTMUSIC_DATA_DIR` temporário),
seguidos e na mesma máquina; a 2.0.0 rodou duas vezes:

| Por ciclo (1/2/3) | 1.8.1 | 2.0.0 (1ª) | 2.0.0 (2ª) |
|---|---|---|---|
| Working set (MB) | 56,2 / 55,4 / 59,1 | 56,1 / 56,6 / 59,1 | 55,8 / 56,7 / 59,5 |
| Privado (MB) | 118,9 / 118,2 / 121,7 | 114,6 / 114,7 / 117,8 | 116,7 / 116,4 / 120,6 |
| Heap do Rust (MB) | 7,6 / 7,5 / 7,6 | 7,7 / 7,6 / 7,7 | 7,7 / 7,6 / 7,7 |
| Handles | 706 / 678 / 680 | 694 / 677 / 684 | — |
| WS na bandeja (MB) | 23,7 / 23,3 / 23,3 | 23,9 / 22,6 / 23,7 | 24,1 / 23,4 / 23,1 |
| Frames na bandeja | 4 / 1 / 1 | 4 / 1 / 1 | 4 / 1 / 1 |
| CPU na bandeja | 0,10 / 1,67 / 0,31% | 2,92 / 3,02 / 0,10% | 1,35 / 3,96 / 1,35% |

Memória: igual à 1.8.1 (heap do Rust estável em 7,6–7,7 MB; o privado cresce ~3 MB
por ciclo nas duas versões, fora dos heaps — o mesmo padrão já registrado). Bandeja:
oculta, invisível para o SO, posição mantida e mini-player ok nas duas.

**CPU na bandeja — registrado, não resolvido.** A medida é o tempo de CPU do processo
numa janela de 15 s, contado em tiques de 15,6 ms (0,10% = 1 tique). Somando todos os
soaks desde ontem, a v1.8.1 tem mediana de **0,31%** (9 amostras, de 0,10 a 3,54%) e a
família 2.0 tem mediana de **~1,5%** (12 amostras, de 0,10 a 4,69%) — a diferença já
existia no soak da v2.0 antes desta auditoria (4,69/1,77/0,83%). O que foi medido de
forma controlada não explica: a decodificação custa o mesmo (Opus 78,8 → 78,1 ms para
19 s de áudio) e o callback de saída em 1× também (0,190 × 0,194%). A faixa tocada e a
rede mudam de uma execução para outra (a 1.8.1 tocou uma faixa sem letra, por
exemplo), e o log do app não registra nada nessas janelas. Fica como pendência uma
medição controlada (mesmo arquivo local, janela longa, CPU por thread) antes de afirmar
regressão ou descartá-la; não há sinal de laço girando (frames na bandeja 1–4 em 15 s,
como na 1.8.1).

## O. Testes e builds

- `cargo test`: **527 ok, 0 falhas, 64 ignorados** (os ignorados exigem rede, yt-dlp,
  dispositivo de áudio, a área de transferência real, release ou conta real).
- `cargo clippy --all-targets -- -D warnings`: limpo (o teste novo de layout tinha um
  tipo complexo demais; simplificado).
- Ao vivo: `live_qa` 4/4 (10× Próxima com 11ª faixa em 1,8 s, 31 seeks, versão
  vinculada, URL expirada recuperada em 2,6 s, coleções com a reprodução automática
  desligada); `live_controller` 4/4 (plano B AAC em 3,8 s; a frio 2,5 s, pré-resolvida
  0,05 s; troca gapless 0 ms fora de Playing com `Finished` antes do `TrackChanged`;
  timers). O `live_controller_sleep_timers` falhou de forma intermitente (4 vezes em
  21 execuções seguidas, sem contar uma falha causada pela própria instrumentação).
  Instrumentado: nas duas falhas observadas o motor tocava a **2ª** faixa da fila, e
  numa delas o erro capturado foi o YouTube barrando o yt-dlp anônimo para a 1ª ("Sign
  in to confirm you're not a bot"), depois de dezenas de execuções do mesmo IP — o app
  emitiu `Unavailable`, pulou para a seguinte e pediu login, como deve; o teste espera
  a 1ª faixa (19 s) e esperava o fim dela. **Limite externo**; a instrumentação
  foi removida e o teste ficou como estava.
- `cargo build --release` e `cargo build --release --no-default-features`: ok.
- `cargo fmt --check`: reprova em 130 arquivos (3422 trechos). O repositório nunca foi
  formatado pelo rustfmt padrão (linhas de até ~160 colunas); como pedido, **não** foi
  reformatado em massa. Os arquivos novos seguem o estilo do projeto (formatados com
  `max_width=160`), não o padrão do rustfmt.

## P. Publicação

- Versão 2.0.0 no `Cargo.toml`/`Cargo.lock` (vira o `FileVersion`/`ProductVersion` do
  exe e o nome do pacote).
- Pacote (`scripts\package-windows.ps1`, com o ID do Discord no ambiente):
  `ytmusic-rs-v2.0.0-windows-x64.zip`, **76.022.531 bytes**, SHA-256
  `a7a2e65b6645742bf3716916c92517d3ecc34b2fe1d3383de46ebe3c132d3d41`. Conteúdo:
  `ytmusic-rs.exe` (25.913.344 bytes; +576.000 da v1.8.1), `README.md`, `LICENSE`,
  `THIRD_PARTY_NOTICES.txt`, `bin\yt-dlp.exe` 2026.11.23 (SHA-256 conferido) e
  `bin\deno.exe` 2.9.8 (SHA-256 e assinatura da Deno Land conferidos). O script
  extraiu o zip e conferiu o layout.
- Exe: só DLLs do sistema (nada de `vcruntime140`, `msvcp140` ou `api-ms-win-crt-*`),
  ID do Discord embutido, `FileVersion` 2.0.0; o `.sha256` confere com o zip.
- Zip extraído numa pasta temporária: `--soak 3` (N), `live_bundle_layout` (raiz só
  com o exe e os documentos, yt-dlp/deno descobertos em `bin\`, resolução anônima pelo
  pacote) e `live_update_local_package` (o extrator do atualizador lê o zip e confere o
  SHA-256). Pasta apagada depois.
- Commit no `main` com a identidade noreply do repositório, tag anotada `v2.0.0`,
  `git push` do `main` e da tag (sem force) e a release
  [v2.0.0](https://github.com/pedrobarbosa9/ytmusic-rs/releases/tag/v2.0.0) com o
  zip e o `.sha256`. A conferência depois da publicação entra num commit seguinte,
  só de documentação, no fim desta seção.

### Conferência depois da publicação (04/12/2026)

- Release [v2.0.0](https://github.com/pedrobarbosa9/ytmusic-rs/releases/tag/v2.0.0)
  publicada às 12:12 UTC: pública, não é rascunho nem pré-release, e é a `latest` da
  API (antes era a v1.8.1, que continua publicada como estava).
- Tag `v2.0.0` anotada no GitHub apontando para `76a68a5` (o commit desta versão); o
  `main` remoto no mesmo commit (push sem force, `145c9ab..76a68a5`).
- Assets: `ytmusic-rs-v2.0.0-windows-x64.zip` (76.022.531 bytes, `digest` da API
  `sha256:a7a2e65b…3d41`) e o `.sha256` (99 bytes). Baixados de novo numa pasta vazia:
  o SHA-256 do zip baixado é igual ao do `.sha256` publicado e ao do pacote local; o
  exe de dentro é o 2.0.0 (`FileVersion`/`ProductVersion`) e o layout é o esperado.
- Atualizador do app contra a release real: `live_update_check` encontra a v2.0.0
  com os dois assets e o `digest`; `live_update_prepare_real_release` baixa pelo
  cliente de produção (allowlist em cada salto, CDN do GitHub), confere o SHA-256 com o
  `.sha256` e com o `digest` da API e extrai os 6 arquivos do pacote (111,7 s).
- Não verificado aqui: a atualização de ponta a ponta a partir de uma v1.8.1 instalada
  (troca do exe e reinício) — coberta pelos testes `update_apply_*` e
  `update_mock_downloads_verifies_extracts_and_swaps_exe_to_old` (servidor simulado,
  pasta temporária), não executada contra a instalação real do usuário.
