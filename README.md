# ytmusic-rs

Cliente desktop nativo e leve para o YouTube Music no Windows, escrito em Rust. Ele fala direto com a API InnerTube (`WEB_REMIX`) e não abre navegador nem Electron: a janela usa ~100 MB de RAM e, na bandeja, a música continua com 0% de GPU.

> Projeto independente, sem afiliação com o Google ou o YouTube. Use com a sua própria conta e respeite os Termos de Serviço do YouTube.

## Instalação (Windows 10/11 x64)

1. Baixe `ytmusic-rs-v1.0.0-windows-x64.zip` na página de [Releases](https://github.com/pedrobarbosa9/ytmusic-rs/releases) (e, se quiser, confira o `.sha256`).
2. Extraia numa pasta qualquer (ex.: `C:\Programas\ytmusic-rs`).
3. Abra o `ytmusic-rs.exe`. Pronto: nada para instalar.

O pacote é **autossuficiente**: traz o `yt-dlp.exe` (extração do áudio) e o `deno.exe` (runtime JS que o yt-dlp usa para faixas que exigem conta e para a qualidade Alta de 256 kbps), ambos binários oficiais com o SHA-256 conferido. O `ytmusic-rs.exe` usa o CRT estático, então também não precisa do Visual C++ Redistributable. O único componente do sistema usado é o WebView2 da janela de login, que já vem no Windows 10/11 atualizado.

```
ytmusic-rs\
├── ytmusic-rs.exe
├── yt-dlp.exe
├── deno.exe
├── README.md
├── LICENSE
└── THIRD_PARTY_NOTICES.txt   (licenças do yt-dlp, do Deno e das bibliotecas Rust)
```

**Manter funcionando:** o YouTube muda o player de tempos em tempos. Se as músicas pararem de tocar, abra **Configurações › Extração de áudio (yt-dlp) › Atualizar yt-dlp**. O próprio yt-dlp baixa a versão nova do GitHub e confere as somas assinadas. A versão em uso aparece na mesma tela.

**Uso 100% portátil:** a pasta pode ir para um pendrive. Para levar também os dados (banco, downloads offline e sessão), defina `YTMUSIC_DATA_DIR`:

```powershell
$env:YTMUSIC_DATA_DIR = "D:\ytmusic-dados"; .\ytmusic-rs.exe
```

Os programas são procurados nesta ordem: a pasta do `ytmusic-rs.exe`, o `PATH` e as pastas do winget. Então também dá para apagar o `yt-dlp.exe`/`deno.exe` do pacote e usar versões instaladas no sistema (`winget install yt-dlp.yt-dlp`, `winget install DenoLand.Deno` ou Node.js). Se faltar algo, um aviso no topo da janela explica o que fazer, com o botão **Verificar de novo**.

## Login

- **Entrar com o Google**: abre uma janela segura num processo separado. Ao terminar, só os cookies da sessão do YouTube ficam salvos, criptografados com DPAPI (só a sua conta do Windows consegue ler). O perfil temporário do navegador é apagado.
- **Importar do navegador**: o Firefox é lido direto da memória. Os outros navegadores são lidos pelo yt-dlp.
- **cookies.txt**: arquivo no formato Netscape.
- Quando a sessão expira, aparece um aviso com o botão "Renovar login", e a música não para.

## Recursos

- Início com chips de humor e rolagem infinita, Explorar, páginas de artista, álbum e playlist, busca com autocomplete, histórico, melhor resultado e filtros.
- Biblioteca da conta (playlists, curtidas, álbuns, artistas, histórico) e edição de playlists.
- Player igual ao site: uma música avulsa vira rádio infinito, automix ao fim de álbuns, chips da fila ("Descobrir", "Em alta"...), arrastar para reordenar, aleatório, repetir (fila ou faixa), Gostei/Não gostei e alternância Música ↔ Vídeo mantendo a posição.
- Painel com **A seguir**, **Letras** (oficial do YouTube Music ou LRCLIB, sincronizada com clique para pular) e **Relacionados**.
- **Modo offline**: baixe faixas ou fixe álbuns e playlists inteiros. O player mostra **⬇ Offline** quando toca do disco e **Streaming** quando toca pela internet.
- Reprodução gapless (a próxima faixa é preparada ~20 s antes do fim), normalização de volume e qualidade Alta/Média/Economia (AAC).
- **Integração com o Windows**: controles de mídia do sistema (overlay e teclas físicas), ícone na bandeja, fechar ou minimizar para a bandeja (a interface hiberna e a música continua) e mini-player sempre no topo.
- Menu completo (clique direito ou ⋮) em músicas e cards: rádio, tocar a seguir, fila, adicionar à playlist, ir para o álbum ou artista, baixar e copiar link.
- A fila, a posição, o volume, o aleatório e o repetir voltam como estavam ao reabrir o app.
- Timer de desligamento, atalhos globais configuráveis e Discord Rich Presence (opcionais, desligados por padrão).
- Abrir o app de novo traz a janela que já está aberta (instância única).

### Atalhos

| Tecla | Ação |
|---|---|
| Espaço | Tocar/pausar |
| ← / → | Voltar/avançar 5 s |
| Shift+N / Shift+P | Próxima/anterior |
| Ctrl+F (ou Ctrl+L, `/`) | Buscar |
| Alt+← / Alt+→ | Voltar/avançar na navegação (ou os botões ← → no topo) |
| L | Curtir/descurtir |
| M | Silenciar |
| Ctrl+M | Mini-player |
| Globais (opcionais) | Ctrl+Alt+P (tocar/pausar), Ctrl+Alt+N / Ctrl+Alt+B (próxima/anterior), Ctrl+Alt+L (curtir), Ctrl+Alt+Y (mostrar/ocultar), configuráveis |

## Privacidade e segurança

- A sessão fica só em `%APPDATA%\ytmusic-rs\session.dat`, criptografada com DPAPI e com permissão de acesso apenas para o seu usuário. Nada de cookies em logs ou mensagens de erro.
- O yt-dlp roda sem cookies. Só quando uma faixa exige conta é que os cookies vão pelo **stdin** do processo, nunca em arquivo ou na linha de comando.
- Conexões apenas por HTTPS (rustls) e só para domínios do YouTube/Google e do LRCLIB (letras). As miniaturas vêm apenas dos CDNs de imagem do Google.
- O histórico de reprodução vai para a sua conta só se "Registrar histórico" estiver ligado nas Configurações.
- Dados locais: `%LOCALAPPDATA%\ytmusic-rs` (banco, cache de capas, downloads offline, log).

## Solução de problemas

| Sintoma | O que fazer |
|---|---|
| Aviso "yt-dlp não encontrado" | O `yt-dlp.exe` do pacote foi apagado ou bloqueado pelo antivírus: extraia de novo e clique em **Verificar de novo**. |
| Uma faixa específica não toca ("exige conta") | Faça login (o `deno.exe` do pacote já cobre o modo logado). |
| Parou de tocar tudo de repente | O YouTube muda com frequência: **Configurações › Atualizar yt-dlp**. (Instalado pelo winget? `winget upgrade yt-dlp.yt-dlp`.) |
| "Sem conexão com a internet" | As músicas baixadas continuam tocando em **Biblioteca › Downloads**. |
| Janela de login não abre | Instale o WebView2 Runtime da Microsoft. |
| Logs para relatar um problema | `%LOCALAPPDATA%\ytmusic-rs\ytmusic-rs.log` (sem cookies nem tokens). |

## Consumo de recursos (release, Ryzen 7 5700X, RTX 5060 Ti, Windows 11)

CPU em % do total da máquina (16 threads, como no Gerenciador de Tarefas). Entre parênteses, % de um núcleo.

| Cenário | RAM (working set / privado) | CPU | GPU |
|---|---|---|---|
| Tocando, janela visível parada | 102 MB / 97 MB | 0,010 % (0,15 %) | 0,04 % |
| Tocando, oculto na bandeja | 14–19 MB / ~90–120 MB | 0,03–0,09 % (0,5–1,4 %) | **0,00 %** (nenhum frame) |
| Minimizado (sem bandeja) | ~11 MB de working set | 0 % parado | 0 % |
| Janela vazia do egui (só o driver OpenGL) | ~130 MB, o piso do driver, não do app | — | — |

## Compilar do código-fonte

Requisitos: Rust estável (MSVC) e o Visual Studio Build Tools (C++, com o Windows SDK, que fornece o `rc.exe` para o ícone). O `.cargo/config.toml` liga o CRT estático.

```powershell
cargo build --release          # target\release\ytmusic-rs.exe
cargo test                     # testes offline (parsers, QA de bordas, layout em várias resoluções)
cargo clippy --all-targets -- -D warnings
powershell -ExecutionPolicy Bypass -File scripts\package-windows.ps1   # zip autossuficiente em dist\
```

A arquitetura, os contratos internos e as decisões técnicas estão em [`CLAUDE.md`](CLAUDE.md).

## Limitações

- Só AAC-LC/M4A (o decodificador não tem Opus nem o SBR do HE-AAC).
- A alternância Música ↔ Vídeo depende de o YouTube Music oferecer a versão vinculada para a conta/região.
- O Discord Rich Presence exige um Application ID criado pelo próprio usuário no portal de desenvolvedores do Discord.
- Os itens do menu da bandeja são fixos (o rótulo "Reproduzir/Pausar" não muda com o estado).
- Somente Windows 10/11 x64.

## Licença

[Apache License 2.0](LICENSE).
