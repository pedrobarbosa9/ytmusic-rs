---
paths:
  - "src/nightbot/**/*.rs"
  - "src/ui/dialogs.rs"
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
- Serviço sem atual = `Claim::Idle`: nenhum `promote`/`skip`, um aviso por sessão (`idle_noticed`) e **nunca** `claim_off` (com o player aberto depois, volta a funcionar). 400 no `skip` = `claim_idle`. O mock responde 400 como o real; player aberto nos testes = `player_open` (AutoDJ como atual).
- Diagnóstico ao vivo: `live_nightbot_v18_current_song_diagnostics` (conta real, só com autorização; exige fila vazia ou `YTM_NB_PARK_FILE` para estacionar e devolver pedidos do próprio dono; limpa os itens de teste mesmo se falhar). Leitura sem mudar nada: `live_nightbot_v18_queue_snapshot`.

## Song Request por contexto (v1.4)
- `NbCmd::Activate(bool)` é o único liga/desliga: estado de sessão (a tarefa começa inativa), nunca preferência salva. Inativa = sem polling, `clear_player` (pendentes saem; a faixa atual termina) e `pool_rescue` zerado — nada de pedido/pool entra num álbum do catálogo.
- A UI desativa em `YtmApp::sr_leave_for_catalog` **antes** de mandar o `PlayerCmd` do catálogo; `Activate(true)` vai antes de `PoolPlay*` no mesmo canal.

## OAuth loopback
- Navegador padrão (`ShellExecuteW`) só com a URL oficial (`authorize_allowed`); listener aberto **antes** do navegador, só durante a conexão (300 s, cancelável).
- Aceita só `GET` no caminho exato, peer loopback, exatamente um `Host` = `127.0.0.1|localhost|[::1]:<porta>` (sem espaço/controle/`@`), `state` de 128 bits conferido antes de trocar o código; state errado é ignorado e nunca encerra a espera.
- Página de resposta com CSP `default-src 'none'`, `no-store`, `no-referrer`; nunca refletir dados da requisição. PKCE não é documentado pelo Nightbot: não enviar.

## Segredos na UI (`dialogs.rs`)
- `NightbotPanel`, `NightbotAuth`, `TokenSet` zeram no `Drop`: construa com todos os campos, nunca `..Default::default()`.
- O campo do Client Secret tem id fixo e o histórico de desfazer do egui é zerado a cada frame (`clear_undoer`): o egui guarda o texto sem máscara mesmo com `.password(true)`.
- Textos em pt-BR; Redirect inválido desabilita "Conectar".

## Arquivos do OBS (`now_playing.*`)
- Sempre por `util::fsx::write_atomic`: destino que é link simbólico ou pasta = recusa; temporário `create_new` na mesma pasta → `rename`; escrita direta (OBS segurando o arquivo) só depois de conferir de novo. `remove_plain` nunca apaga através de link.
- JSON por `serde_json`; capa só de URL da allowlist, ≤ 4 MB, recodificada em JPEG.

## Validação
- `cargo test nightbot` (mock com estado: refresh de uso único sob carga, 429, JSON quebrado, conexão derrubada, pool) e `cargo test nightbot_oauth_loopback`.
