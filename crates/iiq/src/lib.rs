//! Phase One IIQ reader. Owner: decoder session. Public API below is the shared
//! contract with `pipeline` and `app` — extend it, don't break it.

use memmap2::Mmap;
use std::{fmt, fs::File, io, path::Path};

#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    Format(String),
    Unsupported(String),
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Error::Io(e) => write!(f, "io: {e}"),
            Error::Format(s) => write!(f, "bad IIQ: {s}"),
            Error::Unsupported(s) => write!(f, "unsupported: {s}"),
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
    /// Active image area of the RAW (not the embedded preview).
    pub width: u32,
    pub height: u32,
    pub iso: Option<u32>,
    /// Seconds.
    pub exposure_time: Option<f64>,
    pub f_number: Option<f64>,
    /// Millimetres.
    pub focal_length: Option<f64>,
    /// EXIF format "YYYY:MM:DD HH:MM:SS".
    pub datetime: Option<String>,
    pub file_size: u64,
    /// Phase One compression code (tag 0x10e). Samples are 6.
    pub compression: u32,
}

pub fn read_meta(path: impl AsRef<Path>) -> Result<Meta> {
    let f = Iiq::open(path.as_ref())?;
    f.meta()
}

/// Embedded camera preview (1920x1440 RGB8 on iXM). Fast: no decode.
pub fn read_preview(path: impl AsRef<Path>) -> Result<Image> {
    Iiq::open(path.as_ref())?.preview()
}

/// Full-resolution demosaiced RAW. Not implemented yet (decoder session).
pub fn decode_raw(path: impl AsRef<Path>) -> Result<Image> {
    let _ = path;
    Err(Error::Unsupported("RAW decode not implemented yet".into()))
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

fn oob() -> Error {
    Error::Format("offset out of bounds".into())
}

#[cfg(test)]
mod tests {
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
    }
}
