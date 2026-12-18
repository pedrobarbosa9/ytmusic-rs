---
paths:
  - "src/auth/**/*.rs"
  - "src/api/**/*.rs"
  - "src/nightbot/**/*.rs"
  - "src/os/**/*.rs"
  - "src/util/redact.rs"
  - "src/util/validate.rs"
  - "src/util/net.rs"
  - "src/util/fsx.rs"
  - "src/audio/resolver.rs"
  - "src/audio/stream.rs"
  - "src/ext/obs.rs"
  - "src/update/**/*.rs"
---

# Regras de segurança

Detalhes e histórico: `docs/ai/technical-map.md` §8 (segurança) e §7 (VPN/proxy, Firefox, yt-dlp). Leia só a seção com `offset`/`limit`. Checklist completo: skill `security-audit`.

## TLS e URLs
- Nunca relaxar a validação de certificados: `reqwest` com `rustls-tls` + `webpki-roots` (raízes Mozilla), `https_only(true)`; proibido `danger_accept_invalid_certs`/`_hostnames`, recurso `native-tls`/`system-proxy` sem análise, e `--no-check-certificates` no yt-dlp.
- Allowlists só com parser real de URL (`util::validate::https_host`, WHATWG): `is_allowed_redirect`, `is_allowed_image_url`, `is_allowed_stream_url`. Nunca `contains`/`starts_with`/corte de string em host.
- Redirects só para os hosts da allowlist (HTTPS), máx. 5; a API do Nightbot não redireciona. Um 3xx recusado é erro, nunca resposta vazia válida.
- Corpo de resposta de terceiro com teto (`util::net::read_capped`: LRCLIB 4 MB, Nightbot 2 MB, GitHub 512 KB); o prazo da requisição sozinho não limita memória.
- Novas tentativas só em operações idempotentes (`retry::send(req, idempotent)`; `playlist/create`, `browse/edit_playlist` e `feedback` nunca repetem); nunca repetir por erro de certificado.

## Atualizador (`src/update/`, v1.4)
- Download só por `update::client()`: HTTPS, cada salto em `validate::is_allowed_update_download` (asset do próprio repositório em `github.com` + CDNs `UPDATE_CDN_HOSTS`, hosts exatos), tamanho exato do anunciado. Nunca ampliar a allowlist por sufixo de domínio.
- SHA-256 do arquivo **em disco** comparado com `update::ct_eq` (tempo constante) com o `.sha256` oficial — e o `digest` da API quando houver — **antes** de extrair; divergência apaga a pasta da versão.
- Extração só por `update::zip::extract` (Zip Slip, links/reparse, limites, CRC, `create_new` em pasta nova); instala só `PACKAGE_FILES`; troca com `.new`/`.old` e rollback, sem seguir link/junção; reinício só por caminho absoluto.
- v2.0.1: verificador com cliente próprio (`api::github::client`: sem cookies, `Referer` nem redirecionamento). API com 403/429 (limite por IP) → página `releases/latest` (`is_allowed_update_page_url` exata); do 302 só o `Location`, aceito na **mesma origem** e no caminho exato `/releases/tag/<tag>`, nunca seguido. Release sem tamanho da API mantém os tetos e o `.sha256` obrigatório. Falha HTTP = `HttpFailure` (etapa, status, host — domínio; IP só loopback —, código do CDN validado) e texto por `github::user_message`; nunca caminho, query assinada, corpo (o 403 da API traz o IP do usuário) nem `net::friendly` (fala do YouTube).

## Tradução de letras e vídeo (v2.1.0)
- Tradução só por `api::lyrics_alt::AltProvider`: cliente próprio sem cookies, `Referer` nem redirecionamento, host e caminho exatos (`validate::is_allowed_translate_url` = `https://api.mymemory.translated.net/get`), corpo ≤ 512 KB. Vai só o texto dos versos; erro sempre `.without_url()` (os versos estão na query). 429/403 descansa 15 min e cota esgotada 4 h: nunca insistir nem disfarçar o cliente. Provedor que responde com página antirrobô (o `gtx` do Google, 17/12/2026) não entra.
- Vídeo só por `video::Source`: formatos do yt-dlp com os mesmos argumentos seguros do áudio, bytes por `is_allowed_stream_url` + `Range` com teto (`fmp4::MAX_SEGMENT_BYTES`). Todo tamanho, deslocamento e contagem do MP4 é conferido antes de usar (`v210_fmp4_hostile_files`); `unsafe` só em `video/mf.rs` (Media Foundation/D3D11), com a área do buffer conferida em `Layout`.
- `os::icu` carrega `icu.dll` só do System32.

## Logs e mensagens
- Nunca registrar cookies, `SAPISID`/`SAPISIDHASH`, `Bearer`, access/refresh token, `client_secret`, código OAuth, query de URL, IP ou credencial de proxy — em log, toast, erro, `Debug` ou panic.
- Erros vão por `util::redact::error(&e)`; reqwest com `.without_url()`; UI usa `util::net::friendly`/`friendly_err`. Headers `Cookie`/`Authorization` com `set_sensitive`.
- Structs com segredo têm `Debug` manual sem os valores.

- v1.8.0: `state` do OAuth só do gerador do sistema (`BCryptGenRandom`; fora do Windows `/dev/urandom`); falhou = erro, nunca "fonte alternativa". Redirect `[::1]` escuta só em IPv6 (`LoopHost::V6`), `127.0.0.1` só IPv4, `localhost` IPv4 + `[::1]` opcional.

- v2.0: escopos do Nightbot `commands`/`channel_send` só com reconexão pedida pelo usuário; 403 nesses endpoints = `NbError::Scope` (aviso), nunca `Unauthorized`.

## Segredos em disco e memória
- Sessão e token do Nightbot só via DPAPI (`secure_store::protect_with`, entropias separadas `ytmusic-rs/session/v1` e `ytmusic-rs/nightbot/v1`); gravação só por `secure_store::write_private` (`.tmp` criado já com a ACL → `rename`).
- v1.5: pasta ou arquivo sensível novo nasce restrito — `create_private_dir` (`CreateDirectoryW` com descritor) e `create_private_file` (`CreateFileW` + `CREATE_NEW` com descritor). Nunca `create_dir_all`/`File::create` seguido de "restringir depois" (o processo pode morrer no meio, como no `--login` antigo). `config_dir()` já cria a pasta assim; o `--login` usa `session::save_login` (endurece os antigos antes).
- ACL protegida `D:P(A;;FA;;;<SID>)(A;;FA;;;SY)` em `session.dat`, `nightbot.dat`, pasta de configuração, perfil do WebView2 e `cache\import`; arquivos antigos endurecidos na abertura (`harden_stored_files`).
- `zeroize`/`Zeroizing` em tokens, cookies, corpo da resposta de token e código OAuth; structs com segredo zeram no `Drop` (não use `..Default::default()`). Campos secretos do egui: histórico de desfazer zerado a cada frame.
- Cópias do Firefox: `create_new` + ACL, sobrescritas com zeros e apagadas (`-wal/-shm/-journal` também) com sucesso ou erro.

## Processos e sistema
- Subprocessos só `Command::new(<caminho absoluto>)` com argumentos em array; nunca `cmd /C`/shell. yt-dlp: `--ignore-config`, `--`; cookies só por stdin (`--config-locations -`), nunca `--cookies` nem `-v` com cookies.
- Navegador só por `ShellExecuteW("open", <URL oficial validada>)`.
- Registro só em `HKCU\...\Run` com `"<exe absoluto>" --tray` validado; atalho `.lnk` só na pasta Programas do usuário, recusando destino que é link simbólico.
- Escritas em pastas acessíveis a outros programas (OBS, temas) nunca seguem link simbólico (`util::fsx`, `symlink_metadata`).
- Mutações exigem login e validam ids (`is_video_id`, `is_safe_token`) e títulos (`<`/`>` proibidos, ≤ 150).

## Servidor local do OBS (`src/ext/obs_server.rs`, v1.7)
- Opcional e desligado por padrão; bind só `127.0.0.1` (nunca `0.0.0.0`/`::`), peer conferido como loopback, exatamente um `Host` = `127.0.0.1:<porta>`/`localhost:<porta>` (senão 421: DNS rebinding).
- Só `GET`/`HEAD` sem corpo, caminhos exatos, pedido ≤ 8 KB com prazo **total** de 3 s (não por leitura), ≤ 8 conexões; nada da requisição volta na resposta e nenhuma rota escreve.
- Toda resposta com `Cache-Control: no-store`, `nosniff`, `no-referrer` e CSP (`default-src 'none'`; script/estilo do overlay por hash); nunca `Access-Control-Allow-Origin`. Só metadados da faixa e "pedido por" no JSON.

## Validação
- `cargo test` (inclui `qa_` com JSON hostil, `util::redact`, `util::validate`, `auth::secure_store`, `nightbot::oauth`) e `cargo clippy --all-targets -- -D warnings`. TLS ao vivo: `cargo test live_tls -- --ignored --nocapture`.
