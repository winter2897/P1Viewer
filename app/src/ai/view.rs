//! AI Studio drawing: a glass sheet with a System Settings-style sidebar (project, pages, the
//! project's folders) and one page per section built from cards, rows and stat tiles (`kit`).

use super::kit::{self, Kind, CYAN, DIM, FAINT, GREEN, ORANGE, RED, TEXT};
use super::*;
use crate::app::{glass, semibold, BLUE};
use egui::{pos2, vec2, Align2, Color32, FontId, Rect, RichText, Sense, Stroke, Ui, UiBuilder};
use egui_phosphor::regular as ph;

const PAGES: [(Tab, &str, &str, &str); 2] = [
    (Tab::Train, ph::CHART_LINE_UP, "Train", "Teach a model this project's defects from the images marked done."),
    (Tab::Models, ph::CUBE, "Models", "The model in use runs when you press Suggest or Find in Annotate (N)."),
];

fn stem(p: &Path) -> String {
    p.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// "20261207-0941" (or "-2") -> "7 Dec 2026, 09:41"; anything else unchanged.
fn pretty(name: &str) -> String {
    const M: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let Some(s) = name.get(..13).filter(|s| s.bytes().enumerate().all(|(i, c)| if i == 8 { c == b'-' } else { c.is_ascii_digit() })) else {
        return name.to_string();
    };
    let month = s[4..6].parse::<usize>().ok().and_then(|m| M.get(m.wrapping_sub(1))).copied().unwrap_or("?");
    format!("{} {month} {}, {}:{}", s[6..8].trim_start_matches('0'), &s[..4], &s[9..11], &s[11..13])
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
    /// Draws the studio when open. `dir`: the viewer's folder. Returns an image the viewer should
    /// jump to ("Show"; the studio closes itself then).
    pub fn ui(&mut self, ctx: &egui::Context, dir: Option<&PathBuf>, _current: Option<&PathBuf>) -> Option<PathBuf> {
        self.poll(ctx);
        if !self.open {
            // poll may have changed them (training Done puts its model in use)
            ctx.data_mut(|d| d.insert_persisted(Id::unique(PREFS), self.p.clone()));
            return None;
        }
        self.sync(ctx);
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
            go = self.page(&mut mui, dir);
        });
        self.delete_dialog(ctx);
        let key_a = !ctx.egui_wants_keyboard_input() && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::A));
        if (resp.should_close() && self.confirm_delete.is_none()) || key_a || go.is_some() || self.start_labeling {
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
        // Read-only: projects are created, switched and edited in the Annotate panel.
        let (r, resp) = ui.allocate_exact_size(vec2(width, 20.0), Sense::hover());
        let (name, col) = match &self.project {
            Some(p) => (p.as_str(), Color32::WHITE),
            None => ("No project", DIM),
        };
        kit::text(ui.painter(), pos2(r.left(), r.center().y), Align2::LEFT_CENTER, name, semibold(12.5), col, r.width());
        resp.on_hover_text("Switch or edit projects in Annotate (N)");

        ui.add_space(16.0);
        for (t, icon, name, _) in PAGES {
            let busy = t == Tab::Train && self.running(J::Train).is_some();
            let sel = self.tab == t;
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
                self.tab = t;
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
        let count = if self.scanned.is_none() { "Counting…".to_string() } else { format!("{} images", self.files.len()) };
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

    fn page(&mut self, ui: &mut Ui, dir: Option<&PathBuf>) -> Option<PathBuf> {
        let (_, _, title, sub) = PAGES.iter().copied().find(|s| s.0 == self.tab).unwrap_or(PAGES[0]);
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
        if let Some((m, raw)) = self.msg.clone() {
            ui.add_space(8.0);
            egui::Frame::new().fill(ORANGE.gamma_multiply(0.16)).corner_radius(8).inner_margin(egui::Margin::symmetric(12, 8)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if kit::icon(ui, ph::X, "Dismiss") {
                            self.msg = None;
                        }
                        let l = ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| ui.add(egui::Label::new(RichText::new(format!("{}  {m}", ph::WARNING)).size(12.0).color(ORANGE)).wrap())).inner;
                        if !raw.is_empty() {
                            l.on_hover_text(raw);
                        }
                    });
                });
            });
        }
        self.adopt_banner(ui);
        let mut go = None;
        egui::ScrollArea::vertical().id_salt(("ai_page", self.tab as u8)).auto_shrink([false, false]).show(ui, |ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
            match self.tab {
                Tab::Train => go = self.train_tab(ui, dir),
                Tab::Models => self.models_tab(ui),
            }
            ui.add_space(12.0);
        });
        go
    }

    /// An imported model trained for another project whose classes match the open one: where to add it.
    fn adopt_banner(&mut self, ui: &mut Ui) {
        let (Some((src, proj, exists)), Some(open)) = (self.adopt.clone(), self.project.clone()) else { return };
        let (mut here, mut there, mut dismiss) = (false, false, false);
        ui.add_space(8.0);
        egui::Frame::new().fill(BLUE.gamma_multiply(0.16)).corner_radius(8).inner_margin(egui::Margin::symmetric(12, 8)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            let elsewhere = if exists { "" } else { ", which isn't on this computer" };
            let s = format!("{}  This model was trained for “{proj}”{elsewhere}. Its classes match “{open}”.", ph::INFO);
            ui.add(egui::Label::new(RichText::new(s).size(12.0).color(TEXT)).wrap());
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                here = kit::button(ui, "", &format!("Add to “{open}”"), Kind::Primary, None);
                if exists {
                    there = kit::button(ui, "", &format!("Add to “{proj}”"), Kind::Secondary, None);
                }
                dismiss = kit::button(ui, "", "Cancel", Kind::Secondary, None);
            });
        });
        if here || there {
            self.copy_model(ui.ctx(), src, here.then_some(open));
        }
        if here || there || dismiss {
            self.adopt = None;
        }
    }

    fn no_project(&mut self, ui: &mut Ui, icon: &str) -> bool {
        if self.set.is_some() {
            return false;
        }
        kit::empty(ui, icon, "No project yet", "Create a project and its defect classes in Annotate (N), or import a dataset to train.");
        self.annotate_button(ui);
        ui.add_space(6.0);
        ui.vertical_centered(|ui| {
            if kit::button(ui, ph::FILE_ARROW_UP, "Import dataset…", Kind::Secondary, self.running(J::Pack).map(|_| "Busy…")) {
                self.import_version(ui.ctx());
            }
        });
        true
    }

    /// Centered "Annotate (N)" button: closes the Studio and turns Label mode on.
    fn annotate_button(&mut self, ui: &mut Ui) {
        ui.add_space(8.0);
        ui.vertical_centered(|ui| {
            if kit::button(ui, ph::BOUNDING_BOX, "Open Annotate", Kind::Primary, None) {
                self.start_labeling = true;
            }
        });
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

    // --- Train --------------------------------------------------------------------

    fn train_tab(&mut self, ui: &mut Ui, dir: Option<&PathBuf>) -> Option<PathBuf> {
        self.install_card(ui);
        if self.no_project(ui, ph::CHART_LINE_UP) || (self.versions.is_empty() && self.no_folders(ui, dir)) {
            return None;
        }
        let go = self.ready_card(ui);
        self.train_card(ui);
        let busy = self.running(J::Train).is_some();
        if busy || !self.curve.is_empty() || !self.log.is_empty() {
            self.live(ui);
        }
        self.details(ui, busy);
        go
    }

    /// "Ready?": per class ready / left out, then what blocks training, with numbers and Show.
    fn ready_card(&mut self, ui: &mut Ui) -> Option<PathBuf> {
        let set = self.set.clone().unwrap_or_default();
        let (total, done) = (self.files.len(), self.files.iter().filter(|f| f.done).count());
        let counting = self.scanned.is_none();
        kit::section(ui, "Ready?", |ui| {
            let s = if counting { "Counting images…".to_string() } else { format!("{done} of {total} images done") };
            ui.label(RichText::new(s).size(11.0).color(DIM));
        });
        let mut go = None;
        let mut annotate = false;
        kit::group(ui, |ui| {
            if set.classes.is_empty() {
                ui.horizontal(|ui| {
                    kit::note(ui, ph::INFO, "No defect classes yet: add them in Annotate.", DIM);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| annotate = kit::button(ui, "", "Open Annotate", Kind::Secondary, None));
                });
                return;
            }
            ui.spacing_mut().item_spacing.y = 0.0;
            for (i, c) in set.classes.iter().enumerate() {
                if i > 0 {
                    kit::hairline(ui);
                }
                let n = self.health.done.get(&c.id).copied().unwrap_or(0);
                let open = self.health.open.get(&c.id).copied().unwrap_or(0);
                let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 32.0), Sense::hover());
                let p = ui.painter();
                let ok = n >= MIN_PER_CLASS;
                p.text(pos2(r.left() + 10.0, r.center().y), Align2::CENTER_CENTER, if ok { ph::CHECK_CIRCLE } else { ph::CIRCLE_DASHED }, FontId::proportional(14.0), if ok { GREEN } else { FAINT });
                kit::dot(p, pos2(r.left() + 28.0, r.center().y), c.color);
                let name_w = (r.width() * 0.28).clamp(90.0, 180.0);
                kit::text(p, pos2(r.left() + 40.0, r.center().y), Align2::LEFT_CENTER, &c.name, FontId::proportional(12.5), TEXT, name_w - 8.0);
                let right = r.right() - 4.0;
                let (status, col) = if ok { ("Ready".to_string(), GREEN) } else { (format!("left out · needs {} more", MIN_PER_CLASS - n), DIM) };
                kit::text(p, pos2(right, r.center().y), Align2::RIGHT_CENTER, &status, FontId::proportional(11.5), col, 150.0);
                let count_x = right - 156.0;
                p.text(pos2(count_x, r.center().y), Align2::RIGHT_CENTER, format!("{n} / {MIN_PER_CLASS}"), kit::mono(11.5), TEXT);
                let bar = Rect::from_min_max(pos2(r.left() + 40.0 + name_w, r.center().y - 2.0), pos2(count_x - 76.0, r.center().y + 2.0));
                if bar.width() > 20.0 {
                    kit::bar(p, bar, n as f32 / MIN_PER_CLASS as f32, if ok { GREEN } else { BLUE });
                }
                if open > 0 {
                    resp.on_hover_text(format!("+{open} more in images not marked done yet"));
                }
            }
            // Blockers and warnings, with numbers; "Show" jumps to an example image.
            let mut warn: Vec<(&str, Color32, String, Option<PathBuf>)> = Vec::new();
            if !counting && self.ready().is_empty() {
                warn.push((ph::WARNING, ORANGE, format!("No class has {MIN_PER_CLASS} labels in done images yet: label more, then mark the images done (D)."), None));
            }
            if self.health.more > 0 {
                let first = self.files.iter().find(|f| !f.done && !f.counts.is_empty()).or_else(|| self.files.iter().find(|f| !f.done)).map(|f| f.path.clone());
                let more = self.health.more;
                warn.push((ph::WARNING, ORANGE, format!("Mark {more} more image{} done: some are set aside to check the model.", if more == 1 { "" } else { "s" }), first));
            }
            for id in &self.health.not_in_valid {
                let name = set.class(id).map_or(id.as_str(), |c| c.name.as_str());
                warn.push((ph::WARNING, ORANGE, format!("{name} isn't in any of the images set aside to check the model, so how well it is found can't be measured. Label it in more flights."), None));
            }
            let tiny: usize = self.files.iter().map(|f| f.tiny).sum();
            if tiny > 0 {
                let first = self.files.iter().find(|f| f.tiny > 0).map(|f| f.path.clone());
                warn.push((ph::WARNING, ORANGE, format!("{tiny} box{} smaller than {TINY_PX:.0} px: too small to learn. Draw a little larger, or delete.", if tiny == 1 { " is" } else { "es are" }), first));
            }
            let open: usize = self.health.open.values().sum();
            if open > 0 {
                let first = self.files.iter().find(|f| !f.done && !f.counts.is_empty()).map(|f| f.path.clone());
                warn.push((ph::INFO, DIM, format!("{open} label{} in images not marked done: left out until those images are done.", if open == 1 { " is" } else { "s are" }), first));
            }
            let unknown: Vec<&str> = self.health.done.keys().chain(self.health.open.keys()).filter(|k| set.class(k).is_none()).map(|s| s.as_str()).collect::<BTreeSet<_>>().into_iter().collect();
            if !unknown.is_empty() {
                warn.push((ph::INFO, DIM, format!("Ignored: labels of classes not in this project ({}).", unknown.join(", ")), None));
            }
            if warn.is_empty() && !counting {
                let names: Vec<&str> = self.ready().iter().map(|c| c.name.as_str()).collect();
                warn.push((ph::CHECK_CIRCLE, GREEN, format!("Ready to train {}.", names.join(", ")), None));
            }
            ui.add_space(6.0);
            ui.spacing_mut().item_spacing.y = 6.0;
            for (icon, col, s, file) in &warn {
                kit::hairline(ui);
                ui.add_space(2.0);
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
        if annotate {
            self.start_labeling = true;
        }
        go
    }

    /// "Install training tools" while they are missing (or installing): needs no project or labels.
    fn install_card(&mut self, ui: &mut Ui) {
        let missing = matches!(self.env, Some(train::EnvState::Missing));
        if !missing && self.running(J::Install).is_none() {
            return;
        }
        let (mut start, mut stop) = (false, false);
        kit::group(ui, |ui| {
            if let Some(job) = self.running(J::Install) {
                stop = progress(ui, job, "Cancel");
                return;
            }
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 14.0;
                start = kit::big_button(ui, ph::DOWNLOAD_SIMPLE, "Install training tools", None);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 1.0;
                    ui.label(RichText::new("Needed once to train on this computer").font(semibold(12.5)).color(TEXT));
                    ui.add(egui::Label::new(RichText::new(format!("{}. Keep labelling while it installs.", train::INSTALL_SIZE)).size(11.5).color(DIM)).truncate());
                });
            });
        });
        ui.add_space(8.0);
        if start {
            self.install_tools(ui.ctx());
        }
        if stop {
            self.cancel(J::Install);
        }
    }

    /// The Train button, what it will train, and the last result.
    fn train_card(&mut self, ui: &mut Ui) {
        let set = self.set.clone().unwrap_or_default();
        let ready = self.ready().len();
        let done = self.files.iter().filter(|f| f.done).count();
        let chosen = self.train_on.as_ref().and_then(|p| self.versions.iter().find(|v| &v.path == p)).map(|v| (pretty(&name_of(&v.path)), v.stats.images));
        let blocked = if chosen.is_some() {
            None // a chosen version is trained as it is
        } else if self.scanned.is_none() {
            Some("Counting images…".to_string())
        } else if set.classes.is_empty() {
            Some("Add defect classes in Annotate first.".to_string())
        } else if ready == 0 {
            Some(format!("No class has {MIN_PER_CLASS} labels in done images yet."))
        } else if self.health.more > 0 {
            Some(format!("Mark {} more images done first.", self.health.more))
        } else {
            None
        };
        let env = match &self.env {
            None => Some("Checking the training tools…"),
            Some(train::EnvState::Installing) => Some("Installing the training tools…"),
            Some(train::EnvState::Missing) => Some("Install the training tools first."),
            Some(train::EnvState::Ready { .. }) => None,
        };
        let new = self.since_model().map_or(0, |s| s.new);
        let up_to_date = chosen.is_none() && self.up_to_date();
        let blocked = blocked.or(env.map(String::from)).or_else(|| self.start_point().err().map(|e| format!("Start from: {e}"))).or_else(|| {
            up_to_date.then(|| "Your model already learned from these done images, boxes and rejected suggestions with these settings. Label or review more images, or change Details, then retrain.".to_string())
        });
        let (mut start, mut stop) = (false, false);
        ui.add_space(14.0);
        kit::group(ui, |ui| {
            if let Some(job) = self.running(J::Train) {
                stop = progress(ui, job, "Stop");
            } else {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 14.0;
                    let label = if self.active_model().is_some() { "Retrain" } else { "Train" };
                    start = kit::big_button(ui, ph::PLAY, label, blocked.as_deref());
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        let since = if new > 0 { format!("  ·  {new} new labels since the model in use") } else { String::new() };
                        let what = match &chosen {
                            Some((name, images)) => format!("Dataset {name}  ·  {images} images  (chosen in Details)"),
                            None => format!("{ready} class{}  ·  {done} done images{since}", if ready == 1 { "" } else { "es" }),
                        };
                        ui.label(RichText::new(what).font(semibold(12.5)).color(TEXT));
                        let env = match &self.env {
                            Some(train::EnvState::Ready { device, .. }) => format!("Runs on this computer: {}. Takes from minutes to hours.", device_name(device)),
                            Some(train::EnvState::Missing) => "Needs the training tools: install them above.".to_string(),
                            _ => String::new(),
                        };
                        ui.add(egui::Label::new(RichText::new(env).size(11.5).color(DIM)).truncate());
                    });
                });
            }
            match &self.train_end {
                Some(Ok(m)) => kit::note(ui, ph::CHECK_CIRCLE, m, GREEN),
                Some(Err(e)) => kit::note(ui, ph::X_CIRCLE, e, RED),
                None => {}
            }
        });
        if start {
            self.start_train(ui.ctx());
        }
        if stop {
            self.cancel(J::Train);
        }
    }

    /// One disclosure row; returns the new open state.
    fn disclosure(ui: &mut Ui, open: bool, summary: &str) -> bool {
        let (r, resp) = kit::row(ui, 28.0, false);
        let p = ui.painter();
        p.text(pos2(r.left() + 8.0, r.center().y), Align2::CENTER_CENTER, if open { ph::CARET_DOWN } else { ph::CARET_RIGHT }, FontId::proportional(11.0), DIM);
        p.text(pos2(r.left() + 20.0, r.center().y), Align2::LEFT_CENTER, "Details", semibold(11.5), TEXT);
        kit::text(p, pos2(r.left() + 80.0, r.center().y), Align2::LEFT_CENTER, summary, FontId::proportional(11.0), DIM, r.width() - 90.0);
        open ^ resp.clicked()
    }

    /// Train's "Details": training options and the dataset versions.
    fn details(&mut self, ui: &mut Ui, busy: bool) {
        ui.add_space(10.0);
        let (v, tile) = (self.versions.len(), self.p.tile);
        if train::valid_resolution(&self.p.arch, self.p.res) != self.p.res {
            self.p.res = train::valid_resolution(&self.p.arch, self.p.res); // size changed, or an old pref
        }
        let size = train::size_name(&self.p.arch).to_string();
        let summary = format!("{size}  ·  {} rounds  ·  batch {}  ·  {} px  ·  tile {} px  ·  {v} dataset version{}", self.p.epochs, self.p.batch, self.p.res, self.p.tile, if v == 1 { "" } else { "s" });
        self.details = Self::disclosure(ui, self.details, &summary);
        if !self.details {
            return;
        }
        kit::group(ui, |ui| {
            kit::narrow(ui, 460.0, |ui| {
                let mut e = self.p.epochs as f32;
                kit::slider(ui, "Rounds (epochs)", "Passes over the training images", &mut e, 5.0, 300.0, 5.0, 50.0, !busy, |v| format!("{v:.0}"));
                self.p.epochs = e as u32;
                let mut b = self.p.batch as f32;
                kit::slider(ui, "Batch size", "Lower it if training runs out of GPU memory", &mut b, 1.0, 32.0, 1.0, train::TrainOpts::default().batch as f32, !busy, |v| format!("{v:.0}"));
                self.p.batch = b as u32;
                let resp = kit::field_dropdown(ui, "Model size", &size, !busy).on_hover_text("Larger finds more but trains and runs slower. All sizes offered are Apache-2.0.");
                egui::Popup::menu(&resp).show(|ui| {
                    for (arch, name, res) in train::SIZES {
                        ui.selectable_value(&mut self.p.arch, arch.to_string(), format!("{name}  ·  {res} px base"));
                    }
                });
                let resp = kit::field_dropdown(ui, "Resolution", &format!("{} px", self.p.res), !busy);
                egui::Popup::menu(&resp).show(|ui| {
                    for v in train::resolutions(&self.p.arch) {
                        ui.selectable_value(&mut self.p.res, v, format!("{v} px"));
                    }
                });
                let resp = kit::field_dropdown(ui, "Tile size", &format!("{} px", self.p.tile), !busy);
                egui::Popup::menu(&resp).show(|ui| {
                    for v in [640, 896, 1120, 1344, 1680] {
                        ui.selectable_value(&mut self.p.tile, v, format!("{v} px"));
                    }
                });
                ui.label(RichText::new("Images are cut into tiles at full resolution; keep the resolution equal to the tile size so nothing is downscaled.").size(10.5).color(FAINT));
                self.start_field(ui, busy);
            });
        });
        if self.p.tile != tile {
            self.gen += 1; // the fingerprint Retrain compares depends on it
        }
        self.versions_list(ui, busy);
        self.tools_row(ui, busy);
    }

    /// "Training tools · 1.7 GB · Show in Finder · Remove…" (once installed).
    fn tools_row(&mut self, ui: &mut Ui, busy: bool) {
        let Some(bytes) = self.env_bytes.filter(|&b| b > 0) else { return };
        let installing = matches!(self.env, Some(train::EnvState::Installing)) || self.running(J::Install).is_some();
        let blocked = if busy {
            Some("Wait for training to finish")
        } else if installing {
            Some("Wait for the install to finish")
        } else {
            None
        };
        let (mut show, mut remove) = (false, false);
        kit::section(ui, "Training tools", |ui| {
            remove = kit::button(ui, ph::TRASH, "Remove…", Kind::Secondary, blocked);
            show = kit::button(ui, ph::FOLDER_OPEN, if cfg!(windows) { "Show in Explorer" } else { "Show in Finder" }, Kind::Secondary, None);
            ui.label(RichText::new(format!("{}  ·  Python, PyTorch, RF-DETR. Only needed to train.", size(bytes))).size(11.0).color(DIM));
        });
        if show {
            reveal(&train::env_dir());
        }
        if remove {
            self.confirm_delete = Some(train::env_dir());
        }
    }

    /// Details' "Start from": RF-DETR base, the model in use, or a model file of the same size.
    fn start_field(&mut self, ui: &mut Ui, busy: bool) {
        let in_use = self.active_model().map(|m| pretty(&stem(m)));
        let value = match &self.p.start {
            Start::Coco => "RF-DETR base (COCO)".to_string(),
            Start::InUse => format!("Model in use ({})", in_use.clone().unwrap_or_else(|| "none".into())),
            Start::File { path, .. } => name_of(path),
        };
        let resp = kit::field_dropdown(ui, "Start from", &value, !busy).on_hover_text("Continue from earlier training instead of RF-DETR's general weights. A stopped run of the same settings continues from its checkpoint first.");
        let mut pick = false;
        let in_use_err = self.start_of(&Start::InUse).err();
        egui::Popup::menu(&resp).show(|ui| {
            ui.selectable_value(&mut self.p.start, Start::Coco, "RF-DETR base (COCO)");
            let r = ui.add_enabled_ui(in_use_err.is_none(), |ui| ui.selectable_value(&mut self.p.start, Start::InUse, format!("Model in use{}", in_use.map(|d| format!(" ({d})")).unwrap_or_default())));
            if let Some(e) = &in_use_err {
                r.response.on_disabled_hover_text(e);
            }
            pick = ui.button("Model file…").on_hover_text(".p1model of the same size, or an RF-DETR .pth").clicked();
        });
        if pick {
            self.pick_start();
        }
        if let Err(e) = self.start_point() {
            ui.label(RichText::new(e).size(10.5).color(ORANGE));
        }
    }

    /// Curve, stats and log of the current / last run.
    fn live(&mut self, ui: &mut Ui) {
        kit::section(ui, "Progress", |_| {});
        kit::group(ui, |ui| {
            let last = self.curve.last();
            let epochs = if self.curve.is_empty() { self.p.epochs } else { self.epochs }.max(1);
            kit::tiles(
                ui,
                &[
                    ("Round", last.map_or("—".into(), |c| format!("{} / {epochs}", c.0)), Color32::WHITE),
                    ("Score (so far)", last.and_then(|c| c.2).map_or("—".into(), score), BLUE),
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
        let mut import = false;
        kit::section(ui, "Dataset versions", |ui| {
            import = kit::button(ui, ph::FILE_ARROW_UP, "Import…", Kind::Secondary, (busy || self.running(J::Pack).is_some()).then_some("Busy…"));
            ui.label(RichText::new("Click one to train on it; click again for the current labels").size(11.0).color(DIM));
        });
        if import {
            self.import_version(ui.ctx());
        }
        kit::group(ui, |ui| {
            if self.versions.is_empty() {
                kit::note(ui, ph::INFO, "None yet. Train cuts the done images into tiles and keeps them here.", DIM);
                return;
            }
            ui.spacing_mut().item_spacing.y = 2.0;
            let (mut del, mut show, mut export, mut pick) = (None, None, None, None);
            for (i, v) in self.versions.iter().enumerate() {
                let name = name_of(&v.path);
                let models = self.models.iter().filter(|m| m.meta.as_ref().is_ok_and(|m| m.dataset["version"] == name.as_str())).count();
                let chosen = self.train_on.as_ref() == Some(&v.path);
                let (r, resp) = kit::row(ui, 44.0, chosen);
                if resp.clicked() && !busy {
                    pick = Some(v.path.clone());
                }
                let trash = Rect::from_center_size(pos2(r.right() - 18.0, r.center().y), vec2(26.0, 26.0));
                let exp = trash.translate(vec2(-30.0, 0.0));
                let open = exp.translate(vec2(-30.0, 0.0));
                if self.running(J::Pack).is_none() && crate::adjust::icon_button(ui, exp, ph::EXPORT, "Export… (to train on another computer)").clicked() {
                    export = Some(v.path.clone());
                }
                let reveal_tip = if cfg!(windows) { "Show in Explorer" } else { "Show in Finder" };
                if crate::adjust::icon_button(ui, open, ph::FOLDER_OPEN, reveal_tip).clicked() {
                    show = Some(v.path.clone());
                }
                if !busy && crate::adjust::icon_button(ui, trash, ph::TRASH, &format!("Move to the {TRASH}…")).clicked() {
                    del = Some(v.path.clone());
                }
                let p = ui.painter();
                p.text(pos2(r.left() + 16.0, r.center().y), Align2::CENTER_CENTER, ph::DATABASE, FontId::proportional(16.0), if i == 0 { BLUE } else { DIM });
                let x = r.left() + 34.0;
                let tr = kit::text(p, pos2(x, r.top() + 14.0), Align2::LEFT_CENTER, &pretty(&name), semibold(12.5), TEXT, 220.0);
                if chosen {
                    pill(p, pos2(tr.right() + 8.0, tr.center().y), "Train on this", BLUE);
                } else if i == 0 {
                    pill(p, pos2(tr.right() + 8.0, tr.center().y), "Latest", Color32::from_white_alpha(28));
                }
                let tiles: usize = v.stats.tiles.iter().sum();
                let labels: usize = v.stats.labels.values().sum();
                let labels = if labels > 0 { format!("{labels} labels  ·  ") } else { String::new() };
                let sub = format!("{} images  ·  {labels}{tiles} tiles  ·  {}  ·  tile {} px", v.stats.images, size(v.bytes), v.opts.tile);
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
            if let Some(p) = pick {
                self.train_on = if self.train_on.as_ref() == Some(&p) { None } else { Some(p) };
            }
            if let Some(p) = export {
                self.export_version(ui.ctx(), &p);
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
        kit::section(ui, "", |ui| {
            import = kit::button(ui, ph::FILE_ARROW_UP, "Import…", Kind::Secondary, self.running(J::Pack).map(|_| "Busy…"));
        });
        if import {
            self.import_model(ui.ctx());
        }
        if self.models.is_empty() {
            kit::group(ui, |ui| kit::empty(ui, ph::CUBE, "No model yet", "Label 100 boxes per class, then train one in Train, or Import a .p1model."));
            return;
        }
        let active = self.active_model().cloned();
        let (mut use_it, mut export) = (None, None);
        kit::group(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            for m in &self.models {
                let in_use = active.as_ref() == Some(&m.path);
                let (r, _) = kit::row(ui, 46.0, in_use);
                let trash = Rect::from_center_size(pos2(r.right() - 18.0, r.center().y), vec2(26.0, 26.0));
                let exp = trash.translate(vec2(-30.0, 0.0));
                if self.running(J::Pack).is_none() && crate::adjust::icon_button(ui, exp, ph::EXPORT, "Export…").clicked() {
                    export = Some(m.path.clone());
                }
                if crate::adjust::icon_button(ui, trash, ph::TRASH, &format!("Move to the {TRASH}…")).clicked() {
                    self.confirm_delete = Some(m.path.clone());
                }
                // "In use" tag, or a Use button, right-aligned before the icons.
                let slot = Rect::from_min_max(pos2(exp.left() - 90.0, r.top()), pos2(exp.left() - 8.0, r.bottom()));
                if in_use {
                    let g = ui.painter().layout_no_wrap("In use".into(), semibold(10.5), Color32::WHITE);
                    pill(ui.painter(), pos2(slot.right() - g.size().x - 14.0, slot.center().y), "In use", BLUE);
                } else if m.meta.is_ok() && !self.broken.contains_key(&m.path) {
                    let mut c = ui.new_child(UiBuilder::new().max_rect(slot).layout(egui::Layout::right_to_left(egui::Align::Center)));
                    if kit::button(&mut c, "", "Use", Kind::Secondary, None) {
                        use_it = Some(m.path.clone());
                    }
                }
                let p = ui.painter();
                p.text(pos2(r.left() + 16.0, r.center().y), Align2::CENTER_CENTER, ph::CUBE, FontId::proportional(16.0), if in_use { BLUE } else { DIM });
                let x = r.left() + 34.0;
                let max_w = slot.left() - x - 8.0;
                let broken = self.broken.get(&m.path);
                let (title, sub, col, hover) = match &m.meta {
                    Ok(meta) => {
                        let n = meta.classes.len();
                        let title = if meta.trained_at.len() >= 16 { pretty(&stamp(&meta.trained_at)) } else { stem(&m.path) };
                        let tip = format!("{SCORE_TIP}\n\nmAP50 {:.3}  ·  mAP50-95 {:.3}", meta.metrics.map50, meta.metrics.map50_95);
                        match broken {
                            Some(e) => (title, BROKEN.to_string(), RED, e.clone()),
                            None => (title, format!("{}  ·  {n} class{}  ·  score {}", train::size_name(&meta.arch), if n == 1 { "" } else { "es" }, score(meta.metrics.map50)), DIM, tip),
                        }
                    }
                    Err(e) => (stem(&m.path), BROKEN.to_string(), RED, e.clone()),
                };
                kit::text(p, pos2(x, r.top() + 15.0), Align2::LEFT_CENTER, &title, semibold(12.5), TEXT, max_w);
                let sr = kit::text(p, pos2(x, r.top() + 32.0), Align2::LEFT_CENTER, &sub, FontId::proportional(11.0), col, max_w);
                ui.interact(sr, ui.scope_id().with(("ai_model_tip", &m.path)), Sense::hover()).on_hover_text(hover);
            }
        });
        if let (Some(p), Some(proj)) = (use_it, self.project.clone()) {
            self.p.active_model.insert(proj, p);
        }
        if let Some(src) = export {
            self.export_model(ui.ctx(), &src);
        }
        let Some(meta) = self.models.iter().find(|m| Some(&m.path) == active.as_ref()).and_then(|m| m.meta.as_ref().ok()).cloned() else { return };
        ui.add_space(10.0);
        let ds = meta.dataset["version"].as_str().map_or(String::new(), |v| format!("  ·  dataset {}", pretty(v)));
        self.model_details = Self::disclosure(ui, self.model_details, &format!("model in use: score per class, mAP, tile{ds}"));
        if !self.model_details {
            return;
        }
        kit::tiles(
            ui,
            &[
                ("Score", score(meta.metrics.map50), BLUE),
                ("mAP50", format!("{:.3}", meta.metrics.map50), BLUE),
                ("mAP50-95", format!("{:.3}", meta.metrics.map50_95), CYAN),
                ("Size", train::size_name(&meta.arch).to_string(), Color32::WHITE),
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
                p.text(pos2(r.right() - 2.0, r.center().y), Align2::RIGHT_CENTER, v.map_or("—".into(), score), kit::mono(11.5), TEXT);
                let bar = Rect::from_min_max(pos2(r.left() + 24.0 + name_w, r.center().y - 2.0), pos2(r.right() - 90.0, r.center().y + 2.0));
                kit::bar(p, bar, v.unwrap_or(0.0), BLUE);
            }
            ui.add_space(4.0);
            ui.label(RichText::new(format!("Score per class (mAP50 × 100), on the images set aside to check the model of {}", pretty(&stamp(&meta.trained_at)))).size(10.5).color(FAINT)).on_hover_text(SCORE_TIP);
            let from = match meta.start_from.as_str() {
                "" | "coco" => "RF-DETR base (COCO)".to_string(),
                f => f.to_string(),
            };
            ui.label(RichText::new(format!("{} model, started from {from}", train::size_name(&meta.arch))).size(10.5).color(FAINT));
        });
    }

    fn delete_dialog(&mut self, ctx: &egui::Context) {
        let Some(p) = self.confirm_delete.clone() else { return };
        let (title, body) = if p == train::env_dir() {
            (
                format!("Move the training tools ({}) to the {TRASH}?", size(self.env_bytes.unwrap_or(0))),
                "Projects, labels, datasets and models stay, and Suggest / Find keep working. Training needs them installed again (≈ 1 GB download).".to_string(),
            )
        } else if p.is_dir() {
            (format!("Move dataset version “{}” to the {TRASH}?", pretty(&name_of(&p))), "Models trained from it keep working.".to_string())
        } else {
            (format!("Move model “{}” to the {TRASH}?", stem(&p)), format!("You can put it back from the {TRASH}."))
        };
        let (mut close, mut delete) = (false, false);
        egui::Modal::new(Id::unique("ai_delete")).frame(glass(14).fill(Color32::from_rgb(36, 36, 38)).inner_margin(20).shadow(egui::Shadow { offset: [0, 8], blur: 28, spread: 0, color: Color32::from_black_alpha(140) })).show(ctx, |ui| {
            ui.set_width(340.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new(ph::TRASH).size(20.0).color(RED));
                ui.add(egui::Label::new(RichText::new(title).font(semibold(14.0))).wrap());
            });
            ui.add_space(2.0);
            ui.label(RichText::new(body).size(12.0).color(Color32::from_gray(160)));
            ui.add_space(12.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                delete = kit::button(ui, "", &format!("Move to {TRASH}"), Kind::Danger, None);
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
}

/// Small rounded tag, left edge at `at.x`, centred on `at.y`.
fn pill(p: &egui::Painter, at: egui::Pos2, s: &str, fill: Color32) {
    let g = p.layout_no_wrap(s.into(), semibold(10.0), Color32::WHITE);
    let b = Rect::from_min_size(pos2(at.x, at.y - 8.0), g.size() + vec2(12.0, 4.0));
    p.rect_filled(b, 8.0, fill);
    p.galley(b.center() - g.size() / 2.0, g, Color32::WHITE);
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

/// mAP50 ("Score") / mAP50-95 (left axis, 0–100) and loss ("Error", own scale, right axis) per epoch.
fn chart(ui: &mut Ui, curve: &[(u32, f32, Option<f32>, Option<f32>)], epochs: u32) {
    let h = (ui.available_width() * 0.32).clamp(150.0, 220.0);
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::hover());
    resp.on_hover_text(SCORE_TIP);
    let p = ui.painter_at(rect);
    p.rect_filled(rect, 8.0, Color32::from_black_alpha(70));
    let plot = Rect::from_min_max(rect.min + vec2(40.0, 30.0), rect.max - vec2(44.0, 24.0));
    let small = FontId::proportional(10.0);
    let max_loss = curve.iter().map(|c| c.1).fold(0.0f32, f32::max).max(1e-6);
    for k in 0..=4 {
        let t = k as f32 / 4.0;
        let y = plot.bottom() - plot.height() * t;
        p.hline(plot.x_range(), y, Stroke::new(1.0, Color32::from_white_alpha(if k == 0 { 30 } else { 11 })));
        p.text(pos2(plot.left() - 8.0, y), Align2::RIGHT_CENTER, format!("{:.0}", t * 100.0), small.clone(), DIM);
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
    p.text(pos2(plot.left() - 8.0, rect.top() + 14.0), Align2::RIGHT_CENTER, "score", small.clone(), DIM);
    p.text(pos2(plot.right() + 8.0, rect.top() + 14.0), Align2::LEFT_CENTER, "error", small.clone(), ORANGE.gamma_multiply(0.75));
    // legend
    let mut lx = plot.left();
    // ponytail: plain names; mAP50 / mAP50-95 / loss are what the lines are (hover-free chart)
    for (name, col) in [("Score", BLUE), ("Score, tight boxes", CYAN), ("Error", ORANGE)] {
        p.line_segment([pos2(lx, rect.top() + 14.0), pos2(lx + 14.0, rect.top() + 14.0)], Stroke::new(2.0, col));
        let g = p.layout_no_wrap(name.into(), FontId::proportional(10.5), Color32::from_gray(210));
        let w = g.size().x;
        p.galley(pos2(lx + 20.0, rect.top() + 14.0 - g.size().y / 2.0), g, Color32::WHITE);
        lx += w + 38.0;
    }
    if curve.is_empty() {
        p.text(plot.center(), Align2::CENTER_CENTER, "The model's score appears here after each round", FontId::proportional(12.0), FAINT);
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
