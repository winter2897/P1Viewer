//! AI Studio (PLAN.md §10.3): Overview · Train · Models · Detect, over the active project's folders.
//!
//! Shown as a large glass sheet (`egui::Modal`) over the viewer rather than a second viewport:
//! one wgpu surface, identical on macOS and Windows, no state shared across viewports, and the
//! viewer's keys are simply paused while it is open. Every long task runs on its own thread and
//! reports over a channel; each message requests a repaint, so the UI idles between events.
//! Options persist in egui memory, which eframe saves to its storage.

mod kit;
mod view;
use ::{dataset, detect, notes, train};

use crate::loader;
use egui::Id;
use notes::{Kind, Note, Status, MIN_PER_CLASS};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::Arc;
use std::time::Duration;

const PREFS: &str = "ai.studio";
const LOG_LINES: usize = 300;
/// A label box with a side under this many source pixels is flagged in the health check.
const TINY_PX: f32 = 12.0;
/// Detect estimate: measured on an M-series Mac, CoreML (PLAN §10.3).
const SECS_PER_IMAGE: f32 = 2.4;
const FIRST_COMPILE_SECS: f32 = 20.0;

#[derive(Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
enum Tab {
    #[default]
    #[serde(alias = "Labels", alias = "Dataset")]
    Overview,
    #[serde(alias = "Training")]
    Train,
    Models,
    Detect,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
struct Prefs {
    tab: Tab,
    /// Legacy: the studio's own folder list, moved into the project once (`refresh`).
    folders: Vec<PathBuf>,
    /// Advanced: dataset tile (source px), training epochs, batch size and resolution.
    tile: u32,
    epochs: u32,
    batch: u32,
    res: u32,
    min_score: f32,
    /// project -> .p1model
    active_model: BTreeMap<String, PathBuf>,
}

impl Default for Prefs {
    fn default() -> Self {
        let t = train::TrainOpts::default();
        Prefs { tab: Tab::Overview, folders: Vec::new(), tile: dataset::Opts::default().tile, epochs: t.epochs, batch: t.batch, res: t.resolution, min_score: 0.5, active_model: BTreeMap::new() }
    }
}

// --- background jobs ----------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum J {
    Scan,
    Env,
    Train,
    Models,
    Versions,
    Detect,
}

struct FileInfo {
    path: PathBuf,
    /// Marked done in the project (`notes::is_done`).
    done: bool,
    /// Labels (`Note::is_label`) per class id.
    counts: BTreeMap<String, usize>,
    pending: usize,
    /// Label boxes under `TINY_PX` on a side.
    tiny: usize,
}

struct ModelRow {
    path: PathBuf,
    meta: Result<detect::Meta, String>,
}

enum Msg {
    Progress(f32, String),
    Scan((String, Vec<PathBuf>), Vec<FileInfo>),
    Env(train::EnvState),
    Versions(Vec<dataset::Version>),
    Train(train::Event),
    Models(Vec<ModelRow>),
    Provider(String),
    Detected(Result<String, String>),
    Saved(PathBuf),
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
    fn log(&self, s: impl Into<String>) {
        self.send(Msg::Train(train::Event::Log(s.into())));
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

/// Counts of the last scan, for the health check.
#[derive(Default)]
struct Health {
    /// Labels per class in done images (what a dataset gets) and in images not done yet.
    done: BTreeMap<String, usize>,
    open: BTreeMap<String, usize>,
    /// Classes with labels in done images, none of them in the validation split.
    not_in_valid: Vec<String>,
    /// Some done images, but too few to hold any out for validation.
    no_valid: bool,
}

// --- studio -------------------------------------------------------------------

pub struct Studio {
    pub open: bool,
    /// Images whose notes a job rewrote on disk; app.rs hands them to the viewer to reload.
    pub touched: Vec<PathBuf>,
    /// Set by "Start labelling" (PLAN §10.3); app.rs turns Label mode on and clears it.
    pub start_labeling: bool,
    p: Prefs,
    jobs: HashMap<J, Job>,
    projects: Vec<String>,
    project: Option<String>,
    set: Option<notes::LabelSet>,
    new_project: Option<String>,
    /// (project, folders) the last scan covered, and its result.
    scanned: Option<(String, Vec<PathBuf>)>,
    files: Vec<FileInfo>,
    health: Health,
    env: Option<train::EnvState>,
    versions: Vec<dataset::Version>,
    curve: Vec<(u32, f32, Option<f32>, Option<f32>)>,
    epochs: u32,
    log: VecDeque<String>,
    train_end: Option<Result<PathBuf, String>>,
    advanced: bool,
    models: Vec<ModelRow>,
    sel_model: Option<PathBuf>,
    /// A model file or a dataset version folder waiting for "Delete" in the confirm dialog.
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
            touched: Vec::new(),
            start_labeling: false,
            p,
            jobs: HashMap::new(),
            projects: Vec::new(),
            project: None,
            set: None,
            new_project: None,
            scanned: None,
            files: Vec::new(),
            health: Health::default(),
            env: None,
            versions: Vec::new(),
            curve: Vec::new(),
            epochs: 0,
            log: VecDeque::new(),
            train_end: None,
            advanced: false,
            models: Vec::new(),
            sel_model: None,
            confirm_delete: None,
            provider: None,
            detect_end: None,
            msg: None,
        };
        // Dev / screenshot aid: `P1_AI_STUDIO=overview|train|models|detect` opens that tab at launch.
        if let Ok(t) = std::env::var("P1_AI_STUDIO") {
            let tabs = [("overview", Tab::Overview), ("train", Tab::Train), ("models", Tab::Models), ("detect", Tab::Detect)];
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

    /// Re-read projects, then rescan labels, env state, versions and models in the background.
    fn refresh(&mut self, ctx: &egui::Context) {
        self.projects = notes::list_projects();
        self.project = notes::active_project().filter(|p| self.projects.contains(p)).or_else(|| self.projects.first().cloned());
        // The studio used to keep its own folder list: hand it to the project once.
        if let (Some(p), false) = (&self.project, self.p.folders.is_empty()) {
            for f in std::mem::take(&mut self.p.folders) {
                let _ = notes::add_folder(p, &f);
            }
        }
        self.set = self.project.as_deref().and_then(|p| notes::load_project(p).ok());
        self.scanned = None; // forces a scan this frame
        if !self.jobs.contains_key(&J::Train) {
            self.jobs.insert(J::Env, spawn(ctx, |tx, _| tx.send(Msg::Env(train::env_state()))));
        }
        self.list_models(ctx);
        self.list_versions(ctx);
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

    fn list_versions(&mut self, ctx: &egui::Context) {
        let Some(p) = self.project.clone() else {
            self.versions.clear();
            return;
        };
        self.jobs.insert(J::Versions, spawn(ctx, move |tx, _| tx.send(Msg::Versions(dataset::versions(&datasets_dir(&p))))));
    }

    fn active_model(&self) -> Option<&PathBuf> {
        // None chosen (or it was deleted): the newest model.
        self.p.active_model.get(self.project.as_ref()?).filter(|p| p.exists()).or_else(|| self.models.iter().map(|m| &m.path).find(|p| p.exists()))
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
                Msg::Scan(key, files) => {
                    self.health = health(&files);
                    self.files = files;
                    self.scanned = Some(key);
                }
                Msg::Env(s) => self.env = Some(s),
                Msg::Versions(v) => self.versions = v,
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
                        // A new model replaces the active one: it was trained on more labels.
                        if let Some(p) = &self.project {
                            self.p.active_model.insert(p.clone(), model.clone());
                        }
                        self.train_end = Some(Ok(model));
                        self.list_models(ctx);
                        self.list_versions(ctx);
                    }
                    train::Event::Failed(e) => {
                        self.train_end = Some(Err(if e == train::CANCELLED { "Stopped. Train again to continue where it left off.".into() } else { e }));
                        self.list_versions(ctx);
                    }
                },
                Msg::Models(v) => self.models = v,
                Msg::Progress(..) => unreachable!("handled per job"),
                Msg::Provider(p) => self.provider = Some(p),
                Msg::Saved(p) => self.touched.push(p),
                Msg::Detected(r) => {
                    self.detect_end = Some(r);
                    self.scanned = None; // recount pending suggestions
                }
            }
        }
    }

    fn folders(&self) -> Vec<PathBuf> {
        self.set.as_ref().map(|s| s.folders.clone()).unwrap_or_default()
    }

    fn scope_files(&self) -> Vec<PathBuf> {
        self.files.iter().map(|f| f.path.clone()).collect()
    }

    /// Classes with enough labels in done images to train (the rest are left out of the dataset).
    fn ready(&self) -> Vec<String> {
        self.set.iter().flat_map(|s| &s.classes).filter(|c| self.health.done.get(&c.id).copied().unwrap_or(0) >= MIN_PER_CLASS).map(|c| c.id.clone()).collect()
    }

    /// Classes still short of `MIN_PER_CLASS`, and by how many.
    fn short(&self) -> Vec<(String, usize)> {
        let set = self.set.iter().flat_map(|s| &s.classes);
        set.filter_map(|c| MIN_PER_CLASS.checked_sub(self.health.done.get(&c.id).copied().unwrap_or(0)).filter(|n| *n > 0).map(|n| (c.name.clone(), n))).collect()
    }

    // --- actions (all long work on threads) ---------------------------------------

    /// (Re)scan the project's folders when they (or the project) changed since the last scan.
    fn ensure_scan(&mut self, ctx: &egui::Context) {
        let Some(project) = self.project.clone() else { return };
        let key = (project, self.folders());
        if self.scanned.as_ref() == Some(&key) || self.jobs.contains_key(&J::Scan) {
            return;
        }
        self.jobs.insert(J::Scan, spawn(ctx, move |tx, _| {
            let files: Vec<PathBuf> = key.1.iter().flat_map(|d| loader::list_dir(d)).collect();
            let infos = files.into_iter().map(|path| scan_file(path, &key.0)).collect();
            tx.send(Msg::Scan(key, infos));
        }));
    }

    fn select_project(&mut self, ctx: &egui::Context, name: &str) {
        if let Err(e) = notes::set_active_project(name) {
            self.msg = Some(format!("Couldn't set the active project: {e}"));
        }
        self.refresh(ctx);
    }

    fn create_project(&mut self, ctx: &egui::Context, name: &str) {
        match notes::save_project(&notes::LabelSet { name: name.to_string(), ..Default::default() }) {
            Ok(()) => self.select_project(ctx, name),
            Err(e) => self.msg = Some(format!("Couldn't create the project: {e}")),
        }
    }

    fn add_folder(&mut self, d: &Path) {
        let Some(p) = self.project.clone() else { return };
        match notes::add_folder(&p, d) {
            Ok(()) => self.set = notes::load_project(&p).ok(),
            Err(e) => self.msg = Some(format!("Couldn't add the folder: {e}")),
        }
    }

    fn remove_folder(&mut self, d: &Path) {
        let Some(mut set) = self.project.as_deref().and_then(|p| notes::load_project(p).ok()) else { return };
        set.folders.retain(|f| f != d);
        match notes::save_project(&set) {
            Ok(()) => self.set = Some(set),
            Err(e) => self.msg = Some(format!("Couldn't remove the folder: {e}")),
        }
    }

    /// The Train button: install the tools if missing, reuse the newest dataset version when the
    /// done images and their labels haven't changed since (else cut a new one), then train.
    fn start_train(&mut self, ctx: &egui::Context) {
        let Some(set) = self.set.clone() else { return };
        let opts = dataset::Opts { tile: self.p.tile, classes: self.ready(), ..Default::default() };
        let topts = train::TrainOpts { epochs: self.p.epochs, batch: self.p.batch, resolution: self.p.res, ..Default::default() };
        let install = matches!(self.env, Some(train::EnvState::Missing));
        let files = self.scope_files();
        (self.curve, self.epochs, self.train_end) = (Vec::new(), self.p.epochs, None);
        self.log.clear();
        self.jobs.insert(J::Train, spawn(ctx, move |tx, cancel| {
            let fail = |e: String| tx.send(Msg::Train(train::Event::Failed(if cancel.load(Ordering::Relaxed) { train::CANCELLED.into() } else { e })));
            if install {
                let t2 = tx.clone();
                let r = train::install_env(&move |s: &str, p| t2.progress(p, format!("Installing training tools · {s}")), cancel);
                tx.send(Msg::Env(train::env_state()));
                if let Err(e) = r {
                    return fail(format!("Installing the training tools failed: {e}"));
                }
            }
            tx.progress(0.0, "Checking labels");
            let root = datasets_dir(&set.name);
            let fp = dataset::fingerprint(&files, &set, &opts);
            let ds = match dataset::versions(&root).into_iter().next().filter(|v| v.fingerprint == fp) {
                Some(v) => {
                    tx.log(format!("Labels unchanged since dataset {}: reusing it", name_of(&v.path)));
                    v.path
                }
                None => {
                    let out = unique_dir(&root, &stamp(&notes::iso_utc(notes::now())));
                    let t2 = tx.clone();
                    if let Err(e) = dataset::export(&files, &set, &opts, &out, &move |p| t2.progress(p, "Creating a dataset version from the done images"), cancel) {
                        let _ = std::fs::remove_dir_all(&out); // never leave half a version
                        return fail(format!("Creating the dataset failed: {e}"));
                    }
                    tx.log(format!("Dataset {} created", name_of(&out)));
                    tx.send(Msg::Versions(dataset::versions(&root)));
                    out
                }
            };
            tx.progress(0.0, "Starting training");
            let run = match train::start(&ds, &topts, &ds.join("run")) {
                Ok(r) => r,
                Err(e) => return fail(e.to_string()),
            };
            let mut stopping = false;
            loop {
                match run.events().recv_timeout(Duration::from_millis(200)) {
                    Ok(e) => {
                        if let train::Event::Epoch { epoch, epochs, .. } = &e {
                            tx.progress(*epoch as f32 / (*epochs).max(1) as f32, format!("Training · epoch {epoch} of {epochs}"));
                        }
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
                    tx.progress(0.0, "Stopping (saving a checkpoint)…");
                    run.cancel();
                }
            }
        }));
    }

    /// Label mode's "Suggest": run the active model on one image, keeping every box scoring
    /// >= `SUGGEST_MIN` (the editor's confidence slider filters them live). Err = why it can't run.
    pub fn suggest(&mut self, ctx: &egui::Context, file: &Path) -> Result<(), &'static str> {
        if self.running(J::Detect).is_some() {
            return Err("Detection is already running");
        }
        if self.active_model().is_none() {
            return Err("No trained model yet");
        }
        self.start_detect(ctx, vec![file.to_path_buf()], SUGGEST_MIN);
        Ok(())
    }

    /// Run the active model on `files` (keeps >= `SUGGEST_MIN`; the panel slider filters).
    /// Panel's "Find in this folder". Same Err reasons as `suggest`.
    // ponytail: contract stub (PLAN §11); ai-studio-v3 adds the folder to the project and skips done images upstream
    pub fn find(&mut self, ctx: &egui::Context, files: Vec<PathBuf>) -> Result<(), &'static str> {
        if self.running(J::Detect).is_some() {
            return Err("Detection is already running");
        }
        if self.active_model().is_none() {
            return Err("No trained model yet");
        }
        self.start_detect(ctx, files, SUGGEST_MIN);
        Ok(())
    }

    /// The one next action for the Annotate panel, from the Studio's own health scan
    /// (may start a background scan; cheap to call every frame).
    // ponytail: contract stub (PLAN §11); ai-studio-v3 computes it
    pub fn next_step(&mut self, _ctx: &egui::Context) -> NextStep {
        match &self.project {
            None => NextStep::NoProject,
            Some(_) => NextStep::Label,
        }
    }

    /// Open the Studio on Train (the panel's "Train…" / "Retrain").
    pub fn open_train(&mut self, ctx: &egui::Context) {
        self.p.tab = Tab::Train;
        if !self.open {
            self.toggle(ctx);
        }
    }

    /// Progress 0..1 of the running detection (`suggest` or Studio's batch), if any.
    pub fn suggest_progress(&self) -> Option<f32> {
        self.running(J::Detect).map(|j| j.progress)
    }

    fn start_detect(&mut self, ctx: &egui::Context, files: Vec<PathBuf>, min: f32) {
        let Some(model) = self.active_model().cloned() else { return };
        self.detect_end = None;
        let colors: HashMap<String, [u8; 4]> = self.set.iter().flat_map(|s| &s.classes).map(|c| (c.id.clone(), c.color)).collect();
        self.jobs.insert(J::Detect, spawn(ctx, move |tx, cancel| tx.send(Msg::Detected(run_detect(tx, cancel, &model, &files, min, &colors)))));
    }

    fn import_model(&mut self, ctx: &egui::Context) {
        let (Some(dir), Some(src)) = (self.models_dir(), rfd::FileDialog::new().add_filter("P1Viewer model", &["p1model"]).pick_file()) else { return };
        let dst = dir.join(src.file_name().unwrap_or_default());
        match detect::read_meta(&src).and_then(|_| std::fs::create_dir_all(&dir)).and_then(|_| std::fs::copy(&src, &dst)) {
            Ok(_) => self.list_models(ctx),
            Err(e) => self.msg = Some(format!("Not a valid model: {e}")),
        }
    }

    fn export_model(&mut self, src: &Path) {
        if let Some(dst) = rfd::FileDialog::new().set_file_name(src.file_name().unwrap_or_default().to_string_lossy()).save_file() {
            if let Err(e) = std::fs::copy(src, &dst) {
                self.msg = Some(format!("Export failed: {e}"));
            }
        }
    }

    /// Delete a model file or a dataset version folder (only inside the app's data folder).
    fn delete(&mut self, ctx: &egui::Context, p: &Path) {
        let r = if p.is_dir() && p.starts_with(iiq::user_dir(false).join("datasets")) { std::fs::remove_dir_all(p) } else { std::fs::remove_file(p) };
        if let Err(e) = r {
            self.msg = Some(format!("Delete failed: {e}"));
        }
        self.list_models(ctx);
        self.list_versions(ctx);
    }
}

/// What the user should do next (Annotate panel's "Next" line). PLAN §11.
#[derive(Clone, Debug, PartialEq)]
pub enum NextStep {
    /// No active project: create one.
    NoProject,
    /// Keep labelling (no class close to ready yet).
    Label,
    /// Labels are enough but the split needs `more` done images for validation.
    MarkDone { more: usize },
    /// Ready to train these class names.
    Train { classes: Vec<String> },
    /// A model exists and `new` labels were added since its dataset.
    Retrain { new: usize },
    /// A model is in use and nothing changed: run it on the folder.
    Find,
    /// Training / detection running, progress 0..1.
    Working(f32),
}

/// Lowest score `suggest` keeps.
pub const SUGGEST_MIN: f32 = 0.05;

fn datasets_dir(project: &str) -> PathBuf {
    iiq::user_dir(false).join("datasets").join(project)
}

/// `<root>/<stamp>`, or `<stamp>-2…` if taken (two versions in one minute).
fn unique_dir(root: &Path, stamp: &str) -> PathBuf {
    (1..).map(|i| root.join(if i == 1 { stamp.to_string() } else { format!("{stamp}-{i}") })).find(|p| !p.exists()).unwrap()
}

fn name_of(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// One image of the scan: done mark, labels, pending suggestions, tiny boxes.
fn scan_file(path: PathBuf, project: &str) -> FileInfo {
    let list = notes::load(&path);
    let labels: Vec<&Note> = list.iter().filter(|n| n.is_label()).collect();
    let mut counts = BTreeMap::new();
    for n in &labels {
        *counts.entry(n.class.clone().unwrap_or_default()).or_insert(0) += 1;
    }
    let tiny = match labels.is_empty() {
        true => 0,
        false => dims(&path).map_or(0, |(w, h)| labels.iter().filter(|n| ((n.pos[2] - n.pos[0]).abs() * w as f32).min((n.pos[3] - n.pos[1]).abs() * h as f32) < TINY_PX).count()),
    };
    FileInfo { done: notes::is_done(&path, project), counts, pending: list.iter().filter(|n| matches!(n.status, Status::Suggested { .. })).count(), tiny, path }
}

/// Source pixel size, from the header only.
fn dims(p: &Path) -> Option<(u32, u32)> {
    if loader::is_iiq(p) {
        return iiq::read_meta(p).ok().map(|m| (m.width, m.height));
    }
    image::image_dimensions(p).ok()
}

/// Label totals and the validation check, as an export of the done images would split them.
fn health(files: &[FileInfo]) -> Health {
    let mut h = Health::default();
    let done: Vec<&FileInfo> = files.iter().filter(|f| f.done).collect();
    for f in files {
        for (c, n) in &f.counts {
            let m = if f.done { &mut h.done } else { &mut h.open };
            *m.entry(c.clone()).or_insert(0) += n;
        }
    }
    let split = dataset::split_of(&done.iter().map(|f| f.path.as_path()).collect::<Vec<_>>(), dataset::Opts::default().val_frac);
    let valid: BTreeSet<&String> = done.iter().zip(&split).filter(|(_, s)| **s == 1).flat_map(|(f, _)| f.counts.keys()).collect();
    h.no_valid = !done.is_empty() && !split.contains(&1);
    if !h.no_valid {
        h.not_in_valid = h.done.keys().filter(|c| !valid.contains(c)).cloned().collect();
    }
    h
}

/// "≈ 40 s", "≈ 3 min", "≈ 1 h 20 min".
fn duration(secs: f32) -> String {
    let m = (secs / 60.0).round() as u32;
    match secs {
        s if s < 90.0 => format!("≈ {:.0} s", (s / 10.0).ceil() * 10.0),
        _ if m < 60 => format!("≈ {m} min"),
        _ => format!("≈ {} h {} min", m / 60, m % 60),
    }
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
                tx.send(Msg::Saved(f.clone()));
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

fn device_name(d: &str) -> &str {
    match d {
        "mps" => "Apple GPU (MPS)",
        "cuda" => "NVIDIA GPU (CUDA)",
        "cpu" => "CPU (slow)",
        d => d,
    }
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
        assert_eq!((duration(2.4 + 20.0), duration(480.0 * 2.4 + 20.0), duration(4000.0)), ("≈ 30 s".into(), "≈ 20 min".into(), "≈ 1 h 7 min".into()));
    }
}
