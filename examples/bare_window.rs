//! Linha de base de memória: janela eframe vazia com o mesmo renderer do app.
//! Mostra quanto do consumo vem do driver de vídeo e não do app:
//! `cargo run --release --example bare_window`
struct Bare;
impl eframe::App for Bare {
    fn update(&mut self, ctx: &eframe::egui::Context, _: &mut eframe::Frame) {
        eframe::egui::CentralPanel::default().show(ctx, |ui| ui.label("vazio"));
    }
}
fn main() -> eframe::Result {
    let opts = eframe::NativeOptions { renderer: eframe::Renderer::Glow, ..Default::default() };
    eframe::run_native("bare", opts, Box::new(|_| Ok(Box::new(Bare))))
}
