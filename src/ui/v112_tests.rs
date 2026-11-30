//! UI headless (kittest) da v1.1.2: glifos japoneses/coreanos/chineses pelas fontes
//! do Windows, playlist colaborativa ("Adicionado por", selo) e o interruptor
//! "Playlist colaborativa" do diálogo "Nova playlist".

use std::time::Duration;

use eframe::egui::{self, vec2};
use egui_kittest::kittest::Queryable;
use egui_kittest::Harness;

use super::dialogs::{self, Dialog, DialogAction};
use super::thumbs::ThumbCache;
use super::widgets::{self, RowExtra, TRACK_ROW_H};
use crate::models::{Page, PageHeader, PageKind, Privacy, Track};

const JAPANESE: &str = "宇多田ヒカル - First Love";

fn themed(ctx: &egui::Context) -> bool {
    let id = egui::Id::unique("v112-themed");
    if ctx.data(|d| d.get_temp::<bool>(id).unwrap_or(false)) {
        return true;
    }
    super::theme::install(ctx);
    ctx.data_mut(|d| d.insert_temp(id, true));
    false
}

fn system_font(file: &str) -> bool {
    let dir = std::env::var_os("WINDIR").map(std::path::PathBuf::from).unwrap_or_else(|| "C:\\Windows".into());
    dir.join("Fonts").join(file).is_file()
}

/// Textos desenhados à mão (linhas de faixa usam o painter, fora do accesskit).
fn painted_texts<S>(h: &Harness<'_, S>) -> Vec<String> {
    fn walk(shape: &egui::Shape, out: &mut Vec<String>) {
        match shape {
            egui::Shape::Text(t) => out.push(t.galley.text().to_owned()),
            egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    for cs in &h.output().shapes {
        walk(&cs.shape, &mut out);
    }
    out
}

/// Sem as fontes do sistema o egui não tem glifos japoneses (tofu); com o
/// fallback CJK todos os caracteres resolvem, em regular e negrito, nos tamanhos
/// da escala fixa (nenhum tamanho novo no atlas).
#[test]
fn layout_cjk_titles_have_real_glyphs() {
    if !["YuGothR.ttc", "YuGothM.ttc", "meiryo.ttc", "msgothic.ttc"].iter().any(|f| system_font(f)) {
        println!("sem fonte japonesa no Windows desta máquina: teste ignorado");
        return;
    }
    let plain = egui::Context::default();
    plain.run_ui(Default::default(), |_| {}).textures_delta.clear();
    let id = super::theme::font(14.0);
    assert!(!plain.fonts_mut(|f| f.has_glyphs(&id, JAPANESE)), "fontes padrão do egui não têm kana/kanji (premissa do teste)");

    let mut h = Harness::builder().with_size(vec2(600.0, 200.0)).build_ui(|ui| {
        let ctx = &ui.ctx().clone();
        if !themed(ctx) {
            return;
        }
        egui::CentralPanel::default().show(ui, |ui| {
            ui.label(egui::RichText::new(JAPANESE).font(super::theme::font_bold(18.0)));
        });
    });
    h.run_steps(2);
    h.get_by_label(JAPANESE);
    let ctx = h.ctx.clone();
    for size in [12.0, 14.0, 18.0, 24.0, 44.0] {
        for font in [super::theme::font(size), super::theme::font_bold(size)] {
            for c in JAPANESE.chars().filter(|c| !c.is_ascii()) {
                assert!(ctx.fonts_mut(|f| f.has_glyph(&font, c)), "sem glifo para {c:?} em {font:?}");
            }
        }
    }
    if system_font("malgun.ttf") {
        assert!(ctx.fonts_mut(|f| f.has_glyphs(&id, "아이유 - 좋은 날")), "coreano (Malgun Gothic)");
    }
    if system_font("msyh.ttc") {
        assert!(ctx.fonts_mut(|f| f.has_glyphs(&id, "周杰伦 - 晴天")), "chinês (Microsoft YaHei)");
    }
    // Cada caractere vira um glifo próprio na linha (nenhum some nem vira tofu).
    let galley = ctx.fonts_mut(|f| f.layout_no_wrap(JAPANESE.into(), id.clone(), egui::Color32::WHITE));
    assert_eq!(galley.rows[0].glyphs.len(), JAPANESE.chars().count());
}

struct RowState {
    tracks: Vec<Track>,
    thumbs: ThumbCache,
}

#[test]
fn collaborative_rows_show_who_added() {
    let rt = Box::leak(Box::new(tokio::runtime::Builder::new_current_thread().build().unwrap()));
    let store = std::sync::Arc::new(crate::cache::store::Store::in_memory(1).unwrap());
    let thumbs = ThumbCache::new(reqwest::Client::new(), rt.handle().clone(), store);
    let t = |title: &str, who: Option<&str>| Track {
        video_id: "dQw4w9WgXcQ".into(),
        title: title.into(),
        artist: "Artista".into(),
        duration: Some(Duration::from_secs(200)),
        added_by: who.map(str::to_owned),
        ..Default::default()
    };
    let tracks = vec![t("Faixa da Ana", Some("Ana Souza")), t(JAPANESE, Some("ヒカル")), t("Faixa comum", None)];
    let mut h = Harness::builder().with_size(vec2(900.0, 260.0)).build_ui_state(
        |ui, s: &mut RowState| {
            let ctx = &ui.ctx().clone();
            if !themed(ctx) {
                return;
            }
            egui::CentralPanel::default().show(ui, |ui| {
                for (i, t) in s.tracks.iter().enumerate() {
                    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), TRACK_ROW_H), egui::Sense::hover());
                    widgets::track_row(ui, rect, i, t, &mut s.thumbs, false, false, RowExtra::None, crate::ui::likes::RowLikes::NONE);
                }
            });
        },
        RowState { tracks, thumbs },
    );
    h.run_steps(2);
    let texts = painted_texts(&h);
    assert!(texts.iter().any(|t| t == "Adicionado por Ana Souza"), "{texts:?}");
    assert!(texts.iter().any(|t| t == "Adicionado por ヒカル"), "{texts:?}");
    assert_eq!(texts.iter().filter(|t| t.starts_with("Adicionado por")).count(), 2, "faixa comum sem autor");

    // Selo do cabeçalho conta quem adicionou as faixas carregadas.
    let mut page = Page::empty(PageKind::Playlist);
    page.tracks = h.state().tracks.clone();
    let header = PageHeader { collaborative: true, collaborators: 1, ..Default::default() };
    assert_eq!(super::pages::detail::collab_badge(&header, &page), "👥  Playlist colaborativa  •  2 colaboradores");
    let header = PageHeader { collaborative: true, collaborators: 4, ..Default::default() };
    assert_eq!(super::pages::detail::collab_badge(&header, &page), "👥  Playlist colaborativa  •  4 colaboradores");
}

struct DialogState {
    dialog: Dialog,
    action: Option<DialogAction>,
}

#[test]
fn create_dialog_collaborative_toggle() {
    let dialog = Dialog::Create {
        title: "Minha conjunta".into(),
        description: String::new(),
        privacy: Privacy::Private,
        video_ids: Vec::new(),
        collaborative: false,
        busy: false,
        error: None,
    };
    let mut h = Harness::builder().with_size(vec2(700.0, 600.0)).build_ui_state(
        |ui, s: &mut DialogState| {
            let ctx = &ui.ctx().clone();
            if !themed(ctx) {
                return;
            }
            if let Some(a) = dialogs::show(ctx, &mut s.dialog, &[], false) {
                s.action = Some(a);
            }
        },
        DialogState { dialog, action: None },
    );
    h.run_steps(2);
    h.get_by_label(dialogs::COLLAB_TOGGLE).click_accesskit();
    h.run_steps(2);
    h.get_by_label_contains("Gerenciar colaboração");
    h.get_by_label("Criar").click_accesskit();
    h.run_steps(2);
    match &h.state().action {
        Some(DialogAction::Create { title, collaborative, .. }) => assert!(title == "Minha conjunta" && *collaborative),
        _ => panic!("esperava Create colaborativa"),
    }
}
