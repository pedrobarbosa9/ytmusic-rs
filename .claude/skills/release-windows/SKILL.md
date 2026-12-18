---
name: release-windows
description: Empacota e publica uma release Windows do ytmusic-rs (testes, clippy, build com CRT estático e Discord App ID embutido, package-windows.ps1, conferência de DLLs e SHA-256, tag anotada e gh release create). Use quando o usuário pedir para gerar o pacote, fechar uma versão ou publicar uma release.
---

# Release Windows do ytmusic-rs

Fluxo completo de uma versão `vX.Y.Z`. Rode em PowerShell na raiz do repositório. Push, tag remota e `gh release create` são ações públicas: execute-as só se o usuário pediu a publicação (senão pare antes e pergunte). Detalhes de ambiente: `docs/ai/technical-map.md` §1; medições anteriores: §9.

## 0. Pré-condições
- Branch `main`, árvore limpa (`git status --short` vazio), `git pull --ff-only` feito.
- `version` do `Cargo.toml` = `X.Y.Z` e `Cargo.lock` atualizado (`cargo build` após a troca). A versão vira `FileVersion`/`ProductVersion` do exe e o nome do zip.
- README (novidades) e `docs/ai/technical-map.md` (§2 linhas, §3 contratos, §10 roadmap) atualizados para a versão.
- Toolchain: rustup MSVC, VS Build Tools 2022 com C++, Windows SDK e "C++ CMake tools" (libopus). `.cargo/config.toml` já liga `+crt-static` e aponta o `CMAKE`.
- Rode a skill `security-audit` antes de publicar.

## 1. Qualidade
```powershell
cargo clippy --all-targets -- -D warnings
cargo test
cargo build --release --no-default-features
```
Tudo precisa passar (anote "N ok, M ignorados" do `cargo test`). Testes ao vivo recomendados (rede/yt-dlp/áudio; não use os `live_auth*` sem o usuário pedir, mexem na conta real):
```powershell
cargo test live_controller -- --ignored --nocapture --test-threads=1
cargo test live_qa -- --ignored --nocapture --test-threads=1
```

## 2. Pacote
O ID do Discord **precisa** estar no ambiente (embutido via `option_env!`); sem ele o Rich Presence volta a exigir ID próprio.
```powershell
$env:YTMUSIC_DISCORD_APP_ID = "1576937265693855836"
powershell -ExecutionPolicy Bypass -File scripts\package-windows.ps1
```
O script compila `--release --target x86_64-pc-windows-msvc` (CRT estático pelo `.cargo/config.toml`), baixa `yt-dlp.exe` e `deno.exe` das releases oficiais no GitHub conferindo SHA-256 (e Authenticode do deno), gera `THIRD_PARTY_NOTICES.txt` (inclui o COPYING do libopus e o aviso do mecab-ipadic, `assets/ja-readings.NOTICE.txt`) e produz `dist\ytmusic-rs-vX.Y.Z-windows-x64.zip` + `.zip.sha256`. Opções: `-SkipBuild`, `-YtDlpTag <tag>`, `-DenoTag <tag>`.

## 3. Conferências do binário e do pacote
```powershell
$exe = "target\x86_64-pc-windows-msvc\release\ytmusic-rs.exe"
$dumpbin = Get-ChildItem "${env:ProgramFiles(x86)}\Microsoft Visual Studio\2022\BuildTools\VC\Tools\MSVC\*\bin\Hostx64\x64\dumpbin.exe" | Select-Object -Last 1
& $dumpbin.FullName /DEPENDENTS $exe
```
- Só DLLs do sistema (KERNEL32, USER32, ADVAPI32, …). **Nada** de `vcruntime140.dll`, `msvcp140.dll` ou `api-ms-win-crt-*` — se aparecer, o `+crt-static` não foi aplicado.
```powershell
findstr /m 1576937265693855836 $exe                      # ID do Discord embutido (precisa imprimir o caminho)
(Get-Item $exe).VersionInfo | Select-Object FileVersion, ProductVersion
$zip = Get-ChildItem dist\ytmusic-rs-v*-windows-x64.zip | Sort-Object LastWriteTime | Select-Object -Last 1
$expected = (Get-Content "$($zip.FullName).sha256").Split(' ')[0]
(Get-FileHash $zip.FullName -Algorithm SHA256).Hash.ToLower() -eq $expected   # precisa ser True
```
- O zip deve conter exatamente (desde a v1.3.1): na raiz `ytmusic-rs.exe`, `README.md`, `LICENSE`, `THIRD_PARTY_NOTICES.txt`; em `bin/` o `yt-dlp.exe` e o `deno.exe`. O próprio script extrai o zip, confere esse layout (entradas com `/`, sem reparse points, hashes iguais aos baixados) e roda os dois de `bin\`.

## 4. Fumaça com o exe empacotado
Extraia o zip numa pasta temporária curta e rode isolado (nunca na pasta real do usuário):
```powershell
$t = "$env:TEMP\ytm-rel"; Remove-Item -Recurse -Force $t -ErrorAction SilentlyContinue
Expand-Archive $zip.FullName "$t\app"
$env:YTMUSIC_DATA_DIR = "$t\data"; & "$t\app\ytmusic-rs.exe" --soak 3
Get-Content "$t\data\cache\soak-report.txt"
```
E2E da extração limpa: `$env:YTMUSIC_TEST_APP_DIR="$t\app"; cargo test live_bundle_layout -- --ignored --nocapture` (raiz só com o exe + docs, descoberta `Empacotado` dos dois, deno pelo caminho canônico, anônimo resolvido). Opcional (modo logado): `$env:YTMUSIC_TEST_YTDLP="$t\app\bin\yt-dlp.exe"; $env:YTMUSIC_TEST_DENO="$t\app\bin\deno.exe"; cargo test live_bundle_tools -- --ignored --nocapture`. Apague `$t` ao final.

## 5. Commit, tag anotada e release
Commit com a identidade noreply do repositório (`git config user.email`) e a linha `Co-Authored-By` da sessão; mensagem em pt-BR (`vX.Y.Z: resumo`).
```powershell
git tag -a vX.Y.Z -m "vX.Y.Z: resumo"
git push origin main
git push origin vX.Y.Z
gh release create vX.Y.Z dist\ytmusic-rs-vX.Y.Z-windows-x64.zip dist\ytmusic-rs-vX.Y.Z-windows-x64.zip.sha256 --title "vX.Y.Z" --notes-file <notas.md>
```
As notas (pt-BR) listam novidades, correções e o SHA-256 do zip. `dist/` é ignorado pelo Git: nunca versione o zip.

## 6. Depois
- Registre no `docs/ai/technical-map.md` §9 uma entrada nova `vX.Y.Z (data)` com: contagem de testes, tamanho do exe e do zip, resultados ao vivo e do soak. Não edite as entradas antigas.
- Marque a versão no §10 e atualize a versão no `CLAUDE.md` se mudou.
