//! AI Studio (PLAN.md §11): Train (with "Ready?" on top) · Models, over the active project's folders.
//! The Annotate panel is home: it shows `next_step`, runs `suggest` / `find`, and opens Train.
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
use std::time::{Duration, SystemTime};

const PREFS: &str = "ai.studio";
const LOG_LINES: usize = 300;
/// A label box with a side under this many source pixels is flagged in the health check.
const TINY_PX: f32 = 12.0;
const TRASH: &str = if cfg!(windows) { "Recycle Bin" } else { "Trash" };
/// Shown when a model can't be loaded; the raw error goes on hover.
const BROKEN: &str = "This model file is damaged or from a newer P1Viewer. Import it again or train again.";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Train,
    Models,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
struct Prefs {
    /// Legacy: the studio's own folder list, moved into the project once (`reload`).
    folders: Vec<PathBuf>,
    /// Advanced: model size (`train::SIZES`), dataset tile (source px), rounds, batch size.
    /// The resolution follows the tile (`resolution`).
    arch: String,
    tile: u32,
    epochs: u32,
    batch: u32,
    /// project -> the .p1model in use
    active_model: BTreeMap<String, PathBuf>,
    /// Advanced's "Start from".
    start: Start,
}

/// Weights a training run starts from (Advanced).
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
enum Start {
    /// RF-DETR's COCO weights.
    #[default]
    Coco,
    /// The project's model in use (its `weights.pth`).
    InUse,
    /// A `.p1model` (its size, and whether it carries weights, read when picked) or an RF-DETR `.pth`.
    File { path: PathBuf, arch: Option<String> },
}

impl Default for Prefs {
    fn default() -> Self {
        let t = train::TrainOpts::default();
        Prefs { folders: Vec::new(), arch: t.arch, tile: dataset::Opts::default().tile, epochs: t.epochs, batch: t.batch, active_model: BTreeMap::new(), start: Start::Coco }
    }
}

// --- background jobs ----------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum J {
    Scan,
    Env,
    Train,
    /// Installing the training tools (its own button: needs no labels).
    Install,
    Models,
    Versions,
    Detect,
    /// Export or import of a dataset version or a model file.
    Pack,
}

struct FileInfo {
    path: PathBuf,
    /// Marked done in the project (`notes::is_done`).
    done: bool,
    /// Labels (`Note::is_label`) per class id.
    counts: BTreeMap<String, usize>,
    /// Label boxes under `TINY_PX` on a side (only counted while the Studio is open).
    tiny: usize,
}

struct ModelRow {
    path: PathBuf,
    meta: Result<detect::Meta, String>,
    /// Carries training weights: can be a "Start from".
    weights: bool,
}

enum Msg {
    Progress(f32, String),
    /// (generation, project, files, health)
    Scan(u64, String, Vec<FileInfo>, Health),
    Env(train::EnvState),
    Versions(Vec<dataset::Version>),
    Train(train::Event),
    Models(Vec<ModelRow>),
    Provider(String),
    /// (images asked for, summary or error)
    Detected(usize, Result<String, String>),
    /// A model that failed to load, with the raw error.
    Broken(PathBuf, String),
    Saved(PathBuf),
    /// Bytes in the training tools folder.
    EnvSize(u64),
    /// Dataset or model export / import finished: the message, and an imported version to train on.
    Packed(Result<String, String>, Option<PathBuf>),
    /// Banner text and its raw detail (an import that needs the user's attention).
    Banner(String, String),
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

/// Counts of the last scan, for "Ready?" and `next_step`.
#[derive(Default)]
struct Health {
    /// Labels per class in done images (what a dataset gets) and in images not done yet.
    done: BTreeMap<String, usize>,
    open: BTreeMap<String, usize>,
    /// Classes with labels in done images, none of them in the validation split.
    not_in_valid: Vec<String>,
    /// More done images the split needs before it sets any aside for validation (0 = enough).
    more: usize,
    /// `dataset::fingerprint` of what Train would cut now (empty without a project).
    fp: String,
}

/// What a scan depends on besides the folder contents: the notes and projects folders' change
/// times (every notes / done-mark / project save renames a file into them) and the active project.
type DiskKey = (Option<SystemTime>, Option<SystemTime>, Option<String>);

fn disk_key() -> DiskKey {
    let m = |p: PathBuf| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    (m(notes::dir()), m(notes::projects_dir()), notes::active_project())
}

// --- studio -------------------------------------------------------------------

pub struct Studio {
    pub open: bool,
    /// Images whose notes a job rewrote on disk; app.rs hands them to the viewer to reload.
    pub touched: Vec<PathBuf>,
    /// Set by the "Annotate" buttons; app.rs turns Label mode on and clears it.
    pub start_labeling: bool,
    /// One-line message for the viewer's toast (training finished, Find finished); app.rs takes it.
    pub toast: Option<String>,
    /// Set when a folder Find finishes; app.rs switches the filter to Suggestions and clears it.
    pub found: bool,
    /// A dataset import opened this project; app.rs hands it to the Annotate panel.
    pub opened: Option<String>,
    p: Prefs,
    tab: Tab,
    jobs: HashMap<J, Job>,
    project: Option<String>,
    set: Option<notes::LabelSet>,
    /// Bumped whenever the scan is stale; `scanned` = the generation the last scan covered.
    gen: u64,
    scanned: Option<u64>,
    /// When `disk_key` was last compared (egui time), and its value then.
    checked: f64,
    disk: Option<DiskKey>,
    files: Vec<FileInfo>,
    health: Health,
    env: Option<train::EnvState>,
    /// Size of the training tools folder (`train::env_dir`), 0 = not installed.
    env_bytes: Option<u64>,
    versions: Vec<dataset::Version>,
    /// "Train on this once": the training set the next run uses; cleared when it starts.
    /// None = the current labels (a new training set if they changed).
    train_on: Option<PathBuf>,
    /// "Install tools & train": start training once the install finishes.
    train_after: bool,
    /// (round, mAP50) of the current / last run.
    curve: Vec<(u32, Option<f32>)>,
    epochs: u32,
    log: VecDeque<String>,
    /// Last run: the result line, or the error.
    train_end: Option<Result<String, String>>,
    /// Disclosures: Train's "Advanced", its "Show log", Models' "Details".
    details: bool,
    show_log: bool,
    model_details: bool,
    models: Vec<ModelRow>,
    /// Models whose network failed to load (raw error), though their meta reads fine.
    broken: HashMap<PathBuf, String>,
    /// A model file or a dataset version folder waiting for "Move to Trash" in the confirm dialog.
    confirm_delete: Option<PathBuf>,
    provider: Option<String>,
    /// Banner text, and the raw detail shown on hover.
    msg: Option<(String, String)>,
    /// A model file trained for another project whose class ids match the open one, waiting for
    /// "Add to the open project" or "Add to <its project>" (the banner's buttons): (file, its project, it exists here).
    adopt: Option<(PathBuf, String, bool)>,
}

impl Studio {
    pub fn new(ctx: &egui::Context) -> Self {
        let p = ctx.data_mut(|d| d.get_persisted::<Prefs>(Id::unique(PREFS))).unwrap_or_default();
        let mut s = Studio {
            open: false,
            touched: Vec::new(),
            start_labeling: false,
            toast: None,
            found: false,
            opened: None,
            p,
            tab: Tab::Train,
            jobs: HashMap::new(),
            project: None,
            set: None,
            gen: 0,
            scanned: None,
            checked: f64::NEG_INFINITY,
            disk: None,
            files: Vec::new(),
            health: Health::default(),
            env: None,
            env_bytes: None,
            versions: Vec::new(),
            train_on: None,
            train_after: false,
            curve: Vec::new(),
            epochs: 0,
            log: VecDeque::new(),
            train_end: None,
            details: false,
            show_log: false,
            model_details: false,
            models: Vec::new(),
            broken: HashMap::new(),
            confirm_delete: None,
            provider: None,
            msg: None,
            adopt: None,
        };
        // Dev / screenshot aid: `P1_AI_STUDIO=train|models` opens that page at launch.
        if let Ok(t) = std::env::var("P1_AI_STUDIO") {
            s.toggle(ctx);
            s.tab = if t == "models" { Tab::Models } else { Tab::Train };
        }
        s
    }

    /// Open (always on Train) or close.
    pub fn toggle(&mut self, ctx: &egui::Context) {
        self.open = !self.open;
        if self.open {
            self.tab = Tab::Train;
            self.refresh(ctx);
        }
    }

    /// Re-read the project, then rescan labels, env state, versions and models in the background.
    fn refresh(&mut self, ctx: &egui::Context) {
        self.reload(ctx);
        if !self.jobs.contains_key(&J::Train) && !self.jobs.contains_key(&J::Install) {
            self.jobs.insert(J::Env, spawn(ctx, |tx, _| {
                tx.send(Msg::Env(train::env_state()));
                tx.send(Msg::EnvSize(dir_size(&train::env_dir())));
            }));
        }
        self.list_models(ctx);
        self.list_versions(ctx);
    }

    /// Follow the active project (the Annotate panel switches and edits it) and mark the scan stale.
    fn reload(&mut self, ctx: &egui::Context) {
        let name = notes::active_project();
        let mut set = name.as_deref().and_then(|p| notes::load_project(p).ok());
        let project = set.as_ref().and(name);
        // The studio used to keep its own folder list: hand it to the project once.
        if let (Some(p), false) = (&project, self.p.folders.is_empty()) {
            for f in std::mem::take(&mut self.p.folders) {
                let _ = notes::add_folder(p, &f);
            }
            set = notes::load_project(p).ok();
        }
        if project != self.project {
            self.project = project;
            self.train_on = None;
            self.files.clear();
            self.health = Health::default();
            // The old project's models must not run (`active_model` falls back to the list).
            (self.models, self.versions) = (Vec::new(), Vec::new());
            self.list_models(ctx);
            self.list_versions(ctx);
        }
        self.set = set;
        self.gen += 1;
    }

    /// At most once a second: reload when the project or any notes / done mark changed on disk,
    /// then make sure a scan covers the current generation. Cheap enough to call every frame.
    fn sync(&mut self, ctx: &egui::Context) {
        let now = ctx.input(|i| i.time);
        if now >= self.checked + 1.0 || now < self.checked {
            self.checked = now;
            let key = disk_key();
            if self.disk.as_ref() != Some(&key) {
                self.disk = Some(key);
                self.reload(ctx);
            }
        }
        self.ensure_scan(ctx);
    }

    fn list_models(&mut self, ctx: &egui::Context) {
        let Some(project) = self.project.clone() else {
            self.models.clear();
            return;
        };
        self.jobs.insert(J::Models, spawn(ctx, move |tx, _| {
            let v = train::list_models(&project); // newest first
            tx.send(Msg::Models(v.into_iter().map(|path| ModelRow { meta: detect::read_meta(&path).map_err(|e| e.to_string()), weights: train::has_weights(&path), path }).collect()));
        }));
    }

    fn list_versions(&mut self, ctx: &egui::Context) {
        let Some(p) = self.project.clone() else {
            self.versions.clear();
            return;
        };
        self.jobs.insert(J::Versions, spawn(ctx, move |tx, _| tx.send(Msg::Versions(dataset::versions(&datasets_dir(&p))))));
    }

    /// A training run or a detection is working (project rename / delete must wait).
    pub fn busy(&self) -> bool {
        self.jobs.contains_key(&J::Train) || self.jobs.contains_key(&J::Detect) || self.jobs.contains_key(&J::Pack)
    }

    /// The model Suggest and Find run (`active_model`), for the Annotate panel.
    pub fn model(&self) -> Option<&PathBuf> {
        self.active_model()
    }

    /// The model in use: the one chosen with "Use", else the newest readable one.
    fn active_model(&self) -> Option<&PathBuf> {
        self.p.active_model.get(self.project.as_ref()?).filter(|p| self.models.iter().any(|m| &m.path == *p)).or_else(|| self.models.iter().find(|m| m.meta.is_ok()).map(|m| &m.path))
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
                Msg::Scan(gen, project, files, health) => {
                    if self.project.as_ref() == Some(&project) {
                        (self.files, self.health, self.scanned) = (files, health, Some(gen));
                    }
                }
                Msg::Env(s) => self.env = Some(s),
                Msg::EnvSize(b) => self.env_bytes = Some(b),
                Msg::Versions(v) => self.versions = v,
                Msg::Banner(m, raw) => self.msg = Some((m, raw)),
                Msg::Packed(r, version) => {
                    self.toast = Some(r.unwrap_or_else(|e| e));
                    self.reload(ctx); // an import may have switched the project
                    self.list_versions(ctx);
                    self.list_models(ctx);
                    if version.is_some() {
                        (self.train_on, self.opened) = (version, self.project.clone());
                    }
                }
                Msg::Train(e) => match e {
                    train::Event::Log(l) => {
                        self.log.push_back(l);
                        if self.log.len() > LOG_LINES {
                            self.log.pop_front();
                        }
                    }
                    train::Event::Epoch { epoch, epochs, map50, .. } => {
                        self.epochs = epochs;
                        self.curve.push((epoch, map50));
                    }
                    train::Event::Done { model } => {
                        // Put in use for the project it was trained for (the user may have switched since).
                        let meta = detect::read_meta(&model).ok();
                        if let Some(m) = &meta {
                            self.p.active_model.insert(m.project.clone(), model.clone());
                        }
                        let s = meta.as_ref().map_or_else(|| "Model ready.".into(), result_line);
                        if !self.open {
                            self.toast = Some(s.clone()); // the Studio stays open on the result
                        }
                        self.train_end = Some(Ok(s));
                        self.list_models(ctx);
                        self.list_versions(ctx);
                    }
                    train::Event::Failed(e) => {
                        self.train_end = Some(Err(if e == train::CANCELLED { "Stopped.".into() } else { e }));
                        self.list_versions(ctx);
                    }
                },
                Msg::Models(v) => self.models = v,
                Msg::Progress(..) => unreachable!("handled per job"),
                Msg::Provider(p) => self.provider = Some(p),
                Msg::Saved(p) => self.touched.push(p),
                Msg::Broken(p, e) => {
                    self.broken.insert(p, e);
                }
                Msg::Detected(n, r) => {
                    // One image: the panel shows its suggestions; a folder run reports here.
                    match r {
                        Ok(s) if n > 1 => {
                            self.found = !s.starts_with("Found 0 "); // ponytail: count via the message, it's ours
                            self.toast = Some(s);
                        }
                        Ok(_) => {}
                        Err(e) => self.toast = Some(e),
                    }
                    self.gen += 1; // recount
                }
            }
        }
        // "Install tools & train": the install ended; train if it worked and nothing blocks now.
        if self.train_after && self.running(J::Install).is_none() {
            self.train_after = false;
            if matches!(self.env, Some(train::EnvState::Ready { .. })) && self.running(J::Train).is_none() && self.train_line().0 {
                self.start_train(ctx);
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
    fn ready(&self) -> Vec<&notes::Class> {
        self.set.iter().flat_map(|s| &s.classes).filter(|c| self.health.done.get(&c.id).copied().unwrap_or(0) >= MIN_PER_CLASS).collect()
    }

    /// The dataset version the in-use model was trained on, if this app still has it.
    fn model_version(&self) -> Option<&dataset::Version> {
        let m = self.active_model()?;
        let name = self.models.iter().find(|r| &r.path == m)?.meta.as_ref().ok()?.dataset["version"].as_str()?;
        self.versions.iter().find(|v| name_of(&v.path) == name)
    }

    /// What changed since the in-use model's dataset (counts), or None without a model in use.
    /// A dataset this app no longer has (imported model, deleted version, or one made before
    /// versions recorded labels) gives all zeros: Next says Find, Train stays enabled.
    fn since_model(&self) -> Option<Since> {
        self.active_model()?;
        let Some(v) = self.model_version().filter(|v| !v.stats.labels.is_empty()) else { return Some(Since::default()) };
        let had = &v.stats.labels;
        let new = self.ready().iter().map(|c| self.health.done.get(&c.id).copied().unwrap_or(0).saturating_sub(had.get(&c.id).copied().unwrap_or(0))).sum();
        let done = self.files.iter().filter(|f| f.done).count();
        Some(Since { labels: had.values().sum(), new, images: v.stats.images, new_images: done.saturating_sub(v.stats.images) })
    }

    /// Train would cut exactly the in-use model's training set (same done images, boxes, rejected
    /// suggestions, classes and tile) with the same Advanced settings: nothing to learn.
    fn up_to_date(&self) -> bool {
        let same = self.model_version().is_some_and(|v| !v.fingerprint.is_empty() && v.fingerprint == self.health.fp);
        same && self.scanned.is_some() && !self.settings_changed()
    }

    /// The weights file Advanced's "Start from" points at (None = COCO), or why it can't be used.
    fn start_point(&self) -> Result<Option<PathBuf>, String> {
        self.start_of(&self.p.start)
    }

    fn start_of(&self, start: &Start) -> Result<Option<PathBuf>, String> {
        let size = |a: &str| train::size_name(a).to_string();
        match start {
            Start::Coco => Ok(None),
            Start::InUse => {
                let row = self.active_model().and_then(|m| self.models.iter().find(|r| &r.path == m)).ok_or("No model in use yet.")?;
                let arch = row.meta.as_ref().map(|m| m.arch.clone()).map_err(|_| BROKEN.to_string())?;
                if !row.weights {
                    Err("The model in use was saved without training weights (older P1Viewer): start from RF-DETR base.".into())
                } else if arch != self.p.arch {
                    Err(format!("The model in use is {}: set Model size to {} to start from it.", size(&arch), size(&arch)))
                } else {
                    Ok(Some(row.path.clone()))
                }
            }
            Start::File { path, arch } => match arch {
                Some(a) if *a != self.p.arch => Err(format!("{} is {}: set Model size to {} to start from it.", name_of(path), size(a), size(a))),
                _ if !path.exists() => Err(format!("{} is gone: pick another start.", name_of(path))),
                _ => Ok(Some(path.clone())),
            },
        }
    }

    /// Advanced's "Model file…": a `.p1model` with weights (its size is kept), or an RF-DETR `.pth`.
    fn pick_start(&mut self) {
        let Some(path) = rfd::FileDialog::new().add_filter("P1Viewer model or RF-DETR weights", &["p1model", "pth"]).pick_file() else { return };
        if path.extension().is_some_and(|e| e == "pth") {
            self.p.start = Start::File { path, arch: None };
            return;
        }
        match detect::read_meta(&path) {
            Ok(_) if !train::has_weights(&path) => self.msg = Some((format!("{} was saved without training weights (older P1Viewer), so training can't start from it.", name_of(&path)), String::new())),
            Ok(m) => self.p.start = Start::File { path, arch: Some(m.arch) },
            Err(e) => self.msg = Some(("This file isn't a P1Viewer model, or it is damaged.".into(), e.to_string())),
        }
    }

    /// Training settings (Advanced) differ from the in-use model's; unknown counts as different.
    fn settings_changed(&self) -> bool {
        let m = self.active_model().and_then(|m| self.models.iter().find(|r| &r.path == m)).and_then(|r| r.meta.as_ref().ok());
        let res = resolution(&self.p.arch, self.p.tile);
        m.is_none_or(|m| (m.arch.as_str(), m.tile, m.resolution, m.epochs, m.batch) != (self.p.arch.as_str(), self.p.tile, res, self.p.epochs, self.p.batch))
    }

    /// The Train page's one sentence (same rule and words as the Annotate panel's Next line), an
    /// image to Show for it, and whether Train could run now if the training tools were installed.
    fn train_line(&self) -> (bool, String, Option<PathBuf>) {
        let Some(set) = &self.set else { return (false, String::new(), None) };
        if self.scanned.is_none() {
            return (false, "Counting images…".into(), None);
        }
        if let Some(v) = self.train_on.as_ref().and_then(|p| self.versions.iter().find(|v| &v.path == p)) {
            return (true, format!("Training set of {} (chosen in Advanced).", view::pretty(&name_of(&v.path))), None); // trained as it is
        }
        let not_done = |labelled: bool| self.files.iter().find(|f| !f.done && (!labelled || !f.counts.is_empty())).map(|f| f.path.clone());
        let ready: Vec<String> = self.ready().iter().map(|c| c.name.clone()).collect();
        match decide(true, None, ready, self.health.more, None) {
            NextStep::Label => (false, label_hint(&set.classes, &self.health), not_done(true)),
            NextStep::MarkDone { more } => (false, format!("Mark {} done to train (some are kept aside to test the model).", plural(more, "more image")), not_done(true).or_else(|| not_done(false))),
            NextStep::Train { classes } => match (self.start_point(), self.since_model()) {
                (Err(e), _) => (false, format!("Start from: {e}"), None),
                _ if self.up_to_date() => (false, "Up to date: your model already learned from these done images with these settings.".into(), None),
                (_, Some(s)) if s.new > 0 => (true, format!("{} since your model.", plural(s.new, "new label")), None),
                _ => (true, format!("Ready to train {}.", classes.join(", ")), None),
            },
            _ => (false, String::new(), None), // decide gives only the three above without a model or a job
        }
    }

    // --- actions (all long work on threads) ---------------------------------------

    /// Scan the project's folders unless a scan already covers the current generation.
    fn ensure_scan(&mut self, ctx: &egui::Context) {
        let Some(project) = self.project.clone() else { return };
        if self.scanned == Some(self.gen) || self.jobs.contains_key(&J::Scan) {
            return;
        }
        let (gen, folders, full, set, tile) = (self.gen, self.folders(), self.open, self.set.clone(), self.p.tile);
        self.jobs.insert(J::Scan, spawn(ctx, move |tx, _| {
            let files: Vec<PathBuf> = folders.iter().flat_map(|d| loader::list_dir(d)).collect();
            let infos: Vec<FileInfo> = files.iter().map(|path| scan_file(path.clone(), &project, full)).collect();
            let mut h = health(&infos);
            if let Some(set) = set {
                // Same opts as `start_train`. ponytail: re-reads the done images' notes the scan just
                // read; hand them over if scans of big projects get slow.
                let classes = set.classes.iter().filter(|c| h.done.get(&c.id).copied().unwrap_or(0) >= MIN_PER_CLASS).map(|c| c.id.clone()).collect();
                h.fp = dataset::fingerprint(&files, &set, &dataset_opts(tile, classes));
            }
            tx.send(Msg::Scan(gen, project, infos, h));
        }));
    }

    fn add_folder(&mut self, d: &Path) {
        let Some(p) = self.project.clone() else { return };
        match notes::add_folder(&p, d) {
            Ok(()) => {
                self.set = notes::load_project(&p).ok();
                self.gen += 1;
            }
            Err(e) => self.msg = Some((format!("Couldn't add the folder {}.", name_of(d)), e.to_string())),
        }
    }

    fn remove_folder(&mut self, d: &Path) {
        let Some(mut set) = self.project.as_deref().and_then(|p| notes::load_project(p).ok()) else { return };
        set.folders.retain(|f| f != d);
        match notes::save_project(&set) {
            Ok(()) => {
                self.set = Some(set);
                self.gen += 1;
            }
            Err(e) => self.msg = Some(("Couldn't remove the folder.".into(), e.to_string())),
        }
    }

    /// "Install training tools": download the Python env (needs no project or labels).
    fn install_tools(&mut self, ctx: &egui::Context) {
        self.jobs.insert(J::Install, spawn(ctx, |tx, cancel| {
            let t2 = tx.clone();
            let r = train::install_env(&move |s: &str, p| t2.progress(p, format!("Installing training tools · {s}")), cancel);
            tx.send(Msg::Env(train::env_state()));
            tx.send(Msg::EnvSize(dir_size(&train::env_dir())));
            match r {
                Ok(()) => tx.send(Msg::Packed(Ok("Training tools installed".into()), None)),
                Err(_) if cancel.load(Ordering::Relaxed) => {}
                Err(e) => tx.send(Msg::Banner("Installing the training tools failed. Check the internet connection and try again.".into(), e.to_string())),
            }
        }));
    }

    /// The Train button: reuse the newest dataset version when the done images and their labels
    /// haven't changed since (else cut a new one), then train.
    fn start_train(&mut self, ctx: &egui::Context) {
        let Some(set) = self.set.clone() else { return };
        let opts = dataset_opts(self.p.tile, self.ready().iter().map(|c| c.id.clone()).collect());
        let (arch, res) = (self.p.arch.clone(), resolution(&self.p.arch, self.p.tile));
        let start = self.start_point().ok().flatten(); // the Train button is blocked on Err
        let topts = train::TrainOpts { arch, epochs: self.p.epochs, batch: self.p.batch, resolution: res, start, ..Default::default() };
        let chosen = self.train_on.take().filter(|p| p.join("dataset.json").exists()); // "once"
        let files = self.scope_files();
        (self.curve, self.epochs, self.train_end) = (Vec::new(), self.p.epochs, None);
        self.log.clear();
        self.jobs.insert(J::Train, spawn(ctx, move |tx, cancel| {
            let fail = |e: String| tx.send(Msg::Train(train::Event::Failed(if cancel.load(Ordering::Relaxed) { train::CANCELLED.into() } else { e })));
            tx.progress(0.0, "Checking labels");
            let root = datasets_dir(&set.name);
            let fp = dataset::fingerprint(&files, &set, &opts);
            let ds = match chosen.map(|p| (p, true)).or_else(|| dataset::versions(&root).into_iter().next().filter(|v| v.fingerprint == fp).map(|v| (v.path, false))) {
                Some((p, true)) => {
                    tx.log(format!("Training on the chosen training set {}", name_of(&p)));
                    p
                }
                Some((v, _)) => {
                    tx.log(format!("Labels unchanged since training set {}: reusing it", name_of(&v)));
                    v
                }
                None => {
                    let out = unique_dir(&root, &stamp(&notes::iso_utc(notes::now())));
                    let t2 = tx.clone();
                    if let Err(e) = dataset::export(&files, &set, &opts, &out, &move |p| t2.progress(p, "Preparing the done images"), cancel) {
                        let _ = std::fs::remove_dir_all(&out); // never leave half a version
                        return fail(format!("Preparing the images failed: {e}"));
                    }
                    tx.log(format!("Training set {} created", name_of(&out)));
                    tx.send(Msg::Versions(dataset::versions(&root)));
                    out
                }
            };
            tx.progress(0.0, "Starting training");
            if train::resumable(&ds.join("run"), &topts) {
                tx.log("Continuing the stopped run");
            }
            let run = match train::start(&ds, &topts, &ds.join("run")) {
                Ok(r) => r,
                Err(e) => return fail(e.to_string()),
            };
            let mut stopping = false;
            loop {
                match run.events().recv_timeout(Duration::from_millis(200)) {
                    Ok(e) => {
                        if let train::Event::Epoch { epoch, epochs, .. } = &e {
                            tx.progress(*epoch as f32 / (*epochs).max(1) as f32, format!("Training · round {epoch} of {epochs}"));
                        }
                        let end = matches!(e, train::Event::Done { .. } | train::Event::Failed(_));
                        // Promise "continue" only when the checkpoint is there and matches Advanced.
                        let e = match e {
                            train::Event::Failed(c) if c == train::CANCELLED && train::resumable(&ds.join("run"), &topts) => {
                                train::Event::Failed("Stopped. Train again with the same labels and settings to continue where it left off.".into())
                            }
                            e => e,
                        };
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

    /// Why `suggest` / `find` can't run now.
    fn detect_blocked(&self) -> Option<&'static str> {
        if self.running(J::Detect).is_some() {
            Some("Find is already running")
        } else if self.active_model().is_none() {
            Some("No trained model yet")
        } else {
            None
        }
    }

    /// Label mode's "Suggest": run the model in use on one image, keeping every box scoring
    /// >= `keep_min` (the panel's confidence slider filters them live). Err = why it can't run.
    pub fn suggest(&mut self, ctx: &egui::Context, file: &Path) -> Result<(), &'static str> {
        if let Some(why) = self.detect_blocked() {
            return Err(why);
        }
        self.start_detect(ctx, vec![file.to_path_buf()]);
        Ok(())
    }

    /// The panel's "Find in this folder": add the files' folders to the project, then run the
    /// model in use on exactly `files` (the panel passes the folder's not-done images; one marked
    /// done meanwhile is skipped), keeping >= `keep_min`. The result arrives as a toast. Same Err
    /// reasons as `suggest`.
    pub fn find(&mut self, ctx: &egui::Context, files: Vec<PathBuf>) -> Result<(), &'static str> {
        if let Some(why) = self.detect_blocked() {
            return Err(why);
        }
        if files.is_empty() {
            return Err("No images left to check here");
        }
        for d in files.iter().filter_map(|f| f.parent()).collect::<BTreeSet<_>>() {
            self.add_folder(d);
        }
        self.start_detect(ctx, files);
        Ok(())
    }

    /// The one next action for the Annotate panel, from the same scan as "Ready?". Cheap every
    /// frame: rescans in the background (Studio open or not) only when notes, done marks or the
    /// project changed on disk.
    pub fn next_step(&mut self, ctx: &egui::Context) -> NextStep {
        self.sync(ctx);
        let working = self.running(J::Train).or(self.running(J::Detect)).map(|j| j.progress);
        let ready = self.ready().iter().map(|c| c.name.clone()).collect();
        decide(self.project.is_some(), working, ready, self.health.more, self.since_model())
    }

    /// Open the Studio on Train (the panel's "Train…").
    pub fn open_train(&mut self, ctx: &egui::Context) {
        if !self.open {
            self.toggle(ctx);
        }
        self.tab = Tab::Train;
    }

    /// Progress 0..1 of the running detection (`suggest` or `find`), if any.
    pub fn suggest_progress(&self) -> Option<f32> {
        self.running(J::Detect).map(|j| j.progress)
    }

    fn start_detect(&mut self, ctx: &egui::Context, files: Vec<PathBuf>) {
        let Some(model) = self.active_model().cloned() else { return };
        let colors: HashMap<String, [u8; 4]> = self.set.iter().flat_map(|s| &s.classes).map(|c| (c.id.clone(), c.color)).collect();
        let show = self.set.as_ref().and_then(|s| s.min_score).unwrap_or(0.5);
        // Find (many files) skips images marked done since it started; Suggest runs on what it's asked.
        let skip_done = (files.len() > 1).then(|| self.project.clone()).flatten();
        self.jobs.insert(J::Detect, spawn(ctx, move |tx, cancel| {
            let r = run_detect(tx, cancel, &model, &files, show, skip_done.as_deref(), &colors);
            tx.send(Msg::Detected(files.len(), r))
        }));
    }

    /// Copy a .p1model into the project it was trained for (`train::import_model`) and say so
    /// when that isn't the open one, or when it finds classes that project doesn't have. A model
    /// of another project whose class ids all exist in the open one waits in `adopt` instead.
    fn import_model(&mut self, ctx: &egui::Context) {
        let Some(src) = rfd::FileDialog::new().add_filter("P1Viewer model", &["p1model"]).pick_file() else { return };
        let meta = match detect::read_meta(&src) {
            Ok(m) => m,
            Err(e) => return self.msg = Some(("This file isn't a P1Viewer model, or it is damaged.".into(), e.to_string())),
        };
        if let (Some(open), Some(set)) = (&self.project, &self.set) {
            if &meta.project != open && !meta.classes.is_empty() && meta.classes.iter().all(|c| set.class(&c.id).is_some()) {
                let exists = notes::load_project(&meta.project).is_ok();
                self.adopt = Some((src, meta.project, exists));
                return;
            }
        }
        self.copy_model(ctx, src, None);
    }

    /// Copy a model file into `to` (else its own project) off the UI thread; banner as `import_note`.
    fn copy_model(&mut self, ctx: &egui::Context, src: PathBuf, to: Option<String>) {
        let open = self.project.clone();
        self.jobs.insert(J::Pack, spawn(ctx, move |tx, _| {
            tx.progress(0.0, "Importing the model…");
            match train::import_model(&src, to.as_deref()).and_then(|dst| detect::read_meta(&dst)) {
                Ok(meta) => {
                    let into = to.unwrap_or(meta.project.clone());
                    let set = notes::load_project(&into).ok();
                    if let Some(m) = import_note(&meta, &into, open.as_deref(), set.as_ref()) {
                        tx.send(Msg::Banner(m, String::new()));
                    }
                    tx.send(Msg::Packed(Ok(format!("Model added to “{into}”")), None));
                }
                Err(e) => tx.send(Msg::Banner("This file isn't a P1Viewer model, or it is damaged.".into(), e.to_string())),
            }
        }));
    }

    fn export_model(&mut self, ctx: &egui::Context, src: &Path) {
        let Some(dst) = rfd::FileDialog::new().set_file_name(src.file_name().unwrap_or_default().to_string_lossy()).save_file() else { return };
        let src = src.to_path_buf();
        self.jobs.insert(J::Pack, spawn(ctx, move |tx, _| {
            tx.progress(0.0, "Exporting the model…");
            let r = std::fs::copy(&src, &dst).map(|_| format!("Model exported to {}", name_of(&dst))).map_err(|e| format!("Export failed: {e}"));
            tx.send(Msg::Packed(r, None));
        }));
    }

    /// Save a dataset version as one `.p1dataset` file, to train on another computer.
    fn export_version(&mut self, ctx: &egui::Context, v: &Path) {
        let name = format!("{} {}.p1dataset", self.project.as_deref().map(train::dir_name).unwrap_or_default(), name_of(v));
        let Some(out) = rfd::FileDialog::new().add_filter("P1Viewer dataset", &["p1dataset"]).set_file_name(name).save_file() else { return };
        let v = v.to_path_buf();
        self.jobs.insert(J::Pack, spawn(ctx, move |tx, _| {
            tx.progress(0.0, "Exporting the training set…");
            let r = dataset::pack(&v, &out).map(|_| format!("Training set exported to {}", name_of(&out))).map_err(|e| format!("Export failed: {e}"));
            tx.send(Msg::Packed(r, None));
        }));
    }

    /// Add a `.p1dataset` to its project (created from the file's classes if missing), open that
    /// project and choose the version for Train.
    fn import_version(&mut self, ctx: &egui::Context) {
        let Some(file) = rfd::FileDialog::new().add_filter("P1Viewer dataset", &["p1dataset"]).pick_file() else { return };
        self.jobs.insert(J::Pack, spawn(ctx, move |tx, _| {
            tx.progress(0.0, "Importing the training set…");
            let r = dataset::unpack(&file, &|p: &str| datasets_dir(p)).and_then(|(mut set, dir)| {
                match notes::load_project(&set.name) {
                    Ok(here) => {
                        if let Some(w) = class_note(&set, &here) {
                            tx.send(Msg::Banner(w, String::new()));
                        }
                    }
                    Err(_) => {
                        set.folders.clear(); // the other computer's image folders
                        notes::save_project(&set)?;
                    }
                }
                notes::set_active_project(&set.name)?;
                Ok((format!("Training set {} added to project {}: ready to train", name_of(&dir), set.name), dir))
            });
            match r {
                Ok((m, dir)) => tx.send(Msg::Packed(Ok(m), Some(dir))),
                Err(e) => tx.send(Msg::Packed(Err(format!("Import failed: {e}")), None)),
            }
        }));
    }

    /// Move a model file or a dataset version folder to the Trash.
    fn delete(&mut self, ctx: &egui::Context, p: &Path) {
        if let Err(e) = trash::delete(p) {
            self.msg = Some((format!("Couldn't move it to the {TRASH}."), e.to_string()));
        }
        if p == train::env_dir() {
            (self.env, self.env_bytes) = (None, None);
            self.refresh(ctx); // shows "Install training tools" again
        }
        self.list_models(ctx);
        self.list_versions(ctx);
    }
}

/// Bytes under `dir` (symlinks not followed); 0 if it doesn't exist.
fn dir_size(dir: &Path) -> u64 {
    let mut total = 0;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            match e.metadata() {
                Ok(m) if m.is_dir() => stack.push(e.path()),
                Ok(m) => total += m.len(),
                Err(_) => {}
            }
        }
    }
    total
}

/// Changes since the in-use model's dataset version (all 0 = that version is unknown here).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Since {
    /// Labels the version had, and labels of ready classes added since.
    labels: usize,
    new: usize,
    /// Images the version had, and done images added since (with or without defects).
    images: usize,
    new_images: usize,
}

/// `next_step` as a pure function of the scan: project?, running job progress, ready class names,
/// done images still needed for validation, and what changed since the model in use.
fn decide(project: bool, working: Option<f32>, ready: Vec<String>, more: usize, model: Option<Since>) -> NextStep {
    if !project {
        return NextStep::NoProject;
    }
    if let Some(p) = working {
        return NextStep::Working(p);
    }
    let trainable = !ready.is_empty() && more == 0;
    match model {
        // ponytail: retrain at +20 % labels (at least 10), or at +20 % done images (at least 5):
        // reviewed images with only rejected suggestions or no defects are negatives worth
        // learning. Smaller changes (a moved box) only unlock the Train button.
        Some(s) if trainable && ((s.new > 0 && s.new * 5 >= s.labels.max(50)) || (s.new_images > 0 && s.new_images * 5 >= s.images.max(25))) => NextStep::Retrain { new: s.new },
        Some(_) => NextStep::Find,
        None if ready.is_empty() => NextStep::Label,
        None if more > 0 => NextStep::MarkDone { more },
        None => NextStep::Train { classes: ready },
    }
}

/// After an import into project `into`: where the model went if not the open project, and
/// classes `into` lacks.
fn import_note(meta: &detect::Meta, into: &str, open: Option<&str>, set: Option<&notes::LabelSet>) -> Option<String> {
    let mut v = Vec::new();
    if open != Some(into) {
        v.push(if into == meta.project { format!("Added to “{into}”, the project it was trained for.") } else { format!("Added to “{into}”.") });
    }
    match set {
        None => v.push("That project doesn't exist here: create it in Annotate (N) to use the model.".into()),
        Some(s) => {
            let unknown: Vec<&str> = meta.classes.iter().filter(|c| s.class(&c.id).is_none()).map(|c| c.name.as_str()).collect();
            if !unknown.is_empty() {
                v.push(format!("It finds classes the project doesn't have ({}): add them in Annotate (N) to review those boxes.", unknown.join(", ")));
            }
        }
    }
    (!v.is_empty()).then(|| v.join(" "))
}

/// A dataset imported into an existing project of the same name: warn when its classes aren't
/// all in the project here (a model trained on it would report classes the project lacks).
fn class_note(file: &notes::LabelSet, here: &notes::LabelSet) -> Option<String> {
    let missing: Vec<&str> = file.classes.iter().filter(|c| here.class(&c.id).is_none()).map(|c| c.name.as_str()).collect();
    (!missing.is_empty()).then(|| format!("This dataset has classes project “{}” doesn't have here ({}): add them in Annotate (N), or its model's boxes show without names.", here.name, missing.join(", ")))
}

/// A model's quality: mAP50 as "61 / 100 (fair)" (`QUALITY_TIP` says what it is).
fn quality(map50: f32) -> String {
    let q = (map50 * 100.0).round();
    // ponytail: poor < 40, fair 40–70, good > 70 is a first guess; tune after a few real trainings.
    let word = if q < 40.0 { "poor" } else if q <= 70.0 { "fair" } else { "good" };
    format!("{q:.0} / 100 ({word})")
}

/// Hover text wherever a quality is shown.
const QUALITY_TIP: &str = "Quality = mAP50 × 100, measured on the images kept aside to test the model. It is high when the model finds the defects with well-placed boxes and few false alarms. It is not the share of defects found. Higher is better.";

/// "Model ready · quality 61 / 100 (fair) · weakest: Rust 40 — label more of it."
fn result_line(m: &detect::Meta) -> String {
    let s = format!("Model ready · quality {}", quality(m.metrics.map50));
    let weakest = m.classes.iter().filter_map(|c| Some((c.name.as_str(), *m.metrics.per_class.get(&c.id)?))).min_by(|a, b| a.1.total_cmp(&b.1));
    match weakest {
        Some((name, v)) if m.classes.len() > 1 => format!("{s} · weakest: {name} {:.0} — label more of it.", v * 100.0),
        _ => format!("{s}."),
    }
}

/// The Annotate panel's "Next" while labelling (`notes.rs` `label_hint`), from the Studio's scan:
/// the class closest to trainable and what it still needs.
fn label_hint(classes: &[notes::Class], h: &Health) -> String {
    let get = |m: &BTreeMap<String, usize>, id: &str| m.get(id).copied().unwrap_or(0);
    let Some(c) = classes.iter().max_by_key(|c| get(&h.done, &c.id)) else { return "Add the defect classes to label.".into() };
    let need = MIN_PER_CLASS.saturating_sub(get(&h.done, &c.id));
    match get(&h.open, &c.id) {
        o if o >= need => format!("Mark images done: {} of {} wait in images not done yet.", plural(o, "label"), c.name),
        o if o > 0 => format!("Label {need} more {} to train ({o} of them in images not done yet).", c.name),
        _ => format!("Label {need} more {} to train.", c.name),
    }
}

/// "1 label", "3 labels".
fn plural(n: usize, word: &str) -> String {
    format!("{n} {word}{}", if n == 1 { "" } else { "s" })
}

/// The resolution a size trains a tile at: the nearest it supports (no control of its own).
fn resolution(arch: &str, tile: u32) -> u32 {
    train::resolutions(arch).into_iter().min_by_key(|r| r.abs_diff(tile)).unwrap_or_else(|| train::valid_resolution(arch, tile))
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
    /// A model exists and enough changed since its dataset: `new` labels were added (0 = the
    /// change is reviewed images: rejected suggestions, no-defect images).
    Retrain { new: usize },
    /// A model is in use and nothing changed: run it on the folder.
    Find,
    /// Training / detection running, progress 0..1.
    Working(f32),
}

/// Lowest score detection stores (lower still if the project's confidence slider is lower):
/// below it a box is almost always noise, and stored boxes count as hard negatives once rejected.
pub const SUGGEST_MIN: f32 = 0.2;

fn keep_min(show: f32) -> f32 {
    SUGGEST_MIN.min(show)
}

/// Dataset options Train uses (and the scan fingerprints).
fn dataset_opts(tile: u32, classes: Vec<String>) -> dataset::Opts {
    dataset::Opts { tile, classes, ..Default::default() }
}

/// `<user_dir>/datasets/<project>`, named like the models folder (`train::dir_name`).
pub fn datasets_dir(project: &str) -> PathBuf {
    iiq::user_dir(false).join("datasets").join(train::dir_name(project))
}

/// `<root>/<stamp>`, or `<stamp>-2…` if taken (two versions in one minute).
fn unique_dir(root: &Path, stamp: &str) -> PathBuf {
    (1..).map(|i| root.join(if i == 1 { stamp.to_string() } else { format!("{stamp}-{i}") })).find(|p| !p.exists()).unwrap()
}

fn name_of(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// One image of the scan: done mark, labels, tiny boxes (`full` only: reads image headers).
fn scan_file(path: PathBuf, project: &str, full: bool) -> FileInfo {
    let list = notes::load(&path);
    let labels: Vec<&Note> = list.iter().filter(|n| n.is_label()).collect();
    let mut counts = BTreeMap::new();
    for n in &labels {
        *counts.entry(n.class.clone().unwrap_or_default()).or_insert(0) += 1;
    }
    let tiny = match labels.is_empty() || !full {
        true => 0,
        false => dims(&path).map_or(0, |(w, h)| labels.iter().filter(|n| ((n.pos[2] - n.pos[0]).abs() * w as f32).min((n.pos[3] - n.pos[1]).abs() * h as f32) < TINY_PX).count()),
    };
    FileInfo { done: notes::is_done(&path, project), counts, tiny, path }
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
    let paths: Vec<&Path> = done.iter().map(|f| f.path.as_path()).collect();
    let val = dataset::Opts::default().val_frac;
    let split = dataset::split_of(&paths, val);
    let valid: BTreeSet<&String> = done.iter().zip(&split).filter(|(_, s)| **s == 1).flat_map(|(f, _)| f.counts.keys()).collect();
    h.more = if done.is_empty() || split.contains(&1) { 0 } else { dataset::done_needed(&paths, val) };
    if h.more == 0 {
        h.not_in_valid = h.done.keys().filter(|c| !valid.contains(c)).cloned().collect();
    }
    h
}

/// Background: run `model` over `files` (skipping those done in `skip_done` by their turn),
/// writing boxes >= `keep_min(show)` as `Suggested` notes. The summary counts those >= `show`.
fn run_detect(tx: &Tx, cancel: &AtomicBool, model: &Path, files: &[PathBuf], show: f32, skip_done: Option<&str>, colors: &HashMap<String, [u8; 4]>) -> Result<String, String> {
    tx.progress(0.0, "Loading model");
    let m = detect::Model::load(model).map_err(|e| {
        tx.send(Msg::Broken(model.to_path_buf(), e.to_string()));
        BROKEN.to_string()
    })?;
    tx.send(Msg::Provider(m.provider.clone()));
    let tag = model.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let (n, mut total, mut hidden, mut failed) = (files.len() as f32, 0, 0, 0);
    for (i, f) in files.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return Err(format!("Cancelled after {i} images ({total} suggestions)"));
        }
        if skip_done.is_some_and(|p| notes::is_done(f, p)) {
            continue;
        }
        let name = f.file_name().unwrap_or_default().to_string_lossy().into_owned();
        tx.progress(i as f32 / n, format!("{name}: decoding"));
        let dets = decode(f).and_then(|img| {
            let t2 = tx.clone();
            let name2 = name.clone();
            m.detect(&img, keep_min(show), &move |p| t2.progress((i as f32 + p) / n, format!("{name2}: finding defects")), cancel).map_err(|e| e.to_string())
        });
        match dets {
            Ok(dets) => {
                let mut list = notes::load(f);
                merge_suggestions(&mut list, &dets, &tag, colors);
                notes::save(f, &list).map_err(|e| format!("Couldn't save notes for {name}: {e}"))?;
                tx.send(Msg::Saved(f.clone()));
                let (s, h) = shown(&list, show);
                (total, hidden) = (total + s, hidden + h);
            }
            Err(_) if cancel.load(Ordering::Relaxed) => return Err(format!("Cancelled after {i} images ({total} suggestions)")),
            Err(_) => failed += 1,
        }
    }
    let skipped = if failed > 0 { format!(", {failed} images couldn't be read") } else { String::new() };
    let below = if hidden > 0 { format!(" (+{hidden} below {:.0} % confidence)", show * 100.0) } else { String::new() };
    Ok(format!("Found {total} possible defect{} in {} image{}{below}{skipped}", if total == 1 { "" } else { "s" }, files.len(), if files.len() == 1 { "" } else { "s" }))
}

/// Suggestions in `list` scoring >= `show` (what the panel shows), and below it.
fn shown(list: &[Note], show: f32) -> (usize, usize) {
    let scores = list.iter().filter_map(|n| match n.status {
        Status::Suggested { score, .. } => Some(score),
        _ => None,
    });
    scores.fold((0, 0), |(a, b), s| if s >= show { (a + 1, b) } else { (a, b + 1) })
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

/// "2026-12-06T09:41:00Z" -> "20261206-0941"; anything shorter or not ASCII unchanged.
fn stamp(iso: &str) -> String {
    match iso.get(..16).filter(|s| s.is_ascii()) {
        Some(s) => format!("{}{}{}-{}{}", &s[0..4], &s[5..7], &s[8..10], &s[11..13], &s[14..16]),
        None => iso.to_string(),
    }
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
        assert_eq!(stamp("2026-12-06T09:4é"), "2026-12-06T09:4é"); // no byte-slice panic
        assert_eq!(shown(&list, 0.8), (2, 0));
        assert_eq!(shown(&list, 0.9), (0, 2));
    }

    #[test]
    fn next_step_decisions() {
        use NextStep::*;
        let rust = || vec!["Rust".to_string()];
        assert_eq!(decide(false, Some(0.5), rust(), 0, None), NoProject);
        assert_eq!(decide(true, Some(0.5), rust(), 0, None), Working(0.5));
        assert_eq!(decide(true, None, vec![], 11, None), Label);
        assert_eq!(decide(true, None, rust(), 11, None), MarkDone { more: 11 });
        assert_eq!(decide(true, None, rust(), 0, None), Train { classes: rust() });
        let s = |labels, new| Some(Since { labels, new, images: 100, new_images: 0 });
        // a model in use: Find until enough new labels (>= 20 %, at least 10) to be worth retraining
        assert_eq!(decide(true, None, rust(), 0, s(400, 79)), Find);
        assert_eq!(decide(true, None, rust(), 0, s(400, 80)), Retrain { new: 80 });
        assert_eq!(decide(true, None, rust(), 0, s(20, 9)), Find);
        assert_eq!(decide(true, None, rust(), 0, s(20, 10)), Retrain { new: 10 });
        assert_eq!(decide(true, None, rust(), 0, Some(Since::default())), Find); // dataset unknown (imported)
        assert_eq!(decide(true, None, rust(), 3, s(100, 50)), Find); // can't train right now
        assert_eq!(decide(true, None, vec![], 0, s(100, 50)), Find);
        // reviewed images without new labels (rejected suggestions, no defects): +20 %, at least 5
        let neg = |images, new_images| Some(Since { labels: 400, new: 0, images, new_images });
        assert_eq!(decide(true, None, rust(), 0, neg(100, 19)), Find);
        assert_eq!(decide(true, None, rust(), 0, neg(100, 20)), Retrain { new: 0 });
        assert_eq!(decide(true, None, rust(), 0, neg(14, 4)), Find);
        assert_eq!(decide(true, None, rust(), 0, neg(14, 5)), Retrain { new: 0 });
    }

    #[test]
    fn import_notes() {
        let class = |id: &str, name: &str| detect::MetaClass { id: id.into(), name: name.into(), ..Default::default() };
        let meta = detect::Meta { project: "Poles A".into(), classes: vec![class("rust", "Rust"), class("nest", "Bird nest")], ..Default::default() };
        let c = |id: &str| notes::Class { id: id.into(), name: id.into(), color: [0; 4], key: None };
        let mut set = notes::LabelSet { name: "Poles A".into(), classes: vec![c("rust")], ..Default::default() };
        assert_eq!(import_note(&meta, "Poles A", Some("Poles A"), Some(&set)).as_deref(), Some("It finds classes the project doesn't have (Bird nest): add them in Annotate (N) to review those boxes."));
        assert!(import_note(&meta, "Poles A", Some("Other"), Some(&set)).unwrap().starts_with("Added to “Poles A”, the project it was trained for. It finds"));
        assert!(import_note(&meta, "Poles A", Some("Other"), None).unwrap().ends_with("doesn't exist here: create it in Annotate (N) to use the model."));
        let file = notes::LabelSet { classes: vec![c("rust"), c("nest")], ..set.clone() };
        assert!(class_note(&file, &set).unwrap().contains("(nest)"));
        set.classes.push(c("nest"));
        assert_eq!(import_note(&meta, "Poles A", Some("Poles A"), Some(&set)), None);
        assert_eq!(import_note(&meta, "Mine", Some("Mine"), Some(&set)), None); // adopted into the open project
        assert_eq!(class_note(&file, &set), None);
        assert_eq!(quality(0.614), "61 / 100 (fair)");
        assert_eq!(quality(0.394), "39 / 100 (poor)");
        assert_eq!(quality(0.71), "71 / 100 (good)");
        let per = |v: &[(&str, f32)]| v.iter().map(|(k, x)| (k.to_string(), *x)).collect();
        let mut m = detect::Meta { classes: vec![class("rust", "Rust"), class("nest", "Bird nest")], ..Default::default() };
        (m.metrics.map50, m.metrics.per_class) = (0.61, per(&[("rust", 0.4), ("nest", 0.8)]));
        assert_eq!(result_line(&m), "Model ready · quality 61 / 100 (fair) · weakest: Rust 40 — label more of it.");
        m.classes.pop();
        assert_eq!(result_line(&m), "Model ready · quality 61 / 100 (fair).");
    }

    #[test]
    fn resolution_follows_tile() {
        assert_eq!(resolution("rfdetr-m", 1120), 1120);
        assert_eq!(resolution("rfdetr-m", 1680), 1344); // nearest the size supports
        assert_eq!(resolution("rfdetr-l", 640), 704); // never below the size's own
        assert_eq!(resolution("rfdetr-n", 640), 640);
    }

    #[test]
    fn label_hints() {
        let c = |id: &str| notes::Class { id: id.into(), name: id.into(), color: [0; 4], key: None };
        let mut h = Health::default();
        assert_eq!(label_hint(&[], &h), "Add the defect classes to label.");
        h.done.insert("rust".into(), 70);
        assert_eq!(label_hint(&[c("nest"), c("rust")], &h), "Label 30 more rust to train.");
        h.open.insert("rust".into(), 5);
        assert_eq!(label_hint(&[c("rust")], &h), "Label 30 more rust to train (5 of them in images not done yet).");
        h.open.insert("rust".into(), 32);
        assert_eq!(label_hint(&[c("rust")], &h), "Mark images done: 32 labels of rust wait in images not done yet.");
    }
}
