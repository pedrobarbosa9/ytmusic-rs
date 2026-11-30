---
name: security-audit
description: Checklist de auditoria de segurança do ytmusic-rs (cargo audit, varredura de redaction em logs e erros, ACL/DPAPI dos segredos, testes de allowlist/TLS/OAuth loopback e conferência do histórico Git antes de push). Use antes de uma release ou push, ao revisar mudanças em auth/api/nightbot/os/util, ou quando o usuário pedir uma auditoria de segurança.
---

# Auditoria de segurança do ytmusic-rs

Regras de referência: `docs/ai/technical-map.md` §8 (leia com `offset`/`limit`) e `.claude/rules/security.md`. Rode em PowerShell na raiz do repositório. É só leitura e testes: não altere arquivos do usuário. No fim, reporte cada item como ok / achado (com arquivo:linha) / não verificado.

## 1. Dependências
```powershell
cargo audit
```
- Compare com o quadro conhecido (§8): `quick-xml` 0.30 (RUSTSEC-2026-0194/0195) e os `unmaintained`/`unsound` só via `accesskit_unix`/`zbus`/`glib` (Linux); no Windows só `ttf-parser`.
- Para cada advisory novo, confira se chega ao alvo: `cargo tree -i <crate> --target x86_64-pc-windows-msvc` (vazio = fora do alvo).
- Confira no `Cargo.toml` que o `reqwest` continua com `rustls-tls` (sem `native-tls`, sem `system-proxy`).

## 2. Padrões proibidos no código
Use `Grep` em `src/` (ou `rg -n`); cada ocorrência precisa de justificativa:
- `danger_accept_invalid`, `no-check-certificates`, `http://` fora de loopback/testes.
- `cmd /C`, `cmd.exe`, `powershell` em `Command::new`, `Command::new("` com caminho relativo.
- `--cookies` (proibido; cookies só por stdin), `"-v"` em chamadas do yt-dlp com sessão.
- `contains(`/`starts_with(`/`ends_with(` aplicados a host ou URL em decisões de allowlist (o certo é `util::validate::https_host`).
- `..Default::default()` em `NightbotAuth`, `NightbotPanel`, `TokenSet`, `StoredCookie`.

## 3. Redaction em logs e erros
- Macros de log (`info!`, `warn!`, `error!`, `debug!`, `trace!`), `format!` de erro e toasts que incluam cookie, token, secret, `sapisid`, `authorization`, `code`, URL completa ou `{:?}` de struct com segredo: precisam passar por `util::redact::error`/`redact` ou `util::net::friendly*`.
- `reqwest::Error` exibido sem `.without_url()`.
- `Debug` derivado (`#[derive(Debug)]`) em struct com segredo (o certo é `Debug` manual).
- Testes: `cargo test util::redact` e `cargo test util::net`.
- Log real (se existir): procure em `%LOCALAPPDATA%\ytmusic-rs\ytmusic-rs.log` os padrões `SAPISID`, `__Secure-`, `Bearer `, `access_token`, `refresh_token`, `client_secret`, `code=`, `expire=`, endereços IP. Mostre só a contagem e a linha redigida, nunca o valor.

## 4. Segredos em disco (DPAPI + ACL)
```powershell
cargo test auth::secure_store
foreach ($f in "$env:APPDATA\ytmusic-rs\session.dat", "$env:APPDATA\ytmusic-rs\nightbot.dat", "$env:APPDATA\ytmusic-rs") {
  if (Test-Path $f) { (Get-Acl $f).Sddl }
}
```
- SDDL esperada: `D:P(A;;FA;;;<SID do usuário>)(A;;FA;;;SY)` (pasta com `OICI`), sem herança e sem outras entradas.
- Os `.dat` não podem conter texto puro: `Select-String -Path <arquivo> -Pattern 'SAPISID|access_token' -Quiet` precisa dar `False`.
- `cache\import` e perfis `%TEMP%\ytmusic-rs-login-*` não devem sobrar após o app fechar.

## 5. Allowlists, TLS e OAuth loopback
```powershell
cargo test util::validate
cargo test nightbot::oauth
cargo test nightbot_oauth_loopback
cargo test qa_
cargo test retry
cargo test live_tls -- --ignored --nocapture     # rede: badssl expirado/autoassinado/raiz desconhecida recusados
```
- Confira que continuam cobertos: `Host` de loopback forjado (`127.0.0.1.evil.com`, `evil.com@127.0.0.1`, `[::ffff:127.0.0.1]`, Host duplicado), `state` forjado só esgota o prazo, redirect para host fora da allowlist vira erro, `music.youtube.com` aceito em imagens só com `/image/…`.

## 6. Histórico Git antes do push
```powershell
git status --short
git log --format="%h %ae %s" origin/main..HEAD
git diff --stat origin/main..HEAD
git diff origin/main..HEAD | Select-String -Pattern 'SAPISID|__Secure-|Bearer [A-Za-z0-9]|access_token"?\s*[:=]\s*"?[A-Za-z0-9]|refresh_token"?\s*[:=]\s*"?[A-Za-z0-9]|client_secret"?\s*[:=]\s*"?[A-Za-z0-9]|BEGIN (RSA|OPENSSH|PRIVATE)'
git ls-files | Select-String -Pattern '\.(dat|db|sqlite|log|m4a|part)$|cookies|settings\.local\.json|soak-report'
```
- Todo commit novo com a identidade noreply do repositório (nunca e-mail pessoal).
- Nenhum arquivo de sessão, banco, cookie, log, dump de `YTM_DUMP_DIR`, fixture com dados de terceiros ou `.claude/settings.local.json`.
- Fixtures novas em `tests/fixtures/` limpas (sem `trackingParams`, `clickTrackingParams`, `menu`, e-mails/telefones de terceiros).
- Achou segredo já commitado: pare, avise o usuário e não faça push (reescrever histórico e revogar a credencial é decisão dele).

## 7. Relatório
Resumo em pt-BR: itens ok, achados com arquivo:linha e severidade, e o que não foi verificado (ex.: testes ao vivo sem rede). Se a auditoria for de release, registre a data e o resultado do `cargo audit` no §8 do mapa técnico.
