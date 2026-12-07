//! AI Studio (PLAN.md §9): Labels · Dataset · Training · Models · Detect & review.
//!
//! Shown as a large glass sheet (`egui::Modal`) over the viewer rather than a second viewport:
//! one wgpu surface, identical on macOS and Windows, no state shared across viewports, and the
//! viewer's keys are simply paused while it is open. Every long task runs on its own thread and
//! reports over a channel; each message requests a repaint, so the UI idles between events.
//! Options persist in egui memory, which eframe saves to its storage.

mod stub;
// Merge: delete stub.rs and make this `use ::{dataset, detect, notes, train};`.
use stub::{dataset, detect, notes, train};

use crate::app::{glass, semibold, BLUE};
use crate::loader;
use egui::{pos2, vec2, Align, Color32, FontId, Id, Layout, RichText, Sense, Stroke, Ui};
use egui_phosphor::regular as ph;
use notes::{Kind, Note, Status, MIN_PER_CLASS};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::Arc;
use std::time::Duration;

const PREFS: &str = "ai.studio";
const GREEN: Color32 = Color32::from_rgb(48, 209, 88);
const ORANGE: Color32 = Color32::from_rgb(255, 159, 10);
const RED: Color32 = Color32::from_rgb(255, 69, 58);
const DIM: Color32 = Color32::from_gray(150);
// ponytail: estimate until crates/train exposes the real download size.
const INSTALL_SIZE: &str = if cfg!(target_os = "macos") { "≈ 1.5 GB" } else { "≈ 3.5 GB" };
const LOG_LINES: usize = 300;

#[derive(Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
enum Tab {
    #[default]
    Labels,
    Dataset,
    Training,
    Models,
    Detect,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
struct Prefs {
    tab: Tab,
    /// Extra folders in scope (besides the viewer's folder).
    folders: Vec<PathBuf>,
    tile: u32,
    overlap: f32,
    neg: u32,
    jitter: u32,
    val: f32,
    /// Class ids left out of the dataset / training.
    off: BTreeSet<String>,
    epochs: u32,
    batch: u32,
    res: u32,
    min_score: f32,
    /// project -> .p1model
    active_model: BTreeMap<String, PathBuf>,
}

impl Default for Prefs {
    fn default() -> Self {
        Prefs {
            tab: Tab::Labels,
            folders: Vec::new(),
            tile: 1120,
            overlap: 0.2,
            neg: 2,
            jitter: 2,
            val: 0.15,
            off: BTreeSet::new(),
            epochs: 50,
            batch: 4,
            res: 1120,
            min_score: 0.5,
            active_model: BTreeMap::new(),
        }
    }
}

// --- background jobs ----------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum J {
    Scan,
    Env,
    Install,
    Export,
    Train,
    Models,
    Detect,
}

struct FileInfo {
    path: PathBuf,
    /// Manual labelled regions per class id (`notes::label_counts` of this file).
    counts: BTreeMap<String, usize>,
    pending: usize,
}

struct ModelRow {
    path: PathBuf,
    meta: Result<detect::Meta, String>,
}

enum Msg {
    Progress(f32, String),
    Scan(Vec<PathBuf>, Vec<FileInfo>),
    Env(train::EnvState),
    Installed(Result<(), String>),
    Exported(PathBuf, Result<dataset::Stats, String>),
    Train(train::Event),
    Models(Vec<ModelRow>),
    Provider(String),
    Detected(Result<String, String>),
}

struct Job {
    rx: Receiver<Msg>,
    cancel: Arc<AtomicBool>,
    progress: f32,
    status: String,
}

#[derive(Clone)]
struct Tx(Sender<Msg>, egui::Context);

impl Tx {
    fn send(&self, m: Msg) {
        let _ = self.0.send(m);
        self.1.request_repaint();
    }
    fn progress(&self, p: f32, s: impl Into<String>) {
        self.send(Msg::Progress(p, s.into()));
    }
}

fn spawn(ctx: &egui::Context, f: impl FnOnce(&Tx, &AtomicBool) + Send + 'static) -> Job {
    let (tx, rx) = channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let (c, tx) = (cancel.clone(), Tx(tx, ctx.clone()));
    std::thread::spawn(move || {
        f(&tx, &c);
        tx.1.request_repaint(); // disconnect is noticed on the next frame
    });
    Job { rx, cancel, progress: 0.0, status: String::new() }
}

// --- studio -------------------------------------------------------------------

pub struct Studio {
    pub open: bool,
    p: Prefs,
    jobs: HashMap<J, Job>,
    projects: Vec<String>,
    project: Option<String>,
    set: Option<notes::LabelSet>,
    new_project: Option<String>,
    /// Scope the last scan covered, and its result.
    scanned: Option<Vec<PathBuf>>,
    files: Vec<FileInfo>,
    totals: BTreeMap<String, usize>,
    /// class -> index of the last image jumped to
    cursor: HashMap<String, usize>,
    env: Option<train::EnvState>,
    install_err: Option<String>,
    stats: Option<(PathBuf, Result<dataset::Stats, String>)>,
    curve: Vec<(u32, f32, Option<f32>, Option<f32>)>,
    epochs: u32,
    log: VecDeque<String>,
    train_end: Option<Result<PathBuf, String>>,
    models: Vec<ModelRow>,
    sel_model: Option<PathBuf>,
    confirm_delete: Option<PathBuf>,
    provider: Option<String>,
    detect_end: Option<Result<String, String>>,
    msg: Option<String>,
}

impl Studio {
    pub fn new(ctx: &egui::Context) -> Self {
        let p = ctx.data_mut(|d| d.get_persisted::<Prefs>(Id::unique(PREFS))).unwrap_or_default();
        let mut s = Studio {
            open: false,
            p,
            jobs: HashMap::new(),
            projects: Vec::new(),
            project: None,
            set: None,
            new_project: None,
            scanned: None,
            files: Vec::new(),
            totals: BTreeMap::new(),
            cursor: HashMap::new(),
            env: None,
            install_err: None,
            stats: None,
            curve: Vec::new(),
            epochs: 0,
            log: VecDeque::new(),
            train_end: None,
            models: Vec::new(),
            sel_model: None,
            confirm_delete: None,
            provider: None,
            detect_end: None,
            msg: None,
        };
        // Dev / screenshot aid: `P1_AI_STUDIO=labels|dataset|training|models|detect` opens that tab at launch.
        if let Ok(t) = std::env::var("P1_AI_STUDIO") {
            let tabs = [("labels", Tab::Labels), ("dataset", Tab::Dataset), ("training", Tab::Training), ("models", Tab::Models), ("detect", Tab::Detect)];
            s.p.tab = tabs.iter().find(|(n, _)| *n == t).map_or(s.p.tab, |x| x.1);
            s.toggle(ctx);
        }
        s
    }

    pub fn toggle(&mut self, ctx: &egui::Context) {
        self.open = !self.open;
        if self.open {
            self.refresh(ctx);
        }
    }

    /// Re-read projects, then rescan labels, env state and models in the background.
    fn refresh(&mut self, ctx: &egui::Context) {
        self.projects = notes::list_projects();
        self.project = notes::active_project().filter(|p| self.projects.contains(p)).or_else(|| self.projects.first().cloned());
        self.set = self.project.as_deref().and_then(|p| notes::load_project(p).ok());
        self.scanned = None; // forces a scan this frame
        if !self.jobs.contains_key(&J::Install) {
            self.jobs.insert(J::Env, spawn(ctx, |tx, _| tx.send(Msg::Env(train::env_state()))));
        }
        self.list_models(ctx);
    }

    fn models_dir(&self) -> Option<PathBuf> {
        Some(iiq::user_dir(false).join("models").join(self.project.as_ref()?))
    }

    fn list_models(&mut self, ctx: &egui::Context) {
        let Some(dir) = self.models_dir() else {
            self.models.clear();
            return;
        };
        self.jobs.insert(J::Models, spawn(ctx, move |tx, _| {
            let mut v: Vec<PathBuf> = std::fs::read_dir(&dir).map(|rd| rd.filter_map(|e| Some(e.ok()?.path())).filter(|p| p.extension().is_some_and(|e| e == "p1model")).collect()).unwrap_or_default();
            v.sort();
            v.reverse(); // newest first (names are yyyymmdd-hhmm)
            tx.send(Msg::Models(v.into_iter().map(|path| ModelRow { meta: detect::read_meta(&path).map_err(|e| e.to_string()), path }).collect()));
        }));
    }

    fn active_model(&self) -> Option<&PathBuf> {
        self.p.active_model.get(self.project.as_ref()?).filter(|p| p.exists())
    }

    fn running(&self, j: J) -> Option<&Job> {
        self.jobs.get(&j)
    }

    fn cancel(&self, j: J) {
        if let Some(job) = self.jobs.get(&j) {
            job.cancel.store(true, Ordering::Relaxed);
        }
    }

    fn poll(&mut self, ctx: &egui::Context) {
        let mut msgs = Vec::new();
        self.jobs.retain(|_, j| loop {
            match j.rx.try_recv() {
                Ok(Msg::Progress(p, s)) => (j.progress, j.status) = (p, s),
                Ok(m) => msgs.push(m),
                Err(TryRecvError::Empty) => break true,
                Err(TryRecvError::Disconnected) => break false,
            }
        });
        for m in msgs {
            match m {
                Msg::Scan(scope, files) => {
                    self.totals.clear();
                    for f in &files {
                        for (c, n) in &f.counts {
                            *self.totals.entry(c.clone()).or_insert(0) += n;
                        }
                    }
                    self.files = files;
                    self.scanned = Some(scope);
                }
                Msg::Env(s) => self.env = Some(s),
                Msg::Installed(r) => {
                    self.install_err = r.err();
                    self.jobs.insert(J::Env, spawn(ctx, |tx, _| tx.send(Msg::Env(train::env_state()))));
                }
                Msg::Exported(dir, r) => self.stats = Some((dir, r)),
                Msg::Train(e) => match e {
                    train::Event::Log(l) => {
                        self.log.push_back(l);
                        if self.log.len() > LOG_LINES {
                            self.log.pop_front();
                        }
                    }
                    train::Event::Epoch { epoch, epochs, loss, map50, map50_95 } => {
                        self.epochs = epochs;
                        self.curve.push((epoch, loss, map50, map50_95));
                    }
                    train::Event::Done { model } => {
                        if let Some(p) = &self.project {
                            self.p.active_model.entry(p.clone()).or_insert(model.clone());
                        }
                        self.train_end = Some(Ok(model));
                        self.list_models(ctx);
                    }
                    train::Event::Failed(e) => self.train_end = Some(Err(e)),
                },
                Msg::Models(v) => self.models = v,
                Msg::Progress(..) => unreachable!("handled per job"),
                Msg::Provider(p) => self.provider = Some(p),
                Msg::Detected(r) => {
                    self.detect_end = Some(r);
                    self.scanned = None; // recount pending suggestions
                }
            }
        }
    }

    /// Scope = the viewer's folder + the extra folders.
    fn scope(&self, dir: Option<&PathBuf>) -> Vec<PathBuf> {
        let mut v: Vec<PathBuf> = dir.into_iter().cloned().collect();
        for f in &self.p.folders {
            if !v.contains(f) {
                v.push(f.clone());
            }
        }
        v
    }

    fn scope_files(&self) -> Vec<PathBuf> {
        self.files.iter().map(|f| f.path.clone()).collect()
    }

    /// Checked classes of the project and how many more labels each still needs.
    fn short(&self) -> Vec<(String, usize)> {
        let Some(set) = &self.set else { return Vec::new() };
        set.classes
            .iter()
            .filter(|c| !self.p.off.contains(&c.id))
            .filter_map(|c| {
                let n = self.totals.get(&c.id).copied().unwrap_or(0);
                (n < MIN_PER_CLASS).then(|| (c.name.clone(), MIN_PER_CLASS - n))
            })
            .collect()
    }

    fn checked(&self) -> Vec<String> {
        self.set.iter().flat_map(|s| &s.classes).filter(|c| !self.p.off.contains(&c.id)).map(|c| c.id.clone()).collect()
    }

    /// Draws the studio when open. `dir`/`current`: the viewer's folder and image.
    /// Returns an image the viewer should jump to (the studio closes itself then).
    pub fn ui(&mut self, ctx: &egui::Context, dir: Option<&PathBuf>, current: Option<&PathBuf>) -> Option<PathBuf> {
        self.poll(ctx);
        if !self.open {
            return None;
        }
        let scope = self.scope(dir);
        if self.scanned.as_ref() != Some(&scope) && !self.jobs.contains_key(&J::Scan) {
            let s = scope.clone();
            self.jobs.insert(J::Scan, spawn(ctx, move |tx, _| {
                let files: Vec<PathBuf> = s.iter().flat_map(|d| loader::list_dir(d)).collect();
                let infos = files
                    .into_iter()
                    .map(|path| {
                        let pending = notes::load(&path).iter().filter(|n| matches!(n.status, Status::Suggested { .. })).count();
                        FileInfo { counts: notes::label_counts(std::slice::from_ref(&path)), pending, path }
                    })
                    .collect();
                tx.send(Msg::Scan(s, infos));
            }));
        }
        let screen = ctx.content_rect();
        let (w, h) = ((screen.width() - 80.0).min(1000.0), (screen.height() - 90.0).min(680.0));
        let mut go = None;
        let resp = egui::Modal::new(Id::unique("ai_studio")).frame(glass(16).inner_margin(18)).backdrop_color(Color32::from_black_alpha(110)).show(ctx, |ui| {
            ui.set_width(w);
            ui.set_height(h);
            self.header(ui, &scope);
            ui.add_space(8.0);
            ui.separator();
            ui.add_space(6.0);
            egui::ScrollArea::vertical().auto_shrink(false).max_height(h - 92.0).show(ui, |ui| match self.p.tab {
                Tab::Labels => go = self.labels(ui),
                Tab::Dataset => self.dataset(ui),
                Tab::Training => self.training(ui),
                Tab::Models => self.models_tab(ui),
                Tab::Detect => go = self.detect(ui, current),
            });
        });
        self.delete_dialog(ctx);
        let key_a = !ctx.egui_wants_keyboard_input() && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::A));
        if (resp.should_close() && self.confirm_delete.is_none()) || key_a || go.is_some() {
            self.open = false;
        }
        ctx.data_mut(|d| d.insert_persisted(Id::unique(PREFS), self.p.clone()));
        go
    }

    fn header(&mut self, ui: &mut Ui, scope: &[PathBuf]) {
        ui.horizontal(|ui| {
            ui.label(RichText::new(ph::BRAIN).size(20.0).color(BLUE));
            ui.label(RichText::new("AI Studio").font(semibold(16.0)));
            ui.add_space(16.0);
            ui.label(RichText::new("Project").color(DIM));
            let cur = self.project.clone().unwrap_or_else(|| "None".into());
            let mut pick = None;
            egui::ComboBox::from_id_salt("ai_project").selected_text(&cur).width(200.0).show_ui(ui, |ui| {
                for p in &self.projects {
                    if ui.selectable_label(Some(p) == self.project.as_ref(), p).clicked() {
                        pick = Some(p.clone());
                    }
                }
                ui.separator();
                if ui.button(format!("{} New project…", ph::PLUS)).clicked() {
                    self.new_project = Some(String::new());
                }
            });
            if let Some(name) = &mut self.new_project {
                let r = ui.add(egui::TextEdit::singleline(name).hint_text("e.g. Power poles – Customer A").desired_width(200.0));
                r.request_focus();
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if (ui.button("Create").clicked() || enter) && !name.trim().is_empty() {
                    let name = name.trim().to_string();
                    match notes::save_project(&notes::LabelSet { name: name.clone(), classes: Vec::new() }) {
                        Ok(()) => pick = Some(name),
                        Err(e) => self.msg = Some(format!("Couldn't create project: {e}")),
                    }
                    self.new_project = None;
                } else if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    self.new_project = None;
                }
            }
            if let Some(p) = pick {
                if let Err(e) = notes::set_active_project(&p) {
                    self.msg = Some(format!("Couldn't set the active project: {e}"));
                }
                self.refresh(ui.ctx());
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.add(egui::Button::new(RichText::new(ph::X).size(16.0)).frame(false)).on_hover_text("Close (A / Esc)").clicked() {
                    self.open = false;
                }
                if ui.add(egui::Button::new(RichText::new(ph::ARROWS_CLOCKWISE).size(15.0)).frame(false)).on_hover_text("Refresh").clicked() {
                    self.refresh(ui.ctx());
                }
                let names: Vec<String> = scope.iter().map(|d| d.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()).collect();
                let text = match names.len() {
                    0 => "No folder".to_string(),
                    1 => names[0].clone(),
                    n => format!("{} + {} more", names[0], n - 1),
                };
                let n_img = if self.running(J::Scan).is_some() { "scanning…".to_string() } else { format!("{} images", self.files.len()) };
                let r = ui.add(egui::Button::new(format!("{} {text} · {n_img}", ph::FOLDER)).corner_radius(6)).on_hover_text(scope.iter().map(|d| d.display().to_string()).collect::<Vec<_>>().join("\n"));
                egui::Popup::menu(&r).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
                    ui.set_min_width(320.0);
                    ui.label(RichText::new("Scope: the viewer's folder plus").color(DIM));
                    let mut rm = None;
                    for (i, f) in self.p.folders.iter().enumerate() {
                        ui.horizontal(|ui| {
                            if ui.small_button(ph::X).clicked() {
                                rm = Some(i);
                            }
                            ui.label(f.display().to_string());
                        });
                    }
                    if let Some(i) = rm {
                        self.p.folders.remove(i);
                    }
                    if ui.button(format!("{} Add folder…", ph::FOLDER_PLUS)).clicked() {
                        if let Some(d) = rfd::FileDialog::new().pick_folder() {
                            if !self.p.folders.contains(&d) {
                                self.p.folders.push(d);
                            }
                        }
                    }
                });
            });
        });
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            for (t, icon, name) in [
                (Tab::Labels, ph::TAG, "Labels"),
                (Tab::Dataset, ph::DATABASE, "Dataset"),
                (Tab::Training, ph::CHART_LINE_UP, "Training"),
                (Tab::Models, ph::CUBE, "Models"),
                (Tab::Detect, ph::SCAN, "Detect & review"),
            ] {
                let busy = match t {
                    Tab::Dataset => self.running(J::Export).is_some(),
                    Tab::Training => self.running(J::Train).is_some() || self.running(J::Install).is_some(),
                    Tab::Detect => self.running(J::Detect).is_some(),
                    _ => false,
                };
                let label = format!("{icon}  {name}{}", if busy { "  •" } else { "" });
                if ui.add(egui::Button::selectable(self.p.tab == t, RichText::new(label).size(13.0)).corner_radius(7).min_size(vec2(0.0, 28.0))).clicked() {
                    self.p.tab = t;
                }
            }
        });
        if let Some(m) = self.msg.clone() {
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("{} {m}", ph::WARNING)).color(ORANGE));
                if ui.small_button(ph::X).clicked() {
                    self.msg = None;
                }
            });
        }
    }

    // --- tabs -------------------------------------------------------------------

    fn labels(&mut self, ui: &mut Ui) -> Option<PathBuf> {
        let Some(set) = self.set.clone() else {
            empty(ui, ph::TAG, "No project yet", "Create a project (label set) with the Project menu above, then add its classes with the label tool in the viewer.");
            return None;
        };
        if set.classes.is_empty() {
            empty(ui, ph::TAG, "No classes in this project", "Add classes (defect types) with the label tool in the viewer, then draw a box per defect.");
            return None;
        }
        let pending: usize = self.files.iter().map(|f| f.pending).sum();
        ui.label(RichText::new(format!("Labelled regions in {} images · {} needed per class to train · {pending} suggestions waiting for review", self.files.len(), MIN_PER_CLASS)).color(DIM));
        ui.add_space(8.0);
        let mut go = None;
        egui::Grid::new("ai_labels").num_columns(5).spacing(vec2(16.0, 10.0)).min_col_width(0.0).show(ui, |ui| {
            for c in &set.classes {
                let n = self.totals.get(&c.id).copied().unwrap_or(0);
                let holders: Vec<&FileInfo> = self.files.iter().filter(|f| f.counts.contains_key(&c.id)).collect();
                class_name(ui, c);
                ui.add(egui::ProgressBar::new((n as f32 / MIN_PER_CLASS as f32).min(1.0)).desired_width(260.0).desired_height(8.0).fill(if n >= MIN_PER_CLASS { GREEN } else { BLUE }));
                ui.label(RichText::new(format!("{n} / {MIN_PER_CLASS}")).font(FontId::monospace(12.0)));
                if n >= MIN_PER_CLASS {
                    ui.label(RichText::new(format!("{} ready", ph::CHECK_CIRCLE)).color(GREEN));
                } else {
                    ui.label(RichText::new(format!("needs {} more", MIN_PER_CLASS - n)).color(ORANGE));
                }
                let r = ui.add_enabled(!holders.is_empty(), egui::Button::new(format!("{} {} images", ph::ARROW_RIGHT, holders.len())).corner_radius(6));
                if r.on_hover_text("Show the next image holding this class").clicked() {
                    let i = self.cursor.get(&c.id).map_or(0, |i| (i + 1) % holders.len());
                    self.cursor.insert(c.id.clone(), i);
                    go = Some(holders[i].path.clone());
                }
                ui.end_row();
            }
        });
        let unknown: Vec<&String> = self.totals.keys().filter(|k| !set.classes.iter().any(|c| &c.id == *k)).collect();
        if !unknown.is_empty() {
            ui.add_space(8.0);
            ui.label(RichText::new(format!("{} Labels with classes not in this project (ignored): {}", ph::WARNING, unknown.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", "))).color(DIM));
        }
        go
    }

    fn dataset(&mut self, ui: &mut Ui) {
        let Some(set) = self.set.clone() else {
            empty(ui, ph::DATABASE, "No project yet", "Pick or create a project first.");
            return;
        };
        ui.columns(2, |cols| {
            let ui = &mut cols[0];
            ui.label(RichText::new("Options").font(semibold(13.0)));
            ui.add_space(4.0);
            let busy = self.running(J::Export).is_some();
            ui.add_enabled_ui(!busy, |ui| {
                egui::Grid::new("ai_ds_opts").num_columns(2).spacing(vec2(14.0, 8.0)).show(ui, |ui| {
                    ui.label("Tile size");
                    egui::ComboBox::from_id_salt("ai_tile").selected_text(format!("{} px", self.p.tile)).show_ui(ui, |ui| {
                        for v in [640, 896, 1120, 1344, 1680] {
                            ui.selectable_value(&mut self.p.tile, v, format!("{v} px"));
                        }
                    });
                    ui.end_row();
                    ui.label("Overlap");
                    ui.add(egui::Slider::new(&mut self.p.overlap, 0.0..=0.5).custom_formatter(|v, _| format!("{:.0} %", v * 100.0)));
                    ui.end_row();
                    ui.label("Negatives / image").on_hover_text("Tiles without any defect taken per image");
                    ui.add(egui::Slider::new(&mut self.p.neg, 0..=10));
                    ui.end_row();
                    ui.label("Jitter tiles / object").on_hover_text("Extra tiles shifted around each labelled object");
                    ui.add(egui::Slider::new(&mut self.p.jitter, 0..=6));
                    ui.end_row();
                    ui.label("Validation split").on_hover_text("Split by flight (parent folder), never by tile");
                    ui.add(egui::Slider::new(&mut self.p.val, 0.05..=0.4).custom_formatter(|v, _| format!("{:.0} %", v * 100.0)));
                    ui.end_row();
                });
                ui.add_space(8.0);
                ui.label(RichText::new("Classes").font(semibold(13.0)));
                for c in &set.classes {
                    let n = self.totals.get(&c.id).copied().unwrap_or(0);
                    let mut on = !self.p.off.contains(&c.id);
                    ui.horizontal(|ui| {
                        if ui.checkbox(&mut on, "").changed() {
                            if on {
                                self.p.off.remove(&c.id);
                            } else {
                                self.p.off.insert(c.id.clone());
                            }
                        }
                        class_name(ui, c);
                        ui.label(RichText::new(format!("{n}")).color(if n >= MIN_PER_CLASS { GREEN } else { ORANGE }));
                    });
                }
            });

            let ui = &mut cols[1];
            ui.label(RichText::new("Export").font(semibold(13.0)));
            ui.add_space(4.0);
            let short = self.short();
            let classes = self.checked();
            let reason = if classes.is_empty() {
                Some("Check at least one class.".to_string())
            } else if !short.is_empty() {
                Some(needs_text(&short))
            } else if self.files.is_empty() {
                Some("No images in scope.".to_string())
            } else {
                None
            };
            if let Some(job) = self.running(J::Export) {
                progress(ui, job);
                if ui.button(format!("{} Cancel", ph::STOP)).clicked() {
                    self.cancel(J::Export);
                }
            } else {
                let r = ui.add_enabled(reason.is_none(), primary(format!("{} Export dataset", ph::EXPORT)));
                if let Some(why) = &reason {
                    ui.label(RichText::new(why).color(ORANGE));
                }
                if r.clicked() {
                    let t = notes::iso_utc(notes::now());
                    let out = datasets_dir(&set.name).join(stamp(&t));
                    let opts = dataset::Opts { tile: self.p.tile, overlap: self.p.overlap, jpeg_quality: 95, neg_per_image: self.p.neg, jitter: self.p.jitter, val_frac: self.p.val, classes };
                    let (files, set) = (self.scope_files(), set.clone());
                    self.stats = None;
                    self.jobs.insert(J::Export, spawn(ui.ctx(), move |tx, cancel| {
                        let t2 = tx.clone();
                        let r = dataset::export(&files, &set, &opts, &out, &move |p| t2.progress(p, "Cutting tiles from full-res RAW"), cancel);
                        tx.send(Msg::Exported(out, r.map_err(|e| e.to_string())));
                    }));
                }
            }
            ui.add_space(10.0);
            match &self.stats {
                Some((dir, Ok(s))) => {
                    ui.add(egui::Label::new(RichText::new(format!("{} Exported to {}", ph::CHECK_CIRCLE, dir.display())).color(GREEN)).truncate());
                    egui::Grid::new("ai_ds_stats").num_columns(2).striped(true).spacing(vec2(24.0, 4.0)).show(ui, |ui| {
                        let rows = [("Images", s.images), ("Train tiles", s.tiles[0]), ("Valid tiles", s.tiles[1]), ("Test tiles", s.tiles[2]), ("Negative tiles", s.negatives)];
                        for (k, v) in rows {
                            ui.label(k);
                            ui.label(RichText::new(v.to_string()).font(FontId::monospace(12.0)));
                            ui.end_row();
                        }
                        for (k, v) in &s.per_class {
                            ui.label(format!("  {}", class_label(&set, k)));
                            ui.label(RichText::new(v.to_string()).font(FontId::monospace(12.0)));
                            ui.end_row();
                        }
                    });
                }
                Some((_, Err(e))) => {
                    ui.label(RichText::new(format!("{} Export failed: {e}", ph::X_CIRCLE)).color(RED));
                }
                None => {
                    if let Some(d) = latest_dataset(&set.name) {
                        ui.add(egui::Label::new(RichText::new(format!("Last dataset: {}", d.display())).color(DIM)).truncate());
                    }
                }
            }
        });
    }

    fn training(&mut self, ui: &mut Ui) {
        // environment
        ui.label(RichText::new("Training tools").font(semibold(13.0)));
        ui.add_space(2.0);
        if let Some(job) = self.running(J::Install) {
            progress(ui, job);
            if ui.button(format!("{} Cancel install", ph::STOP)).clicked() {
                self.cancel(J::Install);
            }
        } else {
            match &self.env {
                None => {
                    ui.label(RichText::new("Checking…").color(DIM));
                }
                Some(train::EnvState::Installing) => {
                    ui.label(RichText::new("Being installed (another window?)").color(DIM));
                }
                Some(train::EnvState::Missing) => {
                    ui.label(RichText::new("Training needs PyTorch and RF-DETR, downloaded once into the app's data folder.").color(DIM));
                    if ui.add(primary(format!("{} Install training tools ({INSTALL_SIZE})", ph::DOWNLOAD_SIMPLE))).clicked() {
                        self.install_err = None;
                        self.jobs.insert(J::Install, spawn(ui.ctx(), |tx, cancel| {
                            let t2 = tx.clone();
                            let r = train::install_env(&move |s: &str, p| t2.progress(p, s), cancel);
                            tx.send(Msg::Installed(r.map_err(|e| e.to_string())));
                        }));
                    }
                }
                Some(train::EnvState::Ready { torch, device }) => {
                    ui.label(format!("{} Ready · PyTorch {torch} · device {}", ph::CHECK_CIRCLE, device_name(device)));
                }
            }
            if let Some(e) = &self.install_err {
                ui.label(RichText::new(format!("{} Install failed: {e}", ph::X_CIRCLE)).color(RED));
            }
        }
        ui.add_space(10.0);
        ui.separator();

        // run
        let ready = matches!(self.env, Some(train::EnvState::Ready { .. }));
        let busy = self.running(J::Train).is_some();
        ui.horizontal(|ui| {
            ui.add_enabled_ui(!busy, |ui| {
                ui.label("Model");
                egui::ComboBox::from_id_salt("ai_arch").selected_text("RF-DETR-M").show_ui(ui, |ui| {
                    let _ = ui.selectable_label(true, "RF-DETR-M (Apache-2.0)");
                });
                ui.label("Epochs");
                ui.add(egui::DragValue::new(&mut self.p.epochs).range(1..=500));
                ui.label("Batch");
                ui.add(egui::DragValue::new(&mut self.p.batch).range(1..=64));
                ui.label("Resolution");
                egui::ComboBox::from_id_salt("ai_res").selected_text(format!("{} px", self.p.res)).show_ui(ui, |ui| {
                    for v in [576, 728, 896, 1120] {
                        ui.selectable_value(&mut self.p.res, v, format!("{v} px"));
                    }
                });
            });
        });
        ui.add_space(4.0);
        let dataset = self.project.as_deref().and_then(latest_dataset);
        let short = self.short();
        let reason = if self.project.is_none() {
            Some("Pick a project first.".to_string())
        } else if !ready {
            Some("Install the training tools first.".to_string())
        } else if !short.is_empty() {
            Some(needs_text(&short))
        } else if dataset.is_none() {
            Some("Export a dataset first (Dataset tab).".to_string())
        } else {
            None
        };
        ui.horizontal(|ui| {
            if busy {
                if ui.button(format!("{} Stop", ph::STOP)).clicked() {
                    self.cancel(J::Train);
                }
                let e = self.curve.last().map_or(0, |c| c.0);
                ui.label(format!("Epoch {e} / {}", self.epochs.max(self.p.epochs)));
            } else if ui.add_enabled(reason.is_none(), primary(format!("{} Start training", ph::PLAY))).clicked() {
                if let (Some(ds), Some(out)) = (dataset.clone(), self.models_dir()) {
                    let opts = train::TrainOpts { arch: "rfdetr-m".into(), epochs: self.p.epochs, batch: self.p.batch, resolution: self.p.res, device: None };
                    (self.curve, self.epochs, self.train_end) = (Vec::new(), self.p.epochs, None);
                    self.log.clear();
                    self.jobs.insert(J::Train, spawn(ui.ctx(), move |tx, cancel| {
                        let run = match train::start(&ds, &opts, &out) {
                            Ok(r) => r,
                            Err(e) => return tx.send(Msg::Train(train::Event::Failed(e.to_string()))),
                        };
                        let mut stopping = false;
                        loop {
                            match run.events().recv_timeout(Duration::from_millis(200)) {
                                Ok(e) => {
                                    let end = matches!(e, train::Event::Done { .. } | train::Event::Failed(_));
                                    tx.send(Msg::Train(e));
                                    if end {
                                        break;
                                    }
                                }
                                Err(RecvTimeoutError::Timeout) => {}
                                Err(RecvTimeoutError::Disconnected) => break,
                            }
                            if cancel.load(Ordering::Relaxed) && !stopping {
                                stopping = true;
                                run.cancel();
                            }
                        }
                    }));
                }
            }
            if let Some(why) = &reason {
                if !busy {
                    ui.label(RichText::new(why).color(ORANGE));
                }
            }
            if let Some(ds) = &dataset {
                ui.label(RichText::new(format!("Dataset: {}", ds.file_name().unwrap_or_default().to_string_lossy())).color(DIM)).on_hover_text(ds.display().to_string());
            }
        });
        match &self.train_end {
            Some(Ok(m)) => {
                ui.label(RichText::new(format!("{} Done: {} (see Models)", ph::CHECK_CIRCLE, m.file_name().unwrap_or_default().to_string_lossy())).color(GREEN));
            }
            Some(Err(e)) => {
                ui.label(RichText::new(format!("{} {e}", ph::X_CIRCLE)).color(RED));
            }
            None => {}
        }
        ui.add_space(6.0);
        chart(ui, &self.curve, if self.curve.is_empty() { self.p.epochs } else { self.epochs }.max(1));
        ui.add_space(6.0);
        egui::Frame::new().fill(Color32::from_black_alpha(90)).corner_radius(8).inner_margin(8).show(ui, |ui| {
            egui::ScrollArea::vertical().id_salt("ai_log").max_height(130.0).auto_shrink([false, false]).stick_to_bottom(true).show(ui, |ui| {
                if self.log.is_empty() {
                    ui.label(RichText::new("Training log").color(DIM).font(FontId::monospace(11.0)));
                }
                for l in &self.log {
                    ui.label(RichText::new(l).font(FontId::monospace(11.0)).color(Color32::from_gray(200)));
                }
            });
        });
    }

    fn models_tab(&mut self, ui: &mut Ui) {
        let Some(dir) = self.models_dir() else {
            empty(ui, ph::CUBE, "No project yet", "Models belong to a project. Pick or create one first.");
            return;
        };
        ui.horizontal(|ui| {
            if ui.button(format!("{} Import…", ph::FILE_ARROW_UP)).clicked() {
                if let Some(src) = rfd::FileDialog::new().add_filter("P1Viewer model", &["p1model"]).pick_file() {
                    let dst = dir.join(src.file_name().unwrap_or_default());
                    match detect::read_meta(&src).and_then(|_| std::fs::create_dir_all(&dir)).and_then(|_| std::fs::copy(&src, &dst)) {
                        Ok(_) => self.list_models(ui.ctx()),
                        Err(e) => self.msg = Some(format!("Not a valid model: {e}")),
                    }
                }
            }
            ui.label(RichText::new(dir.display().to_string()).color(DIM));
        });
        ui.add_space(6.0);
        if self.models.is_empty() {
            empty(ui, ph::CUBE, "No models yet", "Train one in the Training tab, or Import a .p1model trained on another computer.");
            return;
        }
        let active = self.active_model().cloned();
        let mut set_active = None;
        let mut export = None;
        egui::Grid::new("ai_models").num_columns(6).striped(true).spacing(vec2(18.0, 6.0)).show(ui, |ui| {
            for h in ["", "Model", "Trained", "mAP50", "mAP50-95", ""] {
                ui.label(RichText::new(h).color(DIM));
            }
            ui.end_row();
            for m in &self.models {
                let is_active = active.as_ref() == Some(&m.path);
                if ui.radio(is_active, "").on_hover_text("Use for Detect").clicked() {
                    set_active = Some(m.path.clone());
                }
                let name = m.path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
                let sel = self.sel_model.as_ref() == Some(&m.path);
                if ui.selectable_label(sel, format!("{name}{}", if is_active { "  (active)" } else { "" })).clicked() {
                    self.sel_model = Some(m.path.clone());
                }
                match &m.meta {
                    Ok(meta) => {
                        ui.label(meta.trained_at.replace('T', " ").trim_end_matches('Z').to_string());
                        ui.label(RichText::new(format!("{:.3}", meta.metrics.map50)).font(FontId::monospace(12.0)));
                        ui.label(RichText::new(format!("{:.3}", meta.metrics.map50_95)).font(FontId::monospace(12.0)));
                    }
                    Err(e) => {
                        ui.label(RichText::new(format!("unreadable: {e}")).color(RED));
                        ui.label("");
                        ui.label("");
                    }
                }
                ui.horizontal(|ui| {
                    if ui.small_button(ph::EXPORT).on_hover_text("Export…").clicked() {
                        export = Some(m.path.clone());
                    }
                    if ui.small_button(ph::TRASH).on_hover_text("Delete…").clicked() {
                        self.confirm_delete = Some(m.path.clone());
                    }
                });
                ui.end_row();
            }
        });
        if let Some(p) = set_active {
            if let Some(proj) = &self.project {
                self.p.active_model.insert(proj.clone(), p);
            }
        }
        if let Some(src) = export {
            if let Some(dst) = rfd::FileDialog::new().set_file_name(src.file_name().unwrap_or_default().to_string_lossy()).save_file() {
                if let Err(e) = std::fs::copy(&src, &dst) {
                    self.msg = Some(format!("Export failed: {e}"));
                }
            }
        }
        if let Some(Ok(meta)) = self.models.iter().find(|m| Some(&m.path) == self.sel_model.as_ref()).map(|m| &m.meta) {
            ui.add_space(12.0);
            ui.label(RichText::new(format!("{} · {} · {} px tiles", meta.project, meta.arch, meta.tile)).font(semibold(13.0)));
            egui::Grid::new("ai_model_classes").num_columns(2).striped(true).spacing(vec2(24.0, 4.0)).show(ui, |ui| {
                ui.label(RichText::new("Class").color(DIM));
                ui.label(RichText::new("mAP50").color(DIM));
                ui.end_row();
                for c in &meta.classes {
                    ui.horizontal(|ui| {
                        swatch(ui, c.color);
                        ui.label(&c.name);
                    });
                    ui.label(RichText::new(meta.metrics.per_class.get(&c.id).map_or("—".into(), |v| format!("{v:.3}"))).font(FontId::monospace(12.0)));
                    ui.end_row();
                }
            });
        }
    }

    fn delete_dialog(&mut self, ctx: &egui::Context) {
        let Some(p) = self.confirm_delete.clone() else { return };
        let mut close = false;
        egui::Modal::new(Id::unique("ai_delete")).frame(glass(14).inner_margin(20)).show(ctx, |ui| {
            ui.set_width(320.0);
            ui.label(RichText::new(format!("Delete model “{}”?", p.file_stem().unwrap_or_default().to_string_lossy())).font(semibold(14.0)));
            ui.label(RichText::new("The file is removed for good. Export it first to keep a copy.").size(12.0).color(Color32::from_gray(160)));
            ui.add_space(10.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.add(egui::Button::new(RichText::new("Delete").color(Color32::WHITE)).fill(RED).corner_radius(6)).clicked() {
                    if let Err(e) = std::fs::remove_file(&p) {
                        self.msg = Some(format!("Delete failed: {e}"));
                    }
                    self.list_models(ctx);
                    close = true;
                }
                if ui.add(egui::Button::new("Cancel").corner_radius(6)).clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    close = true;
                }
            });
        });
        if close {
            self.confirm_delete = None;
        }
    }

    fn detect(&mut self, ui: &mut Ui, current: Option<&PathBuf>) -> Option<PathBuf> {
        let model = self.active_model().cloned();
        let mut go = None;
        ui.horizontal(|ui| {
            ui.label("Active model");
            match &model {
                Some(m) => ui.label(RichText::new(m.file_stem().unwrap_or_default().to_string_lossy()).font(semibold(13.0))),
                None => ui.label(RichText::new("none: set one in Models").color(ORANGE)),
            };
            ui.add_space(12.0);
            ui.label("Min score");
            ui.add_enabled(self.running(J::Detect).is_none(), egui::Slider::new(&mut self.p.min_score, 0.1..=0.95).fixed_decimals(2));
            if let Some(p) = &self.provider {
                ui.label(RichText::new(format!("{} {p}", ph::CPU)).color(DIM));
            }
        });
        ui.add_space(6.0);
        if let Some(job) = self.running(J::Detect) {
            progress(ui, job);
            if ui.button(format!("{} Cancel", ph::STOP)).clicked() {
                self.cancel(J::Detect);
            }
        } else {
            let mut run: Option<Vec<PathBuf>> = None;
            ui.horizontal(|ui| {
                ui.add_enabled_ui(model.is_some(), |ui| {
                    if ui.add_enabled(current.is_some(), primary(format!("{} Detect on this image", ph::CROSSHAIR))).clicked() {
                        run = current.map(|c| vec![c.clone()]);
                    }
                    if ui.add_enabled(!self.files.is_empty(), egui::Button::new(format!("{} Detect on all {} images", ph::STACK, self.files.len())).corner_radius(6).min_size(vec2(0.0, 28.0))).clicked() {
                        run = Some(self.scope_files());
                    }
                });
            });
            if let (Some(files), Some(model)) = (run, model.clone()) {
                self.detect_end = None;
                let colors: HashMap<String, [u8; 4]> = self.set.iter().flat_map(|s| &s.classes).map(|c| (c.id.clone(), c.color)).collect();
                let min = self.p.min_score;
                self.jobs.insert(J::Detect, spawn(ui.ctx(), move |tx, cancel| tx.send(Msg::Detected(run_detect(tx, cancel, &model, &files, min, &colors)))));
            }
        }
        match &self.detect_end {
            Some(Ok(s)) => {
                ui.label(RichText::new(format!("{} {s}", ph::CHECK_CIRCLE)).color(GREEN));
            }
            Some(Err(e)) => {
                ui.label(RichText::new(format!("{} {e}", ph::X_CIRCLE)).color(RED));
            }
            None => {}
        }
        ui.add_space(10.0);
        let with: Vec<&FileInfo> = self.files.iter().filter(|f| f.pending > 0).collect();
        ui.horizontal(|ui| {
            ui.label(RichText::new(format!("Suggestions to review: {} in {} images", with.iter().map(|f| f.pending).sum::<usize>(), with.len())).font(semibold(13.0)));
            if ui.add_enabled(!with.is_empty(), primary(format!("{} Review", ph::ARROW_RIGHT))).on_hover_text("Open the first image with suggestions; accept or reject them in the viewer").clicked() {
                go = with.first().map(|f| f.path.clone());
            }
        });
        egui::Grid::new("ai_pending").num_columns(2).striped(true).spacing(vec2(24.0, 4.0)).show(ui, |ui| {
            for f in &with {
                if ui.link(f.path.file_name().unwrap_or_default().to_string_lossy()).clicked() {
                    go = Some(f.path.clone());
                }
                ui.label(RichText::new(f.pending.to_string()).font(FontId::monospace(12.0)));
                ui.end_row();
            }
        });
        go
    }
}

fn datasets_dir(project: &str) -> PathBuf {
    iiq::user_dir(false).join("datasets").join(project)
}

/// Newest complete export (`dataset.json` is written last) of `project`.
fn latest_dataset(project: &str) -> Option<PathBuf> {
    let rd = std::fs::read_dir(datasets_dir(project)).ok()?;
    rd.filter_map(|e| Some(e.ok()?.path())).filter(|d| d.join("dataset.json").is_file()).max()
}

/// Background: run `model` over `files`, writing results as `Suggested` notes.
fn run_detect(tx: &Tx, cancel: &AtomicBool, model: &Path, files: &[PathBuf], min: f32, colors: &HashMap<String, [u8; 4]>) -> Result<String, String> {
    tx.progress(0.0, "Loading model");
    let m = detect::Model::load(model).map_err(|e| format!("Couldn't load the model: {e}"))?;
    tx.send(Msg::Provider(m.provider.clone()));
    let tag = model.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let (n, mut total, mut failed) = (files.len() as f32, 0, 0);
    for (i, f) in files.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return Err(format!("Cancelled after {i} images ({total} suggestions)"));
        }
        let name = f.file_name().unwrap_or_default().to_string_lossy().into_owned();
        tx.progress(i as f32 / n, format!("{name}: decoding"));
        let dets = decode(f).and_then(|img| {
            let t2 = tx.clone();
            let name2 = name.clone();
            m.detect(&img, min, &move |p| t2.progress((i as f32 + p) / n, format!("{name2}: detecting")), cancel).map_err(|e| e.to_string())
        });
        match dets {
            Ok(dets) => {
                let mut list = notes::load(f);
                let k = merge_suggestions(&mut list, &dets, &tag, colors);
                notes::save(f, &list).map_err(|e| format!("Couldn't save notes for {name}: {e}"))?;
                total += k;
            }
            Err(_) if cancel.load(Ordering::Relaxed) => return Err(format!("Cancelled after {i} images ({total} suggestions)")),
            Err(_) => failed += 1,
        }
    }
    let skipped = if failed > 0 { format!(", {failed} images couldn't be read") } else { String::new() };
    Ok(format!("{total} suggestions in {} image{}{skipped}", files.len(), if files.len() == 1 { "" } else { "s" }))
}

fn decode(p: &Path) -> Result<iiq::Image, String> {
    if loader::is_iiq(p) {
        return iiq::decode_raw(p).map_err(|e| e.to_string());
    }
    let rgb = image::open(p).map_err(|e| e.to_string())?.into_rgb8();
    Ok(iiq::Image { width: rgb.width(), height: rgb.height(), pixels: iiq::Pixels::U8(rgb.into_raw()) })
}

/// Replace the image's `Suggested` notes with `dets`; Manual and Rejected notes stay. A detection
/// overlapping (IoU ≥ 0.5) a kept Rect of the same class is dropped: already labelled, or already
/// rejected. Returns how many suggestions were added.
fn merge_suggestions(list: &mut Vec<Note>, dets: &[detect::Detection], model: &str, colors: &HashMap<String, [u8; 4]>) -> usize {
    list.retain(|n| !matches!(n.status, Status::Suggested { .. }));
    let mut added = 0;
    for d in dets {
        if list.iter().any(|n| n.kind == Kind::Rect && n.class.as_deref() == Some(d.class.as_str()) && iou(n.pos, d.pos) >= 0.5) {
            continue;
        }
        let mut n = Note::new(notes::next_id(list), Kind::Rect, d.pos, colors.get(&d.class).copied().unwrap_or([255, 214, 10, 255]));
        n.class = Some(d.class.clone());
        n.status = Status::Suggested { model: model.to_string(), score: d.score };
        list.push(n);
        added += 1;
    }
    added
}

fn iou(a: [f32; 4], b: [f32; 4]) -> f32 {
    let i = (a[2].min(b[2]) - a[0].max(b[0])).max(0.0) * (a[3].min(b[3]) - a[1].max(b[1])).max(0.0);
    let u = (a[2] - a[0]) * (a[3] - a[1]) + (b[2] - b[0]) * (b[3] - b[1]) - i;
    if u > 0.0 { i / u } else { 0.0 }
}

// --- small widgets ------------------------------------------------------------

/// "2026-12-06T09:41:00Z" -> "20261206-0941"
fn stamp(iso: &str) -> String {
    format!("{}{}{}-{}{}", &iso[0..4], &iso[5..7], &iso[8..10], &iso[11..13], &iso[14..16])
}

fn needs_text(short: &[(String, usize)]) -> String {
    let list: Vec<String> = short.iter().map(|(c, n)| format!("{c} needs {n} more")).collect();
    format!("Not enough labels: {}.", list.join(", "))
}

fn device_name(d: &str) -> &str {
    match d {
        "mps" => "Apple GPU (MPS)",
        "cuda" => "NVIDIA GPU (CUDA)",
        "cpu" => "CPU (slow)",
        d => d,
    }
}

fn primary(t: String) -> egui::Button<'static> {
    egui::Button::new(RichText::new(t).color(Color32::WHITE)).fill(BLUE).corner_radius(6).min_size(vec2(0.0, 28.0))
}

fn progress(ui: &mut Ui, job: &Job) {
    ui.add(egui::ProgressBar::new(job.progress).desired_width(420.0).text(format!("{}  {:.0} %", job.status, job.progress * 100.0)));
}

fn swatch(ui: &mut Ui, c: [u8; 4]) {
    let (r, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
    ui.painter().circle_filled(r.center(), 5.0, Color32::from_rgba_unmultiplied(c[0], c[1], c[2], c[3]));
}

fn class_name(ui: &mut Ui, c: &notes::Class) {
    ui.horizontal(|ui| {
        swatch(ui, c.color);
        ui.label(&c.name);
    });
}

fn class_label(set: &notes::LabelSet, id: &str) -> String {
    set.classes.iter().find(|c| c.id == id).map_or(id.to_string(), |c| c.name.clone())
}

fn empty(ui: &mut Ui, icon: &str, title: &str, body: &str) {
    ui.add_space(60.0);
    ui.vertical_centered(|ui| {
        ui.label(RichText::new(icon).size(34.0).color(DIM));
        ui.label(RichText::new(title).font(semibold(15.0)));
        ui.label(RichText::new(body).color(DIM));
    });
}

/// Loss (left scale, auto) and mAP50 / mAP50-95 (right scale, 0..1) per epoch.
fn chart(ui: &mut Ui, curve: &[(u32, f32, Option<f32>, Option<f32>)], epochs: u32) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 200.0), Sense::hover());
    let p = ui.painter_at(rect);
    p.rect_filled(rect, 8.0, Color32::from_black_alpha(90));
    let plot = rect.shrink2(vec2(40.0, 22.0));
    for k in 0..=4 {
        let y = plot.bottom() - plot.height() * k as f32 / 4.0;
        p.line_segment([pos2(plot.left(), y), pos2(plot.right(), y)], Stroke::new(1.0, Color32::from_white_alpha(14)));
        p.text(pos2(plot.right() + 6.0, y), egui::Align2::LEFT_CENTER, format!("{:.2}", k as f32 / 4.0), FontId::proportional(10.0), DIM);
    }
    let max_loss = curve.iter().map(|c| c.1).fold(0.0f32, f32::max).max(1e-6);
    if !curve.is_empty() {
        p.text(pos2(plot.left() - 6.0, plot.top()), egui::Align2::RIGHT_CENTER, format!("{max_loss:.2}"), FontId::proportional(10.0), DIM);
        p.text(pos2(plot.left() - 6.0, plot.bottom()), egui::Align2::RIGHT_CENTER, "0", FontId::proportional(10.0), DIM);
    }
    let x = |e: u32| plot.left() + plot.width() * e as f32 / epochs as f32;
    let y = |v: f32| plot.bottom() - plot.height() * v.clamp(0.0, 1.0);
    let series: [(&str, Color32, Vec<egui::Pos2>); 3] = [
        ("loss", ORANGE, curve.iter().map(|c| pos2(x(c.0), y(c.1 / max_loss))).collect()),
        ("mAP50", GREEN, curve.iter().filter_map(|c| Some(pos2(x(c.0), y(c.2?)))).collect()),
        ("mAP50-95", BLUE, curve.iter().filter_map(|c| Some(pos2(x(c.0), y(c.3?)))).collect()),
    ];
    let mut lx = plot.left();
    for (name, col, pts) in series {
        if pts.len() > 1 {
            p.add(egui::Shape::line(pts, Stroke::new(1.8, col)));
        } else if let Some(&pt) = pts.first() {
            p.circle_filled(pt, 2.5, col);
        }
        p.circle_filled(pos2(lx + 4.0, rect.top() + 11.0), 4.0, col);
        let g = p.layout_no_wrap(name.to_string(), FontId::proportional(11.0), Color32::from_gray(210));
        let w = g.size().x;
        p.galley(pos2(lx + 12.0, rect.top() + 11.0 - g.size().y / 2.0), g, Color32::WHITE);
        lx += w + 28.0;
    }
    if curve.is_empty() {
        p.text(plot.center(), egui::Align2::CENTER_CENTER, "Loss and mAP appear here per epoch", FontId::proportional(12.0), DIM);
    }
    p.text(pos2(plot.right(), rect.bottom() - 9.0), egui::Align2::RIGHT_CENTER, format!("epoch {epochs}"), FontId::proportional(10.0), DIM);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suggestions_replace_and_skip_labelled() {
        let mut manual = Note::new(1, Kind::Rect, [0.1, 0.1, 0.2, 0.2], [0; 4]);
        manual.class = Some("crack".into());
        let mut rejected = Note::new(2, Kind::Rect, [0.5, 0.5, 0.6, 0.6], [0; 4]);
        rejected.class = Some("rust".into());
        rejected.status = Status::Rejected;
        let mut old = Note::new(3, Kind::Rect, [0.7, 0.7, 0.8, 0.8], [0; 4]);
        old.status = Status::Suggested { model: "old".into(), score: 0.9 };
        let mut list = vec![manual, rejected, old];
        let det = |class: &str, pos| detect::Detection { class: class.into(), score: 0.8, pos };
        let dets = [
            det("crack", [0.105, 0.1, 0.2, 0.2]), // same as manual -> dropped
            det("rust", [0.5, 0.5, 0.6, 0.61]),   // same as rejected -> dropped
            det("rust", [0.1, 0.1, 0.2, 0.2]),    // other class over manual -> kept
            det("crack", [0.3, 0.3, 0.4, 0.4]),   // new -> kept
        ];
        let colors = HashMap::from([("crack".to_string(), [1, 2, 3, 255])]);
        assert_eq!(merge_suggestions(&mut list, &dets, "m1", &colors), 2);
        assert_eq!(list.len(), 4); // old suggestion replaced
        assert!(list.iter().all(|n| !matches!(&n.status, Status::Suggested { model, .. } if model == "old")));
        let new = list.iter().find(|n| n.class.as_deref() == Some("crack") && n.status != Status::Manual).unwrap();
        assert_eq!((new.color, new.id), ([1, 2, 3, 255], 4));
        assert_eq!(stamp("2026-12-06T09:41:07Z"), "20261206-0941");
    }
}
