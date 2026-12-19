//! Interface nativa (eframe/egui, renderer glow) em modo escuro.

mod actions;
mod app;
mod clip_hunt;
mod dialogs;
mod likes;
mod login;
mod lyrics_view;
mod mini;
mod inspector;
mod now_playing;
mod pages;
mod palette;
mod panel;
#[cfg(test)]
mod phase4_tests;
#[cfg(test)]
mod v11_tests;
#[cfg(test)]
mod v112_tests;
#[cfg(test)]
mod v113_tests;
#[cfg(test)]
mod v12_tests;
#[cfg(test)]
mod v132_tests;
#[cfg(test)]
mod v133_tests;
#[cfg(test)]
mod v15_tests;
#[cfg(test)]
mod v16_tests;
#[cfg(test)]
mod v210_tests;
mod player_bar;
mod queue;
mod router;
mod search_bar;
mod settings;
pub(crate) mod shots;
mod sidebar;
mod soak;
mod song_request;
pub(crate) mod theme;
pub(crate) mod thumbs;
mod widgets;

pub use app::StartOptions;
#[cfg(test)]
pub(crate) use app::{NODE_DOWNLOAD, YTDLP_RELEASES};

/// Cor de destaque (RGB) para o ícone da bandeja/janela.
pub fn accent_rgb() -> [u8; 3] {
    let c = theme::accent();
    [c.r(), c.g(), c.b()]
}

pub fn run(opts: StartOptions) -> anyhow::Result<()> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("ytm-rt")
        .enable_all()
        .build()?;

    let mut viewport = eframe::egui::ViewportBuilder::default()
        .with_title("YT Music")
        .with_inner_size([1200.0, 740.0])
        .with_min_inner_size([900.0, 560.0])
        .with_icon(eframe::egui::IconData { rgba: crate::os::window::icon_rgba(64), width: 64, height: 64 });
    if opts.start_in_tray {
        // `--tray` (autostart): nasce invisível e vai direto para a bandeja no 1º frame.
        viewport = viewport.with_visible(false);
    }
    if opts.shots_dir.is_some() {
        // Capturas em 2560×1440 num monitor menor: o Windows limita o tamanho
        // máximo da janela à tela, a menos que o app informe um máximo.
        viewport = viewport.with_max_inner_size([4096.0, 4096.0]);
    }
    let options = eframe::NativeOptions {
        viewport,
        renderer: eframe::Renderer::Glow,
        multisampling: 0,
        depth_buffer: 0,
        stencil_buffer: 0,
        ..Default::default()
    };

    eframe::run_native(
        "ytmusic-rs",
        options,
        Box::new(move |cc| {
            theme::install(&cc.egui_ctx);
            Ok(Box::new(app::YtmApp::new(cc, rt, opts)))
        }),
    )
    .map_err(|e| anyhow::anyhow!("falha na interface: {e}"))
}
