//! v2.1.1 com o app inteiro (`YtmApp`) headless: avisos do player chegam à tela como
//! foram escritos (o relato do "sem conexão" que era outra coisa), a faixa de aviso de
//! rede cabe em toda janela/tema, e tela, letra e "carregar mais" que falharam por causa
//! da rede voltam sozinhos. `cargo test v211_`

use std::time::{Duration, Instant};

use eframe::egui::accesskit::Role;
use egui_kittest::kittest::{NodeT, Queryable};
use egui_kittest::Harness;

use super::layout_tests::{app_harness, audit, Variant};
use super::{network_text, YtmApp, TRY_NOW};
use crate::audio::controller::Waiting;
use crate::models::BrowseTarget;
use crate::ui::panel::{Load, PanelTab};
use crate::ui::router::{Content, Route};
use crate::ui::{mini, theme, widgets};
use crate::util::net::{self, NetIssue};

type App = Harness<'static, YtmApp>;

const DNS: &str = "falha de rede em music.youtube.com/browse: dns error: failed to lookup address information";

fn harness(w: f32, h: f32) -> App {
    let mut h = app_harness(Variant { size: [w, h], ppp: 1.0, panel: false, deps_banner: false });
    h.state_mut().persist = false;
    h
}

fn set_waiting(h: &mut App, issue: Option<NetIssue>) {
    h.state().player.view().waiting = issue.map(|issue| Waiting { issue, since: Instant::now() });
    h.run_steps(2);
}

/// O texto do controlador chega inteiro ao aviso: na v2.1.0 qualquer frase com "conexão"
/// virava "sem conexão com a internet" — inclusive a de músicas indisponíveis.
#[test]
fn v211_player_messages_reach_the_toast_untouched() {
    let mut h = harness(1280.0, 720.0);
    let msg = "3 faixas não tocaram: 2 removidas, 1 bloqueada na região. A conexão está boa.";
    h.state().player.view().error = Some((99, msg.into()));
    h.run_steps(2);
    let toasts: Vec<String> = h.state().toasts.iter().map(|(t, _)| t.clone()).collect();
    assert!(toasts.contains(&format!("Reprodução: {msg}")), "{toasts:?}");
    assert_eq!(net::friendly(msg), "sem conexão com a internet", "o tradutor de erros técnicos não serve para frases prontas");
}

/// Faixa de aviso de rede: cabe de 900×560 a 1920×1080, em toda escala e tema, tem botão
/// acessível e some quando a música volta.
#[test]
fn v211_network_banner_fits_everywhere_and_goes_away() {
    let mut problems = Vec::new();
    for (size, ppp) in [([900.0, 560.0], 1.0), ([1024.0, 768.0], 1.25), ([1280.0, 720.0], 1.5), ([1920.0, 1080.0], 2.0)] {
        let mut h = app_harness(Variant { size, ppp, panel: true, deps_banner: false });
        for issue in [NetIssue::Offline, NetIssue::Timeout, NetIssue::Gateway, NetIssue::Proxy, NetIssue::Certificate] {
            set_waiting(&mut h, Some(issue));
            h.get_by_label(&network_text(issue));
            assert!(!h.get_by_role_and_label(Role::Button, TRY_NOW).accesskit_node().is_disabled());
            problems.extend(audit(&h, &format!("rede {issue:?} {size:?}@{ppp}"), false));
        }
        set_waiting(&mut h, None);
        assert!(h.query_by_label(TRY_NOW).is_none(), "a rede voltou: some");
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

/// No mini-player (sem faixa de aviso) a espera aparece no lugar do artista e a posição
/// guardada não volta a 0:00.
#[test]
fn v211_mini_player_tells_it_is_waiting() {
    let mut h = app_harness(Variant { size: [420.0, 132.0], ppp: 1.0, panel: false, deps_banner: false });
    h.state_mut().mini = Some(None);
    h.state().player.view().resume_at = Some(Duration::from_secs(83));
    set_waiting(&mut h, Some(NetIssue::Offline));
    h.get_by_label_contains(mini::WAITING);
    h.get_by_label_contains("1:23");
    let p = audit(&h, "mini sem rede", true);
    assert!(p.is_empty(), "{}", p.join("\n"));
    set_waiting(&mut h, None);
    assert!(h.query_by_label_contains(mini::WAITING).is_none());
}

fn failed_page(h: &mut App) -> u64 {
    let app = h.state_mut();
    app.nav.push(Route::Browse(BrowseTarget::new("MPREb_teste")));
    let st = app.nav.current_mut();
    st.suspend();
    st.loading = true;
    let id = st.id;
    app.on_page_loaded(id, false, Err(anyhow::anyhow!(DNS)));
    h.run_steps(1);
    id
}

/// Tela que não carregou por causa da rede: tenta de novo sozinha, espaçando; erro que
/// não é de rede não insiste.
#[test]
fn v211_failed_page_retries_by_itself_with_growing_delay() {
    let mut h = harness(1280.0, 720.0);
    let id = failed_page(&mut h);
    h.get_by_label(widgets::RETRY);
    let mut waits = Vec::new();
    for _ in 0..5 {
        let app = h.state_mut();
        let st = app.nav.current_mut();
        let at = st.retry_at.expect("nova tentativa marcada");
        waits.push(at.saturating_duration_since(Instant::now()).as_secs_f32().round() as u32);
        st.retry_at = Some(Instant::now());
        h.run_steps(2);
        let st = h.state_mut().nav.current_mut();
        assert!(st.loading && st.error.is_none(), "pediu de novo, sem clique");
        st.suspend();
        st.loading = true;
        h.state_mut().on_page_loaded(id, false, Err(anyhow::anyhow!(DNS)));
        h.run_steps(1);
    }
    assert_eq!(waits, [5, 15, 30, 60, 60]);
    // Voltou: conteúdo na tela e contagem zerada.
    let page = crate::api::innertube::parser::parse_page(
        &serde_json::from_str(&std::fs::read_to_string(format!("{}/tests/fixtures/home.json", env!("CARGO_MANIFEST_DIR"))).unwrap()).unwrap(),
    )
    .unwrap();
    h.state_mut().on_page_loaded(id, false, Ok(super::Loaded::Page(Box::new(page))));
    h.run_steps(2);
    let st = h.state().nav.current();
    assert!(st.content.is_some() && st.retries == 0);
    // HTTP 400 não melhora sozinho.
    let id = failed_page(&mut h);
    h.state_mut().nav.current_mut().retry_at = None;
    h.state_mut().on_page_loaded(id, false, Err(anyhow::anyhow!("InnerTube /browse respondeu HTTP 400: Request contains an invalid argument.")));
    assert!(h.state().nav.current().retry_at.is_none());
}

/// "Carregar mais" que falha guarda a continuação e oferece o botão (antes a playlist
/// longa e o "Mais" de Top músicas acabavam ali até reabrir a página).
#[test]
fn v211_load_more_failure_keeps_the_continuation() {
    let mut h = harness(1280.0, 1200.0);
    let id = {
        let app = h.state_mut();
        app.nav.push(Route::Browse(BrowseTarget::new("VLOLAK5uy_teste")));
        let st = app.nav.current_mut();
        st.suspend();
        let json = std::fs::read_to_string(format!("{}/tests/fixtures/artist_top_songs.json", env!("CARGO_MANIFEST_DIR"))).unwrap();
        st.content = Some(Content::Page(Box::new(crate::api::innertube::parser::parse_page(&serde_json::from_str(&json).unwrap()).unwrap())));
        st.loading = false;
        st.id
    };
    h.run_steps(3);
    assert!(h.state().nav.current().loading_more, "a lista curta pede a continuação");
    h.state_mut().nav.current_mut().suspend();
    h.state_mut().on_page_loaded(id, true, Err(anyhow::anyhow!(DNS)));
    h.run_steps(5);
    let st = h.state().nav.current();
    assert!(!st.loading_more, "não insiste em laço");
    assert!(st.page().unwrap().tracks_continuation.is_some(), "a continuação continua lá");
    h.get_by_label("Não foi possível carregar mais: sem conexão com a internet");
    h.get_by_role_and_label(Role::Button, widgets::RETRY).click_accesskit();
    h.run_steps(2);
    let st = h.state_mut().nav.current_mut();
    assert!(st.loading_more && st.more_error.is_none(), "o botão pede de novo");
    st.suspend();
}

/// Letra: falha de rede volta sozinha; o texto não mostra o erro técnico. Com o `next`
/// fora do ar, ele também é pedido de novo (sem isso a faixa ficava sem letra oficial).
#[test]
fn v211_lyrics_and_next_come_back_after_a_network_failure() {
    let mut h = harness(1280.0, 720.0);
    {
        let app = h.state_mut();
        app.panel.open = true;
        app.panel.tab = PanelTab::Lyrics;
        let vid = app.panel.video_id.clone().expect("faixa");
        app.on_watch_info(vid, Err(anyhow::anyhow!(DNS)));
        assert!(app.panel.info_failed && app.panel.retry_at.is_some());
        app.panel.lyrics = Load::Failed(crate::api::lyrics::FETCH_FAILED.into());
    }
    h.run_steps(2);
    h.get_by_label_contains("Tento de novo sozinho");
    assert!(h.query_by_label_contains("dns").is_none());
    h.state_mut().panel.retry_at = Some(Instant::now());
    h.run_steps(1);
    let p = &h.state().panel;
    assert!(matches!(p.info, Load::Loading), "o `next` foi pedido de novo");
    assert!(p.lyrics.is_idle() && !p.info_failed, "a letra espera por ele");
}

/// Os elementos novos têm contraste AA nos cinco temas.
#[test]
fn v211_new_texts_have_contrast_in_every_theme() {
    for (id, _, p) in theme::presets() {
        for (what, fg, bg) in [
            ("aviso de rede", p.text, p.warning_bg),
            ("mini sem rede", p.warning, p.player),
            ("carregar mais", p.text_dim, p.bg),
        ] {
            let c = theme::contrast_ratio(fg, bg);
            assert!(c >= 4.5, "{id}: {what} {c:.2}");
        }
    }
}

/// A ação do botão do player esperando a rede é só "play": nunca troca a fila nem ativa
/// o Song Request.
#[test]
fn v211_try_now_only_resumes_the_player() {
    let mut h = harness(1280.0, 720.0);
    set_waiting(&mut h, Some(NetIssue::Offline));
    let before = h.state().player.view().queue.items.len();
    h.get_by_role_and_label(Role::Button, TRY_NOW).click_accesskit();
    h.run_steps(3);
    assert!(!h.state().sr.active, "o Song Request não é ativado");
    assert_eq!(h.state().player.view().queue.items.len(), before);
}

/// Janela estreita com o painel lateral aberto: o menu recolhe para os ícones (a página
/// ficava com ~230 px em 900), volta quando o painel fecha, e o ☰ continua mandando.
#[test]
fn v211_narrow_window_with_panel_collapses_the_sidebar() {
    let mut h = harness(900.0, 600.0);
    h.run_steps(2);
    assert!(h.state().sidebar_open, "sem painel, o menu fica aberto");
    h.state_mut().panel.open = true;
    h.run_steps(2);
    assert!(!h.state().sidebar_open, "painel aberto em 900 px recolhe o menu");
    h.state_mut().panel.open = false;
    h.run_steps(2);
    assert!(h.state().sidebar_open, "volta sozinho");

    // Aberto pelo usuário com o painel na tela: fica aberto.
    h.state_mut().panel.open = true;
    h.run_steps(2);
    h.get_by_role_and_label(Role::Button, "Menu").click_accesskit();
    h.run_steps(3);
    assert!(h.state().sidebar_open, "o ☰ vence o recolhimento automático");

    // Fechado pelo usuário: fechar o painel não reabre.
    let mut h = harness(900.0, 600.0);
    h.get_by_role_and_label(Role::Button, "Menu").click_accesskit();
    h.run_steps(3);
    for open in [true, false] {
        h.state_mut().panel.open = open;
        h.run_steps(2);
        assert!(!h.state().sidebar_open, "painel {open}: a escolha do usuário vale");
    }

    // Janela larga: nada muda.
    let mut h = harness(1280.0, 720.0);
    h.state_mut().panel.open = true;
    h.run_steps(2);
    assert!(h.state().sidebar_open);
}

/// Faixa sem letra: título e dica (a do `.lrc` só no arquivo do PC) no painel e na
/// Tocando agora, sem Romaji/Tradução/estilo, que não teriam o que mudar.
#[test]
fn v211_track_without_lyrics_explains_itself() {
    let mut h = harness(1280.0, 720.0);
    h.state_mut().panel.open = true;
    h.state_mut().panel.tab = PanelTab::Lyrics;
    h.run_steps(2);
    h.state_mut().panel.lyrics = Load::Ready(None);
    h.run_steps(2);
    h.get_by_label("Letra indisponível para esta faixa");
    h.get_by_label_contains("LRCLIB");
    h.state_mut().np.open = true;
    h.run_steps(2);
    h.state_mut().panel.lyrics = Load::Ready(None);
    h.run_steps(2);
    h.get_by_label("Letra indisponível para esta faixa");
    assert!(h.query_by_label_contains("Romaji").is_none(), "sem letra, sem versões");

    let local = crate::models::Track { local_path: Some("C:/Musicas/a.mp3".into()), ..Default::default() };
    assert!(crate::ui::panel::lyrics_absent(Some(&local)).1.contains(".lrc"));
}

/// O ⚠ da faixa de aviso fica na altura do texto, com uma ou duas linhas.
#[test]
fn v211_banner_icon_is_level_with_its_text() {
    for w in [900.0, 1600.0] {
        let mut h = harness(w, 600.0);
        set_waiting(&mut h, Some(NetIssue::Certificate));
        let text = h.get_by_label(&network_text(NetIssue::Certificate)).rect();
        let mut icons = Vec::new();
        for s in &h.output().shapes {
            super::layout_tests::texts(&s.shape, s.clip_rect, &mut icons);
        }
        let icon = icons.iter().find(|(_, _, t)| t == "⚠").expect("⚠ desenhado").0;
        assert!((icon.center().y - text.center().y).abs() < 3.0, "{w}: ⚠ em {icon:?}, texto em {text:?}");
        assert!(icon.right() <= text.left(), "{w}: ⚠ sobre o texto");
    }
}
