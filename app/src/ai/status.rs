//! The one readiness rule of the Annotate + AI loop (PURE: no egui, no disk). `status` turns
//! the Studio's scan and jobs into one sentence and one action; the Annotate panel's action bar
//! and AI Studio's Train card both render that sentence verbatim (docs/ux-simplify-ai-annotate.md
//! §3.3, words from §3.5).

use super::{plural, ProjectIndex, MIN_PER_CLASS};
use ::{dataset, notes, train};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// What the project needs next: one sentence for the user and the one action it asks for.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Status {
    /// Shown as is, by the panel and the Studio alike.
    pub sentence: String,
    /// A quieter second fact (why, or what else happens): the Studio prints it after the
    /// sentence, the panel shows it on hover.
    pub extra: Option<String>,
    pub action: Action,
    /// 0..1 while training or finding defects.
    pub progress: Option<f32>,
}

/// The action the state asks for. Each surface maps it to its own one button (§3.3):
///
/// | Action            | Annotate panel        | AI Studio Train card                     |
/// |-------------------|-----------------------|------------------------------------------|
/// | `NewProject`      | New project…          | Open Annotate                            |
/// | `AddClasses`      | Add classes           | Open Annotate                            |
/// | `ShowImage(p)`    | none (you are there)  | Show (opens `p`)                         |
/// | `InstallTools`    | none                  | Install training tools (its own card)    |
/// | `InstallAndTrain` | Train…                | Install tools & train                    |
/// | `Train`           | Train…                | Train                                    |
/// | `TrainAgain`      | Train again…          | Train                                    |
/// | `Find`            | Find defects          | none                                     |
/// | `Stop`            | Show (training) / Stop (finding) | progress + Stop               |
/// | `None`            | none                  | none                                     |
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Action {
    #[default]
    None,
    NewProject,
    AddClasses,
    ShowImage(PathBuf),
    InstallTools,
    InstallAndTrain,
    Train,
    TrainAgain,
    Find,
    Stop,
}

/// The open folder, for Find's sentence: its images not done yet, and Find's time estimate.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Here {
    pub todo: usize,
    pub secs: f32,
}

/// The training tools, as far as `status` cares.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Tools<'a> {
    Checking,
    /// This computer is below the training minimum (`train::Hardware::why`), installed or not.
    Unsupported(&'a str),
    Missing,
    /// `then_train`: "Install tools & train" was clicked.
    Installing { then_train: bool },
    Ready,
}

/// Everything `status` decides from (the Studio fills it from its scan, jobs and settings).
pub(super) struct Facts<'a> {
    pub project: bool,
    pub classes: &'a [notes::Class],
    pub health: &'a Health,
    /// No scan of the project's folders yet.
    pub counting: bool,
    /// Names of the classes with enough labels in done images.
    pub ready: Vec<String>,
    /// Training: (progress, round, rounds); round 0 = before the first round ends.
    pub training: Option<(f32, u32, u32)>,
    /// Finding: (progress, seconds left; None for one image).
    pub finding: Option<(f32, Option<f32>)>,
    pub tools: Tools<'a>,
    /// Above the training minimum, below the recommendation, and Advanced isn't on Nano / Small at batch 1.
    pub tight: bool,
    /// "Train on this once" chose this training set (its date).
    pub train_on: Option<String>,
    /// Why Advanced's "Start from" can't be used.
    pub start_err: Option<String>,
    /// What changed since the model in use (None = no model).
    pub since: Option<Since>,
    /// Train would cut exactly the in-use model's training set with the same settings.
    pub up_to_date: bool,
    /// An image to Show: not done, with labels if any is.
    pub show: Option<PathBuf>,
    /// The open folder (None = not known: Find's sentence without numbers).
    pub here: Option<Here>,
}

const NO_PROJECT: &str = "Create a project with the defect classes to find.";
const ADD_CLASSES: &str = "Add the defect classes to label.";
const IMPORT: &str = "Export a training set to train on another computer, then import its model here to find defects (both in AI Studio's Advanced).";
const TIGHT: &str = "This computer has little memory for training: use Nano or Small and batch 1 (Advanced).";
const SLOW: &str = "Slow on this computer: try This image only, or a smaller model (Nano / Small).";
/// Find's estimate above this says `SLOW`.
const SLOW_SECS: f32 = 2.0 * 3600.0;

/// The one rule behind every row of §3.3.
pub(super) fn status(f: &Facts) -> Status {
    let say = |s: String, action| Status { sentence: s, action, ..Default::default() };
    if !f.project {
        return say(NO_PROJECT.into(), Action::NewProject);
    }
    if let Some((p, round, rounds)) = f.training {
        let s = if round > 0 { format!("Training… round {round} of {rounds}.") } else { "Training…".into() };
        return Status { progress: Some(p), ..say(s, Action::Stop) };
    }
    if let Some((p, left)) = f.finding {
        let left = left.map_or(String::new(), |s| format!(" · ≈ {} left", duration(s)));
        return Status { progress: Some(p), ..say(format!("Finding defects… {:.0}%{left}", p * 100.0), Action::Stop) };
    }
    if f.classes.is_empty() {
        return say(ADD_CLASSES.into(), Action::AddClasses);
    }
    if f.counting {
        return say("Counting images…".into(), Action::None);
    }
    let show = || f.show.clone().map_or(Action::None, Action::ShowImage);
    // the three that train: start point and tools may still block them
    let train = |s: String, again: bool| {
        let (action, extra) = match f.tools {
            Tools::Unsupported(why) => return Status { extra: Some(IMPORT.into()), ..say(format!("This computer can't train: {why}."), Action::None) },
            _ if f.start_err.is_some() => return say(format!("Start from: {}", f.start_err.as_deref().unwrap_or_default()), Action::None),
            Tools::Checking => (Action::None, Some("Checking the training tools…".to_string())),
            Tools::Installing { then_train: true } => (Action::None, Some("Training starts when the training tools are installed.".into())),
            Tools::Installing { then_train: false } => (Action::None, Some("Installing the training tools…".into())),
            Tools::Missing => (Action::InstallAndTrain, Some(format!("The training tools install first ({}).", train::INSTALL_SIZE))),
            Tools::Ready => (if again { Action::TrainAgain } else { Action::Train }, None),
        };
        let extra = match extra {
            _ if !f.tight => extra,
            Some(e) => Some(format!("{e}\n{TIGHT}")),
            None => Some(TIGHT.into()),
        };
        Status { extra, ..say(s, action) }
    };
    if let Some(v) = &f.train_on {
        return train(format!("Training set of {v} (chosen in Advanced)."), f.since.is_some());
    }
    let next = match decide(true, None, f.ready.clone(), f.health.more, f.since) {
        // retraining can't happen here: the model in use keeps finding defects
        NextStep::Retrain { .. } if matches!(f.tools, Tools::Unsupported(_)) => NextStep::Find,
        n => n,
    };
    match next {
        NextStep::Label => {
            let (s, mark) = label_hint(f.classes, f.health);
            let action = if mark { show() } else if f.tools == Tools::Missing { Action::InstallTools } else { Action::None };
            Status { extra: Some(gate()), ..say(s, action) }
        }
        NextStep::MarkDone { more } => Status { extra: Some("Some are kept aside to test the model.".into()), ..say(format!("Mark {} done to train.", plural(more, "more image")), show()) },
        NextStep::Train { classes } => train(format!("Ready to train {}.", classes.join(", ")), false),
        NextStep::Retrain { new } => {
            let images = f.since.map_or(0, |s| s.new_images);
            train(if new > 0 { format!("{} since your model.", plural(new, "new label")) } else { format!("{} since your model.", plural(images, "new done image")) }, true)
        }
        NextStep::Find => {
            let extra = match f.since {
                _ if f.up_to_date => Some("Up to date: your model already learned from these done images with these settings.".to_string()),
                Some(s) if s.new > 0 => Some(format!("{} since your model.", plural(s.new, "new label"))),
                _ => None,
            };
            let slow = f.here.is_some_and(|h| h.secs > SLOW_SECS).then_some(SLOW);
            let extra = match (extra, slow) {
                (Some(e), Some(s)) => Some(format!("{e}\n{s}")),
                (e, s) => e.or(s.map(Into::into)),
            };
            let st = match f.here {
                Some(h) if h.todo == 0 => say("Every image here is done. Open the next flight.".into(), Action::None),
                Some(h) => say(format!("Model ready: find defects in the {} not done here (≈ {}).", plural(h.todo, "image"), duration(h.secs)), Action::Find),
                None => say("Model ready: find defects in the images not done here.".into(), Action::Find),
            };
            Status { extra, ..st }
        }
        NextStep::NoProject | NextStep::Working(_) => unreachable!("decide got a project and no job"),
    }
}

/// Find's speed before this computer measured one for the model in use: seconds per megapixel
/// (2.4 s for a 100 MP iXM frame on an Apple GPU, notes/ai-detect).
pub(super) const FIND_RATE: f32 = 2.4 / IIQ_MP;
/// An iXM-100 frame (11664 × 8750), for an image whose size isn't known.
const IIQ_MP: f32 = 102.06;

/// Find's estimate for `todo` images of `mp` megapixels at `rate` seconds per megapixel (measured
/// here, else `FIND_RATE`).
pub(super) fn find_estimate(rate: Option<f32>, mp: Option<f32>, todo: usize) -> f32 {
    rate.unwrap_or(FIND_RATE) * mp.unwrap_or(IIQ_MP) * todo as f32
}

/// Moving average of Find's measured seconds per megapixel: each image moves it 30 % of the way.
pub(super) fn average(old: Option<f32>, new: f32) -> f32 {
    old.map_or(new, |o| o + (new - o) * 0.3)
}

/// "40 s", "13 min", "1 h 5 min".
pub fn duration(secs: f32) -> String {
    let m = (secs / 60.0).ceil() as u32;
    match secs {
        s if s < 60.0 => format!("{:.0} s", s.ceil()),
        _ if m < 60 => format!("{m} min"),
        _ => format!("{} h {} min", m / 60, m % 60),
    }
}

/// Counts of the last scan, for "Ready?" and `next_step`.
#[derive(Default)]
pub(super) struct Health {
    /// Labels per class in done images (what a dataset gets) and in images not done yet.
    pub(super) done: BTreeMap<String, usize>,
    pub(super) open: BTreeMap<String, usize>,
    /// Classes with labels in done images, none of them in the validation split.
    pub(super) not_in_valid: Vec<String>,
    /// More done images the split needs before it sets any aside for validation (0 = enough).
    pub(super) more: usize,
    /// `dataset::fingerprint` of what Train would cut now (empty without a project).
    pub(super) fp: String,
}

/// Changes since the in-use model's dataset version (all 0 = that version is unknown here).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Since {
    /// Labels the version had, and labels of ready classes added since.
    pub(super) labels: usize,
    pub(super) new: usize,
    /// Images the version had, and done images added since (with or without defects).
    pub(super) images: usize,
    pub(super) new_images: usize,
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

/// `next_step` as a pure function of the scan: project?, running job progress, ready class names,
/// done images still needed for validation, and what changed since the model in use.
pub(super) fn decide(project: bool, working: Option<f32>, ready: Vec<String>, more: usize, model: Option<Since>) -> NextStep {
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

/// The training gate in words (`notes::MIN_PER_CLASS`): the second line while labelling.
pub(super) fn gate() -> String {
    format!("A class can be trained once it has {MIN_PER_CLASS} labels in images marked done (D).")
}

/// While labelling, from the Studio's scan: the class closest to trainable and what it still
/// needs; true when it only needs images marked done (its labels wait in images not done yet).
pub(super) fn label_hint(classes: &[notes::Class], h: &Health) -> (String, bool) {
    let get = |m: &BTreeMap<String, usize>, id: &str| m.get(id).copied().unwrap_or(0);
    // the first class wins a tie (`max_by_key` alone takes the last: a just-added empty class)
    let Some(c) = classes.iter().rev().max_by_key(|c| (get(&h.done, &c.id), get(&h.open, &c.id))) else { return (ADD_CLASSES.into(), false) };
    let need = MIN_PER_CLASS.saturating_sub(get(&h.done, &c.id));
    match get(&h.open, &c.id) {
        o if o >= need => (format!("Mark images done: {} of {} wait in images not done yet.", plural(o, "label"), c.name), true),
        o if o > 0 => (format!("Label {} more {}, then mark their images done to train.", need - o, c.name), false),
        _ if h.more > 0 => (format!("Label {need} more {} and mark {} done to train.", c.name, plural(h.more, "more image")), false),
        _ => (format!("Label {need} more {} to train.", c.name), false),
    }
}

/// Label totals and the validation check over the project's images, as an export of the done
/// images would split them (`fp` left empty).
pub(super) fn health(index: &ProjectIndex) -> Health {
    let mut h = Health::default();
    let done: Vec<_> = index.project_images().filter(|(_, s)| s.done).collect();
    for (_, s) in index.project_images() {
        for (c, n) in &s.labels {
            let m = if s.done { &mut h.done } else { &mut h.open };
            *m.entry(c.clone()).or_insert(0) += n;
        }
    }
    let paths: Vec<&Path> = done.iter().map(|(f, _)| f.as_path()).collect();
    let val = dataset::Opts::default().val_frac;
    let split = dataset::split_of(&paths, val);
    let valid: BTreeSet<&String> = done.iter().zip(&split).filter(|(_, s)| **s == 1).flat_map(|((_, st), _)| st.labels.keys()).collect();
    h.more = if done.is_empty() || split.contains(&1) { 0 } else { dataset::done_needed(&paths, val) };
    if h.more == 0 {
        h.not_in_valid = h.done.keys().filter(|c| !valid.contains(c)).cloned().collect();
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn status_sentences() {
        use Action as A;
        let c = |id: &str| notes::Class { id: id.into(), name: id.into(), color: [0; 4], key: None };
        let classes = [c("rust")];
        let mut h = Health::default();
        let img = PathBuf::from("/x/a.IIQ");
        let row = |s: Status| (s.sentence, s.action);
        fn facts<'a>(classes: &'a [notes::Class], health: &'a Health, img: &Path) -> Facts<'a> {
            Facts { project: true, classes, health, counting: false, ready: vec![], training: None, finding: None, tools: Tools::Ready, tight: false, train_on: None, start_err: None, since: None, up_to_date: false, show: Some(img.to_path_buf()), here: None }
        }
        // No project / no classes / counting
        assert_eq!(row(status(&Facts { project: false, ..facts(&classes, &h, &img) })), (NO_PROJECT.into(), A::NewProject));
        assert_eq!(row(status(&Facts { classes: &[], ..facts(&classes, &h, &img) })), ("Add the defect classes to label.".into(), A::AddClasses));
        assert_eq!(row(status(&Facts { counting: true, ..facts(&classes, &h, &img) })), ("Counting images…".into(), A::None));
        // Labelling (tools missing: install while you label)
        h.done.insert("rust".into(), 20);
        assert_eq!(row(status(&facts(&classes, &h, &img))), ("Label 30 more rust to train.".into(), A::None));
        assert_eq!(status(&facts(&classes, &h, &img)).extra.as_deref(), Some("A class can be trained once it has 50 labels in images marked done (D)."));
        assert_eq!(status(&Facts { tools: Tools::Missing, ..facts(&classes, &h, &img) }).action, A::InstallTools);
        assert_eq!(row(status(&Facts { tools: Tools::Unsupported("x"), ..facts(&classes, &h, &img) })), ("Label 30 more rust to train.".into(), A::None)); // can't train here: no Install
        // Labels waiting
        h.open.insert("rust".into(), 32);
        assert_eq!(row(status(&facts(&classes, &h, &img))), ("Mark images done: 32 labels of rust wait in images not done yet.".into(), A::ShowImage(img.clone())));
        // Too few done images
        h.more = 5;
        let s = status(&Facts { ready: vec!["Rust".into()], ..facts(&classes, &h, &img) });
        assert_eq!((s.sentence.as_str(), s.extra.as_deref(), s.action), ("Mark 5 more images done to train.", Some("Some are kept aside to test the model."), A::ShowImage(img.clone())));
        h.more = 0;
        // Ready, tools missing / ready / start point unusable / installing
        let ready = |tools| status(&Facts { ready: vec!["Rust".into()], tools, ..facts(&classes, &h, &img) });
        assert_eq!(row(ready(Tools::Missing)), ("Ready to train Rust.".into(), A::InstallAndTrain));
        assert!(ready(Tools::Missing).extra.unwrap().starts_with("The training tools install first"));
        assert_eq!(row(ready(Tools::Ready)), ("Ready to train Rust.".into(), A::Train));
        assert_eq!(ready(Tools::Installing { then_train: true }).extra.as_deref(), Some("Training starts when the training tools are installed."));
        assert_eq!(row(status(&Facts { ready: vec!["Rust".into()], start_err: Some("No model in use yet.".into()), ..facts(&classes, &h, &img) })), ("Start from: No model in use yet.".into(), A::None));
        assert_eq!(row(status(&Facts { train_on: Some("7 Dec, 09:10".into()), ..facts(&classes, &h, &img) })), ("Training set of 7 Dec, 09:10 (chosen in Advanced).".into(), A::Train));
        // Below the training minimum (installed or not): no Install, no Train; export the set, import the model
        let why = "it has 8 GB of memory, training needs 16 GB";
        let s = ready(Tools::Unsupported(why));
        assert_eq!((s.sentence.as_str(), s.extra.as_deref(), s.action), ("This computer can't train: it has 8 GB of memory, training needs 16 GB.", Some("Export a training set to train on another computer, then import its model here to find defects (both in AI Studio's Advanced)."), A::None));
        // Just above it: the Nano / Small hint, after the install note
        assert_eq!(status(&Facts { tight: true, ready: vec!["Rust".into()], ..facts(&classes, &h, &img) }).extra.as_deref(), Some("This computer has little memory for training: use Nano or Small and batch 1 (Advanced)."));
        assert!(status(&Facts { tight: true, ready: vec!["Rust".into()], tools: Tools::Missing, ..facts(&classes, &h, &img) }).extra.unwrap().ends_with("\nThis computer has little memory for training: use Nano or Small and batch 1 (Advanced)."));
        // Training / finding
        let s = status(&Facts { training: Some((0.24, 12, 50)), ..facts(&classes, &h, &img) });
        assert_eq!((s.sentence.as_str(), s.action, s.progress), ("Training… round 12 of 50.", A::Stop, Some(0.24)));
        assert_eq!(row(status(&Facts { finding: Some((0.4, None)), ..facts(&classes, &h, &img) })), ("Finding defects… 40%".into(), A::Stop));
        assert_eq!(status(&Facts { finding: Some((0.4, Some(290.0))), ..facts(&classes, &h, &img) }).sentence, "Finding defects… 40% · ≈ 5 min left");
        // Model, nothing new / enough new / folder all done
        let model = |since, here| status(&Facts { ready: vec!["Rust".into()], since: Some(since), here, ..facts(&classes, &h, &img) });
        let here = Some(Here { todo: 312, secs: 780.0 });
        assert_eq!(row(model(Since::default(), here)), ("Model ready: find defects in the 312 images not done here (≈ 13 min).".into(), A::Find));
        assert_eq!(row(model(Since::default(), None)), ("Model ready: find defects in the images not done here.".into(), A::Find));
        assert_eq!(model(Since { labels: 400, new: 3, ..Default::default() }, here).extra.as_deref(), Some("3 new labels since your model."));
        assert_eq!(row(model(Since { labels: 200, new: 48, ..Default::default() }, here)), ("48 new labels since your model.".into(), A::TrainAgain));
        assert_eq!(row(model(Since { labels: 400, images: 100, new_images: 20, ..Default::default() }, here)), ("20 new done images since your model.".into(), A::TrainAgain));
        assert_eq!(row(model(Since::default(), Some(Here { todo: 0, secs: 20.0 }))), ("Every image here is done. Open the next flight.".into(), A::None));
        // Can't train here: enough new labels still leave Find as the step
        let s = status(&Facts { ready: vec!["Rust".into()], since: Some(Since { labels: 200, new: 48, ..Default::default() }), here, tools: Tools::Unsupported("x"), ..facts(&classes, &h, &img) });
        assert_eq!((s.action, s.extra.as_deref()), (A::Find, Some("48 new labels since your model.")));
        // Find over ~2 h: a quiet hint, Find stays
        let s = model(Since { labels: 400, new: 3, ..Default::default() }, Some(Here { todo: 4000, secs: 9620.0 }));
        assert_eq!((s.sentence.as_str(), s.action), ("Model ready: find defects in the 4000 images not done here (≈ 2 h 41 min).", A::Find));
        assert_eq!(s.extra.as_deref(), Some("3 new labels since your model.\nSlow on this computer: try This image only, or a smaller model (Nano / Small)."));
        assert_eq!(model(Since::default(), Some(Here { todo: 4000, secs: 9620.0 })).extra.as_deref(), Some(SLOW));
        assert_eq!(duration(40.2), "41 s");
        assert_eq!(duration(3900.0), "1 h 5 min");
    }

    #[test]
    fn find_estimates() {
        // No measurement: 2.4 s per 100 MP frame, scaled by image size; unknown size = an IIQ.
        assert!((find_estimate(None, None, 100) - 240.0).abs() < 0.01);
        assert!((find_estimate(None, Some(24.0), 100) - 240.0 * 24.0 / IIQ_MP).abs() < 0.01);
        // Measured on a slow computer (CPU, ~12 s per frame): 1000 frames is over 2 h, the hint shows.
        let slow = 12.2 / IIQ_MP;
        assert!(find_estimate(None, None, 1000) < SLOW_SECS);
        assert!(find_estimate(Some(slow), None, 1000) > SLOW_SECS);
        // Moving average: the first value as is, then 30 % of the way to each new one.
        assert_eq!(average(None, 0.1), 0.1);
        assert!((average(Some(0.1), 0.2) - 0.13).abs() < 1e-6);
        let mut r = None;
        for _ in 0..20 {
            r = Some(average(r, 0.05));
        }
        assert!((r.unwrap() - 0.05).abs() < 1e-6);
    }

    #[test]
    fn label_hints() {
        let c = |id: &str| notes::Class { id: id.into(), name: id.into(), color: [0; 4], key: None };
        let mut h = Health::default();
        assert_eq!(label_hint(&[], &h).0, "Add the defect classes to label.");
        h.done.insert("rust".into(), 20);
        assert_eq!(label_hint(&[c("nest"), c("rust")], &h).0, "Label 30 more rust to train.");
        assert_eq!(label_hint(&[c("nest"), c("new")], &Health::default()).0, "Label 50 more nest to train."); // a tie: the first class, not the one just added
        h.more = 2; // too few done images: said now, not only once the labels are there
        assert_eq!(label_hint(&[c("rust")], &h).0, "Label 30 more rust and mark 2 more images done to train.");
        h.more = 0;
        h.open.insert("rust".into(), 5);
        assert_eq!(label_hint(&[c("rust")], &h).0, "Label 25 more rust, then mark their images done to train.");
        h.open.insert("rust".into(), 32);
        assert_eq!(label_hint(&[c("rust")], &h).0, "Mark images done: 32 labels of rust wait in images not done yet.");
    }
}
