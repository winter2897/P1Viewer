//! AI Studio (docs/ux-simplify-ai-annotate.md §3.4): one page over the active project's folders:
//! the Train state card, the models, and one "Advanced" disclosure.
//! The Annotate panel is home: it shows `next_step`, runs `suggest` / `find`, and opens Train.
//!
//! Shown as a large glass sheet (`egui::Modal`) over the viewer rather than a second viewport:
//! one wgpu surface, identical on macOS and Windows, no state shared across viewports, and the
//! viewer's keys are simply paused while it is open. Every long task runs on its own thread and
//! reports over a channel; each message requests a repaint, so the UI idles between events.
//! Options persist in egui memory, which eframe saves to its storage.

mod index;
mod jobs;
mod status;
pub mod storage;
mod view;
use ::{dataset, detect, notes, train};

use jobs::{dir_size, spawn, Job, Msg, J};
pub use index::ProjectIndex;
pub use status::{Action, Here, Status};
use status::{health, Facts, Health, Since, Tools};
use crate::ui::{plural, TRASH};
use egui::Id;
use notes::MIN_PER_CLASS;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

const PREFS: &str = "ai.studio";
const LOG_LINES: usize = 300;
/// A label box with a side under this many source pixels is flagged in the health check.
const TINY_PX: f32 = 12.0;
/// Shown when a model can't be loaded; the raw error goes on hover.
const BROKEN: &str = "This model file is damaged or from a newer Rawsight. Import it again or train again.";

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
    /// project -> the .rsmodel in use
    active_model: BTreeMap<String, PathBuf>,
    /// Advanced's "Start from".
    start: Start,
    /// 1 = the 640 px default tile applied (prefs from before kept the old 1120 default).
    #[serde(default)]
    tile_v: u32,
    /// Find's speed measured on this computer, seconds per megapixel, by model size and tile
    /// ("rfdetr-n/640", `rate_key`).
    find_rate: BTreeMap<String, f32>,
}

/// Weights a training run starts from (Advanced).
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
enum Start {
    /// RF-DETR's COCO weights.
    #[default]
    Coco,
    /// The project's model in use (its `weights.pth`).
    InUse,
    /// A `.rsmodel` (its size, and whether it carries weights, read when picked) or an RF-DETR `.pth`.
    File { path: PathBuf, arch: Option<String> },
}

impl Default for Prefs {
    fn default() -> Self {
        let t = train::TrainOpts::default();
        Prefs { folders: Vec::new(), arch: t.arch, tile: dataset::Opts::default().tile, epochs: t.epochs, batch: t.batch, active_model: BTreeMap::new(), start: Start::Coco, tile_v: 1, find_rate: BTreeMap::new() }
    }
}

// --- what the jobs report (jobs.rs) ---------------------------------------------

struct ModelRow {
    path: PathBuf,
    meta: Result<detect::Meta, String>,
    /// Carries training weights: can be a "Start from".
    weights: bool,
}

/// What a scan depends on besides the folder contents: the notes and projects folders' change
/// times (every notes / done-mark / project save renames a file into them) and the active project.
type DiskKey = (Option<SystemTime>, Option<SystemTime>, Option<String>);

fn disk_key() -> DiskKey {
    let m = |p: PathBuf| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    (m(notes::dir()), m(notes::projects_dir()), notes::active_project())
}

// --- studio -------------------------------------------------------------------

/// What the Studio tells the viewer; app.rs takes them each frame (`Studio::drain`).
pub enum Event {
    /// One-line message for the viewer's toast (training finished, Find finished).
    Toast(String),
    /// An image whose notes a job rewrote on disk: the viewer reloads it.
    Touched(PathBuf),
    /// The Find panel opened: it takes the Annotate panel's place.
    FindOpened,
    /// The Detect panel's "Review": Annotate on; true (a folder run) = the Suggestions filter too.
    Review(bool),
    /// A dataset import opened this project: the Annotate panel follows.
    OpenProject(String),
    /// An "Open Annotate" button: turn Annotate on.
    StartLabelling,
    /// "Show": go to this image (the Studio closed itself).
    Show(PathBuf),
    /// The Find panel's confidence slider: the project's threshold.
    MinScore(f32),
}

/// What the Studio shows: ✦ opens Find (a side panel: pick a model, run it); the Annotate
/// panel's Train… opens Train (a sheet: the state card, settings, training sets).
#[derive(Clone, Copy, PartialEq)]
enum Page {
    Find,
    Train,
}

pub struct Studio {
    open: bool,
    page: Page,
    /// Find's scope: the open image only, else the open folder's images not done yet.
    one_image: bool,
    /// The last run was on the whole folder: its Review filters to the suggestions.
    ran_folder: bool,
    /// The last Find's result line (or why it failed), shown under the Find button.
    find_end: Option<Result<String, String>>,
    /// For app.rs, in the order they happened (`drain`).
    events: Vec<Event>,
    p: Prefs,
    jobs: HashMap<J, Job>,
    project: Option<String>,
    set: Option<notes::LabelSet>,
    /// Bumped whenever the scan is stale; `scanned` = the generation the last scan covered.
    gen: u64,
    scanned: Option<u64>,
    /// When `disk_key` was last compared (egui time), and its value then.
    checked: f64,
    disk: Option<DiskKey>,
    /// Every image's state in the project's folders and the open folder (`index.rs`).
    index: ProjectIndex,
    /// The open folder's images, as app.rs last gave them (`follow`): the index covers them too.
    folder: Vec<PathBuf>,
    /// The project the Annotate panel last showed (`follow`): a switch there reloads at once.
    asked: Option<String>,
    /// Label boxes under `TINY_PX` on a side per image (only counted while the Studio is open).
    tiny: HashMap<PathBuf, usize>,
    health: Health,
    env: Option<train::EnvState>,
    /// `train::hardware`, checked once at startup (None = still checking).
    hw: Option<train::Hardware>,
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
    /// Last run: the result (`result_line`), or the error.
    train_end: Option<Result<(String, Option<String>), String>>,
    /// Disclosures: "Advanced" and "Show log".
    details: bool,
    show_log: bool,
    /// The model row showing its per-class quality.
    model_open: Option<PathBuf>,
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
    /// The open folder, as the Annotate panel last gave it to `status`.
    here: Option<Here>,
    /// Megapixels of the open folder's first image (Find's estimate).
    sample_mp: Option<f32>,
    /// The running detection: its model's `rate_key` and how many images it was given.
    find_run: Option<(Option<String>, usize)>,
}

impl Studio {
    pub fn new(ctx: &egui::Context) -> Self {
        let mut p = ctx.data_mut(|d| d.get_persisted::<Prefs>(Id::unique(PREFS))).unwrap_or_default();
        if p.tile_v == 0 {
            // The default tile went from 1120 to 640 px (model input follows): move prefs still on the old default.
            if p.tile == 1120 {
                p.tile = dataset::Opts::default().tile;
            }
            p.tile_v = 1;
        }
        let mut s = Studio {
            open: false,
            page: Page::Find,
            one_image: false,
            ran_folder: false,
            find_end: None,
            events: Vec::new(),
            p,
            jobs: HashMap::new(),
            project: None,
            set: None,
            gen: 0,
            scanned: None,
            checked: f64::NEG_INFINITY,
            disk: None,
            index: ProjectIndex::new(None, notes::DEFAULT_MIN_SCORE),
            folder: Vec::new(),
            asked: None,
            tiny: HashMap::new(),
            health: Health::default(),
            env: None,
            hw: None,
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
            model_open: None,
            models: Vec::new(),
            broken: HashMap::new(),
            confirm_delete: None,
            provider: None,
            msg: None,
            adopt: None,
            here: None,
            sample_mp: None,
            find_run: None,
        };
        s.jobs.insert(J::Hw, spawn(ctx, |tx, _| tx.send(Msg::Hw(train::hardware()))));
        // Dev / screenshot aid: `RAWSIGHT_AI_STUDIO=1` opens the Studio at launch, `=advanced` with Advanced open.
        if let Ok(t) = std::env::var("RAWSIGHT_AI_STUDIO") {
            s.open_train(ctx);
            s.details = t == "advanced";
        }
        s
    }

    /// The Train sheet is up: it is modal, the viewer's keys and bars wait.
    pub fn modal(&self) -> bool {
        self.open && self.page == Page::Train
    }

    /// The Find panel is up (beside the image, where the Annotate panel would be).
    pub fn find_open(&self) -> bool {
        self.open && self.page == Page::Find
    }

    /// Annotate turned on: its panel takes the Find panel's place.
    pub fn close_find(&mut self) {
        if self.find_open() {
            self.open = false;
        }
    }

    /// The events since the last call (toasts, rewritten images, "Show", …), oldest first.
    pub fn drain(&mut self) -> Vec<Event> {
        std::mem::take(&mut self.events)
    }

    /// ✦ / A: open the Find panel, or close what is open.
    pub fn toggle(&mut self, ctx: &egui::Context) {
        if self.open {
            self.open = false;
        } else {
            self.open_find(ctx);
        }
    }

    /// Open the Find panel (✦, the Annotate bar's "Detect…" and its model line).
    pub fn open_find(&mut self, ctx: &egui::Context) {
        self.show_page(ctx, Page::Find);
        self.events.push(Event::FindOpened);
    }

    fn show_page(&mut self, ctx: &egui::Context, page: Page) {
        if !self.open || self.page != page {
            (self.open, self.page) = (true, page);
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
            self.index = ProjectIndex::new(self.project.clone(), self.index.min);
            self.tiny.clear();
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

    /// A training run or a detection is working (project rename / delete must wait).
    pub fn busy(&self) -> bool {
        [J::Train, J::Detect, J::Pack, J::Cut].iter().any(|j| self.jobs.contains_key(j))
    }

    /// The model Suggest and Find run (`active_model`), for the Annotate panel.
    pub fn model(&self) -> Option<&PathBuf> {
        self.active_model()
    }

    /// The panel's dim model line: "model of 7 Dec 2026, 09:10 · quality 61 / 100 (fair)";
    /// "Model can't be opened: see Detect (A)" when its meta is unreadable; None = no model.
    pub fn model_line(&self) -> Option<String> {
        let path = self.active_model()?;
        let row = self.models.iter().find(|m| &m.path == path)?;
        let name = path.file_stem().unwrap_or_default().to_string_lossy();
        Some(match &row.meta {
            Ok(m) => format!("model of {} · quality {}", view::pretty(&name), quality(m.metrics.map50)),
            Err(_) => "Model can't be opened: see Detect (A)".into(),
        })
    }

    /// Find's estimate for `todo` images of the open folder with the model in use, at the speed
    /// measured on this computer (`Prefs::find_rate`) or a default scaled by the image size.
    pub fn find_secs(&self, todo: usize) -> f32 {
        let rate = self.rate_key().and_then(|k| self.p.find_rate.get(&k).copied());
        status::find_estimate(rate, self.sample_mp, todo)
    }

    /// `Prefs::find_rate`'s key for the model in use: its size and tile.
    fn rate_key(&self) -> Option<String> {
        let m = self.active_model()?;
        let meta = self.models.iter().find(|r| &r.path == m)?.meta.as_ref().ok()?;
        Some(format!("{}/{}", meta.arch, meta.tile))
    }

    /// Stop a running Find / Suggest (the panel's Stop).
    pub fn stop_find(&self) {
        self.cancel(J::Detect);
    }

    /// The model in use: the one chosen with "Use", else the newest readable one.
    fn active_model(&self) -> Option<&PathBuf> {
        self.p.active_model.get(self.project.as_ref()?).filter(|p| self.models.iter().any(|m| &m.path == *p)).or_else(|| self.models.iter().find(|m| m.meta.is_ok()).map(|m| &m.path))
    }

    fn folders(&self) -> Vec<PathBuf> {
        self.set.as_ref().map(|s| s.folders.clone()).unwrap_or_default()
    }

    fn scope_files(&self) -> Vec<PathBuf> {
        self.index.files.clone()
    }

    /// Every image's state (project folders and the open folder), for the panel and the filter bar.
    pub fn index(&self) -> &ProjectIndex {
        &self.index
    }

    /// What the viewer shows: the Annotate panel's project and threshold, and the open folder's
    /// images. The index covers them, rescanning in the background when they change; a project
    /// switched in the panel is followed at once. Cheap every frame (app.rs calls it each one).
    pub fn follow(&mut self, ctx: &egui::Context, project: Option<&str>, min: f32, folder: &[PathBuf]) {
        if self.asked.as_deref() != project {
            self.asked = project.map(str::to_owned);
            // Full refresh (tools, models, training sets), not just the project: the panel's
            // Train / Find buttons need them before the Studio was ever opened.
            self.refresh(ctx);
        }
        if self.index.min != min || self.folder != folder {
            if self.folder.first() != folder.first() {
                self.sample_mp = folder.first().and_then(|f| jobs::dims(f)).map(|(w, h)| w as f32 * h as f32 / 1e6);
            }
            (self.index.min, self.folder) = (min, folder.to_vec());
            self.gen += 1;
        }
        self.sync(ctx);
    }

    /// Re-read one image into the index after an edit, a done mark, an accept / reject (one notes
    /// file), so the panel, the filter bar and the Studio's counts never lag. True = it changed.
    // ponytail: recounts the project (and its split) per changed image; incremental if projects reach tens of thousands of images.
    pub fn update_image(&mut self, p: &Path) -> bool {
        let changed = self.index.update(p);
        if changed && self.project.is_some() {
            self.health = Health { fp: std::mem::take(&mut self.health.fp), ..health(&self.index) };
        }
        changed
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
        let done = self.index.project_images().filter(|(_, s)| s.done).count();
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
                    Err("The model in use was saved without training weights (older Rawsight): start from RF-DETR base.".into())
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

    /// Advanced's "Model file…": a `.rsmodel` with weights (its size is kept), or an RF-DETR `.pth`.
    fn pick_start(&mut self) {
        let Some(path) = rfd::FileDialog::new().add_filter("Rawsight model or RF-DETR weights", &["rsmodel", "p1model", "pth"]).pick_file() else { return };
        if path.extension().is_some_and(|e| e == "pth") {
            self.p.start = Start::File { path, arch: None };
            return;
        }
        match detect::read_meta(&path) {
            Ok(_) if !train::has_weights(&path) => self.msg = Some((format!("{} was saved without training weights (older Rawsight), so training can't start from it.", name_of(&path)), String::new())),
            Ok(m) => self.p.start = Start::File { path, arch: Some(m.arch) },
            Err(e) => self.msg = Some(("This file isn't a Rawsight model, or it is damaged.".into(), e.to_string())),
        }
    }

    /// Training settings (Advanced) differ from the in-use model's; unknown counts as different.
    fn settings_changed(&self) -> bool {
        let m = self.active_model().and_then(|m| self.models.iter().find(|r| &r.path == m)).and_then(|r| r.meta.as_ref().ok());
        let res = resolution(&self.p.arch, self.p.tile);
        m.is_none_or(|m| (m.arch.as_str(), m.tile, m.resolution, m.epochs, m.batch) != (self.p.arch.as_str(), self.p.tile, res, self.p.epochs, self.p.batch))
    }

    /// Train could run now if the training tools were installed (the Train button, "Install tools
    /// & train"): a chosen training set, or ready classes with enough done images, a usable start
    /// point and something new to learn.
    fn can_train(&self) -> bool {
        if self.hw.as_ref().is_none_or(|h| h.why.is_some()) || self.running(J::Cut).is_some() {
            return false; // below the training minimum, not checked yet, or a training set is being made
        }
        let fresh = !self.ready().is_empty() && self.health.more == 0 && self.start_point().is_ok() && !self.up_to_date();
        self.set.is_some() && self.scanned.is_some() && (self.train_on_version().is_some() || fresh)
    }

    /// Why "Export training set…" can't run now (it needs what Train needs, except the GPU).
    fn cut_blocked(&self) -> Option<String> {
        if self.running(J::Train).is_some() {
            Some("Wait for training to finish".into())
        } else if self.set.is_none() || self.scanned.is_none() {
            Some("Counting images…".into())
        } else if self.ready().is_empty() {
            // the same words as the Train card and the Annotate panel (how many are still missing)
            Some(status::label_hint(self.set.as_ref().map_or(&[], |s| s.classes.as_slice()), &self.health).0)
        } else if self.health.more > 0 {
            Some(format!("Mark {} done first", plural(self.health.more, "more image")))
        } else {
            None
        }
    }

    fn train_on_version(&self) -> Option<&dataset::Version> {
        self.train_on.as_ref().and_then(|p| self.versions.iter().find(|v| &v.path == p))
    }

    /// `status::status` of the current scan and jobs (no sync: `status` and `ui` do that).
    fn state(&self) -> Status {
        let not_done = |labelled: bool| self.index.project_images().find(|(_, s)| !s.done && (!labelled || !s.labels.is_empty())).map(|(f, _)| f.clone());
        let installing = self.running(J::Install).is_some() || matches!(self.env, Some(train::EnvState::Installing));
        status::status(&Facts {
            project: self.project.is_some(),
            classes: self.set.as_ref().map_or(&[], |s| s.classes.as_slice()),
            health: &self.health,
            counting: self.scanned.is_none(),
            ready: self.ready().iter().map(|c| c.name.clone()).collect(),
            training: self.running(J::Train).map(|j| (j.progress, self.curve.last().map_or(0, |c| c.0), self.epochs)),
            finding: self.running(J::Detect).map(|j| {
                let n = self.find_run.as_ref().map_or(1, |r| r.1);
                let rate = self.find_run.as_ref().and_then(|r| self.p.find_rate.get(r.0.as_ref()?).copied());
                (j.progress, (n > 1).then(|| status::find_estimate(rate, self.sample_mp, n) * (1.0 - j.progress)))
            }),
            tools: match (self.hw.as_ref().map(|h| h.why.as_deref()), &self.env) {
                (Some(Some(why)), _) => Tools::Unsupported(why),
                (Some(_), _) if installing => Tools::Installing { then_train: self.train_after },
                (None, _) | (_, None) => Tools::Checking,
                (_, Some(train::EnvState::Missing)) => Tools::Missing,
                _ => Tools::Ready,
            },
            tight: self.hw.as_ref().is_some_and(|h| h.tight) && !(matches!(self.p.arch.as_str(), "rfdetr-n" | "rfdetr-s") && self.p.batch == 1),
            train_on: self.train_on_version().map(|v| view::pretty(&name_of(&v.path))),
            start_err: self.start_point().err(),
            since: self.since_model(),
            up_to_date: self.up_to_date(),
            show: not_done(true).or_else(|| not_done(false)),
            here: self.here,
        })
    }

    // --- actions (all long work on threads) ---------------------------------------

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

    /// Why `suggest` / `find` can't run now.
    fn detect_blocked(&self) -> Option<&'static str> {
        if self.running(J::Detect).is_some() {
            Some("Already detecting")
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

    /// The project's one sentence and action (`ai::status`), the same the Train card shows. Cheap
    /// every frame: rescans in the background (Studio open or not) only when notes, done marks or
    /// the project changed on disk. `here`: the open folder for Find's sentence; None keeps the
    /// last one given.
    pub fn status(&mut self, ctx: &egui::Context, here: Option<Here>) -> Status {
        self.sync(ctx);
        // ponytail: the Studio keeps the panel's last folder; stale only until the panel draws again
        self.here = here.or(self.here);
        self.state()
    }

    /// Open the Train sheet (the Annotate panel's "Train…" / "Show").
    pub fn open_train(&mut self, ctx: &egui::Context) {
        self.show_page(ctx, Page::Train);
    }

    /// Progress 0..1 of the running detection (`suggest` or `find`), if any.
    pub fn suggest_progress(&self) -> Option<f32> {
        self.running(J::Detect).map(|j| j.progress)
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

#[cfg(test)]
impl Studio {
    /// The Train card's numbers: labels per class [in done images, in images not done yet], images
    /// done; and whether a scan is due or running.
    pub(crate) fn train_counts(&self) -> ([BTreeMap<String, usize>; 2], usize, bool) {
        let done = self.index.project_images().filter(|(_, s)| s.done).count();
        ([self.health.done.clone(), self.health.open.clone()], done, self.scanned != Some(self.gen) || self.jobs.contains_key(&J::Scan))
    }
}

/// A model's quality: mAP50 as "61 / 100 (fair)" (`QUALITY_TIP` says what it is).
fn quality(map50: f32) -> String {
    let q = (map50 * 100.0).round();
    // ponytail: poor < 40, fair 40–70, good > 70 is a first guess; tune after a few real trainings.
    let word = if q < 40.0 { "poor" } else if q <= 70.0 { "fair" } else { "good" };
    format!("{q:.0} / 100 ({word})")
}

/// Hover text wherever a quality is shown.
const QUALITY_TIP: &str = "Quality = mAP50 × 100, measured on the images kept aside to test the model. It is high when the model finds the objects with well-placed boxes and few false alarms. It is not the share of objects found. Higher is better.";

/// The Train card after a run: "Model ready · quality 61 / 100 (fair)" and, with several
/// classes, "Weakest: Rust 40: label more of it."
fn result_line(m: &detect::Meta) -> (String, Option<String>) {
    let weakest = m.classes.iter().filter_map(|c| Some((c.name.as_str(), *m.metrics.per_class.get(&c.id)?))).min_by(|a, b| a.1.total_cmp(&b.1));
    let weak = weakest.filter(|_| m.classes.len() > 1).map(|(name, v)| format!("Weakest: {name} {:.0}: label more of it.", v * 100.0));
    (format!("Model ready · quality {}", quality(m.metrics.map50)), weak)
}

/// The resolution a size trains a tile at: the nearest it supports (no control of its own).
fn resolution(arch: &str, tile: u32) -> u32 {
    train::resolutions(arch).into_iter().min_by_key(|r| r.abs_diff(tile)).unwrap_or_else(|| train::valid_resolution(arch, tile))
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

fn name_of(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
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
    fn quality_words() {
        let class = |id: &str, name: &str| detect::MetaClass { id: id.into(), name: name.into(), ..Default::default() };
        assert_eq!(quality(0.614), "61 / 100 (fair)");
        assert_eq!(quality(0.394), "39 / 100 (poor)");
        assert_eq!(quality(0.71), "71 / 100 (good)");
        let per = |v: &[(&str, f32)]| v.iter().map(|(k, x)| (k.to_string(), *x)).collect();
        let mut m = detect::Meta { classes: vec![class("rust", "Rust"), class("nest", "Bird nest")], ..Default::default() };
        (m.metrics.map50, m.metrics.per_class) = (0.61, per(&[("rust", 0.4), ("nest", 0.8)]));
        assert_eq!(result_line(&m), ("Model ready · quality 61 / 100 (fair)".into(), Some("Weakest: Rust 40: label more of it.".into())));
        m.classes.pop();
        assert_eq!(result_line(&m), ("Model ready · quality 61 / 100 (fair)".into(), None));
    }

    #[test]
    fn resolution_follows_tile() {
        assert_eq!(resolution("rfdetr-m", 1120), 1120);
        assert_eq!(resolution("rfdetr-m", 1680), 1344); // nearest the size supports
        assert_eq!(resolution("rfdetr-l", 640), 704); // never below the size's own
        assert_eq!(resolution("rfdetr-n", 640), 640);
    }

}
