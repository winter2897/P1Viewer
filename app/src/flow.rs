//! Folder flow in Annotate: per-image status (scanned off the UI thread), the filter bar,
//! thumbnail badges, D / S and the "mark done?" modal.

use super::App;
use crate::ui::{glass, semibold, BLUE, DIM, GLASS, GREEN};
use egui::{pos2, vec2, Color32, FontId, Id, Key, Modifiers, Rect, Sense, Ui};
use egui_phosphor::regular as ph;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Label mode status of one image in the active project (PLAN §10.2).
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub(super) struct St {
    done: bool,
    labels: usize,
    /// Pending suggestions the project's slider shows (`notes::pending` at its `min_score`).
    suggested: usize,
    /// Annotations by kind (badges outside a project): not rejected, not pending.
    boxes: usize,
    pins: usize,
}

pub(super) fn label_state(p: &Path, project: Option<&str>, min: f32) -> St {
    let s = ::notes::image_state(p, project, min);
    St { done: s.done, labels: s.labels.values().sum(), suggested: s.pending, boxes: s.boxes, pins: s.pins }
}

#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub(super) enum Filter {
    #[default]
    All,
    ToDo,
    Done,
    Suggest,
}

impl Filter {
    const ALL: [Filter; 4] = [Filter::All, Filter::ToDo, Filter::Done, Filter::Suggest];

    fn keep(self, s: St) -> bool {
        match self {
            Filter::All => true,
            Filter::ToDo => !s.done,
            Filter::Done => s.done,
            Filter::Suggest => s.suggested > 0,
        }
    }

    fn label(self) -> String {
        match self {
            Filter::All => "All".into(),
            Filter::ToDo => "To do".into(),
            Filter::Done => format!("{} Done", ph::CHECK_CIRCLE),
            Filter::Suggest => format!("{} Suggestions", ph::SPARKLE),
        }
    }
}

/// `d` steps from `cur` through the sorted indices `vis`, clamped at the ends. `cur` need not be in `vis`.
pub(super) fn step_in(vis: &[usize], cur: usize, d: isize) -> Option<usize> {
    let last = vis.len().checked_sub(1)? as isize;
    let k = vis.partition_point(|&i| i < cur) as isize;
    let k = if vis.get(k as usize) == Some(&cur) || d < 0 { k + d } else { k + d - 1 };
    Some(vis[k.clamp(0, last) as usize])
}

/// First index of `vis` after `cur` (wrapping) that `todo` accepts.
/// After D, is the project's changed sentence news? Not while a progress line ticks, and not when
/// only Find's "not done here" count went down (the D toast already says x / y here).
fn worth_saying(old: &crate::ai::Status, new: &crate::ai::Status) -> bool {
    use crate::ai::Action;
    new.progress.is_none() && !(old.action == Action::Find && new.action == Action::Find)
}

fn next_todo(vis: &[usize], cur: usize, todo: impl Fn(usize) -> bool) -> Option<usize> {
    let k = vis.partition_point(|&i| i <= cur);
    vis[k..].iter().chain(&vis[..k]).copied().find(|&i| i != cur && todo(i))
}

type Scan = (u64, Vec<(PathBuf, St)>);

/// Label mode browsing: per-image status (scanned off the UI thread), filter.
pub(super) struct Flow {
    pub(super) st: HashMap<PathBuf, St>,
    pub(super) filter: Filter,
    /// (folder, project, file count) the statuses belong to.
    pub(super) key: Option<(Option<PathBuf>, Option<String>, usize)>,
    /// Confidence threshold `St::suggested` was counted at (a change rescans, keeping the old counts meanwhile).
    pub(super) min: f32,
    /// Scan generation: results of an older folder / project are dropped.
    pub(super) gen: u64,
    pub(super) tx: std::sync::mpsc::Sender<Scan>,
    pub(super) rx: std::sync::mpsc::Receiver<Scan>,
    /// Go to the first "To do" image once the statuses are in (AI Studio's "Start labelling").
    pub(super) jump: bool,
}

pub(super) const FILTER_H: f32 = 30.0;
const CYAN: Color32 = Color32::from_rgb(100, 210, 255);

impl App {
    // --- label mode: status, filter -------------------------------------------

    fn state(&self, i: usize) -> St {
        self.files.get(i).and_then(|p| self.flow.st.get(p)).copied().unwrap_or_default()
    }

    /// Annotate mode with a project: filter bar, done marks and status badges (done marks are per project).
    pub(super) fn filtering(&self) -> bool {
        self.notes.label && self.notes.project().is_some()
    }

    /// Indices the filmstrip, grid and arrow keys go through (the Annotate filter, else all).
    pub(super) fn visible(&self) -> Vec<usize> {
        let f = if self.filtering() { self.flow.filter } else { Filter::All };
        (0..self.files.len()).filter(|&i| f.keep(self.state(i))).collect()
    }

    pub(super) fn set_label(&mut self, on: bool) {
        self.notes.label = on;
        if on {
            self.filmstrip = true; // the filter bar sits on it
        }
    }

    pub(super) fn scan(&self, ctx: &egui::Context, files: Vec<PathBuf>) {
        let (tx, gen, project, min, ctx) = (self.flow.tx.clone(), self.flow.gen, self.notes.project().map(str::to_owned), self.notes.min_score(), ctx.clone());
        std::thread::spawn(move || {
            let v = files.into_iter().map(|p| {
                let s = label_state(&p, project.as_deref(), min);
                (p, s)
            }).collect();
            let _ = tx.send((gen, v));
            ctx.request_repaint();
        });
    }

    /// Take scan results; rescan when the folder / project changes (both modes: badges need the counts).
    pub(super) fn flow_sync(&mut self, ctx: &egui::Context) {
        while let Ok((gen, v)) = self.flow.rx.try_recv() {
            if gen == self.flow.gen {
                self.flow.st.extend(v);
            }
        }
        let key = (self.dir.clone(), self.notes.project().map(str::to_owned), self.files.len());
        if self.flow.key.as_ref() != Some(&key) {
            self.flow.key = Some(key);
            self.flow.gen += 1;
            self.flow.st.clear();
            self.flow.min = self.notes.min_score();
            self.scan(ctx, self.files.clone());
        } else if self.flow.min != self.notes.min_score() {
            // ponytail: rescans the folder per slider step (two small reads per image); cache the scores if a big folder lags
            self.flow.gen += 1;
            self.flow.min = self.notes.min_score();
            self.scan(ctx, self.files.clone());
        }
        if self.flow.jump && self.scanned() {
            self.flow.jump = false;
            if let Some(i) = (0..self.files.len()).find(|&i| !self.state(i).done) {
                self.grid = false;
                self.go(i);
            }
        }
    }

    fn scanned(&self) -> bool {
        !self.files.is_empty() && self.files.iter().all(|f| self.flow.st.contains_key(f))
    }

    /// D: mark / unmark the current image done in the active project; marking moves on to the next
    /// image still to do (within the filter). Pending suggestions: those under the slider are
    /// rejected; shown ones are rejected only after a yes (`reject_shown`), else the question is asked.
    fn toggle_done(&mut self, ctx: &egui::Context, reject_shown: bool) {
        let Some(p) = self.current().cloned() else { return };
        let Some(project) = self.notes.project().map(str::to_owned) else {
            self.toast("Choose a project first (Annotate, N).");
            return;
        };
        let done = !::notes::is_done(&p, &project);
        if done {
            let mut list = ::notes::load(&p);
            let min = if reject_shown { f32::INFINITY } else { self.notes.min_score() };
            let n = ::notes::pending(&list, min).0;
            if n > 0 {
                self.confirm_done = Some((p, n));
                return;
            }
            if ::notes::reject_below(&mut list, min) {
                if let Err(e) = ::notes::save(&p, &list) {
                    self.toast(format!("Could not save the suggestions: {e}"));
                    return;
                }
                self.notes.invalidate(&p);
            }
        }
        let saved = ::notes::set_done(&p, &project, done).and_then(|_| match p.parent().filter(|_| done) {
            Some(d) => ::notes::add_folder(&project, d),
            None => Ok(()),
        });
        if let Err(e) = saved {
            self.toast(format!("Could not save the done mark: {e}"));
            return;
        }
        let s = label_state(&p, Some(&project), self.notes.min_score());
        self.flow.st.insert(p, s);
        if !done {
            self.after_done = None;
            self.toast("Marked not done");
            return;
        }
        let n = (0..self.files.len()).filter(|&i| self.state(i).done).count();
        self.toast(format!("Done · {n} / {} here", self.files.len()));
        // ponytail: the Studio rescans within ~1 s of the done mark; 4 s covers a slow scan of a big project
        self.after_done = Some((self.ai.status(ctx, None), ctx.input(|i| i.time) + 4.0));
        if let Some(i) = next_todo(&self.visible(), self.idx, |i| !self.state(i).done) {
            self.go(i);
        }
    }

    /// D's follow-up toast: once the project's sentence changes in a way worth saying (a new
    /// action: "Ready to train …", "Every image here is done. …"; or new numbers while labelling:
    /// "Mark 2 more images done to train."), say it; give up when the wait runs out.
    pub(super) fn say_after_done(&mut self, ctx: &egui::Context) {
        let Some((old, until)) = self.after_done.take() else { return };
        let new = self.ai.status(ctx, None);
        if new.sentence == old.sentence {
            if ctx.input(|i| i.time) < until {
                self.after_done = Some((old, until));
                ctx.request_repaint_after(std::time::Duration::from_millis(250));
            }
            return;
        }
        if worth_saying(&old, &new) {
            self.toast(format!("Done · {}", new.sentence));
        }
    }

    /// The "reject them and mark done?" answer (still on that image).
    fn answer_done(&mut self, ctx: &egui::Context, yes: bool) {
        if let Some((p, _)) = self.confirm_done.take() {
            if yes && self.current() == Some(&p) {
                self.toggle_done(ctx, true);
            }
        }
    }

    /// While the "mark done?" modal is up it owns the keyboard: true = `keys` stops here.
    pub(super) fn done_modal_keys(&mut self, ctx: &egui::Context) -> bool {
        if self.confirm_done.is_some() {
            // the modal owns the keyboard (the box editor below would take ↩ / Esc / ⌫)
            let (yes, no) = ctx.input_mut(|i| {
                let r = (i.key_pressed(Key::Enter), i.key_pressed(Key::Escape));
                i.events.retain(|e| !matches!(e, egui::Event::Key { .. } | egui::Event::Text(_)));
                r
            });
            if yes || no {
                self.answer_done(ctx, yes);
            }
            return true;
        }
        false
    }

    /// D (mark done) and S (next image with suggestions), from `keys`.
    pub(super) fn done_keys(&mut self, ctx: &egui::Context) {
        let k = |m: Modifiers, key: Key| ctx.input_mut(|i| i.consume_key(m, key));
        // D outside Annotate (with a project) turns it on
        if (self.notes.label || self.notes.project().is_some()) && k(Modifiers::NONE, Key::D) {
            self.set_label(true);
            self.toggle_done(ctx, false);
        }
        // S after this image's last shown suggestion: next image with suggestions (else notes.rs's in-image S)
        let s = self.notes.label && !self.grid && ctx.input(|i| i.modifiers.is_none() && i.key_pressed(Key::S));
        if s && self.current().is_some_and(|p| ::notes::pending(&::notes::load(p), self.notes.min_score()).0 == 0) {
            k(Modifiers::NONE, Key::S);
            match next_todo(&self.visible(), self.idx, |i| self.state(i).suggested > 0) {
                Some(i) => self.go(i),
                None => self.toast("No more suggestions here."),
            }
        }
    }

    /// Thumbnail badge: Annotate with a project = status + label count, else the notes count by kind.
    pub(super) fn badge(&mut self, ui: &Ui, r: Rect, i: usize) {
        let s = self.state(i);
        let mut job = egui::text::LayoutJob::default();
        let f = FontId::proportional(10.5);
        let mut add = |t: &str, col: Color32| {
            let gap = if job.text.is_empty() { 0.0 } else { 3.0 };
            job.append(t, gap, egui::TextFormat::simple(f.clone(), col));
        };
        if self.filtering() {
            if s.done && s.labels > 0 {
                add(ph::CHECK_CIRCLE, GREEN);
            } else if s.done {
                add(ph::PROHIBIT, Color32::from_gray(170));
            } else if s.suggested > 0 {
                add(ph::SPARKLE, CYAN);
            }
            if s.labels > 0 {
                add(&s.labels.to_string(), Color32::WHITE);
            }
        } else {
            for (n, icon) in [(s.boxes, ph::BOUNDING_BOX), (s.pins, ph::MAP_PIN)] {
                if n > 0 {
                    add(icon, Color32::WHITE);
                    add(&n.to_string(), Color32::WHITE);
                }
            }
            if s.suggested > 0 {
                add(ph::SPARKLE, CYAN);
            }
        }
        if job.text.is_empty() {
            return;
        }
        let g = ui.painter().layout_job(job);
        let b = Rect::from_min_size(pos2(r.right() - g.size().x - 14.0, r.top() + 4.0), g.size() + vec2(10.0, 4.0));
        ui.painter().rect_filled(b, b.height() / 2.0, GLASS);
        ui.painter().galley(b.min + vec2(5.0, 2.0), g, Color32::WHITE);
    }

    /// All · To do · Done · Suggestions (with counts) + the folder's done progress (its only copy), Label mode only.
    pub(super) fn filter_bar(&mut self, ui: &mut Ui, band: Rect) {
        ui.painter().rect_filled(band, 0.0, Color32::from_gray(14));
        let mut counts = [0usize; 4];
        for i in 0..self.files.len() {
            let s = self.state(i);
            for (c, f) in counts.iter_mut().zip(Filter::ALL) {
                *c += f.keep(s) as usize;
            }
        }
        let scanned = self.scanned();
        let mut pick = None;
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(band.shrink2(vec2(10.0, 0.0))).layout(egui::Layout::left_to_right(egui::Align::Center)));
        let ui = &mut child;
        ui.spacing_mut().item_spacing.x = 4.0;
        for (f, n) in Filter::ALL.into_iter().zip(counts) {
            let t = if scanned { format!("{}  {n}", f.label()) } else { f.label() };
            if ui.add(egui::Button::selectable(self.flow.filter == f, egui::RichText::new(t).size(11.5)).corner_radius(6)).clicked() {
                pick = Some(f);
            }
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if !scanned {
                ui.label(egui::RichText::new(format!("{}  Counting…", ph::SPINNER_GAP)).size(11.5).color(DIM));
                return;
            }
            let (n, done) = (self.files.len(), counts[2]);
            let (r, _) = ui.allocate_exact_size(vec2(120.0, 6.0), Sense::hover());
            ui.painter().rect_filled(r, 3.0, Color32::from_white_alpha(36));
            ui.painter().rect_filled(Rect::from_min_size(r.min, vec2(r.width() * done as f32 / n.max(1) as f32, r.height())), 3.0, GREEN);
            ui.add_space(6.0);
            let c = if done == n { GREEN } else { Color32::WHITE };
            ui.label(egui::RichText::new(format!("{done} / {n} done")).font(semibold(12.5)).color(c));
        });
        // An empty filter would show nothing: stay, and say why instead.
        if let Some(f) = pick.filter(|&f| scanned && counts[f as usize] == 0 && f != Filter::All) {
            pick = None;
            self.toast(match f {
                Filter::Suggest if self.ai.model().is_none() => "No suggestions: no model yet. Train one in AI Studio (A).",
                Filter::Suggest => "No suggestions yet: press Find defects in Annotate (N).",
                Filter::ToDo => "Every image here is done.",
                _ => "No image is done yet: press D when an image is finished.",
            });
        }
        if let Some(f) = pick {
            self.flow.filter = f;
            let vis = self.visible();
            if !vis.contains(&self.idx) {
                if let Some(i) = step_in(&vis, self.idx, 1) {
                    self.go(i); // lands via the `arrived` hook in the canvas
                }
            } else if f == Filter::Suggest {
                self.notes.select_first_suggestion(); // switched to Suggestions, staying on this image
            }
        }
    }

    /// D on an image with shown suggestions: "reject them and mark done?".
    pub(super) fn done_modal(&mut self, ctx: &egui::Context) {
        if let Some((_, n)) = self.confirm_done {
            let (mut yes, mut no) = (false, false);
            egui::Modal::new(Id::unique("done")).frame(glass(14).inner_margin(20)).show(ctx, |ui| {
                ui.set_width(320.0);
                let s = if n == 1 { "" } else { "s" };
                ui.label(egui::RichText::new(format!("{n} suggestion{s} not reviewed")).font(semibold(14.0)));
                ui.label(egui::RichText::new(format!("Reject {} and mark this image done?", if n == 1 { "it" } else { "them" })).size(12.0).color(Color32::from_gray(160)));
                ui.add_space(10.0);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    yes = ui.add(egui::Button::new(egui::RichText::new("Reject and mark done").color(Color32::WHITE)).fill(BLUE).corner_radius(6)).clicked();
                    no = ui.add(egui::Button::new("Cancel").corner_radius(6)).clicked();
                });
            });
            if yes || no {
                self.answer_done(ctx, yes);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn filter_navigation() {
        use super::{next_todo, step_in};
        let vis = [1, 3, 5, 7];
        assert_eq!(step_in(&vis, 3, 1), Some(5));
        assert_eq!(step_in(&vis, 3, -1), Some(1));
        assert_eq!(step_in(&vis, 4, 1), Some(5)); // current filtered out
        assert_eq!(step_in(&vis, 4, -1), Some(3));
        assert_eq!(step_in(&vis, 7, 5), Some(7)); // clamped
        assert_eq!(step_in(&vis, 0, -1), Some(1));
        assert_eq!(step_in(&[], 0, 1), None);
        let todo = |i: usize| i != 5;
        assert_eq!(next_todo(&vis, 3, todo), Some(7)); // skips done 5
        assert_eq!(next_todo(&vis, 7, todo), Some(1)); // wraps
        assert_eq!(next_todo(&vis, 4, todo), Some(7)); // from a filtered-out image
        assert_eq!(next_todo(&vis, 3, |i| i == 3), None); // only the current one left
    }

    #[test]
    fn done_leftovers() {
        use ::notes::{Kind, Note, Status};
        let sug = |id, score| Note { status: Status::Suggested { model: "m".into(), score }, ..Note::new(id, Kind::Rect, [0.0; 4], [0; 4]) };
        let mut list = vec![sug(1, 0.3), sug(2, 0.6), sug(3, 0.9), Note::new(4, Kind::Pin, [0.0; 4], [0; 4])];
        assert_eq!(::notes::pending(&list, 0.5).0, 2); // shown: ask once
        assert!(::notes::reject_below(&mut list, 0.5)); // hidden: rejected silently
        assert_eq!(list[0].status, Status::Rejected);
        assert!(matches!(list[1].status, Status::Suggested { .. }));
        assert!(!::notes::reject_below(&mut list, 0.5));
        assert!(::notes::reject_below(&mut list, f32::INFINITY)); // "yes": the rest too
        assert_eq!(::notes::pending(&list, 0.0).0, 0);
        assert_eq!(list[3].status, Status::Manual);
    }

    #[test]
    fn next_with_suggestions() {
        // S after the last suggestion: next image (in the filter) that has some, wrapping, never the current one
        let has = |i: usize| [false, true, false, true, false, false][i];
        let vis = [0, 1, 2, 3, 5];
        assert_eq!(super::next_todo(&vis, 1, has), Some(3));
        assert_eq!(super::next_todo(&vis, 3, has), Some(1));
        assert_eq!(super::next_todo(&vis, 4, has), Some(1)); // from an image outside the filter
        assert_eq!(super::next_todo(&[0, 1], 1, has), None);
    }

    #[test]
    fn done_toast_news() {
        use crate::ai::{Action, Status};
        let st = |s: &str, action| Status { sentence: s.into(), action, ..Default::default() };
        let find = st("Model ready: find defects in the 3 images not done here (≈ 1 min).", Action::Find);
        assert!(super::worth_saying(&st("Mark 5 more images done to train.", Action::None), &st("Ready to train Rust.", Action::Train)));
        assert!(super::worth_saying(&st("Mark 5 more images done to train.", Action::None), &st("Mark 4 more images done to train.", Action::None)));
        assert!(super::worth_saying(&find, &st("Every image here is done. Open the next flight.", Action::None)));
        assert!(!super::worth_saying(&find, &st("Model ready: find defects in the 2 images not done here (≈ 1 min).", Action::Find)));
        assert!(!super::worth_saying(&find, &Status { progress: Some(0.1), ..st("Training… round 1 of 50.", Action::Stop) }));
    }
}
