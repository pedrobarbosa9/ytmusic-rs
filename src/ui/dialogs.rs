//! Diálogos modais: mutações de playlist e Configurações.
//! `DialogAction::*` (resultado) é distinto de `Dialog::*` (estado do formulário).

use eframe::egui::{self, vec2};

use super::theme;
use super::widgets;
use crate::audio::eq::{EqPreset, BANDS, MAX_TENTHS};
use crate::models::{
    fmt_duration, AudioQuality, CloseAction, NightbotFallback, OfflineFormat, PoolEntry, Privacy, Settings, MAX_CROSSFADE_SECS,
    MAX_RECONNECT_SECS, MAX_REQUEST_MINUTES,
};

// Um diálogo aberto por vez (`Option<Dialog>` no app): o tamanho do maior não pesa.
#[allow(clippy::large_enum_variant)]
pub enum Dialog {
    Create { title: String, description: String, privacy: Privacy, video_ids: Vec<String>, collaborative: bool, busy: bool, error: Option<String> },
    Edit { playlist_id: String, title: String, description: String, busy: bool, error: Option<String> },
    Delete { playlist_id: String, title: String, busy: bool, error: Option<String> },
    /// `label` = o que será adicionado; `filter` = busca rápida nas playlists.
    AddTo { label: String, video_ids: Vec<String>, filter: String, busy: bool, error: Option<String> },
    /// Preferências de reprodução e modo offline (`storage` = espaço ocupado).
    /// `themes` = (id, nome) dos temas disponíveis (presets + pasta do usuário).
    Settings {
        draft: Settings,
        storage: StoragePanel,
        ytdlp: YtdlpPanel,
        nightbot: NightbotPanel,
        themes: Vec<(String, String)>,
        system: SystemPanel,
        about: AboutPanel,
    },
    /// Pool comunitário do Nightbot (pedidos que tocaram até o fim).
    NightbotPool { entries: Vec<PoolEntry>, confirm_clear: bool },
    /// 1º clique no X: bandeja ou sair (com "Lembrar minha escolha").
    Close { remember: bool },
    /// Músicas que já estão na playlist de destino: adicionar mesmo assim?
    Duplicates { playlist_id: String, playlist: String, video_ids: Vec<String>, dups: Vec<String>, busy: bool, error: Option<String> },
}

/// Partes das Configurações que vêm do sistema (não do banco).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SystemPanel {
    /// Dispositivos de saída do Windows (nomes do WASAPI).
    pub devices: Vec<String>,
    /// Valor `ytmusic-rs` em HKCU\...\Run aponta para este exe.
    pub autostart: bool,
}

/// Armazenamento (modo offline): músicas baixadas × cache de capas.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StoragePanel {
    pub offline_bytes: u64,
    pub offline_tracks: usize,
    pub covers_bytes: u64,
    /// Faixas baixadas fora de playlists/álbuns fixados.
    pub unpinned: usize,
    /// "Remover faixas não-fixadas" clicado uma vez: o botão vira a confirmação.
    pub confirm_remove: bool,
}

/// Estado do "Verificar atualizações do app".
#[derive(Debug, Clone, Default, PartialEq)]
pub enum UpdateState {
    #[default]
    Idle,
    Checking,
    UpToDate,
    /// Versão nova ("1.3.1").
    Available(String),
    Failed(String),
}

/// Seção "Sistema e diagnóstico": versões exatas em uso e atualização do app.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AboutPanel {
    /// `deno 2.x` / `node v22` (`None` = consultando ou ausente, ver `js_checked`).
    pub js_runtime: Option<String>,
    pub js_checked: bool,
    /// "Empacotado (bin\\deno.exe)" / "Sistema (PATH)".
    pub js_origin: Option<String>,
    pub libopus: Option<String>,
    pub update: UpdateState,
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
    /// "Empacotado (bin\\yt-dlp.exe)" / "Sistema (PATH)".
    pub origin: Option<String>,
    /// `None` = ainda consultando.
    pub version: Option<String>,
    pub updating: bool,
    /// Resultado da última atualização: (sucesso, mensagem).
    pub result: Option<(bool, String)>,
}

pub const UPDATE_YTDLP: &str = "Atualizar yt-dlp";
pub const ACCENT_THEME: &str = "Cor do tema";
pub const DUPLICATE_THEME: &str = "Duplicar tema atual como JSON";
pub const CLEAR_COVERS: &str = "Limpar cache de capas";
pub const REMOVE_UNPINNED: &str = "Remover faixas não-fixadas";
pub const OPEN_LOGS: &str = "Abrir pasta de logs";
pub const COPY_DIAG: &str = "Copiar resumo de diagnóstico";
pub const CHECK_UPDATE: &str = "Verificar atualizações do app";
pub const UPDATE_TOGGLE: &str = "Verificar novas versões automaticamente (1× por dia)";
pub const OPEN_RELEASES: &str = "Abrir página da versão";

impl Dialog {
    pub fn set_busy(&mut self, b: bool) {
        match self {
            Dialog::Create { busy, .. }
            | Dialog::Edit { busy, .. }
            | Dialog::Delete { busy, .. }
            | Dialog::AddTo { busy, .. }
            | Dialog::Duplicates { busy, .. } => *busy = b,
            Dialog::Settings { .. } | Dialog::NightbotPool { .. } | Dialog::Close { .. } => {}
        }
    }

    pub fn set_error(&mut self, e: Option<String>) {
        self.set_busy(false);
        match self {
            Dialog::Create { error, .. }
            | Dialog::Edit { error, .. }
            | Dialog::Delete { error, .. }
            | Dialog::AddTo { error, .. }
            | Dialog::Duplicates { error, .. } => *error = e,
            Dialog::Settings { .. } | Dialog::NightbotPool { .. } | Dialog::Close { .. } => {}
        }
    }
}

pub enum DialogAction {
    Close,
    Create { title: String, description: String, privacy: Privacy, video_ids: Vec<String>, collaborative: bool },
    Edit { playlist_id: String, title: String, description: String },
    Delete { playlist_id: String },
    AddTo { playlist_id: String, video_ids: Vec<String> },
    /// Depois do aviso de duplicata: `skip_dups` = só as que ainda não estão lá.
    AddToConfirmed { playlist_id: String, video_ids: Vec<String> },
    NewPlaylistWith(Vec<String>),
    SaveSettings(Box<Settings>),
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
    /// Equalizador mexido nas Configurações: aplicado na hora (Cancelar desfaz).
    PreviewEq(crate::audio::eq::EqSettings),
    /// Dispositivo de saída escolhido: troca na hora (Cancelar desfaz).
    PreviewDevice(String),
    /// "Iniciar com o Windows" (gravado no Registro na hora).
    SetAutostart(bool),
    CreateStartMenuShortcut,
    /// Diálogo do X: `tray` = esconder na bandeja (senão sair); `remember` = salvar.
    CloseChoice { tray: bool, remember: bool },
    /// Cor de destaque mexida: aplicada na hora sobre o tema (Cancelar desfaz).
    PreviewAccent,
    /// Grava o tema atual (com o destaque) como JSON na pasta de temas.
    DuplicateTheme,
    ClearCoverCache,
    /// Apaga as faixas baixadas que não pertencem a playlists/álbuns fixados.
    RemoveUnpinnedOffline,
    OpenLogsFolder,
    /// Copia o resumo sanitizado (versões, preferências, avisos do log).
    CopyDiagnostics,
    /// Consulta a última release no GitHub agora.
    CheckAppUpdate,
    /// Página de releases (URL fixa).
    OpenReleasesPage,
}

pub const SETTINGS_SAVE: &str = "Salvar";
/// Interruptor do diálogo "Nova playlist" (o "Collab" do site).
pub const COLLAB_TOGGLE: &str = "Playlist colaborativa (outras pessoas podem adicionar músicas)";

pub const ADD_FILTER_HINT: &str = "Buscar playlists";
pub const NEW_PLAYLIST: &str = "➕  Nova playlist";

/// Atalhos dentro do app (mostrados nas Configurações).
pub const APP_SHORTCUTS: [(&str, &str); 15] = [
    ("Espaço", "Reproduzir/pausar"),
    ("← / →", "Voltar/avançar 5 s"),
    ("↑ / ↓", "Volume +5% / −5%"),
    ("Shift+N / Shift+P", "Próxima/anterior"),
    ("S", "Aleatório"),
    ("R", "Repetir (fila, faixa, desligado)"),
    ("Q", "Abrir a fila (A seguir)"),
    ("G", "Ir até a faixa atual na fila"),
    ("Ctrl+F", "Buscar"),
    ("Ctrl+Shift+F", "Filtrar a lista aberta"),
    ("L", "Curtir/descurtir"),
    ("M", "Silenciar"),
    ("Alt+← / Alt+→", "Navegar"),
    ("Ctrl+M", "Mini-player"),
    ("Esc", "Fechar menus/diálogos"),
];

pub const CLOSE_TITLE: &str = "Fechar o YT Music?";
pub const CLOSE_TRAY: &str = "Minimizar para a bandeja";
pub const CLOSE_EXIT: &str = "Sair do aplicativo";
pub const CLOSE_REMEMBER: &str = "Lembrar minha escolha";
pub const DUP_ADD_ANYWAY: &str = "Adicionar mesmo assim";
pub const DUP_SKIP: &str = "Só as que faltam";
pub const AUTOSTART: &str = "Iniciar com o Windows (minimizado na bandeja)";
pub const START_MENU_SHORTCUT: &str = "Criar atalho no Menu Iniciar";
pub const DEFAULT_DEVICE: &str = "Padrão do sistema";
pub const EQ_ENABLE: &str = "Equalizador";

/// "Esta música já está na playlist…" (1) ou "N das M músicas já estão…".
pub fn duplicates_message(dups: usize, total: usize, playlist: &str) -> String {
    if total <= 1 {
        format!("Esta música já está na playlist \"{playlist}\". Adicionar mesmo assim?")
    } else {
        format!("{dups} das {total} músicas já estão na playlist \"{playlist}\". Adicionar mesmo assim?")
    }
}

/// Rótulo curto da banda ("31", "1k", "16k").
pub fn band_label(hz: u32) -> String {
    if hz >= 1000 {
        format!("{}k", hz / 1000)
    } else {
        hz.to_string()
    }
}

/// Playlists cujo título contém o filtro (sem diferenciar maiúsculas).
pub fn filter_playlists<'a>(playlists: &'a [(String, String)], filter: &str) -> Vec<&'a (String, String)> {
    let f = filter.trim().to_lowercase();
    playlists.iter().filter(|(_, name)| f.is_empty() || name.to_lowercase().contains(&f)).collect()
}

/// Linha "rótulo + controles": os controles sem nome acessível (combos, sliders,
/// campos) passam a ser rotulados pelo texto da linha (leitores de tela; o
/// kittest 0.37 recusa entradas sem nome).
fn labeled_row<R>(ui: &mut egui::Ui, label: &str, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    ui.horizontal(|ui| {
        let id = ui.label(label).id;
        ui.label_inputs_by(id, add)
    })
    .inner
}

fn section(ui: &mut egui::Ui, title: &str) {
    ui.add_space(10.0);
    ui.label(egui::RichText::new(title).font(theme::font_bold(15.0)));
}

fn hint(ui: &mut egui::Ui, text: impl Into<String>) {
    ui.label(egui::RichText::new(text.into()).font(theme::font(12.0)).color(theme::text_dim()));
}

#[allow(clippy::too_many_arguments)]
fn settings_form(
    ui: &mut egui::Ui,
    draft: &mut Settings,
    storage: &mut StoragePanel,
    ytdlp: &YtdlpPanel,
    nightbot: &mut NightbotPanel,
    themes: &[(String, String)],
    system: &mut SystemPanel,
    about: &AboutPanel,
) -> Option<DialogAction> {
    header(ui, "Configurações");
    let mut hotkey_error = None;
    let mut update = false;
    let mut extra = None;
    // Cabeçalho + rodapé + margens do modal ≈ 190 px: em janelas baixas (900×560)
    // a rolagem encolhe para o diálogo inteiro caber na tela.
    let max_h = (ui.ctx().content_rect().height() - 190.0).clamp(200.0, 470.0);
    // `--shots`: Configurações roladas até a seção do Nightbot.
    let to_nightbot = ui.ctx().data(|d| d.get_temp::<bool>(egui::Id::unique(super::app::SHOTS_SETTINGS_SCROLL))).unwrap_or(false);
    let to_system = ui.ctx().data(|d| d.get_temp::<bool>(egui::Id::unique(super::app::SHOTS_SETTINGS_SYSTEM))).unwrap_or(false);
    egui::ScrollArea::vertical().max_height(max_h).auto_shrink([false, true]).show(ui, |ui| {
        extra = theme_section(ui, draft, themes);
        let (err, a) = settings_body(ui, draft, storage, system);
        hotkey_error = err;
        if a.is_some() {
            extra = a;
        }
        if to_nightbot {
            ui.scroll_to_cursor(Some(egui::Align::TOP));
        }
        if let Some(a) = nightbot_section(ui, draft, nightbot) {
            extra = Some(a);
        }
        update = ytdlp_section(ui, ytdlp);
        if to_system {
            ui.scroll_to_cursor(Some(egui::Align::TOP));
        }
        if let Some(a) = system_section(ui, draft, ytdlp, about) {
            extra = Some(a);
        }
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
        Some(DialogAction::SaveSettings(Box::new(draft.clone())))
    } else if cancel {
        Some(DialogAction::Close)
    } else {
        None
    }
}

/// Saída, equalizador e crossfade. Devolve a prévia a aplicar (EQ/dispositivo).
fn audio_section(ui: &mut egui::Ui, draft: &mut Settings, system: &SystemPanel) -> Option<DialogAction> {
    let mut action = None;
    labeled_row(ui, "Saída de áudio", |ui| {
        let shown = if draft.audio_device.is_empty() { DEFAULT_DEVICE } else { draft.audio_device.as_str() };
        egui::ComboBox::from_id_salt("audio-device").selected_text(shown).width(260.0).truncate().show_ui(ui, |ui| {
            if ui.selectable_label(draft.audio_device.is_empty(), DEFAULT_DEVICE).clicked() && !draft.audio_device.is_empty() {
                draft.audio_device.clear();
                action = Some(DialogAction::PreviewDevice(String::new()));
            }
            for d in &system.devices {
                if ui.selectable_label(draft.audio_device == *d, d).clicked() && draft.audio_device != *d {
                    draft.audio_device = d.clone();
                    action = Some(DialogAction::PreviewDevice(d.clone()));
                }
            }
        });
    });
    if !draft.audio_device.is_empty() && !system.devices.contains(&draft.audio_device) {
        hint(ui, "Dispositivo desconectado: o padrão do sistema toca até ele voltar.");
    }

    let before = draft.eq;
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.checkbox(&mut draft.eq.enabled, EQ_ENABLE);
        ui.add_enabled_ui(draft.eq.enabled, |ui| ui.name_inputs("Preset do equalizador", |ui| {
            egui::ComboBox::from_id_salt("eq-preset").selected_text(draft.eq_preset.label()).show_ui(ui, |ui| {
                for p in EqPreset::ALL {
                    if ui.selectable_label(draft.eq_preset == p, p.label()).clicked() {
                        draft.eq_preset = p;
                        if let Some((pre, bands)) = p.values() {
                            draft.eq.preamp = pre;
                            draft.eq.bands = bands;
                        }
                    }
                }
            });
        }));
    });
    ui.add_enabled_ui(draft.eq.enabled, |ui| {
        let max = MAX_TENTHS as f32 / 10.0;
        labeled_row(ui, "Pré-amp", |ui| {
            let mut db = draft.eq.preamp as f32 / 10.0;
            if ui.add(egui::Slider::new(&mut db, -max..=max).step_by(0.5).suffix(" dB")).changed() {
                draft.eq.preamp = (db * 10.0).round() as i16;
            }
        });
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            ui.spacing_mut().slider_width = 96.0;
            for (i, hz) in BANDS.iter().enumerate() {
                ui.vertical(|ui| {
                    ui.set_width(34.0);
                    let mut db = draft.eq.bands[i] as f32 / 10.0;
                    let s = egui::Slider::new(&mut db, -max..=max).vertical().step_by(0.5).show_value(false);
                    let r = ui.add(s).on_hover_text(format!("{} Hz: {db:+.1} dB", hz));
                    r.widget_info(|| egui::WidgetInfo::slider(true, db as f64, format!("{} Hz", hz)));
                    if r.changed() {
                        draft.eq.bands[i] = (db * 10.0).round() as i16;
                    }
                    ui.label(egui::RichText::new(band_label(*hz)).font(theme::font(12.0)).color(theme::text_dim()));
                });
            }
        });
    });
    if draft.eq != before {
        if draft.eq.preamp != before.preamp || draft.eq.bands != before.bands {
            draft.eq_preset = EqPreset::matching(draft.eq.preamp, &draft.eq.bands);
        }
        action = Some(DialogAction::PreviewEq(draft.eq));
    }

    ui.add_space(6.0);
    labeled_row(ui, "Crossfade", |ui| {
        ui.add(egui::Slider::new(&mut draft.crossfade_secs, 0..=MAX_CROSSFADE_SECS).suffix(" s"));
    });
    hint(ui, "Só no aleatório e no rádio/mix: álbuns e playlists em ordem continuam sem lacuna (gapless). 0 = desligado.");
    action
}

/// Corpo das Configurações. Retorna o erro dos atalhos globais, se houver, e uma
/// ação imediata (prévia de EQ/dispositivo, autostart, atalho no Menu Iniciar).
fn settings_body(
    ui: &mut egui::Ui,
    draft: &mut Settings,
    storage: &mut StoragePanel,
    system: &mut SystemPanel,
) -> (Option<String>, Option<DialogAction>) {
    let mut action = None;
    ui.label(egui::RichText::new("Reprodução").font(theme::font_bold(15.0)));
    labeled_row(ui, "Qualidade do áudio", |ui| {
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
    labeled_row(ui, "Reconexão em quedas de rede", |ui| {
        ui.add(egui::Slider::new(&mut draft.reconnect_secs, 0..=MAX_RECONNECT_SECS).suffix(" s"));
    });
    hint(ui, "Troca de Wi-Fi ou micro-queda: a música espera a conexão voltar por até esse tempo e retoma do ponto exato do download. 0 = só as 4 tentativas rápidas.");
    ui.checkbox(&mut draft.report_history, "Registrar o que eu ouço no histórico da minha conta");
    ui.label(
        egui::RichText::new("Envia stats/playback e stats/watchtime, como o site; alimenta o histórico e as recomendações.")
            .font(theme::font(12.0))
            .color(theme::text_dim()),
    );
    section(ui, "Áudio");
    if ui.ctx().data(|d| d.get_temp::<bool>(egui::Id::unique(super::app::SHOTS_SETTINGS_AUDIO))).unwrap_or(false) {
        ui.scroll_to_cursor(Some(egui::Align::TOP));
    }
    if let Some(a) = audio_section(ui, draft, system) {
        action = Some(a);
    }
    ui.add_space(10.0);
    ui.label(egui::RichText::new("Modo offline").font(theme::font_bold(15.0)));
    labeled_row(ui, "Espaço máximo", |ui| {
        let mut gb = draft.offline_limit_mb as f32 / 1024.0;
        if ui.add(egui::Slider::new(&mut gb, 0.5..=64.0).logarithmic(true).suffix(" GB").max_decimals(1)).changed() {
            draft.offline_limit_mb = (gb * 1024.0).round() as u64;
        }
    });
    if cfg!(feature = "opus") {
        labeled_row(ui, "Formato dos novos downloads", |ui| {
            egui::ComboBox::from_id_salt("offline-format").selected_text(draft.offline_format.label()).width(280.0).show_ui(ui, |ui| {
                for f in OfflineFormat::ALL {
                    ui.selectable_value(&mut draft.offline_format, f, f.label());
                }
            });
        });
        hint(ui, "Opus: Alta = 251 (~160 kbps), Média = 250 (~70 kbps), Economia = 249 (~50 kbps). Os dois formatos tocam no app; os já baixados continuam como estão.");
    }
    if let Some(a) = storage_section(ui, draft, storage) {
        action = Some(a);
    }

    section(ui, "Janela e bandeja do sistema");
    labeled_row(ui, "Ao fechar (X)", |ui| {
        egui::ComboBox::from_id_salt("close-action").selected_text(draft.close_action.label()).show_ui(ui, |ui| {
            for c in CloseAction::ALL {
                ui.selectable_value(&mut draft.close_action, c, c.label());
            }
        });
    });
    ui.checkbox(&mut draft.tray_on_minimize, "Minimizar esconde na bandeja");
    hint(ui, "Oculto na bandeja, a interface não desenha nada (0% de GPU). \"Sair\" fica no menu do ícone.");
    let mut autostart = system.autostart;
    if ui.checkbox(&mut autostart, AUTOSTART).changed() {
        system.autostart = autostart;
        action = Some(DialogAction::SetAutostart(autostart));
    }
    if ui.button(START_MENU_SHORTCUT).clicked() {
        action = Some(DialogAction::CreateStartMenuShortcut);
    }
    ui.checkbox(&mut draft.mini_dim, "Mini-player: opacidade reduzida quando sem foco");

    section(ui, "Atalhos globais");
    ui.checkbox(&mut draft.global_hotkeys, "Ativar atalhos globais (funcionam com o app em segundo plano)");
    let mut error = None;
    ui.add_enabled_ui(draft.global_hotkeys, |ui| {
        egui::Grid::new("hotkeys").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
            for (label, value) in draft.hotkeys.entries_mut() {
                let l = ui.label(label).id;
                ui.add(egui::TextEdit::singleline(value).desired_width(200.0).char_limit(48)).labelled_by(l);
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
        labeled_row(ui, "Application ID (opcional)", |ui| {
            ui.add(
                egui::TextEdit::singleline(&mut draft.discord_app_id)
                    .hint_text("padrão do ytmusic-rs")
                    .desired_width(200.0)
                    .char_limit(20),
            );
        });
        let builtin = crate::os::discord::DEFAULT_APP_ID.is_some();
        hint(
            ui,
            if builtin {
                "Vazio = aplicativo do ytmusic-rs. Para outro nome/ícone, crie um app em discord.com/developers e cole o ID. Envia ao Discord local: música, artista, capa e tempo."
            } else {
                "Crie um aplicativo em discord.com/developers e cole o ID. Envia ao Discord local: música, artista, capa e tempo."
            },
        );
        let id = draft.discord_app_id.trim();
        if draft.discord_rpc && !(crate::os::discord::valid_app_id(id) || (id.is_empty() && builtin)) {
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
    (error, action)
}

/// Tema da interface (troca na hora; "Cancelar" volta ao salvo).
fn theme_section(ui: &mut egui::Ui, draft: &mut Settings, themes: &[(String, String)]) -> Option<DialogAction> {
    ui.label(egui::RichText::new("Aparência").font(theme::font_bold(15.0)));
    let mut action = None;
    labeled_row(ui, "Tema", |ui| {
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
    if let Some(a) = accent_picker(ui, draft) {
        action = Some(a);
    }
    ui.horizontal(|ui| {
        if ui.button(DUPLICATE_THEME).on_hover_text("Cria um .json editável com todas as cores do tema atual (e o destaque escolhido) na pasta de temas").clicked() {
            action = Some(DialogAction::DuplicateTheme);
        }
    });
    hint(ui, "Temas próprios: arquivos .json em %APPDATA%\\ytmusic-rs\\themes (veja o exemplo criado na pasta).");
    ui.add_space(10.0);
    action
}

/// Paleta rápida + seletor de cor + "Cor do tema" (destaque sobre qualquer tema).
fn accent_picker(ui: &mut egui::Ui, draft: &mut Settings) -> Option<DialogAction> {
    let mut action = None;
    ui.horizontal_wrapped(|ui| {
        ui.label("Cor de destaque");
        ui.add_space(4.0);
        let current = theme::parse_hex(&draft.accent);
        for (name, hex) in theme::ACCENT_SWATCHES {
            let Some(c) = theme::parse_hex(hex) else { continue };
            let (rect, resp) = ui.allocate_exact_size(vec2(22.0, 22.0), egui::Sense::click());
            let selected = draft.accent == hex;
            ui.painter().circle_filled(rect.center(), 10.0, c);
            if selected || resp.hovered() {
                ui.painter().circle_stroke(rect.center(), 11.5, egui::Stroke::new(2.0_f32, theme::text()));
            }
            let label = format!("Destaque {name}");
            resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, selected, &label));
            if resp.on_hover_text(name).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() && !selected {
                draft.accent = hex.to_owned();
                action = Some(DialogAction::PreviewAccent);
            }
        }
        ui.add_space(6.0);
        let mut color = current.unwrap_or_else(theme::accent);
        let r = egui::color_picker::color_edit_button_srgba(ui, &mut color, egui::color_picker::Alpha::Opaque);
        r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ColorWell, true, "Escolher outra cor de destaque"));
        if r.changed() {
            draft.accent = theme::to_hex_rgb(color);
            action = Some(DialogAction::PreviewAccent);
        }
        if ui.add_enabled(!draft.accent.is_empty(), egui::Button::new(ACCENT_THEME)).clicked() {
            draft.accent.clear();
            action = Some(DialogAction::PreviewAccent);
        }
    });
    action
}

/// Barra de armazenamento (músicas offline × capas) e limpezas separadas.
fn storage_section(ui: &mut egui::Ui, draft: &Settings, st: &mut StoragePanel) -> Option<DialogAction> {
    let mut action = None;
    let gb = |b: u64| b as f64 / 1_073_741_824.0;
    let mb = |b: u64| b as f64 / 1_048_576.0;
    let limit = (draft.offline_limit_mb * 1024 * 1024).max(1);
    let scale = (limit + crate::cache::store::COVERS_MAX_BYTES) as f32;
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width().min(380.0), 10.0), egui::Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, 5, theme::progress_track());
    let music_w = rect.width() * (st.offline_bytes as f32 / scale).min(1.0);
    let covers_w = rect.width() * (st.covers_bytes as f32 / scale).min(1.0);
    let music = egui::Rect::from_min_size(rect.min, vec2(music_w, rect.height()));
    let covers = egui::Rect::from_min_size(egui::pos2(rect.left() + music_w, rect.top()), vec2(covers_w.min(rect.width() - music_w), rect.height()));
    p.rect_filled(music, 5, theme::accent());
    p.rect_filled(covers, 0, theme::text_dim());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ProgressIndicator, true, "Armazenamento usado"));
    let legend = |ui: &mut egui::Ui, color: egui::Color32, text: String| {
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(vec2(10.0, 10.0), egui::Sense::hover());
            ui.painter().rect_filled(r, 2, color);
            ui.label(egui::RichText::new(text).font(theme::font(12.0)).color(theme::text_dim()));
        });
    };
    legend(
        ui,
        theme::accent(),
        format!(
            "Músicas offline: {:.2} GB de {:.1} GB ({} faixas, {} não-fixadas)",
            gb(st.offline_bytes),
            gb(limit),
            st.offline_tracks,
            st.unpinned
        ),
    );
    legend(ui, theme::text_dim(), format!("Cache de capas: {:.0} MB (teto de {:.0} MB, limpa sozinho)", mb(st.covers_bytes), mb(crate::cache::store::COVERS_MAX_BYTES)));
    ui.horizontal(|ui| {
        if ui.add_enabled(st.covers_bytes > 0, egui::Button::new(CLEAR_COVERS)).on_hover_text("As capas voltam da internet quando aparecerem de novo").clicked() {
            action = Some(DialogAction::ClearCoverCache);
        }
        let (text, fill, color) = if st.confirm_remove {
            (format!("Apagar {} faixas avulsas", st.unpinned), theme::danger(), theme::on_dark())
        } else {
            (REMOVE_UNPINNED.to_owned(), theme::surface(), theme::text())
        };
        let btn = egui::Button::new(egui::RichText::new(text).color(color)).fill(fill);
        if ui
            .add_enabled(st.unpinned > 0, btn)
            .on_hover_text("Apaga as músicas baixadas uma a uma (as de playlists e álbuns fixados ficam)")
            .clicked()
        {
            if st.confirm_remove {
                st.confirm_remove = false;
                action = Some(DialogAction::RemoveUnpinnedOffline);
            } else {
                st.confirm_remove = true;
            }
        }
    });
    action
}

/// Versões exatas em uso, logs, resumo de diagnóstico e atualização do app.
fn system_section(ui: &mut egui::Ui, draft: &mut Settings, ytdlp: &YtdlpPanel, about: &AboutPanel) -> Option<DialogAction> {
    section(ui, "Sistema e diagnóstico");
    let mut action = None;
    egui::Grid::new("versions").num_columns(2).spacing([12.0, 4.0]).show(ui, |ui| {
        let mut row = |k: &str, v: &str| {
            ui.label(egui::RichText::new(k).font(theme::font(13.0)).color(theme::text_dim()));
            ui.label(egui::RichText::new(v).font(theme::font(13.0)));
            ui.end_row();
        };
        row("ytmusic-rs", crate::api::github::CURRENT);
        let yt = match (&ytdlp.path, &ytdlp.version) {
            (None, _) => "não encontrado",
            (Some(_), None) => "consultando…",
            (Some(_), Some(v)) => v.as_str(),
        };
        row("yt-dlp", yt);
        if let Some(o) = &ytdlp.origin {
            row("Origem do yt-dlp", o);
        }
        let js = match (&about.js_runtime, about.js_checked) {
            (Some(v), _) => v.as_str(),
            (None, false) => "consultando…",
            (None, true) => "nenhum (deno/node ausente)",
        };
        row("Runtime JS", js);
        if let Some(o) = &about.js_origin {
            row("Origem do runtime JS", o);
        }
        row("libopus", about.libopus.as_deref().unwrap_or("não incluído neste build"));
    });
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        if ui.button(OPEN_LOGS).clicked() {
            action = Some(DialogAction::OpenLogsFolder);
        }
        if ui.button(COPY_DIAG).on_hover_text("Versões, preferências técnicas e avisos do log, sem conta, cookies, tokens, IPs nem caminhos pessoais").clicked() {
            action = Some(DialogAction::CopyDiagnostics);
        }
    });
    ui.add_space(6.0);
    ui.horizontal_wrapped(|ui| {
        match &about.update {
            UpdateState::Checking => {
                ui.add(egui::Spinner::new().size(16.0));
                ui.label(egui::RichText::new("Consultando o GitHub…").font(theme::font(13.0)).color(theme::text_dim()));
            }
            _ => {
                if ui.button(CHECK_UPDATE).clicked() {
                    action = Some(DialogAction::CheckAppUpdate);
                }
            }
        }
        match &about.update {
            UpdateState::UpToDate => {
                ui.label(egui::RichText::new("Você está na versão mais recente").font(theme::font(13.0)).color(theme::offline()));
            }
            UpdateState::Available(v) => {
                ui.label(egui::RichText::new(format!("Versão {v} disponível")).font(theme::font_bold(13.0)).color(theme::accent()));
                if ui.button(OPEN_RELEASES).clicked() {
                    action = Some(DialogAction::OpenReleasesPage);
                }
            }
            UpdateState::Failed(e) => {
                ui.add(egui::Label::new(egui::RichText::new(e).font(theme::font(12.0)).color(theme::error())).wrap());
            }
            UpdateState::Idle | UpdateState::Checking => {}
        }
    });
    ui.checkbox(&mut draft.update_check, UPDATE_TOGGLE);
    hint(ui, "Só consulta api.github.com/repos/pedrobarbosa9/ytmusic-rs/releases/latest (sem dados da conta) e mostra um aviso discreto; nada é baixado sozinho.");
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
                let l = ui.label("Client ID").id;
                ui.add(egui::TextEdit::singleline(&mut draft.nightbot_client_id).desired_width(240.0).char_limit(128)).labelled_by(l);
                ui.end_row();
                let l = ui.label("Client Secret").id;
                let id = egui::Id::unique("nightbot-client-secret");
                ui.add(egui::TextEdit::singleline(&mut nb.secret).id(id).password(true).desired_width(240.0).char_limit(256)).labelled_by(l);
                // O histórico de desfazer do egui guarda o texto sem máscara: zera a cada frame.
                if let Some(mut st) = egui::text_edit::TextEditState::load(ui.ctx(), id) {
                    st.clear_undoer();
                    st.store(ui.ctx(), id);
                }
                ui.end_row();
                let l = ui.label("Redirect URI").id;
                ui.add(egui::TextEdit::singleline(&mut draft.nightbot_redirect).desired_width(240.0).char_limit(300)).labelled_by(l);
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
        labeled_row(ui, "Consultar a fila a cada", |ui| {
            ui.add(egui::Slider::new(&mut draft.nightbot_poll_secs, 5..=30).suffix(" s"));
        });
        labeled_row(ui, "Sem pedidos", |ui| {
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
        labeled_row(ui, "Pular pedidos com mais de", |ui| {
            ui.add(egui::DragValue::new(&mut draft.nightbot_max_minutes).range(0..=MAX_REQUEST_MINUTES).suffix(" min"));
        });
        hint(ui, "0 = sem limite. Vale para os pedidos do chat (pulados também no Nightbot) e para o pool.");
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
    ui.checkbox(&mut draft.obs_files, "Também gravar now_playing.json e now_playing_cover.jpg");
    hint(ui, "Na mesma pasta, sem abrir porta: título, artista, duração, @usuario, origem (chat/pool) e estado (playing/paused), mais a capa.");
    action
}

/// Versão do yt-dlp + botão de atualização com retorno na própria tela.
fn ytdlp_section(ui: &mut egui::Ui, st: &YtdlpPanel) -> bool {
    section(ui, "Extração de áudio (yt-dlp)");
    let mut clicked = false;
    match &st.path {
        None => hint(ui, "yt-dlp não encontrado: coloque o yt-dlp.exe na pasta bin ao lado do ytmusic-rs.exe."),
        Some(path) => {
            let version = st.version.as_deref().unwrap_or("consultando…");
            let origin = st.origin.as_deref().map(|o| format!(" — {o}")).unwrap_or_default();
            ui.label(egui::RichText::new(format!("Versão {version}{origin}")).font(theme::font(13.0)));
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
                remove.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("Tirar {} do pool", e.title)));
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
    let modal = egui::Modal::new(egui::Id::unique("playlist-dialog")).show(ctx, |ui| {
        ui.set_width(420.0);
        match dialog {
            Dialog::Create { title, description, privacy, video_ids, collaborative, busy, error } => {
                header(ui, "Nova playlist");
                let l = ui.label("Título").id;
                ui.add(egui::TextEdit::singleline(title).desired_width(f32::INFINITY).char_limit(150)).labelled_by(l);
                let l = ui.label("Descrição").id;
                ui.add(egui::TextEdit::multiline(description).desired_rows(3).desired_width(f32::INFINITY)).labelled_by(l);
                labeled_row(ui, "Privacidade", |ui| {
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
                let l = ui.label("Título").id;
                ui.add(egui::TextEdit::singleline(title).desired_width(f32::INFINITY).char_limit(150)).labelled_by(l);
                let l = ui.label("Descrição").id;
                ui.add(egui::TextEdit::multiline(description).desired_rows(3).desired_width(f32::INFINITY)).labelled_by(l);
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
            Dialog::Settings { draft, storage, ytdlp, nightbot, themes, system, about } => {
                action = settings_form(ui, draft, storage, ytdlp, nightbot, themes, system, about)
            }
            Dialog::NightbotPool { entries, confirm_clear } => action = pool_dialog(ui, entries, confirm_clear),
            Dialog::Close { remember } => {
                header(ui, CLOSE_TITLE);
                ui.label("A música pode continuar tocando com a janela escondida na bandeja (ícone perto do relógio).");
                ui.add_space(8.0);
                ui.checkbox(remember, CLOSE_REMEMBER);
                hint(ui, "Dá para mudar depois em Configurações › Janela e bandeja do sistema.");
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.add(egui::Button::new("Cancelar").min_size(vec2(90.0, 32.0))).clicked() {
                        action = Some(DialogAction::Close);
                    }
                    if ui.add(egui::Button::new(CLOSE_EXIT).min_size(vec2(110.0, 32.0))).clicked() {
                        action = Some(DialogAction::CloseChoice { tray: false, remember: *remember });
                    }
                    let btn = egui::Button::new(egui::RichText::new(CLOSE_TRAY).color(theme::on_light()))
                        .fill(theme::text())
                        .min_size(vec2(110.0, 32.0));
                    if ui.add(btn).clicked() {
                        action = Some(DialogAction::CloseChoice { tray: true, remember: *remember });
                    }
                });
            }
            Dialog::Duplicates { playlist_id, playlist, video_ids, dups, busy, error } => {
                header(ui, "Música repetida");
                ui.label(duplicates_message(dups.len(), video_ids.len(), playlist));
                if let Some(e) = error {
                    ui.colored_label(theme::error(), e.as_str());
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if *busy {
                        ui.add(egui::Spinner::new().size(18.0));
                        return;
                    }
                    if ui.add(egui::Button::new("Cancelar").min_size(vec2(90.0, 32.0))).clicked() {
                        action = Some(DialogAction::Close);
                    }
                    let missing: Vec<String> = video_ids.iter().filter(|v| !dups.contains(v)).cloned().collect();
                    if !missing.is_empty() && ui.add(egui::Button::new(DUP_SKIP).min_size(vec2(110.0, 32.0))).clicked() {
                        action = Some(DialogAction::AddToConfirmed { playlist_id: playlist_id.clone(), video_ids: missing });
                    }
                    let btn = egui::Button::new(egui::RichText::new(DUP_ADD_ANYWAY).color(theme::on_light()))
                        .fill(theme::text())
                        .min_size(vec2(110.0, 32.0));
                    if ui.add(btn).clicked() {
                        action = Some(DialogAction::AddToConfirmed { playlist_id: playlist_id.clone(), video_ids: video_ids.clone() });
                    }
                });
            }
        }
    });
    if modal.should_close() && action.is_none() {
        let busy = matches!(dialog,
            Dialog::Create { busy: true, .. } | Dialog::Edit { busy: true, .. }
            | Dialog::Delete { busy: true, .. } | Dialog::AddTo { busy: true, .. } | Dialog::Duplicates { busy: true, .. });
        if !busy {
            action = Some(DialogAction::Close);
        }
    }
    action
}
