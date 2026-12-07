//! Image notes UI: Note tool (N), overlay, popover editor, list panel,
//! thumbnail badges, label projects (classes on Rect notes) and review of
//! detector suggestions. Model/storage/export: `crates/notes`. The hooks in
//! app.rs are one-liners into `Notes`.

use crate::adjust;
use crate::app::{glass, semibold, BLUE, GLASS};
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
/// Letters the viewer already uses (app.rs keys, N = Annotate, D = done, H = hide, S = next suggestion): not class shortcuts.
const RESERVED: &str = "ADEFGHINRS";
/// Find in this folder's estimate: seconds per image, plus loading the model the first time.
const FIND_SECS: (f32, f32) = (2.4, 20.0);

/// Height of the Next footer (section bar + two-line row).
const NEXT_H: f32 = 30.0 + 50.0;

/// The panel's model line: Ok(text), Err(why the model can't be loaded), None = no model file.
type ModelLine = Option<Result<String, String>>;

/// Labels per class: [in done images, in images not done yet].
type Counts = [BTreeMap<String, usize>; 2];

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
    /// Corner or edge of a Rect: the `pos` indices that follow the pointer.
    Resize { id: u64, x: Option<usize>, y: Option<usize> },
}

/// The popover open on a note: class chips, text, colour.
struct Edit {
    id: u64,
    /// Focus the text field (pins).
    focus: bool,
    /// `undo.len()` when it opened: its edits collapse into one undo step.
    hist: usize,
}

/// Screen shapes of the drawn notes, for hit testing on the next frame.
enum Hit {
    Pin(Pos2),
    Poly(Vec<Pos2>),
}

pub struct Notes {
    /// Annotate mode (N): drag = box of the current class, click = pin note; right panel = project,
    /// classes, this image's annotations, AI suggestions.
    pub label: bool,
    show: bool,
    /// Colour of plain notes (the "Note" entry).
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
    /// Project name being edited (edit mode), and "delete project?" asked.
    rename: Option<String>,
    /// Delete project asked: (its boxes, images with them, delete them too).
    del_confirm: Option<(usize, usize, bool)>,
    /// "New project" form: its name.
    new_project: String,
    /// View to centre on a note (next suggestion), handed to app.rs by `panel`.
    jump: Option<(f32, Vec2)>,
    /// Left edge of the open notes panel (last frame): the popover stays left of it.
    panel_left: Option<f32>,
    /// On-image accept / reject buttons of suggestions (last frame).
    actions: Vec<(u64, Rect, Rect)>,
    /// Class of the next box (last used; first class at start)...
    cur: Option<String>,
    /// ...unless "Note" was chosen: plain note boxes, never used for training.
    note: bool,
    /// Snapshots of `list` for undo / redo on this image; `saved` = `list` as last saved.
    undo: Vec<Vec<Note>>,
    redo: Vec<Vec<Note>>,
    saved: Vec<Note>,
    /// Labels-list row under the pointer: its box is highlighted.
    hl: Option<u64>,
    /// Space held in Label mode: Some(panned since pressed).
    space: Option<bool>,
    /// Why the last Suggest click could not run.
    suggest_err: Option<&'static str>,
    /// Images of the active project (its folders + the open one), for the class totals.
    proj_files: Option<(String, Vec<PathBuf>)>,
    /// Done marks of the active project (project, image -> done), read lazily.
    done: Option<(String, HashMap<PathBuf, bool>)>,
    /// A detection ran this session (the model load is cheaper after the first).
    warm: bool,
    /// Notes export running on its thread: its result toast.
    exporting: Option<std::sync::mpsc::Receiver<String>>,
    /// Focus the last class's name with its text selected (just added).
    focus_class: bool,
    /// `select_first_suggestion` asked: the next image loaded selects its first shown suggestion.
    first_sugg: bool,
    /// The panel's model line, re-read every 2 s: (project, model, when, line; see `model_line`).
    model_line: Option<(String, Option<PathBuf>, f64, ModelLine)>,
}

impl Notes {
    pub fn new(ctx: &egui::Context) -> Self {
        // old builds stored (show, unused, colour)
        let old = |d: &mut egui::util::IdTypeMap| d.get_persisted::<(bool, bool, [u8; 4])>(Id::unique(PREFS)).map(|(s, _, c)| (s, c));
        let (show, color) = ctx.data_mut(|d| d.get_persisted::<(bool, [u8; 4])>(Id::unique(PREFS)).or_else(|| old(d))).unwrap_or((true, notes::PALETTE[7].1)); // white: red is the first class colour
        let set = notes::active_project().and_then(|n| notes::load_project(&n).ok());
        Notes { label: false, show, color, path: None, list: Vec::new(), sel: None, edit: None, press: None, frame: None, hits: Vec::new(), cache: HashMap::new(), toast: None, set, labels: false, rename: None, del_confirm: None, new_project: String::new(), jump: None, panel_left: None, actions: Vec::new(), cur: None, note: false, undo: Vec::new(), redo: Vec::new(), saved: Vec::new(), hl: None, space: None, suggest_err: None, proj_files: None, done: None, warm: false, exporting: None, focus_class: false, first_sugg: false, model_line: None }
    }

    fn persist(&self, ctx: &egui::Context) {
        ctx.data_mut(|d| d.insert_persisted(Id::unique(PREFS), (self.show, self.color)));
    }

    /// The canvas must not pan with this press (it belongs to a note; in Label mode a drag draws unless Space is held).
    pub fn owns_pointer(&self) -> bool {
        self.press.is_some() || self.label && self.space.is_none()
    }

    /// Label mode's Space, before app.rs's own keys: held = pan (see `owns_pointer`).
    /// True = Space tapped (fit / 100 %). Esc is handled in `canvas` (app.rs leaves it alone in Label mode).
    pub fn keys(&mut self, ctx: &egui::Context) -> bool {
        if !self.label {
            self.space = None;
            return false;
        }
        ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Space));
        let (down, drag) = ctx.input(|i| (i.key_down(Key::Space), i.pointer.primary_down()));
        match (self.space, down) {
            (None, true) => self.space = Some(false),
            (Some(p), true) => self.space = Some(p || drag),
            (Some(panned), false) => {
                self.space = None;
                return !panned;
            }
            (None, false) => {}
        }
        false
    }

    /// Active label project's name (done marks are kept per project).
    pub fn project(&self) -> Option<&str> {
        self.set.as_ref().map(|s| s.name.as_str())
    }

    pub fn take_toast(&mut self) -> Option<String> {
        if let Some(rx) = &self.exporting {
            match rx.try_recv() {
                Ok(t) => self.toast = Some(t),
                Err(std::sync::mpsc::TryRecvError::Disconnected) => self.toast = Some("Export failed".into()),
                Err(std::sync::mpsc::TryRecvError::Empty) => return self.toast.take(),
            }
            self.exporting = None;
        }
        self.toast.take()
    }

    /// `p`'s notes were rewritten on disk (AI Studio detection, D's auto-reject): drop the stale
    /// copy so a later save can't overwrite the new suggestions. The open image reloads in place:
    /// selection, popover and undo stay (edits are saved as they happen, so disk has them).
    // ponytail: an edit saved in the same frame as the detector's write can still lose one side; a per-file lock if that ever bites.
    // ponytail: undo steps keep their pre-detection copy, so undoing past this drops the new suggestions; merge snapshots if that bites.
    pub fn invalidate(&mut self, p: &Path) {
        self.cache.remove(p);
        if self.path.as_deref() != Some(p) {
            return;
        }
        self.list = notes::load(p);
        self.saved = self.list.clone();
        self.cache.insert(p.to_path_buf(), self.list.clone());
        let has = |id: u64| self.list.iter().any(|n| n.id == id);
        let (sel, edit) = (self.sel.is_some_and(has), self.edit.as_ref().is_some_and(|e| has(e.id)));
        if !sel {
            self.sel = None;
        }
        if !edit {
            self.edit = None;
        }
        self.press = None; // a drag in progress moved the old copy
    }

    fn sync(&mut self, path: &Path) {
        if self.path.as_deref() != Some(path) {
            if let (Some((_, d)), Some(old)) = (&mut self.done, &self.path) {
                d.remove(old);
            }
            self.list = notes::load(path);
            self.cache.insert(path.to_path_buf(), self.list.clone());
            self.path = Some(path.to_path_buf());
            self.sel = None;
            self.edit = None;
            self.press = None;
            self.hits.clear();
            self.saved = self.list.clone();
            self.undo.clear();
            self.redo.clear();
        }
        if std::mem::take(&mut self.first_sugg) {
            self.next_suggestion();
        }
    }

    /// On the next frame, select (and centre on) the first shown suggestion of the image then
    /// open: app.rs calls this when it lands on an image in the Suggestions filter.
    pub fn select_first_suggestion(&mut self) {
        self.first_sugg = true;
    }

    /// Write `list`; a change since the last save becomes an undo step.
    fn save(&mut self) {
        if self.list != self.saved {
            self.undo.push(std::mem::replace(&mut self.saved, self.list.clone()));
            self.redo.clear();
        }
        self.write();
    }

    fn write(&mut self) {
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

    /// Close the popover (↩, ⌘↩, OK, Esc, click-away): the note stays (⌘Z removes it), its edits
    /// become one undo step, and nothing is selected, so a class key picks the class of the next box.
    fn close_edit(&mut self) {
        let Some(e) = self.edit.take() else { return };
        self.undo.truncate(e.hist + 1);
        self.sel = None;
    }

    /// Open the popover on `id`.
    fn open_edit(&mut self, id: u64, focus: bool, hist: usize) {
        self.edit = Some(Edit { id, focus, hist });
    }

    /// Undo (or redo) one saved change of this image.
    fn undo(&mut self, redo: bool) {
        self.close_edit();
        let (from, to) = if redo { (&mut self.redo, &mut self.undo) } else { (&mut self.undo, &mut self.redo) };
        let Some(prev) = from.pop() else { return };
        to.push(std::mem::replace(&mut self.list, prev));
        self.saved = self.list.clone();
        self.press = None;
        if !self.list.iter().any(|n| Some(n.id) == self.sel) {
            self.sel = None;
        }
        self.write();
    }

    /// Class for the next box: None when "Note" was chosen (or there is no class), else the
    /// last used if it still exists, else the first.
    fn cur_class(&self) -> Option<String> {
        let set = self.set.as_ref().filter(|_| !self.note)?;
        set.classes.iter().find(|c| Some(&c.id) == self.cur.as_ref()).or(set.classes.first()).map(|c| c.id.clone())
    }

    /// Choose the class of the next box (None = "Note").
    fn choose(&mut self, class: Option<String>) {
        self.note = class.is_none();
        if class.is_some() {
            self.cur = class;
        }
    }

    /// Drawn and listed: not rejected, and no suggestion under the confidence slider.
    fn shown(&self, n: &Note) -> bool {
        n.status != Status::Rejected && score(n).is_none_or(|s| s >= self.min_score())
    }

    /// The project's one confidence threshold (panel slider; `LabelSet.min_score`, None = 50 %).
    pub fn min_score(&self) -> f32 {
        self.set.as_ref().and_then(|s| s.min_score).unwrap_or(0.5)
    }

    /// Save the active project, keeping the folders added outside the panel (`notes::add_folder`).
    fn save_set(&mut self) {
        let Some(set) = &mut self.set else { return };
        if let Ok(disk) = notes::load_project(&set.name) {
            set.folders = disk.folders;
        }
        if let Err(e) = notes::save_project(set) {
            self.toast = Some(format!("Could not save project: {e}"));
        }
    }

    /// `img` is marked done in `project` (cached; the open image is re-read by `panel`).
    fn is_done(&mut self, project: &str, img: &Path) -> bool {
        if self.done.as_ref().is_none_or(|d| d.0 != project) {
            self.done = Some((project.to_string(), HashMap::new()));
        }
        let d = &mut self.done.as_mut().unwrap().1;
        *d.entry(img.to_path_buf()).or_insert_with(|| notes::is_done(img, project))
    }

    /// A label now exists in this image's folder: the project remembers the folder (PLAN §10).
    fn labelled(&mut self) {
        let (Some(set), Some(dir)) = (&mut self.set, self.path.as_ref().and_then(|p| p.parent())) else { return };
        if set.folders.iter().any(|f| f == dir) {
            return;
        }
        match notes::add_folder(&set.name, dir) {
            Ok(()) => set.folders.push(dir.to_path_buf()),
            Err(e) => self.toast = Some(format!("Could not update project folders: {e}")),
        }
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
        // a class colours the box; back to "Note" = the note colour
        let color = class.as_deref().and_then(|c| self.set.as_ref()?.class(c)).map_or(self.color, |c| c.color);
        if let Some(n) = self.note_mut(id) {
            n.class = class;
            n.color = color;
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
        if accept {
            self.labelled();
        }
        if !self.next_suggestion() {
            if !accept {
                self.sel = None;
                self.edit = None;
            }
            self.reviewed();
        }
    }

    /// No shown suggestion left in this image: fit the view and say what's next.
    fn reviewed(&mut self) {
        self.jump = self.frame.as_ref().map(|f| (f.fit(), Vec2::ZERO));
        self.toast = Some("Reviewed · D = done".into());
    }

    /// Select the suggestion after the selected one (wrapping), open it and centre the view on it.
    fn next_suggestion(&mut self) -> bool {
        let ids: Vec<u64> = self.list.iter().filter(|n| score(n).is_some() && self.shown(n)).map(|n| n.id).collect();
        let Some(&id) = ids.iter().find(|&&i| Some(i) > self.sel).or(ids.first()) else { return false };
        self.sel = Some(id);
        if !self.label {
            self.open_edit(id, false, self.undo.len());
        }
        if !self.show {
            self.show = true;
        }
        self.jump = self.list.iter().find(|n| n.id == id).and_then(|n| self.focus_view(n));
        true
    }

    /// Labels per class (`Note::is_label`) over `files`: [in done images (what training uses, as
    /// the Studio counts), in images not done yet]. From the caches.
    fn counts(&mut self, project: &str, files: &[PathBuf]) -> Counts {
        let mut m = [BTreeMap::new(), BTreeMap::new()];
        for f in files {
            let i = if self.is_done(project, f) { 0 } else { 1 };
            let list = self.cache.entry(f.clone()).or_insert_with(|| notes::load(f));
            for c in list.iter().filter(|n| n.is_label()).filter_map(|n| n.class.clone()) {
                *m[i].entry(c).or_insert(0) += 1;
            }
        }
        m
    }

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

    // --- canvas ----------------------------------------------------------------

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
                    // click on an annotation: its popover (suggestions use their ✓ / ✕)
                    if self.list.iter().any(|n| n.id == id && score(n).is_none()) && self.edit.as_ref().is_none_or(|e| e.id != id) {
                        self.open_edit(id, false, self.undo.len());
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
            let img = Rect::from_points(&[pos2(0.0, 0.0), pos2(out.x, 0.0), pos2(0.0, out.y), out.to_pos2()].map(|c| canvas::to_screen(rect, out, view, c))).intersect(rect);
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
        let mut class = None;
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
            // opaque: the bottom bar and photo read as noise through 85 % glass
            glass(14).fill(Color32::from_rgb(30, 30, 30)).inner_margin(egui::Margin { left: PAD as i8, right: PAD as i8, top: 0, bottom: PAD as i8 }).show(ui, |ui| {
                ui.set_width(iw);
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);

                // header: kind icon, title, score, delete
                let (r, _) = ui.allocate_exact_size(vec2(iw, 42.0), Sense::hover());
                let icon = if suggested.is_some() { ph::SPARKLE } else if n.kind == Kind::Pin { ph::MAP_PIN } else { ph::BOUNDING_BOX };
                ui.painter().text(pos2(r.left() + 7.0, r.center().y), Align2::CENTER_CENTER, icon, FontId::proportional(15.0), c32(n.color));
                let class_name = n.class.as_deref().and_then(|c| set.as_ref()?.class(c)).map(|c| c.name.clone());
                let title = if suggested.is_some() { "Suggestion".to_string() } else { class_name.unwrap_or_else(|| "Note".into()) };
                let t = ui.painter().text(pos2(r.left() + 20.0, r.center().y), Align2::LEFT_CENTER, title, semibold(13.0), Color32::WHITE);
                if let Some((score, model)) = &suggested {
                    let g = ui.painter().layout_no_wrap(format!("{:.0}%", score * 100.0), FontId::proportional(11.0), Color32::from_gray(210));
                    let b = Rect::from_min_size(pos2(t.right() + 8.0, r.center().y - 9.0), vec2(g.size().x + 14.0, 18.0));
                    ui.painter().rect_filled(b, 9.0, Color32::from_white_alpha(22));
                    ui.painter().galley(b.center() - g.size() / 2.0, g, Color32::WHITE);
                    ui.interact(b, Id::unique("note_score"), Sense::hover()).on_hover_text(format!("Confidence · model {model}"));
                }
                let del = if cfg!(target_os = "macos") { "Delete (⌫)" } else { "Delete (Del)" };
                if adjust::icon_button(ui, Rect::from_center_size(pos2(r.right() - 10.0, r.center().y), vec2(24.0, 24.0)), ph::TRASH, del).clicked() {
                    delete = true;
                }
                // Esc while typing (otherwise the canvas has it): close, the note stays
                if ui.input(|i| i.key_pressed(Key::Escape)) {
                    close = true;
                }
                if ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Enter)) {
                    close = true;
                }

                // class chips (boxes, when the project has classes): the classes, then "Note"
                if let Some(s) = set.as_ref().filter(|s| n.kind == Kind::Rect && !s.classes.is_empty()) {
                    caption(ui, "Class");
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = vec2(5.0, 5.0);
                        for c in &s.classes {
                            if chip(ui, c, n.class.as_deref() == Some(c.id.as_str())).clicked() {
                                class = Some(Some(c.id.clone()));
                            }
                        }
                        let plain = notes::Class { id: String::new(), name: "Note".into(), color: self.color, key: None };
                        if chip(ui, &plain, n.class.is_none()).on_hover_text("Plain note: not used for training").clicked() {
                            class = Some(None);
                        }
                    });
                }

                // text
                caption(ui, if n.kind == Kind::Pin { "Note" } else { "Note (optional)" });
                let te = egui::Frame::new()
                    .fill(Color32::from_black_alpha(60))
                    .corner_radius(6)
                    .inner_margin(egui::Margin::symmetric(8, 6))
                    .show(ui, |ui| ui.add(egui::TextEdit::multiline(&mut n.text).frame(egui::Frame::NONE).hint_text("Add a note…").desired_rows(if n.kind == Kind::Pin { 3 } else { 2 }).desired_width(f32::INFINITY)))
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

                // footer: OK (a suggestion is reviewed with the keys or its on-image ✓ ✕)
                ui.add_space(12.0);
                let (r, _) = ui.allocate_exact_size(vec2(iw, 26.0), Sense::hover());
                if suggested.is_none() && pill(ui, Rect::from_min_max(pos2(r.right() - 70.0, r.top()), r.max), "OK", BLUE, true).on_hover_text(if cfg!(target_os = "macos") { "⌘↩" } else { "Ctrl+Enter" }).clicked() {
                    close = true;
                }
            });
        });
        if delete {
            self.delete(id);
            return;
        }
        if let Some(c) = class {
            n.color = c.as_deref().and_then(|c| set.as_ref()?.class(c)).map_or(self.color, |c| c.color);
            self.choose(c.clone());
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
    }

    // --- chrome ----------------------------------------------------------------

    /// Annotate panel (while Annotate mode is on), `right_inset` = space taken on the right by
    /// other panels. Returns a view (zoom, offset) to centre on a clicked annotation.
    pub fn panel(&mut self, ui: &mut Ui, full: Rect, right_inset: f32, folder: &[PathBuf], ai: &mut crate::ai::Studio) -> Option<(f32, Vec2)> {
        let jump = self.jump.take();
        self.panel_left = None;
        self.hl = None;
        if !self.label {
            return jump;
        }
        let ctx = ui.ctx().clone();
        let mut focus = None;
        let x = full.right() - PANEL_W - 10.0 - right_inset;
        // ponytail: the centred toolbar is ~300 pt wide; drop below it when the panel would cover it
        let y = if x < full.center().x + 160.0 { full.top() + 96.0 } else { full.top() + 46.0 };
        // ponytail: stays above the filmstrip (76) + filter bar (30) that Annotate turns on (app.rs)
        let max_h = (full.bottom() - 116.0 - y).max(140.0);
        self.panel_left = Some(x);
        // D (app.rs) toggles the open image's done mark: re-read it
        // ponytail: one small file read per painted frame; an app.rs hook if it ever shows in a profile
        if let (Some((_, d)), Some(p)) = (&mut self.done, &self.path) {
            d.remove(p);
        }
        let counts = self.set.clone().map(|s| self.project_counts(&s, folder));
        egui::Area::new(Id::unique("notes_panel")).fixed_pos(pos2(x, y)).order(egui::Order::Foreground).show(&ctx, |ui| {
            glass(14).show(ui, |ui| {
                ui.set_width(PANEL_W);
                ui.set_max_height(max_h);
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                self.header_ui(ui);
                // Next stays in view under the scrolling part; a thin handle shows there is more
                ui.spacing_mut().scroll.dormant_handle_opacity = 0.6;
                egui::ScrollArea::vertical().auto_shrink([false, true]).max_height(max_h - 44.0 - NEXT_H).show(ui, |ui| {
                    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                    self.project_ui(ui, ai.busy());
                    if self.labels {
                        self.labels_ui(ui, ai.busy());
                    } else {
                        self.classes_ui(ui, counts.as_ref());
                    }
                    focus = self.list_ui(ui);
                    self.suggest_ui(ui, ai, folder);
                    self.export_ui(ui, folder);
                });
                self.next_ui(ui, ai, folder, counts.as_ref());
            });
        });
        focus.or(jump)
    }

    /// "Annotate  3" + show/hide (H), leave (N) (Adjustments header metrics).
    fn header_ui(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        let (r, _) = ui.allocate_exact_size(vec2(PANEL_W, 44.0), Sense::hover());
        let b = |k: f32| Rect::from_center_size(pos2(r.right() - PAD - 10.0 - k * 28.0, r.center().y), vec2(24.0, 24.0));
        let p = ui.painter();
        p.text(pos2(r.left() + PAD + 8.0, r.center().y), Align2::CENTER_CENTER, ph::BOUNDING_BOX, FontId::proportional(15.0), BLUE);
        let t = p.text(pos2(r.left() + PAD + 22.0, r.center().y), Align2::LEFT_CENTER, "Annotate", semibold(13.0), Color32::WHITE);
        p.text(pos2(t.right() + 6.0, r.center().y), Align2::LEFT_CENTER, self.list.iter().filter(|n| self.shown(n)).count().to_string(), FontId::proportional(11.5), DIM);
        if adjust::icon_button(ui, b(0.0), ph::X, "Leave Annotate (N)").clicked() {
            self.label = false;
        }
        let (eye, tip) = if self.show { (ph::EYE, "Hide annotations (H)") } else { (ph::EYE_SLASH, "Show annotations (H)") };
        if adjust::icon_button(ui, b(1.0), eye, tip).clicked() {
            self.show = !self.show;
            self.persist(&ctx);
        }
    }

    /// Footer: export this folder's report (labels and notes, with GPS: Excel / CSV / JSON).
    fn export_ui(&mut self, ui: &mut Ui, folder: &[PathBuf]) {
        ui.add_space(4.0);
        let (r, resp) = ui.allocate_exact_size(vec2(PANEL_W, 32.0), Sense::click());
        ui.painter().hline(r.x_range(), r.top(), Stroke::new(1.0, Color32::from_white_alpha(14)));
        if resp.hovered() {
            ui.painter().rect_filled(r.shrink2(vec2(PAD - 6.0, 3.0)), 6.0, Color32::from_white_alpha(12));
        }
        ui.painter().text(pos2(r.left() + PAD + 8.0, r.center().y), Align2::CENTER_CENTER, ph::EXPORT, FontId::proportional(13.0), DIM);
        ui.painter().text(pos2(r.left() + PAD + 22.0, r.center().y), Align2::LEFT_CENTER, "Export report…", FontId::proportional(11.5), Color32::from_gray(200));
        egui::Popup::menu(&resp).show(|ui| {
            for (label, ext) in [("As Excel (.xlsx)…", "xlsx"), ("As CSV…", "csv"), ("As JSON…", "json")] {
                if ui.button(label).clicked() {
                    self.export(ui.ctx(), folder, ext);
                }
            }
        });
    }

    /// Project: [name ⇅] + (like Presets), pencil = edit classes.
    /// `busy`: a training / detection / pack job may be using the project's folders, so no rename.
    fn project_ui(&mut self, ui: &mut Ui, busy: bool) {
        let bar = section(ui, "Project");
        // edit mode ends with the Classes' Done
        if self.set.is_some() && !self.labels && adjust::icon_button(ui, Rect::from_center_size(pos2(bar.right() - PAD - 10.0, bar.center().y), vec2(24.0, 24.0)), ph::PENCIL_SIMPLE, "Edit project: name, classes, delete").clicked() {
            self.labels = true;
        }
        let (r, _) = ui.allocate_exact_size(vec2(PANEL_W, 34.0), Sense::hover());
        let field = Rect::from_min_max(pos2(r.left() + PAD, r.top() + 5.0), pos2(r.right() - 36.0, r.bottom() - 5.0));
        let cur = self.set.as_ref().map(|s| s.name.clone());
        if !self.labels {
            (self.rename, self.del_confirm) = (None, None);
        }
        if let (true, Some(old)) = (self.labels, cur.clone()) {
            // edit mode: the name is a framed text field, renamed on Enter or ✓ only (Esc / leaving it keeps the name)
            if busy {
                self.rename = None;
            }
            let buf = self.rename.get_or_insert_with(|| old.clone());
            ui.painter().rect_filled(field, 6.0, Color32::from_black_alpha(60));
            let te = ui.put(field.shrink2(vec2(8.0, 0.0)), egui::TextEdit::singleline(buf).interactive(!busy).frame(egui::Frame::NONE).margin(egui::Margin::symmetric(10, 4)).align(Align2::LEFT_CENTER).font(FontId::proportional(12.0)));
            let edge = if te.has_focus() { BLUE } else { Color32::from_white_alpha(if te.hovered() { 70 } else { 40 }) };
            ui.painter().rect_stroke(field, 6.0, Stroke::new(1.0, edge), egui::StrokeKind::Inside);
            let te = te.on_hover_text(if busy { BUSY } else { "Project name: Enter or ✓ renames it" });
            let new = buf.trim().to_string();
            let can = new != old && !new.is_empty() && !busy;
            let ok = Rect::from_center_size(pos2(r.right() - 18.0, r.center().y), vec2(24.0, 24.0));
            let tick = if can { adjust::icon_button(ui, ok, ph::CHECK, "Rename").clicked() } else { false };
            let (enter, esc) = ui.input(|i| (i.key_pressed(Key::Enter), i.key_pressed(Key::Escape)));
            if tick || can && enter && te.lost_focus() {
                self.rename_project(&old, &new);
            } else if esc && te.lost_focus() {
                self.rename = None;
            }
            return;
        }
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
        let plus = adjust::icon_button(ui, Rect::from_center_size(pos2(r.right() - 18.0, r.center().y), vec2(24.0, 24.0)), ph::PLUS, "New project…");
        self.new_project_menu(&plus);
        if let Some(name) = pick {
            self.open_project(&name);
        }
    }

    /// Make `name` the active project (the dropdown, or a dataset import in AI Studio).
    pub fn open_project(&mut self, name: &str) {
        match notes::load_project(name).and_then(|s| notes::set_active_project(name).map(|_| s)) {
            Ok(s) => self.set = Some(s),
            Err(e) => self.toast = Some(format!("Could not open project {name}: {e}")),
        }
    }

    /// Rename the active project, and the model / dataset folders named after it. Folders move
    /// first (and back if the project file can't follow); on any error the panel reloads the
    /// project from disk, so a later class edit can't recreate the old name.
    fn rename_project(&mut self, old: &str, new: &str) {
        self.rename = None;
        if taken(new, Some(old)) {
            self.toast = Some(format!("A project named {new} already exists"));
            return;
        }
        let dirs = |n: &str| [train::models_dir().join(train::dir_name(n)), crate::ai::datasets_dir(n)];
        let mut moved = Vec::new();
        let mut res = Ok(());
        for (a, b) in dirs(old).into_iter().zip(dirs(new)) {
            if a.exists() && !b.exists() {
                if let Err(e) = std::fs::rename(&a, &b) {
                    res = Err(e);
                    break;
                }
                moved.push((a, b));
            }
        }
        match res.and_then(|_| notes::rename_project(old, new)).and_then(|_| notes::load_project(new)) {
            Ok(s) => {
                self.set = Some(s);
                self.toast = Some(format!("Renamed to {new}"));
            }
            Err(e) => {
                // the name the project file has now wins; the folders follow it
                let now = if notes::list_projects().iter().any(|n| n == new) { new } else { old };
                if now == old {
                    for (a, b) in moved.iter().rev() {
                        let _ = std::fs::rename(b, a);
                    }
                }
                self.set = notes::load_project(now).ok();
                if self.set.is_some() {
                    let _ = notes::set_active_project(now);
                }
                self.toast = Some(format!("Could not rename: {e}"));
            }
        }
    }

    /// Move the project, its models and dataset versions to the Trash and drop its done marks;
    /// with `labels`, also its boxes on the images (their notes files are copied to a
    /// "Labels of …" folder in the Trash).
    fn delete_project(&mut self, name: &str, labels: bool) {
        let backup = iiq::user_dir(false).join(format!("Labels of {}", train::dir_name(name)));
        if labels {
            if let Err(e) = notes::strip_project(name, Some(&backup)) {
                self.toast = Some(format!("Could not delete the labels: {e}"));
                return;
            }
            (self.cache, self.path) = (HashMap::new(), None); // reload the open image
        } else if let Err(e) = notes::forget_done(name) {
            // a later project of the same name must not inherit the done marks
            self.toast = Some(format!("Could not delete the done marks: {e}"));
            return;
        }
        self.done = None;
        let paths: Vec<PathBuf> = [notes::project_path(name), train::models_dir().join(train::dir_name(name)), crate::ai::datasets_dir(name), backup].into_iter().filter(|p| p.exists()).collect();
        match trash::delete_all(&paths).map_err(|e| e.to_string()).and_then(|_| notes::clear_active_project(name).map_err(|e| e.to_string())) {
            Ok(()) => {
                (self.set, self.labels) = (None, false);
                self.toast = Some(format!("Project {name} moved to the Trash"));
            }
            Err(e) => self.toast = Some(format!("Could not delete the project: {e}")),
        }
    }

    /// "New project" form under `resp` (a name); creates and activates it, classes editor open.
    fn new_project_menu(&mut self, resp: &egui::Response) {
        let mut create = None;
        egui::Popup::menu(resp).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
            ui.set_width(230.0);
            ui.label(egui::RichText::new("New project").font(semibold(12.5)));
            ui.add_space(6.0);
            let name = &mut self.new_project;
            let te = ui.add(egui::TextEdit::singleline(name).hint_text("e.g. Site survey – Customer A").margin(vec2(8.0, 5.0)).desired_width(230.0));
            if !te.has_focus() && name.is_empty() {
                te.request_focus();
            }
            ui.add_space(6.0);
            let ok = !name.trim().is_empty();
            let (r, _) = ui.allocate_exact_size(vec2(230.0, 26.0), Sense::hover());
            if pill(ui, Rect::from_min_max(pos2(r.right() - 76.0, r.top()), r.max), "Create", BLUE, ok).clicked() || ok && te.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                create = Some(name.trim().to_string());
                ui.close();
            }
        });
        if let Some(name) = create {
            if taken(&name, None) {
                self.toast = Some(format!("A project named {name} already exists"));
                return;
            }
            let set = LabelSet { name: name.clone(), ..Default::default() };
            match notes::save_project(&set).and_then(|_| notes::set_active_project(&name)) {
                Ok(()) => {
                    self.set = Some(set);
                    self.labels = true; // straight to adding classes
                    self.new_project.clear();
                }
                Err(e) => self.toast = Some(format!("Could not create project: {e}")),
            }
        }
    }

    /// Label-set editor: colour, name, 1-key shortcut, delete; add class (its name focused and
    /// selected; Enter in the last name adds another); delete project at the bottom.
    fn labels_ui(&mut self, ui: &mut Ui, busy: bool) {
        let Some(set) = &mut self.set else { return };
        let bar = section(ui, "Classes");
        if pill(ui, Rect::from_center_size(pos2(bar.right() - PAD - 28.0, bar.center().y), vec2(56.0, 22.0)), "Close", BLUE, true).clicked() {
            self.labels = false;
        }
        let (mut changed, mut del, mut key, mut add) = (false, None, None, false);
        let last = set.classes.len().wrapping_sub(1);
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
            let te = ui.put(name, egui::TextEdit::singleline(&mut c.name).frame(egui::Frame::NONE).margin(egui::Margin::symmetric(8, 4)).align(Align2::LEFT_CENTER).font(FontId::proportional(12.0)));
            changed |= te.changed();
            if i == last && std::mem::take(&mut self.focus_class) {
                // just added: typing replaces "New class"
                let mut st = egui::text_edit::TextEditState::load(ui.ctx(), te.id).unwrap_or_default();
                st.cursor.set_char_range(Some(egui::text::CCursorRange::select_all_str(&c.name)));
                st.store(ui.ctx(), te.id);
                te.request_focus();
            }
            add |= i == last && te.lost_focus() && ui.input(|inp| inp.key_pressed(Key::Enter));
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
        if resp.clicked() || add {
            new_class(set);
            (changed, self.focus_class) = (true, true);
        }
        // delete project (asks once, inline), apart from the class rows
        ui.add_space(14.0);
        let c = ui.cursor().min;
        ui.painter().hline(c.x + PAD..=c.x + PANEL_W - PAD, c.y, Stroke::new(1.0, Color32::from_white_alpha(18)));
        ui.add_space(4.0);
        let red = Color32::from_rgb(255, 69, 58);
        let name = set.name.clone();
        let (r, resp) = ui.allocate_exact_size(vec2(PANEL_W, 30.0), Sense::click());
        let mut delete = false;
        if busy {
            self.del_confirm = None;
            ui.painter().text(pos2(r.left() + PAD + 9.0, r.center().y), Align2::CENTER_CENTER, ph::TRASH, FontId::proportional(13.0), DIM);
            ui.painter().text(pos2(r.left() + PAD + 26.0, r.center().y), Align2::LEFT_CENTER, "Delete project…", semibold(12.0), DIM);
            resp.on_hover_text(BUSY);
        } else if let Some((boxes, images, mut labels)) = self.del_confirm {
            ui.painter().text(pos2(r.left() + PAD, r.center().y), Align2::LEFT_CENTER, "Move to the Trash?", FontId::proportional(11.5), DIM);
            delete = pill(ui, Rect::from_min_max(pos2(r.right() - PAD - 128.0, r.top() + 4.0), pos2(r.right() - PAD - 66.0, r.bottom() - 4.0)), "Delete", red, true).clicked();
            if pill(ui, Rect::from_min_max(pos2(r.right() - PAD - 60.0, r.top() + 4.0), pos2(r.right() - PAD, r.bottom() - 4.0)), "Cancel", Color32::from_white_alpha(28), true).clicked() {
                self.del_confirm = None;
            }
            if boxes > 0 {
                ui.horizontal(|ui| {
                    ui.add_space(PAD);
                    switch(ui, &mut labels, &format!("Also delete its {boxes} labels in {images} images"));
                })
                .response
                .on_hover_text("Their notes files are copied to a \"Labels of …\" folder in the Trash (put back by hand). Pins and note boxes stay.");
                if let Some(c) = &mut self.del_confirm {
                    c.2 = labels;
                }
            }
        } else {
            if resp.hovered() {
                ui.painter().rect_filled(r.shrink2(vec2(PAD - 6.0, 3.0)), 6.0, Color32::from_white_alpha(14));
            }
            ui.painter().text(pos2(r.left() + PAD + 9.0, r.center().y), Align2::CENTER_CENTER, ph::TRASH, FontId::proportional(13.0), red);
            ui.painter().text(pos2(r.left() + PAD + 26.0, r.center().y), Align2::LEFT_CENTER, "Delete project…", semibold(12.0), red);
            let resp = resp.on_hover_text("Moves the project, its models and dataset versions to the Trash");
            if resp.clicked() {
                let (boxes, images) = notes::strip_project(&name, None).unwrap_or_default();
                self.del_confirm = Some((boxes, images, false));
            }
        }
        if changed {
            self.save_set();
        }
        if delete {
            let labels = self.del_confirm.take().is_some_and(|c| c.0 > 0 && c.2);
            self.delete_project(&name, labels);
        }
    }

    /// Classes: the project's classes (dot, name, key, count in this image, ready = labels in done
    /// images / 100, thin bar), then the built-in "Note" (plain notes, never trained on), dimmed.
    /// Click = class of the next box (and of the selected box).
    fn classes_ui(&mut self, ui: &mut Ui, counts: Option<&Counts>) {
        let set = self.set.clone();
        let bar = section(ui, "Classes");
        if set.is_some() {
            ui.painter().text(pos2(bar.right() - PAD, bar.center().y), Align2::RIGHT_CENTER, format!("this image · ready / {}", notes::MIN_PER_CLASS), FontId::proportional(10.5), DIM);
        }
        let cur = self.cur_class();
        let sel = self.sel.filter(|id| self.list.iter().any(|n| n.id == *id && n.kind == Kind::Rect && score(n).is_none()));
        match (&set, counts) {
            (None, _) => hint(ui, "Boxes and pins are plain notes. A project adds defect classes to train AI on.", PAD),
            (Some(s), _) if s.classes.is_empty() => hint(ui, "No classes yet. Use the pencil above to add the defect types to label.", PAD),
            (Some(set), Some([ready, open])) => {
                for c in &set.classes {
                    let here = self.list.iter().filter(|n| n.is_label() && n.class.as_deref() == Some(c.id.as_str())).count();
                    let (n, more) = (ready.get(&c.id).copied().unwrap_or(0), open.get(&c.id).copied().unwrap_or(0));
                    let done = n >= notes::MIN_PER_CLASS;
                    let (row, resp) = ui.allocate_exact_size(vec2(PANEL_W, 38.0), Sense::click());
                    let r = row.shrink2(vec2(PAD - 6.0, 1.0));
                    let on = cur.as_ref() == Some(&c.id);
                    if on || resp.hovered() {
                        ui.painter().rect_filled(r, 6.0, Color32::from_white_alpha(if on { 26 } else { 12 }));
                    }
                    let (x0, x1, y) = (r.left() + 6.0, r.right() - 6.0, r.top() + 14.0);
                    let p = ui.painter();
                    p.circle_filled(pos2(x0 + 4.0, y), 4.5, c32(c.color));
                    // labels of this class in the image: a tinted pill (dim dash when none)
                    let cg = p.layout_no_wrap(if here > 0 { here.to_string() } else { "–".into() }, semibold(11.0), Color32::WHITE);
                    let cnt = Rect::from_min_size(pos2(x1 - cg.size().x - 12.0, y - 9.0), vec2(cg.size().x + 12.0, 18.0));
                    if here > 0 {
                        p.rect_filled(cnt, 9.0, c32(c.color).gamma_multiply(0.35));
                    }
                    p.galley(cnt.center() - cg.size() / 2.0, cg, if here > 0 { Color32::WHITE } else { Color32::from_gray(100) });
                    let kw = c.key.map_or(0.0, |k| (p.layout_no_wrap(k.to_string(), FontId::proportional(10.0), Color32::WHITE).size().x + 8.0).max(16.0) + 6.0);
                    let mut job = egui::text::LayoutJob::simple_singleline(c.name.clone(), if on { semibold(12.0) } else { FontId::proportional(12.0) }, Color32::from_gray(235));
                    job.wrap = egui::text::TextWrapping::truncate_at_width(cnt.left() - x0 - 22.0 - kw);
                    let g = p.layout_job(job);
                    let nx = x0 + 14.0 + g.size().x;
                    p.galley(pos2(x0 + 14.0, y - g.size().y / 2.0), g, Color32::WHITE);
                    if let Some(k) = c.key {
                        keycap(p, pos2(nx + 6.0, y), &k.to_string());
                    }
                    let green = Color32::from_rgb(48, 209, 88);
                    let t = p.text(pos2(x1, r.bottom() - 8.0), Align2::RIGHT_CENTER, format!("{n}/{}", notes::MIN_PER_CLASS), FontId::proportional(10.0), if done { green } else { DIM });
                    let track = Rect::from_min_max(pos2(x0 + 14.0, r.bottom() - 9.0), pos2(t.left() - 8.0, r.bottom() - 7.0));
                    p.rect_filled(track, 1.0, Color32::from_white_alpha(28));
                    let f = (n as f32 / notes::MIN_PER_CLASS as f32).min(1.0);
                    if f > 0.0 {
                        p.rect_filled(Rect::from_min_max(track.min, pos2(track.left() + track.width() * f, track.bottom())), 1.0, if done { green } else { c32(c.color) });
                    }
                    let key = c.key.map(|k| format!(" · key {k}")).unwrap_or_default();
                    let more = if more > 0 { format!("\n+{more} in images not done yet") } else { String::new() };
                    if resp.on_hover_text(format!("{n} / {} ready: labels in done images{more}\n{here} in this image{key}", notes::MIN_PER_CLASS)).clicked() {
                        self.choose(Some(c.id.clone()));
                        if let Some(id) = sel {
                            self.assign(id, Some(c.id.clone()));
                        }
                    }
                }
            }
            _ => {}
        }
        if self.note_row(ui, cur.is_none()) {
            self.choose(None);
            if let Some(id) = sel {
                self.assign(id, None);
            }
        }
        ui.add_space(6.0);
    }

    /// The "Note" row, one dim line (not a training class): note-colour dot (click = colour), count
    /// of plain notes here. True = row clicked.
    fn note_row(&mut self, ui: &mut Ui, on: bool) -> bool {
        let here = self.list.iter().filter(|n| n.class.is_none() && n.status == Status::Manual).count();
        let (row, resp) = ui.allocate_exact_size(vec2(PANEL_W, 28.0), Sense::click());
        let r = row.shrink2(vec2(PAD - 6.0, 1.0));
        if on || resp.hovered() {
            ui.painter().rect_filled(r, 6.0, Color32::from_white_alpha(if on { 26 } else { 12 }));
        }
        let (x0, x1, y) = (r.left() + 6.0, r.right() - 6.0, r.center().y);
        // colour dot: palette + custom picker, as the old note popover
        let sw = Rect::from_center_size(pos2(x0 + 4.0, y), vec2(16.0, 16.0));
        let dot = ui.interact(sw, Id::unique("note_colour"), Sense::click()).on_hover_text("Note colour");
        ui.painter().circle(sw.center(), 4.5, c32(self.color), Stroke::new(1.0, Color32::from_white_alpha(if dot.hovered() { 200 } else { 0 })));
        let mut col = None;
        egui::Popup::menu(&dot).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                for (name, p) in notes::PALETTE {
                    if swatch(ui, p, self.color == p).on_hover_text(name).clicked() {
                        col = Some(p);
                    }
                }
            });
            ui.add_space(6.0);
            let mut c = c32(self.color);
            if egui::color_picker::color_picker_color32(ui, &mut c, egui::color_picker::Alpha::Opaque) {
                col = Some(c.to_array());
            }
        });
        if let Some(c) = col {
            self.color = c;
            self.persist(ui.ctx());
        }
        let p = ui.painter();
        p.text(pos2(x0 + 14.0, y), Align2::LEFT_CENTER, "Note", if on { semibold(12.0) } else { FontId::proportional(12.0) }, if on { Color32::from_gray(235) } else { DIM });
        let cg = p.layout_no_wrap(if here > 0 { here.to_string() } else { "–".into() }, semibold(11.0), Color32::WHITE);
        let cnt = Rect::from_min_size(pos2(x1 - cg.size().x - 12.0, y - 9.0), vec2(cg.size().x + 12.0, 18.0));
        if here > 0 {
            p.rect_filled(cnt, 9.0, c32(self.color).gamma_multiply(0.35));
        }
        p.galley(cnt.center() - cg.size() / 2.0, cg, if here > 0 { Color32::WHITE } else { Color32::from_gray(100) });
        resp.on_hover_text(format!("Pins and plain boxes: in the report, not used for training\n{here} in this image")).clicked()
    }

    /// Labels per class over the project's folders and the open folder (cached note files and done marks).
    // ponytail: the first count reads every image's note file on the UI thread; a background count if projects grow past a few thousand images.
    fn project_counts(&mut self, set: &LabelSet, folder: &[PathBuf]) -> Counts {
        let open = folder.first().and_then(|f| f.parent());
        let key = format!("{}\n{:?}\n{open:?}", set.name, set.folders);
        if self.proj_files.as_ref().is_none_or(|(k, _)| *k != key) {
            let mut files: Vec<PathBuf> = set.folders.iter().filter(|d| Some(d.as_path()) != open).flat_map(|d| crate::loader::list_dir(d)).collect();
            files.extend(folder.iter().cloned());
            self.proj_files = Some((key, files));
        }
        let files = self.proj_files.as_ref().map(|p| p.1.clone()).unwrap_or_default();
        self.counts(&set.name, &files)
    }

    /// The panel's model line, re-read every 2 s: Ok("Model of 7 Dec, 09:10 · quality 61") for the
    /// model in use, Err(why) when the project has model files and none can be read (the Studio
    /// skips those, so `model` is None), None when it has none.
    fn model_line(&mut self, project: &str, model: Option<&PathBuf>, now: f64) -> ModelLine {
        if let Some((p, m, t, l)) = &self.model_line {
            if p == project && m.as_ref() == model && now - t < 2.0 {
                return l.clone();
            }
        }
        let l = match model {
            Some(m) => {
                let date = model_date(&m.file_stem().unwrap_or_default().to_string_lossy());
                let q = detect::read_meta(m).ok().map(|meta| meta.metrics.map50).filter(|q| *q > 0.0);
                Some(Ok(q.map_or_else(|| format!("Model of {date}"), |q| format!("Model of {date} · quality {:.0}", q * 100.0))))
            }
            None => {
                let files = train::list_models(project);
                let errs: Vec<String> = files.iter().filter_map(|f| detect::read_meta(f).err().map(|e| e.to_string())).collect();
                (!files.is_empty() && errs.len() == files.len()).then(|| Err(errs[0].clone()))
            }
        };
        self.model_line = Some((project.to_string(), model.cloned(), now, l.clone()));
        l
    }

    /// AI: the model line (or why it can't be loaded), Find in this image / Find in this folder and
    /// one status line; while this image has suggestions, the confidence slider (saved in the
    /// project) and one row of key hints + Accept all. Nothing without a model or suggestions (Next says what to do).
    fn suggest_ui(&mut self, ui: &mut Ui, ai: &mut crate::ai::Studio, folder: &[PathBuf]) {
        let ctx = ui.ctx().clone();
        let Some(project) = self.set.as_ref().map(|s| s.name.clone()) else { return };
        let model = ai.model().cloned(); // the one Find runs: chosen in Models, else newest
        let line = self.model_line(&project, model.as_ref(), ctx.input(|i| i.time));
        let min = self.min_score();
        let all: Vec<f32> = self.list.iter().filter(|n| n.status != Status::Rejected).filter_map(score).collect();
        let shown = all.iter().filter(|s| **s >= min).count();
        let running = ai.suggest_progress();
        if line.is_none() && all.is_empty() && running.is_none() {
            return;
        }
        let bar = section(ui, "AI");
        if !all.is_empty() {
            ui.painter().text(pos2(bar.right() - PAD, bar.center().y), Align2::RIGHT_CENTER, format!("{shown} of {} shown", all.len()), FontId::proportional(10.5), DIM);
        }
        let (r, resp) = ui.allocate_exact_size(vec2(PANEL_W, 26.0), Sense::hover());
        let (text, col) = match &line {
            Some(Ok(l)) => (l.clone(), Color32::from_gray(200)),
            Some(Err(e)) => (format!("Model can't be loaded: {e}"), DIM),
            None => ("No model yet".into(), DIM),
        };
        let mut job = egui::text::LayoutJob::simple_singleline(text, FontId::proportional(11.5), col);
        job.wrap = egui::text::TextWrapping::truncate_at_width(r.width() - 2.0 * PAD);
        ui.painter().galley(pos2(r.left() + PAD, r.center().y - 7.0), ui.painter().layout_job(job), col);
        if let Some(Err(e)) = &line {
            resp.on_hover_text(format!("The model file is damaged or from a newer P1Viewer: import it again or train again in AI Studio (A).\n{e}"));
        }

        // Find in this image | Find in this folder (its not-done images)
        let todo: Vec<PathBuf> = folder.iter().filter(|f| !self.is_done(&project, f)).cloned().collect();
        let ok = model.is_some() && running.is_none();
        let (r, _) = ui.allocate_exact_size(vec2(PANEL_W, 28.0), Sense::hover());
        let r = r.shrink2(vec2(PAD, 0.0));
        let a = Rect::from_min_max(r.min, pos2(r.center().x - 3.0, r.bottom()));
        let b = Rect::from_min_max(pos2(r.center().x + 3.0, r.top()), r.max);
        if pill(ui, a, "Find in this image", BLUE, ok).on_hover_text("Find defects in this image").clicked() {
            if let Some(path) = self.path.clone() {
                self.suggest_err = ai.suggest(&ctx, &path).err();
                self.warm |= self.suggest_err.is_none();
            }
        }
        if pill(ui, b, "Find in this folder", BLUE, ok && !todo.is_empty()).on_hover_text("Find defects in this folder's images not done yet").clicked() {
            self.find_here(&ctx, ai, folder);
        }
        // one status line under the buttons: progress, why it can't run, or what Find will do (only when it can run)
        let status = match (running, self.suggest_err) {
            (Some(p), _) => Some(format!("Finding defects… {:.0}%", p * 100.0)),
            (None, Some(e)) => Some(format!("{e}.")),
            _ if model.is_none() => None,
            _ if todo.is_empty() => Some("Every image in this folder is done.".into()),
            _ => {
                let secs = FIND_SECS.0 * todo.len() as f32 + if self.warm { 0.0 } else { FIND_SECS.1 };
                Some(format!("{} not done here · ≈ {}", plural(todo.len(), "image"), duration(secs)))
            }
        };
        if let Some(status) = status {
            let (r, _) = ui.allocate_exact_size(vec2(PANEL_W, 24.0), Sense::hover());
            if let Some(p) = running {
                let t = Rect::from_min_max(pos2(r.left() + PAD, r.bottom() - 4.0), pos2(r.right() - PAD, r.bottom() - 2.0));
                ui.painter().rect_filled(t, 1.0, Color32::from_white_alpha(28));
                ui.painter().rect_filled(Rect::from_min_size(t.min, vec2(t.width() * p.clamp(0.0, 1.0), t.height())), 1.0, BLUE);
                ctx.request_repaint_after(std::time::Duration::from_millis(200));
            }
            ui.painter().text(pos2(r.left() + PAD, r.center().y - 2.0), Align2::LEFT_CENTER, status, FontId::proportional(11.0), DIM);
        } else {
            ui.add_space(6.0);
        }
        if all.is_empty() {
            return;
        }

        // this image's suggestions: confidence, then one row of key hints + Accept all
        let mut v = min;
        slider(ui, "Confidence", "Hide suggestions with a lower confidence (saved in the project)", &mut v, 0.05, 0.95, 0.05, 0.5);
        if v != min {
            if let Some(s) = &mut self.set {
                s.min_score = Some(v);
            }
            self.save_set();
        }
        let (r, _) = ui.allocate_exact_size(vec2(PANEL_W, 30.0), Sense::hover());
        let r = r.shrink2(vec2(PAD, 2.0));
        let acc = Rect::from_min_max(pos2(r.right() - 80.0, r.top()), r.max);
        if pill(ui, acc, "Accept all", Color32::from_white_alpha(28), true).on_hover_text(format!("Keep the {shown} shown as labels; reject the {} below the confidence", all.len() - shown)).clicked() {
            for n in self.list.iter_mut() {
                if let Some(s) = score(n) {
                    n.status = if s >= min { Status::Manual } else { Status::Rejected };
                    n.modified = notes::now();
                }
            }
            self.save();
            if shown > 0 {
                self.labelled();
            }
            self.sel = None;
            self.reviewed();
        }
        if shown > 0 {
            let p = ui.painter();
            let mut x = r.left();
            let del = if cfg!(target_os = "macos") { ph::BACKSPACE } else { "Del" };
            for (key, what) in [("S", "next"), (ph::KEY_RETURN, "accept"), (del, "reject")] {
                x = keycap(p, pos2(x, r.center().y), key) + 4.0;
                x = p.text(pos2(x, r.center().y), Align2::LEFT_CENTER, what, FontId::proportional(10.5), DIM).right() + 8.0;
            }
        }
        ui.add_space(4.0);
    }

    /// Run the model on the open folder's images not done yet (Find in this folder / Next's Find).
    fn find_here(&mut self, ctx: &egui::Context, ai: &mut crate::ai::Studio, folder: &[PathBuf]) {
        let Some(project) = self.project().map(str::to_owned) else { return };
        let files: Vec<PathBuf> = folder.iter().filter(|f| !self.is_done(&project, f)).cloned().collect();
        self.suggest_err = ai.find(ctx, files).err();
        self.warm |= self.suggest_err.is_none();
    }

    /// "Next": the one next action (`Studio::next_step`) with its numbers, and a button when there
    /// is one (the folder's done progress is the filter bar's).
    fn next_ui(&mut self, ui: &mut Ui, ai: &mut crate::ai::Studio, folder: &[PathBuf], counts: Option<&Counts>) {
        use crate::ai::NextStep as N;
        let ctx = ui.ctx().clone();
        section(ui, "Next");
        let project = self.project().map(str::to_owned);
        let step = match ai.next_step(&ctx) {
            _ if project.is_none() => N::NoProject,
            N::NoProject => N::Label, // the Studio hasn't loaded the panel's project yet
            s => s,
        };
        let (text, button) = match &step {
            N::NoProject => ("Create a project with the defect classes to find.".to_string(), Some("New project…")),
            N::Label => (self.label_hint(counts), None),
            N::MarkDone { more } => (format!("Mark {} done to train (some are kept aside to check the model).", plural(*more, "more image")), None),
            N::Train { classes } => (format!("Ready to train {}.", classes.join(", ")), Some("Train…")),
            N::Retrain { new } => (format!("{} since your model.", plural(*new, "new label")), Some("Retrain")),
            N::Find if folder.iter().all(|f| project.as_ref().is_some_and(|p| self.is_done(p, f))) => ("Every image here is done. Open the next flight to find defects.".into(), None),
            N::Find => ("Model ready: find defects in the images not done here.".into(), Some("Find defects")),
            N::Working(p) => {
                ctx.request_repaint_after(std::time::Duration::from_millis(500));
                let what = if ai.suggest_progress().is_some() { "Finding defects" } else { "Training" };
                (format!("{what}… {:.0}%", p * 100.0), (what == "Training").then_some("Show"))
            }
        };
        let (r, _) = ui.allocate_exact_size(vec2(PANEL_W, NEXT_H - 34.0), Sense::hover());
        let bw = button.map_or(0.0, |b| ui.painter().layout_no_wrap(b.into(), semibold(12.0), Color32::WHITE).size().x + 34.0);
        let mut job = egui::text::LayoutJob::simple(text, FontId::proportional(11.5), Color32::from_gray(225), r.width() - 2.0 * PAD - bw);
        job.wrap.max_rows = 2;
        let g = ui.painter().layout_job(job);
        ui.painter().galley(pos2(r.left() + PAD, r.center().y - g.size().y / 2.0 - 1.0), g, Color32::WHITE);
        if let Some(b) = button {
            let br = Rect::from_min_max(pos2(r.right() - PAD - bw + 8.0, r.center().y - 13.0), pos2(r.right() - PAD, r.center().y + 13.0));
            let resp = pill(ui, br, b, BLUE, true);
            match step {
                N::NoProject => self.new_project_menu(&resp),
                N::Find if resp.clicked() => self.find_here(&ctx, ai, folder),
                _ if resp.clicked() => ai.open_train(&ctx),
                _ => {}
            }
        }
        ui.add_space(4.0);
    }

    /// Next while labelling: the class closest to ready, with what it still needs.
    fn label_hint(&self, counts: Option<&Counts>) -> String {
        let (Some(set), Some([ready, open])) = (&self.set, counts) else { return String::new() };
        let get = |m: &BTreeMap<String, usize>, id: &str| m.get(id).copied().unwrap_or(0);
        let Some(c) = set.classes.iter().max_by_key(|c| get(ready, &c.id)) else { return "Add the defect classes to label (pencil above).".into() };
        let need = notes::MIN_PER_CLASS.saturating_sub(get(ready, &c.id));
        match get(open, &c.id) {
            o if o >= need => format!("Mark images done: {} of {} wait in images not done yet.", plural(o, "label"), c.name),
            o if o > 0 => format!("Label {need} more {} to train ({o} of them in images not done yet).", c.name),
            _ => format!("Label {need} more {} to train.", c.name),
        }
    }

    /// Notes of this image (click = centre and zoom on it).
    fn list_ui(&mut self, ui: &mut Ui) -> Option<(f32, Vec2)> {
        section(ui, "In this image");
        if !self.list.iter().any(|n| self.shown(n)) {
            hint(ui, "Nothing yet. Drag a box, or click to pin a note.", PAD);
            return None;
        }
        let ctx = ui.ctx().clone();
        let (mut focus, mut remove) = (None, None);
        let rows: Vec<Note> = self.list.iter().filter(|n| self.shown(n)).cloned().collect();
        for n in rows {
            let (row, resp) = ui.allocate_exact_size(vec2(PANEL_W, 28.0), Sense::click());
            let r = row.shrink2(vec2(PAD - 6.0, 1.0));
            let sel = self.sel == Some(n.id);
            if sel || resp.hovered() {
                ui.painter().rect_filled(r, 6.0, Color32::from_white_alpha(if sel { 26 } else { 12 }));
            }
            let p = ui.painter().clone();
            p.circle_filled(pos2(r.left() + 12.0, r.center().y), 4.0, c32(n.color));
            let icon = if score(&n).is_some() { ph::SPARKLE } else if n.kind == Kind::Pin { ph::MAP_PIN } else { ph::BOUNDING_BOX };
            p.text(pos2(r.left() + 26.0, r.center().y), Align2::CENTER_CENTER, icon, FontId::proportional(12.0), DIM);
            // hover: a trash button replaces the score (a suggestion is rejected, like Delete)
            let hover = ui.rect_contains_pointer(row);
            let right = match score(&n) {
                Some(s) if !hover => p.text(pos2(r.right() - 8.0, r.center().y), Align2::RIGHT_CENTER, format!("{:.0}%", s * 100.0), FontId::proportional(11.0), DIM).left() - 6.0,
                _ if hover => r.right() - 30.0,
                _ => r.right() - 8.0,
            };
            if hover {
                let tip = if score(&n).is_some() { "Reject (Delete)" } else { "Delete (⌫)" };
                if adjust::icon_button(ui, Rect::from_center_size(pos2(r.right() - 14.0, r.center().y), vec2(22.0, 22.0)), ph::TRASH, tip).clicked() {
                    remove = Some((n.id, score(&n).is_some()));
                }
            }
            let (t, col) = match self.label(&n) {
                Some(t) => (t, Color32::from_gray(230)),
                None => ("Note".to_string(), Color32::from_gray(150)),
            };
            let mut job = egui::text::LayoutJob::simple_singleline(t, FontId::proportional(12.0), col);
            job.wrap = egui::text::TextWrapping::truncate_at_width(right - r.left() - 38.0);
            let g = p.layout_job(job);
            p.galley(pos2(r.left() + 38.0, r.center().y - g.size().y / 2.0), g, Color32::WHITE);
            if resp.hovered() {
                self.hl = Some(n.id);
            }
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
        match remove {
            Some((id, true)) => self.review(id, false),
            Some((id, false)) => self.delete(id),
            None => {}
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

    /// Save dialog, then the export on a thread (it reads every image's metadata): "Exporting…",
    /// then the result toast (`take_toast`).
    fn export(&mut self, ctx: &egui::Context, folder: &[PathBuf], ext: &str) {
        let dir = folder.first().and_then(|f| f.parent());
        let stem = dir.and_then(|d| d.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "notes".into());
        let kind = if ext == "xlsx" { "Excel".to_string() } else { ext.to_uppercase() };
        let mut dlg = rfd::FileDialog::new().set_file_name(format!("{stem} report.{ext}")).add_filter(kind, &[ext]);
        if let Some(d) = dir {
            dlg = dlg.set_directory(d);
        }
        let Some(out) = dlg.save_file() else { return };
        let (tx, rx) = std::sync::mpsc::channel();
        let (folder, set, ctx) = (folder.to_vec(), self.set.clone(), ctx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(match notes::export(&folder, &out, set.as_ref()) {
                Ok(n) => format!("Exported {} to {}", plural(n, "row"), out.display()),
                Err(e) => format!("Export failed: {e}"),
            });
            ctx.request_repaint();
        });
        self.exporting = Some(rx);
        self.toast = Some("Exporting report…".into());
    }

}

/// Append "New class" with the next palette colour and the first free digit key.
fn new_class(set: &mut LabelSet) {
    let key = "1234567890".chars().find(|k| set.classes.iter().all(|c| c.key != Some(*k)));
    set.classes.push(notes::Class { id: set.new_id("New class"), name: "New class".into(), color: notes::PALETTE[set.classes.len() % notes::PALETTE.len()].1, key });
}

/// Hover reason on rename / delete while `Studio::busy`.
const BUSY: &str = "Wait for training / detection to finish";

/// A project other than `except` already has this name: same file ignoring case and the
/// characters file names can't hold (`notes::project_name_taken`).
fn taken(name: &str, except: Option<&str>) -> bool {
    notes::project_name_taken(name.trim(), except)
}

// --- drawing -----------------------------------------------------------------

fn c32([r, g, b, a]: [u8; 4]) -> Color32 {
    Color32::from_rgba_unmultiplied(r, g, b, a)
}

/// "3 images", "1 image".
fn plural(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

/// "45 s", "13 min", "2 h 5 min".
fn duration(secs: f32) -> String {
    let m = (secs / 60.0).ceil() as u32;
    match secs {
        s if s < 60.0 => format!("{:.0} s", s.ceil()),
        _ if m < 60 => format!("{m} min"),
        _ => format!("{} h {} min", m / 60, m % 60),
    }
}

/// Model file stem "20261207-0910" -> "7 Dec, 09:10"; other names as they are.
// ponytail: same format as ai/view.rs's `pretty` (private there)
fn model_date(stem: &str) -> String {
    const M: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let month = stem.get(4..6).and_then(|m| m.parse::<usize>().ok()).and_then(|m| M.get(m.wrapping_sub(1)));
    match (month, stem.get(6..8), stem.get(9..11), stem.get(11..13)) {
        (Some(mo), Some(d), Some(h), Some(mi)) if stem.as_bytes()[8] == b'-' => format!("{} {mo}, {h}:{mi}", d.trim_start_matches('0')),
        _ => stem.to_string(),
    }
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

/// Thin slider as in Adjustments / AI Studio: label + percentage over a 2 px track; double-click = `default`.
#[allow(clippy::too_many_arguments)]
fn slider(ui: &mut Ui, label: &str, tip: &str, v: &mut f32, lo: f32, hi: f32, step: f32, default: f32) {
    let (r, row) = ui.allocate_exact_size(vec2(ui.available_width(), 38.0), Sense::hover());
    row.on_hover_text(tip);
    let (x0, x1, ty) = (r.left() + PAD, r.right() - PAD, r.top() + 26.0);
    let p = ui.painter();
    p.text(pos2(x0, r.top() + 10.0), Align2::LEFT_CENTER, label, semibold(11.5), Color32::from_gray(235));
    p.text(pos2(x1, r.top() + 10.0), Align2::RIGHT_CENTER, format!("≥ {:.0}%", *v * 100.0), FontId::proportional(10.5), DIM);
    let hit = Rect::from_min_max(pos2(x0 - 6.0, ty - 9.0), pos2(x1 + 6.0, ty + 9.0));
    let resp = ui.interact(hit, Id::unique(("note_slider", label)), Sense::click_and_drag());
    if resp.double_clicked() {
        *v = default;
    } else if let Some(pos) = resp.interact_pointer_pos().filter(|_| resp.dragged() || resp.clicked()) {
        let t = ((pos.x - x0) / (x1 - x0)).clamp(0.0, 1.0);
        *v = ((lo + t * (hi - lo)) / step).round() * step;
    }
    let kx = x0 + ((*v - lo) / (hi - lo)).clamp(0.0, 1.0) * (x1 - x0);
    let p = ui.painter();
    p.hline(x0..=x1, ty, Stroke::new(2.0, Color32::from_white_alpha(45)));
    p.circle_filled(pos2(kx, ty + 0.5), 6.5, Color32::from_black_alpha(60));
    p.circle_filled(pos2(kx, ty), if resp.hovered() || resp.dragged() { 6.5 } else { 5.5 }, Color32::WHITE);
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

#[cfg(test)]
mod tests {
    use egui::{pos2, vec2, Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect};
    use notes::{Kind, Note, Status};

    /// Same temp HOME/APPDATA as loader.rs's test (env vars are process-wide): never the user's real notes.
    fn rig(img: &'static str) -> Rig {
        // one rig at a time: they share HOME, the active project and the notes folder
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let lock = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let home = std::env::temp_dir().join(format!("p1v-test-{}", std::process::id()));
        std::env::set_var("HOME", &home);
        std::env::set_var("APPDATA", &home);
        let ctx = egui::Context::default();
        Rig { notes: super::Notes::new(&ctx), ctx, t: 0.0, img, tap: false, _lock: lock }
    }

    /// Drives `Notes::canvas` headlessly: 1000x750 image shown at 0.8 = exactly the 800x600 screen.
    struct Rig {
        ctx: egui::Context,
        notes: super::Notes,
        t: f64,
        img: &'static str,
        /// `Notes::keys` said Space was tapped (last frame).
        tap: bool,
        _lock: std::sync::MutexGuard<'static, ()>,
    }
    impl Rig {
        fn frame(&mut self, events: Vec<Event>) {
            self.t += 0.1;
            let input = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0))), time: Some(self.t), events, ..Default::default() };
            let (notes, img, tap) = (&mut self.notes, self.img, &mut self.tap);
            let mut out = self.ctx.run_ui(input, |ui| {
                // as app.rs: its keys (Label mode's first) only when no text field has focus
                *tap = !ui.ctx().egui_wants_keyboard_input() && notes.keys(ui.ctx());
                let rect = Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0));
                let resp = ui.interact(rect, egui::Id::unique("canvas"), egui::Sense::click_and_drag());
                let view = pipeline::gpu::View { scale: 0.8, offset: egui::Vec2::ZERO, quarter_turns: 0 };
                notes.canvas(ui, &resp, rect, vec2(1000.0, 750.0), view, &Default::default(), std::path::Path::new(img));
            });
            out.textures_delta.clear();
        }
        /// One frame of `f` (a panel part) instead of the canvas.
        fn frame_ui(&mut self, events: Vec<Event>, f: impl Fn(&mut super::Notes, &mut egui::Ui)) {
            self.t += 0.1;
            let input = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0))), time: Some(self.t), events, ..Default::default() };
            let notes = &mut self.notes;
            let mut out = self.ctx.run_ui(input, |ui| f(notes, ui));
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
            self.key_mod(key, Modifiers::NONE);
        }
        fn key_mod(&mut self, key: Key, modifiers: Modifiers) {
            self.frame(vec![Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }]);
            self.frame(vec![Event::Key { key, physical_key: None, pressed: false, repeat: false, modifiers }]);
        }
    }

    #[test]
    fn annotate_mode() {
        let mut r = rig("/nonexistent/notes-ui-label.IIQ");
        let set = notes::power_pole_template();
        let (c1, c2) = (set.classes[0].id.clone(), set.classes[1].id.clone());
        assert_eq!(set.classes[1].key, Some('2'));
        r.notes.set = Some(set);
        r.notes.label = true;
        r.frame(vec![]);

        // draw -> a box with the first class, selected, no popover; Enter deselects
        r.drag(pos2(100.0, 120.0), pos2(300.0, 240.0));
        assert_eq!(r.notes.list.len(), 1);
        assert_eq!((r.notes.list[0].kind, r.notes.list[0].pos, r.notes.list[0].class.as_ref()), (Kind::Rect, [0.125, 0.2, 0.375, 0.4], Some(&c1)));
        assert_eq!((r.notes.edit.is_none(), r.notes.sel), (true, Some(r.notes.list[0].id)));
        r.key(Key::Enter);
        assert!(r.notes.edit.is_none() && r.notes.sel.is_none());
        // so a class key now picks the class of the next box: the box just made keeps its class
        r.key(Key::Num2);
        assert_eq!((r.notes.list[0].class.as_ref(), r.notes.cur_class()), (Some(&c1), Some(c2.clone())));
        // a click without a drag: a pin note, text focused; typing goes to it; Esc closes and keeps it
        r.drag(pos2(600.0, 500.0), pos2(600.0, 500.0));
        assert_eq!((r.notes.list.len(), r.notes.list[1].kind, r.notes.list[1].class.as_ref()), (2, Kind::Pin, None));
        r.frame(vec![Event::Text("pole 12".into())]);
        assert_eq!(r.notes.list[1].text, "pole 12");
        r.key(Key::Escape);
        assert_eq!((r.notes.list.len(), r.notes.edit.is_none(), r.notes.label), (2, true, true));
        r.key_mod(Key::Z, Modifiers::COMMAND); // drawn + typed = one undo step
        assert_eq!(r.notes.list.len(), 1);

        // draw, Esc: the box stays, unselected, Annotate stays on; ⌘Z removes it
        r.drag(pos2(500.0, 300.0), pos2(600.0, 400.0));
        assert_eq!(r.notes.list.len(), 2);
        r.key(Key::Escape);
        assert_eq!((r.notes.list.len(), r.notes.edit.is_none(), r.notes.sel, r.notes.label), (2, true, None, true));
        r.key_mod(Key::Z, Modifiers::COMMAND);
        assert_eq!(r.notes.list.len(), 1);

        // draw (class 2), class key 1 while it is selected, Enter: the class is remembered; ⌘Z undoes the class, then the box
        r.drag(pos2(500.0, 300.0), pos2(600.0, 400.0));
        assert_eq!(r.notes.list[1].class.as_ref(), Some(&c2));
        r.key(Key::Num1);
        r.key(Key::Enter);
        assert_eq!(r.notes.list[1].class.as_ref(), Some(&c1));
        assert_eq!(r.notes.cur_class(), Some(c1.clone()));
        r.key_mod(Key::Z, Modifiers::COMMAND);
        assert_eq!(r.notes.list[1].class.as_ref(), Some(&c2));
        r.key_mod(Key::Z, Modifiers::COMMAND);
        assert_eq!(r.notes.list.len(), 1);
        r.key_mod(Key::Z, Modifiers::COMMAND | Modifiers::SHIFT);
        r.key_mod(Key::Z, Modifiers::COMMAND | Modifiers::SHIFT);
        assert_eq!((r.notes.list.len(), r.notes.list[1].class.as_ref()), (2, Some(&c1)));

        // select the first box; drag its right edge, then its body
        let id = r.notes.list[0].id;
        r.notes.sel = Some(id);
        r.frame(vec![]);
        r.drag(pos2(300.0, 180.0), pos2(340.0, 180.0));
        assert_eq!(r.notes.list[0].pos, [0.125, 0.2, 0.425, 0.4]);
        r.drag(pos2(200.0, 180.0), pos2(200.0, 210.0));
        let p = r.notes.list[0].pos;
        assert!((p[1] - 0.25).abs() < 1e-5 && (p[3] - 0.45).abs() < 1e-5 && p[0] == 0.125, "{p:?}");
        r.key_mod(Key::Z, Modifiers::COMMAND); // undo the move
        assert_eq!(r.notes.list[0].pos, [0.125, 0.2, 0.425, 0.4]);
        // class key on the selected box; Delete removes it
        r.key(Key::Num2);
        assert_eq!(r.notes.list[0].class.as_ref(), Some(&c2));
        r.key(Key::Delete);
        assert_eq!(r.notes.list.len(), 1);

        // Space: held = the canvas pans (no box), tapped = fit / 100 %
        let k = r.notes.list.len();
        let space = |pressed| Event::Key { key: Key::Space, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE };
        r.frame(vec![space(true)]);
        assert!(!r.notes.owns_pointer());
        r.drag(pos2(100.0, 400.0), pos2(200.0, 500.0));
        assert_eq!(r.notes.list.len(), k);
        r.frame(vec![space(false)]);
        assert!(!r.tap && r.notes.owns_pointer()); // it panned: not a tap
        r.frame(vec![space(true)]);
        r.frame(vec![space(false)]);
        assert!(r.tap);

        // "Note" chosen explicitly: the next box is a plain note in the note colour, popover open for its text
        r.notes.choose(None);
        r.drag(pos2(100.0, 400.0), pos2(200.0, 500.0));
        let n = r.notes.list.last().unwrap();
        assert_eq!((n.kind, n.class.as_ref(), n.color, n.is_label()), (Kind::Rect, None, r.notes.color, false));
        assert!(r.notes.edit.as_ref().is_some_and(|e| e.id == n.id && !e.focus));
        r.key(Key::Enter);
        assert!(r.notes.edit.is_none());

        // Esc never leaves Annotate (N / ✕ do); outside it a drag draws nothing (the canvas pans)
        r.key(Key::Escape);
        assert!(r.notes.label);
        r.notes.label = false;
        r.frame(vec![]);
        assert!(!r.notes.owns_pointer());
        let k = r.notes.list.len();
        r.drag(pos2(500.0, 100.0), pos2(600.0, 200.0));
        assert_eq!(r.notes.list.len(), k);
        r.notes.list.clear();
        r.notes.save();
    }

    #[test]
    fn place_type_move_delete() {
        let mut r = rig("/nonexistent/notes-ui-test.IIQ");
        r.notes.set = None;
        r.notes.list.clear();
        r.notes.label = true; // Annotate (N is app.rs's)
        r.drag(pos2(400.0, 300.0), pos2(400.0, 300.0)); // click -> pin
        assert_eq!(r.notes.list.len(), 1);
        assert_eq!((r.notes.list[0].kind, r.notes.list[0].pos), (notes::Kind::Pin, [0.5, 0.5, 0.5, 0.5]));
        r.frame(vec![Event::Text("crack".into())]); // popover has focus
        assert_eq!(r.notes.list[0].text, "crack");
        r.drag(pos2(100.0, 120.0), pos2(300.0, 240.0)); // drag -> rect
        assert_eq!(r.notes.list.len(), 2);
        // no project: a box is a plain note
        assert_eq!((r.notes.list[1].kind, r.notes.list[1].pos, r.notes.list[1].class.as_ref()), (notes::Kind::Rect, [0.125, 0.2, 0.375, 0.4], None));
        r.key(Key::Enter); // close the box's popover (it covers the pin)
        r.drag(pos2(400.0, 285.0), pos2(500.0, 285.0)); // grab the pin head and move it
        assert_eq!(r.notes.list[0].pos, [0.625, 0.5, 0.625, 0.5]);
        assert_eq!(r.notes.sel, Some(r.notes.list[0].id));
        r.key(Key::Backspace);
        assert_eq!(r.notes.list.len(), 1);
        r.notes.list.clear();
        r.notes.save(); // removes the test's notes file
    }

    #[test]
    fn invalidate_keeps_selection_and_undo() {
        // detection rewrote the open image: reload in place, keep what the user had open
        let img = "/nonexistent/notes-invalidate-test.IIQ";
        let mut r = rig(img);
        (r.notes.set, r.notes.label) = (None, true);
        r.notes.list.clear();
        r.drag(pos2(400.0, 300.0), pos2(400.0, 300.0)); // pin, popover open
        let (id, undo) = (r.notes.list[0].id, r.notes.undo.len());
        assert!(undo > 0 && r.notes.edit.is_some());
        let mut disk = notes::load(std::path::Path::new(img));
        disk.push(notes::Note { status: notes::Status::Suggested { model: "m".into(), score: 0.9 }, ..notes::Note::new(id + 1, notes::Kind::Rect, [0.1, 0.1, 0.2, 0.2], [0; 4]) });
        notes::save(std::path::Path::new(img), &disk).unwrap();
        r.notes.invalidate(std::path::Path::new(img));
        assert_eq!(r.notes.list.len(), 2);
        assert_eq!((r.notes.edit.as_ref().map(|e| e.id), r.notes.undo.len(), r.notes.saved.len()), (Some(id), undo, 2));
        r.notes.list.clear();
        r.notes.save(); // removes the test's notes file
    }

    #[test]
    fn classes_and_suggestions() {
        let mut r = rig("/nonexistent/notes-ui-classes.IIQ");
        r.notes.set = Some(notes::power_pole_template());
        r.notes.label = true;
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
        assert_eq!(r.notes.sel, Some(4)); // no suggestion left: stays on the accepted note...
        assert!(r.notes.jump.is_some_and(|(s, o)| s == 0.8 && o == egui::Vec2::ZERO)); // ...the view fits
        assert_eq!(r.notes.take_toast().as_deref(), Some("Reviewed · D = done"));
        r.notes.list.clear();
        r.notes.save();
    }

    #[test]
    fn slider_everywhere_and_done_counts() {
        let mut r = rig("/nonexistent/notes-ui-slider.IIQ");
        let mut set = notes::power_pole_template();
        set.name = "rig-slider".into();
        set.min_score = Some(0.7);
        r.notes.set = Some(set);
        r.frame(vec![]);
        let sugg = |id, score| Note { class: Some("bird-nest".into()), status: Status::Suggested { model: "m1".into(), score }, ..Note::new(id, Kind::Rect, [0.1, 0.1, 0.2, 0.2], [0; 4]) };
        r.notes.list = vec![sugg(1, 0.9), sugg(2, 0.6)];
        // outside Annotate the project's slider still hides the 60 % one
        r.frame(vec![]);
        assert!(!r.notes.label);
        assert_eq!(r.notes.hits.iter().map(|h| h.0).collect::<Vec<_>>(), vec![1]);
        r.notes.set.as_mut().unwrap().min_score = None; // = 50 %
        r.frame(vec![]);
        assert_eq!(r.notes.hits.len(), 2);
        r.notes.list.clear();
        r.notes.save();

        // class counts = labels in done images (as the Studio counts); the rest is "+N not done yet"
        let (a, b) = (std::path::PathBuf::from("/nonexistent/rig-count-a.IIQ"), std::path::PathBuf::from("/nonexistent/rig-count-b.IIQ"));
        let label = |id| Note { class: Some("bird-nest".into()), ..Note::new(id, Kind::Rect, [0.1, 0.1, 0.2, 0.2], [0; 4]) };
        // (seeded caches: loader.rs's test removes the shared temp HOME while tests run in parallel)
        r.notes.cache.extend([(a.clone(), vec![label(1), label(2)]), (b.clone(), vec![label(1)])]);
        r.notes.done = Some(("rig-slider".into(), [(a.clone(), true), (b.clone(), false)].into()));
        let [ready, open] = r.notes.counts("rig-slider", &[a, b]);
        assert_eq!((ready.get("bird-nest"), open.get("bird-nest")), (Some(&2), Some(&1)));
    }

    #[test]
    fn add_class_types_its_name_and_enter_adds_another() {
        let mut r = rig("/nonexistent/notes-ui-addclass.IIQ");
        let mut set = notes::LabelSet { name: "rig-addclass".into(), ..Default::default() };
        super::new_class(&mut set); // what Add class does
        (r.notes.set, r.notes.labels, r.notes.focus_class) = (Some(set), true, true);
        let ui = |n: &mut super::Notes, ui: &mut egui::Ui| n.labels_ui(ui, false);
        r.frame_ui(vec![], ui);
        r.frame_ui(vec![], ui);
        r.frame_ui(vec![Event::Text("Rust".into())], ui); // replaces the selected "New class"
        let enter = |pressed| Event::Key { key: Key::Enter, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE };
        r.frame_ui(vec![enter(true)], ui);
        r.frame_ui(vec![enter(false)], ui);
        r.frame_ui(vec![], ui);
        r.frame_ui(vec![Event::Text("Nest".into())], ui);
        let names: Vec<String> = r.notes.set.as_ref().unwrap().classes.iter().map(|c| c.name.clone()).collect();
        assert_eq!(names, ["Rust", "Nest"]);
        let _ = std::fs::remove_file(notes::project_path("rig-addclass"));
    }

    #[test]
    fn select_first_suggestion() {
        let img = "/nonexistent/notes-ui-first-b.IIQ";
        let mut r = rig("/nonexistent/notes-ui-first-a.IIQ");
        (r.notes.set, r.notes.label) = (Some(notes::power_pole_template()), true); // 50 %
        r.frame(vec![]);
        let sugg = |id, score| Note { class: Some("bird-nest".into()), status: Status::Suggested { model: "m1".into(), score }, ..Note::new(id, Kind::Rect, [0.1, 0.1, 0.2, 0.2], [0; 4]) };
        notes::save(std::path::Path::new(img), &[Note::new(1, Kind::Rect, [0.5, 0.5, 0.7, 0.7], [0; 4]), sugg(2, 0.3), sugg(3, 0.8), sugg(4, 0.9)]).unwrap();
        r.notes.select_first_suggestion();
        r.frame(vec![]); // this image has no suggestion: nothing selected, the request is used up
        assert_eq!((r.notes.sel, r.notes.first_sugg), (None, false));
        r.img = img; // app.rs asks again when it lands on the next image
        r.notes.select_first_suggestion();
        r.frame(vec![]);
        assert_eq!(r.notes.sel, Some(3)); // 2 is under the confidence
        assert!(r.notes.jump.is_some() && !r.notes.first_sugg);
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
