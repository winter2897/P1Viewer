//! Image notes UI: Note tool (N), overlay, popover editor, list panel,
//! thumbnail badges, label projects (classes on Rect notes) and review of
//! detector suggestions. Model/storage/export: `crates/notes`. The hooks in
//! app.rs are one-liners into `Notes`.
//!
//! `mod.rs`: state, sync / save / undo / invalidate, the public API; the UI parts are the
//! submodules (one `impl Notes` each).

mod canvas;
mod panel;
mod popover;
mod project;

use crate::adjust;
use crate::ui::{glass, hint, icon_button, keycap, pill, plural, section, semibold, slider, BLUE, DIM, GLASS, GREEN, RED, TEXT};
use egui::{pos2, vec2, Align2, Color32, FontId, Id, Key, Modifiers, Pos2, Rect, Sense, Shape, Stroke, Ui, Vec2};
use egui_phosphor::regular as ph;
use notes::{Kind, LabelSet, Note, Status};
use pipeline::gpu::View;
use pipeline::Adjustments;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const PANEL_W: f32 = adjust::WIDTH;
/// Same insets / secondary text as the Adjustments panel.
const PAD: f32 = 12.0;
const POPOVER_W: f32 = 264.0;
const PREFS: &str = "notes.prefs";
/// Screen points: press-drag shorter than this places a Pin instead of a Rect.
const DRAG_MIN: f32 = 6.0;
/// A box narrower than this on screen shows its tag only when hovered or selected.
const TAG_MIN_W: f32 = 60.0;
/// More classes than this: the panel lists those in use, the rest behind "+N more".
const FOLD_CLASSES: usize = 8;
const HIT: f32 = 7.0;
/// Letters the viewer already uses (app.rs keys, N = Annotate, D = done, H = hide, S = next suggestion): not class shortcuts.
const RESERVED: &str = "ADEFGHINRS";

/// Height of the action bar (hairline, two-line sentence row, model line, margin).
const BAR_H: f32 = 1.0 + 52.0 + 18.0 + 8.0;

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
        Some(crate::canvas::to_screen(self.rect, out, self.view, pos2(x * out.x, y * out.y)))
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

/// The header menu's small popups (see `dialog_ui`).
enum Dialog {
    /// The name typed so far.
    New(String),
    Rename(String),
    /// The project's labels and the images with them; also delete them.
    Delete { boxes: usize, images: usize, labels: bool },
}

/// Screen shapes of the drawn notes, for hit testing on the next frame.
enum Hit {
    Pin(Pos2),
    Poly(Vec<Pos2>),
}

pub struct Notes {
    /// Annotate mode (N): drag = box of the current class, click = pin note; right panel = project
    /// menu, classes, this image's annotations and suggestions, the action bar.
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
    toast: Option<String>,
    /// Active project's label set.
    set: Option<LabelSet>,
    /// Label-set editor open (in the panel).
    labels: bool,
    /// The open header dialog, the rect it hangs from, and "opened this frame".
    dialog: Option<(Dialog, Rect, bool)>,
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
    /// "+N more" opened: every class listed.
    all_classes: bool,
    /// Labels-list row under the pointer: its box is highlighted.
    hl: Option<u64>,
    /// Space held in Label mode: Some(panned since pressed).
    space: Option<bool>,
    /// Notes export running on its thread: its result toast.
    exporting: Option<std::sync::mpsc::Receiver<String>>,
    /// Focus the last class's name with its text selected (just added).
    focus_class: bool,
    /// `select_first_suggestion` asked: the next image loaded selects its first shown suggestion.
    first_sugg: bool,
}

impl Notes {
    pub fn new(ctx: &egui::Context) -> Self {
        // old builds stored (show, unused, colour)
        let old = |d: &mut egui::util::IdTypeMap| d.get_persisted::<(bool, bool, [u8; 4])>(Id::unique(PREFS)).map(|(s, _, c)| (s, c));
        let (show, color) = ctx.data_mut(|d| d.get_persisted::<(bool, [u8; 4])>(Id::unique(PREFS)).or_else(|| old(d))).unwrap_or((true, notes::PALETTE[7].1)); // white: red is the first class colour
        let set = notes::active_project().and_then(|n| notes::load_project(&n).ok());
        Notes { label: false, show, color, path: None, list: Vec::new(), sel: None, edit: None, press: None, frame: None, hits: Vec::new(), toast: None, set, labels: false, dialog: None, jump: None, panel_left: None, actions: Vec::new(), cur: None, note: false, undo: Vec::new(), redo: Vec::new(), saved: Vec::new(), all_classes: false, hl: None, space: None, exporting: None, focus_class: false, first_sugg: false }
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
        if self.path.as_deref() != Some(p) {
            return;
        }
        // a pin still waiting for its text isn't on disk (`write`): keep it while its popover is open
        let open = self.edit.as_ref().and_then(|e| self.list.iter().find(|n| n.id == e.id && blank(n)).cloned());
        self.list = notes::load(p);
        if let Some(n) = open.filter(|n| self.list.iter().all(|d| d.id != n.id)) {
            self.list.push(n);
        }
        self.saved = self.list.clone();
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
            self.list = notes::load(path);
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
    /// open: S asks for it when it moves on to the next image. Just opening an image keeps the
    /// whole image in view; the user picks what to zoom to (a box, a row, S).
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

    /// A pin nobody wrote anything on is never written; closing its popover drops it (`close_edit`).
    fn write(&mut self) {
        let Some(p) = self.path.clone() else { return };
        let keep: Vec<Note> = self.list.iter().filter(|n| !blank(n)).cloned().collect();
        if let Err(e) = notes::save(&p, &keep) {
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
    /// A pin left with no text is dropped: one made in this popover leaves no trace (no undo step).
    fn close_edit(&mut self) {
        let Some(e) = self.edit.take() else { return };
        self.sel = None;
        if self.list.iter().any(|n| n.id == e.id && blank(n)) {
            // a click that pinned a note, then nothing typed: as if it never happened
            self.list.retain(|n| n.id != e.id);
            self.saved.retain(|n| n.id != e.id);
            self.undo.truncate(e.hist);
            self.write(); // a pin whose text was cleared was on disk
            return;
        }
        self.undo.truncate(e.hist + 1);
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
        n.shown(self.min_score())
    }

    /// The project's one confidence threshold (panel slider; `LabelSet::show_min`).
    pub fn min_score(&self) -> f32 {
        self.set.as_ref().map_or(notes::DEFAULT_MIN_SCORE, notes::LabelSet::show_min)
    }

    /// The project's confidence threshold (both sliders: this panel's and the Find panel's).
    pub fn set_min_score(&mut self, v: f32) {
        if let Some(s) = &mut self.set {
            s.min_score = Some(v);
        }
        self.save_set();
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
}

/// A pin with no text and no class says nothing.
fn blank(n: &Note) -> bool {
    n.kind == Kind::Pin && n.class.is_none() && n.text.trim().is_empty()
}

fn c32([r, g, b, a]: [u8; 4]) -> Color32 {
    Color32::from_rgba_unmultiplied(r, g, b, a)
}

fn first_line(t: &str) -> Option<String> {
    Some(t.trim().lines().next()?.trim().to_string())
}

/// Score of a suggestion (None for reviewed notes).
fn score(n: &Note) -> Option<f32> {
    match n.status {
        Status::Suggested { score, .. } => Some(score),
        _ => None,
    }
}

/// Keep an open popup above the panel: both are Foreground layers, and the panel otherwise
/// ends up drawn (and hit) over its own menus once the pointer moves.
/// True = it is open.
fn on_top<R>(r: Option<egui::InnerResponse<R>>) -> bool {
    if let Some(r) = &r {
        r.response.ctx.move_to_top(r.response.layer_id);
    }
    r.is_some()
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

#[cfg(test)]
mod tests;
