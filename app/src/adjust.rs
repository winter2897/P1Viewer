//! Right-hand Adjustments panel (docs/ui-reference.webp): edits a
//! `pipeline::Adjustments`; the app owns Apply (sidecar) / Cancel (revert).

use crate::app::{semibold, BLUE};
use egui::{pos2, vec2, Color32, FontId, Id, Rect, Sense, Stroke, Ui};
use egui_phosphor::regular as ph;
use pipeline::Adjustments;
use std::ops::RangeInclusive;

pub const WIDTH: f32 = 272.0;
const PAD: f32 = 12.0;
const DIM: Color32 = Color32::from_gray(150);

#[derive(Default)]
pub struct AdjustUi {
    pub channel: usize,
    /// Show the original (paint with identity adjustments).
    pub compare: bool,
    preset: String,
    new_preset: String,
}

pub enum Action {
    Apply,
    Cancel,
    Toast(String),
}

pub fn show(ui: &mut Ui, st: &mut AdjustUi, adj: &mut Adjustments, hist: Option<&[[u32; 256]; 3]>) -> Option<Action> {
    let mut act = None;
    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);

    // Header: title + Cancel / Apply
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 44.0), Sense::hover());
    ui.painter().text(pos2(r.left() + PAD, r.center().y), egui::Align2::LEFT_CENTER, "Adjustments", semibold(13.0), Color32::WHITE);
    let apply = Rect::from_center_size(pos2(r.right() - PAD - 34.0, r.center().y), vec2(66.0, 26.0));
    let cancel = apply.translate(vec2(-74.0, 0.0));
    if pill(ui, cancel, "Cancel", Color32::from_white_alpha(28)).clicked() {
        act = Some(Action::Cancel);
    }
    if pill(ui, apply, "Apply", BLUE).clicked() {
        act = Some(Action::Apply);
    }

    if let Some(h) = hist {
        ui.horizontal(|ui| {
            ui.add_space(PAD);
            ui.vertical(|ui| {
                ui.set_width(WIDTH - 2.0 * PAD);
                histogram(ui, h);
            });
        });
        ui.add_space(4.0);
    }

    // Presets: [None ⇅] + (presets never carry the crop: it belongs to one image)
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::hover());
    ui.painter().text(pos2(r.left() + PAD, r.center().y), egui::Align2::LEFT_CENTER, "Presets:", FontId::proportional(11.5), DIM);
    let field = Rect::from_min_max(pos2(r.left() + 68.0, r.top() + 5.0), pos2(r.right() - 36.0, r.bottom() - 5.0));
    let label = if st.preset.is_empty() { "None" } else { &st.preset };
    let resp = dropdown(ui, field, label);
    egui::Popup::menu(&resp).show(|ui| {
        if ui.button("None").clicked() {
            st.preset.clear();
            *adj = Adjustments { crop: adj.crop, ..Default::default() };
        }
        for name in pipeline::list_presets() {
            if ui.button(&name).clicked() {
                match pipeline::load_preset(&name) {
                    Ok(a) => {
                        *adj = Adjustments { crop: adj.crop, ..a };
                        st.preset = name;
                    }
                    Err(e) => act = Some(Action::Toast(format!("Preset: {e}"))),
                }
            }
        }
    });
    let plus = icon_button(ui, Rect::from_center_size(pos2(r.right() - 18.0, r.center().y), vec2(24.0, 24.0)), ph::PLUS, "Save as preset");
    egui::Popup::menu(&plus).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
        ui.label("Preset name");
        ui.text_edit_singleline(&mut st.new_preset);
        if ui.button("Save").clicked() && !st.new_preset.trim().is_empty() {
            let name = st.new_preset.trim().to_string();
            act = Some(Action::Toast(match pipeline::save_preset(&name, &Adjustments { crop: None, ..adj.clone() }) {
                Ok(()) => {
                    st.preset = name.clone();
                    format!("Saved preset “{name}”")
                }
                Err(e) => format!("Preset: {e}"),
            }));
            ui.close();
        }
    });

    egui::ScrollArea::vertical().auto_shrink([false, true]).show(ui, |ui| {
        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
        let pct = |v: f32| format!("{v:.0}%");
        let deg = |v: f32| format!("{v:.0}°");
        let num = |v: f32| format!("{v:.0}");
        let ev = |v: f32| if v.abs() < 0.005 { "0 EV".into() } else { format!("{v:+.2} EV") };

        section(ui, "Exposure");
        slider(ui, "Exposure", &mut adj.exposure, -5.0..=5.0, 0.0, 0.05, ev, Some((ph::SUN_DIM, ph::SUN)));
        slider(ui, "Shadows", &mut adj.shadows, 0.0..=200.0, 100.0, 1.0, pct, None);
        slider(ui, "Highlights", &mut adj.highlights, 0.0..=200.0, 100.0, 1.0, pct, None);

        section(ui, "Temperature");
        slider(ui, "Color Temperature", &mut adj.temperature, -100.0..=100.0, 0.0, 1.0, num, Some((ph::SUN, ph::MOON)));
        slider(ui, "Tint", &mut adj.tint, -100.0..=100.0, 0.0, 1.0, num, None);

        section(ui, "Hue, Saturation, Brightness");
        slider(ui, "Hue", &mut adj.hue, -180.0..=180.0, 0.0, 1.0, deg, None);
        slider(ui, "Saturation", &mut adj.saturation, 0.0..=200.0, 100.0, 1.0, pct, None);
        slider(ui, "Brightness", &mut adj.brightness, 0.0..=200.0, 100.0, 1.0, pct, Some((ph::SUN_DIM, ph::SUN)));
        slider(ui, "Contrast", &mut adj.contrast, 0.0..=200.0, 100.0, 1.0, pct, Some((ph::CIRCLE, ph::CIRCLE_HALF)));

        section(ui, "Straighten Horizon");
        slider(ui, "Angle", &mut adj.angle, -45.0..=45.0, 0.0, 0.1, |v| format!("{v:.1}°"), Some((ph::ARROW_COUNTER_CLOCKWISE, ph::ARROW_CLOCKWISE)));

        section(ui, "Perspective Correction");
        slider(ui, "Horizontal", &mut adj.perspective_h, -30.0..=30.0, 0.0, 0.5, deg, Some((ph::ARROWS_OUT_LINE_HORIZONTAL, ph::ARROWS_OUT_LINE_HORIZONTAL)));
        slider(ui, "Vertical", &mut adj.perspective_v, -30.0..=30.0, 0.0, 0.5, deg, Some((ph::ARROWS_OUT_LINE_VERTICAL, ph::ARROWS_OUT_LINE_VERTICAL)));

        section(ui, "LUT Filters");
        lut_row(ui, adj);
        slider(ui, "Strength", &mut adj.lut_strength, 0.0..=100.0, 100.0, 1.0, pct, None);

        section(ui, "Color curve");
        curves(ui, st, adj);

        // Compare with original (Pixea reference)
        let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 36.0), Sense::click());
        let sw = Rect::from_center_size(pos2(r.left() + PAD + 13.0, r.center().y), vec2(26.0, 15.0));
        ui.painter().rect_filled(sw, 7.5, if st.compare { BLUE } else { Color32::from_white_alpha(40) });
        let knob_x = if st.compare { sw.right() - 7.5 } else { sw.left() + 7.5 };
        ui.painter().circle_filled(pos2(knob_x, sw.center().y), 6.0, Color32::WHITE);
        ui.painter().text(pos2(sw.right() + 10.0, r.center().y), egui::Align2::LEFT_CENTER, "Compare with original", semibold(11.5), Color32::WHITE);
        if resp.clicked() {
            st.compare = !st.compare;
        }
    });
    act
}

fn pill(ui: &mut Ui, r: Rect, text: &str, fill: Color32) -> egui::Response {
    let resp = ui.interact(r, Id::unique(("pill", text)), Sense::click());
    let fill = if resp.hovered() { fill.gamma_multiply(1.25) } else { fill };
    ui.painter().rect_filled(r, r.height() / 2.0, fill);
    ui.painter().text(r.center(), egui::Align2::CENTER_CENTER, text, semibold(12.5), Color32::WHITE);
    resp
}

pub fn dropdown(ui: &mut Ui, r: Rect, text: &str) -> egui::Response {
    let resp = ui.interact(r, Id::unique(("dropdown", r.min.y as i32)), Sense::click());
    ui.painter().rect_filled(r, 6.0, Color32::from_black_alpha(if resp.hovered() { 90 } else { 60 }));
    ui.painter().text(pos2(r.left() + 10.0, r.center().y), egui::Align2::LEFT_CENTER, text, FontId::proportional(12.0), Color32::WHITE);
    ui.painter().text(pos2(r.right() - 9.0, r.center().y), egui::Align2::RIGHT_CENTER, ph::CARET_UP_DOWN, FontId::proportional(11.0), DIM);
    resp
}

pub fn icon_button(ui: &mut Ui, r: Rect, icon: &str, tip: &str) -> egui::Response {
    let resp = ui.interact(r, Id::unique(("icon", icon, r.min.x as i32, r.min.y as i32)), Sense::click()).on_hover_text(tip);
    if resp.hovered() {
        ui.painter().rect_filled(r, 6.0, Color32::from_white_alpha(22));
    }
    ui.painter().text(r.center(), egui::Align2::CENTER_CENTER, icon, FontId::proportional(15.0), Color32::from_gray(220));
    resp
}

pub fn section(ui: &mut Ui, title: &str) {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::hover());
    ui.painter().rect_filled(r, 0.0, Color32::from_white_alpha(9));
    ui.painter().hline(r.x_range(), r.bottom(), Stroke::new(1.0, Color32::from_black_alpha(60)));
    ui.painter().text(pos2(r.left() + PAD, r.center().y), egui::Align2::LEFT_CENTER, title, semibold(12.5), Color32::WHITE);
    ui.add_space(4.0);
}

/// Thin slider: label + right-aligned value above the track, optional end icons,
/// double-click resets to `default`.
#[allow(clippy::too_many_arguments)]
fn slider(ui: &mut Ui, label: &str, v: &mut f32, range: RangeInclusive<f32>, default: f32, step: f32, fmt: impl Fn(f32) -> String, icons: Option<(&str, &str)>) {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 36.0), Sense::hover());
    let (x0, x1) = (r.left() + 26.0, r.right() - 26.0);
    let ty = r.top() + 25.0;
    let p = ui.painter();
    p.text(pos2(x0, r.top() + 9.0), egui::Align2::LEFT_CENTER, label, semibold(11.5), Color32::from_gray(235));
    p.text(pos2(x1, r.top() + 9.0), egui::Align2::RIGHT_CENTER, fmt(*v), FontId::proportional(10.5), DIM);
    if let Some((a, b)) = icons {
        p.text(pos2(r.left() + 12.0, ty), egui::Align2::CENTER_CENTER, a, FontId::proportional(11.0), DIM);
        p.text(pos2(r.right() - 12.0, ty), egui::Align2::CENTER_CENTER, b, FontId::proportional(11.0), DIM);
    }
    let hit = Rect::from_min_max(pos2(x0 - 6.0, ty - 9.0), pos2(x1 + 6.0, ty + 9.0));
    let resp = ui.interact(hit, Id::unique(("slider", label)), Sense::click_and_drag());
    let (lo, hi) = (*range.start(), *range.end());
    if resp.double_clicked() {
        *v = default;
    } else if let Some(pos) = resp.interact_pointer_pos().filter(|_| resp.dragged() || resp.clicked()) {
        let t = ((pos.x - x0) / (x1 - x0)).clamp(0.0, 1.0);
        *v = ((lo + t * (hi - lo)) / step).round() * step;
    }
    let t = (*v - lo) / (hi - lo);
    let p = ui.painter();
    p.hline(x0..=x1, ty, Stroke::new(2.0, Color32::from_white_alpha(45)));
    let kx = x0 + t * (x1 - x0);
    p.circle_filled(pos2(kx, ty + 0.5), 6.5, Color32::from_black_alpha(60));
    p.circle_filled(pos2(kx, ty), if resp.hovered() || resp.dragged() { 6.5 } else { 5.5 }, Color32::WHITE);
}

fn lut_row(ui: &mut Ui, adj: &mut Adjustments) {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 36.0), Sense::hover());
    ui.painter().text(pos2(r.left() + 26.0, r.center().y), egui::Align2::LEFT_CENTER, "Select LUT", semibold(11.5), Color32::from_gray(235));
    let field = Rect::from_min_max(pos2(r.left() + 100.0, r.top() + 6.0), pos2(r.right() - 36.0, r.bottom() - 6.0));
    let name = adj.lut.as_ref().and_then(|p| p.file_stem()).map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "None".into());
    let resp = dropdown(ui, field, &name);
    let plus = icon_button(ui, Rect::from_center_size(pos2(r.right() - 18.0, r.center().y), vec2(24.0, 24.0)), ph::PLUS, "Load .cube LUT…");
    let mut pick = plus.clicked();
    egui::Popup::menu(&resp).show(|ui| {
        if ui.button("None").clicked() {
            adj.lut = None;
        }
        if ui.button("Choose .cube file…").clicked() {
            pick = true;
        }
    });
    if pick {
        if let Some(p) = rfd::FileDialog::new().add_filter("3D LUT", &["cube"]).pick_file() {
            adj.lut = Some(p);
        }
    }
}

fn curves(ui: &mut Ui, st: &mut AdjustUi, adj: &mut Adjustments) {
    let side = (ui.available_width() - 82.0).min(200.0);
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), side + 24.0), Sense::hover());
    let area = Rect::from_min_size(pos2(r.left() + 46.0, r.top() + 12.0), vec2(side, side));

    // Channel dots: All / R / G / B in a dark pill.
    let col = Rect::from_center_size(pos2(r.left() + 22.0, area.center().y), vec2(24.0, 104.0));
    ui.painter().rect_filled(col, 12.0, Color32::from_black_alpha(70));
    let colors = [Color32::WHITE, Color32::from_rgb(255, 69, 58), Color32::from_rgb(48, 209, 88), Color32::from_rgb(10, 132, 255)];
    for (i, c) in colors.into_iter().enumerate() {
        let ctr = pos2(col.center().x, col.top() + 16.0 + i as f32 * 24.0);
        let resp = ui.interact(Rect::from_center_size(ctr, vec2(20.0, 20.0)), Id::unique(("ch", i)), Sense::click());
        if resp.clicked() {
            st.channel = i;
        }
        if i == 0 {
            // tiny colour wheel for "All"
            for (k, c) in colors[1..].iter().enumerate() {
                let a = k as f32 * std::f32::consts::TAU / 3.0;
                ui.painter().circle_filled(ctr + vec2(a.cos(), a.sin()) * 2.6, 3.6, *c);
            }
        } else {
            ui.painter().circle_filled(ctr, 6.0, c);
        }
        if st.channel == i {
            ui.painter().circle_stroke(ctr, 8.5, Stroke::new(1.5, Color32::WHITE));
        }
    }

    let pts = match st.channel {
        1 => &mut adj.curves.red,
        2 => &mut adj.curves.green,
        3 => &mut adj.curves.blue,
        _ => &mut adj.curves.master,
    };
    let trash = icon_button(ui, Rect::from_center_size(pos2(area.right() + 20.0, area.top() + 10.0), vec2(24.0, 24.0)), ph::TRASH, "Reset curve");
    if trash.clicked() {
        *pts = vec![[0.0, 0.0], [1.0, 1.0]];
    }

    let to_s = |p: [f32; 2]| pos2(area.left() + p[0] * side, area.bottom() - p[1] * side);
    let from_s = |s: egui::Pos2| [((s.x - area.left()) / side).clamp(0.0, 1.0), ((area.bottom() - s.y) / side).clamp(0.0, 1.0)];
    let resp = ui.interact(area, Id::unique(("curve", st.channel)), Sense::click_and_drag());
    let drag_id = Id::unique("curve_drag");
    let nearest = |pts: &[[f32; 2]], s: egui::Pos2| pts.iter().enumerate().map(|(i, p)| (i, to_s(*p).distance(s))).filter(|(_, d)| *d < 10.0).min_by(|a, b| a.1.total_cmp(&b.1)).map(|(i, _)| i);
    if let Some(pos) = resp.interact_pointer_pos() {
        if resp.double_clicked() {
            if let Some(i) = nearest(pts, pos).filter(|&i| i > 0 && i + 1 < pts.len()) {
                pts.remove(i);
            }
        } else if resp.drag_started() || resp.clicked() {
            let i = nearest(pts, pos).unwrap_or_else(|| {
                let p = from_s(pos);
                let i = pts.iter().position(|q| q[0] > p[0]).unwrap_or(pts.len() - 1).max(1);
                pts.insert(i, p);
                i
            });
            ui.data_mut(|d| d.insert_temp(drag_id, i));
        }
        if resp.dragged() {
            if let Some(i) = ui.data(|d| d.get_temp::<usize>(drag_id)) {
                let mut p = from_s(pos);
                let n = pts.len();
                p[0] = match i {
                    0 => 0.0,
                    _ if i == n - 1 => 1.0,
                    _ => p[0].clamp(pts[i - 1][0] + 0.01, pts[i + 1][0] - 0.01),
                };
                pts[i] = p;
            }
        }
    }

    let p = ui.painter();
    p.rect_filled(area, 4.0, Color32::from_black_alpha(35));
    for k in 1..4 {
        let f = k as f32 / 4.0;
        p.vline(area.left() + f * side, area.y_range(), Stroke::new(1.0, Color32::from_white_alpha(12)));
        p.hline(area.x_range(), area.top() + f * side, Stroke::new(1.0, Color32::from_white_alpha(12)));
    }
    p.extend(egui::Shape::dashed_line(&[area.left_bottom(), area.right_top()], Stroke::new(1.0, Color32::from_white_alpha(70)), 3.0, 3.0));
    let line: Vec<_> = (0..=64).map(|k| k as f32 / 64.0).map(|x| to_s([x, eval(pts, x)])).collect();
    p.line(line, Stroke::new(1.8, colors[st.channel]));
    for q in pts.iter() {
        p.circle(to_s(*q), 4.0, Color32::WHITE, Stroke::new(1.0, Color32::from_black_alpha(160)));
    }
}

/// Monotone cubic (Fritsch–Carlson) through `pts` (sorted by x). Display only;
/// the pipeline owns the curve maths applied to pixels.
pub fn eval(pts: &[[f32; 2]], x: f32) -> f32 {
    let n = pts.len();
    if n < 2 {
        return x;
    }
    if x <= pts[0][0] {
        return pts[0][1];
    }
    if x >= pts[n - 1][0] {
        return pts[n - 1][1];
    }
    let d: Vec<f32> = pts.windows(2).map(|w| (w[1][1] - w[0][1]) / (w[1][0] - w[0][0]).max(1e-6)).collect();
    let mut m: Vec<f32> = (0..n).map(|i| if i == 0 { d[0] } else if i == n - 1 { d[n - 2] } else if d[i - 1] * d[i] <= 0.0 { 0.0 } else { (d[i - 1] + d[i]) / 2.0 }).collect();
    for i in 0..n - 1 {
        if d[i] == 0.0 {
            m[i] = 0.0;
            m[i + 1] = 0.0;
        } else {
            let (a, b) = (m[i] / d[i], m[i + 1] / d[i]);
            let s = a * a + b * b;
            if s > 9.0 {
                let t = 3.0 / s.sqrt();
                m[i] = t * a * d[i];
                m[i + 1] = t * b * d[i];
            }
        }
    }
    let i = pts.windows(2).position(|w| x < w[1][0]).unwrap_or(n - 2);
    let (p0, p1) = (pts[i], pts[i + 1]);
    let h = p1[0] - p0[0];
    let t = (x - p0[0]) / h;
    let (t2, t3) = (t * t, t * t * t);
    ((2.0 * t3 - 3.0 * t2 + 1.0) * p0[1] + (t3 - 2.0 * t2 + t) * h * m[i] + (-2.0 * t3 + 3.0 * t2) * p1[1] + (t3 - t2) * h * m[i + 1]).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    #[test]
    fn curve_eval() {
        let id = [[0.0, 0.0], [1.0, 1.0]];
        assert!((super::eval(&id, 0.3) - 0.3).abs() < 1e-5);
        let s = [[0.0, 0.0], [0.25, 0.15], [0.75, 0.85], [1.0, 1.0]];
        assert!((super::eval(&s, 0.25) - 0.15).abs() < 1e-5);
        let ys: Vec<f32> = (0..=100).map(|k| super::eval(&s, k as f32 / 100.0)).collect();
        assert!(ys.windows(2).all(|w| w[1] >= w[0]), "monotone");
    }
}

/// Overlaid RGB histogram (additive, so overlaps go grey/white) with clipping
/// markers at 0 and 255 when more than 0.1% of a channel's pixels sit there.
pub fn histogram(ui: &mut Ui, h: &[[u32; 256]; 3]) {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 64.0), Sense::hover());
    let p = ui.painter_at(r);
    p.rect_filled(r, 6.0, Color32::from_black_alpha(90));
    let plot = r.shrink2(vec2(4.0, 4.0));
    // scale to the tallest interior bin so clipped ends don't flatten the curve
    let max = h.iter().flat_map(|c| c[1..255].iter()).copied().max().unwrap_or(0).max(1) as f32;
    let cols = [Color32::from_rgba_premultiplied(200, 40, 40, 0), Color32::from_rgba_premultiplied(40, 170, 40, 0), Color32::from_rgba_premultiplied(50, 80, 220, 0)];
    for (c, col) in h.iter().zip(cols) {
        let mut mesh = egui::Mesh::default();
        for (i, &v) in c.iter().enumerate() {
            let x = plot.left() + plot.width() * i as f32 / 255.0;
            let y = plot.bottom() - plot.height() * (v as f32 / max).min(1.0);
            mesh.colored_vertex(pos2(x, plot.bottom()), col);
            mesh.colored_vertex(pos2(x, y), col);
            if i > 0 {
                let k = 2 * i as u32;
                mesh.add_triangle(k - 2, k - 1, k);
                mesh.add_triangle(k - 1, k, k + 1);
            }
        }
        p.add(mesh);
    }
    let total = h[0].iter().map(|&v| v as u64).sum::<u64>().max(1) as f32;
    for (bin, x, dir) in [(0, plot.left(), 1.0), (255, plot.right(), -1.0)] {
        let mut col = [0u8; 3];
        for ch in 0..3 {
            if h[ch][bin] as f32 / total > 0.001 {
                col[ch] = 255;
            }
        }
        if col != [0; 3] {
            let c = Color32::from_rgb(col[0].max(60), col[1].max(60), col[2].max(60));
            let c = if col == [255; 3] { Color32::WHITE } else { c };
            p.add(egui::Shape::convex_polygon(vec![pos2(x, plot.top()), pos2(x + dir * 9.0, plot.top()), pos2(x, plot.top() + 9.0)], c, Stroke::NONE));
        }
    }
}
