//! Shared widgets and colours in the app's visual language (docs/ui-reference.webp): the
//! Adjustments panel's pills, thin sliders and section bands, the Annotate panel's hints and
//! keycaps, and the AI Studio's cards, fields and buttons.

use egui::{pos2, vec2, Align2, Color32, FontFamily, FontId, Id, Painter, Pos2, Rect, Response, Sense, Stroke, Ui};
use egui_phosphor::regular as ph;
use std::ops::RangeInclusive;

pub const BLUE: Color32 = Color32::from_rgb(10, 132, 255);
pub const GREEN: Color32 = Color32::from_rgb(48, 209, 88);
pub const ORANGE: Color32 = Color32::from_rgb(255, 159, 10);
pub const RED: Color32 = Color32::from_rgb(255, 69, 58);
pub const GLASS: Color32 = Color32::from_rgba_premultiplied(25, 25, 25, 217); // #1E1E1E @ 85%
pub const TEXT: Color32 = Color32::from_gray(235);
pub const DIM: Color32 = Color32::from_gray(150);
pub const FAINT: Color32 = Color32::from_gray(105);
pub const TRACK: Color32 = Color32::from_rgba_premultiplied(30, 30, 30, 30);
/// Insets of the side panels (Adjustments, Annotate).
const PAD: f32 = 12.0;
/// The bin's name as the platform spells it.
pub const TRASH: &str = if cfg!(windows) { "Recycle Bin" } else { "Trash" };

/// "1 label", "3 labels".
pub fn plural(n: usize, word: &str) -> String {
    format!("{n} {word}{}", if n == 1 { "" } else { "s" })
}

pub fn semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("semibold".into()))
}

pub fn glass(radius: u8) -> egui::Frame {
    egui::Frame::new().fill(GLASS).stroke(Stroke::new(1.0, Color32::from_white_alpha(20))).corner_radius(radius)
}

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
pub fn heading(ui: &mut Ui, title: &str, right: impl FnOnce(&mut Ui)) {
    ui.add_space(14.0);
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new(title).font(semibold(12.5)).color(TEXT));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            // Right-side hints ellipsise (full text on hover) instead of running over the title.
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
            right(ui)
        });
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
    sized_button(ui, icon, label, kind, blocked, 28.0, 12.5)
}

/// The page's one main action: a taller primary pill.
pub fn big_button(ui: &mut Ui, icon: &str, label: &str, blocked: Option<&str>) -> bool {
    sized_button(ui, icon, label, Kind::Primary, blocked, 38.0, 14.0)
}

fn sized_button(ui: &mut Ui, icon: &str, label: &str, kind: Kind, blocked: Option<&str>, h: f32, size: f32) -> bool {
    let font = semibold(size);
    let t = if icon.is_empty() { label.to_string() } else { format!("{icon}  {label}") };
    let g = ui.painter().layout_no_wrap(t, font, Color32::WHITE);
    let (r, resp) = ui.allocate_exact_size(vec2(g.size().x + h + 2.0, h), if blocked.is_some() { Sense::hover() } else { Sense::click() });
    let fill = match kind {
        Kind::Primary => BLUE,
        Kind::Secondary => Color32::from_white_alpha(28),
        Kind::Danger => RED,
    };
    let (fill, fg) = match blocked {
        // A blocked button is never blue: the page's one blue button is the action that can run.
        Some(_) => (Color32::from_white_alpha(14), Color32::from_white_alpha(110)),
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

/// Thin slider (Adjustments, Annotate, AI Studio): label + value above a 2 px track, white knob,
/// optional end icons; double-click = `default`. The track is `inset` from the row's edges.
#[allow(clippy::too_many_arguments)]
pub fn slider(ui: &mut Ui, label: &str, tip: &str, v: &mut f32, range: RangeInclusive<f32>, default: f32, step: f32, enabled: bool, inset: f32, icons: Option<(&str, &str)>, fmt: impl Fn(f32) -> String) {
    let (r, row) = ui.allocate_exact_size(vec2(ui.available_width(), 36.0), Sense::hover());
    if !tip.is_empty() {
        row.on_hover_text(tip);
    }
    let (x0, x1) = (r.left() + inset, r.right() - inset);
    let ty = r.top() + 25.0;
    let a = if enabled { 1.0 } else { 0.4 };
    let p = ui.painter();
    p.text(pos2(x0, r.top() + 9.0), Align2::LEFT_CENTER, label, semibold(11.5), TEXT.gamma_multiply(a));
    p.text(pos2(x1, r.top() + 9.0), Align2::RIGHT_CENTER, fmt(*v), FontId::proportional(10.5), DIM.gamma_multiply(a));
    if let Some((a, b)) = icons {
        p.text(pos2(r.left() + 12.0, ty), Align2::CENTER_CENTER, a, FontId::proportional(11.0), DIM);
        p.text(pos2(r.right() - 12.0, ty), Align2::CENTER_CENTER, b, FontId::proportional(11.0), DIM);
    }
    let hit = Rect::from_min_max(pos2(x0 - 6.0, ty - 9.0), pos2(x1 + 6.0, ty + 9.0));
    let resp = ui.interact(hit, ui.scope_id().with(("slider", label)), if enabled { Sense::click_and_drag() } else { Sense::hover() });
    let (lo, hi) = (*range.start(), *range.end());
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
    p.circle_filled(pos2(kx, ty + 0.5), 6.5, Color32::from_black_alpha(60));
    p.circle_filled(pos2(kx, ty), if resp.hovered() || resp.dragged() { 6.5 } else { 5.5 }, Color32::WHITE.gamma_multiply(a));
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

/// Inline notice: icon + text in `color`, wrapped.
pub fn note(ui: &mut Ui, icon: &str, s: &str, color: Color32) {
    ui.add(egui::Label::new(egui::RichText::new(format!("{icon}  {s}")).size(11.5).color(color)).wrap());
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


/// Rounded button in `r` (Adjustments' Cancel / Apply, `size` 12.5), with a disabled look.
pub fn pill(ui: &mut Ui, r: Rect, t: &str, fill: Color32, enabled: bool, size: f32) -> Response {
    let resp = ui.interact(r, Id::unique(("pill", t, r.min.x as i32, r.min.y as i32)), if enabled { Sense::click() } else { Sense::hover() });
    let fill = if !enabled { Color32::from_white_alpha(14) } else if resp.hovered() { fill.gamma_multiply(1.25) } else { fill };
    ui.painter().rect_filled(r, r.height() / 2.0, fill);
    ui.painter().text(r.center(), Align2::CENTER_CENTER, t, semibold(size), if enabled { Color32::WHITE } else { Color32::from_gray(110) });
    resp
}

/// Small rounded tag, left edge at `at.x`, centred on `at.y`.
pub fn tag(p: &Painter, at: Pos2, s: &str, fill: Color32) {
    let g = p.layout_no_wrap(s.into(), semibold(10.0), Color32::WHITE);
    let b = Rect::from_min_size(pos2(at.x, at.y - 8.0), g.size() + vec2(12.0, 4.0));
    p.rect_filled(b, 8.0, fill);
    p.galley(b.center() - g.size() / 2.0, g, Color32::WHITE);
}

/// Icon button in `r` (toolbar look).
pub fn icon_button(ui: &mut Ui, r: Rect, icon: &str, tip: &str) -> Response {
    let resp = ui.interact(r, Id::unique(("icon", icon, r.min.x as i32, r.min.y as i32)), Sense::click()).on_hover_text(tip);
    if resp.hovered() {
        ui.painter().rect_filled(r, 6.0, Color32::from_white_alpha(22));
    }
    ui.painter().text(r.center(), Align2::CENTER_CENTER, icon, FontId::proportional(15.0), Color32::from_gray(220));
    resp
}

/// Tinted full-width section band (Adjustments, Annotate); returns its rect for trailing controls.
pub fn section(ui: &mut Ui, title: &str) -> Rect {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::hover());
    ui.painter().rect_filled(r, 0.0, Color32::from_white_alpha(9));
    ui.painter().hline(r.x_range(), r.bottom(), Stroke::new(1.0, Color32::from_black_alpha(60)));
    ui.painter().text(pos2(r.left() + PAD, r.center().y), Align2::LEFT_CENTER, title, semibold(12.5), Color32::WHITE);
    ui.add_space(4.0);
    r
}

/// Wrapped grey empty-state text, `inset` from both sides.
pub fn hint(ui: &mut Ui, t: &str, inset: f32) {
    ui.horizontal(|ui| {
        ui.add_space(inset);
        ui.vertical(|ui| {
            ui.set_max_width(ui.available_width() - inset);
            ui.add(egui::Label::new(egui::RichText::new(t).size(11.5).color(DIM)).wrap());
        });
    });
    ui.add_space(8.0);
}

/// Small keyboard key with its left edge at `at`; returns its right edge.
pub fn keycap(p: &Painter, at: Pos2, t: &str) -> f32 {
    let g = p.layout_no_wrap(t.to_string(), FontId::proportional(10.0), Color32::from_gray(215));
    let r = Rect::from_min_size(pos2(at.x, at.y - 8.0), vec2((g.size().x + 8.0).max(16.0), 16.0));
    p.rect(r, 4.0, Color32::from_white_alpha(16), Stroke::new(1.0, Color32::from_white_alpha(30)), egui::StrokeKind::Inside);
    p.galley(r.center() - g.size() / 2.0, g, Color32::WHITE);
    r.right()
}
