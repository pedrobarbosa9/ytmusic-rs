# ytmusic-rs

**Cliente desktop nativo do YouTube Music para Windows, escrito em Rust.**
Fala direto com a API do YouTube Music (InnerTube), toca o áudio com um motor
próprio e se integra ao Windows — sem navegador embutido, sem Electron.

[![Versão estável](https://img.shields.io/github/v/release/pedrobarbosa9/ytmusic-rs?label=vers%C3%A3o%20est%C3%A1vel)](https://github.com/pedrobarbosa9/ytmusic-rs/releases/latest)
![Plataforma](https://img.shields.io/badge/plataforma-Windows%2010%2F11%20x64-0078d4)
![Rust](https://img.shields.io/badge/feito%20em-Rust-b7410e)
[![Licença](https://img.shields.io/badge/licen%C3%A7a-Apache--2.0-blue)](LICENSE)

![Tela inicial do ytmusic-rs tocando uma música](docs/img/inicio.png)

> Projeto independente, sem afiliação com o Google ou o YouTube. Use com a sua
> própria conta e respeite os Termos de Serviço do YouTube.

**[⬇ Baixar a versão mais recente](https://github.com/pedrobarbosa9/ytmusic-rs/releases/latest)**
— um `.zip` portátil para Windows 10/11 x64, com o `.sha256` ao lado.

**Estado do projeto:** em desenvolvimento ativo. Este documento descreve a versão
2.1.1; o histórico de cada versão está nas
[Releases](https://github.com/pedrobarbosa9/ytmusic-rs/releases).

## Sumário

- [Destaques](#destaques)
- [Capturas](#capturas)
- [Recursos](#recursos) ([letras](#letras), [modo vídeo](#modo-vídeo))
- [Instalação](#instalação)
- [Atalhos](#atalhos)
- [Configurações](#configurações)
- [Integrações para streamers](#integrações-para-streamers)
- [Privacidade e segurança](#privacidade-e-segurança)
- [Solução de problemas](#solução-de-problemas)
- [Arquitetura e tecnologia](#arquitetura-e-tecnologia)
- [Compilar a partir do código-fonte](#compilar-a-partir-do-código-fonte)
- [Licença](#licença)

## Destaques

- **Nativo e leve.** Interface em egui, áudio decodificado e mixado no próprio
  processo. Nas medições de estresse do projeto (`--soak`, release), a janela aberta
  ficou perto de 60 MB de memória em uso e, escondida na bandeja, perto de 23 MB, sem
  desenhar nada. Os números variam com a máquina e o uso.
- **Motor de áudio próprio.** Gapless em álbuns, crossfade de até 12 s,
  equalizador de 10 bandas, normalização, velocidade de 0,5× a 2× **com o tom
  preservado**, fades curtos em seek/troca/parada, Modo Falar e mixagem de
  arquivos 5.1 para estéreo.
- **Letras que dá para cantar.** Sincronizadas, com **romanização** (feita no próprio
  PC) e **tradução** sob cada verso, seis estilos e, se você quiser, o **vídeo** da
  música no lugar da capa.
- **Feito para quem faz live.** O app vira o player do **Nightbot Song Request**
  (fila do chat, pool da comunidade, moderação), atualiza o comando `!musica` com a
  música atual, gera overlay para o OBS e ajuda a deixar a música fora do VOD.
- **Integrado ao Windows.** Controles de mídia do sistema, botões e progresso na
  barra de tarefas, bandeja, atalhos globais, impedir a suspensão e mini-player.
- **Portátil.** Um `.zip` com tudo dentro (inclusive as ferramentas auxiliares) e
  um atualizador assistido que confere o SHA-256 da release antes de instalar.

## Capturas

Capturas reais do app (a tela Tocando agora é da 2.1.0; as outras, da 2.0.0), feitas pelo próprio app (modo `--shots`, janela de
1280×720, sem conta logada; os pedidos do Song Request e o canal do Nightbot são
fictícios, e a letra de exemplo, "Furusato", está em domínio público).

| | |
|---|---|
| ![Tocando agora com letra em japonês, romanização e tradução](docs/img/tocando-agora.png) | ![Tela Song Request com a fila do chat e o pool](docs/img/song-request.png) |
| **Tocando agora** — capa, letra, romanização e tradução | **Song Request** — fila do chat, pool da comunidade e moderação |
| ![Configurações de áudio: canais, velocidade e Modo Falar](docs/img/configuracoes-audio.png) | ![Inspetor de áudio aberto sobre a tela inicial](docs/img/inspetor.png) |
| **Áudio** — balanço, mono, tom preservado e Modo Falar | **Inspetor de áudio** — origem, codec, taxa, buffer e normalização |
| ![Integrações: música atual no chat](docs/img/musica-atual.png) | ![Mini-player compacto e sempre no topo](docs/img/mini-player.png) |
| **Música atual no chat** — comando `!musica` e anúncio | **Mini-player** — compacto, sempre no topo |

## Recursos

### Reprodução de áudio

- Streaming em **Opus** (WebM) ou **AAC** (M4A), com três qualidades e plano B
  automático para AAC se o formato escolhido falhar.
- **Gapless** em álbuns e **crossfade** de até 12 s (aleatório, rádio e, se você
  quiser, playlists em ordem).
- **Equalizador de 10 bandas** com presets, pré-amplificação e **normalização** de
  volume (−14 LUFS).
- **Velocidade de 0,5× a 2×** com o **tom preservado por padrão** (a voz não fica
  "de esquilo"; ideal para podcasts, entrevistas, lives e audiobooks). Dá para
  desligar e voltar ao modo tradicional, em que o tom acompanha a velocidade. Em 1×
  nada é processado.
- **Fades sem estalo** em seek, troca manual e Stop; **fade de 8 s** no timer de
  desligamento.
- **Modo Falar**: abaixa a música até você desligar (tecla T, atalho global,
  bandeja, paleta ou o 🎤 da barra), sem mexer no volume escolhido.
- **Balanço L/R e saída mono**, com prévia ao vivo.
- **Arquivos do PC**: MP3, FLAC, M4A/AAC, OGG/Vorbis, Opus e WAV, com o mesmo
  equalizador e a mesma saída; **ReplayGain/R128** das etiquetas, **`.lrc` ao lado
  do arquivo** como letra e **mixagem 5.1 → estéreo** (o canal central, onde fica a
  voz, não some mais).
- **Escolha do dispositivo de saída**, com a opção de pausar se o fone desconectar
  em vez de passar o som para os alto-falantes.
- **Retomada de faixas longas** (sets, lives e podcasts com mais de 20 minutos).
- **Fila que não trava**: faixa removida, bloqueada na região ou que exige conta é
  pulada, com o motivo no aviso. Se a internet cair, o app guarda a música e o ponto,
  mostra uma faixa no topo da janela e **retoma sozinho** quando a rede voltar; havendo
  músicas baixadas mais adiante na fila, segue por elas.

### Experiência de uso

- Início, Explorar, busca com autocomplete, artistas (com a lista completa das músicas
  mais ouvidas em **Top músicas › Mais**), álbuns e playlists; cole um
  link do YouTube Music ou `youtu.be` na busca e ele abre na hora.
- **Tocando agora** (tecla F): tela imersiva com a capa, as cores dela e a **letra
  sincronizada em modo karaokê** (YouTube Music ou LRCLIB), com ajuste fino de
  sincronia salvo por música e tamanho de letra ajustável.
- **Romanização e tradução** (2.1): os botões `あa Romaji` e `文A Translation` mostram,
  sob cada verso, a pronúncia em letras latinas (japonês, coreano, chinês, cirílico,
  grego e outros) e a tradução em 8 idiomas. Veja [Letras](#letras).
- **Vídeo** (2.1, desligado por padrão): **Áudio | Vídeo** na tela Tocando agora, com
  tela cheia. Veja [Modo vídeo](#modo-vídeo).
- **Mini-player** (Ctrl+M), sempre no topo, que se adapta ao tamanho que você der.
- **Paleta de comandos** (Ctrl+K) para playlists, dispositivo de saída, presets do
  equalizador, temas, velocidade, canais e as ações do player.
- **Fila substituída sem susto**: trocar uma fila longa mostra "Desfazer" por 20 s
  (ou Ctrl+Z).
- **Inspetor de áudio** (tecla I): origem, codec, itag, taxa de bits, taxa e canais
  do arquivo, saída, reamostragem, velocidade, buffer e normalização — sem URLs,
  cookies ou caminhos.
- **Temas** Dark, Claro, OLED, Meia-Noite e Alto Contraste, temas próprios em JSON,
  cor de destaque e a opção de seguir o modo claro/escuro do Windows.
- **Visualizador de áudio** opcional e **estatísticas locais** (mais tocadas,
  artistas, histórico pesquisável).

### Letras

- **Estilos**: Classic, Apple Music, Lyric Glow, Burn, Opacity Karaoke e Spotlight, no
  topo da tela Tocando agora ou em **Configurações › Aparência**. Quando a fonte traz o
  tempo de cada palavra, o destaque acompanha a palavra.
- **Romanização** feita no próprio PC, sem enviar nada: o japonês usa um dicionário
  embutido (1,6 MB); coreano, kana, cirílico e grego, regras próprias; o chinês (pinyin)
  e outros, o componente ICU do Windows. Tailandês, árabe e hebraico ficam sem, porque
  não há regra confiável.
- **Tradução** pelo serviço público [MyMemory](https://mymemory.translated.net): vai só o
  texto dos versos. Ele aceita **5.000 caracteres por dia por conexão** (umas 4 a 8
  letras), então cada letra é pedida uma vez e fica guardada. Sem cota ou sem rede, a
  letra aparece normalmente, só sem a tradução.

### Modo vídeo

- Ligue **Permitir reprodução de vídeo** em **Configurações › Reprodução & Offline** e
  escolha a qualidade máxima (480p, 720p, 1080p ou Auto). Desligado, nada de vídeo é
  baixado, decodificado nem alocado.
- Na tela Tocando agora, **Áudio | Vídeo** aparece nas faixas com clipe. O som continua o
  mesmo do app (equalizador, velocidade, crossfade); a imagem segue o relógio dele.
- **Tela cheia** com F11, o botão no canto do vídeo ou dois cliques; a letra pode ficar
  por cima.
- O vídeo só existe enquanto está na tela: na bandeja, minimizado ou com a tela fechada,
  o download e a decodificação param e voltam na posição da música.
- Usa o decodificador H.264 do próprio Windows, pela GPU quando dá: o pacote não traz
  nenhuma DLL nova. Nas edições **N** do Windows é preciso o Media Feature Pack.

### Biblioteca e playlists

- Biblioteca da conta (curtidas, playlists, histórico, **Envios**), edição de
  playlists e playlists colaborativas.
- **Modo offline**: baixe faixas ou fixe álbuns e playlists em AAC/M4A ou Opus, de
  1 a 3 downloads ao mesmo tempo, e **exporte para uma pasta** com título, artista,
  álbum e capa embutidos.
- **Importar lista** de texto ou CSV (inclusive o do Exportify): o app procura cada
  música, mostra o que achou e cria a playlist.
- **Exportar lista** (fila, álbum ou playlist) em **M3U8, CSV ou TXT**; o CSV volta
  a ser importável pelo próprio app.

### Integração com o Windows

- Controles de mídia do sistema (SMTC) e teclas de mídia.
- Anterior / Reproduzir-Pausar / Próxima na miniatura da barra de tarefas e
  progresso no ícone.
- Bandeja do sistema (0% de GPU escondido), atalhos globais configuráveis, iniciar
  com o Windows, instância única e opção de impedir a suspensão enquanto toca.

### Streaming e ferramentas

- **Nightbot Song Request**: o app toca os pedidos do chat, com pool da comunidade
  e moderação. Detalhes em [Integrações para streamers](#integrações-para-streamers).
- **Música atual no chat** (2.0): comando `!musica` atualizado a cada música e
  anúncio opcional, mesmo com o player do Nightbot fechado (o `!currentsong` do
  Nightbot não consegue mostrar o que toca no app; veja por quê abaixo).
- **OBS**: arquivos de texto/JSON/capa ou um servidor local opcional com overlay
  pronto (some ao pausar e pode usar as cores da capa).
- **Áudio separado para o VOD** e **Discord Rich Presence**.

## Instalação

1. **Baixe** `ytmusic-rs-v2.1.1-windows-x64.zip` na
   [última release](https://github.com/pedrobarbosa9/ytmusic-rs/releases/latest). Para
   conferir, compare `Get-FileHash .\ytmusic-rs-v2.1.1-windows-x64.zip` com o
   `.sha256` publicado ao lado.
2. **Extraia** numa pasta qualquer, por exemplo `C:\Programas\ytmusic-rs`.
3. **Abra** o `ytmusic-rs.exe`. Não precisa instalar nada (nem o Visual C++
   Redistributable).

```text
ytmusic-rs\
├── ytmusic-rs.exe
├── bin\
│   ├── yt-dlp.exe     ← extrai o áudio das músicas
│   └── deno.exe       ← runtime JavaScript que o yt-dlp usa no modo logado
├── README.md, LICENSE
└── THIRD_PARTY_NOTICES.txt
```

4. **Login (opcional).** Sem login, a busca, o Explorar e a reprodução funcionam.
   Com login ("Entrar com o Google" numa janela própria, importação da sessão do
   Firefox ou um `cookies.txt`) você tem a biblioteca, curtidas, playlists,
   histórico, Envios e as faixas que exigem conta.
5. **Ferramentas auxiliares.** O yt-dlp e o deno já vêm em `bin\`. Se as músicas
   pararem de tocar de repente, o YouTube mudou algo: use **Configurações ›
   Sistema & Diagnóstico › Atualizar yt-dlp**.
6. **Nightbot (opcional):** veja [Integrações para streamers](#integrações-para-streamers).
7. **OBS (opcional):** ligue **Servidor local para o OBS** em **Configurações ›
   Integrações** e cole o endereço mostrado num Browser Source.

**Atualizações.** O aviso **⬆ vX.Y.Z** na barra superior abre o atualizador:
ele baixa o `.zip` oficial da release, confere o SHA-256 publicado antes de extrair,
troca os arquivos e reabre o app. Nada é baixado sem o seu clique; a checagem
diária é opcional. Configurações, sessão e downloads (`%APPDATA%\ytmusic-rs`) não
mudam.

**Portátil com os dados junto:**

```powershell
$env:YTMUSIC_DATA_DIR = "D:\ytmusic-dados"; .\ytmusic-rs.exe
```

## Atalhos

| Tecla | Ação |
|---|---|
| Espaço | Tocar/pausar |
| ← / → | Voltar/avançar 5 s |
| ↑ / ↓ | Volume +5% / −5% |
| Shift+N / Shift+P | Próxima/anterior |
| Shift+. / Shift+, | Velocidade um passo acima/abaixo |
| Ctrl+K | Paleta de comandos |
| F / Esc | Abrir/fechar a tela Tocando agora |
| F11 | Vídeo em tela cheia (na tela Tocando agora) |
| T | Modo Falar (abaixar a música / voltar) |
| I | Inspetor de áudio |
| Ctrl+Z | Desfazer a troca de fila |
| Ctrl+O | Abrir arquivos de áudio do PC |
| S / R | Aleatório / repetir |
| Q / G | Abrir a fila / ir até a faixa atual |
| Ctrl+F / Ctrl+Shift+F | Buscar / filtrar a lista aberta |
| L / M | Curtir / silenciar |
| Ctrl+M | Mini-player |
| Alt+← / Alt+→ | Navegar |

Atalhos globais (opcionais e configuráveis): Ctrl+Alt+P tocar/pausar, Ctrl+Alt+N/B
próxima/anterior, Ctrl+Alt+L curtir, Ctrl+Alt+Y mostrar/ocultar e Ctrl+Alt+M Modo
Falar. As teclas de mídia do teclado funcionam sempre.

## Configurações

| Categoria | O que tem |
|---|---|
| Geral & Janela | O que o X faz, bandeja, impedir a suspensão, iniciar com o Windows, atalho no Menu Iniciar |
| Reprodução & Offline | Reprodução automática, qualidade, normalização, crossfade, reconexão, **vídeo** (permitir e qualidade máxima), formato e downloads simultâneos, conversão e espaço dos downloads |
| Áudio & Equalizador | Dispositivo de saída, pausar se o dispositivo desconectar, equalizador de 10 bandas, **canais** (balanço e mono), **velocidade** (preservar o tom, ligado por padrão) e **Modo Falar** (volume do modo) |
| Aparência & Atalhos | Tema, seguir o modo do Windows, cor de destaque, exportar tema, visualizador, **letras** (estilo, romanização, tradução e idioma), atalhos globais |
| Integrações | Nightbot (conexão, teste, limites, pool, moderação, **música atual no chat**), OBS, áudio separado para o VOD e Discord |
| Sistema & Diagnóstico | Atualizações do app, versões e origem de yt-dlp/deno/libopus, atualizar yt-dlp, logs e resumo de diagnóstico |

## Integrações para streamers

### Nightbot Song Request — o app toca os pedidos do chat

1. Em [nightbot.tv/settings/connections](https://nightbot.tv/settings/connections),
   crie um app (**New App**) e cole como Redirect URI exatamente
   `http://127.0.0.1:48912/callback` (o botão **Copiar URL de redirecionamento**
   copia).
2. Gere o Secret (**New Secret**) e cole o **Client ID** e o **Client Secret** em
   **Configurações › Integrações**. Os campos são conferidos enquanto você digita.
3. **Conectar Nightbot** abre a autorização no seu navegador padrão. **Testar
   conexão** mostra o canal conectado.
4. Abra **Song Request** na barra lateral.

O Song Request segue o contexto: abrir a tela Song Request (ou tocar algo dela)
ativa o modo na sessão, e tocar qualquer coisa do catálogo do YouTube Music o
desativa na hora. Pedidos do chat tocam antes do resto. Com a fila vazia, o
**pool da comunidade** sorteia pedidos antigos que tocaram até o fim. A
**moderação** bloqueia músicas ou artistas, aplica cooldown por pessoa e recusa
repetições recentes. Pedidos indisponíveis são pulados e retirados da fila do
Nightbot, sem tentar de novo em loop.

Feche o player do Nightbot no navegador para não tocar em dobro.

**Por que o `!currentsong` não mostra a música do app.** O comando nativo do
Nightbot (`!currentsong`) lê a "música
atual" da fila de pedidos, e quem define essa música é o **player do próprio
Nightbot** (painel web ou app dele) quando toca um pedido. A API pública não tem como
outro programa definir a música atual: com o player fechado, um pedido não vira o
atual sozinho e o comando de pular é recusado (medido na conta real na v1.8.0).
Com o player dele aberto, o app tenta deixar o pedido que está tocando como atual,
mas aí os dois players tocariam juntos. Para mostrar no chat o que toca no app,
use o recurso abaixo.

### Música atual no chat (comando e anúncio) — novo na 2.0

Em **Configurações › Integrações › Música atual no chat**:

- **Atualizar um comando do chat a cada música**: o app cria (ou reescreve) um
  comando personalizado do seu canal, `!musica` por padrão. Quem digitar `!musica`
  vê o que toca no app, com ou sem o player do Nightbot aberto. É um comando à
  parte: o `!currentsong` nativo continua mostrando só o que o player do Nightbot
  toca. A mensagem é configurável, com `{titulo}`, `{artista}`, `{album}`,
  `{pedido}` e `{link}`. Se já existir um comando com o mesmo nome que não foi criado
  pelo app, ele **não é alterado**: você escolhe outro nome ou clica em **Usar este
  comando**.
- **Anunciar cada música no chat** (opcional e separado): uma mensagem por música
  que toca por pelo menos 10 s, com intervalo mínimo configurável. Com trocas
  rápidas, só a última é anunciada.
- **Permissões extras**: o comando usa o escopo `commands` e o anúncio usa
  `channel_send` do Nightbot. Elas só são pedidas quando você clica em
  **Reconectar autorizando** com o recurso ligado; nada é ampliado sozinho. Para
  parar, desmarque a opção; para revogar, use **Desconectar** ou remova o app nas
  conexões da sua conta do Nightbot.
- **Testar** confere as permissões e a situação do comando sem alterar nada.
- Título e artista vêm do YouTube (de terceiros): as variáveis `$(...)` do Nightbot
  são neutralizadas, a mensagem nunca começa com `/`, `.` ou `!` e é cortada em 400
  caracteres.

### OBS

- **Arquivos**: `%APPDATA%\ytmusic-rs\now_playing.txt` (e, se quiser,
  `now_playing.json` + `now_playing_cover.jpg`) com a música atual e quem pediu, sem
  abrir porta de rede.
- **Overlay pronto**: ligue **Servidor local para o OBS (Browser Source)** em
  Integrações (desligado por padrão; porta 48913, ajustável) e use num Browser
  Source:
  - `http://127.0.0.1:48913/overlay.html` — cartão com capa grande;
  - `http://127.0.0.1:48913/overlay.html?modelo=barra` — barra estreita;
  - parâmetros: `&tema=claro` (fundo claro), `&autohide=5` (some 5 s depois de
    pausar e volta com fade), `&cores=capa` (fundo e destaque tirados da capa, com
    contraste garantido).

  O servidor só atende o próprio computador (`127.0.0.1`), só leitura, sem cache.
  Quem quiser montar o próprio overlay lê `/status.json` e a capa pelo endereço que
  ele anuncia em `cover_url` (`/cover.jpg?v=<faixa>&r=<n>`, presente quando
  `cover_state` é `ready`; `pending` = a capa da faixa nova ainda está chegando,
  `none` = sem capa). O endereço muda a cada capa e nunca devolve a da música
  anterior.

### Áudio separado para o VOD

Para a música tocar na live mas ficar fora do VOD da Twitch, mande o app para um
**cabo virtual** (VB-Cable, Voicemeeter ou SteelSeries Sonar) em **Áudio &
Equalizador › Dispositivo de saída** e, no OBS, capture esse cabo numa fonte de
áudio que só vai para as faixas da live. A seção **Áudio separado para o VOD** das
Integrações mostra o passo a passo.

### Discord

Rich Presence com música, artista, capa e tempo, num clique.

## Privacidade e segurança

**O que fica no seu computador**
- Sessão do Google e token do Nightbot criptografados com **DPAPI**, em pasta e
  arquivos que já nascem acessíveis só pelo seu usuário do Windows. Cookies e
  tokens nunca vão para logs.
- Histórico local, estatísticas, arquivos do PC que você toca, ajustes de sincronia
  das letras e posições de faixas longas ficam só no banco local.

**O que é enviado, e para quem** (só HTTPS, com certificados verificados)
- **YouTube/Google**: as buscas, páginas e streams que você abre, como no site; com
  login e a opção **Registrar o que eu ouço no histórico da minha conta** ligada, as
  reproduções também entram no histórico da conta, como no site. O **yt-dlp** (em
  `bin\`) faz a extração do áudio nesses mesmos domínios; com login, a sessão vai
  para ele pela entrada padrão, nunca em arquivo.
- **LRCLIB** (`lrclib.net`): título, artista, álbum e duração, para buscar letras
  quando o YouTube Music não tem a letra sincronizada.
- **MyMemory** (`api.mymemory.translated.net`), só com a tradução ligada e a letra na
  tela: o texto dos versos e o idioma. Nada da sua conta, da música ou do app além do
  nome e da versão dele.
- **Nightbot** (`api.nightbot.tv`), só se conectado: as operações da fila de
  pedidos e, se você ligar a música atual no chat, o título, o artista, o álbum,
  quem pediu e o link do YouTube da música atual.
- **GitHub** (`api.github.com`; se a API limitar a sua rede, a página
  `github.com/pedrobarbosa9/ytmusic-rs/releases/latest`; e o CDN de releases),
  só para checar e baixar atualizações (checagem automática opcional).
- **Discord**: só pelo cliente do Discord instalado, se você ligar o Rich Presence.

**Proteções**
- O atualizador só baixa os arquivos da release deste repositório, confere o
  SHA-256 antes de extrair e recusa caminhos fora da pasta e links no `.zip`.
- O servidor do OBS (desligado por padrão) só escuta em `127.0.0.1`, só aceita
  leitura e confere o `Host`.
- Arquivos de áudio malformados não derrubam o app: o decodificador (symphonia
  0.6) recusa com erro limpo e, se algo ainda entrar em pânico, a faixa é
  descartada e o motor continua.

## Solução de problemas

| Sintoma | O que fazer |
|---|---|
| Nada toca de repente | **Configurações › Sistema & Diagnóstico › Atualizar yt-dlp** |
| "Sem conexão com a internet" no topo | O app testa a rede sozinho e retoma a música do ponto em que parou. **Tentar agora** adianta o teste. Não precisa reiniciar |
| "3 faixas não tocaram… Reprodução parada" | O YouTube recusou três músicas em sequência, ou elas não abriram (o aviso diz o motivo). Aperte play para tentar de novo; se persistir, espere alguns minutos, troque de rede/VPN ou atualize o yt-dlp |
| "yt-dlp não encontrado" | Extraia o pacote de novo (o antivírus pode ter bloqueado `bin\yt-dlp.exe`) e clique em **Verificar de novo** |
| Faixa "exige conta" | Faça login |
| Erro de gateway / conexão segura recusada | VPN, proxy ou antivírus interceptando: troque de servidor ou de rede |
| Atualizador: "HTTP 403 em api.github.com" | A API do GitHub aceita 60 consultas por hora **por IP**; em rede compartilhada (operadora com CGNAT, empresa, VPN) o limite acaba rápido. Desde a 2.0.1 o app consulta a página de releases sozinho; se ela também falhar, espere o tempo indicado na mensagem ou use **Abrir página da versão** |
| Atualizador: "HTTP 403 em release-assets.githubusercontent.com" (ou outro host) | O download do pacote foi recusado (link assinado vencido, proxy ou antivírus): **Baixar e instalar** de novo ou **Abrir página da versão** e baixe o `.zip` |
| "A porta 48912 já está em uso" (Nightbot) | Troque a porta no Redirect URI das Configurações **e** no app do Nightbot |
| "Servidor do OBS não iniciou" | Outra coisa usa a porta 48913: troque a porta em Integrações e use o endereço novo |
| Pedido do chat não tocou | Veja o aviso no topo da tela Song Request (bloqueio, cooldown, repetição ou outro serviço) |
| `!currentsong` não mostra a música do app | Ele mostra o que o player do Nightbot toca, e a API não deixa outro programa definir isso. Use **Música atual no chat** (comando `!musica`) |
| "Falta a permissão commands/channel_send" | Clique em **Reconectar autorizando** em Integrações › Música atual no chat |
| "Já existe um comando !musica" | O app não altera comandos que não criou: troque o nome ou clique em **Usar este comando** |
| A voz soa com leve eco ao acelerar música | Limite conhecido do método que preserva o tom em música com muitos ataques; desligue **Preservar o tom** para o modo tradicional |
| A música pausou ao desligar o fone | Opção **Pausar se o dispositivo de saída desconectar** (Áudio & Equalizador) |
| O PC suspende no meio da playlist | Ligue **Impedir a suspensão do Windows enquanto a música toca** (Geral & Janela) |
| A letra aparece antes/depois da voz | Na tela Tocando agora (F) ou na aba Letras: **+0,5 s** / **−0,5 s** (fica salvo) |
| A tradução não aparece | A letra já está no seu idioma, ou a cota diária do serviço acabou (a dica do botão diz qual): ela volta no dia seguinte |
| "Vídeo indisponível" | A faixa não tem clipe que o app consiga abrir (ou exige conta/idade); a música segue com a capa. No Windows N, instale o Media Feature Pack |
| Arquivo do PC não entra na fila | Formatos aceitos: MP3, FLAC, M4A/AAC, OGG/Vorbis, Opus e WAV; arquivos com DRM são ignorados com aviso |
| Relatar um problema | **Abrir pasta de logs** e **Copiar resumo de diagnóstico** (sem dados pessoais). O log da sessão anterior fica guardado: dá para reiniciar o app antes de copiar |

## Arquitetura e tecnologia

| Peça | Papel |
|---|---|
| **Rust** (edição 2021) | Todo o app, num único executável com o CRT estático |
| **egui / eframe** (glow) | Interface imediata, com redesenho só quando algo muda |
| **symphonia 0.6** + **libopus** | Demux e decodificação (AAC, Opus, Vorbis, MP3, FLAC, WAV); Opus pela libopus de referência |
| **Media Foundation** + Direct3D 11 | Vídeo H.264 (opcional), com o decodificador do Windows; o MP4 fragmentado é lido por um demuxer próprio |
| **cpal** (via rodio) | Saída de áudio; reamostragem, EQ, WSOLA, fades e limitador no callback, sem alocação |
| **tokio** + **reqwest** (rustls) | Rede assíncrona, só HTTPS com as raízes da Mozilla |
| **SQLite** (rusqlite) | Preferências, cache, histórico, pool do Nightbot e downloads |
| **InnerTube** (`WEB_REMIX`) | A API do próprio YouTube Music |
| **yt-dlp** + **deno** | Extração do áudio (processos auxiliares em `bin\`) |
| APIs do Windows | SMTC, `ITaskbarList3`, bandeja, atalhos globais, DPAPI, energia, WebView2 (login) |

Detalhes internos, contratos entre módulos e medições por versão ficam no
[mapa técnico](docs/ai/technical-map.md); o relatório da 2.0 está em
[`docs/v2/relatorio-2.0.md`](docs/v2/relatorio-2.0.md).

## Compilar a partir do código-fonte

Requisitos:

- Rust estável com o alvo `x86_64-pc-windows-msvc`.
- Visual Studio Build Tools 2022 com C++, Windows SDK e **Ferramentas do CMake**
  (o CMake compila a libopus estática).

```powershell
cargo build --release                         # target\release\ytmusic-rs.exe
cargo build --release --no-default-features   # sem libopus/CMake (a qualidade Economia usa AAC)
cargo test                                    # testes offline (os ao vivo ficam em --ignored)
cargo clippy --all-targets -- -D warnings
powershell -ExecutionPolicy Bypass -File scripts\package-windows.ps1   # .zip + .sha256 em dist\
```

Recursos do Cargo: `opus` (padrão; Opus pela libopus) e `mimalloc` (alocador
alternativo, desligado; avaliado e não adotado).

## Licença

[Apache License 2.0](LICENSE). As licenças dos componentes de terceiros vão no
`THIRD_PARTY_NOTICES.txt` de cada pacote, inclusive a do **mecab-ipadic**, de onde vêm
as leituras do japonês.
