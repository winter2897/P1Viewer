//! STUB until the engine crates land (PLAN.md §9.2). DELETE THIS FILE at merge and change the one
//! `use stub::{...}` line in `ai/mod.rs` to `use ::{notes, dataset, train, detect};`.
//! Signatures mirror the contracts exactly; bodies only simulate (sleeps + progress) and never
//! touch the IIQ folders. The only disk writes: project JSON / notes (same paths as the real
//! crates) and a fake `.p1model` (plain JSON, not a zip) when a stub training run finishes.
#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

fn nap(cancel: &AtomicBool, ms: u64) -> std::io::Result<()> {
    std::thread::sleep(Duration::from_millis(ms));
    if cancel.load(Ordering::Relaxed) {
        return Err(std::io::Error::new(std::io::ErrorKind::Interrupted, "cancelled"));
    }
    Ok(())
}

// stub until ai-labels lands (crates/notes)
pub mod notes {
    pub use ::notes::{file_for, iso_utc, now, Kind};
    use serde::{Deserialize, Serialize};
    use std::collections::BTreeMap;
    use std::io;
    use std::path::{Path, PathBuf};

    #[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
    pub struct Note {
        pub id: u64,
        pub kind: Kind,
        pub pos: [f32; 4],
        pub color: [u8; 4],
        pub text: String,
        pub created: u64,
        pub modified: u64,
        #[serde(default)]
        pub class: Option<String>,
        #[serde(default)]
        pub status: Status,
    }
    impl Note {
        pub fn new(id: u64, kind: Kind, pos: [f32; 4], color: [u8; 4]) -> Self {
            let t = now();
            Note { id, kind, pos, color, text: String::new(), created: t, modified: t, class: None, status: Status::Manual }
        }
    }
    #[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
    pub enum Status {
        #[default]
        Manual,
        Suggested { model: String, score: f32 },
        Rejected,
    }
    #[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
    pub struct Class {
        pub id: String,
        pub name: String,
        pub color: [u8; 4],
        pub key: Option<char>,
    }
    #[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
    pub struct LabelSet {
        pub name: String,
        pub classes: Vec<Class>,
    }
    pub const MIN_PER_CLASS: usize = 100;
    pub fn next_id(notes: &[Note]) -> u64 {
        notes.iter().map(|n| n.id).max().unwrap_or(0) + 1
    }

    pub fn projects_dir() -> PathBuf {
        iiq::user_dir(false).join("projects")
    }
    pub fn list_projects() -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(projects_dir())
            .map(|rd| rd.filter_map(|e| e.ok()?.path().file_name()?.to_str()?.strip_suffix(".json").map(String::from)).collect())
            .unwrap_or_default();
        v.sort();
        v
    }
    pub fn load_project(name: &str) -> io::Result<LabelSet> {
        Ok(serde_json::from_slice(&std::fs::read(projects_dir().join(format!("{name}.json")))?)?)
    }
    pub fn save_project(s: &LabelSet) -> io::Result<()> {
        std::fs::create_dir_all(projects_dir())?;
        std::fs::write(projects_dir().join(format!("{}.json", s.name)), serde_json::to_vec_pretty(s)?)
    }
    pub fn active_project() -> Option<String> {
        std::fs::read_to_string(projects_dir().join(".active")).ok().filter(|s| !s.is_empty())
    }
    pub fn set_active_project(name: &str) -> io::Result<()> {
        std::fs::create_dir_all(projects_dir())?;
        std::fs::write(projects_dir().join(".active"), name)
    }
    pub fn label_counts(files: &[PathBuf]) -> BTreeMap<String, usize> {
        let mut m = BTreeMap::new();
        for f in files {
            for n in load(f) {
                if let (Kind::Rect, Status::Manual, Some(c)) = (n.kind, &n.status, n.class) {
                    *m.entry(c).or_insert(0) += 1;
                }
            }
        }
        m
    }

    #[derive(Serialize, Deserialize)]
    struct NotesFile {
        path: PathBuf,
        notes: Vec<Note>,
    }
    pub fn load(img: &Path) -> Vec<Note> {
        std::fs::read(file_for(img)).ok().and_then(|b| serde_json::from_slice::<NotesFile>(&b).ok()).map(|f| f.notes).unwrap_or_default()
    }
    pub fn save(img: &Path, notes: &[Note]) -> io::Result<()> {
        let f = file_for(img);
        if notes.is_empty() {
            let _ = std::fs::remove_file(&f);
            return Ok(());
        }
        std::fs::create_dir_all(::notes::dir())?;
        std::fs::write(f, serde_json::to_vec_pretty(&NotesFile { path: img.to_path_buf(), notes: notes.to_vec() })?)
    }
}

// stub until ai-dataset lands (crates/dataset)
pub mod dataset {
    use super::*;
    use std::collections::BTreeMap;

    pub struct Opts {
        pub tile: u32,
        pub overlap: f32,
        pub jpeg_quality: u8,
        pub neg_per_image: u32,
        pub jitter: u32,
        pub val_frac: f32,
        pub classes: Vec<String>,
    }
    #[derive(Clone, Debug, Default)]
    pub struct Stats {
        pub images: usize,
        pub tiles: [usize; 3],
        pub per_class: BTreeMap<String, usize>,
        pub negatives: usize,
    }
    pub fn export(files: &[PathBuf], _set: &super::notes::LabelSet, opts: &Opts, out: &Path, progress: &dyn Fn(f32), cancel: &AtomicBool) -> std::io::Result<Stats> {
        for i in 0..files.len().min(40) {
            nap(cancel, 60)?;
            progress((i + 1) as f32 / files.len().min(40) as f32);
        }
        let per_class: BTreeMap<String, usize> = super::notes::label_counts(files).into_iter().filter(|(k, _)| opts.classes.contains(k)).map(|(k, v)| (k, v * (1 + opts.jitter as usize))).collect();
        let n: usize = per_class.values().sum::<usize>() / 2 + files.len() * opts.neg_per_image as usize;
        let v = (n as f32 * opts.val_frac) as usize;
        std::fs::create_dir_all(out)?;
        std::fs::write(out.join("dataset.json"), "{\"stub\":true}")?;
        Ok(Stats { images: files.len(), tiles: [n - 2 * v, v, v], negatives: files.len() * opts.neg_per_image as usize, per_class })
    }
}

// stub until ai-train lands (crates/train)
pub mod train {
    use super::*;
    use std::sync::mpsc::{channel, Receiver};
    use std::sync::Arc;

    pub enum EnvState {
        Missing,
        Installing,
        Ready { torch: String, device: String },
    }
    pub fn env_state() -> EnvState {
        std::thread::sleep(Duration::from_millis(300));
        if iiq::user_dir(false).join("ai-env").is_dir() {
            EnvState::Ready { torch: "2.5.1 (stub)".into(), device: if cfg!(target_os = "macos") { "mps" } else { "cuda" }.into() }
        } else {
            EnvState::Missing
        }
    }
    pub fn install_env(progress: &dyn Fn(&str, f32), cancel: &AtomicBool) -> std::io::Result<()> {
        for (i, step) in ["Downloading Python", "Downloading PyTorch", "Installing RF-DETR", "Checking GPU"].iter().enumerate() {
            for k in 0..10 {
                nap(cancel, 80)?;
                progress(step, (i as f32 + k as f32 / 10.0) / 4.0);
            }
        }
        std::fs::create_dir_all(iiq::user_dir(false).join("ai-env"))
    }
    pub struct TrainOpts {
        pub arch: String,
        pub epochs: u32,
        pub batch: u32,
        pub resolution: u32,
        pub device: Option<String>,
    }
    pub enum Event {
        Log(String),
        Epoch { epoch: u32, epochs: u32, loss: f32, map50: Option<f32>, map50_95: Option<f32> },
        Done { model: PathBuf },
        Failed(String),
    }
    pub struct Run {
        rx: Receiver<Event>,
        cancel: Arc<AtomicBool>,
    }
    impl Run {
        pub fn events(&self) -> &Receiver<Event> {
            &self.rx
        }
        pub fn cancel(&self) {
            self.cancel.store(true, Ordering::Relaxed);
        }
    }
    pub fn start(dataset: &Path, opts: &TrainOpts, out_dir: &Path) -> std::io::Result<Run> {
        let (tx, rx) = channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let (c, epochs, out_dir, ds) = (cancel.clone(), opts.epochs, out_dir.to_path_buf(), dataset.to_path_buf());
        std::thread::spawn(move || {
            let _ = tx.send(Event::Log(format!("stub trainer: dataset {}", ds.display())));
            for e in 1..=epochs {
                if nap(&c, 250).is_err() {
                    let _ = tx.send(Event::Failed("Stopped".into()));
                    return;
                }
                let x = e as f32 / epochs as f32;
                let _ = tx.send(Event::Log(format!("epoch {e}/{epochs}")));
                let _ = tx.send(Event::Epoch { epoch: e, epochs, loss: 2.5 * (-3.0 * x).exp() + 0.2, map50: Some(0.8 * (1.0 - (-4.0 * x).exp())), map50_95: Some(0.5 * (1.0 - (-3.0 * x).exp())) });
            }
            let t = super::notes::iso_utc(super::notes::now());
            let model = out_dir.join(format!("{}{}{}-{}{}.p1model", &t[0..4], &t[5..7], &t[8..10], &t[11..13], &t[14..16]));
            let project = ds.parent().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let classes = super::notes::load_project(&project).map(|s| s.classes).unwrap_or_default();
            let per_class: serde_json::Map<String, serde_json::Value> = classes.iter().enumerate().map(|(i, c)| (c.id.clone(), (0.9 - 0.11 * i as f32).into())).collect();
            let classes: Vec<_> = classes.iter().map(|c| serde_json::json!({"id":c.id,"name":c.name,"color":c.color})).collect();
            let meta = serde_json::json!({"format":1,"arch":"rfdetr-m","resolution":1120,"tile":1120,"overlap":0.2,"classes":classes,
                "metrics":{"map50":0.79,"map50_95":0.49,"per_class":per_class},"project":project,"trained_at":t});
            let r = std::fs::create_dir_all(&out_dir).and_then(|_| std::fs::write(&model, meta.to_string()));
            let _ = tx.send(match r {
                Ok(()) => Event::Done { model },
                Err(e) => Event::Failed(e.to_string()),
            });
        });
        Ok(Run { rx, cancel })
    }
}

// stub until ai-detect lands (crates/detect)
pub mod detect {
    use super::*;
    use serde::Deserialize;
    use std::collections::BTreeMap;

    #[derive(Clone, Debug, Default, Deserialize)]
    #[serde(default)]
    pub struct MetaClass {
        pub id: String,
        pub name: String,
        pub color: [u8; 4],
    }
    #[derive(Clone, Debug, Default, Deserialize)]
    #[serde(default)]
    pub struct Metrics {
        pub map50: f32,
        pub map50_95: f32,
        pub per_class: BTreeMap<String, f32>,
    }
    #[derive(Clone, Debug, Default, Deserialize)]
    #[serde(default)]
    pub struct Meta {
        pub arch: String,
        pub resolution: u32,
        pub tile: u32,
        pub overlap: f32,
        pub classes: Vec<MetaClass>,
        pub metrics: Metrics,
        pub project: String,
        pub trained_at: String,
    }
    pub struct Model {
        pub meta: Meta,
        pub provider: String,
    }
    pub struct Detection {
        pub class: String,
        pub score: f32,
        pub pos: [f32; 4],
    }
    /// Requested additive contract item (meta.json only, no ONNX session).
    pub fn read_meta(p1model: &Path) -> std::io::Result<Meta> {
        Ok(serde_json::from_slice(&std::fs::read(p1model)?)?)
    }
    impl Model {
        pub fn load(p1model: &Path) -> std::io::Result<Model> {
            std::thread::sleep(Duration::from_millis(400));
            Ok(Model { meta: read_meta(p1model)?, provider: if cfg!(target_os = "macos") { "CoreML" } else { "CUDA" }.into() })
        }
        pub fn detect(&self, _img: &iiq::Image, _min_score: f32, progress: &dyn Fn(f32), cancel: &AtomicBool) -> std::io::Result<Vec<Detection>> {
            for i in 1..=10 {
                nap(cancel, 40)?;
                progress(i as f32 / 10.0);
            }
            Ok(Vec::new())
        }
    }
}
