//! Diálogos modais: mutações de playlist e Configurações.
//! `DialogAction::*` (resultado) é distinto de `Dialog::*` (estado do formulário).

use eframe::egui::{self, vec2};

use super::theme;
use super::widgets;
use crate::models::{fmt_duration, AudioQuality, NightbotFallback, PoolEntry, Privacy, Settings};

// Um diálogo aberto por vez (`Option<Dialog>` no app): o tamanho do maior não pesa.
#[allow(clippy::large_enum_variant)]
pub enum Dialog {
    Create { title: String, description: String, privacy: Privacy, video_ids: Vec<String>, collaborative: bool, busy: bool, error: Option<String> },
    Edit { playlist_id: String, title: String, description: String, busy: bool, error: Option<String> },
    Delete { playlist_id: String, title: String, busy: bool, error: Option<String> },
    /// `label` = o que será adicionado; `filter` = busca rápida nas playlists.
    AddTo { label: String, video_ids: Vec<String>, filter: String, busy: bool, error: Option<String> },
    /// Preferências de reprodução e modo offline (`used_mb` = espaço já ocupado).
    /// `themes` = (id, nome) dos temas disponíveis (presets + pasta do usuário).
    Settings { draft: Settings, used_mb: u64, ytdlp: YtdlpPanel, nightbot: NightbotPanel, themes: Vec<(String, String)> },
    /// Pool comunitário do Nightbot (pedidos que tocaram até o fim).
    NightbotPool { entries: Vec<PoolEntry>, confirm_clear: bool },
}

/// Seção "Nightbot Song Request" das Configurações.
#[derive(Default, PartialEq)]
pub struct NightbotPanel {
    /// Conta conectada (`None` = desconectado).
    pub user: Option<String>,
    /// Client Secret digitado (só vai para o arquivo DPAPI; zerado ao fechar).
    pub secret: String,
    /// Autorização aberta no navegador, esperando o retorno no loopback.
    pub busy: bool,
    pub error: Option<String>,
    /// Músicas no pool comunitário (atualizado a cada frame).
    pub pool: usize,
    /// "Limpar pool" clicado uma vez: o botão vira a confirmação.
    pub confirm_clear: bool,
}

impl NightbotPanel {
    pub fn new(user: Option<String>, pool: usize) -> Self {
        Self { user, secret: String::new(), busy: false, error: None, pool, confirm_clear: false }
    }
}

impl Drop for NightbotPanel {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        self.secret.zeroize();
    }
}

pub const NIGHTBOT_CONNECT: &str = "Conectar Nightbot";
pub const NIGHTBOT_DISCONNECT: &str = "Desconectar";
pub const NIGHTBOT_CANCEL: &str = "Cancelar conexão";
pub const NIGHTBOT_COPY_REDIRECT: &str = "Copiar URL de redirecionamento";
pub const NIGHTBOT_CREATE_APP: &str = "Criar app no Nightbot";
pub const THEMES_FOLDER: &str = "Abrir pasta de temas";
/// Interruptor do pool comunitário (A seguir e Configurações).
pub const POOL_TOGGLE: &str = "Repetir pedidos concluídos aleatoriamente quando a fila acabar";
pub const POOL_CLEAR: &str = "Limpar pool";
pub const POOL_TITLE: &str = "Pool do Nightbot";

/// "Nenhuma música no pool" / "1 música no pool" / "N músicas no pool".
pub fn pool_count_label(n: usize) -> String {
    match n {
        0 => "Nenhuma música no pool".into(),
        1 => "1 música no pool".into(),
        n => format!("{n} músicas no pool"),
    }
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
            Dialog::Settings { .. } | Dialog::NightbotPool { .. } => {}
        }
    }

    pub fn set_error(&mut self, e: Option<String>) {
        self.set_busy(false);
        match self {
            Dialog::Create { error, .. }
            | Dialog::Edit { error, .. }
            | Dialog::Delete { error, .. }
            | Dialog::AddTo { error, .. } => *error = e,
            Dialog::Settings { .. } | Dialog::NightbotPool { .. } => {}
        }
    }
}

pub enum DialogAction {
    Close,
    Create { title: String, description: String, privacy: Privacy, video_ids: Vec<String>, collaborative: bool },
    Edit { playlist_id: String, title: String, description: String },
    Delete { playlist_id: String },
    AddTo { playlist_id: String, video_ids: Vec<String> },
    NewPlaylistWith(Vec<String>),
    SaveSettings(Settings),
    /// `yt-dlp -U` (a resposta chega por `AppMsg::YtdlpUpdated`).
    UpdateYtdlp,
    /// Tema escolhido no seletor: aplicado na hora (Cancelar volta ao salvo).
    PreviewTheme(String),
    OpenThemesFolder,
    /// Abre a autorização do Nightbot no navegador padrão e espera o retorno no loopback.
    NightbotConnect { client_id: String, client_secret: String, redirect: String },
    /// Desiste da autorização em andamento (o listener loopback fecha na hora).
    NightbotCancel,
    /// Copia o Redirect URI para colar no app do Nightbot.
    CopyNightbotRedirect(String),
    NightbotDisconnect,
    /// Página de apps do Nightbot (criar Client ID/Secret).
    OpenNightbotApps,
    /// Tira uma música (videoId) do pool comunitário.
    NightbotPoolRemove(String),
    NightbotPoolClear,
}

pub const SETTINGS_SAVE: &str = "Salvar";
/// Interruptor do diálogo "Nova playlist" (o "Collab" do site).
pub const COLLAB_TOGGLE: &str = "Playlist colaborativa (outras pessoas podem adicionar músicas)";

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
    ui.label(egui::RichText::new(text.into()).font(theme::font(12.0)).color(theme::text_dim()));
}

fn settings_form(
    ui: &mut egui::Ui,
    draft: &mut Settings,
    used_mb: u64,
    ytdlp: &YtdlpPanel,
    nightbot: &mut NightbotPanel,
    themes: &[(String, String)],
) -> Option<DialogAction> {
    header(ui, "Configurações");
    let mut hotkey_error = None;
    let mut update = false;
    let mut extra = None;
    // Cabeçalho + rodapé + margens do modal ≈ 190 px: em janelas baixas (900×560)
    // a rolagem encolhe para o diálogo inteiro caber na tela.
    let max_h = (ui.ctx().screen_rect().height() - 190.0).clamp(200.0, 470.0);
    // `--shots`: Configurações roladas até a seção do Nightbot.
    let to_nightbot = ui.ctx().data(|d| d.get_temp::<bool>(egui::Id::new(super::app::SHOTS_SETTINGS_SCROLL))).unwrap_or(false);
    egui::ScrollArea::vertical().max_height(max_h).auto_shrink([false, true]).show(ui, |ui| {
        extra = theme_section(ui, draft, themes);
        hotkey_error = settings_body(ui, draft, used_mb);
        if to_nightbot {
            ui.scroll_to_cursor(Some(egui::Align::TOP));
        }
        if let Some(a) = nightbot_section(ui, draft, nightbot) {
            extra = Some(a);
        }
        update = ytdlp_section(ui, ytdlp);
    });
    if update {
        return Some(DialogAction::UpdateYtdlp);
    }
    if extra.is_some() {
        return extra;
    }
    if let Some(e) = &hotkey_error {
        ui.colored_label(theme::error(), e);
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
                    AudioQuality::Low if cfg!(feature = "opus") => "Economia — Opus ~70 kbps (metade dos dados)",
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
            .color(theme::text_dim()),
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
        egui::RichText::new(format!("Em uso: {:.1} GB", used_mb as f32 / 1024.0)).font(theme::font(12.0)).color(theme::text_dim()),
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
            ui.label(egui::RichText::new(what).font(theme::font(13.0)).color(theme::text_dim()));
            ui.end_row();
        }
    });
    error
}

/// Tema da interface (troca na hora; "Cancelar" volta ao salvo).
fn theme_section(ui: &mut egui::Ui, draft: &mut Settings, themes: &[(String, String)]) -> Option<DialogAction> {
    ui.label(egui::RichText::new("Aparência").font(theme::font_bold(15.0)));
    let mut action = None;
    ui.horizontal(|ui| {
        ui.label("Tema");
        let current = themes.iter().find(|(id, _)| *id == draft.theme).map_or(draft.theme.as_str(), |(_, n)| n.as_str());
        egui::ComboBox::from_id_salt("theme").selected_text(current).width(240.0).show_ui(ui, |ui| {
            for (id, name) in themes {
                if ui.selectable_label(draft.theme == *id, name).clicked() && draft.theme != *id {
                    draft.theme = id.clone();
                    action = Some(DialogAction::PreviewTheme(id.clone()));
                }
            }
        });
        if ui.button(THEMES_FOLDER).clicked() {
            action = Some(DialogAction::OpenThemesFolder);
        }
    });
    hint(ui, "Temas próprios: arquivos .json em %APPDATA%\\ytmusic-rs\\themes (veja o exemplo criado na pasta).");
    ui.add_space(10.0);
    action
}

/// Nightbot Song Request: conexão OAuth, Modo Nightbot e arquivo para overlays.
fn nightbot_section(ui: &mut egui::Ui, draft: &mut Settings, nb: &mut NightbotPanel) -> Option<DialogAction> {
    section(ui, "Nightbot Song Request");
    let mut action = None;
    match &nb.user {
        Some(user) => {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(format!("Conectado como {user}")).color(theme::offline()));
                if ui.button(NIGHTBOT_DISCONNECT).clicked() {
                    action = Some(DialogAction::NightbotDisconnect);
                }
            });
        }
        None => {
            hint(
                ui,
                "1) Em nightbot.tv/account/applications, clique em \"New App\" e cole o Redirect URI abaixo (exatamente igual). \
                 2) Abra o app, clique em \"New Secret\" e cole o Client ID e o Client Secret aqui. \
                 3) \"Conectar Nightbot\" abre a autorização no seu navegador padrão, onde você já está logado na Twitch/YouTube.",
            );
            egui::Grid::new("nightbot-app").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
                ui.label("Client ID");
                ui.add(egui::TextEdit::singleline(&mut draft.nightbot_client_id).desired_width(240.0).char_limit(128));
                ui.end_row();
                ui.label("Client Secret");
                let id = egui::Id::new("nightbot-client-secret");
                ui.add(egui::TextEdit::singleline(&mut nb.secret).id(id).password(true).desired_width(240.0).char_limit(256));
                // O histórico de desfazer do egui guarda o texto sem máscara: zera a cada frame.
                if let Some(mut st) = egui::text_edit::TextEditState::load(ui.ctx(), id) {
                    st.clear_undoer();
                    st.store(ui.ctx(), id);
                }
                ui.end_row();
                ui.label("Redirect URI");
                ui.add(egui::TextEdit::singleline(&mut draft.nightbot_redirect).desired_width(240.0).char_limit(300));
                ui.end_row();
            });
            let redirect_error = crate::nightbot::oauth::validate_redirect(&draft.nightbot_redirect).err();
            ui.horizontal(|ui| {
                if ui.add(egui::Button::new(egui::RichText::new(NIGHTBOT_COPY_REDIRECT).strong())).clicked() {
                    action = Some(DialogAction::CopyNightbotRedirect(draft.nightbot_redirect.trim().to_owned()));
                }
                if draft.nightbot_redirect.trim() != crate::models::NIGHTBOT_REDIRECT && ui.button("Usar o padrão").clicked() {
                    draft.nightbot_redirect = crate::models::NIGHTBOT_REDIRECT.into();
                }
            });
            if let Some(e) = &redirect_error {
                ui.add(egui::Label::new(egui::RichText::new(e.to_string()).font(theme::font(12.0)).color(theme::error())).wrap());
            }
            ui.horizontal(|ui| {
                if nb.busy {
                    ui.add(egui::Spinner::new().size(16.0));
                    ui.label(egui::RichText::new("Autorize no navegador que abriu…").font(theme::font(13.0)).color(theme::text_dim()));
                    if ui.button(NIGHTBOT_CANCEL).clicked() {
                        action = Some(DialogAction::NightbotCancel);
                    }
                } else {
                    let ready = !draft.nightbot_client_id.trim().is_empty() && !nb.secret.trim().is_empty() && redirect_error.is_none();
                    if ui.add_enabled(ready, egui::Button::new(NIGHTBOT_CONNECT)).clicked() {
                        action = Some(DialogAction::NightbotConnect {
                            client_id: draft.nightbot_client_id.trim().to_owned(),
                            client_secret: nb.secret.trim().to_owned(),
                            redirect: draft.nightbot_redirect.trim().to_owned(),
                        });
                    }
                    if ui.button(NIGHTBOT_CREATE_APP).clicked() {
                        action = Some(DialogAction::OpenNightbotApps);
                    }
                }
            });
        }
    }
    if let Some(e) = &nb.error {
        ui.add(egui::Label::new(egui::RichText::new(e).font(theme::font(12.0)).color(theme::error())).wrap());
    }
    ui.add_enabled_ui(nb.user.is_some(), |ui| {
        ui.checkbox(&mut draft.nightbot_mode, "Modo Nightbot: pedidos do chat tocam antes da fila");
        ui.horizontal(|ui| {
            ui.label("Consultar a fila a cada");
            ui.add(egui::Slider::new(&mut draft.nightbot_poll_secs, 5..=30).suffix(" s"));
        });
        ui.horizontal(|ui| {
            ui.label("Sem pedidos");
            let label = |f: NightbotFallback| match f {
                NightbotFallback::Radio => "continuar a fila/rádio do YouTube Music",
                NightbotFallback::Playlist => "tocar a playlist reserva do Nightbot",
            };
            egui::ComboBox::from_id_salt("nightbot-fallback").selected_text(label(draft.nightbot_fallback)).show_ui(ui, |ui| {
                for f in [NightbotFallback::Radio, NightbotFallback::Playlist] {
                    ui.selectable_value(&mut draft.nightbot_fallback, f, label(f));
                }
            });
        });
        ui.checkbox(&mut draft.nightbot_pool, POOL_TOGGLE);
        hint(ui, format!("{} (pedidos que tocaram até o fim; pulados não entram)", pool_count_label(nb.pool)));
        if nb.pool > 0 {
            let (text, fill, color) = if nb.confirm_clear {
                (format!("Apagar {} do pool", nb.pool), theme::danger(), theme::on_dark())
            } else {
                (POOL_CLEAR.to_owned(), theme::surface(), theme::text())
            };
            let btn = egui::Button::new(egui::RichText::new(text).font(theme::font(13.0)).color(color)).fill(fill);
            if ui.add(btn).clicked() {
                if nb.confirm_clear {
                    nb.confirm_clear = false;
                    action = Some(DialogAction::NightbotPoolClear);
                } else {
                    nb.confirm_clear = true;
                }
            }
        }
    });
    ui.checkbox(&mut draft.now_playing_file, "Gravar a faixa atual em now_playing.txt (overlays do OBS)");
    hint(ui, "%APPDATA%\\ytmusic-rs\\now_playing.txt: \"Música - Artista (Pedido por @usuario)\". Feche o player do Nightbot no navegador para não tocar em dobro.");
    action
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
                    ui.label(egui::RichText::new("Atualizando o yt-dlp…").font(theme::font(13.0)).color(theme::text_dim()));
                } else if ui.button(UPDATE_YTDLP).on_hover_text("O YouTube muda o player com frequência: atualize se as músicas pararem de tocar.").clicked() {
                    clicked = true;
                }
            });
            if let Some((ok, msg)) = &st.result {
                let color = if *ok { theme::offline() } else { theme::error() };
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
        ui.colored_label(theme::error(), e);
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
        let fill = if danger { theme::danger() } else { theme::text() };
        let color = if danger { theme::on_dark() } else { theme::on_light() };
        let btn = egui::Button::new(egui::RichText::new(confirm).color(color)).fill(fill).min_size(vec2(110.0, 32.0));
        if ui.add(btn).clicked() {
            ok = true;
        }
    });
    (ok, cancel)
}

/// Lista do pool comunitário: remover músicas uma a uma ou limpar tudo (com confirmação).
fn pool_dialog(ui: &mut egui::Ui, entries: &[PoolEntry], confirm_clear: &mut bool) -> Option<DialogAction> {
    header(ui, POOL_TITLE);
    hint(ui, "Pedidos do chat que tocaram até o fim. Com a fila do Nightbot vazia, o app sorteia daqui sem repetir até passar por todas.");
    ui.add_space(6.0);
    ui.label(egui::RichText::new(pool_count_label(entries.len())).font(theme::font(13.0)));
    ui.add_space(4.0);
    let mut action = None;
    if entries.is_empty() {
        ui.label(egui::RichText::new("Os pedidos entram aqui depois de tocarem inteiros.").color(theme::text_dim()));
    }
    let row_h = 44.0;
    egui::ScrollArea::vertical().max_height(320.0).auto_shrink([false, true]).show_rows(ui, row_h, entries.len(), |ui, range| {
        for e in &entries[range] {
            ui.allocate_ui_with_layout(vec2(ui.available_width(), row_h), egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let remove = ui.add(egui::Button::new(egui::RichText::new("✖").font(theme::font(13.0))).frame(false)).on_hover_text("Tirar do pool");
                remove.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, format!("Tirar {} do pool", e.title)));
                if remove.clicked() {
                    action = Some(DialogAction::NightbotPoolRemove(e.video_id.clone()));
                }
                if let Some(d) = e.duration {
                    ui.label(egui::RichText::new(fmt_duration(d)).font(theme::font(12.0)).color(theme::text_dim()));
                }
                ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                    ui.add(egui::Label::new(egui::RichText::new(&e.title).font(theme::font(14.0))).truncate());
                    let by = e.requested_by.as_deref().map(|u| format!("@{u}  •  {}", e.artist)).unwrap_or_else(|| e.artist.clone());
                    ui.add(egui::Label::new(egui::RichText::new(by).font(theme::font(12.0)).color(theme::text_dim())).truncate());
                });
            });
        }
    });
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        if ui.add(egui::Button::new("Fechar").min_size(vec2(90.0, 32.0))).clicked() {
            action = Some(DialogAction::Close);
        }
        if !entries.is_empty() {
            let (text, fill, color) = if *confirm_clear {
                (format!("Apagar {} do pool", entries.len()), theme::danger(), theme::on_dark())
            } else {
                (POOL_CLEAR.to_owned(), theme::surface(), theme::text())
            };
            if ui.add(egui::Button::new(egui::RichText::new(text).color(color)).fill(fill).min_size(vec2(110.0, 32.0))).clicked() {
                if *confirm_clear {
                    *confirm_clear = false;
                    action = Some(DialogAction::NightbotPoolClear);
                } else {
                    *confirm_clear = true;
                }
            }
        }
    });
    action
}

/// Desenha o diálogo aberto. `playlists` = (id, título) da biblioteca do usuário
/// (`loading` = ainda sincronizando com a conta).
pub fn show(ctx: &egui::Context, dialog: &mut Dialog, playlists: &[(String, String)], loading: bool) -> Option<DialogAction> {
    let mut action = None;
    let modal = egui::Modal::new(egui::Id::new("playlist-dialog")).show(ctx, |ui| {
        ui.set_width(420.0);
        match dialog {
            Dialog::Create { title, description, privacy, video_ids, collaborative, busy, error } => {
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
                ui.checkbox(collaborative, COLLAB_TOGGLE);
                if *collaborative {
                    hint(ui, "Convide pessoas pelo link em \"Gerenciar colaboração\" na página da playlist.");
                }
                if !video_ids.is_empty() {
                    ui.label(egui::RichText::new(format!("{} música(s) serão adicionadas", video_ids.len())).color(theme::text_dim()));
                }
                let (ok, cancel) = footer(ui, *busy, error, "Criar", false);
                if ok {
                    action = Some(DialogAction::Create {
                        title: title.clone(),
                        description: description.clone(),
                        privacy: *privacy,
                        video_ids: video_ids.clone(),
                        collaborative: *collaborative,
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
                ui.label(egui::RichText::new(label.as_str()).color(theme::text_dim()));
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
                    ui.label(egui::RichText::new(msg).color(theme::text_dim()));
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
            Dialog::Settings { draft, used_mb, ytdlp, nightbot, themes } => {
                action = settings_form(ui, draft, *used_mb, ytdlp, nightbot, themes)
            }
            Dialog::NightbotPool { entries, confirm_clear } => action = pool_dialog(ui, entries, confirm_clear),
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
