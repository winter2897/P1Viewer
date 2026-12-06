//! Shared colour + geometry math. Slider -> parameter formulas exist only here
//! (`Params::new`); the GPU receives the derived numbers as a uniform. The
//! per-pixel `shade` below is mirrored line-for-line by `shade` in shader.wgsl,
//! whose constants are generated from this file (`wgsl_prelude`), and
//! `gpu::tests::gpu_matches_cpu` renders both and compares.

use crate::{Adjustments, Curves};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

pub const LUMA: [f32; 3] = [0.2126, 0.7152, 0.0722];
/// Contrast pivot (linear).
pub const MID_GREY: f32 = 0.18;
/// Shadows/highlights work on luminance^(1/TONE_GAMMA) (roughly perceptual).
pub const TONE_GAMMA: f32 = 2.2;
/// Entries in the baked curves table.
pub const CURVE_N: usize = 1024;
/// Temperature/tint ±100 = ±WB_STOPS stops on the affected channel(s).
const WB_STOPS: f32 = 0.75;
/// Pinhole focal length for perspective, in units of the long image edge (~53° FOV).
const FOCAL: f64 = 1.0;

/// Constants for the WGSL side, generated so the two can't drift.
pub(crate) fn wgsl_prelude() -> String {
    format!(
        "const LUMA = vec3<f32>({:?}, {:?}, {:?});\nconst MID_GREY: f32 = {:?};\nconst TONE_GAMMA: f32 = {:?};\nconst CURVE_N: u32 = {}u;\n",
        LUMA[0], LUMA[1], LUMA[2], MID_GREY, TONE_GAMMA, CURVE_N
    )
}

pub fn srgb_to_linear(v: f32) -> f32 {
    if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
}
pub fn linear_to_srgb(v: f32) -> f32 {
    if v <= 0.0031308 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 }
}

/// Everything the per-pixel code needs, derived once per frame/export.
#[derive(Clone, Debug)]
pub(crate) struct Params {
    /// 2^EV * white-balance gains.
    pub gain: [f32; 3],
    /// -1..=1, 0 = neutral.
    pub shadows: f32,
    pub highlights: f32,
    /// Power around MID_GREY.
    pub contrast: f32,
    /// Power on linear values (brightness).
    pub gamma: f32,
    /// Hue rotate * saturation, row-major, linear RGB.
    pub mat: [[f32; 3]; 3],
    pub lut_strength: f32,
    /// Output frame uv (homogeneous) -> source uv, row-major.
    pub geom: [[f32; 3]; 3],
    pub geom_identity: bool,
    /// Straighten/perspective auto-crop magnification (>= 1).
    pub zoom: f32,
}

impl Params {
    /// `w`/`h`: image size (only the aspect ratio matters).
    pub fn new(a: &Adjustments, w: u32, h: u32) -> Params {
        let (t, n) = (a.temperature / 100.0 * WB_STOPS, a.tint / 100.0 * WB_STOPS);
        let wb = [t.exp2(), (-n).exp2(), (-t).exp2()];
        let norm = dot(LUMA, wb);
        let ev = a.exposure.exp2();
        let gain = wb.map(|g| g / norm * ev);

        let (s, c) = a.hue.to_radians().sin_cos();
        let [lr, lg, lb] = LUMA;
        // SVG feHueRotate (luminance-preserving rotation about the grey axis).
        let hue = [
            [lr + c * (1.0 - lr) - s * lr, lg - c * lg - s * lg, lb - c * lb + s * (1.0 - lb)],
            [lr - c * lr + s * 0.143, lg + c * (1.0 - lg) + s * 0.140, lb - c * lb - s * 0.283],
            [lr - c * lr - s * (1.0 - lr), lg - c * lg + s * lg, lb + c * (1.0 - lb) + s * lb],
        ];
        let sat = a.saturation / 100.0;
        let satm: [[f32; 3]; 3] =
            std::array::from_fn(|i| std::array::from_fn(|j| (1.0 - sat) * LUMA[j] + if i == j { sat } else { 0.0 }));
        let mat = std::array::from_fn(|i| std::array::from_fn(|j| (0..3).map(|k| satm[i][k] * hue[k][j]).sum()));

        let (mut geom, zoom) = geometry(a, w, h);
        if let Some([x0, y0, x1, y1]) = crop_rect(a) {
            // Output uv -> crop region of the post-geometry frame, then the geometry map.
            let c = [[x1 - x0, 0.0, x0], [0.0, y1 - y0, y0], [0.0, 0.0, 1.0]];
            geom = std::array::from_fn(|i| std::array::from_fn(|j| (0..3).map(|k| geom[i][k] * c[k][j]).sum()));
        }
        Params {
            gain,
            shadows: (a.shadows - 100.0) / 100.0,
            highlights: (a.highlights - 100.0) / 100.0,
            contrast: a.contrast / 100.0,
            gamma: (-(a.brightness - 100.0) / 100.0).exp2(),
            mat,
            lut_strength: a.lut_strength / 100.0,
            geom,
            geom_identity: a.angle == 0.0 && a.perspective_h == 0.0 && a.perspective_v == 0.0 && a.crop.is_none(),
            zoom,
        }
    }

    /// Inverse of `map_uv`: source uv -> output uv (None behind the camera plane).
    pub fn unmap_uv(&self, u: f32, v: f32) -> Option<(f32, f32)> {
        let m = inv(&self.geom.map(|r| r.map(|x| x as f64)));
        let (u, v) = (u as f64, v as f64);
        let z = m[2][0] * u + m[2][1] * v + m[2][2];
        (z.abs() > 1e-12).then(|| (((m[0][0] * u + m[0][1] * v + m[0][2]) / z) as f32, ((m[1][0] * u + m[1][1] * v + m[1][2]) / z) as f32))
    }

    pub fn map_uv(&self, u: f32, v: f32) -> (f32, f32) {
        let g = &self.geom;
        let z = g[2][0] * u + g[2][1] * v + g[2][2];
        ((g[0][0] * u + g[0][1] * v + g[0][2]) / z, (g[1][0] * u + g[1][1] * v + g[1][2]) / z)
    }
}

/// `adj.crop` ordered (x0 < x1, y0 < y1) and clamped to 0..=1.
pub(crate) fn crop_rect(a: &Adjustments) -> Option<[f32; 4]> {
    let [x0, y0, x1, y1] = a.crop?.map(|v| if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 });
    Some([x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1)])
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// Linear in -> sRGB-encoded out, 0..=1. Mirror of `shade` in shader.wgsl.
/// Curves and the 3D LUT act on encoded values (what curve UIs and .cube files expect).
pub(crate) fn shade(p: &Params, lin: [f32; 3], curve: Option<&[[f32; 4]]>, lut: Option<&Cube>) -> [f32; 3] {
    let mut c = [lin[0] * p.gain[0], lin[1] * p.gain[1], lin[2] * p.gain[2]];
    // Shadows/highlights: smooth luminance tone curve in a perceptual domain, applied as a ratio.
    let l = dot(c, LUMA);
    if l > 0.0 {
        let pp = l.powf(1.0 / TONE_GAMMA);
        let q = pp.clamp(0.0, 1.0);
        let d = p.shadows * q * (1.0 - q).powi(3) + p.highlights * (1.0 - q) * q * q * q;
        let r = (1.0 + d / pp).max(0.0).powf(TONE_GAMMA);
        c = c.map(|v| v * r);
    }
    c = c.map(|v| MID_GREY * (v.max(1e-10) / MID_GREY).powf(p.contrast));
    c = c.map(|v| v.max(0.0).powf(p.gamma));
    let m = &p.mat;
    c = [dot(m[0], c), dot(m[1], c), dot(m[2], c)];
    let mut e = c.map(|v| linear_to_srgb(v.clamp(0.0, 1.0)));
    if let Some(t) = curve {
        e = [curve_at(t, e[0])[0], curve_at(t, e[1])[1], curve_at(t, e[2])[2]];
    }
    if let Some(l) = lut {
        let o = l.sample(e);
        e = std::array::from_fn(|i| e[i] + (o[i] - e[i]) * p.lut_strength);
    }
    e
}

fn curve_at(t: &[[f32; 4]], x: f32) -> [f32; 4] {
    let f = x.clamp(0.0, 1.0) * (CURVE_N - 1) as f32;
    let i = (f as usize).min(CURVE_N - 2);
    let w = f - i as f32;
    std::array::from_fn(|k| t[i][k] + (t[i + 1][k] - t[i][k]) * w)
}

// ---------------------------------------------------------------- geometry

type M3 = [[f64; 3]; 3];

fn mul(a: &M3, b: &M3) -> M3 {
    std::array::from_fn(|i| std::array::from_fn(|j| (0..3).map(|k| a[i][k] * b[k][j]).sum()))
}

fn inv(m: &M3) -> M3 {
    let c = |r0: usize, c0: usize, r1: usize, c1: usize| m[r0][c0] * m[r1][c1] - m[r0][c1] * m[r1][c0];
    let adj = [
        [c(1, 1, 2, 2), -c(0, 1, 2, 2), c(0, 1, 1, 2)],
        [-c(1, 0, 2, 2), c(0, 0, 2, 2), -c(0, 0, 1, 2)],
        [c(1, 0, 2, 1), -c(0, 0, 2, 1), c(0, 0, 1, 1)],
    ];
    let det = m[0][0] * adj[0][0] + m[0][1] * adj[1][0] + m[0][2] * adj[2][0];
    adj.map(|r| r.map(|v| v / det))
}

fn apply(m: &M3, x: f64, y: f64) -> (f64, f64) {
    let z = m[2][0] * x + m[2][1] * y + m[2][2];
    ((m[0][0] * x + m[0][1] * y + m[0][2]) / z, (m[1][0] * x + m[1][1] * y + m[1][2]) / z)
}

/// Output-frame uv -> source uv for straighten + keystone, auto-cropped (frame
/// keeps its size and is zoomed so no empty corners show, like Apple Photos).
fn geometry(a: &Adjustments, w: u32, h: u32) -> ([[f32; 3]; 3], f32) {
    let u = w.max(h).max(1) as f64;
    let (hw, hh) = (w.max(1) as f64 / u / 2.0, h.max(1) as f64 / u / 2.0);
    // Perspective: tilt the image plane (yaw = h, pitch = v) in front of a pinhole camera.
    let (sy, cy) = (a.perspective_h as f64).to_radians().sin_cos();
    let (sx, cx) = (a.perspective_v as f64).to_radians().sin_cos();
    let r = mul(&[[cy, 0.0, sy], [0.0, 1.0, 0.0], [-sy, 0.0, cy]], &[[1.0, 0.0, 0.0], [0.0, cx, -sx], [0.0, sx, cx]]);
    let f = FOCAL;
    let persp = [[f * r[0][0], f * r[0][1], 0.0], [f * r[1][0], f * r[1][1], 0.0], [r[2][0], r[2][1], f]];
    let (s, c) = (a.angle as f64).to_radians().sin_cos();
    let fwd = mul(&[[c, -s, 0.0], [s, c, 0.0], [0.0, 0.0, 1.0]], &persp);

    // Largest centred frame (same aspect) inside the transformed source quad.
    let corners = [(-hw, -hh), (hw, -hh), (hw, hh), (-hw, hh)];
    let quad = corners.map(|(x, y)| apply(&fwd, x, y));
    let mut k = 1.0f64;
    for i in 0..4 {
        let (q0, q1) = (quad[i], quad[(i + 1) % 4]);
        let e = (q1.0 - q0.0, q1.1 - q0.1);
        let cross = |p: (f64, f64)| e.0 * p.1 - e.1 * p.0;
        let sigma = -cross(q0).signum(); // side the origin is on
        let b = sigma * cross(q0);
        for c in corners {
            let a = sigma * cross(c);
            if a < 0.0 {
                k = k.min(b / a);
            }
        }
    }
    let out = [[2.0 * hw * k, 0.0, -hw * k], [0.0, 2.0 * hh * k, -hh * k], [0.0, 0.0, 1.0]];
    let src = [[1.0 / (2.0 * hw), 0.0, 0.5], [0.0, 1.0 / (2.0 * hh), 0.5], [0.0, 0.0, 1.0]];
    let m = mul(&src, &mul(&inv(&fwd), &out));
    (m.map(|r| r.map(|v| v as f32)), (1.0 / k) as f32)
}

// ---------------------------------------------------------------- curves

/// Fritsch–Carlson monotone cubic through `pts` (x sorted 0..=1); identity if < 2 points.
fn spline(pts: &[[f32; 2]]) -> impl Fn(f32) -> f32 + '_ {
    let n = pts.len();
    let mut m = vec![0.0f32; n];
    if n >= 2 {
        let d: Vec<f32> = pts.windows(2).map(|p| (p[1][1] - p[0][1]) / (p[1][0] - p[0][0]).max(1e-6)).collect();
        m[0] = d[0];
        m[n - 1] = d[n - 2];
        for k in 1..n - 1 {
            m[k] = if d[k - 1] * d[k] <= 0.0 { 0.0 } else { (d[k - 1] + d[k]) / 2.0 };
        }
        for k in 0..n - 1 {
            if d[k] == 0.0 {
                m[k] = 0.0;
                m[k + 1] = 0.0;
            } else {
                let (al, be) = (m[k] / d[k], m[k + 1] / d[k]);
                let s = al * al + be * be;
                if s > 9.0 {
                    let t = 3.0 / s.sqrt();
                    m[k] = t * al * d[k];
                    m[k + 1] = t * be * d[k];
                }
            }
        }
    }
    move |x: f32| {
        if n < 2 {
            return x;
        }
        if x <= pts[0][0] {
            return pts[0][1].clamp(0.0, 1.0);
        }
        if x >= pts[n - 1][0] {
            return pts[n - 1][1].clamp(0.0, 1.0);
        }
        let k = pts.partition_point(|p| p[0] <= x).clamp(1, n - 1) - 1;
        let (x0, x1, y0, y1) = (pts[k][0], pts[k + 1][0], pts[k][1], pts[k + 1][1]);
        let hgt = (x1 - x0).max(1e-6);
        let t = (x - x0) / hgt;
        let (t2, t3) = (t * t, t * t * t);
        let y = (2.0 * t3 - 3.0 * t2 + 1.0) * y0
            + (t3 - 2.0 * t2 + t) * hgt * m[k]
            + (-2.0 * t3 + 3.0 * t2) * y1
            + (t3 - t2) * hgt * m[k + 1];
        y.clamp(0.0, 1.0)
    }
}

fn clean(pts: &[[f32; 2]]) -> Vec<[f32; 2]> {
    let mut v: Vec<[f32; 2]> = pts.iter().filter(|p| p[0].is_finite() && p[1].is_finite()).copied().collect();
    v.sort_by(|a, b| a[0].total_cmp(&b[0]));
    v.dedup_by(|a, b| (a[0] - b[0]).abs() < 1e-6);
    v
}

/// Baked table: entry i = [R(M(x)), G(M(x)), B(M(x)), 0] at x = i/(N-1). None if identity.
pub(crate) fn curve_table(c: &Curves) -> Option<Vec<[f32; 4]>> {
    if *c == Curves::default() {
        return None;
    }
    let (m, r, g, b) = (clean(&c.master), clean(&c.red), clean(&c.green), clean(&c.blue));
    let (m, r, g, b) = (spline(&m), spline(&r), spline(&g), spline(&b));
    Some(
        (0..CURVE_N)
            .map(|i| {
                let x = m(i as f32 / (CURVE_N - 1) as f32);
                [r(x), g(x), b(x), 0.0]
            })
            .collect(),
    )
}

// ---------------------------------------------------------------- .cube LUT

/// 3D LUT from a `.cube` file. `data` is N³ RGB, red fastest.
#[derive(Clone, Debug, PartialEq)]
pub struct Cube {
    pub size: usize,
    pub domain_min: [f32; 3],
    pub domain_max: [f32; 3],
    pub data: Vec<[f32; 3]>,
}

impl Cube {
    pub fn parse(src: &str) -> Result<Cube, String> {
        let (mut size, mut dmin, mut dmax, mut data) = (0usize, [0.0f32; 3], [1.0f32; 3], Vec::new());
        let three = |it: &mut dyn Iterator<Item = &str>, line: &str| -> Result<[f32; 3], String> {
            let v: Vec<f32> = it.map(|s| s.parse::<f32>()).collect::<Result<_, _>>().map_err(|e| format!("bad number in {line:?}: {e}"))?;
            v.try_into().map_err(|_| format!("expected 3 numbers: {line:?}"))
        };
        for line in src.lines() {
            let line = line.split('#').next().unwrap_or("").trim();
            let mut it = line.split_whitespace();
            match it.next() {
                None => {}
                Some("TITLE") => {}
                Some("LUT_3D_SIZE") => {
                    size = it.next().and_then(|s| s.parse().ok()).filter(|n| (2..=256).contains(n)).ok_or("bad LUT_3D_SIZE")?;
                    data.reserve(size * size * size);
                }
                Some("LUT_1D_SIZE") => return Err("1D .cube LUTs are not supported".into()),
                Some("DOMAIN_MIN") => dmin = three(&mut it, line)?,
                Some("DOMAIN_MAX") => dmax = three(&mut it, line)?,
                Some(k) if k.starts_with(|c: char| c.is_ascii_alphabetic()) => {} // unknown keyword
                Some(first) => data.push(three(&mut std::iter::once(first).chain(it), line)?),
            }
        }
        if size == 0 {
            return Err("missing LUT_3D_SIZE".into());
        }
        if data.len() != size * size * size {
            return Err(format!("expected {} entries, found {}", size * size * size, data.len()));
        }
        if (0..3).any(|i| dmax[i] <= dmin[i]) {
            return Err("DOMAIN_MAX must exceed DOMAIN_MIN".into());
        }
        Ok(Cube { size, domain_min: dmin, domain_max: dmax, data })
    }

    pub fn load(path: &Path) -> Result<Cube, String> {
        Cube::parse(&std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?)
    }

    /// Trilinear lookup. Mirror of `lut3d` in shader.wgsl.
    pub fn sample(&self, c: [f32; 3]) -> [f32; 3] {
        let n = self.size;
        let f: [f32; 3] = std::array::from_fn(|i| {
            ((c[i] - self.domain_min[i]) / (self.domain_max[i] - self.domain_min[i])).clamp(0.0, 1.0) * (n - 1) as f32
        });
        let i0: [usize; 3] = f.map(|v| (v as usize).min(n - 2));
        let w: [f32; 3] = std::array::from_fn(|i| f[i] - i0[i] as f32);
        let at = |r: usize, g: usize, b: usize| self.data[(i0[0] + r) + (i0[1] + g) * n + (i0[2] + b) * n * n];
        let lerp = |a: [f32; 3], b: [f32; 3], t: f32| std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t);
        let c00 = lerp(at(0, 0, 0), at(1, 0, 0), w[0]);
        let c10 = lerp(at(0, 1, 0), at(1, 1, 0), w[0]);
        let c01 = lerp(at(0, 0, 1), at(1, 0, 1), w[0]);
        let c11 = lerp(at(0, 1, 1), at(1, 1, 1), w[0]);
        lerp(lerp(c00, c10, w[1]), lerp(c01, c11, w[1]), w[2])
    }
}

/// Parsed-cube cache shared by CPU and GPU paths.
/// ponytail: keyed by path only; a .cube edited on disk needs an app restart.
pub(crate) fn cube_cached(path: &Path) -> Result<Arc<Cube>, String> {
    type Cache = HashMap<PathBuf, Result<Arc<Cube>, String>>;
    static CACHE: Mutex<Option<Cache>> = Mutex::new(None);
    let mut g = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    g.get_or_insert_with(HashMap::new).entry(path.to_path_buf()).or_insert_with(|| Cube::load(path).map(Arc::new)).clone()
}
