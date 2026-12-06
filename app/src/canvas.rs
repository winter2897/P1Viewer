//! ALL image drawing goes through this module: images go to `pipeline::gpu`
//! (Metal texture + mipmaps + live adjustments shader); thumbnails placeholders
//! stay plain egui textures.

use pipeline::gpu::{ImageId, View};
use pipeline::Adjustments;
use std::sync::OnceLock;

static RS: OnceLock<egui_wgpu::RenderState> = OnceLock::new();

pub fn init(cc: &eframe::CreationContext) {
    if let Some(rs) = cc.wgpu_render_state.as_ref() {
        pipeline::gpu::init(rs);
        let _ = RS.set(rs.clone());
    }
}

/// Upload (or replace) `id`. Safe to call from worker threads.
pub fn upload(id: ImageId, img: &iiq::Image) {
    if let Some(rs) = RS.get() {
        pipeline::gpu::upload(rs, id, img);
    }
}

pub use pipeline::gpu::Prepared;

/// Any thread: pack `img` for the GPU (never submits). None without a wgpu renderer.
pub fn prepare(img: &iiq::Image) -> Option<Prepared> {
    Some(pipeline::gpu::prepare(RS.get()?, img))
}

/// UI thread only: next upload slice of `p`; true once `id` is drawable.
pub fn commit(id: ImageId, p: &mut Prepared) -> bool {
    RS.get().is_none_or(|rs| pipeline::gpu::commit(rs, id, p))
}

pub fn release(id: ImageId) {
    if let Some(rs) = RS.get() {
        pipeline::gpu::release(rs, id);
    }
}

/// Draw `id` into `rect`. `view.scale` is in screen points per pixel of *this* image.
pub fn paint(ui: &mut egui::Ui, rect: egui::Rect, id: ImageId, view: View, adj: &Adjustments) {
    pipeline::gpu::paint(ui, rect, id, view, adj);
}

/// RGB histogram of what was last painted for `id` (lags the paint by one frame: the
/// pipeline records the adjustments when the paint callback runs).
pub fn histogram(id: ImageId) -> Option<[[u32; 256]; 3]> {
    pipeline::gpu::histogram(RS.get()?, id)
}

/// Draw a plain egui texture (thumbnail placeholder) with the same transform,
/// `size` being the full image size the view refers to.
pub fn paint_placeholder(ui: &mut egui::Ui, rect: egui::Rect, tex: egui::TextureId, size: egui::Vec2, view: View) {
    paint_quad(&ui.painter_at(rect), rect, size, egui::Rect::from_min_size(egui::Pos2::ZERO, size), tex, view);
}

/// Image-pixel -> screen transform shared by everything drawn on the canvas.
pub fn to_screen(rect: egui::Rect, size: egui::Vec2, view: View, p: egui::Pos2) -> egui::Pos2 {
    let v = (p.to_vec2() - size / 2.0) * view.scale;
    let v = match view.quarter_turns % 4 {
        0 => v,
        1 => egui::vec2(-v.y, v.x),
        2 => -v,
        _ => egui::vec2(v.y, -v.x),
    };
    rect.center() + view.offset + v
}

fn paint_quad(painter: &egui::Painter, rect: egui::Rect, size: egui::Vec2, px: egui::Rect, tex: egui::TextureId, view: View) {
    let mut mesh = egui::Mesh::with_texture(tex);
    let corners = [px.left_top(), px.right_top(), px.right_bottom(), px.left_bottom()];
    let uvs = [egui::pos2(0.0, 0.0), egui::pos2(1.0, 0.0), egui::pos2(1.0, 1.0), egui::pos2(0.0, 1.0)];
    for (c, uv) in corners.into_iter().zip(uvs) {
        mesh.vertices.push(egui::epaint::Vertex { pos: to_screen(rect, size, view, c), uv, color: egui::Color32::WHITE });
    }
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    painter.add(mesh);
}

