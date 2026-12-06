//! Non-destructive adjustments: one definition, two implementations
//! (GPU for the live view, CPU for export) that must produce the same pixels.
//! Owner: pipeline session. Public API below is the contract with `app`.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

mod color;
pub mod gpu;

pub use color::{linear_to_srgb, srgb_to_linear, Cube};

/// Slider ranges/defaults mirror the UI reference (docs/ui-reference.webp).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Adjustments {
    /// EV, -5..=5, default 0.
    pub exposure: f32,
    /// %, 0..=200, default 100 (lift/crush shadows).
    pub shadows: f32,
    /// %, 0..=200, default 100 (recover/boost highlights).
    pub highlights: f32,
    /// Relative, -100..=100, default 0 (warm <-> cool).
    pub temperature: f32,
    /// Relative, -100..=100, default 0 (green <-> magenta).
    pub tint: f32,
    /// Degrees, -180..=180, default 0.
    pub hue: f32,
    /// %, 0..=200, default 100.
    pub saturation: f32,
    /// %, 0..=200, default 100.
    pub brightness: f32,
    /// %, 0..=200, default 100.
    pub contrast: f32,
    /// Straighten, degrees, -45..=45, default 0.
    pub angle: f32,
    /// Perspective, degrees, -30..=30, default 0.
    pub perspective_h: f32,
    pub perspective_v: f32,
    /// `.cube` 3D LUT file.
    pub lut: Option<PathBuf>,
    /// %, 0..=100, default 100.
    pub lut_strength: f32,
    pub curves: Curves,
    /// Crop rect `[x0, y0, x1, y1]`, normalised 0..=1, in the image *after*
    /// straighten/perspective. None = no crop. Applied last in geometry; the
    /// view and export show only this region (see `output_size`).
    pub crop: Option<[f32; 4]>,
}

/// Control points in 0..=1 (x = input, y = output), sorted by x, always
/// including the endpoints. Identity = [[0,0],[1,1]].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Curves {
    pub master: Vec<[f32; 2]>,
    pub red: Vec<[f32; 2]>,
    pub green: Vec<[f32; 2]>,
    pub blue: Vec<[f32; 2]>,
}

impl Default for Curves {
    fn default() -> Self {
        let id = vec![[0.0, 0.0], [1.0, 1.0]];
        Curves { master: id.clone(), red: id.clone(), green: id.clone(), blue: id }
    }
}

impl Default for Adjustments {
    fn default() -> Self {
        Adjustments {
            exposure: 0.0,
            shadows: 100.0,
            highlights: 100.0,
            temperature: 0.0,
            tint: 0.0,
            hue: 0.0,
            saturation: 100.0,
            brightness: 100.0,
            contrast: 100.0,
            angle: 0.0,
            perspective_h: 0.0,
            perspective_v: 0.0,
            lut: None,
            lut_strength: 100.0,
            curves: Curves::default(),
            crop: None,
        }
    }
}

impl Adjustments {
    pub fn is_identity(&self) -> bool {
        *self == Self::default()
    }
}

/// Pixel size of what `gpu::paint` / `export` show for a `w`x`h` source:
/// the crop region if any, else the full size. With a crop, `gpu::View`
/// scale/offset refer to this region (its centre is the view centre).
/// The crop is ordered and clamped to 0..=1 first.
pub fn output_size(w: u32, h: u32, adj: &Adjustments) -> (u32, u32) {
    match color::crop_rect(adj) {
        Some([x0, y0, x1, y1]) => ((((x1 - x0) * w as f32).round() as u32).max(1), (((y1 - y0) * h as f32).round() as u32).max(1)),
        None => (w, h),
    }
}


/// Normalised position in the *output* (what `gpu::paint` shows / `export`
/// writes: after straighten/perspective, their auto-crop and `crop`) of a point
/// given normalised 0..=1 in the *source* image (`w`x`h`, before any geometry).
/// None if it falls outside the output. Same matrix as the shader (inverted).
/// For screen positions combine with `gpu::View::uv_to_screen`.
pub fn source_to_output(uv: [f32; 2], w: u32, h: u32, adj: &Adjustments) -> Option<[f32; 2]> {
    const EPS: f32 = 1e-5;
    let (u, v) = color::Params::new(adj, w, h).unmap_uv(uv[0], uv[1])?;
    ((-EPS..=1.0 + EPS).contains(&u) && (-EPS..=1.0 + EPS).contains(&v)).then(|| [u.clamp(0.0, 1.0), v.clamp(0.0, 1.0)])
}

/// Inverse of `source_to_output`: output-normalised -> source-normalised
/// (exactly the mapping the shader samples with; may fall outside 0..=1 only for
/// out-of-range input).
pub fn output_to_source(uv: [f32; 2], w: u32, h: u32, adj: &Adjustments) -> [f32; 2] {
    let (u, v) = color::Params::new(adj, w, h).map_uv(uv[0], uv[1]);
    [u, v]
}

/// CPU path for export (same math as the GPU shader, rayon over rows).
/// Output is `output_size(w, h, adj)` with the input's sample type. An
/// unreadable LUT is skipped (`export` reports it as an error instead).
pub fn apply_cpu(img: &iiq::Image, adj: &Adjustments) -> iiq::Image {
    let (ow, oh) = output_size(img.width, img.height, adj);
    render(img, adj, ow, oh)
}

/// `apply_cpu` sampled onto an `ow`x`oh` output grid.
fn render(img: &iiq::Image, adj: &Adjustments, ow: u32, oh: u32) -> iiq::Image {
    let p = color::Params::new(adj, img.width, img.height);
    let curve = color::curve_table(&adj.curves);
    let lut = adj.lut.as_deref().and_then(|l| color::cube_cached(l).map_err(|e| eprintln!("pipeline: LUT ignored: {e}")).ok());
    let k = Kernel { p: &p, curve: curve.as_deref(), lut: lut.as_deref(), sw: img.width, sh: img.height, w: ow, h: oh };
    let pixels = match &img.pixels {
        iiq::Pixels::U8(v) => iiq::Pixels::U8(k.run(v, 255.0, |x| x as usize, |f| f as u8)),
        iiq::Pixels::U16(v) => iiq::Pixels::U16(k.run(v, 65535.0, |x| x as usize, |f| f as u16)),
    };
    iiq::Image { width: ow, height: oh, pixels }
}

struct Kernel<'a> {
    p: &'a color::Params,
    curve: Option<&'a [[f32; 4]]>,
    lut: Option<&'a Cube>,
    /// Source size.
    sw: u32,
    sh: u32,
    /// Output size.
    w: u32,
    h: u32,
}

impl Kernel<'_> {
    fn run<T: Copy + Send + Sync + Default>(&self, src: &[T], max: f32, idx: impl Fn(T) -> usize + Sync, from: impl Fn(f32) -> T + Sync) -> Vec<T> {
        use rayon::prelude::*;
        let (w, h) = (self.w as usize, self.h as usize);
        let (sw, sh) = (self.sw as usize, self.sh as usize);
        let identity = self.p.geom_identity && (sw, sh) == (w, h);
        let decode: Vec<f32> = (0..=max as usize).map(|i| srgb_to_linear(i as f32 / max)).collect();
        let mut out = vec![T::default(); w * h * 3];
        out.par_chunks_mut(w * 3).enumerate().for_each(|(y, row)| {
            for x in 0..w {
                let lin = if identity {
                    let s = &src[(y * w + x) * 3..][..3];
                    [decode[idx(s[0])], decode[idx(s[1])], decode[idx(s[2])]]
                } else {
                    // Bilinear on encoded values, clamp-to-edge: what the GPU sampler does.
                    let (su, sv) = self.p.map_uv((x as f32 + 0.5) / w as f32, (y as f32 + 0.5) / h as f32);
                    let (fx, fy) = (su * sw as f32 - 0.5, sv * sh as f32 - 0.5);
                    let (x0, y0) = (fx.floor(), fy.floor());
                    let (tx, ty) = (fx - x0, fy - y0);
                    let cx = |d: f32| ((x0 + d).max(0.0) as usize).min(sw - 1);
                    let cy = |d: f32| ((y0 + d).max(0.0) as usize).min(sh - 1);
                    let at = |xx: usize, yy: usize, c: usize| idx(src[(yy * sw + xx) * 3 + c]) as f32;
                    std::array::from_fn(|c| {
                        let top = at(cx(0.0), cy(0.0), c) * (1.0 - tx) + at(cx(1.0), cy(0.0), c) * tx;
                        let bot = at(cx(0.0), cy(1.0), c) * (1.0 - tx) + at(cx(1.0), cy(1.0), c) * tx;
                        srgb_to_linear((top * (1.0 - ty) + bot * ty) / max)
                    })
                };
                let e = color::shade(self.p, lin, self.curve, self.lut);
                for c in 0..3 {
                    row[x * 3 + c] = from((e[c] * max).round());
                }
            }
        });
        out
    }
}

/// RGB histogram (256 bins x 3) of `img` after `adj`. Pass a small proxy.
pub fn histogram_cpu(img: &iiq::Image, adj: &Adjustments) -> [[u32; 256]; 3] {
    let out = apply_cpu(img, adj);
    let mut hist = [[0u32; 256]; 3];
    let mut add = |i: usize, v: usize| hist[i % 3][v] += 1;
    match &out.pixels {
        iiq::Pixels::U8(v) => v.iter().enumerate().for_each(|(i, &x)| add(i, x as usize)),
        iiq::Pixels::U16(v) => v.iter().enumerate().for_each(|(i, &x)| add(i, (x >> 8) as usize)),
    }
    hist
}

/// Nearest-sampled copy with long edge <= `edge` (for histograms).
pub(crate) fn proxy(img: &iiq::Image, edge: u32) -> iiq::Image {
    let step = img.width.max(img.height).div_ceil(edge.max(1)).max(1) as usize;
    let (w, h) = (img.width as usize, img.height as usize);
    let (pw, ph) = (w.div_ceil(step), h.div_ceil(step));
    fn pick<T: Copy>(v: &[T], w: usize, step: usize, pw: usize, ph: usize) -> Vec<T> {
        (0..ph).flat_map(|y| (0..pw).flat_map(move |x| { let i = (y * step * w + x * step) * 3; [v[i], v[i + 1], v[i + 2]] })).collect()
    }
    let pixels = match &img.pixels {
        iiq::Pixels::U8(v) => iiq::Pixels::U8(pick(v, w, step, pw, ph)),
        iiq::Pixels::U16(v) => iiq::Pixels::U16(pick(v, w, step, pw, ph)),
    };
    iiq::Image { width: pw as u32, height: ph as u32, pixels }
}

/// 2x2 box downscale (only used when an image exceeds the GPU texture limit).
pub(crate) fn half(img: &iiq::Image) -> iiq::Image {
    let (nw, nh) = ((img.width / 2).max(1), (img.height / 2).max(1));
    let img = to_dynamic(img.clone()).resize_exact(nw, nh, image::imageops::FilterType::Triangle);
    from_dynamic(img)
}

fn to_dynamic(img: iiq::Image) -> image::DynamicImage {
    match img.pixels {
        iiq::Pixels::U8(v) => image::DynamicImage::ImageRgb8(image::ImageBuffer::from_raw(img.width, img.height, v).expect("size")),
        iiq::Pixels::U16(v) => image::DynamicImage::ImageRgb16(image::ImageBuffer::from_raw(img.width, img.height, v).expect("size")),
    }
}

fn from_dynamic(d: image::DynamicImage) -> iiq::Image {
    let (width, height) = (d.width(), d.height());
    let pixels = match d {
        image::DynamicImage::ImageRgb8(b) => iiq::Pixels::U8(b.into_raw()),
        d => iiq::Pixels::U16(d.into_rgb16().into_raw()),
    };
    iiq::Image { width, height, pixels }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportFormat {
    Jpeg { quality: u8 },
    Tiff16,
    Png,
}

/// Apply `adj` (output is `output_size` pixels), optionally downscale so the
/// long edge <= `max_edge` (the source is Lanczos3-downscaled first so the
/// adjustments run on fewer pixels; the result is exactly `output_size` scaled to
/// `max_edge`), write `path` atomically (temp file in the same folder, then
/// rename). PNG keeps the source bit depth.
pub fn export(img: &iiq::Image, adj: &Adjustments, path: &Path, fmt: ExportFormat, max_edge: Option<u32>) -> Result<(), String> {
    if let Some(l) = &adj.lut {
        color::cube_cached(l)?;
    }
    let (ow, oh) = output_size(img.width, img.height, adj);
    let out = match max_edge {
        Some(m) if m > 0 && ow.max(oh) > m => {
            let s = m as f64 / ow.max(oh) as f64;
            let sc = |v: u32| ((v as f64 * s).round() as u32).max(1);
            let small = from_dynamic(to_dynamic(img.clone()).resize_exact(sc(img.width), sc(img.height), image::imageops::FilterType::Lanczos3));
            render(&small, adj, sc(ow), sc(oh))
        }
        _ => render(img, adj, ow, oh),
    };
    let out = to_dynamic(out);
    let name = path.file_name().ok_or("export path has no file name")?.to_string_lossy();
    let tmp = path.with_file_name(format!(".{name}.p1v-tmp"));
    let write = || -> Result<(), Box<dyn std::error::Error>> {
        let mut f = std::io::BufWriter::new(std::fs::File::create(&tmp)?);
        match fmt {
            ExportFormat::Jpeg { quality } => {
                out.to_rgb8().write_with_encoder(image::codecs::jpeg::JpegEncoder::new_with_quality(&mut f, quality.clamp(1, 100)))?
            }
            ExportFormat::Tiff16 => image::DynamicImage::ImageRgb16(out.to_rgb16()).write_to(&mut f, image::ImageFormat::Tiff)?,
            ExportFormat::Png => out.write_to(&mut f, image::ImageFormat::Png)?,
        }
        f.into_inner().map_err(|e| e.into_error())?.sync_all()?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    };
    write().map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("export {}: {e}", path.display())
    })
}

/// Named presets stored as JSON in ~/Library/Application Support/P1Viewer/presets/.
pub fn presets_dir() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join("Library/Application Support/P1Viewer/presets")
}
pub fn list_presets() -> Vec<String> {
    list_presets_in(&presets_dir())
}
pub fn load_preset(name: &str) -> Result<Adjustments, String> {
    load_preset_in(&presets_dir(), name)
}
pub fn save_preset(name: &str, adj: &Adjustments) -> Result<(), String> {
    save_preset_in(&presets_dir(), name, adj)
}

fn preset_path(dir: &Path, name: &str) -> Result<PathBuf, String> {
    if name.trim().is_empty() || name.starts_with('.') || name.contains(['/', '\\', ':', '\0']) {
        return Err(format!("invalid preset name {name:?}"));
    }
    Ok(dir.join(format!("{name}.json")))
}

fn list_presets_in(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "json"))
        .filter_map(|p| Some(p.file_stem()?.to_string_lossy().into_owned()))
        .filter(|n| !n.starts_with('.'))
        .collect();
    v.sort_by_key(|n| n.to_lowercase());
    v
}

fn load_preset_in(dir: &Path, name: &str) -> Result<Adjustments, String> {
    let p = preset_path(dir, name)?;
    let s = std::fs::read_to_string(&p).map_err(|e| format!("{}: {e}", p.display()))?;
    serde_json::from_str(&s).map_err(|e| format!("{}: {e}", p.display()))
}

fn save_preset_in(dir: &Path, name: &str, adj: &Adjustments) -> Result<(), String> {
    let p = preset_path(dir, name)?;
    let tmp = dir.join(format!(".{name}.json.tmp"));
    let json = serde_json::to_string_pretty(adj).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(dir)
        .and_then(|_| std::fs::write(&tmp, json))
        .and_then(|_| std::fs::rename(&tmp, &p))
        .map_err(|e| format!("{}: {e}", p.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ramp16() -> iiq::Image {
        let (w, h) = (97u32, 31u32);
        let px = (0..w * h * 3).map(|i| ((i as u64 * 2_654_435_761) % 65536) as u16).collect();
        iiq::Image { width: w, height: h, pixels: iiq::Pixels::U16(px) }
    }

    fn max_diff(a: &iiq::Image, b: &iiq::Image) -> i32 {
        match (&a.pixels, &b.pixels) {
            (iiq::Pixels::U8(x), iiq::Pixels::U8(y)) => x.iter().zip(y).map(|(&p, &q)| (p as i32 - q as i32).abs()).max().unwrap(),
            (iiq::Pixels::U16(x), iiq::Pixels::U16(y)) => x.iter().zip(y).map(|(&p, &q)| (p as i32 - q as i32).abs()).max().unwrap(),
            _ => panic!("type changed"),
        }
    }

    #[test]
    fn identity_is_lossless() {
        let img16 = ramp16();
        assert!(max_diff(&apply_cpu(&img16, &Adjustments::default()), &img16) <= 1);
        let img8 = iiq::Image { width: 256, height: 1, pixels: iiq::Pixels::U8((0..=255u8).flat_map(|v| [v, 255 - v, v / 2]).collect()) };
        assert!(max_diff(&apply_cpu(&img8, &Adjustments::default()), &img8) <= 1);
    }

    #[test]
    fn source_output_roundtrip() {
        let adj = Adjustments { crop: Some([0.15, 0.2, 0.8, 0.9]), angle: 6.0, perspective_h: -12.0, perspective_v: 9.0, ..Default::default() };
        let (w, h) = (11664, 8750);
        for i in 0..=10 {
            for j in 0..=10 {
                let o = [i as f32 / 10.0, j as f32 / 10.0];
                let s = output_to_source(o, w, h, &adj);
                assert!((0.0..=1.0).contains(&s[0]) && (0.0..=1.0).contains(&s[1]), "{o:?} -> {s:?}");
                let back = source_to_output(s, w, h, &adj).unwrap_or_else(|| panic!("{o:?} -> {s:?} lost"));
                assert!((back[0] - o[0]).abs() < 1e-4 && (back[1] - o[1]).abs() < 1e-4, "{o:?} -> {s:?} -> {back:?}");
            }
        }
        // Source corners are cut away by straighten's auto-crop / the crop.
        assert_eq!(source_to_output([0.0, 0.0], w, h, &adj), None);
        // No geometry: identity.
        let id = Adjustments::default();
        assert_eq!(source_to_output([0.3, 0.7], w, h, &id), Some([0.3, 0.7]));
        assert_eq!(output_to_source([0.3, 0.7], w, h, &id), [0.3, 0.7]);
    }

    #[test]
    fn crop_is_sub_image() {
        let img = iiq::Image { width: 100, height: 50, pixels: iiq::Pixels::U8((0..100 * 50 * 3).map(|i| (i * 7 % 251) as u8).collect()) };
        // Reversed corners get ordered; pixel-aligned crop = exact copy of the region.
        let adj = Adjustments { crop: Some([0.9, 0.8, 0.2, 0.1]), ..Default::default() };
        assert_eq!(output_size(100, 50, &adj), (70, 35));
        let out = apply_cpu(&img, &adj);
        let (iiq::Pixels::U8(a), iiq::Pixels::U8(b)) = (&img.pixels, &out.pixels) else { panic!() };
        assert_eq!((out.width, out.height), (70, 35));
        for y in 0..35 {
            for x in 0..70 {
                for c in 0..3 {
                    let (s, o) = (a[((y + 5) * 100 + x + 20) * 3 + c] as i32, b[(y * 70 + x) * 3 + c] as i32);
                    assert!((s - o).abs() <= 1, "({x},{y})");
                }
            }
        }
    }

    #[test]
    fn exposure_plus_one_doubles_linear() {
        let img = ramp16();
        let out = apply_cpu(&img, &Adjustments { exposure: 1.0, ..Default::default() });
        let (iiq::Pixels::U16(a), iiq::Pixels::U16(b)) = (&img.pixels, &out.pixels) else { panic!() };
        let lin = |v: u16| srgb_to_linear(v as f32 / 65535.0);
        let mut checked = 0;
        for (&i, &o) in a.iter().zip(b) {
            let want = 2.0 * lin(i);
            if want < 0.95 {
                assert!((lin(o) - want).abs() <= 2e-4 + want * 1e-3, "in {i} out {o}: {} vs {want}", lin(o));
                checked += 1;
            } else if want > 1.0 {
                assert_eq!(o, 65535, "clips");
            }
        }
        assert!(checked > 1000);
    }

    #[test]
    fn straighten_crops_inside_source() {
        for (angle, ph, pv) in [(10.0, 0.0, 0.0), (-45.0, 0.0, 0.0), (3.0, 20.0, -15.0), (0.0, -30.0, 30.0)] {
            let adj = Adjustments { angle, perspective_h: ph, perspective_v: pv, ..Default::default() };
            let p = color::Params::new(&adj, 4000, 3000);
            assert!(p.zoom > 1.0);
            for (u, v) in [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0), (0.5, 0.0), (0.0, 0.5)] {
                let (su, sv) = p.map_uv(u, v);
                assert!((-1e-4..=1.0001).contains(&su) && (-1e-4..=1.0001).contains(&sv), "{adj:?} ({u},{v}) -> ({su},{sv})");
            }
            let (cu, cv) = p.map_uv(0.5, 0.5);
            assert!((cu - 0.5).abs() < 1e-5 && (cv - 0.5).abs() < 1e-5, "centre stays");
        }
    }

    #[test]
    fn cube_parse_and_sample() {
        let mut s = String::from("# tiny\nTITLE \"t\"\nLUT_3D_SIZE 3\nDOMAIN_MIN 0 0 0\nDOMAIN_MAX 2 2 2\n\n");
        for b in 0..3 {
            for g in 0..3 {
                for r in 0..3 {
                    s += &format!("{} {} {} # entry\n", r as f32 / 2.0, g as f32 / 2.0, b as f32 / 2.0);
                }
            }
        }
        let c = Cube::parse(&s).unwrap();
        assert_eq!((c.size, c.data.len(), c.domain_max), (3, 27, [2.0; 3]));
        // Identity table over domain 0..2: input x maps to x/2.
        let o = c.sample([1.0, 0.5, 1.6]);
        for (a, b) in o.iter().zip([0.5, 0.25, 0.8]) {
            assert!((a - b).abs() < 1e-6, "{o:?}");
        }
        assert!(Cube::parse("LUT_3D_SIZE 2\n0 0 0\n").is_err());
        assert!(Cube::parse("LUT_1D_SIZE 2\n0 0 0\n1 1 1\n").is_err());
    }

    #[test]
    fn curves_monotone_through_points() {
        let c = Curves { master: vec![[0.0, 0.0], [0.5, 0.8], [0.6, 0.82], [1.0, 1.0]], ..Default::default() };
        let t = color::curve_table(&c).unwrap();
        assert!(t.windows(2).all(|w| w[1][0] >= w[0][0]));
        let i = (0.5 * (color::CURVE_N - 1) as f32).round() as usize;
        assert!((t[i][0] - 0.8).abs() < 2e-3);
        assert!(color::curve_table(&Curves::default()).is_none());
    }

    #[test]
    fn presets_roundtrip() {
        let dir = std::env::temp_dir().join(format!("p1v-presets-{}", std::process::id()));
        let adj = Adjustments { exposure: 1.5, lut: Some("/x.cube".into()), ..Default::default() };
        save_preset_in(&dir, "Warm look", &adj).unwrap();
        assert_eq!(list_presets_in(&dir), vec!["Warm look".to_string()]);
        assert_eq!(load_preset_in(&dir, "Warm look").unwrap(), adj);
        assert!(save_preset_in(&dir, "../evil", &adj).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn export_formats() {
        let dir = std::env::temp_dir().join(format!("p1v-export-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let img = ramp16();
        let adj = Adjustments { exposure: 0.5, angle: 3.0, ..Default::default() };
        for (f, name) in [(ExportFormat::Jpeg { quality: 90 }, "a.jpg"), (ExportFormat::Tiff16, "a.tif"), (ExportFormat::Png, "a.png")] {
            export(&img, &adj, &dir.join(name), f, Some(48)).unwrap();
            let back = image::open(dir.join(name)).unwrap();
            assert_eq!((back.width(), back.height()), (48, 15));
        }
        assert!(matches!(image::open(dir.join("a.tif")).unwrap(), image::DynamicImage::ImageRgb16(_)));
        // Crop: exactly output_size without max_edge, scaled to max_edge with it.
        let crop = Adjustments { crop: Some([0.1, 0.0, 0.6, 0.9]), angle: 5.0, ..Default::default() };
        let (ow, oh) = output_size(img.width, img.height, &crop);
        export(&img, &crop, &dir.join("c.png"), ExportFormat::Png, None).unwrap();
        assert_eq!(image::image_dimensions(dir.join("c.png")).unwrap(), (ow, oh));
        export(&img, &crop, &dir.join("c.png"), ExportFormat::Png, Some(20)).unwrap();
        assert_eq!(image::image_dimensions(dir.join("c.png")).unwrap(), (20, (oh as f64 * 20.0 / ow as f64).round() as u32));
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Real sample file, skipped when absent.
    #[test]
    fn sample_preview_roundtrip() {
        let p = Path::new("/Users/haiquan/UDT/PhaseOne/P1/100PHASE/P0041706.IIQ");
        let Ok(img) = iiq::read_preview(p) else { return };
        assert!(max_diff(&apply_cpu(&img, &Adjustments::default()), &img) <= 1);
        let h = histogram_cpu(&proxy(&img, 512), &Adjustments::default());
        assert!(h[1].iter().sum::<u32>() > 0);
    }
}
