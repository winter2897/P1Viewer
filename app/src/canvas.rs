//! ALL image drawing goes through this module. Its functions mirror
//! `pipeline::gpu::{init, upload, release, paint}` so the CTO can swap the
//! egui-texture fallback below for the GPU pipeline by editing only this file.
//!
//! Fallback limitations (gone once `pipeline::gpu` lands): `adj` is ignored,
//! no mipmaps (the app only shows the RAW texture when it is magnified, so
//! that's fine), images larger than egui-wgpu's 8192 px texture limit are tiled.

use pipeline::gpu::{ImageId, View};
use pipeline::Adjustments;
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

/// Under egui-wgpu's default 8192 limit; 11664x8750 RAW = 3x3 tiles.
const TILE: usize = 4096;

struct Tex {
    size: egui::Vec2,
    /// (pixel rect inside the image, texture)
    tiles: Vec<(egui::Rect, egui::TextureHandle)>,
}

static CTX: OnceLock<egui::Context> = OnceLock::new();
static TEX: Mutex<Option<HashMap<ImageId, Tex>>> = Mutex::new(None);

pub fn init(cc: &eframe::CreationContext) {
    let _ = CTX.set(cc.egui_ctx.clone());
    if let Some(rs) = cc.wgpu_render_state.as_ref() {
        pipeline::gpu::init(rs);
    }
}

/// Upload (or replace) `id`. Safe to call from worker threads.
pub fn upload(id: ImageId, img: &iiq::Image) {
    let Some(ctx) = CTX.get() else { return };
    let (w, h) = (img.width as usize, img.height as usize);
    let mut tiles = Vec::new();
    for ty in (0..h).step_by(TILE) {
        for tx in (0..w).step_by(TILE) {
            let (tw, th) = (TILE.min(w - tx), TILE.min(h - ty));
            let mut px = Vec::with_capacity(tw * th);
            for y in ty..ty + th {
                let row = (y * w + tx) * 3;
                match &img.pixels {
                    iiq::Pixels::U8(p) => px.extend(p[row..row + tw * 3].chunks_exact(3).map(|c| egui::Color32::from_rgb(c[0], c[1], c[2]))),
                    iiq::Pixels::U16(p) => px.extend(
                        p[row..row + tw * 3].chunks_exact(3).map(|c| egui::Color32::from_rgb((c[0] >> 8) as u8, (c[1] >> 8) as u8, (c[2] >> 8) as u8)),
                    ),
                }
            }
            let tex = ctx.load_texture(format!("img{}-{tx}-{ty}", id.0), egui::ColorImage::new([tw, th], px), egui::TextureOptions::LINEAR);
            tiles.push((egui::Rect::from_min_size(egui::pos2(tx as f32, ty as f32), egui::vec2(tw as f32, th as f32)), tex));
        }
    }
    let tex = Tex { size: egui::vec2(w as f32, h as f32), tiles };
    TEX.lock().unwrap().get_or_insert_with(HashMap::new).insert(id, tex);
}

pub fn release(id: ImageId) {
    if let Some(m) = TEX.lock().unwrap().as_mut() {
        m.remove(&id);
    }
}

/// Draw `id` into `rect`. `view.scale` is in screen points per pixel of *this* image.
pub fn paint(ui: &mut egui::Ui, rect: egui::Rect, id: ImageId, view: View, adj: &Adjustments) {
    let _ = adj; // ponytail: fallback ignores adjustments; pipeline::gpu applies them.
    let guard = TEX.lock().unwrap();
    let Some(t) = guard.as_ref().and_then(|m| m.get(&id)) else { return };
    let painter = ui.painter_at(rect);
    for (px, tex) in &t.tiles {
        paint_quad(&painter, rect, t.size, *px, tex.id(), view);
    }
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
