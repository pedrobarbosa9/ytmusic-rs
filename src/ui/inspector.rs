//! v2.0: **Inspetor de áudio** ("Stats for Nerds"). Painel flutuante, aberto pela
//! paleta (Ctrl+K), pelo ⋮ da barra ou pela tecla `I`, com o que o pipeline está
//! fazendo de verdade com a faixa atual: origem, codec/itag, taxas do arquivo e da
//! saída, reamostragem, buffer, download, normalização e processamento.
//!
//! Tudo vem do estado real — `TechInfo` do controlador (montado na resolução),
//! `SourceInfo` do decodificador (cabeçalho lido pelo symphonia), taxa/nome do
//! dispositivo que a saída abriu e a fila de PCM medida em ms — nada é inferido do
//! nome da qualidade. Nunca aparece URL assinada, caminho de arquivo, cookie ou token.
//! Repinta a cada 500 ms só enquanto está aberto.

use std::time::Duration;

use eframe::egui::{self, vec2, Align2};

use super::theme;
use super::widgets;
use crate::audio::controller::TechInfo;
use crate::audio::engine::SourceInfo;
use crate::audio::PlaybackState;

pub const TITLE: &str = "Inspetor de áudio";
pub const CLOSE: &str = "Fechar inspetor de áudio";
const WIDTH: f32 = 380.0;

/// Tudo que o painel mostra (montado pelo app a cada frame com o painel aberto).
#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    pub has_track: bool,
    pub state: Option<PlaybackState>,
    pub tech: Option<TechInfo>,
    pub source: Option<SourceInfo>,
    /// Taxa do dispositivo aberto (0 = saída fechada) e o nome dele.
    pub out_rate: u32,
    pub out_device: String,
    pub buffered: Duration,
    pub speed: f32,
    /// Velocidade com o tom preservado (WSOLA).
    pub preserve: bool,
    pub eq_on: bool,
    pub balance: i8,
    pub mono: bool,
    /// `Some(%)` com o Modo Falar ligado.
    pub duck: Option<u8>,
    /// Fator do fade do timer (1 = sem fade).
    pub fade: f32,
}

/// Nome legível do codec curto do symphonia.
pub fn codec_label(short: &str) -> String {
    match short {
        "aac" => "AAC-LC".into(),
        "opus" | "libopus" => "Opus".into(),
        "vorbis" => "Vorbis".into(),
        "mp3" | "mp2" | "mp1" => short.to_uppercase(),
        "flac" => "FLAC".into(),
        s if s.starts_with("pcm") => format!("PCM ({})", s.trim_start_matches("pcm_")),
        s => s.to_owned(),
    }
}

/// Codec sem perdas (a profundidade em bits do arquivo tem sentido).
fn lossless(short: &str) -> bool {
    matches!(short, "flac" | "alac" | "wavpack") || short.starts_with("pcm")
}

fn khz(rate: u32) -> String {
    format!("{:.1} kHz", rate as f32 / 1000.0).replace('.', ",")
}

fn channels_label(ch: u16) -> String {
    match ch {
        1 => "mono".into(),
        2 => "estéreo".into(),
        n => format!("{n} canais (mixados para estéreo)"),
    }
}

fn state_label(s: PlaybackState) -> &'static str {
    match s {
        PlaybackState::Stopped => "Parado",
        PlaybackState::Loading => "Carregando",
        PlaybackState::Playing => "Tocando",
        PlaybackState::Paused => "Pausado",
        PlaybackState::Buffering => "Esperando dados (buffer vazio)",
    }
}

fn mb(bytes: u64) -> String {
    format!("{:.1} MB", bytes as f64 / 1_048_576.0).replace('.', ",")
}

fn db(v: f32) -> String {
    format!("{v:+.1} dB").replace('.', ",")
}

/// Linhas (rótulo, valor) do painel — função pura, testada sem janela.
pub fn rows(s: &Snapshot) -> Vec<(&'static str, String)> {
    let mut v: Vec<(&'static str, String)> = Vec::new();
    if !s.has_track {
        v.push(("Estado", "Nada tocando".into()));
        return v;
    }
    if let Some(st) = s.state {
        v.push(("Estado", state_label(st).into()));
    }
    let tech = s.tech.clone().unwrap_or_default();
    v.push(("Origem", if s.tech.is_some() { tech.origin.label().into() } else { "—".into() }));

    let mut format = s.source.as_ref().map_or_else(|| "—".to_owned(), |src| codec_label(&src.codec));
    if let Some(itag) = tech.itag {
        format.push_str(&format!(" · itag {itag}"));
    }
    if let Some(c) = tech.container.as_deref() {
        format.push_str(&format!(" · {}", c.to_uppercase()));
    }
    v.push(("Formato", format));
    if let Some(k) = tech.bitrate_kbps {
        v.push(("Taxa de bits", format!("~{k} kbps (média do arquivo)")));
    }
    if let Some(src) = &s.source {
        let mut f = format!("{} · {}", khz(src.rate), channels_label(src.channels));
        // Profundidade só existe em codec sem perdas: o symphonia 0.6 informa 16 bits
        // também no Opus/AAC (o decodificador entrega ponto flutuante), o que enganava.
        if let Some(b) = src.bits_per_sample.filter(|b| *b > 0 && lossless(&src.codec)) {
            f.push_str(&format!(" · {b} bits"));
        }
        v.push(("Arquivo", f));
    }

    if s.out_rate == 0 {
        v.push(("Saída", "fechada (abre ao tocar)".into()));
    } else {
        let name = if s.out_device.trim().is_empty() { "dispositivo padrão".to_owned() } else { s.out_device.clone() };
        v.push(("Saída", format!("{} · {name}", khz(s.out_rate))));
    }
    let speed = if s.speed.is_finite() { s.speed } else { 1.0 };
    let resample = match &s.source {
        Some(src) if s.out_rate > 0 && src.rate == s.out_rate && (speed - 1.0).abs() < 1e-3 => "nenhuma (mesma taxa: cópia exata)".to_owned(),
        Some(src) if s.out_rate > 0 => format!("{} → {} (Hermite cúbica)", khz(src.rate), khz(s.out_rate)),
        _ => "—".to_owned(),
    };
    v.push(("Reamostragem", resample));
    let speed_text = if (speed - 1.0).abs() < 1e-3 {
        "1,0×".to_owned()
    } else if s.preserve {
        format!("{} (tom preservado, WSOLA)", crate::models::speed_label(speed))
    } else {
        format!("{} (o tom acompanha)", crate::models::speed_label(speed))
    };
    v.push(("Velocidade", speed_text));

    let buffer_secs = format!("{:.1} s decodificados", s.buffered.as_secs_f32()).replace('.', ",");
    v.push(("Buffer", buffer_secs));
    let download = match s.source.as_ref().and_then(SourceInfo::download_progress) {
        Some((_, _, true)) => "completo (arquivo temporário)".to_owned(),
        Some((got, Some(total), false)) if total > 0 => {
            format!("{} de {} ({}%)", mb(got), mb(total), (got.saturating_mul(100) / total).min(100))
        }
        Some((got, _, false)) => format!("{} recebidos", mb(got)),
        None if s.source.is_some() => "arquivo do disco".to_owned(),
        None => "—".to_owned(),
    };
    v.push(("Download", download));

    let norm = if !tech.normalize {
        "desligada".to_owned()
    } else {
        match tech.loudness {
            Some(l) => format!(
                "{} LUFS ({}) → {} LUFS · {}",
                format!("{l:.1}").replace('.', ","),
                tech.loudness_source,
                crate::audio::engine::REFERENCE_LUFS as i32,
                db(tech.gain_db)
            ),
            None => format!("sem ajuste ({})", tech.loudness_source),
        }
    };
    v.push(("Normalização", norm));

    let mut proc = vec![if s.eq_on { "EQ ligado".to_owned() } else { "EQ desligado".to_owned() }];
    proc.push(format!("balanço {}", crate::models::balance_label(s.balance)));
    if s.mono {
        proc.push("mono".into());
    }
    v.push(("Processamento", proc.join(" · ")));
    v.push(("Modo Falar", s.duck.map_or_else(|| "desligado".to_owned(), |p| format!("ligado ({p}% do volume)"))));
    if s.fade < 0.999 {
        v.push(("Timer", format!("fade-out em andamento ({}%)", (s.fade.clamp(0.0, 1.0) * 100.0).round() as u32)));
    }
    v
}

/// Desenha o painel no canto superior direito; `true` = fechar.
pub fn show(ctx: &egui::Context, snap: &Snapshot) -> bool {
    let mut close = false;
    let screen = ctx.content_rect();
    let pos = egui::pos2(screen.right() - WIDTH - 16.0, screen.top() + 64.0);
    egui::Area::new(egui::Id::unique("audio-inspector")).order(egui::Order::Foreground).fixed_pos(pos).show(ctx, |ui| {
        egui::Frame::new()
            .fill(theme::window())
            .stroke(egui::Stroke::new(1.0, theme::window_stroke()))
            .corner_radius(10)
            .inner_margin(egui::Margin::same(14))
            .show(ui, |ui| {
                ui.set_width(WIDTH - 28.0);
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new(TITLE).font(theme::font_bold(15.0)).color(theme::text()));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let r = widgets::icon_button(ui, "✖", 13.0, true).on_hover_text("Fechar (I)");
                        r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, CLOSE));
                        if r.clicked() {
                            close = true;
                        }
                    });
                });
                ui.add_space(6.0);
                egui::Grid::new("inspector-grid").num_columns(2).spacing(vec2(12.0, 5.0)).show(ui, |ui| {
                    for (label, value) in rows(snap) {
                        ui.label(egui::RichText::new(label).font(theme::font(13.0)).color(theme::text_dim()));
                        ui.add(egui::Label::new(egui::RichText::new(value).font(theme::font(13.0)).color(theme::text())).wrap());
                        ui.end_row();
                    }
                });
                ui.add_space(4.0);
                ui.painter().text(
                    ui.cursor().min + vec2(0.0, 6.0),
                    Align2::LEFT_TOP,
                    "Dados reais do pipeline; nenhuma URL ou caminho é exibido.",
                    theme::font(12.0),
                    theme::text_dim(),
                );
                ui.add_space(20.0);
            });
    });
    ctx.request_repaint_after(Duration::from_millis(500));
    close
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::controller::Origin;

    fn stream_snapshot() -> Snapshot {
        Snapshot {
            has_track: true,
            state: Some(PlaybackState::Playing),
            tech: Some(TechInfo {
                origin: Origin::Streaming,
                itag: Some(251),
                container: Some("webm".into()),
                bitrate_kbps: Some(135),
                loudness: Some(-9.2),
                loudness_source: "YouTube (endpoint player)",
                gain_db: -4.8,
                normalize: true,
            }),
            source: Some(SourceInfo { codec: "opus".into(), rate: 48_000, channels: 2, bits_per_sample: None, download: None }),
            out_rate: 48_000,
            out_device: "Alto-falantes (Realtek(R) Audio)".into(),
            buffered: Duration::from_millis(2700),
            speed: 1.0,
            preserve: false,
            eq_on: false,
            balance: 0,
            mono: false,
            duck: None,
            fade: 1.0,
        }
    }

    fn value<'a>(rows: &'a [(&'static str, String)], label: &str) -> &'a str {
        rows.iter().find(|(l, _)| *l == label).map(|(_, v)| v.as_str()).unwrap_or_else(|| panic!("sem a linha {label}: {rows:?}"))
    }

    /// v2.0: o exemplo do pedido (Opus 251, 48 kHz, streaming, −14 LUFS, 1,0×) vira
    /// linhas legíveis; mesma taxa = sem reamostragem.
    #[test]
    fn v20_inspector_rows_for_a_stream() {
        let mut s = stream_snapshot();
        // O symphonia 0.6 informa 16 bits no Opus: não aparece (codec com perdas).
        s.source.as_mut().unwrap().bits_per_sample = Some(16);
        let r = rows(&s);
        assert_eq!(value(&r, "Origem"), "Streaming");
        assert_eq!(value(&r, "Formato"), "Opus · itag 251 · WEBM");
        assert_eq!(value(&r, "Arquivo"), "48,0 kHz · estéreo");
        assert!(value(&r, "Saída").starts_with("48,0 kHz · Alto-falantes"));
        assert!(value(&r, "Reamostragem").starts_with("nenhuma"));
        assert_eq!(value(&r, "Velocidade"), "1,0×");
        assert_eq!(value(&r, "Buffer"), "2,7 s decodificados");
        assert_eq!(value(&r, "Normalização"), "-9,2 LUFS (YouTube (endpoint player)) → -14 LUFS · -4,8 dB");
        assert_eq!(value(&r, "Modo Falar"), "desligado");
        assert!(r.iter().all(|(_, v)| !v.contains("http") && !v.contains(":\\")), "nada de URL/caminho: {r:?}");
    }

    /// Arquivo do PC 5.1 em 44,1 kHz numa saída de 48 kHz a 1,5×, com EQ, mono,
    /// balanço, Modo Falar e o fade do timer em andamento.
    #[test]
    fn v20_inspector_rows_for_a_pc_file_with_processing() {
        let mut s = stream_snapshot();
        s.tech = Some(TechInfo {
            origin: Origin::PcFile,
            container: Some("flac".into()),
            loudness: None,
            loudness_source: "sem tags de loudness",
            normalize: true,
            ..Default::default()
        });
        s.source = Some(SourceInfo { codec: "flac".into(), rate: 44_100, channels: 6, bits_per_sample: Some(24), download: None });
        s.speed = 1.5;
        s.eq_on = true;
        s.mono = true;
        s.balance = -30;
        s.duck = Some(20);
        s.fade = 0.42;
        let r = rows(&s);
        assert_eq!(value(&r, "Origem"), "Arquivo do PC");
        assert_eq!(value(&r, "Formato"), "FLAC · FLAC");
        assert_eq!(value(&r, "Arquivo"), "44,1 kHz · 6 canais (mixados para estéreo) · 24 bits");
        assert_eq!(value(&r, "Reamostragem"), "44,1 kHz → 48,0 kHz (Hermite cúbica)");
        assert!(value(&r, "Velocidade").contains("o tom acompanha"));
        assert_eq!(value(&r, "Download"), "arquivo do disco");
        assert_eq!(value(&r, "Normalização"), "sem ajuste (sem tags de loudness)");
        assert_eq!(value(&r, "Processamento"), "EQ ligado · balanço E 30% · mono");
        assert_eq!(value(&r, "Modo Falar"), "ligado (20% do volume)");
        assert_eq!(value(&r, "Timer"), "fade-out em andamento (42%)");
        let idle = rows(&Snapshot::default());
        assert_eq!(idle, vec![("Estado", "Nada tocando".to_owned())]);
    }
}
