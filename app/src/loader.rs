//! Background file IO: a small worker pool fed by a priority deque, results
//! sent back over a channel (each one wakes the UI with `request_repaint`).
//! Also the on-disk thumbnail cache and the adjustments sidecars.

use pipeline::gpu::ImageId;
use pipeline::{Adjustments, ExportFormat};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};

pub const THUMB: u32 = 256;
/// Long edge of the "preview" made from non-IIQ files (IIQ has its own 1920 px one).
const PREVIEW_EDGE: u32 = 2560;
const WORKERS: usize = 6;

pub enum Job {
    List { dir: PathBuf, select: Option<PathBuf> },
    Preview(PathBuf),
    Thumb(PathBuf),
    Raw(PathBuf, Tier),
    Export { src: PathBuf, out: PathBuf, fmt: ExportFormat, max_edge: Option<u32>, adj: Adjustments },
    SaveSidecar(PathBuf, Adjustments),
    Trash(PathBuf),
    /// Capture time + size of a folder's files, for the grid's sort and date filter.
    Info(PathBuf, Vec<PathBuf>),
}

/// What the grid sorts and filters by (read in the background, `Job::Info`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Info {
    /// "YYYY:MM:DD HH:MM:SS" (sorts as text): the capture time, else the file's modification time (local).
    pub time: String,
    pub size: u64,
}

/// RAW resolution tier above the embedded preview.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Tier {
    /// Half-size RAW: `iiq::decode_raw_half` / `iiq::arw::decode_half`.
    Half = 0,
    /// `iiq::decode_raw` / full decode of other formats.
    Full = 1,
}

/// Decoded pixels go back to the UI thread, which uploads them (`upload`): wgpu's
/// `Surface::configure` (window resize) panics if another thread submits GPU work meanwhile.
pub struct Loaded {
    pub img: iiq::Image,
    pub meta: iiq::Meta,
    pub adj: Adjustments,
}

#[allow(clippy::large_enum_variant)] // one message per finished job, moved once through the channel: boxing buys nothing
pub enum Done {
    Listed { dir: PathBuf, files: Vec<PathBuf>, select: Option<PathBuf> },
    Preview(PathBuf, Result<Loaded, String>),
    Thumb(PathBuf, Option<egui::TextureHandle>),
    /// Packed for the GPU (`canvas::prepare`); the UI thread `canvas::commit`s it slice by slice.
    Raw(PathBuf, Tier, Result<(crate::canvas::Prepared, egui::Vec2), String>),
    Exported(Result<String, String>),
    Saved(PathBuf, Result<Adjustments, String>),
    Trashed(PathBuf, Result<(), String>),
    Info(PathBuf, Vec<(PathBuf, Info)>),
}

type Queue = Arc<(Mutex<VecDeque<Job>>, Condvar)>;
/// One decode thread with a single latest-wins slot: at most one RAW decoding + one waiting.
type Lane = Arc<(Mutex<Option<Job>>, Condvar)>;

pub struct Loader {
    q: Queue,
    /// RAW decodes, one lane per `Tier`, so a long full decode never holds up a half one.
    lanes: [Lane; 2],
    pub rx: mpsc::Receiver<Done>,
}

impl Loader {
    pub fn new(ctx: egui::Context) -> Self {
        let q: Queue = Arc::default();
        let (tx, rx) = mpsc::channel();
        for i in 0..WORKERS {
            let (q, tx, ctx) = (q.clone(), tx.clone(), ctx.clone());
            std::thread::Builder::new()
                .name(format!("loader{i}"))
                .spawn(move || loop {
                    let job = {
                        let mut g = q.0.lock().unwrap();
                        loop {
                            match g.pop_front() {
                                Some(j) => break j,
                                None => g = q.1.wait(g).unwrap(),
                            }
                        }
                    };
                    if tx.send(run(job, &ctx)).is_err() {
                        return;
                    }
                    ctx.request_repaint();
                })
                .expect("spawn loader");
        }
        let lanes: [Lane; 2] = Default::default();
        for (i, lane) in lanes.iter().enumerate() {
            let (lane, tx, ctx) = (lane.clone(), tx.clone(), ctx.clone());
            std::thread::Builder::new()
                .name(format!("raw{i}"))
                .spawn(move || loop {
                    let job = {
                        let mut g = lane.0.lock().unwrap();
                        loop {
                            match g.take() {
                                Some(j) => break j,
                                None => g = lane.1.wait(g).unwrap(),
                            }
                        }
                    };
                    if tx.send(run(job, &ctx)).is_err() {
                        return;
                    }
                    ctx.request_repaint();
                })
                .expect("spawn raw lane");
        }
        Loader { q, lanes, rx }
    }

    /// Queue a RAW decode on its tier's lane, replacing a job still waiting there (returned, never run).
    pub fn push_raw(&self, p: PathBuf, tier: Tier) -> Option<PathBuf> {
        let lane = &self.lanes[tier as usize];
        let old = lane.0.lock().unwrap().replace(Job::Raw(p, tier));
        lane.1.notify_one();
        match old {
            Some(Job::Raw(p, _)) => Some(p),
            _ => None,
        }
    }

    pub fn push(&self, job: Job, urgent: bool) {
        let mut g = self.q.0.lock().unwrap();
        if urgent {
            g.push_front(job)
        } else {
            g.push_back(job)
        }
        self.q.1.notify_one();
    }

    /// Drop queued jobs for which `keep` is false; returns the dropped ones.
    pub fn retain(&self, mut keep: impl FnMut(&Job) -> bool) -> Vec<Job> {
        let mut g = self.q.0.lock().unwrap();
        let (k, d): (VecDeque<Job>, VecDeque<Job>) = g.drain(..).partition(|j| keep(j));
        *g = k;
        d.into()
    }
}

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

pub fn new_id() -> ImageId {
    ImageId(NEXT_ID.fetch_add(1, Ordering::Relaxed))
}

/// UI thread only (see `Loaded`): previews, small enough to upload in one go.
pub fn upload(img: &iiq::Image) -> (ImageId, egui::Vec2) {
    let id = new_id();
    let t = std::time::Instant::now();
    crate::canvas::upload(id, img);
    if timing() && img.width > 4000 {
        eprintln!("TIMING upload {}x{}: {:.0} ms (UI thread)", img.width, img.height, t.elapsed().as_secs_f64() * 1e3);
    }
    (id, egui::vec2(img.width as f32, img.height as f32))
}

fn run(job: Job, ctx: &egui::Context) -> Done {
    match job {
        Job::List { dir, select } => Done::Listed { files: list_dir(&dir), dir, select },
        Job::Preview(p) => {
            let r = load(&p, false).map(|(img, meta)| Loaded { img, meta, adj: read_sidecar(&p).unwrap_or_default() });
            Done::Preview(p, r)
        }
        Job::Raw(p, tier) => {
            let t0 = std::time::Instant::now();
            if timing() && is_iiq(&p) && std::env::var_os("RAWSIGHT_PAGEIN").is_none_or(|v| v != "0") {
                page_in(&p);
            }
            let t_read = t0.elapsed();
            let img = match tier {
                Tier::Half if is_iiq(&p) => iiq::decode_raw_half(&p).map_err(|e| e.to_string()),
                Tier::Half if iiq::is_arw(&p) => iiq::arw::decode_half(&p).map_err(|e| e.to_string()),
                Tier::Half => Err("half-res is RAW only".into()),
                Tier::Full => load(&p, true).map(|(img, _)| img),
            };
            let t_dec = t0.elapsed();
            let r = img.and_then(|img| {
                let size = egui::vec2(img.width as f32, img.height as f32);
                crate::canvas::prepare(&img).map(|prep| (prep, size)).ok_or_else(|| "no GPU renderer".to_string())
            }); // decoded pixels dropped here: they now live in GPU staging
            if timing() {
                let ms = |d: std::time::Duration| d.as_secs_f64() * 1e3;
                let name = p.file_name().unwrap_or_default().to_string_lossy();
                eprintln!(
                    "TIMING {tier:?} {name}: read {:.0} ms, decode {:.0} ms, prepare {:.0} ms",
                    ms(t_read),
                    ms(t_dec - t_read),
                    ms(t0.elapsed() - t_dec)
                );
            }
            Done::Raw(p, tier, r)
        }
        Job::Thumb(p) => {
            let t = thumb(&p).map(|rgb| {
                let ci = egui::ColorImage::from_rgb([rgb.width() as usize, rgb.height() as usize], rgb.as_raw());
                ctx.load_texture(format!("thumb:{}", p.display()), ci, egui::TextureOptions::LINEAR)
            });
            Done::Thumb(p, t)
        }
        Job::Export { src, out, fmt, max_edge, adj } => Done::Exported((|| {
            let (img, note) = match load(&src, true) {
                Ok((img, _)) => (img, ""),
                Err(_) => (load(&src, false)?.0, " (from the preview: full resolution not available)"),
            };
            pipeline::export(&img, &adj, &out, fmt, max_edge)?;
            Ok(format!("Exported {}{note}", out.display()))
        })()),
        Job::SaveSidecar(p, adj) => Done::Saved(p.clone(), save_sidecar(&p, &adj).map(|_| adj)),
        Job::Trash(p) => Done::Trashed(p.clone(), trash::delete(&p).map_err(|e| e.to_string())),
        Job::Info(dir, files) => Done::Info(dir, files.into_iter().map(|p| {
            let i = info(&p);
            (p, i)
        }).collect()),
    }
}

/// Capture time from the metadata (headers only), else the file's modification time.
fn info(p: &Path) -> Info {
    let md = std::fs::metadata(p).ok();
    let exif = iiq::meta_any(p).ok().and_then(|m| m.datetime).map(|d| d.chars().take(19).collect::<String>()).filter(|d| d.len() == 19);
    let mtime = || md.as_ref()?.modified().ok().map(|t| chrono::DateTime::<chrono::Local>::from(t).format("%Y:%m:%d %H:%M:%S").to_string());
    Info { time: exif.or_else(mtime).unwrap_or_default(), size: md.map_or(0, |m| m.len()) }
}

/// `RAWSIGHT_TIMING=1`: log RAW read/decode/upload/first-paint times to stderr.
pub fn timing() -> bool {
    static T: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *T.get_or_init(|| std::env::var_os("RAWSIGHT_TIMING").is_some_and(|v| v != "0"))
}

/// Timing only: read the file sequentially so "read" (page-in) and "decode" are measured apart.
fn page_in(p: &Path) {
    use std::io::Read;
    let mut buf = vec![0u8; 4 << 20];
    if let Ok(mut f) = std::fs::File::open(p) {
        while f.read(&mut buf).is_ok_and(|n| n > 0) {}
    }
}

pub use iiq::is_iiq;
pub fn is_supported(p: &Path) -> bool {
    p.extension().is_some_and(|e| iiq::EXTENSIONS.contains(&e.to_string_lossy().to_ascii_lowercase().as_str()))
}

/// Supported images in `dir`, sorted by name (case-insensitive).
pub fn list_dir(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.is_file() && is_supported(p) && !p.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.')))
                .collect()
        })
        .unwrap_or_default();
    v.sort_by_key(|p| p.file_name().map(|n| n.to_string_lossy().to_lowercase()));
    v
}

/// `full`: `iiq::decode_any` (full-res RAW / full decode); else `iiq::preview_any` (IIQ's embedded
/// preview, others shrunk to `PREVIEW_EDGE`). Same decoder, same orientation as training and Find.
fn load(p: &Path, full: bool) -> Result<(iiq::Image, iiq::Meta), String> {
    let img = if full { iiq::decode_any(p) } else { iiq::preview_any(p, PREVIEW_EDGE) }.map_err(|e| e.to_string())?;
    let meta = match (full, is_iiq(p)) {
        (true, _) => iiq::Meta::default(),
        (false, true) => iiq::read_meta(p).map_err(|e| e.to_string())?,
        (false, false) => iiq::meta_any(p).map_err(|e| e.to_string())?,
    };
    Ok((img, meta))
}

fn thumb(p: &Path) -> Option<image::RgbImage> {
    let md = std::fs::metadata(p).ok()?;
    let mtime = md.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
    // "|o": non-IIQ thumbs made before EXIF orientation was applied are stale.
    let key = fnv(format!("{}|{mtime}|{}{}", abs(p).display(), md.len(), if is_iiq(p) { "" } else { "|o" }).as_bytes());
    let file = iiq::user_dir(true).join("thumbs").join(format!("{key:016x}.jpg"));
    if let Ok(i) = image::open(&file) {
        return Some(i.into_rgb8());
    }
    let (img, _) = load(p, false).ok()?;
    let iiq::Pixels::U8(px) = img.pixels else { return None };
    let src = image::RgbImage::from_raw(img.width, img.height, px)?;
    let s = THUMB as f32 / img.width.max(img.height) as f32;
    let t = image::imageops::thumbnail(&src, (img.width as f32 * s).round() as u32, (img.height as f32 * s).round() as u32);
    let _ = std::fs::create_dir_all(file.parent()?);
    if let Ok(f) = std::fs::File::create(&file) {
        let _ = t.write_with_encoder(image::codecs::jpeg::JpegEncoder::new_with_quality(std::io::BufWriter::new(f), 85));
    }
    Some(t)
}

// --- sidecars -------------------------------------------------------------

#[derive(serde::Serialize, serde::Deserialize)]
struct Sidecar {
    path: PathBuf,
    adjustments: Adjustments,
}

fn sidecar_file(p: &Path) -> PathBuf {
    let key = fnv(abs(p).to_string_lossy().as_bytes());
    iiq::user_dir(false).join("sidecars").join(format!("{key:016x}.json"))
}

fn read_sidecar(p: &Path) -> Option<Adjustments> {
    let s: Sidecar = serde_json::from_slice(&std::fs::read(sidecar_file(p)).ok()?).ok()?;
    Some(s.adjustments)
}

/// Identity adjustments delete the sidecar. Written via tmp + rename so a crash never leaves half a file.
fn save_sidecar(p: &Path, adj: &Adjustments) -> Result<(), String> {
    let f = sidecar_file(p);
    if adj.is_identity() {
        return match std::fs::remove_file(&f) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
            _ => Ok(()),
        };
    }
    std::fs::create_dir_all(f.parent().unwrap()).map_err(|e| e.to_string())?;
    let json = serde_json::to_vec_pretty(&Sidecar { path: abs(p), adjustments: adj.clone() }).map_err(|e| e.to_string())?;
    let tmp = f.with_extension("tmp");
    std::fs::write(&tmp, json).and_then(|_| std::fs::rename(&tmp, &f)).map_err(|e| e.to_string())
}

fn abs(p: &Path) -> PathBuf {
    std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
}

/// FNV-1a 64: stable across Rust versions (unlike `DefaultHasher`), so cache/sidecar names never change.
fn fnv(b: &[u8]) -> u64 {
    b.iter().fold(0xcbf2_9ce4_8422_2325, |h, &c| (h ^ c as u64).wrapping_mul(0x100_0000_01b3))
}

#[cfg(test)]
mod tests {
    #[test]
    fn fnv_is_stable() {
        assert_eq!(super::fnv(b""), 0xcbf29ce484222325);
        assert_eq!(super::fnv(b"a"), 0xaf63dc4c8601ec8c);
    }

    #[test]
    fn sidecar_roundtrip() {
        let home = std::env::temp_dir().join(format!("p1v-test-{}", std::process::id()));
        std::env::set_var("HOME", &home); // same temp HOME as the other tests (APPDATA: same on Windows)
        std::env::set_var("APPDATA", &home);
        let img = std::path::Path::new("/nonexistent/a.IIQ");
        let adj = pipeline::Adjustments { exposure: 1.5, ..Default::default() };
        super::save_sidecar(img, &adj).unwrap();
        assert_eq!(super::read_sidecar(img), Some(adj));
        super::save_sidecar(img, &Default::default()).unwrap(); // identity deletes
        assert_eq!(super::read_sidecar(img), None);
        // only its own folder: other tests use this HOME at the same time
        let _ = std::fs::remove_dir_all(iiq::user_dir(false).join("sidecars"));
    }
}
