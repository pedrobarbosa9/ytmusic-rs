//! Diálogos modais: mutações de playlist e Configurações.
//! `DialogAction::*` (resultado) é distinto de `Dialog::*` (estado do formulário).

use eframe::egui::{self, vec2};

use super::theme;
use super::widgets;
use crate::models::{AudioQuality, Privacy, Settings, Track};

pub enum Dialog {
    Create { title: String, description: String, privacy: Privacy, video_ids: Vec<String>, busy: bool, error: Option<String> },
    Edit { playlist_id: String, title: String, description: String, busy: bool, error: Option<String> },
    Delete { playlist_id: String, title: String, busy: bool, error: Option<String> },
    AddTo { track: Box<Track>, busy: bool, error: Option<String> },
    /// Preferências de reprodução e modo offline (`used_mb` = espaço já ocupado).
    Settings { draft: Settings, used_mb: u64 },
}

impl Dialog {
    pub fn set_busy(&mut self, b: bool) {
        match self {
            Dialog::Create { busy, .. }
            | Dialog::Edit { busy, .. }
            | Dialog::Delete { busy, .. }
            | Dialog::AddTo { busy, .. } => *busy = b,
            Dialog::Settings { .. } => {}
        }
    }

    pub fn set_error(&mut self, e: Option<String>) {
        self.set_busy(false);
        match self {
            Dialog::Create { error, .. }
            | Dialog::Edit { error, .. }
            | Dialog::Delete { error, .. }
            | Dialog::AddTo { error, .. } => *error = e,
            Dialog::Settings { .. } => {}
        }
    }
}

pub enum DialogAction {
    Close,
    Create { title: String, description: String, privacy: Privacy, video_ids: Vec<String> },
    Edit { playlist_id: String, title: String, description: String },
    Delete { playlist_id: String },
    AddTo { playlist_id: String, track: Box<Track> },
    NewPlaylistWith(Vec<String>),
    SaveSettings(Settings),
}

pub const SETTINGS_SAVE: &str = "Salvar";

fn settings_form(ui: &mut egui::Ui, draft: &mut Settings, used_mb: u64) -> Option<DialogAction> {
    header(ui, "Configurações");
    ui.label(egui::RichText::new("Reprodução").font(theme::font_bold(15.0)));
    ui.horizontal(|ui| {
        ui.label("Qualidade do áudio");
        egui::ComboBox::from_id_salt("quality").selected_text(draft.quality.label()).show_ui(ui, |ui| {
            for q in AudioQuality::ALL {
                let hint = match q {
                    AudioQuality::High => "Alta — 256 kbps (Premium) ou 128 kbps",
                    AudioQuality::Medium => "Média — 128 kbps AAC",
                    AudioQuality::Low => "Economia — menor AAC-LC disponível",
                };
                ui.selectable_value(&mut draft.quality, q, hint);
            }
        });
    });
    ui.checkbox(&mut draft.normalize, "Normalizar o volume entre faixas (loudness do YouTube)");
    ui.checkbox(&mut draft.report_history, "Registrar o que eu ouço no histórico da minha conta");
    ui.label(
        egui::RichText::new("Envia stats/playback e stats/watchtime, como o site; alimenta o histórico e as recomendações.")
            .font(theme::font(12.0))
            .color(theme::TEXT_DIM),
    );
    ui.add_space(10.0);
    ui.label(egui::RichText::new("Modo offline").font(theme::font_bold(15.0)));
    ui.horizontal(|ui| {
        ui.label("Espaço máximo");
        let mut gb = draft.offline_limit_mb as f32 / 1024.0;
        if ui.add(egui::Slider::new(&mut gb, 0.5..=64.0).logarithmic(true).suffix(" GB").max_decimals(1)).changed() {
            draft.offline_limit_mb = (gb * 1024.0).round() as u64;
        }
    });
    ui.label(
        egui::RichText::new(format!("Em uso: {:.1} GB", used_mb as f32 / 1024.0)).font(theme::font(12.0)).color(theme::TEXT_DIM),
    );
    let (ok, cancel) = footer(ui, false, &None, SETTINGS_SAVE, false);
    if ok {
        Some(DialogAction::SaveSettings(draft.clone()))
    } else if cancel {
        Some(DialogAction::Close)
    } else {
        None
    }
}

fn header(ui: &mut egui::Ui, title: &str) {
    ui.label(egui::RichText::new(title).font(theme::font_bold(20.0)));
    ui.add_space(10.0);
}

fn footer(ui: &mut egui::Ui, busy: bool, error: &Option<String>, confirm: &str, danger: bool) -> (bool, bool) {
    if let Some(e) = error {
        ui.colored_label(theme::ERROR, e);
    }
    ui.add_space(8.0);
    let mut ok = false;
    let mut cancel = false;
    ui.horizontal(|ui| {
        if busy {
            ui.add(egui::Spinner::new().size(18.0));
            return;
        }
        if ui.add(egui::Button::new("Cancelar").min_size(vec2(90.0, 32.0))).clicked() {
            cancel = true;
        }
        let fill = if danger { theme::DANGER } else { theme::TEXT };
        let color = if danger { theme::ON_DARK } else { theme::ON_LIGHT };
        let btn = egui::Button::new(egui::RichText::new(confirm).color(color)).fill(fill).min_size(vec2(110.0, 32.0));
        if ui.add(btn).clicked() {
            ok = true;
        }
    });
    (ok, cancel)
}

/// Desenha o diálogo aberto. `playlists` = (id, título) da biblioteca do usuário.
pub fn show(ctx: &egui::Context, dialog: &mut Dialog, playlists: &[(String, String)]) -> Option<DialogAction> {
    let mut action = None;
    let modal = egui::Modal::new(egui::Id::new("playlist-dialog")).show(ctx, |ui| {
        ui.set_width(420.0);
        match dialog {
            Dialog::Create { title, description, privacy, video_ids, busy, error } => {
                header(ui, "Nova playlist");
                ui.label("Título");
                ui.add(egui::TextEdit::singleline(title).desired_width(f32::INFINITY).char_limit(150));
                ui.label("Descrição");
                ui.add(egui::TextEdit::multiline(description).desired_rows(3).desired_width(f32::INFINITY));
                ui.horizontal(|ui| {
                    ui.label("Privacidade");
                    egui::ComboBox::from_id_salt("privacy").selected_text(privacy.label()).show_ui(ui, |ui| {
                        for p in [Privacy::Private, Privacy::Unlisted, Privacy::Public] {
                            ui.selectable_value(privacy, p, p.label());
                        }
                    });
                });
                if !video_ids.is_empty() {
                    ui.label(egui::RichText::new(format!("{} música(s) serão adicionadas", video_ids.len())).color(theme::TEXT_DIM));
                }
                let (ok, cancel) = footer(ui, *busy, error, "Criar", false);
                if ok {
                    action = Some(DialogAction::Create {
                        title: title.clone(),
                        description: description.clone(),
                        privacy: *privacy,
                        video_ids: video_ids.clone(),
                    });
                } else if cancel {
                    action = Some(DialogAction::Close);
                }
            }
            Dialog::Edit { playlist_id, title, description, busy, error } => {
                header(ui, "Editar playlist");
                ui.label("Título");
                ui.add(egui::TextEdit::singleline(title).desired_width(f32::INFINITY).char_limit(150));
                ui.label("Descrição");
                ui.add(egui::TextEdit::multiline(description).desired_rows(3).desired_width(f32::INFINITY));
                let (ok, cancel) = footer(ui, *busy, error, "Salvar", false);
                if ok {
                    action = Some(DialogAction::Edit {
                        playlist_id: playlist_id.clone(),
                        title: title.clone(),
                        description: description.clone(),
                    });
                } else if cancel {
                    action = Some(DialogAction::Close);
                }
            }
            Dialog::Delete { playlist_id, title, busy, error } => {
                header(ui, "Excluir playlist?");
                ui.label(format!("\"{title}\" será excluída da sua conta do YouTube Music. Isso não pode ser desfeito."));
                let (ok, cancel) = footer(ui, *busy, error, "Excluir", true);
                if ok {
                    action = Some(DialogAction::Delete { playlist_id: playlist_id.clone() });
                } else if cancel {
                    action = Some(DialogAction::Close);
                }
            }
            Dialog::AddTo { track, busy, error } => {
                header(ui, "Adicionar à playlist");
                ui.label(egui::RichText::new(format!("{} — {}", track.title, track.artist)).color(theme::TEXT_DIM));
                ui.add_space(6.0);
                if widgets::pill(ui, "➕  Nova playlist", false).clicked() {
                    action = Some(DialogAction::NewPlaylistWith(vec![track.video_id.clone()]));
                }
                ui.add_space(6.0);
                if playlists.is_empty() {
                    ui.label(egui::RichText::new("Nenhuma playlist na biblioteca.").color(theme::TEXT_DIM));
                }
                egui::ScrollArea::vertical().max_height(320.0).show_rows(ui, 34.0, playlists.len(), |ui, range| {
                    for (id, name) in &playlists[range] {
                        let btn = egui::Button::new(name.as_str()).min_size(vec2(ui.available_width(), 30.0)).frame(false);
                        if ui.add_enabled(!*busy, btn).clicked() {
                            action = Some(DialogAction::AddTo { playlist_id: id.clone(), track: track.clone() });
                        }
                    }
                });
                let (_, cancel) = footer(ui, *busy, error, "Fechar", false);
                if cancel {
                    action = Some(DialogAction::Close);
                }
            }
            Dialog::Settings { draft, used_mb } => action = settings_form(ui, draft, *used_mb),
        }
    });
    if modal.should_close() && action.is_none() {
        let busy = matches!(dialog,
            Dialog::Create { busy: true, .. } | Dialog::Edit { busy: true, .. }
            | Dialog::Delete { busy: true, .. } | Dialog::AddTo { busy: true, .. });
        if !busy {
            action = Some(DialogAction::Close);
        }
    }
    action
}
