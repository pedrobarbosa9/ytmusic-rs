# ytmusic-rs — guia rápido

Cliente desktop nativo do YouTube Music em Rust, só para **Windows** (x64, CRT estático). InnerTube `WEB_REMIX` + egui 0.37/glow + symphonia/libopus + cpal (saída escolhida com pausa se desconectar, reamostragem Hermite, EQ de 10 bandas, crossfade até 12 s, velocidade 0,5–2,0× no passo do reamostrador, visualizador opcional pós-EQ, arquivos locais do PC) + yt-dlp/deno + integração do Windows (SMTC, botões/progresso na barra de tarefas, impedir suspensão, bandeja, atalhos globais, autostart; auxiliares do pacote em `bin/`) + Nightbot Song Request (atrás do trait `SongRequestProvider`; ativo por contexto, sem interruptor) + arquivos para o OBS + estatísticas locais, offline AAC/Opus, diagnóstico e atualizador assistido (`update/`: `.zip` + `.sha256` da release, troca `.exe`→`.old`) + v1.6: tela Tocando agora/karaokê (`ui/now_playing.rs`), paleta Ctrl+K (`ui/palette.rs`), tema Claro e "Seguir tema do Windows" (`os/appearance.rs`), aba Envios e retomada de faixas longas + v1.7: servidor local opcional do OBS só em `127.0.0.1` (`ext/obs_server.rs`), moderação do Song Request (`nightbot/moderation.rs`, tabela `nightbot_blacklist`), downloads offline em paralelo/conversão/exportação com tags (`offline/{tags,export}.rs`) e importação de lista por texto/CSV (`api/import.rs`). + v1.8.0: 2ª auditoria — música atual do Nightbot medida no servidor real (sem o player dele aberto a API não define a atual: `Claim::Idle`, sem `promote`/`skip`) e correções de pré-carga/Offline, "Pular" no último pedido, OAuth em `[::1]`, tags MP4, reserva de espaço offline, `VACUUM` em WAL e contraste AA. + v1.8.1: auditoria visual — mini-player aberto da janela maximizada ficava com `WS_MAXIMIZE` e a barra de título mais larga que o conteúdo (`os::window::mini_transition` restaura antes de redimensionar), mini-player reorganizado em `ui/mini.rs`, Reproduzir/Pausar em destaque (`widgets::play_button`), anel de foco, tela ativa em negrito e `--shots <pasta> foco`. **v2.0.0** em `github.com/pedrobarbosa9/ytmusic-rs`, branch `main` (plano e matriz em `docs/v2/relatorio-2.0.md`, fechamento técnico e auditoria final em `docs/v2/fechamento-2.0.md`): Modo Falar, balanço/mono, fade em seek e no timer, ReplayGain dos arquivos do PC, **tom preservado ligado por padrão** (WSOLA, `audio/stretch.rs`; em 1× nada é processado), Desfazer da fila, Inspetor de áudio (`ui/inspector.rs`), `.lrc` local, exportação M3U8/CSV/TXT (`ext/playlist_file.rs`), overlay `&autohide`/`&cores=capa`, **symphonia 0.6.1 + `symphonia-adapter-libopus` 0.3** (protótipo comparativo em `protos/symphonia06`, fora do app) e **música atual no chat do Nightbot** (`nightbot/now_command.rs` + `SyncTask`: comando `!musica` e anúncio, escopos `commands`/`channel_send` só por reconexão). 2.0.0 (auditoria final): 7 hipóteses investigadas (conversão offline × fixações, ficha/duração na "Próxima" pré-carregada, cabeçalho/linhas estreitos, retomada gravada a cada segundo pausada, desconectar o Nightbot, filtro herdado entre páginas, cancelar lote em exFAT), laço do Nightbot girando, **loudness guardado** (tabela `loudness`: com a URL em cache o som sai em ~20 ms, antes ~220 ms) e o `!currentsong` nativo explicado (só o player do Nightbot define a música atual). **v2.0.1**: "erro HTTP 403" do atualizador — a API REST do GitHub limita 60 consultas/h **por IP** (CGNAT): em 403/429 o verificador lê a página `github.com/…/releases/latest` (só o `Location`, mesma origem), toda falha HTTP vira `api::github::HttpFailure` (etapa, host, limite, código do CDN) com texto por `github::user_message` e "Abrir página da versão" também na falha da consulta; cliente próprio do verificador; 2 hosts oficiais do CDN (`api.github.com/meta`) na allowlist exata. **v2.0.2**: troca de faixa sincronizada entre som, app e OBS — a pré-carga fica quando a fila mexe sem mudar a próxima (`keep_preload`) e o `Started` de uma pré-carga já descartada é seguido (`Orphan`/`follow_orphan`: no Song Request, pedido novo nos ~3 s finais deixava app/overlay na faixa anterior), `PlayPreloaded{gen, id}` reabre a pré-carga já ativa no decodificador ("Próxima" nos segundos finais silenciava), capa do OBS ligada à faixa (`ext::obs::CoverSlot`: `status.json` com `cover_state`/`cover_url` = `/cover.jpg?v=<id>&r=<geração>`, download atrasado descartado, arquivo da capa nunca fica com a anterior), `ytm-os` acordada por `TrackChanged`/`Stopped` (`OsCmd::PlayerChanged`) e `serde_json` 1.0.157 (RUSTSEC-2026-0649/0650). **UI, mensagens, comentários e commits em pt-BR.**

## Contexto sob demanda

O mapa técnico completo está em `docs/ai/technical-map.md` (~380 linhas longas, §1–§10). Ele **não** é carregado automaticamente — nunca o referencie com `@` nem o leia inteiro.

1. Identifique o módulo pela tabela abaixo.
2. Ache a seção ou o símbolo: `Grep` com `pattern: "^## §3"` (ou o nome do símbolo, ex.: `set_requests`) em `docs/ai/technical-map.md`, com `-n`.
3. Leia só o trecho com `Read` + `offset`/`limit` (60–120 linhas costumam bastar).
4. Confirme no código: as linhas do §2 são aproximadas (±10). Abra o arquivo-fonte na faixa indicada antes de editar.

| Seção do mapa | Quando consultar |
|---|---|
| §1 Comandos e ambiente | testes ao vivo (`--ignored`), variáveis `YTMUSIC_*`, pastas do app, `--soak`/`--shots`/`--tray` |
| §2 Índice de arquivos | achar arquivo e linha de qualquer símbolo |
| §3 Contratos | `PlayerCmd`, `PlayerEvent`, `Action`/`DialogAction`/`AppMsg`, `SongRequestProvider`, `AudioEngine`, `Resolver`, caches |
| §4 SQLite | tabelas de `library.db`, chaves de `settings`, como criar preferência nova |
| §5 Endpoints | InnerTube, LRCLIB, Nightbot API v1, GitHub Releases |
| §6 Concorrência | threads, canais, pré-resolução, crossfade, bandeja, pool/modo Nightbot |
| §7 Invariantes | codecs/itags, limites, tipografia, temas, testes de UI, causas-raiz de bugs antigos |
| §8 Segurança | DPAPI, ACL, OAuth loopback, redaction, allowlists, auditoria v1.2 |
| §9 Medições | números históricos por versão (não são metas) |
| §10 Roadmap | entregas por versão e backlog |

| Módulo (`src/`) | Responsabilidade |
|---|---|
| `api/` | InnerTube (`client.rs`, `parser.rs`), LRCLIB, cache de letras, `retry.rs`, importação de lista (`import.rs`) |
| `audio/` | controlador da fila (`controller.rs`), motor, decodificador, saída cpal, EQ, download (`stream.rs`), yt-dlp (`resolver.rs`), arquivos do PC (`local.rs`), anel/FFT do visualizador (`visualizer.rs`) |
| `auth/` | sessão Google (DPAPI/ACL), login WebView2, importação do Firefox |
| `nightbot/` | API, OAuth loopback, token, `provider.rs`, `sync.rs` (pedidos/pool), `moderation.rs` (blacklist, cooldown, anti-repetição) |
| `cache/`, `offline/`, `ext/` | SQLite, downloads offline (paralelo, conversão, exportação com tags), histórico, `now_playing.*`, OBS (arquivos e servidor local `obs_server.rs`) |
| `update/` | atualizador assistido: download com allowlist por salto, SHA-256, zip seguro (`zip.rs`), troca de binários/reinício (`apply.rs`) |
| `os/` | SMTC, bandeja, janela (`SW_HIDE`), barra de tarefas (`taskbar.rs`), impedir suspensão (`power.rs`), atalhos, Discord, autostart, instância única |
| `ui/` | `app.rs` (estado e despacho), telas em `pages/`, `song_request.rs` (tela/pílula/cartão do Nightbot), `now_playing.rs` (Tocando agora), `mini.rs` (mini-player, v1.8.1), `palette.rs` (Ctrl+K), `dialogs.rs`, `theme.rs`, `widgets.rs` |
| `util/` | `redact`, `validate`, `net`, `fsx`, `sysinfo`, `b64` |

Regras por caminho (carregadas sozinhas ao tocar nos arquivos): `.claude/rules/{audio,nightbot,security,ui}.md`. Skills: `release-windows` (empacotar e publicar) e `security-audit` (checklist antes de release/push).

## Diretrizes de desenvolvimento

- Preserve a arquitetura e os contratos do §3: interação nova = variante em `Action` + braço em `YtmApp::handle_action`; preferência nova = campo em `Settings` + `Default` + `Store::settings`/`save_settings` + teste `settings_roundtrip`.
- Confirme símbolos e assinaturas no código antes de editar; não confie só no mapa.
- Evite dependências novas. Versões fixadas por motivo (§7): `tray-icon 0.21`, `global-hotkey 0.7`, `souvlaki 0.9`, `symphonia 0.6.1` + `symphonia-adapter-libopus 0.3` (v2.0; corta o pre-skip do Opus — o leitor WebM do 0.6 não informa); egui/eframe/kittest 0.37 com `egui/monochrome_emoji_fonts` (sem ele os ícones viram tofu). Único endpoint do GitHub no app: `validate::UPDATE_URL`. O `eframe` precisa do recurso `clipboard` (Ctrl+V do Windows) e não usa `links`: link externo só por `YtmApp::open_external` → `os::browser::open`, nunca `ctx.open_url`.
- Textos de UI em pt-BR; cores só por `theme::<cor>()`; fontes só por `theme::font*` (9 tamanhos).
- Mudou contrato, esquema, endpoint ou aprendeu uma causa-raiz? Atualize a seção do mapa no mesmo commit. Mudou muito um arquivo? Atualize a linha dele no §2.
- GUI sem mouse real: o usuário usa o PC durante os testes. Use `egui_kittest`, `--soak` ou `--shots` (PrintWindow), nunca cliques/capturas de tela inteira.

## Comandos principais

```powershell
cargo test                                           # 545 offline (2.0.2); os 66 #[ignore] exigem rede, yt-dlp, dispositivo de áudio, a área de transferência real, release (custos/amostras) ou CONTA REAL (Google ou Nightbot)
cargo clippy --all-targets -- -D warnings            # obrigatório limpo
cargo build --release                                # com Opus (precisa do cmake do VS Build Tools 2022)
cargo build --release --no-default-features          # sem libopus/cmake (Economia volta ao AAC-LC)
```

- Testes ao vivo: `cargo test <nome> -- --ignored --nocapture` (lista completa no §1). Os `live_auth*`, o `live_nightbot_v18_current_song_diagnostics` e o `live_nightbot_v20_now_command` (comando de teste criado e apagado; reautoriza com `YTM_NB_REAUTH=1`; anúncio no chat só com `YTM_NB_ANNOUNCE=1`) mexem na conta real do usuário (desfazem as mutações): só rode quando pedido.
- Filtros úteis: `qa_`, `nightbot`, `layout_`, `v12_`, `v13_`, `v131_`, `v132_`, `v133_`, `v134_`, `v135_`, `v14_`, `v141_`, `v15_`, `v16_`, `v17_`, `v171_` (auditoria de 02/12: pânico do decodificador, Stop, acessibilidade, contraste), `v18_` (2ª auditoria: música atual do Nightbot com o controlador real, Próxima no último pedido, selo Offline, IPv6 do OAuth, MP4, reserva offline, VACUUM, contraste AA), `v181_` (auditoria visual: mini-player aberto da janela maximizada, `ui/mini.rs` em 4 tamanhos × 5 escalas × 5 temas, tom da capa com contraste, botão principal; janela real: `live_window_mini_from_maximized`), `v20_`/`nightbot_v20_` (v2.0 em desenvolvimento: áudio, UI e música atual do Nightbot com o mock; em release: `live_wsola_cost`, `live_wsola_quality`, `live_consumer_cost` e as amostras de audição `live_v20_listening_samples`), `v200_`/`nightbot_v200_` (2.0.0, auditoria final: as 7 hipóteses, loudness guardado, laço do Nightbot; latência por etapa em release: `live_startup_breakdown`), `v201_` (2.0.1: 403 da API com consulta pela página, 302 entre hosts e salto recusado com vários servidores mock, mensagens com etapa/host, UI; ao vivo: `live_update_page_fallback`, `live_update_prepare_from_page`), `v202_`/`nightbot_v202_` (2.0.2: pré-carga mantida/descartada × `Started` com pedidos do chat nos segundos finais, "Próxima" com a pré-carga já ativa no decodificador, `CoverSlot` e servidor do OBS em loopback com troca de faixa, `ytm-os` acordada pela troca; o caso relatado de ponta a ponta com o mock do Nightbot), `update`, `chaos`, `retry`, `local_stats`, `offline`.
- Release: skill `release-windows` (sempre com `YTMUSIC_DISCORD_APP_ID=1576937265693855836` no ambiente).
- Shell desta máquina: heredoc com crases quebra o wrapper do Bash — para edições por script, grave um `.py` com Write; `.ps1` com acentos precisa de BOM UTF-8; nunca compile dentro do scratchpad (caminho > 260 quebra o cmake).

## Cuidados inegociáveis

- **TLS e allowlists**: `rustls` + raízes Mozilla (`webpki-roots`), `https_only`, nenhum `danger_accept_invalid_*`, nunca `--no-check-certificates` no yt-dlp. URLs (redirect, capas, stream) só pelas funções de `util::validate` (parser real, `https_host`), nunca por corte de string.
- **Zero credencial em logs, toasts ou erros**: cookies, `SAPISIDHASH`, `Bearer`, tokens, `client_secret`, código OAuth, query de URL, IPs e credencial de proxy passam por `util::redact::error`/`util::net`; reqwest com `.without_url()`; headers `Cookie`/`Authorization` sensíveis.
- **Segredos em disco**: só DPAPI (entropias separadas para sessão e Nightbot) + ACL `D:P(A;;FA;;;<SID>)(A;;FA;;;SY)` aplicada **na criação** (`secure_store::{create_private_dir, create_private_file, write_private}`, v1.5); structs com segredo zeram no `Drop` (`zeroize`); histórico de desfazer do egui zerado em campos secretos.
- **Subprocessos**: `Command::new(<caminho absoluto>)` com argumentos em array; nunca `cmd /C`. yt-dlp sempre `--ignore-config` e `--`; cookies só por stdin (`--config-locations -`), nunca `--cookies`.
- **Reprodução automática só decide recomendação** (v1.4.1): álbum/playlist/fila escolhidos tocam inteiros com ela desligada (`item_loads_queue`, `extend_kind`: resto da coleção antes e independente da opção; `is_collection` trata `RDCLAK…` como playlist). Desligada, só não entram rádio da avulsa, continuação de rádio/mix, automix e rádio do último pedido.
- **Semântica de eventos do controlador**: `PlayerEvent::Finished` = só fim natural (gapless, crossfade, fim da fila, timer "fim da faixa"), sempre antes do `TrackChanged`/`Stopped` seguinte; nunca em Próxima/Anterior/troca manual/erro/`Stop`. O pool do Nightbot depende disso. v1.5: `PlayerEvent::Unavailable` = faixa que não tocou por erro dela (nunca `Finished`, nunca rede); o Song Request conclui o pedido no Nightbot / descarta o sorteado e nada volta em loop.
- **Song Request por contexto**: toda reprodução iniciada fora da tela Song Request passa por `YtmApp::sr_leave_for_catalog` **antes** do `PlayerCmd` (caminho novo de reprodução = chamar também; v1.6: arquivos do PC em `on_local_files`). Nada de interruptor salvo: `NbCmd::Activate` é estado de sessão.
- **Faixa local (v1.6)**: `Track.local_path` + `video_id` `local:<hash>` (nunca um id do YouTube): sem `next`, like, playlist, download, link, histórico local nem pré-resolução; toca por `MediaSource::File` no passo 0 do `spawn_resolve`.
- **Atualizador**: só baixa por `update::client()` (allowlist `validate::is_allowed_update_download` em cada salto), confere SHA-256 em tempo constante antes de extrair e só instala `update::PACKAGE_FILES`; o GitHub hoje redireciona para `release-assets.githubusercontent.com`.
- **Servidor do OBS (v1.7)**: desligado por padrão; bind só em `127.0.0.1`, `Host` único e exato (`127.0.0.1|localhost:<porta>`), só `GET`/`HEAD` sem corpo em caminhos exatos, `Cache-Control: no-store` + CSP, sem CORS e **nenhuma rota que escreva**. Rota nova = teste em `v17_obs_*`.
- **Git**: commits no `main` com a identidade noreply do repositório e a linha `Co-Authored-By` da sessão; nunca versione `*.dat`, `*.db`, cookies, logs, dumps de `YTM_DUMP_DIR` ou `.claude/settings.local.json`.
