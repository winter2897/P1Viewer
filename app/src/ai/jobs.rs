//! Background jobs of the Studio: each long task runs on its own thread and reports over a
//! channel (`Msg`); `poll` applies the messages to the Studio. The scan, train, detect, install
//! and pack (export / import) workers live here.

use super::*;
use super::storage::datasets_dir;
use crate::loader;
use notes::{Kind, Note};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::Arc;
use std::time::Duration;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum J {
    Scan,
    Env,
    /// `train::hardware`, once at startup.
    Hw,
    Train,
    /// Installing the training tools (its own button: needs no labels).
    Install,
    Models,
    Versions,
    Detect,
    /// Export or import of a dataset version or a model file.
    Pack,
    /// "Export training set…": cutting the done images into a training set (no GPU).
    Cut,
}

pub(super) enum Msg {
    Progress(f32, String),
    /// (generation, the index it read, tiny boxes per image, `Health::fp`)
    Scan(u64, ProjectIndex, HashMap<PathBuf, usize>, String),
    Env(train::EnvState),
    Hw(train::Hardware),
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
    /// Find measured an image: seconds per megapixel.
    Rate(f32),
    /// "Export training set…" made (or found up to date) this training set: offer to save it.
    Cut(PathBuf),
}

pub(super) struct Job {
    rx: Receiver<Msg>,
    pub(super) cancel: Arc<AtomicBool>,
    pub(super) progress: f32,
    pub(super) status: String,
}

#[derive(Clone)]
pub(super) struct Tx(Sender<Msg>, egui::Context);

impl Tx {
    pub(super) fn send(&self, m: Msg) {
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

pub(super) fn spawn(ctx: &egui::Context, f: impl FnOnce(&Tx, &AtomicBool) + Send + 'static) -> Job {
    let (tx, rx) = channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let (c, tx) = (cancel.clone(), Tx(tx, ctx.clone()));
    std::thread::spawn(move || {
        f(&tx, &c);
        tx.1.request_repaint(); // disconnect is noticed on the next frame
    });
    Job { rx, cancel, progress: 0.0, status: String::new() }
}

impl Studio {
    pub(super) fn list_models(&mut self, ctx: &egui::Context) {
        let Some(project) = self.project.clone() else {
            self.models.clear();
            return;
        };
        self.jobs.insert(J::Models, spawn(ctx, move |tx, _| {
            let v = train::list_models(&project); // newest first
            tx.send(Msg::Models(v.into_iter().map(|path| ModelRow { meta: detect::read_meta(&path).map_err(|e| e.to_string()), weights: train::has_weights(&path), path }).collect()));
        }));
    }

    pub(super) fn list_versions(&mut self, ctx: &egui::Context) {
        let Some(p) = self.project.clone() else {
            self.versions.clear();
            return;
        };
        self.jobs.insert(J::Versions, spawn(ctx, move |tx, _| tx.send(Msg::Versions(dataset::versions(&datasets_dir(&p))))));
    }

    pub(super) fn running(&self, j: J) -> Option<&Job> {
        self.jobs.get(&j)
    }

    pub(super) fn cancel(&self, j: J) {
        if let Some(job) = self.jobs.get(&j) {
            job.cancel.store(true, Ordering::Relaxed);
        }
    }

    pub(super) fn poll(&mut self, ctx: &egui::Context) {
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
                Msg::Scan(gen, index, tiny, fp) => {
                    if self.project == index.project {
                        self.index.merge(index);
                        (self.tiny, self.scanned) = (tiny, Some(gen));
                        self.health = Health { fp, ..health(&self.index) };
                    }
                }
                Msg::Env(s) => self.env = Some(s),
                Msg::EnvSize(b) => self.env_bytes = Some(b),
                Msg::Versions(v) => self.versions = v,
                Msg::Banner(m, raw) => self.msg = Some((m, raw)),
                Msg::Rate(r) => {
                    if let Some(k) = self.find_run.as_ref().and_then(|f| f.0.clone()) {
                        let old = self.p.find_rate.get(&k).copied();
                        self.p.find_rate.insert(k, status::average(old, r));
                    }
                }
                Msg::Cut(dir) => {
                    self.list_versions(ctx);
                    self.export_version(ctx, &dir);
                }
                Msg::Packed(r, version) => {
                    self.events.push(Event::Toast(r.unwrap_or_else(|e| e)));
                    let before = self.project.clone();
                    self.reload(ctx); // an import may have switched the project
                    self.list_versions(ctx);
                    self.list_models(ctx);
                    if version.is_some() || self.project != before {
                        self.train_on = version.or(self.train_on.take());
                        self.events.extend(self.project.clone().map(Event::OpenProject));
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
                        let s = meta.as_ref().map_or_else(|| ("Model ready".into(), None), result_line);
                        if !self.open {
                            // the Studio stays open on the result; closed, it goes to a toast
                            self.events.push(Event::Toast(s.1.as_ref().map_or(s.0.clone(), |w| format!("{}. {w}", s.0))));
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
                Msg::Hw(h) => self.hw = Some(h),
                Msg::Progress(..) => unreachable!("handled per job"),
                Msg::Provider(p) => self.provider = Some(p),
                Msg::Saved(p) => {
                    self.update_image(&p);
                    self.events.push(Event::Touched(p));
                }
                Msg::Broken(p, e) => {
                    self.broken.insert(p, e);
                }
                Msg::Detected(n, r) => {
                    self.find_end = Some(r.clone()); // the Find panel's result line (and its Review button)
                    // One image: the panel shows its suggestions; a folder run reports here.
                    match r {
                        Ok(s) if n > 1 => self.events.push(Event::Toast(s)),
                        // one image: its suggestions show in the panel; finding none must still say so
                        Ok(s) if s.starts_with("Found 0 ") => self.events.push(Event::Toast(s.replacen("Found 0 possible detections in 1 image", "Nothing detected in this image", 1))),
                        Ok(_) => {}
                        Err(e) => self.events.push(Event::Toast(e)),
                    }
                    self.gen += 1; // recount
                }
            }
        }
        // "Install tools & train": the install ended; train if it worked and nothing blocks now.
        if self.train_after && self.running(J::Install).is_none() {
            self.train_after = false;
            if matches!(self.env, Some(train::EnvState::Ready { .. })) && self.running(J::Train).is_none() && self.can_train() {
                self.start_train(ctx);
            }
        }
    }

    /// Scan the project's folders and the open folder into a `ProjectIndex` unless a scan already
    /// covers the current generation.
    pub(super) fn ensure_scan(&mut self, ctx: &egui::Context) {
        if self.scanned == Some(self.gen) || self.jobs.contains_key(&J::Scan) {
            return;
        }
        self.index.fresh.clear(); // re-reads from now on are newer than this scan
        let (gen, folders, full, set, tile, folder) = (self.gen, self.folders(), self.open, self.set.clone(), self.p.tile, self.folder.clone());
        let mut index = ProjectIndex::new(self.project.clone(), self.index.min);
        self.jobs.insert(J::Scan, spawn(ctx, move |tx, _| {
            index.files = folders.iter().flat_map(|d| loader::list_dir(d)).collect();
            let mut tiny = HashMap::new();
            for f in index.files.clone() {
                let s = notes::image_state(&f, index.project(), index.min);
                if full && !s.labels.is_empty() {
                    tiny.insert(f.clone(), tiny_boxes(&f));
                }
                index.insert(f, s);
            }
            for f in folder {
                if index.get(&f).is_none() {
                    let s = notes::image_state(&f, index.project(), index.min);
                    index.insert(f, s); // the open folder, when it isn't one of the project's
                }
            }
            let mut fp = String::new();
            if let Some(set) = set {
                // Same opts as `start_train`. ponytail: re-reads the done images' notes the scan just
                // read; hand them over if scans of big projects get slow.
                let h = health(&index);
                let classes = set.classes.iter().filter(|c| h.done.get(&c.id).copied().unwrap_or(0) >= MIN_PER_CLASS).map(|c| c.id.clone()).collect();
                fp = dataset::fingerprint(&index.files, &set, &dataset_opts(tile, classes));
            }
            tx.send(Msg::Scan(gen, index, tiny, fp));
        }));
    }

    /// "Install training tools": download the Python env (needs no project or labels).
    pub(super) fn install_tools(&mut self, ctx: &egui::Context) {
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
    pub(super) fn start_train(&mut self, ctx: &egui::Context) {
        let Some(set) = self.set.clone().filter(|_| self.hw.as_ref().is_some_and(|h| h.why.is_none())) else { return }; // below the training minimum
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
            let ds = match chosen {
                Some(p) => {
                    tx.log(format!("Training on the chosen training set {}", name_of(&p)));
                    p
                }
                None => match training_set(tx, cancel, &files, &set, &opts) {
                    Ok(p) => p,
                    Err(e) => return fail(e),
                },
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
                        match &e {
                            train::Event::Epoch { epoch, epochs, .. } => tx.progress(*epoch as f32 / (*epochs).max(1) as f32, format!("Training · round {epoch} of {epochs}")),
                            // train.py's "loading … COCO weights": only the first run of a model size downloads them (~100–400 MB)
                            train::Event::Log(m) if m.contains("COCO weights") => tx.progress(0.0, "Loading the base model (the first run of a model size downloads it: a few minutes)…"),
                            _ => {}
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

    /// Advanced's "Export training set…": the training set Train would use (same done images,
    /// classes and tile), reused when one is up to date, else cut now; then the save dialog.
    /// Needs no GPU, so it works where training is locked.
    pub(super) fn cut(&mut self, ctx: &egui::Context) {
        let Some(set) = self.set.clone() else { return };
        let opts = dataset_opts(self.p.tile, self.ready().iter().map(|c| c.id.clone()).collect());
        let files = self.scope_files();
        self.jobs.insert(J::Cut, spawn(ctx, move |tx, cancel| match training_set(tx, cancel, &files, &set, &opts) {
            Ok(dir) => tx.send(Msg::Cut(dir)),
            Err(_) if cancel.load(Ordering::Relaxed) => {}
            Err(e) => tx.send(Msg::Banner("Making the training set failed.".into(), e)),
        }));
    }

    pub(super) fn start_detect(&mut self, ctx: &egui::Context, files: Vec<PathBuf>) {
        let Some(model) = self.active_model().cloned() else { return };
        let colors: HashMap<String, [u8; 4]> = self.set.iter().flat_map(|s| &s.classes).map(|c| (c.id.clone(), c.color)).collect();
        let show = self.set.as_ref().map_or(notes::DEFAULT_MIN_SCORE, notes::LabelSet::show_min);
        // Find (many files) skips images marked done since it started; Suggest runs on what it's asked.
        let skip_done = (files.len() > 1).then(|| self.project.clone()).flatten();
        (self.find_run, self.find_end) = (Some((self.rate_key(), files.len())), None);
        self.jobs.insert(J::Detect, spawn(ctx, move |tx, cancel| {
            let r = run_detect(tx, cancel, &model, &files, show, skip_done.as_deref(), &colors);
            tx.send(Msg::Detected(files.len(), r))
        }));
    }

    /// Advanced's one "Import…": a `.p1dataset` (training set) or a `.p1model`, by extension.
    pub(super) fn import(&mut self, ctx: &egui::Context) {
        let Some(f) = rfd::FileDialog::new().add_filter("P1Viewer model or training set", &["p1model", "p1dataset"]).pick_file() else { return };
        match f.extension().is_some_and(|e| e.eq_ignore_ascii_case("p1dataset")) {
            true => self.import_version(ctx, f),
            false => self.import_model(ctx, f),
        }
    }

    /// Copy a .p1model into the project it was trained for (`train::import_model`) and say so
    /// when that isn't the open one, or when it finds classes that project doesn't have. A model
    /// of another project whose class ids all exist in the open one waits in `adopt` instead.
    pub(super) fn import_model(&mut self, ctx: &egui::Context, src: PathBuf) {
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
    /// With no project open, its project opens, made from the model's classes when it isn't here:
    /// Detect runs at once.
    pub(super) fn copy_model(&mut self, ctx: &egui::Context, src: PathBuf, to: Option<String>) {
        let mut open = self.project.clone();
        self.jobs.insert(J::Pack, spawn(ctx, move |tx, _| {
            tx.progress(0.0, "Importing the model…");
            match train::import_model(&src, to.as_deref()).and_then(|dst| detect::read_meta(&dst)) {
                Ok(meta) => {
                    let into = to.unwrap_or(meta.project.clone());
                    if open.is_none() {
                        let made = match notes::load_project(&into) {
                            Ok(_) => Ok(()),
                            Err(_) => notes::save_project(&project_of(&meta, &into)),
                        };
                        if made.and_then(|_| notes::set_active_project(&into)).is_ok() {
                            open = Some(into.clone()); // `Packed` reloads: the panel follows
                        }
                    }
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

    pub(super) fn export_model(&mut self, ctx: &egui::Context, src: &Path) {
        let Some(dst) = rfd::FileDialog::new().set_file_name(src.file_name().unwrap_or_default().to_string_lossy()).save_file() else { return };
        let src = src.to_path_buf();
        self.jobs.insert(J::Pack, spawn(ctx, move |tx, _| {
            tx.progress(0.0, "Exporting the model…");
            let r = std::fs::copy(&src, &dst).map(|_| format!("Model exported to {}", name_of(&dst))).map_err(|e| format!("Export failed: {e}"));
            tx.send(Msg::Packed(r, None));
        }));
    }

    /// Save a dataset version as one `.p1dataset` file, to train on another computer.
    pub(super) fn export_version(&mut self, ctx: &egui::Context, v: &Path) {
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
    pub(super) fn import_version(&mut self, ctx: &egui::Context, file: PathBuf) {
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
}

/// Bytes under `dir` (symlinks not followed); 0 if it doesn't exist.
pub(super) fn dir_size(dir: &Path) -> u64 {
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

/// After an import into project `into`: where the model went if not the open project, and
/// classes `into` lacks.
/// A project for an imported model whose project isn't here: its classes (names, colours; not the
/// blank ids of a COCO model's gaps), keys 1–9.
fn project_of(meta: &detect::Meta, name: &str) -> notes::LabelSet {
    let classes = meta.classes.iter().filter(|c| !c.id.is_empty()).enumerate().map(|(i, c)| notes::Class { id: c.id.clone(), name: c.name.clone(), color: c.color, key: char::from_digit(i as u32 + 1, 10).filter(|_| i < 9) }).collect();
    notes::LabelSet { name: name.into(), classes, ..Default::default() }
}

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

/// The training set of the done images in `files` with `opts`: one already made with the same
/// fingerprint, else cut now (removed again if that fails or is stopped).
fn training_set(tx: &Tx, cancel: &AtomicBool, files: &[PathBuf], set: &notes::LabelSet, opts: &dataset::Opts) -> Result<PathBuf, String> {
    tx.progress(0.0, "Checking labels");
    let root = datasets_dir(&set.name);
    let fp = dataset::fingerprint(files, set, opts);
    if let Some(v) = dataset::versions(&root).into_iter().find(|v| v.fingerprint == fp) {
        tx.log(format!("Labels unchanged since training set {}: reusing it", name_of(&v.path)));
        return Ok(v.path);
    }
    let out = unique_dir(&root, &stamp(&notes::iso_utc(notes::now())));
    let t2 = tx.clone();
    if let Err(e) = dataset::export(files, set, opts, &out, &move |p| t2.progress(p, "Preparing the done images"), cancel) {
        let _ = std::fs::remove_dir_all(&out); // never leave half a version
        return Err(format!("Preparing the images failed: {e}"));
    }
    tx.log(format!("Training set {} created", name_of(&out)));
    tx.send(Msg::Versions(dataset::versions(&root)));
    Ok(out)
}

/// `<root>/<stamp>`, or `<stamp>-2…` if taken (two versions in one minute).
fn unique_dir(root: &Path, stamp: &str) -> PathBuf {
    (1..).map(|i| root.join(if i == 1 { stamp.to_string() } else { format!("{stamp}-{i}") })).find(|p| !p.exists()).unwrap()
}

/// Label boxes of one image under `TINY_PX` on a side (reads the image header).
fn tiny_boxes(path: &Path) -> usize {
    let list = notes::load(path);
    dims(path).map_or(0, |(w, h)| list.iter().filter(|n| n.is_label() && ((n.pos[2] - n.pos[0]).abs() * w as f32).min((n.pos[3] - n.pos[1]).abs() * h as f32) < TINY_PX).count())
}

/// Source pixel size (display orientation), from the header only.
pub(super) fn dims(p: &Path) -> Option<(u32, u32)> {
    iiq::dimensions_any(p).ok()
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
    let mut first = true; // the first image warms the model up: not measured
    for (i, f) in files.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return Err(format!("Cancelled after {i} images ({total} suggestions)"));
        }
        if skip_done.is_some_and(|p| notes::is_done(f, p)) {
            continue;
        }
        let name = f.file_name().unwrap_or_default().to_string_lossy().into_owned();
        tx.progress(i as f32 / n, format!("{name}: decoding"));
        let (t0, mut mp) = (std::time::Instant::now(), 0.0);
        let dets = iiq::decode_any(f).map_err(|e| e.to_string()).and_then(|img| {
            mp = img.width as f32 * img.height as f32 / 1e6;
            let t2 = tx.clone();
            let name2 = name.clone();
            m.detect(&img, keep_min(show), &move |p| t2.progress((i as f32 + p) / n, format!("{name2}: detecting")), cancel).map_err(|e| e.to_string())
        });
        match dets {
            Ok(dets) => {
                if !std::mem::take(&mut first) && mp > 0.0 {
                    tx.send(Msg::Rate(t0.elapsed().as_secs_f32() / mp));
                }
                let mut list = notes::load(f);
                merge_suggestions(&mut list, &dets, &tag, colors);
                notes::save(f, &list).map_err(|e| format!("Couldn't save notes for {name}: {e}"))?;
                tx.send(Msg::Saved(f.clone()));
                let (s, h) = notes::pending(&list, show);
                (total, hidden) = (total + s, hidden + h);
            }
            Err(_) if cancel.load(Ordering::Relaxed) => return Err(format!("Cancelled after {i} images ({total} suggestions)")),
            Err(_) => failed += 1,
        }
    }
    let skipped = if failed > 0 { format!(", {failed} images couldn't be read") } else { String::new() };
    let below = if hidden > 0 { format!(" (+{hidden} below {:.0} % confidence)", show * 100.0) } else { String::new() };
    Ok(format!("Found {total} possible detection{} in {} image{}{below}{skipped}", if total == 1 { "" } else { "s" }, files.len(), if files.len() == 1 { "" } else { "s" }))
}

/// Replace the image's `Suggested` notes with `dets`; Manual and Rejected notes stay. A detection
/// overlapping (IoU ≥ 0.5) a kept Rect of the same class is dropped: already labelled, or already
/// rejected. Returns how many suggestions were added.
fn merge_suggestions(list: &mut Vec<Note>, dets: &[detect::Detection], model: &str, colors: &HashMap<String, [u8; 4]>) -> usize {
    list.retain(|n| !matches!(n.status, notes::Status::Suggested { .. }));
    let mut added = 0;
    for d in dets {
        if list.iter().any(|n| n.kind == Kind::Rect && n.class.as_deref() == Some(d.class.as_str()) && iou(n.pos, d.pos) >= 0.5) {
            continue;
        }
        let mut n = Note::new(notes::next_id(list), Kind::Rect, d.pos, colors.get(&d.class).copied().unwrap_or([255, 214, 10, 255]));
        n.class = Some(d.class.clone());
        n.status = notes::Status::Suggested { model: model.to_string(), score: d.score };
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suggestions_replace_and_skip_labelled() {
        let mut manual = Note::new(1, Kind::Rect, [0.1, 0.1, 0.2, 0.2], [0; 4]);
        manual.class = Some("crack".into());
        let mut rejected = Note::new(2, Kind::Rect, [0.5, 0.5, 0.6, 0.6], [0; 4]);
        rejected.class = Some("rust".into());
        rejected.status = notes::Status::Rejected;
        let mut old = Note::new(3, Kind::Rect, [0.7, 0.7, 0.8, 0.8], [0; 4]);
        old.status = notes::Status::Suggested { model: "old".into(), score: 0.9 };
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
        assert!(list.iter().all(|n| !matches!(&n.status, notes::Status::Suggested { model, .. } if model == "old")));
        let new = list.iter().find(|n| n.class.as_deref() == Some("crack") && n.status != notes::Status::Manual).unwrap();
        assert_eq!((new.color, new.id), ([1, 2, 3, 255], 4));
        assert_eq!(stamp("2026-12-06T09:41:07Z"), "20261206-0941");
        assert_eq!(stamp("2026-12-06T09:4é"), "2026-12-06T09:4é"); // no byte-slice panic
        assert_eq!(notes::pending(&list, 0.8), (2, 0));
        assert_eq!(notes::pending(&list, 0.9), (0, 2));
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
        let gap = detect::Meta { classes: [vec![class("", "")], meta.classes.clone()].concat(), ..meta.clone() };
        let made = project_of(&gap, "Poles A");
        assert_eq!((made.name.as_str(), made.classes.len(), made.classes[1].name.as_str(), made.classes[1].key), ("Poles A", 2, "Bird nest", Some('2')));
    }
}
