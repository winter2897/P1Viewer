//! AI Studio drawing: a glass sheet with a System Settings-style sidebar (project, sections,
//! scope) and one page per section built from cards, rows and stat tiles (`kit`).

use super::kit::{self, Kind, CYAN, DIM, FAINT, GREEN, ORANGE, RED, TEXT};
use super::*;
use crate::app::{glass, semibold, BLUE};
use egui::{pos2, vec2, Align2, Color32, FontId, Rect, Sense, Stroke, Ui, UiBuilder};
use egui_phosphor::regular as ph;

const SECTIONS: [(Tab, &str, &str, &str); 5] = [
    (Tab::Labels, ph::TAG, "Labels", "Labelled regions per class. Training needs 100 of each."),
    (Tab::Dataset, ph::DATABASE, "Dataset", "Cut full-resolution tiles and labels into a training set."),
    (Tab::Training, ph::CHART_LINE_UP, "Training", "Train an RF-DETR-M detector on this computer."),
    (Tab::Models, ph::CUBE, "Models", "Trained detectors for this project."),
    (Tab::Detect, ph::SCAN, "Detect & review", "Run the active model, then accept or reject its suggestions in the viewer."),
];

fn name_of(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

fn stem(p: &Path) -> String {
    p.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

impl Studio {
    /// Draws the studio when open. `dir`/`current`: the viewer's folder and image.
    /// Returns an image the viewer should jump to (the studio closes itself then).
    pub fn ui(&mut self, ctx: &egui::Context, dir: Option<&PathBuf>, current: Option<&PathBuf>) -> Option<PathBuf> {
        self.poll(ctx);
        if !self.open {
            return None;
        }
        let scope = self.scope(dir);
        self.ensure_scan(ctx, &scope);
        let screen = ctx.content_rect();
        // Clear the macOS traffic lights (content runs under the title bar there).
        let margin = if cfg!(target_os = "macos") { 34.0 } else { 16.0 };
        let (w, h) = ((screen.width() - 32.0).min(1060.0), (screen.height() - 2.0 * margin).min(720.0));
        let shadow = egui::Shadow { offset: [0, 10], blur: 36, spread: 0, color: Color32::from_black_alpha(120) };
        let mut go = None;
        let resp = egui::Modal::new(Id::unique("ai_studio")).frame(glass(14).shadow(shadow)).backdrop_color(Color32::from_black_alpha(120)).show(ctx, |ui| {
            let (full, _) = ui.allocate_exact_size(vec2(w, h), Sense::hover());
            let sw = if w < 820.0 { 178.0 } else { 204.0 };
            let side = Rect::from_min_size(full.min, vec2(sw, h));
            ui.painter().rect_filled(side, kit::left_corners(14), Color32::from_black_alpha(55));
            ui.painter().vline(side.right(), full.y_range(), Stroke::new(1.0, Color32::from_white_alpha(14)));
            let mut sui = ui.new_child(UiBuilder::new().max_rect(side.shrink2(vec2(12.0, 14.0))));
            self.sidebar(&mut sui, &scope);
            let main = Rect::from_min_max(pos2(side.right(), full.top()), full.max).shrink2(vec2(24.0, 18.0));
            let mut mui = ui.new_child(UiBuilder::new().max_rect(main));
            go = self.page(&mut mui, current);
        });
        self.delete_dialog(ctx);
        let key_a = !ctx.egui_wants_keyboard_input() && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::A));
        if (resp.should_close() && self.confirm_delete.is_none()) || key_a || go.is_some() {
            self.open = false;
        }
        ctx.data_mut(|d| d.insert_persisted(Id::unique(PREFS), self.p.clone()));
        go
    }

    // --- sidebar ------------------------------------------------------------------

    fn sidebar(&mut self, ui: &mut Ui, scope: &[PathBuf]) {
        ui.spacing_mut().item_spacing = vec2(0.0, 2.0);
        let width = ui.available_width();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            ui.label(egui::RichText::new(ph::BRAIN).size(19.0).color(BLUE));
            ui.label(egui::RichText::new("AI Studio").font(semibold(14.5)).color(Color32::WHITE));
        });
        ui.add_space(14.0);
        ui.label(egui::RichText::new("Project").size(10.5).color(DIM));
        ui.add_space(3.0);
        let cur = self.project.clone().unwrap_or_else(|| "No project".into());
        let resp = kit::dropdown(ui, width, &cur);
        let (mut pick, mut new) = (None, false);
        egui::Popup::menu(&resp).width(width).show(|ui| {
            for p in &self.projects {
                if ui.selectable_label(Some(p) == self.project.as_ref(), p).clicked() {
                    pick = Some(p.clone());
                }
            }
            if !self.projects.is_empty() {
                ui.separator();
            }
            if ui.button(format!("{}  New project…", ph::PLUS)).clicked() {
                new = true;
            }
        });
        if new {
            self.new_project = Some(String::new());
        }
        if let Some(name) = &mut self.new_project {
            ui.add_space(6.0);
            let r = ui.add(egui::TextEdit::singleline(name).hint_text("e.g. Power poles – Customer A").desired_width(width));
            if !r.has_focus() && name.is_empty() {
                r.request_focus();
            }
            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            ui.add_space(4.0);
            let (mut create, mut cancel) = (enter, ui.input(|i| i.key_pressed(egui::Key::Escape)));
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let empty = name.trim().is_empty();
                create |= kit::button(ui, "", "Create", Kind::Primary, empty.then_some("Type a name first"));
                cancel |= kit::button(ui, "", "Cancel", Kind::Secondary, None);
            });
            let name = name.trim().to_string();
            if create && !name.is_empty() {
                self.new_project = None;
                pick = None;
                self.create_project(ui.ctx(), &name);
            } else if cancel {
                self.new_project = None;
            }
        }
        if let Some(p) = pick {
            self.select_project(ui.ctx(), &p);
        }

        ui.add_space(16.0);
        for (t, icon, name, _) in SECTIONS {
            let busy = match t {
                Tab::Dataset => self.running(J::Export).is_some(),
                Tab::Training => self.running(J::Train).is_some() || self.running(J::Install).is_some(),
                Tab::Detect => self.running(J::Detect).is_some(),
                _ => false,
            };
            let sel = self.p.tab == t;
            let (r, resp) = ui.allocate_exact_size(vec2(width, 30.0), Sense::click());
            if sel {
                ui.painter().rect_filled(r, 7.0, BLUE);
            } else if resp.hovered() {
                ui.painter().rect_filled(r, 7.0, Color32::from_white_alpha(14));
            }
            let fg = if sel { Color32::WHITE } else { TEXT };
            ui.painter().text(pos2(r.left() + 16.0, r.center().y), Align2::CENTER_CENTER, icon, FontId::proportional(15.0), if sel { Color32::WHITE } else { BLUE });
            kit::text(ui.painter(), pos2(r.left() + 32.0, r.center().y), Align2::LEFT_CENTER, name, FontId::proportional(12.5), fg, r.width() - 52.0);
            if busy {
                ui.painter().circle_filled(pos2(r.right() - 12.0, r.center().y), 3.5, if sel { Color32::WHITE } else { BLUE });
            }
            if resp.on_hover_text(if busy { "Running…" } else { "" }).clicked() {
                self.p.tab = t;
            }
        }

        // Scope, pinned to the bottom.
        let bottom = ui.max_rect().bottom();
        let r = Rect::from_min_max(pos2(ui.max_rect().left(), bottom - 46.0), pos2(ui.max_rect().right(), bottom));
        let resp = ui.interact(r, ui.scope_id().with("ai_scope"), Sense::click());
        if resp.hovered() {
            ui.painter().rect_filled(r, 8.0, Color32::from_white_alpha(12));
        }
        let first = scope.first().map(|d| name_of(d)).unwrap_or_else(|| "No folder open".into());
        let more = if scope.len() > 1 { format!(" + {}", scope.len() - 1) } else { String::new() };
        let count = if self.running(J::Scan).is_some() { "Scanning…".to_string() } else { format!("{} images", self.files.len()) };
        let p = ui.painter();
        p.text(pos2(r.left() + 16.0, r.center().y), Align2::CENTER_CENTER, ph::FOLDER, FontId::proportional(15.0), DIM);
        kit::text(p, pos2(r.left() + 32.0, r.top() + 15.0), Align2::LEFT_CENTER, &format!("{first}{more}"), semibold(12.0), TEXT, r.width() - 52.0);
        kit::text(p, pos2(r.left() + 32.0, r.top() + 31.0), Align2::LEFT_CENTER, &count, FontId::proportional(10.5), DIM, r.width() - 52.0);
        p.text(pos2(r.right() - 10.0, r.center().y), Align2::CENTER_CENTER, ph::CARET_UP_DOWN, FontId::proportional(11.0), DIM);
        let resp = resp.on_hover_text(scope.iter().map(|d| d.display().to_string()).collect::<Vec<_>>().join("\n"));
        egui::Popup::menu(&resp).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).width(300.0).show(|ui| {
            ui.label(egui::RichText::new("Images used: the viewer's folder, plus").size(11.5).color(DIM));
            let mut rm = None;
            for (i, f) in self.p.folders.iter().enumerate() {
                ui.horizontal(|ui| {
                    if kit::icon(ui, ph::X, "Remove") {
                        rm = Some(i);
                    }
                    ui.label(egui::RichText::new(f.display().to_string()).size(11.5));
                });
            }
            if let Some(i) = rm {
                self.p.folders.remove(i);
            }
            if ui.button(format!("{}  Add folder…", ph::FOLDER_PLUS)).clicked() {
                if let Some(d) = rfd::FileDialog::new().pick_folder() {
                    if !self.p.folders.contains(&d) {
                        self.p.folders.push(d);
                    }
                }
            }
        });
    }

    // --- page ---------------------------------------------------------------------

    fn page(&mut self, ui: &mut Ui, current: Option<&PathBuf>) -> Option<PathBuf> {
        let (_, _, title, sub) = SECTIONS.iter().copied().find(|s| s.0 == self.p.tab).unwrap_or(SECTIONS[0]);
        let top = ui.max_rect();
        let (hr, _) = ui.allocate_exact_size(vec2(top.width(), 42.0), Sense::hover());
        ui.painter().text(pos2(hr.left(), hr.top() + 10.0), Align2::LEFT_CENTER, title, semibold(17.0), Color32::WHITE);
        kit::text(ui.painter(), pos2(hr.left(), hr.top() + 32.0), Align2::LEFT_CENTER, sub, FontId::proportional(11.5), DIM, hr.width() - 70.0);
        let close = Rect::from_center_size(pos2(hr.right() - 12.0, hr.top() + 10.0), vec2(26.0, 26.0));
        if crate::adjust::icon_button(ui, close, ph::X, "Close (A / Esc)").clicked() {
            self.open = false;
        }
        if crate::adjust::icon_button(ui, close.translate(vec2(-30.0, 0.0)), ph::ARROWS_CLOCKWISE, "Refresh").clicked() {
            self.refresh(ui.ctx());
        }
        if let Some(m) = self.msg.clone() {
            ui.add_space(8.0);
            egui::Frame::new().fill(ORANGE.gamma_multiply(0.16)).corner_radius(8).inner_margin(egui::Margin::symmetric(12, 8)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new(format!("{}  {m}", ph::WARNING)).size(12.0).color(ORANGE));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if kit::icon(ui, ph::X, "Dismiss") {
                            self.msg = None;
                        }
                    });
                });
            });
        }
        let mut go = None;
        egui::ScrollArea::vertical().id_salt(("ai_page", self.p.tab as u8)).auto_shrink([false, false]).show(ui, |ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
            match self.p.tab {
                Tab::Labels => go = self.labels(ui),
                Tab::Dataset => self.dataset(ui),
                Tab::Training => self.training(ui),
                Tab::Models => self.models_tab(ui),
                Tab::Detect => go = self.detect(ui, current),
            }
            ui.add_space(12.0);
        });
        go
    }

    fn no_project(&self, ui: &mut Ui, icon: &str) -> bool {
        if self.set.is_some() {
            return false;
        }
        kit::empty(ui, icon, "No project yet", "Create a project in the sidebar, then add its defect classes with the label tool in the viewer.");
        true
    }

    // --- Labels -------------------------------------------------------------------

    fn labels(&mut self, ui: &mut Ui) -> Option<PathBuf> {
        if self.no_project(ui, ph::TAG) {
            return None;
        }
        let set = self.set.clone().unwrap_or_default();
        if set.classes.is_empty() {
            kit::empty(ui, ph::TAG, "No classes yet", "Add defect classes with the label tool in the viewer, then draw one box per defect.");
            return None;
        }
        let ready = set.classes.iter().filter(|c| self.totals.get(&c.id).copied().unwrap_or(0) >= MIN_PER_CLASS).count();
        let total: usize = set.classes.iter().map(|c| self.totals.get(&c.id).copied().unwrap_or(0)).sum();
        let pending: usize = self.files.iter().map(|f| f.pending).sum();
        ui.add_space(10.0);
        kit::tiles(
            ui,
            &[
                ("Classes ready", format!("{ready} / {}", set.classes.len()), if ready == set.classes.len() { GREEN } else { Color32::WHITE }),
                ("Labelled regions", total.to_string(), Color32::WHITE),
                ("Images in scope", self.files.len().to_string(), Color32::WHITE),
                ("Waiting for review", pending.to_string(), if pending > 0 { ORANGE } else { Color32::WHITE }),
            ],
        );
        kit::section(ui, "Classes", |ui| {
            ui.label(egui::RichText::new(format!("{MIN_PER_CLASS} regions per class to train")).size(11.0).color(DIM));
        });
        let mut go = None;
        kit::group(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for (i, c) in set.classes.iter().enumerate() {
                if i > 0 {
                    kit::hairline(ui);
                }
                let n = self.totals.get(&c.id).copied().unwrap_or(0);
                let holders: Vec<&PathBuf> = self.files.iter().filter(|f| f.counts.contains_key(&c.id)).map(|f| &f.path).collect();
                let (r, resp) = kit::row(ui, 38.0, false);
                let p = ui.painter();
                kit::dot(p, pos2(r.left() + 10.0, r.center().y), c.color);
                let name_w = (r.width() * 0.28).clamp(90.0, 180.0);
                kit::text(p, pos2(r.left() + 24.0, r.center().y), Align2::LEFT_CENTER, &c.name, FontId::proportional(12.5), TEXT, name_w - 8.0);
                let right = r.right() - 26.0;
                let (status, col) = if n >= MIN_PER_CLASS { (format!("{}  Ready", ph::CHECK_CIRCLE), GREEN) } else { (format!("{} more", MIN_PER_CLASS - n), ORANGE) };
                kit::text(p, pos2(right, r.center().y), Align2::RIGHT_CENTER, &status, FontId::proportional(11.5), col, 90.0);
                let count_x = right - 96.0;
                p.text(pos2(count_x, r.center().y), Align2::RIGHT_CENTER, format!("{n} / {MIN_PER_CLASS}"), kit::mono(11.5), TEXT);
                let bar = Rect::from_min_max(pos2(r.left() + 24.0 + name_w, r.center().y - 2.0), pos2(count_x - 76.0, r.center().y + 2.0));
                if bar.width() > 20.0 {
                    kit::bar(p, bar, n as f32 / MIN_PER_CLASS as f32, if n >= MIN_PER_CLASS { GREEN } else { BLUE });
                }
                p.text(pos2(r.right() - 10.0, r.center().y), Align2::CENTER_CENTER, ph::CARET_RIGHT, FontId::proportional(12.0), if holders.is_empty() { Color32::TRANSPARENT } else { DIM });
                let tip = match holders.len() {
                    0 => format!("No images with {} yet", c.name),
                    k => format!("Show the next of {k} images with {}", c.name),
                };
                if resp.on_hover_text(tip).clicked() && !holders.is_empty() {
                    let i = self.cursor.get(&c.id).map_or(0, |i| (i + 1) % holders.len());
                    self.cursor.insert(c.id.clone(), i);
                    go = Some(holders[i].clone());
                }
            }
        });
        let unknown: Vec<&str> = self.totals.keys().filter(|k| !set.classes.iter().any(|c| &c.id == *k)).map(|s| s.as_str()).collect();
        if !unknown.is_empty() {
            ui.add_space(6.0);
            kit::note(ui, ph::INFO, &format!("Ignored: labels with classes not in this project ({})", unknown.join(", ")), DIM);
        }
        go
    }

    // --- Dataset ------------------------------------------------------------------

    fn dataset(&mut self, ui: &mut Ui) {
        if self.no_project(ui, ph::DATABASE) {
            return;
        }
        let set = self.set.clone().unwrap_or_default();
        let busy = self.running(J::Export).is_some();
        if ui.available_width() >= 620.0 {
            ui.columns(2, |cols| {
                self.tiling(&mut cols[0], busy);
                self.class_picks(&mut cols[1], &set, busy);
            });
        } else {
            self.tiling(ui, busy);
            self.class_picks(ui, &set, busy);
        }

        let short = self.short();
        let checked = self.checked();
        let blocked = if checked.is_empty() {
            Some("Check at least one class.".to_string())
        } else if !short.is_empty() {
            Some(needs_text(&short))
        } else if self.files.is_empty() {
            Some("No images in scope: open a folder in the viewer.".to_string())
        } else {
            None
        };
        kit::section(ui, "Export", |_| {});
        let mut cancel = false;
        let mut start = false;
        kit::group(ui, |ui| {
            if let Some(job) = self.running(J::Export) {
                cancel = progress(ui, job);
                return;
            }
            ui.horizontal(|ui| {
                start = kit::button(ui, ph::EXPORT, "Export dataset", Kind::Primary, blocked.as_deref());
                ui.add_space(6.0);
                ui.label(egui::RichText::new(format!("{} images · {} classes · JPEG 95", self.files.len(), checked.len())).size(11.5).color(DIM));
            });
            if let Some(why) = &blocked {
                kit::note(ui, ph::WARNING, why, ORANGE);
            }
            match &self.stats {
                Some((dir, Ok(s))) => {
                    ui.add_space(6.0);
                    ui.add(egui::Label::new(egui::RichText::new(format!("{}  Exported {}", ph::CHECK_CIRCLE, name_of(dir))).size(11.5).color(GREEN)).truncate()).on_hover_text(dir.display().to_string());
                    ui.add_space(2.0);
                    kit::tiles(
                        ui,
                        &[
                            ("Images", s.images.to_string(), Color32::WHITE),
                            ("Train tiles", s.tiles[0].to_string(), Color32::WHITE),
                            ("Valid tiles", s.tiles[1].to_string(), Color32::WHITE),
                            ("Test tiles", s.tiles[2].to_string(), Color32::WHITE),
                            ("Negatives", s.negatives.to_string(), Color32::WHITE),
                        ],
                    );
                    ui.add_space(4.0);
                    ui.spacing_mut().item_spacing.y = 0.0;
                    for (id, n) in &s.per_class {
                        let c = set.classes.iter().find(|c| &c.id == id);
                        let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 26.0), Sense::hover());
                        let p = ui.painter();
                        kit::dot(p, pos2(r.left() + 10.0, r.center().y), c.map_or([150, 150, 150, 255], |c| c.color));
                        kit::text(p, pos2(r.left() + 24.0, r.center().y), Align2::LEFT_CENTER, c.map_or(id.as_str(), |c| c.name.as_str()), FontId::proportional(12.0), TEXT, r.width() - 120.0);
                        p.text(pos2(r.right() - 4.0, r.center().y), Align2::RIGHT_CENTER, format!("{n} boxes"), kit::mono(11.5), DIM);
                    }
                }
                Some((_, Err(e))) => kit::note(ui, ph::X_CIRCLE, &format!("Export failed: {e}"), RED),
                None => {
                    if let Some(d) = latest_dataset(&set.name) {
                        ui.add(egui::Label::new(egui::RichText::new(format!("Last export: {}", name_of(&d))).size(11.5).color(DIM)).truncate()).on_hover_text(d.display().to_string());
                    }
                }
            }
        });
        if cancel {
            self.cancel(J::Export);
        }
        if start {
            self.start_export(ui.ctx());
        }
    }

    fn tiling(&mut self, ui: &mut Ui, busy: bool) {
        kit::section(ui, "Tiling", |_| {});
        kit::group(ui, |ui| {
            let resp = kit::field_dropdown(ui, "Tile size", &format!("{} px", self.p.tile), !busy);
            egui::Popup::menu(&resp).show(|ui| {
                for v in [640, 896, 1120, 1344, 1680] {
                    ui.selectable_value(&mut self.p.tile, v, format!("{v} px"));
                }
            });
            ui.add_space(2.0);
            let pct = |v: f32| format!("{:.0}%", v * 100.0);
            kit::slider(ui, "Overlap", "Overlap between neighbouring tiles", &mut self.p.overlap, 0.0, 0.5, 0.05, 0.2, !busy, pct);
            let mut neg = self.p.neg as f32;
            kit::slider(ui, "Negatives per image", "Tiles without any defect taken from each image", &mut neg, 0.0, 10.0, 1.0, 2.0, !busy, |v| format!("{v:.0}"));
            self.p.neg = neg as u32;
            let mut jit = self.p.jitter as f32;
            kit::slider(ui, "Jitter tiles per object", "Extra tiles shifted around each labelled object", &mut jit, 0.0, 6.0, 1.0, 2.0, !busy, |v| format!("{v:.0}"));
            self.p.jitter = jit as u32;
            kit::slider(ui, "Validation split", "Split by flight (parent folder), never by tile", &mut self.p.val, 0.05, 0.4, 0.01, 0.15, !busy, pct);
        });
    }

    fn class_picks(&mut self, ui: &mut Ui, set: &notes::LabelSet, busy: bool) {
        kit::section(ui, "Classes", |ui| {
            ui.label(egui::RichText::new("checked = in the dataset").size(11.0).color(DIM));
        });
        kit::group(ui, |ui| {
            if set.classes.is_empty() {
                kit::note(ui, ph::INFO, "No classes yet: add them with the label tool in the viewer.", DIM);
                return;
            }
            ui.spacing_mut().item_spacing.y = 0.0;
            for c in &set.classes {
                let n = self.totals.get(&c.id).copied().unwrap_or(0);
                let mut on = !self.p.off.contains(&c.id);
                let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::hover());
                let mut cui = ui.new_child(UiBuilder::new().max_rect(Rect::from_min_size(pos2(r.left(), r.center().y - 9.0), vec2(18.0, 18.0))));
                if kit::check(&mut cui, &mut on, !busy) {
                    if on {
                        self.p.off.remove(&c.id);
                    } else {
                        self.p.off.insert(c.id.clone());
                    }
                }
                let p = ui.painter();
                let a = if on { 1.0 } else { 0.45 };
                kit::dot(p, pos2(r.left() + 32.0, r.center().y), c.color);
                kit::text(p, pos2(r.left() + 44.0, r.center().y), Align2::LEFT_CENTER, &c.name, FontId::proportional(12.5), TEXT.gamma_multiply(a), r.width() - 120.0);
                let col = if n >= MIN_PER_CLASS { GREEN } else { ORANGE };
                p.text(pos2(r.right() - 2.0, r.center().y), Align2::RIGHT_CENTER, format!("{n} / {MIN_PER_CLASS}"), kit::mono(11.5), col.gamma_multiply(a));
            }
        });
    }

    // --- Training -----------------------------------------------------------------

    fn training(&mut self, ui: &mut Ui) {
        let mut install = false;
        let mut cancel_install = false;
        kit::section(ui, "Training tools", |_| {});
        kit::group(ui, |ui| {
            if let Some(job) = self.running(J::Install) {
                cancel_install = progress(ui, job);
                return;
            }
            let (icon, col, title, line) = match &self.env {
                None => (ph::CIRCLE_NOTCH, DIM, "Checking…".to_string(), String::new()),
                Some(train::EnvState::Installing) => (ph::CIRCLE_NOTCH, DIM, "Being installed".into(), "Another P1Viewer window is installing the tools.".into()),
                Some(train::EnvState::Missing) => (ph::DOWNLOAD_SIMPLE, BLUE, "Not installed".into(), format!("PyTorch and RF-DETR, downloaded once into the app's data folder ({INSTALL_SIZE}).")),
                Some(train::EnvState::Ready { torch, device }) => (ph::CHECK_CIRCLE, GREEN, "Ready".into(), format!("PyTorch {torch} · {}", device_name(device))),
            };
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(vec2(34.0, 34.0), Sense::hover());
                ui.painter().circle_filled(r.center(), 17.0, col.gamma_multiply(0.18));
                ui.painter().text(r.center(), Align2::CENTER_CENTER, icon, FontId::proportional(17.0), col);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 1.0;
                    ui.label(egui::RichText::new(title).font(semibold(12.5)).color(TEXT));
                    if !line.is_empty() {
                        ui.add(egui::Label::new(egui::RichText::new(line).size(11.5).color(DIM)).truncate());
                    }
                });
                if matches!(self.env, Some(train::EnvState::Missing)) {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        install = kit::button(ui, ph::DOWNLOAD_SIMPLE, "Install", Kind::Primary, None);
                    });
                }
            });
            if let Some(e) = &self.install_err {
                kit::note(ui, ph::X_CIRCLE, &format!("Install failed: {e}"), RED);
            }
        });
        if install {
            self.start_install(ui.ctx());
        }
        if cancel_install {
            self.cancel(J::Install);
        }

        // run settings
        let ready = matches!(self.env, Some(train::EnvState::Ready { .. }));
        let busy = self.running(J::Train).is_some();
        let dataset = self.project.as_deref().and_then(latest_dataset);
        let short = self.short();
        let blocked = if self.project.is_none() {
            Some("Pick a project first.".to_string())
        } else if !ready {
            Some("Install the training tools first.".to_string())
        } else if !short.is_empty() {
            Some(needs_text(&short))
        } else if dataset.is_none() {
            Some("Export a dataset first (Dataset).".to_string())
        } else {
            None
        };
        let (mut start, mut stop) = (false, false);
        kit::section(ui, "Run", |ui| {
            if let Some(ds) = &dataset {
                ui.label(egui::RichText::new(format!("{}  {}", ph::DATABASE, name_of(ds))).size(11.0).color(DIM)).on_hover_text(ds.display().to_string());
            }
        });
        kit::group(ui, |ui| {
            kit::narrow(ui, 460.0, |ui| {
                let resp = kit::field_dropdown(ui, "Model", "RF-DETR-M", !busy);
                egui::Popup::menu(&resp).show(|ui| {
                    let _ = ui.selectable_label(true, "RF-DETR-M  ·  Apache-2.0");
                });
                let resp = kit::field_dropdown(ui, "Resolution", &format!("{} px", self.p.res), !busy);
                egui::Popup::menu(&resp).show(|ui| {
                    for v in [576, 728, 896, 1120] {
                        ui.selectable_value(&mut self.p.res, v, format!("{v} px"));
                    }
                });
                ui.add_space(2.0);
                let mut e = self.p.epochs as f32;
                kit::slider(ui, "Epochs", "Passes over the training set", &mut e, 5.0, 300.0, 5.0, 50.0, !busy, |v| format!("{v:.0}"));
                self.p.epochs = e as u32;
                let mut b = self.p.batch as f32;
                kit::slider(ui, "Batch size", "Lower it if training runs out of GPU memory", &mut b, 1.0, 32.0, 1.0, 4.0, !busy, |v| format!("{v:.0}"));
                self.p.batch = b as u32;
            });
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if busy {
                    stop = kit::button(ui, ph::STOP, "Stop training", Kind::Danger, None);
                } else {
                    start = kit::button(ui, ph::PLAY, "Start training", Kind::Primary, blocked.as_deref());
                }
            });
            if let (Some(why), false) = (&blocked, busy) {
                kit::note(ui, ph::WARNING, why, ORANGE);
            }
            match &self.train_end {
                Some(Ok(m)) => kit::note(ui, ph::CHECK_CIRCLE, &format!("Finished: {} is now in Models", stem(m)), GREEN),
                Some(Err(e)) => kit::note(ui, ph::X_CIRCLE, e, RED),
                None => {}
            }
        });
        if let (true, Some(ds)) = (start, dataset) {
            self.start_train(ui.ctx(), ds);
        }
        if stop {
            self.cancel(J::Train);
        }

        // progress
        kit::section(ui, "Progress", |_| {});
        kit::group(ui, |ui| {
            let last = self.curve.last();
            let f = |v: Option<f32>| v.map_or("—".to_string(), |v| format!("{v:.3}"));
            let epochs = if self.curve.is_empty() { self.p.epochs } else { self.epochs }.max(1);
            kit::tiles(
                ui,
                &[
                    ("Epoch", last.map_or("—".into(), |c| format!("{} / {epochs}", c.0)), Color32::WHITE),
                    ("Loss", f(last.map(|c| c.1)), ORANGE),
                    ("mAP50", f(last.and_then(|c| c.2)), BLUE),
                    ("mAP50-95", f(last.and_then(|c| c.3)), CYAN),
                ],
            );
            ui.add_space(6.0);
            chart(ui, &self.curve, epochs);
            ui.add_space(6.0);
            egui::Frame::new().fill(Color32::from_black_alpha(80)).corner_radius(8).inner_margin(egui::Margin::symmetric(10, 8)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                egui::ScrollArea::vertical().id_salt("ai_log").max_height(96.0).auto_shrink([false, true]).stick_to_bottom(true).show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    if self.log.is_empty() {
                        ui.label(egui::RichText::new("The training log appears here.").font(kit::mono(11.0)).color(FAINT));
                    }
                    for l in &self.log {
                        ui.add(egui::Label::new(egui::RichText::new(l).font(kit::mono(11.0)).color(Color32::from_gray(190))).truncate());
                    }
                });
            });
        });
    }

    // --- Models -------------------------------------------------------------------

    fn models_tab(&mut self, ui: &mut Ui) {
        if self.no_project(ui, ph::CUBE) {
            return;
        }
        let mut import = false;
        kit::section(ui, "Models", |ui| {
            import = kit::button(ui, ph::FILE_ARROW_UP, "Import…", Kind::Secondary, None);
        });
        if import {
            self.import_model(ui.ctx());
        }
        if self.models.is_empty() {
            kit::group(ui, |ui| kit::empty(ui, ph::CUBE, "No model yet", "Label 100 regions per class, then train one in Training, or Import a .p1model."));
            return;
        }
        let active = self.active_model().cloned();
        let (mut set_active, mut export, mut select) = (None, None, None);
        kit::group(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            for m in &self.models {
                let is_active = active.as_ref() == Some(&m.path);
                let (r, resp) = kit::row(ui, 46.0, self.sel_model.as_ref() == Some(&m.path));
                let radio = Rect::from_center_size(pos2(r.left() + 16.0, r.center().y), vec2(20.0, 20.0));
                let trash = Rect::from_center_size(pos2(r.right() - 18.0, r.center().y), vec2(26.0, 26.0));
                let exp = trash.translate(vec2(-30.0, 0.0));
                let rresp = ui.interact(radio, ui.scope_id().with(("ai_radio", &m.path)), Sense::click()).on_hover_text("Use this model for Detect");
                if crate::adjust::icon_button(ui, exp, ph::EXPORT, "Export…").clicked() {
                    export = Some(m.path.clone());
                }
                if crate::adjust::icon_button(ui, trash, ph::TRASH, "Delete…").clicked() {
                    self.confirm_delete = Some(m.path.clone());
                }
                let p = ui.painter();
                p.circle_stroke(radio.center(), 7.0, Stroke::new(1.5, if is_active { BLUE } else { Color32::from_white_alpha(90) }));
                if is_active {
                    p.circle_filled(radio.center(), 4.0, BLUE);
                }
                let x = r.left() + 34.0;
                let name = stem(&m.path);
                let nr = kit::text(p, pos2(x, r.top() + 15.0), Align2::LEFT_CENTER, &name, semibold(12.5), TEXT, 200.0);
                if is_active {
                    let g = p.layout_no_wrap("Active".into(), semibold(10.0), Color32::WHITE);
                    let b = Rect::from_min_size(pos2(nr.right() + 8.0, nr.center().y - 8.0), g.size() + vec2(12.0, 4.0));
                    p.rect_filled(b, 8.0, BLUE);
                    p.galley(b.center() - g.size() / 2.0, g, Color32::WHITE);
                }
                let metrics_x = exp.left() - 14.0;
                match &m.meta {
                    Ok(meta) => {
                        let when = meta.trained_at.replace('T', "  ").trim_end_matches('Z').to_string();
                        kit::text(p, pos2(x, r.top() + 32.0), Align2::LEFT_CENTER, &format!("Trained {when}  ·  {} classes", meta.classes.len()), FontId::proportional(11.0), DIM, metrics_x - x - 150.0);
                        for (k, (cap, v)) in [("mAP50-95", meta.metrics.map50_95), ("mAP50", meta.metrics.map50)].into_iter().enumerate() {
                            let cx = metrics_x - k as f32 * 70.0;
                            p.text(pos2(cx, r.top() + 15.0), Align2::RIGHT_CENTER, format!("{v:.3}"), kit::mono(12.0), TEXT);
                            p.text(pos2(cx, r.top() + 32.0), Align2::RIGHT_CENTER, cap, FontId::proportional(10.0), DIM);
                        }
                    }
                    Err(e) => {
                        kit::text(p, pos2(x, r.top() + 32.0), Align2::LEFT_CENTER, &format!("Unreadable: {e}"), FontId::proportional(11.0), RED, metrics_x - x);
                    }
                }
                if rresp.clicked() {
                    set_active = Some(m.path.clone());
                } else if resp.clicked() {
                    select = Some(m.path.clone());
                }
            }
        });
        if let (Some(p), Some(proj)) = (set_active, self.project.clone()) {
            self.p.active_model.insert(proj, p);
        }
        if let Some(p) = select {
            self.sel_model = Some(p);
        }
        if let Some(src) = export {
            self.export_model(&src);
        }
        let sel = self.sel_model.clone().or(active);
        if let Some(Ok(meta)) = self.models.iter().find(|m| Some(&m.path) == sel.as_ref()).map(|m| &m.meta) {
            kit::section(ui, &format!("{}  ·  details", sel.as_deref().map(stem).unwrap_or_default()), |_| {});
            kit::tiles(
                ui,
                &[
                    ("mAP50", format!("{:.3}", meta.metrics.map50), BLUE),
                    ("mAP50-95", format!("{:.3}", meta.metrics.map50_95), CYAN),
                    ("Classes", meta.classes.len().to_string(), Color32::WHITE),
                    ("Tile", format!("{} px", meta.tile), Color32::WHITE),
                ],
            );
            ui.add_space(6.0);
            kit::group(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                if meta.classes.is_empty() {
                    kit::empty(ui, ph::LIST_BULLETS, "No classes", "This model file lists no classes.");
                    return;
                }
                for c in &meta.classes {
                    let v = meta.metrics.per_class.get(&c.id).copied();
                    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::hover());
                    let p = ui.painter();
                    kit::dot(p, pos2(r.left() + 10.0, r.center().y), c.color);
                    let name_w = (r.width() * 0.3).clamp(90.0, 180.0);
                    kit::text(p, pos2(r.left() + 24.0, r.center().y), Align2::LEFT_CENTER, &c.name, FontId::proportional(12.5), TEXT, name_w - 8.0);
                    p.text(pos2(r.right() - 2.0, r.center().y), Align2::RIGHT_CENTER, v.map_or("—".into(), |v| format!("{v:.3}")), kit::mono(11.5), TEXT);
                    let bar = Rect::from_min_max(pos2(r.left() + 24.0 + name_w, r.center().y - 2.0), pos2(r.right() - 64.0, r.center().y + 2.0));
                    kit::bar(p, bar, v.unwrap_or(0.0), BLUE);
                }
                ui.add_space(4.0);
                ui.label(egui::RichText::new("mAP50 per class on the validation flights").size(10.5).color(FAINT));
            });
        }
    }

    fn delete_dialog(&mut self, ctx: &egui::Context) {
        let Some(p) = self.confirm_delete.clone() else { return };
        let (mut close, mut delete) = (false, false);
        egui::Modal::new(Id::unique("ai_delete")).frame(glass(14).fill(Color32::from_rgb(36, 36, 38)).inner_margin(20).shadow(egui::Shadow { offset: [0, 8], blur: 28, spread: 0, color: Color32::from_black_alpha(140) })).show(ctx, |ui| {
            ui.set_width(330.0);
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(ph::TRASH).size(20.0).color(RED));
                ui.label(egui::RichText::new(format!("Delete model “{}”?", stem(&p))).font(semibold(14.0)));
            });
            ui.add_space(2.0);
            ui.label(egui::RichText::new("The file is removed for good. Export it first to keep a copy.").size(12.0).color(Color32::from_gray(160)));
            ui.add_space(12.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                delete = kit::button(ui, "", "Delete", Kind::Danger, None);
                close = kit::button(ui, "", "Cancel", Kind::Secondary, None) || ui.input(|i| i.key_pressed(egui::Key::Escape));
            });
        });
        if delete {
            self.delete_model(ctx, &p);
        }
        if close || delete {
            self.confirm_delete = None;
        }
    }

    // --- Detect & review ----------------------------------------------------------

    fn detect(&mut self, ui: &mut Ui, current: Option<&PathBuf>) -> Option<PathBuf> {
        let model = self.active_model().cloned();
        let busy = self.running(J::Detect).is_some();
        let (mut run, mut cancel) = (None, false);
        kit::section(ui, "Run", |_| {});
        kit::group(ui, |ui| {
            kit::field(ui, "Model", |ui| match &model {
                Some(m) => {
                    ui.label(egui::RichText::new(stem(m)).font(semibold(12.5)).color(TEXT));
                    if let Some(p) = &self.provider {
                        kit::badge(ui, &format!("{}  {p}", ph::CPU), Color32::from_white_alpha(20), Color32::from_gray(210));
                    }
                }
                None => {
                    ui.label(egui::RichText::new("None. Set one in Models.").size(12.0).color(ORANGE));
                }
            });
            kit::narrow(ui, 460.0, |ui| {
                kit::slider(ui, "Minimum score", "Suggestions below this confidence are dropped", &mut self.p.min_score, 0.1, 0.95, 0.05, 0.5, !busy, |v| format!("{v:.2}"));
            });
            ui.add_space(4.0);
            if let Some(job) = self.running(J::Detect) {
                cancel = progress(ui, job);
            } else {
                let no_model = model.is_none().then_some("No active model: set one in Models.");
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let one = no_model.or(current.is_none().then_some("No image open in the viewer."));
                    if kit::button(ui, ph::CROSSHAIR, "Detect on this image", Kind::Primary, one) {
                        run = current.map(|c| vec![c.clone()]);
                    }
                    let all = no_model.or(self.files.is_empty().then_some("No images in scope."));
                    if kit::button(ui, ph::STACK, &format!("All {} images", self.files.len()), Kind::Secondary, all) {
                        run = Some(self.scope_files());
                    }
                });
            }
            match &self.detect_end {
                Some(Ok(s)) => kit::note(ui, ph::CHECK_CIRCLE, s, GREEN),
                Some(Err(e)) => kit::note(ui, ph::X_CIRCLE, e, RED),
                None => {}
            }
        });
        if cancel {
            self.cancel(J::Detect);
        }
        if let Some(files) = run {
            self.start_detect(ui.ctx(), files, self.p.min_score);
        }

        let with: Vec<(PathBuf, usize)> = self.files.iter().filter(|f| f.pending > 0).map(|f| (f.path.clone(), f.pending)).collect();
        let mut go = None;
        kit::section(ui, "Review", |ui| {
            let none = with.is_empty().then_some("No suggestions waiting.");
            if kit::button(ui, ph::ARROW_RIGHT, "Review", Kind::Primary, none) {
                go = with.first().map(|f| f.0.clone());
            }
        });
        kit::tiles(
            ui,
            &[("Suggestions waiting", with.iter().map(|f| f.1).sum::<usize>().to_string(), if with.is_empty() { Color32::WHITE } else { ORANGE }), ("Images with suggestions", with.len().to_string(), Color32::WHITE)],
        );
        ui.add_space(6.0);
        kit::group(ui, |ui| {
            if with.is_empty() {
                kit::note(ui, ph::INFO, "Nothing to review. Run the model, then accept or reject its boxes in the viewer.", DIM);
                return;
            }
            ui.spacing_mut().item_spacing.y = 0.0;
            for (path, n) in &with {
                let (r, resp) = kit::row(ui, 30.0, current == Some(path));
                let p = ui.painter();
                p.text(pos2(r.left() + 12.0, r.center().y), Align2::CENTER_CENTER, ph::IMAGE, FontId::proportional(13.0), DIM);
                kit::text(p, pos2(r.left() + 28.0, r.center().y), Align2::LEFT_CENTER, &name_of(path), FontId::proportional(12.5), TEXT, r.width() - 110.0);
                let g = p.layout_no_wrap(n.to_string(), semibold(10.5), Color32::WHITE);
                let b = Rect::from_min_size(pos2(r.right() - 34.0 - g.size().x - 12.0, r.center().y - 9.0), vec2(g.size().x + 12.0, 18.0));
                p.rect_filled(b, 9.0, ORANGE.gamma_multiply(0.85));
                p.galley(b.center() - g.size() / 2.0, g, Color32::WHITE);
                p.text(pos2(r.right() - 12.0, r.center().y), Align2::CENTER_CENTER, ph::CARET_RIGHT, FontId::proportional(12.0), DIM);
                if resp.on_hover_text("Open in the viewer").clicked() {
                    go = Some(path.clone());
                }
            }
        });
        go
    }
}

/// Job progress: status + percent over a thin bar, Cancel on the right. Returns true on Cancel.
fn progress(ui: &mut Ui, job: &Job) -> bool {
    let mut cancel = false;
    ui.horizontal(|ui| {
        let (r, _) = ui.allocate_exact_size(vec2((ui.available_width() - 100.0).max(120.0), 34.0), Sense::hover());
        let p = ui.painter();
        kit::text(p, pos2(r.left(), r.top() + 10.0), Align2::LEFT_CENTER, &job.status, FontId::proportional(12.0), TEXT, r.width() - 50.0);
        p.text(pos2(r.right(), r.top() + 10.0), Align2::RIGHT_CENTER, format!("{:.0}%", job.progress * 100.0), FontId::proportional(11.0), DIM);
        kit::bar(p, Rect::from_min_size(pos2(r.left(), r.top() + 24.0), vec2(r.width(), 4.0)), job.progress, BLUE);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            cancel = kit::button(ui, ph::STOP, "Cancel", Kind::Secondary, None);
        });
    });
    cancel
}

/// mAP50 / mAP50-95 (left axis, 0–1) and loss (own scale, right axis) per epoch.
fn chart(ui: &mut Ui, curve: &[(u32, f32, Option<f32>, Option<f32>)], epochs: u32) {
    let h = (ui.available_width() * 0.32).clamp(150.0, 220.0);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::hover());
    let p = ui.painter_at(rect);
    p.rect_filled(rect, 8.0, Color32::from_black_alpha(70));
    let plot = Rect::from_min_max(rect.min + vec2(40.0, 30.0), rect.max - vec2(44.0, 24.0));
    let small = FontId::proportional(10.0);
    let max_loss = curve.iter().map(|c| c.1).fold(0.0f32, f32::max).max(1e-6);
    for k in 0..=4 {
        let t = k as f32 / 4.0;
        let y = plot.bottom() - plot.height() * t;
        p.hline(plot.x_range(), y, Stroke::new(1.0, Color32::from_white_alpha(if k == 0 { 30 } else { 11 })));
        p.text(pos2(plot.left() - 8.0, y), Align2::RIGHT_CENTER, format!("{t:.2}"), small.clone(), DIM);
        if !curve.is_empty() {
            p.text(pos2(plot.right() + 8.0, y), Align2::LEFT_CENTER, format!("{:.2}", max_loss * t), small.clone(), ORANGE.gamma_multiply(0.75));
        }
    }
    let epochs = epochs.max(1);
    let step = [1, 2, 5, 10, 20, 25, 50, 100, 200, 250, 500, 1000].into_iter().find(|s| epochs / s <= 5).unwrap_or(epochs);
    for e in (0..=epochs).step_by(step as usize) {
        let x = plot.left() + plot.width() * e as f32 / epochs as f32;
        p.text(pos2(x, plot.bottom() + 11.0), Align2::CENTER_CENTER, e.to_string(), small.clone(), DIM);
    }
    p.text(pos2(plot.left() - 8.0, rect.top() + 14.0), Align2::RIGHT_CENTER, "mAP", small.clone(), DIM);
    p.text(pos2(plot.right() + 8.0, rect.top() + 14.0), Align2::LEFT_CENTER, "loss", small.clone(), ORANGE.gamma_multiply(0.75));
    // legend
    let mut lx = plot.left();
    for (name, col) in [("mAP50", BLUE), ("mAP50-95", CYAN), ("Loss", ORANGE)] {
        p.line_segment([pos2(lx, rect.top() + 14.0), pos2(lx + 14.0, rect.top() + 14.0)], Stroke::new(2.0, col));
        let g = p.layout_no_wrap(name.into(), FontId::proportional(10.5), Color32::from_gray(210));
        let w = g.size().x;
        p.galley(pos2(lx + 20.0, rect.top() + 14.0 - g.size().y / 2.0), g, Color32::WHITE);
        lx += w + 38.0;
    }
    if curve.is_empty() {
        p.text(plot.center(), Align2::CENTER_CENTER, "Loss and mAP appear here after each epoch", FontId::proportional(12.0), FAINT);
        return;
    }
    let x = |e: u32| plot.left() + plot.width() * e as f32 / epochs as f32;
    let y = |v: f32| plot.bottom() - plot.height() * v.clamp(0.0, 1.0);
    let map50: Vec<egui::Pos2> = curve.iter().filter_map(|c| Some(pos2(x(c.0), y(c.2?)))).collect();
    // soft fill under mAP50
    if map50.len() > 1 {
        let mut mesh = egui::Mesh::default();
        for w in map50.windows(2) {
            let i = mesh.vertices.len() as u32;
            let (top, bot) = (BLUE.gamma_multiply(0.28), BLUE.gamma_multiply(0.0));
            mesh.colored_vertex(w[0], top);
            mesh.colored_vertex(w[1], top);
            mesh.colored_vertex(pos2(w[1].x, plot.bottom()), bot);
            mesh.colored_vertex(pos2(w[0].x, plot.bottom()), bot);
            mesh.add_triangle(i, i + 1, i + 2);
            mesh.add_triangle(i, i + 2, i + 3);
        }
        p.add(egui::Shape::mesh(mesh));
    }
    let series = [
        (curve.iter().map(|c| pos2(x(c.0), y(c.1 / max_loss))).collect::<Vec<_>>(), ORANGE, 1.5),
        (curve.iter().filter_map(|c| Some(pos2(x(c.0), y(c.3?)))).collect(), CYAN, 2.0),
        (map50, BLUE, 2.2),
    ];
    for (pts, col, wd) in series {
        if let Some(&last) = pts.last() {
            if pts.len() > 1 {
                p.add(egui::Shape::line(pts, Stroke::new(wd, col)));
            }
            p.circle_filled(last, 3.5, col);
            p.circle_stroke(last, 3.5, Stroke::new(1.5, Color32::from_black_alpha(120)));
        }
    }
}
