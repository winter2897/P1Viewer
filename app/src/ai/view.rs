//! AI Studio drawing (docs/ux-simplify-ai-annotate.md §3.4): one glass sheet, one column. The
//! Train state card (readiness rows, the project's one sentence and its one button, progress,
//! result), Models, then one "Advanced" disclosure: training settings, training sets, project
//! folders, Import, training tools, log.

use super::*;
use crate::ui::{self, glass, semibold, Kind, BLUE, DIM, FAINT, GREEN, ORANGE, RED, TEXT};
use egui::{pos2, vec2, Align2, Color32, FontId, Rect, RichText, Sense, Stroke, Ui, UiBuilder};
use egui_phosphor::regular as ph;

/// The sheet's one column (no sidebar: the sheet covers less of the photo).
const WIDTH: f32 = 620.0;

fn stem(p: &Path) -> String {
    p.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// A training set's or model's name, "20261207-0941" (or "-2", UTC) -> "7 Dec 2026, 16:41" on
/// this computer's clock; anything else unchanged.
pub(super) fn pretty(name: &str) -> String {
    pretty_in(name, &chrono::Local)
}

fn pretty_in<Tz: chrono::TimeZone>(name: &str, tz: &Tz) -> String
where
    Tz::Offset: std::fmt::Display,
{
    match name.get(..13).and_then(|s| chrono::NaiveDateTime::parse_from_str(s, "%Y%m%d-%H%M").ok()) {
        Some(t) => tz.from_utc_datetime(&t).format("%-d %b %Y, %H:%M").to_string(),
        None => name.to_string(),
    }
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
    /// Draws what is open: the Find panel, or the Train sheet. `dir`: the viewer's folder, `cur`
    /// its open image, `folder` its images. "Show" closes it with `Event::Show`.
    pub fn ui(&mut self, ctx: &egui::Context, dir: Option<&PathBuf>, cur: Option<&Path>, folder: &[PathBuf], right_inset: f32) {
        self.poll(ctx);
        if !self.open {
            // poll may have changed them (a finished training puts its model in use)
            ctx.data_mut(|d| d.insert_persisted(Id::unique(PREFS), self.p.clone()));
            return;
        }
        self.sync(ctx);
        if self.page == Page::Find {
            self.find_panel(ctx, cur, folder, right_inset);
            self.delete_dialog(ctx);
            ctx.data_mut(|d| d.insert_persisted(Id::unique(PREFS), self.p.clone()));
            return;
        }
        let screen = ctx.content_rect();
        // Clear the macOS traffic lights (content runs under the title bar there).
        let margin = if cfg!(target_os = "macos") { 34.0 } else { 16.0 };
        let (w, h) = ((screen.width() - 32.0).min(WIDTH), (screen.height() - 2.0 * margin).min(780.0));
        let shadow = egui::Shadow { offset: [0, 10], blur: 36, spread: 0, color: Color32::from_black_alpha(120) };
        let mut go = None;
        // ponytail: opaque, a large window over the photo reads as noise through 85 % glass
        let resp = egui::Modal::new(Id::unique("ai_studio")).frame(glass(14).fill(Color32::from_rgb(30, 30, 30)).shadow(shadow)).backdrop_color(Color32::from_black_alpha(120)).show(ctx, |ui| {
            let (full, _) = ui.allocate_exact_size(vec2(w, h), Sense::hover());
            let mut ui = ui.new_child(UiBuilder::new().max_rect(full.shrink2(vec2(22.0, 16.0))));
            go = self.page(&mut ui, dir);
        });
        self.delete_dialog(ctx);
        let key_a = !ctx.egui_wants_keyboard_input() && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::A));
        if (resp.should_close() && self.confirm_delete.is_none()) || key_a || go.is_some() {
            self.open = false;
        }
        self.events.extend(go.map(Event::Show));
        ctx.data_mut(|d| d.insert_persisted(Id::unique(PREFS), self.p.clone()));
    }

    fn page(&mut self, ui: &mut Ui, dir: Option<&PathBuf>) -> Option<PathBuf> {
        let (hr, _) = ui.allocate_exact_size(vec2(ui.available_width(), 28.0), Sense::hover());
        let p = ui.painter();
        p.text(pos2(hr.left() + 9.0, hr.center().y), Align2::CENTER_CENTER, ph::GRADUATION_CAP, FontId::proportional(18.0), BLUE);
        let title = self.project.as_ref().map_or("Training".to_string(), |p| format!("Training · {p}"));
        let tr = ui::text(p, pos2(hr.left() + 26.0, hr.center().y), Align2::LEFT_CENTER, &title, semibold(16.0), Color32::WHITE, hr.width() - 64.0);
        ui.interact(tr, ui.scope_id().with("ai_title"), Sense::hover()).on_hover_text("Switch or edit projects in Annotate (N)");
        let close = Rect::from_center_size(pos2(hr.right() - 12.0, hr.center().y), vec2(26.0, 26.0));
        if ui::icon_button(ui, close, ph::X, "Close (A / Esc)").clicked() {
            self.open = false;
        }
        self.banners(ui);
        let mut go = None;
        egui::ScrollArea::vertical().id_salt("ai_page").auto_shrink([false, false]).show(ui, |ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
            ui.set_max_width(ui.available_width() - 10.0); // the scroll bar floats over the right edge
            go = self.train_section(ui);
            self.advanced(ui, dir);
            ui.add_space(12.0);
        });
        go
    }

    /// The Find panel (✦ / A): beside the image, where the Annotate panel would be. The model to
    /// run (the list: Use, export, delete, import), where to run it, then Find with its progress,
    /// time left and Stop, and the last run's result with Review.
    fn find_panel(&mut self, ctx: &egui::Context, cur: Option<&Path>, folder: &[PathBuf], right_inset: f32) {
        let screen = ctx.content_rect();
        // the Annotate panel's width and place (left of Adjustments when that is open)
        let x = screen.right() - crate::adjust::WIDTH - 10.0 - right_inset;
        // as the Annotate panel: under the centred toolbar when it would cover it
        let y = screen.top() + if x < screen.center().x + 160.0 { 96.0 } else { 46.0 };
        let max_h = (screen.bottom() - 116.0 - y).max(180.0);
        egui::Area::new(Id::unique("ai_find")).fixed_pos(pos2(x, y)).order(egui::Order::Foreground).show(ctx, |ui| {
            glass(14).inner_margin(egui::Margin::symmetric(12, 10)).show(ui, |ui| {
                ui.set_width(crate::adjust::WIDTH - 24.0);
                ui.set_max_height(max_h);
                let (hr, _) = ui.allocate_exact_size(vec2(ui.available_width(), 26.0), Sense::hover());
                let p = ui.painter();
                p.text(pos2(hr.left() + 8.0, hr.center().y), Align2::CENTER_CENTER, ph::SPARKLE, FontId::proportional(15.0), BLUE);
                let title = self.project.as_ref().map_or("Detect".to_string(), |p| format!("Detect · {p}"));
                ui::text(p, pos2(hr.left() + 22.0, hr.center().y), Align2::LEFT_CENTER, &title, semibold(13.0), Color32::WHITE, hr.width() - 56.0);
                if ui::icon_button(ui, Rect::from_center_size(pos2(hr.right() - 10.0, hr.center().y), vec2(24.0, 24.0)), ph::X, "Close (A)").clicked() {
                    self.open = false;
                }
                self.banners(ui);
                egui::ScrollArea::vertical().id_salt("ai_find_page").auto_shrink([false, true]).max_height(max_h - 40.0).show(ui, |ui| {
                    ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
                    ui.set_max_width(ui.available_width() - 6.0);
                    self.find_page(ui, cur, folder);
                });
            });
        });
    }

    fn find_page(&mut self, ui: &mut Ui, cur: Option<&Path>, folder: &[PathBuf]) {
        if self.project.is_none() {
            ui::note(ui, ph::INFO, "Import a model, or train one in Annotate.", DIM);
            ui.horizontal(|ui| {
                if ui::button(ui, ph::FILE_ARROW_UP, "Import model…", Kind::Primary, self.running(J::Pack).map(|_| "Busy…")) {
                    self.import(ui.ctx());
                }
                if ui::button(ui, ph::BOUNDING_BOX, "Open Annotate", Kind::Secondary, None) {
                    self.events.push(Event::StartLabelling);
                }
            });
            return;
        }
        let mut import = false;
        ui::heading(ui, "Model", |ui| {
            import = ui::button(ui, ph::FILE_ARROW_UP, "Import…", Kind::Secondary, self.running(J::Pack).map(|_| "Busy…"));
        });
        if import {
            self.import(ui.ctx());
        }
        self.models_section(ui);
        if self.active_model().is_none() {
            if ui::button(ui, ph::BOUNDING_BOX, "Open Annotate", Kind::Secondary, None) {
                self.events.push(Event::StartLabelling);
            }
            return;
        }
        // where to run it
        let todo: Vec<PathBuf> = folder.iter().filter(|f| !self.index.get(f).is_some_and(|s| s.done)).cloned().collect();
        ui::heading(ui, "Run on", |_| {});
        let finding = self.running(J::Detect).map(|j| j.progress);
        ui::group(ui, |ui| {
            ui.add_enabled_ui(finding.is_none(), |ui| {
                let all = format!("Folder · {} · ≈ {}", plural(todo.len(), "image"), status::duration(self.find_secs(todo.len())));
                ui.radio_value(&mut self.one_image, false, RichText::new(all).size(12.0).color(TEXT)).on_hover_text("This folder's images not marked done (done images keep their labels)");
                ui.radio_value(&mut self.one_image, true, RichText::new("This image").size(12.0).color(TEXT));
            });
            // the Annotate list's slider: the value lives in the project, the viewer saves it (Event::MinScore)
            let mut v = self.index.min;
            ui::slider(ui, "Confidence", "Hide suggestions with a lower confidence (saved in the project)", &mut v, 0.05..=0.95, notes::DEFAULT_MIN_SCORE, 0.05, true, 4.0, None, |v| format!("≥ {:.0}%", v * 100.0));
            if v != self.index.min {
                self.events.push(Event::MinScore(v));
            }
        });
        ui.add_space(2.0);
        if let Some(p) = finding {
            // "Detecting… 54 % · ≈ 3 min left", the same sentence the Annotate bar shows
            let st = self.state();
            if progress(ui, &st.sentence, p, "Stop") {
                self.cancel(J::Detect);
            }
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(300));
            return;
        }
        let files = if self.one_image { cur.map(|c| vec![c.to_path_buf()]).unwrap_or_default() } else { todo };
        let blocked = if files.is_empty() { Some(if self.one_image { "Open an image first" } else { "No images left to check in this folder" }) } else { None };
        if ui::big_button(ui, ph::SPARKLE, "Detect", blocked) {
            self.ran_folder = !self.one_image;
            let r = if self.one_image { self.suggest(ui.ctx(), &files[0]) } else { self.find(ui.ctx(), files) };
            if let Err(e) = r {
                self.find_end = Some(Err(format!("{e}.")));
            }
        }
        match self.find_end.clone() {
            Some(Ok(s)) => {
                ui::note(ui, ph::CHECK_CIRCLE, &s, GREEN);
                // ponytail: count via the message, it's ours (`run_detect`)
                if !s.starts_with("Found 0 ") && ui::button(ui, ph::CHECKS, "Review", Kind::Primary, None) {
                    self.events.push(Event::Review(self.ran_folder));
                }
            }
            Some(Err(e)) => ui::note(ui, ph::X_CIRCLE, &e, RED),
            None => {}
        }
    }

    /// The banner (an import that needs attention) and the "which project?" question of an imported model.
    fn banners(&mut self, ui: &mut Ui) {
        if let Some((m, raw)) = self.msg.clone() {
            ui.add_space(8.0);
            egui::Frame::new().fill(ORANGE.gamma_multiply(0.16)).corner_radius(8).inner_margin(egui::Margin::symmetric(12, 8)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui::icon(ui, ph::X, "Dismiss") {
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
                here = ui::button(ui, "", &format!("Add to “{open}”"), Kind::Primary, None);
                if exists {
                    there = ui::button(ui, "", &format!("Add to “{proj}”"), Kind::Secondary, None);
                }
                dismiss = ui::button(ui, "", "Cancel", Kind::Secondary, None);
            });
        });
        if here || there {
            self.copy_model(ui.ctx(), src, here.then_some(open));
        }
        if here || there || dismiss {
            self.adopt = None;
        }
    }

    // --- Train --------------------------------------------------------------------

    /// The state card: each class's labels in done images against the `MIN_PER_CLASS` it needs, the project's
    /// one sentence (`status`, as the Annotate panel says it) and its one button, the running
    /// job, the last run's result, then notes that don't block training.
    fn train_section(&mut self, ui: &mut Ui) -> Option<PathBuf> {
        let st = self.state();
        let done = self.index.project_images().filter(|(_, s)| s.done).count();
        let count = (self.set.is_some() && self.scanned.is_some()).then(|| format!("{done} of {} images done", self.index.files.len()));
        ui::heading(ui, "Train", |ui| {
            if let Some(c) = count {
                ui.label(RichText::new(c).size(11.0).color(DIM));
            }
        });
        let mut go = None;
        ui::group(ui, |ui| {
            if self.class_rows(ui) {
                ui.add_space(2.0);
                ui::hairline(ui);
                ui.add_space(4.0);
            }
            ui.add(egui::Label::new(RichText::new(&st.sentence).font(semibold(13.0)).color(TEXT)).wrap());
            if let Some(e) = &st.extra {
                ui.add(egui::Label::new(RichText::new(e).size(11.5).color(DIM)).wrap());
            }
            ui.add_space(4.0);
            go = self.state_action(ui, &st);
            match &self.train_end {
                Some(Ok((head, weak))) => {
                    ui.add_space(2.0);
                    ui::note(ui, ph::CHECK_CIRCLE, head, GREEN);
                    if let Some(w) = weak {
                        ui.label(RichText::new(w).size(11.5).color(DIM));
                    }
                }
                Some(Err(e)) => ui::note(ui, ph::X_CIRCLE, e, RED),
                None => {}
            }
            go = self.warnings(ui).or(go.take());
        });
        go
    }

    /// One row per class: ✓, colour, name, bar, n / `MIN_PER_CLASS` (hover: labels in images not done yet).
    /// False when the project has no classes.
    fn class_rows(&self, ui: &mut Ui) -> bool {
        let Some(set) = self.set.as_ref().filter(|s| !s.classes.is_empty()) else { return false };
        ui.spacing_mut().item_spacing.y = 0.0;
        for c in &set.classes {
            let n = self.health.done.get(&c.id).copied().unwrap_or(0);
            let open = self.health.open.get(&c.id).copied().unwrap_or(0);
            let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 28.0), Sense::hover());
            let p = ui.painter();
            let ok = n >= MIN_PER_CLASS;
            p.text(pos2(r.left() + 8.0, r.center().y), Align2::CENTER_CENTER, if ok { ph::CHECK_CIRCLE } else { ph::CIRCLE_DASHED }, FontId::proportional(14.0), if ok { GREEN } else { FAINT });
            ui::dot(p, pos2(r.left() + 26.0, r.center().y), c.color);
            let name_w = (r.width() * 0.32).clamp(90.0, 190.0);
            ui::text(p, pos2(r.left() + 38.0, r.center().y), Align2::LEFT_CENTER, &c.name, FontId::proportional(12.5), TEXT, name_w - 8.0);
            let count_x = r.right() - 4.0;
            p.text(pos2(count_x, r.center().y), Align2::RIGHT_CENTER, format!("{n} / {MIN_PER_CLASS}"), ui::mono(11.5), TEXT);
            let bar = Rect::from_min_max(pos2(r.left() + 38.0 + name_w, r.center().y - 2.0), pos2(count_x - 80.0, r.center().y + 2.0));
            if bar.width() > 20.0 {
                ui::bar(p, bar, n as f32 / MIN_PER_CLASS as f32, if ok { GREEN } else { BLUE });
            }
            if open > 0 {
                resp.on_hover_text(format!("+{open} more in images not done yet"));
            }
        }
        ui.spacing_mut().item_spacing.y = 6.0;
        true
    }

    /// The card's one button, mapped from `status`'s `Action` (the Studio column of the table in
    /// `ai/status.rs`); a running job shows its progress and Stop instead.
    fn state_action(&mut self, ui: &mut Ui, st: &Status) -> Option<PathBuf> {
        if let Some(job) = self.running(J::Train) {
            let (p, status) = (job.progress, job.status.clone());
            let text = self.curve.last().and_then(|c| c.1).map_or(status, |q| format!("quality so far {}", quality(q)));
            if progress(ui, &text, p, "Stop") {
                self.cancel(J::Train);
            }
            chart(ui, &self.curve, self.epochs.max(1));
            self.log_ui(ui);
            return None;
        }
        for (j, stop) in [(J::Install, "Cancel"), (J::Detect, "Stop")] {
            if let Some(job) = self.running(j) {
                let (p, text) = (job.progress, job.status.clone());
                if progress(ui, &text, p, stop) {
                    self.cancel(j);
                }
                return None;
            }
        }
        let ready = matches!(self.env, Some(train::EnvState::Ready { .. }));
        let mut go = None;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 12.0;
            match &st.action {
                Action::NewProject | Action::AddClasses => {
                    if ui::big_button(ui, ph::BOUNDING_BOX, "Open Annotate", None) {
                        self.events.push(Event::StartLabelling);
                        self.open = false;
                    }
                }
                Action::ShowImage(p) => {
                    if ui::big_button(ui, ph::IMAGE, "Show", None) {
                        go = Some(p.clone());
                    }
                }
                Action::InstallTools => {
                    if ui::big_button(ui, ph::DOWNLOAD_SIMPLE, "Install training tools", None) {
                        self.install_tools(ui.ctx());
                    }
                    ui.label(RichText::new(format!("{}, once. Keep labelling.", train::INSTALL_SIZE)).size(11.5).color(DIM));
                }
                Action::InstallAndTrain => {
                    if ui::big_button(ui, ph::DOWNLOAD_SIMPLE, "Install tools & train", None) {
                        self.train_after = true;
                        self.install_tools(ui.ctx());
                    }
                }
                Action::Train | Action::TrainAgain => {
                    if ui::big_button(ui, ph::PLAY, "Train", if self.running(J::Cut).is_some() { Some("Wait for the training set to finish") } else { (!self.can_train()).then_some("Nothing new to train on") }) {
                        self.start_train(ui.ctx());
                    }
                }
                // A model, small changes since: Train stays possible, but it isn't the next step.
                _ if self.active_model().is_some() && ready && self.can_train() && ui::button(ui, ph::PLAY, "Train", Kind::Secondary, None) => self.start_train(ui.ctx()),
                _ => {}
            }
        });
        go
    }

    /// Notes that don't block training; "Show" jumps to an example image.
    fn warnings(&self, ui: &mut Ui) -> Option<PathBuf> {
        let set = self.set.as_ref()?;
        let mut warn: Vec<(&str, Color32, String, Option<PathBuf>)> = Vec::new();
        for id in &self.health.not_in_valid {
            let name = set.class(id).map_or(id.as_str(), |c| c.name.as_str());
            warn.push((ph::WARNING, ORANGE, format!("{name} isn't in any of the images kept aside to test the model, so its quality can't be measured. Label it in more flights."), None));
        }
        let tiny: usize = self.tiny.values().sum();
        if tiny > 0 {
            let first = self.index.files.iter().find(|f| self.tiny.get(*f).is_some_and(|&n| n > 0)).cloned();
            warn.push((ph::WARNING, ORANGE, format!("{tiny} box{} smaller than {TINY_PX:.0} px: too small to learn. Draw a little larger, or delete.", if tiny == 1 { " is" } else { "es are" }), first));
        }
        let unknown: BTreeSet<&str> = self.health.done.keys().chain(self.health.open.keys()).filter(|k| set.class(k).is_none()).map(|s| s.as_str()).collect();
        if !unknown.is_empty() {
            warn.push((ph::INFO, DIM, format!("Ignored: labels of classes not in this project ({}).", unknown.into_iter().collect::<Vec<_>>().join(", ")), None));
        }
        let mut go = None;
        for (icon, col, s, file) in &warn {
            ui.add_space(2.0);
            ui::hairline(ui);
            ui.add_space(2.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new(*icon).size(14.0).color(*col));
                let w = ui.available_width() - if file.is_some() { 70.0 } else { 0.0 };
                ui.allocate_ui_with_layout(vec2(w, 0.0), egui::Layout::top_down(egui::Align::Min), |ui| {
                    ui.add(egui::Label::new(RichText::new(s).size(11.5).color(TEXT)).wrap());
                });
                if let Some(f) = file {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui::button(ui, "", "Show", Kind::Secondary, None) {
                            go = Some(f.clone());
                        }
                    });
                }
            });
        }
        go
    }

    /// "Show log ▸" and, open, the last lines of the training log.
    fn log_ui(&mut self, ui: &mut Ui) {
        self.show_log = Self::disclosure(ui, self.show_log, if self.show_log { "Hide log" } else { "Show log" });
        if !self.show_log {
            return;
        }
        egui::Frame::new().fill(Color32::from_black_alpha(80)).corner_radius(8).inner_margin(egui::Margin::symmetric(10, 8)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            egui::ScrollArea::vertical().id_salt("ai_log").max_height(96.0).auto_shrink([false, true]).stick_to_bottom(true).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                if self.log.is_empty() {
                    ui.label(RichText::new("The training log appears here.").font(ui::mono(11.0)).color(FAINT));
                }
                for l in &self.log {
                    ui.add(egui::Label::new(RichText::new(l).font(ui::mono(11.0)).color(Color32::from_gray(190))).truncate());
                }
            });
        });
    }

    /// One disclosure row; returns the new open state.
    fn disclosure(ui: &mut Ui, open: bool, title: &str) -> bool {
        let (r, resp) = ui::row(ui, 28.0, false);
        let p = ui.painter();
        p.text(pos2(r.left() + 8.0, r.center().y), Align2::CENTER_CENTER, if open { ph::CARET_DOWN } else { ph::CARET_RIGHT }, FontId::proportional(11.0), DIM);
        p.text(pos2(r.left() + 20.0, r.center().y), Align2::LEFT_CENTER, title, semibold(11.5), TEXT);
        open ^ resp.clicked()
    }

    // --- Models -------------------------------------------------------------------

    /// One row per model: date, quality, classes, In use / Use, export, delete; a click shows its
    /// quality per class.
    fn models_section(&mut self, ui: &mut Ui) {
        if self.project.is_none() {
            return;
        }
        if self.models.is_empty() {
            ui::group(ui, |ui| ui::note(ui, ph::INFO, "No model yet: import one, or train one in Annotate.", DIM));
            return;
        }
        let active = self.active_model().cloned();
        let (mut use_it, mut export, mut del, mut toggle) = (None, None, None, None);
        ui::group(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            for m in &self.models {
                let in_use = active.as_ref() == Some(&m.path);
                let open = self.model_open.as_ref() == Some(&m.path);
                let (r, resp) = ui::row(ui, 40.0, open);
                if resp.on_hover_text("Details, export, delete").clicked() {
                    toggle = Some(m.path.clone());
                }
                // right: a blue check on the model in use, else Use (export / delete: in the details)
                let slot = Rect::from_min_max(pos2(r.right() - 58.0, r.top()), pos2(r.right() - 6.0, r.bottom()));
                if in_use {
                    let at = Rect::from_center_size(pos2(r.right() - 18.0, r.center().y), vec2(22.0, 22.0));
                    ui.painter().text(at.center(), Align2::CENTER_CENTER, ph::CHECK_CIRCLE, FontId::proportional(16.0), BLUE);
                    ui.interact(at, ui.scope_id().with(("ai_in_use", &m.path)), Sense::hover()).on_hover_text("In use");
                } else if m.meta.is_ok() && !self.broken.contains_key(&m.path) {
                    let mut c = ui.new_child(UiBuilder::new().max_rect(slot).layout(egui::Layout::right_to_left(egui::Align::Center)));
                    if ui::button(&mut c, "", "Use", Kind::Secondary, None) {
                        use_it = Some(m.path.clone());
                    }
                }
                let p = ui.painter();
                p.text(pos2(r.left() + 8.0, r.center().y), Align2::CENTER_CENTER, if open { ph::CARET_DOWN } else { ph::CARET_RIGHT }, FontId::proportional(10.0), DIM);
                p.text(pos2(r.left() + 26.0, r.center().y), Align2::CENTER_CENTER, ph::CUBE, FontId::proportional(15.0), if in_use { BLUE } else { DIM });
                let x = r.left() + 42.0;
                let (title, sub, col, hover) = match (&m.meta, self.broken.get(&m.path)) {
                    (Ok(meta), None) => {
                        let n = meta.classes.len();
                        let title = if meta.trained_at.len() >= 16 { pretty(&stamp(&meta.trained_at)) } else { stem(&m.path) };
                        let tip = format!("{QUALITY_TIP}\n\nmAP50 {:.3}  ·  mAP50-95 {:.3}", meta.metrics.map50, meta.metrics.map50_95);
                        (title, format!("quality {} · {}", quality(meta.metrics.map50), plural_class(n)), DIM, tip)
                    }
                    (Ok(meta), Some(e)) => (pretty(&stamp(&meta.trained_at)), BROKEN.to_string(), RED, e.clone()),
                    (Err(e), _) => (stem(&m.path), BROKEN.to_string(), RED, e.clone()),
                };
                // two lines: the panel is narrow
                ui::text(p, pos2(x, r.center().y - 8.0), Align2::LEFT_CENTER, &title, semibold(12.5), TEXT, slot.left() - x - 8.0);
                let sr = ui::text(p, pos2(x, r.center().y + 9.0), Align2::LEFT_CENTER, &sub, FontId::proportional(11.0), col, slot.left() - x - 8.0);
                ui.interact(sr, ui.scope_id().with(("ai_model_tip", &m.path)), Sense::hover()).on_hover_text(hover);
                if open {
                    if let Ok(meta) = &m.meta {
                        per_class(ui, meta);
                    }
                    ui.horizontal(|ui| {
                        ui.add_space(26.0);
                        if ui::button(ui, ph::EXPORT, "Export…", Kind::Secondary, self.running(J::Pack).map(|_| "Busy…")) {
                            export = Some(m.path.clone());
                        }
                        if ui::button(ui, ph::TRASH, "Delete…", Kind::Secondary, None) {
                            del = Some(m.path.clone());
                        }
                    });
                    ui.add_space(6.0);
                }
            }
        });
        if let Some(p) = toggle {
            self.model_open = if self.model_open.as_ref() == Some(&p) { None } else { Some(p) };
        }
        if let (Some(p), Some(proj)) = (use_it, self.project.clone()) {
            self.p.active_model.insert(proj, p);
        }
        if let Some(src) = export {
            self.export_model(ui.ctx(), &src);
        }
        if del.is_some() {
            self.confirm_delete = del;
        }
    }

    // --- Advanced -----------------------------------------------------------------

    /// Closed by default: training settings, training sets, project folders, Import, the
    /// training tools and the log.
    fn advanced(&mut self, ui: &mut Ui, dir: Option<&PathBuf>) {
        ui.add_space(10.0);
        self.details = Self::disclosure(ui, self.details, "Advanced");
        if !self.details {
            return;
        }
        let busy = self.running(J::Train).is_some();
        let summary = self.hw.as_ref().map_or("Checking this computer…", |h| h.summary.as_str()).to_string();
        ui::heading(ui, "Training", |ui| {
            ui.label(RichText::new(summary).size(11.0).color(DIM)); // what `train::hardware` found
        });
        match self.hw.as_ref().and_then(|h| h.why.clone()) {
            Some(why) => ui::note(ui, ph::INFO, &format!("This computer can't train: {why}. Export a training set below to train on another computer, then import its model."), DIM),
            None => self.settings(ui, busy),
        }
        if self.project.is_some() {
            self.versions_list(ui, busy);
            self.folders_list(ui, dir);
        }
        let mut import = false;
        ui::heading(ui, "Move to another computer", |ui| {
            let blocked = if busy { Some("Wait for training to finish") } else { self.running(J::Pack).map(|_| "Busy…") };
            import = ui::button(ui, ph::FILE_ARROW_UP, "Import…", Kind::Secondary, blocked);
            ui.label(RichText::new("a model (.p1model) or a training set (.p1dataset)").size(11.0).color(DIM));
        });
        if import {
            self.import(ui.ctx());
        }
        ui.label(RichText::new(format!("Export one with {} on its row.", ph::EXPORT)).size(11.0).color(FAINT));
        self.tools_row(ui, busy);
        if !busy {
            ui.add_space(8.0);
            self.log_ui(ui);
        }
    }

    /// Rounds, Model size, Tile, Batch, Start from (global, not per project), under `advanced`'s "Training" heading.
    fn settings(&mut self, ui: &mut Ui, busy: bool) {
        let tile = self.p.tile;
        let size = train::size_name(&self.p.arch).to_string();
        ui::group(ui, |ui| {
            ui::narrow(ui, 460.0, |ui| {
                let mut e = self.p.epochs as f32;
                ui::slider(ui, "Rounds", "Passes over the training images", &mut e, 5.0..=300.0, 50.0, 5.0, !busy, 2.0, None, |v| format!("{v:.0}"));
                self.p.epochs = e as u32;
                let resp = ui::field_dropdown(ui, "Model size", &size, !busy).on_hover_text("Larger finds more but trains and runs slower. All sizes offered are Apache-2.0.");
                egui::Popup::menu(&resp).show(|ui| {
                    for (arch, name, _) in train::SIZES {
                        ui.selectable_value(&mut self.p.arch, arch.to_string(), name);
                    }
                });
                // The resolution follows the tile (`resolution`): no control of its own.
                let res = resolution(&self.p.arch, self.p.tile);
                let value = if res == self.p.tile { format!("{res} px") } else { format!("{} px  ·  trains at {res} px", self.p.tile) };
                let resp = ui::field_dropdown(ui, "Tile", &value, !busy).on_hover_text("Images are cut into tiles of this size at full resolution; training uses the nearest resolution the model size supports.");
                egui::Popup::menu(&resp).show(|ui| {
                    for v in [640, 896, 1120, 1344, 1680] {
                        ui.selectable_value(&mut self.p.tile, v, format!("{v} px"));
                    }
                });
                let mut b = self.p.batch as f32;
                ui::slider(ui, "Batch", "Lower it if training runs out of GPU memory", &mut b, 1.0..=32.0, train::TrainOpts::default().batch as f32, 1.0, !busy, 2.0, None, |v| format!("{v:.0}"));
                self.p.batch = b as u32;
                self.start_field(ui, busy);
            });
        });
        if self.p.tile != tile {
            self.gen += 1; // the fingerprint Train compares depends on it
        }
    }

    /// "Training tools · 1.7 GB · runs on … · Show in Finder · Remove…" (once installed).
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
        ui::heading(ui, "Training tools", |ui| {
            remove = ui::button(ui, ph::TRASH, "Remove…", Kind::Secondary, blocked);
            show = ui::button(ui, ph::FOLDER_OPEN, if cfg!(windows) { "Show in Explorer" } else { "Show in Finder" }, Kind::Secondary, None);
        });
        // Own line under the heading: beside the buttons it overran the title on narrow panels.
        let device = match &self.env {
            Some(train::EnvState::Ready { device, .. }) => format!("  ·  runs on {}", device_name(device)),
            _ => String::new(),
        };
        ui.label(RichText::new(format!("{}  ·  Python, PyTorch, RF-DETR{device}", size(bytes))).size(11.0).color(DIM));
        if show {
            reveal(&train::env_dir());
        }
        if remove {
            self.confirm_delete = Some(train::env_dir());
        }
    }

    /// Advanced's "Start from": RF-DETR base, the model in use, or a model file of the same size.
    fn start_field(&mut self, ui: &mut Ui, busy: bool) {
        let in_use = self.active_model().map(|m| pretty(&stem(m)));
        let value = match &self.p.start {
            Start::Coco => "RF-DETR base (COCO)".to_string(),
            Start::InUse => format!("Model in use ({})", in_use.clone().unwrap_or_else(|| "none".into())),
            Start::File { path, .. } => name_of(path),
        };
        let resp = ui::field_dropdown(ui, "Start from", &value, !busy).on_hover_text("Continue from earlier training instead of RF-DETR's general weights. A stopped run of the same settings continues from its checkpoint first.");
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

    /// Training sets (dataset versions): "Export training set…" (any computer), and per row
    /// export, delete, and "Train on this once".
    fn versions_list(&mut self, ui: &mut Ui, busy: bool) {
        let mut cut = false;
        let blocked = self.cut_blocked();
        ui::heading(ui, "Training sets", |ui| {
            if self.running(J::Cut).is_none() {
                cut = ui::button(ui, ph::EXPORT, "Export training set…", Kind::Secondary, blocked.as_deref().or(self.running(J::Pack).map(|_| "Busy…")));
                ui.label(RichText::new(format!("done images in {} px tiles, to train on another computer", self.p.tile)).size(11.0).color(DIM));
            }
        });
        if cut {
            self.cut(ui.ctx());
        }
        ui::group(ui, |ui| {
            if let Some(job) = self.running(J::Cut) {
                let (p, text) = (job.progress, job.status.clone());
                if progress(ui, &text, p, "Stop") {
                    self.cancel(J::Cut);
                }
            }
            if self.versions.is_empty() {
                ui::note(ui, ph::INFO, "None yet. Train, or Export training set…, cuts the done images into tiles and keeps them here.", DIM);
                return;
            }
            ui.spacing_mut().item_spacing.y = 2.0;
            let (mut del, mut export, mut pick) = (None, None, None);
            let cant = self.hw.as_ref().is_none_or(|h| h.why.is_some());
            for (i, v) in self.versions.iter().enumerate() {
                let name = name_of(&v.path);
                let models = self.models.iter().filter(|m| m.meta.as_ref().is_ok_and(|m| m.dataset["version"] == name.as_str())).count();
                let chosen = self.train_on.as_ref() == Some(&v.path);
                let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 44.0), Sense::hover());
                if chosen {
                    ui.painter().rect_filled(r, 7.0, Color32::from_white_alpha(20));
                }
                let trash = Rect::from_center_size(pos2(r.right() - 16.0, r.center().y), vec2(26.0, 26.0));
                let exp = trash.translate(vec2(-30.0, 0.0));
                if self.running(J::Pack).is_none() && ui::icon_button(ui, exp, ph::EXPORT, "Export… (to train on another computer)").clicked() {
                    export = Some(v.path.clone());
                }
                if !busy && ui::icon_button(ui, trash, ph::TRASH, "Delete…").clicked() {
                    del = Some(v.path.clone());
                }
                let slot = Rect::from_min_max(pos2(exp.left() - 150.0, r.top()), pos2(exp.left() - 8.0, r.bottom()));
                let mut c = ui.new_child(UiBuilder::new().max_rect(slot).layout(egui::Layout::right_to_left(egui::Align::Center)));
                let label = if chosen { "Undo" } else { "Train on this once" };
                let blocked = if busy { Some("Wait for training to finish") } else { cant.then_some("This computer can't train") };
                if ui::button(&mut c, "", label, Kind::Secondary, blocked) {
                    pick = Some(v.path.clone());
                }
                let p = ui.painter();
                p.text(pos2(r.left() + 14.0, r.center().y), Align2::CENTER_CENTER, ph::DATABASE, FontId::proportional(16.0), if chosen { BLUE } else { DIM });
                let x = r.left() + 32.0;
                let max_w = slot.left() - x - 8.0;
                let tr = ui::text(p, pos2(x, r.top() + 14.0), Align2::LEFT_CENTER, &pretty(&name), semibold(12.5), TEXT, max_w - 60.0);
                if chosen {
                    ui::tag(p, pos2(tr.right() + 8.0, tr.center().y), "Chosen", BLUE);
                } else if i == 0 {
                    ui::tag(p, pos2(tr.right() + 8.0, tr.center().y), "Latest", Color32::from_white_alpha(28));
                }
                let labels: usize = v.stats.labels.values().sum();
                let labels = if labels > 0 { format!("{labels} labels  ·  ") } else { String::new() };
                let m = match models {
                    0 => "no model".to_string(),
                    1 => "1 model".to_string(),
                    n => format!("{n} models"),
                };
                let sub = format!("{} images  ·  {labels}{}  ·  tile {} px  ·  {m}", v.stats.images, size(v.bytes), v.opts.tile);
                ui::text(p, pos2(x, r.top() + 31.0), Align2::LEFT_CENTER, &sub, FontId::proportional(11.0), DIM, max_w);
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

    /// The project's folders: remove (✕), add one, or the folder open in the viewer.
    fn folders_list(&mut self, ui: &mut Ui, dir: Option<&PathBuf>) {
        let folders = self.folders();
        let (mut add, mut rm) = (None, None);
        ui::heading(ui, "Project folders", |ui| {
            if ui::button(ui, ph::FOLDER_PLUS, "Add folder…", Kind::Secondary, None) {
                add = rfd::FileDialog::new().pick_folder();
            }
            if let Some(d) = dir.filter(|d| !folders.iter().any(|f| std::fs::canonicalize(d).is_ok_and(|c| &c == f))) {
                if ui::button(ui, ph::FOLDER_SIMPLE_PLUS, &format!("Add “{}”", name_of(d)), Kind::Secondary, None) {
                    add = Some(d.clone());
                }
            }
        });
        ui::group(ui, |ui| {
            if folders.is_empty() {
                ui::note(ui, ph::INFO, "None yet. A folder joins the project when you label or mark an image done in it.", DIM);
            }
            ui.spacing_mut().item_spacing.y = 0.0;
            for f in &folders {
                ui.horizontal(|ui| {
                    if ui::icon(ui, ph::X, "Remove from the project (labels stay)") {
                        rm = Some(f.clone());
                    }
                    ui.label(RichText::new(name_of(f)).font(semibold(12.0)).color(TEXT));
                    let parent = f.parent().map(|p| p.display().to_string()).unwrap_or_default();
                    ui.add(egui::Label::new(RichText::new(parent).size(11.0).color(DIM)).truncate()).on_hover_text(f.display().to_string());
                });
            }
        });
        if let Some(d) = add {
            self.add_folder(&d);
        }
        if let Some(d) = rm {
            self.remove_folder(&d);
        }
    }

    fn delete_dialog(&mut self, ctx: &egui::Context) {
        let Some(p) = self.confirm_delete.clone() else { return };
        let (title, body) = if p == train::env_dir() {
            (
                format!("Remove the training tools ({})?", size(self.env_bytes.unwrap_or(0))),
                format!("They go to the {TRASH}. Projects, labels, training sets and models stay, and Detect keeps working. Training needs them installed again (≈ 1 GB download)."),
            )
        } else if p.is_dir() {
            (format!("Delete training set “{}”?", pretty(&name_of(&p))), format!("It goes to the {TRASH}. Models trained from it keep working."))
        } else {
            (format!("Delete model “{}”?", pretty(&stem(&p))), format!("It goes to the {TRASH}; you can put it back from there."))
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
                delete = ui::button(ui, "", if p == train::env_dir() { "Remove" } else { "Delete" }, Kind::Danger, None);
                close = ui::button(ui, "", "Cancel", Kind::Secondary, None) || ui.input(|i| i.key_pressed(egui::Key::Escape));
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

/// Job progress: `text` + percent over a thin bar, a `stop` button on the right. True when clicked.
fn progress(ui: &mut Ui, text: &str, progress: f32, stop: &str) -> bool {
    let mut cancel = false;
    ui.horizontal(|ui| {
        let (r, _) = ui.allocate_exact_size(vec2((ui.available_width() - 100.0).max(120.0), 34.0), Sense::hover());
        let p = ui.painter();
        ui::text(p, pos2(r.left(), r.top() + 10.0), Align2::LEFT_CENTER, text, FontId::proportional(12.0), TEXT, r.width() - 50.0);
        p.text(pos2(r.right(), r.top() + 10.0), Align2::RIGHT_CENTER, format!("{:.0}%", progress * 100.0), FontId::proportional(11.0), DIM);
        ui::bar(p, Rect::from_min_size(pos2(r.left(), r.top() + 24.0), vec2(r.width(), 4.0)), progress, BLUE);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            cancel = ui::button(ui, ph::STOP, stop, Kind::Secondary, None);
        });
    });
    cancel
}

/// Quality (mAP50 × 100) per round, on a 0–100 axis.
fn chart(ui: &mut Ui, curve: &[(u32, Option<f32>)], epochs: u32) {
    let h = (ui.available_width() * 0.2).clamp(90.0, 120.0);
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::hover());
    resp.on_hover_text(QUALITY_TIP);
    let p = ui.painter_at(rect);
    p.rect_filled(rect, 8.0, Color32::from_black_alpha(70));
    let plot = Rect::from_min_max(rect.min + vec2(40.0, 14.0), rect.max - vec2(20.0, 22.0));
    let small = FontId::proportional(10.0);
    for k in 0..=2 {
        let t = k as f32 / 2.0;
        let y = plot.bottom() - plot.height() * t;
        p.hline(plot.x_range(), y, Stroke::new(1.0, Color32::from_white_alpha(if k == 0 { 30 } else { 11 })));
        p.text(pos2(plot.left() - 8.0, y), Align2::RIGHT_CENTER, format!("{:.0}", t * 100.0), small.clone(), DIM);
    }
    let epochs = epochs.max(1);
    let step = [1, 2, 5, 10, 20, 25, 50, 100, 200, 250, 500, 1000].into_iter().find(|s| epochs / s <= 5).unwrap_or(epochs);
    for e in (0..=epochs).step_by(step as usize) {
        let x = plot.left() + plot.width() * e as f32 / epochs as f32;
        p.text(pos2(x, plot.bottom() + 11.0), Align2::CENTER_CENTER, e.to_string(), small.clone(), DIM);
    }
    // in the left gutter, under the y labels: at the right end it ran into the last round number
    p.text(pos2(plot.left() - 8.0, plot.bottom() + 11.0), Align2::RIGHT_CENTER, "round", small, DIM);
    let x = |e: u32| plot.left() + plot.width() * e as f32 / epochs as f32;
    let y = |v: f32| plot.bottom() - plot.height() * v.clamp(0.0, 1.0);
    let pts: Vec<egui::Pos2> = curve.iter().filter_map(|c| Some(pos2(x(c.0), y(c.1?)))).collect();
    let Some(&last) = pts.last() else {
        p.text(plot.center(), Align2::CENTER_CENTER, "The model's quality appears here after each round", FontId::proportional(12.0), FAINT);
        return;
    };
    // soft fill under the line
    let mut mesh = egui::Mesh::default();
    for w in pts.windows(2) {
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
    if pts.len() > 1 {
        p.add(egui::Shape::line(pts, Stroke::new(2.2, BLUE)));
    }
    p.circle_filled(last, 3.5, BLUE);
    p.circle_stroke(last, 3.5, Stroke::new(1.5, Color32::from_black_alpha(120)));
}

/// "1 class", "3 classes".
fn plural_class(n: usize) -> String {
    format!("{n} class{}", if n == 1 { "" } else { "es" })
}

/// Under an open model row: quality per class, then size, tile, start and training set (faint).
fn per_class(ui: &mut Ui, meta: &detect::Meta) {
    ui.spacing_mut().item_spacing.y = 0.0;
    for c in &meta.classes {
        let v = meta.metrics.per_class.get(&c.id).copied();
        let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 24.0), Sense::hover());
        let p = ui.painter();
        ui::dot(p, pos2(r.left() + 30.0, r.center().y), c.color);
        let name_w = (r.width() * 0.4).clamp(70.0, 170.0);
        ui::text(p, pos2(r.left() + 40.0, r.center().y), Align2::LEFT_CENTER, &c.name, FontId::proportional(12.0), TEXT, name_w - 8.0);
        p.text(pos2(r.right() - 8.0, r.center().y), Align2::RIGHT_CENTER, v.map_or("—".into(), quality), ui::mono(11.5), TEXT);
        let bar = Rect::from_min_max(pos2(r.left() + 40.0 + name_w, r.center().y - 2.0), pos2(r.right() - 40.0, r.center().y + 2.0));
        if bar.width() > 16.0 {
            ui::bar(p, bar, v.unwrap_or(0.0), BLUE);
        }
    }
    let from = match meta.start_from.as_str() {
        "" | "coco" => "RF-DETR base (COCO)".to_string(),
        f => f.to_string(),
    };
    let ds = meta.dataset["version"].as_str().map_or(String::new(), |v| format!("  ·  training set {}", pretty(v)));
    ui.horizontal(|ui| {
        ui.add_space(26.0);
        ui.add(egui::Label::new(RichText::new(format!("{} model  ·  tile {} px  ·  started from {from}{ds}", train::size_name(&meta.arch), meta.tile)).size(10.5).color(FAINT)).wrap()).on_hover_text(QUALITY_TIP);
    });
    ui.add_space(6.0);
    ui.spacing_mut().item_spacing.y = 2.0;
}

#[cfg(test)]
mod tests {
    #[test]
    fn names_show_local_time() {
        use super::pretty_in;
        // names are UTC; the list shows this computer's clock (here UTC+7: past midnight, the next day)
        let ict = chrono::FixedOffset::east_opt(7 * 3600).unwrap();
        assert_eq!(pretty_in("20261207-0941", &chrono::Utc), "7 Dec 2026, 09:41");
        assert_eq!(pretty_in("20261207-1745-2", &ict), "8 Dec 2026, 00:45");
        assert_eq!(pretty_in("my model", &ict), "my model");
    }
}
