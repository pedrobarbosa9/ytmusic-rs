//! Interface nativa (eframe/egui, renderer glow) em modo escuro.

mod actions;
mod app;
mod dialogs;
mod login;
mod pages;
mod panel;
mod player_bar;
mod queue;
mod router;
mod search_bar;
mod sidebar;
mod soak;
mod theme;
mod thumbs;
mod widgets;

pub use app::StartOptions;

pub fn run(opts: StartOptions) -> anyhow::Result<()> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("ytm-rt")
        .enable_all()
        .build()?;

    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("YT Music")
            .with_inner_size([1200.0, 740.0])
            .with_min_inner_size([900.0, 560.0]),
        renderer: eframe::Renderer::Glow,
        vsync: true,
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
