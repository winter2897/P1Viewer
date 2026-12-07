//! AI Studio drawing (docs/ux-simplify-ai-annotate.md §3.4): one glass sheet, one column. The
//! Train state card (readiness rows, the project's one sentence and its one button, progress,
//! result), Models, then one "Advanced" disclosure: training settings, training sets, project
//! folders, Import, training tools, log.

use super::kit::{self, Kind, DIM, FAINT, GREEN, ORANGE, RED, TEXT};
use super::*;
use crate::app::{glass, semibold, BLUE};
use egui::{pos2, vec2, Align2, Color32, FontId, Rect, RichText, Sense, Stroke, Ui, UiBuilder};
use egui_phosphor::regular as ph;

/// The sheet's one column (no sidebar: the sheet covers less of the photo).
const WIDTH: f32 = 620.0;

fn stem(p: &Path) -> String {
    p.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// "20261207-0941" (or "-2") -> "7 Dec 2026, 09:41"; anything else unchanged.
pub(super) fn pretty(name: &str) -> String {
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
            // poll may have changed them (a finished training puts its model in use)
            ctx.data_mut(|d| d.insert_persisted(Id::unique(PREFS), self.p.clone()));
            return None;
        }
        self.sync(ctx);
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
        if (resp.should_close() && self.confirm_delete.is_none()) || key_a || go.is_some() || self.start_labeling {
            self.open = false;
        }
        ctx.data_mut(|d| d.insert_persisted(Id::unique(PREFS), self.p.clone()));
        go
    }

    fn page(&mut self, ui: &mut Ui, dir: Option<&PathBuf>) -> Option<PathBuf> {
        let (hr, _) = ui.allocate_exact_size(vec2(ui.available_width(), 28.0), Sense::hover());
        let p = ui.painter();
        p.text(pos2(hr.left() + 9.0, hr.center().y), Align2::CENTER_CENTER, ph::SPARKLE, FontId::proportional(18.0), BLUE);
        let title = self.project.as_ref().map_or("AI Studio".to_string(), |p| format!("AI Studio · {p}"));
        let tr = kit::text(p, pos2(hr.left() + 26.0, hr.center().y), Align2::LEFT_CENTER, &title, semibold(16.0), Color32::WHITE, hr.width() - 64.0);
        ui.interact(tr, ui.scope_id().with("ai_title"), Sense::hover()).on_hover_text("Switch or edit projects in Annotate (N)");
        let close = Rect::from_center_size(pos2(hr.right() - 12.0, hr.center().y), vec2(26.0, 26.0));
        if crate::adjust::icon_button(ui, close, ph::X, "Close (A / Esc)").clicked() {
            self.open = false;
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
        egui::ScrollArea::vertical().id_salt("ai_page").auto_shrink([false, false]).show(ui, |ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
            go = self.train_section(ui);
            self.models_section(ui);
            self.advanced(ui, dir);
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

    // --- Train --------------------------------------------------------------------

    /// The state card: each class's labels in done images against the 100 it needs, the project's
    /// one sentence (`status`, as the Annotate panel says it) and its one button, the running
    /// job, the last run's result, then notes that don't block training.
    fn train_section(&mut self, ui: &mut Ui) -> Option<PathBuf> {
        let st = self.state();
        let done = self.files.iter().filter(|f| f.done).count();
        let count = (self.set.is_some() && self.scanned.is_some()).then(|| format!("{done} of {} images done", self.files.len()));
        kit::section(ui, "Train", |ui| {
            if let Some(c) = count {
                ui.label(RichText::new(c).size(11.0).color(DIM));
            }
        });
        let mut go = None;
        kit::group(ui, |ui| {
            if self.class_rows(ui) {
                ui.add_space(2.0);
                kit::hairline(ui);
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
                    kit::note(ui, ph::CHECK_CIRCLE, head, GREEN);
                    if let Some(w) = weak {
                        ui.label(RichText::new(w).size(11.5).color(DIM));
                    }
                }
                Some(Err(e)) => kit::note(ui, ph::X_CIRCLE, e, RED),
                None => {}
            }
            go = self.warnings(ui).or(go.take());
        });
        go
    }

    /// One row per class: ✓, colour, name, bar, n / 100 (hover: labels in images not done yet).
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
            kit::dot(p, pos2(r.left() + 26.0, r.center().y), c.color);
            let name_w = (r.width() * 0.32).clamp(90.0, 190.0);
            kit::text(p, pos2(r.left() + 38.0, r.center().y), Align2::LEFT_CENTER, &c.name, FontId::proportional(12.5), TEXT, name_w - 8.0);
            let count_x = r.right() - 4.0;
            p.text(pos2(count_x, r.center().y), Align2::RIGHT_CENTER, format!("{n} / {MIN_PER_CLASS}"), kit::mono(11.5), TEXT);
            let bar = Rect::from_min_max(pos2(r.left() + 38.0 + name_w, r.center().y - 2.0), pos2(count_x - 80.0, r.center().y + 2.0));
            if bar.width() > 20.0 {
                kit::bar(p, bar, n as f32 / MIN_PER_CLASS as f32, if ok { GREEN } else { BLUE });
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
                Action::NewProject | Action::AddClasses => self.start_labeling |= kit::big_button(ui, ph::BOUNDING_BOX, "Open Annotate", None),
                Action::ShowImage(p) => {
                    if kit::big_button(ui, ph::IMAGE, "Show", None) {
                        go = Some(p.clone());
                    }
                }
                Action::InstallTools => {
                    if kit::big_button(ui, ph::DOWNLOAD_SIMPLE, "Install training tools", None) {
                        self.install_tools(ui.ctx());
                    }
                    ui.label(RichText::new(format!("{}, once. Keep labelling.", train::INSTALL_SIZE)).size(11.5).color(DIM));
                }
                Action::InstallAndTrain => {
                    if kit::big_button(ui, ph::DOWNLOAD_SIMPLE, "Install tools & train", None) {
                        self.train_after = true;
                        self.install_tools(ui.ctx());
                    }
                }
                Action::Train | Action::TrainAgain => {
                    if kit::big_button(ui, ph::PLAY, "Train", (!self.can_train()).then_some("Nothing new to train on")) {
                        self.start_train(ui.ctx());
                    }
                }
                // A model, small changes since: Train stays possible, but it isn't the next step.
                _ if self.active_model().is_some() && ready && self.can_train() && kit::button(ui, ph::PLAY, "Train", Kind::Secondary, None) => self.start_train(ui.ctx()),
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
        let tiny: usize = self.files.iter().map(|f| f.tiny).sum();
        if tiny > 0 {
            let first = self.files.iter().find(|f| f.tiny > 0).map(|f| f.path.clone());
            warn.push((ph::WARNING, ORANGE, format!("{tiny} box{} smaller than {TINY_PX:.0} px: too small to learn. Draw a little larger, or delete.", if tiny == 1 { " is" } else { "es are" }), first));
        }
        let unknown: BTreeSet<&str> = self.health.done.keys().chain(self.health.open.keys()).filter(|k| set.class(k).is_none()).map(|s| s.as_str()).collect();
        if !unknown.is_empty() {
            warn.push((ph::INFO, DIM, format!("Ignored: labels of classes not in this project ({}).", unknown.into_iter().collect::<Vec<_>>().join(", ")), None));
        }
        let mut go = None;
        for (icon, col, s, file) in &warn {
            ui.add_space(2.0);
            kit::hairline(ui);
            ui.add_space(2.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new(*icon).size(14.0).color(*col));
                let w = ui.available_width() - if file.is_some() { 70.0 } else { 0.0 };
                ui.allocate_ui_with_layout(vec2(w, 0.0), egui::Layout::top_down(egui::Align::Min), |ui| {
                    ui.add(egui::Label::new(RichText::new(s).size(11.5).color(TEXT)).wrap());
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
                    ui.label(RichText::new("The training log appears here.").font(kit::mono(11.0)).color(FAINT));
                }
                for l in &self.log {
                    ui.add(egui::Label::new(RichText::new(l).font(kit::mono(11.0)).color(Color32::from_gray(190))).truncate());
                }
            });
        });
    }

    /// One disclosure row; returns the new open state.
    fn disclosure(ui: &mut Ui, open: bool, title: &str) -> bool {
        let (r, resp) = kit::row(ui, 28.0, false);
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
        kit::section(ui, "Models", |_| {});
        if self.models.is_empty() {
            kit::group(ui, |ui| kit::note(ui, ph::INFO, "No model yet. Train one above, or import a .p1model in Advanced.", DIM));
            return;
        }
        let active = self.active_model().cloned();
        let (mut use_it, mut export, mut del, mut toggle) = (None, None, None, None);
        kit::group(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            for m in &self.models {
                let in_use = active.as_ref() == Some(&m.path);
                let open = self.model_open.as_ref() == Some(&m.path);
                let (r, resp) = kit::row(ui, 36.0, open);
                if resp.clicked() {
                    toggle = Some(m.path.clone());
                }
                let trash = Rect::from_center_size(pos2(r.right() - 16.0, r.center().y), vec2(26.0, 26.0));
                let exp = trash.translate(vec2(-30.0, 0.0));
                if self.running(J::Pack).is_none() && crate::adjust::icon_button(ui, exp, ph::EXPORT, "Export… (to use on another computer)").clicked() {
                    export = Some(m.path.clone());
                }
                if crate::adjust::icon_button(ui, trash, ph::TRASH, "Delete…").clicked() {
                    del = Some(m.path.clone());
                }
                // "In use" tag, or a Use button, right-aligned before the icons.
                let slot = Rect::from_min_max(pos2(exp.left() - 84.0, r.top()), pos2(exp.left() - 8.0, r.bottom()));
                if in_use {
                    let g = ui.painter().layout_no_wrap("In use".into(), semibold(10.0), Color32::WHITE);
                    pill(ui.painter(), pos2(slot.right() - g.size().x - 12.0, slot.center().y), "In use", BLUE);
                } else if m.meta.is_ok() && !self.broken.contains_key(&m.path) {
                    let mut c = ui.new_child(UiBuilder::new().max_rect(slot).layout(egui::Layout::right_to_left(egui::Align::Center)));
                    if kit::button(&mut c, "", "Use", Kind::Secondary, None) {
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
                        (title, format!("quality {}  ·  {}", quality(meta.metrics.map50), plural_class(n)), DIM, tip)
                    }
                    (Ok(meta), Some(e)) => (pretty(&stamp(&meta.trained_at)), BROKEN.to_string(), RED, e.clone()),
                    (Err(e), _) => (stem(&m.path), BROKEN.to_string(), RED, e.clone()),
                };
                let tr = kit::text(p, pos2(x, r.center().y), Align2::LEFT_CENTER, &title, semibold(12.5), TEXT, 150.0);
                let sx = tr.right().max(x + 120.0) + 14.0;
                let sr = kit::text(p, pos2(sx, r.center().y), Align2::LEFT_CENTER, &sub, FontId::proportional(11.5), col, slot.left() - sx - 8.0);
                ui.interact(sr, ui.scope_id().with(("ai_model_tip", &m.path)), Sense::hover()).on_hover_text(hover);
                if open {
                    if let Ok(meta) = &m.meta {
                        per_class(ui, meta);
                    }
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
        self.settings(ui, busy);
        if self.project.is_some() {
            self.versions_list(ui, busy);
            self.folders_list(ui, dir);
        }
        let mut import = false;
        kit::section(ui, "Move to another computer", |ui| {
            let blocked = if busy { Some("Wait for training to finish") } else { self.running(J::Pack).map(|_| "Busy…") };
            import = kit::button(ui, ph::FILE_ARROW_UP, "Import…", Kind::Secondary, blocked);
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

    /// Rounds, Model size, Tile, Batch, Start from (global, not per project).
    fn settings(&mut self, ui: &mut Ui, busy: bool) {
        let tile = self.p.tile;
        let size = train::size_name(&self.p.arch).to_string();
        kit::section(ui, "Training", |_| {});
        kit::group(ui, |ui| {
            kit::narrow(ui, 460.0, |ui| {
                let mut e = self.p.epochs as f32;
                kit::slider(ui, "Rounds", "Passes over the training images", &mut e, 5.0, 300.0, 5.0, 50.0, !busy, |v| format!("{v:.0}"));
                self.p.epochs = e as u32;
                let resp = kit::field_dropdown(ui, "Model size", &size, !busy).on_hover_text("Larger finds more but trains and runs slower. All sizes offered are Apache-2.0.");
                egui::Popup::menu(&resp).show(|ui| {
                    for (arch, name, _) in train::SIZES {
                        ui.selectable_value(&mut self.p.arch, arch.to_string(), name);
                    }
                });
                // The resolution follows the tile (`resolution`): no control of its own.
                let res = resolution(&self.p.arch, self.p.tile);
                let value = if res == self.p.tile { format!("{res} px") } else { format!("{} px  ·  trains at {res} px", self.p.tile) };
                let resp = kit::field_dropdown(ui, "Tile", &value, !busy).on_hover_text("Images are cut into tiles of this size at full resolution; training uses the nearest resolution the model size supports.");
                egui::Popup::menu(&resp).show(|ui| {
                    for v in [640, 896, 1120, 1344, 1680] {
                        ui.selectable_value(&mut self.p.tile, v, format!("{v} px"));
                    }
                });
                let mut b = self.p.batch as f32;
                kit::slider(ui, "Batch", "Lower it if training runs out of GPU memory", &mut b, 1.0, 32.0, 1.0, train::TrainOpts::default().batch as f32, !busy, |v| format!("{v:.0}"));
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
        kit::section(ui, "Training tools", |ui| {
            remove = kit::button(ui, ph::TRASH, "Remove…", Kind::Secondary, blocked);
            show = kit::button(ui, ph::FOLDER_OPEN, if cfg!(windows) { "Show in Explorer" } else { "Show in Finder" }, Kind::Secondary, None);
            let device = match &self.env {
                Some(train::EnvState::Ready { device, .. }) => format!("  ·  runs on {}", device_name(device)),
                _ => String::new(),
            };
            ui.label(RichText::new(format!("{}  ·  Python, PyTorch, RF-DETR{device}", size(bytes))).size(11.0).color(DIM));
        });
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

    /// Training sets (dataset versions): export, delete, and "Train on this once".
    fn versions_list(&mut self, ui: &mut Ui, busy: bool) {
        kit::section(ui, "Training sets", |_| {});
        kit::group(ui, |ui| {
            if self.versions.is_empty() {
                kit::note(ui, ph::INFO, "None yet. Train cuts the done images into tiles and keeps them here as a training set.", DIM);
                return;
            }
            ui.spacing_mut().item_spacing.y = 2.0;
            let (mut del, mut export, mut pick) = (None, None, None);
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
                if self.running(J::Pack).is_none() && crate::adjust::icon_button(ui, exp, ph::EXPORT, "Export… (to train on another computer)").clicked() {
                    export = Some(v.path.clone());
                }
                if !busy && crate::adjust::icon_button(ui, trash, ph::TRASH, "Delete…").clicked() {
                    del = Some(v.path.clone());
                }
                let slot = Rect::from_min_max(pos2(exp.left() - 150.0, r.top()), pos2(exp.left() - 8.0, r.bottom()));
                let mut c = ui.new_child(UiBuilder::new().max_rect(slot).layout(egui::Layout::right_to_left(egui::Align::Center)));
                let label = if chosen { "Undo" } else { "Train on this once" };
                if kit::button(&mut c, "", label, Kind::Secondary, busy.then_some("Wait for training to finish")) {
                    pick = Some(v.path.clone());
                }
                let p = ui.painter();
                p.text(pos2(r.left() + 14.0, r.center().y), Align2::CENTER_CENTER, ph::DATABASE, FontId::proportional(16.0), if chosen { BLUE } else { DIM });
                let x = r.left() + 32.0;
                let max_w = slot.left() - x - 8.0;
                let tr = kit::text(p, pos2(x, r.top() + 14.0), Align2::LEFT_CENTER, &pretty(&name), semibold(12.5), TEXT, max_w - 60.0);
                if chosen {
                    pill(p, pos2(tr.right() + 8.0, tr.center().y), "Chosen", BLUE);
                } else if i == 0 {
                    pill(p, pos2(tr.right() + 8.0, tr.center().y), "Latest", Color32::from_white_alpha(28));
                }
                let labels: usize = v.stats.labels.values().sum();
                let labels = if labels > 0 { format!("{labels} labels  ·  ") } else { String::new() };
                let m = match models {
                    0 => "no model".to_string(),
                    1 => "1 model".to_string(),
                    n => format!("{n} models"),
                };
                let sub = format!("{} images  ·  {labels}{}  ·  tile {} px  ·  {m}", v.stats.images, size(v.bytes), v.opts.tile);
                kit::text(p, pos2(x, r.top() + 31.0), Align2::LEFT_CENTER, &sub, FontId::proportional(11.0), DIM, max_w);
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
        kit::section(ui, "Project folders", |ui| {
            if kit::button(ui, ph::FOLDER_PLUS, "Add folder…", Kind::Secondary, None) {
                add = rfd::FileDialog::new().pick_folder();
            }
            if let Some(d) = dir.filter(|d| !folders.iter().any(|f| std::fs::canonicalize(d).is_ok_and(|c| &c == f))) {
                if kit::button(ui, ph::FOLDER_SIMPLE_PLUS, &format!("Add “{}”", name_of(d)), Kind::Secondary, None) {
                    add = Some(d.clone());
                }
            }
        });
        kit::group(ui, |ui| {
            if folders.is_empty() {
                kit::note(ui, ph::INFO, "None yet. A folder joins the project when you label or mark an image done in it.", DIM);
            }
            ui.spacing_mut().item_spacing.y = 0.0;
            for f in &folders {
                ui.horizontal(|ui| {
                    if kit::icon(ui, ph::X, "Remove from the project (labels stay)") {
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
                format!("They go to the {TRASH}. Projects, labels, training sets and models stay, and Find keeps working. Training needs them installed again (≈ 1 GB download)."),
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
                delete = kit::button(ui, "", if p == train::env_dir() { "Remove" } else { "Delete" }, Kind::Danger, None);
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

/// Job progress: `text` + percent over a thin bar, a `stop` button on the right. True when clicked.
fn progress(ui: &mut Ui, text: &str, progress: f32, stop: &str) -> bool {
    let mut cancel = false;
    ui.horizontal(|ui| {
        let (r, _) = ui.allocate_exact_size(vec2((ui.available_width() - 100.0).max(120.0), 34.0), Sense::hover());
        let p = ui.painter();
        kit::text(p, pos2(r.left(), r.top() + 10.0), Align2::LEFT_CENTER, text, FontId::proportional(12.0), TEXT, r.width() - 50.0);
        p.text(pos2(r.right(), r.top() + 10.0), Align2::RIGHT_CENTER, format!("{:.0}%", progress * 100.0), FontId::proportional(11.0), DIM);
        kit::bar(p, Rect::from_min_size(pos2(r.left(), r.top() + 24.0), vec2(r.width(), 4.0)), progress, BLUE);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            cancel = kit::button(ui, ph::STOP, stop, Kind::Secondary, None);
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
    p.text(pos2(plot.right(), plot.bottom() + 11.0), Align2::RIGHT_CENTER, "round", small, DIM);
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
        kit::dot(p, pos2(r.left() + 46.0, r.center().y), c.color);
        let name_w = (r.width() * 0.3).clamp(90.0, 170.0);
        kit::text(p, pos2(r.left() + 58.0, r.center().y), Align2::LEFT_CENTER, &c.name, FontId::proportional(12.0), TEXT, name_w - 8.0);
        p.text(pos2(r.right() - 16.0, r.center().y), Align2::RIGHT_CENTER, v.map_or("—".into(), quality), kit::mono(11.5), TEXT);
        let bar = Rect::from_min_max(pos2(r.left() + 58.0 + name_w, r.center().y - 2.0), pos2(r.right() - 150.0, r.center().y + 2.0));
        kit::bar(p, bar, v.unwrap_or(0.0), BLUE);
    }
    let from = match meta.start_from.as_str() {
        "" | "coco" => "RF-DETR base (COCO)".to_string(),
        f => f.to_string(),
    };
    let ds = meta.dataset["version"].as_str().map_or(String::new(), |v| format!("  ·  training set {}", pretty(v)));
    ui.horizontal(|ui| {
        ui.add_space(40.0);
        ui.add(egui::Label::new(RichText::new(format!("{} model  ·  tile {} px  ·  started from {from}{ds}", train::size_name(&meta.arch), meta.tile)).size(10.5).color(FAINT)).wrap()).on_hover_text(QUALITY_TIP);
    });
    ui.add_space(6.0);
    ui.spacing_mut().item_spacing.y = 2.0;
}
