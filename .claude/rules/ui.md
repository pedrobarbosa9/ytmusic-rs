---
paths:
  - "src/ui/**/*.rs"
---

# Regras da UI (`src/ui/`)

Detalhes: `docs/ai/technical-map.md` §2 (`ui/`), §3 (`Action`, `DialogAction`, `AppMsg`, temas, listas), §6 (bandeja, Gostei, geometria) e §7 (tipografia, cores, testes de UI). Leia só a seção com `offset`/`limit`.

## Atlas de fontes e texturas
- Teto estrito de **9 tamanhos de fonte** (`theme::SIZES` = 12, 13, 14, 15, 18, 20, 24, 34, 44). Cada tamanho novo rasteriza glifos de novo no atlas do egui (RAM + cópia no driver; já levou o WS de 105 para 163 MB). Nunca `FontId::new` arbitrário: use `theme::font*`.
- Texturas de capa: LRU de no máximo **80** (`thumbs::MAX_TEXTURES`, não despeja o visível), 6 downloads simultâneos; `cancel_pending` ao trocar de tela; `clear` ao ir para a bandeja.
- **Pré-busca de capas (v2.1.2)**: lista ou carrossel novo chama `widgets::prefetch_rows`/`prefetch_thumb` para o que está logo fora da tela. `ThumbCache::prefetch` só enche a RAM (`MAX_DECODED`, 4 MB, e só com o que **ainda não** apareceu): nunca cria textura, não acorda a janela, tem 6 downloads próprios e espera enquanto houver fila do que está na tela. Guardar na RAM também o que já foi mostrado custou +5,5 MB de heap e ~13 MB de WS no `--soak`: não volte a isso. Carga na fila de uma linha que saiu da tela é cancelada em 2 quadros; enquanto a capa no tamanho certo não chega, aparece `stand_in`.

## Renderização reativa
- Repaint só quando preciso: tocando 500 ms, letra sincronizada visível: no começo do verso seguinte (v2.1.0, `PanelState::lyrics_wake`; 33 ms só no verso com tempo por palavra), vídeo na tela: a cada quadro dele, arrastando seek 16 ms, download ativo 1 s, minimizado/oculto nada.
- Bandeja = **0% de GPU**: desde a v1.5 a janela oculta é só `SW_HIDE` (o eframe 0.37 não entra mais em `Poll`; medido no `--soak`: CPU ~0%, invisível ao SO, posição/Snap intactos — minimizar + cloak + tool window saíram); oculta, todo repaint passa por `os::window::request_repaint` (no-op) e o `update` retorna logo no início.
- Nada de trabalho pesado por frame: HTTP/yt-dlp/SQLite lentos vão por `spawn` → `AppMsg`.

## Fontes e glifos
- CJK vem das fontes do Windows (`theme::install_cjk`: Yu Gothic/Meiryo/MS Gothic, Malgun/Gulim, YaHei/SimSun), por último no fallback de regular e negrito (v2.1.0: a família em negrito tem as versões em negrito delas, e todas levam `FontTweak::y_offset_factor` de `baseline_shift` — o egui centraliza a altura das fontes na linha e a Yu Gothic subia ⅓ do corpo ao lado do latim), mapeadas com `MapViewOfFile` (`FontData::from_static`), nunca `fs::read`/`from_owned`.
- A fonte padrão não tem `⋮` nem `🗗`: o ⋮ é desenhado e o mini-player usa `🗕`. `layout_no_tofu_in_ui_strings` varre os literais.

## Cores e textos
- Cores só pelos acessores `theme::<cor>()`; nenhum `Color32` solto nas telas nem constante de cor fora do `palette!` em `theme.rs`. Cor nova = linha no `palette!` + presets + README.
- Texto/ícone sobre o destaque: `theme::on_accent()`, nunca `on_dark()` fixo.
- Todo texto visível em pt-BR. Widgets desenhados à mão expõem rótulo via `widget_info` (no egui 0.37 quem não tem `WidgetInfo` nem entra na árvore de acessibilidade); barras fixas novas chamam `a11y_group(ui, nome)` dentro do painel e entram em `layout_tests::audit`.
- Entradas (combo, slider, campo) sempre com nome acessível: `dialogs::labeled_row`, `.labelled_by(rótulo.id)` ou `ui.name_inputs(nome, …)` — o kittest 0.37 reprova entrada sem nome.
- Campo com `hint_text`: `name_inputs`/`label_inputs_by`/`labeled_row` **não** o nomeiam (o egui conta o placeholder como nome; o AccessKit não o expõe como rótulo) — use `.labelled_by(rótulo.id)` ou `.accessible_name(nome)`. Botão de ícone: nome em palavras (`widget_info`/`icon_name`), nunca o emoji. `v171_every_interactive_control_has_an_accessible_name` acusa nome vazio ou só de símbolos.

## Padrões de código
- Interação nova = variante em `Action` (`actions.rs`) + braço em `YtmApp::handle_action`; diálogo novo = `Dialog`/`DialogAction` + `handle_dialog`.
- egui 0.37: painéis por `egui::Panel::{top,bottom,left,right}(…).show(ui, …)` dentro de `App::ui`; popups por `egui::Popup` (`CloseOnClickOutside` + `widgets::close_menus` nos itens com submenu).
- Ações otimistas (Gostei, voto) aplicam na hora e desfazem com o valor anterior se a API recusar.
- Diálogo novo só por `widgets::modal(ctx, id)` (v2.1.1: margem 20×16, canto 14); `egui::Modal` direto volta aos 6 px de um menu.
- Modais altos: rolagem com `altura da tela − 210` (200–470 px) para caber em 900×560. Configurações (`ui/settings.rs`, v2.1.2): cada aba é uma pilha de `card` com linhas de uma grade só (`toggle`, `row`, `pick`, `slider_row`, `number_row`, `block`); descrição curta na linha, o texto completo por `explain` (dica + leitor de tela); altura da linha sempre do texto medido. Geometria fixa por `settings_geometry` (até 620 px) e rodapé desenhado em **todo** frame (pular o rodapé no frame de uma prévia fazia o modal tremer).
- Links externos só por `YtmApp::open_external` (allowlist + `ShellExecuteW`, erro visível); `ctx.open_url` não faz nada (recurso `links` desligado). Widget extra numa linha de `egui::Grid` vai na célula da ÚLTIMA coluna (`with_layout(left_to_right(Center))`): coluna do meio herda a largura do frame anterior (40 px).
- Sliders sempre por `widgets::slider` (o egui estende o preenchimento pelo `corner_radius` de 18 dos botões); valor ao lado em caixa de largura fixa. `TextEdit` em formulários com id fixo (`Id::unique`).

- 2.0.0: estado de widget por página só funciona porque `pages::show` desenha o conteúdo em `push_id(("page-content", st.id))` (o conteúdo da `ScrollArea` não herda o id dela). Linha de faixa: larguras só por `widgets::row_columns` (nunca frações de uma largura que pode ser negativa); cabeçalho de coleção reserva a altura depois de saber onde o texto termina.
- 2.0.0: campos de texto têm o fundo `surface` (`text_edit_bg_color`); com o `extreme_bg` (= fundo do modal) eles sumiam nos temas escuros.

- Menu de música: `widgets::song_menu_items(ui, track, extra, rows, out)` — passe o `RowLikes` da tela (logado ganha "Não gostei"); a barra do player passa `RowLikes::NONE` (tem os polegares).
- Barra de tarefas (`os::taskbar`) e "impedir suspensão" (`os::power`) não passam pela UI: estado publicado pela thread `ytm-os`; nada de chamar `ITaskbarList3` fora da thread da janela.

- 2.1.0: letra só por `lyrics_view::{verses, toolbar, follow_button}` (Tocando agora e aba Letras): estilo novo = variante em `LyricsStyle` + braços de `presence`/`verses`; nunca textura nem tamanho fora da escala (`theme::step`). O texto é medido com cor de marcador e pintado com a cor do momento (mudar de verso não refaz layout).
- 2.1.2: os seis estilos têm um traço só de cada um (tabela no topo de `lyrics_view.rs`; `v213_styles_differ_*` e `v212_lyric_styles_are_distinct_*` acusam dois iguais). Degradê, varredura e o esmaecimento das bordas saem de `recolor`/`tint` (cor por vértice, uma pintura); halo e clarão são malhas. O `blur_width` do egui deixa um risco quando o borrão passa da altura da forma: use `capsule`.
- 2.1.2: a tela Tocando agora tem o seletor `Música | Vídeo` sobre a capa e as abas A seguir/Letra/Relacionados ao lado (`np.tab`); fila e relacionados são desenhados pelos mesmos `queue`/`panel::related` do painel, por `now_playing::Side`. Atalho que leva a uma aba olha `np.open` antes de abrir o painel.
- 2.1.2: com diálogo ou login na frente, `keyboard()` não lê tecla nenhuma (o egui só segura o teclado quando algum controle tem o foco).
- 2.1.3: verso que recua nunca por opacidade fixa: `dimmed(cor, fundo, contraste mínimo, presença)`, com o fundo real daquela altura (`Backdrop::at`); `v213_every_style_is_legible_on_any_cover` confere todos os temas × capas. Controle novo da letra vai no botão **Aa ⏱** (`adjust_button`), menos à esquerda e mais à direita; a linha principal tem só romanização, tradução e estilo.
- 2.1.3: Música | Vídeo **nunca some** por falta de clipe: `VideoView::clip` (`Clip::{Off, Yes, Checking, Ask, Searching, Failed, Missing(motivo)}`) só é `Off` com o modo vídeo desligado. O mesmo `now_playing::media_switch` serve à tela e ao painel (`QueueUi::video`); lugar novo que mostre o vídeo entra em `YtmApp::video_view` (`visible` e a altura em pixels).
- 2.1.4: clipe que o YouTube não informa é buscado só por `YtmApp::clip_of` (modo Vídeo **e** área à vista); em Música nada pode ser pedido nem lido (`v214_music_mode_never_searches`). Tarefa nova presa à faixa = `clip_hunt::Hunt` (`aim`/`cancel`/`finish(ticket)`), nunca comparar só o id. Critérios só em `api/clip.rs`; mudou um, suba `RULES`. Com Vídeo escolhido e só a capa, o motivo aparece (`clip_note`/`clip_line`).
- 2.1.4: numa área já reservada, pinte (`paint_at`, `painter()`): `ui.put` move o cursor do layout e o que vem depois pula.
- 2.1.5: no modo Vídeo, primeiro `YtmApp::is_video` (a fila ou `WatchInfo::media`): vídeo toca a própria imagem e **nunca** passa por `clip_of`. Clipe oficial com outra duração = `Clip::Far(gap)`: a tarja vira o botão `clip_offer` (tela e painel) e só troca com o pedido do usuário (`Hunt::ask`, que morre com a faixa). Imagem que não abre = `VIDEO_GONE` na mesma tarja. Letra com `Lyrics::shifted` ganha o aviso e os passos de 5 s dentro de `lyrics_view::toolbar`: lugar novo com letra usa a mesma barra.
- 2.1.3: lista horizontal só por `widgets::rail` (setas + pontas esmaecidas) ou, sem setas, `fade_ends`; fora do fundo da página, dentro de `widgets::with_backdrop`. Linha de botões que possa apertar mede as larguras antes de desenhar (`queue::actions_row`), nunca dois layouts de lados opostos na mesma linha. Sliders: bolinha = contorno do egui, que é traçado **por fora** do raio.
- 2.1.3: duas listas de faixas na mesma página precisam de `push_id` próprio (os ids do ⋮ e do polegar saem do índice). `ui.columns` justifica os textos: use `with_layout(top_down(Min))` dentro de cada coluna.
- 2.1.0: com a tela Tocando agora larga (`now_playing::hosts_transport`) a barra do player é a compacta (`BarState::immersive`, 52 px): controle novo na barra precisa existir nos dois desenhos. Por cima do vídeo, cores só dentro de `theme::over_video` (paleta escura, só nesta thread).
- 2.1.0: estado do vídeo só por `YtmApp::video_view` (um lugar liga, dorme e encerra); quem esconde a janela chama `video.hide()`. Tela cheia = `set_video_full` (marca `window::set_fullscreen_flag`: a geometria dela nunca é salva).
- 2.1.1: falha de rede numa tela, painel ou "carregar mais" se resolve sozinha (`retry_at`/`retries` do `PageState`/`PanelState`) e o texto diz isso (`widgets::RETRIES_ALONE`); continuação e conteúdo já na tela nunca são apagados por uma falha. Tela vazia = `widgets::empty_state` (ícone, título, dica), nunca uma linha cinza solta.
- 2.1.1: menu lateral só por `fit_sidebar` (recolhe com o painel aberto abaixo de `TIGHT_WIDTH`; o ☰ vence). Ícone ao lado de texto é pintado na altura do texto: como rótulo, a métrica da fonte de ícones o desloca.
- Linha "rótulo + controle": `ui.set_min_height(…)` antes do rótulo (senão ele fica no topo da linha).

## Testes
- `egui_kittest` 0.37 (`cargo test layout_`, `v11_`, `v112_`, `v113_`, `v12_`, `v13_`, `v131_`, `v132_`, `v133_`, `v134_`, `v135_`, `v14_`, `v15_`); spinners repintam sempre: `run_steps`, não `run`. `click()` é clique de ponteiro (precisa estar visível): use `click_accesskit()`; eventos por `h.event(…)` (1 frame de 0,25 s por evento: duplo clique = os 2 cliques em `h.input_mut().events` + `h.step()`).
- v2.1.1: teste com o app inteiro começa por `cache::paths::isolated::this_test()` (pasta e banco só dele) e espera com `wait` o que o controlador aplica em outra thread. Nenhum teste abre Explorer, navegador ou outro programa.
- Sem mouse real: nunca cliques por PostMessage nem captura de tela inteira; auditoria visual só por `--shots` (PrintWindow). v2.0: `--shots <pasta> v20` (roteiro da 2.0; `ShotStep::SettingsAnchor` rola até a seção pelo título) e `scripts/readme-images.ps1` (imagens do README; recusa captura preta). 2.0.0: o roteiro `v20` cobre 900×560 a 2560×1440, escalas de 125% a 200% (`ShotStep::Zoom`) e limpa os avisos antes de cada captura (`ShotStep::ClearToasts`). Com o monitor em repouso o PrintWindow devolve preto: capture com a tela ligada. 2.1.0: `--shots <pasta> v21` (artista e "Mais", letras nos seis estilos, vídeo real, Configurações; 3 temas, 4 tamanhos e 4 escalas). 2.1.3: `--shots <pasta> v213` (`v213-letras`, `v213-tela`): todas as telas com a conta fictícia (`DemoAccount`), painel lateral, ajustes abertos e os seis estilos sobre capa clara e escura; rode com o exe de **debug** para ver também os avisos de id repetido do egui. Teste que confere preferência salva usa banco próprio (`own_store` em `v210_app_tests`): o dos outros é um arquivo só do processo.
