//! Annotate panel: header menu, classes, "In this image", the action bar.

use super::*;

impl Notes {
    /// Annotate panel (while Annotate mode is on), `right_inset` = space taken on the right by
    /// other panels: the header (project ⌄ menu), classes, "In this image", and the action bar
    /// pinned at the bottom; without a project only the header and the bar. Returns a view
    /// (zoom, offset) to centre on a clicked annotation.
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
        let busy = ai.busy();
        egui::Area::new(Id::unique("notes_panel")).fixed_pos(pos2(x, y)).order(egui::Order::Foreground).show(&ctx, |ui| {
            glass(14).show(ui, |ui| {
                ui.set_width(PANEL_W);
                ui.set_max_height(max_h);
                ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                self.header_ui(ui, folder, busy);
                if self.set.is_some() {
                    // the action bar stays in view under the scrolling part; a thin handle shows there is more
                    ui.spacing_mut().scroll.dormant_handle_opacity = 0.6;
                    egui::ScrollArea::vertical().auto_shrink([false, true]).max_height(max_h - 44.0 - BAR_H).show(ui, |ui| {
                        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
                        if self.labels {
                            self.labels_ui(ui);
                        } else {
                            self.classes_ui(ui, counts.as_ref());
                        }
                        focus = self.list_ui(ui);
                    });
                }
                self.bar_ui(ui, ai, folder);
                self.dialog_ui(ui, busy);
            });
        });
        focus.or(jump)
    }

    /// Header: ⌗ project name ⌄ (the project menu: other projects, New project…, Edit classes,
    /// Rename…, Delete…, Export report), show/hide (H), leave (N). `busy`: a training / detection
    /// / pack job may be using the project's folders, so no rename or delete.
    fn header_ui(&mut self, ui: &mut Ui, folder: &[PathBuf], busy: bool) {
        let ctx = ui.ctx().clone();
        let (r, _) = ui.allocate_exact_size(vec2(PANEL_W, 44.0), Sense::hover());
        let b = |k: f32| Rect::from_center_size(pos2(r.right() - PAD - 10.0 - k * 28.0, r.center().y), vec2(24.0, 24.0));
        if icon_button(ui, b(0.0), ph::X, "Leave Annotate (N)").clicked() {
            self.label = false;
        }
        let (eye, tip) = if self.show { (ph::EYE, "Hide annotations (H)") } else { (ph::EYE_SLASH, "Show annotations (H)") };
        if icon_button(ui, b(1.0), eye, tip).clicked() {
            self.show = !self.show;
            self.persist(&ctx);
        }
        let cur = self.project().map(str::to_owned);
        let at = Rect::from_min_max(pos2(r.left() + PAD - 4.0, r.top() + 8.0), pos2(b(1.0).left() - 6.0, r.bottom() - 8.0));
        let resp = ui.interact(at, Id::unique("notes_project"), Sense::click());
        let p = ui.painter();
        if resp.hovered() {
            p.rect_filled(at, 6.0, Color32::from_white_alpha(14));
        }
        p.text(pos2(r.left() + PAD + 8.0, r.center().y), Align2::CENTER_CENTER, ph::BOUNDING_BOX, FontId::proportional(15.0), BLUE);
        let x = r.left() + PAD + 22.0;
        let mut job = egui::text::LayoutJob::simple_singleline(cur.clone().unwrap_or_else(|| "Annotate".into()), semibold(13.0), Color32::WHITE);
        job.wrap = egui::text::TextWrapping::truncate_at_width(at.right() - x - 20.0);
        let g = p.layout_job(job);
        let w = g.size().x;
        p.galley(pos2(x, r.center().y - g.size().y / 2.0), g, Color32::WHITE);
        p.text(pos2(x + w + 5.0, r.center().y + 1.0), Align2::LEFT_CENTER, ph::CARET_DOWN, FontId::proportional(11.0), DIM);
        let resp = resp.on_hover_text("Project: switch, new, classes, rename, delete, export");
        let (mut pick, mut ask, mut export) = (None, None, None);
        on_top(egui::Popup::menu(&resp).show(|ui| {
            ui.set_min_width(190.0);
            for n in notes::list_projects().into_iter().filter(|n| Some(n) != cur.as_ref()) {
                if ui.button(&n).clicked() {
                    pick = Some(n);
                }
            }
            if ui.button("New project…").clicked() {
                ask = Some(Dialog::New(String::new()));
            }
            if let Some(cur) = &cur {
                ui.separator();
                if ui.button("Edit classes").clicked() {
                    self.labels = true;
                }
                if ui.add_enabled(!busy, egui::Button::new("Rename…")).on_disabled_hover_text(BUSY).clicked() {
                    ask = Some(Dialog::Rename(cur.clone()));
                }
                if ui.add_enabled(!busy, egui::Button::new("Delete…")).on_disabled_hover_text(BUSY).clicked() {
                    let (boxes, images) = notes::strip_project(cur, None).unwrap_or_default();
                    ask = Some(Dialog::Delete { boxes, images, labels: false });
                }
            }
            ui.separator();
            ui.menu_button("Export report", |ui| {
                for (label, ext) in [("Excel (.xlsx)…", "xlsx"), ("CSV…", "csv"), ("JSON…", "json")] {
                    if ui.button(label).clicked() {
                        export = Some(ext);
                    }
                }
            });
        }));
        if let Some(name) = pick {
            self.open_project(&name);
        }
        if let Some(d) = ask {
            self.dialog = Some((d, at, true));
        }
        if let Some(ext) = export {
            self.export(&ctx, folder, ext);
        }
    }

    /// Labels per class (`Note::is_label`) over `files`: [in done images (what training uses, as
    /// the Studio counts), in images not done yet]. From the caches.
    pub(super) fn counts(&mut self, project: &str, files: &[PathBuf]) -> Counts {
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

    /// Classes: the project's classes (dot, name, key, count in this image, ready = labels in done
    /// images / 100, thin bar), then the built-in "Note" (plain notes, never trained on), dimmed.
    /// Click = class of the next box (and of the selected box).
    fn classes_ui(&mut self, ui: &mut Ui, counts: Option<&Counts>) {
        let set = self.set.clone();
        let bar = section(ui, "Classes");
        ui.painter().text(pos2(bar.right() - PAD, bar.center().y), Align2::RIGHT_CENTER, format!("this image · ready / {}", notes::MIN_PER_CLASS), FontId::proportional(10.5), DIM);
        let cur = self.cur_class();
        let sel = self.sel.filter(|id| self.list.iter().any(|n| n.id == *id && n.kind == Kind::Rect && score(n).is_none()));
        match (&set, counts) {
            (Some(s), _) if s.classes.is_empty() => hint(ui, "No classes yet: add the defect types to label.", PAD),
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
                    let mut job = egui::text::LayoutJob::simple_singleline(c.name.clone(), if on { semibold(12.0) } else { FontId::proportional(12.0) }, TEXT);
                    job.wrap = egui::text::TextWrapping::truncate_at_width(cnt.left() - x0 - 22.0 - kw);
                    let g = p.layout_job(job);
                    let nx = x0 + 14.0 + g.size().x;
                    p.galley(pos2(x0 + 14.0, y - g.size().y / 2.0), g, Color32::WHITE);
                    if let Some(k) = c.key {
                        keycap(p, pos2(nx + 6.0, y), &k.to_string());
                    }
                                        let t = p.text(pos2(x1, r.bottom() - 8.0), Align2::RIGHT_CENTER, format!("{n}/{}", notes::MIN_PER_CLASS), FontId::proportional(10.0), if done { GREEN } else { DIM });
                    let track = Rect::from_min_max(pos2(x0 + 14.0, r.bottom() - 9.0), pos2(t.left() - 8.0, r.bottom() - 7.0));
                    p.rect_filled(track, 1.0, Color32::from_white_alpha(28));
                    let f = (n as f32 / notes::MIN_PER_CLASS as f32).min(1.0);
                    if f > 0.0 {
                        p.rect_filled(Rect::from_min_max(track.min, pos2(track.left() + track.width() * f, track.bottom())), 1.0, if done { GREEN } else { c32(c.color) });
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
        on_top(egui::Popup::menu(&dot).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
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
        }));
        if let Some(c) = col {
            self.color = c;
            self.persist(ui.ctx());
        }
        let p = ui.painter();
        p.text(pos2(x0 + 14.0, y), Align2::LEFT_CENTER, "Note", if on { semibold(12.0) } else { FontId::proportional(12.0) }, if on { TEXT } else { DIM });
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

    /// The action bar, pinned at the bottom: the project's one sentence (`Studio::status`; the
    /// Train card says the same), `extra` on hover, a thin bar while training or finding, its one
    /// blue button (`bar_button`), and with a project the dim model line (click = AI Studio).
    fn bar_ui(&mut self, ui: &mut Ui, ai: &mut crate::ai::Studio, folder: &[PathBuf]) {
        use crate::ai::Action as A;
        let ctx = ui.ctx().clone();
        let project = self.project().map(str::to_owned);
        let todo = project.as_ref().map_or(0, |p| folder.iter().filter(|f| !self.is_done(p, f)).count());
        let secs = FIND_SECS.0 * todo as f32 + if self.warm { 0.0 } else { FIND_SECS.1 };
        let st = ai.status(&ctx, Some(crate::ai::Here { todo, secs }));
        // the Studio hasn't loaded the panel's project (or its removal) yet: say nothing for that frame
        let st = if (st.action == A::NewProject) == project.is_none() { st } else { crate::ai::Status::default() };
        let finding = ai.suggest_progress().is_some();
        let button = bar_button(&st.action, finding);
        // Find, and Train again (Find moves into its ▾), are split buttons: the caret has "This image only"
        let split = matches!(st.action, A::Find | A::TrainAgain);
        let c = ui.cursor().min;
        ui.painter().hline(c.x..=c.x + PANEL_W, c.y, Stroke::new(1.0, Color32::from_white_alpha(14)));
        let (r, resp) = ui.allocate_exact_size(vec2(PANEL_W, 52.0), Sense::hover());
        let bw = button.map_or(0.0, |b| ui.painter().layout_no_wrap(b.into(), semibold(12.0), Color32::WHITE).size().x + 34.0 + if split { 24.0 } else { 0.0 });
        let mut job = egui::text::LayoutJob::simple(st.sentence.clone(), FontId::proportional(11.5), Color32::from_gray(225), r.width() - 2.0 * PAD - bw);
        job.wrap.max_rows = 2;
        let g = ui.painter().layout_job(job);
        ui.painter().galley(pos2(r.left() + PAD, r.center().y - g.size().y / 2.0 - 1.0), g, Color32::WHITE);
        if let Some(e) = &st.extra {
            resp.on_hover_text(e);
        }
        if let Some(p) = st.progress {
            let t = Rect::from_min_max(pos2(r.left() + PAD, r.bottom() - 4.0), pos2(r.right() - PAD, r.bottom() - 2.0));
            ui.painter().rect_filled(t, 1.0, Color32::from_white_alpha(28));
            ui.painter().rect_filled(Rect::from_min_size(t.min, vec2(t.width() * p.clamp(0.0, 1.0), t.height())), 1.0, BLUE);
            ctx.request_repaint_after(std::time::Duration::from_millis(300));
        }
        if let Some(b) = button {
            let br = Rect::from_min_max(pos2(r.right() - PAD - bw + 8.0, r.center().y - 13.0), pos2(r.right() - PAD, r.center().y + 13.0));
            if split {
                let (main, caret) = split_pill(ui, br, b);
                let (mut find, mut image) = (main.clicked() && st.action == A::Find, false);
                on_top(egui::Popup::menu(&caret).show(|ui| {
                    if st.action == A::TrainAgain && ui.button("Find defects").on_hover_text("In this folder's images not done yet").clicked() {
                        find = true;
                    }
                    image |= ui.button("This image only").clicked();
                }));
                if main.clicked() && st.action == A::TrainAgain {
                    ai.open_train(&ctx);
                } else if find {
                    self.find_here(&ctx, ai, folder);
                } else if image {
                    self.find_image(&ctx, ai);
                }
            } else if pill(ui, br, b, BLUE, true, 12.0).clicked() {
                match st.action {
                    A::NewProject => self.dialog = Some((Dialog::New(String::new()), br, true)),
                    A::AddClasses => self.labels = true,
                    A::Stop if finding => ai.stop_find(),
                    _ => ai.open_train(&ctx), // Train…, and Show while training
                }
            }
        }
        if project.is_some() {
            let (r, resp) = ui.allocate_exact_size(vec2(PANEL_W, 18.0), Sense::click());
            let col = if resp.hovered() { Color32::from_gray(200) } else { DIM };
            let mut job = egui::text::LayoutJob::simple_singleline(ai.model_line().unwrap_or_else(|| "no model yet".into()), FontId::proportional(11.0), col);
            job.wrap = egui::text::TextWrapping::truncate_at_width(r.width() - 2.0 * PAD);
            ui.painter().galley(pos2(r.left() + PAD, r.top()), ui.painter().layout_job(job), col);
            if resp.on_hover_text("Open AI Studio (A)").clicked() {
                ai.open_train(&ctx);
            }
        }
        ui.add_space(8.0);
    }

    /// Run the model on the open folder's images not done yet (the bar's Find defects).
    fn find_here(&mut self, ctx: &egui::Context, ai: &mut crate::ai::Studio, folder: &[PathBuf]) {
        let Some(project) = self.project().map(str::to_owned) else { return };
        let files: Vec<PathBuf> = folder.iter().filter(|f| !self.is_done(&project, f)).cloned().collect();
        self.ran(ai.find(ctx, files));
    }

    /// "This image only": run the model on the open image.
    fn find_image(&mut self, ctx: &egui::Context, ai: &mut crate::ai::Studio) {
        let Some(path) = self.path.clone() else { return };
        self.ran(ai.suggest(ctx, &path));
    }

    /// A Find started (the next model load is cheaper), or a toast says why it couldn't.
    fn ran(&mut self, r: Result<(), &'static str>) {
        match r {
            Ok(()) => self.warm = true,
            Err(e) => self.toast = Some(format!("{e}.")),
        }
    }

    /// "In this image": labels and notes, then (only when the image has suggestions) the
    /// Suggestions sub-group: the shown ones, the confidence slider (saved in the project) and one
    /// row of key hints + Accept all. Click a row = centre and zoom on it.
    fn list_ui(&mut self, ui: &mut Ui) -> Option<(f32, Vec2)> {
        let min = self.min_score();
        let (shown, hidden) = notes::pending(&self.list, min);
        let (sugg, rest): (Vec<Note>, Vec<Note>) = self.list.iter().filter(|n| self.shown(n)).cloned().partition(|n| score(n).is_some());
        let bar = section(ui, "In this image");
        if sugg.len() + rest.len() > 0 {
            ui.painter().text(pos2(bar.right() - PAD, bar.center().y), Align2::RIGHT_CENTER, (sugg.len() + rest.len()).to_string(), FontId::proportional(10.5), DIM);
        }
        if rest.is_empty() && shown + hidden == 0 {
            hint(ui, "Nothing yet. Drag a box, or click to pin a note.", PAD);
            return None;
        }
        let mut focus = None;
        for n in &rest {
            focus = self.row_ui(ui, n).or(focus);
        }
        if shown + hidden == 0 {
            ui.add_space(6.0);
            return focus;
        }

        // ─ Suggestions · 2 of 3 ─
        let (r, _) = ui.allocate_exact_size(vec2(PANEL_W, 26.0), Sense::hover());
        let (y, line) = (r.center().y, Stroke::new(1.0, Color32::from_white_alpha(22)));
        ui.painter().hline(r.left() + PAD..=r.left() + PAD + 8.0, y, line);
        let t = ui.painter().text(pos2(r.left() + PAD + 14.0, y), Align2::LEFT_CENTER, format!("Suggestions · {shown} of {}", shown + hidden), FontId::proportional(10.5), DIM);
        ui.painter().hline(t.right() + 6.0..=r.right() - PAD, y, line);
        for n in &sugg {
            focus = self.row_ui(ui, n).or(focus);
        }
        let mut v = min;
        // ponytail: 1 pt above and below keep the old 38 pt row of this panel's slider
        ui.add_space(1.0);
        slider(ui, "Confidence", "Hide suggestions with a lower confidence (saved in the project)", &mut v, 0.05..=0.95, notes::DEFAULT_MIN_SCORE, 0.05, true, PAD, None, |v| format!("≥ {:.0}%", v * 100.0));
        ui.add_space(1.0);
        if v != min {
            if let Some(s) = &mut self.set {
                s.min_score = Some(v);
            }
            self.save_set();
        }
        // S next · ↩ accept · ⌫ reject · [Accept all]
        let (r, _) = ui.allocate_exact_size(vec2(PANEL_W, 30.0), Sense::hover());
        let r = r.shrink2(vec2(PAD, 2.0));
        if shown > 0 {
            let p = ui.painter();
            let mut x = r.left();
            let del = if cfg!(target_os = "macos") { ph::BACKSPACE } else { "Del" };
            for (key, what) in [("S", "next"), (ph::KEY_RETURN, "accept"), (del, "reject")] {
                x = keycap(p, pos2(x, r.center().y), key) + 4.0;
                x = p.text(pos2(x, r.center().y), Align2::LEFT_CENTER, what, FontId::proportional(10.5), DIM).right() + 8.0;
            }
        }
        let acc = Rect::from_min_max(pos2(r.right() - 80.0, r.top()), r.max);
        if pill(ui, acc, "Accept all", Color32::from_white_alpha(28), true, 12.0).on_hover_text(format!("Keep the {shown} shown as labels; reject the {hidden} below the confidence")).clicked() {
            notes::reject_below(&mut self.list, min);
            for n in self.list.iter_mut().filter(|n| score(n).is_some()) {
                n.status = Status::Manual;
                n.modified = notes::now();
            }
            self.save();
            if shown > 0 {
                self.labelled();
            }
            self.sel = None;
            self.reviewed();
        }
        ui.add_space(6.0);
        focus
    }

    /// One row of "In this image": dot, kind icon, label; the confidence of a suggestion; on hover
    /// a trash button (a suggestion is rejected, like Delete). Click = centre and zoom on it.
    fn row_ui(&mut self, ui: &mut Ui, n: &Note) -> Option<(f32, Vec2)> {
        let (row, resp) = ui.allocate_exact_size(vec2(PANEL_W, 28.0), Sense::click());
        let r = row.shrink2(vec2(PAD - 6.0, 1.0));
        let sel = self.sel == Some(n.id);
        if sel || resp.hovered() {
            ui.painter().rect_filled(r, 6.0, Color32::from_white_alpha(if sel { 26 } else { 12 }));
        }
        let p = ui.painter().clone();
        p.circle_filled(pos2(r.left() + 12.0, r.center().y), 4.0, c32(n.color));
        let icon = if score(n).is_some() { ph::SPARKLE } else if n.kind == Kind::Pin { ph::MAP_PIN } else { ph::BOUNDING_BOX };
        p.text(pos2(r.left() + 26.0, r.center().y), Align2::CENTER_CENTER, icon, FontId::proportional(12.0), DIM);
        let hover = ui.rect_contains_pointer(row);
        let right = match score(n) {
            Some(s) if !hover => p.text(pos2(r.right() - 8.0, r.center().y), Align2::RIGHT_CENTER, format!("{:.0}%", s * 100.0), FontId::proportional(11.0), DIM).left() - 6.0,
            _ if hover => r.right() - 30.0,
            _ => r.right() - 8.0,
        };
        if hover {
            let tip = if score(n).is_some() { "Reject (Delete)" } else { "Delete (⌫)" };
            if icon_button(ui, Rect::from_center_size(pos2(r.right() - 14.0, r.center().y), vec2(22.0, 22.0)), ph::TRASH, tip).clicked() {
                if score(n).is_some() {
                    self.review(n.id, false);
                } else {
                    self.delete(n.id);
                }
                return None;
            }
        }
        let (t, col) = match self.label(n) {
            Some(t) => (t, Color32::from_gray(230)),
            None => ("Note".to_string(), DIM),
        };
        let mut job = egui::text::LayoutJob::simple_singleline(t, FontId::proportional(12.0), col);
        job.wrap = egui::text::TextWrapping::truncate_at_width(right - r.left() - 38.0);
        let g = p.layout_job(job);
        p.galley(pos2(r.left() + 38.0, r.center().y - g.size().y / 2.0), g, Color32::WHITE);
        if resp.hovered() {
            self.hl = Some(n.id);
        }
        let resp = if n.text.trim().is_empty() { resp } else { resp.on_hover_text(n.text.trim()) };
        if !resp.clicked() {
            return None;
        }
        self.sel = Some(n.id);
        if !self.show {
            self.show = true;
            self.persist(ui.ctx());
        }
        self.focus_view(n)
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

/// The action bar's one blue button for `a` (the table on `ai::Action`); `finding`: Stop belongs
/// to a running Find (else to training: Show opens the Studio).
pub(super) fn bar_button(a: &crate::ai::Action, finding: bool) -> Option<&'static str> {
    use crate::ai::Action as A;
    Some(match a {
        A::NewProject => "New project…",
        A::AddClasses => "Add classes",
        A::Train | A::InstallAndTrain => "Train…",
        A::TrainAgain => "Train again…",
        A::Find => "Find defects",
        A::Stop if finding => "Stop",
        A::Stop => "Show",
        A::None | A::ShowImage(_) | A::InstallTools => return None,
    })
}

/// Hover reason on rename / delete while `Studio::busy`.
const BUSY: &str = "Wait for training or Find defects to finish";

/// `pill` in blue with a ▾ part on the right (a split button): (main, caret) responses.
fn split_pill(ui: &mut Ui, r: Rect, t: &str) -> (egui::Response, egui::Response) {
    let c = Rect::from_min_max(pos2(r.right() - 24.0, r.top()), r.max);
    let m = Rect::from_min_max(r.min, pos2(c.left(), r.bottom()));
    let (main, caret) = (ui.interact(m, Id::unique(("note_split", t)), Sense::click()), ui.interact(c, Id::unique(("note_split_caret", t)), Sense::click()));
    let p = ui.painter();
    p.rect_filled(r, r.height() / 2.0, BLUE);
    let k = (r.height() / 2.0) as u8;
    if main.hovered() {
        p.rect_filled(m, egui::CornerRadius { nw: k, sw: k, ne: 0, se: 0 }, Color32::from_white_alpha(30));
    } else if caret.hovered() {
        p.rect_filled(c, egui::CornerRadius { nw: 0, sw: 0, ne: k, se: k }, Color32::from_white_alpha(30));
    }
    p.vline(c.left(), r.top() + 6.0..=r.bottom() - 6.0, Stroke::new(1.0, Color32::from_black_alpha(70)));
    p.text(m.center(), Align2::CENTER_CENTER, t, semibold(12.0), Color32::WHITE);
    p.text(c.center() - vec2(1.0, 0.0), Align2::CENTER_CENTER, ph::CARET_DOWN, FontId::proportional(11.0), Color32::WHITE);
    (main, caret)
}
