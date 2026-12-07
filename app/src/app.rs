//! App state + all chrome (title breadcrumb, toolbars, status, filmstrip, grid,
//! info, dialogs). Image pixels are drawn only via `canvas`.

use crate::adjust::{self, AdjustUi};
use crate::canvas;
use crate::crop::{self, Crop};
use crate::loader::{self, Done, Job, Loader, Tier};
use egui::{pos2, vec2, Align2, Color32, FontFamily, FontId, Id, Key, Modifiers, Pos2, Rect, Sense, Stroke, Ui, Vec2};
use egui_phosphor::regular as ph;
use pipeline::gpu::{ImageId, View};
use pipeline::{Adjustments, ExportFormat};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

pub const BLUE: Color32 = Color32::from_rgb(10, 132, 255);
pub const GLASS: Color32 = Color32::from_rgba_premultiplied(25, 25, 25, 217); // #1E1E1E @ 85%
const BAR: Color32 = Color32::from_rgba_premultiplied(48, 48, 50, 200);
const GOLD: Color32 = Color32::from_rgb(232, 182, 62);
const CACHE: usize = 10;
const PREFETCH: usize = 3;
const TITLE_H: f32 = 30.0;
const FILM_H: f32 = 76.0;
const STATUS_H: f32 = 24.0;
const SLIDE_SECS: f64 = 3.0;
/// Shortcut modifier and bin name as the platform spells them.
const CMD: &str = if cfg!(target_os = "macos") { "⌘" } else { "Ctrl+" };
const TRASH: &str = if cfg!(windows) { "Recycle Bin" } else { "Trash" };

pub fn semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("semibold".into()))
}

pub fn glass(radius: u8) -> egui::Frame {
    egui::Frame::new().fill(GLASS).stroke(Stroke::new(1.0, Color32::from_white_alpha(20))).corner_radius(radius)
}

type Hist = [[u32; 256]; 3];

struct Cached {
    id: ImageId,
    size: Vec2,
    meta: iiq::Meta,
    adj: Adjustments,
    used: u64,
}

enum Raw {
    /// Submitted at (for timing).
    Loading(std::time::Instant),
    /// Decoded and packed; `canvas::commit` runs one slice per frame until drawable.
    Committing { id: ImageId, size: Vec2, prep: Box<canvas::Prepared>, t: std::time::Instant, frames: u32, max_ms: f64 },
    Ready(ImageId, Vec2),
    Failed(String),
}

/// Dwell before decoding the current image's half-res / full RAW: skipped-past images are never decoded.
const HALF_DWELL: f64 = 0.25;
const FULL_DWELL: f64 = 0.6;

/// Full RAW textures kept (current + next while inspecting); only the current one under 16 GB RAM.
fn full_cap() -> usize {
    static CAP: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *CAP.get_or_init(|| {
        #[cfg(target_os = "macos")]
        let ram = objc2_foundation::NSProcessInfo::processInfo().physicalMemory();
        #[cfg(windows)]
        let ram = {
            #[repr(C)]
            struct MemoryStatusEx { len: u32, load: u32, total_phys: u64, rest: [u64; 6] }
            extern "system" {
                fn GlobalMemoryStatusEx(m: *mut MemoryStatusEx) -> i32; // kernel32, linked by std
            }
            let mut m = MemoryStatusEx { len: std::mem::size_of::<MemoryStatusEx>() as u32, load: 0, total_phys: 0, rest: [0; 6] };
            if unsafe { GlobalMemoryStatusEx(&mut m) } != 0 { m.total_phys } else { 16 << 30 }
        };
        #[cfg(not(any(target_os = "macos", windows)))]
        let ram = 16u64 << 30;
        if ram < 16 << 30 { 1 } else { 2 }
    })
}

/// Label mode status of one image in the active project (PLAN §10.2).
#[derive(Clone, Copy, Default, PartialEq, Debug)]
struct St {
    done: bool,
    labels: usize,
    /// Pending suggestions the project's slider shows (`notes::pending` at its `min_score`).
    suggested: usize,
    /// Annotations by kind (badges outside a project): not rejected, not pending.
    boxes: usize,
    pins: usize,
}

fn label_state(p: &Path, project: Option<&str>, min: f32) -> St {
    let s = ::notes::image_state(p, project, min);
    St { done: s.done, labels: s.labels.values().sum(), suggested: s.pending, boxes: s.boxes, pins: s.pins }
}

#[derive(Clone, Copy, Default, PartialEq, Debug)]
enum Filter {
    #[default]
    All,
    ToDo,
    Done,
    Suggest,
}

impl Filter {
    const ALL: [Filter; 4] = [Filter::All, Filter::ToDo, Filter::Done, Filter::Suggest];

    fn keep(self, s: St) -> bool {
        match self {
            Filter::All => true,
            Filter::ToDo => !s.done,
            Filter::Done => s.done,
            Filter::Suggest => s.suggested > 0,
        }
    }

    fn label(self) -> String {
        match self {
            Filter::All => "All".into(),
            Filter::ToDo => "To do".into(),
            Filter::Done => format!("{} Done", ph::CHECK_CIRCLE),
            Filter::Suggest => format!("{} Suggestions", ph::SPARKLE),
        }
    }
}

/// `d` steps from `cur` through the sorted indices `vis`, clamped at the ends. `cur` need not be in `vis`.
fn step_in(vis: &[usize], cur: usize, d: isize) -> Option<usize> {
    let last = vis.len().checked_sub(1)? as isize;
    let k = vis.partition_point(|&i| i < cur) as isize;
    let k = if vis.get(k as usize) == Some(&cur) || d < 0 { k + d } else { k + d - 1 };
    Some(vis[k.clamp(0, last) as usize])
}

/// First index of `vis` after `cur` (wrapping) that `todo` accepts.
/// After D, is the project's changed sentence news? Not while a progress line ticks, and not when
/// only Find's "not done here" count went down (the D toast already says x / y here).
fn worth_saying(old: &crate::ai::Status, new: &crate::ai::Status) -> bool {
    use crate::ai::Action;
    new.progress.is_none() && !(old.action == Action::Find && new.action == Action::Find)
}

fn next_todo(vis: &[usize], cur: usize, todo: impl Fn(usize) -> bool) -> Option<usize> {
    let k = vis.partition_point(|&i| i <= cur);
    vis[k..].iter().chain(&vis[..k]).copied().find(|&i| i != cur && todo(i))
}

type Scan = (u64, Vec<(PathBuf, St)>);

/// Label mode browsing: per-image status (scanned off the UI thread), filter.
struct Flow {
    st: HashMap<PathBuf, St>,
    filter: Filter,
    /// (folder, project, file count) the statuses belong to.
    key: Option<(Option<PathBuf>, Option<String>, usize)>,
    /// Confidence threshold `St::suggested` was counted at (a change rescans, keeping the old counts meanwhile).
    min: f32,
    /// Scan generation: results of an older folder / project are dropped.
    gen: u64,
    tx: std::sync::mpsc::Sender<Scan>,
    rx: std::sync::mpsc::Receiver<Scan>,
    /// Go to the first "To do" image once the statuses are in (AI Studio's "Start labelling").
    jump: bool,
}

const FILTER_H: f32 = 30.0;
const GREEN: Color32 = Color32::from_rgb(48, 209, 88);
const CYAN: Color32 = Color32::from_rgb(100, 210, 255);

struct ExportDlg {
    fmt: usize,
    quality: u8,
    max_edge: u32,
}

pub struct App {
    loader: Loader,
    dir: Option<PathBuf>,
    files: Vec<PathBuf>,
    idx: usize,
    recent: Vec<PathBuf>,
    cache: HashMap<PathBuf, Cached>,
    tick: u64,
    pending: HashSet<PathBuf>,
    errors: HashMap<PathBuf, String>,
    thumbs: HashMap<PathBuf, Option<egui::TextureHandle>>,
    /// Half-res / full RAW textures (and in-flight decodes) of the current and next image only.
    hires: HashMap<(PathBuf, Tier), Raw>,
    /// When the current image was first shown (egui time, wall clock): drives the dwell gates.
    arrived: Option<(f64, std::time::Instant)>,
    /// Browsing direction (+1 / -1): which neighbour gets prefetched.
    step_dir: isize,
    /// P1_TIMING: textures not painted yet -> (decode submitted, label).
    fresh: HashMap<ImageId, (std::time::Instant, String)>,
    /// P1_TIMING: tier the view needed last frame (logs the moment full res becomes needed).
    last_need: Option<Tier>,
    /// Screen points per full-res pixel; None = fit.
    zoom: Option<f32>,
    offset: Vec2,
    turns: u8,
    last_fit: f32,
    /// Live (unapplied) adjustments for `adj_for`.
    adj: Adjustments,
    adj_for: Option<PathBuf>,
    adjust_ui: AdjustUi,
    show_adjust: bool,
    show_info: bool,
    filmstrip: bool,
    grid: bool,
    grid_cols: usize,
    grid_scroll: bool,
    slideshow: Option<f64>,
    /// Filmstrip scrolled by trackpad/wheel (px), reset when the image changes.
    film_scroll: f32,
    export: Option<ExportDlg>,
    confirm_trash: Option<PathBuf>,
    /// D on an image with shown suggestions: (image, how many) waiting for "reject them and mark done?".
    confirm_done: Option<(PathBuf, usize)>,
    /// After D: the project's `Status` when the image was marked done, and until when to wait for
    /// the Studio's rescan to change it (then the toast says the new sentence).
    after_done: Option<(crate::ai::Status, f64)>,
    toast: Option<(String, f64)>,
    crop: Option<Crop>,
    /// What the canvas painted this frame (image, adjustments), for the histogram.
    painted: Option<(ImageId, Adjustments)>,
    hist: Option<((ImageId, Adjustments), Hist)>,
    notes: crate::notes::Notes,
    ai: crate::ai::Studio,
    flow: Flow,
}

impl App {
    pub fn new(cc: &eframe::CreationContext, arg: Option<PathBuf>) -> Self {
        let recent: Vec<PathBuf> = cc.storage.and_then(|s| eframe::get_value(s, "recent")).unwrap_or_default();
        let filmstrip = cc.storage.and_then(|s| eframe::get_value(s, "filmstrip")).unwrap_or(false);
        let mut app = App {
            loader: Loader::new(cc.egui_ctx.clone()),
            dir: None,
            files: Vec::new(),
            idx: 0,
            recent,
            cache: HashMap::new(),
            tick: 0,
            pending: HashSet::new(),
            errors: HashMap::new(),
            thumbs: HashMap::new(),
            hires: HashMap::new(),
            arrived: None,
            step_dir: 1,
            fresh: HashMap::new(),
            last_need: None,
            zoom: None,
            offset: Vec2::ZERO,
            turns: 0,
            last_fit: 1.0,
            adj: Adjustments::default(),
            adj_for: None,
            adjust_ui: AdjustUi::default(),
            show_adjust: false,
            show_info: false,
            filmstrip,
            grid: false,
            grid_cols: 1,
            grid_scroll: false,
            slideshow: None,
            film_scroll: 0.0,
            export: None,
            confirm_trash: None,
            confirm_done: None,
            after_done: None,
            toast: None,
            crop: None,
            painted: None,
            hist: None,
            notes: crate::notes::Notes::new(&cc.egui_ctx),
            ai: crate::ai::Studio::new(&cc.egui_ctx),
            flow: {
                let (tx, rx) = std::sync::mpsc::channel();
                Flow { st: HashMap::new(), filter: Filter::All, key: None, min: ::notes::DEFAULT_MIN_SCORE, gen: 0, tx, rx, jump: false }
            },
        };
        if let Some(p) = arg {
            app.open(p);
        }
        app
    }

    fn current(&self) -> Option<&PathBuf> {
        self.files.get(self.idx)
    }

    // --- navigation & loading ------------------------------------------------

    fn open(&mut self, p: PathBuf) {
        let job = if p.is_dir() {
            Job::List { dir: p, select: None }
        } else {
            match p.parent() {
                Some(d) => Job::List { dir: d.to_path_buf(), select: Some(p) },
                None => return,
            }
        };
        self.loader.push(job, true);
    }

    fn go(&mut self, i: usize) {
        self.go_view(i, false);
    }

    /// `inspect`: keep the zoom, rotation and relative position (stepping frame by frame while zoomed in).
    fn go_view(&mut self, i: usize, inspect: bool) {
        if self.files.is_empty() {
            return;
        }
        let i = i.min(self.files.len() - 1);
        if self.dirty() {
            self.toast("Unapplied adjustments discarded");
        }
        let old = self.full_size();
        if i != self.idx {
            self.film_scroll = 0.0;
            self.arrived = None;
        }
        self.idx = i;
        self.crop = None;
        if inspect && self.zoom.is_some() {
            // same points-per-pixel scale; offset rescaled so the normalised centre stays put
            if let (Some(a), Some(b)) = (old, self.full_size()) {
                self.offset = self.offset * (b / a);
            }
        } else {
            self.zoom = None;
            self.offset = Vec2::ZERO;
            self.turns = 0;
        }
        self.adj_for = None;
        self.grid_scroll = true;
        self.evict_hires();
        self.request_window();
    }

    fn step(&mut self, d: isize) {
        if let Some(i) = step_in(&self.visible(), self.idx, d) {
            self.step_dir = d.signum();
            self.go_view(i, self.crop.is_none());
        }
    }

    // --- label mode: status, filter -------------------------------------------

    fn state(&self, i: usize) -> St {
        self.files.get(i).and_then(|p| self.flow.st.get(p)).copied().unwrap_or_default()
    }

    /// Annotate mode with a project: filter bar, done marks and status badges (done marks are per project).
    fn filtering(&self) -> bool {
        self.notes.label && self.notes.project().is_some()
    }

    /// Indices the filmstrip, grid and arrow keys go through (the Annotate filter, else all).
    fn visible(&self) -> Vec<usize> {
        let f = if self.filtering() { self.flow.filter } else { Filter::All };
        (0..self.files.len()).filter(|&i| f.keep(self.state(i))).collect()
    }

    fn set_label(&mut self, on: bool) {
        self.notes.label = on;
        if on {
            self.filmstrip = true; // the filter bar sits on it
        }
    }

    fn scan(&self, ctx: &egui::Context, files: Vec<PathBuf>) {
        let (tx, gen, project, min, ctx) = (self.flow.tx.clone(), self.flow.gen, self.notes.project().map(str::to_owned), self.notes.min_score(), ctx.clone());
        std::thread::spawn(move || {
            let v = files.into_iter().map(|p| {
                let s = label_state(&p, project.as_deref(), min);
                (p, s)
            }).collect();
            let _ = tx.send((gen, v));
            ctx.request_repaint();
        });
    }

    /// Take scan results; rescan when the folder / project changes (both modes: badges need the counts).
    fn flow_sync(&mut self, ctx: &egui::Context) {
        while let Ok((gen, v)) = self.flow.rx.try_recv() {
            if gen == self.flow.gen {
                self.flow.st.extend(v);
            }
        }
        let key = (self.dir.clone(), self.notes.project().map(str::to_owned), self.files.len());
        if self.flow.key.as_ref() != Some(&key) {
            self.flow.key = Some(key);
            self.flow.gen += 1;
            self.flow.st.clear();
            self.flow.min = self.notes.min_score();
            self.scan(ctx, self.files.clone());
        } else if self.flow.min != self.notes.min_score() {
            // ponytail: rescans the folder per slider step (two small reads per image); cache the scores if a big folder lags
            self.flow.gen += 1;
            self.flow.min = self.notes.min_score();
            self.scan(ctx, self.files.clone());
        }
        if self.flow.jump && self.scanned() {
            self.flow.jump = false;
            if let Some(i) = (0..self.files.len()).find(|&i| !self.state(i).done) {
                self.grid = false;
                self.go(i);
            }
        }
    }

    fn scanned(&self) -> bool {
        !self.files.is_empty() && self.files.iter().all(|f| self.flow.st.contains_key(f))
    }

    /// D: mark / unmark the current image done in the active project; marking moves on to the next
    /// image still to do (within the filter). Pending suggestions: those under the slider are
    /// rejected; shown ones are rejected only after a yes (`reject_shown`), else the question is asked.
    fn toggle_done(&mut self, ctx: &egui::Context, reject_shown: bool) {
        let Some(p) = self.current().cloned() else { return };
        let Some(project) = self.notes.project().map(str::to_owned) else {
            self.toast("Choose a project first (Annotate, N).");
            return;
        };
        let done = !::notes::is_done(&p, &project);
        if done {
            let mut list = ::notes::load(&p);
            let min = if reject_shown { f32::INFINITY } else { self.notes.min_score() };
            let n = ::notes::pending(&list, min).0;
            if n > 0 {
                self.confirm_done = Some((p, n));
                return;
            }
            if ::notes::reject_below(&mut list, min) {
                if let Err(e) = ::notes::save(&p, &list) {
                    self.toast(format!("Could not save the suggestions: {e}"));
                    return;
                }
                self.notes.invalidate(&p);
            }
        }
        let saved = ::notes::set_done(&p, &project, done).and_then(|_| match p.parent().filter(|_| done) {
            Some(d) => ::notes::add_folder(&project, d),
            None => Ok(()),
        });
        if let Err(e) = saved {
            self.toast(format!("Could not save the done mark: {e}"));
            return;
        }
        let s = label_state(&p, Some(&project), self.notes.min_score());
        self.flow.st.insert(p, s);
        if !done {
            self.after_done = None;
            self.toast("Marked not done");
            return;
        }
        let n = (0..self.files.len()).filter(|&i| self.state(i).done).count();
        self.toast(format!("Done · {n} / {} here", self.files.len()));
        // ponytail: the Studio rescans within ~1 s of the done mark; 4 s covers a slow scan of a big project
        self.after_done = Some((self.ai.status(ctx, None), ctx.input(|i| i.time) + 4.0));
        if let Some(i) = next_todo(&self.visible(), self.idx, |i| !self.state(i).done) {
            self.go(i);
        }
    }

    /// D's follow-up toast: once the project's sentence changes in a way worth saying (a new
    /// action: "Ready to train …", "Every image here is done. …"; or new numbers while labelling:
    /// "Mark 2 more images done to train."), say it; give up when the wait runs out.
    fn say_after_done(&mut self, ctx: &egui::Context) {
        let Some((old, until)) = self.after_done.take() else { return };
        let new = self.ai.status(ctx, None);
        if new.sentence == old.sentence {
            if ctx.input(|i| i.time) < until {
                self.after_done = Some((old, until));
                ctx.request_repaint_after(std::time::Duration::from_millis(250));
            }
            return;
        }
        if worth_saying(&old, &new) {
            self.toast(format!("Done · {}", new.sentence));
        }
    }

    /// The "reject them and mark done?" answer (still on that image).
    fn answer_done(&mut self, ctx: &egui::Context, yes: bool) {
        if let Some((p, _)) = self.confirm_done.take() {
            if yes && self.current() == Some(&p) {
                self.toggle_done(ctx, true);
            }
        }
    }

    /// (path, tier) worth keeping: current half + full, next (browsing direction) half, and next full while
    /// zoomed in (inspection) when RAM allows.
    fn hires_keep(&self) -> Vec<(PathBuf, Tier)> {
        let Some(cur) = self.current().cloned() else { return vec![] };
        let mut v = vec![(cur, Tier::Half)];
        let next = self.idx as isize + self.step_dir;
        let next = (next >= 0).then(|| self.files.get(next as usize)).flatten().cloned();
        if let Some(n) = &next {
            v.push((n.clone(), Tier::Half));
        }
        v.insert(1, (v[0].0.clone(), Tier::Full));
        if let Some(n) = next.filter(|_| full_cap() >= 2 && self.zoom.is_some()) {
            v.push((n, Tier::Full));
        }
        v
    }

    /// Release every RAW texture outside `hires_keep` (in-flight ones are released when they land).
    fn evict_hires(&mut self) {
        let keep = self.hires_keep();
        let full: HashSet<PathBuf> = self.hires.iter().filter(|(k, r)| k.1 == Tier::Full && matches!(r, Raw::Ready(..))).map(|(k, _)| k.0.clone()).collect();
        // a drawable full RAW covers every zoom (mipmaps): its half-res is dead weight
        let drop = |k: &(PathBuf, Tier)| !keep.contains(k) || k.1 == Tier::Half && full.contains(&k.0);
        self.hires.retain(|k, r| match r {
            Raw::Ready(id, _) if drop(k) => {
                canvas::release(*id);
                false
            }
            Raw::Committing { .. } => !drop(k), // dropping the Prepared frees its staging
            Raw::Failed(_) => keep.contains(k),
            _ => true,
        });
    }

    /// One upload slice per frame for the most wanted pending texture (current image first).
    fn commit_hires(&mut self, ctx: &egui::Context) {
        let Some(k) = self.hires_keep().into_iter().find(|k| matches!(self.hires.get(k), Some(Raw::Committing { .. }))) else { return };
        let Some(Raw::Committing { id, size, prep, t, frames, max_ms }) = self.hires.get_mut(&k) else { return };
        let t0 = std::time::Instant::now();
        let done = canvas::commit(*id, prep);
        *frames += 1;
        *max_ms = max_ms.max(t0.elapsed().as_secs_f64() * 1e3);
        if done {
            let (id, size, t) = (*id, *size, *t);
            if loader::timing() {
                if let Some(Raw::Committing { frames, max_ms, .. }) = self.hires.get(&k) {
                    eprintln!("TIMING {:?} {}: commit {frames} frames, max {max_ms:.1} ms/frame", k.1, name(&k.0));
                }
                self.fresh.insert(id, (t, format!("{:?} {}", k.1, name(&k.0))));
            }
            self.hires.insert(k, Raw::Ready(id, size));
            self.evict_hires();
        }
        ctx.request_repaint();
    }

    /// Start the decodes the current view wants, nearest-first per lane, gated by dwell time.
    /// `need`: the tier the current view would like to show (None = preview is enough).
    fn request_hires(&mut self, ctx: &egui::Context, need: Option<Tier>) {
        let Some(cur) = self.current().cloned() else { return };
        let Some((t0, _)) = self.arrived else { return };
        let dwell = ctx.input(|i| i.time) - t0;
        self.evict_hires(); // e.g. zoomed back to fit: the neighbour's full RAW goes
        let ready = |k: &(PathBuf, Tier)| matches!(self.hires.get(k), Some(Raw::Ready(..)));
        let full_ready = |p: &PathBuf| ready(&(p.clone(), Tier::Full));
        let keep = self.hires_keep();
        let mut want: Vec<(PathBuf, Tier)> = Vec::new();
        if dwell >= HALF_DWELL {
            want.push((cur.clone(), Tier::Half));
        }
        if dwell >= FULL_DWELL || dwell >= HALF_DWELL && need == Some(Tier::Full) {
            want.push((cur.clone(), Tier::Full));
        }
        // neighbour prefetch only once the current tier above it is in
        let next = keep.iter().find(|(p, _)| *p != cur).map(|(p, _)| p.clone());
        if let Some(n) = next {
            if dwell >= HALF_DWELL && (ready(&(cur.clone(), Tier::Half)) || full_ready(&cur)) {
                want.push((n.clone(), Tier::Half));
            }
            if dwell >= HALF_DWELL && self.zoom.is_some() && full_cap() >= 2 && ready(&(cur.clone(), Tier::Full)) {
                want.push((n, Tier::Full));
            }
        }
        want.retain(|k| !(k.1 == Tier::Half && full_ready(&k.0))); // full res already drawable
        for tier in [Tier::Half, Tier::Full] {
            // per lane: the first wanted item not done yet; if it's already submitted, leave the lane alone
            let Some(k) = want.iter().find(|k| k.1 == tier && !matches!(self.hires.get(*k), Some(Raw::Ready(..) | Raw::Failed(_)))).cloned() else { continue };
            if self.hires.contains_key(&k) {
                continue;
            }
            if let Some(dropped) = self.loader.push_raw(k.0.clone(), tier) {
                self.hires.remove(&(dropped, tier));
            }
            self.hires.insert(k, Raw::Loading(std::time::Instant::now()));
        }
        for d in [HALF_DWELL, FULL_DWELL] {
            if dwell < d {
                ctx.request_repaint_after(std::time::Duration::from_secs_f64(d - dwell));
                break;
            }
        }
    }

    /// Current + ±PREFETCH previews, nearest first; drop queued previews outside the window; evict LRU.
    fn request_window(&mut self) {
        let n = self.files.len();
        let mut want = vec![self.idx];
        for d in 1..=PREFETCH {
            if self.idx + d < n {
                want.push(self.idx + d);
            }
            if self.idx >= d {
                want.push(self.idx - d);
            }
        }
        let want: Vec<PathBuf> = want.into_iter().map(|i| self.files[i].clone()).collect();
        let keep: HashSet<&PathBuf> = want.iter().collect();
        for j in self.loader.retain(|j| !matches!(j, Job::Preview(p) if !keep.contains(p))) {
            if let Job::Preview(p) = j {
                self.pending.remove(&p);
            }
        }
        for p in want.iter().rev() {
            if !self.cache.contains_key(p) && !self.pending.contains(p) && !self.errors.contains_key(p) {
                self.pending.insert(p.clone());
                self.loader.push(Job::Preview(p.clone()), true);
            }
        }
        if self.cache.len() > CACHE {
            let mut old: Vec<(u64, PathBuf)> = self.cache.iter().filter(|(p, _)| !keep.contains(p)).map(|(p, c)| (c.used, p.clone())).collect();
            old.sort();
            for (_, p) in old.into_iter().take(self.cache.len() - CACHE) {
                if let Some(c) = self.cache.remove(&p) {
                    canvas::release(c.id);
                }
            }
        }
    }

    fn thumb(&mut self, p: &Path) -> Option<egui::TextureHandle> {
        if !self.thumbs.contains_key(p) {
            self.thumbs.insert(p.to_path_buf(), None);
            self.loader.push(Job::Thumb(p.to_path_buf()), false);
        }
        self.thumbs.get(p).cloned().flatten()
    }

    fn saved_adj(&self) -> Option<&Adjustments> {
        self.current().and_then(|p| self.cache.get(p)).map(|c| &c.adj)
    }

    fn dirty(&self) -> bool {
        self.adj_for.is_some() && self.saved_adj().is_some_and(|s| *s != self.adj)
    }

    fn toast(&mut self, s: impl Into<String>) {
        self.toast = Some((s.into(), f64::NAN)); // expiry set when first drawn
    }

    fn poll(&mut self, ctx: &egui::Context) {
        while let Ok(done) = self.loader.rx.try_recv() {
            match done {
                Done::Listed { dir, files, select } => {
                    if files.is_empty() {
                        self.toast(format!("No images in {}", dir.display()));
                        continue;
                    }
                    if self.dir.as_ref() != Some(&dir) {
                        self.thumbs.clear();
                    }
                    self.recent.retain(|d| d != &dir);
                    self.recent.insert(0, dir.clone());
                    self.recent.truncate(10);
                    self.dir = Some(dir);
                    self.files = files;
                    self.adj_for = None;
                    let i = select.and_then(|s| self.files.iter().position(|f| *f == s)).unwrap_or(0);
                    self.idx = usize::MAX; // force reset
                    self.go(i);
                }
                Done::Preview(p, r) => {
                    self.pending.remove(&p);
                    match r {
                        Ok(l) => {
                            self.tick += 1;
                            let (id, size) = loader::upload(&l.img);
                            if let Some(old) = self.cache.insert(p, Cached { id, size, meta: l.meta, adj: l.adj, used: self.tick }) {
                                canvas::release(old.id);
                            }
                        }
                        Err(e) => {
                            self.errors.insert(p, e);
                        }
                    }
                }
                Done::Thumb(p, t) => {
                    if self.thumbs.contains_key(&p) {
                        self.thumbs.insert(p, t);
                    }
                }
                Done::Raw(p, tier, r) => {
                    let k = (p, tier);
                    let full_ready = matches!(self.hires.get(&(k.0.clone(), Tier::Full)), Some(Raw::Ready(..)));
                    let wanted = self.hires_keep().contains(&k) && !(tier == Tier::Half && full_ready);
                    match (self.hires.get(&k), r) {
                        (Some(Raw::Loading(t)), Ok((prep, size))) if wanted => {
                            let t = *t;
                            self.hires.insert(k, Raw::Committing { id: loader::new_id(), size, prep: Box::new(prep), t, frames: 0, max_ms: 0.0 });
                        }
                        (Some(Raw::Loading(_)), Err(e)) if wanted => {
                            self.hires.insert(k, Raw::Failed(e));
                        }
                        _ => {
                            // stale (user moved on): never committed; dropping the Prepared frees its staging
                            if matches!(self.hires.get(&k), Some(Raw::Loading(_))) {
                                self.hires.remove(&k);
                            }
                        }
                    }
                }
                Done::Exported(r) => self.toast(r.unwrap_or_else(|e| format!("Export failed: {e}"))),
                Done::Saved(p, r) => match r {
                    Ok(a) => {
                        if let Some(c) = self.cache.get_mut(&p) {
                            c.adj = a;
                        }
                        self.toast("Adjustments saved");
                    }
                    Err(e) => self.toast(format!("Could not save adjustments: {e}")),
                },
                Done::Trashed(p, r) => match r {
                    Ok(()) => {
                        if let Some(c) = self.cache.remove(&p) {
                            canvas::release(c.id);
                        }
                        self.thumbs.remove(&p);
                        if let Some(i) = self.files.iter().position(|f| *f == p) {
                            self.files.remove(i);
                            self.adj_for = None;
                            let i = self.idx.min(self.files.len().saturating_sub(1));
                            self.idx = usize::MAX;
                            self.go(i);
                        }
                        self.toast(format!("Moved {} to {TRASH}", name(&p)));
                    }
                    Err(e) => self.toast(format!("Move to {TRASH} failed: {e}")),
                },
            }
        }
        // Sync the live adjustments when the current image's sidecar arrives.
        if let Some(p) = self.current().cloned() {
            if self.adj_for.as_ref() != Some(&p) {
                if let Some(c) = self.cache.get(&p) {
                    self.adj = c.adj.clone();
                    self.adj_for = Some(p);
                }
            }
        }
        #[cfg(target_os = "macos")]
        if let Some(p) = crate::macos::take_opened().pop() {
            self.open(p);
        }
        if let Some(p) = ctx.input(|i| i.raw.dropped_files.iter().find_map(|f| Some(f.path().to_path_buf()).filter(|p| !p.as_os_str().is_empty()))) {
            self.open(p);
        }
    }

    // --- zoom -----------------------------------------------------------------

    fn full_size(&self) -> Option<Vec2> {
        let p = self.current()?;
        if let Some(c) = self.cache.get(p) {
            return Some(if c.meta.width > 0 { vec2(c.meta.width as f32, c.meta.height as f32) } else { c.size });
        }
        self.thumbs.get(p).cloned().flatten().map(|t| t.resolution_vec2())
    }

    fn scale(&self) -> f32 {
        self.zoom.unwrap_or(self.last_fit)
    }

    fn zoom_to(&mut self, s: f32, at: Option<Pos2>, rect: Rect) {
        let old = self.scale();
        let s = s.clamp(self.last_fit.min(0.02), 16.0);
        let p = at.unwrap_or(rect.center());
        self.offset = (p - rect.center()) - (p - rect.center() - self.offset) * (s / old);
        self.zoom = Some(s);
    }

    fn one_to_one(&self, ctx: &egui::Context) -> f32 {
        1.0 / ctx.pixels_per_point()
    }

    fn toggle_fit(&mut self, ctx: &egui::Context, at: Option<Pos2>, rect: Rect) {
        if self.zoom.is_none() || (self.scale() - self.last_fit).abs() < 1e-4 {
            self.zoom_to(self.one_to_one(ctx), at, rect);
        } else {
            self.zoom = None;
            self.offset = Vec2::ZERO;
        }
    }

    // --- frame ----------------------------------------------------------------

    fn keys(&mut self, ctx: &egui::Context, img_rect: Rect) {
        if self.confirm_done.is_some() {
            // the modal owns the keyboard (the box editor below would take ↩ / Esc / ⌫)
            let (yes, no) = ctx.input_mut(|i| {
                let r = (i.key_pressed(Key::Enter), i.key_pressed(Key::Escape));
                i.events.retain(|e| !matches!(e, egui::Event::Key { .. } | egui::Event::Text(_)));
                r
            });
            if yes || no {
                self.answer_done(ctx, yes);
            }
            return;
        }
        if ctx.egui_wants_keyboard_input() || self.export.is_some() || self.confirm_trash.is_some() || self.ai.open {
            return;
        }
        if self.crop.is_some() {
            if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter)) {
                self.crop_done();
            } else if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
                self.crop = None;
            }
            return;
        }
        let space_tap = self.notes.keys(ctx); // Label mode takes Space first: held = pan, tap = fit / 100 %
        let cmd = Modifiers::COMMAND;
        let shift_cmd = Modifiers::COMMAND | Modifiers::SHIFT;
        let (mut next, mut prev, mut up, mut down) = (0, 0, 0, 0);
        let k = |m: Modifiers, key: Key| ctx.input_mut(|i| i.consume_key(m, key));
        let open_folder = k(shift_cmd, Key::O);
        let open_file = k(cmd, Key::O);
        let export = k(cmd, Key::E);
        // Label mode: Backspace / Delete belong to the box editor, never to the file
        let trash = (k(cmd, Key::Backspace) || k(cmd, Key::Delete)) && !self.notes.label;
        let zin = k(cmd, Key::Plus) || k(cmd, Key::Equals);
        let zout = k(cmd, Key::Minus);
        let fit = k(cmd, Key::Num0);
        let space = k(Modifiers::NONE, Key::Space) || space_tap;
        let full = k(Modifiers::NONE, Key::F);
        let info = k(Modifiers::NONE, Key::I);
        let adjust = k(Modifiers::NONE, Key::E);
        let grid = k(Modifiers::NONE, Key::G);
        let rot = k(Modifiers::NONE, Key::R);
        // Label mode: Esc is the editor's (cancel a box, leave Label mode) unless the grid / slideshow is up
        let esc = (!self.notes.label || self.grid || self.slideshow.is_some()) && k(Modifiers::NONE, Key::Escape);
        let enter = self.grid && k(Modifiers::NONE, Key::Enter); // outside the grid, Enter accepts a note suggestion
        let home = k(Modifiers::NONE, Key::Home);
        let end = k(Modifiers::NONE, Key::End);
        if k(Modifiers::NONE, Key::A) {
            self.ai.toggle(ctx);
        }
        if k(Modifiers::NONE, Key::N) {
            self.set_label(!self.notes.label);
        }
        // D outside Annotate (with a project) turns it on
        if (self.notes.label || self.notes.project().is_some()) && k(Modifiers::NONE, Key::D) {
            self.set_label(true);
            self.toggle_done(ctx, false);
        }
        // S after this image's last shown suggestion: next image with suggestions (else notes.rs's in-image S)
        let s = self.notes.label && !self.grid && ctx.input(|i| i.modifiers.is_none() && i.key_pressed(Key::S));
        if s && self.current().is_some_and(|p| ::notes::pending(&::notes::load(p), self.notes.min_score()).0 == 0) {
            k(Modifiers::NONE, Key::S);
            match next_todo(&self.visible(), self.idx, |i| self.state(i).suggested > 0) {
                Some(i) => self.go(i),
                None => self.toast("No more suggestions here."),
            }
        }
        ctx.input_mut(|i| {
            next = i.count_and_consume_key(Modifiers::NONE, Key::ArrowRight) as isize;
            prev = i.count_and_consume_key(Modifiers::NONE, Key::ArrowLeft) as isize;
            down = i.count_and_consume_key(Modifiers::NONE, Key::ArrowDown) as isize;
            up = i.count_and_consume_key(Modifiers::NONE, Key::ArrowUp) as isize;
        });
        if open_file {
            if let Some(p) = rfd::FileDialog::new().add_filter("Images", &["iiq", "IIQ", "jpg", "jpeg", "tif", "tiff", "png"]).pick_file() {
                self.open(p);
            }
        }
        if open_folder {
            if let Some(p) = rfd::FileDialog::new().pick_folder() {
                self.open(p);
            }
        }
        let grid_step = if self.grid { (down - up) * self.grid_cols as isize } else { 0 };
        if next - prev + grid_step != 0 {
            self.slideshow = None;
            self.step(next - prev + grid_step);
        }
        let vis = if home || end { self.visible() } else { Vec::new() };
        if let Some(&i) = vis.first().filter(|_| home) {
            self.go(i);
        }
        if let Some(&i) = vis.last().filter(|_| end) {
            self.go(i);
        }
        if export && self.current().is_some() {
            self.export = Some(ExportDlg { fmt: 0, quality: 90, max_edge: 0 });
        }
        if trash {
            self.confirm_trash = self.current().cloned();
        }
        if zin {
            self.zoom_to(self.scale() * 1.25, None, img_rect);
        }
        if zout {
            self.zoom_to(self.scale() / 1.25, None, img_rect);
        }
        if fit {
            self.zoom = None;
            self.offset = Vec2::ZERO;
        }
        if space && !self.grid {
            self.toggle_fit(ctx, None, img_rect);
        }
        if full {
            let fs = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(!fs));
        }
        if info {
            self.show_info = !self.show_info;
        }
        if adjust {
            self.show_adjust = !self.show_adjust;
        }
        if grid || (enter && self.grid) {
            self.grid = !self.grid;
            self.grid_scroll = true;
        }
        if rot {
            self.turns = (self.turns + 1) % 4;
        }
        if esc {
            if self.slideshow.is_some() {
                self.slideshow = None;
            } else if self.grid {
                self.grid = false;
            } else if ctx.input(|i| i.viewport().fullscreen.unwrap_or(false)) {
                ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
            }
        }
    }

    /// Adjustments for the current image as painted (default until its sidecar is known, or when comparing).
    fn shown_adj(&self) -> Adjustments {
        let live = self.adj_for.is_some() && self.adj_for.as_ref() == self.current();
        let mut a = if live && !self.adjust_ui.compare { self.adj.clone() } else { Adjustments::default() };
        if self.crop.is_some() {
            a.crop = None;
        }
        a
    }

    /// Displayed size in full-res pixels: crop applied, quarter turns applied.
    fn shown_size(&self, full: Vec2, adj: &Adjustments) -> Vec2 {
        let (w, h) = pipeline::output_size(full.x as u32, full.y as u32, adj);
        if self.turns % 2 == 1 {
            vec2(h as f32, w as f32)
        } else {
            vec2(w as f32, h as f32)
        }
    }

    /// Where the whole image sits in crop mode (fit, leaving room for the bars).
    fn crop_area(rect: Rect) -> Rect {
        Rect::from_min_max(rect.min + vec2(40.0, 96.0), rect.max - vec2(40.0, STATUS_H + 84.0))
    }

    fn enter_crop(&mut self) {
        let Some(full) = self.full_size() else { return };
        if self.adj_for.is_none() || self.adj_for.as_ref() != self.current() {
            return;
        }
        let shown = self.shown_size(full, &Adjustments::default());
        self.adjust_ui.compare = false;
        self.crop = Some(Crop::new(self.adj.crop, shown.y > shown.x));
    }

    /// Commit the working rect to `adj.crop` and save it with the *saved* adjustments
    /// (unapplied slider edits stay unapplied).
    fn crop_done(&mut self) {
        let Some(c) = self.crop.take() else { return };
        let r = crop::committed(c.rect);
        self.adj.crop = r;
        self.zoom = None;
        self.offset = Vec2::ZERO;
        if let (Some(p), Some(saved)) = (self.current().cloned(), self.saved_adj().cloned()) {
            if saved.crop != r {
                self.loader.push(Job::SaveSidecar(p, Adjustments { crop: r, ..saved }), true);
            }
        }
    }

    fn viewer(&mut self, ui: &mut Ui, rect: Rect) {
        let resp = ui.interact(rect, Id::unique("canvas"), Sense::click_and_drag());
        let Some(path) = self.current().cloned() else {
            self.empty_state(ui, rect);
            return;
        };
        let Some(full) = self.full_size() else {
            if let Some(e) = self.errors.get(&path) {
                ui.painter().text(rect.center(), Align2::CENTER_CENTER, format!("{}  Can't open {}\n{e}", ph::WARNING, name(&path)), FontId::proportional(14.0), Color32::from_gray(170));
            }
            return;
        };
        let adj = self.shown_adj();
        let shown = self.shown_size(full, &adj);
        self.last_fit = (rect.width() / shown.x).min(rect.height() / shown.y);

        let (s, offset) = if self.crop.is_some() {
            let area = Self::crop_area(rect);
            ((area.width() / shown.x).min(area.height() / shown.y), area.center() - rect.center())
        } else {
            // input
            // wheel over a floating panel (adjustments, info…) must not zoom the image under it
            let pos = ui.input(|i| i.pointer.hover_pos());
            if resp.hovered() && pos.and_then(|p| ui.ctx().layer_id_at(p)) == Some(ui.layer_id()) {
                let (zd, scroll) = ui.input(|i| (i.zoom_delta(), i.smooth_scroll_delta));
                let f = zd * (scroll.y * 0.004).exp();
                if (f - 1.0).abs() > 1e-4 {
                    self.zoom_to(self.scale() * f, pos, rect);
                }
            }
            if resp.dragged() && !self.notes.owns_pointer() {
                if self.zoom.is_none() {
                    self.zoom = Some(self.last_fit);
                }
                self.offset += resp.drag_delta();
            }
            if resp.double_clicked() {
                self.toggle_fit(ui.ctx(), resp.interact_pointer_pos(), rect);
            }
            let half = ((shown * self.scale() - rect.size()) / 2.0).max(Vec2::ZERO);
            self.offset = self.offset.clamp(-half, half);
            if resp.dragged() || resp.hovered() && self.zoom.is_some() {
                ui.ctx().set_cursor_icon(if resp.dragged() { egui::CursorIcon::Grabbing } else { egui::CursorIcon::Grab });
            }
            (self.scale(), self.offset)
        };

        // draw
        let turns = self.turns;
        let view = |size: Vec2| View { scale: s * full.x / size.x, offset, quarter_turns: turns };
        let ppp = ui.ctx().pixels_per_point();
        let mut hint = None;
        self.painted = None;
        if self.arrived.is_none() {
            self.arrived = Some((ui.input(|i| i.time), std::time::Instant::now()));
            // first frame on a new image (S jump, filter switch, Review / picked, arrows)
            if self.notes.label && self.flow.filter == Filter::Suggest {
                self.notes.select_first_suggestion();
            }
        }
        if let Some(c) = self.cache.get_mut(&path) {
            self.tick += 1;
            c.used = self.tick;
            let (cid, csize) = (c.id, c.size);
            // screen pixels per pixel of a texture `w` wide
            let density = |w: f32| s * full.x / w * ppp;
            let half_w = (full.x / 2.0).floor();
            let need = if full.x <= csize.x + 1.0 || density(csize.x) <= 1.1 {
                None
            } else if density(half_w) <= 1.01 && loader::is_iiq(&path) {
                Some(Tier::Half)
            } else {
                Some(Tier::Full)
            };
            let get = |t| match self.hires.get(&(path.clone(), t)) {
                Some(Raw::Ready(id, size)) => Some((*id, *size)),
                _ => None,
            };
            // the tier needed if ready, else the best one in (higher beats lower), else the preview
            let (id, size) = match need {
                None => None,
                Some(Tier::Half) => get(Tier::Half).or(get(Tier::Full)),
                Some(Tier::Full) => get(Tier::Full).or(get(Tier::Half)),
            }
            .unwrap_or((cid, csize));
            canvas::paint(ui, rect, id, view(size), &adj);
            self.painted = Some((id, adj.clone()));
            if let Some((t, what)) = self.fresh.remove(&id) {
                let since = self.arrived.map_or(0.0, |a| a.1.elapsed().as_secs_f64() * 1e3);
                eprintln!("TIMING {what}: first paint {:.0} ms after submit, {since:.0} ms after arriving", t.elapsed().as_secs_f64() * 1e3);
            }
            if loader::timing() && need == Some(Tier::Full) && self.last_need != need {
                let ready = matches!(self.hires.get(&(path.clone(), Tier::Full)), Some(Raw::Ready(..)));
                let since = self.arrived.map_or(0.0, |a| a.1.elapsed().as_secs_f64() * 1e3);
                eprintln!("TIMING {}: full res needed {since:.0} ms after arriving, already loaded: {ready}", name(&path));
            }
            self.last_need = need;
            if need == Some(Tier::Full) {
                match self.hires.get(&(path.clone(), Tier::Full)) {
                    Some(Raw::Ready(..)) => {}
                    Some(Raw::Failed(e)) => hint = Some(format!("Preview resolution · full RAW unavailable ({e})")),
                    _ => hint = Some(format!("{}  Loading full resolution…", ph::SPINNER_GAP)),
                }
            }
            self.request_hires(&ui.ctx().clone(), need);
        } else if let Some(t) = self.thumb(&path) {
            canvas::paint_placeholder(ui, rect, t.id(), full, view(full));
        }
        if self.crop.is_some() {
            self.crop_overlay(ui, rect, &resp, full, view(full));
        }
        if self.crop.is_none() {
            // notes map source <-> output themselves: SOURCE size, the painted view and adjustments
            self.notes.canvas(ui, &resp, rect, full, view(full), &adj, &path);
        }
        if let Some(h) = hint {
            let pos = pos2(rect.center().x, rect.bottom() - STATUS_H - 86.0);
            pill_text(ui, pos, &h);
        }
    }

    fn crop_overlay(&mut self, ui: &mut Ui, rect: Rect, resp: &egui::Response, full: Vec2, view: View) {
        let turned = self.shown_size(full, &Adjustments::default());
        let Some(c) = &mut self.crop else { return };
        let px = (full.x as u32, full.y as u32);
        let to = |x: f32, y: f32| view.uv_to_screen(rect, px, pos2(x, y));
        let img = Rect::from_two_pos(to(0.0, 0.0), to(1.0, 1.0));
        let cur = Rect::from_two_pos(to(c.rect[0], c.rect[1]), to(c.rect[2], c.rect[3]));
        let ratio = c.ratio(turned);
        let mut new = None;
        if resp.drag_started() {
            c.drag = ui.input(|i| i.pointer.press_origin()).and_then(|p| crop::grab_at(cur, p)).map(|g| (g, cur));
        }
        if let (Some((g, start)), Some(o), Some(p)) = (c.drag, ui.input(|i| i.pointer.press_origin()), resp.interact_pointer_pos()) {
            new = Some(crop::drag_rect(start, g, p - o, ratio, img));
            ui.ctx().set_cursor_icon(crop::cursor(g));
        } else if let Some(g) = resp.hover_pos().and_then(|p| crop::grab_at(cur, p)) {
            ui.ctx().set_cursor_icon(crop::cursor(g));
        }
        if resp.drag_stopped() {
            c.drag = None;
        }
        if let Some(r) = new {
            c.rect = to_norm(rect, px, view, r);
        }
        let cur = Rect::from_two_pos(to(c.rect[0], c.rect[1]), to(c.rect[2], c.rect[3]));
        crop::draw(&ui.painter_at(rect), img, cur, c.drag.is_some());
    }

    /// Aspect presets + Reset / Cancel / Done, in place of the bottom bar.
    fn crop_bar(&mut self, ui: &mut Ui, img: Rect, full: Rect) {
        let ctx = ui.ctx().clone();
        let (Some(size), Some(_)) = (self.full_size(), self.crop.as_ref()) else { return };
        let turned = self.shown_size(size, &Adjustments::default());
        let area = Self::crop_area(img);
        let fit = (area.width() / turned.x).min(area.height() / turned.y);
        let bounds = Rect::from_center_size(area.center(), turned * fit);
        let (mut done, mut cancel, mut refit) = (false, false, false);
        let Some(c) = self.crop.as_mut() else { return };
        egui::Area::new(Id::unique("cropbar")).fixed_pos(pos2(full.center().x, img.bottom() - STATUS_H - 34.0)).pivot(Align2::CENTER_CENTER).order(egui::Order::Foreground).show(&ctx, |ui| {
            bar_frame().show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    for (i, (label, _)) in crop::ASPECTS.iter().enumerate() {
                        if ui.add(egui::Button::selectable(c.aspect == i, *label).corner_radius(6)).clicked() {
                            c.aspect = i;
                            refit = i != 0;
                        }
                    }
                    let swap = if c.portrait { ph::RECTANGLE } else { ph::DEVICE_MOBILE };
                    if tool(ui, swap, false, if c.portrait { "Landscape" } else { "Portrait" }).clicked() {
                        c.portrait = !c.portrait;
                        refit = c.aspect != 0;
                    }
                    ui.separator();
                    if ui.add(egui::Button::new("Reset").corner_radius(6)).clicked() {
                        c.rect = crop::FULL;
                        c.aspect = 0;
                    }
                    cancel = ui.add(egui::Button::new("Cancel").corner_radius(6)).clicked();
                    done = ui.add(egui::Button::new(egui::RichText::new("Done").color(Color32::WHITE)).fill(BLUE).corner_radius(6)).clicked();
                });
            });
        });
        if refit {
            // largest rect of the new ratio, centred, converted back to image-normalised coords
            let r = crop::inscribed(bounds, c.ratio(turned));
            let view = View { scale: fit, offset: area.center() - img.center(), quarter_turns: self.turns };
            c.rect = to_norm(img, (size.x as u32, size.y as u32), view, r);
        }
        if cancel {
            self.crop = None;
        } else if done {
            self.crop_done();
        }
    }

    fn empty_state(&mut self, ui: &mut Ui, rect: Rect) {
        let c = rect.center();
        ui.painter().text(c - vec2(0.0, 60.0), Align2::CENTER_CENTER, ph::IMAGES, FontId::proportional(48.0), Color32::from_gray(90));
        ui.painter().text(c - vec2(0.0, 14.0), Align2::CENTER_CENTER, "Open a Phase One IIQ file or folder", semibold(16.0), Color32::from_gray(210));
        ui.painter().text(c + vec2(0.0, 10.0), Align2::CENTER_CENTER, "or drop it on this window", FontId::proportional(12.5), Color32::from_gray(130));
        let b1 = Rect::from_center_size(c + vec2(-70.0, 50.0), vec2(124.0, 30.0));
        let b2 = b1.translate(vec2(140.0, 0.0));
        if text_button(ui, b1, "Open File…", true).clicked() {
            if let Some(p) = rfd::FileDialog::new().add_filter("Images", &["iiq", "IIQ", "jpg", "jpeg", "tif", "tiff", "png"]).pick_file() {
                self.open(p);
            }
        }
        if text_button(ui, b2, "Open Folder…", false).clicked() {
            if let Some(p) = rfd::FileDialog::new().pick_folder() {
                self.open(p);
            }
        }
        let recent: Vec<PathBuf> = self.recent.iter().take(5).cloned().collect();
        for (i, d) in recent.into_iter().enumerate() {
            let r = Rect::from_center_size(c + vec2(0.0, 100.0 + i as f32 * 22.0), vec2(320.0, 20.0));
            let resp = ui.interact(r, Id::unique(("recent", i)), Sense::click());
            let col = if resp.hovered() { Color32::WHITE } else { Color32::from_gray(140) };
            ui.painter().text(r.center(), Align2::CENTER_CENTER, format!("{}  {}", ph::FOLDER_SIMPLE, d.display()), FontId::proportional(12.0), col);
            if resp.clicked() {
                self.open(d);
            }
        }
    }

    fn title_bar(&mut self, ui: &mut Ui, full: Rect) {
        // Drag the window from the title strip; double-click zooms (native behaviour).
        let strip = Rect::from_min_size(full.min, vec2(full.width(), TITLE_H));
        let r = ui.interact(strip, Id::unique("titlebar"), Sense::click_and_drag());
        if r.drag_started() {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }
        if r.double_clicked() {
            let m = ui.input(|i| i.viewport().maximized.unwrap_or(false));
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Maximized(!m));
        }
        // soft gradient so the breadcrumb and traffic lights stay legible on bright images
        let mut mesh = egui::Mesh::default();
        let g = Rect::from_min_size(full.min, vec2(full.width(), 44.0));
        let (a, b) = (Color32::from_black_alpha(90), Color32::TRANSPARENT);
        for (p, c) in [(g.left_top(), a), (g.right_top(), a), (g.right_bottom(), b), (g.left_bottom(), b)] {
            mesh.colored_vertex(p, c);
        }
        mesh.add_triangle(0, 1, 2);
        mesh.add_triangle(0, 2, 3);
        ui.painter().add(mesh);

        egui::Area::new(Id::unique("breadcrumb")).anchor(Align2::CENTER_TOP, vec2(0.0, 4.0)).order(egui::Order::Foreground).show(ui.ctx(), |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let flat = |t: String| egui::Button::new(egui::RichText::new(t).size(13.0).color(Color32::from_gray(240))).frame(false);
                let g = ui.add(flat(ph::SQUARES_FOUR.into())).on_hover_text("Grid (G)");
                if g.clicked() {
                    self.grid = !self.grid;
                    self.grid_scroll = true;
                }
                ui.add_space(8.0);
                ui.label(egui::RichText::new(ph::FOLDER_SIMPLE).color(BLUE).size(14.0));
                let dname = self.dir.as_ref().map(|d| name(d)).unwrap_or_else(|| "P1Viewer".into());
                let d = ui.add(flat(format!("{dname} {}", ph::CARET_UP_DOWN)));
                egui::Popup::menu(&d).show(|ui| {
                    if ui.button(format!("{}  Open Folder…", ph::FOLDER_OPEN)).clicked() {
                        if let Some(p) = rfd::FileDialog::new().pick_folder() {
                            self.open(p);
                        }
                    }
                    if !self.recent.is_empty() {
                        ui.separator();
                    }
                    for r in self.recent.clone() {
                        if ui.button(r.display().to_string()).clicked() {
                            self.open(r);
                        }
                    }
                });
                if let Some(cur) = self.current().cloned() {
                    ui.label(egui::RichText::new(ph::CARET_RIGHT).size(11.0).color(Color32::from_gray(200)));
                    let f = ui.add(flat(format!("{} {}", name(&cur), ph::CARET_UP_DOWN)));
                    egui::Popup::menu(&f).show(|ui| {
                        egui::ScrollArea::vertical().max_height(420.0).show(ui, |ui| {
                            for i in 0..self.files.len() {
                                let sel = i == self.idx;
                                let r = ui.selectable_label(sel, name(&self.files[i]));
                                if sel && f.clicked() {
                                    r.scroll_to_me(Some(egui::Align::Center));
                                }
                                if r.clicked() {
                                    self.grid = false;
                                    self.go(i);
                                }
                            }
                        });
                    });
                }
            });
        });
    }

    fn toolbar(&mut self, ui: &mut Ui, full: Rect) {
        let ctx = ui.ctx().clone();
        egui::Area::new(Id::unique("toolbar")).fixed_pos(pos2(full.center().x, full.top() + 46.0)).pivot(Align2::CENTER_TOP).order(egui::Order::Foreground).show(&ctx, |ui| {
            bar_frame().show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    let pan = self.zoom.is_some();
                    if tool(ui, ph::HAND, pan, "Hand: drag to pan (Space: fit / 100%)").clicked() {
                        self.toggle_fit(&ctx, None, full);
                    }
                    let cropped = self.crop.is_some() || self.adj.crop.is_some() && self.adj_for.as_ref() == self.current();
                    if tool(ui, ph::CROP, cropped, "Crop (Enter: done, Esc: cancel)").clicked() {
                        if self.crop.is_some() {
                            self.crop_done();
                        } else {
                            self.enter_crop();
                        }
                    }
                    if tool(ui, ph::RESIZE, self.export.is_some(), &format!("Resize / Export ({CMD}E)")).clicked() && self.current().is_some() {
                        self.export = Some(ExportDlg { fmt: 0, quality: 90, max_edge: 0 });
                    }
                    if tool(ui, ph::ARROW_CLOCKWISE, self.turns != 0, "Rotate 90° (R)").clicked() {
                        self.turns = (self.turns + 1) % 4;
                    }
                    if tool(ui, ph::INFO, self.show_info, "Info (I)").clicked() {
                        self.show_info = !self.show_info;
                    }
                    if tool(ui, ph::SLIDERS_HORIZONTAL, self.show_adjust, "Adjustments (E)").clicked() {
                        self.show_adjust = !self.show_adjust;
                    }
                    if tool(ui, ph::BOUNDING_BOX, self.notes.label, "Annotate (N): drag a box to add a label, click to add a note").clicked() {
                        self.set_label(!self.notes.label);
                    }
                    if tool(ui, ph::SPARKLE, self.ai.open, "AI Studio (A): train a model, find defects").clicked() {
                        self.ai.toggle(&ctx);
                    }
                });
            });
        });
    }

    fn bottom_bar(&mut self, ui: &mut Ui, img: Rect, full: Rect) {
        let ctx = ui.ctx().clone();
        let w = 360.0;
        let pos = pos2(full.center().x - w / 2.0, img.bottom() - STATUS_H - 58.0);
        egui::Area::new(Id::unique("bottombar")).fixed_pos(pos).order(egui::Order::Foreground).show(&ctx, |ui| {
            bar_frame().show(ui, |ui| {
                ui.set_width(w - 12.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    if tool(ui, ph::MAGNIFYING_GLASS_MINUS, false, &format!("Zoom out ({CMD}−)")).clicked() {
                        self.zoom_to(self.scale() / 1.25, None, img);
                    }
                    if tool(ui, ph::MAGNIFYING_GLASS_PLUS, false, &format!("Zoom in ({CMD}+)")).clicked() {
                        self.zoom_to(self.scale() * 1.25, None, img);
                    }
                    ui.add_space(52.0);
                    if tool(ui, ph::ARROW_LEFT, false, "Previous (←)").clicked() {
                        self.step(-1);
                    }
                    if tool(ui, ph::ARROW_RIGHT, false, "Next (→)").clicked() {
                        self.step(1);
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let fs = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
                        if tool(ui, if fs { ph::ARROWS_IN_SIMPLE } else { ph::ARROWS_OUT_SIMPLE }, false, "Fullscreen (F)").clicked() {
                            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(!fs));
                        }
                        let one = self.zoom.is_some_and(|z| (z - self.one_to_one(&ctx)).abs() < 1e-4);
                        if tool(ui, ph::FRAME_CORNERS, one, "Fit / 100% (Space)").clicked() {
                            self.toggle_fit(&ctx, None, img);
                        }
                        if tool(ui, ph::MONITOR_PLAY, self.slideshow.is_some(), "Slideshow").clicked() {
                            self.slideshow = if self.slideshow.is_some() { None } else { Some(ctx.input(|i| i.time)) };
                        }
                        if tool(ui, ph::FILM_STRIP, self.filmstrip, "Filmstrip").clicked() {
                            self.filmstrip = !self.filmstrip;
                        }
                    });
                });
            });
        });
    }

    fn status_bar(&self, ui: &mut Ui, img: Rect) {
        let band = Rect::from_min_max(pos2(img.left(), img.bottom() - STATUS_H), img.max);
        ui.painter().rect_filled(band, 0.0, Color32::from_black_alpha(if self.filmstrip { 140 } else { 100 }));
        let Some(p) = self.current() else { return };
        let mut items = vec![(ph::MAGNIFYING_GLASS, format!("{:.0}%", self.scale() * ui.ctx().pixels_per_point() * 100.0)), (ph::IMAGES, format!("{}/{}", self.idx + 1, self.files.len()))];
        if let Some(c) = self.cache.get(p) {
            let (w, h) = if c.meta.width > 0 { (c.meta.width, c.meta.height) } else { (c.size.x as u32, c.size.y as u32) };
            let (w, h) = pipeline::output_size(w, h, &self.shown_adj());
            items.push((ph::FRAME_CORNERS, format!("{w}px × {h}px")));
            items.push((ph::HARD_DRIVE, fmt_bytes(c.meta.file_size)));
            if let Some(d) = c.meta.datetime.as_deref().and_then(fmt_date) {
                items.push((ph::CLOCK, format!("Taken: {d}")));
            }
        }
        let mut x = band.left() + 10.0;
        for (icon, t) in items {
            let r = ui.painter().text(pos2(x, band.center().y), Align2::LEFT_CENTER, icon, FontId::proportional(11.5), Color32::from_gray(210));
            let r = ui.painter().text(pos2(r.right() + 4.0, band.center().y), Align2::LEFT_CENTER, t, FontId::proportional(11.5), Color32::from_gray(230));
            x = r.right() + 14.0;
        }
    }

    fn filmstrip(&mut self, ui: &mut Ui, strip: Rect) {
        ui.painter().rect_filled(strip, 0.0, Color32::from_gray(14));
        let vis = self.visible();
        if vis.is_empty() {
            ui.painter().text(strip.center(), Align2::CENTER_CENTER, "No images match this filter", FontId::proportional(12.0), Color32::from_gray(130));
        }
        let cell = strip.height() - 4.0;
        // the current image is centred; filtered out, the gap where it would sit is
        let k = vis.partition_point(|&i| i < self.idx);
        let x0 = strip.center().x - (k as f32 + if vis.get(k) == Some(&self.idx) { 0.5 } else { 0.0 }) * cell;
        // trackpad swipe (x) or mouse wheel (y) scrolls; the ends stop at the centre
        if ui.rect_contains_pointer(strip) {
            let d = ui.input(|i| i.smooth_scroll_delta);
            self.film_scroll += if d.x.abs() > d.y.abs() { d.x } else { d.y };
        }
        self.film_scroll = self.film_scroll.clamp(strip.center().x - vis.len() as f32 * cell - x0, strip.center().x - x0);
        let x0 = x0 + self.film_scroll;
        let first = (((strip.left() - x0) / cell).floor().max(0.0)) as usize;
        let last = (((strip.right() - x0) / cell).ceil() as usize).min(vis.len());
        for (k, &i) in vis.iter().enumerate().take(last).skip(first) {
            let r = Rect::from_min_size(pos2(x0 + k as f32 * cell, strip.top() + 2.0), vec2(cell, cell)).shrink(1.0);
            let p = self.files[i].clone();
            if let Some(t) = self.thumb(&p) {
                ui.painter().with_clip_rect(r).image(t.id(), r, cover_uv(t.resolution_vec2()), Color32::WHITE);
                self.badge(ui, r, i);
            } else {
                ui.painter().rect_filled(r, 2.0, Color32::from_gray(30));
            }
            let resp = ui.interact(r, Id::unique(("film", i)), Sense::click());
            if i == self.idx {
                ui.painter().rect_stroke(r.shrink(1.0), 4.0, Stroke::new(2.5, GOLD), egui::StrokeKind::Inside);
            } else if resp.hovered() {
                ui.painter().rect_filled(r, 0.0, Color32::from_white_alpha(20));
            }
            if resp.clicked() {
                self.slideshow = None;
                self.go(i);
            }
        }
    }

    fn grid_view(&mut self, ui: &mut Ui, full: Rect) {
        let mut area = Rect::from_min_max(pos2(full.left(), full.top() + TITLE_H + 8.0), full.max);
        if self.filtering() {
            let band = Rect::from_min_size(area.min, vec2(area.width(), FILTER_H));
            self.filter_bar(ui, band);
            area.min.y = band.bottom() + 4.0;
        }
        let (cw, ch) = (196.0, 172.0);
        let cols = ((area.width() - 24.0) / cw).floor().max(1.0) as usize;
        self.grid_cols = cols;
        let vis = self.visible();
        let rows = vis.len().div_ceil(cols);
        let x_pad = (area.width() - cols as f32 * cw) / 2.0;
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(area));
        let scroll_to = std::mem::take(&mut self.grid_scroll).then_some(self.idx);
        let mut clicked = None;
        let mut opened = None;
        egui::ScrollArea::vertical().auto_shrink(false).show_rows(&mut child, ch, rows, |ui, range| {
            for row in range {
                let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), ch), Sense::hover());
                for col in 0..cols {
                    let Some(&i) = vis.get(row * cols + col) else { break };
                    let p = self.files[i].clone();
                    let cell = Rect::from_min_size(pos2(r.left() + x_pad + col as f32 * cw, r.top()), vec2(cw, ch)).shrink(6.0);
                    let resp = ui.interact(cell, Id::unique(("grid", i)), Sense::click());
                    let sel = i == self.idx;
                    if sel || resp.hovered() {
                        ui.painter().rect_filled(cell, 8.0, Color32::from_white_alpha(if sel { 22 } else { 10 }));
                    }
                    let img_box = Rect::from_min_max(cell.min + vec2(8.0, 8.0), pos2(cell.right() - 8.0, cell.bottom() - 26.0));
                    if let Some(t) = self.thumb(&p) {
                        let fit = contain(t.resolution_vec2(), img_box);
                        ui.painter().image(t.id(), fit, Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)), Color32::WHITE);
                        self.badge(ui, fit, i);
                        if sel {
                            ui.painter().rect_stroke(fit.expand(2.0), 3.0, Stroke::new(2.0, BLUE), egui::StrokeKind::Outside);
                        }
                    } else {
                        ui.painter().rect_filled(img_box.shrink(10.0), 4.0, Color32::from_gray(28));
                    }
                    ui.painter().text(pos2(cell.center().x, cell.bottom() - 13.0), Align2::CENTER_CENTER, name(&p), FontId::proportional(11.5), if sel { Color32::WHITE } else { Color32::from_gray(170) });
                    if scroll_to == Some(i) {
                        ui.scroll_to_rect(cell, None);
                    }
                    if resp.clicked() {
                        clicked = Some(i);
                    }
                    if resp.double_clicked() {
                        opened = Some(i);
                    }
                }
            }
        });
        if let Some(i) = clicked {
            self.go(i);
        }
        if let Some(i) = opened {
            self.go(i);
            self.grid = false;
        }
    }

    /// Thumbnail badge: Annotate with a project = status + label count, else the notes count by kind.
    fn badge(&mut self, ui: &Ui, r: Rect, i: usize) {
        let s = self.state(i);
        let mut job = egui::text::LayoutJob::default();
        let f = FontId::proportional(10.5);
        let mut add = |t: &str, col: Color32| {
            let gap = if job.text.is_empty() { 0.0 } else { 3.0 };
            job.append(t, gap, egui::TextFormat::simple(f.clone(), col));
        };
        if self.filtering() {
            if s.done && s.labels > 0 {
                add(ph::CHECK_CIRCLE, GREEN);
            } else if s.done {
                add(ph::PROHIBIT, Color32::from_gray(170));
            } else if s.suggested > 0 {
                add(ph::SPARKLE, CYAN);
            }
            if s.labels > 0 {
                add(&s.labels.to_string(), Color32::WHITE);
            }
        } else {
            for (n, icon) in [(s.boxes, ph::BOUNDING_BOX), (s.pins, ph::MAP_PIN)] {
                if n > 0 {
                    add(icon, Color32::WHITE);
                    add(&n.to_string(), Color32::WHITE);
                }
            }
            if s.suggested > 0 {
                add(ph::SPARKLE, CYAN);
            }
        }
        if job.text.is_empty() {
            return;
        }
        let g = ui.painter().layout_job(job);
        let b = Rect::from_min_size(pos2(r.right() - g.size().x - 14.0, r.top() + 4.0), g.size() + vec2(10.0, 4.0));
        ui.painter().rect_filled(b, b.height() / 2.0, GLASS);
        ui.painter().galley(b.min + vec2(5.0, 2.0), g, Color32::WHITE);
    }

    /// All · To do · Done · Suggestions (with counts) + the folder's done progress (its only copy), Label mode only.
    fn filter_bar(&mut self, ui: &mut Ui, band: Rect) {
        ui.painter().rect_filled(band, 0.0, Color32::from_gray(14));
        let mut counts = [0usize; 4];
        for i in 0..self.files.len() {
            let s = self.state(i);
            for (c, f) in counts.iter_mut().zip(Filter::ALL) {
                *c += f.keep(s) as usize;
            }
        }
        let scanned = self.scanned();
        let mut pick = None;
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(band.shrink2(vec2(10.0, 0.0))).layout(egui::Layout::left_to_right(egui::Align::Center)));
        let ui = &mut child;
        ui.spacing_mut().item_spacing.x = 4.0;
        for (f, n) in Filter::ALL.into_iter().zip(counts) {
            let t = if scanned { format!("{}  {n}", f.label()) } else { f.label() };
            if ui.add(egui::Button::selectable(self.flow.filter == f, egui::RichText::new(t).size(11.5)).corner_radius(6)).clicked() {
                pick = Some(f);
            }
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if !scanned {
                ui.label(egui::RichText::new(format!("{}  Counting…", ph::SPINNER_GAP)).size(11.5).color(Color32::from_gray(150)));
                return;
            }
            let (n, done) = (self.files.len(), counts[2]);
            let (r, _) = ui.allocate_exact_size(vec2(120.0, 6.0), Sense::hover());
            ui.painter().rect_filled(r, 3.0, Color32::from_white_alpha(36));
            ui.painter().rect_filled(Rect::from_min_size(r.min, vec2(r.width() * done as f32 / n.max(1) as f32, r.height())), 3.0, GREEN);
            ui.add_space(6.0);
            let c = if done == n { GREEN } else { Color32::WHITE };
            ui.label(egui::RichText::new(format!("{done} / {n} done")).font(semibold(12.5)).color(c));
        });
        // An empty filter would show nothing: stay, and say why instead.
        if let Some(f) = pick.filter(|&f| scanned && counts[f as usize] == 0 && f != Filter::All) {
            pick = None;
            self.toast(match f {
                Filter::Suggest if self.ai.model().is_none() => "No suggestions: no model yet. Train one in AI Studio (A).",
                Filter::Suggest => "No suggestions yet: press Find defects in Annotate (N).",
                Filter::ToDo => "Every image here is done.",
                _ => "No image is done yet: press D when an image is finished.",
            });
        }
        if let Some(f) = pick {
            self.flow.filter = f;
            let vis = self.visible();
            if !vis.contains(&self.idx) {
                if let Some(i) = step_in(&vis, self.idx, 1) {
                    self.go(i); // lands via the `arrived` hook in the canvas
                }
            } else if f == Filter::Suggest {
                self.notes.select_first_suggestion(); // switched to Suggestions, staying on this image
            }
        }
    }

    fn info_panel(&self, ui: &mut Ui, full: Rect) {
        let Some(p) = self.current() else { return };
        let meta = self.cache.get(p).map(|c| c.meta.clone()).unwrap_or_default();
        egui::Area::new(Id::unique("info")).fixed_pos(pos2(full.left() + 12.0, full.top() + TITLE_H + 14.0)).order(egui::Order::Foreground).show(ui.ctx(), |ui| {
            glass(12).inner_margin(14).show(ui, |ui| {
                ui.set_width(250.0);
                ui.label(egui::RichText::new("Info").font(semibold(13.0)));
                ui.add_space(4.0);
                if let Some((_, h)) = &self.hist {
                    adjust::histogram(ui, h);
                    ui.add_space(6.0);
                }
                let opt = |v: Option<String>| v.unwrap_or_else(|| "—".into());
                let rows = [
                    ("File", name(p)),
                    ("Folder", p.parent().map(|d| d.display().to_string()).unwrap_or_default()),
                    ("Camera", format!("{} {}", meta.make, meta.model).trim().to_string()),
                    ("Firmware", meta.firmware.clone()),
                    ("Serial", meta.serial.clone()),
                    ("Lens", meta.lens.clone()),
                    ("Dimensions", if meta.width > 0 { format!("{} × {} ({:.1} MP)", meta.width, meta.height, meta.width as f64 * meta.height as f64 / 1e6) } else { String::new() }),
                    ("ISO", opt(meta.iso.map(|v| v.to_string()))),
                    ("Shutter", opt(meta.exposure_time.map(fmt_shutter))),
                    ("Aperture", opt(meta.f_number.map(|f| format!("ƒ/{f:.1}")))),
                    ("Focal length", opt(meta.focal_length.map(|f| format!("{f:.0} mm")))),
                    ("Taken", opt(meta.datetime.as_deref().and_then(fmt_date))),
                    ("File size", fmt_bytes(meta.file_size)),
                    ("Compression", if loader::is_iiq(p) { format!("Phase One {}", meta.compression) } else { String::new() }),
                ];
                egui::Grid::new("info_grid").num_columns(2).spacing(vec2(12.0, 5.0)).show(ui, |ui| {
                    for (k, v) in rows {
                        if v.is_empty() {
                            continue;
                        }
                        ui.label(egui::RichText::new(k).size(11.5).color(Color32::from_gray(140)));
                        ui.add(egui::Label::new(egui::RichText::new(v).size(11.5)).wrap());
                        ui.end_row();
                    }
                });
            });
        });
    }

    fn adjust_panel(&mut self, ui: &mut Ui, full: Rect, bottom: f32) {
        let h = bottom - full.top() - 20.0;
        let mut act = None;
        egui::Area::new(Id::unique("adjust")).fixed_pos(pos2(full.right() - adjust::WIDTH - 10.0, full.top() + 10.0)).order(egui::Order::Foreground).show(ui.ctx(), |ui| {
            glass(14).show(ui, |ui| {
                ui.set_width(adjust::WIDTH);
                ui.set_max_height(h);
                act = adjust::show(ui, &mut self.adjust_ui, &mut self.adj, self.hist.as_ref().map(|h| &h.1));
            });
        });
        match act {
            Some(adjust::Action::Apply) => {
                if let Some(p) = self.current().cloned().filter(|p| self.adj_for.as_ref() == Some(p)) {
                    self.loader.push(Job::SaveSidecar(p, self.adj.clone()), true);
                }
            }
            Some(adjust::Action::Cancel) => {
                if let Some(s) = self.saved_adj().cloned() {
                    self.adj = s;
                }
                self.show_adjust = false;
            }
            Some(adjust::Action::Toast(t)) => self.toast(t),
            None => {}
        }
    }

    fn dialogs(&mut self, ctx: &egui::Context) {
        if let Some(p) = self.confirm_trash.clone() {
            let mut close = false;
            egui::Modal::new(Id::unique("trash")).frame(glass(14).inner_margin(20)).show(ctx, |ui| {
                ui.set_width(320.0);
                ui.label(egui::RichText::new(format!("Move “{}” to the {TRASH}?", name(&p))).font(semibold(14.0)));
                ui.label(egui::RichText::new(if cfg!(windows) { "You can restore it from the Recycle Bin." } else { "You can restore it from the Trash in Finder." }).size(12.0).color(Color32::from_gray(160)));
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.add(egui::Button::new(egui::RichText::new(format!("Move to {TRASH}")).color(Color32::WHITE)).fill(BLUE).corner_radius(6)).clicked() || ui.input(|i| i.key_pressed(Key::Enter)) {
                            self.loader.push(Job::Trash(p.clone()), true);
                            close = true;
                        }
                        if ui.add(egui::Button::new("Cancel").corner_radius(6)).clicked() || ui.input(|i| i.key_pressed(Key::Escape)) {
                            close = true;
                        }
                    });
                });
            });
            if close {
                self.confirm_trash = None;
            }
        }
        if let Some((_, n)) = self.confirm_done {
            let (mut yes, mut no) = (false, false);
            egui::Modal::new(Id::unique("done")).frame(glass(14).inner_margin(20)).show(ctx, |ui| {
                ui.set_width(320.0);
                let s = if n == 1 { "" } else { "s" };
                ui.label(egui::RichText::new(format!("{n} suggestion{s} not reviewed")).font(semibold(14.0)));
                ui.label(egui::RichText::new(format!("Reject {} and mark this image done?", if n == 1 { "it" } else { "them" })).size(12.0).color(Color32::from_gray(160)));
                ui.add_space(10.0);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    yes = ui.add(egui::Button::new(egui::RichText::new("Reject and mark done").color(Color32::WHITE)).fill(BLUE).corner_radius(6)).clicked();
                    no = ui.add(egui::Button::new("Cancel").corner_radius(6)).clicked();
                });
            });
            if yes || no {
                self.answer_done(ctx, yes);
            }
        }
        if let Some(mut d) = self.export.take() {
            let mut keep = true;
            let src = self.current().cloned();
            egui::Modal::new(Id::unique("export")).frame(glass(14).inner_margin(20)).show(ctx, |ui| {
                ui.set_width(320.0);
                ui.label(egui::RichText::new("Export").font(semibold(14.0)));
                ui.add_space(6.0);
                egui::Grid::new("export_grid").num_columns(2).spacing(vec2(12.0, 8.0)).show(ui, |ui| {
                    ui.label("Format");
                    ui.horizontal(|ui| {
                        for (i, t) in ["JPEG", "TIFF 16-bit", "PNG"].into_iter().enumerate() {
                            ui.selectable_value(&mut d.fmt, i, t);
                        }
                    });
                    ui.end_row();
                    if d.fmt == 0 {
                        ui.label("Quality");
                        ui.add(egui::Slider::new(&mut d.quality, 50..=100));
                        ui.end_row();
                    }
                    ui.label("Max edge");
                    egui::ComboBox::from_id_salt("maxedge").selected_text(if d.max_edge == 0 { "Original size".to_string() } else { format!("{} px", d.max_edge) }).show_ui(ui, |ui| {
                        for v in [0, 8192, 6000, 4096, 3000, 2048, 1024] {
                            ui.selectable_value(&mut d.max_edge, v, if v == 0 { "Original size".to_string() } else { format!("{v} px") });
                        }
                    });
                    ui.end_row();
                });
                ui.add_space(10.0);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add(egui::Button::new(egui::RichText::new("Export…").color(Color32::WHITE)).fill(BLUE).corner_radius(6)).clicked() {
                        let ext = ["jpg", "tif", "png"][d.fmt];
                        if let Some(src) = &src {
                            let stem = src.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                            if let Some(out) = rfd::FileDialog::new().set_file_name(format!("{stem}.{ext}")).save_file() {
                                let fmt = match d.fmt {
                                    0 => ExportFormat::Jpeg { quality: d.quality },
                                    1 => ExportFormat::Tiff16,
                                    _ => ExportFormat::Png,
                                };
                                let max_edge = (d.max_edge > 0).then_some(d.max_edge);
                                self.loader.push(Job::Export { src: src.clone(), out, fmt, max_edge, adj: self.adj.clone() }, true);
                                self.toast = Some(("Exporting…".into(), f64::NAN));
                                keep = false;
                            }
                        }
                    }
                    if ui.add(egui::Button::new("Cancel").corner_radius(6)).clicked() || ui.input(|i| i.key_pressed(Key::Escape)) {
                        keep = false;
                    }
                });
            });
            if keep {
                self.export = Some(d);
            }
        }
    }

    fn draw_toast(&mut self, ui: &mut Ui, img: Rect) {
        let now = ui.input(|i| i.time);
        if let Some((msg, until)) = &mut self.toast {
            if until.is_nan() {
                *until = now + 3.5;
            }
            if now >= *until {
                self.toast = None;
                return;
            }
            let pos = pos2(img.center().x, img.bottom() - STATUS_H - 110.0);
            let msg = msg.clone();
            ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(*until - now));
            egui::Area::new(Id::unique("toast")).fixed_pos(pos).pivot(Align2::CENTER_CENTER).order(egui::Order::Tooltip).interactable(false).show(ui.ctx(), |ui| {
                glass(16).inner_margin(egui::Margin::symmetric(14, 7)).show(ui, |ui| ui.add(egui::Label::new(egui::RichText::new(msg).size(12.0)).extend()));
            });
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let frame_t0 = std::time::Instant::now();
        self.poll(&ctx);
        self.commit_hires(&ctx);
        self.flow_sync(&ctx);
        // re-read the current image's status after any click / key (the notes editor saves on them)
        let edited = ctx.input(|i| i.pointer.any_released() || i.events.iter().any(|e| matches!(e, egui::Event::Key { pressed: true, .. })));
        let full = ui.max_rect();
        ui.painter().rect_filled(full, 0.0, Color32::BLACK);
        let shown = !self.grid && !self.files.is_empty();
        let film = self.filmstrip && shown;
        let filter = self.filtering() && shown;
        let below = if film { FILM_H } else { 0.0 } + if filter { FILTER_H } else { 0.0 };
        let img = Rect::from_min_max(full.min, pos2(full.right(), full.bottom() - below));
        self.keys(&ctx, img);

        if let Some(t0) = self.slideshow {
            let now = ctx.input(|i| i.time);
            if now - t0 >= SLIDE_SECS {
                let i = if self.idx + 1 >= self.files.len() { 0 } else { self.idx + 1 };
                self.go(i);
                self.slideshow = Some(now);
            }
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(SLIDE_SECS - (now - self.slideshow.unwrap_or(now)).min(SLIDE_SECS)));
        }

        // Histogram of last frame's paint (the pipeline records the adjustments when the
        // paint callback runs), recomputed only when image or adjustments change.
        let want_hist = (self.show_adjust || self.show_info) && !self.grid;
        if want_hist && self.painted.is_some() && self.hist.as_ref().map(|h| &h.0) != self.painted.as_ref() {
            let key = self.painted.clone().unwrap();
            self.hist = canvas::histogram(key.0).map(|h| (key, h));
        }
        if self.grid {
            self.grid_view(ui, full);
        } else {
            self.viewer(ui, img);
            if want_hist && self.painted.is_some() && self.hist.as_ref().map(|h| &h.0) != self.painted.as_ref() {
                ctx.request_repaint(); // one more frame to pick up this paint's histogram
            }
            if !self.files.is_empty() {
                if filter {
                    self.filter_bar(ui, Rect::from_min_size(pos2(full.left(), img.bottom()), vec2(full.width(), FILTER_H)));
                }
                if film {
                    self.filmstrip(ui, Rect::from_min_max(pos2(full.left(), full.bottom() - FILM_H), full.max));
                }
                self.status_bar(ui, img);
                if self.crop.is_some() {
                    self.crop_bar(ui, img, full);
                } else if !self.ai.open {
                    self.bottom_bar(ui, img, full);
                }
                if !self.ai.open {
                    self.toolbar(ui, full);
                }
                if self.show_info {
                    self.info_panel(ui, full);
                }
                if let Some((z, o)) = self.notes.panel(ui, full, if self.show_adjust { adjust::WIDTH + 10.0 } else { 0.0 }, &self.files, &mut self.ai) {
                    (self.zoom, self.offset) = (Some(z), o);
                }
            }
            if self.show_adjust {
                self.adjust_panel(ui, full, img.bottom());
            }
        }
        self.title_bar(ui, full);
        self.dialogs(&ctx);
        let picked = self.ai.ui(&ctx, self.dir.as_ref(), self.files.get(self.idx));
        if let Some(t) = self.ai.toast.take() {
            self.toast(t);
        }
        let touched = std::mem::take(&mut self.ai.touched);
        for p in &touched {
            self.notes.invalidate(p);
        }
        if !touched.is_empty() {
            self.scan(&ctx, touched);
        }
        self.say_after_done(&ctx);
        if let Some(p) = self.ai.opened.take() {
            self.notes.open_project(&p);
        }
        if std::mem::take(&mut self.ai.found) {
            self.flow.filter = Filter::Suggest; // Find in this folder: review what it found
            self.notes.select_first_suggestion(); // Find finished, staying on this image
        }
        if std::mem::take(&mut self.ai.start_labeling) {
            self.set_label(true);
            self.flow.jump = true;
            if self.files.is_empty() {
                // nothing open: the project's first folder
                if let Some(d) = self.notes.project().and_then(|p| ::notes::load_project(p).ok()).and_then(|s| s.folders.first().cloned()) {
                    self.open(d);
                }
            }
        }
        if edited {
            if let Some(p) = self.current().cloned() {
                let s = label_state(&p, self.notes.project(), self.notes.min_score());
                self.flow.st.insert(p, s);
            }
        }
        if let Some(p) = picked {
            // Review: straight into Annotate, on the images that have suggestions
            self.set_label(true);
            self.flow.filter = Filter::Suggest;
            self.grid = false;
            match self.files.iter().position(|f| *f == p) {
                Some(i) => self.go(i),
                None => self.open(p),
            }
        }
        if let Some(t) = self.notes.take_toast() {
            self.toast(t);
        }
        self.draw_toast(ui, img);
        let ms = frame_t0.elapsed().as_secs_f64() * 1e3;
        if loader::timing() && ms > 8.0 {
            eprintln!("TIMING slow frame: {ms:.1} ms in ui()");
        }
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, "recent", &self.recent);
        eframe::set_value(storage, "filmstrip", &self.filmstrip);
    }
}

// --- small widgets & helpers ---------------------------------------------------

fn bar_frame() -> egui::Frame {
    egui::Frame::new().fill(BAR).stroke(Stroke::new(1.0, Color32::from_white_alpha(18))).corner_radius(12).inner_margin(egui::Margin::symmetric(6, 5))
}

pub fn tool(ui: &mut Ui, icon: &str, active: bool, tip: &str) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(vec2(32.0, 30.0), Sense::click());
    let resp = resp.on_hover_text(tip);
    if active || resp.hovered() {
        ui.painter().rect_filled(r, 7.0, Color32::from_white_alpha(if active { 34 } else { 18 }));
    }
    ui.painter().text(r.center(), Align2::CENTER_CENTER, icon, FontId::proportional(18.0), Color32::from_gray(if active { 255 } else { 225 }));
    resp
}

fn text_button(ui: &mut Ui, r: Rect, t: &str, primary: bool) -> egui::Response {
    let resp = ui.interact(r, Id::unique(("tb", t)), Sense::click());
    let fill = if primary { BLUE } else { Color32::from_white_alpha(30) };
    ui.painter().rect_filled(r, 7.0, if resp.hovered() { fill.gamma_multiply(1.2) } else { fill });
    ui.painter().text(r.center(), Align2::CENTER_CENTER, t, semibold(12.5), Color32::WHITE);
    resp
}

fn pill_text(ui: &mut Ui, center: Pos2, t: &str) {
    let g = ui.painter().layout_no_wrap(t.to_string(), FontId::proportional(11.5), Color32::from_gray(220));
    let r = Rect::from_center_size(center, g.size() + vec2(22.0, 10.0));
    ui.painter().rect_filled(r, r.height() / 2.0, GLASS);
    ui.painter().galley(r.center() - g.size() / 2.0, g, Color32::WHITE);
}

/// Screen rect -> image-normalised [x0, y0, x1, y1] (crop coords while `crop` is None).
fn to_norm(rect: Rect, size: (u32, u32), view: View, r: Rect) -> [f32; 4] {
    let (a, b) = (view.screen_to_uv(rect, size, r.min), view.screen_to_uv(rect, size, r.max));
    let n = |v: f32| v.clamp(0.0, 1.0);
    [n(a.x.min(b.x)), n(a.y.min(b.y)), n(a.x.max(b.x)), n(a.y.max(b.y))]
}

fn name(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// UV sub-rect that crops `size` to a square (aspect "cover").
fn cover_uv(size: Vec2) -> Rect {
    let a = size.x / size.y;
    if a > 1.0 {
        let w = 1.0 / a;
        Rect::from_min_max(pos2((1.0 - w) / 2.0, 0.0), pos2((1.0 + w) / 2.0, 1.0))
    } else {
        let h = a;
        Rect::from_min_max(pos2(0.0, (1.0 - h) / 2.0), pos2(1.0, (1.0 + h) / 2.0))
    }
}

fn contain(size: Vec2, b: Rect) -> Rect {
    let s = (b.width() / size.x).min(b.height() / size.y);
    Rect::from_center_size(b.center(), size * s)
}

fn fmt_bytes(b: u64) -> String {
    match b {
        0 => String::new(),
        b if b >= 1_000_000_000 => format!("{:.2} GB", b as f64 / 1e9),
        b if b >= 1_000_000 => format!("{:.1} MB", b as f64 / 1e6),
        b => format!("{:.0} KB", b as f64 / 1e3),
    }
}

fn fmt_shutter(t: f64) -> String {
    if t > 0.0 && t < 0.5 {
        format!("1/{:.0} s", 1.0 / t)
    } else {
        format!("{t:.1} s")
    }
}

/// EXIF "YYYY:MM:DD HH:MM:SS" -> "Nov 27, 2026 at 11:06:41".
fn fmt_date(s: &str) -> Option<String> {
    let (d, t) = s.trim().split_once(' ')?;
    let mut it = d.split(':');
    let (y, m, day) = (it.next()?, it.next()?.parse::<usize>().ok()?, it.next()?.parse::<u32>().ok()?);
    let mon = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"].get(m.checked_sub(1)?)?;
    Some(format!("{mon} {day}, {y} at {t}"))
}

#[cfg(test)]
mod tests {
    #[test]
    fn filter_navigation() {
        use super::{next_todo, step_in};
        let vis = [1, 3, 5, 7];
        assert_eq!(step_in(&vis, 3, 1), Some(5));
        assert_eq!(step_in(&vis, 3, -1), Some(1));
        assert_eq!(step_in(&vis, 4, 1), Some(5)); // current filtered out
        assert_eq!(step_in(&vis, 4, -1), Some(3));
        assert_eq!(step_in(&vis, 7, 5), Some(7)); // clamped
        assert_eq!(step_in(&vis, 0, -1), Some(1));
        assert_eq!(step_in(&[], 0, 1), None);
        let todo = |i: usize| i != 5;
        assert_eq!(next_todo(&vis, 3, todo), Some(7)); // skips done 5
        assert_eq!(next_todo(&vis, 7, todo), Some(1)); // wraps
        assert_eq!(next_todo(&vis, 4, todo), Some(7)); // from a filtered-out image
        assert_eq!(next_todo(&vis, 3, |i| i == 3), None); // only the current one left
    }

    #[test]
    fn done_leftovers() {
        use ::notes::{Kind, Note, Status};
        let sug = |id, score| Note { status: Status::Suggested { model: "m".into(), score }, ..Note::new(id, Kind::Rect, [0.0; 4], [0; 4]) };
        let mut list = vec![sug(1, 0.3), sug(2, 0.6), sug(3, 0.9), Note::new(4, Kind::Pin, [0.0; 4], [0; 4])];
        assert_eq!(::notes::pending(&list, 0.5).0, 2); // shown: ask once
        assert!(::notes::reject_below(&mut list, 0.5)); // hidden: rejected silently
        assert_eq!(list[0].status, Status::Rejected);
        assert!(matches!(list[1].status, Status::Suggested { .. }));
        assert!(!::notes::reject_below(&mut list, 0.5));
        assert!(::notes::reject_below(&mut list, f32::INFINITY)); // "yes": the rest too
        assert_eq!(::notes::pending(&list, 0.0).0, 0);
        assert_eq!(list[3].status, Status::Manual);
    }

    #[test]
    fn next_with_suggestions() {
        // S after the last suggestion: next image (in the filter) that has some, wrapping, never the current one
        let has = |i: usize| [false, true, false, true, false, false][i];
        let vis = [0, 1, 2, 3, 5];
        assert_eq!(super::next_todo(&vis, 1, has), Some(3));
        assert_eq!(super::next_todo(&vis, 3, has), Some(1));
        assert_eq!(super::next_todo(&vis, 4, has), Some(1)); // from an image outside the filter
        assert_eq!(super::next_todo(&[0, 1], 1, has), None);
    }

    #[test]
    fn done_toast_news() {
        use crate::ai::{Action, Status};
        let st = |s: &str, action| Status { sentence: s.into(), action, ..Default::default() };
        let find = st("Model ready: find defects in the 3 images not done here (≈ 1 min).", Action::Find);
        assert!(super::worth_saying(&st("Mark 5 more images done to train.", Action::None), &st("Ready to train Rust.", Action::Train)));
        assert!(super::worth_saying(&st("Mark 5 more images done to train.", Action::None), &st("Mark 4 more images done to train.", Action::None)));
        assert!(super::worth_saying(&find, &st("Every image here is done. Open the next flight.", Action::None)));
        assert!(!super::worth_saying(&find, &st("Model ready: find defects in the 2 images not done here (≈ 1 min).", Action::Find)));
        assert!(!super::worth_saying(&find, &Status { progress: Some(0.1), ..st("Training… round 1 of 50.", Action::Stop) }));
    }

    #[test]
    fn formats() {
        assert_eq!(super::fmt_date("2026:11:27 11:06:41").as_deref(), Some("Nov 27, 2026 at 11:06:41"));
        assert_eq!(super::fmt_date("garbage"), None);
        assert_eq!(super::fmt_bytes(92_400_000), "92.4 MB");
        assert_eq!(super::fmt_shutter(1.0 / 250.0), "1/250 s");
    }
}
