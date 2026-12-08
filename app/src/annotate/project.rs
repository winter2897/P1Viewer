//! Projects: create / rename / delete (folders via `crate::ai::storage`) and the class editor.

use super::*;

impl Notes {
    /// The small popup a header item (or the bar's New project…) opens under `self.dialog`'s rect:
    /// a name and Create / Rename (Enter = the button), or the delete question with its "also
    /// delete labels" switch. Closes on a click outside; Rename / Delete close while `busy`.
    pub(super) fn dialog_ui(&mut self, ui: &Ui, busy: bool) {
        enum Do {
            Create(String),
            Rename(String, String),
            Delete(String, bool),
            Cancel,
        }
        let name = self.project().map(str::to_owned);
        let Some((d, at, fresh)) = &mut self.dialog else { return };
        if !matches!(d, Dialog::New(_)) && (busy || name.is_none()) {
            self.dialog = None;
            return;
        }
        let first = std::mem::take(fresh);
        let mut act = None;
        let shown = on_top(egui::Popup::new(Id::unique("notes_dialog"), ui.ctx().clone(), *at, ui.layer_id())
            .open_memory(first.then_some(egui::SetOpenCommand::Bool(true)))
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                ui.set_width(230.0);
                let name = name.unwrap_or_default();
                let (r, title, buf) = match d {
                    Dialog::Delete { boxes, images, labels } => {
                        ui.label(egui::RichText::new(format!("Move {name} to the Trash?")).font(semibold(12.5)));
                        ui.add_space(4.0);
                        ui.label(egui::RichText::new("With its models and training sets.").size(11.5).color(DIM));
                        if *boxes > 0 {
                            ui.add_space(6.0);
                            ui.scope(|ui| switch(ui, labels, &format!("Also delete its {} in {}", plural(*boxes, "label"), plural(*images, "image"))))
                                .response
                                .on_hover_text("Their notes files are copied to a \"Labels of …\" folder in the Trash (put back by hand). Pins and note boxes stay.");
                        }
                        ui.add_space(10.0);
                        let (r, _) = ui.allocate_exact_size(vec2(230.0, 26.0), Sense::hover());
                        if pill(ui, Rect::from_min_max(pos2(r.right() - 70.0, r.top()), r.max), "Delete", RED, true, 12.0).clicked() {
                            act = Some(Do::Delete(name, *boxes > 0 && *labels));
                        } else if pill(ui, Rect::from_min_max(pos2(r.right() - 146.0, r.top()), pos2(r.right() - 76.0, r.bottom())), "Cancel", Color32::from_white_alpha(28), true, 12.0).clicked() {
                            act = Some(Do::Cancel);
                        }
                        return;
                    }
                    Dialog::New(buf) => ("Create", "New project", buf),
                    Dialog::Rename(buf) => ("Rename", "Rename project", buf),
                };
                ui.label(egui::RichText::new(title).font(semibold(12.5)));
                ui.add_space(6.0);
                let te = ui.add(egui::TextEdit::singleline(buf).hint_text("e.g. Site survey – Customer A").margin(vec2(8.0, 5.0)).desired_width(230.0));
                if first {
                    let mut st = egui::text_edit::TextEditState::load(ui.ctx(), te.id).unwrap_or_default();
                    st.cursor.set_char_range(Some(egui::text::CCursorRange::select_all_str(buf)));
                    st.store(ui.ctx(), te.id);
                    te.request_focus();
                }
                let new = buf.trim().to_string();
                let ok = !new.is_empty() && (r == "Create" || new != name);
                ui.add_space(8.0);
                let (row, _) = ui.allocate_exact_size(vec2(230.0, 26.0), Sense::hover());
                if pill(ui, Rect::from_min_max(pos2(row.right() - 76.0, row.top()), row.max), r, BLUE, ok, 12.0).clicked() || ok && te.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                    act = Some(if r == "Create" { Do::Create(new) } else { Do::Rename(name, new) });
                }
            }));
        if !shown || act.is_some() {
            self.dialog = None;
        }
        match act {
            Some(Do::Create(n)) => self.create_project(&n),
            Some(Do::Rename(old, new)) => self.rename_project(&old, &new),
            Some(Do::Delete(n, labels)) => self.delete_project(&n, labels),
            Some(Do::Cancel) | None => {}
        }
    }

    /// Make `name` the active project (the header menu, or a dataset import in AI Studio).
    pub fn open_project(&mut self, name: &str) {
        match notes::load_project(name).and_then(|s| notes::set_active_project(name).map(|_| s)) {
            Ok(s) => self.set = Some(s),
            Err(e) => self.toast = Some(format!("Could not open project {name}: {e}")),
        }
    }

    /// Create and activate an empty project, class editor open.
    fn create_project(&mut self, name: &str) {
        if taken(name, None) {
            self.toast = Some(format!("A project named {name} already exists"));
            return;
        }
        let set = LabelSet { name: name.to_string(), ..Default::default() };
        match notes::save_project(&set).and_then(|_| notes::set_active_project(name)) {
            Ok(()) => (self.set, self.labels) = (Some(set), true), // straight to adding classes
            Err(e) => self.toast = Some(format!("Could not create project: {e}")),
        }
    }

    /// Rename the active project, and the model / dataset folders named after it. Folders move
    /// first (and back if the project file can't follow); on any error the panel reloads the
    /// project from disk, so a later class edit can't recreate the old name.
    fn rename_project(&mut self, old: &str, new: &str) {
        if taken(new, Some(old)) {
            self.toast = Some(format!("A project named {new} already exists"));
            return;
        }
        match crate::ai::storage::rename(old, new).and_then(|_| notes::load_project(new)) {
            Ok(s) => {
                self.set = Some(s);
                self.toast = Some(format!("Renamed to {new}"));
            }
            Err(e) => {
                // the name the project file has now wins (storage moved the folders after it)
                let now = if notes::list_projects().iter().any(|n| n == new) { new } else { old };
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
        use crate::ai::storage::DeleteError;
        let res = crate::ai::storage::delete(name, labels);
        if labels && !matches!(res, Err(DeleteError::Labels(_) | DeleteError::DoneMarks(_))) {
            self.path = None; // reload the open image
        }
        match res {
            Ok(()) => {
                (self.set, self.labels) = (None, false);
                self.toast = Some(format!("Project {name} moved to the Trash"));
            }
            Err(DeleteError::Labels(e)) => self.toast = Some(format!("Could not delete the labels: {e}")),
            Err(DeleteError::DoneMarks(e)) => self.toast = Some(format!("Could not delete the done marks: {e}")),
            Err(DeleteError::Project(e)) => self.toast = Some(format!("Could not delete the project: {e}")),
        }
    }

    /// Class editor (header menu's Edit classes): colour, name, 1-key shortcut, delete; add class
    /// (its name focused and selected; Enter only commits the name, it never adds a class).
    pub(super) fn labels_ui(&mut self, ui: &mut Ui) {
        let Some(set) = &mut self.set else { return };
        let bar = section(ui, "Classes");
        if pill(ui, Rect::from_center_size(pos2(bar.right() - PAD - 28.0, bar.center().y), vec2(56.0, 22.0)), "Close", BLUE, true, 12.0).clicked() {
            self.labels = false;
        }
        let (mut changed, mut del, mut key) = (false, None, None);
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
            on_top(egui::Popup::menu(&resp).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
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
            }));
            // name
            let name = Rect::from_min_max(pos2(sw.right() + 8.0, r.top() + 4.0), pos2(r.right() - PAD - 58.0, r.bottom() - 4.0));
            ui.painter().rect_filled(name, 6.0, Color32::from_black_alpha(60));
            let te = ui.put(name, egui::TextEdit::singleline(&mut c.name).frame(egui::Frame::NONE).margin(egui::Margin::symmetric(8, 4)).align(Align2::LEFT_CENTER).font(FontId::proportional(12.0)));
            changed |= te.changed();
            if te.lost_focus() && c.name.trim().is_empty() {
                // a blank name reads as a bug everywhere it is shown ("Label 50 more  to train")
                c.name = "Unnamed class".into();
                changed = true;
            }
            if i == last && std::mem::take(&mut self.focus_class) {
                // just added: typing replaces "New class"
                let mut st = egui::text_edit::TextEditState::load(ui.ctx(), te.id).unwrap_or_default();
                st.cursor.set_char_range(Some(egui::text::CCursorRange::select_all_str(&c.name)));
                st.store(ui.ctx(), te.id);
                te.request_focus();
            }
            // shortcut keycap
            let kr = Rect::from_min_size(pos2(name.right() + 6.0, name.top()), vec2(24.0, name.height()));
            ui.painter().rect(kr, 6.0, Color32::from_black_alpha(60), Stroke::new(1.0, Color32::from_white_alpha(25)), egui::StrokeKind::Inside);
            let mut k = c.key.map(String::from).unwrap_or_default();
            if ui.put(kr, egui::TextEdit::singleline(&mut k).frame(egui::Frame::NONE).char_limit(1).margin(egui::Margin::symmetric(0, 4)).align(Align2::CENTER_CENTER).font(semibold(12.0))).on_hover_text(&tip).changed() {
                key = Some((i, k.chars().next().map(|c| c.to_ascii_uppercase())));
            }
            if icon_button(ui, Rect::from_center_size(pos2(r.right() - PAD - 10.0, r.center().y), vec2(24.0, 24.0)), ph::TRASH, "Delete class (its boxes stay on the images, but are no longer trained on)").clicked() {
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
            new_class(set);
            (changed, self.focus_class) = (true, true);
        }
        if changed {
            self.save_set();
        }
    }
}

/// Append "New class" with the next palette colour and the first free digit key.
pub(super) fn new_class(set: &mut LabelSet) {
    let key = "1234567890".chars().find(|k| set.classes.iter().all(|c| c.key != Some(*k)));
    set.classes.push(notes::Class { id: set.new_id("New class"), name: "New class".into(), color: notes::PALETTE[set.classes.len() % notes::PALETTE.len()].1, key });
}

/// A project other than `except` already has this name: same file ignoring case and the
/// characters file names can't hold (`notes::project_name_taken`).
fn taken(name: &str, except: Option<&str>) -> bool {
    notes::project_name_taken(name.trim(), except)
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
