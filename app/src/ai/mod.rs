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
const BROKEN: &str = "This model file is damaged or from a newer P1Viewer. Import it again or retrain.";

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
    /// Details: dataset tile (source px), training epochs, batch size and resolution.
    tile: u32,
    epochs: u32,
    batch: u32,
    res: u32,
    /// project -> the .p1model in use
    active_model: BTreeMap<String, PathBuf>,
}

impl Default for Prefs {
    fn default() -> Self {
        let t = train::TrainOpts::default();
        Prefs { folders: Vec::new(), tile: dataset::Opts::default().tile, epochs: t.epochs, batch: t.batch, res: t.resolution, active_model: BTreeMap::new() }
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
    /// Export or import of a dataset version.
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
    /// Dataset export / import finished: the message, and an imported version to train on.
    Packed(Result<String, String>, Option<PathBuf>),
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
    versions: Vec<dataset::Version>,
    /// The dataset version Train uses; None = the current labels (a new version if they changed).
    train_on: Option<PathBuf>,
    curve: Vec<(u32, f32, Option<f32>, Option<f32>)>,
    epochs: u32,
    log: VecDeque<String>,
    /// Last run: the result line, or the error.
    train_end: Option<Result<String, String>>,
    /// The two "Details" disclosures (Train, Models).
    details: bool,
    model_details: bool,
    models: Vec<ModelRow>,
    /// Models whose network failed to load (raw error), though their meta reads fine.
    broken: HashMap<PathBuf, String>,
    /// A model file or a dataset version folder waiting for "Move to Trash" in the confirm dialog.
    confirm_delete: Option<PathBuf>,
    provider: Option<String>,
    /// Banner text, and the raw detail shown on hover.
    msg: Option<(String, String)>,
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
            versions: Vec::new(),
            train_on: None,
            curve: Vec::new(),
            epochs: 0,
            log: VecDeque::new(),
            train_end: None,
            details: false,
            model_details: false,
            models: Vec::new(),
            broken: HashMap::new(),
            confirm_delete: None,
            provider: None,
            msg: None,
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
        if !self.jobs.contains_key(&J::Train) {
            self.jobs.insert(J::Env, spawn(ctx, |tx, _| tx.send(Msg::Env(train::env_state()))));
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
                Msg::Versions(v) => self.versions = v,
                Msg::Packed(r, version) => {
                    self.toast = Some(r.unwrap_or_else(|e| e));
                    self.reload(ctx); // an import may have switched the project
                    self.list_versions(ctx);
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
                    train::Event::Epoch { epoch, epochs, loss, map50, map50_95 } => {
                        self.epochs = epochs;
                        self.curve.push((epoch, loss, map50, map50_95));
                    }
                    train::Event::Done { model } => {
                        // The new model is put in use: it was trained on more labels.
                        if let Some(p) = &self.project {
                            self.p.active_model.insert(p.clone(), model.clone());
                        }
                        let finds = detect::read_meta(&model).map(|m| format!(" — finds {} of defects", pct(m.metrics.map50))).unwrap_or_default();
                        self.toast = Some(format!("Model ready{finds}"));
                        self.train_end = Some(Ok(format!("Done{finds}. Now in use: press Find in Annotate (N).")));
                        self.open = false; // back to the images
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

    /// (labels the in-use model's dataset had, labels of ready classes added since), or None
    /// without a model in use. A dataset this app no longer has (imported model, deleted version,
    /// or one made before versions recorded labels) counts as up to date.
    fn since_model(&self) -> Option<(usize, usize)> {
        let m = self.active_model()?;
        let meta = self.models.iter().find(|r| &r.path == m).and_then(|r| r.meta.as_ref().ok());
        let name = meta.and_then(|m| m.dataset["version"].as_str());
        let Some(had) = self.versions.iter().find(|v| Some(name_of(&v.path).as_str()) == name).map(|v| &v.stats.labels).filter(|l| !l.is_empty()) else {
            return Some((0, 0));
        };
        let new = self.ready().iter().map(|c| self.health.done.get(&c.id).copied().unwrap_or(0).saturating_sub(had.get(&c.id).copied().unwrap_or(0))).sum();
        Some((had.values().sum(), new))
    }

    /// Training settings (Details) differ from the in-use model's; unknown counts as different.
    fn settings_changed(&self) -> bool {
        let m = self.active_model().and_then(|m| self.models.iter().find(|r| &r.path == m)).and_then(|r| r.meta.as_ref().ok());
        m.is_none_or(|m| (m.tile, m.resolution, m.epochs, m.batch) != (self.p.tile, self.p.res, self.p.epochs, self.p.batch))
    }

    // --- actions (all long work on threads) ---------------------------------------

    /// Scan the project's folders unless a scan already covers the current generation.
    fn ensure_scan(&mut self, ctx: &egui::Context) {
        let Some(project) = self.project.clone() else { return };
        if self.scanned == Some(self.gen) || self.jobs.contains_key(&J::Scan) {
            return;
        }
        let (gen, folders, full) = (self.gen, self.folders(), self.open);
        self.jobs.insert(J::Scan, spawn(ctx, move |tx, _| {
            let files: Vec<PathBuf> = folders.iter().flat_map(|d| loader::list_dir(d)).collect();
            let infos: Vec<FileInfo> = files.into_iter().map(|path| scan_file(path, &project, full)).collect();
            let h = health(&infos);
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

    /// The Train button: install the tools if missing, reuse the newest dataset version when the
    /// done images and their labels haven't changed since (else cut a new one), then train.
    fn start_train(&mut self, ctx: &egui::Context) {
        let Some(set) = self.set.clone() else { return };
        let opts = dataset::Opts { tile: self.p.tile, classes: self.ready().iter().map(|c| c.id.clone()).collect(), ..Default::default() };
        let topts = train::TrainOpts { epochs: self.p.epochs, batch: self.p.batch, resolution: self.p.res, ..Default::default() };
        let install = matches!(self.env, Some(train::EnvState::Missing));
        let chosen = self.train_on.clone().filter(|p| p.join("dataset.json").exists());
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
            let ds = match chosen.map(|p| (p, true)).or_else(|| dataset::versions(&root).into_iter().next().filter(|v| v.fingerprint == fp).map(|v| (v.path, false))) {
                Some((p, true)) => {
                    tx.log(format!("Training on the chosen dataset {}", name_of(&p)));
                    p
                }
                Some((v, _)) => {
                    tx.log(format!("Labels unchanged since dataset {}: reusing it", name_of(&v)));
                    v
                }
                None => {
                    let out = unique_dir(&root, &stamp(&notes::iso_utc(notes::now())));
                    let t2 = tx.clone();
                    if let Err(e) = dataset::export(&files, &set, &opts, &out, &move |p| t2.progress(p, "Preparing the done images"), cancel) {
                        let _ = std::fs::remove_dir_all(&out); // never leave half a version
                        return fail(format!("Preparing the images failed: {e}"));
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
                            tx.progress(*epoch as f32 / (*epochs).max(1) as f32, format!("Training · round {epoch} of {epochs}"));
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

    /// Why `suggest` / `find` can't run now.
    fn detect_blocked(&self) -> Option<&'static str> {
        if self.running(J::Detect).is_some() {
            Some("Detection is already running")
        } else if self.active_model().is_none() {
            Some("No trained model yet")
        } else {
            None
        }
    }

    /// Label mode's "Suggest": run the model in use on one image, keeping every box scoring
    /// >= `SUGGEST_MIN` (the panel's confidence slider filters them live). Err = why it can't run.
    pub fn suggest(&mut self, ctx: &egui::Context, file: &Path) -> Result<(), &'static str> {
        if let Some(why) = self.detect_blocked() {
            return Err(why);
        }
        self.start_detect(ctx, vec![file.to_path_buf()]);
        Ok(())
    }

    /// The panel's "Find in this folder": add the files' folders to the project, then run the
    /// model in use on exactly `files` (the panel passes the folder's not-done images), keeping
    /// >= `SUGGEST_MIN`. The result arrives as a toast. Same Err reasons as `suggest`.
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

    /// Open the Studio on Train (the panel's "Train…" / "Retrain").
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
        self.jobs.insert(J::Detect, spawn(ctx, move |tx, cancel| tx.send(Msg::Detected(files.len(), run_detect(tx, cancel, &model, &files, SUGGEST_MIN, &colors)))));
    }

    /// Copy a .p1model into the project it was trained for (`train::import_model`) and say so
    /// when that isn't the open one, or when it finds classes that project doesn't have.
    fn import_model(&mut self, ctx: &egui::Context) {
        let Some(src) = rfd::FileDialog::new().add_filter("P1Viewer model", &["p1model"]).pick_file() else { return };
        match train::import_model(&src).and_then(|dst| detect::read_meta(&dst)) {
            Ok(meta) => {
                let set = notes::load_project(&meta.project).ok();
                self.msg = import_note(&meta, self.project.as_deref(), set.as_ref()).map(|s| (s, String::new()));
                self.list_models(ctx);
            }
            Err(e) => self.msg = Some(("This file isn't a P1Viewer model, or it is damaged.".into(), e.to_string())),
        }
    }

    fn export_model(&mut self, src: &Path) {
        if let Some(dst) = rfd::FileDialog::new().set_file_name(src.file_name().unwrap_or_default().to_string_lossy()).save_file() {
            if let Err(e) = std::fs::copy(src, &dst) {
                self.msg = Some(("Export failed.".into(), e.to_string()));
            }
        }
    }

    /// Save a dataset version as one `.p1dataset` file, to train on another computer.
    fn export_version(&mut self, ctx: &egui::Context, v: &Path) {
        let name = format!("{} {}.p1dataset", self.project.as_deref().map(train::dir_name).unwrap_or_default(), name_of(v));
        let Some(out) = rfd::FileDialog::new().add_filter("P1Viewer dataset", &["p1dataset"]).set_file_name(name).save_file() else { return };
        let v = v.to_path_buf();
        self.jobs.insert(J::Pack, spawn(ctx, move |tx, _| {
            tx.progress(0.0, "Exporting the dataset…");
            let r = dataset::pack(&v, &out).map(|_| format!("Dataset exported to {}", name_of(&out))).map_err(|e| format!("Export failed: {e}"));
            tx.send(Msg::Packed(r, None));
        }));
    }

    /// Add a `.p1dataset` to its project (created from the file's classes if missing), open that
    /// project and choose the version for Train.
    fn import_version(&mut self, ctx: &egui::Context) {
        let Some(file) = rfd::FileDialog::new().add_filter("P1Viewer dataset", &["p1dataset"]).pick_file() else { return };
        self.jobs.insert(J::Pack, spawn(ctx, move |tx, _| {
            tx.progress(0.0, "Importing the dataset…");
            let r = dataset::unpack(&file, &|p: &str| datasets_dir(p)).and_then(|(mut set, dir)| {
                if notes::load_project(&set.name).is_err() {
                    set.folders.clear(); // the other computer's image folders
                    notes::save_project(&set)?;
                }
                notes::set_active_project(&set.name)?;
                Ok((format!("Dataset {} added to project {}: ready to train", name_of(&dir), set.name), dir))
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
        self.list_models(ctx);
        self.list_versions(ctx);
    }
}

/// `next_step` as a pure function of the scan: project?, running job progress, ready class names,
/// done images still needed for validation, and (labels the model had, labels added since).
fn decide(project: bool, working: Option<f32>, ready: Vec<String>, more: usize, model: Option<(usize, usize)>) -> NextStep {
    if !project {
        return NextStep::NoProject;
    }
    if let Some(p) = working {
        return NextStep::Working(p);
    }
    let trainable = !ready.is_empty() && more == 0;
    match model {
        // ponytail: retrain at +20 % labels (at least 10); per-class if one lagging class matters
        Some((had, new)) if trainable && new > 0 && new * 5 >= had.max(50) => NextStep::Retrain { new },
        Some(_) => NextStep::Find,
        None if ready.is_empty() => NextStep::Label,
        None if more > 0 => NextStep::MarkDone { more },
        None => NextStep::Train { classes: ready },
    }
}

/// After an import: where the model went if not the open project, and classes its project lacks.
fn import_note(meta: &detect::Meta, open: Option<&str>, set: Option<&notes::LabelSet>) -> Option<String> {
    let mut v = Vec::new();
    if open != Some(meta.project.as_str()) {
        v.push(format!("Added to “{}”, the project it was trained for.", meta.project));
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

/// mAP50 as the plain-language "finds NN %".
fn pct(map50: f32) -> String {
    format!("{:.0} %", map50 * 100.0)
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

/// Background: run `model` over `files`, writing results as `Suggested` notes.
fn run_detect(tx: &Tx, cancel: &AtomicBool, model: &Path, files: &[PathBuf], min: f32, colors: &HashMap<String, [u8; 4]>) -> Result<String, String> {
    tx.progress(0.0, "Loading model");
    let m = detect::Model::load(model).map_err(|e| {
        tx.send(Msg::Broken(model.to_path_buf(), e.to_string()));
        BROKEN.to_string()
    })?;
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
    Ok(format!("Found {total} possible defect{} in {} image{}{skipped}", if total == 1 { "" } else { "s" }, files.len(), if files.len() == 1 { "" } else { "s" }))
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
        // a model in use: Find until enough new labels (>= 20 %, at least 10) to be worth retraining
        assert_eq!(decide(true, None, rust(), 0, Some((400, 79))), Find);
        assert_eq!(decide(true, None, rust(), 0, Some((400, 80))), Retrain { new: 80 });
        assert_eq!(decide(true, None, rust(), 0, Some((20, 9))), Find);
        assert_eq!(decide(true, None, rust(), 0, Some((20, 10))), Retrain { new: 10 });
        assert_eq!(decide(true, None, rust(), 0, Some((0, 0))), Find); // dataset unknown (imported)
        assert_eq!(decide(true, None, rust(), 3, Some((100, 50))), Find); // can't train right now
        assert_eq!(decide(true, None, vec![], 0, Some((100, 50))), Find);
    }

    #[test]
    fn import_notes() {
        let class = |id: &str, name: &str| detect::MetaClass { id: id.into(), name: name.into(), ..Default::default() };
        let meta = detect::Meta { project: "Poles A".into(), classes: vec![class("rust", "Rust"), class("nest", "Bird nest")], ..Default::default() };
        let c = |id: &str| notes::Class { id: id.into(), name: id.into(), color: [0; 4], key: None };
        let mut set = notes::LabelSet { name: "Poles A".into(), classes: vec![c("rust")], ..Default::default() };
        assert_eq!(import_note(&meta, Some("Poles A"), Some(&set)).as_deref(), Some("It finds classes the project doesn't have (Bird nest): add them in Annotate (N) to review those boxes."));
        assert!(import_note(&meta, Some("Other"), Some(&set)).unwrap().starts_with("Added to “Poles A”, the project it was trained for. It finds"));
        assert!(import_note(&meta, Some("Other"), None).unwrap().ends_with("doesn't exist here: create it in Annotate (N) to use the model."));
        set.classes.push(c("nest"));
        assert_eq!(import_note(&meta, Some("Poles A"), Some(&set)), None);
        assert_eq!(pct(0.614), "61 %");
    }
}
