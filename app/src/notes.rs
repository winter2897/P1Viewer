//! Image notes UI: Note tool (N), overlay, popover editor, list panel,
//! thumbnail badges, label projects (classes on Rect notes) and review of
//! detector suggestions. Model/storage/export: `crates/notes`. The hooks in
//! app.rs are one-liners into `Notes`.

use crate::adjust;
use crate::app::{glass, semibold, tool, BLUE, GLASS};
use crate::canvas;
use egui::{pos2, vec2, Align2, Color32, FontId, Id, Key, Modifiers, Pos2, Rect, Sense, Shape, Stroke, Ui, Vec2};
use egui_phosphor::regular as ph;
use notes::{Kind, LabelSet, Note, Status};
use pipeline::gpu::View;
use pipeline::Adjustments;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

const PANEL_W: f32 = adjust::WIDTH;
/// Same insets / secondary text as the Adjustments panel.
const PAD: f32 = 12.0;
const DIM: Color32 = Color32::from_gray(150);
const POPOVER_W: f32 = 264.0;
const PREFS: &str = "notes.prefs";
/// Screen points: press-drag shorter than this places a Pin instead of a Rect.
const DRAG_MIN: f32 = 6.0;
const HIT: f32 = 7.0;
/// Letters the viewer already uses (app.rs keys, N = note tool, S = next suggestion): not class shortcuts.
const RESERVED: &str = "AEFGINRS";

/// Where the image is on screen this frame (canvas transform + geometry adjustments).
#[derive(Clone)]
struct Frame {
    rect: Rect,
    /// SOURCE image size (full RAW px).
    size: Vec2,
    /// Canvas view; per the pipeline contract it refers to the OUTPUT (`pipeline::output_size`).
    view: View,
    adj: Adjustments,
}

impl Frame {
    /// Output size (px) the view refers to: the crop region, else the source size.
    fn out(&self) -> Vec2 {
        let (w, h) = pipeline::output_size(self.size.x as u32, self.size.y as u32, &self.adj);
        vec2(w as f32, h as f32)
    }

    /// Source uv (0..1) -> screen, through the same geometry as the shader. None if not shown (cropped away).
    fn to_screen(&self, uv: Pos2) -> Option<Pos2> {
        let [x, y] = pipeline::source_to_output([uv.x, uv.y], self.size.x as u32, self.size.y as u32, &self.adj)?;
        let out = self.out();
        Some(canvas::to_screen(self.rect, out, self.view, pos2(x * out.x, y * out.y)))
    }

    /// Screen -> source uv (inverse of `to_screen`).
    fn to_source(&self, p: Pos2) -> Pos2 {
        let v = (p - self.rect.center() - self.view.offset) / self.view.scale;
        let v = match self.view.quarter_turns % 4 {
            0 => v,
            1 => vec2(v.y, -v.x),
            2 => -v,
            _ => vec2(-v.y, v.x),
        };
        let out = self.out();
        let px = v + out / 2.0;
        let [x, y] = pipeline::output_to_source([px.x / out.x, px.y / out.y], self.size.x as u32, self.size.y as u32, &self.adj);
        pos2(x, y)
    }

    fn fit(&self) -> f32 {
        let s = if self.view.quarter_turns % 2 == 1 { vec2(self.out().y, self.out().x) } else { self.out() };
        (self.rect.width() / s.x).min(self.rect.height() / s.y)
    }
}

enum Press {
    Move { id: u64, start: Pos2, orig: [f32; 4], moved: bool },
    Create { start: Pos2 },
    /// Corner `i` of a Rect (order of `corners`).
    Resize { id: u64, corner: usize },
}

struct Edit {
    id: u64,
    focus: bool,
}

/// Screen shapes of the drawn notes, for hit testing on the next frame.
enum Hit {
    Pin(Pos2),
    Poly(Vec<Pos2>),
}

pub struct Notes {
    /// Note tool active: click = Pin, drag = Rect.
    pub tool: bool,
    /// Label mode (PLAN §10.1): drag = classed box, right panel = classes + this image's labels.
    pub label: bool,
    show: bool,
    panel: bool,
    color: [u8; 4],
    path: Option<PathBuf>,
    list: Vec<Note>,
    sel: Option<u64>,
    edit: Option<Edit>,
    press: Option<Press>,
    frame: Option<Frame>,
    hits: Vec<(u64, Hit, Option<Rect>)>,
    /// Notes per image seen (badges, folder label counts); the current image's is kept in step with `list`.
    cache: HashMap<PathBuf, Vec<Note>>,
    toast: Option<String>,
    /// Active project's label set.
    set: Option<LabelSet>,
    /// Label-set editor open (in the panel).
    labels: bool,
    /// "New project" form: name, start from the Power pole template.
    new_project: (String, bool),
    /// View to centre on a note (next suggestion), handed to app.rs by `panel`.
    jump: Option<(f32, Vec2)>,
    /// Left edge of the open notes panel (last frame): the popover stays left of it.
    panel_left: Option<f32>,
    /// On-image accept / reject buttons of suggestions (last frame).
    actions: Vec<(u64, Rect, Rect)>,
}

impl Notes {
    pub fn new(ctx: &egui::Context) -> Self {
        let (show, panel, color) = ctx.data_mut(|d| d.get_persisted::<(bool, bool, [u8; 4])>(Id::unique(PREFS))).unwrap_or((true, false, notes::PALETTE[0].1));
        let set = notes::active_project().and_then(|n| notes::load_project(&n).ok());
        Notes { tool: false, label: false, show, panel, color, path: None, list: Vec::new(), sel: None, edit: None, press: None, frame: None, hits: Vec::new(), cache: HashMap::new(), toast: None, set, labels: false, new_project: (String::new(), true), jump: None, panel_left: None, actions: Vec::new() }
    }

    fn persist(&self, ctx: &egui::Context) {
        ctx.data_mut(|d| d.insert_persisted(Id::unique(PREFS), (self.show, self.panel, self.color)));
    }

    /// The canvas must not pan with this press (it belongs to a note).
    pub fn owns_pointer(&self) -> bool {
        self.tool || self.press.is_some()
    }

    /// Active label project's name (done marks are kept per project).
    pub fn project(&self) -> Option<&str> {
        self.set.as_ref().map(|s| s.name.as_str())
    }

    pub fn take_toast(&mut self) -> Option<String> {
        self.toast.take()
    }

    /// `p`'s notes were rewritten on disk (AI Studio detection): drop the stale copy so the
    /// next frame reloads it and a later save can't overwrite the new suggestions.
    // ponytail: an edit saved in the same frame as the detector's write can still lose one side; a per-file lock if that ever bites.
    pub fn invalidate(&mut self, p: &Path) {
        self.cache.remove(p);
        if self.path.as_deref() == Some(p) {
            self.path = None;
        }
    }

    fn sync(&mut self, path: &Path) {
        if self.path.as_deref() != Some(path) {
            self.list = notes::load(path);
            self.cache.insert(path.to_path_buf(), self.list.clone());
            self.path = Some(path.to_path_buf());
            self.sel = None;
            self.edit = None;
            self.press = None;
            self.hits.clear();
        }
    }

    fn save(&mut self) {
        let Some(p) = self.path.clone() else { return };
        self.cache.insert(p.clone(), self.list.clone());
        if let Err(e) = notes::save(&p, &self.list) {
            self.toast = Some(format!("Could not save notes: {e}"));
        }
    }

    fn note_mut(&mut self, id: u64) -> Option<&mut Note> {
        self.list.iter_mut().find(|n| n.id == id)
    }

    fn delete(&mut self, id: u64) {
        self.list.retain(|n| n.id != id);
        if self.sel == Some(id) {
            self.sel = None;
        }
        if self.edit.as_ref().is_some_and(|e| e.id == id) {
            self.edit = None;
        }
        self.save();
    }

    fn close_edit(&mut self) {
        self.edit = None;
    }

    fn has_classes(&self) -> bool {
        self.set.as_ref().is_some_and(|s| !s.classes.is_empty())
    }

    /// Class name in the active set (the id if the class was deleted or belongs to another project).
    fn class_name(&self, id: &str) -> String {
        self.set.as_ref().and_then(|s| s.class(id)).map_or_else(|| id.to_string(), |c| c.name.clone())
    }

    /// On-image label: class and/or first text line ("Suggestion" for an unclassed one).
    fn label(&self, n: &Note) -> Option<String> {
        let l = match (n.class.as_deref().map(|c| self.class_name(c)), first_line(&n.text)) {
            (Some(c), Some(t)) => Some(format!("{c} · {t}")),
            (c, t) => c.or(t),
        };
        l.or_else(|| score(n).map(|_| "Suggestion".into()))
    }

    /// Set the class of a note; its colour becomes the class colour.
    fn assign(&mut self, id: u64, class: Option<String>) {
        let color = class.as_deref().and_then(|c| self.set.as_ref()?.class(c)).map(|c| c.color);
        if let Some(n) = self.note_mut(id) {
            n.class = class;
            n.color = color.unwrap_or(n.color);
            n.modified = notes::now();
        }
        self.save();
    }

    /// Accept (-> Manual) or reject (-> Rejected, hidden) a suggestion, then go to the next one.
    fn review(&mut self, id: u64, accept: bool) {
        if let Some(n) = self.note_mut(id) {
            n.status = if accept { Status::Manual } else { Status::Rejected };
            n.modified = notes::now();
        }
        self.save();
        if !self.next_suggestion() && !accept {
            self.sel = None;
            self.edit = None;
        }
    }

    /// Select the suggestion after the selected one (wrapping), open it and centre the view on it.
    fn next_suggestion(&mut self) -> bool {
        let ids: Vec<u64> = self.list.iter().filter(|n| matches!(n.status, Status::Suggested { .. })).map(|n| n.id).collect();
        let Some(&id) = ids.iter().find(|&&i| Some(i) > self.sel).or(ids.first()) else { return false };
        self.sel = Some(id);
        self.edit = Some(Edit { id, focus: false });
        if !self.show {
            self.show = true;
        }
        self.jump = self.list.iter().find(|n| n.id == id).and_then(|n| self.focus_view(n));
        true
    }

    /// Labels per class over `folder` (`Note::is_label`), from the cache.
    fn folder_counts(&mut self, folder: &[PathBuf]) -> BTreeMap<String, usize> {
        let mut m = BTreeMap::new();
        for f in folder {
            let list = self.cache.entry(f.clone()).or_insert_with(|| notes::load(f));
            for c in list.iter().filter(|n| n.is_label()).filter_map(|n| n.class.clone()) {
                *m.entry(c).or_insert(0) += 1;
            }
        }
        m
    }

    fn hit(&self, p: Pos2) -> Option<u64> {
        self.hits.iter().rev().find_map(|(id, h, label)| {
            let on = match h {
                Hit::Pin(tip) => p.distance(*tip - vec2(0.0, 15.0)) < 10.0 || p.distance(*tip) < HIT,
                Hit::Poly(pts) => (0..pts.len()).any(|i| seg_dist(p, pts[i], pts[(i + 1) % pts.len()]) < HIT),
            };
            (on || label.is_some_and(|l| l.contains(p))).then_some(*id)
        })
    }

    // --- canvas ----------------------------------------------------------------

    /// Call after the image is drawn. `size` = image size the `view` refers to
    /// (full RAW px), `adj` = live adjustments (geometry).
    pub fn canvas(&mut self, ui: &mut Ui, resp: &egui::Response, rect: Rect, size: Vec2, view: View, adj: &Adjustments, path: &Path) {
        self.sync(path);
        let fr = Frame { rect, size, view, adj: adj.clone() };
        let ctx = ui.ctx().clone();
        let typing = ctx.egui_wants_keyboard_input();
        if !typing {
            let k = |key| ctx.input_mut(|i| i.consume_key(Modifiers::NONE, key));
            if k(Key::N) {
                self.set_tool(!self.tool, &ctx);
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
                } else if kind == Kind::Rect {
                    let class = self.set.as_ref().and_then(|s| s.classes.iter().find(|c| c.key.and_then(|ch| Key::from_name(&ch.to_string())).is_some_and(k)).map(|c| c.id.clone()));
                    if class.is_some() {
                        self.assign(id, class);
                    }
                }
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
        } else if pressed && resp.is_pointer_button_down_on() {
            if let Some(o) = origin {
                // corner handles of the selected Rect resize it
                let handle = self.sel.filter(|_| self.show).and_then(|id| self.hits.iter().find(|h| h.0 == id)).and_then(|(id, h, _)| match h {
                    Hit::Poly(pts) => pts.iter().position(|c| c.distance(o) < HIT + 2.0).map(|i| (*id, i)),
                    Hit::Pin(_) => None,
                });
                let hit = if self.show { handle.map(|h| h.0).or_else(|| self.hit(o)) } else { None };
                if self.edit.as_ref().is_some_and(|e| Some(e.id) != hit) {
                    self.close_edit();
                }
                let src = fr.to_source(o);
                self.press = match hit.and_then(|id| self.list.iter().find(|n| n.id == id)) {
                    Some(n) if handle.is_some() => Some(Press::Resize { id: n.id, corner: handle.unwrap().1 }),
                    Some(n) => Some(Press::Move { id: n.id, start: src, orig: n.pos, moved: false }),
                    None if self.tool && (0.0..=1.0).contains(&src.x) && (0.0..=1.0).contains(&src.y) => Some(Press::Create { start: src }),
                    None => None,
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
        if let (Some(&Press::Resize { id, corner }), Some(c)) = (self.press.as_ref(), cur) {
            let c = c.clamp(Pos2::ZERO, pos2(1.0, 1.0));
            if let Some(n) = self.note_mut(id) {
                n.pos[if corner == 0 || corner == 3 { 0 } else { 2 }] = c.x;
                n.pos[if corner < 2 { 1 } else { 3 }] = c.y;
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
                Some(Press::Move { id, .. }) => self.edit = Some(Edit { id, focus: false }),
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
                    let id = notes::next_id(&self.list);
                    self.list.push(Note::new(id, kind, pos, self.color));
                    self.save();
                    self.sel = Some(id);
                    // with classes, keys pick the class: the text is one click away
                    self.edit = Some(Edit { id, focus: kind == Kind::Pin || !self.has_classes() });
                }
                None => {}
            }
        }

        if !self.show {
            self.hits.clear();
            return;
        }

        // draw
        let painter = ui.painter_at(rect);
        let hover = if self.press.is_none() { ptr.filter(|p| rect.contains(*p)).and_then(|p| self.hit(p)) } else { None };
        let (mut hits, mut actions) = (Vec::new(), Vec::new());
        for n in self.list.iter().filter(|n| n.status != Status::Rejected) {
            let col = c32(n.color);
            let emph = self.sel == Some(n.id) || hover == Some(n.id);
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
                    let tl = pts.iter().fold(pos2(f32::INFINITY, f32::INFINITY), |a, p| a.min(*p));
                    let mut label = label_text.map(|t| draw_tag(&painter, tl - vec2(0.0, 5.0), Align2::LEFT_BOTTOM, &t, score(n), col));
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
                    let c = c32(self.color);
                    let r = Rect::from_two_pos(a, p);
                    painter.rect_filled(r, 0.0, c.gamma_multiply(0.12));
                    draw_rect(&painter, &[r.left_top(), r.right_top(), r.right_bottom(), r.left_bottom()], c, false, false);
                }
            }
        }
        if self.tool && resp.hovered() {
            ctx.set_cursor_icon(egui::CursorIcon::Crosshair);
        }
        if let Some(id) = hover {
            ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
            let del = if cfg!(target_os = "macos") { "⌫" } else { "Del" };
            let action = ptr.and_then(|p| self.actions.iter().find(|a| a.1.contains(p) || a.2.contains(p)).map(|a| a.1.contains(p)));
            let text = match action {
                Some(true) => "Accept as a label · Enter".to_string(),
                Some(false) => format!("Reject: not a defect · {del}"),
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
        self.frame = Some(fr);
        self.popover(&ctx);
    }

    fn popover(&mut self, ctx: &egui::Context) {
        let Some(e) = &mut self.edit else { return };
        let (id, focus) = (e.id, std::mem::take(&mut e.focus));
        let Some(anchor) = self.hits.iter().find(|h| h.0 == id).map(|(_, h, _)| match h {
            Hit::Pin(tip) => *tip + vec2(16.0, 0.0),
            Hit::Poly(pts) => pts.iter().fold(pos2(f32::NEG_INFINITY, f32::INFINITY), |a, p| pos2(a.x.max(p.x), a.y.min(p.y))) + vec2(10.0, 0.0),
        }) else {
            return;
        };
        let Some(i) = self.list.iter().position(|n| n.id == id) else { return };
        let mut n = self.list[i].clone();
        let (mut changed, mut close, mut delete) = (false, false, false);
        let (mut class, mut review) = (None, None);
        let set = self.set.clone();
        let suggested = match &n.status {
            Status::Suggested { model, score } => Some((*score, model.clone())),
            _ => None,
        };
        // left of the notes panel, below the toolbar, above the status bar
        let mut room = ctx.content_rect();
        room.max.x = self.panel_left.map_or(room.max.x, |x| x - 8.0);
        room.min.y += 92.0;
        room.max.y -= 28.0;
        let iw = POPOVER_W - 2.0 * PAD;
        egui::Area::new(Id::unique(("note_edit", id))).fixed_pos(anchor).order(egui::Order::Foreground).constrain_to(room).show(ctx, |ui| {
            glass(14).inner_margin(egui::Margin { left: PAD as i8, right: PAD as i8, top: 0, bottom: PAD as i8 }).show(ui, |ui| {
                ui.set_width(iw);
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);

                // header: kind icon, title, score, delete
                let (r, _) = ui.allocate_exact_size(vec2(iw, 42.0), Sense::hover());
                let icon = if suggested.is_some() { ph::SPARKLE } else if n.kind == Kind::Pin { ph::MAP_PIN } else { ph::BOUNDING_BOX };
                ui.painter().text(pos2(r.left() + 7.0, r.center().y), Align2::CENTER_CENTER, icon, FontId::proportional(15.0), c32(n.color));
                let title = if suggested.is_some() { "Suggestion" } else if n.kind == Kind::Pin { "Pin note" } else { "Region note" };
                let t = ui.painter().text(pos2(r.left() + 20.0, r.center().y), Align2::LEFT_CENTER, title, semibold(13.0), Color32::WHITE);
                if let Some((score, model)) = &suggested {
                    let g = ui.painter().layout_no_wrap(format!("{:.0}%", score * 100.0), FontId::proportional(11.0), Color32::from_gray(210));
                    let b = Rect::from_min_size(pos2(t.right() + 8.0, r.center().y - 9.0), vec2(g.size().x + 14.0, 18.0));
                    ui.painter().rect_filled(b, 9.0, Color32::from_white_alpha(22));
                    ui.painter().galley(b.center() - g.size() / 2.0, g, Color32::WHITE);
                    ui.interact(b, Id::unique("note_score"), Sense::hover()).on_hover_text(format!("Detector confidence · {model}"));
                }
                let del = if cfg!(target_os = "macos") { "Delete note (⌫)" } else { "Delete note (Del)" };
                if adjust::icon_button(ui, Rect::from_center_size(pos2(r.right() - 10.0, r.center().y), vec2(24.0, 24.0)), ph::TRASH, del).clicked() {
                    delete = true;
                }
                if ui.input(|i| i.key_pressed(Key::Escape)) || ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Enter)) {
                    close = true;
                }

                // class (Rect only)
                if n.kind == Kind::Rect {
                    caption(ui, "Class");
                    match &set {
                        Some(s) if !s.classes.is_empty() => {
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = vec2(5.0, 5.0);
                                for c in &s.classes {
                                    let on = n.class.as_deref() == Some(c.id.as_str());
                                    if chip(ui, c, on).clicked() {
                                        class = Some((!on).then(|| c.id.clone()));
                                    }
                                }
                            });
                        }
                        Some(_) => hint(ui, "This project has no classes yet. Add them in the Notes panel.", 0.0),
                        None => hint(ui, "Choose a label project in the Notes panel to classify this region.", 0.0),
                    }
                }

                // text
                caption(ui, "Note");
                let te = egui::Frame::new()
                    .fill(Color32::from_black_alpha(60))
                    .corner_radius(6)
                    .inner_margin(egui::Margin::symmetric(8, 6))
                    .show(ui, |ui| ui.add(egui::TextEdit::multiline(&mut n.text).frame(egui::Frame::NONE).hint_text("Describe what's abnormal…").desired_rows(3).desired_width(f32::INFINITY)))
                    .inner;
                if focus {
                    te.request_focus();
                }
                changed |= te.changed();

                // colour: a classed note takes its class colour
                if n.class.is_none() {
                    caption(ui, "Colour");
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        for (name, c) in notes::PALETTE {
                            if swatch(ui, c, n.color == c).on_hover_text(name).clicked() {
                                n.color = c;
                                changed = true;
                            }
                        }
                        let mut c = c32(n.color);
                        if egui::color_picker::color_edit_button_srgba(ui, &mut c, egui::color_picker::Alpha::Opaque).on_hover_text("Custom colour").changed() {
                            n.color = c.to_array();
                            changed = true;
                        }
                    });
                }

                // footer: date + actions (same pills as Adjustments' Cancel / Apply)
                ui.add_space(12.0);
                let (r, _) = ui.allocate_exact_size(vec2(iw, 26.0), Sense::hover());
                ui.painter().text(pos2(r.left(), r.center().y), Align2::LEFT_CENTER, notes::iso_utc(n.modified)[..10].to_string(), FontId::proportional(10.5), Color32::from_gray(120));
                let right = Rect::from_min_max(pos2(r.right() - 70.0, r.top()), r.max);
                if suggested.is_some() {
                    if pill(ui, right, "Accept", BLUE, true).on_hover_text("Keep as a label (Enter)").clicked() {
                        review = Some(true);
                    }
                    let rej = if cfg!(target_os = "macos") { "Not a defect (⌫)" } else { "Not a defect (Del)" };
                    if pill(ui, right.translate(vec2(-76.0, 0.0)), "Reject", Color32::from_white_alpha(28), true).on_hover_text(rej).clicked() {
                        review = Some(false);
                    }
                } else if pill(ui, right, "Done", BLUE, true).on_hover_text(if cfg!(target_os = "macos") { "⌘↩" } else { "Ctrl+Enter" }).clicked() {
                    close = true;
                }
            });
        });
        if delete {
            self.delete(id);
            return;
        }
        if let Some(c) = class {
            n.color = c.as_deref().and_then(|c| set.as_ref()?.class(c)).map_or(n.color, |c| c.color);
            n.class = c;
            changed = true;
        } else if changed && n.color != self.list[i].color {
            self.color = n.color;
            self.persist(ctx);
        }
        if changed {
            n.modified = notes::now();
            self.list[i] = n;
            self.save();
        }
        if close {
            self.close_edit();
        }
        if let Some(accept) = review {
            self.review(id, accept);
        }
    }

    fn set_tool(&mut self, on: bool, ctx: &egui::Context) {
        self.tool = on;
        if on && !self.show {
            self.show = true;
            self.persist(ctx);
        }
    }

    // --- chrome ----------------------------------------------------------------

    /// Toolbar buttons (inside the toolbar's horizontal layout).
    pub fn toolbar(&mut self, ui: &mut Ui) {
        if tool(ui, ph::MAP_PIN_PLUS, self.tool, "Note: click to pin, drag for a region (N)").clicked() {
            self.set_tool(!self.tool, ui.ctx());
        }
        if tool(ui, ph::LIST_BULLETS, self.panel, "Notes list").clicked() {
            self.panel = !self.panel;
            self.persist(ui.ctx());
        }
    }

    /// Notes list panel (if open), `right_inset` = space taken on the right by
    /// other panels. Returns a view (zoom, offset) to centre on a clicked note.
    pub fn panel(&mut self, ui: &mut Ui, full: Rect, right_inset: f32, folder: &[PathBuf]) -> Option<(f32, Vec2)> {
        let jump = self.jump.take();
        self.panel_left = None;
        if !self.panel {
            return jump;
        }
        let ctx = ui.ctx().clone();
        let mut focus = None;
        let x = full.right() - PANEL_W - 10.0 - right_inset;
        // ponytail: the centred toolbar is ~300 pt wide; drop below it when the panel would cover it
        let y = if x < full.center().x + 160.0 { full.top() + 96.0 } else { full.top() + 46.0 };
        let max_h = (full.bottom() - 90.0 - y).max(140.0); // stays above the bottom bar
        self.panel_left = Some(x);
        egui::Area::new(Id::unique("notes_panel")).fixed_pos(pos2(x, y)).order(egui::Order::Foreground).show(&ctx, |ui| {
            glass(14).show(ui, |ui| {
                ui.set_width(PANEL_W);
                ui.set_max_height(max_h);
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                self.header_ui(ui, folder);
                egui::ScrollArea::vertical().auto_shrink([false, true]).show(ui, |ui| {
                    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                    self.project_ui(ui);
                    if self.labels {
                        self.labels_ui(ui);
                    } else {
                        self.progress_ui(ui, folder);
                    }
                    self.review_ui(ui);
                    focus = self.list_ui(ui);
                    ui.add_space(6.0);
                });
            });
        });
        focus.or(jump)
    }

    /// "Notes  3" + show/hide, export, close (Adjustments header metrics).
    fn header_ui(&mut self, ui: &mut Ui, folder: &[PathBuf]) {
        let ctx = ui.ctx().clone();
        let (r, _) = ui.allocate_exact_size(vec2(PANEL_W, 44.0), Sense::hover());
        let t = ui.painter().text(pos2(r.left() + PAD, r.center().y), Align2::LEFT_CENTER, "Notes", semibold(13.0), Color32::WHITE);
        let shown = self.list.iter().filter(|n| n.status != Status::Rejected).count();
        ui.painter().text(pos2(t.right() + 6.0, r.center().y), Align2::LEFT_CENTER, shown.to_string(), FontId::proportional(11.5), DIM);
        let b = |k: f32| Rect::from_center_size(pos2(r.right() - PAD - 10.0 - k * 28.0, r.center().y), vec2(24.0, 24.0));
        if adjust::icon_button(ui, b(0.0), ph::X, "Close").clicked() {
            self.panel = false;
            self.persist(&ctx);
        }
        let ex = adjust::icon_button(ui, b(1.0), ph::EXPORT, "Export this folder's notes");
        egui::Popup::menu(&ex).show(|ui| {
            for (label, ext) in [("Export folder notes as CSV…", "csv"), ("Export folder notes as JSON…", "json")] {
                if ui.button(label).clicked() {
                    self.export(folder, ext);
                }
            }
        });
        let (eye, tip) = if self.show { (ph::EYE, "Hide notes on image") } else { (ph::EYE_SLASH, "Show notes on image") };
        if adjust::icon_button(ui, b(2.0), eye, tip).clicked() {
            self.show = !self.show;
            self.persist(&ctx);
        }
    }

    /// Label project: [name ⇅] + (like Presets), pencil = edit classes, empty state.
    fn project_ui(&mut self, ui: &mut Ui) {
        let bar = section(ui, "Label project");
        if self.set.is_some() {
            let (icon, tip) = if self.labels { (ph::CHECK, "Done editing classes") } else { (ph::PENCIL_SIMPLE, "Edit classes") };
            if adjust::icon_button(ui, Rect::from_center_size(pos2(bar.right() - PAD - 10.0, bar.center().y), vec2(24.0, 24.0)), icon, tip).clicked() {
                self.labels = !self.labels;
            }
        }
        let (r, _) = ui.allocate_exact_size(vec2(PANEL_W, 34.0), Sense::hover());
        let field = Rect::from_min_max(pos2(r.left() + PAD, r.top() + 5.0), pos2(r.right() - 36.0, r.bottom() - 5.0));
        let cur = self.set.as_ref().map(|s| s.name.clone());
        let resp = adjust::dropdown(ui, field, cur.as_deref().unwrap_or("None"));
        let mut pick = None;
        egui::Popup::menu(&resp).show(|ui| {
            let names = notes::list_projects();
            if names.is_empty() {
                ui.label(egui::RichText::new("No projects yet").color(DIM));
            }
            for name in names {
                if ui.selectable_label(Some(&name) == cur.as_ref(), &name).clicked() {
                    pick = Some(name);
                }
            }
        });
        let plus = adjust::icon_button(ui, Rect::from_center_size(pos2(r.right() - 18.0, r.center().y), vec2(24.0, 24.0)), ph::PLUS, "New label project…");
        let mut create = None;
        egui::Popup::menu(&plus).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
            ui.set_width(230.0);
            ui.label(egui::RichText::new("New label project").font(semibold(12.5)));
            ui.add_space(6.0);
            let (name, template) = &mut self.new_project;
            let te = ui.add(egui::TextEdit::singleline(name).hint_text("e.g. Power poles – Customer A").margin(vec2(8.0, 5.0)).desired_width(230.0));
            ui.add_space(4.0);
            switch(ui, template, "Start from the Power pole template");
            ui.add_space(6.0);
            let ok = !name.trim().is_empty();
            let (r, _) = ui.allocate_exact_size(vec2(230.0, 26.0), Sense::hover());
            if pill(ui, Rect::from_min_max(pos2(r.right() - 76.0, r.top()), r.max), "Create", BLUE, ok).clicked() || ok && te.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                create = Some((name.trim().to_string(), *template));
                ui.close();
            }
        });
        if let Some(name) = pick {
            match notes::load_project(&name).and_then(|s| notes::set_active_project(&name).map(|_| s)) {
                Ok(s) => self.set = Some(s),
                Err(e) => self.toast = Some(format!("Could not open project {name}: {e}")),
            }
        }
        if self.set.is_none() {
            hint(ui, "No label project yet. A project holds the defect classes you label and train on.", PAD);
            let (r, _) = ui.allocate_exact_size(vec2(PANEL_W, 26.0), Sense::hover());
            if pill(ui, Rect::from_min_max(pos2(r.left() + PAD, r.top()), pos2(r.right() - PAD, r.bottom())), "Start from the Power pole template", Color32::from_white_alpha(28), true).clicked() {
                let names = notes::list_projects();
                let name = (1..).map(|i| if i == 1 { "Power pole".to_string() } else { format!("Power pole {i}") }).find(|n| !names.contains(n)).unwrap();
                create = Some((name, true));
            }
            ui.add_space(10.0);
        }
        if let Some((name, template)) = create {
            if notes::list_projects().contains(&name) {
                self.toast = Some(format!("A project named {name} already exists"));
                return;
            }
            let set = LabelSet { name: name.clone(), classes: if template { notes::power_pole_template().classes } else { Vec::new() }, ..Default::default() };
            match notes::save_project(&set).and_then(|_| notes::set_active_project(&name)) {
                Ok(()) => {
                    self.set = Some(set);
                    self.labels = !template;
                    self.new_project.0.clear();
                }
                Err(e) => self.toast = Some(format!("Could not create project: {e}")),
            }
        }
    }

    /// Label-set editor: colour, name, 1-key shortcut, delete; add class.
    fn labels_ui(&mut self, ui: &mut Ui) {
        let Some(set) = &mut self.set else { return };
        let bar = section(ui, "Classes");
        if pill(ui, Rect::from_center_size(pos2(bar.right() - PAD - 28.0, bar.center().y), vec2(56.0, 22.0)), "Done", BLUE, true).clicked() {
            self.labels = false;
        }
        let (mut changed, mut del, mut key) = (false, None, None);
        if set.classes.is_empty() {
            hint(ui, "No classes yet. Add the defect types this customer wants found.", PAD);
        }
        let tip = format!("Shortcut key: 0–9 or a letter (not {})", RESERVED.chars().map(String::from).collect::<Vec<_>>().join(" "));
        for (i, c) in set.classes.iter_mut().enumerate() {
            let (r, _) = ui.allocate_exact_size(vec2(PANEL_W, 32.0), Sense::hover());
            // colour: palette + custom picker in a popup
            let sw = Rect::from_center_size(pos2(r.left() + PAD + 9.0, r.center().y), vec2(20.0, 20.0));
            let resp = ui.interact(sw, Id::unique(("class_colour", i)), Sense::click()).on_hover_text("Colour");
            ui.painter().circle(sw.center(), 7.5, c32(c.color), Stroke::new(if resp.hovered() { 2.0 } else { 1.0 }, Color32::from_white_alpha(if resp.hovered() { 160 } else { 60 })));
            egui::Popup::menu(&resp).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    for (name, p) in notes::PALETTE {
                        if swatch(ui, p, c.color == p).on_hover_text(name).clicked() {
                            c.color = p;
                            changed = true;
                        }
                    }
                });
                ui.add_space(6.0);
                let mut col = c32(c.color);
                if egui::color_picker::color_picker_color32(ui, &mut col, egui::color_picker::Alpha::Opaque) {
                    c.color = col.to_array();
                    changed = true;
                }
            });
            // name
            let name = Rect::from_min_max(pos2(sw.right() + 8.0, r.top() + 4.0), pos2(r.right() - PAD - 58.0, r.bottom() - 4.0));
            ui.painter().rect_filled(name, 6.0, Color32::from_black_alpha(60));
            changed |= ui.put(name, egui::TextEdit::singleline(&mut c.name).frame(egui::Frame::NONE).margin(egui::Margin::symmetric(8, 4)).align(Align2::LEFT_CENTER).font(FontId::proportional(12.0))).changed();
            // shortcut keycap
            let kr = Rect::from_min_size(pos2(name.right() + 6.0, name.top()), vec2(24.0, name.height()));
            ui.painter().rect(kr, 6.0, Color32::from_black_alpha(60), Stroke::new(1.0, Color32::from_white_alpha(25)), egui::StrokeKind::Inside);
            let mut k = c.key.map(String::from).unwrap_or_default();
            if ui.put(kr, egui::TextEdit::singleline(&mut k).frame(egui::Frame::NONE).char_limit(1).margin(egui::Margin::symmetric(0, 4)).align(Align2::CENTER_CENTER).font(semibold(12.0))).on_hover_text(&tip).changed() {
                key = Some((i, k.chars().next().map(|c| c.to_ascii_uppercase())));
            }
            if adjust::icon_button(ui, Rect::from_center_size(pos2(r.right() - PAD - 10.0, r.center().y), vec2(24.0, 24.0)), ph::TRASH, "Delete class (its notes keep the class id)").clicked() {
                del = Some(i);
            }
        }
        if let Some((i, k)) = key {
            let ok = k.is_none_or(|k| k.is_ascii_alphanumeric() && !RESERVED.contains(k) && !set.classes.iter().enumerate().any(|(j, c)| j != i && c.key == Some(k)));
            if ok {
                set.classes[i].key = k;
                changed = true;
            }
        }
        if let Some(i) = del {
            set.classes.remove(i);
            changed = true;
        }
        let (r, resp) = ui.allocate_exact_size(vec2(PANEL_W, 34.0), Sense::click());
        if resp.hovered() {
            ui.painter().rect_filled(r.shrink2(vec2(PAD - 6.0, 3.0)), 6.0, Color32::from_white_alpha(14));
        }
        ui.painter().text(pos2(r.left() + PAD + 9.0, r.center().y), Align2::CENTER_CENTER, ph::PLUS, FontId::proportional(13.0), BLUE);
        ui.painter().text(pos2(r.left() + PAD + 26.0, r.center().y), Align2::LEFT_CENTER, "Add class", semibold(12.0), BLUE);
        if resp.clicked() {
            let key = "1234567890".chars().find(|k| set.classes.iter().all(|c| c.key != Some(*k)));
            set.classes.push(notes::Class { id: set.new_id("New class"), name: "New class".into(), color: notes::PALETTE[set.classes.len() % notes::PALETTE.len()].1, key });
            changed = true;
        }
        if changed {
            if let Err(e) = notes::save_project(set) {
                self.toast = Some(format!("Could not save project: {e}"));
            }
        }
    }

    /// Per class: dot, name, n/100, thin bar (labels in this folder vs the training minimum).
    fn progress_ui(&mut self, ui: &mut Ui, folder: &[PathBuf]) {
        let Some(set) = self.set.clone() else { return };
        let bar = section(ui, "Training labels");
        ui.painter().text(pos2(bar.right() - PAD, bar.center().y), Align2::RIGHT_CENTER, format!("this folder · min {}", notes::MIN_PER_CLASS), FontId::proportional(10.5), DIM);
        if set.classes.is_empty() {
            hint(ui, "This project has no classes yet. Use the pencil above to add them.", PAD);
            return;
        }
        let counts = self.folder_counts(folder);
        for c in &set.classes {
            let n = counts.get(&c.id).copied().unwrap_or(0);
            let done = n >= notes::MIN_PER_CLASS;
            let (r, _) = ui.allocate_exact_size(vec2(PANEL_W, 27.0), Sense::hover());
            let (x0, x1, y) = (r.left() + PAD, r.right() - PAD, r.top() + 11.0);
            let p = ui.painter();
            p.circle_filled(pos2(x0 + 4.0, y), 4.0, c32(c.color));
            let count = p.text(pos2(x1, y), Align2::RIGHT_CENTER, format!("{n}/{}", notes::MIN_PER_CLASS), FontId::proportional(11.0), if done { Color32::from_rgb(48, 209, 88) } else { DIM });
            let mut job = egui::text::LayoutJob::simple_singleline(c.name.clone(), semibold(11.5), Color32::from_gray(235));
            job.wrap = egui::text::TextWrapping::truncate_at_width(count.left() - x0 - 22.0);
            let g = p.layout_job(job);
            p.galley(pos2(x0 + 14.0, y - g.size().y / 2.0), g, Color32::WHITE);
            let track = Rect::from_min_max(pos2(x0 + 14.0, r.bottom() - 6.0), pos2(x1, r.bottom() - 4.0));
            p.rect_filled(track, 1.0, Color32::from_white_alpha(28));
            let f = (n as f32 / notes::MIN_PER_CLASS as f32).min(1.0);
            if f > 0.0 {
                p.rect_filled(Rect::from_min_max(track.min, pos2(track.left() + track.width() * f, track.bottom())), 1.0, if done { Color32::from_rgb(48, 209, 88) } else { c32(c.color) });
            }
        }
        ui.add_space(6.0);
    }

    /// Suggestions waiting on this image: count, Review, key hints.
    fn review_ui(&mut self, ui: &mut Ui) {
        let k = self.list.iter().filter(|n| score(n).is_some()).count();
        if k == 0 {
            return;
        }
        ui.add_space(4.0);
        let (r, _) = ui.allocate_exact_size(vec2(PANEL_W, 62.0), Sense::hover());
        let card = r.shrink2(vec2(PAD - 4.0, 0.0));
        ui.painter().rect(card, 10.0, Color32::from_rgba_unmultiplied(10, 132, 255, 34), Stroke::new(1.0, Color32::from_rgba_unmultiplied(10, 132, 255, 90)), egui::StrokeKind::Inside);
        let y = card.top() + 19.0;
        ui.painter().text(pos2(card.left() + 16.0, y), Align2::CENTER_CENTER, ph::SPARKLE, FontId::proportional(14.0), BLUE);
        ui.painter().text(pos2(card.left() + 30.0, y), Align2::LEFT_CENTER, format!("{k} suggestion{} to review", if k == 1 { "" } else { "s" }), semibold(12.0), Color32::WHITE);
        if pill(ui, Rect::from_center_size(pos2(card.right() - 38.0, y), vec2(60.0, 22.0)), "Review", BLUE, true).on_hover_text("Next suggestion (S)").clicked() {
            self.next_suggestion();
        }
        let p = ui.painter();
        let mut x = card.left() + 12.0;
        let del = if cfg!(target_os = "macos") { ph::BACKSPACE } else { "Del" };
        for (key, what) in [("S", "next"), (ph::KEY_RETURN, "accept"), (del, "reject")] {
            x = keycap(p, pos2(x, card.bottom() - 15.0), key) + 5.0;
            x = p.text(pos2(x, card.bottom() - 15.0), Align2::LEFT_CENTER, what, FontId::proportional(10.5), DIM).right() + 12.0;
        }
        ui.add_space(4.0);
    }

    /// Notes of this image (click = centre and zoom on it).
    fn list_ui(&mut self, ui: &mut Ui) -> Option<(f32, Vec2)> {
        section(ui, "On this image");
        if !self.list.iter().any(|n| n.status != Status::Rejected) {
            hint(ui, "No notes yet. Press N, then click to pin a point or drag a region.", PAD);
            return None;
        }
        let ctx = ui.ctx().clone();
        let mut focus = None;
        for n in self.list.clone().into_iter().filter(|n| n.status != Status::Rejected) {
            let (row, resp) = ui.allocate_exact_size(vec2(PANEL_W, 28.0), Sense::click());
            let r = row.shrink2(vec2(PAD - 6.0, 1.0));
            let sel = self.sel == Some(n.id);
            if sel || resp.hovered() {
                ui.painter().rect_filled(r, 6.0, Color32::from_white_alpha(if sel { 26 } else { 12 }));
            }
            let p = ui.painter();
            p.circle_filled(pos2(r.left() + 12.0, r.center().y), 4.0, c32(n.color));
            let icon = if score(&n).is_some() { ph::SPARKLE } else if n.kind == Kind::Pin { ph::MAP_PIN } else { ph::BOUNDING_BOX };
            p.text(pos2(r.left() + 26.0, r.center().y), Align2::CENTER_CENTER, icon, FontId::proportional(12.0), DIM);
            let right = match score(&n) {
                Some(s) => p.text(pos2(r.right() - 8.0, r.center().y), Align2::RIGHT_CENTER, format!("{:.0}%", s * 100.0), FontId::proportional(11.0), DIM).left() - 6.0,
                None => r.right() - 8.0,
            };
            let (t, col) = match self.label(&n) {
                Some(t) => (t, Color32::from_gray(230)),
                None => ("Untitled".to_string(), Color32::from_gray(120)),
            };
            let mut job = egui::text::LayoutJob::simple_singleline(t, FontId::proportional(12.0), col);
            job.wrap = egui::text::TextWrapping::truncate_at_width(right - r.left() - 38.0);
            let g = p.layout_job(job);
            p.galley(pos2(r.left() + 38.0, r.center().y - g.size().y / 2.0), g, Color32::WHITE);
            let resp = if n.text.trim().is_empty() { resp } else { resp.on_hover_text(n.text.trim()) };
            if resp.clicked() {
                self.sel = Some(n.id);
                if !self.show {
                    self.show = true;
                    self.persist(&ctx);
                }
                focus = self.focus_view(&n);
            }
        }
        focus
    }

    /// Zoom/offset that centres `n` (a region fills about half the view).
    fn focus_view(&self, n: &Note) -> Option<(f32, Vec2)> {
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

    fn export(&mut self, folder: &[PathBuf], ext: &str) {
        let dir = folder.first().and_then(|f| f.parent());
        let stem = dir.and_then(|d| d.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "notes".into());
        let mut dlg = rfd::FileDialog::new().set_file_name(format!("{stem} notes.{ext}")).add_filter(ext.to_uppercase(), &[ext]);
        if let Some(d) = dir {
            dlg = dlg.set_directory(d);
        }
        if let Some(out) = dlg.save_file() {
            self.toast = Some(match notes::export(folder, &out) {
                Ok(n) => format!("Exported {n} notes to {}", out.display()),
                Err(e) => format!("Notes export failed: {e}"),
            });
        }
    }

    /// Note-count badge in the top-right corner of a thumbnail.
    pub fn badge(&mut self, ui: &Ui, r: Rect, p: &Path) {
        let n = self.cache.entry(p.to_path_buf()).or_insert_with(|| notes::load(p)).iter().filter(|n| n.status != Status::Rejected).count();
        if n == 0 {
            return;
        }
        let g = ui.painter().layout_no_wrap(format!("{} {n}", ph::MAP_PIN), FontId::proportional(10.0), Color32::WHITE);
        let b = Rect::from_min_size(pos2(r.right() - g.size().x - 14.0, r.top() + 4.0), g.size() + vec2(10.0, 4.0));
        ui.painter().rect_filled(b, b.height() / 2.0, GLASS);
        ui.painter().galley(b.min + vec2(5.0, 2.0), g, Color32::WHITE);
    }
}

// --- drawing -----------------------------------------------------------------

fn c32([r, g, b, a]: [u8; 4]) -> Color32 {
    Color32::from_rgba_unmultiplied(r, g, b, a)
}

fn first_line(t: &str) -> Option<String> {
    Some(t.trim().lines().next()?.trim().to_string())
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

/// Score of a suggestion (None for reviewed notes).
fn score(n: &Note) -> Option<f32> {
    match n.status {
        Status::Suggested { score, .. } => Some(score),
        _ => None,
    }
}

// --- panel widgets (Adjustments look) ------------------------------------------

/// Tinted section bar as in Adjustments; returns its rect for trailing controls.
fn section(ui: &mut Ui, title: &str) -> Rect {
    let top = ui.cursor().min;
    adjust::section(ui, title);
    Rect::from_min_size(top, vec2(ui.available_width(), 30.0))
}

/// Small grey caption above a popover group.
fn caption(ui: &mut Ui, t: &str) {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 24.0), Sense::hover());
    ui.painter().text(pos2(r.left(), r.bottom() - 7.0), Align2::LEFT_CENTER, t, FontId::proportional(11.0), DIM);
}

/// Wrapped grey empty-state text, `inset` from both sides.
fn hint(ui: &mut Ui, t: &str, inset: f32) {
    ui.horizontal(|ui| {
        ui.add_space(inset);
        ui.vertical(|ui| {
            ui.set_max_width(ui.available_width() - inset);
            ui.add(egui::Label::new(egui::RichText::new(t).size(11.5).color(DIM)).wrap());
        });
    });
    ui.add_space(8.0);
}

/// Rounded button as Adjustments' Cancel / Apply, with a disabled look.
fn pill(ui: &mut Ui, r: Rect, t: &str, fill: Color32, enabled: bool) -> egui::Response {
    let resp = ui.interact(r, Id::unique(("note_pill", t, r.min.x as i32, r.min.y as i32)), if enabled { Sense::click() } else { Sense::hover() });
    let fill = if !enabled { Color32::from_white_alpha(14) } else if resp.hovered() { fill.gamma_multiply(1.25) } else { fill };
    ui.painter().rect_filled(r, r.height() / 2.0, fill);
    ui.painter().text(r.center(), Align2::CENTER_CENTER, t, semibold(12.0), if enabled { Color32::WHITE } else { Color32::from_gray(110) });
    resp
}

/// Switch as Adjustments' "Compare with original".
fn switch(ui: &mut Ui, on: &mut bool, t: &str) {
    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 26.0), Sense::click());
    let sw = Rect::from_center_size(pos2(r.left() + 13.0, r.center().y), vec2(26.0, 15.0));
    ui.painter().rect_filled(sw, 7.5, if *on { BLUE } else { Color32::from_white_alpha(40) });
    ui.painter().circle_filled(pos2(if *on { sw.right() - 7.5 } else { sw.left() + 7.5 }, sw.center().y), 6.0, Color32::WHITE);
    ui.painter().text(pos2(sw.right() + 9.0, r.center().y), Align2::LEFT_CENTER, t, FontId::proportional(11.5), Color32::from_gray(225));
    if resp.clicked() {
        *on = !*on;
    }
}

/// Colour dot; white ring when chosen.
fn swatch(ui: &mut Ui, c: [u8; 4], on: bool) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::click());
    ui.painter().circle_filled(r.center(), 7.0, c32(c));
    if on || resp.hovered() {
        ui.painter().circle_stroke(r.center(), 9.0, Stroke::new(if on { 1.5 } else { 1.0 }, Color32::from_white_alpha(if on { 255 } else { 120 })));
    }
    resp
}

/// Class choice in the popover: dot, name, shortcut keycap; filled with the class colour when chosen.
fn chip(ui: &mut Ui, c: &notes::Class, on: bool) -> egui::Response {
    let g = ui.painter().layout_no_wrap(c.name.clone(), FontId::proportional(11.5), Color32::WHITE);
    let w = 22.0 + g.size().x + if c.key.is_some() { 24.0 } else { 10.0 };
    let (r, resp) = ui.allocate_exact_size(vec2(w, 24.0), Sense::click());
    let col = c32(c.color);
    let fill = if on { col.gamma_multiply(0.38) } else { Color32::from_white_alpha(if resp.hovered() { 26 } else { 13 }) };
    ui.painter().rect(r, 12.0, fill, Stroke::new(1.0, if on { col } else { Color32::TRANSPARENT }), egui::StrokeKind::Inside);
    ui.painter().circle_filled(pos2(r.left() + 12.0, r.center().y), 4.0, col);
    ui.painter().galley(pos2(r.left() + 21.0, r.center().y - g.size().y / 2.0), g, Color32::WHITE);
    if let Some(k) = c.key {
        keycap(ui.painter(), pos2(r.right() - 20.0, r.center().y), &k.to_string());
    }
    resp.on_hover_text(match c.key {
        Some(k) => format!("{} (key {k})", c.name),
        None => c.name.clone(),
    })
}

/// Small keyboard key with its left edge at `at`; returns its right edge.
fn keycap(p: &egui::Painter, at: Pos2, t: &str) -> f32 {
    let g = p.layout_no_wrap(t.to_string(), FontId::proportional(10.0), Color32::from_gray(215));
    let r = Rect::from_min_size(pos2(at.x, at.y - 8.0), vec2((g.size().x + 8.0).max(16.0), 16.0));
    p.rect(r, 4.0, Color32::from_white_alpha(16), Stroke::new(1.0, Color32::from_white_alpha(30)), egui::StrokeKind::Inside);
    p.galley(r.center() - g.size() / 2.0, g, Color32::WHITE);
    r.right()
}

fn seg_dist(p: Pos2, a: Pos2, b: Pos2) -> f32 {
    let ab = b - a;
    let t = ((p - a).dot(ab) / ab.length_sq().max(1e-6)).clamp(0.0, 1.0);
    p.distance(a + ab * t)
}

#[cfg(test)]
mod tests {
    use egui::{pos2, vec2, Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect};
    use notes::{Kind, Note, Status};

    /// Same temp HOME/APPDATA as loader.rs's test (env vars are process-wide): never the user's real notes.
    fn rig(img: &'static str) -> Rig {
        let home = std::env::temp_dir().join(format!("p1v-test-{}", std::process::id()));
        std::env::set_var("HOME", &home);
        std::env::set_var("APPDATA", &home);
        let ctx = egui::Context::default();
        Rig { notes: super::Notes::new(&ctx), ctx, t: 0.0, img }
    }

    /// Drives `Notes::canvas` headlessly: 1000x750 image shown at 0.8 = exactly the 800x600 screen.
    struct Rig {
        ctx: egui::Context,
        notes: super::Notes,
        t: f64,
        img: &'static str,
    }
    impl Rig {
        fn frame(&mut self, events: Vec<Event>) {
            self.t += 0.1;
            let input = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0))), time: Some(self.t), events, ..Default::default() };
            let (notes, img) = (&mut self.notes, self.img);
            let mut out = self.ctx.run_ui(input, |ui| {
                let rect = Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0));
                let resp = ui.interact(rect, egui::Id::unique("canvas"), egui::Sense::click_and_drag());
                let view = pipeline::gpu::View { scale: 0.8, offset: egui::Vec2::ZERO, quarter_turns: 0 };
                notes.canvas(ui, &resp, rect, vec2(1000.0, 750.0), view, &Default::default(), std::path::Path::new(img));
            });
            out.textures_delta.clear();
        }
        fn button(&mut self, p: Pos2, pressed: bool) {
            self.frame(vec![Event::PointerButton { pos: p, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE }]);
        }
        fn drag(&mut self, a: Pos2, b: Pos2) {
            self.frame(vec![Event::PointerMoved(a)]);
            self.button(a, true);
            for i in 1..=4 {
                self.frame(vec![Event::PointerMoved(a + (b - a) * i as f32 / 4.0)]);
            }
            self.button(b, false);
            self.frame(vec![]);
        }
        fn key(&mut self, key: Key) {
            self.frame(vec![Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE }]);
        }
    }

    #[test]
    fn place_type_move_delete() {
        let mut r = rig("/nonexistent/notes-ui-test.IIQ");
        r.notes.set = None;
        r.notes.list.clear();
        r.key(Key::N); // tool on
        assert!(r.notes.tool);
        r.drag(pos2(400.0, 300.0), pos2(400.0, 300.0)); // click -> pin
        assert_eq!(r.notes.list.len(), 1);
        assert_eq!((r.notes.list[0].kind, r.notes.list[0].pos), (notes::Kind::Pin, [0.5, 0.5, 0.5, 0.5]));
        r.frame(vec![Event::Text("crack".into())]); // popover has focus
        assert_eq!(r.notes.list[0].text, "crack");
        r.drag(pos2(100.0, 120.0), pos2(300.0, 240.0)); // drag -> rect
        assert_eq!(r.notes.list.len(), 2);
        assert_eq!((r.notes.list[1].kind, r.notes.list[1].pos), (notes::Kind::Rect, [0.125, 0.2, 0.375, 0.4]));
        r.key(Key::N); // tool off (popover text not focused after the click away)
        r.key(Key::Escape); // close the region's popover (it covers the pin)
        r.drag(pos2(400.0, 285.0), pos2(500.0, 285.0)); // grab the pin head and move it
        assert_eq!(r.notes.list[0].pos, [0.625, 0.5, 0.625, 0.5]);
        assert_eq!(r.notes.sel, Some(r.notes.list[0].id));
        r.key(Key::Backspace);
        assert_eq!(r.notes.list.len(), 1);
        r.notes.list.clear();
        r.notes.save(); // removes the test's notes file
    }

    #[test]
    fn classes_and_suggestions() {
        let mut r = rig("/nonexistent/notes-ui-classes.IIQ");
        r.notes.set = Some(notes::power_pole_template());
        r.frame(vec![]); // loads (empty) notes for the test image
        let sugg = |id, score| Note { class: Some("bird-nest".into()), status: Status::Suggested { model: "m1".into(), score }, ..Note::new(id, Kind::Rect, [0.1, 0.1, 0.2, 0.2], [0; 4]) };
        r.notes.list = vec![Note::new(1, Kind::Rect, [0.5, 0.5, 0.7, 0.7], [0; 4]), sugg(2, 0.9), sugg(3, 0.6), sugg(4, 0.5)];
        r.frame(vec![]);

        // class key on the selected Rect: class + class colour
        r.notes.sel = Some(1);
        r.key(Key::Num1);
        assert_eq!((r.notes.list[0].class.as_deref(), r.notes.list[0].color), (Some("broken-insulator"), notes::PALETTE[0].1));
        // drag the bottom-right corner handle (0.7, 0.7) -> screen (560, 420) to (600, 450)
        r.drag(pos2(560.0, 420.0), pos2(600.0, 450.0));
        assert_eq!(r.notes.list[0].pos, [0.5, 0.5, 0.75, 0.75]);

        r.key(Key::S); // next suggestion
        assert_eq!(r.notes.sel, Some(2));
        assert!(r.notes.jump.is_some());
        r.key(Key::Enter); // accept -> Manual, jumps on to 3
        assert_eq!(r.notes.list[1].status, Status::Manual);
        assert!(r.notes.list[1].is_label());
        assert_eq!(r.notes.sel, Some(3));
        r.key(Key::Backspace); // reject -> Rejected, kept, not drawn; on to 4
        assert_eq!((r.notes.list.len(), &r.notes.list[2].status), (4, &Status::Rejected));
        assert_eq!(r.notes.sel, Some(4));
        r.frame(vec![]);
        assert!(r.notes.hits.iter().all(|h| h.0 != 3));
        let (id, accept, _) = r.notes.actions[0]; // on-image ✓ of the selected suggestion
        assert_eq!(id, 4);
        r.drag(accept.center(), accept.center());
        assert_eq!(r.notes.list[3].status, Status::Manual);
        assert_eq!(r.notes.sel, Some(4)); // no suggestion left: stays on the accepted note
        r.notes.list.clear();
        r.notes.save();
    }

    #[test]
    fn screen_roundtrip() {
        let straight = pipeline::Adjustments { angle: 7.0, crop: Some([0.1, 0.2, 0.9, 0.8]), ..Default::default() };
        for (turns, adj) in (0..4).flat_map(|t| [(t, Default::default()), (t, straight.clone())]) {
            let fr = super::Frame {
                rect: egui::Rect::from_min_size(egui::pos2(10.0, 20.0), egui::vec2(800.0, 600.0)),
                size: egui::vec2(11664.0, 8750.0),
                view: pipeline::gpu::View { scale: 0.13, offset: egui::vec2(31.0, -7.0), quarter_turns: turns },
                adj,
            };
            let uv = egui::pos2(0.41, 0.63);
            let back = fr.to_source(fr.to_screen(uv).unwrap());
            assert!((back - uv).length() < 1e-5, "turns {turns}: {back:?}");
        }
    }
}
