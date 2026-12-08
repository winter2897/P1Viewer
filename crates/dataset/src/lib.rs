//! Tiles full-res images (IIQ RAW, JPEG, PNG, TIFF: `iiq::decode_any`) + labels into an RF-DETR (COCO) dataset. Contract: PLAN.md §9.2.
//!
//! Output (`out/`): `{train,valid,test}/_annotations.coco.json` + JPEG tiles, and
//! `dataset.json` (opts, stats, label set). Tiles are cut at native resolution
//! (small defects only show at 100 %), never downscaled.

use notes::{Kind, LabelSet, Note, Status};

use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::mpsc;

pub const SPLITS: [&str; 3] = ["train", "valid", "test"];
/// Share of images in the test split (valid is `Opts::val_frac`).
pub const TEST_FRAC: f32 = 0.05;
/// At most this share of the images goes to valid + test (whole units), so small projects train
/// on most of their labels.
pub const MAX_HELD_OUT: f32 = 0.3;
/// At most this many hard-negative tiles (Rejected notes) per image.
pub const MAX_REJECTED_TILES: usize = 5;
/// A box clipped by a tile edge is kept if at least this share of its area survives.
pub const KEEP: f32 = 0.5;
/// Max jitter multiplier for an under-represented class (train split only).
pub const MAX_OVERSAMPLE: u32 = 4;
/// Full-res images decoded at once. One 100 MP U16 image is ~600 MB and `decode_raw`
/// is already rayon-parallel inside, so more buys little and costs RAM.
pub const DECODERS: usize = 2;
const SEED: u64 = 0x5031_5649_4557_4552; // "P1VIEWER" (kept: changing it reshuffles every split)

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Opts {
    /// Tile side in source pixels.
    pub tile: u32,
    pub overlap: f32,
    pub jpeg_quality: u8,
    /// Random tiles without any box, per image.
    pub neg_per_image: u32,
    /// Extra crops at random offsets per object (object fully inside).
    pub jitter: u32,
    /// Valid share; split by flight (parent folder).
    pub val_frac: f32,
    /// Selected class ids (`Class::id`), in category order.
    pub classes: Vec<String>,
}

impl Default for Opts {
    fn default() -> Self {
        Opts { tile: 640, overlap: 0.2, jpeg_quality: 95, neg_per_image: 2, jitter: 2, val_frac: 0.15, classes: Vec::new() }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Stats {
    /// Source images that produced tiles.
    pub images: usize,
    /// Tiles per split: train / valid / test.
    pub tiles: [usize; 3],
    /// Annotations (boxes in tiles) per class id, all splits.
    pub per_class: BTreeMap<String, usize>,
    /// Tiles without any box (random + Rejected notes).
    pub negatives: usize,
    /// Addition to the contract: jitter multiplier of under-represented classes (train only; absent = 1).
    #[serde(default)]
    pub oversampled: BTreeMap<String, u32>,
    /// Addition: labels (boxes in the source images) per class id; tells the app how many labels
    /// were added since a model's dataset. Empty in versions made before it existed.
    #[serde(default)]
    pub labels: BTreeMap<String, usize>,
}

/// Export the done images of `files` (`notes::is_done` in `set.name`; see module doc). Only Rect
/// notes with a selected class and `Status::Manual` are labels; `Rejected` notes become
/// hard-negative tiles; Pins and Suggested are ignored (and kept out of the random negatives).
/// A done image without labels ("no defects") gives `neg_per_image` random negative tiles.
/// `out` must be empty, missing or a previous export. `dataset.json` records `fingerprint`.
pub fn export(files: &[PathBuf], set: &LabelSet, opts: &Opts, out: &Path, progress: &dyn Fn(f32), cancel: &AtomicBool) -> io::Result<Stats> {
    export_with(files, set, opts, out, &|p| iiq::decode_any(p).map_err(|e| io::Error::other(format!("{}: {e}", p.display()))), progress, cancel)
}

fn export_with(files: &[PathBuf], set: &LabelSet, opts: &Opts, out: &Path, decode: &Decode, progress: &dyn Fn(f32), cancel: &AtomicBool) -> io::Result<Stats> {
    let done = done_notes(files, &set.name);
    let fp = fp(&done, set, opts);
    let items: Vec<(PathBuf, Labels)> = done.into_iter().map(|(f, n)| (f, labels_of(&n, &opts.classes))).collect();
    run(&items, set, opts, out, &fp, decode, progress, cancel)
}

/// What an export of `files` with `opts` would contain, as a short hash: changes when a done mark,
/// a label (class, box, accepted/rejected) of a done image, the class list or `opts` changes.
/// Compare with `Version::fingerprint` to reuse an export.
pub fn fingerprint(files: &[PathBuf], set: &LabelSet, opts: &Opts) -> String {
    fp(&done_notes(files, &set.name), set, opts)
}

fn done_notes(files: &[PathBuf], project: &str) -> Vec<(PathBuf, Vec<Note>)> {
    let mut v: Vec<_> = files.iter().filter(|f| notes::is_done(f, project)).map(|f| (f.clone(), notes::load(f))).collect();
    v.sort_by(|a, b| a.0.cmp(&b.0));
    v
}

fn fp(done: &[(PathBuf, Vec<Note>)], set: &LabelSet, opts: &Opts) -> String {
    let mut s = serde_json::to_string(&(opts, &set.classes)).unwrap_or_default();
    for (f, n) in done {
        s += &format!("\n{}{:?}", f.display(), labels_of(n, &opts.classes));
    }
    format!("{:016x}", fnv(s.as_bytes()))
}

/// Split (0 train, 1 valid, 2 test) each of `paths` would get in an export of exactly these
/// images: lets the app warn about a class missing from valid before exporting.
pub fn split_of(paths: &[&Path], val_frac: f32) -> Vec<usize> {
    split(paths, val_frac)
}

/// How many more done images (next to the last one) the split needs before it sets any aside
/// for validation; 0 = enough. Same rule as `split` (flights, else blocks of frames).
pub fn done_needed(paths: &[&Path], val_frac: f32) -> usize {
    let dir = paths.last().and_then(|p| p.parent()).unwrap_or(Path::new("")).to_path_buf();
    // ponytail: simulates up to 200 extra frames in the last folder; the split itself is the rule.
    // Not monotonic for 6..=10 images in one folder (6-7 hold out a 1-2 frame remainder, 8-10 none):
    // the answer is the first count that works.
    let extra: Vec<PathBuf> = (0..200).map(|i| dir.join(format!("\u{10FFFF}{i:04}"))).collect();
    (0..=extra.len())
        .find(|&k| {
            let all: Vec<&Path> = paths.iter().copied().chain(extra[..k].iter().map(PathBuf::as_path)).collect();
            split(&all, val_frac).contains(&1)
        })
        .unwrap_or(extra.len())
}

/// A finished export ("dataset version"): `dataset.json` is written last, so a folder without it
/// is incomplete.
#[derive(Clone, Debug, PartialEq)]
pub struct Version {
    pub path: PathBuf,
    pub stats: Stats,
    pub opts: Opts,
    /// Empty for exports made before fingerprints existed.
    pub fingerprint: String,
    /// Size on disk.
    pub bytes: u64,
}

/// Versions directly inside `dir` (`<user_dir>/datasets/<project>/`), newest (name) first.
pub fn versions(dir: &Path) -> Vec<Version> {
    let mut v: Vec<Version> = std::fs::read_dir(dir).into_iter().flatten().filter_map(|e| version(&e.ok()?.path())).filter(|v| !v.path.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.'))).collect(); // .name = import in progress
    v.sort_by(|a, b| b.path.cmp(&a.path));
    v
}

fn version(dir: &Path) -> Option<Version> {
    let m: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.join("dataset.json")).ok()?).ok()?;
    Some(Version {
        path: dir.to_path_buf(),
        stats: serde_json::from_value(m["stats"].clone()).ok()?,
        opts: serde_json::from_value(m["opts"].clone()).unwrap_or_default(),
        fingerprint: m["fingerprint"].as_str().unwrap_or_default().to_string(),
        bytes: du(dir),
    })
}

fn du(p: &Path) -> u64 {
    match std::fs::symlink_metadata(p) {
        Ok(m) if m.is_dir() => std::fs::read_dir(p).into_iter().flatten().flatten().map(|e| du(&e.path())).sum(),
        Ok(m) => m.len(),
        Err(_) => 0,
    }
}

/// Labels of one image, normalised 0..=1 like `Note::pos`.
#[derive(Clone, Debug, Default, PartialEq)]
struct Labels {
    /// (index into `Opts::classes`, [x0, y0, x1, y1]).
    boxes: Vec<(usize, [f32; 4])>,
    /// Rejected notes: one hard-negative tile each, up to `MAX_REJECTED_TILES`.
    rejected: Vec<[f32; 4]>,
    /// Anything else marked: random negatives must not touch it.
    avoid: Vec<[f32; 4]>,
}

fn labels_of(notes: &[Note], classes: &[String]) -> Labels {
    let mut l = Labels::default();
    for n in notes {
        let [a, b, c, d] = n.pos;
        let r = [a.min(c), b.min(d), a.max(c), b.max(d)];
        let class = n.class.as_ref().and_then(|c| classes.iter().position(|x| x == c));
        match (&n.status, n.kind, class) {
            (Status::Rejected, ..) => l.rejected.push(r),
            (Status::Manual, Kind::Rect, Some(i)) if r[2] > r[0] && r[3] > r[1] => l.boxes.push((i, r)),
            _ => l.avoid.push(r),
        }
    }
    l
}

// --- core (decoder injected so tests run on synthetic images) -----------------

type Decode<'a> = dyn Fn(&Path) -> io::Result<iiq::Image> + Sync + 'a;

/// One tile of the output.
struct Rec {
    split: usize,
    file: String,
    w: u32,
    h: u32,
    /// (class index, COCO [x, y, w, h] in tile pixels).
    anns: Vec<(usize, [f32; 4])>,
}

#[allow(clippy::too_many_arguments)] // ponytail: private core; the public entry is `export`
fn run(items: &[(PathBuf, Labels)], set: &LabelSet, opts: &Opts, out: &Path, fingerprint: &str, decode: &Decode, progress: &dyn Fn(f32), cancel: &AtomicBool) -> io::Result<Stats> {
    if opts.classes.is_empty() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "no class selected"));
    }
    if items.is_empty() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "no image is marked done"));
    }
    if opts.tile < 32 || !(0.0..0.9).contains(&opts.overlap) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "bad tile/overlap"));
    }
    prepare_out(out)?;
    let paths: Vec<&Path> = items.iter().map(|(p, _)| p.as_path()).collect();
    let split = split(&paths, opts.val_frac);

    // Class balancing: classes with far fewer train boxes get more jitter crops.
    let mut count = vec![0usize; opts.classes.len()];
    for ((_, l), _) in items.iter().zip(&split).filter(|(_, s)| **s == 0) {
        l.boxes.iter().for_each(|(c, _)| count[*c] += 1);
    }
    let max = count.iter().copied().max().unwrap_or(0);
    let mult: Vec<u32> = count.iter().map(|&n| (max.checked_div(n).unwrap_or(1) as u32).clamp(1, MAX_OVERSAMPLE)).collect();
    let ones = vec![1; mult.len()];

    let next = AtomicUsize::new(0);
    let stop = AtomicBool::new(false);
    let (tx, rx) = mpsc::channel::<io::Result<Vec<Rec>>>();
    let mut recs = Vec::new();
    let mut err = None;
    let mut images = 0;
    std::thread::scope(|s| {
        for _ in 0..DECODERS.min(items.len()) {
            let tx = tx.clone();
            let (next, stop, split, mult, ones) = (&next, &stop, &split, &mult, &ones);
            s.spawn(move || loop {
                let i = next.fetch_add(1, Relaxed);
                if i >= items.len() || stop.load(Relaxed) || cancel.load(Relaxed) {
                    break;
                }
                let m = if split[i] == 0 { mult } else { ones };
                let _ = tx.send(image_tiles(&items[i], split[i], m, opts, out, decode, cancel));
            });
        }
        drop(tx);
        // Progress on this thread: `progress` isn't Sync.
        for (done, r) in rx.into_iter().enumerate() {
            match r {
                Ok(r) => {
                    images += !r.is_empty() as usize;
                    recs.extend(r)
                }
                Err(e) => {
                    stop.store(true, Relaxed);
                    err.get_or_insert(e);
                }
            }
            progress((done + 1) as f32 / items.len() as f32);
        }
    });
    if let Some(e) = err {
        return Err(e);
    }
    if cancel.load(Relaxed) {
        return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
    }

    let mut stats = Stats { images, ..Default::default() };
    for (c, _) in items.iter().flat_map(|(_, l)| &l.boxes) {
        *stats.labels.entry(opts.classes[*c].clone()).or_default() += 1;
    }
    for (c, m) in opts.classes.iter().zip(&mult).filter(|(_, m)| **m > 1) {
        stats.oversampled.insert(c.clone(), *m);
    }
    recs.sort_by(|a, b| a.file.cmp(&b.file));
    let categories = categories(set, opts);
    for (si, name) in SPLITS.iter().enumerate() {
        let (mut images, mut anns) = (Vec::new(), Vec::new());
        for (id, r) in recs.iter().filter(|r| r.split == si).enumerate() {
            images.push(json!({"id": id, "file_name": r.file, "width": r.w, "height": r.h}));
            for (c, b) in &r.anns {
                *stats.per_class.entry(opts.classes[*c].clone()).or_default() += 1;
                anns.push(json!({"id": anns.len(), "image_id": id, "category_id": cat_id(*c), "bbox": b, "area": b[2] * b[3], "iscrowd": 0, "segmentation": []}));
            }
            stats.negatives += r.anns.is_empty() as usize;
        }
        stats.tiles[si] = images.len();
        let coco = json!({"info": {"description": "Rawsight export"}, "licenses": [], "categories": categories, "images": images, "annotations": anns});
        std::fs::write(out.join(name).join("_annotations.coco.json"), serde_json::to_vec(&coco)?)?;
    }
    let meta = json!({"format": 1, "opts": opts, "stats": stats, "label_set": set, "fingerprint": fingerprint});
    std::fs::write(out.join("dataset.json"), serde_json::to_vec_pretty(&meta)?)?;
    Ok(stats)
}

/// COCO category id of class index `i`. Roboflow/RF-DETR convention: id 0 is the
/// dataset's supercategory, classes are 1..=N with `supercategory` = that name.
fn cat_id(i: usize) -> usize {
    i + 1
}

fn categories(set: &LabelSet, opts: &Opts) -> Vec<serde_json::Value> {
    let sup = if set.name.is_empty() { "defects" } else { &set.name };
    let mut v = vec![json!({"id": 0, "name": sup, "supercategory": "none"})];
    for (i, c) in opts.classes.iter().enumerate() {
        let name = set.classes.iter().find(|k| &k.id == c).map_or(c.as_str(), |k| k.name.as_str());
        v.push(json!({"id": cat_id(i), "name": name, "supercategory": sup}));
    }
    v
}

/// Refuse to write into a folder that isn't ours; clear a previous export.
fn prepare_out(out: &Path) -> io::Result<()> {
    if let Ok(mut rd) = std::fs::read_dir(out) {
        if rd.next().is_some() && !out.join("dataset.json").exists() {
            return Err(io::Error::new(io::ErrorKind::AlreadyExists, format!("{} is not empty and not a dataset", out.display())));
        }
    }
    for s in SPLITS {
        let d = out.join(s);
        if d.exists() {
            std::fs::remove_dir_all(&d)?;
        }
        std::fs::create_dir_all(&d)?;
    }
    Ok(())
}

/// Decode, cut and write the tiles of one image.
fn image_tiles((path, labels): &(PathBuf, Labels), split: usize, mult: &[u32], opts: &Opts, out: &Path, decode: &Decode, cancel: &AtomicBool) -> io::Result<Vec<Rec>> {
    use rayon::prelude::*;
    let img = decode(path)?;
    let (w, h) = (img.width, img.height);
    let px = |r: &[f32; 4]| [r[0] * w as f32, r[1] * h as f32, r[2] * w as f32, r[3] * h as f32];
    let l = Labels {
        boxes: labels.boxes.iter().map(|(c, r)| (*c, px(r))).collect(),
        rejected: labels.rejected.iter().map(px).collect(),
        avoid: labels.avoid.iter().map(px).collect(),
    };
    let name = file_stem(path);
    let mut rng = Rng(SEED ^ fnv(name.as_bytes()));
    plan(w, h, &l, mult, opts, &mut rng)
        .into_par_iter()
        .map(|t| {
            if cancel.load(Relaxed) {
                return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
            }
            let file = format!("{name}_{}_{}.jpg", t.x, t.y);
            let buf = crop8(&img, t.x, t.y, t.w, t.h);
            let f = io::BufWriter::new(std::fs::File::create(out.join(SPLITS[split]).join(&file))?);
            image::codecs::jpeg::JpegEncoder::new_with_quality(f, opts.jpeg_quality).encode(&buf, t.w, t.h, image::ExtendedColorType::Rgb8).map_err(io::Error::other)?;
            Ok(Rec { split, file, w: t.w, h: t.h, anns: t.anns })
        })
        .collect()
}

/// `<flight>_<stem>`, filename-safe (stems repeat across flights). Non-IIQ files add their
/// extension: Phase One writes `P0001.IIQ` and `P0001.jpg` side by side.
fn file_stem(p: &Path) -> String {
    let part = |o: Option<&std::ffi::OsStr>| o.map(|s| s.to_string_lossy().chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '-' }).collect::<String>()).unwrap_or_default();
    let ext = if iiq::is_iiq(p) { String::new() } else { format!("-{}", part(p.extension())) };
    format!("{}_{}{ext}", part(p.parent().and_then(|d| d.file_name())), part(p.file_stem()))
}

/// RGB8 crop of a U16 (RAW) or U8 image.
fn crop8(img: &iiq::Image, x: u32, y: u32, w: u32, h: u32) -> Vec<u8> {
    let mut v = Vec::with_capacity((w * h * 3) as usize);
    for row in y..y + h {
        let a = ((row * img.width + x) * 3) as usize;
        let b = a + (w * 3) as usize;
        match &img.pixels {
            iiq::Pixels::U8(p) => v.extend_from_slice(&p[a..b]),
            iiq::Pixels::U16(p) => v.extend(p[a..b].iter().map(|&s| ((s as u32 + 128) / 257) as u8)),
        }
    }
    v
}

// --- tiling -------------------------------------------------------------------

struct Tile {
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    anns: Vec<(usize, [f32; 4])>,
}

/// Tile origins covering `len` with tiles of `t` and step `step`; last one flush with the edge.
fn grid(len: u32, t: u32, step: u32) -> Vec<u32> {
    let mut v: Vec<u32> = (0..len.saturating_sub(t)).step_by(step.max(1) as usize).collect();
    v.push(len.saturating_sub(t));
    v
}

/// Box `b` (pixels) clipped to the tile at (x, y, w, h), in tile coordinates
/// as COCO [x, y, w, h]; None if less than `KEEP` of its area is inside.
fn clip(b: &[f32; 4], x: u32, y: u32, w: u32, h: u32) -> Option<[f32; 4]> {
    let (x, y, w, h) = (x as f32, y as f32, w as f32, h as f32);
    let (x0, y0, x1, y1) = (b[0].max(x), b[1].max(y), b[2].min(x + w), b[3].min(y + h));
    let inter = (x1 - x0).max(0.0) * (y1 - y0).max(0.0);
    let area = (b[2] - b[0]) * (b[3] - b[1]);
    (inter > 0.0 && inter >= KEEP * area).then_some([x0 - x, y0 - y, x1 - x0, y1 - y0])
}

fn overlaps(b: &[f32; 4], x: u32, y: u32, w: u32, h: u32) -> bool {
    // Pins have zero size: count touching as overlapping.
    b[0] <= (x + w) as f32 && b[2] >= x as f32 && b[1] <= (y + h) as f32 && b[3] >= y as f32
}

/// Which tiles to cut from one image (pixel labels). Deterministic for a given `rng`.
fn plan(w: u32, h: u32, l: &Labels, mult: &[u32], opts: &Opts, rng: &mut Rng) -> Vec<Tile> {
    let (tw, th) = (opts.tile.min(w), opts.tile.min(h));
    let step = |t: u32| ((t as f32 * (1.0 - opts.overlap)).round() as u32).max(1);
    let mut seen = HashSet::new();
    let mut tiles = Vec::new();
    let mut add = |x: u32, y: u32, need_box: bool| {
        let anns: Vec<_> = l.boxes.iter().filter_map(|(c, b)| clip(b, x, y, tw, th).map(|r| (*c, r))).collect();
        let new = (!need_box || !anns.is_empty()) && seen.insert((x, y));
        if new {
            tiles.push(Tile { x, y, w: tw, h: th, anns });
        }
        new
    };
    // Every grid tile that keeps a box.
    for &y in &grid(h, th, step(th)) {
        for &x in &grid(w, tw, step(tw)) {
            add(x, y, true);
        }
    }
    // Jitter: object fully inside, random offset.
    let range = |lo: f32, hi: f32, t: u32, len: u32| ((hi.ceil() as i64 - t as i64).max(0) as u32, (lo.floor() as u32).min(len - t));
    for (c, b) in &l.boxes {
        let ((x_lo, x_hi), (y_lo, y_hi)) = (range(b[0], b[2], tw, w), range(b[1], b[3], th, h));
        if x_lo > x_hi || y_lo > y_hi {
            continue; // ponytail: object bigger than a tile gets no jitter crops; grid tiles still cover it
        }
        for _ in 0..opts.jitter * mult[*c] {
            add(rng.range(x_lo, x_hi), rng.range(y_lo, y_hi), true);
        }
    }
    // Hard negatives: a tile centred on each Rejected note, the first `MAX_REJECTED_TILES` in note
    // order (auto-rejected hidden suggestions must not outnumber the positives).
    let mut left = MAX_REJECTED_TILES;
    for r in &l.rejected {
        if left == 0 {
            break;
        }
        let c = |a: f32, b: f32, t: u32, len: u32| (((a + b) / 2.0 - t as f32 / 2.0).max(0.0) as u32).min(len - t);
        left -= add(c(r[0], r[2], tw, w), c(r[1], r[3], th, h), false) as usize;
    }
    // Random negatives: touch no box and nothing else marked.
    let mut left = opts.neg_per_image;
    for _ in 0..opts.neg_per_image * 50 {
        if left == 0 {
            break;
        }
        let (x, y) = (rng.range(0, w - tw), rng.range(0, h - th));
        if !l.boxes.iter().map(|(_, b)| b).chain(&l.avoid).any(|b| overlaps(b, x, y, tw, th)) && add(x, y, false) {
            left -= 1;
        }
    }
    tiles
}

// --- split ----------------------------------------------------------------------

/// Split index (0 train, 1 valid, 2 test) per image, deterministic. Units are
/// flights (parent folder) when there are at least 3, otherwise blocks of
/// contiguous file names (neighbouring frames overlap, so they must not leak
/// across splits). Held-out units are picked smallest first (ties: fixed-seed shuffle), valid then
/// test, until each target is reached, never past `MAX_HELD_OUT` of the images: the rest is train.
fn split(paths: &[&Path], val_frac: f32) -> Vec<usize> {
    let mut idx: Vec<usize> = (0..paths.len()).collect();
    idx.sort_by_key(|&i| paths[i]);
    let mut units: Vec<Vec<usize>> = Vec::new();
    let flights: HashSet<_> = paths.iter().map(|p| p.parent()).collect();
    if flights.len() >= 3 {
        for &i in &idx {
            match units.last_mut() {
                Some(u) if paths[u[0]].parent() == paths[i].parent() => u.push(i),
                _ => units.push(vec![i]),
            }
        }
    } else {
        let block = paths.len().div_ceil(20).max(5); // ≥ 5 frames: overlapping neighbours stay in one split
        units = idx.chunks(block).map(|c| c.to_vec()).collect();
    }
    let mut rng = Rng(SEED);
    for i in (1..units.len()).rev() {
        units.swap(i, rng.range(0, i as u32) as usize);
    }
    units.sort_by_key(Vec::len); // stable: equal sizes keep the shuffled order
    let n = paths.len() as f32;
    let cap = (n * MAX_HELD_OUT).round() as usize;
    let mut out = vec![0; paths.len()];
    let mut taken = vec![false; units.len()];
    let mut held = 0;
    for (s, frac) in [(1, val_frac), (2, TEST_FRAC)] {
        let target = ((n * frac).round() as usize).max(1);
        let mut got = 0;
        for (u, t) in units.iter().zip(&mut taken) {
            if got >= target {
                break;
            }
            if !*t && held + u.len() <= cap {
                (*t, held, got) = (true, held + u.len(), got + u.len());
                u.iter().for_each(|&i| out[i] = s);
            }
        }
    }
    out
}

/// splitmix64: tiny, deterministic, good enough for offsets.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    /// Uniform in lo..=hi.
    fn range(&mut self, lo: u32, hi: u32) -> u32 {
        lo + (self.next() % (hi - lo + 1) as u64) as u32
    }
}

fn fnv(b: &[u8]) -> u64 {
    b.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, c| (h ^ *c as u64).wrapping_mul(0x100_0000_01b3))
}

// --- moving a version between computers --------------------------------------

fn zip_err(e: zip::result::ZipError) -> io::Error {
    io::Error::other(e)
}

/// Pack a version folder into one file (`.rsdataset`, a zip with the folder at its root),
/// leaving its training runs out.
pub fn pack(version: &Path, out: &Path) -> io::Result<()> {
    let name = version.file_name().ok_or_else(|| io::Error::other("no folder name"))?.to_string_lossy().into_owned();
    let part = out.with_extension("part");
    let r = (|| {
        let mut z = zip::ZipWriter::new(std::fs::File::create(&part)?);
        let o = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored).large_file(true);
        let mut dirs = vec![version.to_path_buf()];
        while let Some(d) = dirs.pop() {
            for e in std::fs::read_dir(&d)? {
                let p = e?.path();
                let rel = p.strip_prefix(version).map_err(io::Error::other)?;
                if rel == Path::new("run") {
                    continue;
                }
                if p.is_dir() {
                    dirs.push(p);
                } else {
                    z.start_file(format!("{name}/{}", rel.to_string_lossy().replace('\\', "/")), o).map_err(zip_err)?;
                    io::copy(&mut std::fs::File::open(&p)?, &mut z)?;
                }
            }
        }
        z.finish().map_err(zip_err)?;
        std::fs::rename(&part, out)
    })();
    if r.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    r
}

/// A project name that is safe as one path component (no separators, no `.`/`..`).
fn safe_name(name: &str) -> bool {
    let n = name.trim();
    !n.is_empty() && n != "." && !n.contains("..") && !n.contains(['/', '\\'])
}

/// Unpack a `pack`ed file into `root_of(its project)/<version>`. Returns the project's label set
/// and the new folder. AlreadyExists when that version is here already.
pub fn unpack(file: &Path, root_of: &dyn Fn(&str) -> PathBuf) -> io::Result<(LabelSet, PathBuf)> {
    let bad = || io::Error::new(io::ErrorKind::InvalidData, "not a Rawsight dataset");
    let mut z = zip::ZipArchive::new(std::fs::File::open(file)?).map_err(|_| bad())?;
    let top = z.file_names().find_map(|n| n.strip_suffix("/dataset.json")).filter(|t| !t.is_empty() && !t.starts_with('.') && !t.contains(['/', '\\'])).ok_or_else(bad)?.to_string();
    let meta: serde_json::Value = serde_json::from_reader(z.by_name(&format!("{top}/dataset.json")).map_err(zip_err)?)?;
    let set: LabelSet = serde_json::from_value(meta["label_set"].clone()).map_err(|_| bad())?;
    if !safe_name(&set.name) {
        return Err(io::Error::new(io::ErrorKind::InvalidData, format!("bad project name {:?} in the dataset", set.name)));
    }
    let dest = root_of(&set.name).join(&top);
    if dest.exists() {
        return Err(io::Error::new(io::ErrorKind::AlreadyExists, format!("dataset {top} is already in project {}", set.name)));
    }
    let part = root_of(&set.name).join(format!(".{top}"));
    let _ = std::fs::remove_dir_all(&part);
    let r = (|| {
        for i in 0..z.len() {
            let mut f = z.by_index(i).map_err(zip_err)?;
            // enclosed_name: no absolute paths; plain names only below the top folder (no "..", e.g. `v/../sib/x`)
            let Some(rel) = f.enclosed_name().and_then(|p| p.strip_prefix(&top).ok().map(Path::to_path_buf)) else { continue };
            if f.is_dir() || rel.as_os_str().is_empty() || !rel.components().all(|c| matches!(c, std::path::Component::Normal(_))) {
                continue;
            }
            let p = part.join(rel);
            std::fs::create_dir_all(p.parent().unwrap_or(&part))?;
            io::copy(&mut f, &mut std::fs::File::create(p)?)?;
        }
        std::fs::rename(&part, &dest)
    })();
    if r.is_err() {
        let _ = std::fs::remove_dir_all(&part);
    }
    r.map(|_| (set, dest))
}

#[cfg(test)]
mod tests;
