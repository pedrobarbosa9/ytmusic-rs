# ytmusic-rs

Cliente desktop nativo e leve para o YouTube Music, em Rust. Fala direto com a API InnerTube (`WEB_REMIX`) usando sua conta Google, sem navegador aberto.

## Instalar e rodar (Windows)

Requisitos: Rust stable (MSVC) + Visual Studio Build Tools (C++), [yt-dlp](https://github.com/yt-dlp/yt-dlp) (`winget install yt-dlp.yt-dlp`) e o WebView2 Runtime (já vem no Windows 11).

```powershell
cargo build --release
.\target\release\ytmusic-rs.exe
```

Modo portátil: `YTMUSIC_DATA_DIR=<pasta>` guarda banco, cache, downloads e sessão nessa pasta.

## Login

- **Entrar com o Google**: janela segura em processo separado; ao concluir, só os cookies da sessão ficam salvos, criptografados com DPAPI. `ytmusic-rs.exe --login` faz só isso e sai.
- **Importar do navegador**: Firefox é lido direto (sem cópias em disco). Outros navegadores usam o yt-dlp.
- **cookies.txt**: arquivo no formato Netscape.

## Recursos

- Início com chips de humor e rolagem infinita; Explorar; artista, álbum e playlist; busca com autocomplete, histórico, melhor resultado e filtros.
- Biblioteca da conta (playlists, curtidas, álbuns, artistas, histórico) e edição de playlists.
- Player igual ao site: música avulsa vira rádio infinito, automix ao fim de álbuns, chips de refinamento da fila ("Descobrir", "Em alta"...), arrastar para reordenar, aleatório, repetir (fila/faixa), Gostei/Não gostei, alternância Música ↔ Vídeo mantendo a posição.
- Painel com **A seguir**, **Letras** (oficial do YouTube Music; sincronizada via LRCLIB quando a oficial não tem tempo, com clique para pular) e **Relacionados**.
- O que você ouve vai para o Histórico da conta (pode desligar em Configurações).
- **Modo offline**: baixe faixas ou fixe álbuns/playlists inteiros; a reprodução usa o arquivo local antes da rede. Limite de espaço configurável.
- Normalização de volume por faixa e qualidade Alta/Média/Economia (AAC).
- Reprodução gapless: a próxima faixa é resolvida e pré-carregada ~20 s antes do fim (a URL já fica aquecida depois de 5 s, então "Próxima" manual também é rápida).
- **Integração com o Windows**: controles de mídia do sistema (overlay e teclas físicas Play/Pause, Próxima, Anterior, Stop) com título, artista, álbum, capa e progresso; ícone na bandeja (Abrir/Ocultar, Mini-player, Reproduzir/Pausar, Próxima, Anterior, Curtir, Sair); fechar ou minimizar pode esconder na bandeja — oculto, a interface não desenha nada e a música continua.
- **Menu unificado** (clique direito ou ⋮) em todas as músicas e cards: Iniciar rádio, Tocar a seguir, Adicionar à fila, Adicionar à playlist (modal com busca e "Nova playlist"), Ir para o álbum, Ir para o artista (submenu quando há vários), Baixar offline e Copiar link.
- **Mini-player** (Ctrl+M ou 🗕): capa, título, artista, controles, curtir e "sempre no topo".
- A fila, a faixa, a posição (pausada), o volume, o aleatório e o repetir voltam como estavam ao abrir o app.
- Timer de desligamento (5–90 min ou fim da faixa) no menu ⋮ do player.
- Aviso quando a sessão do YouTube Music expira, com botão para renovar o login sem parar a música.
- Opcionais (Configurações): atalhos globais configuráveis e Discord Rich Presence (com o seu Application ID).

### Atalhos

| Tecla | Ação |
|---|---|
| Espaço | Tocar/pausar |
| ← / → | Voltar/avançar 5 s |
| Shift+N / Shift+P | Próxima/anterior |
| Ctrl+F (ou Ctrl+L, `/`) | Buscar |
| L | Curtir/descurtir |
| M | Silenciar |
| Ctrl+M | Mini-player |
| Alt+← / Alt+→ | Voltar/avançar na navegação |
| Globais (opcionais) | Ctrl+Alt+P (tocar/pausar), Ctrl+Alt+N / Ctrl+Alt+B (próxima/anterior), Ctrl+Alt+L (curtir), Ctrl+Alt+Y (mostrar/ocultar) — configuráveis |

## Consumo de recursos (release, Ryzen 7 5700X, RTX 5060 Ti, Windows 11)

CPU em % do total da máquina (16 threads, como no Gerenciador de Tarefas); entre parênteses, % de um núcleo. GPU pelo contador "GPU Engine" do Windows.

| Cenário | RAM (working set / privado) | CPU | GPU |
|---|---|---|---|
| Tocando, janela visível parada | 102 MB / 97 MB | 0,010 % (0,15 %) | 0,04 % |
| Tocando, oculto na bandeja | 14–19 MB / ~90–120 MB | 0,03–0,09 % (0,5–1,4 %) | **0,00 %** (nenhum frame) |
| Minimizado (sem bandeja) | ~11 MB de working set | 0 % parado | 0 % |
| Navegando + tocando (`--soak 6`, fase 4) | 44–47 MB / 119–125 MB (ciclo 2→6: +3,0 MB) | — | média 0,48 % |
| Janela vazia do egui (só driver OpenGL) | ~130 MB — piso do driver, não do app | — | — |

- Heap vivo do Rust estável em ~9,3 MB em todos os ciclos do soak (sem vazamento); texturas limitadas a 80.
- O alocador mimalloc foi testado e descartado: elevou a memória privada estável de ~120 MB para ~200 MB.

## Desenvolvimento

Arquitetura, contratos, comandos e decisões estão em [`CLAUDE.md`](CLAUDE.md).

```powershell
cargo test
cargo clippy --all-targets -- -D warnings
```

## Limitações

- Só AAC-LC/M4A (o decodificador não tem Opus nem SBR do HE-AAC).
- A alternância Música ↔ Vídeo depende de o YouTube Music oferecer a versão vinculada para a conta/região.
- Discord Rich Presence exige um Application ID criado pelo próprio usuário no portal de desenvolvedores do Discord.
- Os itens do menu da bandeja são fixos (o rótulo "Reproduzir/Pausar" não muda com o estado).
