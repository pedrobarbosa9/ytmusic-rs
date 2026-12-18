# ytmusic-rs 2.1.1 — auditoria

Data: 18/12/2026. Base: v2.1.0 (`a6ab068`). Máquina: Windows 11 26300, RTX 5060 Ti.
Nenhum teste tocou conta real, e os dados do usuário em `%APPDATA%\ytmusic-rs` não foram
alterados.

## 1. Resumo

- **Música normal dada por indisponível.** Cerca de 1 em cada 5 URLs de áudio sem conta só
  entrega o primeiro minuto da música e recusa o resto com HTTP 403. O app pede o arquivo
  quase inteiro de uma vez, levava a recusa no primeiro pedido e, depois de repetir,
  desistia da música.
- **Player parado até reiniciar.** Três falhas de qualquer tipo paravam a fila, o aviso
  virava "sem conexão com a internet" e o play só repetia a mesma falha.
- A 2.1.1 toca o começo na hora e continua por outra URL do mesmo arquivo, pula o que não
  toca dizendo por quê, e espera a rede voltar sem perder a música nem o ponto.

## 2. Defeitos

Severidade: **A** interrompe a música ou derruba o app; **M** atrapalha e se resolve com
esforço; **B** pontual. Todos confirmados por reprodução, salvo indicação.

| # | Sev. | Defeito na 2.1.0 | Causa | Correção | Teste |
|---|---|---|---|---|---|
| 1 | A | Música normal "não toca", ou demora ~5 s a começar | URL limitada ao primeiro minuto: pedido de 10 MB = 403 | `audio/stream.rs` (`Renew`, `HEAD_CHUNK`, `same_file`), `resolver.rs` (`renew`, `refused`) | `v211_limited_url_*`, ao vivo `live_v211_limited` |
| 2 | A | Três músicas removidas seguidas param a fila | contador único para toda falha | `controller.rs` (`skip`, `next_playable`, `MAX_SKIPPED`) | `failure_tests.rs` |
| 3 | A | "Sem conexão" até reiniciar o app | contador não zerava no play; nada tentava quando a rede voltava; aviso reescrito por `net::friendly` | `controller.rs` (`wait_for_network`, `on_probe`, `clear_run`) | `live_v211_outage`, `v211_player_messages_reach_the_toast_untouched` |
| 4 | A | Conexão HTTP/2 aberta que parou de responder não é descartada | cada tentativa renovava o prazo dela no pool | `api/mod.rs` (PING do HTTP/2, 8 s + 5 s) | `v211_dead_http2_connection_leaves_the_pool` |
| 5 | A | "Sair" na bandeja aborta o processo (`0xC0000409`) | `TrayIcon` solto de dentro do próprio menu (`muda` 0.17) | `os/tray.rs` (`leave`) | `live_v211_tray_quit` |
| 6 | M | 403, 429 e "not a bot" contam como música indisponível; o Nightbot conclui o pedido | classificação por trechos de texto | `audio/failure.rs` (`Failure::of`) | `v211_failure_table` |
| 7 | M | Servidor que aceita e não responde: até 150 s em "carregando" | só o corpo tinha prazo curto | `stream.rs` (`HEADER_TIMEOUT`, 10 s) | `v211_*` do stream |
| 8 | M | Saída de áudio que não abre consome músicas boas | erro de dispositivo tratado como erro da faixa | `engine.rs`, `output.rs` (`OutputUnavailable`) | eventos simulados; **não** testado desligando um aparelho real |
| 9 | M | "Carregar mais" que falha apaga o resto da lista; letra com falha de rede fica "sem letra" | continuação e cache gravados na falha | `ui/router.rs`, `ui/panel.rs`, `api/lyrics.rs` | `v211_load_more_*`, `v211_lyrics_*` |
| 10 | M | "Baixar" falha por até 5 h na mesma URL recusada; queda de rede derruba o lote | URL recusada ficava no cache | `offline/mod.rs` (`fetch_patiently`) | `v211_refused_url_*` |
| 11 | M | Vídeo que falha só volta na próxima música | desistência definitiva | `video/mod.rs` (`SLOW_RETRY`, `fetch`) | `v211_video_*` |
| 12 | B | O log é apagado a cada início: o defeito some ao reiniciar | arquivo recriado | `util/diag.rs` (`ytmusic-rs.1.log`) | testes de `diag` |
| 13 | B | Pré-carga recusada repete a mesma URL a cada segundo | sem espera nem invalidação | `controller.rs` (`preload_failed`) | `failure_tests.rs` |
| 14 | B | Corpos e imagens da rede sem teto em alguns pontos; cache de letras sem limite | leitura sem limite | `read_capped`, `load_limited`, `MAX_PIXELS`, `LYRICS_MAX` | `v211_image_bombs_*`, `v211_lyrics_cache_*`, `v211_huge_frames_*` |

**Defeitos só dos testes** (não chegam ao usuário): "Duplicar tema" abria uma janela real do
Explorer a cada `cargo test`; os testes com o app inteiro dividiam a mesma pasta e o mesmo
banco; `v210_video_follows_the_audio_clock_in_one_texture` dependia de qual thread chegava
antes. Os três foram corrigidos.

**Hipóteses descartadas**: `Mutex` travado duas vezes em código de produção (varredura sem
achados); URL 403 que melhora com o tempo (a mesma URL recusou durante 8 s em 17 de 17
casos); outro cliente do yt-dlp sem conta (só `visionos` devolve URL).

## 3. Os dois relatos

**3.1 "Uma faixa indisponível para o player."** Reproduzido de duas formas: com três faixas
removidas em sequência no código da 2.1.0, e ao vivo, quando três URLs novas seguidas de uma
música normal vieram limitadas. Na 2.1.1 o indisponível é pulado (até 30 em sequência), com o
motivo no aviso. No soak, um clipe bloqueado por direitos autorais foi pulado sozinho.

**3.2 "Conexão indisponível até reiniciar."** Reproduzido com queda de rede simulada. Na
2.1.1, derrubar a conexão, cortá-la no meio ou deixá-la muda termina igual: a mesma música
retoma no mesmo ponto 4 a 5 s depois de a rede voltar, sem tocar em nada.

O registro do computador não traz os momentos relatados (a 2.1.0 apagava o log a cada
início). Então o mecanismo está provado, mas não qual gatilho ocorreu em cada dia.

## 4. Velocidade e sincronia

Release, mesma máquina e rede, quatro rodadas alternadas de cada versão (18/12/2026).

| Do clique ao som | 2.1.0 | 2.1.1 |
|---|---|---|
| Música nova, mediana | 2,50–2,69 s | 2,37–2,62 s |
| Música nova, pior caso por rodada | 4,80 · 4,93 · 4,99 · 5,15 s | 2,58 · 2,58 · 2,71 · 3,52 s |
| Pré-resolvida, mediana | 22–101 ms | 13–25 ms |
| Pré-resolvida, pior caso por rodada | 0,02 · 2,57 · 2,59 · 2,62 s | 0,01 · 0,02 · 0,02 · 0,62 s |
| URL em cache | 15–37 ms | 15–38 ms |
| "Próxima" já pré-carregada | 17 ms | 17–18 ms |
| Arquivo do PC | 7–8 ms | 7–8 ms |
| Vídeo, primeiro quadro (mediana de 3) | 2,80 s | 0,23 s |

Os ~2,5 s de uma música nova são o `yt-dlp` buscando o endereço; o app só controla o que vem
depois. Custo de um quadro da interface: 0,2 a 1,3 ms, igual nas duas versões.

**Sincronia.** Imagem e som, com rajadas de seek, pausa, velocidade de 0,5× a 2×, bandeja e
troca de faixa: a imagem nunca se adiantou e ficou de 0 a 99 ms atrás (o vídeo de teste tem
10 quadros por segundo, 100 ms cada), mediana de 6 a 8 ms. SMTC, bandeja, barra de tarefas,
OBS e mini-player mostram a música pausada no ponto certo durante a espera da rede. Nightbot
e OBS foram verificados com servidores simulados.

## 5. Segurança

- `cargo audit`: 0 vulnerabilidades em 691 pacotes. 7 avisos (`fxhash`, `proc-macro-error`,
  `zbus_names`, `zvariant`, `zvariant_derive`, `glib`, `rand` 0.7), nenhum no alvo Windows.
- Nenhum host novo, nenhuma dependência nova, TLS e allowlists intactos. A troca de URL passa
  pela mesma allowlist do áudio.
- H.264 hostil: 360 arquivos alterados, 352 aceitos, 8 recusados, nenhuma queda.
- Nenhum cookie, token, IP ou endereço assinado nos logs dos testes ao vivo, das capturas e
  do soak.

## 6. Memória e soak

Soak em release, pasta isolada, depois de o Windows ser reiniciado. Todos os ciclos
concluídos, saída 0, música tocando em todos, 9/9 tamanhos de fonte, no máximo 80 texturas de
capa. Uma primeira rodada com vídeo foi interrompida no 13º ciclo pelo desligamento do
computador e refeita inteira.

| Do 1º ao último ciclo | Sem vídeo (20 ciclos) | Com vídeo (24 ciclos) |
|---|---|---|
| Heap do Rust | 7,7 → 8,4 MB | 8,1 → 9,3 MB (12 a 13 no ciclo em que a amostra pega um quadro) |
| Working Set, janela aberta | 59–69 MB | 68–92 MB |
| Working Set, na bandeja | 22–29 MB | 19–21 MB |
| Memória privada | 172 → 215 MB (+2,4/ciclo) | 127 → 243 MB (+4,9/ciclo) |
| Dentro da reserva do driver NVIDIA | +1,3 MB/ciclo | +3,5 MB/ciclo |
| Threads · handles | 23–25 · 677–708 | 24–28 · 716–743 |
| SQLite · atlas | 2,1 MB · 16384×64 | 2,1 MB · 16384×64 (128 em um ciclo) |
| CPU na bandeja | 0,0–3,0% | 0,1–4,3% |
| Quadros nos 15 s de bandeja | 1 a 4, na transição | 2 a 4, na transição |

**Os ~6 MB por ciclo do vídeo estabilizam? Não em 24 ciclos.** O ritmo caiu para 4,9 MB, mas
seguiu em linha reta, dentro da reserva de 1 GB do `nvoglv64.dll`. Não é o app: contando as
texturas direto no OpenGL durante o soak, há no máximo 82 vivas e **uma só** (o atlas) sempre
que a janela vai para a bandeja, ciclo após ciclo. É memória privada, não residente: na
bandeja o app ocupa os mesmos 20 MB no primeiro e no último ciclo. Cada ciclo equivale a
assistir 45 s de vídeo e esconder a janela.

**Primeira execução de um executável novo**: ~50 MB a mais de memória privada, nas duas
versões. É o compilador de shaders do driver, que guarda cache pelo nome do arquivo; some na
segunda abertura.

**GDI/USER**: não foram medidos; o soak registra o total de handles do processo.

## 7. Interface e acessibilidade

120 capturas: 8 tamanhos, 4 escalas (100 a 200%) e 5 temas, todas revisadas e apagadas. Em
2560×1440 a janela passa do monitor de 1920×1080 e a parte de fora sai preta na captura; esse
tamanho é coberto pelos testes de layout.

- Diálogos com respiro de verdade (20×16 px no lugar de 6).
- Com o painel lateral aberto abaixo de 1060 px, o menu recolhe para os ícones: em 900 px a
  página passa de ~230 para ~440 px. O ☰ continua mandando.
- Música sem letra: estado vazio com explicação (no arquivo do PC, a dica do `.lrc`).
- Faixa de rede, mini-player, telas e "carregar mais" com falha dizem que se resolvem sozinhos.
- Controles novos com nome para leitor de tela, teclado e contraste AA nos cinco temas.

## 8. Temas no estilo Better Lyrics: viabilidade

Só estudo; nada foi implementado. Fontes: repositórios
[`better-lyrics/themes`](https://github.com/better-lyrics/themes),
[`recover-theme`](https://github.com/mukeenanyafiq/recover-theme) e
[`spinning-record`](https://github.com/Xtremerspro/spinning-record), lidos em 18/12/2026.

**Como são.** 29 temas, cada um no repositório do autor: CSS de 0,6 a 193 KB que altera a
página do YouTube Music; 12 usam shaders. Não dá para importar: dependem da estrutura da
página, que o app não tem.

**8.1 Viável com o que já existe**

| Ideia | Como | Custo |
|---|---|---|
| Capa ocupando a altura toda, sumindo na borda (reCover) | malha texturizada com transparência por vértice | desprezível, parado |
| Vinil girando (Spinning Record) | mesma textura em disco, com rotação | redesenho contínuo só com a tela visível e tocando |
| Fundo desfocado da capa | desfoque na CPU de uma miniatura 32×32, uma vez por faixa | uma textura pequena |
| Foco no verso atual (Spotlight) | opacidade dos versos, já existente nos seis estilos | nenhum |
| Tema em JSON | ampliar o formato atual (`base` + `colors`) com opções fechadas | nenhum |

**8.2 Fora do alcance, ou contra as regras do projeto**: interpretar CSS/RICS; shaders de
terceiros (código na GPU do usuário); vidro fosco em tempo real sobre conteúdo móvel (uma
passada de GPU a mais por quadro); fontes por tema (o limite é 9 tamanhos no atlas).

**8.3 Licença.** O repositório central mostra o selo MIT, mas não tem o arquivo de licença.
Dos 29 temas, o GitHub reconhece licença em 6 (5 MIT, 1 AGPL-3.0). reCover e Spinning Record
dizem "MIT" só no README, sem texto nem titular. Recomendação: não copiar CSS, imagens nem
nomes; escrever os temas do zero e creditar a inspiração no README.

**8.4 Proposta para a 2.2.0**: quatro temas próprios da tela Tocando agora — *Capa inteira*,
*Vinil*, *Névoa* (fundo desfocado) e *Foco* — sobre um bloco `now_playing` no JSON atual, só
com valores de uma lista fechada e limites numéricos, sem URL, código, fonte ou shader. *Vinil*
com no máximo 30 quadros por segundo, parado na pausa e com opção de reduzir movimento.

## 9. Testes, arquivos e pendências

| Gate | Resultado |
|---|---|
| `cargo test` | 656 passaram, 0 falharam, 77 ignorados (2.1.0: 606 e 71) |
| Filtros | `qa_` 17 · `nightbot` 82 · `retry` 6 · `update` 31 · `layout_` 19 · `v211_` 50 · `chaos` 3 · `offline` 24, todos ok |
| `cargo test --doc` | não se aplica: o projeto é só binário |
| `cargo clippy --all-targets -- -D warnings` | limpo |
| `cargo fmt --check` | **reprova**: 4213 trechos (3980 na 2.1.0). O repositório nunca usou rustfmt; reformatar tudo esconderia as correções |
| `cargo build --release` | ok |
| `cargo build --release --no-default-features` | ok |
| `cargo audit` | 0 vulnerabilidades, 7 avisos fora do alvo Windows |
| `--shots v211` | 120 de 120 capturas |
| `--soak` | 20 ciclos sem vídeo e 24 com vídeo, saída 0 |
| Pacote | `ytmusic-rs-v2.1.1-windows-x64.zip`, 79.293.973 bytes; só DLLs do sistema; SHA-256 confere; `--soak 3` do exe extraído ok; `live_bundle_layout`, `live_bundle_tools` e `live_update_local_package` ok |

**Testes ignorados (77).** Rodados, por serem isolados: 51 de rede, áudio, vídeo, janela oculta,
medição e pacote, com pasta própria e sem sessão. Na primeira rodada, 4 falharam: dois pela URL
limitada (defeito 1, corrigido), um porque o site de teste de TLS não respondeu e um por sobras
de outros testes na pasta. Todos passaram depois. Não rodados (26): `live_auth*` (14) e
`live_nightbot*` (3), que usam conta real; 4 que leem o Firefox ou mexem no registro, nos
atalhos globais e na área de transferência; 2 que geram arquivos do projeto; e 3 sem o arquivo
ou a necessidade (`live_v18_tag_real_m4a`, `live_ytdlp_update`,
`live_update_prepare_real_release`, coberto pelo `live_update_prepare_from_page`).

**Arquivos.** Novos: `src/audio/{failure,failure_tests,outage_tests,renew_tests}.rs`,
`src/ui/{v211_app_tests,frame_cost_tests}.rs`, este relatório. Mais alterados:
`audio/{controller,stream,resolver}.rs`, `api/mod.rs`, `ui/app.rs`, `video/mod.rs`,
`offline/mod.rs`. Nenhuma dependência mudou.

**Pendências**
1. O `yt-dlp` avisa que extrair sem runtime JavaScript será descontinuado. É o modo que o app
   usa sem conta; se o cliente `visionos` deixar de funcionar, será preciso outro caminho.
2. A espera de ~2,5 s de uma música nova é do `yt-dlp`.
3. Saída de áudio removida com a música tocando: coberta por eventos simulados, não com um
   aparelho real.
4. URL limitada com conta Premium (itag 141/774): a troca usa a sessão, mas não foi testada ao
   vivo, porque exigiria a conta real.
5. Crescimento da memória privada dentro do driver de vídeo.
6. Temas da tela Tocando agora (seção 8), para a 2.2.0.
