---
paths:
  - "src/nightbot/**/*.rs"
  - "src/ui/dialogs.rs"
  - "src/ui/settings.rs"
  - "src/ext/obs.rs"
  - "src/util/fsx.rs"
---

# Regras do Nightbot e dos arquivos do OBS

Detalhes: `docs/ai/technical-map.md` §2 (`nightbot/`), §3 (`SongRequestProvider`, `NbCmd`, pool), §5 (Nightbot API v1), §6 (pool comunitário, modo Nightbot) e §8 (OAuth, segredos). Leia só a seção com `offset`/`limit`.

## Token e renovação
- O refresh token é tratado como **uso único**: só o último é guardado. Toda chamada à API passa por uma única tarefa (`SyncTask`, `&mut self`) — nunca crie outra tarefa, timer ou thread que chame a API ou renove em paralelo.
- 401 = renova e refaz **uma** vez (`NightbotProvider::with_token`); refresh recusado = `broken` até reconectar.
- Lógica genérica fica em `SyncTask<P: SongRequestProvider>`; o específico do Nightbot (token, refresh, endpoints) fica em `provider.rs`/`api.rs`.

## Respostas da API
- Resposta 2xx que não é JSON, ou fila sem `queue` lista, é **erro** — nunca "fila vazia" (isso tiraria os pedidos do app).
- 429 respeita `Retry-After` (ou 30 s); falha de rede/5xx adia a conclusão (`defer`, até 20) para o próximo ciclo.
- Ids do Nightbot validados (`is_safe_token`, ≤ 64) antes de virar caminho de URL; videoIds validados; textos sem caracteres de controle e com tamanho máximo; mensagens do servidor passam por `redact`.

## Pool comunitário (`nightbot_request_pool`)
- Só entra música de pedido do chat que **terminou naturalmente** (`PlayerEvent::Finished`). Pulada (Próxima, tecla de mídia, atalho, bandeja, outra faixa, `Stop`, erro) nunca entra. Não troque isso por heurística de posição.
- Faixa que não toca (v1.5): só por `PlayerEvent::Unavailable` → `SyncTask::on_unavailable`. Pedido do chat = `complete` (skip/DELETE) e **nunca** pool; pool/reserva = consumido e fora do sorteio na sessão (`blocked_videos`). Nunca reenvie ao player um videoId que falhou, nem crie nova tentativa por timer: o próximo ciclo só entrega o que ainda é tocável.
- Sorteio sem repetição (`draw_from_pool`); pedido novo do chat fura o sorteado pendente; pool e playlist reserva não chamam a API ao concluir; `NbCmd::Remove(Box<Track>)` de um sorteado/reserva/AutoDJ bloqueia o **vídeo** na sessão (`blocked_videos`; com id novo ele voltaria) — de um pedido do chat, conclui no servidor (o mesmo vídeo pedido de novo por alguém é pedido novo).
- Conclusão (`complete`) sempre chega ao servidor ou fica visível: id em `done` antes da chamada; sem conta pronta/rede/429/5xx = `defer` (refeito no início do ciclo); recusa definitiva = `NbStatus.notice`. Nunca deixe um `Err` só no log.

## Música atual (`claim`, v1.6/v1.8.0)
- Só pedido do chat com origem `Queue`; nunca pula a atual de outra pessoa (`Busy`). Depois de `promote`+`skip`, confira por `claim_verify` (até `CLAIM_VERIFY_POLLS` ciclos) e **nunca** repita o `skip` para "tentar de novo": com leitura atrasada ele tira o próprio pedido.
- Se o `skip` que concluiu o anterior (`Finish::Skipped{head}`) já tinha o pedido novo como `head`, não há `claim`: só conferência. 404 no `promote` = pedido removido (sem `claim_off`).
- Servidor real (medido em 02/12/2026 com o player do Nightbot fechado): pedido não vira a atual sozinho, `skip` sem atual = 400 "no song currently playing", `play` = 200 sem efeito. Sem o player aberto a API **não tem como** definir a música atual.
- Serviço sem atual = `Claim::Idle`: nenhum `promote`/`skip` e **nunca** `claim_off` (com o player aberto depois, volta a funcionar). 400 no `skip` = `claim_idle`. O mock responde 400 como o real; player aberto nos testes = `player_open` (AutoDJ como atual).
- v2.1.2: a situação do `!currentsong` é `NbStatus.native` (`NativeSong`) e só aparece em Configurações › Integrações (`settings::native_line`). A tela Song Request não fala dela (`v212_song_request_screen_has_no_native_command_notice`); nunca volte a pôr isso em `notice`.
- Diagnóstico ao vivo: `live_nightbot_v18_current_song_diagnostics` (conta real, só com autorização; exige fila vazia ou `YTM_NB_PARK_FILE` para estacionar e devolver pedidos do próprio dono; limpa os itens de teste mesmo se falhar). Leitura sem mudar nada: `live_nightbot_v18_queue_snapshot`.

## Música atual no chat (v2.0, `now_command.rs` + `SyncTask`)
- Comando (`PUT /1/commands/:id`, escopo `commands`) e anúncio (`POST /1/channel/send`, `channel_send`, 1 a cada 5 s) saem **só** da `SyncTask` (ramo `now_wake` do `select!`), em sequência; nunca outra tarefa/timer.
- Escopos extras só por reconexão explícita (`DialogAction::NightbotReauthorize`, `api::scopes_for`). Endpoint com escopo extra = `NightbotApi::scoped` (403 → `NbError::Scope`, sem renovar nem `broken`).
- Só altera o comando que o app criou ou que o usuário escolheu (`NbCmd::NowAdopt`); nome já existente = `NowState::Conflict`, nada é tocado; nunca cria duplicado.
- "Testar" (v2.1.2) vale para o que está **na tela**: `NbCmd::NowTest(NowDraft)` leva o rascunho; nada é salvo, e o resultado diz se falta Salvar.
- Texto da faixa por `now_command::render` (neutraliza `$(`, controles; não começa com `/ . !`; ≤ 400). Modelo do usuário validado (`validate_template`), nome por `validate_command_name`.
- Testes: `cargo test nightbot_v20` (mock: 401/429/5xx/404, atrasada, escopo, conflito, desligar, anúncio). **Nunca** valide na conta real sem autorização explícita. Ao vivo (autorizado e medido em 04/12/2026): `live_nightbot_v20_now_command` — comando de teste próprio pela `SyncTask` real, apagado no fim; o limite de 400 conta caracteres (502 bytes aceitos).

- 2.0.0: "já" no agendamento é o instante de quem pergunta (`command_at(now)`, `wake(rate_until, now)`); um `Instant::now()` novo dentro dele fazia o laço girar. Desconectar ou conectar outra conta = `now_forget` (id, Sincronizado, Testar, anúncios); a mesma conta reautorizada mantém o comando.
- 2.0.0: o comando nativo é `!currentsong` (nunca use outra forma como referência em código, testes ou docs): lê o `_currentSong`, que só o player do Nightbot define. A API não tem como outro app definir a música atual — o `!musica` é a alternativa; não prometa que o nativo mostra a faixa do app.

## Song Request por contexto (v1.4)
- `NbCmd::Activate(bool)` é o único liga/desliga: estado de sessão (a tarefa começa inativa), nunca preferência salva. Inativa = sem polling, `clear_player` (pendentes saem; a faixa atual termina) e `pool_rescue` zerado — nada de pedido/pool entra num álbum do catálogo.
- A UI desativa em `YtmApp::sr_leave_for_catalog` **antes** de mandar o `PlayerCmd` do catálogo; `Activate(true)` vai antes de `PoolPlay*` no mesmo canal.

## OAuth loopback
- Navegador padrão (`ShellExecuteW`) só com a URL oficial (`authorize_allowed`); listener aberto **antes** do navegador, só durante a conexão (300 s, cancelável).
- Aceita só `GET` no caminho exato, peer loopback, exatamente um `Host` = `127.0.0.1|localhost|[::1]:<porta>` (sem espaço/controle/`@`), `state` de 128 bits conferido antes de trocar o código; state errado é ignorado e nunca encerra a espera.
- Página de resposta com CSP `default-src 'none'`, `no-store`, `no-referrer`; nunca refletir dados da requisição. PKCE não é documentado pelo Nightbot: não enviar.

## Segredos na UI (`dialogs.rs`, `settings.rs`)
- `NightbotPanel`, `NightbotAuth`, `TokenSet` zeram no `Drop`: construa com todos os campos, nunca `..Default::default()`.
- O campo do Client Secret tem id fixo e o histórico de desfazer do egui é zerado a cada frame (`clear_undoer`): o egui guarda o texto sem máscara mesmo com `.password(true)`.
- Textos em pt-BR; Redirect inválido desabilita "Conectar".

## Arquivos do OBS (`now_playing.*`)
- Sempre por `util::fsx::write_atomic`: destino que é link simbólico ou pasta = recusa; temporário `create_new` na mesma pasta → `rename`; escrita direta (OBS segurando o arquivo) só depois de conferir de novo. `remove_plain` nunca apaga através de link.
- JSON por `serde_json`; capa só de URL da allowlist, ≤ 4 MB, recodificada em JPEG.
- 2.0.2: capa só pelo `ext::obs::CoverSlot` (arquivo e servidor): `begin` na troca invalida a anterior na hora, resultado de download só com a geração atual (conferida sob a trava junto com a gravação), servidor entrega só a capa da faixa pedida (`?v=`) ou da atual; o overlay usa só a `cover_url` do `status.json`. Nunca mande a capa por outro caminho nem ignore o `v`.

## Validação
- `cargo test nightbot` (mock com estado: refresh de uso único sob carga, 429, JSON quebrado, conexão derrubada, pool) e `cargo test nightbot_oauth_loopback`.
