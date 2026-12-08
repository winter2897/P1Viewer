//! Image notes (annotations): data model, per-image JSON storage and folder
//! export to CSV / JSON. Owner: notes session. UI lives in `app/src/notes.rs`.
//!
//! Positions are in SOURCE image coordinates normalised to 0..=1 (before any
//! adjustment or geometry), so a note stays on the same pixels whatever the
//! crop / straighten / perspective.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

/// Preset colours (macOS system palette), name used in exports.
pub const PALETTE: [(&str, [u8; 4]); 8] = [
    ("red", [255, 69, 58, 255]),
    ("orange", [255, 159, 10, 255]),
    ("yellow", [255, 214, 10, 255]),
    ("green", [48, 209, 88, 255]),
    ("cyan", [100, 210, 255, 255]),
    ("blue", [10, 132, 255, 255]),
    ("purple", [191, 90, 242, 255]),
    ("white", [255, 255, 255, 255]),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Pin,
    Rect,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Note {
    /// Unique within its image.
    pub id: u64,
    pub kind: Kind,
    /// `[x0, y0, x1, y1]`, source image, normalised 0..=1. A pin has x1 == x0, y1 == y0.
    pub pos: [f32; 4],
    /// RGBA.
    pub color: [u8; 4],
    /// Multi-line.
    pub text: String,
    /// Unix seconds.
    pub created: u64,
    pub modified: u64,
    /// `Class.id` of the active project's label set (Rect notes).
    #[serde(default)]
    pub class: Option<String>,
    #[serde(default)]
    pub status: Status,
}

/// Where a note came from. Accepting a suggestion makes it `Manual`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    #[default]
    Manual,
    Suggested { model: String, score: f32 },
    /// "Not a defect" (hard negative): hidden in the viewer, kept on disk.
    Rejected,
}

impl Status {
    pub fn name(&self) -> &'static str {
        match self {
            Status::Manual => "manual",
            Status::Suggested { .. } => "suggested",
            Status::Rejected => "rejected",
        }
    }
}

impl Note {
    pub fn new(id: u64, kind: Kind, pos: [f32; 4], color: [u8; 4]) -> Self {
        let t = now();
        Note { id, kind, pos, color, text: String::new(), created: t, modified: t, class: None, status: Status::Manual }
    }

    /// Counts towards training: a `Manual` Rect with a class.
    pub fn is_label(&self) -> bool {
        self.kind == Kind::Rect && self.status == Status::Manual && self.class.is_some()
    }

    /// Drawn, listed and exported: not rejected, and not a suggestion under the threshold `min`.
    pub fn shown(&self, min: f32) -> bool {
        match self.status {
            Status::Rejected => false,
            Status::Suggested { score, .. } => score >= min,
            Status::Manual => true,
        }
    }
}

/// Suggestions in `list` awaiting review: (shown: score >= `min`, hidden: below it).
pub fn pending(list: &[Note], min: f32) -> (usize, usize) {
    list.iter().fold((0, 0), |(a, b), n| match n.status {
        Status::Suggested { score, .. } if score >= min => (a + 1, b),
        Status::Suggested { .. } => (a, b + 1),
        _ => (a, b),
    })
}

/// D's leftover rule: suggestions under `min` become rejected. True if any did.
pub fn reject_below(list: &mut [Note], min: f32) -> bool {
    let mut any = false;
    for n in list.iter_mut().filter(|n| matches!(n.status, Status::Suggested { score, .. } if score < min)) {
        n.status = Status::Rejected;
        n.modified = now();
        any = true;
    }
    any
}

/// One image in a project, from one read of its notes file.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ImageState {
    /// Marked done in the project (`is_done`).
    pub done: bool,
    /// Labels (`Note::is_label`) per class id.
    pub labels: BTreeMap<String, usize>,
    /// Suggestions awaiting review, shown (score >= min) and hidden (below), as `pending`.
    pub pending: usize,
    pub hidden: usize,
    /// Manual notes by kind (badges): boxes (with or without a class) and pins.
    pub boxes: usize,
    pub pins: usize,
}

/// `img`'s state in `project` (None: `done` is false) at the confidence threshold `min`.
pub fn image_state(img: &Path, project: Option<&str>, min: f32) -> ImageState {
    let Some(nf) = read(img) else { return ImageState::default() };
    let (pending, hidden) = pending(&nf.notes, min);
    let mut s = ImageState { done: project.is_some_and(|p| nf.done.contains_key(p)), pending, hidden, ..Default::default() };
    for n in nf.notes.iter().filter(|n| n.status == Status::Manual) {
        match n.kind {
            Kind::Pin => s.pins += 1,
            Kind::Rect => s.boxes += 1,
        }
        if let (true, Some(c)) = (n.is_label(), &n.class) {
            *s.labels.entry(c.clone()).or_insert(0) += 1;
        }
    }
    s
}

pub fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

pub fn next_id(notes: &[Note]) -> u64 {
    notes.iter().map(|n| n.id).max().unwrap_or(0) + 1
}

// --- storage -----------------------------------------------------------------

#[derive(Serialize, Deserialize)]
struct NotesFile {
    path: PathBuf,
    notes: Vec<Note>,
    /// Project name -> unix seconds the image was marked done (fully labelled) in it.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    done: BTreeMap<String, u64>,
}

fn read(img: &Path) -> Option<NotesFile> {
    let f = file_for(img);
    let bytes = std::fs::read(&f).ok()?;
    match serde_json::from_slice::<NotesFile>(&bytes) {
        Ok(nf) => Some(nf),
        Err(_) => {
            let _ = std::fs::rename(&f, f.with_extension("json.corrupt"));
            None
        }
    }
}

fn write(img: &Path, notes: &[Note], done: BTreeMap<String, u64>) -> io::Result<()> {
    write_file(&file_for(img), &NotesFile { path: abs(img), notes: notes.to_vec(), done })
}

/// Atomic write of `nf` to the notes file `f`; no notes and no done marks = no file.
fn write_file(f: &Path, nf: &NotesFile) -> io::Result<()> {
    if nf.notes.is_empty() && nf.done.is_empty() {
        return match std::fs::remove_file(f) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
    }
    std::fs::create_dir_all(dir())?;
    let tmp = f.with_extension("tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(nf)?)?;
    std::fs::rename(&tmp, f)
}

/// `f(file, contents)` for every notes file that parses. Keeps going past errors and returns the
/// first one, so one bad file doesn't leave the rest half-updated.
// ponytail: scans every notes file once; fine for tens of thousands of images
fn each_file(mut f: impl FnMut(&Path, NotesFile) -> io::Result<()>) -> io::Result<()> {
    let mut first = Ok(());
    for e in std::fs::read_dir(dir()).into_iter().flatten().flatten() {
        let p = e.path();
        if p.extension().is_none_or(|x| x != "json") {
            continue;
        }
        let Some(nf) = std::fs::read(&p).ok().and_then(|b| serde_json::from_slice::<NotesFile>(&b).ok()) else { continue };
        if let Err(e) = f(&p, nf) {
            first = first.and(Err(e));
        }
    }
    first
}

/// Image marked done (every defect of `project` labelled) in `project`. Done with no labels =
/// "no defects": a negative example for training. Only done images go into a dataset.
pub fn is_done(img: &Path, project: &str) -> bool {
    read(img).is_some_and(|nf| nf.done.contains_key(project))
}

pub fn set_done(img: &Path, project: &str, done: bool) -> io::Result<()> {
    let nf = read(img);
    let notes = nf.as_ref().map(|n| n.notes.clone()).unwrap_or_default();
    let mut d = nf.map(|n| n.done).unwrap_or_default();
    if done {
        d.insert(project.to_string(), now());
    } else {
        d.remove(project);
    }
    write(img, &notes, d)
}

/// `<iiq::user_dir>/notes/` (never next to the IIQ files).
pub fn dir() -> PathBuf {
    iiq::user_dir(false).join("notes")
}

fn abs(p: &Path) -> PathBuf {
    std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
}

/// `<dir>/<fnv1a64(absolute path)>.json`, same keying as the adjustment sidecars.
pub fn file_for(img: &Path) -> PathBuf {
    let key = abs(img).to_string_lossy().bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, c| (h ^ c as u64).wrapping_mul(0x100_0000_01b3));
    dir().join(format!("{key:016x}.json"))
}

/// Notes of `img`; empty when there are none. A file that doesn't parse is
/// moved aside to `*.json.corrupt` (never silently overwritten).
pub fn load(img: &Path) -> Vec<Note> {
    read(img).map(|nf| nf.notes).unwrap_or_default()
}

/// Atomic (temp file + rename). No notes and not done anywhere = no file. Keeps the done marks.
pub fn save(img: &Path, notes: &[Note]) -> io::Result<()> {
    write(img, notes, read(img).map(|n| n.done).unwrap_or_default())
}

// --- label sets (projects) ----------------------------------------------------

/// Training needs at least this many labels (`Note::is_label`) per selected class.
pub const MIN_PER_CLASS: usize = 50;

/// Confidence threshold of a project that never moved its slider (`LabelSet::show_min`).
pub const DEFAULT_MIN_SCORE: f32 = 0.7; // 0.5 let a first model flood images it had never seen (docs/run-phaseone-e2e)

/// One customer-defined defect type.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Class {
    /// Stable slug (kept when the class is renamed).
    pub id: String,
    pub name: String,
    pub color: [u8; 4],
    /// One-key shortcut in the viewer.
    #[serde(default)]
    pub key: Option<char>,
}

/// A project's label set, e.g. "Power pole – Customer A".
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct LabelSet {
    pub name: String,
    pub classes: Vec<Class>,
    /// Image folders of this project (added when an image there is labelled or marked done):
    /// AI Studio counts, exports and detects over these.
    #[serde(default)]
    pub folders: Vec<PathBuf>,
    /// The one confidence threshold for this project's suggestions (Annotate panel slider);
    /// None = `DEFAULT_MIN_SCORE`. Detection keeps everything >= `SUGGEST_MIN`, this only filters what is shown.
    #[serde(default)]
    pub min_score: Option<f32>,
}

impl LabelSet {
    /// The confidence threshold: suggestions under it are hidden (`min_score`, else the default).
    pub fn show_min(&self) -> f32 {
        self.min_score.unwrap_or(DEFAULT_MIN_SCORE)
    }

    pub fn class(&self, id: &str) -> Option<&Class> {
        self.classes.iter().find(|c| c.id == id)
    }

    /// Slug of `name` plus a time suffix (`bird-nest-1a2b3c4d`): notes don't record their project,
    /// so ids must not repeat across projects that share a folder. Not used by another class here.
    pub fn new_id(&self, name: &str) -> String {
        let slug = name.trim().to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join("-");
        let slug = if slug.is_empty() { "class".to_string() } else { slug };
        // ponytail: µs clock, wraps every 71 min; two projects collide only on the same µs mod that
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_micros() as u32).unwrap_or(0);
        (0..).map(|i| format!("{slug}-{:08x}", t.wrapping_add(i))).find(|id| self.class(id).is_none()).unwrap()
    }
}

/// Sample label set for tests (the app starts every project empty: classes are customer-defined).
pub fn power_pole_template() -> LabelSet {
    let c = |id: &str, name: &str, color: [u8; 4], key| Class { id: id.into(), name: name.into(), color, key: Some(key) };
    LabelSet {
        folders: Vec::new(),
        min_score: None,
        name: "Power pole".into(),
        classes: vec![
            c("broken-insulator", "Broken insulator", PALETTE[0].1, '1'),
            c("corrosion", "Rust / corrosion", PALETTE[1].1, '2'),
            c("missing-bolt", "Missing bolt", PALETTE[2].1, '3'),
            c("bird-nest", "Bird nest", PALETTE[3].1, '4'),
            c("damaged-crossarm", "Damaged crossarm", PALETTE[6].1, '5'),
            c("vegetation", "Vegetation", PALETTE[4].1, '6'),
        ],
    }
}

/// `<iiq::user_dir>/projects/` (one `<name>.json` per label set).
pub fn projects_dir() -> PathBuf {
    iiq::user_dir(false).join("projects")
}

fn file_stem(name: &str) -> String {
    name.trim().replace(['/', '\\', ':', '*', '?', '"', '<', '>', '|'], "_")
}

fn project_file(name: &str) -> PathBuf {
    projects_dir().join(format!("{}.json", file_stem(name)))
}

/// Another saved project (not `except`) would share `name`'s file: same name after file-name
/// clean-up ("A:B" = "A_B") and ignoring case (macOS / Windows disks). Check before creating one.
pub fn project_name_taken(name: &str, except: Option<&str>) -> bool {
    let key = file_stem(name).to_lowercase();
    list_projects().iter().any(|n| Some(n.as_str()) != except && file_stem(n).to_lowercase() == key)
}

fn taken_err(name: &str) -> io::Error {
    io::Error::new(io::ErrorKind::AlreadyExists, format!("a project named {} already exists", name.trim()))
}

/// Names of the saved label sets, sorted.
pub fn list_projects() -> Vec<String> {
    let Ok(rd) = std::fs::read_dir(projects_dir()) else { return Vec::new() };
    let mut v: Vec<String> = rd
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
        .filter_map(|e| serde_json::from_slice::<LabelSet>(&std::fs::read(e.path()).ok()?).ok())
        .map(|s| s.name)
        .collect();
    v.sort();
    v
}

pub fn load_project(name: &str) -> io::Result<LabelSet> {
    Ok(serde_json::from_slice(&std::fs::read(project_file(name))?)?)
}

/// Atomic (temp file + rename). AlreadyExists when another project has the same file
/// (`project_name_taken`): saving never overwrites a different project.
pub fn save_project(s: &LabelSet) -> io::Result<()> {
    if s.name.trim().is_empty() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "project name is empty"));
    }
    if project_name_taken(&s.name, Some(&s.name)) {
        return Err(taken_err(&s.name));
    }
    write_project(s)
}

fn write_project(s: &LabelSet) -> io::Result<()> {
    std::fs::create_dir_all(projects_dir())?;
    let f = project_file(&s.name);
    let tmp = f.with_extension("tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(s)?)?;
    std::fs::rename(&tmp, &f)
}

/// File of a project's label set (to move it to the Trash).
pub fn project_path(name: &str) -> PathBuf {
    project_file(name)
}

/// Rename a project: its file, the active project and the per-image done marks (keyed by name).
/// Models / dataset folders named after the project are the caller's.
pub fn rename_project(old: &str, new: &str) -> io::Result<()> {
    let new = new.trim();
    if new.is_empty() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "project name is empty"));
    }
    if new == old {
        return Ok(());
    }
    if project_name_taken(new, Some(old)) {
        return Err(taken_err(new));
    }
    let mut s = load_project(old)?;
    s.name = new.to_string();
    // Move the file, then rewrite it: a case-only rename ("Pole" -> "pole") on a case-insensitive
    // disk is the same file, so nothing is ever deleted.
    let (of, nf) = (project_file(old), project_file(new));
    if of != nf {
        std::fs::rename(&of, &nf)?;
    }
    if let Err(e) = write_project(&s) {
        if of != nf {
            let _ = std::fs::rename(&nf, &of);
        }
        return Err(e);
    }
    if active_project().as_deref() == Some(old) {
        set_active_project(new)?;
    }
    each_file(|f, mut nf| match nf.done.remove(old) {
        Some(t) => {
            nf.done.insert(new.to_string(), t);
            write_file(f, &nf)
        }
        None => Ok(()),
    })
}

/// Remove `project`'s boxes (classes no other project has) and its done marks from every image,
/// copying each notes file it changes into `backup` first. `None` only counts.
/// Returns (boxes, images with boxes). Pins and note boxes (no class) stay.
pub fn strip_project(project: &str, backup: Option<&Path>) -> io::Result<(usize, usize)> {
    let set = load_project(project)?;
    let others: std::collections::BTreeSet<String> =
        list_projects().iter().filter(|n| *n != project).filter_map(|n| load_project(n).ok()).flat_map(|s| s.classes).map(|c| c.id).collect();
    let ids: Vec<&str> = set.classes.iter().map(|c| c.id.as_str()).filter(|id| !others.contains(*id)).collect();
    let (mut boxes, mut images) = (0, 0);
    each_file(|f, mut nf| {
        let before = nf.notes.len();
        nf.notes.retain(|n| !n.class.as_deref().is_some_and(|c| ids.contains(&c)));
        let n = before - nf.notes.len();
        if nf.done.remove(project).is_none() && n == 0 {
            return Ok(());
        }
        (boxes, images) = (boxes + n, images + usize::from(n > 0));
        match backup {
            Some(b) => {
                std::fs::create_dir_all(b)?;
                std::fs::copy(f, b.join(f.file_name().unwrap_or_default()))?;
                write_file(f, &nf)
            }
            None => Ok(()),
        }
    })?;
    Ok((boxes, images))
}

/// Remove `project`'s done marks from every image (project deleted: a new project of the same
/// name must not inherit them). Boxes stay. Returns how many images changed.
pub fn forget_done(project: &str) -> io::Result<usize> {
    let mut n = 0;
    each_file(|f, mut nf| match nf.done.remove(project) {
        Some(_) => {
            n += 1;
            write_file(f, &nf)
        }
        None => Ok(()),
    })?;
    Ok(n)
}

/// Forget the active project if it is `name` (after deleting it).
pub fn clear_active_project(name: &str) -> io::Result<()> {
    match active_project().as_deref() == Some(name) {
        true => std::fs::remove_file(active_file()),
        false => Ok(()),
    }
}

/// Remember `dir` as one of `project`'s image folders (no-op if already there).
pub fn add_folder(project: &str, dir: &Path) -> io::Result<()> {
    let mut s = load_project(project)?;
    let dir = abs(dir);
    if s.folders.contains(&dir) {
        return Ok(());
    }
    s.folders.push(dir);
    save_project(&s)
}

fn active_file() -> PathBuf {
    iiq::user_dir(false).join("active_project.txt")
}

pub fn active_project() -> Option<String> {
    let s = std::fs::read_to_string(active_file()).ok()?;
    let s = s.trim();
    (!s.is_empty()).then(|| s.to_string())
}

pub fn set_active_project(name: &str) -> io::Result<()> {
    std::fs::create_dir_all(iiq::user_dir(false))?;
    std::fs::write(active_file(), name)
}

/// Labels per class id over `files` (only `Note::is_label`).
pub fn label_counts(files: &[PathBuf]) -> BTreeMap<String, usize> {
    let mut m = BTreeMap::new();
    for n in files.iter().flat_map(|f| load(f)).filter(Note::is_label) {
        *m.entry(n.class.unwrap()).or_insert(0) += 1;
    }
    m
}

// --- export ------------------------------------------------------------------

/// One exported note. Pixel coordinates are in the full RAW resolution
/// (`image_width` x `image_height`); a pin leaves `x2_px`/`y2_px` empty.
#[derive(Clone, Debug, Serialize)]
pub struct Row {
    pub file: String,
    pub note_id: u64,
    pub kind: Kind,
    pub text: String,
    pub color: String,
    pub color_name: String,
    pub x_px: i64,
    pub y_px: i64,
    pub x2_px: Option<i64>,
    pub y2_px: Option<i64>,
    pub image_width: u32,
    pub image_height: u32,
    pub latitude: Option<f64>,
    pub longitude: Option<f64>,
    pub altitude_m: Option<f64>,
    pub yaw_deg: Option<f64>,
    pub pitch_deg: Option<f64>,
    pub roll_deg: Option<f64>,
    pub created_utc: String,
    pub modified_utc: String,
    /// `Class.id`.
    pub class: Option<String>,
    /// `manual` | `suggested` | `rejected`.
    pub status: String,
    /// Class name in the project (the id when the project doesn't have it).
    pub label: Option<String>,
    /// Model confidence of a suggestion, 0..1.
    pub score: Option<f32>,
    /// Capture time from the image metadata.
    pub captured: Option<String>,
}

pub const CSV_HEADER: &str = "file,note_id,kind,text,color,color_name,x_px,y_px,x2_px,y2_px,image_width,image_height,latitude,longitude,altitude_m,yaw_deg,pitch_deg,roll_deg,created_utc,modified_utc,class,status,label,score,captured";

/// `meta` gives the RAW size (`width`/`height`) and GPS/attitude; `set` the class names.
pub fn rows(file: &str, notes: &[Note], meta: &iiq::Meta, set: Option<&LabelSet>) -> Vec<Row> {
    let (w, h) = (meta.width as f32, meta.height as f32);
    let px = |v: f32, s: f32| (v * s).round() as i64;
    notes
        .iter()
        .map(|n| {
            let [x0, y0, x1, y1] = n.pos;
            let rect = n.kind == Kind::Rect;
            let [r, g, b, a] = n.color;
            Row {
                file: file.to_string(),
                note_id: n.id,
                kind: n.kind,
                text: n.text.clone(),
                color: if a == 255 { format!("#{r:02X}{g:02X}{b:02X}") } else { format!("#{r:02X}{g:02X}{b:02X}{a:02X}") },
                color_name: PALETTE.iter().find(|(_, c)| *c == n.color).map(|(s, _)| s.to_string()).unwrap_or_else(|| "custom".into()),
                x_px: px(x0, w),
                y_px: px(y0, h),
                x2_px: rect.then(|| px(x1, w)),
                y2_px: rect.then(|| px(y1, h)),
                image_width: meta.width,
                image_height: meta.height,
                latitude: meta.gps_latitude,
                longitude: meta.gps_longitude,
                altitude_m: meta.gps_altitude,
                yaw_deg: meta.yaw,
                pitch_deg: meta.pitch,
                roll_deg: meta.roll,
                created_utc: iso_utc(n.created),
                modified_utc: iso_utc(n.modified),
                class: n.class.clone(),
                status: n.status.name().into(),
                label: n.class.as_ref().map(|id| set.and_then(|s| s.class(id)).map_or(id.clone(), |c| c.name.clone())),
                score: match n.status {
                    Status::Suggested { score, .. } => Some(score),
                    _ => None,
                },
                captured: meta.datetime.clone(),
            }
        })
        .collect()
}

/// All notes of `files` (in order) but rejected suggestions ("not a defect") and suggestions below
/// the project's threshold (`LabelSet::show_min`: the ones the viewer hides). Reads metadata
/// only for images that have notes.
pub fn collect(files: &[PathBuf], set: Option<&LabelSet>) -> Vec<Row> {
    let min = set.map_or(DEFAULT_MIN_SCORE, LabelSet::show_min);
    let mut out = Vec::new();
    for f in files {
        let notes: Vec<Note> = load(f).into_iter().filter(|n| n.shown(min)).collect();
        if notes.is_empty() {
            continue;
        }
        let meta = iiq::meta_any(f).unwrap_or_else(|_| {
            let (width, height) = iiq::dimensions_any(f).unwrap_or((0, 0));
            iiq::Meta { width, height, ..Default::default() }
        });
        let name = f.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        out.extend(rows(&name, &notes, &meta, set));
    }
    out
}

pub fn to_csv(rows: &[Row]) -> String {
    fn q(s: &str) -> String {
        // A leading = + - @ would run as a formula in Excel: make it text.
        let s = &if s.starts_with(['=', '+', '-', '@']) { format!("'{s}") } else { s.to_string() };
        if s.contains([',', '"', '\n', '\r']) {
            format!("\"{}\"", s.replace('"', "\"\""))
        } else {
            s.to_string()
        }
    }
    fn o<T: ToString>(v: Option<T>) -> String {
        v.map(|v| v.to_string()).unwrap_or_default()
    }
    let mut s = String::from(CSV_HEADER);
    s.push('\n');
    for r in rows {
        let kind = if r.kind == Kind::Rect { "rect" } else { "pin" };
        let cols = [
            q(&r.file),
            r.note_id.to_string(),
            kind.into(),
            q(&r.text),
            r.color.clone(),
            r.color_name.clone(),
            r.x_px.to_string(),
            r.y_px.to_string(),
            o(r.x2_px),
            o(r.y2_px),
            r.image_width.to_string(),
            r.image_height.to_string(),
            o(r.latitude),
            o(r.longitude),
            o(r.altitude_m),
            o(r.yaw_deg),
            o(r.pitch_deg),
            o(r.roll_deg),
            r.created_utc.clone(),
            r.modified_utc.clone(),
            q(r.class.as_deref().unwrap_or("")),
            r.status.clone(),
            q(r.label.as_deref().unwrap_or("")),
            o(r.score),
            q(r.captured.as_deref().unwrap_or("")),
        ];
        s.push_str(&cols.join(","));
        s.push('\n');
    }
    s
}

/// Export the notes of `files` to `out` by its extension: `.json` (array of rows), `.xlsx`, else
/// CSV. `set` names the classes. Returns the number of notes written.
pub fn export(files: &[PathBuf], out: &Path, set: Option<&LabelSet>) -> io::Result<usize> {
    let rows = collect(files, set);
    let ext = out.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    match ext.as_str() {
        "json" => std::fs::write(out, serde_json::to_vec_pretty(&rows)?)?,
        "xlsx" => std::fs::write(out, to_xlsx(&rows)?)?,
        _ => std::fs::write(out, to_csv(&rows))?,
    }
    Ok(rows.len())
}

/// One sheet "Notes": bold frozen header with filters, a row per note, numbers as numbers.
// ponytail: hand-written SpreadsheetML (5 small parts); rust_xlsxwriter if it ever needs charts or formats
pub fn to_xlsx(rows: &[Row]) -> io::Result<Vec<u8>> {
    enum C {
        S(String),
        N(f64),
    }
    let s = |v: &str| C::S(v.to_string());
    let n = |v: Option<f64>| v.map_or(C::S(String::new()), C::N);
    let head = [
        ("Image", 22), ("Label", 18), ("Note", 36), ("Status", 10), ("Score", 7), ("x1 px", 8), ("y1 px", 8), ("x2 px", 8), ("y2 px", 8), ("Box width px", 8),
        ("Box height px", 8), ("Image width", 8), ("Image height", 8), ("Latitude", 12), ("Longitude", 12), ("Altitude m", 9), ("Yaw °", 7), ("Pitch °", 7), ("Roll °", 7),
        ("Captured", 19), ("Created UTC", 20), ("Modified UTC", 20), ("Kind", 6), ("Note ID", 7),
    ];
    let body = rows.iter().map(|r| {
        let rect = r.kind == Kind::Rect;
        let f = |v: Option<i64>| v.map(|v| v as f64);
        vec![
            s(&r.file), s(r.label.as_deref().unwrap_or("")), s(&r.text), s(&r.status), n(r.score.map(|v| (v as f64 * 100.0).round() / 100.0)),
            C::N(r.x_px as f64), C::N(r.y_px as f64), n(f(r.x2_px)), n(f(r.y2_px)),
            n(f(r.x2_px.map(|x| x - r.x_px))), n(f(r.y2_px.map(|y| y - r.y_px))), C::N(r.image_width.into()), C::N(r.image_height.into()),
            n(r.latitude), n(r.longitude), n(r.altitude_m), n(r.yaw_deg), n(r.pitch_deg), n(r.roll_deg),
            s(r.captured.as_deref().unwrap_or("")), s(&r.created_utc), s(&r.modified_utc), s(if rect { "box" } else { "pin" }), C::N(r.note_id as f64),
        ]
    });
    fn col(mut i: usize) -> String {
        let mut c = String::new();
        loop {
            c.insert(0, (b'A' + (i % 26) as u8) as char);
            if i < 26 {
                return c;
            }
            i = i / 26 - 1;
        }
    }
    fn esc(t: &str) -> String {
        t.chars().filter(|c| !c.is_control() || matches!(c, '\t' | '\n' | '\r')).fold(String::new(), |mut o, c| {
            match c {
                '&' => o.push_str("&amp;"),
                '<' => o.push_str("&lt;"),
                '>' => o.push_str("&gt;"),
                '"' => o.push_str("&quot;"),
                c => o.push(c),
            }
            o
        })
    }
    let cell = |c: &C, r: usize, i: usize, style: &str| match c {
        C::S(t) if t.is_empty() => String::new(),
        C::S(t) => format!(r#"<c r="{}{r}" t="inlineStr"{style}><is><t xml:space="preserve">{}</t></is></c>"#, col(i), esc(t)),
        C::N(v) => format!(r#"<c r="{}{r}"{style}><v>{v}</v></c>"#, col(i)),
    };
    let mut data = format!("<row r=\"1\">{}</row>", head.iter().enumerate().map(|(i, h)| cell(&s(h.0), 1, i, r#" s="1""#)).collect::<String>());
    let mut last = 1;
    for (k, cells) in body.enumerate() {
        last = k + 2;
        data += &format!("<row r=\"{last}\">{}</row>", cells.iter().enumerate().map(|(i, c)| cell(c, last, i, "")).collect::<String>());
    }
    let range = format!("A1:{}{last}", col(head.len() - 1));
    let cols: String = head.iter().enumerate().map(|(i, h)| format!(r#"<col min="{0}" max="{0}" width="{1}" customWidth="1"/>"#, i + 1, h.1 + 2)).collect();
    const NS: &str = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
    const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let parts = [
        ("[Content_Types].xml", r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/><Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/><Override PartName="/xl/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml"/></Types>"#.to_string()),
        ("_rels/.rels", format!(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="{REL}/officeDocument" Target="xl/workbook.xml"/></Relationships>"#)),
        ("xl/workbook.xml", format!(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><workbook xmlns="{NS}" xmlns:r="{REL}"><sheets><sheet name="Notes" sheetId="1" r:id="rId1"/></sheets><definedNames><definedName name="_xlnm._FilterDatabase" localSheetId="0" hidden="1">Notes!$A$1:${}${last}</definedName></definedNames></workbook>"#, col(head.len() - 1))),
        ("xl/_rels/workbook.xml.rels", format!(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="{REL}/worksheet" Target="worksheets/sheet1.xml"/><Relationship Id="rId2" Type="{REL}/styles" Target="styles.xml"/></Relationships>"#)),
        ("xl/styles.xml", format!(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><styleSheet xmlns="{NS}"><fonts count="2"><font><sz val="11"/><name val="Calibri"/></font><font><b/><sz val="11"/><name val="Calibri"/></font></fonts><fills count="2"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill></fills><borders count="1"><border><left/><right/><top/><bottom/><diagonal/></border></borders><cellStyleXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/></cellStyleXfs><cellXfs count="2"><xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/><xf numFmtId="0" fontId="1" fillId="0" borderId="0" xfId="0" applyFont="1"/></cellXfs></styleSheet>"#)),
        ("xl/worksheets/sheet1.xml", format!(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><worksheet xmlns="{NS}" xmlns:r="{REL}"><sheetViews><sheetView workbookViewId="0"><pane ySplit="1" topLeftCell="A2" activePane="bottomLeft" state="frozen"/></sheetView></sheetViews><cols>{cols}</cols><sheetData>{data}</sheetData><autoFilter ref="{range}"/></worksheet>"#)),
    ];
    let mut z = zip::ZipWriter::new(io::Cursor::new(Vec::new()));
    let o = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    for (name, xml) in parts {
        z.start_file(name, o).map_err(io::Error::other)?;
        io::Write::write_all(&mut z, xml.as_bytes())?;
    }
    Ok(z.finish().map_err(io::Error::other)?.into_inner())
}

/// Unix seconds -> "YYYY-MM-DDTHH:MM:SSZ".
pub fn iso_utc(t: u64) -> String {
    let (days, secs) = ((t / 86_400) as i64, t % 86_400);
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + (m <= 2) as i64;
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", secs / 3600, secs / 60 % 60, secs % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One temp HOME/APPDATA for every test of this binary (env vars are process-wide).
    fn home() -> PathBuf {
        static H: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
        H.get_or_init(|| {
            let home = std::env::temp_dir().join(format!("p1v-notes-test-{}", std::process::id()));
            std::env::set_var("HOME", &home);
            std::env::set_var("APPDATA", &home);
            home
        })
        .clone()
    }

    /// Called from the projects test (they share HOME and the projects folder).
    fn strip_check() {
        let mut a = LabelSet { name: "Strip A".into(), classes: vec![Class { id: "rust".into(), ..Default::default() }, Class { id: "nest".into(), ..Default::default() }], ..Default::default() };
        save_project(&a).unwrap();
        a.name = "Strip B".into();
        a.classes.truncate(1); // "rust" shared: Strip A's rust boxes stay
        save_project(&a).unwrap();
        let img = Path::new("/nonexistent/strip/IMG_1.IIQ");
        let boxed = |id, class: Option<&str>| Note { class: class.map(Into::into), ..Note::new(id, Kind::Rect, [0.1, 0.1, 0.2, 0.2], [0; 4]) };
        save(img, &[boxed(1, Some("rust")), boxed(2, Some("nest")), boxed(3, None), Note::new(4, Kind::Pin, [0.5; 4], [0; 4])]).unwrap();
        set_done(img, "Strip A", true).unwrap();
        assert_eq!(strip_project("Strip A", None).unwrap(), (1, 1));
        assert_eq!(load(img).len(), 4, "counting changes nothing");
        let backup = home().join("strip-backup");
        assert_eq!(strip_project("Strip A", Some(&backup)).unwrap(), (1, 1));
        assert_eq!(load(img).iter().map(|n| n.id).collect::<Vec<_>>(), vec![1, 3, 4]);
        assert!(!is_done(img, "Strip A"));
        assert!(backup.join(file_for(img).file_name().unwrap()).exists());
        assert_eq!(strip_project("Strip A", None).unwrap(), (0, 0));
        // Writes back to the file it read, even if its stored path now hashes elsewhere.
        let f = file_for(Path::new("/nonexistent/strip/moved.IIQ"));
        let nf = NotesFile { path: "/elsewhere/moved.IIQ".into(), notes: vec![boxed(1, Some("nest")), boxed(2, None)], done: BTreeMap::new() };
        std::fs::write(&f, serde_json::to_vec(&nf).unwrap()).unwrap();
        assert_eq!(strip_project("Strip A", Some(&backup)).unwrap(), (1, 1));
        assert_eq!(load(Path::new("/nonexistent/strip/moved.IIQ")).len(), 1);
        assert!(!file_for(Path::new("/elsewhere/moved.IIQ")).exists());
        save(Path::new("/nonexistent/strip/moved.IIQ"), &[]).unwrap();
        save(img, &[]).unwrap();
        for n in ["Strip A", "Strip B"] {
            std::fs::remove_file(project_file(n)).unwrap();
        }
    }

    /// Project names that share a file (case, cleaned-up characters) never overwrite each other;
    /// a case-only rename keeps the project (review C2, I2).
    fn identity_check() {
        let s = |name: &str| LabelSet { name: name.into(), ..Default::default() };
        let kind = |r: io::Result<()>| r.unwrap_err().kind();
        save_project(&s("Pole")).unwrap();
        save_project(&s("Pole")).unwrap(); // updating itself is fine
        assert!(project_name_taken("pole", None) && project_name_taken(" POLE ", Some("x")) && !project_name_taken("pole", Some("Pole")));
        assert_eq!(kind(save_project(&s("pole"))), io::ErrorKind::AlreadyExists);
        let img = Path::new("/nonexistent/identity.IIQ");
        set_done(img, "Pole", true).unwrap();
        rename_project("Pole", "pole").unwrap();
        assert!(list_projects().contains(&"pole".to_string()) && !list_projects().contains(&"Pole".to_string()));
        assert_eq!(load_project("pole").unwrap().name, "pole");
        assert!(is_done(img, "pole") && !is_done(img, "Pole"));
        set_done(img, "pole", false).unwrap();

        save_project(&s("A_B")).unwrap();
        assert_eq!(kind(save_project(&s("A:B"))), io::ErrorKind::AlreadyExists);
        assert_eq!(kind(save_project(&s("a_b"))), io::ErrorKind::AlreadyExists);
        assert_eq!(load_project("A_B").unwrap().name, "A_B");
        assert_eq!(kind(rename_project("pole", "a:b")), io::ErrorKind::AlreadyExists);
        assert_eq!(load_project("pole").unwrap().name, "pole");
        rename_project("A_B", "A:B").unwrap(); // its own file
        assert_eq!(load_project("A_B").unwrap().name, "A:B");
        for n in ["pole", "A:B"] {
            std::fs::remove_file(project_file(n)).unwrap();
        }
    }

    #[test]
    fn roundtrip_and_csv() {
        let home = home();
        let img = Path::new("/nonexistent/IMG_0001.IIQ");
        let mut pin = Note::new(1, Kind::Pin, [0.25, 0.5, 0.25, 0.5], PALETTE[0].1);
        pin.text = "Crack, \"hairline\"\nnear joint".into();
        pin.created = 1_764_241_601; // 2025-11-27T11:06:41Z
        let rect = Note::new(2, Kind::Rect, [0.1, 0.2, 0.3, 0.4], [1, 2, 3, 255]);
        save(img, &[pin.clone(), rect.clone()]).unwrap();
        assert!(file_for(img).starts_with(&home));
        assert_eq!(load(img), vec![pin.clone(), rect]);
        assert_eq!(next_id(&load(img)), 3);

        let meta = iiq::Meta { width: 11664, height: 8750, gps_latitude: Some(52.5), gps_altitude: Some(120.25), yaw: Some(-3.5), ..Default::default() };
        let csv = to_csv(&rows("IMG_0001.IIQ", &load(img), &meta, None));
        let xlsx = to_xlsx(&rows("IMG_0001.IIQ", &load(img), &meta, None)).unwrap();
        let mut sheet = String::new();
        io::Read::read_to_string(&mut zip::ZipArchive::new(io::Cursor::new(xlsx)).unwrap().by_name("xl/worksheets/sheet1.xml").unwrap(), &mut sheet).unwrap();
        assert!(sheet.contains(r#"<autoFilter ref="A1:X3"/>"#), "{sheet}");
        assert!(sheet.contains("Crack, &quot;hairline&quot;\nnear joint") && sheet.contains(r#"<c r="N2"><v>52.5</v></c>"#), "{sheet}");
        let lines: Vec<&str> = csv.lines().collect();
        assert_eq!(lines[0], CSV_HEADER);
        assert_eq!(lines[1], "IMG_0001.IIQ,1,pin,\"Crack, \"\"hairline\"\"");
        assert!(lines[2].starts_with("near joint\",#FF453A,red,2916,4375,,,11664,8750,52.5,,120.25,-3.5,,,2025-11-27T11:06:41Z,"), "{}", lines[2]);
        assert!(lines[2].ends_with(",,manual,,,"), "{}", lines[2]);
        assert!(lines[3].starts_with("IMG_0001.IIQ,2,rect,,#010203,custom,1166,1750,3499,3500,11664,8750,"), "{}", lines[3]);

        save(img, &[]).unwrap(); // no notes = no file
        assert!(!file_for(img).exists());

        // done marks are per project, survive note saves, and keep an empty image's file
        set_done(img, "P", true).unwrap();
        assert!(is_done(img, "P") && !is_done(img, "Q") && load(img).is_empty());
        save(img, &[pin.clone()]).unwrap();
        assert!(is_done(img, "P"));
        save(img, &[]).unwrap();
        assert!(is_done(img, "P"));
        set_done(img, "P", false).unwrap();
        assert!(!file_for(img).exists());
    }

    #[test]
    fn export_filters_and_csv_formulas() {
        home();
        let img = PathBuf::from("/nonexistent/export-filter.IIQ");
        let sug = |id, score| Note { status: Status::Suggested { model: "m".into(), score }, ..Note::new(id, Kind::Rect, [0.1; 4], [0; 4]) };
        let mut manual = Note::new(1, Kind::Pin, [0.5; 4], [0; 4]);
        manual.text = "=HYPERLINK(\"x\")".into();
        let rejected = Note { status: Status::Rejected, ..Note::new(4, Kind::Rect, [0.1; 4], [0; 4]) };
        save(&img, &[manual, sug(2, 0.3), sug(3, 0.8), rejected]).unwrap();
        let ids = |set: Option<&LabelSet>| collect(std::slice::from_ref(&img), set).iter().map(|r| r.note_id).collect::<Vec<_>>();
        assert_eq!(ids(None), vec![1, 3], "hidden (< 70 %) and rejected suggestions stay out");
        assert_eq!(ids(Some(&LabelSet { min_score: Some(0.2), ..Default::default() })), vec![1, 2, 3]);
        let csv = to_csv(&collect(std::slice::from_ref(&img), None));
        assert!(csv.lines().nth(1).unwrap().starts_with("export-filter.IIQ,1,pin,\"'=HYPERLINK(\"\"x\"\")\","), "{csv}");
        save(&img, &[]).unwrap();
    }

    /// A drone JPG's EXIF reaches the export rows (made-up position and time).
    #[test]
    fn export_jpg_exif() {
        // Little-endian TIFF: IFD0 -> Exif IFD (DateTimeOriginal) + GPS IFD (N 12°30').
        let mut t = vec![0u8; 144];
        let mut put = |o: usize, b: &[u8]| t[o..o + b.len()].copy_from_slice(b);
        let entry = |tag: u16, typ: u16, n: u32, v: u32| [tag.to_le_bytes().as_slice(), &typ.to_le_bytes(), &n.to_le_bytes(), &v.to_le_bytes()].concat();
        put(0, b"II*\0\x08\0\0\0");
        put(8, &[2, 0]);
        put(10, &entry(0x8769, 4, 1, 38));
        put(22, &entry(0x8825, 4, 1, 56));
        put(38, &[1, 0]);
        put(40, &entry(0x9003, 2, 20, 100));
        put(56, &[2, 0]);
        put(58, &entry(1, 2, 2, u32::from(b'N')));
        put(70, &entry(2, 5, 3, 120));
        put(100, b"2001:02:03 04:05:06\0");
        for (i, v) in [12u32, 1, 30, 1, 0, 1].iter().enumerate() {
            put(120 + i * 4, &v.to_le_bytes());
        }
        let mut jpg = vec![0xFF, 0xD8, 0xFF, 0xE1];
        jpg.extend((t.len() as u16 + 8).to_be_bytes());
        jpg.extend(b"Exif\0\0");
        jpg.extend(&t);
        jpg.extend([0xFF, 0xC0, 0, 8, 8, 0, 20, 0, 30, 3, 0xFF, 0xDA, 0, 2, 0xFF, 0xD9]); // 30 x 20
        let img = home().join("exif-test.JPG");
        std::fs::create_dir_all(home()).unwrap();
        std::fs::write(&img, jpg).unwrap();
        save(&img, &[Note::new(1, Kind::Rect, [0.1, 0.1, 0.5, 0.5], [0; 4])]).unwrap();
        let r = &collect(std::slice::from_ref(&img), None)[0];
        assert_eq!((r.image_width, r.image_height, r.x2_px), (30, 20, Some(15)));
        assert_eq!((r.latitude, r.captured.as_deref()), (Some(12.5), Some("2001:02:03 04:05:06")));
        save(&img, &[]).unwrap();
    }

    #[test]
    fn image_state_one_read() {
        home();
        let img = PathBuf::from("/nonexistent/state.IIQ");
        assert_eq!(image_state(&img, Some("P"), 0.5), ImageState::default());
        let rect = |id, class: Option<&str>, status| Note { class: class.map(Into::into), status, ..Note::new(id, Kind::Rect, [0.1; 4], [0; 4]) };
        let sug = |id, score| rect(id, Some("rust"), Status::Suggested { model: "m".into(), score });
        let list = [rect(1, Some("rust"), Status::Manual), rect(2, Some("rust"), Status::Manual), rect(3, None, Status::Manual), rect(4, Some("nest"), Status::Rejected), Note::new(5, Kind::Pin, [0.5; 4], [0; 4]), sug(6, 0.5), sug(7, 0.49), sug(8, 0.9)];
        save(&img, &list).unwrap();
        set_done(&img, "P", true).unwrap();
        let s = image_state(&img, Some("P"), 0.5);
        assert_eq!(s, ImageState { done: true, labels: BTreeMap::from([("rust".into(), 2)]), pending: 2, hidden: 1, boxes: 3, pins: 1 });
        assert!(!image_state(&img, Some("Q"), 0.5).done && !image_state(&img, None, 0.5).done);
        assert_eq!((image_state(&img, None, 0.95).pending, image_state(&img, None, 0.95).hidden), (0, 3));
        assert_eq!(list.iter().filter(|n| n.shown(0.5)).map(|n| n.id).collect::<Vec<_>>(), vec![1, 2, 3, 5, 6, 8]);
        let mut l = list.to_vec();
        assert!(reject_below(&mut l, 0.6) && pending(&l, 0.0) == (1, 0) && !reject_below(&mut l, 0.6));
        assert_eq!(LabelSet::default().show_min(), DEFAULT_MIN_SCORE);
        assert_eq!(LabelSet { min_score: Some(0.7), ..Default::default() }.show_min(), 0.7);
        set_done(&img, "P", false).unwrap();
        save(&img, &[]).unwrap();
    }

    #[test]
    fn old_files_still_load() {
        let old = r#"{"path":"/x/a.IIQ","notes":[{"id":1,"kind":"rect","pos":[0.1,0.2,0.3,0.4],"color":[255,69,58,255],"text":"t","created":1,"modified":2}]}"#;
        let nf: NotesFile = serde_json::from_str(old).unwrap();
        assert_eq!((nf.notes[0].class.as_deref(), &nf.notes[0].status), (None, &Status::Manual));
        let mut n = nf.notes[0].clone();
        n.class = Some("bird-nest".into());
        n.status = Status::Suggested { model: "m1".into(), score: 0.5 };
        let back: Note = serde_json::from_str(&serde_json::to_string(&n).unwrap()).unwrap();
        assert_eq!(back, n);
    }

    #[test]
    fn projects_and_counts() {
        home();
        assert_eq!(active_project(), None);
        let mut set = power_pole_template();
        set.name = "Pole: Customer A".into(); // ':' is not a valid Windows file name char
        let id = set.new_id("Bird nest");
        assert!(id.starts_with("bird-nest-") && id.len() == "bird-nest-".len() + 8, "{id}");
        assert!(set.new_id(" Sứ vỡ! ").starts_with("sứ-vỡ-") && set.new_id("!").starts_with("class-"));
        let other = LabelSet { name: "Other".into(), ..Default::default() };
        let mut a = set.clone();
        a.classes.push(Class { id: a.new_id("New class"), ..Default::default() });
        let b = a.new_id("New class");
        assert!(b != a.classes.last().unwrap().id && other.new_id("New class") != "new-class", "unique across projects");
        save_project(&set).unwrap();
        assert!(list_projects().contains(&set.name));
        assert_eq!(load_project(&set.name).unwrap(), set);
        set_active_project(&set.name).unwrap();
        assert_eq!(active_project().as_deref(), Some("Pole: Customer A"));

        let (a, b) = (PathBuf::from("/nonexistent/counts-a.IIQ"), PathBuf::from("/nonexistent/counts-b.IIQ"));
        let rect = |id, class: Option<&str>, status| Note { class: class.map(Into::into), status, ..Note::new(id, Kind::Rect, [0.1, 0.1, 0.2, 0.2], [0; 4]) };
        let pin = Note { class: Some("bird-nest".into()), ..Note::new(9, Kind::Pin, [0.5; 4], [0; 4]) };
        save(&a, &[rect(1, Some("bird-nest"), Status::Manual), rect(2, None, Status::Manual), pin]).unwrap();
        save(&b, &[rect(1, Some("bird-nest"), Status::Manual), rect(2, Some("corrosion"), Status::Manual), rect(3, Some("corrosion"), Status::Rejected), rect(4, Some("corrosion"), Status::Suggested { model: "m".into(), score: 0.9 })]).unwrap();
        let c = label_counts(&[a.clone(), b.clone()]);
        assert_eq!(c, BTreeMap::from([("bird-nest".to_string(), 2), ("corrosion".to_string(), 1)]));
        save(&a, &[]).unwrap();
        save(&b, &[]).unwrap();
        add_folder(&set.name, Path::new("/nonexistent/f")).unwrap();
        add_folder(&set.name, Path::new("/nonexistent/f")).unwrap();
        assert_eq!(load_project(&set.name).unwrap().folders, vec![PathBuf::from("/nonexistent/f")]);
        let img = Path::new("/nonexistent/rename.IIQ");
        set_done(img, &set.name, true).unwrap();
        rename_project(&set.name, "Pole B").unwrap();
        strip_check();
        identity_check();
        assert!(is_done(img, "Pole B") && !is_done(img, &set.name));
        assert_eq!(active_project().as_deref(), Some("Pole B"));
        assert!(!project_file(&set.name).exists() && load_project("Pole B").unwrap().folders.len() == 1);
        assert!(rename_project("Pole B", " ").is_err());
        set_done(img, "Pole B", false).unwrap();
        clear_active_project("Pole B").unwrap();
        assert_eq!(active_project(), None);
        std::fs::remove_file(project_file("Pole B")).unwrap();
    }
}
