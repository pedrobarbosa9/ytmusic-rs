# ytmusic-rs — guia técnico (memória entre sessões)

Cliente desktop nativo do YouTube Music em Rust: InnerTube `WEB_REMIX` + egui/glow + symphonia/rodio + yt-dlp. Windows é o alvo principal.

## Comandos

```powershell
cargo build --release                                   # binário em target\release\ytmusic-rs.exe
cargo clippy --all-targets -- -D warnings               # tem que passar limpo
cargo test                                              # unitários + UI headless (egui_kittest), offline
cargo test client::live_tests -- --ignored --nocapture  # InnerTube real (anônimo)
cargo test live_resolve -- --ignored --nocapture        # yt-dlp -> download -> symphonia -> seek
cargo test live_engine -- --ignored --nocapture         # toca no dispositivo real (volume baixo)
.\target\release\ytmusic-rs.exe --soak 10               # estresse de navegação; relatório em %LOCALAPPDATA%\ytmusic-rs\soak-report.txt
cargo run --release --example bare_window               # baseline de memória do driver de vídeo
```

- Toolchain: rustup MSVC + VS Build Tools (C++). yt-dlp via winget (o app procura também em `%LOCALAPPDATA%\Microsoft\WinGet\Packages\yt-dlp*`).
- Log: `%LOCALAPPDATA%\ytmusic-rs\ytmusic-rs.log` (`RUST_LOG=ytmusic_rs=debug`). Banco: `%LOCALAPPDATA%\ytmusic-rs\library.db`. Sessão: `%APPDATA%\ytmusic-rs\session.dat` (DPAPI).
- Fixtures reais (2026, sem tracking) em `tests/fixtures/*.json`; para regerar, buscar com um script Python e remover `trackingParams`, `clickTrackingParams`, `accessibility*`, `menu` etc.

## Mapa de `src/`

| Módulo | Responsabilidade |
|---|---|
| `main.rs` | args: normal, `--login-webview <perfil>` (processo filho), `--soak N` |
| `api/innertube/client.rs` | HTTP InnerTube: `browse`, `browse_continuation`, `search`, `search_continuation`, `suggestions`, `library`, `watch_queue`, `account_info` + mutações |
| `api/innertube/parser.rs` | JSON → `models` (feeds, artista, álbum, playlist, busca, sugestões, fila, continuações) |
| `api/innertube/{nav,context,auth_header}.rs` | navegação tolerante em JSON, contexto `WEB_REMIX`, `SAPISIDHASH` |
| `auth/` | `webview.rs` login efêmero (wry/tao em processo filho), `import.rs` (Firefox nativo, Chromium via yt-dlp, cookies.txt), `session.rs` (cookies, validação), `secure_store.rs` (DPAPI) |
| `audio/` | `resolver.rs` (yt-dlp + cache), `stream.rs` (download por Range → arquivo temp), `decoder.rs` (symphonia, thread), `output.rs` (rodio/cpal), `engine.rs` (API do motor), `controller.rs` (fila, pré-carga, eventos) |
| `cache/` | `store.rs` (SQLite: capas, URLs, histórico de buscas, plays), `url_cache.rs`, `paths.rs` |
| `ext/` | trait `Extension` + host; `history.rs` grava plays no SQLite |
| `ui/` | `app.rs` (estado, roteamento, mutações, layout), `router.rs` (pilha voltar/avançar), `pages/` (feed, detail, search, library), `widgets.rs`, `thumbs.rs`, `search_bar.rs`, `dialogs.rs`, `login.rs`, `player_bar.rs`, `queue.rs`, `sidebar.rs`, `soak.rs`, `theme.rs` |
| `util/` | `redact.rs` (segredos fora de logs), `validate.rs` (ids/URLs), `sysinfo.rs` (memória do processo) |
| `models/` | tipos de domínio (`Page`, `Section`, `MediaItem`, `Track`, `BrowseTarget`, `LibraryTab`...) |

## Threads e canais

```
egui (thread principal) ── Action ──> YtmApp::handle_action
   │  spawn(tokio, 2 workers) ──> InnerTube/yt-dlp ── AppMsg (std mpsc) + request_repaint ──┘
   │  PlayerCmd (tokio mpsc) ──> Ctl (tarefa tokio: fila, resolve, pré-carga)
   │                               └── AudioEngine (crossbeam) ──> thread ytm-decoder ── Chunk(bounded 32) ──> thread ytm-output (cpal callback)
   │                               <── AudioEvent (tokio mpsc) ──┘
   └── PlayerEvent (broadcast) ──> thread ytm-ext (extensões)
```

- Telas carregam via `YtmApp::load_state` com `AbortHandle`; trocar de tela chama `PageState::suspend()` (aborta HTTP) e `ThumbCache::cancel_pending()`.
- O controlador de fila roda no tokio: a fila avança e pré-carrega mesmo minimizado (sem repaint).

## Pontos de extensão

- Nova extensão: implementar `ext::Extension` e registrar em `YtmApp::new` (`ext::spawn_host`). Recebe `PlayerEvent::{TrackChanged, Stopped}`.
- Nova tela: variante em `router::Route`, carregamento em `YtmApp::load_state`, desenho em `ui/pages/`.
- Novo endpoint: método em `client.rs` + parser com teste sobre fixture real.
- Letras sincronizadas: `next` → aba de letras (`browseId MPLYt…`), parser `timedLyricsModel` (ver ytmusicapi). Equalizador: estágio no `Consumer` de `output.rs`. Offline: `stream.rs` já grava em arquivo; persistir em vez de apagar.

## Decisões e restrições

- **Áudio M4A/AAC só**: symphonia não decodifica Opus; yt-dlp pede `bestaudio[ext=m4a][acodec^=mp4a.40.2]/140`. Download em arquivo temp (RAM constante), seek nativo do fMP4 com fallback por varredura, gapless via pré-carga no decoder, reamostragem linear com estado no `Consumer`.
- **Memória**: janela eframe vazia com OpenGL = ~130 MB no driver NVIDIA (medido; Vulkan ~309 MB). Minimizado: `SetProcessWorkingSetSize(-1,-1)` + `thumbs.clear()` → ~11 MB WS. Renderer = glow.
- **Limites**: texturas LRU 80 (`thumbs::MAX_TEXTURES`, nunca despeja o que está visível); capas em disco 250 MB → limpa até 200 MB (`store::COVERS_MAX_BYTES`); pilha de navegação 24 telas, só 5 atrás da atual mantêm dados (`router.rs`); histórico de buscas 200; fila de PCM ~3 s.
- **Tipografia**: `theme::font*` encaixa tamanhos em uma escala fixa. Com ~15 tamanhos soltos o WS navegando era ~163 MB; com a escala, ~105 MB. Não use `FontId::new` com tamanhos arbitrários.
- **Último soak (10 ciclos, release)**: WS 101–109 MB, privado 121–132 MB, ciclo 2→10 privado −2,4 MB; texturas 80, telas carregadas 6, downloads pendentes 0.
- **Repaint reativo**: só pede frames tocando (500 ms) ou em animações; minimizado não desenha.
- **egui 0.31** (há 0.37 no crates.io): migrar exige revisar `Modal`, `menu_button`, `UiBuilder`, `CornerRadius`.
- **Testes de UI**: `egui_kittest` (dev-dep) liga `accesskit`; o `eframe` em dev-dependencies também liga, senão o `egui-winit` não compila. Cliques simulados por PostMessage não servem (winit recebe `WM_MOUSELEAVE` porque o cursor real está fora).

## Segurança (regras)

- Sessão só em disco via DPAPI (`secure_store`), com entropia própria; buffers JSON zerados (`zeroize`). `StoredCookie` tem `Debug` manual e zera o valor no `Drop`.
- Nada de cookies/`SAPISIDHASH`/query de URLs em logs, toasts ou erros: formatar erros com `util::redact::error(&e)`; erros do reqwest com `.without_url()`.
- yt-dlp roda **sem cookies** (evita cookies.txt em texto puro), com `--ignore-config` e `--`, só com videoId validado (`validate::is_video_id`); URL devolvida tem que ser HTTPS do googlevideo.
- Miniaturas só de CDNs permitidos (`validate::is_allowed_image_url`); chaves do cache de capas são SHA-1 (sem nomes de arquivo externos).
- Import do Firefox lê `cookies.sqlite` em memória (`deserialize_read_exact`); import Chromium via yt-dlp grava o jar numa pasta do app e faz `shred` logo depois.
- Mutações exigem login (`require_auth`), validam ids e títulos (`<`/`>` proibidos, máx. 150).

## Contrato InnerTube (`WEB_REMIX`)

- `POST https://music.youtube.com/youtubei/v1/{endpoint}?prettyPrint=false`, corpo com `context.client {clientName: WEB_REMIX, clientVersion, hl, gl, visitorData}`.
- `clientVersion`/`VISITOR_DATA` lidos do `ytcfg` de `music.youtube.com` (`bootstrap`); fallback `1.YYYYMMDD.01.00`.
- Headers: `X-Youtube-Client-Name: 67`, `X-Youtube-Client-Version`, `Origin`/`X-Origin`, `X-Goog-Visitor-Id`, `Cookie`; logado: `Authorization: SAPISIDHASH <ts>_<sha1("<ts> <SAPISID> https://music.youtube.com")>` e `X-Goog-AuthUser: 0`. Sem conta: `Cookie: SOCS=CAI`.
- browseIds: `FEmusic_home` (+`params` do chip), `FEmusic_explore`, `FEmusic_charts`, `FEmusic_moods_and_genres`, `FEmusic_moods_and_genres_category` (+params), `FEmusic_new_releases(_albums|_videos)`, artista `UC…`, álbum `MPREb_…`, playlist `VL…`, curtidas `VLLM`, biblioteca `FEmusic_liked_playlists`, `FEmusic_liked_albums`, `FEmusic_library_corpus_track_artists`, `FEmusic_history`.
- Ordenação da biblioteca (`params`): A–Z `ggMGKgQIARAA`, Z–A `ggMGKgQIARAB`, recentes `ggMGKgQIABAB`.
- Continuações: clássica `nextContinuationData.continuation` → `?ctoken=&continuation=&type=next` → `continuationContents.{sectionListContinuation|musicShelfContinuation|gridContinuation}`; 2025 `continuationItemRenderer…continuationCommand.token` → corpo `{"continuation": t}` → `onResponseReceivedActions[0].appendContinuationItemsAction.continuationItems`.
- Busca: `search {query, params?}`; "Todos" = `musicCardShelfRenderer` (melhor resultado) + `itemSectionRenderer` de 1 item; filtros = params dos chips (`musicShelfRenderer` + continuação clássica). Sugestões: `music/get_search_suggestions {input}`.
- Fila: `next {videoId?, playlistId (RDAMVM<id> = rádio), isAudioOnly, enablePersistentPlaylistPanel}` → `playlistPanelRenderer`.
- Mutações: `playlist/create {title, description, privacyStatus, videoIds?}`, `browse/edit_playlist {playlistId, actions:[ACTION_SET_PLAYLIST_NAME|DESCRIPTION|PRIVACY, ACTION_ADD_VIDEO{addedVideoId}, ACTION_REMOVE_VIDEO{removedVideoId,setVideoId}]}`, `playlist/delete`, `like/like|removelike {target:{playlistId|videoId}}`, `subscription/subscribe|unsubscribe {channelIds}`. `setVideoId` = `playlistItemData.playlistSetVideoId`.

## Roadmap

- [x] Fase 1: login efêmero + DPAPI, InnerTube, Início, motor de áudio gapless, player.
- [x] Fase 2: chips de humor, Explorar (lançamentos, paradas, gêneros), artista/álbum/playlist, busca com autocomplete/histórico/filtros/melhor resultado, biblioteca com ordenação, mutações (criar/editar/excluir playlist, adicionar/remover faixas, salvar na biblioteca, curtir, inscrever), LRU 80 + capas em SQLite, redaction de segredos, extensões, `--soak`.
- [ ] Mutações testadas ao vivo com conta real (testes manuais; não há teste automatizado que altere a conta).
- [ ] Bandeja do sistema, teclas de mídia/SMTC, letras sincronizadas, Discord RPC, equalizador, modo offline, fonte CJK opcional.
