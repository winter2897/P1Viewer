//! Canvas: pointer, keys, hit testing and drawing of the notes on the image.

use super::*;

impl Notes {
    fn hit(&self, p: Pos2) -> Option<u64> {
        self.hits.iter().rev().find_map(|(id, h, label)| {
            let on = match h {
                Hit::Pin(tip) => p.distance(*tip - vec2(0.0, 15.0)) < 10.0 || p.distance(*tip) < HIT,
                Hit::Poly(pts) => (0..pts.len()).any(|i| seg_dist(p, pts[i], pts[(i + 1) % pts.len()]) < HIT) || self.label && self.sel == Some(*id) && inside(p, pts),
            };
            (on || label.is_some_and(|l| l.contains(p))).then_some(*id)
        })
    }

    /// Resize grip of the selected Rect under `p`: corners, and edges in Label mode.
    /// Returns its id, the `pos` indices it moves and the cursor.
    fn grip(&self, p: Pos2) -> Option<(u64, Option<usize>, Option<usize>, egui::CursorIcon)> {
        use egui::CursorIcon as C;
        let id = self.sel.filter(|_| self.show)?;
        let Hit::Poly(pts) = &self.hits.iter().find(|h| h.0 == id)?.1 else { return None };
        if let Some(i) = pts.iter().position(|c| c.distance(p) < HIT + 2.0) {
            let d = pts[i] - pts[(i + 2) % 4];
            return Some((id, Some([0, 2, 2, 0][i]), Some([1, 1, 3, 3][i]), if d.x * d.y > 0.0 { C::ResizeNwSe } else { C::ResizeNeSw }));
        }
        let e = (0..4).find(|&e| self.label && seg_dist(p, pts[e], pts[(e + 1) % 4]) < HIT)?;
        let d = pts[(e + 1) % 4] - pts[e];
        Some((id, [None, Some(2), None, Some(0)][e], [Some(1), None, Some(3), None][e], if d.x.abs() > d.y.abs() { C::ResizeVertical } else { C::ResizeHorizontal }))
    }

    /// Call after the image is drawn. `size` = image size the `view` refers to
    /// (full RAW px), `adj` = live adjustments (geometry).
    #[allow(clippy::too_many_arguments)] // ponytail: the canvas's frame (rect, size, view, adj, path) from app.rs; a struct when it grows
    pub fn canvas(&mut self, ui: &mut Ui, resp: &egui::Response, rect: Rect, size: Vec2, view: View, adj: &Adjustments, path: &Path) {
        let fr = Frame { rect, size, view, adj: adj.clone() };
        self.frame = Some(fr.clone()); // before `sync`: a first suggestion centres with this image's geometry
        self.sync(path);
        let ctx = ui.ctx().clone();
        if !self.label {
            self.hl = None;
        }
        let typing = ctx.egui_wants_keyboard_input();
        if !typing {
            let k = |key| ctx.input_mut(|i| i.consume_key(Modifiers::NONE, key));
            if k(Key::H) {
                self.show = !self.show;
                self.persist(&ctx);
            }
        }
        if !typing && self.label {
            let k = |key| ctx.input_mut(|i| i.consume_key(Modifiers::NONE, key));
            if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z)) {
                self.undo(true);
            } else if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Z)) {
                self.undo(false);
            }
            // Esc closes the popover and keeps the box (⌘Z removes it); leaving Annotate is N / ✕
            if (self.edit.is_some() || self.sel.is_some()) && k(Key::Escape) {
                self.close_edit();
                self.sel = None;
            }
            let sel = self.sel.and_then(|id| self.list.iter().find(|n| n.id == id)).map(|n| (n.id, n.kind, matches!(n.status, Status::Suggested { .. })));
            if let Some((id, kind, suggested)) = sel {
                if k(Key::Backspace) || k(Key::Delete) {
                    if suggested {
                        self.review(id, false);
                    } else {
                        self.delete(id);
                    }
                } else if suggested && k(Key::Enter) {
                    self.review(id, true);
                } else if k(Key::Enter) {
                    self.close_edit();
                    self.sel = None;
                } else if kind == Kind::Rect {
                    let class = self.class_key(&ctx);
                    if class.is_some() {
                        self.choose(class.clone());
                        self.assign(id, class);
                    }
                }
            } else if let Some(c) = self.class_key(&ctx) {
                // nothing selected: a class key picks the class of the next box
                self.choose(Some(c));
            }
            if k(Key::S) {
                self.next_suggestion();
            }
        }

        // input
        let (pressed, released, origin, ptr) = ui.input(|i| (i.pointer.primary_pressed(), i.pointer.primary_released(), i.pointer.press_origin(), i.pointer.interact_pos()));
        let action = origin.filter(|_| pressed && self.show).and_then(|o| self.actions.iter().find(|a| a.1.contains(o) || a.2.contains(o)).map(|a| (a.0, a.1.contains(o))));
        if let Some((id, accept)) = action {
            self.review(id, accept);
        } else if pressed && resp.is_pointer_button_down_on() && self.label {
            if let Some(o) = origin.filter(|_| self.space.is_none()) {
                // grips of the selected Rect resize it
                let grip = self.grip(o);
                let hit = if self.show { grip.map(|g| g.0).or_else(|| self.hit(o)) } else { None };
                if self.edit.as_ref().is_some_and(|e| Some(e.id) != hit) {
                    self.close_edit();
                }
                let src = fr.to_source(o);
                let inside = (0.0..=1.0).contains(&src.x) && (0.0..=1.0).contains(&src.y);
                self.press = match (hit.and_then(|id| self.list.iter().find(|n| n.id == id)), grip) {
                    (Some(n), Some((_, x, y, _))) => Some(Press::Resize { id: n.id, x, y }),
                    (Some(n), None) => Some(Press::Move { id: n.id, start: src, orig: n.pos, moved: false }),
                    (None, _) if inside => Some(Press::Create { start: src }),
                    (None, _) => None,
                };
                self.sel = hit;
            }
        }
        let cur = ptr.map(|p| fr.to_source(p));
        if let (Some(Press::Move { id, start, orig, moved }), Some(c), Some(o), Some(p)) = (&mut self.press, cur, origin, ptr) {
            *moved |= p.distance(o) > 3.0;
            if *moved {
                let d = c - *start;
                let (id, orig) = (*id, *orig);
                let dx = d.x.clamp(-orig[0].min(orig[2]), 1.0 - orig[0].max(orig[2]));
                let dy = d.y.clamp(-orig[1].min(orig[3]), 1.0 - orig[1].max(orig[3]));
                if let Some(n) = self.note_mut(id) {
                    n.pos = [orig[0] + dx, orig[1] + dy, orig[2] + dx, orig[3] + dy];
                }
            }
        }
        if let (Some(&Press::Resize { id, x, y }), Some(c)) = (self.press.as_ref(), cur) {
            let c = c.clamp(Pos2::ZERO, pos2(1.0, 1.0));
            if let Some(n) = self.note_mut(id) {
                if let Some(x) = x {
                    n.pos[x] = c.x;
                }
                if let Some(y) = y {
                    n.pos[y] = c.y;
                }
            }
        }
        if released || (self.press.is_some() && !ui.input(|i| i.pointer.primary_down())) {
            match self.press.take() {
                Some(Press::Move { id, moved: true, .. }) => {
                    if let Some(n) = self.note_mut(id) {
                        n.modified = notes::now();
                    }
                    self.save();
                }
                Some(Press::Move { id, .. }) => {
                    // click on an annotation: its popover; on a suggestion (reviewed with its ✓ / ✕): zoom to it
                    match self.list.iter().find(|n| n.id == id) {
                        Some(n) if score(n).is_some() => self.jump = self.focus_view(n),
                        Some(_) if self.edit.as_ref().is_none_or(|e| e.id != id) => self.open_edit(id, false, self.undo.len()),
                        _ => {}
                    }
                }
                Some(Press::Resize { id, .. }) => {
                    if let Some(n) = self.note_mut(id) {
                        let [a, b, c, d] = n.pos;
                        n.pos = [a.min(c), b.min(d), a.max(c), b.max(d)];
                        n.modified = notes::now();
                    }
                    self.save();
                }
                Some(Press::Create { start }) => {
                    let end = cur.unwrap_or(start);
                    let dragged = match (fr.to_screen(start), ptr) {
                        (Some(a), Some(b)) => a.distance(b) > DRAG_MIN,
                        _ => false,
                    };
                    let (kind, pos) = if dragged {
                        let (a, b) = (start.min(end).clamp(Pos2::ZERO, pos2(1.0, 1.0)), start.max(end).clamp(Pos2::ZERO, pos2(1.0, 1.0)));
                        (Kind::Rect, [a.x, a.y, b.x, b.y])
                    } else {
                        (Kind::Pin, [start.x, start.y, start.x, start.y])
                    };
                    // a box takes the current class ("Note" = none); a pin is always a note, text focused
                    let id = notes::next_id(&self.list);
                    let hist = self.undo.len();
                    let class = if kind == Kind::Rect { self.cur_class() } else { None };
                    let color = if class.is_some() { self.cur_color() } else { self.color };
                    self.list.push(Note { class: class.clone(), ..Note::new(id, kind, pos, color) });
                    self.save();
                    self.sel = Some(id);
                    self.show = true;
                    // a label needs nothing more (a class key still re-classes it while selected); a note gets its text
                    if class.is_some() {
                        self.labelled();
                    } else {
                        self.open_edit(id, kind == Kind::Pin, hist);
                    }
                }
                None => {}
            }
        }

        // draw
        let painter = ui.painter_at(rect);
        let over = ptr.filter(|p| rect.contains(*p) && resp.hovered());
        let grip = over.filter(|_| self.press.is_none()).and_then(|p| self.grip(p));
        let hover = if self.press.is_none() && self.show { over.and_then(|p| self.hit(p)) } else { None };
        if self.label {
            // guide lines through the pointer, over the image only
            let out = fr.out();
            let img = Rect::from_points(&[pos2(0.0, 0.0), pos2(out.x, 0.0), pos2(0.0, out.y), out.to_pos2()].map(|c| crate::canvas::to_screen(rect, out, view, c))).intersect(rect);
            if let Some(p) = over.filter(|p| img.contains(*p) && hover.is_none() && grip.is_none() || matches!(self.press, Some(Press::Create { .. }))) {
                let (halo, line) = (Stroke::new(3.0, Color32::from_black_alpha(45)), Stroke::new(1.0, Color32::from_white_alpha(120)));
                for s in [halo, line] {
                    painter.hline(img.x_range(), p.y, s);
                    painter.vline(p.x, img.y_range(), s);
                }
            }
        }
        let (mut hits, mut actions) = (Vec::new(), Vec::new());
        for n in self.list.iter().filter(|n| self.show && self.shown(n)) {
            let col = c32(n.color);
            let emph = self.sel == Some(n.id) || hover == Some(n.id) || self.hl == Some(n.id);
            let label_text = self.label(n).map(|t| trunc(&t, 32));
            match n.kind {
                Kind::Pin => {
                    let Some(tip) = fr.to_screen(pos2(n.pos[0], n.pos[1])) else { continue };
                    draw_pin(&painter, tip, col, emph);
                    let label = label_text.map(|t| draw_tag(&painter, tip + vec2(12.0, -15.0), Align2::LEFT_CENTER, &t, None, col));
                    hits.push((n.id, Hit::Pin(tip), label));
                }
                Kind::Rect => {
                    let Some(pts) = corners(n.pos).into_iter().map(|c| fr.to_screen(c)).collect::<Option<Vec<_>>>() else { continue };
                    draw_rect(&painter, &pts, col, emph, score(n).is_some());
                    if self.label && self.sel == Some(n.id) {
                        // edge grips (corners are drawn by draw_rect)
                        for i in 0..4 {
                            let m = pts[i].lerp(pts[(i + 1) % 4], 0.5);
                            painter.rect(Rect::from_center_size(m, vec2(5.0, 5.0)), 1.0, Color32::WHITE, Stroke::new(1.0, col), egui::StrokeKind::Middle);
                        }
                    }
                    let tl = pts.iter().fold(pos2(f32::INFINITY, f32::INFINITY), |a, p| a.min(*p));
                    // a small box keeps its tag for hover / selection: a wall of tags hides the boxes
                    let wide = pts.iter().fold(f32::NEG_INFINITY, |a, p| a.max(p.x)) - tl.x >= TAG_MIN_W;
                    let mut label = label_text.filter(|_| emph || wide).map(|t| draw_tag(&painter, tl - vec2(0.0, 5.0), Align2::LEFT_BOTTOM, &t, score(n), col));
                    // compact accept / reject next to the label of the selected or hovered suggestion
                    if let Some(l) = label.filter(|_| emph && score(n).is_some()) {
                        let (a, r) = draw_review(&painter, l, ptr);
                        actions.push((n.id, a, r));
                        label = Some(l.union(r));
                    }
                    hits.push((n.id, Hit::Poly(pts), label));
                }
            }
        }
        self.hits = hits;
        self.actions = actions;
        if let (Some(Press::Create { start }), Some(p)) = (&self.press, ptr) {
            if let Some(a) = fr.to_screen(*start) {
                if a.distance(p) > DRAG_MIN {
                    let c = c32(if self.label { self.cur_color() } else { self.color });
                    let r = Rect::from_two_pos(a, p);
                    painter.rect_filled(r, 0.0, c.gamma_multiply(0.12));
                    draw_rect(&painter, &[r.left_top(), r.right_top(), r.right_bottom(), r.left_bottom()], c, false, false);
                }
            }
        }
        if self.label && resp.hovered() {
            ctx.set_cursor_icon(egui::CursorIcon::Crosshair);
        }
        if let Some(g) = grip {
            ctx.set_cursor_icon(g.3);
        } else if self.label && hover.is_some() && hover == self.sel {
            ctx.set_cursor_icon(egui::CursorIcon::Move);
        }
        if let Some(id) = hover.filter(|_| grip.is_none()) {
            if self.label && hover != self.sel {
                ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            let del = if cfg!(target_os = "macos") { "⌫" } else { "Del" };
            let action = ptr.and_then(|p| self.actions.iter().find(|a| a.1.contains(p) || a.2.contains(p)).map(|a| a.1.contains(p)));
            let text = match action {
                Some(true) => "Accept as a label · Enter".to_string(),
                Some(false) => format!("Reject: wrong detection · {del}"),
                None => self.list.iter().find(|n| n.id == id).map(|n| n.text.trim().to_string()).unwrap_or_default(),
            };
            if !text.is_empty() && (action.is_some() || self.edit.as_ref().is_none_or(|e| e.id != id)) {
                if let Some(p) = ptr {
                    egui::Area::new(Id::unique("note_hover")).fixed_pos(p + vec2(14.0, 16.0)).order(egui::Order::Tooltip).interactable(false).show(&ctx, |ui| {
                        glass(8).inner_margin(egui::Margin::symmetric(10, 7)).show(ui, |ui| {
                            ui.set_max_width(300.0);
                            ui.add(egui::Label::new(egui::RichText::new(text).size(12.0)).wrap());
                        });
                    });
                }
            }
        }
        if self.label && self.space.is_some() && resp.hovered() {
            ctx.set_cursor_icon(if resp.dragged() { egui::CursorIcon::Grabbing } else { egui::CursorIcon::Grab });
        }
        self.frame = Some(fr);
        if self.label {
            self.popover(&ctx);
        } else {
            self.close_edit();
            self.sel = None;
        }
    }

    /// Class whose shortcut key was pressed (consumed), if any.
    fn class_key(&self, ctx: &egui::Context) -> Option<String> {
        let set = self.set.as_ref()?;
        set.classes.iter().find(|c| c.key.and_then(|ch| Key::from_name(&ch.to_string())).is_some_and(|key| ctx.input_mut(|i| i.consume_key(Modifiers::NONE, key)))).map(|c| c.id.clone())
    }

    fn cur_color(&self) -> [u8; 4] {
        self.cur_class().and_then(|c| self.set.as_ref()?.class(&c).map(|c| c.color)).unwrap_or(self.color)
    }

    /// Zoom/offset that centres `n` (a region fills about half the view).
    pub(super) fn focus_view(&self, n: &Note) -> Option<(f32, Vec2)> {
        let fr = self.frame.as_ref()?;
        let fit = fr.fit();
        // On-screen extent at scale 1 (geometry + rotation included).
        let unit = Frame { view: View { scale: 1.0, offset: Vec2::ZERO, quarter_turns: fr.view.quarter_turns }, ..fr.clone() };
        let ext = Rect::from_points(&corners(n.pos).iter().filter_map(|c| unit.to_screen(*c)).collect::<Vec<_>>()).size();
        let s = match n.kind {
            Kind::Pin => fr.view.scale.max(fit * 4.0),
            Kind::Rect => (fr.rect.width() * 0.5 / ext.x.max(1.0)).min(fr.rect.height() * 0.5 / ext.y.max(1.0)).max(fit),
        }
        .min(16.0);
        let c = pos2((n.pos[0] + n.pos[2]) / 2.0, (n.pos[1] + n.pos[3]) / 2.0);
        let at = Frame { view: View { scale: s, offset: Vec2::ZERO, quarter_turns: fr.view.quarter_turns }, ..fr.clone() };
        Some((s, fr.rect.center() - at.to_screen(c)?))
    }
}

fn trunc(l: &str, max: usize) -> String {
    if l.chars().count() > max {
        format!("{}…", l.chars().take(max - 1).collect::<String>())
    } else {
        l.to_string()
    }
}

/// Rect corners (source uv): top-left, top-right, bottom-right, bottom-left.
fn corners([x0, y0, x1, y1]: [f32; 4]) -> [Pos2; 4] {
    [pos2(x0, y0), pos2(x1, y0), pos2(x1, y1), pos2(x0, y1)]
}

/// Map-pin marker whose tip sits on the point.
fn draw_pin(p: &egui::Painter, tip: Pos2, col: Color32, emph: bool) {
    let head = tip - vec2(0.0, 15.0);
    let dark = Stroke::new(1.0, Color32::from_black_alpha(160));
    p.add(Shape::convex_polygon(vec![head + vec2(-5.0, 3.0), head + vec2(5.0, 3.0), tip], col, dark));
    p.circle(head, if emph { 8.0 } else { 7.0 }, col, if emph { Stroke::new(2.0, Color32::WHITE) } else { dark });
    p.circle_filled(head, 2.5, Color32::from_black_alpha(140));
    p.circle_filled(tip, 1.5, Color32::WHITE);
}

/// `dashed` = a detector suggestion not reviewed yet.
fn draw_rect(p: &egui::Painter, pts: &[Pos2], col: Color32, emph: bool, dashed: bool) {
    let (halo, line) = (Stroke::new(if emph { 4.5 } else { 3.5 }, Color32::from_black_alpha(110)), Stroke::new(if emph { 2.5 } else { 1.75 }, col));
    if dashed {
        let path: Vec<Pos2> = pts.iter().chain(&pts[..1]).copied().collect();
        p.extend(Shape::dashed_line(&path, halo, 7.0, 5.0));
        p.extend(Shape::dashed_line(&path, line, 7.0, 5.0));
    } else {
        p.add(Shape::closed_line(pts.to_vec(), halo));
        p.add(Shape::closed_line(pts.to_vec(), line));
    }
    if emph {
        for c in pts {
            p.rect(Rect::from_center_size(*c, vec2(6.0, 6.0)), 1.0, Color32::WHITE, Stroke::new(1.0, col), egui::StrokeKind::Middle);
        }
    }
}

/// Label pill on the image: colour dot, text, and the score of a suggestion.
fn draw_tag(p: &egui::Painter, at: Pos2, align: Align2, t: &str, score: Option<f32>, col: Color32) -> Rect {
    let mut job = egui::text::LayoutJob::default();
    job.append(t, 0.0, egui::TextFormat::simple(FontId::proportional(11.0), Color32::WHITE));
    if let Some(s) = score {
        job.append(&format!("{:.0}%", s * 100.0), 6.0, egui::TextFormat::simple(FontId::proportional(11.0), Color32::from_gray(175)));
    }
    let g = p.layout_job(job);
    let r = align.anchor_size(at, g.size() + vec2(25.0, 6.0));
    p.rect(r, r.height() / 2.0, GLASS, Stroke::new(1.0, col), egui::StrokeKind::Inside);
    p.circle_filled(pos2(r.left() + 9.5, r.center().y), 3.5, col);
    p.galley(pos2(r.left() + 17.0, r.center().y - g.size().y / 2.0), g, Color32::WHITE);
    r
}

/// Round ✓ / ✕ right of a suggestion's label; returns their rects.
fn draw_review(p: &egui::Painter, label: Rect, ptr: Option<Pos2>) -> (Rect, Rect) {
    let a = Rect::from_center_size(pos2(label.right() + 14.0, label.center().y), vec2(20.0, 20.0));
    let r = a.translate(vec2(24.0, 0.0));
    let hot = |b: Rect| ptr.is_some_and(|q| b.contains(q));
    p.circle(a.center(), 10.0, if hot(a) { BLUE.gamma_multiply(1.25) } else { BLUE }, Stroke::new(1.0, Color32::from_black_alpha(120)));
    p.text(a.center(), Align2::CENTER_CENTER, ph::CHECK, FontId::proportional(12.0), Color32::WHITE);
    p.circle(r.center(), 10.0, if hot(r) { Color32::from_gray(80) } else { GLASS }, Stroke::new(1.0, Color32::from_white_alpha(50)));
    p.text(r.center(), Align2::CENTER_CENTER, ph::X, FontId::proportional(12.0), Color32::WHITE);
    (a, r)
}

/// `p` inside the convex polygon `pts` (either winding).
fn inside(p: Pos2, pts: &[Pos2]) -> bool {
    let side = |i: usize| {
        let (e, q) = (pts[(i + 1) % pts.len()] - pts[i], p - pts[i]);
        e.x * q.y - e.y * q.x
    };
    (0..pts.len()).all(|i| side(i) >= 0.0) || (0..pts.len()).all(|i| side(i) <= 0.0)
}

fn seg_dist(p: Pos2, a: Pos2, b: Pos2) -> f32 {
    let ab = b - a;
    let t = ((p - a).dot(ab) / ab.length_sq().max(1e-6)).clamp(0.0, 1.0);
    p.distance(a + ab * t)
}
