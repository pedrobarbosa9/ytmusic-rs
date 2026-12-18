//! Auditoria de layout da v1.0: o app inteiro (`YtmApp`) desenhado headless em
//! várias resoluções e escalas de DPI, com conteúdo real das fixtures.
//!
//! Verifica, nas faixas fixas (barra superior, banners, barra do player e
//! mini-player): nenhum texto cortado pelo próprio recorte, nada fora da tela e
//! nenhum controle sobreposto a outro. Também abre os menus ⋮ perto das bordas
//! (devem caber na tela, abrindo para cima perto do rodapé) e procura glifos
//! sem fonte ("tofu") em todos os textos da interface.
//!
//! `cargo test layout_ -- --nocapture`

use std::sync::OnceLock;

use eframe::egui::{self, pos2, vec2, Rect, Shape, Vec2};
use egui_kittest::kittest::Queryable;
use egui_kittest::Harness;

use crate::ui::router::Content;
use super::{StartOptions, YtmApp};
use crate::ui::{player_bar, widgets};
use crate::audio::controller::PlayerCmd;
use crate::models::{SavedPlayer, Track};

/// Dados isolados numa pasta temporária (nunca os do usuário).
fn isolate() {
    static DIR: OnceLock<std::path::PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let d = std::env::temp_dir().join(format!("ytm-layout-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::env::set_var("YTMUSIC_DATA_DIR", &d);
        d
    });
}

fn fixture(name: &str) -> serde_json::Value {
    let path = format!("{}/tests/fixtures/{name}.json", env!("CARGO_MANIFEST_DIR"));
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn queue_tracks() -> Vec<Track> {
    let mut q = crate::api::innertube::parser::parse_watch_queue(&fixture("next_radio")).tracks;
    // Título e artista enormes: a barra precisa reticenciar, não cortar nem empurrar.
    if let Some(t) = q.first_mut() {
        t.title = "Uma faixa com um título extremamente longo para testar reticências — versão estendida ao vivo (remaster 2026)".into();
        t.artist = "Artista Muito Conhecido, Outro Artista Convidado, Mais Um Participante".into();
    }
    q
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Variant {
    pub(super) size: [f32; 2],
    pub(super) ppp: f32,
    pub(super) panel: bool,
    pub(super) deps_banner: bool,
}

pub(super) fn app_harness(v: Variant) -> Harness<'static, YtmApp> {
    isolate();
    let mut h = Harness::builder()
        .with_size(Vec2::from(v.size))
        .with_pixels_per_point(v.ppp)
        .build_eframe(|cc| {
            crate::ui::theme::install(&cc.egui_ctx);
            let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
            let mut app = YtmApp::new(cc, rt, StartOptions::default());
            // Conteúdo fixo (fixture do Início) em vez da rede.
            let st = app.nav.current_mut();
            st.suspend();
            st.content = Some(Content::Page(Box::new(crate::api::innertube::parser::parse_page(&fixture("home")).unwrap())));
            st.loading = false;
            let tracks = queue_tracks();
            app.player.send(PlayerCmd::Restore(Box::new(SavedPlayer {
                tracks,
                index: Some(0),
                position_secs: 42.0,
                volume: 0.0,
                ..Default::default()
            })));
            app.panel.open = v.panel;
            if v.deps_banner {
                app.tools = Default::default();
                app.logged_in = false;
            }
            app
        });
    // Fila restaurada chega pelo controlador (tarefa tokio).
    for _ in 0..50 {
        h.run_steps(1);
        if h.state().player.view().current().is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    h.run_steps(3);
    h
}

pub(in crate::ui) fn texts(shape: &Shape, clip: Rect, out: &mut Vec<(Rect, Rect, String)>) {
    match shape {
        Shape::Text(t) => {
            let r = t.visual_bounding_rect();
            if r.is_positive() {
                out.push((r, clip, t.galley.text().to_owned()));
            }
        }
        Shape::Vec(v) => v.iter().for_each(|s| texts(s, clip, out)),
        _ => {}
    }
}

/// Faixas fixas da janela: (topo até o fim dos banners/barra superior, início da barra do player).
fn bands(h: &Harness<'_, YtmApp>, screen: Rect) -> (f32, f32) {
    let top = h
        .state()
        .ctx
        .memory(|m| m.layer_ids().filter_map(|id| m.area_rect(id.id)).fold(64.0f32, |acc, r| if r.top() <= 0.5 && r.height() < 200.0 { acc.max(r.bottom()) } else { acc }));
    (top, screen.bottom() - bar_height(h, screen))
}

/// v2.1.0: com a tela Tocando agora larga a barra é a compacta (e some em tela cheia).
fn bar_height(h: &Harness<'_, YtmApp>, screen: Rect) -> f32 {
    let np = &h.state().np;
    let hosted = np.open && h.state().mini.is_none() && crate::ui::now_playing::hosts_transport(screen.width());
    if np.full {
        0.0
    } else if hosted {
        player_bar::BAR_IMMERSIVE
    } else {
        player_bar::BAR_HEIGHT
    }
}

/// Retorna a lista de problemas encontrados.
pub(super) fn audit(h: &Harness<'_, YtmApp>, label: &str, whole_screen: bool) -> Vec<String> {
    let screen = Rect::from_min_size(pos2(0.0, 0.0), h.state().ctx.content_rect().size());
    let (top, bottom) = bands(h, screen);
    let top_band = Rect::from_min_max(screen.min, pos2(screen.right(), top));
    let bottom_band = Rect::from_min_max(pos2(0.0, bottom), screen.max);
    let tol = 1.5;
    // v2.1.0: a tela Tocando agora é fixa (só a letra rola, com recorte próprio).
    let np_open = h.state().np.open && h.state().mini.is_none();
    let np_rect = Rect::from_min_max(screen.min, pos2(screen.right(), bottom));
    let in_np = |r: Rect| np_open && r.width() >= np_rect.width() - 2.0 && r.expand(tol).contains_rect(np_rect);
    // Pertence a uma faixa fixa (barra superior/banners ou barra do player)?
    let in_band = |r: Rect| whole_screen || in_np(r) || top_band.expand(tol).contains_rect(r) || bottom_band.expand(tol).contains_rect(r);
    let mut problems = Vec::new();

    // 1) Textos de painéis fixos cortados pelo próprio recorte ou fora da tela.
    // (O recorte de um painel fixo fica dentro da faixa; conteúdo rolável não.)
    let mut all = Vec::new();
    for cs in &h.output().shapes {
        texts(&cs.shape, cs.clip_rect, &mut all);
    }
    for (r, clip, text) in &all {
        if !clip.is_positive() || !clip.intersects(*r) || !in_band(*clip) {
            continue;
        }
        if !clip.expand(tol).contains_rect(*r) || !screen.expand(tol).contains_rect(*r) {
            problems.push(format!("{label}: texto cortado {:?} em {r:?} (recorte {clip:?})", text.chars().take(40).collect::<String>()));
        }
    }

    // 2) Controles das barras fixas (grupos de acessibilidade) fora da tela ou
    // sobrepostos. Coordenadas do accesskit em pixels físicos.
    let ppp = h.state().ctx.pixels_per_point();
    let mut ctrls: Vec<(Rect, String)> = Vec::new();
    for group in ["top-bar", "banner", "player-bar", "mini-player", "now-playing"] {
        // egui 0.37: o grupo é o próprio `Ui` do painel, rotulado por `a11y_group`.
        let mut nodes = Vec::new();
        find_groups(h.root(), group, &mut nodes);
        for node in nodes {
            collect_controls(node, &mut ctrls);
        }
    }
    let ctrls: Vec<(Rect, String)> = ctrls
        .into_iter()
        .map(|(r, n)| (Rect::from_min_max((r.min.to_vec2() / ppp).to_pos2(), (r.max.to_vec2() / ppp).to_pos2()), n))
        .collect();
    let band_texts = all.iter().filter(|(r, c, _)| c.is_positive() && c.intersects(*r) && in_band(*c)).count();
    println!("{label}: {band_texts} textos e {} controles nas faixas fixas", ctrls.len());
    if std::env::var_os("YTM_LAYOUT_DEBUG").is_some() {
        let mut every = Vec::new();
        collect_controls(h.root(), &mut every);
        println!("  faixas: topo<{top:.0} rodapé>{bottom:.0}; na faixa: {:?}", ctrls.iter().map(|(r, n)| format!("{n}@{:.0},{:.0}", r.center().x, r.center().y)).collect::<Vec<_>>());
        println!("  todos: {:?}", every.iter().map(|(r, n)| format!("{n}@{:.0},{:.0}", r.center().x, r.center().y)).collect::<Vec<_>>());
    }
    // (O Gostei do mini-player é vetorial desde a v1.2 e o Reproduzir/Pausar desde a
    // v1.8.1; no mínimo de 320 px o tempo não cabe: o mini-player inteiro tem menos textos.)
    let min_texts = if whole_screen { 5 } else { 7 };
    assert!(band_texts >= min_texts && ctrls.len() >= 6, "{label}: auditoria vazia ({band_texts} textos, {} controles)", ctrls.len());
    for (r, name) in &ctrls {
        if !screen.expand(tol).contains_rect(*r) {
            problems.push(format!("{label}: controle fora da tela {name:?} {r:?}"));
        }
    }
    for (i, (a, na)) in ctrls.iter().enumerate() {
        for (b, nb) in &ctrls[i + 1..] {
            let inter = a.intersect(*b);
            let nested = a.contains_rect(*b) || b.contains_rect(*a);
            if inter.is_positive() && inter.area() > 4.0 && !nested {
                problems.push(format!("{label}: {na:?} {a:?} sobrepõe {nb:?} {b:?}"));
            }
        }
    }
    problems
}

/// Nós `Group` com o rótulo do painel fixo (pode haver mais de um banner).
pub(super) fn find_groups<'t>(node: egui_kittest::Node<'t>, label: &str, out: &mut Vec<egui_kittest::Node<'t>>) {
    use egui_kittest::kittest::NodeT;
    let ak = node.accesskit_node();
    if ak.role() == egui::accesskit::Role::Group && ak.label().as_deref() == Some(label) {
        out.push(node);
        return;
    }
    for c in node.children() {
        find_groups(c, label, out);
    }
}

pub(super) fn collect_controls(node: egui_kittest::Node<'_>, out: &mut Vec<(Rect, String)>) {
    use egui::accesskit::Role;
    use egui_kittest::kittest::NodeT;
    let ak = node.accesskit_node();
    let control = matches!(
        ak.role(),
        Role::Button
            | Role::Slider
            | Role::Link
            | Role::CheckBox
            | Role::TextInput
            | Role::ComboBox
            | Role::RadioButton
            | Role::ColorWell
            | Role::MenuItem
            | Role::MenuItemCheckBox
    );
    if control && !ak.is_hidden() {
        if let Some(b) = ak.bounding_box() {
            let r = Rect::from_min_max(pos2(b.x0 as f32, b.y0 as f32), pos2(b.x1 as f32, b.y1 as f32));
            if r.is_positive() {
                out.push((r, ak.label().unwrap_or_default()));
            }
        }
    }
    for child in node.children() {
        collect_controls(child, out);
    }
}

const SIZES: &[[f32; 2]] = &[
    [900.0, 560.0],   // mínimo da janela
    [900.0, 700.0],   // meia-tela
    [1024.0, 576.0],  // 1280×720 a 125% de escala
    [1280.0, 720.0],  // HD
    [1920.0, 1080.0], // Full HD
    [2560.0, 1440.0], // QHD
    // v1.7.1 (auditoria): proporções e larguras que faltavam.
    [1024.0, 768.0],  // 4:3 tradicional
    [1366.0, 768.0],  // notebook comum
    [1600.0, 900.0],  // intermediária
    [3440.0, 1440.0], // ultrawide 21:9
];

#[test]
fn layout_full_app_all_resolutions() {
    let mut problems = Vec::new();
    let mut runs = 0;
    for &size in SIZES {
        for panel in [false, true] {
            let v = Variant { size, ppp: 1.0, panel, deps_banner: false };
            let h = app_harness(v);
            problems.extend(audit(&h, &format!("{size:?} painel={panel}"), false));
            runs += 1;
        }
    }
    // Escalas de DPI (pontos lógicos × fator): 125%, 150%, 175%, 200%.
    for (size, ppp) in [
        ([1280.0, 720.0], 1.25),
        ([1280.0, 720.0], 1.5),
        ([1097.0, 617.0], 1.75), // 1920×1080 a 175%
        ([1280.0, 720.0], 2.0),
        ([900.0, 560.0], 1.5),
    ] {
        let h = app_harness(Variant { size, ppp, panel: true, deps_banner: false });
        problems.extend(audit(&h, &format!("{size:?} @{ppp}x"), false));
        runs += 1;
    }
    println!("{runs} layouts auditados, {} problema(s)", problems.len());
    assert!(problems.is_empty(), "problemas de layout:\n{}", problems.join("\n"));
}

/// v1.8.0 (seção 3.1, medição): área útil **lógica** de notebooks comuns com escala
/// alta, abaixo do mínimo atual da janela (900×560): o que quebra se o mínimo
/// acompanhasse a tela. Hoje o Windows impõe 900×560 e a barra do player fica sob a
/// barra de tarefas nesses casos. `cargo test measure_v18_small -- --ignored --nocapture`
#[test]
#[ignore = "medição para o relatório (não é meta atual)"]
fn measure_v18_small_logical_work_areas() {
    for (label, size, ppp) in [
        ("1366×768 a 150%", [910.0, 456.0], 1.5),
        ("1280×800 a 150%", [853.0, 478.0], 1.5),
        ("1920×1080 a 200%", [960.0, 493.0], 2.0),
        ("1280×720 a 150%", [853.0, 425.0], 1.5),
    ] {
        for panel in [false, true] {
            let h = app_harness(Variant { size, ppp, panel, deps_banner: false });
            let p = audit(&h, &format!("{label} {size:?} painel={panel}"), false);
            println!("{label} {size:?} painel={panel}: {} problema(s)", p.len());
            for x in p.iter().take(6) {
                println!("    {x}");
            }
        }
    }
}

/// Banner de dependências (sem yt-dlp) em janela estreita e larga: o texto quebra
/// linha e nunca passa por baixo dos botões.
#[test]
fn layout_dependency_banner_wraps() {
    let mut problems = Vec::new();
    for size in [[900.0, 560.0], [1280.0, 720.0]] {
        let h = app_harness(Variant { size, ppp: 1.0, panel: true, deps_banner: true });
        h.get_by_label(super::RESCAN);
        problems.extend(audit(&h, &format!("banner {size:?}"), false));
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

#[test]
fn layout_mini_player() {
    let mut problems = Vec::new();
    for ppp in [1.0, 1.25, 1.5, 2.0] {
        isolate();
        let mut h = app_harness(Variant { size: [420.0, 132.0], ppp, panel: false, deps_banner: false });
        h.state_mut().mini = Some(None);
        h.run_steps(3);
        problems.extend(audit(&h, &format!("mini-player @{ppp}x"), true));
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// Botões presentes agora (para descobrir os itens de um menu recém-aberto).
fn buttons(h: &Harness<'_, YtmApp>) -> Vec<(Rect, String)> {
    let mut v = Vec::new();
    collect_controls(h.root(), &mut v);
    let ppp = h.state().ctx.pixels_per_point();
    v.into_iter().map(|(r, n)| (Rect::from_min_max((r.min.to_vec2() / ppp).to_pos2(), (r.max.to_vec2() / ppp).to_pos2()), n)).collect()
}

fn new_items(before: &[(Rect, String)], after: Vec<(Rect, String)>) -> Vec<(Rect, String)> {
    after.into_iter().filter(|(r, n)| !before.iter().any(|(br, bn)| bn == n && br.distance_sq_to_pos(r.center()) < 1.0)).collect()
}

/// Menus perto do rodapé e da borda direita cabem na tela e abrem para cima.
#[test]
fn layout_menus_near_edges_stay_on_screen() {
    for size in [[900.0, 560.0], [1280.0, 720.0], [1920.0, 1080.0]] {
        let mut h = app_harness(Variant { size, ppp: 1.0, panel: true, deps_banner: false });
        let screen = Rect::from_min_size(pos2(0.0, 0.0), vec2(size[0], size[1]));
        let bar_top = size[1] - player_bar::BAR_HEIGHT;

        // 1) ⋮ da barra do player (rodapé).
        let before = buttons(&h);
        let button = {
            let node = h
                .get_all_by_label(widgets::labels::MORE)
                .rfind(|n| n.rect().center().y > bar_top)
                .expect("⋮ da barra do player");
            let r = node.rect();
            node.click_accesskit();
            r
        };
        h.run_steps(3);
        let items = new_items(&before, buttons(&h));
        assert!(items.len() >= 5, "{size:?}: menu do player com {} itens: {items:?}", items.len());
        for (r, name) in &items {
            assert!(screen.contains_rect(*r), "{size:?}: item {name:?} fora da tela: {r:?}");
            assert!(r.bottom() <= button.top() + 1.0, "{size:?}: menu do rodapé deveria abrir para cima ({name:?} {r:?}, botão {button:?})");
        }
        h.key_press(egui::Key::Escape);
        h.run_steps(2);

        // 2) Clique direito na última linha visível da fila (canto inferior direito).
        h.run_steps(2);
        let before = buttons(&h);
        let row_rect = {
            // Linhas da fila têm nome acessível "título — artista" desde o egui 0.37.
            let row = h
                .get_all_by_label_contains(" — ")
                .filter(|n| n.rect().left() > size[0] - crate::ui::panel::WIDTH - 1.0 && n.rect().bottom() <= bar_top)
                .max_by(|a, b| a.rect().bottom().total_cmp(&b.rect().bottom()))
                .expect("linha visível da fila");
            let r = row.rect();
            row.click_secondary();
            r
        };
        h.run_steps(3);
        let items: Vec<(Rect, String)> = new_items(&before, buttons(&h)).into_iter().filter(|(_, n)| !n.contains(" — ")).collect();
        assert!(row_rect.bottom() > bar_top - 120.0, "{size:?}: a linha escolhida fica perto do rodapé ({row_rect:?})");
        assert!(items.len() >= 5, "{size:?}: menu de contexto da fila com {} itens: {items:?}", items.len());
        for (r, name) in &items {
            assert!(screen.contains_rect(*r), "{size:?}: item {name:?} do menu da fila fora da tela: {r:?}");
        }
        let lowest = items.iter().map(|(r, _)| r.bottom()).fold(0.0f32, f32::max);
        let rightmost = items.iter().map(|(r, _)| r.right()).fold(0.0f32, f32::max);
        println!("{size:?}: menu do player acima do botão; menu da fila termina em x={rightmost:.0}/{} y={lowest:.0}/{}", size[0], size[1]);
    }
}

/// Todo caractere não-ASCII usado em textos da interface tem glifo na fonte
/// embutida (sem "tofu").
#[test]
fn layout_no_tofu_in_ui_strings() {
    let ctx = egui::Context::default();
    crate::ui::theme::install(&ctx);
    ctx.run_ui(egui::RawInput::default(), |_| {}).textures_delta.clear();
    let root = format!("{}/src", env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(&p, out);
            } else if p.extension().is_some_and(|x| x == "rs") {
                out.push(p);
            }
        }
    }
    walk(&std::path::Path::new(&root).join("ui"), &mut files);
    files.push(std::path::Path::new(&root).join("models/mod.rs"));
    files.push(std::path::Path::new(&root).join("os/tray.rs"));
    let mut missing = std::collections::BTreeMap::<char, String>::new();
    let mut checked = std::collections::BTreeSet::new();
    for f in &files {
        let name = f.file_name().unwrap().to_string_lossy().to_string();
        if name.ends_with("_tests.rs") {
            continue; // textos de teste propositalmente estranhos
        }
        let src = std::fs::read_to_string(f).unwrap();
        for lit in string_literals(&src) {
            for c in lit.chars().filter(|c| !c.is_ascii() && !c.is_control()) {
                // Seletores de variação/ZWJ não são desenhados.
                if matches!(c, '\u{FE0F}' | '\u{200D}' | '\u{200B}') {
                    continue;
                }
                checked.insert(c);
                if !ctx.fonts_mut(|fo| fo.has_glyph(&crate::ui::theme::font(14.0), c)) {
                    missing.entry(c).or_insert_with(|| format!("{name}: {lit:?}"));
                }
            }
        }
    }
    println!("{} caracteres não-ASCII distintos verificados em {} arquivos", checked.len(), files.len());
    assert!(missing.is_empty(), "sem glifo: {:#?}", missing.iter().map(|(c, w)| format!("U+{:04X} {c} em {w}", *c as u32)).collect::<Vec<_>>());
}

/// Conteúdo dos literais `"..."` fora de comentários de linha (bom o bastante
/// para o código do projeto; ignora `\u{...}`, só usado em testes).
fn string_literals(src: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in src.lines() {
        let code = line.trim_start();
        if code.starts_with("//") {
            continue;
        }
        let mut chars = line.chars().peekable();
        let mut cur: Option<String> = None;
        let mut prev = ' ';
        while let Some(c) = chars.next() {
            match (&mut cur, c) {
                (None, '/') if chars.peek() == Some(&'/') => break,
                (None, '"') if prev != '\'' => cur = Some(String::new()),
                (Some(s), '\\') => {
                    if let Some(n) = chars.next() {
                        if n != 'u' {
                            s.push(n);
                        }
                    }
                }
                (Some(_), '"') => out.push(cur.take().unwrap()),
                (Some(s), c) => s.push(c),
                _ => {}
            }
            prev = c;
        }
    }
    out
}

/// v1.1: cada preset de tema aplicado no app inteiro (visuais do egui trocam na
/// hora, layout idêntico) com um pedido do Nightbot na fila; "Cancelar" nas
/// Configurações desfaz a prévia.
#[test]
fn layout_themes_and_nightbot_request() {
    use crate::models::{RequestSource, SongRequest};
    use crate::ui::dialogs::{Dialog, DialogAction};
    use crate::ui::theme;
    let mut h = app_harness(Variant { size: [1280.0, 720.0], ppp: 1.0, panel: true, deps_banner: false });
    let req = Track {
        video_id: "fJ9rUzIMcZQ".into(),
        title: "Pedido do chat com um título bem comprido para reticenciar na fila".into(),
        artist: "Canal do Artista".into(),
        request: Some(SongRequest { id: "req1".into(), user: Some("espectador_com_nome_longo".into()), source: RequestSource::Queue }),
        ..Default::default()
    };
    h.state().player.send(PlayerCmd::Requests(vec![req]));
    for _ in 0..50 {
        h.run_steps(1);
        if h.state().player.view().queue.items.get(1).is_some_and(|t| t.request.is_some()) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(h.state().player.view().queue.items[1].request.is_some(), "pedido logo após a atual");
    let mut problems = Vec::new();
    for (id, _, pal) in theme::presets() {
        h.state_mut().handle_dialog(DialogAction::PreviewTheme(id.into()));
        h.run_steps(2);
        let v = h.state().ctx.global_style().visuals.clone();
        assert_eq!((v.panel_fill, v.window_fill, v.override_text_color), (pal.bg, pal.window, Some(pal.text)), "{id}");
        problems.extend(audit(&h, &format!("tema {id}"), false));
    }
    // Prévia + Cancelar = volta ao tema salvo (padrão).
    h.state_mut().handle_action(crate::ui::actions::Action::OpenSettings);
    if let Some(Dialog::Settings { draft, .. }) = &mut h.state_mut().dialog {
        draft.theme = "high-contrast".into();
    }
    h.state_mut().handle_dialog(DialogAction::Close);
    h.run_steps(2);
    assert_eq!(h.state().ctx.global_style().visuals.panel_fill, theme::Palette::DEFAULT.bg);
    assert!(problems.is_empty(), "problemas de layout:\n{}", problems.join("\n"));
}

/// v1.3: o aviso de versão nova (⬆ vX.Y.Z) cabe na barra superior sem cobrir a busca.
#[test]
fn layout_update_notice_fits_top_bar() {
    let mut problems = Vec::new();
    for size in [[900.0, 560.0], [1280.0, 720.0]] {
        let mut h = app_harness(Variant { size, ppp: 1.0, panel: false, deps_banner: false });
        h.state_mut().app_update = crate::api::github::parse_release(br#"{"tag_name":"v9.9.9"}"#).unwrap();
        h.run_steps(3);
        h.get_by_label("⬆ v9.9.9");
        problems.extend(audit(&h, &format!("aviso de versão {size:?}"), false));
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// Controles interativos visíveis sem nome acessível (papel, posição).
fn unnamed_controls(node: egui_kittest::Node<'_>, out: &mut Vec<String>) {
    use egui::accesskit::Role;
    use egui_kittest::kittest::NodeT;
    let ak = node.accesskit_node();
    let interactive = matches!(
        ak.role(),
        Role::Button
            | Role::Slider
            | Role::Link
            | Role::CheckBox
            | Role::TextInput
            | Role::MultilineTextInput
            | Role::ComboBox
            | Role::RadioButton
            | Role::ColorWell
            | Role::MenuItem
            | Role::MenuItemCheckBox
            | Role::Tab
            | Role::SpinButton
    );
    // Sem nome, ou nome só de símbolos (ex.: "🔀", "⋮"): o leitor de tela não diz o que faz.
    let unnamed = ak.label().is_none_or(|l| !l.chars().any(char::is_alphanumeric));
    if interactive && !ak.is_hidden() && unnamed {
        let at = ak.bounding_box().map(|b| format!("({:.0},{:.0})", b.x0, b.y0)).unwrap_or_default();
        out.push(format!("{:?}{at} nome={:?} valor={:?}", ak.role(), ak.label().unwrap_or_default(), ak.value().unwrap_or_default()));
    }
    for c in node.children() {
        unnamed_controls(c, out);
    }
}

/// Auditoria v1.7.1: todo controle interativo visível (botão, campo, combo,
/// caixa, slider, aba, item de menu) tem nome acessível — leitor de tela e
/// automação dependem disso; botão só com ícone precisa de rótulo próprio. Telas
/// sem rede: Início (fixture), Song Request, Biblioteca local, Tocando agora,
/// paleta, as 6 abas das Configurações, importação, pool e mini-player.
#[test]
fn v171_every_interactive_control_has_an_accessible_name() {
    use crate::models::LibraryTab;
    use crate::ui::actions::Action;
    use crate::ui::dialogs::SettingsTab;
    use crate::ui::router::Route;
    use egui::accesskit::Role;
    let mut h = app_harness(Variant { size: [1280.0, 720.0], ppp: 1.0, panel: true, deps_banner: false });
    let mut problems: Vec<String> = Vec::new();
    let mut check = |h: &Harness<'static, YtmApp>, what: &str| {
        let mut out = Vec::new();
        unnamed_controls(h.root(), &mut out);
        problems.extend(out.into_iter().map(|p| format!("{what}: {p}")));
    };
    check(&h, "Início + painel");
    // Página de álbum (fixture): filtro da lista e botões do cabeçalho.
    {
        let st = h.state_mut().nav.current_mut();
        st.content = Some(Content::Page(Box::new(crate::api::innertube::parser::parse_page(&fixture("album")).unwrap())));
        st.loading = false;
    }
    h.run_steps(4);
    h.get_by_label(crate::ui::pages::detail::FILTER_BUTTON).click_accesskit();
    h.run_steps(3);
    h.get_by_label("Filtrar a lista"); // o filtro aberto foi desenhado (e tem nome)
    check(&h, "Álbum");
    for (what, action) in [
        ("Song Request", Action::Navigate(Route::SongRequest)),
        ("Estatísticas", Action::Navigate(Route::Library(LibraryTab::Stats))),
        ("Downloads", Action::Navigate(Route::Library(LibraryTab::Downloads))),
    ] {
        h.state_mut().handle_action(action);
        h.run_steps(4);
        check(&h, what);
    }
    h.state_mut().handle_action(Action::NowPlaying(Some(true)));
    h.run_steps(4);
    check(&h, "Tocando agora");
    h.state_mut().handle_action(Action::OpenCommandPalette);
    h.run_steps(3);
    check(&h, "Paleta");
    h.state_mut().palette.close();
    h.state_mut().handle_action(Action::NowPlaying(Some(false)));
    h.run_steps(3);
    h.state_mut().handle_action(Action::OpenSettings);
    h.run_steps(3);
    for tab in SettingsTab::ALL {
        h.get_by_role_and_label(Role::Tab, tab.label()).click_accesskit();
        h.run_steps(3);
        check(&h, &format!("Configurações › {}", tab.label()));
    }
    h.state_mut().dialog = None;
    h.run_steps(2);
    h.state_mut().handle_action(Action::OpenImportList);
    h.run_steps(3);
    check(&h, "Importar lista");
    h.state_mut().dialog = None;
    h.state_mut().handle_action(Action::OpenNightbotPool);
    h.run_steps(3);
    check(&h, "Pool do Nightbot");
    h.state_mut().dialog = None;
    h.state_mut().mini = Some(None);
    h.run_steps(3);
    check(&h, "Mini-player");
    problems.sort();
    problems.dedup();
    println!("{} controle(s) sem nome", problems.len());
    assert!(problems.is_empty(), "controles sem nome acessível:\n{}", problems.join("\n"));
}

/// Auditoria v1.7.1: banco local indisponível (app em memória) avisa numa faixa
/// que quebra linha sem cortar nada, em janela estreita e larga, e some ao dispensar.
#[test]
fn v171_db_memory_banner_is_visible_and_dismissible() {
    let mut problems = Vec::new();
    for size in [[900.0, 560.0], [1280.0, 720.0]] {
        let mut h = app_harness(Variant { size, ppp: 1.0, panel: true, deps_banner: false });
        h.state_mut().db_unavailable = true;
        h.run_steps(3);
        h.get_by_label(super::DB_MEMORY_BANNER);
        problems.extend(audit(&h, &format!("banco em memória {size:?}"), false));
        h.get_by_label("Fechar").click_accesskit();
        h.run_steps(3);
        assert!(!h.state().db_unavailable, "dispensado");
        assert!(h.query_by_label(super::DB_MEMORY_BANNER).is_none());
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}
