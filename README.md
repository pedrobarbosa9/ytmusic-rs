# ytmusic-rs

Cliente desktop nativo e leve para o YouTube Music, em Rust. Fala direto com a API InnerTube (`WEB_REMIX`) usando sua conta Google, sem navegador aberto.

## Instalar e rodar (Windows)

Requisitos: Rust stable (MSVC) + Visual Studio Build Tools (C++), [yt-dlp](https://github.com/yt-dlp/yt-dlp) (`winget install yt-dlp.yt-dlp`) e o WebView2 Runtime (já vem no Windows 11).

```powershell
cargo build --release
.\target\release\ytmusic-rs.exe
```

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
- Reprodução gapless, atalhos: espaço (tocar/pausar), Alt+← / Alt+→, Ctrl+L ou `/` (buscar).

## Métricas (release, RTX 5060 Ti, Windows 11)

| Cenário | Resultado |
|---|---|
| CPU tocando com a janela visível | ~0,01 % |
| Minimizado | ~11 MB de working set, 0 % CPU/GPU |
| Janela vazia do egui (só driver OpenGL) | ~130 MB — piso do driver, não do app |
| `--soak 10` navegando + tocando + painel (Fase 3) | texturas fixas em 80; heap vivo do Rust estável (+0,0 MB); privado estabiliza após ~6 ciclos (fragmentação do heap, sem vazamento) |

## Desenvolvimento

Arquitetura, contratos, comandos e decisões estão em [`CLAUDE.md`](CLAUDE.md).

```powershell
cargo test
cargo clippy --all-targets -- -D warnings
```

## Limitações

- Só AAC-LC/M4A (o decodificador não tem Opus nem SBR do HE-AAC).
- A alternância Música ↔ Vídeo depende de o YouTube Music oferecer a versão vinculada para a conta/região.
- Ainda sem bandeja do sistema, teclas de mídia e atalhos globais (Fase 4).
