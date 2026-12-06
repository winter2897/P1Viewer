//! Image notes UI: Note tool (N), overlay, popover editor, list panel,
//! thumbnail badges. Model/storage/export: `crates/notes`. The hooks in
//! app.rs are one-liners into `Notes`.

use crate::app::{glass, semibold, tool, BLUE, GLASS};
use crate::canvas;
use egui::{pos2, vec2, Align2, Color32, FontId, Id, Key, Modifiers, Pos2, Rect, Shape, Stroke, Ui, Vec2};
use egui_phosphor::regular as ph;
use notes::{Kind, Note};
use pipeline::gpu::View;
use pipeline::Adjustments;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

const PANEL_W: f32 = 270.0;
const PREFS: &str = "notes.prefs";
/// Screen points: press-drag shorter than this places a Pin instead of a Rect.
const DRAG_MIN: f32 = 6.0;
const HIT: f32 = 7.0;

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
    counts: HashMap<PathBuf, usize>,
    toast: Option<String>,
}

impl Notes {
    pub fn new(ctx: &egui::Context) -> Self {
        let (show, panel, color) = ctx.data_mut(|d| d.get_persisted::<(bool, bool, [u8; 4])>(Id::unique(PREFS))).unwrap_or((true, false, notes::PALETTE[0].1));
        Notes { tool: false, show, panel, color, path: None, list: Vec::new(), sel: None, edit: None, press: None, frame: None, hits: Vec::new(), counts: HashMap::new(), toast: None }
    }

    fn persist(&self, ctx: &egui::Context) {
        ctx.data_mut(|d| d.insert_persisted(Id::unique(PREFS), (self.show, self.panel, self.color)));
    }

    /// The canvas must not pan with this press (it belongs to a note).
    pub fn owns_pointer(&self) -> bool {
        self.tool || self.press.is_some()
    }

    pub fn take_toast(&mut self) -> Option<String> {
        self.toast.take()
    }

    fn sync(&mut self, path: &Path) {
        if self.path.as_deref() != Some(path) {
            self.list = notes::load(path);
            self.counts.insert(path.to_path_buf(), self.list.len());
            self.path = Some(path.to_path_buf());
            self.sel = None;
            self.edit = None;
            self.press = None;
            self.hits.clear();
        }
    }

    fn save(&mut self) {
        let Some(p) = self.path.clone() else { return };
        self.counts.insert(p.clone(), self.list.len());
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
        if !typing && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::N)) {
            self.set_tool(!self.tool, &ctx);
        }
        if !typing && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Backspace) || i.consume_key(Modifiers::NONE, Key::Delete)) {
            if let Some(id) = self.sel {
                self.delete(id);
            }
        }

        // input
        let (pressed, released, origin, ptr) = ui.input(|i| (i.pointer.primary_pressed(), i.pointer.primary_released(), i.pointer.press_origin(), i.pointer.interact_pos()));
        if pressed && resp.is_pointer_button_down_on() {
            if let Some(o) = origin {
                let hit = if self.show { self.hit(o) } else { None };
                if self.edit.as_ref().is_some_and(|e| Some(e.id) != hit) {
                    self.close_edit();
                }
                let src = fr.to_source(o);
                self.press = match hit.and_then(|id| self.list.iter().find(|n| n.id == id)) {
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
        if released || (self.press.is_some() && !ui.input(|i| i.pointer.primary_down())) {
            match self.press.take() {
                Some(Press::Move { id, moved: true, .. }) => {
                    if let Some(n) = self.note_mut(id) {
                        n.modified = notes::now();
                    }
                    self.save();
                }
                Some(Press::Move { id, .. }) => self.edit = Some(Edit { id, focus: false }),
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
                    self.edit = Some(Edit { id, focus: true });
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
        self.hits.clear();
        for n in &self.list {
            let col = c32(n.color);
            let emph = self.sel == Some(n.id) || hover == Some(n.id);
            let label_text = first_line(&n.text);
            match n.kind {
                Kind::Pin => {
                    let Some(tip) = fr.to_screen(pos2(n.pos[0], n.pos[1])) else { continue };
                    draw_pin(&painter, tip, col, emph);
                    let label = label_text.map(|t| draw_label(&painter, tip + vec2(12.0, -15.0), Align2::LEFT_CENTER, &t, col));
                    self.hits.push((n.id, Hit::Pin(tip), label));
                }
                Kind::Rect => {
                    let corners = [pos2(n.pos[0], n.pos[1]), pos2(n.pos[2], n.pos[1]), pos2(n.pos[2], n.pos[3]), pos2(n.pos[0], n.pos[3])];
                    let Some(pts) = corners.into_iter().map(|c| fr.to_screen(c)).collect::<Option<Vec<_>>>() else { continue };
                    draw_rect(&painter, &pts, col, emph);
                    let tl = pts.iter().fold(pos2(f32::INFINITY, f32::INFINITY), |a, p| a.min(*p));
                    let label = label_text.map(|t| draw_label(&painter, tl - vec2(0.0, 4.0), Align2::LEFT_BOTTOM, &t, col));
                    self.hits.push((n.id, Hit::Poly(pts), label));
                }
            }
        }
        if let (Some(Press::Create { start }), Some(p)) = (&self.press, ptr) {
            if let Some(a) = fr.to_screen(*start) {
                if a.distance(p) > DRAG_MIN {
                    let c = c32(self.color);
                    let r = Rect::from_two_pos(a, p);
                    painter.rect_filled(r, 0.0, c.gamma_multiply(0.12));
                    draw_rect(&painter, &[r.left_top(), r.right_top(), r.right_bottom(), r.left_bottom()], c, false);
                }
            }
        }
        if self.tool && resp.hovered() {
            ctx.set_cursor_icon(egui::CursorIcon::Crosshair);
        }
        if let Some(id) = hover {
            ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
            let text = self.list.iter().find(|n| n.id == id).map(|n| n.text.trim().to_string()).unwrap_or_default();
            if !text.is_empty() && self.edit.as_ref().is_none_or(|e| e.id != id) {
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
        egui::Area::new(Id::unique(("note_edit", id))).fixed_pos(anchor).order(egui::Order::Foreground).constrain(true).show(ctx, |ui| {
            glass(12).inner_margin(12).show(ui, |ui| {
                ui.set_width(250.0);
                ui.horizontal(|ui| {
                    let icon = if n.kind == Kind::Pin { ph::MAP_PIN } else { ph::BOUNDING_BOX };
                    ui.label(egui::RichText::new(icon).color(c32(n.color)).size(15.0));
                    ui.label(egui::RichText::new(if n.kind == Kind::Pin { "Pin note" } else { "Region note" }).font(semibold(13.0)));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let b = egui::Button::new(egui::RichText::new(ph::TRASH).size(14.0)).frame(false);
                        if ui.add(b).on_hover_text(if cfg!(target_os = "macos") { "Delete note (⌫)" } else { "Delete note (Del)" }).clicked() {
                            delete = true;
                        }
                    });
                });
                if ui.input(|i| i.key_pressed(Key::Escape)) || ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Enter)) {
                    close = true;
                }
                let te = ui.add(egui::TextEdit::multiline(&mut n.text).hint_text("Describe what's abnormal…").desired_rows(3).desired_width(f32::INFINITY));
                if focus {
                    te.request_focus();
                }
                changed |= te.changed();
                ui.add_space(2.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 5.0;
                    for (name, c) in notes::PALETTE {
                        let (r, resp) = ui.allocate_exact_size(vec2(18.0, 18.0), egui::Sense::click());
                        ui.painter().circle_filled(r.center(), 7.5, c32(c));
                        if n.color == c {
                            ui.painter().circle_stroke(r.center(), 9.0, Stroke::new(1.5, Color32::WHITE));
                        } else if resp.hovered() {
                            ui.painter().circle_stroke(r.center(), 9.0, Stroke::new(1.0, Color32::from_white_alpha(120)));
                        }
                        if resp.on_hover_text(name).clicked() {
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
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new(notes::iso_utc(n.modified).replace('T', " ").replace('Z', " UTC")).size(10.5).color(Color32::from_gray(130)));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.add(egui::Button::new(egui::RichText::new("Done").color(Color32::WHITE)).fill(BLUE).corner_radius(6)).on_hover_text(if cfg!(target_os = "macos") { "⌘↩" } else { "Ctrl+Enter" }).clicked() {
                            close = true;
                        }
                    });
                });
            });
        });
        if delete {
            self.delete(id);
            return;
        }
        if changed {
            if n.color != self.list[i].color {
                self.color = n.color;
                self.persist(ctx);
            }
            n.modified = notes::now();
            self.list[i] = n;
            self.save();
        }
        if close {
            self.close_edit();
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
        if !self.panel {
            return None;
        }
        let ctx = ui.ctx().clone();
        let mut focus = None;
        let pos = pos2(full.right() - PANEL_W - 12.0 - right_inset, full.top() + 44.0);
        egui::Area::new(Id::unique("notes_panel")).fixed_pos(pos).order(egui::Order::Foreground).show(&ctx, |ui| {
            glass(12).inner_margin(12).show(ui, |ui| {
                ui.set_width(PANEL_W - 24.0);
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("Notes").font(semibold(13.0)));
                    ui.label(egui::RichText::new(self.list.len().to_string()).size(11.5).color(Color32::from_gray(140)));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 2.0;
                        let flat = |t: &str| egui::Button::new(egui::RichText::new(t).size(14.0)).frame(false);
                        if ui.add(flat(ph::X)).on_hover_text("Close").clicked() {
                            self.panel = false;
                            self.persist(&ctx);
                        }
                        let ex = ui.add(flat(ph::EXPORT)).on_hover_text("Export this folder's notes");
                        egui::Popup::menu(&ex).show(|ui| {
                            for (label, ext) in [("Export folder notes as CSV…", "csv"), ("Export folder notes as JSON…", "json")] {
                                if ui.button(label).clicked() {
                                    self.export(folder, ext);
                                }
                            }
                        });
                        let eye = ui.add(flat(if self.show { ph::EYE } else { ph::EYE_SLASH })).on_hover_text(if self.show { "Hide notes on image" } else { "Show notes on image" });
                        if eye.clicked() {
                            self.show = !self.show;
                            self.persist(&ctx);
                        }
                    });
                });
                ui.add_space(4.0);
                if self.list.is_empty() {
                    ui.label(egui::RichText::new("No notes on this image.\nPress N, then click to pin or drag a region.").size(11.5).color(Color32::from_gray(140)));
                    return;
                }
                egui::ScrollArea::vertical().max_height(full.height() * 0.5).min_scrolled_height(full.height() * 0.5).show(ui, |ui| {
                    for n in self.list.clone() {
                        let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 26.0), egui::Sense::click());
                        let sel = self.sel == Some(n.id);
                        if sel || resp.hovered() {
                            ui.painter().rect_filled(r, 6.0, Color32::from_white_alpha(if sel { 26 } else { 12 }));
                        }
                        ui.painter().circle_filled(pos2(r.left() + 11.0, r.center().y), 5.0, c32(n.color));
                        let icon = if n.kind == Kind::Pin { ph::MAP_PIN } else { ph::BOUNDING_BOX };
                        ui.painter().text(pos2(r.left() + 24.0, r.center().y), Align2::LEFT_CENTER, icon, FontId::proportional(12.0), Color32::from_gray(150));
                        let t = first_line(&n.text).unwrap_or_else(|| "(no text)".into());
                        let mut job = egui::text::LayoutJob::simple_singleline(t, FontId::proportional(12.0), Color32::from_gray(225));
                        job.wrap = egui::text::TextWrapping::truncate_at_width(r.width() - 48.0);
                        let g = ui.painter().layout_job(job);
                        ui.painter().galley(pos2(r.left() + 40.0, r.center().y - g.size().y / 2.0), g, Color32::WHITE);
                        if resp.on_hover_text(n.text.trim()).clicked() {
                            self.sel = Some(n.id);
                            if !self.show {
                                self.show = true;
                                self.persist(&ctx);
                            }
                            focus = self.focus_view(&n);
                        }
                    }
                });
            });
        });
        focus
    }

    /// Zoom/offset that centres `n` (a region fills about half the view).
    fn focus_view(&self, n: &Note) -> Option<(f32, Vec2)> {
        let fr = self.frame.as_ref()?;
        let fit = fr.fit();
        // On-screen extent at scale 1 (geometry + rotation included).
        let unit = Frame { view: View { scale: 1.0, offset: Vec2::ZERO, quarter_turns: fr.view.quarter_turns }, ..fr.clone() };
        let corners = [pos2(n.pos[0], n.pos[1]), pos2(n.pos[2], n.pos[1]), pos2(n.pos[2], n.pos[3]), pos2(n.pos[0], n.pos[3])];
        let ext = Rect::from_points(&corners.iter().filter_map(|c| unit.to_screen(*c)).collect::<Vec<_>>()).size();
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
        let n = *self.counts.entry(p.to_path_buf()).or_insert_with(|| notes::load(p).len());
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
    let l = t.trim().lines().next()?.trim();
    Some(if l.chars().count() > 28 { format!("{}…", l.chars().take(27).collect::<String>()) } else { l.to_string() })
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

fn draw_rect(p: &egui::Painter, pts: &[Pos2], col: Color32, emph: bool) {
    p.add(Shape::closed_line(pts.to_vec(), Stroke::new(if emph { 4.5 } else { 3.5 }, Color32::from_black_alpha(110))));
    p.add(Shape::closed_line(pts.to_vec(), Stroke::new(if emph { 2.5 } else { 1.75 }, col)));
    if emph {
        for c in pts {
            p.rect(Rect::from_center_size(*c, vec2(6.0, 6.0)), 1.0, Color32::WHITE, Stroke::new(1.0, col), egui::StrokeKind::Middle);
        }
    }
}

fn draw_label(p: &egui::Painter, at: Pos2, align: Align2, t: &str, col: Color32) -> Rect {
    let g = p.layout_no_wrap(t.to_string(), FontId::proportional(11.0), Color32::WHITE);
    let r = align.anchor_size(at, g.size() + vec2(12.0, 5.0));
    p.rect(r, r.height() / 2.0, GLASS, Stroke::new(1.0, col), egui::StrokeKind::Inside);
    p.galley(r.min + vec2(6.0, 2.5), g, Color32::WHITE);
    r
}

fn seg_dist(p: Pos2, a: Pos2, b: Pos2) -> f32 {
    let ab = b - a;
    let t = ((p - a).dot(ab) / ab.length_sq().max(1e-6)).clamp(0.0, 1.0);
    p.distance(a + ab * t)
}

#[cfg(test)]
mod tests {
    use egui::{pos2, vec2, Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect};

    /// Drives `Notes::canvas` headlessly: 1000x750 image shown at 0.8 = exactly the 800x600 screen.
    struct Rig {
        ctx: egui::Context,
        notes: super::Notes,
        t: f64,
    }
    impl Rig {
        fn frame(&mut self, events: Vec<Event>) {
            self.t += 0.1;
            let input = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0))), time: Some(self.t), events, ..Default::default() };
            let notes = &mut self.notes;
            let mut out = self.ctx.run_ui(input, |ui| {
                let rect = Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0));
                let resp = ui.interact(rect, egui::Id::unique("canvas"), egui::Sense::click_and_drag());
                let view = pipeline::gpu::View { scale: 0.8, offset: egui::Vec2::ZERO, quarter_turns: 0 };
                notes.canvas(ui, &resp, rect, vec2(1000.0, 750.0), view, &Default::default(), std::path::Path::new("/nonexistent/notes-ui-test.IIQ"));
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
        let ctx = egui::Context::default();
        let mut r = Rig { notes: super::Notes::new(&ctx), ctx, t: 0.0 };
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
        r.drag(pos2(400.0, 285.0), pos2(500.0, 285.0)); // grab the pin head and move it
        assert_eq!(r.notes.list[0].pos, [0.625, 0.5, 0.625, 0.5]);
        assert_eq!(r.notes.sel, Some(r.notes.list[0].id));
        r.key(Key::Backspace);
        assert_eq!(r.notes.list.len(), 1);
        r.notes.list.clear();
        r.notes.save(); // removes the test's notes file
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
