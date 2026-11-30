# ytmusic-rs

Cliente desktop nativo e leve para o YouTube Music no Windows, escrito em Rust. Ele fala direto com a API InnerTube (`WEB_REMIX`) e não abre navegador nem Electron: a janela usa ~100 MB de RAM e, na bandeja, a música continua com 0% de GPU.

> Projeto independente, sem afiliação com o Google ou o YouTube. Use com a sua própria conta e respeite os Termos de Serviço do YouTube.

## Instalação (Windows 10/11 x64)

1. Baixe `ytmusic-rs-v1.3.1-windows-x64.zip` na página de [Releases](https://github.com/pedrobarbosa9/ytmusic-rs/releases) (e, se quiser, confira o `.sha256`).
2. Extraia numa pasta qualquer (ex.: `C:\Programas\ytmusic-rs`).
3. Abra o `ytmusic-rs.exe`. Pronto: nada para instalar.
4. (Opcional) **Configurações › Janela e bandeja do sistema**: **Criar atalho no Menu Iniciar** e **Iniciar com o Windows (minimizado na bandeja)**.

O pacote é **autossuficiente**: traz, na subpasta `bin\`, o `yt-dlp.exe` (extração do áudio) e o `deno.exe` (runtime JS que o yt-dlp usa para faixas que exigem conta e para a qualidade Alta de 256 kbps), ambos binários oficiais com o SHA-256 conferido. O `ytmusic-rs.exe` usa o CRT estático, então também não precisa do Visual C++ Redistributable. O único componente do sistema usado é o WebView2 da janela de login do Google, que já vem no Windows 10/11 atualizado (o Nightbot usa o navegador padrão).

```
ytmusic-rs\
├── ytmusic-rs.exe            (o único .exe para abrir)
├── bin\
│   ├── yt-dlp.exe
│   └── deno.exe
├── README.md
├── LICENSE
└── THIRD_PARTY_NOTICES.txt   (licenças do yt-dlp, do Deno e das bibliotecas Rust)
```

**Manter funcionando:** o YouTube muda o player de tempos em tempos. Se as músicas pararem de tocar, abra **Configurações › Extração de áudio (yt-dlp) › Atualizar yt-dlp**. O próprio yt-dlp baixa a versão nova do GitHub e confere as somas assinadas. A versão em uso aparece na mesma tela.

**Versões novas do app:** **Configurações › Sistema e diagnóstico › Verificar atualizações do app** consulta a última release no GitHub; com **Verificar novas versões automaticamente** ligado, a consulta acontece sozinha uma vez por dia e uma versão nova aparece como um aviso discreto (⬆ vX.Y.Z) na barra superior. Nada é baixado nem instalado sozinho: o aviso só abre a página da release.

**Uso 100% portátil:** a pasta pode ir para um pendrive. Para levar também os dados (banco, downloads offline e sessão), defina `YTMUSIC_DATA_DIR`:

```powershell
$env:YTMUSIC_DATA_DIR = "D:\ytmusic-dados"; .\ytmusic-rs.exe
```

Os programas são procurados nesta ordem: `bin\` ao lado do `ytmusic-rs.exe`, a própria pasta do `ytmusic-rs.exe` (pacotes até a v1.3.0, que tinham tudo na raiz), o `PATH` e as pastas do winget. **Configurações › Sistema e diagnóstico** mostra a origem de cada um (ex.: `Empacotado (bin\yt-dlp.exe)` ou `Sistema (PATH)`). Também dá para apagar a pasta `bin\` do pacote e usar versões instaladas no sistema (`winget install yt-dlp.yt-dlp`, `winget install DenoLand.Deno` ou Node.js). Se faltar algo, um aviso no topo da janela explica o que fazer, com o botão **Verificar de novo**.

## Login

- **Entrar com o Google**: abre uma janela segura num processo separado. Ao terminar, só os cookies da sessão do YouTube ficam salvos, criptografados com DPAPI (só a sua conta do Windows consegue ler). O perfil temporário do navegador é apagado.
- **Importar do navegador**: o Firefox é lido de forma nativa, **mesmo aberto** (o `cookies.sqlite` e o `-wal` são copiados com leitura compartilhada para uma pasta privada, lidos e apagados na hora). Os outros navegadores são lidos pelo yt-dlp.
- **cookies.txt**: arquivo no formato Netscape.
- Quando a sessão expira, aparece um aviso com o botão "Renovar login", e a música não para.

## Recursos

- Início com chips de humor e rolagem infinita, Explorar, páginas de artista, álbum e playlist, busca com autocomplete, histórico, melhor resultado e filtros.
- Biblioteca da conta (playlists, curtidas, álbuns, artistas, histórico) e edição de playlists.
- **Gostei nas listas**: músicas curtidas mostram o polegar cheio em playlists, álbuns, resultados de busca e "Principais músicas" do artista, como no site. Clique no polegar para curtir ou remover direto da lista; a mudança vale na hora em todas as telas abertas e na barra do player.
- **Playlists colaborativas**: selo "Playlist colaborativa" com o número de colaboradores, **Adicionado por** em cada faixa (como no site), **votos** em cada faixa (apoiar ▲ / reprovar ▼, com o placar; clicar de novo desfaz), criação de playlist colaborativa no diálogo "Nova playlist" e o botão **Gerenciar colaboração**, que abre a playlist no YouTube Music para convidar pessoas pelo link.
- **Filtro e ordenação nas listas**: em playlists, álbuns, curtidas e downloads, **🔍 Filtrar** (ou **Ctrl+Shift+F**) filtra na hora por título, artista, álbum ou quem adicionou (sem diferenciar acentos), e **Ordenar por** reorganiza por título, artista, duração ou quem adicionou. Clicar numa faixa toca exatamente a lista filtrada, nessa ordem.
- **Salvar fila como playlist** (aba **A seguir**) e aviso de **música repetida** antes de adicionar a uma playlist ("Esta música já está na playlist. Adicionar mesmo assim?", com a opção de adicionar só as que faltam).
- Capas dos mixes personalizados ("Minha Supermix", mixes por tema e de descobertas).
- Títulos em japonês, coreano e chinês (ex.: "宇多田ヒカル - First Love") usam as fontes do próprio Windows (Yu Gothic/Meiryo, Malgun Gothic, Microsoft YaHei), carregadas sem aumentar o uso de memória.
- Player igual ao site: uma música avulsa vira rádio infinito, automix ao fim de álbuns, chips da fila ("Descobrir", "Em alta"...), arrastar para reordenar, aleatório, repetir (fila ou faixa), Gostei/Não gostei e alternância Música ↔ Vídeo mantendo a posição.
- Painel com **A seguir**, **Letras** (oficial do YouTube Music ou LRCLIB, sincronizada com clique para pular) e **Relacionados**. As letras ficam guardadas no banco local: abrem na hora da segunda vez e funcionam sem internet (as faixas baixadas levam a letra junto). Títulos de videoclipe como "Artista - Música (Official Video) [HD] ft. Fulano" são limpos numa segunda busca no LRCLIB.
- **Estatísticas e histórico local** (**Biblioteca › Estatísticas**): **mais tocadas** (últimos 7 dias, últimos 30 dias ou todo o período), **artistas mais ouvidos** e o **histórico local pesquisável** com tudo o que tocou neste computador. Funciona 100% offline, sem login, e mesmo com o histórico da conta Google pausado ou com "Registrar histórico" desligado; clique para tocar ou use o menu para enfileirar.
- **Modo offline**: baixe faixas ou fixe álbuns e playlists inteiros, em **AAC/M4A** (compatibilidade máxima) ou **Opus/WebM** (cerca de metade do espaço; medido: 2,9 MB contra 5,6 MB na mesma faixa), escolhido em **Configurações › Modo offline**. Ao fixar uma playlist ou um álbum, a aba **Downloads** mostra o progresso do lote (**"Baixando 14 de 80…"**, a faixa atual e os MB) com o botão **Cancelar lote**. Nas Configurações, a barra de armazenamento separa **Músicas offline** e **Cache de capas**, com **Limpar cache de capas** e **Remover faixas não-fixadas**. O player mostra **⬇ Offline** quando toca do disco e **Streaming** quando toca pela internet.
- **Início rápido**: ao abrir um álbum ou playlist, a URL da primeira faixa (e os dados de volume do YouTube) são preparados em segundo plano (uma de cada vez, só depois de a tela assentar), e ao começar um rádio a segunda faixa já fica pronta. Medido ao vivo: do clique ao som em **~0,05 s** com a faixa preparada, contra ~2,7 s a frio. Clicar enquanto a pré-resolução ainda roda aproveita o mesmo processo do yt-dlp. O áudio chega em fluxo contínuo e o decodificador começa com os primeiros 16 KB.
- **Saída de áudio, equalizador e crossfade** (**Configurações › Áudio**): escolha o dispositivo (DAC, fone USB, Voicemeeter, Elgato Wave Link…) ou **Padrão do sistema**, com troca na hora; **equalizador de 10 bandas** (31 Hz a 16 kHz, ±12 dB) com pré-amplificação e os presets Flat, Bass Boost, Vocal, Acústico e Personalizado (salvos no banco local), aplicado antes do limitador; **crossfade** de 0 a 5 s, só no aleatório e no rádio/mix (álbuns e playlists em ordem continuam sem lacuna).
- Reprodução gapless (a próxima faixa é preparada ~20 s antes do fim), normalização de volume e o melhor formato que o YouTube entrega em cada qualidade: **Alta** (Opus ou AAC 256 kbps com Premium; sem Premium, Opus ~130–160 kbps), **Média** (Opus ~130–160 kbps, ou AAC 128 kbps) e **Economia** (Opus ~50–70 kbps, metade dos dados, 48 kHz em banda cheia). O decodificador abre Opus (WebM/Ogg), AAC-LC (M4A), Vorbis, MP3 e FLAC. Se o formato escolhido não abrir, a faixa toca na hora pelo AAC 128 kbps, sem erro na tela.
- **Rede instável, VPN e proxy**: respostas 502/503/504 e conexões derrubadas são refeitas sozinhas (2 novas tentativas curtas, no YouTube Music e no download do áudio; o yt-dlp repete forçando IPv4). Numa **troca de Wi-Fi ou micro-queda** no meio da música, o streaming espera a rede voltar por até **20 s** (ajustável em **Configurações › Reprodução**, 0–120 s) e retoma o download do byte exato onde parou; uma conexão parada por 8 s conta como queda. Quando não passa, a tela explica em português (erro de gateway, conexão lenta, proxy, certificado recusado) e sugere trocar o servidor da VPN.
- **Nightbot Song Request**: o app vira o player dos pedidos do chat (sem o player do Nightbot aberto no navegador). Veja abaixo.
- **Temas**: YouTube Music Dark (padrão), OLED Preto Puro, Meia-Noite, Alto Contraste e temas próprios em JSON, com troca instantânea, **cor de destaque** própria sobre qualquer tema e **Duplicar tema atual como JSON**.
- **Diagnóstico**: **Configurações › Sistema e diagnóstico** mostra as versões exatas em uso (ytmusic-rs, yt-dlp, deno/node e libopus), **Abrir pasta de logs** e **Copiar resumo de diagnóstico** (versões, preferências técnicas e os últimos avisos do log, sem conta, cookies, tokens, IPs nem caminhos com o seu nome de usuário).
- **Integração com o Windows**: controles de mídia do sistema (overlay e teclas físicas), ícone na bandeja com a **música atual no topo do menu** e **Pausar/Reproduzir** conforme o estado, fechar ou minimizar para a bandeja (a interface hiberna e a música continua), iniciar com o Windows já na bandeja e atalho no Menu Iniciar.
- **Fechar pela primeira vez**: o X pergunta se é para **Minimizar para a bandeja** ou **Sair do aplicativo**, com **Lembrar minha escolha** (dá para mudar depois em Configurações).
- **Janela e mini-player lembram posição e tamanho** (conferidos contra os monitores conectados: um monitor desligado nunca deixa a janela fora da tela). O mini-player tem barra de progresso que dá para clicar ou arrastar, **Gostei** rápido, "sempre no topo" e a opção **opacidade reduzida quando sem foco**.
- Menu completo (clique direito ou ⋮) em músicas e cards: rádio, tocar a seguir, fila, adicionar à playlist, ir para o álbum ou artista, baixar e copiar link.
- A fila, a posição, o volume, o aleatório e o repetir voltam como estavam ao reabrir o app.
- Timer de desligamento, atalhos globais configuráveis e Discord Rich Presence (opcionais, desligados por padrão; o Rich Presence funciona com um clique usando o aplicativo do ytmusic-rs, e o Application ID próprio continua opcional).
- Abrir o app de novo traz a janela que já está aberta (instância única).

### Nightbot Song Request (pedidos do chat)

1. Em [nightbot.tv/account/applications](https://nightbot.tv/account/applications), clique em **New App**, dê um nome e cole em Redirect URI exatamente `http://127.0.0.1:48912/callback` (o botão **Copiar URL de redirecionamento** das Configurações copia esse valor). Depois abra o app, clique em **New Secret** e copie o Client ID e o Client Secret.
2. No app: **Configurações › Nightbot Song Request**, cole o Client ID e o Client Secret e clique em **Conectar Nightbot**. A autorização abre no **seu navegador padrão** (onde você já está logado na Twitch/YouTube); ao autorizar, o navegador volta para `127.0.0.1:48912`, onde o app escuta só até receber essa resposta (prazo de 5 minutos, botão **Cancelar conexão**). O token fica criptografado com DPAPI em `%APPDATA%\ytmusic-rs\nightbot.dat` e é renovado automaticamente. Quem já tinha cadastrado `http://localhost:53682/callback` pode manter: qualquer `http://127.0.0.1:<porta>/…` ou `http://localhost:<porta>/…` funciona, desde que seja igual nos dois lugares.
3. Ligue o **Modo Nightbot** (nas Configurações ou no botão da aba **A seguir**).

Com o modo ligado, o app consulta a fila do Nightbot a cada 6 s (ajustável de 5 a 30 s, com espera progressiva se a rede falhar): os pedidos tocam logo depois da música atual, na ordem do chat, e a fila e o player mostram **Pedido por @usuario**. Quando um pedido termina, ou quando você clica em Próxima, ele sai da fila do Nightbot. Sem pedidos, a fila/rádio do YouTube Music continua, ou a playlist reserva do Nightbot, se você escolher. Remover um pedido da fila do app também o remove do Nightbot. Feche o player do Nightbot no navegador para não tocar em dobro.

No menu ⋮ (ou clique direito) de um pedido na fila: **Mover para o topo (Promover)** leva o pedido ao topo da fila do Nightbot, e **Pular e remover do pool** pula a música e a tira do pool comunitário. Em **Configurações › Nightbot Song Request › Pular pedidos com mais de N min** (0 = sem limite), pedidos mais longos saem da fila do Nightbot sem tocar, e o pool e a playlist reserva não sorteiam músicas acima do limite.

#### Pool comunitário (quando a fila do chat acaba)

Na aba **A seguir** (e em **Configurações › Nightbot Song Request**) há o interruptor **Repetir pedidos concluídos aleatoriamente quando a fila acabar**, desligado por padrão. Funciona assim:

- Todo pedido do chat que **toca até o fim** entra no pool (uma vez por música, com quem pediu por último). Pedido pulado, seja por **Próxima**, tecla de mídia, atalho global, menu da bandeja ou outra faixa escolhida, **não** entra.
- Com o Modo Nightbot e o interruptor ligados, quando a fila do Nightbot fica vazia o app sorteia do pool, sem repetir até passar por todas as músicas. A faixa aparece como **Pool Nightbot • Pedido antes por @usuario**.
- Assim que entra um pedido novo no chat, ele toma o lugar do sorteado e toca logo depois da música atual.
- Ao lado do interruptor aparece quantas músicas há no pool; **Gerenciar** abre a lista para tirar músicas uma a uma, e **Limpar pool** apaga tudo (pede confirmação).

Para overlays (OBS → Texto de arquivo), ligue **Gravar a faixa atual em now_playing.txt**: o arquivo `%APPDATA%\ytmusic-rs\now_playing.txt` passa a conter `Música - Artista (Pedido por @usuario)`. Com **Também gravar now_playing.json e now_playing_cover.jpg**, a mesma pasta ganha (sem abrir nenhuma porta de rede) a capa da faixa e um JSON para overlays em navegador/script:

```json
{ "title": "Música", "artist": "Artista", "album": null, "video_id": "…", "url": "https://music.youtube.com/watch?v=…",
  "duration": 213, "position": 42, "requested_by": "@usuario", "source": "chat", "state": "playing",
  "cover": "now_playing_cover.jpg", "updated_at": 1764500000000 }
```

`source` é `chat`, `pool`, `playlist` (reserva) ou `null`; `state` é `playing`, `paused` ou `stopped`. Os arquivos são regravados quando a faixa, o estado ou a posição (seek) mudam, de forma atômica (o OBS nunca lê meio arquivo) e nunca através de um atalho/link simbólico.

### Temas

**Configurações › Aparência › Tema** troca na hora (Cancelar volta ao anterior). **Cor de destaque** aplica uma cor própria sobre qualquer tema (8 cores rápidas ou o seletor de cor; **Cor do tema** volta à original), sem editar arquivos. **Duplicar tema atual como JSON** grava `%APPDATA%\ytmusic-rs\themes\<tema>-copia.json` com todas as cores do tema atual (inclusive o destaque escolhido), seleciona a cópia e mostra o arquivo no Explorer: edite e escolha o tema de novo para recarregar. Para criar um tema do zero, use **Abrir pasta de temas** e crie um `.json` como o `exemplo-ambar.json` que já vem lá:

```json
{ "name": "Meu tema", "base": "midnight", "colors": { "accent": "#ff8800", "row_hover": "#ffffff14" } }
```

`base` é um dos presets (`ytm-dark`, `oled`, `midnight`, `high-contrast`); as cores aceitam `#RRGGBB` ou `#RRGGBBAA`, e as que você não citar vêm da base. Cada arquivo pode ter até 64 KB (UTF-8, com ou sem BOM); atalhos/links simbólicos e arquivos corrompidos são ignorados, com o motivo no log. As chaves disponíveis são `bg`, `sidebar`, `player`, `popup`, `surface`, `hover`, `pressed`, `window`, `window_stroke`, `faint`, `separator`, `toast`, `placeholder`, `text`, `text_dim`, `on_light`, `on_dark`, `disabled`, `outline`, `accent`, `selection`, `error`, `danger`, `warning_bg`, `warning`, `avatar`, `offline`, `row_hover`, `row_active`, `nav_hover`, `nav_selected`, `menu_hover`, `icon_hover`, `progress_track`, `toggle_on`, `scrim`, `scrim_strong`, `play_badge` e `banner_shade`.

### Atalhos

| Tecla | Ação |
|---|---|
| Espaço | Tocar/pausar |
| ← / → | Voltar/avançar 5 s |
| ↑ / ↓ | Volume +5% / −5% |
| Shift+N / Shift+P | Próxima/anterior |
| S | Aleatório |
| R | Repetir (fila → faixa → desligado) |
| Q | Abrir a fila (A seguir) |
| G | Ir até a faixa atual na fila |
| Ctrl+F (ou Ctrl+L, `/`) | Buscar |
| Ctrl+Shift+F | Filtrar a lista aberta (playlist, álbum, curtidas, downloads) |
| Alt+← / Alt+→ | Voltar/avançar na navegação (ou os botões ← → no topo) |
| L | Curtir/descurtir |
| M | Silenciar |
| Ctrl+M | Mini-player |
| Globais (opcionais) | Ctrl+Alt+P (tocar/pausar), Ctrl+Alt+N / Ctrl+Alt+B (próxima/anterior), Ctrl+Alt+L (curtir), Ctrl+Alt+Y (mostrar/ocultar), configuráveis |

## Privacidade e segurança

- A sessão fica só em `%APPDATA%\ytmusic-rs\session.dat`, criptografada com DPAPI e com permissão de acesso apenas para o seu usuário. Um `session.dat` gravado por uma versão antiga recebe essa permissão automaticamente ao abrir o app, sem novo login. Nada de cookies em logs ou mensagens de erro.
- O token do Nightbot (e o Client Secret) ficam só em `nightbot.dat`, com DPAPI e a mesma permissão restrita. "Desconectar" revoga o token no Nightbot e apaga o arquivo. A autorização acontece no navegador do sistema; o app só abre a porta de retorno em `127.0.0.1` durante a conexão, aceita apenas a resposta com o `state` aleatório gerado para ela (e com `Host` de loopback) e fecha a porta em seguida. A API do Nightbot não documenta PKCE e exige o Client Secret.
- O pool comunitário guarda no banco local só título, artista, duração e o nome de exibição de quem pediu; nada disso sai do computador.
- O yt-dlp roda sem cookies. Só quando uma faixa exige conta é que os cookies vão pelo **stdin** do processo, nunca em arquivo ou na linha de comando.
- Conexões apenas por HTTPS (rustls, com as autoridades certificadoras da Mozilla embutidas, não as do Windows) e só para domínios do YouTube/Google, do LRCLIB (letras) e, se você conectar, da API do Nightbot. Certificado inválido nunca é aceito: uma VPN, proxy ou antivírus que intercepte o HTTPS faz a conexão falhar com o aviso "Conexão segura recusada". O proxy das variáveis `HTTPS_PROXY`/`ALL_PROXY`/`NO_PROXY` é respeitado (túnel com o HTTPS ponta a ponta). As miniaturas vêm apenas dos CDNs de imagem do Google (e, para a arte dos mixes personalizados, de `music.youtube.com/image/`).
- O histórico de reprodução vai para a sua conta só se "Registrar histórico" estiver ligado nas Configurações. O histórico local (aba Estatísticas) fica só no banco do computador.
- **Verificador de atualização**: o único endereço do GitHub que o app consulta é `https://api.github.com/repos/pedrobarbosa9/ytmusic-rs/releases/latest` (allowlist exata, sem cookies nem dados da conta; só o `User-Agent` `ytmusic-rs/<versão>` que a API exige). A consulta automática vem **desligada**; o botão consulta só quando clicado.
- Mensagens de erro e o log nunca mostram URLs assinadas, IPs (servidor de VPN/proxy, IP público), credenciais de proxy, cookies ou tokens.
- "Iniciar com o Windows" grava só o valor `ytmusic-rs` em `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` (sem administrador), com o caminho do programa entre aspas; desligar apaga o valor. O atalho do Menu Iniciar é criado pela API do Windows (sem PowerShell) na pasta "Programas" do seu usuário.
- Dados locais: `%LOCALAPPDATA%\ytmusic-rs` (banco, cache de capas, downloads offline, log).
- **DLLs**: logo ao abrir, o app restringe a busca de DLLs ao `System32` (`SetDefaultDllDirectories`), então uma DLL maliciosa deixada na pasta de Downloads ou ao lado do `ytmusic-rs.exe` não é carregada. Os auxiliares de `bin\` só são usados se forem arquivos comuns (atalhos simbólicos e junções são recusados) e sempre pelo caminho completo.

## Solução de problemas

| Sintoma | O que fazer |
|---|---|
| Aviso "yt-dlp não encontrado" | O `yt-dlp.exe` do pacote foi apagado ou bloqueado pelo antivírus: extraia de novo e clique em **Verificar de novo**. |
| Uma faixa específica não toca ("exige conta") | Faça login (o `deno.exe` do pacote já cobre o modo logado). |
| Parou de tocar tudo de repente | O YouTube muda com frequência: **Configurações › Atualizar yt-dlp**. (Instalado pelo winget? `winget upgrade yt-dlp.yt-dlp`.) |
| "Sem conexão com a internet" | As músicas baixadas continuam tocando em **Biblioteca › Downloads**. |
| "O YouTube não respondeu (erro de gateway)" / "A conexão demorou demais" | Um intermediário (VPN, proxy, rede da empresa) não obteve resposta do YouTube mesmo depois das novas tentativas. Troque o servidor da VPN, desligue-a por um momento ou tente de novo. |
| "Conexão segura recusada" | O certificado apresentado não é confiável: algo está interceptando o HTTPS (VPN com inspeção, proxy corporativo, antivírus). Desligue a inspeção de HTTPS para o app ou use outra rede. |
| "Falha no proxy" | O proxy de `HTTPS_PROXY`/`ALL_PROXY` recusou ou não respondeu: confira o endereço ou remova a variável e abra o app de novo. |
| Janela de login não abre | Instale o WebView2 Runtime da Microsoft. |
| "Não há suporte para seu navegador" ao conectar o Nightbot | Era a janela embutida da v1.1.1; a partir da v1.1.2 a autorização abre no navegador padrão. |
| "A porta 48912 já está em uso" | Outro programa usa a porta: feche-o ou troque a porta do Redirect URI nas Configurações **e** no app do Nightbot. |
| "Formato de áudio não suportado" | Corrigido na v1.1.2: era o servidor de mídia recusando (403) as URLs que o yt-dlp do pacote gerava sem login, mostrado como erro de formato. Se uma faixa ainda falhar ao abrir, o app tenta de novo pelo AAC 128 kbps; persistindo, **Configurações › Atualizar yt-dlp** e envie o log. |
| Importar do Firefox falha | Na v1.1.2 a importação funciona com o Firefox aberto; confira se você está logado no YouTube nesse perfil do Firefox (o perfil usado é o mais recente). |
| Pedidos do Nightbot não aparecem | Confira em **A seguir** se o Modo Nightbot está ligado e se há erro ao lado do botão; "Sessão do Nightbot expirou" = conecte de novo nas Configurações. |
| O pool não toca quando a fila esvazia | O interruptor do pool precisa estar ligado junto com o Modo Nightbot, e o pool precisa ter músicas (só entram pedidos que tocaram até o fim). Com um limite de duração, músicas mais longas não são sorteadas. |
| Sem som depois de trocar a saída de áudio | O dispositivo foi desconectado: o app volta para o padrão do sistema sozinho; escolha de novo em **Configurações › Áudio** quando ele voltar. |
| O crossfade não acontece num álbum | É de propósito: crossfade só no aleatório e no rádio/mix; álbuns e playlists em ordem ficam sem lacuna (gapless). |
| A janela abriu no lugar errado depois de mudar de monitor | A posição salva só é usada se a barra de título cair num monitor conectado; senão a janela abre no centro. |
| A música para ao trocar de Wi-Fi | A espera por reconexão (padrão 20 s) cobre trocas rápidas; para redes que demoram mais, aumente em **Configurações › Reprodução › Reconexão em quedas de rede**. |
| Downloads offline ocupando muito espaço | Mude o formato para **Opus/WebM** (vale para os novos downloads) e use **Remover faixas não-fixadas**/**Limpar cache de capas** em **Configurações › Modo offline**. |
| Logs para relatar um problema | **Configurações › Sistema e diagnóstico › Abrir pasta de logs** (`%LOCALAPPDATA%\ytmusic-rs\ytmusic-rs.log`, sem cookies nem tokens) e **Copiar resumo de diagnóstico** para colar no relato. |

## Consumo de recursos (release, Ryzen 7 5700X, RTX 5060 Ti, Windows 11)

CPU em % do total da máquina (16 threads, como no Gerenciador de Tarefas). Entre parênteses, % de um núcleo.

| Cenário | RAM (working set / privado) | CPU | GPU |
|---|---|---|---|
| Tocando, janela visível parada | 102 MB / 97 MB | 0,010 % (0,15 %) | 0,04 % |
| Tocando, oculto na bandeja | 14–19 MB / ~90–120 MB | 0,03–0,09 % (0,5–1,4 %) | **0,00 %** (nenhum frame) |
| Minimizado (sem bandeja) | ~11 MB de working set | 0 % parado | 0 % |
| Janela vazia do egui (só o driver OpenGL) | ~130 MB, o piso do driver, não do app | — | — |

## Compilar do código-fonte

Requisitos: Rust estável (MSVC) e o Visual Studio Build Tools (C++, com o Windows SDK, que fornece o `rc.exe` para o ícone, e as "Ferramentas do CMake", que compilam o libopus da qualidade Economia). O `.cargo/config.toml` liga o CRT estático e aponta o cmake do VS Build Tools 2022. Com outra edição do Visual Studio, defina `CMAKE` com o caminho do `cmake.exe`, ou compile sem Opus com `cargo build --release --no-default-features` (nesse caso a Economia volta ao AAC).

```powershell
cargo build --release          # target\release\ytmusic-rs.exe
cargo test                     # testes offline (parsers, QA de bordas, layout em várias resoluções)
cargo clippy --all-targets -- -D warnings
powershell -ExecutionPolicy Bypass -File scripts\package-windows.ps1   # zip autossuficiente em dist\
```

A arquitetura, os contratos internos e as decisões técnicas estão em [`CLAUDE.md`](CLAUDE.md).

## Limitações

- O HE-AAC (itag 139) não é usado, porque o decodificador não tem SBR. Downloads offline em AAC/M4A: Alta = 256 kbps se a conta tiver, senão 128 kbps; em Opus/WebM: Alta = itag 251 (~130–160 kbps), Média = 250 (~70 kbps), Economia = 249 (~50 kbps). Trocar o formato não converte os arquivos já baixados.
- As estatísticas contam uma reprodução por faixa iniciada (inclusive as puladas) e o "tempo de música" soma a duração das faixas, então é aproximado.
- O "Gostei" das linhas vem com a página: uma curtida feita em outro aparelho aparece ao recarregar a tela. A busca informa só "curtida" ou "não curtida" (o "Não gostei" aparece nas outras listas).
- A alternância Música ↔ Vídeo depende de o YouTube Music oferecer a versão vinculada para a conta/região.
- Playlists colaborativas: o convite de colaboradores fica no site (o botão **Gerenciar colaboração** abre a playlist lá); o painel "Colaborar" é carregado sob demanda pelo cliente web e não tem endpoint público na resposta da playlist. Os votos chegam com a página: votos de outras pessoas aparecem ao recarregar.
- O crossfade troca a faixa na tela no começo da transição; a troca entre faixas de taxas diferentes (44,1 e 48 kHz) é reamostrada linearmente só durante a mistura.
- A opacidade reduzida do mini-player usa a transparência de janela do Windows (camada do DWM); capturas de tela de alguns programas mostram a janela opaca.
- Somente Windows 10/11 x64.

## Licença

[Apache License 2.0](LICENSE).
