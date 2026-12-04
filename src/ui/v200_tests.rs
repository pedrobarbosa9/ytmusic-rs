//! 2.0.0 (auditoria final) com o app inteiro (`YtmApp`) headless: cabeçalho de
//! playlist colaborativa e linhas de faixa em larguras estreitas (botões por cima do
//! texto, colunas com largura negativa) e o filtro da lista isolado por página.
//!
//! `cargo test v200_ -- --nocapture`

use std::sync::OnceLock;

use eframe::egui::{self, Key, Vec2};
use egui_kittest::kittest::Queryable;
use egui_kittest::Harness;

use super::{StartOptions, YtmApp};
use crate::models::{BrowseTarget, Vote};
use crate::ui::actions::Action;
use crate::ui::pages::detail;
use crate::ui::router::{Content, Route};
use crate::ui::widgets::{row_columns, RowColumns};

fn isolate() {
    static DIR: OnceLock<std::path::PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let d = std::env::temp_dir().join(format!("ytm-layout-{}", std::process::id()));
        std::env::set_var("YTMUSIC_DATA_DIR", &d);
        d
    });
}

fn fixture(name: &str) -> serde_json::Value {
    let path = format!("{}/tests/fixtures/{name}.json", env!("CARGO_MANIFEST_DIR"));
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

/// Playlist própria e colaborativa, com quem adicionou e votos em todas as linhas
/// (o cabeçalho e a linha mais cheios possíveis).
fn collab_page() -> crate::models::Page {
    let mut page = crate::api::innertube::parser::parse_page(&fixture("playlist")).unwrap();
    if let Some(h) = page.header.as_mut() {
        h.owned = true;
        h.collaborative = true;
        h.library_playlist_id = Some("PLteste200".into());
        if h.subtitle.is_empty() {
            h.subtitle = "Playlist • 2026".into();
        }
        h.second_subtitle = "42 músicas • 2 horas e 51 minutos".into();
    }
    for (i, t) in page.tracks.iter_mut().enumerate() {
        t.added_by = Some(format!("pessoa{i}"));
        t.vote = Some(Box::new(Vote { item_id: format!("it{i}"), votes: 3, ..Default::default() }));
    }
    page
}

fn harness(size: [f32; 2], panel: bool, page: crate::models::Page, browse: &str) -> Harness<'static, YtmApp> {
    isolate();
    let browse = browse.to_owned();
    let mut h = Harness::builder().with_size(Vec2::from(size)).with_pixels_per_point(1.0).build_eframe(move |cc| {
        crate::ui::theme::install(&cc.egui_ctx);
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
        let mut app = YtmApp::new(cc, rt, StartOptions::default());
        app.persist = false;
        app.logged_in = true;
        app.panel.open = panel;
        app.nav.push(Route::Browse(BrowseTarget::new(&browse)));
        let st = app.nav.current_mut();
        st.suspend();
        st.content = Some(Content::Page(Box::new(page)));
        st.loading = false;
        app
    });
    h.run_steps(3);
    h
}

/// Hipótese 4.3 (confirmada): com o painel aberto na janela mínima a capa do
/// cabeçalho encolhe (30% da largura) e os botões, presos à base dela, caíam em cima
/// do artista, do selo colaborativo e dos subtítulos. Agora o topo dos botões nunca
/// fica acima do fim do texto, em nenhuma largura.
#[test]
fn v200_collection_header_buttons_never_cover_the_text() {
    let mut worst = f32::MAX;
    for (w, panel) in [(900.0, true), (900.0, false), (1024.0, true), (1280.0, true), (1280.0, false), (1920.0, true)] {
        let mut h = harness([w, 720.0], panel, collab_page(), "VLPLteste200");
        h.run_steps(8); // a `ScrollArea` lembra a largura do conteúdo dos quadros anteriores
        let (text_bottom, buttons_top, old_top, used_w, visible_w): (f32, f32, f32, f32, f32) =
            h.ctx.data(|d| d.get_temp(egui::Id::unique(detail::TEST_HEADER_LAYOUT))).expect("cabeçalho desenhado");
        let before = if old_top < text_bottom { format!("SOBRE o texto ({:.0} px)", text_bottom - old_top) } else { "ok".into() };
        println!("{w} px, painel {panel}: texto até {text_bottom:.0}, botões em {buttons_top:.0} (regra antiga: {old_top:.0}, {before}); largura {used_w:.0} de {visible_w:.0} visíveis");
        // Nada da página é mais largo que a área visível (senão o painel corta botões e colunas).
        assert!(used_w <= visible_w + 1.0, "{w} px (painel {panel}): página com {used_w:.0} px numa área de {visible_w:.0}");
        worst = worst.min(buttons_top - text_bottom);
        assert!(buttons_top >= text_bottom, "{w} px (painel {panel}): botões em {buttons_top:.0} sobre o texto que vai até {text_bottom:.0}");
    }
    println!("folga mínima entre o texto e os botões: {worst:.0} px");
}

/// 2.0.0 (achado da revisão visual das capturas): com o painel aberto na janela
/// mínima, a barra do filtro (campo de 300 px fixos + "Ordenar por" + a caixa) era mais
/// larga que a área visível (~280 px) e alargava a página: as linhas eram desenhadas
/// mais largas que a tela e o painel cortava a ordenação, a coluna do artista e o ⋮ do
/// cabeçalho. Agora, com o filtro fechado e aberto, nada passa da área visível.
#[test]
fn v200_narrow_page_with_panel_never_overflows() {
    let album = crate::api::innertube::parser::parse_page(&fixture("album")).unwrap();
    let mut h = harness([900.0, 560.0], true, album, "MPREb_teste200b");
    h.run_steps(6);
    // (largura das linhas, largura visível, largura usada pelo cabeçalho)
    let read = |h: &Harness<'static, YtmApp>| -> (f32, f32, f32) {
        let (list_w, vis) = h.ctx.data(|d| d.get_temp::<(f32, f32)>(egui::Id::unique(detail::TEST_LIST_WIDTH))).expect("lista desenhada");
        let head = h.ctx.data(|d| d.get_temp::<(f32, f32, f32, f32, f32)>(egui::Id::unique(detail::TEST_HEADER_LAYOUT)));
        (list_w, vis, head.expect("cabeçalho desenhado").3)
    };
    let (list_w, vis, head_w) = read(&h);
    println!("filtro fechado: linhas {list_w:.0} px, cabeçalho {head_w:.0} px, visível {vis:.0} px");
    assert!(list_w <= vis + 1.0 && head_w <= vis + 1.0, "filtro fechado: {list_w} / {head_w} > {vis}");
    h.key_press_modifiers(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, Key::F);
    h.run_steps(3);
    let field = h.query_all_by_role(egui::accesskit::Role::TextInput).find(|n| n.is_focused()).expect("filtro focado");
    field.type_text("love");
    h.run_steps(6);
    let (list_w, vis, head_w) = read(&h);
    println!("filtro aberto: linhas {list_w:.0} px, cabeçalho {head_w:.0} px, visível {vis:.0} px");
    assert!(list_w <= vis + 1.0 && head_w <= vis + 1.0, "filtro aberto: {list_w} / {head_w} > {vis}");
}

/// Hipótese 4.3 (confirmada): as colunas da linha eram frações fixas do que sobrava
/// depois das colunas fixas — abaixo de ~310 px (painel aberto em 900 px, playlist
/// colaborativa) ficavam negativas e o artista era desenhado sobre a capa. Agora, de
/// 120 a 1600 px, nenhuma largura é negativa, o texto nunca invade a área dos botões
/// e o que sai primeiro é o álbum, depois a coluna do artista, a capa e a duração.
#[test]
fn v200_track_row_columns_never_overlap() {
    const FIXED_BASE: f32 = 40.0 + 34.0; // menu + Gostei
    let mut seen_states = std::collections::BTreeSet::new();
    for vote in [false, true] {
        for thumb in [false, true] {
            let mut prev: Option<RowColumns> = None;
            let mut w = 120.0;
            while w <= 1600.0 {
                let c = row_columns(w, thumb, vote);
                for (what, v) in [("título", c.title_w), ("artista", c.artist_w), ("álbum", c.album_w), ("duração", c.dur_w)] {
                    assert!(v >= 0.0, "{w} px (capa {thumb}, votos {vote}): {what} = {v}");
                }
                let right = w - FIXED_BASE - c.dur_w - if vote { crate::ui::widgets::VOTE_W + 8.0 } else { 0.0 };
                let text_end = c.text_x + c.title_w + c.artist_w + c.album_w;
                if c.title_w > 0.0 {
                    assert!(text_end <= right + 0.01, "{w} px: texto até {text_end} invade os botões em {right}");
                }
                assert!(!c.thumb || thumb, "nunca mostra capa que a lista não tem");
                // Ficando mais larga, nada some.
                if let Some(p) = prev {
                    assert!(c.thumb >= p.thumb && (c.dur_w > 0.0) >= (p.dur_w > 0.0), "{w} px: algo sumiu ao alargar");
                    assert!((c.artist_w > 0.0) >= (p.artist_w > 0.0) && (c.album_w > 0.0) >= (p.album_w > 0.0), "{w} px: coluna sumiu ao alargar");
                }
                seen_states.insert((c.thumb, c.dur_w > 0.0, c.artist_w > 0.0, c.album_w > 0.0));
                prev = Some(c);
                w += 5.0;
            }
            let wide = row_columns(1200.0, thumb, vote);
            assert!(wide.album_w > 0.0 && wide.artist_w > 0.0 && wide.dur_w > 0.0 && wide.thumb == thumb, "larga: todas as colunas");
        }
    }
    assert!(seen_states.len() >= 5, "a linha passa pelos estágios intermediários: {seen_states:?}");
    // Largura real da lista com o painel aberto na janela mínima (medida no app):
    // antes, título −21 px e artista desenhado 21 px à esquerda da coluna.
    let narrow = row_columns(236.0, true, true);
    assert!(!narrow.thumb && narrow.title_w > 0.0, "{narrow:?}");
}

/// Hipótese 4.6: o estado do filtro (aberto, texto, ordem) ficava na memória do egui
/// com um id que não dependia da página. Teste: filtra e ordena a playlist A, entra no
/// álbum B (outra página da navegação) e volta.
#[test]
fn v200_track_filter_is_per_page() {
    let mut h = harness([1280.0, 800.0], false, collab_page(), "VLPLteste200");
    h.key_press_modifiers(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, Key::F);
    h.run_steps(3);
    let field = h.query_all_by_role(egui::accesskit::Role::TextInput).find(|n| n.is_focused()).expect("filtro focado");
    field.type_text("zzzz-nada");
    h.run_steps(3);
    assert!(h.query_by_label("Nenhuma faixa com esse filtro").is_some(), "o filtro de A vale em A");

    // Entra no álbum B.
    let album = crate::api::innertube::parser::parse_page(&fixture("album")).unwrap();
    {
        let app = h.state_mut();
        app.nav.push(Route::Browse(BrowseTarget::new("MPREb_teste200")));
        let st = app.nav.current_mut();
        st.suspend();
        st.content = Some(Content::Page(Box::new(album)));
        st.loading = false;
    }
    h.run_steps(4);
    let b_filter_open = h.query_by_label("Filtrar a lista").is_some();
    let b_empty = h.query_by_label("Nenhuma faixa com esse filtro").is_some();
    println!("álbum B: filtro aberto = {b_filter_open}, vazio pelo filtro de A = {b_empty}");
    assert!(!b_empty, "o filtro da playlist A esvaziou o álbum B");
    assert!(!b_filter_open, "o álbum B herdou o filtro aberto da playlist A");

    // De volta à playlist A: o filtro dela continua (intencional: um por tela).
    h.state_mut().handle_action(Action::Back);
    h.run_steps(4);
    assert!(h.query_by_label("Nenhuma faixa com esse filtro").is_some(), "voltar para A mantém o filtro de A");
}
