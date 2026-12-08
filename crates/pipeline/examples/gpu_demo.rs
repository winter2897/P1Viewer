//! Visual check of `pipeline::gpu`: an IIQ preview through the live shader, with
//! a slider for every adjustment, scroll-zoom (about the cursor) and drag-pan.
//!
//!   cargo run -p pipeline --example gpu_demo --release [-- file.IIQ]
//!
//! Automation (env vars): RAWSIGHT_ADJ='{"exposure":1}' initial adjustments (JSON);
//! RAWSIGHT_VIEW=scale,turns fixed zoom (1.0 = 100%) and quarter turns;
//! RAWSIGHT_EDIT_CROP=1 show the uncropped image with the crop drawn as an overlay;
//! RAWSIGHT_BIG=1 upscale to 11664x8750 U16 (RAW-size upload test);
//! RAWSIGHT_BENCH=1 animate sliders for 300 frames and print frame times;
//! RAWSIGHT_SHOT=out.png save a window screenshot, export the same adjustments at the
//! displayed size next to it, print the difference, quit.

use pipeline::gpu::{self, ImageId, View};
use pipeline::{Adjustments, ExportFormat};
use std::sync::{Arc, Mutex};
use std::time::Instant;

const DEFAULT: &str = "/Users/haiquan/UDT/PhaseOne/P1/100PHASE/P0041706.IIQ";
const ID: ImageId = ImageId(1);

fn main() -> eframe::Result {
    let path = std::env::args().nth(1).unwrap_or(DEFAULT.into());
    let mut img = iiq::read_preview(&path).expect("read preview");
    if std::env::var_os("RAWSIGHT_BIG").is_some() {
        let buf = image::DynamicImage::ImageRgb8(image::RgbImage::from_raw(img.width, img.height, match img.pixels {
            iiq::Pixels::U8(v) => v,
            _ => unreachable!(),
        }).unwrap());
        let big = buf.resize_exact(11664, 8750, image::imageops::FilterType::Triangle).into_rgb16();
        img = iiq::Image { width: 11664, height: 8750, pixels: iiq::Pixels::U16(big.into_raw()) };
    }
    let adj: Adjustments = std::env::var("RAWSIGHT_ADJ").ok().map(|s| serde_json::from_str(&s).expect("RAWSIGHT_ADJ json")).unwrap_or_default();
    let opts = eframe::NativeOptions {
        renderer: eframe::Renderer::Wgpu,
        wgpu_options: gpu::wgpu_configuration(),
        viewport: egui::ViewportBuilder::default().with_inner_size([1500.0, 950.0]).with_title("gpu_demo"),
        ..Default::default()
    };
    eframe::run_native(
        "gpu_demo",
        opts,
        Box::new(move |cc| {
            let rs = cc.wgpu_render_state.clone().expect("wgpu renderer");
            gpu::init(&rs);
            let t = Instant::now();
            gpu::upload(&rs, ID, &img);
            eprintln!("upload {}x{}: {:?}", img.width, img.height, t.elapsed());
            let mids = [0.5; 4];
            let v: Vec<f32> = std::env::var("RAWSIGHT_VIEW").unwrap_or_default().split(',').filter_map(|s| s.parse().ok()).collect();
            Ok(Box::new(Demo {
                rs,
                img,
                adj,
                mids,
                lut: String::new(),
                scale: v.first().copied(),
                offset: egui::Vec2::ZERO,
                turns: v.get(1).copied().unwrap_or(0.0) as u8,
                frame: 0,
                last: Instant::now(),
                times: Vec::new(),
                shot: std::env::var("RAWSIGHT_SHOT").ok(),
                shot_img: Arc::new(Mutex::new(None)),
                shot_rect: egui::Rect::NOTHING,
                bench: std::env::var_os("RAWSIGHT_BENCH").is_some(),
                edit_crop: std::env::var_os("RAWSIGHT_EDIT_CROP").is_some(),
            }))
        }),
    )
}

struct Demo {
    rs: egui_wgpu::RenderState,
    img: iiq::Image,
    adj: Adjustments,
    mids: [f32; 4],
    lut: String,
    scale: Option<f32>,
    offset: egui::Vec2,
    turns: u8,
    frame: u32,
    last: Instant,
    times: Vec<f32>,
    shot: Option<String>,
    shot_img: Arc<Mutex<Option<Arc<egui::ColorImage>>>>,
    shot_rect: egui::Rect,
    bench: bool,
    edit_crop: bool,
}

impl eframe::App for Demo {
    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        let now = Instant::now();
        self.times.push((now - self.last).as_secs_f32() * 1000.0);
        self.last = now;
        self.frame += 1;
        egui::Panel::right("adj").default_size(330.0).show(ui, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| self.controls(ui));
        });
        egui::CentralPanel::no_frame().show(ui, |ui| self.canvas(ui));
        self.automate(ui.ctx());
    }
}

impl Demo {
    fn controls(&mut self, ui: &mut egui::Ui) {
        let a = &mut self.adj;
        ui.heading("Adjustments");
        let s = |ui: &mut egui::Ui, v: &mut f32, r: std::ops::RangeInclusive<f32>, name: &str| {
            ui.add(egui::Slider::new(v, r).text(name));
        };
        s(ui, &mut a.exposure, -5.0..=5.0, "Exposure EV");
        s(ui, &mut a.shadows, 0.0..=200.0, "Shadows %");
        s(ui, &mut a.highlights, 0.0..=200.0, "Highlights %");
        s(ui, &mut a.temperature, -100.0..=100.0, "Temperature");
        s(ui, &mut a.tint, -100.0..=100.0, "Tint");
        s(ui, &mut a.hue, -180.0..=180.0, "Hue °");
        s(ui, &mut a.saturation, 0.0..=200.0, "Saturation %");
        s(ui, &mut a.brightness, 0.0..=200.0, "Brightness %");
        s(ui, &mut a.contrast, 0.0..=200.0, "Contrast %");
        s(ui, &mut a.angle, -45.0..=45.0, "Straighten °");
        s(ui, &mut a.perspective_h, -30.0..=30.0, "Perspective H");
        s(ui, &mut a.perspective_v, -30.0..=30.0, "Perspective V");
        let mut on = a.crop.is_some();
        ui.horizontal(|ui| {
            ui.checkbox(&mut on, "Crop");
            ui.checkbox(&mut self.edit_crop, "edit (overlay on uncropped)");
        });
        if on != a.crop.is_some() {
            a.crop = on.then_some([0.1, 0.1, 0.9, 0.9]);
            self.scale = None;
        }
        if let Some(c) = &mut a.crop {
            for (v, name) in c.iter_mut().zip(["Crop x0", "Crop y0", "Crop x1", "Crop y1"]) {
                s(ui, v, 0.0..=1.0, name);
            }
        }
        ui.horizontal(|ui| {
            ui.label("LUT");
            if ui.text_edit_singleline(&mut self.lut).changed() {
                a.lut = (!self.lut.is_empty()).then(|| self.lut.clone().into());
            }
        });
        s(ui, &mut a.lut_strength, 0.0..=100.0, "LUT strength %");
        ui.label("Curves (y at x = 0.5)");
        for (i, name) in ["All", "R", "G", "B"].into_iter().enumerate() {
            if ui.add(egui::Slider::new(&mut self.mids[i], 0.0..=1.0).text(name)).changed() {
                let c = &mut a.curves;
                let ch = [&mut c.master, &mut c.red, &mut c.green, &mut c.blue];
                *ch.into_iter().nth(i).unwrap() = if self.mids[i] == 0.5 { vec![[0.0, 0.0], [1.0, 1.0]] } else { vec![[0.0, 0.0], [0.5, self.mids[i]], [1.0, 1.0]] };
            }
        }
        ui.horizontal(|ui| {
            if ui.button("Reset").clicked() {
                *a = Adjustments::default();
                self.mids = [0.5; 4];
                self.lut.clear();
            }
            if ui.button("Fit").clicked() {
                self.scale = None;
                self.offset = egui::Vec2::ZERO;
            }
            if ui.button("100%").clicked() {
                self.scale = Some(1.0);
            }
            if ui.button("⟳ 90°").clicked() {
                self.turns = (self.turns + 1) % 4;
                self.scale = None;
            }
        });
        if ui.button("Export JPEG (q 92, 4000 px)").clicked() {
            let out = std::env::temp_dir().join("gpu_demo_export.jpg");
            let t = Instant::now();
            let r = pipeline::export(&self.img, &self.adj, &out, ExportFormat::Jpeg { quality: 92 }, Some(4000));
            eprintln!("export {} -> {r:?} in {:?}", out.display(), t.elapsed());
        }
        ui.separator();
        if let Some(h) = gpu::histogram(&self.rs, ID).filter(|_| std::env::var_os("RAWSIGHT_NOHIST").is_none()) {
            let (r, p) = ui.allocate_painter(egui::vec2(256.0, 90.0), egui::Sense::hover());
            p.rect_filled(r.rect, 2.0, egui::Color32::from_gray(20));
            let peak = h.iter().flat_map(|c| c[2..254].iter()).copied().max().unwrap_or(1).max(1) as f32;
            for (c, col) in h.iter().zip([egui::Color32::RED, egui::Color32::GREEN, egui::Color32::LIGHT_BLUE]) {
                let pts = (0..256).map(|i| egui::pos2(r.rect.left() + i as f32, r.rect.bottom() - (c[i] as f32 / peak).min(1.0) * 88.0)).collect();
                p.add(egui::Shape::line(pts, egui::Stroke::new(1.0, col)));
            }
        }
        let n = self.times.len().min(120);
        let recent = &self.times[self.times.len() - n..];
        ui.label(format!("frame interval: avg {:.1} ms over {n} frames", recent.iter().sum::<f32>() / n.max(1) as f32));
    }

    fn canvas(&mut self, ui: &mut egui::Ui) {
        let (rect, resp) = ui.allocate_exact_size(ui.available_size(), egui::Sense::drag());
        // While editing, paint uncropped; the crop rect maps 1:1 onto that image's uv.
        let shown = Adjustments { crop: if self.edit_crop { None } else { self.adj.crop }, ..self.adj.clone() };
        let size = pipeline::output_size(self.img.width, self.img.height, &shown);
        let fit = View { scale: 1.0, offset: egui::Vec2::ZERO, quarter_turns: self.turns }.image_rect(rect, size);
        let scale = self.scale.unwrap_or((rect.width() / fit.width()).min(rect.height() / fit.height())); // None = fit
        if let Some(pos) = resp.hover_pos() {
            let (scroll, pinch) = ui.input(|i| (i.smooth_scroll_delta.y, i.zoom_delta()));
            let f = pinch * (scroll * 0.003).exp();
            if f != 1.0 {
                let rel = pos - rect.center();
                self.offset = (self.offset - rel) * f + rel;
                self.scale = Some(scale * f);
            }
        }
        self.offset += resp.drag_delta();
        let view = View { scale: self.scale.unwrap_or(scale), offset: self.offset, quarter_turns: self.turns };
        ui.painter().rect_filled(rect, 0.0, egui::Color32::BLACK);
        gpu::paint(ui, rect, ID, view, &shown);
        if let (true, Some([x0, y0, x1, y1])) = (self.edit_crop, self.adj.crop) {
            let pts = [(x0, y0), (x1, y0), (x1, y1), (x0, y1)].map(|(u, v)| view.uv_to_screen(rect, size, egui::pos2(u, v))).to_vec();
            ui.painter().with_clip_rect(rect).add(egui::Shape::closed_line(pts, egui::Stroke::new(2.0, egui::Color32::YELLOW)));
        }
        ui.painter().text(rect.left_top() + egui::vec2(8.0, 8.0), egui::Align2::LEFT_TOP, format!("{:.0}%", view.scale * 100.0), egui::FontId::proportional(13.0), egui::Color32::WHITE);
        self.shot_rect = view.image_rect(rect, size);
    }

    fn automate(&mut self, ctx: &egui::Context) {
        if self.bench {
            let t = self.frame as f32 * 0.05;
            self.adj.exposure = t.sin() * 1.5;
            self.adj.angle = (t * 0.7).sin() * 10.0;
            self.adj.saturation = 100.0 + (t * 1.3).sin() * 60.0;
            ctx.request_repaint();
            if self.frame == 330 {
                let mut v = self.times[30..].to_vec();
                v.sort_by(f32::total_cmp);
                eprintln!("bench: {} frames, avg {:.2} ms, p50 {:.2}, p95 {:.2}, max {:.2}", v.len(), v.iter().sum::<f32>() / v.len() as f32, v[v.len() / 2], v[v.len() * 95 / 100], v[v.len() - 1]);
                self.bench = false;
                if self.shot.is_none() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
            return;
        }
        let Some(out) = self.shot.clone() else { return };
        ctx.request_repaint();
        if self.frame == 20 {
            let slot = self.shot_img.clone();
            ctx.request_screenshot(move |img| *slot.lock().unwrap() = Some(img));
        }
        let Some(shot) = self.shot_img.lock().unwrap().take() else { return };
        let [w, h] = shot.resolution();
        let rgba: Vec<u8> = shot.pixels().iter().flat_map(|c| c.to_array()).collect();
        let full = image::RgbaImage::from_raw(w as u32, h as u32, rgba).unwrap();
        full.save(&out).unwrap();
        let ppp = ctx.pixels_per_point();
        let r = self.shot_rect;
        let (x0, y0) = ((r.min.x * ppp).round() as u32, (r.min.y * ppp).round() as u32);
        let (cw, ch) = ((r.width() * ppp).round() as u32, (r.height() * ppp).round() as u32);
        let crop = image::imageops::crop_imm(&full, x0, y0, cw.min(w as u32 - x0), ch.min(h as u32 - y0)).to_image();
        crop.save(format!("{out}.gpu.png")).unwrap();
        let exp = format!("{out}.export.png");
        pipeline::export(&self.img, &self.adj, std::path::Path::new(&exp), ExportFormat::Png, Some(cw.max(ch))).unwrap();
        let e = image::open(&exp).unwrap().into_rgb8();
        let (ew, eh) = e.dimensions();
        let crop = image::DynamicImage::ImageRgba8(crop).resize_exact(ew, eh, image::imageops::FilterType::Triangle).into_rgb8();
        let mut diffs = Vec::new();
        for y in 2..eh.saturating_sub(2) {
            for x in 2..ew.saturating_sub(2) {
                let g = crop.get_pixel(x, y);
                let c = e.get_pixel(x, y);
                diffs.extend((0..3).map(|k| (g[k] as i32 - c[k] as i32).unsigned_abs()));
            }
        }
        diffs.sort();
        let mean = diffs.iter().map(|&d| d as f64).sum::<f64>() / diffs.len().max(1) as f64;
        eprintln!(
            "compare gpu {cw}x{ch} (resized) vs export {ew}x{eh}: mean |diff| {mean:.2}, p50 {}, p99 {}, max {}",
            diffs[diffs.len() / 2], diffs[diffs.len() * 99 / 100], diffs[diffs.len() - 1]
        );
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }
}
