# ytmusic-rs

Cliente desktop **nativo** do YouTube Music para Windows, escrito em Rust.
Fala direto com a API do YouTube Music, sem navegador embutido nem Electron.

> Projeto independente, sem afiliação com o Google ou o YouTube. Use com a sua própria conta e respeite os Termos de Serviço do YouTube.

## Por que usar

- **Leve de verdade**: ~100 MB de RAM com a janela aberta e CPU perto de zero tocando.
- **0% de GPU na bandeja**: escondido, a interface não desenha nada e a música continua.
- **Início rápido**: as faixas são preparadas em segundo plano (ao abrir um álbum, ao parar o cursor sobre uma música, a próxima da fila), e o som começa quase na hora do clique.
- **Portátil e autossuficiente**: um `.zip` com tudo dentro; nada para instalar — e o próprio app se atualiza quando você pede.

## Recursos

- Início, Explorar, busca com autocomplete, artistas, álbuns, playlists e a biblioteca da sua conta (curtidas, playlists, histórico), com edição de playlists e playlists colaborativas.
- Player completo: rádio e automix como no site, **Reprodução automática** (liga/desliga na aba **A seguir**; controla só as recomendações — álbuns, playlists e a fila que você escolheu tocam sempre até o fim), fila arrastável com as **faixas anteriores** a um clique ("Mostrar N faixas anteriores") e a avaliação de cada faixa, aleatório, repetir, Gostei/**Não gostei** (também no menu ⋮ de qualquer música, inclusive na busca e na fila), Música ↔ Vídeo.
- **Cole um link** do YouTube Music ou `youtu.be` na busca (música, álbum, playlist ou artista) e ele abre/toca na hora.
- **Tocando agora** (tecla **F** ou **⌃** na barra do player): tela imersiva com a capa em alta resolução, fundo em degradê com as cores da capa e a **letra sincronizada em modo karaokê** — clique num verso para ir até ele e ajuste a sincronia com **−0,5 s / +0,5 s** quando a letra do LRCLIB vier adiantada ou atrasada (o ajuste fica salvo para aquela música e vale também na aba Letras).
- **Mini-player** (Ctrl+M ou menu ⋮): janela compacta e sempre no topo com capa, título, artista, Reproduzir/Pausar em destaque, Gostei, tempo e progresso; se adapta ao tamanho que você der a ela (mostra o álbum com altura sobrando) e ganha um tom discreto das cores da capa, sempre com o texto legível.
- Letras sincronizadas (YouTube Music ou LRCLIB), guardadas para funcionar offline.
- **Paleta de comandos (Ctrl+K)**: busca instantânea, sem acento, para abrir playlists da biblioteca, trocar o dispositivo de saída, aplicar presets do equalizador, trocar o tema, mudar a velocidade e disparar as ações do player — tudo pelo teclado.
- **Velocidade de 0,5× a 2,0×** (menu ⋮ do player, Shift+. / Shift+, ou a paleta; o tom acompanha a velocidade) e **retomada de faixas longas**: sets, lives e podcasts com mais de 20 minutos lembram onde você parou e oferecem **Retomar** quando voltam a tocar.
- **Arquivos do seu PC**: arraste MP3, FLAC, M4A/AAC, OGG/Vorbis, Opus ou WAV (ou uma pasta) para a janela — entram na fila — ou use **Abrir arquivos do PC…** (Ctrl+O) para tocar na hora, com o mesmo equalizador e a mesma saída de áudio.
- **Envios**: as músicas que você enviou ao YouTube Music aparecem na Biblioteca, na aba **Envios**.
- **Modo offline**: baixe faixas ou fixe álbuns e playlists em AAC/M4A ou Opus/WebM (metade do espaço), com **1 a 3 downloads ao mesmo tempo**, um botão para **converter as faixas antigas** para o formato escolhido e **Exportar para uma pasta**: cópias com título, artista, álbum e capa embutidos (M4A ou Opus), prontas para outro player ou para o celular.
- **Importar lista de músicas**: cole "Artista - Música" (uma por linha) ou abra um `.txt`/`.csv` (inclusive o do Exportify); o app procura cada uma no YouTube Music, mostra o que achou para você revisar e cria a playlist na sua conta.
- Áudio: escolha do dispositivo de saída (com a opção de **pausar se o fone desconectar** em vez de passar o som para os alto-falantes), **equalizador de 10 bandas** com presets, normalização de volume, reamostragem cúbica 44,1 ↔ 48 kHz, crossfade de até **12 s** (aleatório, rádio e, se quiser, playlists em ordem) e reprodução sem lacuna (gapless) em álbuns.
- Estatísticas locais: mais tocadas, artistas mais ouvidos e histórico pesquisável, 100% no seu PC.
- Integração com o Windows: controles de mídia do sistema, **Anterior / Reproduzir-Pausar / Próxima na miniatura da barra de tarefas** e progresso no ícone (verde tocando, amarelo pausado), opção de **impedir a suspensão** enquanto toca, bandeja, atalhos globais, iniciar com o Windows, mini-player e instância única.
- Temas (Dark, **Claro**, OLED, Meia-Noite, Alto Contraste e temas próprios em JSON) com cor de destaque e a opção **Seguir o modo claro/escuro do Windows** (troca sozinho entre o Claro e o tema escuro escolhido).
- **Visualizador de áudio** opcional (barras discretas do espectro na barra do player e na tela Tocando agora; desligado por padrão e sem custo nenhum quando oculto, minimizado ou na bandeja).
- Integrações: **Nightbot Song Request** (tela própria na barra lateral, com a fila do chat e o pool da comunidade separados; liga e desliga sozinho pelo contexto; **moderação** com bloqueio de música/artista, cooldown por pessoa e anti-repetição), **overlay para o OBS** (arquivos ou um servidor local opcional com dois modelos prontos), ajuda para **separar a música do VOD** e **Discord Rich Presence**.
- **Atualizador assistido**: o aviso **⬆ vX.Y.Z** baixa a versão nova do GitHub, confere o SHA-256 oficial, troca os arquivos e reabre o app — com progresso e cancelar.

## Instalação e uso rápido

1. Baixe `ytmusic-rs-vX.Y.Z-windows-x64.zip` em [Releases](https://github.com/pedrobarbosa9/ytmusic-rs/releases) (o `.sha256` ao lado serve para conferir).
2. Extraia numa pasta qualquer (ex.: `C:\Programas\ytmusic-rs`).
3. Abra o **`ytmusic-rs.exe`**.

Requisitos: Windows 10/11 x64. O pacote já traz o **yt-dlp** (extração do áudio) e o **deno** (runtime JS que o yt-dlp usa no modo logado) prontos em `bin\`, e o executável não precisa do Visual C++ Redistributable.

```
ytmusic-rs\
├── ytmusic-rs.exe
├── bin\
│   ├── yt-dlp.exe
│   └── deno.exe
├── README.md, LICENSE
└── THIRD_PARTY_NOTICES.txt
```

- **Login**: "Entrar com o Google" (janela própria), importar a sessão do navegador (Firefox mesmo aberto) ou um `cookies.txt`. Sem login, a busca e a reprodução funcionam do mesmo jeito.
- **Se as músicas pararem de tocar**: o YouTube mudou o player. Abra **Configurações › Sistema & Diagnóstico › Atualizar yt-dlp**.
- **Versões novas**: o aviso **⬆ vX.Y.Z** na barra superior (ou **Configurações › Sistema & Diagnóstico › Atualizações do app**) abre o atualizador: **Baixar e instalar** baixa o `.zip` oficial da release com barra de progresso e **Cancelar download**, confere o SHA-256 com o `.sha256` publicado antes de extrair qualquer coisa e mostra **Reiniciar e atualizar** — o `ytmusic-rs.exe` e o `bin\` são trocados, o app reabre na versão nova e os `.old` somem na abertura seguinte. Configurações, sessão, pool e downloads (`%APPDATA%\ytmusic-rs`) não mudam. Se a pasta do app não aceitar escrita (ex.: `C:\Program Files`), o app avisa e oferece abrir a pasta e a página da versão para atualizar à mão. Nada é baixado sem o seu clique; a checagem automática (1× por dia) é opcional.
- **Portátil com os dados junto**: `$env:YTMUSIC_DATA_DIR = "D:\ytmusic-dados"; .\ytmusic-rs.exe`

## Configurações

O menu lateral organiza tudo em seis categorias:

| Categoria | O que tem |
|---|---|
| Geral & Janela | O que o X faz, minimizar na bandeja, impedir a suspensão do Windows enquanto toca, iniciar com o Windows, atalho no Menu Iniciar |
| Reprodução & Offline | Reprodução automática, qualidade, normalização, crossfade (0–12 s; "também em playlists ordenadas"), reconexão, formato, downloads simultâneos (1–3), conversão das faixas antigas e espaço dos downloads |
| Áudio & Equalizador | Dispositivo de saída, "pausar se o dispositivo de saída escolhido desconectar", equalizador de 10 bandas, pré-amp e presets (aplicados na hora) |
| Aparência & Atalhos | Tema (inclusive o Claro), seguir o modo claro/escuro do Windows, cor de destaque, exportar tema em JSON, visualizador de áudio, atalhos globais e tabela de atalhos |
| Integrações | Conexão do Nightbot (Client ID/Secret conferidos enquanto você digita, **Testar conexão**), limite de duração, pool comunitário, moderação (cooldown, anti-repetição, lista de bloqueados), arquivos e servidor local do OBS, áudio separado para o VOD e Discord |
| Sistema & Diagnóstico | Atualizações do app (verificar, baixar e instalar), versões e origem de yt-dlp/deno/libopus, atualizar yt-dlp, logs e resumo de diagnóstico |

## Atalhos

| Tecla | Ação |
|---|---|
| Espaço | Tocar/pausar |
| ← / → | Voltar/avançar 5 s |
| ↑ / ↓ | Volume +5% / −5% |
| Shift+N / Shift+P | Próxima/anterior |
| Ctrl+K | Paleta de comandos |
| F / Esc | Abrir/fechar a tela Tocando agora |
| Shift+. / Shift+, | Velocidade um passo acima/abaixo (0,5×–2,0×) |
| Ctrl+O | Abrir arquivos de áudio do PC |
| S / R | Aleatório / repetir |
| Q / G | Abrir a fila / ir até a faixa atual |
| Ctrl+F / Ctrl+Shift+F | Buscar / filtrar a lista aberta |
| L / M | Curtir / silenciar |
| Ctrl+M | Mini-player |
| Alt+← / Alt+→ | Navegar |

Atalhos globais (opcionais, configuráveis): Ctrl+Alt+P tocar/pausar, Ctrl+Alt+N/B próxima/anterior, Ctrl+Alt+L curtir, Ctrl+Alt+Y mostrar/ocultar. As teclas de mídia do teclado funcionam sempre.

## Integrações

**Nightbot Song Request** — o app vira o player dos pedidos do chat:

1. Em [nightbot.tv/settings/connections](https://nightbot.tv/settings/connections) (o botão **Criar app no Nightbot** abre essa página), clique em **New App** e cole como Redirect URI exatamente `http://127.0.0.1:48912/callback` (o botão **Copiar URL de redirecionamento** copia).
2. Abra o app criado, clique em **New Secret** e cole o **Client ID** e o **Client Secret** em **Configurações › Integrações** (Ctrl+V ou o botão **Colar** ao lado de cada campo). Cada campo é conferido na hora: URL colada no lugar errado, espaço no meio, texto curto demais ou o Secret igual ao Client ID aparecem em vermelho antes de conectar.
3. **Conectar Nightbot** abre a autorização no seu navegador padrão. **Testar conexão** confere o token e mostra o nome do canal conectado. Depois, abra **Song Request** na barra lateral.

**Sem interruptor: o Song Request segue o que você está fazendo.** Abrir a tela **Song Request** (com o Nightbot conectado) ou tocar algo dela (**▶ Tocar fila**, **▶ Tocar pool agora**, duplo clique num pedido ou no pool) ativa o modo na sessão: o app busca a fila do chat e os pedidos tocam antes do resto. Com ele ativo, dá para navegar à vontade por Início, Explorar, Biblioteca e busca sem atrapalhar a live. Assim que você toca **qualquer coisa do YouTube Music** — Reproduzir, Aleatório ou Rádio de um álbum/playlist, uma música da busca, do Início, da Biblioteca, de Downloads ou da aba A seguir —, o Song Request é desativado na hora: o álbum toca até o fim sem voltar para o pool. Para voltar, abra a tela Song Request: o cartão do topo mostra **"Ativo na sessão atual"** ou **"Inativo — reproduzindo catálogo do YouTube Music"** com o botão **Retomar Song Request** (os pedidos voltam a tocar depois da música atual). Cada vez que o app abre, o Song Request começa inativo.

Na tela **Song Request** ficam o estado da sessão e o interruptor do pool, uma linha **"⏭ Próximo: …"** que diz o que toca em seguida (pedido do chat com quem pediu, pool da comunidade, playlist reserva ou o rádio do YouTube Music), o que está tocando agora (com o selo **PEDIDO DO CHAT** ou **POOL DA COMUNIDADE** e quem pediu, com **Pular**, **Pular e remover do pool** e **Abrir letras**), a **fila de pedidos do chat** (promover para o topo, remover, **duplo clique para tocar já**; com o player parado, o botão **▶ Tocar fila** começa pelo 1º pedido) e o **pool da comunidade** (busca, remover, limpar, **duplo clique para tocar já** e o botão **▶ Tocar pool agora**) — lado a lado em janelas largas, em abas nas estreitas. A aba **A seguir** fica com a faixa atual e as próximas do YouTube Music (o que já tocou fica recolhido em **Mostrar N faixas anteriores**; pedidos/pool nunca aparecem ali) e um cartão "Song Request ativo • N pedidos na fila". O item da barra lateral mostra um ponto verde com o Song Request ativo e quantos pedidos aguardam.

Com a fila do chat vazia, o app sorteia pedidos antigos que tocaram até o fim (**pool comunitário**, a partir de 1 música salva): o sorteado já entra como próximo enquanto o último pedido toca, sem silêncio, e o sorteio continua até chegar um pedido novo, que passa na frente. Sem pool, segue com o rádio ou a playlist reserva — e com a **Reprodução automática** desligada nenhuma faixa nova entra sozinha. Feche o player do Nightbot no navegador para não tocar em dobro. Com ele fechado, o Nightbot fica **sem música atual** — a API dele não deixa outro programa definir uma (medido na v1.8.0) —, então o painel e o `!songs current` não mostram a faixa que toca no app (a tela Song Request avisa uma vez); cada pedido sai da fila de lá quando termina ou é pulado. Com o player do Nightbot aberto (ex.: tocando a playlist dele), o app tenta fazer do pedido a música atual de lá. Se um pedido ou sorteado não puder tocar (vídeo removido, privado ou bloqueado na região), o app o pula na hora, tira o pedido da fila do Nightbot (sem levá-lo ao pool) e mostra um aviso curto na tela Song Request — nada fica tentando a mesma música; três falhas seguidas param a reprodução com um aviso.

**Moderação** — na tela Song Request, **Bloquear…** (no "Tocando agora") pula a música e a coloca numa lista de bloqueio local — só a música ou o artista/canal inteiro —, e o 🚫 de cada pedido faz o mesmo direto da fila. Em **Configurações › Integrações** ficam o **cooldown por pessoa** (cada pessoa do chat pede 1 música a cada N minutos), o **bloqueio de repetição** (ignora a música que tocou nos últimos N minutos) e a lista de bloqueados com **Desbloquear**. Pedido recusado sai da fila do Nightbot, nunca entra no pool e aparece por alguns minutos no topo da tela com o motivo; pedido de outro serviço (ex.: SoundCloud) fica no Nightbot com um aviso, porque o app só toca YouTube. O dono do canal não sofre cooldown nem bloqueio de repetição.

**OBS** — `%APPDATA%\ytmusic-rs\now_playing.txt` (e, opcionalmente, `now_playing.json` + `now_playing_cover.jpg`) com a música atual e quem pediu, sem abrir porta de rede. Para um overlay pronto, ligue **Servidor local para o OBS (Browser Source)** em **Configurações › Integrações** (desligado por padrão; porta 48913, ajustável) e cole no Browser Source um dos endereços mostrados ali (botão **Copiar**):

- `http://127.0.0.1:48913/overlay.html` — cartão com capa grande;
- `http://127.0.0.1:48913/overlay.html?modelo=barra` — barra estreita (lower third); acrescente `&tema=claro` para fundo claro.

Os dois mostram capa, título, artista, uma barra de progresso animada e "Pedido por @usuario", e se ajustam ao tamanho do Browser Source. Quem quiser montar o próprio overlay lê `/status.json` e `/cover.jpg`. O servidor só atende o próprio computador (`127.0.0.1`), só leitura, e não guarda nada em cache.

**Áudio separado para o VOD** — para a música tocar na live mas ficar fora do VOD da Twitch (evitando silenciamento por direitos autorais), mande o app para um **cabo virtual** (VB-Cable, Voicemeeter ou SteelSeries Sonar) em **Áudio & Equalizador › Dispositivo de saída** e, no OBS, capture esse cabo numa fonte de áudio própria que só vai para a faixa da live (Propriedades avançadas de áudio: marque só as faixas da live e desmarque a "Twitch VOD Track"). A seção **Áudio separado para o VOD** das Integrações mostra a saída atual e o passo a passo; a tela Song Request mostra por onde a música está saindo.

**Discord** — Rich Presence com música, artista, capa e tempo, num clique.

## Privacidade e segurança

- Sessão do Google e token do Nightbot criptografados com DPAPI, numa pasta e em arquivos que já nascem acessíveis só pelo seu usuário do Windows (inclusive no `--login` e na importação de cookies); nada de cookies ou tokens em logs.
- Apenas HTTPS, com certificados verificados, e só para os domínios do YouTube/Google, do LRCLIB, da API do Nightbot (se conectado) e da API de releases do GitHub (se pedido).
- O atualizador só baixa os arquivos da release deste repositório em `github.com` (e do CDN de releases do GitHub para onde ele redireciona), confere o SHA-256 antes de extrair, recusa caminhos fora da pasta e links no `.zip` e guarda o download numa pasta só do seu usuário.
- O servidor do OBS (desligado por padrão) só escuta em `127.0.0.1`, só aceita leitura com o `Host` do próprio computador e não envia nada para fora; a exportação offline só cria pastas e arquivos novos, nunca sobrescreve.
- O histórico local e as estatísticas nunca saem do computador — nem os arquivos de áudio do PC que você toca, o ajuste de sincronia das letras e a posição das faixas longas (só no banco local).

## Solução de problemas

| Sintoma | O que fazer |
|---|---|
| Nada toca de repente | **Configurações › Sistema & Diagnóstico › Atualizar yt-dlp** |
| "yt-dlp não encontrado" | Extraia o pacote de novo (o antivírus pode ter bloqueado `bin\yt-dlp.exe`) e clique em **Verificar de novo** |
| Faixa "exige conta" | Faça login |
| Erro de gateway / conexão segura recusada | VPN, proxy ou antivírus interceptando: troque de servidor ou de rede |
| "A porta 48912 já está em uso" (Nightbot) | Troque a porta no Redirect URI das Configurações **e** no app do Nightbot |
| "Servidor do OBS não iniciou" | Outra coisa usa a porta 48913: troque a porta em **Integrações** e use o endereço novo no Browser Source |
| Pedido do chat não tocou | Veja o aviso no topo da tela Song Request: música/artista bloqueado, cooldown da pessoa, repetida há pouco ou de outro serviço (SoundCloud) |
| `!songs current` não mostra a música do app | Limitação da API do Nightbot: sem o player dele aberto não existe música atual e nenhum programa consegue definir uma. Os pedidos tocam e saem da fila normalmente |
| "Não foi possível abrir o navegador" | Defina um navegador padrão no Windows ou acesse o endereço mostrado na mensagem |
| A música pausou sozinha ao desligar o fone | É a opção **Pausar reprodução se o dispositivo de saída escolhido desconectar** (Áudio & Equalizador): reconecte o fone ou escolha outra saída e dê play. Desligada, o som passa para o padrão do Windows |
| O PC suspende no meio da playlist | Ligue **Impedir a suspensão do Windows enquanto a música toca** (Geral & Janela); pausado, a suspensão volta a valer |
| A letra aparece antes/depois da voz | Na tela **Tocando agora** (F) ou na aba Letras: **+0,5 s** atrasa a letra, **−0,5 s** adianta; fica salvo para a música |
| Arquivo do PC não entra na fila | Formatos aceitos: MP3, FLAC, M4A/AAC, OGG/Vorbis, Opus e WAV (PCM). Arquivos protegidos (DRM) e outros formatos são ignorados com um aviso |
| Relatar um problema | **Abrir pasta de logs** e **Copiar resumo de diagnóstico** (sem dados pessoais) |

## Compilar a partir do código-fonte

Requisitos: Rust estável (MSVC) e Visual Studio Build Tools 2022 (C++, Windows SDK e "Ferramentas do CMake", usadas pelo libopus).

```powershell
cargo build --release                         # target\release\ytmusic-rs.exe
cargo build --release --no-default-features   # sem libopus/cmake (Economia em AAC)
cargo test
cargo clippy --all-targets -- -D warnings
powershell -ExecutionPolicy Bypass -File scripts\package-windows.ps1   # zip em dist\
```

Arquitetura, contratos internos e medições por versão: [`CLAUDE.md`](CLAUDE.md) e [`docs/ai/technical-map.md`](docs/ai/technical-map.md).

## Licença

[Apache License 2.0](LICENSE).
