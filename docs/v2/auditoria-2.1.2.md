# ytmusic-rs 2.1.2 — relatório

Data: 18/12/2026. Base: v2.1.1 (`6b6fc49`). Máquina: Windows 11 26300, RTX 5060 Ti.
Nenhum teste tocou conta real, e os dados em `%APPDATA%\ytmusic-rs` não foram alterados.

## 1. O que mudou para quem usa

- **Música | Vídeo.** O vídeo vem permitido de fábrica e o seletor fica sobre a capa. Em
  *Música* o custo continua zero. Quem tinha desligado a opção continua com ela desligada.
- **Tocando agora.** Capa ou vídeo à esquerda; *A seguir*, *Letra* e *Relacionados* à direita.
  Clicar na barra do player abre a tela, e o botão no canto direito dela expande e recolhe.
- **Capas sem piscar.** O que está logo fora da tela já chega carregado.
- **Configurações** refeitas em cartões, com uma grade só e descrições curtas.
- **Seis estilos de letra** de fato diferentes entre si.
- **Song Request** sem o aviso fixo do `!currentsong`, que agora mora só em *Integrações*.
- **README** de 470 para 84 linhas; o conteúdo detalhado foi para [`docs/guia.md`](../guia.md).

## 2. Os 10 itens da revisão

Cada teste de regressão foi rodado sem a correção, para ver que falhava (nos itens 7, 8 e 10,
desfazendo a correção depois de pronta). O item 6 não muda comportamento e o 9 não tem efeito:
nesses não há o que fazer falhar.

| # | Item | Veredito | Evidência na 2.1.1 | Correção e teste |
|---|---|---|---|---|
| 1 | Degrau de volume no crossfade entre ganhos diferentes | **Confirmado** | `audio/output.rs:655`: o ganho da faixa entrava na saída e ainda rampava por 12 ms, enquanto a mistura do `decoder.rs` já contava com o novo. Medido: degrau de 0,105 na emenda | Ganho aplicado na entrada do `Consumer`, por amostra; `Chunk.mixed`. `v212_crossfade_with_different_gains_has_no_step` |
| 2 | WSOLA correlaciona com amostras que ainda não chegaram | **Confirmado** (abaixo de 1×) | `audio/stretch.rs`, `pull`: a 0,5× a referência ia até a amostra 4796 com a entrada em 4320; o resto era silêncio | Espera também `prev + hop + janela`. `v212_wsola_never_correlates_with_missing_input` |
| 3 | GPU que recusa abrir o decodificador derruba o vídeo | **Confirmado** | `video/mod.rs:658`: só a recusa no meio do vídeo tinha saída em software | `Worker::decoder` tenta de novo sem a GPU. `v212_gpu_that_refuses_to_open_falls_back_to_software` |
| 4 | Atalhos agem atrás de um diálogo | **Confirmado** | `ui/app.rs:3755`: o egui só segura o teclado quando algum controle tem o foco, e um diálogo aberto com o mouse não tem nenhum. Ctrl+K agia sempre | `keyboard()` sai cedo com diálogo ou login aberto. `v212_shortcuts_do_nothing_behind_a_dialog` |
| 5 | Troca de URL limitada pela mesma URL | **Confirmado**, efeito pequeno | `audio/stream.rs:395`: a mesma URL contava como nova e o resto era pedido de novo (2 pedidos grandes em vez de 1). Limitado a 5, e o resolvedor real quase sempre devolve outra | Exige `new != url`. `v212_same_limited_url_is_not_asked_for_everything_again` |
| 6 | Ramos iguais no controlador | **Confirmado**, inofensivo | `audio/controller.rs:2551`: os dois lados do `if` chamavam `play_index(i)` | Um ramo só. Sem mudança de comportamento |
| 7 | Fundo da tela cheia com a cor do texto | **Confirmado**, invisível | `ui/now_playing.rs:573` usava `on_light()`, preto só porque a tela cheia força a paleta escura | `theme::letterbox()`. `v212_letterbox_is_black_in_every_theme` |
| 8 | Importar CSV perde o álbum | **Confirmado** | `api/import.rs:244`: o arquivo virava texto "Artista - Música" e a coluna do álbum se perdia antes da busca | `ListFile.albums` volta em `ImportPanel::entries`. `v212_import_keeps_the_album_of_a_csv` |
| 9 | Sondagem sempre com a extensão `m4a` | **Procede no código, sem efeito** | `audio/decoder.rs:566`. O symphonia 0.6.1 ignora a dica (`Probe::next` recebe `_hint`) e reconhece pelo conteúdo | Passa a extensão real (`StreamFile::extension`), para não enganar quem lê |
| 10 | "Testar" do Nightbot usa o que estava salvo, não o que está na tela | **Confirmado** | `ui/app.rs:3384` mandava `NowTest` sem o rascunho | `NowTest(NowDraft)` e o lembrete de salvar. `nightbot_v212_now_test_uses_the_options_on_screen` |

## 3. Vídeo por padrão, com custo zero em *Música*

`v212_video_is_allowed_by_default_and_costs_nothing_in_song_mode` usa o app inteiro, com música
com clipe, vídeo nativo, as três abas, o mini-player e a volta de *Vídeo* para *Música*. Em todos
esses passos: 0 threads de vídeo, 0 pedidos, 0 bytes, 0 decodificadores, 0 texturas. Ao voltar
para *Música*, a textura sai e nenhum byte a mais é pedido. No soak em release, 0 threads de
vídeo nos ciclos sem vídeo.

O único efeito em *Música* é uma linha a mais (poucos KB) na mesma resposta do `yt-dlp` que já
traz o áudio, guardada para o clipe abrir na hora. Não há pedido extra.

**Limite conhecido:** quem salvou qualquer preferência na 2.1.0 ou 2.1.1 gravou o vídeo como
desligado junto com o resto, e o app não tem como distinguir isso de uma escolha. Para essas
pessoas a opção continua desligada; basta ligar **Permitir vídeo**.

## 4. Capas: pré-busca

Em `ui/thumbs.rs`:

- **Pré-busca** do que está até uma tela abaixo e meia acima, mais as capas das próximas faixas.
  Tem fila própria de 6 downloads e espera enquanto houver fila do que está na tela.
- A imagem pronta espera na **RAM** (teto de 4 MB) e vai para a GPU no quadro em que aparece; aí a
  cópia é solta. O que ninguém pede mais também sai.
- **Carga de linha que já passou** é cancelada. Antes, numa rolagem rápida, a fila ficava cheia de
  capas que ninguém mais via.
- **Um tamanho serve a outro**: a capa da barra aparece ampliada enquanto a grande chega.

O teto de **80 texturas** continua só do que foi mostrado.

Rolagem de uma lista de 300 faixas e volta, com 60 ms de espera por capa
(`live_v212_cover_popin`, release):

| Rolagem | Cinza no lugar da capa, sem pré-busca | Com pré-busca | Capas que chegaram prontas |
|---|---|---|---|
| Leitura, 6 linhas/s | 3,1% do que foi desenhado | 0,9% | 36 de 46 |
| Roda do mouse, 20 linhas/s | 11,6% | 0,9% | 166 de 178 |
| Rápida, 60 linhas/s | 40,9% | 2,3% | 493 de 518 |

No máximo 80 texturas e menos de 0,1 MB de capas na RAM. O que resta é a primeira tela, que não
tem como ser adivinhada.

**O primeiro desenho foi reprovado no soak.** Ele guardava na RAM também o que já tinha aparecido:
+5,5 MB de heap e cerca de 13 MB a mais de working set, para ganhar o que as 80 texturas
residentes já davam. Os números abaixo são do desenho final.

## 5. Os seis estilos de letra

Nas capturas da 2.1.1, *Classic* e *Lyric Glow* só diferiam pelo halo, *Apple Music* e *Opacity
Karaoke* eram iguais em letra sem tempo por palavra, e no tema Claro o halo era uma mancha preta.

| Estilo | Agora | Com tempo por palavra |
|---|---|---|
| Classic | Um tom só nos outros versos, sem enfeite | Corte seco na posição |
| Apple Music | À esquerda; os outros versos em 92% do tamanho e cada vez mais apagados | Varredura de borda macia |
| Lyric Glow | Halo largo e suave; no Claro, na cor de destaque | O halo anda com o canto |
| Burn | Chama em degradê; os versos cantados viram brasa e esfriam | A chama avança |
| Opacity Karaoke | Cantados acesos, por cantar quase transparentes | Cada palavra acende inteira |
| Spotlight | Palco escuro, foco e feixe de luz; no Claro, luz âmbar | O foco segue a palavra |

Valem para japonês, coreano, cirílico e latim, com Romaji e Translation. Nenhum usa textura nem
tamanho de fonte novo: o verso do *Apple Music* cresce por escala, e os degradês são cor por
vértice. Com a música parada, nenhum pede quadro. No Alto Contraste não há queda de opacidade,
então ali os estilos se parecem mais: legibilidade primeiro.

## 6. Importar a sessão do Chrome

**Veredito: não funciona, e não há caminho legítimo para funcionar.** Desde o Chrome 127 (julho
de 2024), os cookies são cifrados com
[App-Bound Encryption](https://security.googleblog.com/2024/07/improving-security-of-chrome-cookies-on.html):
um serviço do sistema só entrega a chave a um programa assinado pelo próprio navegador, para que
outro programa do mesmo usuário não leia a sessão. Desde o 136, a
[depuração remota](https://developer.chrome.com/blog/remote-debugging-port) também não abre o
perfil padrão. O `yt-dlp` não tem solução: com o Chrome aberto o arquivo fica travado
([#7271](https://github.com/yt-dlp/yt-dlp/issues/7271)) e, fechado, a chave não serve
([#10927](https://github.com/yt-dlp/yt-dlp/issues/10927)). As saídas que existem por aí injetam
código no navegador ou pedem administrador: é o que a proteção combate, e o app não faz isso.

Esta conclusão vem da documentação do Chrome, do código do `yt-dlp` e dos dois problemas abertos
nele. A importação não foi exercitada com o Chrome do usuário, para não mexer numa sessão real.

O que mudou:

- O erro cru do `yt-dlp` deu lugar a mensagens que dizem o motivo e o que fazer: navegador aberto,
  App-Bound Encryption, navegador não encontrado, ou outro erro.
- Se o navegador está aberto **e** cifra os cookies só para si, a mensagem diz que fechá-lo não
  deve bastar. Antes a pessoa fechava o Chrome só para cair no erro seguinte.
- O diálogo avisa antes de tentar. O app olha só se a chave existe no `Local State`; não lê nem
  decifra o valor.
- Continua funcionando onde a proteção não existe (políticas corporativas, builds antigos).

Caminhos que funcionam: **Entrar com o Google** (recomendado), Firefox e `cookies.txt`.

## 7. Atalhos

Os atalhos do app sempre estiveram ligados. Os que vêm desligados são os **globais**, e a decisão
é mantê-los assim:

- O Windows entrega a combinação só a quem a registrou (`RegisterHotKey`): ligados de fábrica, eles
  tirariam Ctrl+Alt+P, N, B, L, Y e M de todos os outros programas.
- Ctrl+Alt é o AltGr: em teclados como o polonês e o US-International, algumas dessas combinações
  digitam letras.
- As teclas de mídia já funcionam com o app em segundo plano, sem nada disso.

A tela agora diz isso em *Configurações › Aparência & Atalhos*, e a tabela ganhou T, I e Ctrl+Z,
que faltavam.

## 8. Configurações

Novo módulo `ui/settings.rs`. Seis abas, 27 cartões, as mesmas opções e os mesmos fluxos. Todos os
controles terminam na mesma borda; a linha inteira do interruptor é clicável; descrição curta na
linha e o texto completo na dica e na descrição do leitor de tela. Conferido por capturas em
900×560, 1280×720 e 1920×1080, escalas de 125%, 150% e 200%, Claro e Escuro, e por
`v212_settings_cards_share_one_grid`.

## 9. Validações

| Verificação | Resultado |
|---|---|
| `cargo test` | 685 ok, 0 falhas, 78 ignorados (+29 `v212_`) |
| `cargo clippy --all-targets -- -D warnings` | limpo |
| `cargo build --release`, e com `--no-default-features` | ok |
| `cargo audit` | 0 vulnerabilidades em 691 pacotes; os mesmos 7 avisos, nenhum no alvo Windows |
| Ao vivo, sem conta | `live_tls`, `live_engine_crossfade`, `live_video_from_youtube`, `live_controller` (4/4), `live_qa` (4/4) |
| `--shots v212` | 134 capturas: tela Tocando agora e vídeo, Song Request, seis estilos e Configurações, em 3 tamanhos, 4 escalas e até 3 temas. Revistas em folhas de contato, por amostra em cada grupo, e apagadas |
| Pacote | 79.413.367 bytes; exe 28.788.736 bytes, só DLLs do sistema, ID do Discord embutido, SHA-256 conferido |

**`--soak 5` em release**, 2.1.1 publicada e 2.1.2 do `.zip` extraído, na mesma tarde e máquina:

| | 2.1.1 | 2.1.2 |
|---|---|---|
| Texturas, máximo | 80/80 | 80/80 |
| Tamanhos de fonte | 9/9 | 9/9 |
| Threads de vídeo | 0 | 0 |
| Heap do Rust | 8,1 MB | 8,1–8,9 MB |
| Working set na bandeja | 22,0–24,9 MB | **19,1–21,6 MB** |
| Working set no fim do ciclo | 48,1–51,1 MB | 57,6–62,7 MB |
| Memória privada, ciclo 1 → 5 | 120,7 → 123,0 MB | 118,0 → 136,5 MB |
| Quadros nos 15 s de bandeja | 1 | 1 |
| Capas: espera média · pior caso | não media | 14 ms · 378 ms |

**O working set com a janela aberta subiu.** O fim do ciclo é medido segundos depois de a janela
voltar da bandeja, enquanto a memória ainda se enche. Medindo a cada 5 s durante o ciclo inteiro, a
2.1.2 fica de 2 a 3 MB acima nos mesmos instantes, e 5 a 6 MB logo depois da volta. A memória
privada oscila entre rodadas (a 2.1.1 terminou em 123 e em 132 MB em duas delas) e cresce no ritmo já
conhecido do driver de vídeo. O heap do app fica estável.

**A bandeja ficou mais leve** porque o quadro em que a janela se esconde ainda era desenhado até o
fim, e baixava e subia de novo para a GPU as capas que tinham acabado de ser liberadas.

## 10. O que fica em aberto

- A importação do Chrome só volta a funcionar se os navegadores mudarem a proteção dos cookies.
- Perda de dispositivo de áudio com aparelho real segue sem teste (pendência da 2.1.1).
