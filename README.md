# ytmusic-rs

Cliente desktop nativo e leve para o YouTube Music, em Rust. Fala direto com a API InnerTube (`WEB_REMIX`) usando sua conta Google, sem navegador aberto.

## Instalar e rodar (Windows)

Requisitos: Rust stable (MSVC) + Visual Studio Build Tools (C++), [yt-dlp](https://github.com/yt-dlp/yt-dlp) (`winget install yt-dlp.yt-dlp`) e o WebView2 Runtime (já vem no Windows 11).

```powershell
cargo build --release
.\target\release\ytmusic-rs.exe
```

## Login

- **Entrar com o Google**: abre uma janela segura em processo separado; ao concluir, ela fecha e só os cookies da sessão ficam salvos, criptografados com DPAPI.
- **Importar do navegador**: Firefox é lido direto (sem cópias em disco). Outros navegadores usam o yt-dlp; Chrome/Edge recentes podem falhar por causa da criptografia por app.
- **cookies.txt**: arquivo no formato Netscape.

## Recursos

- Início com chips de humor/atividade e rolagem infinita; Explorar (lançamentos, paradas, momentos e gêneros).
- Páginas de artista, álbum e playlist (Reproduzir, Aleatório, Rádio, Salvar na biblioteca, Inscrever-se).
- Busca com autocomplete (250 ms), histórico local, card de melhor resultado e filtros (Músicas, Vídeos, Álbuns, Artistas, Playlists da comunidade, Perfis).
- Biblioteca da conta: playlists, músicas curtidas, álbuns, artistas e histórico, com ordenação; criar, editar, excluir playlists e adicionar/remover músicas.
- Reprodução gapless com pré-carga, seek, volume logarítmico, fila "A seguir", "Tocar a seguir" e "Adicionar à fila" (clique direito ou ⋮).
- Atalhos: espaço (tocar/pausar), Alt+← / Alt+→ (voltar/avançar), Ctrl+L ou `/` (buscar).

## Métricas (release, RTX 5060 Ti, Windows 11)

| Cenário | Resultado |
|---|---|
| CPU tocando com a janela visível | ~0,01 % |
| Minimizado | ~11 MB de working set, 0 % CPU/GPU |
| Janela vazia do egui (só driver OpenGL) | ~130 MB — piso do driver, não do app |
| Navegando (Início, Explorar, busca, artista, álbum, playlist) | ~100–110 MB de working set |
| `--soak 10` (230 navegações) | texturas fixas em 80; memória privada do ciclo 2 ao 10: −2,4 MB (sem vazamento) |

## Desenvolvimento

Comandos, arquitetura, decisões e contrato da API estão em [`CLAUDE.md`](CLAUDE.md).

```powershell
cargo test
cargo clippy --all-targets -- -D warnings
```

## Limitações

- Só AAC/M4A é decodificado (o symphonia não tem Opus).
- Ainda não há bandeja do sistema, teclas de mídia, letras nem modo offline.
