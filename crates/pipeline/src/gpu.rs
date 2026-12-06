//! Live GPU view: image texture + adjustments shader, drawn inside an egui
//! paint callback. Owner: pipeline session. STUB: paints nothing.

use crate::Adjustments;
use egui_wgpu::RenderState;

/// How the image sits in the canvas rect. The app owns zoom/pan; this only draws.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    /// Screen points per image pixel (1.0 = 100%).
    pub scale: f32,
    /// Image centre relative to canvas centre, in screen points.
    pub offset: egui::Vec2,
    /// Clockwise quarter turns, 0..=3 (display rotation, not an adjustment).
    pub quarter_turns: u8,
}

/// Handle to one uploaded image on the GPU. Cheap to clone.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ImageId(pub u64);

/// Call once after eframe starts (`cc.wgpu_render_state`).
pub fn init(rs: &RenderState) {
    let _ = rs;
}

/// Upload (or replace) the pixels for `id`. 11664x8750 fits one Metal texture.
pub fn upload(rs: &RenderState, id: ImageId, img: &iiq::Image) {
    let _ = (rs, id, img);
}

/// Free GPU memory for `id`.
pub fn release(rs: &RenderState, id: ImageId) {
    let _ = (rs, id);
}

/// Draw `id` into `rect` with `view` and `adj`.
pub fn paint(ui: &mut egui::Ui, rect: egui::Rect, id: ImageId, view: View, adj: &Adjustments) {
    let _ = (ui, rect, id, view, adj);
}

/// RGB histogram (256 bins x 3) of what is currently displayed for `id`.
pub fn histogram(rs: &RenderState, id: ImageId) -> Option<[[u32; 256]; 3]> {
    let _ = (rs, id);
    None
}
