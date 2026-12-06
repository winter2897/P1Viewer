//! P1Viewer app shell. Owner: UI session. STUB: empty window.

fn main() -> eframe::Result {
    let opts = eframe::NativeOptions {
        renderer: eframe::Renderer::Wgpu,
        viewport: egui::ViewportBuilder::default().with_inner_size([1400.0, 900.0]).with_title("P1Viewer"),
        ..Default::default()
    };
    eframe::run_native(
        "P1Viewer",
        opts,
        Box::new(|cc| {
            if let Some(rs) = cc.wgpu_render_state.as_ref() {
                pipeline::gpu::init(rs);
            }
            Ok(Box::new(App))
        }),
    )
}

struct App;

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        ui.label("P1Viewer");
    }
}
