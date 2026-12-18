//! Song Request (Nightbot) fora das Configurações: tela dedicada
//! ([`Route::SongRequest`](super::router::Route::SongRequest)) e o resumo usado
//! pela barra lateral (ponto de estado + contador) e pelo cartão compacto da aba
//! A seguir.
//!
//! **Orientado ao contexto (v1.4)**: não há interruptor nem pílula na barra
//! superior. Entrar nesta tela (conta conectada) ou tocar algo dela ("▶ Tocar
//! fila", "▶ Tocar pool agora", duplo clique) ativa o Song Request na sessão;
//! tocar qualquer coisa do catálogo do YouTube Music desativa (ver
//! `YtmApp::sr_activate`/`sr_leave_for_catalog`). O estado aparece no cartão de
//! controles ([`STATE_ACTIVE`] / [`STATE_INACTIVE_CATALOG`] + [`RESUME`]).
//!
//! Os pedidos continuam na fila do player (é ela que garante a prioridade real
//! na reprodução: `PlayerCmd::Requests` os põe logo depois da faixa atual); esta
//! tela só os **mostra separados** — fila do chat × pool da comunidade × fila
//! normal do YouTube Music — e age por `Action`s já existentes (remover =
//! `QueueRemove`, que tira do Nightbot também; promover = `NightbotPromote`).
//! Conexão (Client ID/Secret/Redirect) fica só em Configurações → Integrações.

use eframe::egui::{self, pos2, vec2, Align2, CursorIcon, Rect, Sense, Ui};

use super::actions::Action;
use super::pages::detail::fold;
use super::theme;
use super::thumbs::ThumbCache;
use super::widgets::{text_line, thumb, toggle_switch, virtual_rows};
use crate::audio::controller::PlayerView;
use crate::models::{fmt_duration, PoolEntry, RequestSource, Track};
use crate::nightbot::NbStatus;

pub const TITLE: &str = "Song Request";
/// Rótulo curto do item da barra lateral recolhida.
pub const TITLE_SHORT: &str = "Pedidos";
/// Indicador do cartão de controles (v1.4: o Song Request liga e desliga sozinho
/// pelo contexto; nenhum interruptor).
pub const STATE_ACTIVE: &str = "Ativo na sessão atual";
pub const STATE_INACTIVE_CATALOG: &str = "Inativo — reproduzindo catálogo do YouTube Music";
pub const STATE_INACTIVE: &str = "Inativo — o chat não interfere na reprodução";
/// Botão do indicador inativo: liga de novo (os pedidos tocam depois da música atual).
pub const RESUME: &str = "Retomar Song Request";
pub const POOL_SWITCH: &str = "Tocar pool da comunidade quando a fila acabar";
pub const OPEN_SETTINGS: &str = "⚙  Ajustes do Nightbot / OBS";
pub const CONNECT_CTA: &str = "Configurar conexão nas Configurações";
pub const OPEN_SCREEN: &str = "Abrir Song Request";
pub const SKIP: &str = "⏭  Pular";
pub const SKIP_UNPOOL: &str = "Pular e remover do pool";
pub const LYRICS: &str = "Abrir letras";
pub const CHAT_QUEUE: &str = "Fila de pedidos do chat";
pub const POOL_TITLE: &str = "Pool da comunidade";
pub const POOL_CLEAR: &str = "Limpar pool";
/// Botão discreto do cabeçalho do pool: sorteia e toca já.
pub const POOL_PLAY: &str = "▶  Tocar pool agora";
/// Ação primária da fila do chat (pedidos aguardando e o Song Request parado).
pub const PLAY_CHAT: &str = "▶  Tocar fila";
pub const POOL_FILTER: &str = "Buscar no pool";
pub const NOW_PLAYING: &str = "Tocando agora";
pub const BADGE_CHAT: &str = "PEDIDO DO CHAT";
pub const BADGE_POOL: &str = "POOL DA COMUNIDADE";
pub const BADGE_RESERVE: &str = "PLAYLIST RESERVA";
pub const EMPTY_CHAT: &str = "Nenhum pedido na fila";
/// v1.7: moderação e áudio do VOD.
pub const BLOCK: &str = "Bloquear…";
pub const BLOCK_SONG: &str = "Pular e bloquear esta música";
pub const BLOCK_ARTIST: &str = "Pular e bloquear o artista/canal";
pub const VOD_LINK: &str = "Áudio separado para o VOD";

/// Largura mínima da área central para a fila do chat e o pool lado a lado
/// (colunas de ~340 px). 1280 px com a barra lateral aberta deixa ~990 px (lado a
/// lado); 900 px deixa ~610 px e 1280 px com o painel A seguir aberto também: abas.
pub const SPLIT_MIN_W: f32 = 700.0;
/// A partir daqui o atalho "Ajustes" divide a linha do indicador de estado
/// (economiza uma linha em 900 px e em 1280 px com o painel aberto).
const CONTROLS_INLINE_W: f32 = 560.0;
const CHAT_ROW_H: f32 = 56.0;
const POOL_ROW_H: f32 = 52.0;
/// Id fixo do campo de busca do pool.
const POOL_FILTER_ID: &str = "song-request-pool-filter";

/// Aba visível em janelas compactas (fila do chat × pool).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SrTab {
    #[default]
    Chat,
    Pool,
}

/// Estado da tela entre frames.
#[derive(Default)]
pub struct SongRequestUi {
    pub tab: SrTab,
    pub filter: String,
    /// "Limpar pool" armado (2º clique confirma).
    pub confirm_clear: bool,
    /// Pool lido do SQLite; o app relê quando a contagem do `NbStatus` muda.
    pub pool: Vec<PoolEntry>,
    pub pool_count: Option<usize>,
}

impl SongRequestUi {
    /// Relê o pool quando a contagem mudou (`load` = `Store::pool_list`, só nessa hora).
    pub fn sync_pool(&mut self, count: usize, load: impl FnOnce() -> Vec<PoolEntry>) {
        if self.pool_count != Some(count) {
            self.pool = load();
            self.pool_count = Some(count);
            if self.pool.is_empty() {
                self.confirm_clear = false;
            }
        }
    }
}

/// Song Request da sessão (v1.4): liga ao entrar na tela ou tocar algo dela,
/// desliga ao tocar qualquer coisa do catálogo do YouTube Music. Nunca salvo.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SrSession {
    pub active: bool,
    /// Desativado por uma reprodução do catálogo: enquanto ela toca (ou está
    /// pausada), entrar na tela não religa sozinho (mostra "Retomar").
    pub left_for_catalog: bool,
}

/// Entrar na tela ativa o Song Request? Só com a conta conectada e nunca enquanto
/// o catálogo que o desativou ainda toca (ou está pausado): aí a tela mostra
/// [`STATE_INACTIVE_CATALOG`] com [`RESUME`] em vez de sequestrar o álbum.
pub fn activates_on_enter(s: SrSession, connected: bool, catalog_busy: bool) -> bool {
    connected && !s.active && !(s.left_for_catalog && catalog_busy)
}

/// Resumo por frame: barra lateral e cartão da aba A seguir.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Summary {
    pub connected: bool,
    /// Song Request ativo nesta sessão (e conta conectada).
    pub active: bool,
    /// Pedidos do chat aguardando na fila (sem contar o que já está tocando).
    pub waiting: usize,
    /// A próxima faixa sai do pool da comunidade (fila do chat vazia).
    pub pool_next: bool,
}

impl Summary {
    pub fn new(view: &PlayerView, nb: &NbStatus) -> Self {
        let connected = nb.user.is_some();
        let active = connected && nb.active;
        let waiting = if active { chat_queue(view).len() } else { 0 };
        let pool_next = active && waiting == 0 && next_source(view) == Some(RequestSource::Pool);
        Self { connected, active, waiting, pool_next }
    }
}

/// Estado do player visto pela tela Song Request.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Playback {
    /// Tocando/carregando (o "▶ Tocar fila" só aparece com o Song Request parado:
    /// player parado/pausado ou tocando outra coisa).
    pub playing: bool,
    /// Tocando ou pausado numa faixa do catálogo (sem pedido do chat/pool).
    pub catalog: bool,
}

impl Playback {
    /// `busy` = player tocando, carregando ou pausado (não parado).
    pub fn new(view: &PlayerView, playing: bool, busy: bool) -> Self {
        let catalog = (playing || busy) && view.current().is_some_and(|t| t.request.is_none());
        Self { playing, catalog }
    }
}

/// Texto do indicador de estado (cartão de controles).
pub fn state_label(active: bool, catalog: bool) -> &'static str {
    match (active, catalog) {
        (true, _) => STATE_ACTIVE,
        (false, true) => STATE_INACTIVE_CATALOG,
        (false, false) => STATE_INACTIVE,
    }
}

/// Pedido do chat (não sorteado do pool nem da playlist reserva).
pub fn is_chat(t: &Track) -> bool {
    matches!(t.request.as_ref().map(|r| r.source), Some(RequestSource::Current | RequestSource::Queue))
}

/// Índices (na fila do player) dos pedidos do chat que ainda vão tocar, em ordem.
pub fn chat_queue(view: &PlayerView) -> Vec<usize> {
    let q = &view.queue;
    let start = q.index.map_or(0, |i| i + 1);
    (start..q.items.len()).filter(|&i| is_chat(&q.items[i])).collect()
}

/// Indicador "o que toca em seguida" da tela Song Request (atualizado a cada
/// frame pela fila do player + `NbStatus`): pedido do chat (com quem pediu), pool
/// (com a contagem), playlist reserva ou a fila/rádio do YouTube Music.
pub fn next_hint(view: &PlayerView, nb: &NbStatus) -> String {
    let q = &view.queue;
    let has_next = q.items.get(q.index.map_or(0, |i| i + 1)).is_some();
    if !nb.active {
        return if has_next {
            "Continuando a fila do YouTube Music  •  Song Request inativo".into()
        } else {
            "Song Request inativo".into()
        };
    }
    if let Some(&i) = chat_queue(view).first() {
        return match q.items[i].request.as_ref().and_then(|r| r.user.as_deref()).filter(|u| !u.is_empty()) {
            Some(u) => format!("Próximo: Pedido do chat (@{u})"),
            None => "Próximo: Pedido do chat".into(),
        };
    }
    let pool = format!("Próximo: Pool da comunidade ({})", plural(nb.pool, "música", "músicas"));
    match next_source(view) {
        Some(RequestSource::Pool) => return pool,
        Some(RequestSource::Playlist) => return "Próximo: Playlist reserva do Nightbot".into(),
        _ => {}
    }
    // O próximo ciclo do Nightbot põe o sorteado logo depois da atual.
    if nb.pool_on && nb.pool > 0 {
        return pool;
    }
    let why = if nb.pool_on { "Pool vazio" } else { "Pool desativado" };
    if has_next {
        format!("Continuando rádio do YouTube Music  •  {why}")
    } else {
        format!("Fila vazia  •  {why}")
    }
}

/// Origem da faixa logo depois da atual (`None` = fila normal ou nada).
fn next_source(view: &PlayerView) -> Option<RequestSource> {
    let q = &view.queue;
    q.items.get(q.index.map_or(0, |i| i + 1)).and_then(|t| t.request.as_ref()).map(|r| r.source)
}

fn plural(n: usize, one: &str, many: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {many}")
    }
}

/// Texto do cartão compacto da aba A seguir (`None` = sem cartão).
pub fn queue_card_text(s: &Summary) -> Option<String> {
    if !s.active {
        return None;
    }
    if s.waiting > 0 {
        Some(format!("Song Request ativo  •  {} na fila", plural(s.waiting, "pedido", "pedidos")))
    } else if s.pool_next {
        Some("Song Request ativo  •  a seguir: pool da comunidade".into())
    } else {
        None
    }
}

/// Cartão compacto no topo da aba A seguir: estado + "Abrir Song Request".
/// Os pedidos em si não aparecem misturados na fila normal.
pub fn queue_card(ui: &mut Ui, s: &Summary, out: &mut Vec<Action>) {
    let Some(text) = queue_card_text(s) else { return };
    egui::Frame::new().fill(theme::surface()).corner_radius(10).inner_margin(egui::Margin::symmetric(12, 10)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            status_dot(ui, true);
            ui.add(egui::Label::new(egui::RichText::new(text).font(theme::font(13.0))).truncate());
        });
        ui.add_space(6.0);
        let btn = egui::Button::new(egui::RichText::new(OPEN_SCREEN).font(theme::font(13.0)).color(theme::on_accent()))
            .fill(theme::accent_fill())
            .corner_radius(14)
            .min_size(vec2(0.0, 28.0));
        if ui.add(btn).on_hover_cursor(CursorIcon::PointingHand).clicked() {
            out.push(Action::Navigate(super::router::Route::SongRequest));
        }
    });
    ui.add_space(10.0);
}

/// Ponto de estado: verde = Song Request ativo, cinza = inativo.
fn status_dot(ui: &mut Ui, on: bool) {
    let (r, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
    ui.painter().circle_filled(r.center(), 4.5, if on { theme::offline() } else { theme::disabled() });
}

/// Tela dedicada. Ordem pensada para a live: controles e o que toca agora em
/// faixas baixas no topo, para a fila do chat aparecer sem rolar já em 1280×720.
/// `pb` = estado do player (tocando; faixa do catálogo na vez).
/// `output` = saída de áudio escolhida (vazio = padrão do sistema; linha do VOD).
#[allow(clippy::too_many_arguments)] // estado da tela + dependências do desenho
pub fn show(ui: &mut Ui, st: &mut SongRequestUi, view: &PlayerView, nb: &NbStatus, pb: Playback, output: &str, thumbs: &mut ThumbCache, out: &mut Vec<Action>) {
    egui::ScrollArea::vertical().id_salt("song-request").auto_shrink([false, false]).show(ui, |ui| {
        ui.add_space(14.0);
        if nb.user.is_none() {
            ui.add(egui::Label::new(egui::RichText::new(TITLE).font(theme::font_bold(34.0))).truncate());
            ui.add_space(4.0);
            disconnected(ui, out);
            return;
        }
        header(ui, nb, output, out);
        ui.add_space(10.0);
        controls(ui, view, nb, pb.catalog, out);
        ui.add_space(10.0);
        now_playing(ui, view, thumbs, out);
        lists(ui, st, view, nb, sr_playing(view, pb.playing), thumbs, out);
        ui.add_space(24.0);
    });
}

/// Estado inicial sem conta conectada: explica o recurso e leva às Configurações.
fn disconnected(ui: &mut Ui, out: &mut Vec<Action>) {
    ui.add(
        egui::Label::new(
            egui::RichText::new("Toque os pedidos do chat da sua live (!sr do Nightbot) direto no app.").color(theme::text_dim()),
        )
        .wrap(),
    );
    ui.add_space(24.0);
    egui::Frame::new().fill(theme::surface()).corner_radius(12).inner_margin(egui::Margin::same(20)).show(ui, |ui| {
        ui.set_width(ui.available_width().min(640.0));
        ui.label(egui::RichText::new("Conecte sua conta do Nightbot").font(theme::font_bold(20.0)));
        ui.add_space(10.0);
        for line in [
            "▶  Pedidos do chat tocam antes da sua fila, com quem pediu à vista",
            "🔁  Pool da comunidade: pedidos que tocaram inteiros voltam quando o chat fica quieto",
            "📺  Arquivos para o OBS com a música atual e quem pediu",
        ] {
            ui.add(egui::Label::new(egui::RichText::new(line).font(theme::font(14.0))).wrap());
            ui.add_space(4.0);
        }
        ui.add_space(8.0);
        ui.add(
            egui::Label::new(
                egui::RichText::new("Client ID, Client Secret e Redirect URI ficam em Configurações → Integrações.")
                    .font(theme::font(13.0))
                    .color(theme::text_dim()),
            )
            .wrap(),
        );
        ui.add_space(14.0);
        let btn = egui::Button::new(egui::RichText::new(CONNECT_CTA).font(theme::font(15.0)).color(theme::on_accent()))
            .fill(theme::accent_fill())
            .corner_radius(18)
            .min_size(vec2(0.0, 36.0));
        if ui.add(btn).on_hover_cursor(CursorIcon::PointingHand).clicked() {
            out.push(Action::OpenNightbotSettings);
        }
    });
}

/// Título + conta e estado dos pedidos na mesma linha (erro do Nightbot abaixo).
fn header(ui: &mut Ui, nb: &NbStatus, output: &str, out: &mut Vec<Action>) {
    let user = nb.user.as_deref().unwrap_or_default();
    let mut text = format!("Conectado como {user}");
    if nb.active {
        text.push_str(if nb.requests_enabled { "  •  pedidos abertos" } else { "  •  pedidos fechados no Nightbot" });
    }
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new(TITLE).font(theme::font_bold(24.0)));
        ui.add_space(8.0);
        status_dot(ui, nb.active);
        ui.add(egui::Label::new(egui::RichText::new(text).font(theme::font(13.0)).color(theme::text_dim())).truncate());
    });
    if let Some(e) = &nb.error {
        ui.add_space(4.0);
        ui.add(egui::Label::new(egui::RichText::new(e).font(theme::font(13.0)).color(theme::error())).wrap());
    }
    // v1.5: pedido/sorteado indisponível pulado (some sozinho em ~30 s).
    if let Some(n) = nb.notice_text(std::time::Instant::now()) {
        ui.add_space(4.0);
        ui.add(egui::Label::new(egui::RichText::new(format!("⚠  {n}")).font(theme::font(13.0)).color(theme::warning())).wrap());
    }
    // v1.7: pedidos recusados pela moderação / de outro serviço (somem em ~3 min).
    for n in nb.ignored_recent(std::time::Instant::now()) {
        ui.add_space(2.0);
        ui.add(egui::Label::new(egui::RichText::new(format!("⚠  {n}")).font(theme::font(13.0)).color(theme::warning())).wrap());
    }
    // v1.7: por onde a música sai (separar do VOD da Twitch).
    ui.add_space(2.0);
    ui.horizontal_wrapped(|ui| {
        let device = if output.is_empty() { crate::ui::dialogs::DEFAULT_DEVICE } else { output };
        let text = match crate::ui::dialogs::virtual_cable_kind(output) {
            Some(kind) => format!("Saída: {device} ({kind})"),
            None => format!("Saída: {device}"),
        };
        ui.add(egui::Label::new(egui::RichText::new(text).font(theme::font(12.0)).color(theme::text_dim())).wrap());
        let link = egui::Button::new(egui::RichText::new(VOD_LINK).font(theme::font(12.0)).color(theme::text_dim()).underline()).frame(false);
        let r = ui.add(link).on_hover_text("Configurações → Integrações: como mandar a música por um cabo virtual e deixá-la fora da faixa do VOD");
        if r.on_hover_cursor(CursorIcon::PointingHand).clicked() {
            out.push(Action::OpenNightbotSettings);
        }
    });
}

/// Cabeçalho de controle da live: estado da sessão (destacado, com "Retomar"
/// quando inativo), pool, o que toca em seguida e atalho para as Configurações.
/// Ativo e ≥ 560 px: 3 linhas com o atalho à direita; senão, 4 linhas.
fn controls(ui: &mut Ui, view: &PlayerView, nb: &NbStatus, catalog: bool, out: &mut Vec<Action>) {
    let stroke = if nb.active { theme::offline() } else { theme::window_stroke() };
    // Inativo, a 1ª linha já tem o "Retomar": o atalho das Configurações desce.
    let wide = ui.available_width() >= CONTROLS_INLINE_W && nb.active;
    egui::Frame::new()
        .fill(theme::surface())
        .corner_radius(12)
        .stroke(egui::Stroke::new(1.0_f32, stroke))
        .inner_margin(egui::Margin::symmetric(14, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                status_dot(ui, nb.active);
                let state = state_label(nb.active, catalog);
                let (font, color) = if nb.active {
                    (theme::font_bold(18.0), theme::offline())
                } else {
                    (theme::font_bold(15.0), theme::text_dim())
                };
                let tip = if nb.active {
                    "Pedidos do chat tocam logo depois da música atual. Tocar um álbum, playlist ou música do YouTube Music desativa sozinho."
                } else {
                    "Nada do chat entra na reprodução. Retome aqui, toque a fila/o pool ou volte a esta tela depois de ouvir o catálogo."
                };
                // Largura dos botões à direita reservada antes: o rótulo longo
                // ("Inativo — reproduzindo catálogo…") reticencia em vez de empurrar
                // o "Retomar" para fora do cartão em 900 px.
                let pad = 2.0 * ui.spacing().button_padding.x + ui.spacing().item_spacing.x;
                let measure = |ui: &Ui, text: &str, font: egui::FontId| {
                    ui.ctx().fonts_mut(|f| f.layout_no_wrap(text.to_owned(), font, theme::text()).size().x)
                };
                let resume_w = if nb.active { 0.0 } else { measure(ui, RESUME, theme::font_bold(13.0)) + pad + 6.0 };
                let link_w = if wide { measure(ui, OPEN_SETTINGS, theme::font(13.0)) + pad } else { 0.0 };
                let label_w = (ui.available_width() - resume_w - link_w).max(60.0);
                ui.scope(|ui| {
                    ui.set_max_width(label_w);
                    ui.add(egui::Label::new(egui::RichText::new(state).font(font).color(color)).truncate()).on_hover_text(tip);
                });
                if !nb.active {
                    ui.add_space(6.0);
                    let btn = egui::Button::new(egui::RichText::new(RESUME).font(theme::font_bold(13.0)).color(theme::on_accent()))
                        .fill(theme::accent_fill())
                        .corner_radius(14)
                        .min_size(vec2(0.0, 28.0));
                    let r = ui
                        .add(btn)
                        .on_hover_cursor(CursorIcon::PointingHand)
                        .on_hover_text("Liga o Song Request de novo: os pedidos do chat tocam depois da música atual");
                    if r.clicked() {
                        out.push(Action::SongRequestResume);
                    }
                }
                if wide {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| settings_link(ui, out));
                }
            });
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let mut on = nb.pool_on;
                let r = toggle_switch(ui, &mut on, POOL_SWITCH)
                    .on_hover_text("Pedidos que tocaram até o fim voltam sorteados quando o chat não tem pedidos; pulados não entram");
                if r.changed() {
                    out.push(Action::NightbotPool(on));
                }
                ui.add_space(4.0);
                let text = format!("{POOL_SWITCH}  ({})", plural(nb.pool, "música salva", "músicas salvas"));
                ui.add(egui::Label::new(egui::RichText::new(text).font(theme::font(13.0))).wrap());
            });
            ui.add_space(6.0);
            let hint = next_hint(view, nb);
            let color = if hint.starts_with("Próximo:") { theme::text() } else { theme::text_dim() };
            ui.add(egui::Label::new(egui::RichText::new(format!("⏭  {hint}")).font(theme::font_bold(13.0)).color(color)).truncate())
                .on_hover_text(hint);
            if !wide {
                ui.add_space(4.0);
                settings_link(ui, out);
            }
        });
}

fn settings_link(ui: &mut Ui, out: &mut Vec<Action>) {
    let link = egui::Button::new(egui::RichText::new(OPEN_SETTINGS).font(theme::font(13.0)).color(theme::text_dim()).underline()).frame(false);
    let resp = ui.add(link).on_hover_text("Configurações → Integrações: conta, limite de duração e arquivos do OBS");
    if resp.on_hover_cursor(CursorIcon::PointingHand).clicked() {
        out.push(Action::OpenNightbotSettings);
    }
}

/// Selo de origem da faixa atual (`None` = faixa normal do YouTube Music).
pub fn badge_for(t: &Track) -> Option<&'static str> {
    match t.request.as_ref()?.source {
        RequestSource::Current | RequestSource::Queue => Some(BADGE_CHAT),
        RequestSource::Pool => Some(BADGE_POOL),
        RequestSource::Playlist => Some(BADGE_RESERVE),
    }
}

fn badge(ui: &mut Ui, text: &str, chat: bool) {
    let (fill, color) = if chat { (theme::accent_fill(), theme::on_accent()) } else { (theme::hover(), theme::text()) };
    egui::Frame::new().fill(fill).corner_radius(4).inner_margin(egui::Margin::symmetric(6, 2)).show(ui, |ui| {
        ui.label(egui::RichText::new(text).font(theme::font_bold(12.0)).color(color));
    });
}

/// "Tocando agora" quando a faixa atual é um pedido (ou saiu do pool/reserva):
/// capa, selo de origem, quem pediu e ações (à direita em telas largas).
fn now_playing(ui: &mut Ui, view: &PlayerView, thumbs: &mut ThumbCache, out: &mut Vec<Action>) {
    let (Some(i), Some(cur)) = (view.queue.index, view.current()) else { return };
    let Some(label) = badge_for(cur) else { return };
    let by = cur.request.as_ref().and_then(|r| r.user.as_deref()).filter(|u| !u.is_empty()).map(|u| {
        if label == BADGE_POOL {
            format!("Pedido antes por @{u}")
        } else {
            format!("Pedido por @{u}")
        }
    });
    let wide = ui.available_width() >= SPLIT_MIN_W;
    let artist = cur.artist.clone();
    let actions = |ui: &mut Ui, out: &mut Vec<Action>| {
        let small = |t: &str| egui::Button::new(egui::RichText::new(t).font(theme::font(13.0))).corner_radius(14).min_size(vec2(0.0, 30.0));
        // Na ordem do layout (larga = da direita para a esquerda); `None` = menu de bloqueio.
        let mut buttons = [
            Some((SKIP, "Próxima: o pedido sai do Nightbot e não entra no pool", Action::SkipCurrent)),
            Some((SKIP_UNPOOL, "Pula e impede que esta música volte pelo pool da comunidade", Action::NightbotSkipUnpool(i))),
            None,
            Some((LYRICS, "Abre a aba Letras no painel lateral", Action::OpenLyrics)),
        ];
        if wide {
            buttons.reverse();
        }
        for b in buttons {
            match b {
                Some((text, hint, action)) => {
                    if ui.add(small(text)).on_hover_text(hint).clicked() {
                        out.push(action);
                    }
                }
                None => {
                    let resp = ui.add(small(BLOCK)).on_hover_text("Pula e bloqueia a música ou o artista: pedidos dele passam a ser ignorados (com aviso nesta tela)");
                    egui::Popup::from_toggle_button_response(&resp)
                        .id(egui::Id::unique("sr-block-menu"))
                        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                        .show(|ui| {
                            ui.set_min_width(220.0);
                            if ui.button(BLOCK_SONG).clicked() {
                                out.push(Action::NightbotBlock { index: i, artist: false });
                                egui::Popup::close_all(ui.ctx());
                            }
                            let can_artist = !crate::models::artist_key(&artist).is_empty();
                            let label = if can_artist { format!("{BLOCK_ARTIST} \"{artist}\"") } else { BLOCK_ARTIST.to_owned() };
                            if ui.add_enabled(can_artist, egui::Button::new(label)).clicked() {
                                out.push(Action::NightbotBlock { index: i, artist: true });
                                egui::Popup::close_all(ui.ctx());
                            }
                        });
                }
            }
        }
    };
    egui::Frame::new().fill(theme::surface()).corner_radius(12).inner_margin(egui::Margin::same(10)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            let (r, _) = ui.allocate_exact_size(vec2(64.0, 64.0), Sense::hover());
            thumb(ui, thumbs, cur.thumbnail.as_deref(), r, 6);
            ui.add_space(4.0);
            let text_w = if wide { (ui.available_width() - 470.0).max(160.0) } else { ui.available_width() };
            // "Tocando agora" só quando cabe com o selo e quem pediu (o selo basta).
            let room = text_w >= 360.0;
            ui.allocate_ui_with_layout(vec2(text_w, 64.0), egui::Layout::top_down(egui::Align::Min), |ui| {
                ui.horizontal(|ui| {
                    if room {
                        ui.label(egui::RichText::new(NOW_PLAYING).font(theme::font_bold(12.0)).color(theme::text_dim()));
                    }
                    badge(ui, label, is_chat(cur));
                    if let Some(by) = &by {
                        ui.add(egui::Label::new(egui::RichText::new(by).font(theme::font_bold(13.0))).truncate());
                    }
                });
                ui.add(egui::Label::new(egui::RichText::new(&cur.title).font(theme::font_bold(15.0))).truncate());
                ui.add(egui::Label::new(egui::RichText::new(&cur.artist).font(theme::font(13.0)).color(theme::text_dim())).truncate());
            });
            if wide {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    actions(ui, out);
                });
            }
        });
        if !wide {
            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
                actions(ui, out);
            });
        }
    });
    ui.add_space(12.0);
}

/// O Song Request está tocando: player ativo numa faixa que é pedido/sorteado.
pub fn sr_playing(view: &PlayerView, playing: bool) -> bool {
    playing && view.current().is_some_and(|t| t.request.is_some())
}

#[allow(clippy::too_many_arguments)] // estado da tela + dependências do desenho
fn lists(ui: &mut Ui, st: &mut SongRequestUi, view: &PlayerView, nb: &NbStatus, sr_on: bool, thumbs: &mut ThumbCache, out: &mut Vec<Action>) {
    let chat = chat_queue(view);
    if ui.available_width() >= SPLIT_MIN_W {
        ui.columns(2, |cols| {
            // As colunas do egui justificam o texto (palavras espaçadas até a borda): v2.1.3,
            // alinhado à esquerda como no resto do app.
            let left = egui::Layout::top_down(egui::Align::Min);
            cols[0].with_layout(left, |ui| chat_section(ui, &chat, view, nb, sr_on, thumbs, true, out));
            cols[1].with_layout(left, |ui| pool_section(ui, st, thumbs, true, out));
        });
        return;
    }
    // Janela compacta: abas, com o botão da aba ativa na mesma linha (uma linha a
    // menos: a fila do chat continua visível sem rolar em 900×560).
    let play = play_chat_action(view, &chat, sr_on);
    let button = match st.tab {
        SrTab::Chat => play.as_ref().map(|_| (PLAY_CHAT, theme::font_bold(13.0))),
        SrTab::Pool => Some((POOL_PLAY, theme::font(13.0))),
    };
    let button_w = button.as_ref().map_or(0.0, |(text, font)| {
        let w = ui.ctx().fonts_mut(|f| f.layout_no_wrap((*text).to_owned(), font.clone(), theme::text()).size().x);
        w + 2.0 * ui.spacing().button_padding.x + 8.0
    });
    let has_pool = !st.pool.is_empty();
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        let w = (ui.available_width() - button_w - if button.is_some() { 8.0 } else { 0.0 }) / 2.0;
        let counts = [(SrTab::Chat, format!("Fila do chat ({})", chat.len())), (SrTab::Pool, format!("Pool ({})", st.pool.len()))];
        for (tab, text) in counts {
            let (rect, resp) = ui.allocate_exact_size(vec2(w, 36.0), Sense::click());
            let sel = st.tab == tab;
            let color = if sel { theme::text() } else { theme::text_dim() };
            ui.painter().text(rect.center(), Align2::CENTER_CENTER, &text, theme::font_bold(14.0), color);
            let line = if sel { 2.0 } else { 1.0 };
            let stroke = if sel { theme::text() } else { theme::separator() };
            ui.painter().hline(rect.x_range(), rect.bottom() - line / 2.0, egui::Stroke::new(line, stroke));
            resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Tab, true, sel, &text));
            if resp.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                st.tab = tab;
            }
        }
        if button.is_some() {
            ui.add_space(8.0);
            match (st.tab, play) {
                (SrTab::Chat, Some(action)) => play_chat_button(ui, action, out),
                (SrTab::Pool, _) => play_pool_button(ui, has_pool, out),
                _ => {}
            }
        }
    });
    ui.add_space(10.0);
    // A aba já tem o título, a contagem e o botão.
    match st.tab {
        SrTab::Chat => chat_section(ui, &chat, view, nb, sr_on, thumbs, false, out),
        SrTab::Pool => pool_section(ui, st, thumbs, false, out),
    }
}

/// Botão de ícone dentro de uma linha desenhada à mão (nome acessível próprio).
fn row_button(ui: &mut Ui, rect: Rect, id: egui::Id, icon: &str, name: String, enabled: bool) -> egui::Response {
    let resp = ui.interact(rect, id, if enabled { Sense::click() } else { Sense::hover() });
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, &name));
    if enabled && resp.hovered() {
        ui.painter().circle_filled(rect.center(), rect.width() / 2.0, theme::icon_hover());
    }
    let color = if enabled { theme::text() } else { theme::disabled() };
    ui.painter().text(rect.center(), Align2::CENTER_CENTER, icon, theme::font(14.0), color);
    if enabled {
        resp.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        resp
    }
}

/// Cabeçalho de seção em tela larga: título + contagem e um botão à direita
/// (altura fixa, para as duas colunas alinharem). Nas abas, o botão vai na linha
/// das abas.
fn section_header(ui: &mut Ui, (title, count): (&str, String), button: impl FnOnce(&mut Ui)) {
    ui.allocate_ui_with_layout(vec2(ui.available_width(), 28.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
        ui.label(egui::RichText::new(title).font(theme::font_bold(18.0)));
        ui.label(egui::RichText::new(count).font(theme::font(13.0)).color(theme::text_dim()));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), button);
    });
    ui.add_space(8.0);
}

/// "▶ Tocar fila": a única ação primária (destaque) da tela; só com pedidos
/// aguardando e o Song Request parado.
/// O que "▶ Tocar fila" faz (`None` = sem botão: o Song Request já está tocando
/// ou não há pedido). Pedido pausado/parado como faixa atual = retoma ele (não
/// pula para o seguinte); senão começa pelo 1º pedido aguardando.
pub fn play_chat_action(view: &PlayerView, chat: &[usize], sr_on: bool) -> Option<Action> {
    if sr_on {
        return None;
    }
    if view.current().is_some_and(is_chat) {
        return Some(Action::ResumePlayback);
    }
    chat.first().map(|&i| Action::PlayIndex(i))
}

fn play_chat_button(ui: &mut Ui, action: Action, out: &mut Vec<Action>) {
    let btn = egui::Button::new(egui::RichText::new(PLAY_CHAT).font(theme::font_bold(13.0)).color(theme::on_accent()))
        .fill(theme::accent_fill())
        .corner_radius(14)
        .min_size(vec2(0.0, 28.0));
    let resp = ui.add(btn).on_hover_text("Começa já pelo 1º pedido; os seguintes tocam em ordem").on_hover_cursor(CursorIcon::PointingHand);
    if resp.clicked() {
        out.push(action);
    }
}

#[allow(clippy::too_many_arguments)] // estado da tela + dependências do desenho
fn chat_section(ui: &mut Ui, chat: &[usize], view: &PlayerView, nb: &NbStatus, sr_on: bool, thumbs: &mut ThumbCache, title: bool, out: &mut Vec<Action>) {
    if title {
        let play = play_chat_action(view, chat, sr_on);
        section_header(ui, (CHAT_QUEUE, plural(chat.len(), "pedido", "pedidos")), |ui| {
            if let Some(action) = play {
                play_chat_button(ui, action, out);
            }
        });
    }
    if chat.is_empty() {
        chat_empty(ui, view, nb);
        return;
    }
    let items = &view.queue.items;
    let shown = virtual_rows(ui, chat.len(), CHAT_ROW_H, |ui, k, rect| {
        let i = chat[k];
        let t = &items[i];
        let Some(req) = t.request.as_ref() else { return };
        let resp = ui.interact(rect, egui::Id::unique(("sr-chat-row", &req.id)), Sense::click());
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ListItem, true, format!("#{} {} — {}", k + 1, t.title, t.artist)));
        if resp.hovered() {
            ui.painter().rect_filled(rect, 6, theme::row_hover());
        }
        if resp.double_clicked() {
            out.push(Action::PlayIndex(i));
        }
        resp.on_hover_text("Duplo clique para tocar agora");
        let p = ui.painter();
        p.text(pos2(rect.left() + 6.0, rect.center().y), Align2::LEFT_CENTER, format!("#{}", k + 1), theme::font_bold(15.0), theme::text_dim());
        let img = Rect::from_min_size(pos2(rect.left() + 40.0, rect.top() + 8.0), vec2(40.0, 40.0));
        thumb(ui, thumbs, t.thumbnail.as_deref(), img, 4);
        let x = img.right() + 10.0;
        let buttons_w = 3.0 * 32.0 + 8.0;
        let dur = t.duration.map(fmt_duration).unwrap_or_default();
        let dur_w = if dur.is_empty() { 0.0 } else { 44.0 };
        let w = (rect.right() - x - buttons_w - dur_w - 8.0).max(40.0);
        text_line(ui, pos2(x, rect.top() + 9.0), &t.title, theme::font_bold(14.0), theme::text(), w);
        let by = match req.user.as_deref().filter(|u| !u.is_empty()) {
            Some(u) if t.artist.is_empty() => format!("@{u}"),
            Some(u) => format!("@{u}  •  {}", t.artist),
            None => t.artist.clone(),
        };
        text_line(ui, pos2(x, rect.top() + 30.0), &by, theme::font(12.0), theme::text_dim(), w);
        if !dur.is_empty() {
            ui.painter().text(
                pos2(rect.right() - buttons_w - 8.0, rect.center().y),
                Align2::RIGHT_CENTER,
                dur,
                theme::font(12.0),
                theme::text_dim(),
            );
        }
        let remove = Rect::from_center_size(pos2(rect.right() - 16.0, rect.center().y), vec2(30.0, 30.0));
        let block = remove.translate(vec2(-34.0, 0.0));
        let promote = block.translate(vec2(-34.0, 0.0));
        // Só quem ainda espera na fila do Nightbot (o `_currentSong` já é o 1º).
        let can_promote = k > 0 && req.source == RequestSource::Queue;
        let id = egui::Id::unique(("sr-chat", &req.id));
        let pr = row_button(ui, promote, id.with("promote"), "⬆", format!("Promover para o topo: {}", t.title), can_promote);
        if pr.on_hover_text("Promover para o topo da fila do Nightbot").clicked() {
            out.push(Action::NightbotPromote(req.id.clone()));
        }
        let bl = row_button(ui, block, id.with("block"), "🚫", format!("{BLOCK_SONG}: {}", t.title), true);
        if bl.on_hover_text("Remove o pedido e bloqueia a música: pedidos dela passam a ser ignorados").clicked() {
            out.push(Action::NightbotBlock { index: i, artist: false });
        }
        let rm = row_button(ui, remove, id.with("remove"), "✖", format!("Remover da fila: {}", t.title), true);
        if rm.on_hover_text("Remover da fila (sai do Nightbot também)").clicked() {
            out.push(Action::QueueRemove(i));
        }
    });
    super::widgets::prefetch_rows(ui, thumbs, shown, chat.len(), 40.0, |k| items[chat[k]].thumbnail.as_deref());
}

/// Fila do chat vazia: o que toca a seguir.
fn chat_empty(ui: &mut Ui, view: &PlayerView, nb: &NbStatus) {
    egui::Frame::new().fill(theme::faint()).corner_radius(10).inner_margin(egui::Margin::same(16)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(egui::RichText::new(format!("💬  {EMPTY_CHAT}")).font(theme::font_bold(15.0)));
        ui.add_space(4.0);
        let hint = if !nb.active {
            format!("Song Request inativo: clique em \"{RESUME}\" para buscar os pedidos do chat (!sr) e tocá-los antes da fila.")
        } else if nb.pool_on && nb.pool > 0 {
            "Quando a música atual acabar, o pool da comunidade assume e segue sorteando até chegar um pedido.".to_owned()
        } else if !nb.requests_enabled {
            "Pedidos fechados no Nightbot. A seguir: a fila/rádio do YouTube Music.".to_owned()
        } else {
            "A seguir: a fila/rádio do YouTube Music. Pedidos novos do chat (!sr) entram aqui e tocam primeiro.".to_owned()
        };
        ui.add(egui::Label::new(egui::RichText::new(hint).font(theme::font(13.0)).color(theme::text_dim())).wrap());
        let q = &view.queue;
        if let Some(next) = q.items.get(q.index.map_or(0, |i| i + 1)) {
            let origin = match next.request.as_ref().map(|r| r.source) {
                Some(RequestSource::Pool) => "pool da comunidade",
                Some(RequestSource::Playlist) => "playlist reserva",
                _ => "YouTube Music",
            };
            ui.add_space(6.0);
            let line = format!("Próxima ({origin}): {} — {}", next.title, next.artist);
            ui.add(egui::Label::new(egui::RichText::new(line).font(theme::font(13.0))).truncate());
        }
    });
}

/// Índices de `pool` que casam com o filtro (título, artista ou quem pediu; sem acento).
pub fn pool_matches(pool: &[PoolEntry], filter: &str) -> Vec<usize> {
    let f = fold(filter.trim());
    (0..pool.len())
        .filter(|&i| {
            let e = &pool[i];
            f.is_empty() || fold(&e.title).contains(&f) || fold(&e.artist).contains(&f) || e.requested_by.as_deref().is_some_and(|u| fold(u).contains(&f))
        })
        .collect()
}

/// "Tocar pool agora": discreto, à direita do título do pool; desabilitado sem músicas.
fn play_pool_button(ui: &mut Ui, enabled: bool, out: &mut Vec<Action>) {
    let btn = egui::Button::new(egui::RichText::new(POOL_PLAY).font(theme::font(13.0))).corner_radius(14).min_size(vec2(0.0, 26.0));
    let resp = ui.add_enabled(enabled, btn);
    let resp = if enabled {
        resp.on_hover_text("Sorteia uma música do pool e toca já; o pool segue tocando até chegar um pedido do chat")
            .on_hover_cursor(CursorIcon::PointingHand)
    } else {
        resp.on_disabled_hover_text("O pool está vazio: pedidos que tocam inteiros entram aqui")
    };
    if resp.clicked() {
        out.push(Action::NightbotPoolPlayNow);
    }
}

fn pool_section(ui: &mut Ui, st: &mut SongRequestUi, thumbs: &mut ThumbCache, title: bool, out: &mut Vec<Action>) {
    if title {
        let has = !st.pool.is_empty();
        section_header(ui, (POOL_TITLE, plural(st.pool.len(), "música", "músicas")), |ui| play_pool_button(ui, has, out));
    }
    if st.pool.is_empty() {
        egui::Frame::new().fill(theme::faint()).corner_radius(10).inner_margin(egui::Margin::same(16)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(egui::RichText::new("Pool vazio").font(theme::font_bold(15.0)));
            ui.add_space(4.0);
            ui.add(
                egui::Label::new(
                    egui::RichText::new("Pedidos do chat entram aqui depois de tocarem inteiros (pulados não entram).")
                        .font(theme::font(13.0))
                        .color(theme::text_dim()),
                )
                .wrap(),
            );
        });
        return;
    }
    ui.horizontal(|ui| {
        let clear_w = 130.0;
        let edit = egui::TextEdit::singleline(&mut st.filter)
            .id(egui::Id::unique(POOL_FILTER_ID))
            .hint_text(format!("🔍  {POOL_FILTER}"))
            .desired_width((ui.available_width() - clear_w - ui.spacing().item_spacing.x).max(80.0));
        // O `name_inputs` pula campos com dica (ela nomearia o campo), mas o
        // accesskit do egui 0.37 não a expõe como rótulo: nome explícito.
        let resp = ui.add(edit);
        ui.ctx().accesskit_node_builder(resp.id, |n| n.set_label(POOL_FILTER));
        let (text, fill, color) = if st.confirm_clear {
            (format!("Apagar {}?", st.pool.len()), theme::danger(), theme::on_dark())
        } else {
            (POOL_CLEAR.to_owned(), theme::surface(), theme::text())
        };
        let btn = egui::Button::new(egui::RichText::new(text).font(theme::font(13.0)).color(color)).fill(fill).min_size(vec2(clear_w, 28.0));
        let resp = ui.add(btn).on_hover_text("Apaga todas as músicas do pool (o 2º clique confirma)");
        if resp.clicked() {
            if st.confirm_clear {
                st.confirm_clear = false;
                out.push(Action::NightbotPoolClear);
            } else {
                st.confirm_clear = true;
            }
        }
    });
    ui.add_space(8.0);
    let shown = pool_matches(&st.pool, &st.filter);
    if shown.is_empty() {
        ui.label(egui::RichText::new(format!("Nada no pool corresponde a \"{}\"", st.filter.trim())).color(theme::text_dim()));
        return;
    }
    let pool = &st.pool;
    virtual_rows(ui, shown.len(), POOL_ROW_H, |ui, k, rect| {
        let e = &pool[shown[k]];
        let resp = ui.interact(rect, egui::Id::unique(("sr-pool-row", &e.video_id)), Sense::click());
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ListItem, true, format!("{} — {}", e.title, e.artist)));
        if resp.hovered() {
            ui.painter().rect_filled(rect, 6, theme::row_hover());
        }
        if resp.double_clicked() {
            out.push(Action::NightbotPoolPlay(e.video_id.clone()));
        }
        resp.on_hover_text("Duplo clique para tocar agora");
        let img = Rect::from_min_size(pos2(rect.left() + 4.0, rect.top() + 6.0), vec2(40.0, 40.0));
        let url = format!("https://i.ytimg.com/vi/{}/hqdefault.jpg", e.video_id);
        thumb(ui, thumbs, Some(&url), img, 4);
        let x = img.right() + 10.0;
        let dur = e.duration.map(fmt_duration).unwrap_or_default();
        let dur_w = if dur.is_empty() { 0.0 } else { 44.0 };
        let w = (rect.right() - x - 36.0 - dur_w - 8.0).max(40.0);
        text_line(ui, pos2(x, rect.top() + 7.0), &e.title, theme::font(14.0), theme::text(), w);
        let by = match e.requested_by.as_deref().filter(|u| !u.is_empty()) {
            Some(u) => format!("@{u}  •  {}", e.artist),
            None => e.artist.clone(),
        };
        text_line(ui, pos2(x, rect.top() + 27.0), &by, theme::font(12.0), theme::text_dim(), w);
        if !dur.is_empty() {
            ui.painter().text(pos2(rect.right() - 44.0, rect.center().y), Align2::RIGHT_CENTER, dur, theme::font(12.0), theme::text_dim());
        }
        let remove = Rect::from_center_size(pos2(rect.right() - 16.0, rect.center().y), vec2(30.0, 30.0));
        let rm = row_button(ui, remove, egui::Id::unique(("sr-pool", &e.video_id)), "✖", format!("Tirar {} do pool", e.title), true);
        if rm.on_hover_text("Tirar do pool").clicked() {
            out.push(Action::NightbotPoolRemove(e.video_id.clone()));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::SongRequest;
    use egui_kittest::Harness;

    struct State {
        view: PlayerView,
        thumbs: ThumbCache,
        width: f32,
        themed: bool,
        actions: Vec<Action>,
    }

    fn texts(shape: &egui::Shape, out: &mut Vec<(Rect, String)>) {
        match shape {
            egui::Shape::Text(t) => out.push((t.visual_bounding_rect(), t.galley.text().to_owned())),
            egui::Shape::Vec(v) => v.iter().for_each(|s| texts(s, out)),
            _ => {}
        }
    }

    /// Retângulo e rótulo/texto de um elemento desenhado.
    type Rects = Vec<(Rect, String)>;

    /// (botões de ação, textos do cartão) desenhados com a área central em `width` pontos.
    fn measure(h: &mut Harness<'_, State>, width: f32) -> (Rects, Rects) {
        h.state_mut().width = width;
        h.run_steps(2);
        fn buttons(node: egui_kittest::Node<'_>, out: &mut Vec<(Rect, String)>) {
            use egui_kittest::kittest::NodeT;
            let ak = node.accesskit_node();
            if ak.role() == egui::accesskit::Role::Button && !ak.is_hidden() {
                if let Some(b) = ak.bounding_box() {
                    out.push((Rect::from_min_max(pos2(b.x0 as f32, b.y0 as f32), pos2(b.x1 as f32, b.y1 as f32)), ak.label().unwrap_or_default()));
                }
            }
            for c in node.children() {
                buttons(c, out);
            }
        }
        let mut ctrls = Vec::new();
        buttons(h.root(), &mut ctrls);
        let ppp = h.ctx.pixels_per_point();
        let ctrls = ctrls
            .into_iter()
            .map(|(r, n)| (Rect::from_min_max((r.min.to_vec2() / ppp).to_pos2(), (r.max.to_vec2() / ppp).to_pos2()), n))
            .filter(|(_, n)| [SKIP, SKIP_UNPOOL, BLOCK, LYRICS].contains(&n.as_str()))
            .collect();
        let mut t = Vec::new();
        for cs in &h.output().shapes {
            texts(&cs.shape, &mut t);
        }
        (ctrls, t)
    }

    fn harness(ppp: f32) -> Harness<'static, State> {
        let rt = Box::leak(Box::new(tokio::runtime::Builder::new_current_thread().build().unwrap()));
        let store = std::sync::Arc::new(crate::cache::store::Store::in_memory(1).unwrap());
        let thumbs = ThumbCache::new(reqwest::Client::new(), rt.handle().clone(), store);
        let track = Track {
            video_id: "dQw4w9WgXcQ".into(),
            title: "Um título de música bem comprido para ocupar a linha inteira do cartão".into(),
            artist: "Artista com um nome razoavelmente longo".into(),
            request: Some(SongRequest { id: "r1".into(), user: Some("espectador_com_nome_longo".into()), source: RequestSource::Queue }),
            ..Default::default()
        };
        let mut view = PlayerView::default();
        view.queue.set(vec![track], Some(0));
        let state = State { view, thumbs, width: 900.0, themed: false, actions: Vec::new() };
        Harness::builder().with_size(vec2(1700.0, 400.0)).with_pixels_per_point(ppp).build_ui_state(
            |ui, s: &mut State| {
                if !s.themed {
                    crate::ui::theme::install(ui.ctx());
                    s.themed = true;
                    return;
                }
                egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| {
                    let w = s.width;
                    ui.allocate_ui(vec2(w, 300.0), |ui| {
                        ui.set_width(w);
                        now_playing(ui, &s.view, &mut s.thumbs, &mut s.actions);
                    });
                });
            },
            state,
        )
    }

    /// v1.8.0 (hipótese 2.5 confirmada e medida): o cartão "Tocando agora" do Song
    /// Request trocava para a linha única a partir de 700 pt reservando 470 pt para os
    /// 4 botões, que medem mais que isso. Varre 420–1600 pt (passo 10) em 100%, 150%
    /// e 200%: nenhum botão sobrepõe outro, o título/quem pediu, nem sai do cartão.
    #[test]
    fn v18_now_playing_card_never_overlaps_at_any_width() {
        let mut problems = Vec::new();
        for ppp in [1.0, 1.5, 2.0] {
            let mut h = harness(ppp);
            h.run_steps(2);
            for w in (420..=1600).step_by(10).map(|w| w as f32) {
                let (ctrls, texts) = measure(&mut h, w);
                if std::env::var_os("YTM_LAYOUT_DEBUG").is_some() && [700.0, 900.0, 1200.0].contains(&w) {
                    println!("{ppp}x {w}: botões {:?}", ctrls.iter().map(|(r, n)| format!("{n}@{:.0}-{:.0}", r.left(), r.right())).collect::<Vec<_>>());
                    println!("    textos {:?}", texts.iter().map(|(r, t)| format!("{}@{:.0}-{:.0}", t.chars().take(14).collect::<String>(), r.left(), r.right())).collect::<Vec<_>>());
                }
                if ctrls.len() != 4 {
                    problems.push(format!("{ppp}x {w}: {} botões visíveis", ctrls.len()));
                    continue;
                }
                for (i, (a, na)) in ctrls.iter().enumerate() {
                    if a.left() < -0.5 || a.right() > w + 0.5 {
                        problems.push(format!("{ppp}x {w}: {na:?} fora do cartão ({:.0}..{:.0})", a.left(), a.right()));
                    }
                    for (b, nb) in &ctrls[i + 1..] {
                        if a.intersect(*b).area() > 1.0 {
                            problems.push(format!("{ppp}x {w}: {na:?} sobre {nb:?}"));
                        }
                    }
                    for (t, s) in &texts {
                        let own = s == na || [SKIP, SKIP_UNPOOL, BLOCK, LYRICS].contains(&s.as_str());
                        if !own && a.intersect(*t).area() > 1.0 {
                            problems.push(format!("{ppp}x {w}: {na:?} sobre o texto {:?}", s.chars().take(24).collect::<String>()));
                        }
                    }
                }
            }
        }
        if !problems.is_empty() {
            println!("{} problemas; primeiros: {:#?}", problems.len(), &problems[..problems.len().min(12)]);
        }
        assert!(problems.is_empty(), "{} problemas (ex.: {:?})", problems.len(), problems.first());
    }
}

