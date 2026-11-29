//! Diálogos modais: mutações de playlist e Configurações.
//! `DialogAction::*` (resultado) é distinto de `Dialog::*` (estado do formulário).

use eframe::egui::{self, vec2};

use super::theme;
use super::widgets;
use crate::models::{AudioQuality, Privacy, Settings};

pub enum Dialog {
    Create { title: String, description: String, privacy: Privacy, video_ids: Vec<String>, busy: bool, error: Option<String> },
    Edit { playlist_id: String, title: String, description: String, busy: bool, error: Option<String> },
    Delete { playlist_id: String, title: String, busy: bool, error: Option<String> },
    /// `label` = o que será adicionado; `filter` = busca rápida nas playlists.
    AddTo { label: String, video_ids: Vec<String>, filter: String, busy: bool, error: Option<String> },
    /// Preferências de reprodução e modo offline (`used_mb` = espaço já ocupado).
    Settings { draft: Settings, used_mb: u64, ytdlp: YtdlpPanel },
}

/// Seção "yt-dlp" das Configurações: versão encontrada e atualização em um clique.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct YtdlpPanel {
    /// Caminho do yt-dlp em uso (`None` = não encontrado).
    pub path: Option<String>,
    /// `None` = ainda consultando.
    pub version: Option<String>,
    pub updating: bool,
    /// Resultado da última atualização: (sucesso, mensagem).
    pub result: Option<(bool, String)>,
}

pub const UPDATE_YTDLP: &str = "Atualizar yt-dlp";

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
    AddTo { playlist_id: String, video_ids: Vec<String> },
    NewPlaylistWith(Vec<String>),
    SaveSettings(Settings),
    /// `yt-dlp -U` (a resposta chega por `AppMsg::YtdlpUpdated`).
    UpdateYtdlp,
}

pub const SETTINGS_SAVE: &str = "Salvar";

pub const ADD_FILTER_HINT: &str = "Buscar playlists";
pub const NEW_PLAYLIST: &str = "➕  Nova playlist";

/// Atalhos dentro do app (mostrados nas Configurações).
pub const APP_SHORTCUTS: [(&str, &str); 9] = [
    ("Espaço", "Reproduzir/pausar"),
    ("← / →", "Voltar/avançar 5 s"),
    ("Shift+N / Shift+P", "Próxima/anterior"),
    ("Ctrl+F", "Buscar"),
    ("L", "Curtir/descurtir"),
    ("M", "Silenciar"),
    ("Alt+← / Alt+→", "Navegar"),
    ("Ctrl+M", "Mini-player"),
    ("Esc", "Fechar menus/diálogos"),
];

/// Playlists cujo título contém o filtro (sem diferenciar maiúsculas).
pub fn filter_playlists<'a>(playlists: &'a [(String, String)], filter: &str) -> Vec<&'a (String, String)> {
    let f = filter.trim().to_lowercase();
    playlists.iter().filter(|(_, name)| f.is_empty() || name.to_lowercase().contains(&f)).collect()
}

fn section(ui: &mut egui::Ui, title: &str) {
    ui.add_space(10.0);
    ui.label(egui::RichText::new(title).font(theme::font_bold(15.0)));
}

fn hint(ui: &mut egui::Ui, text: impl Into<String>) {
    ui.label(egui::RichText::new(text.into()).font(theme::font(12.0)).color(theme::TEXT_DIM));
}

fn settings_form(ui: &mut egui::Ui, draft: &mut Settings, used_mb: u64, ytdlp: &YtdlpPanel) -> Option<DialogAction> {
    header(ui, "Configurações");
    let mut hotkey_error = None;
    let mut update = false;
    egui::ScrollArea::vertical().max_height(470.0).auto_shrink([false, true]).show(ui, |ui| {
        hotkey_error = settings_body(ui, draft, used_mb);
        update = ytdlp_section(ui, ytdlp);
    });
    if update {
        return Some(DialogAction::UpdateYtdlp);
    }
    if let Some(e) = &hotkey_error {
        ui.colored_label(theme::ERROR, e);
    }
    let (ok, cancel) = footer(ui, false, &None, SETTINGS_SAVE, false);
    if ok && hotkey_error.is_none() {
        Some(DialogAction::SaveSettings(draft.clone()))
    } else if cancel {
        Some(DialogAction::Close)
    } else {
        None
    }
}

/// Corpo das Configurações. Retorna o erro dos atalhos globais, se houver.
fn settings_body(ui: &mut egui::Ui, draft: &mut Settings, used_mb: u64) -> Option<String> {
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

    section(ui, "Janela e bandeja do sistema");
    ui.checkbox(&mut draft.tray_on_close, "Fechar (X) esconde na bandeja e continua tocando");
    ui.checkbox(&mut draft.tray_on_minimize, "Minimizar esconde na bandeja");
    hint(ui, "Oculto na bandeja, a interface não desenha nada (0% de GPU). \"Sair\" fica no menu do ícone.");

    section(ui, "Atalhos globais");
    ui.checkbox(&mut draft.global_hotkeys, "Ativar atalhos globais (funcionam com o app em segundo plano)");
    let mut error = None;
    ui.add_enabled_ui(draft.global_hotkeys, |ui| {
        egui::Grid::new("hotkeys").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
            for (label, value) in draft.hotkeys.entries_mut() {
                ui.label(label);
                ui.add(egui::TextEdit::singleline(value).desired_width(200.0).char_limit(48));
                ui.end_row();
            }
        });
        hint(ui, "Formato: ctrl+alt+KeyP, ctrl+shift+Space, alt+ArrowRight… Vazio = sem atalho. As teclas de mídia do teclado já funcionam sem isso.");
        #[cfg(windows)]
        if draft.global_hotkeys {
            error = crate::os::tray::parse_hotkeys(&draft.hotkeys).err();
        }
    });

    section(ui, "Discord");
    ui.checkbox(&mut draft.discord_rpc, "Mostrar o que estou ouvindo no Discord (Rich Presence)");
    ui.add_enabled_ui(draft.discord_rpc, |ui| {
        ui.horizontal(|ui| {
            ui.label("Application ID");
            ui.add(egui::TextEdit::singleline(&mut draft.discord_app_id).desired_width(200.0).char_limit(20));
        });
        hint(ui, "Crie um aplicativo em discord.com/developers e cole o ID. Envia ao Discord local: música, artista, capa e tempo.");
        if draft.discord_rpc && !crate::os::discord::valid_app_id(&draft.discord_app_id) {
            error.get_or_insert_with(|| "Discord: informe um Application ID numérico".to_owned());
        }
    });

    section(ui, "Atalhos do teclado (no app)");
    egui::Grid::new("app-shortcuts").num_columns(2).spacing([12.0, 2.0]).show(ui, |ui| {
        for (keys, what) in APP_SHORTCUTS {
            ui.label(egui::RichText::new(keys).font(theme::font_bold(13.0)));
            ui.label(egui::RichText::new(what).font(theme::font(13.0)).color(theme::TEXT_DIM));
            ui.end_row();
        }
    });
    error
}

/// Versão do yt-dlp + botão de atualização com retorno na própria tela.
fn ytdlp_section(ui: &mut egui::Ui, st: &YtdlpPanel) -> bool {
    section(ui, "Extração de áudio (yt-dlp)");
    let mut clicked = false;
    match &st.path {
        None => hint(ui, "yt-dlp não encontrado: coloque o yt-dlp.exe na pasta do ytmusic-rs.exe."),
        Some(path) => {
            let version = st.version.as_deref().unwrap_or("consultando…");
            ui.label(egui::RichText::new(format!("Versão {version}")).font(theme::font(13.0)));
            hint(ui, path);
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if st.updating {
                    ui.add(egui::Spinner::new().size(16.0));
                    ui.label(egui::RichText::new("Atualizando o yt-dlp…").font(theme::font(13.0)).color(theme::TEXT_DIM));
                } else if ui.button(UPDATE_YTDLP).on_hover_text("O YouTube muda o player com frequência: atualize se as músicas pararem de tocar.").clicked() {
                    clicked = true;
                }
            });
            if let Some((ok, msg)) = &st.result {
                let color = if *ok { theme::OFFLINE } else { theme::ERROR };
                ui.add(egui::Label::new(egui::RichText::new(msg).font(theme::font(12.0)).color(color)).wrap());
            }
        }
    }
    clicked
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

/// Desenha o diálogo aberto. `playlists` = (id, título) da biblioteca do usuário
/// (`loading` = ainda sincronizando com a conta).
pub fn show(ctx: &egui::Context, dialog: &mut Dialog, playlists: &[(String, String)], loading: bool) -> Option<DialogAction> {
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
            Dialog::AddTo { label, video_ids, filter, busy, error } => {
                header(ui, "Adicionar à playlist");
                ui.label(egui::RichText::new(label.as_str()).color(theme::TEXT_DIM));
                ui.add_space(6.0);
                let search = ui.add(
                    egui::TextEdit::singleline(filter).hint_text(ADD_FILTER_HINT).desired_width(f32::INFINITY).char_limit(80),
                );
                if !ui.memory(|m| m.focused().is_some()) {
                    search.request_focus();
                }
                ui.add_space(6.0);
                if widgets::pill(ui, NEW_PLAYLIST, false).clicked() {
                    action = Some(DialogAction::NewPlaylistWith(video_ids.clone()));
                }
                ui.add_space(6.0);
                let shown = filter_playlists(playlists, filter);
                if loading && playlists.is_empty() {
                    ui.add(egui::Spinner::new().size(18.0));
                } else if shown.is_empty() {
                    let msg = if playlists.is_empty() { "Nenhuma playlist na biblioteca." } else { "Nenhuma playlist com esse nome." };
                    ui.label(egui::RichText::new(msg).color(theme::TEXT_DIM));
                }
                egui::ScrollArea::vertical().max_height(320.0).show_rows(ui, 34.0, shown.len(), |ui, range| {
                    for (id, name) in &shown[range] {
                        let btn = egui::Button::new(name.as_str()).min_size(vec2(ui.available_width(), 30.0)).frame(false);
                        if ui.add_enabled(!*busy, btn).clicked() {
                            action = Some(DialogAction::AddTo { playlist_id: id.clone(), video_ids: video_ids.clone() });
                        }
                    }
                });
                // Enter com um único resultado adiciona direto.
                if search.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) && shown.len() == 1 && !*busy {
                    action = Some(DialogAction::AddTo { playlist_id: shown[0].0.clone(), video_ids: video_ids.clone() });
                }
                let (_, cancel) = footer(ui, *busy, error, "Fechar", false);
                if cancel {
                    action = Some(DialogAction::Close);
                }
            }
            Dialog::Settings { draft, used_mb, ytdlp } => action = settings_form(ui, draft, *used_mb, ytdlp),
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
