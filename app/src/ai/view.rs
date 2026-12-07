//! AI Studio drawing: a glass sheet with a System Settings-style sidebar (project, sections, the
//! project's folders) and one page per section built from cards, rows and stat tiles (`kit`).

use super::kit::{self, Kind, CYAN, DIM, FAINT, GREEN, ORANGE, RED, TEXT};
use super::*;
use crate::app::{glass, semibold, BLUE};
use egui::{pos2, vec2, Align2, Color32, FontId, Rect, RichText, Sense, Stroke, Ui, UiBuilder};
use egui_phosphor::regular as ph;

const SECTIONS: [(Tab, &str, &str, &str); 4] = [
    (Tab::Overview, ph::HEARTBEAT, "Overview", "Health check: what is labelled and what is still missing before training."),
    (Tab::Train, ph::CHART_LINE_UP, "Train", "Train an RF-DETR-M detector on this computer from the done images."),
    (Tab::Models, ph::CUBE, "Models", "Trained detectors for this project."),
    (Tab::Detect, ph::SCAN, "Detect", "Run the active model over the project's folders, then review its suggestions."),
];

fn stem(p: &Path) -> String {
    p.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// "20261207-0941" (or "-2") -> "7 Dec 2026, 09:41"; anything else unchanged.
fn pretty(name: &str) -> String {
    const M: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let b = name.as_bytes();
    if b.len() < 13 || b[8] != b'-' || !name[..8].chars().chain(name[9..13].chars()).all(|c| c.is_ascii_digit()) {
        return name.to_string();
    }
    let month = name[4..6].parse::<usize>().ok().and_then(|m| M.get(m.wrapping_sub(1))).copied().unwrap_or("?");
    format!("{} {month} {}, {}:{}", name[6..8].trim_start_matches('0'), &name[..4], &name[9..11], &name[11..13])
}

fn size(b: u64) -> String {
    match b {
        b if b >= 1 << 30 => format!("{:.1} GB", b as f64 / (1u64 << 30) as f64),
        b if b >= 1 << 20 => format!("{:.0} MB", b as f64 / (1u64 << 20) as f64),
        b => format!("{:.0} KB", b as f64 / 1024.0),
    }
}

/// Show `p` selected in Finder / Explorer.
fn reveal(p: &Path) {
    let mut c;
    #[cfg(target_os = "macos")]
    {
        c = std::process::Command::new("open");
        c.arg("-R").arg(p);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c = std::process::Command::new("explorer");
        c.raw_arg(format!("/select,\"{}\"", p.display()));
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        c = std::process::Command::new("xdg-open");
        c.arg(p.parent().unwrap_or(p));
    }
    std::thread::spawn(move || drop(c.status()));
}

impl Studio {
    /// Draws the studio when open. `dir`/`current`: the viewer's folder and image.
    /// Returns an image the viewer should jump to (the studio closes itself then).
    pub fn ui(&mut self, ctx: &egui::Context, dir: Option<&PathBuf>, current: Option<&PathBuf>) -> Option<PathBuf> {
        self.poll(ctx);
        if !self.open {
            return None;
        }
        self.ensure_scan(ctx);
        let screen = ctx.content_rect();
        // Clear the macOS traffic lights (content runs under the title bar there).
        let margin = if cfg!(target_os = "macos") { 34.0 } else { 16.0 };
        let (w, h) = ((screen.width() - 32.0).min(1060.0), (screen.height() - 2.0 * margin).min(720.0));
        let shadow = egui::Shadow { offset: [0, 10], blur: 36, spread: 0, color: Color32::from_black_alpha(120) };
        let mut go = None;
        // ponytail: opaque, a large window over the photo reads as noise through 85 % glass
        let resp = egui::Modal::new(Id::unique("ai_studio")).frame(glass(14).fill(Color32::from_rgb(30, 30, 30)).shadow(shadow)).backdrop_color(Color32::from_black_alpha(120)).show(ctx, |ui| {
            let (full, _) = ui.allocate_exact_size(vec2(w, h), Sense::hover());
            let sw = if w < 820.0 { 178.0 } else { 204.0 };
            let side = Rect::from_min_size(full.min, vec2(sw, h));
            ui.painter().rect_filled(side, kit::left_corners(14), Color32::from_black_alpha(55));
            ui.painter().vline(side.right(), full.y_range(), Stroke::new(1.0, Color32::from_white_alpha(14)));
            let mut sui = ui.new_child(UiBuilder::new().max_rect(side.shrink2(vec2(12.0, 14.0))));
            self.sidebar(&mut sui, dir);
            let main = Rect::from_min_max(pos2(side.right(), full.top()), full.max).shrink2(vec2(24.0, 18.0));
            let mut mui = ui.new_child(UiBuilder::new().max_rect(main));
            go = self.page(&mut mui, dir, current);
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

    fn sidebar(&mut self, ui: &mut Ui, dir: Option<&PathBuf>) {
        ui.spacing_mut().item_spacing = vec2(0.0, 2.0);
        let width = ui.available_width();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            ui.label(RichText::new(ph::SPARKLE).size(19.0).color(BLUE));
            ui.label(RichText::new("AI Studio").font(semibold(14.5)).color(Color32::WHITE));
        });
        ui.add_space(14.0);
        ui.label(RichText::new("Project").size(10.5).color(DIM));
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
                Tab::Train => self.running(J::Train).is_some(),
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
        if self.set.is_some() {
            self.folders_menu(ui, dir);
        }
    }

    /// The project's folders, pinned to the sidebar's bottom: list, remove, add.
    fn folders_menu(&mut self, ui: &mut Ui, dir: Option<&PathBuf>) {
        let folders = self.folders();
        let bottom = ui.max_rect().bottom();
        let r = Rect::from_min_max(pos2(ui.max_rect().left(), bottom - 46.0), pos2(ui.max_rect().right(), bottom));
        let resp = ui.interact(r, ui.scope_id().with("ai_scope"), Sense::click());
        if resp.hovered() {
            ui.painter().rect_filled(r, 8.0, Color32::from_white_alpha(12));
        }
        let first = folders.first().map(|d| name_of(d)).unwrap_or_else(|| "No folders yet".into());
        let more = if folders.len() > 1 { format!(" + {}", folders.len() - 1) } else { String::new() };
        let count = if self.running(J::Scan).is_some() { "Scanning…".to_string() } else { format!("{} images", self.files.len()) };
        let p = ui.painter();
        p.text(pos2(r.left() + 16.0, r.center().y), Align2::CENTER_CENTER, ph::FOLDERS, FontId::proportional(15.0), DIM);
        kit::text(p, pos2(r.left() + 32.0, r.top() + 15.0), Align2::LEFT_CENTER, &format!("{first}{more}"), semibold(12.0), TEXT, r.width() - 52.0);
        kit::text(p, pos2(r.left() + 32.0, r.top() + 31.0), Align2::LEFT_CENTER, &count, FontId::proportional(10.5), DIM, r.width() - 52.0);
        p.text(pos2(r.right() - 10.0, r.center().y), Align2::CENTER_CENTER, ph::CARET_UP_DOWN, FontId::proportional(11.0), DIM);
        let (mut add, mut rm) = (None, None);
        egui::Popup::menu(&resp).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).width(320.0).show(|ui| {
            ui.label(RichText::new("Folders of this project").size(11.5).color(DIM));
            for f in &folders {
                ui.horizontal(|ui| {
                    if kit::icon(ui, ph::X, "Remove from the project (labels stay)") {
                        rm = Some(f.clone());
                    }
                    ui.label(RichText::new(name_of(f)).font(semibold(12.0)));
                    let parent = f.parent().map(|p| p.display().to_string()).unwrap_or_default();
                    ui.add(egui::Label::new(RichText::new(parent).size(11.0).color(DIM)).truncate()).on_hover_text(f.display().to_string());
                });
            }
            ui.separator();
            if ui.button(format!("{}  Add folder…", ph::FOLDER_PLUS)).clicked() {
                add = rfd::FileDialog::new().pick_folder();
            }
            if let Some(d) = dir.filter(|d| !folders.iter().any(|f| std::fs::canonicalize(d).is_ok_and(|c| &c == f))) {
                if ui.button(format!("{}  Add “{}”", ph::FOLDER_SIMPLE_PLUS, name_of(d))).on_hover_text("The folder open in the viewer").clicked() {
                    add = Some(d.clone());
                }
            }
        });
        if let Some(d) = add {
            self.add_folder(&d);
        }
        if let Some(d) = rm {
            self.remove_folder(&d);
        }
    }

    // --- page ---------------------------------------------------------------------

    fn page(&mut self, ui: &mut Ui, dir: Option<&PathBuf>, current: Option<&PathBuf>) -> Option<PathBuf> {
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
                    ui.label(RichText::new(format!("{}  {m}", ph::WARNING)).size(12.0).color(ORANGE));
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
                Tab::Overview => go = self.overview(ui, dir),
                Tab::Train => self.train_tab(ui),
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
        kit::empty(ui, icon, "No project yet", "Create a project in the sidebar, then add its defect classes in Label mode (L).");
        true
    }

    /// No folders in the project yet: say how they get there, offer to add one.
    fn no_folders(&mut self, ui: &mut Ui, dir: Option<&PathBuf>) -> bool {
        if !self.folders().is_empty() {
            return false;
        }
        kit::empty(ui, ph::FOLDERS, "No folders yet", "A folder joins the project when you label or mark an image done in it. Or add one now.");
        ui.add_space(8.0);
        let mut add = None;
        ui.vertical_centered(|ui| {
            ui.horizontal(|ui| {
                let w = if dir.is_some() { 330.0 } else { 130.0 };
                ui.add_space(((ui.available_width() - w) / 2.0).max(0.0));
                ui.spacing_mut().item_spacing.x = 8.0;
                if let Some(d) = dir {
                    if kit::button(ui, ph::FOLDER_SIMPLE_PLUS, &format!("Add “{}”", name_of(d)), Kind::Primary, None) {
                        add = Some(d.clone());
                    }
                }
                if kit::button(ui, ph::FOLDER_PLUS, "Add folder…", if dir.is_some() { Kind::Secondary } else { Kind::Primary }, None) {
                    add = rfd::FileDialog::new().pick_folder();
                }
            });
        });
        if let Some(d) = add {
            self.add_folder(&d);
        }
        true
    }

    // --- Overview -----------------------------------------------------------------

    fn overview(&mut self, ui: &mut Ui, dir: Option<&PathBuf>) -> Option<PathBuf> {
        if self.no_project(ui, ph::HEARTBEAT) || self.no_folders(ui, dir) {
            return None;
        }
        let set = self.set.clone().unwrap_or_default();
        let total = self.files.len();
        let done = self.files.iter().filter(|f| f.done).count();
        let negatives = self.files.iter().filter(|f| f.done && f.counts.is_empty()).count();
        let with_sugg = self.files.iter().filter(|f| f.pending > 0).count();
        ui.add_space(10.0);
        let mut start = false;
        kit::group(ui, |ui| {
            let w = ui.available_width();
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.set_width((w - 200.0).max(220.0));
                    ui.spacing_mut().item_spacing.y = 4.0;
                    let head = if self.running(J::Scan).is_some() && self.scanned.is_none() { "Counting images…".to_string() } else { format!("{done} of {total} images done") };
                    ui.label(RichText::new(head).font(semibold(15.0)).color(Color32::WHITE));
                    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 6.0), Sense::hover());
                    kit::bar(ui.painter(), r, done as f32 / total.max(1) as f32, GREEN);
                    ui.add(egui::Label::new(RichText::new("Box every defect in an image, then mark it done (D). Done images without boxes teach the model what is not a defect.").size(11.5).color(DIM)).wrap());
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    start = kit::big_button(ui, ph::BOUNDING_BOX, "Start labelling", None);
                });
            });
        });
        if start {
            (self.start_labeling, self.open) = (true, false);
        }
        ui.add_space(4.0);
        kit::tiles(
            ui,
            &[
                ("Done · labelled", (done - negatives).to_string(), if done > negatives { GREEN } else { Color32::WHITE }),
                ("Done · no defects", negatives.to_string(), Color32::WHITE),
                ("To label", (total - done).to_string(), Color32::WHITE),
                ("With suggestions", with_sugg.to_string(), if with_sugg > 0 { ORANGE } else { Color32::WHITE }),
            ],
        );

        kit::section(ui, "Classes", |ui| {
            ui.label(RichText::new(format!("{MIN_PER_CLASS} labels in done images to train a class")).size(11.0).color(DIM));
        });
        kit::group(ui, |ui| {
            if set.classes.is_empty() {
                kit::note(ui, ph::INFO, "No classes yet: add them in Label mode (Start labelling).", DIM);
                return;
            }
            ui.spacing_mut().item_spacing.y = 0.0;
            for (i, c) in set.classes.iter().enumerate() {
                if i > 0 {
                    kit::hairline(ui);
                }
                let n = self.health.done.get(&c.id).copied().unwrap_or(0);
                let open = self.health.open.get(&c.id).copied().unwrap_or(0);
                let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::hover());
                let p = ui.painter();
                kit::dot(p, pos2(r.left() + 10.0, r.center().y), c.color);
                let name_w = (r.width() * 0.28).clamp(90.0, 180.0);
                kit::text(p, pos2(r.left() + 24.0, r.center().y), Align2::LEFT_CENTER, &c.name, FontId::proportional(12.5), TEXT, name_w - 8.0);
                let right = r.right() - 4.0;
                let (status, col) = if n >= MIN_PER_CLASS { (format!("{}  Ready", ph::CHECK_CIRCLE), GREEN) } else { (format!("needs {} more", MIN_PER_CLASS - n), ORANGE) };
                kit::text(p, pos2(right, r.center().y), Align2::RIGHT_CENTER, &status, FontId::proportional(11.5), col, 100.0);
                let count_x = right - 106.0;
                p.text(pos2(count_x, r.center().y), Align2::RIGHT_CENTER, format!("{n} / {MIN_PER_CLASS}"), kit::mono(11.5), TEXT);
                let bar = Rect::from_min_max(pos2(r.left() + 24.0 + name_w, r.center().y - 2.0), pos2(count_x - 76.0, r.center().y + 2.0));
                if bar.width() > 20.0 {
                    kit::bar(p, bar, n as f32 / MIN_PER_CLASS as f32, if n >= MIN_PER_CLASS { GREEN } else { BLUE });
                }
                if open > 0 {
                    resp.on_hover_text(format!("+{open} more in images not marked done yet"));
                }
            }
        });

        // Warnings: only what needs doing.
        let mut warn: Vec<(&str, Color32, String, Option<PathBuf>)> = Vec::new();
        let tiny: usize = self.files.iter().map(|f| f.tiny).sum();
        if tiny > 0 {
            let first = self.files.iter().find(|f| f.tiny > 0).map(|f| f.path.clone());
            warn.push((ph::WARNING, ORANGE, format!("{tiny} box{} smaller than {TINY_PX:.0} px: too small to learn. Draw a little larger, or delete.", if tiny == 1 { " is" } else { "es are" }), first));
        }
        let open: usize = self.health.open.values().sum();
        if open > 0 {
            let first = self.files.iter().find(|f| !f.done && !f.counts.is_empty()).map(|f| f.path.clone());
            warn.push((ph::INFO, DIM, format!("{open} label{} in images not marked done: left out of training until those images are done.", if open == 1 { " is" } else { "s are" }), first));
        }
        if self.health.no_valid {
            warn.push((ph::WARNING, ORANGE, "Too few done images to set some aside for validation. Mark more images done.".into(), None));
        }
        for id in &self.health.not_in_valid {
            let name = set.class(id).map_or(id.as_str(), |c| c.name.as_str());
            warn.push((ph::WARNING, ORANGE, format!("{name} has no example among the validation images, so its accuracy can't be measured. Label it in more images or flights."), None));
        }
        let unknown: Vec<&str> = self.health.done.keys().chain(self.health.open.keys()).filter(|k| set.class(k).is_none()).map(|s| s.as_str()).collect::<BTreeSet<_>>().into_iter().collect();
        if !unknown.is_empty() {
            warn.push((ph::INFO, DIM, format!("Ignored: labels of classes not in this project ({}).", unknown.join(", ")), None));
        }
        let mut go = None;
        if !warn.is_empty() {
            kit::section(ui, "Check", |_| {});
            kit::group(ui, |ui| {
                for (i, (icon, col, s, file)) in warn.iter().enumerate() {
                    if i > 0 {
                        kit::hairline(ui);
                    }
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(*icon).size(14.0).color(*col));
                        let w = ui.available_width() - if file.is_some() { 70.0 } else { 0.0 };
                        ui.allocate_ui_with_layout(vec2(w, 0.0), egui::Layout::top_down(egui::Align::Min), |ui| {
                            ui.add(egui::Label::new(RichText::new(s).size(12.0).color(TEXT)).wrap());
                        });
                        if let Some(f) = file {
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if kit::button(ui, "", "Show", Kind::Secondary, None) {
                                    go = Some(f.clone());
                                }
                            });
                        }
                    });
                }
            });
        }
        go
    }

    // --- Train --------------------------------------------------------------------

    fn train_tab(&mut self, ui: &mut Ui) {
        if self.no_project(ui, ph::CHART_LINE_UP) {
            return;
        }
        let set = self.set.clone().unwrap_or_default();
        let ready = self.ready();
        let short = self.short();
        let done = self.files.iter().filter(|f| f.done).count();
        let busy = self.running(J::Train).is_some();
        let missing = matches!(self.env, Some(train::EnvState::Missing));
        let blocked = if set.classes.is_empty() {
            Some("Add defect classes first (Start labelling in Overview).".to_string())
        } else if ready.is_empty() {
            let list: Vec<String> = short.iter().map(|(c, n)| format!("{c} needs {n} more")).collect();
            Some(format!("Each class needs {MIN_PER_CLASS} labels in done images: {}.", list.join(", ")))
        } else if self.health.no_valid {
            Some("Too few done images to set some aside for validation: mark more images done (see Overview).".to_string())
        } else {
            match &self.env {
                None => Some("Checking the training tools…".to_string()),
                Some(train::EnvState::Installing) => Some("Another P1Viewer window is installing the training tools.".to_string()),
                _ => None,
            }
        };
        let (mut start, mut stop) = (false, false);
        ui.add_space(10.0);
        kit::group(ui, |ui| {
            if let Some(job) = self.running(J::Train) {
                stop = progress(ui, job, "Stop");
            } else {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 14.0;
                    start = kit::big_button(ui, if missing { ph::DOWNLOAD_SIMPLE } else { ph::PLAY }, if missing { "Install tools & train" } else { "Train" }, blocked.as_deref());
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        ui.label(RichText::new(format!("RF-DETR-M  ·  {} class{}  ·  {done} done images", ready.len(), if ready.len() == 1 { "" } else { "es" })).font(semibold(12.5)).color(TEXT));
                        let env = match &self.env {
                            Some(train::EnvState::Ready { torch, device }) => format!("PyTorch {torch} on {}", device_name(device)),
                            Some(train::EnvState::Missing) => format!("Downloads the training tools once ({}).", train::INSTALL_SIZE),
                            _ => String::new(),
                        };
                        ui.add(egui::Label::new(RichText::new(env).size(11.5).color(DIM)).truncate());
                    });
                });
            }
            if !busy {
                if let Some(why) = &blocked {
                    kit::note(ui, ph::WARNING, why, ORANGE);
                } else if !short.is_empty() {
                    let list: Vec<String> = short.iter().map(|(c, n)| format!("{c} (needs {n} more)")).collect();
                    kit::note(ui, ph::INFO, &format!("Left out until they have {MIN_PER_CLASS} labels: {}.", list.join(", ")), DIM);
                }
            }
            match &self.train_end {
                Some(Ok(m)) => kit::note(ui, ph::CHECK_CIRCLE, &format!("Finished: model {} is now active. Run it in Detect.", stem(m)), GREEN),
                Some(Err(e)) => kit::note(ui, ph::X_CIRCLE, e, RED),
                None => {}
            }
            self.advanced_row(ui, busy);
        });
        if start {
            self.start_train(ui.ctx());
        }
        if stop {
            self.cancel(J::Train);
        }

        if busy || !self.curve.is_empty() || !self.log.is_empty() {
            self.live(ui);
        }
        self.versions_list(ui, busy);
    }

    /// One collapsed row: epochs, batch size, resolution, tile.
    fn advanced_row(&mut self, ui: &mut Ui, busy: bool) {
        ui.add_space(2.0);
        kit::hairline(ui);
        let (r, resp) = kit::row(ui, 28.0, false);
        let p = ui.painter();
        p.text(pos2(r.left() + 8.0, r.center().y), Align2::CENTER_CENTER, if self.advanced { ph::CARET_DOWN } else { ph::CARET_RIGHT }, FontId::proportional(11.0), DIM);
        p.text(pos2(r.left() + 20.0, r.center().y), Align2::LEFT_CENTER, "Advanced", semibold(11.5), TEXT);
        let summary = format!("{} epochs  ·  batch {}  ·  {} px  ·  tile {} px", self.p.epochs, self.p.batch, self.p.res, self.p.tile);
        kit::text(p, pos2(r.right() - 6.0, r.center().y), Align2::RIGHT_CENTER, &summary, FontId::proportional(11.0), DIM, r.width() - 110.0);
        if resp.clicked() {
            self.advanced = !self.advanced;
        }
        if !self.advanced {
            return;
        }
        kit::narrow(ui, 460.0, |ui| {
            let mut e = self.p.epochs as f32;
            kit::slider(ui, "Epochs", "Passes over the training set", &mut e, 5.0, 300.0, 5.0, 50.0, !busy, |v| format!("{v:.0}"));
            self.p.epochs = e as u32;
            let mut b = self.p.batch as f32;
            kit::slider(ui, "Batch size", "Lower it if training runs out of GPU memory", &mut b, 1.0, 32.0, 1.0, train::TrainOpts::default().batch as f32, !busy, |v| format!("{v:.0}"));
            self.p.batch = b as u32;
            let resp = kit::field_dropdown(ui, "Resolution", &format!("{} px", self.p.res), !busy);
            egui::Popup::menu(&resp).show(|ui| {
                for v in [576, 728, 896, 1120] {
                    ui.selectable_value(&mut self.p.res, v, format!("{v} px"));
                }
            });
            let resp = kit::field_dropdown(ui, "Tile size", &format!("{} px", self.p.tile), !busy);
            egui::Popup::menu(&resp).show(|ui| {
                for v in [640, 896, 1120, 1344, 1680] {
                    ui.selectable_value(&mut self.p.tile, v, format!("{v} px"));
                }
            });
            ui.label(RichText::new("Tiles are cut at full resolution; keep the resolution equal to the tile size so nothing is downscaled.").size(10.5).color(FAINT));
        });
    }

    /// Curve, stats and log of the current / last run.
    fn live(&mut self, ui: &mut Ui) {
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
                        ui.label(RichText::new("The training log appears here.").font(kit::mono(11.0)).color(FAINT));
                    }
                    for l in &self.log {
                        ui.add(egui::Label::new(RichText::new(l).font(kit::mono(11.0)).color(Color32::from_gray(190))).truncate());
                    }
                });
            });
        });
    }

    fn versions_list(&mut self, ui: &mut Ui, busy: bool) {
        kit::section(ui, "Dataset versions", |ui| {
            ui.label(RichText::new("Train makes a new one when labels or done marks change").size(11.0).color(DIM));
        });
        kit::group(ui, |ui| {
            if self.versions.is_empty() {
                kit::note(ui, ph::INFO, "None yet. Train cuts the done images into tiles and keeps them here.", DIM);
                return;
            }
            ui.spacing_mut().item_spacing.y = 2.0;
            let (mut del, mut show) = (None, None);
            for (i, v) in self.versions.iter().enumerate() {
                let name = name_of(&v.path);
                let models = self.models.iter().filter(|m| m.meta.as_ref().is_ok_and(|m| m.dataset["version"] == name.as_str())).count();
                let (r, _) = kit::row(ui, 44.0, false);
                let trash = Rect::from_center_size(pos2(r.right() - 18.0, r.center().y), vec2(26.0, 26.0));
                let open = trash.translate(vec2(-30.0, 0.0));
                let reveal_tip = if cfg!(windows) { "Show in Explorer" } else { "Show in Finder" };
                if crate::adjust::icon_button(ui, open, ph::FOLDER_OPEN, reveal_tip).clicked() {
                    show = Some(v.path.clone());
                }
                if !busy && crate::adjust::icon_button(ui, trash, ph::TRASH, "Delete…").clicked() {
                    del = Some(v.path.clone());
                }
                let p = ui.painter();
                p.text(pos2(r.left() + 16.0, r.center().y), Align2::CENTER_CENTER, ph::DATABASE, FontId::proportional(16.0), if i == 0 { BLUE } else { DIM });
                let x = r.left() + 34.0;
                let tr = kit::text(p, pos2(x, r.top() + 14.0), Align2::LEFT_CENTER, &pretty(&name), semibold(12.5), TEXT, 220.0);
                if i == 0 {
                    let g = p.layout_no_wrap("Latest".into(), semibold(10.0), Color32::WHITE);
                    let b = Rect::from_min_size(pos2(tr.right() + 8.0, tr.center().y - 8.0), g.size() + vec2(12.0, 4.0));
                    p.rect_filled(b, 8.0, Color32::from_white_alpha(28));
                    p.galley(b.center() - g.size() / 2.0, g, Color32::WHITE);
                }
                let tiles: usize = v.stats.tiles.iter().sum();
                let sub = format!("{} images  ·  {tiles} tiles  ·  {}  ·  tile {} px", v.stats.images, size(v.bytes), v.opts.tile);
                kit::text(p, pos2(x, r.top() + 31.0), Align2::LEFT_CENTER, &sub, FontId::proportional(11.0), DIM, open.left() - x - 110.0);
                let m = match models {
                    0 => "no model".to_string(),
                    1 => "1 model".to_string(),
                    n => format!("{n} models"),
                };
                p.text(pos2(open.left() - 12.0, r.center().y), Align2::RIGHT_CENTER, m, FontId::proportional(11.5), if models > 0 { TEXT } else { FAINT });
            }
            if let Some(p) = show {
                reveal(&p);
            }
            if del.is_some() {
                self.confirm_delete = del;
            }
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
            kit::group(ui, |ui| kit::empty(ui, ph::CUBE, "No model yet", "Label 100 boxes per class, then train one in Train, or Import a .p1model."));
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
                        let ds = meta.dataset["version"].as_str().map_or(String::new(), |v| format!("  ·  dataset {}", pretty(v)));
                        kit::text(p, pos2(x, r.top() + 32.0), Align2::LEFT_CENTER, &format!("Trained {when}  ·  {} classes{ds}", meta.classes.len()), FontId::proportional(11.0), DIM, metrics_x - x - 150.0);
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
                ui.label(RichText::new("mAP50 per class on the validation flights").size(10.5).color(FAINT));
            });
        }
    }

    fn delete_dialog(&mut self, ctx: &egui::Context) {
        let Some(p) = self.confirm_delete.clone() else { return };
        let (title, body) = if p.is_dir() {
            (format!("Delete dataset version “{}”?", pretty(&name_of(&p))), "Its tiles are removed for good. Models trained from it keep working.")
        } else {
            (format!("Delete model “{}”?", stem(&p)), "The file is removed for good. Export it first to keep a copy.")
        };
        let (mut close, mut delete) = (false, false);
        egui::Modal::new(Id::unique("ai_delete")).frame(glass(14).fill(Color32::from_rgb(36, 36, 38)).inner_margin(20).shadow(egui::Shadow { offset: [0, 8], blur: 28, spread: 0, color: Color32::from_black_alpha(140) })).show(ctx, |ui| {
            ui.set_width(340.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new(ph::TRASH).size(20.0).color(RED));
                ui.label(RichText::new(title).font(semibold(14.0)));
            });
            ui.add_space(2.0);
            ui.label(RichText::new(body).size(12.0).color(Color32::from_gray(160)));
            ui.add_space(12.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                delete = kit::button(ui, "", "Delete", Kind::Danger, None);
                close = kit::button(ui, "", "Cancel", Kind::Secondary, None) || ui.input(|i| i.key_pressed(egui::Key::Escape));
            });
        });
        if delete {
            self.delete(ctx, &p);
        }
        if close || delete {
            self.confirm_delete = None;
        }
    }

    // --- Detect ----------------------------------------------------------

    fn detect(&mut self, ui: &mut Ui, current: Option<&PathBuf>) -> Option<PathBuf> {
        let model = self.active_model().cloned();
        let busy = self.running(J::Detect).is_some();
        let (mut run, mut cancel) = (None, false);
        kit::section(ui, "Run", |_| {});
        kit::group(ui, |ui| {
            kit::field(ui, "Model", |ui| match &model {
                Some(m) => {
                    ui.label(RichText::new(stem(m)).font(semibold(12.5)).color(TEXT));
                    if let Some(p) = &self.provider {
                        kit::badge(ui, &format!("{}  {p}", ph::CPU), Color32::from_white_alpha(20), Color32::from_gray(210));
                    }
                }
                None => {
                    ui.label(RichText::new("None yet: train one in Train.").size(12.0).color(ORANGE));
                }
            });
            kit::narrow(ui, 460.0, |ui| {
                kit::slider(ui, "Minimum score", "Suggestions below this confidence are dropped", &mut self.p.min_score, 0.1, 0.95, 0.05, 0.5, !busy, |v| format!("{v:.2}"));
            });
            ui.add_space(4.0);
            if let Some(job) = self.running(J::Detect) {
                cancel = progress(ui, job, "Cancel");
            } else {
                let no_model = model.is_none().then_some("No active model: set one in Models.");
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let one = no_model.or(current.is_none().then_some("No image open in the viewer."));
                    if kit::button(ui, ph::CROSSHAIR, "Detect on this image", Kind::Primary, one) {
                        run = current.map(|c| vec![c.clone()]);
                    }
                    let n = self.files.len();
                    let all = no_model.or((n == 0).then_some("No images in the project's folders."));
                    // ponytail: fixed per-image estimate (M-series, CoreML); measure per machine if it's far off elsewhere.
                    let est = duration(n as f32 * SECS_PER_IMAGE + if self.provider.is_none() { FIRST_COMPILE_SECS } else { 0.0 });
                    if kit::button(ui, ph::STACK, &format!("All {n} images  ·  {est}"), Kind::Secondary, all) {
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
                kit::note(ui, ph::INFO, "Nothing to review. Run the model, then accept or reject its boxes in Label mode.", DIM);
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

/// Job progress: status + percent over a thin bar, a `stop` button on the right. True when clicked.
fn progress(ui: &mut Ui, job: &Job, stop: &str) -> bool {
    let mut cancel = false;
    ui.horizontal(|ui| {
        let (r, _) = ui.allocate_exact_size(vec2((ui.available_width() - 100.0).max(120.0), 34.0), Sense::hover());
        let p = ui.painter();
        kit::text(p, pos2(r.left(), r.top() + 10.0), Align2::LEFT_CENTER, &job.status, FontId::proportional(12.0), TEXT, r.width() - 50.0);
        p.text(pos2(r.right(), r.top() + 10.0), Align2::RIGHT_CENTER, format!("{:.0}%", job.progress * 100.0), FontId::proportional(11.0), DIM);
        kit::bar(p, Rect::from_min_size(pos2(r.left(), r.top() + 24.0), vec2(r.width(), 4.0)), job.progress, BLUE);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            cancel = kit::button(ui, ph::STOP, stop, Kind::Secondary, None);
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
