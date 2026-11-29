# ytmusic-rs — mapa técnico (memória entre sessões)

Cliente desktop nativo do YouTube Music em Rust: InnerTube `WEB_REMIX` + egui 0.31/glow + symphonia/rodio + yt-dlp. Windows é o alvo. **Leia este arquivo primeiro; abra `src/` só para detalhes de implementação.** UI e mensagens em pt-BR.

## 1. Comandos

```powershell
cargo build --release                                    # target\release\ytmusic-rs.exe
cargo clippy --all-targets -- -D warnings                # obrigatório limpo
cargo test                                               # unitários + parsers sobre fixtures + UI headless (kittest), offline
cargo test live_ -- --ignored --nocapture                # todos os ao vivo anônimos (rede, yt-dlp; live_engine toca no dispositivo)
cargo test client::live_tests -- --ignored --nocapture   # InnerTube anônimo (home, chips, rádio, busca, paginação)
cargo test live_quality -- --ignored --nocapture         # itag por qualidade + decodificação symphonia
cargo test live_lrclib -- --ignored --nocapture
cargo test live_ytdlp_stdin -- --ignored --nocapture     # cookies falsos via stdin: nenhum arquivo criado
cargo test live_auth -- --ignored --nocapture --test-threads=1   # CONTA REAL (sessão de --login); desfaz as mutações
.\target\release\ytmusic-rs.exe --login                  # janela de login Google -> salva sessão DPAPI -> sai (não imprime cookies)
.\target\release\ytmusic-rs.exe --soak 6                 # estresse (volume 0); relatório %LOCALAPPDATA%\ytmusic-rs\soak-report.txt
cargo run --release --example bare_window                # baseline de memória do driver
```

- Toolchain: rustup MSVC + VS Build Tools (C++). yt-dlp via winget (também procurado em `%LOCALAPPDATA%\Microsoft\WinGet\Packages\yt-dlp*` ou `YTMUSIC_YTDLP`). Para faixas que exigem conta e para Alta/256 kbps: **deno ou Node.js** no PATH (ou `%ProgramFiles%\nodejs`) — sem runtime JS o yt-dlp logado não lista formatos.
- Arquivos do app: log `%LOCALAPPDATA%\ytmusic-rs\ytmusic-rs.log` (`RUST_LOG=ytmusic_rs=debug`), banco `...\library.db`, offline `...\offline\<videoId>.m4a`, stream temporário `...\audio\` (limpo ao iniciar), sessão `%APPDATA%\ytmusic-rs\session.dat` (DPAPI).
- Args (`main.rs`): nenhum = app; `--login`; `--soak N`; `--login-webview <perfil>` (processo filho interno).
- Fixtures reais anônimas em `tests/fixtures/*.json`. Regerar: script Python buscando o endpoint e removendo `trackingParams`, `clickTrackingParams`, `accessibility*`, `menu`, `loggingContext`, `responseContext`, `frameworkUpdates`; URLs de telemetria viram exemplos.
- Git: repositório local (`main`); commits terminam com a linha `Co-Authored-By` da sessão.

## 2. Mapa de módulos e contratos

### `api/`
| Arquivo | Responsabilidade / onde mexer | Contratos |
|---|---|---|
| `innertube/client.rs` | Todo HTTP InnerTube. Novo endpoint = método aqui + parser com teste em fixture. | `InnerTube::new(http, hl, gl)`, `set_session(Option<Arc<Session>>)`, `logged_in()`, `http()`, `bootstrap()` (ytcfg: `clientVersion`, `VISITOR_DATA`, `jsUrl`). Leitura: `browse(&BrowseTarget)->Page`, `home(params)`, `browse_continuation(&Continuation)->PageChunk`, `search(q, params)->SearchResults`, `search_continuation`, `suggestions(input)`, `library(LibraryTab, LibrarySort)->Page`, `watch_queue(video?, playlist?, params?)->WatchQueue`, `watch_continuation(token)`, `watch_info(video, playlist?)->WatchInfo`, `lyrics(MPLY…)->Option<Lyrics>`, `related(MPTR…)->Related`, `player_meta(video)->PlayerMeta`, `account_info()`. Telemetria: `report_playback(&meta, cpn)`, `report_watchtime(&meta, cpn, secs, finished)`, `new_cpn()`. Mutações (exigem login, `require_auth`): `create_playlist`, `edit_playlist`, `add_to_playlist`, `remove_from_playlist(id, &[(videoId,setVideoId)])`, `delete_playlist`, `set_in_library`, `set_like(video, LikeStatus)`, `set_subscribed`. Internos: `post`/`post_as(ClientKind::{WebRemix,AndroidMusic})`, `auth_headers`, `signature_timestamp()` (baixa o player JS 1×), `stats_url()` (só `s./www.youtube.com/api/stats/{playback,watchtime}` → reescreve para music.youtube.com). |
| `innertube/parser.rs` | JSON → `models` (funções puras, testadas em fixtures). | `parse_page`, `parse_section`, `parse_item`, `parse_track_rows`, `parse_continuation`, `parse_search(_continuation)`, `parse_suggestions`, `parse_watch_queue`, `parse_watch_continuation`, `parse_watch_info(v, videoId)` (abas MPLY/MPTR, `likeStatus` por busca recursiva em `playerOverlays`, counterpart), `parse_lyrics_plain`, `parse_lyrics_timed`, `parse_related`, `parse_player_meta`, `playability_ok`, `parse_account`, `parse_created_playlist`, `mutation_ok`. |
| `innertube/{nav,context,auth_header}.rs` | Navegação tolerante (`nav`, `nav_str`, `nav_arr`, `text_of`, `first_entry`, `page_type`, `best_thumbnail`); `ClientConfig{client_version, visitor_data, player_js, hl, gl}`; `sapisid_hash(sapisid, origin, ts)`. | |
| `lrclib.rs` | Fallback de letras (`lrclib.net/api/get`, depois `/search` com duração ±5 s). UA genérico, só título/artista/álbum/duração saem. | `fetch(http, &Track)->Option<Lyrics>`, `parse_lrc(text)` |
| `mod.rs` | `build_http_client()` (rustls, pool 2), `USER_AGENT` (Chrome desktop). | |

### `audio/`
| Arquivo | Responsabilidade | Contratos |
|---|---|---|
| `controller.rs` | Tarefa tokio dona da fila: resolve, pré-carga gapless, rádio infinito, chips, Música↔Vídeo, offline-first, normalização, telemetria. Comportamento de reprodução = aqui. | `PlayerHandle::spawn(rt, api, resolver, offline, settings, repaint)`, `.send(PlayerCmd)`, `.view()->MutexGuard<PlayerView>`, `.engine()`, `.subscribe()->broadcast<PlayerEvent>`. `PlayerCmd::{PlayItem, PlayTarget, PlayTracks{tracks,start,shuffle,playlist_id}, PlayIndex, PlayNext, Enqueue, Remove, Move{from,to}, Next, Prev, ToggleShuffle, CycleRepeat, QueueChip(i), SwitchCounterpart, SetCounterpart{video_id,counterpart}, Settings}`. `PlayerEvent::{TrackChanged(Track), Stopped}`. `PlayerView{queue: Queue, loading, loading_more, chips, local, playlist_id, error:(seq,msg)}`. |
| `queue.rs` | Lógica pura da fila (testada). | `Queue{items, index, repeat}`: `set`, `current`, `remaining`, `auto_next` (respeita repetir), `manual_next/prev`, `insert_next`, `enqueue`, `remove` (nunca a atual), `move_item`, `set_shuffle` (embaralha só as próximas; desligar restaura a ordem), `replace_upcoming` (chips), `append` (dedupe). `Repeat::{Off,All,One}.cycle()`. `shuffle_in_place` (Fisher–Yates). |
| `engine.rs` | API do motor (lock-free via atômicos em `Shared`). | `AudioEngine::{load(id, MediaSource, hint, gain), preload(...), play_preloaded(id), clear_preload, stop, pause, resume, toggle_pause, seek, set_volume(0..1), status()->Status{state,position,duration}}`. `MediaSource::{Url, File}`. `AudioEvent::{Started, Finished, Error}`. `normalization_gain(lufs, on)` (ref. -14 LUFS, +4/-15 dB), `perceptual_gain` (50 dB log). |
| `decoder.rs` | Thread `ytm-decoder`: symphonia, seek nativo fMP4 + fallback por varredura, gapless (pending), ganho por faixa no `Chunk`. | `DecoderCmd`, `spawn` (crate) |
| `output.rs` | Thread `ytm-output` (rodio/cpal): reamostragem linear com estado, volume × ganho da faixa com rampa de 12 ms, `soft_limit` (joelho 0,9), libera o dispositivo após 5 s ocioso. | |
| `stream.rs` | Download por `Range` (2 MB) para arquivo temp + leitor `Read+Seek` bloqueante cancelável. `StreamFile::local(path)` = arquivo offline (não apaga). | |
| `resolver.rs` | yt-dlp + cache de URL (SQLite, chave `videoId` p/ Média, `videoId@high|low`). Anônimo primeiro; logado (stdin) se o erro exigir conta, ou direto em Alta com sessão (Premium → itag 141). Detecta runtime JS (`find_js_runtime`: deno > node) para `--js-runtimes`. | `Resolver::new(store)`, `resolve(video, AudioQuality, Option<&Session>)`, `invalidate`, `ytdlp_path` |

### Demais
| Módulo | Responsabilidade | Contratos |
|---|---|---|
| `offline/mod.rs` | Downloads (1 por vez, semáforo), índice SQLite, teto configurável (recusa, nunca apaga sozinho), `.part`→rename, limpa `.part` órfãos ao iniciar, LUFS gravado. | `Offline::new(store, dir, api, resolver, rt, repaint)->Arc`, `local_file(id)->Option<(PathBuf, lufs)>` (confere tamanho; corrige índice), `download(tracks, pin: Option<(id,título)>)`, `remove`, `unpin(id)->apagados`, `playlist_tracks`, `tracks`, `pinned`, `is_downloaded`, `is_pinned`, `status()->OfflineStatus`, `take_notices()`, `set_settings`. |
| `cache/store.rs` | SQLite único: `covers`, `stream_urls`, `search_history`, `tracks`, `plays`, `settings`, `offline_tracks`, `offline_playlists`, `offline_links`. | `settings()/save_settings`, `offline_*`, `cover_get/put` (LRU), `url_get/put/invalidate`, `search_add/history/remove`, `record_play` |
| `cache/{paths,url_cache}.rs` | Pastas (`config_dir`, `cache_dir`, `audio_tmp_dir`, `offline_dir`); TTL de URL (≤5 h, `expire=` − 10 min). | |
| `auth/` | `webview.rs` login efêmero (processo filho wry/tao, captura cookies HttpOnly), `import.rs` (Firefox nativo em memória; Chromium via yt-dlp + `shred`; cookies.txt), `session.rs` (`Session{cookies, created_at, source}`, `cookie_header`, `sapisid`, `save/load/delete`), `secure_store.rs` (DPAPI `protect/unprotect`). | |
| `ext/` | `trait Extension{name, on_player_event}`; `spawn_host(rx, exts)` em thread `ytm-ext`. `history.rs` grava plays locais. | |
| `models/mod.rs` | Tipos de domínio. | `Track{video_id,title,artist,album,duration,thumbnail,set_video_id,is_video,counterpart}` (`from_item`, `swapped`), `Counterpart{track, segments}` (`map_position`), `Segment`, `WatchQueue{tracks,chips,continuation,automix,playlist_id}`, `QueueChip`, `WatchInfo{lyrics_id,related_id,like_status,counterpart}`, `LikeStatus`, `Lyrics{lines,synced,source}` (`active_line`), `LyricLine`, `Related{sections,about}`, `PlayerMeta{loudness_lufs,playback_url,watchtime_url}`, `AudioQuality::{High,Medium,Low}`, `Settings{quality,normalize,report_history,offline_limit_mb}`, `Page/Section/MediaItem/PlayTarget/BrowseTarget/Continuation/Chip`, `LibraryTab` (+`Downloads`, `is_local`), `LibrarySort`, `Privacy`. |
| `util/` | `redact.rs` (`redact`, `error(&anyhow)`), `validate.rs` (`is_video_id`, `is_safe_token`, `is_allowed_image_url`, `is_allowed_stream_url`), `sysinfo.rs` (`process_memory`, `CountingAlloc` = `#[global_allocator]` em `main.rs`, `rust_heap_bytes`, `process_heap`). | |
| `live_auth.rs` | Testes `#[ignore]` com a conta real; todos desfazem o que mudam: Início + Biblioteca, like→dislike→neutro conferido no `next`, playlist temporária (criar/adicionar/renomear/remover/excluir em guarda), salvar/remover álbum, telemetria→topo do Histórico, Música↔Vídeo (dados) e **ponta a ponta no controlador** (motor real, volume 0). | |

### `ui/` (egui 0.31)
| Arquivo | Responsabilidade |
|---|---|
| `app.rs` | `YtmApp`: serviços, `AppMsg` (std mpsc) dos `spawn`, `handle_action`, mutações, painel (watch_info/letras/relacionados sob demanda), downloads, Configurações, layout, soak. `fetch_lyrics` (oficial → LRCLIB) e `all_tracks` (para fixar). |
| `actions.rs` | `enum Action` (tudo que telas emitem). Nova interação = variante + braço em `handle_action`. |
| `router.rs` | `Route::{Home, Explore, Browse, Search, Library(tab)}`, `Nav` (pilha 24; 5 atrás com dados), `PageState`. Nova tela = `Route` + `YtmApp::load_state` + `pages/`. |
| `pages/` | `feed`, `detail` (artista, álbum/playlist + `virtual_track_list`, botão ⬇ fixar), `search`, `library` (abas + Downloads). `Ctx{thumbs, offline, playing, logged_in}`. |
| `panel.rs` | Painel direito (380 px) com abas A SEGUIR / LETRAS / RELACIONADOS; `PanelState`, `Load<T>`; letra sincronizada com auto-scroll, clique → `SeekTo`, rolagem manual pausa o acompanhamento. |
| `queue.rs` | Aba A seguir: capa, chips, lista virtualizada, arrastar para reordenar, menu (remover). |
| `player_bar.rs` | Barra: progresso, controles, Gostei/Não gostei, seletor Música\|Vídeo, aleatório, repetir, volume, painel. `BarState`, `PlayerAction`. |
| `widgets.rs` | Cards, linhas, `track_row`, menus (`song_menu_items` com `RowExtra::{None, OwnedPlaylist, Downloaded}`; "Iniciar rádio" = `song_radio`/`item_radio`), `virtual_rows`, `sections`. |
| `dialogs.rs` | Modais de playlist + `Dialog::Settings` (qualidade, normalização, histórico da conta, limite offline). |
| `theme.rs` | **Todas** as cores/fontes. `font/font_bold` encaixam em 9 tamanhos. |
| `thumbs.rs`, `search_bar.rs`, `sidebar.rs`, `login.rs`, `soak.rs` | Texturas LRU, busca com autocomplete, lateral, modal de login, modo soak. |

## 3. Concorrência e estado

```
egui (thread principal) ── Action ──> YtmApp::handle_action
 │  spawn(tokio, 2 workers) ─> InnerTube / yt-dlp / LRCLIB ─ AppMsg (std mpsc) + request_repaint ─┘
 │  PlayerCmd (tokio mpsc) ─> Ctl (tarefa tokio: Queue, resolve, pré-carga, rádio, chips, telemetria)
 │       │   └─ spawn: offline.local_file → senão join(resolver.resolve, api.player_meta ≤1,5 s)
 │       └─ AudioEngine (crossbeam) ─> ytm-decoder ─ Chunk{gain} (bounded 32 ≈3 s) ─> ytm-output (cpal)
 │                                 <── AudioEvent (tokio mpsc) ──┘
 │  PlayerView: Arc<Mutex> (UI lê/clona por frame)
 ├─ PlayerEvent (broadcast) ─> ytm-ext (extensões)
 └─ Offline (Arc): tarefas tokio + Semaphore(1) ─> download Range ─> SQLite; avisos via take_notices + repaint
SQLite: um Connection atrás de Mutex no Store (capas, URLs, histórico, settings, offline)
```

- Trocar de tela: `PageState::suspend()` aborta o HTTP; `ThumbCache::cancel_pending()`.
- Fila avança, estende rádio e pré-carrega minimizado (sem repaint). UI minimizada não desenha.
- Faixa atual mudou → `watch_info` (avaliação, abas, counterpart → `PlayerCmd::SetCounterpart`); letras/relacionados só ao abrir a aba.
- Rádio infinito: com ≤3 faixas restantes (e repetir ≠ fila) busca `continuation` → `automix` → automix descoberto pela playlist de origem (`PlayTracks.playlist_id`).
- Música↔Vídeo: `Track::swapped` troca a faixa, `map_position` calcula a posição, `pending_seek` aplica após `load`.
- Telemetria: `Started` → `stats/playback` (precisa de `PlayerMeta` do slot); troca/fim → `stats/watchtime` (segundos ouvidos). Só logado e com "Registrar histórico" ligado.

## 4. Restrições e decisões críticas

- **Áudio: só AAC-LC em M4A.** symphonia não decodifica Opus; no HE-AAC (itag 139) decodifica só o núcleo LC a 22,05 kHz sem SBR (sem erro nem distorção de tempo, mas banda ~11 kHz) — medido em `live_quality_decode`. Por isso: Alta = `141/…/140` (256 kbps; só aparece logado em conta Premium, via sessão no stdin + runtime JS), Média = 140, **Economia = menor AAC-LC disponível** (no YouTube hoje também é o 140). Download em arquivo temp (RAM constante), gapless via pré-carga no decoder.
- **Normalização**: LUFS = `trackAbsoluteLoudnessLkfs` ou `loudnessDb + loudnessTargetLkfs` (sem alvo: −14). Ganho para −14 LUFS, máx. +4 dB/−15 dB, limitador suave. `loudnessDb` sozinho é relativo ao alvo de −7 LKFS das respostas de 2026 (por isso não usar "atenua só se > 0").
- **Memória**: janela eframe vazia com OpenGL = ~130 MB no driver NVIDIA (Vulkan ~309 MB). Minimizado: `SetProcessWorkingSetSize(-1,-1)` + `thumbs.clear()` → ~11 MB WS. Renderer = glow.
- **Limites**: texturas LRU 80 (`thumbs::MAX_TEXTURES`, não despeja o visível); capas 250→200 MB; pilha 24 telas (5 com dados); histórico de buscas 200; PCM ~3 s; offline padrão 4 GB (configurável); um download offline por vez; `all_tracks` até 2000 faixas.
- **Tipografia**: 9 tamanhos fixos (`theme::SIZES`). Tamanhos soltos incham o atlas (WS 163→105 MB). Nunca `FontId::new` arbitrário; use `theme::font*`.
- **Cores**: só constantes de `theme.rs` (superfícies, texto, `ON_LIGHT/ON_DARK`, camadas translúcidas `ROW_HOVER`…). Base para o futuro sistema de temas.
- **Repaint reativo**: tocando 500 ms; letra sincronizada visível 150 ms; arrastando seek 16 ms; download ativo 1 s; minimizado nada.
- **Testes de UI**: `egui_kittest` (liga `accesskit`; `eframe` em dev-deps também). Widgets desenhados à mão expõem rótulo via `widget_info`. Spinners repintam sempre: use `run_steps`, não `run`. Cliques por PostMessage não servem.
- **egui 0.31** (há 0.37): migrar exige revisar `Modal`, `menu_button`, `UiBuilder`, `CornerRadius`, `popup_below_widget`.

## 5. Segurança (regras)

- Sessão só em disco via DPAPI (`secure_store`) com entropia própria; JSON zerado (`zeroize`); `StoredCookie` com `Debug` manual e zera no `Drop`. `--login` imprime só contagem/origem.
- Nada de cookies/`SAPISIDHASH`/query de URL em logs, toasts ou erros: `util::redact::error(&e)`; reqwest com `.without_url()`.
- **yt-dlp**: `--ignore-config`, `--`, só videoId validado, URL de saída HTTPS googlevideo. Sem cookies por padrão. Se o erro exigir conta (`needs_auth`: idade, bot, Premium, privado), nova tentativa com `--config-locations -` e **stdin** = `--add-headers 'Cookie:…'` (aspas simples; recusa `'`/quebra de linha), URL `www.youtube.com` (o yt-dlp escopa o Cookie ao host), buffer zerado após escrever. **Nunca `--cookies -`**: no yt-dlp 2026.11.23 não lê stdin e grava o jar em texto num arquivo `-`. Nunca passar `-v` com cookies (o debug imprime o stdin). Desde o yt-dlp 2025.11 os clientes que aceitam cookies exigem runtime JS (EJS): sem deno/node o modo logado volta "The page needs to be reloaded"/sem formatos; com `--js-runtimes node:<caminho>` lista 140/141.
- Telemetria só para `s./www.youtube.com/api/stats/{playback,watchtime}` reescrito para music.youtube.com. LRCLIB recebe só metadados da faixa.
- Miniaturas só de CDNs permitidos; chaves de capa SHA-1; arquivos offline nomeados pelo videoId validado.
- Mutações exigem login, validam ids e títulos (`<`/`>` proibidos, máx. 150).
- `.gitignore` cobre `*.db*`, `session.dat`, cookies, `*.m4a`, `*.part`, logs, scratchpad.

## 6. Contrato InnerTube (`WEB_REMIX`)

- `POST https://music.youtube.com/youtubei/v1/{endpoint}?prettyPrint=false`, corpo `context.client{clientName: WEB_REMIX, clientVersion, hl, gl, visitorData, platform: DESKTOP}`.
- `clientVersion`/`VISITOR_DATA`/`jsUrl` do `ytcfg` de music.youtube.com; fallback `1.YYYYMMDD.01.00`.
- Headers: `X-Youtube-Client-Name: 67`, `X-Youtube-Client-Version`, `Origin`/`X-Origin`, `X-Goog-Visitor-Id`, `Cookie`; logado: `Authorization: SAPISIDHASH <ts>_<sha1("<ts> <SAPISID> https://music.youtube.com")>` + `X-Goog-AuthUser: 0`. Anônimo: `Cookie: SOCS=CAI`.
- **`player`** só responde `OK` com `playbackContext.contentPlaybackContext.signatureTimestamp` (extraído de `signatureTimestamp:NNNNN` no player JS `jsUrl`); sem ele: `UNPLAYABLE "A página precisa ser atualizada"`. Usado só para `playerConfig.audioConfig` e `playbackTracking.videostats{Playback,Watchtime}Url` (stream vem do yt-dlp).
- **Telemetria**: GET da URL com `ver=2&c=WEB_REMIX&cver&cpn` (+ `st=0&et&cmt&state&final=1` no watchtime), cookies e SAPISIDHASH. `cpn` = 16 chars base64url por reprodução.
- **`next`** `{videoId?, playlistId (RDAMVM<id> = rádio da faixa), params?, isAudioOnly, enablePersistentPlaylistPanel, tunerSettingValue: AUTOMIX_SETTING_NORMAL, watchEndpointMusicSupportedConfigs}` → `…watchNextTabbedResultsRenderer.tabs`: [0] `musicQueueRenderer{content.playlistPanelRenderer{contents, playlistId, continuations[0].nextRadioContinuationData.continuation}, subHeaderChipCloud.chipCloudRenderer.chips[].chipCloudChipRenderer.navigationEndpoint.queueUpdateCommand.fetchContentsCommand.watchEndpoint{playlistId, params}}`; abas com `browseEndpoint.browseId` `MPLYt…` (letras) e `MPTRt…` (relacionados). Itens: `playlistPanelVideoRenderer`; com versão vinculada `playlistPanelVideoWrapperRenderer{primaryRenderer, counterpart[0]{counterpartRenderer, segmentMap.segment[]{primaryVideoStartTimeMilliseconds, counterpartVideoStartTimeMilliseconds, durationMilliseconds}}}` (não aparece para visitante); fim de álbum: `automixPreviewVideoRenderer…watchPlaylistEndpoint{RDAMPL<id>, params}`. Avaliação: `playerOverlays…likeStatusEntity.likeStatus` (ou `likeButtonRenderer.likeStatus`). Continuação do rádio: `next {continuation}` → `continuationContents.playlistPanelContinuation`. `musicVideoType`: ATV = música, OMV/UGC = vídeo.
- **Letras**: `browse {browseId: MPLY…}` com cliente `ANDROID_MUSIC 7.21.50` (anônimo) → `contents.elementRenderer…timedLyricsModel.lyricsData.timedLyricsData[]{lyricLine, cueRange.startTimeMilliseconds}` (`sourceMessage`); sem `cueRange` = não sincronizada. `WEB_REMIX` → `sectionListRenderer.contents[].musicDescriptionShelfRenderer.description` (texto). Estratégia: oficial sincronizada → LRCLIB sincronizada → oficial texto → LRCLIB texto.
- **Relacionados**: `browse {MPTR…}` → `sectionListRenderer.contents`: carrosséis (Talvez você também goste, Playlists recomendadas, Outras apresentações, Artistas parecidos) + `musicDescriptionShelfRenderer` (Sobre o artista).
- browseIds: `FEmusic_home` (+params do chip), `FEmusic_explore`, `FEmusic_charts`, `FEmusic_moods_and_genres(_category)`, `FEmusic_new_releases(_albums|_videos)`, artista `UC…`, álbum `MPREb_…`, playlist `VL…`, curtidas `VLLM`, `FEmusic_liked_playlists`, `FEmusic_liked_albums`, `FEmusic_library_corpus_track_artists`, `FEmusic_history`. Ordenação: A–Z `ggMGKgQIARAA`, Z–A `ggMGKgQIARAB`, recentes `ggMGKgQIABAB`.
- Continuações de `browse`/`search`: clássica `nextContinuationData.continuation` → `?ctoken=&continuation=&type=next` → `continuationContents.{sectionListContinuation|musicShelfContinuation|gridContinuation}`; 2025 `continuationItemRenderer…continuationCommand.token` → corpo `{"continuation": t}` → `onResponseReceivedActions[0].appendContinuationItemsAction.continuationItems`.
- Busca: `search {query, params?}`; Todos = `musicCardShelfRenderer` + `itemSectionRenderer`; filtros = params dos chips. Sugestões: `music/get_search_suggestions {input}`.
- Mutações: `playlist/create {title, description, privacyStatus, videoIds?}`, `browse/edit_playlist {playlistId, actions:[ACTION_SET_PLAYLIST_NAME|DESCRIPTION|PRIVACY, ACTION_ADD_VIDEO{addedVideoId}, ACTION_REMOVE_VIDEO{removedVideoId,setVideoId}]}`, `playlist/delete`, `like/like|dislike|removelike {target:{videoId|playlistId}}`, `subscription/subscribe|unsubscribe {channelIds}`. `setVideoId` = `playlistItemData.playlistSetVideoId`.

## 7. Medições

- Soak fase 2 (10 ciclos): WS 101–109 MB, privado 121–132 MB, ciclo 2→10 privado −2,4 MB; texturas 80.
- Soak fase 3 (release, 10 ciclos × 33 passos; cada ciclo toca uma faixa a volume 0, aplica chip, carrega letra sincronizada e 5 seções de relacionados, abre Downloads e Configurações — todas as evidências `true` em todos os ciclos): texturas 80; **heap vivo do Rust 10,3–10,5 MB (+0,0 MB)**; heap do processo alocado 15,5–15,7 MB (estável), comprometido 31→47 MB até o ciclo 6 e estável depois; privado 112→122 MB acompanhando o comprometido (ciclos 6–10: 120,5→122,0). Conclusão: **sem vazamento**; o crescimento inicial é fragmentação do heap do Windows por alocações grandes e transitórias (JSON de 300 KB do `next`, blocos de download), que converge. WS dessa execução ~50–60 MB (janela em segundo plano); com a janela em foco o WS fica ~105–116 MB (driver).
- Método: `soak-report.txt` traz heap Rust (`util::sysinfo::CountingAlloc`, alocador global com 2 atômicos) e `HeapSummary` do heap padrão. Heap Rust estável + comprometido crescendo = fragmentação; heap Rust crescendo = vazamento no app; ambos estáveis e privado crescendo = memória nativa (driver/COM/SQLite).
- Abrir/fechar o dispositivo de saída 60× (`live_output_reopen_memory`): privado estável (2,6→2,7 MB).
- Conta real (29/11/2026, `live_auth`, 8/8): Início 3 seções + 11 chips na 1ª página; Biblioteca carrega as 5 abas (Álbuns vazia na conta → validada salvando/removendo um álbum: 0→1→0); like/dislike/removelike refletidos no `next`; `stats/playback`+`watchtime` aceitos e a faixa no topo do Histórico em ~5 s; playlist temporária completa e excluída; fila logada traz `playlistPanelVideoWrapperRenderer` (16–20 de 50 com versão vinculada); alternância no controlador 60,0 s → 61,5 s (mapa esperava 61,2 s) em ~3 s; yt-dlp logado via stdin: Média 140, Alta 141, nenhum arquivo criado.

## 8. Roadmap

- [x] Fase 1: login efêmero + DPAPI, InnerTube, Início, motor gapless, player.
- [x] Fase 2: chips, Explorar, artista/álbum/playlist, busca completa, biblioteca, mutações, LRU 80 + capas SQLite, redaction, extensões, `--soak`.
- [x] Fase 3: fila dinâmica (rádio infinito, automix, chips, reordenar, aleatório, repetir), painel A seguir/Letras (oficial + LRCLIB)/Relacionados, Música↔Vídeo, Gostei/Não gostei, telemetria de reprodução, yt-dlp com cookies via stdin, modo offline, normalização, qualidade, cores em `theme.rs`, `--login`, git.
- [ ] Fase 4: integração nativa com o SO (`souvlaki`: SMTC/teclas de mídia), bandeja do sistema com 0% GPU, atalhos globais, auditoria final (segurança/memória).
- [ ] Backlog: Sistema de Temas Customizáveis (paleta em runtime sobre `theme.rs`), Discord RPC, equalizador (estágio no `Consumer`), fonte CJK opcional, migração egui 0.37.
