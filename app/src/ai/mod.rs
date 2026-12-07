//! AI Studio (PLAN.md §9): Labels · Dataset · Training · Models · Detect & review.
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
                Msg::Saved(p) => self.touched.push(p),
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

    // --- actions (all long work on threads) ---------------------------------------

    /// (Re)scan labels when the scope changed since the last scan.
    fn ensure_scan(&mut self, ctx: &egui::Context, scope: &[PathBuf]) {
        if self.scanned.as_deref() == Some(scope) || self.jobs.contains_key(&J::Scan) {
            return;
        }
        let s = scope.to_vec();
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

    fn start_export(&mut self, ctx: &egui::Context) {
        let Some(set) = self.set.clone() else { return };
        let out = datasets_dir(&set.name).join(stamp(&notes::iso_utc(notes::now())));
        let opts = dataset::Opts { tile: self.p.tile, overlap: self.p.overlap, jpeg_quality: 95, neg_per_image: self.p.neg, jitter: self.p.jitter, val_frac: self.p.val, classes: self.checked() };
        let files = self.scope_files();
        self.stats = None;
        self.jobs.insert(J::Export, spawn(ctx, move |tx, cancel| {
            let t2 = tx.clone();
            let r = dataset::export(&files, &set, &opts, &out, &move |p| t2.progress(p, "Cutting tiles from full-resolution RAW"), cancel);
            tx.send(Msg::Exported(out, r.map_err(|e| e.to_string())));
        }));
    }

    fn start_install(&mut self, ctx: &egui::Context) {
        self.install_err = None;
        self.jobs.insert(J::Install, spawn(ctx, |tx, cancel| {
            let t2 = tx.clone();
            let r = train::install_env(&move |s: &str, p| t2.progress(p, s), cancel);
            tx.send(Msg::Installed(r.map_err(|e| e.to_string())));
        }));
    }

    fn start_train(&mut self, ctx: &egui::Context, ds: PathBuf) {
        let Some(out) = self.models_dir() else { return };
        let opts = train::TrainOpts { arch: "rfdetr-m".into(), epochs: self.p.epochs, batch: self.p.batch, resolution: self.p.res, device: None };
        (self.curve, self.epochs, self.train_end) = (Vec::new(), self.p.epochs, None);
        self.log.clear();
        self.jobs.insert(J::Train, spawn(ctx, move |tx, cancel| {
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

    fn delete_model(&mut self, ctx: &egui::Context, p: &Path) {
        if let Err(e) = std::fs::remove_file(p) {
            self.msg = Some(format!("Delete failed: {e}"));
        }
        self.list_models(ctx);
    }
}

/// Lowest score `suggest` keeps.
pub const SUGGEST_MIN: f32 = 0.05;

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
