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
const EXTS: [&str; 6] = ["iiq", "jpg", "jpeg", "tif", "tiff", "png"];

pub enum Job {
    List { dir: PathBuf, select: Option<PathBuf> },
    Preview(PathBuf),
    Thumb(PathBuf),
    Raw(PathBuf),
    Export { src: PathBuf, out: PathBuf, fmt: ExportFormat, max_edge: Option<u32>, adj: Adjustments },
    SaveSidecar(PathBuf, Adjustments),
    Trash(PathBuf),
}

pub struct Loaded {
    pub id: ImageId,
    pub size: egui::Vec2,
    pub meta: iiq::Meta,
    pub adj: Adjustments,
}

pub enum Done {
    Listed { dir: PathBuf, files: Vec<PathBuf>, select: Option<PathBuf> },
    Preview(PathBuf, Result<Loaded, String>),
    Thumb(PathBuf, Option<egui::TextureHandle>),
    Raw(PathBuf, Result<(ImageId, egui::Vec2), String>),
    Exported(Result<String, String>),
    Saved(PathBuf, Result<Adjustments, String>),
    Trashed(PathBuf, Result<(), String>),
}

type Queue = Arc<(Mutex<VecDeque<Job>>, Condvar)>;

pub struct Loader {
    q: Queue,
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
        Loader { q, rx }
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
fn next_id() -> ImageId {
    ImageId(NEXT_ID.fetch_add(1, Ordering::Relaxed))
}

fn run(job: Job, ctx: &egui::Context) -> Done {
    match job {
        Job::List { dir, select } => Done::Listed { files: list_dir(&dir), dir, select },
        Job::Preview(p) => {
            let r = load(&p, false).map(|(img, meta)| {
                let id = next_id();
                crate::canvas::upload(id, &img);
                Loaded { id, size: egui::vec2(img.width as f32, img.height as f32), meta, adj: read_sidecar(&p).unwrap_or_default() }
            });
            Done::Preview(p, r)
        }
        Job::Raw(p) => {
            let r = load(&p, true).map(|(img, _)| {
                let id = next_id();
                crate::canvas::upload(id, &img);
                (id, egui::vec2(img.width as f32, img.height as f32))
            });
            Done::Raw(p, r)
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
                Err(_) => (load(&src, false)?.0, " (from embedded preview: full RAW not available yet)"),
            };
            pipeline::export(&img, &adj, &out, fmt, max_edge)?;
            Ok(format!("Exported {}{note}", out.display()))
        })()),
        Job::SaveSidecar(p, adj) => Done::Saved(p.clone(), save_sidecar(&p, &adj).map(|_| adj)),
        Job::Trash(p) => Done::Trashed(p.clone(), trash::delete(&p).map_err(|e| e.to_string())),
    }
}

pub fn is_iiq(p: &Path) -> bool {
    ext(p) == "iiq"
}
fn ext(p: &Path) -> String {
    p.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default()
}
pub fn is_supported(p: &Path) -> bool {
    EXTS.contains(&ext(p).as_str())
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

/// `full`: full-resolution RAW (IIQ) / full decode (others); else the fast preview.
fn load(p: &Path, full: bool) -> Result<(iiq::Image, iiq::Meta), String> {
    if is_iiq(p) {
        let img = if full { iiq::decode_raw(p) } else { iiq::read_preview(p) }.map_err(|e| e.to_string())?;
        let meta = if full { iiq::Meta::default() } else { iiq::read_meta(p).map_err(|e| e.to_string())? };
        return Ok((img, meta));
    }
    let dynimg = image::open(p).map_err(|e| e.to_string())?;
    let meta = iiq::Meta {
        width: dynimg.width(),
        height: dynimg.height(),
        file_size: std::fs::metadata(p).map(|m| m.len()).unwrap_or(0),
        ..Default::default()
    };
    let dynimg = if !full && dynimg.width().max(dynimg.height()) > PREVIEW_EDGE { dynimg.thumbnail(PREVIEW_EDGE, PREVIEW_EDGE) } else { dynimg };
    let rgb = dynimg.into_rgb8();
    Ok((iiq::Image { width: rgb.width(), height: rgb.height(), pixels: iiq::Pixels::U8(rgb.into_raw()) }, meta))
}

fn thumb(p: &Path) -> Option<image::RgbImage> {
    let md = std::fs::metadata(p).ok()?;
    let mtime = md.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
    let key = fnv(format!("{}|{mtime}|{}", abs(p).display(), md.len()).as_bytes());
    let file = home().join("Library/Caches/P1Viewer/thumbs").join(format!("{key:016x}.jpg"));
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
    home().join("Library/Application Support/P1Viewer/sidecars").join(format!("{key:016x}.json"))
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

pub fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| "/tmp".into())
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
        std::env::set_var("HOME", &home); // only test touching HOME
        let img = std::path::Path::new("/nonexistent/a.IIQ");
        let adj = pipeline::Adjustments { exposure: 1.5, ..Default::default() };
        super::save_sidecar(img, &adj).unwrap();
        assert_eq!(super::read_sidecar(img), Some(adj));
        super::save_sidecar(img, &Default::default()).unwrap(); // identity deletes
        assert_eq!(super::read_sidecar(img), None);
        let _ = std::fs::remove_dir_all(home);
    }
}
