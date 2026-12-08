//! Phase One IIQ reader. Owner: decoder session. Public API below is the shared
//! contract with `pipeline` and `app` — extend it, don't break it.

use memmap2::Mmap;
use std::{fmt, fs::File, io, path::Path};

#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    Format(String),
    Unsupported(String),
    /// JPEG/PNG/TIFF decode error.
    Image(String),
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Error::Io(e) => write!(f, "io: {e}"),
            Error::Format(s) => write!(f, "bad IIQ: {s}"),
            Error::Unsupported(s) => write!(f, "unsupported: {s}"),
            Error::Image(s) => write!(f, "{s}"),
        }
    }
}
impl std::error::Error for Error {}
impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Error::Io(e)
    }
}
pub type Result<T> = std::result::Result<T, Error>;

/// Interleaved RGB, sRGB primaries, sRGB gamma-encoded (both preview and RAW).
#[derive(Clone)]
pub enum Pixels {
    U8(Vec<u8>),
    U16(Vec<u16>),
}

#[derive(Clone)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub pixels: Pixels,
}

#[derive(Clone, Debug, Default)]
pub struct Meta {
    pub make: String,
    pub model: String,
    pub firmware: String,
    pub serial: String,
    pub lens: String,
    /// Active image area of the RAW (not the embedded preview). JPG/TIFF: as displayed, after `orientation`.
    pub width: u32,
    pub height: u32,
    pub iso: Option<u32>,
    /// Seconds.
    pub exposure_time: Option<f64>,
    pub f_number: Option<f64>,
    /// Millimetres.
    pub focal_length: Option<f64>,
    /// EXIF format "YYYY:MM:DD HH:MM:SS", plus the UTC offset ("+07:00") when the camera wrote one.
    pub datetime: Option<String>,
    pub file_size: u64,
    /// Phase One compression code (tag 0x10e). Samples are 6.
    pub compression: u32,
    /// From the XMP packet (iXM aerial GPS). Degrees, north/east positive.
    pub gps_latitude: Option<f64>,
    pub gps_longitude: Option<f64>,
    /// Metres above sea level.
    pub gps_altitude: Option<f64>,
    /// Camera attitude from XMP `Camera:Yaw/Pitch/Roll`, degrees.
    pub yaw: Option<f64>,
    pub pitch: Option<f64>,
    pub roll: Option<f64>,
    /// EXIF orientation 1–8 (JPG/TIFF); 0 = not given.
    pub orientation: u16,
}

/// Per-user Rawsight folder, never next to the IIQ files. `cache` = disposable (thumbnails).
/// macOS: `~/Library/{Caches,Application Support}/Rawsight`; Windows: `%LOCALAPPDATA%` / `%APPDATA%\Rawsight`.
pub fn user_dir(cache: bool) -> std::path::PathBuf {
    use std::path::PathBuf;
    #[cfg(windows)]
    let base = std::env::var_os(if cache { "LOCALAPPDATA" } else { "APPDATA" }).map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    #[cfg(not(windows))]
    let base = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| "/tmp".into()).join(if cache { "Library/Caches" } else { "Library/Application Support" });
    base.join("Rawsight")
}

/// The app was called P1Viewer until 2026-12: move what its folders hold into the Rawsight ones
/// (entries not there yet), then drop the old folder once empty. Call before anything writes
/// there (eframe saves its `app.ron` in the same folder).
pub fn migrate_user_dirs() {
    for cache in [false, true] {
        let new = user_dir(cache);
        move_into(&new.with_file_name("P1Viewer"), &new);
    }
}

fn move_into(old: &Path, new: &Path) {
    let Ok(entries) = std::fs::read_dir(old) else { return };
    let _ = std::fs::create_dir_all(new);
    for e in entries.flatten() {
        let to = new.join(e.file_name());
        if !to.exists() {
            let _ = std::fs::rename(e.path(), to);
        }
    }
    let _ = std::fs::remove_dir(old); // only when empty
}

pub fn read_meta(path: impl AsRef<Path>) -> Result<Meta> {
    let f = Iiq::open(path.as_ref())?;
    f.meta()
}

/// Metadata of any image the viewer opens: IIQ via `read_meta`, JPEG/TIFF via EXIF + XMP
/// (make/model, size, capture time, GPS, exposure, Phase One attitude), PNG size only.
pub fn meta_any(path: impl AsRef<Path>) -> Result<Meta> {
    let p = path.as_ref();
    if p.extension().is_some_and(|e| e.eq_ignore_ascii_case("iiq")) {
        return read_meta(p);
    }
    // SAFETY: read-only map, as in `Iiq::open`; only the header segments get touched.
    let mut m = exif::read(&unsafe { Mmap::map(&File::open(p)?)? })?;
    if is_arw(p) {
        // ARW's EXIF sizes describe its previews; the developed image is the raw crop.
        (m.width, m.height) = arw::dimensions(p)?;
    }
    Ok(m)
}

/// Embedded camera preview (1920x1440 RGB8 on iXM). Fast: no decode.
pub fn read_preview(path: impl AsRef<Path>) -> Result<Image> {
    Iiq::open(path.as_ref())?.preview()
}

mod any;
pub mod arw;
mod develop;
mod exif;
use raw::Cfa;
mod raw;
pub use any::{decode_any, dimensions_any, is_arw, is_iiq, is_raw, preview_any, EXTENSIONS};

/// Full-resolution RAW of the active area: calibrated, as-shot WB, RCD demosaic,
/// camera->sRGB matrix, sRGB gamma. `Pixels::U16`, interleaved RGB.
pub fn decode_raw(path: impl AsRef<Path>) -> Result<Image> {
    let c = raw::load(path.as_ref(), true)?;
    let px = develop::full(&c);
    Ok(Image { width: c.w as u32, height: c.h as u32, pixels: Pixels::U16(px) })
}

/// Half-size RAW (2x2 Bayer binning, no demosaic), same colour pipeline as
/// `decode_raw`. Fast intermediate between the embedded preview and full RAW.
pub fn decode_raw_half(path: impl AsRef<Path>) -> Result<Image> {
    let c = raw::load(path.as_ref(), true)?;
    let (w, h, px) = develop::half(&c);
    Ok(Image { width: w as u32, height: h as u32, pixels: Pixels::U16(px) })
}

// ---------------------------------------------------------------------------

struct Iiq {
    d: Mmap,
}

struct Tag {
    tag: u16,
    typ: u16,
    count: u32,
    /// Absolute offset of the value bytes (inline or pointed-to).
    at: usize,
}

impl Iiq {
    fn open(p: &Path) -> Result<Self> {
        // SAFETY: read-only map; a file truncated underneath us is the user's problem.
        let d = unsafe { Mmap::map(&File::open(p)?)? };
        if d.len() < 16 || &d[..4] != b"II*\0" {
            return Err(Error::Format("not a little-endian TIFF".into()));
        }
        Ok(Iiq { d })
    }

    fn u16(&self, o: usize) -> Result<u16> {
        self.d.get(o..o + 2).map(|b| u16::from_le_bytes([b[0], b[1]])).ok_or_else(oob)
    }
    fn u32(&self, o: usize) -> Result<u32> {
        self.d.get(o..o + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap())).ok_or_else(oob)
    }
    fn str_at(&self, o: usize, n: usize) -> String {
        let b = self.d.get(o..o + n).unwrap_or(&[]);
        let end = b.iter().position(|&c| c == 0).unwrap_or(b.len());
        String::from_utf8_lossy(&b[..end]).trim().to_string()
    }

    fn ifd(&self, o: usize) -> Result<(Vec<Tag>, usize)> {
        let n = self.u16(o)? as usize;
        let mut v = Vec::with_capacity(n);
        for i in 0..n {
            let e = o + 2 + i * 12;
            let (tag, typ, count) = (self.u16(e)?, self.u16(e + 2)?, self.u32(e + 4)?);
            let size = [0, 1, 1, 2, 4, 8, 1, 1, 2, 4, 8, 4, 8].get(typ as usize).copied().unwrap_or(1) * count as usize;
            let at = if size <= 4 { e + 8 } else { self.u32(e + 8)? as usize };
            v.push(Tag { tag, typ, count, at });
        }
        Ok((v, self.u32(o + 2 + n * 12)? as usize))
    }

    fn val(&self, t: &Tag) -> Result<u32> {
        if t.typ == 3 { Ok(self.u16(t.at)? as u32) } else { self.u32(t.at) }
    }
    fn rational(&self, t: &Tag) -> Option<f64> {
        let (n, d) = (self.u32(t.at).ok()?, self.u32(t.at + 4).ok()?);
        (d != 0).then(|| n as f64 / d as f64)
    }

    /// Phase One private directory: entries of (tag, type, len, data) u32s.
    fn p1_dir(&self) -> Result<Vec<(u32, u32, u32)>> {
        const BASE: usize = 8;
        if self.u32(BASE + 4)? >> 8 != 0x526177 {
            return Err(Error::Format("missing Phase One 'Raw' directory".into()));
        }
        let dir = BASE + self.u32(BASE + 8)? as usize;
        let n = self.u32(dir)? as usize;
        (0..n)
            .map(|i| {
                let e = dir + 8 + i * 16;
                Ok((self.u32(e)?, self.u32(e + 8)?, self.u32(e + 12)?))
            })
            .collect()
    }

    fn meta(&self) -> Result<Meta> {
        let mut m = Meta { file_size: self.d.len() as u64, ..Default::default() };
        for (tag, len, data) in self.p1_dir()? {
            let s = || self.str_at(8 + data as usize, len as usize);
            match tag {
                0x10c => m.width = data,
                0x10d => m.height = data,
                0x10e => m.compression = data,
                0x102 => m.serial = s(),
                0x301 => m.firmware = s(),
                0x412 => m.lens = s(),
                _ => {}
            }
        }
        let (ifd0, _) = self.ifd(self.u32(4)? as usize)?;
        for t in &ifd0 {
            match t.tag {
                0x10f => m.make = self.str_at(t.at, t.count as usize),
                0x2bc => exif::xmp_fill(&mut m, &self.str_at(t.at, t.count as usize)),
                0x110 => m.model = self.str_at(t.at, t.count as usize),
                0x8769 => {
                    let (exif, _) = self.ifd(self.val(t)? as usize)?;
                    for e in &exif {
                        match e.tag {
                            0x829a => m.exposure_time = self.rational(e),
                            0x829d => m.f_number = self.rational(e),
                            0x8827 => m.iso = self.val(e).ok(),
                            0x920a => m.focal_length = self.rational(e),
                            0x9003 => m.datetime = Some(self.str_at(e.at, e.count as usize)),
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
        Ok(m)
    }

    fn preview(&self) -> Result<Image> {
        let (ifd0, _) = self.ifd(self.u32(4)? as usize)?;
        let get = |tag| ifd0.iter().find(|t| t.tag == tag).map(|t| self.val(t)).transpose();
        let (w, h) = (get(0x100)?.unwrap_or(0), get(0x101)?.unwrap_or(0));
        let (off, comp, spp) = (get(0x111)?, get(0x103)?.unwrap_or(1), get(0x115)?.unwrap_or(3));
        let off = off.ok_or_else(|| Error::Format("no preview strip".into()))? as usize;
        if comp != 1 || spp != 3 {
            return Err(Error::Unsupported(format!("preview compression {comp}, spp {spp}")));
        }
        let n = w as usize * h as usize * 3;
        let px = self.d.get(off..off + n).ok_or_else(oob)?.to_vec();
        Ok(Image { width: w, height: h, pixels: Pixels::U8(px) })
    }
}

/// How far a RAW decode (U16) is from the embedded preview (U8): the RAW is box-averaged
/// in linear light down to the preview size, re-encoded to 8-bit sRGB, then compared.
/// Returns (mean abs diff over all channels, luma-histogram EMD), both in 8-bit levels.
/// Measurement helper for tests / `iiqcheck`, not part of the app contract.
#[doc(hidden)]
pub fn preview_match(raw: &Image, preview: &Image) -> Result<(f64, f64)> {
    let (Pixels::U16(r), Pixels::U8(p)) = (&raw.pixels, &preview.pixels) else {
        return Err(Error::Unsupported("preview_match wants U16 raw, U8 preview".into()));
    };
    let (rw, rh, pw, ph) = (raw.width as usize, raw.height as usize, preview.width as usize, preview.height as usize);
    if rw < pw || rh < ph {
        return Err(Error::Unsupported("raw smaller than preview".into()));
    }
    let lin: Vec<f32> = (0..=0xffff)
        .map(|i| {
            let s = i as f32 / 65535.0;
            if s <= 0.04045 { s / 12.92 } else { ((s + 0.055) / 1.055).powf(2.4) }
        })
        .collect();
    let enc = |v: f32| 255.0 * if v <= 0.0031308 { 12.92 * v } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 };
    let (mut mad, mut ho, mut hp) = (0f64, vec![0f64; 256], vec![0f64; 256]);
    for y in 0..ph {
        let (y0, y1) = (y * rh / ph, ((y + 1) * rh / ph).max(y * rh / ph + 1));
        for x in 0..pw {
            let (x0, x1) = (x * rw / pw, ((x + 1) * rw / pw).max(x * rw / pw + 1));
            let mut s = [0f32; 3];
            for yy in y0..y1 {
                for xx in x0..x1 {
                    for (c, sc) in s.iter_mut().enumerate() {
                        *sc += lin[r[(yy * rw + xx) * 3 + c] as usize];
                    }
                }
            }
            let n = ((y1 - y0) * (x1 - x0)) as f32;
            let a = s.map(|v| enc(v / n));
            let b: [f32; 3] = std::array::from_fn(|c| p[(y * pw + x) * 3 + c] as f32);
            mad += (0..3).map(|c| (a[c] - b[c]).abs() as f64).sum::<f64>();
            let luma = |v: [f32; 3]| (0.2126 * v[0] + 0.7152 * v[1] + 0.0722 * v[2]).round().clamp(0.0, 255.0) as usize;
            ho[luma(a)] += 1.0;
            hp[luma(b)] += 1.0;
        }
    }
    let n = (pw * ph) as f64;
    let (mut ca, mut cb, mut emd) = (0f64, 0f64, 0f64);
    for k in 0..256 {
        ca += ho[k] / n;
        cb += hp[k] / n;
        emd += (ca - cb).abs();
    }
    Ok((mad / (n * 3.0), emd))
}

/// Text of `<key>…</key>` (IIQ) or ` key="…"` (iXM JPG) in an XMP packet.
fn xmp<'a>(x: &'a str, key: &str) -> Option<&'a str> {
    if let Some(i) = x.find(&format!("<{key}>")) {
        let s = i + key.len() + 2;
        return Some(&x[s..s + x[s..].find('<')?]);
    }
    let (i, _) = x.match_indices(&format!("{key}=")).find(|(i, _)| x[..*i].ends_with(char::is_whitespace))?;
    let s = i + key.len() + 1;
    let q = x[s..].chars().next().filter(|c| matches!(c, '"' | '\''))?;
    Some(&x[s + 1..s + 1 + x[s + 1..].find(q)?])
}
fn rational(v: &str) -> Option<f64> {
    match v.split_once('/') {
        Some((n, d)) => Some(n.parse::<f64>().ok()? / d.parse::<f64>().ok()?).filter(|v| v.is_finite()),
        None => v.parse().ok(),
    }
}
/// XMP GPSCoordinate "DDD,MM.mmN" or "DDD,MM,SSN".
fn gps_coord(v: &str) -> Option<f64> {
    let (num, dir) = v.split_at(v.len().checked_sub(1)?);
    let mut it = num.split(',').map(|p| p.parse::<f64>());
    let (d, m, s) = (it.next()?.ok()?, it.next().unwrap_or(Ok(0.0)).ok()?, it.next().unwrap_or(Ok(0.0)).ok()?);
    let deg = d + m / 60.0 + s / 3600.0;
    Some(if matches!(dir, "S" | "W") { -deg } else { deg })
}

fn oob() -> Error {
    Error::Format("offset out of bounds".into())
}

#[cfg(test)]
mod tests {
    #[test]
    fn old_folder_moves_into_the_new_one() {
        let d = std::env::temp_dir().join(format!("rawsight-move-{}", std::process::id()));
        let (old, new) = (d.join("P1Viewer"), d.join("Rawsight"));
        std::fs::create_dir_all(old.join("notes")).unwrap();
        std::fs::write(old.join("app.ron"), "old").unwrap();
        std::fs::create_dir_all(&new).unwrap();
        std::fs::write(new.join("app.ron"), "new").unwrap(); // already there: kept
        super::move_into(&old, &new);
        assert!(new.join("notes").is_dir());
        assert_eq!(std::fs::read_to_string(new.join("app.ron")).unwrap(), "new");
        assert!(old.join("app.ron").exists()); // what couldn't move stays, so nothing is lost
        super::move_into(&d.join("missing"), &new); // no old folder: nothing happens
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Runs against the real samples when present (skips silently on other machines).
    #[test]
    fn sample_meta_and_preview() {
        let p = "/Users/haiquan/UDT/PhaseOne/P1/100PHASE/P0041706.IIQ";
        if !std::path::Path::new(p).exists() {
            return;
        }
        let m = super::read_meta(p).unwrap();
        assert_eq!((m.width, m.height, m.compression), (11664, 8750, 6));
        assert_eq!(m.model, "iXM-100");
        assert_eq!(m.iso, Some(200));
        let img = super::read_preview(p).unwrap();
        assert_eq!((img.width, img.height), (1920, 1440));
        assert!((m.gps_latitude.unwrap() - 10.840634).abs() < 1e-5);
        assert!((m.gps_longitude.unwrap() - 106.811945).abs() < 1e-5);
        assert!((m.gps_altitude.unwrap() - 50.649).abs() < 1e-9);
    }

    /// Full RAW decode: size, plausible brightness, no seam at the sensor split column.
    #[test]
    fn sample_decode_raw() {
        let p = "/Users/haiquan/UDT/PhaseOne/P1/100PHASE/P0041706.IIQ";
        if !std::path::Path::new(p).exists() {
            return;
        }
        let img = super::decode_raw(p).unwrap();
        assert_eq!((img.width, img.height), (11664, 8750));
        let super::Pixels::U16(px) = &img.pixels else { panic!("expected U16") };
        let w = img.width as usize;
        let mean = px.iter().step_by(101).map(|&v| v as f64).sum::<f64>() / (px.len() / 101) as f64;
        assert!((20000.0..45000.0).contains(&mean), "mean {mean}");
        // split col 5956 (sensor) = 5856 (active): the two columns around it must match.
        let col = |c: usize| (0..img.height as usize).map(|y| px[(y * w + c) * 3 + 1] as f64).sum::<f64>() / img.height as f64;
        let (a, b) = (col(5855), col(5857));
        assert!((a - b).abs() / a < 0.01, "seam: col 5855 {a} vs 5857 {b}");
        let half = super::decode_raw_half(p).unwrap();
        assert_eq!((half.width, half.height), (5832, 4375));
        // Camera look vs embedded preview: this file measures MAD 5.43 / EMD 1.43 (8-bit levels);
        // plain sRGB without the look was ~58 / ~59 on average.
        let (mad, emd) = super::preview_match(&half, &super::read_preview(p).unwrap()).unwrap();
        assert!(mad < 6.5 && emd < 2.5, "preview match: MAD {mad:.2} EMD {emd:.2}");
    }
}
