//! AI Studio widgets in the app's visual language: same metrics as the Adjustments panel
//! (`adjust.rs`: pills, dropdown, thin slider, section bands) and the toolbar.
// ponytail: adjust.rs keeps its pill/dropdown/slider private; copy their metrics here. Make those pub and
// share them if a third panel needs them.

use crate::app::{semibold, BLUE};
use egui::{pos2, vec2, Align2, Color32, CornerRadius, FontId, Painter, Pos2, Rect, Response, Sense, Stroke, Ui};
use egui_phosphor::regular as ph;

pub const TEXT: Color32 = Color32::from_gray(235);
pub const DIM: Color32 = Color32::from_gray(150);
pub const FAINT: Color32 = Color32::from_gray(105);
pub const GREEN: Color32 = Color32::from_rgb(48, 209, 88);
pub const ORANGE: Color32 = Color32::from_rgb(255, 159, 10);
pub const RED: Color32 = Color32::from_rgb(255, 69, 58);
pub const CYAN: Color32 = Color32::from_rgb(100, 210, 255);
pub const TRACK: Color32 = Color32::from_rgba_premultiplied(30, 30, 30, 30);

pub fn mono(size: f32) -> FontId {
    FontId::monospace(size)
}

/// Grouped content: faint fill + hairline, like a System Settings group box.
pub fn card() -> egui::Frame {
    egui::Frame::new().fill(Color32::from_white_alpha(7)).stroke(Stroke::new(1.0, Color32::from_white_alpha(14))).corner_radius(10).inner_margin(egui::Margin::symmetric(14, 12))
}

/// Full-width card: `body` gets the inner width.
pub fn group<R>(ui: &mut Ui, body: impl FnOnce(&mut Ui) -> R) -> R {
    card().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
        body(ui)
    })
    .inner
}

/// Section title above a card; `right` draws on the same line, right-aligned.
pub fn section(ui: &mut Ui, title: &str, right: impl FnOnce(&mut Ui)) {
    ui.add_space(14.0);
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new(title).font(semibold(12.5)).color(TEXT));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), right);
    });
    ui.add_space(4.0);
}

/// Single-line text, ellipsised at `max_w`.
pub fn text(p: &Painter, pos: Pos2, align: Align2, s: &str, font: FontId, color: Color32, max_w: f32) -> Rect {
    let mut job = egui::text::LayoutJob::simple_singleline(s.to_string(), font, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(max_w.max(8.0));
    let g = p.layout_job(job);
    let r = align.anchor_size(pos, g.size());
    p.galley(r.min, g, color);
    r
}

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Primary,
    Secondary,
    Danger,
}

/// Pill button (Adjustments' Apply/Cancel). `blocked` = disabled, with the reason on hover.
pub fn button(ui: &mut Ui, icon: &str, label: &str, kind: Kind, blocked: Option<&str>) -> bool {
    let font = semibold(12.5);
    let t = if icon.is_empty() { label.to_string() } else { format!("{icon}  {label}") };
    let g = ui.painter().layout_no_wrap(t, font, Color32::WHITE);
    let (r, resp) = ui.allocate_exact_size(vec2(g.size().x + 30.0, 28.0), if blocked.is_some() { Sense::hover() } else { Sense::click() });
    let fill = match kind {
        Kind::Primary => BLUE,
        Kind::Secondary => Color32::from_white_alpha(28),
        Kind::Danger => RED,
    };
    let (fill, fg) = match blocked {
        Some(_) => (if kind == Kind::Secondary { Color32::from_white_alpha(14) } else { fill.gamma_multiply(0.35) }, Color32::from_white_alpha(110)),
        None if resp.hovered() => (fill.gamma_multiply(1.25), Color32::WHITE),
        None => (fill, Color32::WHITE),
    };
    ui.painter().rect_filled(r, r.height() / 2.0, fill);
    ui.painter().galley(r.center() - g.size() / 2.0, g, fg);
    if let Some(why) = blocked {
        resp.on_hover_text(why);
        return false;
    }
    resp.clicked()
}

/// Icon-only button (toolbar `tool()` look, smaller).
pub fn icon(ui: &mut Ui, icon: &str, tip: &str) -> bool {
    let (r, resp) = ui.allocate_exact_size(vec2(26.0, 26.0), Sense::click());
    let resp = resp.on_hover_text(tip);
    if resp.hovered() {
        ui.painter().rect_filled(r, 6.0, Color32::from_white_alpha(22));
    }
    ui.painter().text(r.center(), Align2::CENTER_CENTER, icon, FontId::proportional(15.0), Color32::from_gray(220));
    resp.clicked()
}

/// Adjustments' dropdown field: dark well + ⇅.
pub fn dropdown(ui: &mut Ui, width: f32, label: &str) -> Response {
    let (r, resp) = ui.allocate_exact_size(vec2(width, 26.0), Sense::click());
    ui.painter().rect_filled(r, 6.0, Color32::from_black_alpha(if resp.hovered() { 90 } else { 60 }));
    text(ui.painter(), pos2(r.left() + 10.0, r.center().y), Align2::LEFT_CENTER, label, FontId::proportional(12.0), Color32::WHITE, r.width() - 34.0);
    ui.painter().text(pos2(r.right() - 9.0, r.center().y), Align2::RIGHT_CENTER, ph::CARET_UP_DOWN, FontId::proportional(11.0), DIM);
    resp
}

/// Lay controls out in a column at most `max` wide, so dropdowns and sliders share edges.
pub fn narrow<R>(ui: &mut Ui, max: f32, body: impl FnOnce(&mut Ui) -> R) -> R {
    let w = ui.available_width().min(max);
    ui.allocate_ui_with_layout(vec2(w, 0.0), egui::Layout::top_down(egui::Align::Min), |ui| {
        ui.set_width(w);
        body(ui)
    })
    .inner
}

/// Label column + control, one aligned row.
pub fn field(ui: &mut Ui, label: &str, control: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        let (r, _) = ui.allocate_exact_size(vec2(120.0, 26.0), Sense::hover());
        text(ui.painter(), pos2(r.left(), r.center().y), Align2::LEFT_CENTER, label, semibold(11.5), TEXT, r.width());
        control(ui);
    });
}

/// Label column + dropdown field (disabled = dimmed, no popup).
pub fn field_dropdown(ui: &mut Ui, label: &str, value: &str, enabled: bool) -> Response {
    let mut out = None;
    field(ui, label, |ui| {
        let w = ui.available_width();
        let r = if enabled {
            dropdown(ui, w, value)
        } else {
            let (r, resp) = ui.allocate_exact_size(vec2(w, 26.0), Sense::hover());
            ui.painter().rect_filled(r, 6.0, Color32::from_black_alpha(40));
            text(ui.painter(), pos2(r.left() + 10.0, r.center().y), Align2::LEFT_CENTER, value, FontId::proportional(12.0), FAINT, r.width() - 20.0);
            resp
        };
        out = Some(r);
    });
    out.expect("field always draws")
}

/// Adjustments' thin slider: label + value above a 2 px track, white knob; double-click = `default`.
#[allow(clippy::too_many_arguments)]
pub fn slider(ui: &mut Ui, label: &str, tip: &str, v: &mut f32, lo: f32, hi: f32, step: f32, default: f32, enabled: bool, fmt: impl Fn(f32) -> String) {
    let (r, row) = ui.allocate_exact_size(vec2(ui.available_width(), 36.0), Sense::hover());
    if !tip.is_empty() {
        row.on_hover_text(tip);
    }
    let (x0, x1) = (r.left() + 2.0, r.right() - 2.0);
    let ty = r.top() + 25.0;
    let a = if enabled { 1.0 } else { 0.4 };
    let p = ui.painter();
    p.text(pos2(x0, r.top() + 9.0), Align2::LEFT_CENTER, label, semibold(11.5), TEXT.gamma_multiply(a));
    p.text(pos2(x1, r.top() + 9.0), Align2::RIGHT_CENTER, fmt(*v), FontId::proportional(10.5), DIM.gamma_multiply(a));
    let hit = Rect::from_min_max(pos2(x0 - 6.0, ty - 9.0), pos2(x1 + 6.0, ty + 9.0));
    let resp = ui.interact(hit, ui.scope_id().with(("ai_slider", label)), if enabled { Sense::click_and_drag() } else { Sense::hover() });
    if resp.double_clicked() {
        *v = default;
    } else if let Some(pos) = resp.interact_pointer_pos().filter(|_| resp.dragged() || resp.clicked()) {
        let t = ((pos.x - x0) / (x1 - x0)).clamp(0.0, 1.0);
        *v = ((lo + t * (hi - lo)) / step).round() * step;
    }
    let t = ((*v - lo) / (hi - lo)).clamp(0.0, 1.0);
    let kx = x0 + t * (x1 - x0);
    let p = ui.painter();
    p.hline(x0..=x1, ty, Stroke::new(2.0, Color32::from_white_alpha(45)));
    // ponytail: no blue fill, same neutral track as the Adjustments sliders.
    p.circle_filled(pos2(kx, ty + 0.5), 6.5, Color32::from_black_alpha(60));
    p.circle_filled(pos2(kx, ty), if resp.hovered() || resp.dragged() { 6.5 } else { 5.5 }, Color32::WHITE.gamma_multiply(a));
}

/// Rounded check box; returns true when toggled.
pub fn check(ui: &mut Ui, on: &mut bool, enabled: bool) -> bool {
    let (r, resp) = ui.allocate_exact_size(vec2(18.0, 18.0), if enabled { Sense::click() } else { Sense::hover() });
    let b = Rect::from_center_size(r.center(), vec2(15.0, 15.0));
    let a = if enabled { 1.0 } else { 0.4 };
    if *on {
        ui.painter().rect_filled(b, 4.0, BLUE.gamma_multiply(a));
        ui.painter().text(b.center(), Align2::CENTER_CENTER, ph::CHECK, semibold(11.0), Color32::WHITE.gamma_multiply(a));
    } else {
        ui.painter().rect_filled(b, 4.0, Color32::from_black_alpha(70));
        ui.painter().rect_stroke(b, 4.0, Stroke::new(1.0, Color32::from_white_alpha(60)), egui::StrokeKind::Inside);
    }
    if resp.clicked() {
        *on = !*on;
        return true;
    }
    false
}

/// Thin rounded progress track.
pub fn bar(p: &Painter, r: Rect, t: f32, color: Color32) {
    p.rect_filled(r, r.height() / 2.0, TRACK);
    let w = r.width() * t.clamp(0.0, 1.0);
    if w > 0.5 {
        p.rect_filled(Rect::from_min_size(r.min, vec2(w.max(r.height()), r.height())), r.height() / 2.0, color);
    }
}

pub fn dot(p: &Painter, c: Pos2, rgba: [u8; 4]) {
    p.circle_filled(c, 4.5, Color32::from_rgba_unmultiplied(rgba[0], rgba[1], rgba[2], rgba[3]));
}

/// Equal-width stat tiles: small caption over a large value.
pub fn tiles(ui: &mut Ui, items: &[(&str, String, Color32)]) {
    let n = items.len().max(1) as f32;
    let gap = 8.0;
    let w = ((ui.available_width() - gap * (n - 1.0)) / n).floor();
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        for (cap, val, col) in items {
            let (r, _) = ui.allocate_exact_size(vec2(w, 54.0), Sense::hover());
            let p = ui.painter();
            p.rect_filled(r, 8.0, Color32::from_white_alpha(8));
            p.rect_stroke(r, 8.0, Stroke::new(1.0, Color32::from_white_alpha(12)), egui::StrokeKind::Inside);
            text(p, pos2(r.left() + 12.0, r.top() + 15.0), Align2::LEFT_CENTER, cap, FontId::proportional(10.5), DIM, r.width() - 20.0);
            text(p, pos2(r.left() + 12.0, r.bottom() - 18.0), Align2::LEFT_CENTER, val, semibold(17.0), *col, r.width() - 20.0);
        }
    });
}

/// Centered empty state: icon, title, one line of guidance.
pub fn empty(ui: &mut Ui, icon: &str, title: &str, line: &str) {
    ui.add_space(48.0);
    ui.vertical_centered(|ui| {
        ui.label(egui::RichText::new(icon).size(34.0).color(FAINT));
        ui.add_space(6.0);
        ui.label(egui::RichText::new(title).font(semibold(14.0)).color(TEXT));
        ui.add(egui::Label::new(egui::RichText::new(line).size(12.0).color(DIM)).wrap());
    });
}

/// Inline notice: icon + text in `color`, wrapped.
pub fn note(ui: &mut Ui, icon: &str, s: &str, color: Color32) {
    ui.add(egui::Label::new(egui::RichText::new(format!("{icon}  {s}")).size(11.5).color(color)).wrap());
}

/// Small rounded tag (e.g. "Active", provider name).
pub fn badge(ui: &mut Ui, s: &str, fill: Color32, fg: Color32) {
    let g = ui.painter().layout_no_wrap(s.to_string(), semibold(10.5), fg);
    let (r, _) = ui.allocate_exact_size(g.size() + vec2(14.0, 6.0), Sense::hover());
    ui.painter().rect_filled(r, r.height() / 2.0, fill);
    ui.painter().galley(r.center() - g.size() / 2.0, g, fg);
}

/// A clickable list row (hover highlight); returns the row rect + response.
pub fn row(ui: &mut Ui, h: f32, selected: bool) -> (Rect, Response) {
    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::click());
    if selected || resp.hovered() {
        ui.painter().rect_filled(r, 7.0, Color32::from_white_alpha(if selected { 20 } else { 10 }));
    }
    (r, resp)
}

/// Hairline between rows.
pub fn hairline(ui: &mut Ui) {
    let r = ui.available_rect_before_wrap();
    ui.painter().hline(r.x_range(), r.top(), Stroke::new(1.0, Color32::from_white_alpha(10)));
}

pub fn left_corners(r: u8) -> CornerRadius {
    CornerRadius { nw: r, sw: r, ne: 0, se: 0 }
}
