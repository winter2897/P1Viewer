//! Crop mode: the working rect, handle dragging (screen space, so aspect presets
//! follow the displayed orientation) and the overlay drawing.

use egui::{pos2, vec2, Color32, CursorIcon, Painter, Pos2, Rect, Stroke, Vec2};

pub const ASPECTS: [(&str, f32); 6] = [("Free", 0.0), ("Original", -1.0), ("1:1", 1.0), ("4:3", 4.0 / 3.0), ("3:2", 1.5), ("16:9", 16.0 / 9.0)];
const HANDLE: f32 = 16.0;
const MIN: f32 = 24.0;

/// Which part is grabbed: (sx, sy) in -1/0/1 per axis; (0, 0) = move.
pub type Grab = (i8, i8);

pub struct Crop {
    /// Normalised [x0, y0, x1, y1] in the (unrotated) image.
    pub rect: [f32; 4],
    pub aspect: usize,
    pub portrait: bool,
    pub drag: Option<(Grab, Rect)>,
}

impl Crop {
    pub fn new(rect: Option<[f32; 4]>, portrait: bool) -> Self {
        Crop { rect: rect.unwrap_or(FULL), aspect: 0, portrait, drag: None }
    }

    /// Screen w/h ratio of the preset; `shown` = displayed image size.
    pub fn ratio(&self, shown: Vec2) -> Option<f32> {
        let r = ASPECTS[self.aspect].1;
        let base = if r == 0.0 {
            return None;
        } else if r < 0.0 {
            shown.x.max(shown.y) / shown.x.min(shown.y)
        } else {
            r
        };
        Some(if self.portrait { 1.0 / base } else { base })
    }
}

pub const FULL: [f32; 4] = [0.0, 0.0, 1.0, 1.0];

/// None when `r` is (nearly) the whole image.
pub fn committed(r: [f32; 4]) -> Option<[f32; 4]> {
    let e = 1e-4;
    (r[0] > e || r[1] > e || r[2] < 1.0 - e || r[3] < 1.0 - e).then_some(r)
}

pub fn grab_at(r: Rect, p: Pos2) -> Option<Grab> {
    if !r.expand(HANDLE).contains(p) {
        return None;
    }
    let side = |lo: f32, hi: f32, v: f32| {
        if (v - lo).abs() <= HANDLE {
            -1
        } else if (v - hi).abs() <= HANDLE {
            1
        } else {
            0
        }
    };
    Some((side(r.left(), r.right(), p.x), side(r.top(), r.bottom(), p.y)))
}

pub fn cursor(g: Grab) -> CursorIcon {
    match g {
        (0, 0) => CursorIcon::Move,
        (0, _) => CursorIcon::ResizeVertical,
        (_, 0) => CursorIcon::ResizeHorizontal,
        (a, b) if a == b => CursorIcon::ResizeNwSe,
        _ => CursorIcon::ResizeNeSw,
    }
}

/// `start` dragged by `d` on handle `g`, kept inside `bounds` and at `ratio` (w/h) if set.
pub fn drag_rect(start: Rect, g: Grab, d: Vec2, ratio: Option<f32>, bounds: Rect) -> Rect {
    if g == (0, 0) {
        return start.translate(d.clamp(bounds.min - start.min, bounds.max - start.max));
    }
    // anchor = the fixed side (or the centre on the axis not being dragged)
    let anchor = |s: i8, lo: f32, hi: f32| match s {
        1 => lo,
        -1 => hi,
        _ => (lo + hi) / 2.0,
    };
    let (ax, ay) = (anchor(g.0, start.left(), start.right()), anchor(g.1, start.top(), start.bottom()));
    let room = |s: i8, a: f32, lo: f32, hi: f32| match s {
        1 => hi - a,
        -1 => a - lo,
        _ => 2.0 * (a - lo).min(hi - a),
    };
    let (maxw, maxh) = (room(g.0, ax, bounds.left(), bounds.right()), room(g.1, ay, bounds.top(), bounds.bottom()));
    let mut w = if g.0 != 0 { start.width() + d.x * g.0 as f32 } else { start.width() }.max(MIN);
    let mut h = if g.1 != 0 { start.height() + d.y * g.1 as f32 } else { start.height() }.max(MIN);
    if let Some(r) = ratio {
        match g {
            (0, _) => w = h * r,
            (_, 0) => h = w / r,
            _ if w / h > r => h = w / r,
            _ => w = h * r,
        }
        let k = (maxw / w).min(maxh / h).min(1.0);
        (w, h) = (w * k, h * k);
    } else {
        (w, h) = (w.min(maxw), h.min(maxh));
    }
    let lo = |s: i8, a: f32, len: f32| match s {
        1 => a,
        -1 => a - len,
        _ => a - len / 2.0,
    };
    Rect::from_min_size(pos2(lo(g.0, ax, w), lo(g.1, ay, h)), vec2(w, h))
}

/// Largest rect of `ratio` centred in `bounds`.
pub fn inscribed(bounds: Rect, ratio: Option<f32>) -> Rect {
    let Some(r) = ratio else { return bounds };
    let w = bounds.width().min(bounds.height() * r);
    Rect::from_center_size(bounds.center(), vec2(w, w / r))
}

pub fn draw(p: &Painter, img: Rect, c: Rect, dragging: bool) {
    let shade = Color32::from_black_alpha(150);
    p.rect_filled(Rect::from_min_max(img.min, pos2(img.right(), c.top())), 0.0, shade);
    p.rect_filled(Rect::from_min_max(pos2(img.left(), c.bottom()), img.max), 0.0, shade);
    p.rect_filled(Rect::from_min_max(pos2(img.left(), c.top()), pos2(c.left(), c.bottom())), 0.0, shade);
    p.rect_filled(Rect::from_min_max(pos2(c.right(), c.top()), pos2(img.right(), c.bottom())), 0.0, shade);
    let grid = Stroke::new(1.0, Color32::from_white_alpha(if dragging { 130 } else { 70 }));
    for t in [1.0 / 3.0, 2.0 / 3.0] {
        p.vline(c.left() + c.width() * t, c.y_range(), grid);
        p.hline(c.x_range(), c.top() + c.height() * t, grid);
    }
    p.rect_stroke(c, 0.0, Stroke::new(1.0, Color32::from_white_alpha(220)), egui::StrokeKind::Inside);
    let s = Stroke::new(3.0, Color32::WHITE);
    let l = 18.0f32.min(c.width() / 3.0).min(c.height() / 3.0);
    for (x, sx) in [(c.left(), 1.0), (c.right(), -1.0)] {
        for (y, sy) in [(c.top(), 1.0), (c.bottom(), -1.0)] {
            let o = pos2(x + sx * 1.5, y + sy * 1.5);
            p.line_segment([o, o + vec2(sx * l, 0.0)], s);
            p.line_segment([o, o + vec2(0.0, sy * l)], s);
        }
    }
    let m = c.center();
    p.hline((m.x - l / 2.0)..=(m.x + l / 2.0), c.top() + 1.5, s);
    p.hline((m.x - l / 2.0)..=(m.x + l / 2.0), c.bottom() - 1.5, s);
    p.vline(c.left() + 1.5, (m.y - l / 2.0)..=(m.y + l / 2.0), s);
    p.vline(c.right() - 1.5, (m.y - l / 2.0)..=(m.y + l / 2.0), s);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drag_keeps_ratio_and_bounds() {
        let b = Rect::from_min_size(Pos2::ZERO, vec2(300.0, 200.0));
        let start = Rect::from_min_max(pos2(50.0, 50.0), pos2(150.0, 150.0));
        // free corner drag
        assert_eq!(drag_rect(start, (1, 1), vec2(20.0, 10.0), None, b), Rect::from_min_max(pos2(50.0, 50.0), pos2(170.0, 160.0)));
        // clamped to bounds
        assert_eq!(drag_rect(start, (-1, -1), vec2(-500.0, -500.0), None, b), Rect::from_min_max(pos2(0.0, 0.0), pos2(150.0, 150.0)));
        // 3:2 corner drag stays 3:2 and inside
        let r = drag_rect(start, (1, 1), vec2(400.0, 0.0), Some(1.5), b);
        assert!((r.width() / r.height() - 1.5).abs() < 1e-4 && b.contains_rect(r), "{r:?}");
        // edge drag with ratio grows around the centre of the other axis
        let r = drag_rect(start, (1, 0), vec2(50.0, 0.0), Some(1.0), b);
        assert!((r.width() - r.height()).abs() < 1e-4 && (r.center().y - 100.0).abs() < 1e-4 && b.contains_rect(r), "{r:?}");
        // move is clamped
        assert_eq!(drag_rect(start, (0, 0), vec2(1000.0, 0.0), None, b), start.translate(vec2(150.0, 0.0)));
        assert_eq!(inscribed(b, Some(1.0)), Rect::from_center_size(pos2(150.0, 100.0), vec2(200.0, 200.0)));
        assert_eq!(committed(FULL), None);
    }
}
