# ytmusic-rs

**O YouTube Music como aplicativo nativo do Windows.** Leve, sem navegador embutido, com motor
de áudio próprio, letras sincronizadas e ferramentas prontas para quem faz live.

[![Versão](https://img.shields.io/github/v/release/pedrobarbosa9/ytmusic-rs?label=vers%C3%A3o)](https://github.com/pedrobarbosa9/ytmusic-rs/releases/latest)
![Windows 10/11 x64](https://img.shields.io/badge/Windows-10%2F11%20x64-0078d4)
![Rust](https://img.shields.io/badge/feito%20em-Rust-b7410e)
[![Licença Apache-2.0](https://img.shields.io/badge/licen%C3%A7a-Apache--2.0-blue)](LICENSE)

### [⬇ Baixar para Windows](https://github.com/pedrobarbosa9/ytmusic-rs/releases/latest)

![Tela inicial do ytmusic-rs tocando uma música](docs/img/inicio.png)

## Destaques

- **Leve de verdade.** Cerca de 60 MB de memória com a janela aberta e 25 MB na bandeja, sem
  usar a GPU quando escondido.
- **Som caprichado.** Álbuns sem lacuna, crossfade, equalizador de 10 bandas, volume
  normalizado e velocidade de 0,5× a 2× sem mudar o tom da voz. Toca também os arquivos do PC.
- **Letras para cantar junto.** Sincronizadas, em seis estilos, com romanização e tradução sob
  cada verso.
- **Música ou vídeo.** Um seletor sobre a capa troca para o clipe, com tela cheia. Em Música,
  nada de vídeo é baixado.
- **Funciona sem internet.** Baixe faixas, álbuns e playlists, e exporte com capa e etiquetas.
  Se a rede cair, a música volta sozinha do ponto em que parou.
- **Feito para o Windows.** Teclas de mídia, botões na barra de tarefas, bandeja, mini-player
  e tema claro ou escuro acompanhando o sistema.

| | |
|---|---|
| ![Tocando agora com letra, romanização e tradução](docs/img/tocando-agora.png) | ![Song Request com a fila do chat e o pool](docs/img/song-request.png) |
| **Tocando agora**: capa ou vídeo, fila, letra e relacionados | **Song Request**: os pedidos do chat tocando no app |

## Instalação

1. Baixe o `.zip` da [última versão](https://github.com/pedrobarbosa9/ytmusic-rs/releases/latest)
   e extraia numa pasta qualquer.
2. Abra o `ytmusic-rs.exe`. Não há nada para instalar.
3. Busque uma música e toque. O login é opcional: com ele vêm a sua biblioteca, curtidas,
   playlists e histórico.

As atualizações chegam pelo aviso **⬆** no topo da janela: o app baixa o pacote oficial, confere o
SHA-256 e reabre na versão nova, sempre com o seu clique.

> As músicas pararam de tocar de repente? O YouTube mudou algo: use **Configurações › Sistema &
> Diagnóstico › Atualizar yt-dlp**.

## Integrações

| | O que faz |
|---|---|
| **Nightbot** | O app vira o player do Song Request: fila do chat, pool da comunidade e moderação. O comando `!musica` mostra no chat o que está tocando |
| **OBS** | Overlay pronto com capa e progresso, ou arquivos de texto e imagem |
| **Twitch** | A música toca na live e fica fora do VOD |
| **Discord** | Mostra o que você está ouvindo |

Tudo se liga em **Configurações › Integrações**. O passo a passo de cada uma está no
[guia do usuário](docs/guia.md#integrações-para-streamers).

## Atalhos essenciais

| Tecla | Ação | Tecla | Ação |
|---|---|---|---|
| Espaço | Tocar/pausar | Ctrl+K | Paleta de comandos |
| ← / → | Voltar/avançar 5 s | Ctrl+F | Buscar |
| Shift+N / Shift+P | Próxima/anterior | F | Tocando agora |
| ↑ / ↓ | Volume | Ctrl+M | Mini-player |

A lista completa fica em **Configurações › Aparência & Atalhos**. As teclas de mídia do teclado
funcionam sempre; os atalhos globais são opcionais.

## Privacidade

Nada passa por servidores do projeto. A sessão do Google e o token do Nightbot ficam no seu PC,
criptografados pelo Windows. [O que é enviado, e para quem](docs/guia.md#privacidade-e-segurança).

## Saiba mais

- [Guia do usuário](docs/guia.md): recursos em detalhe, integrações e solução de problemas
- [Notas de cada versão](https://github.com/pedrobarbosa9/ytmusic-rs/releases)
- [Documentação técnica](docs/ai/technical-map.md) e [como compilar](docs/guia.md#compilar-a-partir-do-código-fonte)

Projeto independente, sem afiliação com o Google ou o YouTube: use com a sua própria conta e
respeite os Termos de Serviço. Licença [Apache 2.0](LICENSE).
