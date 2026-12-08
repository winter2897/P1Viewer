//! Runs a `.rsmodel` (ONNX) over full-res images, tile by tile. Contract: PLAN.md §9.2.
//!
//! Model contract (RF-DETR ONNX export): input `[N, 3, R, R]` f32 RGB, `[0,1]` then
//! ImageNet mean/std; outputs `dets` `[N, Q, 4]` normalised cxcywh and `labels`
//! `[N, Q, C]` logits (sigmoid, no NMS). Class `i` reads logit column `meta.classes[i].logit`
//! (default `i`); other columns and classes with an empty `id` are ignored.

use std::io::{self, Read};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use ort::session::{builder::AutoDevicePolicy, Session};
use ort::value::Tensor;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

/// `meta.json` of a `.rsmodel`.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Meta {
    pub format: u32,
    pub arch: String,
    /// Model input size (px). The ONNX input shape wins when it is static.
    pub resolution: u32,
    /// Tile size (px of the source image) and overlap: same as the dataset.
    pub tile: u32,
    pub overlap: f32,
    /// Training settings (0 = a model made before they were recorded).
    pub epochs: u32,
    pub batch: u32,
    pub classes: Vec<MetaClass>,
    pub metrics: Metrics,
    pub project: String,
    pub trained_at: String,
    pub dataset: serde_json::Value,
    pub app_version: String,
    /// "coco" (RF-DETR's base weights) or the file name of the model training started from.
    pub start_from: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct MetaClass {
    pub id: String,
    pub name: String,
    pub color: [u8; 4],
    /// Column of this class in the ONNX `labels` output (ai-train writes `i`: rfdetr drops the
    /// supercategory). Missing = list position.
    pub logit: Option<usize>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Metrics {
    pub map50: f32,
    pub map50_95: f32,
    /// Class id → mAP50.
    pub per_class: std::collections::BTreeMap<String, f32>,
}

/// `meta.json` of a `.rsmodel` only, without loading the network (for model lists).
pub fn read_meta(file: &Path) -> io::Result<Meta> {
    serde_json::from_slice(&read_entry(file, "meta.json")?).map_err(err)
}

fn read_entry(file: &Path, name: &str) -> io::Result<Vec<u8>> {
    let mut zip = zip::ZipArchive::new(std::fs::File::open(file)?).map_err(err)?;
    let mut f = zip.by_name(name).map_err(|e| err(format!("{name}: {e}")))?;
    let mut v = Vec::with_capacity(f.size() as usize);
    f.read_to_end(&mut v)?;
    Ok(v)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Detection {
    /// `MetaClass::id`.
    pub class: String,
    pub score: f32,
    /// `[x0, y0, x1, y1]` normalised to the source image, like `Note.pos`.
    pub pos: [f32; 4],
}

pub struct Model {
    pub meta: Meta,
    /// Execution provider in use: "CoreML" | "DirectML" | "CPU".
    pub provider: String,
    // ponytail: one session behind a lock (ORT parallelises inside a run); a session per
    // thread only pays off on CPU and costs a model copy each.
    session: Mutex<Session>,
    input: String,
    outputs: [String; 2], // dets, labels
    res: u32,
    batch: usize,
}

// The app shares one loaded model with background threads.
const _: () = {
    const fn send_sync<T: Send + Sync>() {}
    send_sync::<Model>()
};

const MEAN: [f32; 3] = [0.485, 0.456, 0.406];
const STD: [f32; 3] = [0.229, 0.224, 0.225];
const IOU: f32 = 0.5;
/// A box this close to an inner tile edge (fraction of the tile) counts as cut.
const EDGE: f32 = 0.01;
/// A cut box this much inside a kept box of the same class is its partial duplicate.
const CONTAINED: f32 = 0.6;
/// Query/class pairs kept per tile before merging (RF-DETR's `num_select`).
const PER_TILE: usize = 300;

fn err(e: impl std::fmt::Display) -> io::Error {
    io::Error::other(e.to_string())
}

impl Model {
    /// Opens a `.rsmodel`. Set `RAWSIGHT_DETECT_CPU=1` to skip the GPU/NPU provider.
    pub fn load(file: &Path) -> io::Result<Model> {
        let meta = read_meta(file)?;
        let onnx = read_entry(file, "model.onnx")?;
        if meta.tile < 32 || !(0.0..0.9).contains(&meta.overlap) || meta.classes.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "meta.json: bad tile/overlap/classes",
            ));
        }

        let cpu_only = std::env::var_os("RAWSIGHT_DETECT_CPU").is_some_and(|v| v != "0");
        // Accelerator first; if it can't take the model, plain CPU.
        let (session, provider) = match if cpu_only { None } else { accelerated(&onnx) } {
            Some(Ok(s)) => s,
            r => {
                if let Some(Err(e)) = r {
                    eprintln!("detect: accelerator unavailable, using CPU: {e}");
                }
                (builder()?.commit_from_memory(&onnx).map_err(err)?, "CPU")
            }
        };

        let input = &session.inputs()[0];
        let dims = input
            .dtype()
            .tensor_shape()
            .map(|s| s.to_vec())
            .unwrap_or_default();
        if dims.len() != 4 || dims[1] != 3 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("model input {dims:?}, want [N,3,R,R]"),
            ));
        }
        let res = if dims[3] > 0 {
            dims[3] as u32
        } else {
            meta.resolution
        };
        let names: Vec<String> = session
            .outputs()
            .iter()
            .map(|o| o.name().to_string())
            .collect();
        let pick = |key: &str, i: usize| {
            names
                .iter()
                .find(|n| n.contains(key))
                .or(names.get(i))
                .cloned()
        };
        let (Some(dets), Some(labels)) = (pick("dets", 0), pick("labels", 1)) else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "model needs `dets` and `labels` outputs",
            ));
        };
        Ok(Model {
            input: input.name().to_string(),
            outputs: [dets, labels],
            // Dynamic batch axis: 4 tiles a run (ponytail: not tuned per device).
            batch: if dims[0] > 0 { dims[0] as usize } else { 4 },
            res,
            meta,
            provider: provider.to_string(),
            session: Mutex::new(session),
        })
    }

    /// Detections on the full-res image, merged across tiles, best first.
    pub fn detect(
        &self,
        img: &iiq::Image,
        min_score: f32,
        progress: &dyn Fn(f32),
        cancel: &AtomicBool,
    ) -> io::Result<Vec<Detection>> {
        let tiles = tiles(img.width, img.height, self.meta.tile, self.meta.overlap);
        let r = self.res as usize;
        let mut found = Vec::new();
        for (i, chunk) in tiles.chunks(self.batch).enumerate() {
            if cancel.load(Ordering::Relaxed) {
                return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
            }
            // A static batch axis gets a zero-padded last batch.
            let mut input = vec![0f32; self.batch * 3 * r * r];
            input
                .par_chunks_mut(3 * r * r)
                .zip(chunk)
                .for_each(|(dst, t)| prepare(img, t, self.res, dst));
            let tensor = Tensor::from_array(([self.batch, 3, r, r], input)).map_err(err)?;
            let mut session = self.session.lock().unwrap_or_else(|p| p.into_inner());
            let out = session
                .run(ort::inputs![self.input.as_str() => tensor])
                .map_err(err)?;
            let (ds, boxes) = out[self.outputs[0].as_str()]
                .try_extract_tensor::<f32>()
                .map_err(err)?;
            let (ls, logits) = out[self.outputs[1].as_str()]
                .try_extract_tensor::<f32>()
                .map_err(err)?;
            let (q, c) = (ds[1] as usize, ls[2] as usize);
            for (b, t) in chunk.iter().enumerate() {
                let bx = &boxes[b * q * 4..(b + 1) * q * 4];
                let lg = &logits[b * q * c..(b + 1) * q * c];
                found.extend(decode(
                    bx,
                    lg,
                    c,
                    &self.meta.classes,
                    min_score,
                    t,
                    img.width,
                    img.height,
                ));
            }
            progress(((i + 1) * self.batch).min(tiles.len()) as f32 / tiles.len() as f32);
        }
        Ok(merge(found))
    }
}

fn builder() -> io::Result<ort::session::builder::SessionBuilder> {
    // One ORT environment per process, shared by every model load.
    static ENV: std::sync::OnceLock<ort::environment::Environment> = std::sync::OnceLock::new();
    let env = match ENV.get() {
        Some(e) => e,
        None => {
            let e = ort::init().with_name("rawsight").build().map_err(err)?;
            ENV.get_or_init(|| e)
        }
    };
    // ort defaults to auto device selection (CoreML/NPU on a Mac); providers are chosen explicitly here.
    Session::builder(env)
        .and_then(|b| {
            b.with_auto_device(AutoDevicePolicy::PreferCPU)
                .map_err(Into::into)
        })
        .map_err(err)
}

/// Session on the platform's accelerator, or None when this build has none.
fn accelerated(onnx: &[u8]) -> Option<io::Result<(Session, &'static str)>> {
    #[cfg(target_os = "macos")]
    {
        use ort::ep::coreml::{ComputeUnits, ModelFormat};
        use std::hash::{Hash, Hasher};
        // Compiling for CoreML takes 20–40 s, so keep the compiled model. ORT's own cache key
        // ignores weights (a retrained model has the same graph), hence one folder per ONNX hash.
        // ponytail: old folders are never pruned (~model size each); prune when models pile up.
        let mut h = std::collections::hash_map::DefaultHasher::new();
        onnx.hash(&mut h);
        let cache = iiq::user_dir(true)
            .join("coreml")
            .join(format!("{:016x}", h.finish()));
        let _ = std::fs::create_dir_all(&cache);
        // MLProgram on the GPU: 15–20 ms per 576² tile on an M4 Max; NeuralNetwork and the
        // Neural Engine are 5–10× slower for this model. Needs a static input shape.
        let ep = ort::ep::CoreML::default()
            .with_model_format(ModelFormat::MLProgram)
            .with_compute_units(ComputeUnits::CPUAndGPU)
            .with_model_cache_dir(cache.display())
            .build()
            .error_on_failure();
        Some((|| {
            let mut b = builder()?.with_execution_providers([ep]).map_err(err)?;
            Ok((b.commit_from_memory(onnx).map_err(err)?, "CoreML"))
        })())
    }
    #[cfg(windows)]
    {
        // DirectML wants no memory pattern and sequential execution.
        let ep = ort::ep::DirectML::default().build().error_on_failure();
        Some((|| {
            let mut b = builder()?
                .with_memory_pattern(false)
                .and_then(|b| b.with_parallel_execution(false))
                .and_then(|b| b.with_execution_providers([ep]))
                .map_err(err)?;
            Ok((b.commit_from_memory(onnx).map_err(err)?, "DirectML"))
        })())
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = onnx;
        None
    }
}

/// A tile of the source image, in source pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Tile {
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    /// Which sides are inside the image (left, top, right, bottom): boxes there may be cut.
    inner: [bool; 4],
}

/// Same grid as `dataset` (PLAN §9.2): step = round(tile·(1−overlap)), last tile flush with the edge.
fn grid(len: u32, t: u32, step: u32) -> Vec<u32> {
    let mut v: Vec<u32> = (0..len.saturating_sub(t))
        .step_by(step.max(1) as usize)
        .collect();
    v.push(len.saturating_sub(t));
    v
}

fn tiles(w: u32, h: u32, tile: u32, overlap: f32) -> Vec<Tile> {
    let (tw, th) = (tile.min(w), tile.min(h));
    let step = |t: u32| ((t as f32 * (1.0 - overlap)).round() as u32).max(1);
    let mut v = Vec::new();
    for &y in &grid(h, th, step(th)) {
        for &x in &grid(w, tw, step(tw)) {
            v.push(Tile {
                x,
                y,
                w: tw,
                h: th,
                inner: [x > 0, y > 0, x + tw < w, y + th < h],
            });
        }
    }
    v
}

/// Tile → `[3, r, r]` NCHW, bilinear with half-pixel centres and no antialias
/// (as `RFDETR.predict`), then ImageNet mean/std.
fn prepare(img: &iiq::Image, t: &Tile, r: u32, dst: &mut [f32]) {
    let r = r as usize;
    let px = |x: usize, y: usize, c: usize| -> f32 {
        let i = ((t.y as usize + y) * img.width as usize + t.x as usize + x) * 3 + c;
        match &img.pixels {
            iiq::Pixels::U8(p) => p[i] as f32 / 255.0,
            iiq::Pixels::U16(p) => p[i] as f32 / 65535.0,
        }
    };
    // Source sample positions and weights per output column / row.
    let axis = |n: u32| -> Vec<(usize, usize, f32)> {
        let s = n as f32 / r as f32;
        (0..r)
            .map(|o| {
                let f = ((o as f32 + 0.5) * s - 0.5).max(0.0);
                let i0 = (f as usize).min(n as usize - 1);
                (i0, (i0 + 1).min(n as usize - 1), f - i0 as f32)
            })
            .collect()
    };
    let (xs, ys) = (axis(t.w), axis(t.h));
    let plane = r * r;
    for (oy, &(y0, y1, fy)) in ys.iter().enumerate() {
        for (ox, &(x0, x1, fx)) in xs.iter().enumerate() {
            for c in 0..3 {
                let top = px(x0, y0, c) * (1.0 - fx) + px(x1, y0, c) * fx;
                let bot = px(x0, y1, c) * (1.0 - fx) + px(x1, y1, c) * fx;
                dst[c * plane + oy * r + ox] = (top * (1.0 - fy) + bot * fy - MEAN[c]) / STD[c];
            }
        }
    }
}

/// One tile's raw outputs → detections in normalised source coordinates.
struct Raw {
    class: usize,
    score: f32,
    pos: [f32; 4],
    cut: bool,
}

#[allow(clippy::too_many_arguments)]
fn decode(
    boxes: &[f32],
    logits: &[f32],
    c: usize,
    classes: &[MetaClass],
    min: f32,
    t: &Tile,
    w: u32,
    h: u32,
) -> Vec<(String, Raw)> {
    let mut v: Vec<(usize, usize, f32)> = Vec::new(); // query, class, score
    for (q, row) in logits.chunks_exact(c).enumerate() {
        // A box lying outside its tile clamps to zero area on the edge: never a detection.
        let b = &boxes[q * 4..q * 4 + 4];
        let span = |c: f32, s: f32| (c + s / 2.0).clamp(0.0, 1.0) - (c - s / 2.0).clamp(0.0, 1.0);
        if span(b[0], b[2]) <= 1e-4 || span(b[1], b[3]) <= 1e-4 {
            continue;
        }
        for (k, cl) in classes.iter().enumerate() {
            let Some(&l) = row.get(cl.logit.unwrap_or(k)) else { continue };
            let s = 1.0 / (1.0 + (-l).exp());
            if s >= min && !cl.id.is_empty() {
                v.push((q, k, s));
            }
        }
    }
    v.sort_by(|a, b| b.2.total_cmp(&a.2));
    v.truncate(PER_TILE);
    v.into_iter()
        .map(|(q, k, score)| {
            let b = &boxes[q * 4..q * 4 + 4];
            // Tile-normalised xyxy, clamped to the tile.
            let tb = [
                b[0] - b[2] / 2.0,
                b[1] - b[3] / 2.0,
                b[0] + b[2] / 2.0,
                b[1] + b[3] / 2.0,
            ]
            .map(|x| x.clamp(0.0, 1.0));
            let cut = (t.inner[0] && tb[0] < EDGE)
                || (t.inner[1] && tb[1] < EDGE)
                || (t.inner[2] && tb[2] > 1.0 - EDGE)
                || (t.inner[3] && tb[3] > 1.0 - EDGE);
            let (sx, sy) = (t.w as f32 / w as f32, t.h as f32 / h as f32);
            let (ox, oy) = (t.x as f32 / w as f32, t.y as f32 / h as f32);
            let pos = [
                ox + tb[0] * sx,
                oy + tb[1] * sy,
                ox + tb[2] * sx,
                oy + tb[3] * sy,
            ];
            (
                classes[k].id.clone(),
                Raw {
                    class: k,
                    score,
                    pos,
                    cut,
                },
            )
        })
        .collect()
}

fn area(b: &[f32; 4]) -> f32 {
    (b[2] - b[0]).max(0.0) * (b[3] - b[1]).max(0.0)
}

fn inter(a: &[f32; 4], b: &[f32; 4]) -> f32 {
    area(&[
        a[0].max(b[0]),
        a[1].max(b[1]),
        a[2].min(b[2]),
        a[3].min(b[3]),
    ])
}

/// Class-wise greedy NMS over all tiles. Whole boxes go before boxes cut by an inner
/// tile edge, and a cut box mostly inside a kept one is dropped even below the IoU.
// ponytail: O(n²) per class; fine for the few hundred boxes min_score leaves. An object
// bigger than the tile overlap is cut in every tile and stays a partial box (fuse cut boxes if that matters).
fn merge(mut found: Vec<(String, Raw)>) -> Vec<Detection> {
    found.sort_by(|a, b| a.1.cut.cmp(&b.1.cut).then(b.1.score.total_cmp(&a.1.score)));
    let mut kept: Vec<(String, Raw)> = Vec::new();
    for (id, d) in found {
        let dup = kept.iter().any(|(_, k)| {
            k.class == d.class && {
                let i = inter(&k.pos, &d.pos);
                i > IOU * (area(&k.pos) + area(&d.pos) - i)
                    || (d.cut && i > CONTAINED * area(&d.pos))
            }
        });
        if !dup {
            kept.push((id, d));
        }
    }
    let mut out: Vec<Detection> = kept
        .into_iter()
        .map(|(class, d)| Detection {
            class,
            score: d.score,
            pos: d.pos,
        })
        .collect();
    out.sort_by(|a, b| b.score.total_cmp(&a.score));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw(class: usize, score: f32, pos: [f32; 4], cut: bool) -> (String, Raw) {
        (
            format!("c{class}"),
            Raw {
                class,
                score,
                pos,
                cut,
            },
        )
    }

    #[test]
    fn grid_matches_dataset() {
        // 100 MP IIQ: 13 × 10 tiles, last ones flush with the edge.
        let t = tiles(11664, 8750, 1120, 0.2);
        assert_eq!(t.len(), 130);
        assert_eq!(
            grid(11664, 1120, 896),
            [0, 896, 1792, 2688, 3584, 4480, 5376, 6272, 7168, 8064, 8960, 9856, 10544]
        );
        assert_eq!(
            *t.last().unwrap(),
            Tile {
                x: 10544,
                y: 7630,
                w: 1120,
                h: 1120,
                inner: [true, true, false, false]
            }
        );
        assert_eq!(t[0].inner, [false, false, true, true]);
        // Image smaller than a tile: one tile, the whole image.
        assert_eq!(
            tiles(500, 300, 1120, 0.2),
            [Tile {
                x: 0,
                y: 0,
                w: 500,
                h: 300,
                inner: [false; 4]
            }]
        );
        // Every pixel covered.
        for len in [1120, 1121, 2000, 8750] {
            let g = grid(len, 1120.min(len), 896);
            assert!(
                g.windows(2).all(|w| w[1] - w[0] <= 1120)
                    && g[0] == 0
                    && g.last().unwrap() + 1120.min(len) == len
            );
        }
    }

    #[test]
    fn decode_maps_to_source() {
        let classes = vec![
            MetaClass {
                id: "a".into(),
                ..Default::default()
            },
            MetaClass::default(),
        ];
        let t = Tile {
            x: 1000,
            y: 500,
            w: 1000,
            h: 1000,
            inner: [true; 4],
        };
        // Query 0: class 0 sure, centred box. Query 1: class 1 (empty id) ignored. Query 2: low score.
        let boxes = [0.5, 0.5, 0.2, 0.4, 0.5, 0.5, 0.1, 0.1, 0.5, 0.5, 0.1, 0.1];
        let logits = [5.0, -9.0, 0.0, -9.0, 9.0, 0.0, -3.0, -9.0, 0.0];
        let d = decode(&boxes, &logits, 3, &classes, 0.3, &t, 4000, 2000);
        assert_eq!(d.len(), 1);
        let (id, r) = &d[0];
        assert_eq!(id, "a");
        let want = [
            1400.0 / 4000.0,
            800.0 / 2000.0,
            1600.0 / 4000.0,
            1200.0 / 2000.0,
        ];
        assert!(
            r.pos.iter().zip(want).all(|(a, b)| (a - b).abs() < 1e-6),
            "{:?}",
            r.pos
        );
        assert!(!r.cut);
        // An explicit `logit` column is honoured over the list position.
        let shifted = vec![MetaClass { id: "a".into(), logit: Some(1), ..Default::default() }];
        let d = decode(&boxes[..4], &[9.0, -9.0, 0.0], 3, &shifted, 0.3, &t, 4000, 2000);
        assert!(d.is_empty(), "column 0 must not count as class 0");
        let d = decode(&boxes[..4], &[-9.0, 5.0, 0.0], 3, &shifted, 0.3, &t, 4000, 2000);
        assert_eq!(d.len(), 1);
        // A box wholly outside the tile clamps to zero width: dropped.
        assert!(decode(&[1.5, 0.5, 0.2, 0.2], &[5.0, -9.0, 0.0], 3, &classes, 0.3, &t, 4000, 2000).is_empty());
        // Touching an inner edge = cut; the same edge at the image border is not.
        let edge = [0.05, 0.5, 0.1, 0.2];
        assert!(
            decode(&edge, &[5.0, -9.0, 0.0], 3, &classes, 0.3, &t, 4000, 2000)[0]
                .1
                .cut
        );
        let border = Tile {
            inner: [false, true, true, true],
            ..t
        };
        assert!(
            !decode(
                &edge,
                &[5.0, -9.0, 0.0],
                3,
                &classes,
                0.3,
                &border,
                4000,
                2000
            )[0]
            .1
            .cut
        );
    }

    #[test]
    fn nms_and_cut_boxes() {
        let a = [0.10, 0.10, 0.20, 0.20];
        let shifted = [0.11, 0.10, 0.21, 0.20]; // IoU 0.82
        let half = [0.15, 0.10, 0.20, 0.20]; // right half of `a`, IoU 0.5
        let out = merge(vec![
            raw(0, 0.6, a, false),
            raw(0, 0.9, half, true), // cut by a tile edge, higher score: still loses to the whole box
            raw(0, 0.8, shifted, false), // duplicate from the neighbour tile
            raw(1, 0.7, a, false),   // other class: kept
            raw(0, 0.5, [0.5, 0.5, 0.6, 0.6], true), // cut, nothing fuller: kept
        ]);
        let got: Vec<_> = out.iter().map(|d| (d.class.as_str(), d.score)).collect();
        assert_eq!(got, [("c0", 0.8), ("c1", 0.7), ("c0", 0.5)]);
    }

    #[test]
    fn prepare_normalises() {
        // Flat grey U16 tile: every value = (0.5 - mean)/std, exact after resize.
        let img = iiq::Image {
            width: 40,
            height: 30,
            pixels: iiq::Pixels::U16(vec![32768; 40 * 30 * 3]),
        };
        let t = tiles(40, 30, 1120, 0.2)[0];
        let mut dst = vec![0.0; 3 * 16 * 16];
        prepare(&img, &t, 16, &mut dst);
        for c in 0..3 {
            let want = (32768.0 / 65535.0 - MEAN[c]) / STD[c];
            assert!(dst[c * 256..(c + 1) * 256]
                .iter()
                .all(|v| (v - want).abs() < 1e-5));
        }
    }

    /// Smoke test on real data; skipped unless both files exist:
    /// `RAWSIGHT_MODEL=/path/x.rsmodel RAWSIGHT_IIQ=/path/a.IIQ[:/path/b.IIQ] cargo test -p detect --release -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn smoke() {
        let (Some(m), Some(files)) = (std::env::var_os("RAWSIGHT_MODEL"), std::env::var("RAWSIGHT_IIQ").ok())
        else {
            eprintln!("RAWSIGHT_MODEL / RAWSIGHT_IIQ not set, skipping");
            return;
        };
        let t = std::time::Instant::now();
        let model = Model::load(Path::new(&m)).unwrap();
        println!(
            "provider {} res {} batch {} load {:.2?}",
            model.provider,
            model.res,
            model.batch,
            t.elapsed()
        );
        for f in files.split(':') {
            let t = std::time::Instant::now();
            let img = iiq::decode_any(f).unwrap();
            let decode = t.elapsed();
            let t = std::time::Instant::now();
            let n = tiles(img.width, img.height, model.meta.tile, model.meta.overlap).len();
            let d = model
                .detect(&img, 0.4, &|_| {}, &AtomicBool::new(false))
                .unwrap();
            println!(
                "{f}: {}x{}, {n} tiles, decode {decode:.2?}, detect {:.2?}, {} detections",
                img.width,
                img.height,
                t.elapsed(),
                d.len()
            );
            for d in d.iter().take(10) {
                let px = [
                    d.pos[0] * img.width as f32,
                    d.pos[1] * img.height as f32,
                    d.pos[2] * img.width as f32,
                    d.pos[3] * img.height as f32,
                ];
                println!(
                    "  {:<12} {:.2} {:?}",
                    d.class,
                    d.score,
                    px.map(|v| v.round() as i32)
                );
            }
        }
    }
}
