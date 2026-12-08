//! Sony ARW reader for the a7R V / ILX-LR1 family (61 MP, ARW 4.0): own decoder, no
//! runtime dependency on rawler. The CFA goes through iiq's develop pipeline (WB, RCD,
//! matrix, camera-look curve) so ARW and IIQ render alike in the viewer, training and Find.
//! Lives in `iiq` (not its own crate) so `decode_any` can call it without a dependency cycle.
//! API mirrors iiq: `decode` ~ `decode_raw`, `decode_half` ~ `decode_raw_half`.

use crate::{Cfa, Error, Image, Pixels, Result};
use memmap2::Mmap;
use rayon::prelude::*;
use std::{fs::File, path::Path};

pub mod decode;

/// `.arw` extension, or a TIFF whose IFD0 Make is SONY.
pub fn is_arw(path: impl AsRef<Path>) -> bool {
    let p = path.as_ref();
    p.extension().is_some_and(|e| e.eq_ignore_ascii_case("arw"))
        || Arw::open(p).is_ok_and(|f| f.ifd0().is_ok_and(|i| f.str(&i, 0x10f).starts_with("SONY")))
}

/// Embedded camera JPEG from IFD0 (1616x1080 on the a7R V). Fast: no raw decode.
pub fn read_preview(path: impl AsRef<Path>) -> Result<Image> {
    let f = Arw::open(path.as_ref())?;
    let i = f.ifd0()?;
    let (off, len) = (f.val(&i, 0x201), f.val(&i, 0x202));
    let jpg = off.zip(len).and_then(|(o, n)| f.d.get(o as usize..(o + n) as usize));
    let jpg = jpg.ok_or_else(|| Error::Format("ARW: no embedded preview".into()))?;
    let img = image::load_from_memory_with_format(jpg, image::ImageFormat::Jpeg)
        .map_err(|e| Error::Format(format!("ARW preview: {e}")))?
        .to_rgb8();
    Ok(Image { width: img.width(), height: img.height(), pixels: Pixels::U8(img.into_raw()) })
}

/// Full-resolution RAW of the default crop (9504x6336 on a7R V / ILX-LR1): as-shot WB,
/// RCD demosaic, camera->sRGB matrix, iiq's camera-look curve. `Pixels::U16`, interleaved RGB.
pub fn decode(path: impl AsRef<Path>) -> Result<Image> {
    let c = load(path.as_ref())?;
    let px = crate::develop::full(&c);
    Ok(Image { width: c.w as u32, height: c.h as u32, pixels: Pixels::U16(px) })
}

/// Half-size RAW (2x2 Bayer binning, no demosaic), same colour as `decode`.
pub fn decode_half(path: impl AsRef<Path>) -> Result<Image> {
    let c = load(path.as_ref())?;
    let (w, h, px) = crate::develop::half(&c);
    Ok(Image { width: w as u32, height: h as u32, pixels: Pixels::U16(px) })
}

/// Size of `decode`'s image (the default crop), from the header only.
pub fn dimensions(path: impl AsRef<Path>) -> Result<(u32, u32)> {
    let (_, _, w, h) = Arw::open(path.as_ref())?.raw_info()?.crop;
    Ok((w as u32, h as u32))
}

/// Whole raw frame as stored (before crop and black), plus its width: the parity-test view.
#[doc(hidden)]
pub fn raw_frame(path: impl AsRef<Path>) -> Result<(Vec<u16>, usize)> {
    let f = Arw::open(path.as_ref())?;
    let r = f.raw_info()?;
    Ok((f.unpack(&r)?, r.w))
}

// ---------------------------------------------------------------------------

/// Adobe DNG ColorMatrix2 (D65, XYZ -> camera) of the ILCE-7RM5, as in dcraw/LibRaw/rawler.
const XYZ_TO_CAM_7RM5: [f32; 9] = [0.8200, -0.2976, -0.0719, -0.4296, 1.2053, 0.2532, -0.0429, 0.1282, 0.5774];

/// iiq's look curve lifts ~1.5 stops (fitted to Phase One previews); Sony exposes with more
/// headroom. 0.4 (-1.3 stop) minimises MAD vs the camera JPEG: 6.6-6.8 (8-bit) on the three
/// a7R V samples, vs 49-50 at 1.0. // ponytail: one scene, ISO 100; refit on LR1 frames with
/// `arwcheck` (sweep the value, keep the MAD minimum), per ISO if it drifts like IIQ's did.
const SONY_EXPOSURE: f32 = 0.4;

fn xyz_to_cam(model: &str) -> [f32; 9] {
    match model {
        "ILCE-7RM5" => XYZ_TO_CAM_7RM5,
        // ponytail: ILX-LR1 = same 61 MP sensor class, no LR1 matrix published yet. When an LR1
        // ARW exists: open it in Adobe DNG Converter (or wait for LibRaw's adobe_coeff "ILX-LR1"),
        // copy ColorMatrix2 here as its own const, and re-run tests::preview_colour on it.
        "ILX-LR1" => XYZ_TO_CAM_7RM5,
        _ => XYZ_TO_CAM_7RM5,
    }
}

/// White-balanced camera RGB -> linear sRGB (dcraw's cam_xyz_coeff: rows normalised so that
/// camera white maps to sRGB white, then inverted).
fn cam_to_srgb(xyz_to_cam: &[f32; 9]) -> [[f32; 3]; 3] {
    const SRGB_TO_XYZ: [[f64; 3]; 3] = [[0.412453, 0.357580, 0.180423], [0.212671, 0.715160, 0.072169], [0.019334, 0.119193, 0.950227]];
    let mut m = [[0f64; 3]; 3]; // sRGB -> camera
    for i in 0..3 {
        for j in 0..3 {
            m[i][j] = (0..3).map(|k| xyz_to_cam[i * 3 + k] as f64 * SRGB_TO_XYZ[k][j]).sum();
        }
        let s: f64 = m[i].iter().sum();
        m[i].iter_mut().for_each(|v| *v /= s);
    }
    let det = m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1]) - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
        + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0]);
    std::array::from_fn(|i| {
        std::array::from_fn(|j| {
            // inverse = adjugate / det; cofactor of (j, i)
            let (r0, r1) = ([1, 0, 0][j], [2, 2, 1][j]);
            let (c0, c1) = ([1, 0, 0][i], [2, 2, 1][i]);
            let s = if (i + j) % 2 == 0 { 1.0 } else { -1.0 };
            (s * (m[r0][c0] * m[r1][c1] - m[r0][c1] * m[r1][c0]) / det) as f32
        })
    })
}

fn load(path: &Path) -> Result<Cfa> {
    let f = Arw::open(path)?;
    let r = f.raw_info()?;
    let raw = f.unpack(&r)?;
    let (x0, y0, w, h) = r.crop;
    let black = r.black;
    let mut data = vec![0u16; w * h];
    data.par_chunks_mut(w).enumerate().for_each(|(y, o)| {
        let src = &raw[(y + y0) * r.w + x0..][..w];
        for (x, (o, &v)) in o.iter_mut().zip(src).enumerate() {
            *o = v.saturating_sub(black[(y & 1) * 2 + (x & 1)]);
        }
    });
    let wb = r.wb;
    let white = (r.white - black.iter().copied().max().unwrap_or(0)) as f32;
    // ponytail: no lens vignetting correction (Sony's 0x7032 table is unread).
    let cam_to_srgb = cam_to_srgb(&xyz_to_cam(&r.model));
    Ok(Cfa { data, w, h, white, wb: [wb[0] / wb[1], 1.0, wb[3] / wb[1]], cam_to_srgb, exposure: SONY_EXPOSURE, vignette: [0.0; 2] })
}

struct Arw {
    d: Mmap,
}

struct Tag {
    tag: u16,
    typ: u16,
    count: u32,
    /// Offset of the value bytes in the buffer the IFD was read from.
    at: usize,
}

/// What the raw IFD (+ SR2) says. Black / WB: R G G B, = CFA order at the crop origin.
struct RawInfo {
    model: String,
    w: usize,
    h: usize,
    compression: u32,
    data: (usize, usize),
    tiles: Option<(usize, usize, Vec<u32>)>,
    curve: [u32; 4],
    /// x, y, w, h; origin moved so the crop starts on R (iiq's develop assumes RGGB).
    crop: (usize, usize, usize, usize),
    black: [u16; 4],
    white: u16,
    wb: [f32; 4],
}

fn oob() -> Error {
    Error::Format("ARW: offset out of bounds".into())
}

/// Little-endian TIFF IFD at `o` of `b`; pointer values are file offsets, `base` is where `b`
/// starts in the file (0 for the file itself, the SR2 block's offset for the decrypted SR2).
fn ifd(b: &[u8], o: usize, base: usize) -> Result<Vec<Tag>> {
    let u16_at = |o: usize| b.get(o..o + 2).map(|x| u16::from_le_bytes([x[0], x[1]])).ok_or_else(oob);
    let n = u16_at(o)? as usize;
    (0..n)
        .map(|i| {
            let e = o + 2 + i * 12;
            let (tag, typ) = (u16_at(e)?, u16_at(e + 2)?);
            let count = u32::from_le_bytes(b.get(e + 4..e + 8).ok_or_else(oob)?.try_into().unwrap());
            let size = [0, 1, 1, 2, 4, 8, 1, 1, 2, 4, 8, 4, 8].get(typ as usize).copied().unwrap_or(1) * count as usize;
            let at = if size <= 4 {
                e + 8
            } else {
                let p = u32::from_le_bytes(b.get(e + 8..e + 12).ok_or_else(oob)?.try_into().unwrap()) as usize;
                p.checked_sub(base).ok_or_else(oob)?
            };
            Ok(Tag { tag, typ, count, at })
        })
        .collect()
}

/// All values of `tag` as u32 (BYTE/UNDEFINED, SHORT/SSHORT, LONG). Empty if absent or out of range.
fn vals(b: &[u8], tags: &[Tag], tag: u16) -> Vec<u32> {
    let Some(t) = tags.iter().find(|t| t.tag == tag) else { return vec![] };
    let n = t.count as usize;
    let fits = |k: usize| b.get(t.at..t.at + k * n).is_some();
    match t.typ {
        1 | 7 if fits(1) => b[t.at..t.at + n].iter().map(|&v| v as u32).collect(),
        3 | 8 if fits(2) => b[t.at..t.at + 2 * n].as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c) as u32).collect(),
        4 | 9 if fits(4) => b[t.at..t.at + 4 * n].as_chunks::<4>().0.iter().map(|c| u32::from_le_bytes(*c)).collect(),
        _ => vec![],
    }
}

/// dcraw's sony_decrypt over whole 32-bit words (big-endian keystream).
fn sony_decrypt(b: &mut [u8], key: u32) {
    let mut pad = [0u32; 128];
    let mut k = key;
    for p in pad.iter_mut().take(4) {
        k = k.wrapping_mul(48828125).wrapping_add(1);
        *p = k;
    }
    pad[3] = pad[3] << 1 | (pad[0] ^ pad[2]) >> 31;
    for p in 4..127 {
        pad[p] = (pad[p - 4] ^ pad[p - 2]) << 1 | (pad[p - 3] ^ pad[p - 1]) >> 31;
    }
    for (i, w) in b.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let p = i + 127;
        pad[p & 127] = pad[(p + 1) & 127] ^ pad[(p + 65) & 127];
        *w = (u32::from_be_bytes(*w) ^ pad[p & 127]).to_be_bytes();
    }
}

impl Arw {
    fn open(p: &Path) -> Result<Self> {
        // SAFETY: read-only map; a file truncated underneath us is the user's problem.
        let d = unsafe { Mmap::map(&File::open(p)?)? };
        if d.len() < 16 || &d[..4] != b"II*\0" {
            return Err(Error::Format("ARW: not a little-endian TIFF".into()));
        }
        Ok(Arw { d })
    }
    fn ifd0(&self) -> Result<Vec<Tag>> {
        ifd(&self.d, u32::from_le_bytes(self.d[4..8].try_into().unwrap()) as usize, 0)
    }
    fn val(&self, tags: &[Tag], tag: u16) -> Option<u32> {
        vals(&self.d, tags, tag).first().copied()
    }
    fn str(&self, tags: &[Tag], tag: u16) -> String {
        let t = tags.iter().find(|t| t.tag == tag);
        let raw = t.and_then(|t| self.d.get(t.at..t.at + t.count as usize)).unwrap_or(&[]);
        let end = raw.iter().position(|&c| c == 0).unwrap_or(raw.len());
        String::from_utf8_lossy(&raw[..end]).trim().to_string()
    }

    /// Decrypted SR2SubIFD (black, WB, white), via IFD0 0xc634 -> SR2Private 0x7200/0x7201/0x7221.
    fn sr2(&self, ifd0: &[Tag]) -> Option<(Vec<u8>, Vec<Tag>)> {
        let le32 = |v: Vec<u32>| Some(u32::from_le_bytes(v.get(..4)?.iter().map(|&x| x as u8).collect::<Vec<_>>().try_into().ok()?));
        let priv_off = le32(vals(&self.d, ifd0, 0xc634))?; // 4 BYTEs
        let pr = ifd(&self.d, priv_off as usize, 0).ok()?;
        let (off, len) = (*vals(&self.d, &pr, 0x7200).first()? as usize, *vals(&self.d, &pr, 0x7201).first()? as usize);
        let key = le32(vals(&self.d, &pr, 0x7221))?; // 4 UNDEFINED
        let mut b = self.d.get(off..off + len)?.to_vec();
        sony_decrypt(&mut b, key);
        let tags = ifd(&b, 0, off).ok()?;
        Some((b, tags))
    }

    fn raw_info(&self) -> Result<RawInfo> {
        let i0 = self.ifd0()?;
        let model = self.str(&i0, 0x110);
        let raw = vals(&self.d, &i0, 0x14a)
            .into_iter()
            .filter_map(|o| ifd(&self.d, o as usize, 0).ok())
            .find(|t| self.val(t, 0x106) == Some(32803))
            .ok_or_else(|| Error::Format("ARW: no CFA raw IFD".into()))?;
        let v = |tag| vals(&self.d, &raw, tag);
        let one = |tag| self.val(&raw, tag);
        let (w, h) = (one(0x100).unwrap_or(0) as usize, one(0x101).unwrap_or(0) as usize);
        let compression = one(0x103).unwrap_or(1);
        let data = (one(0x111).unwrap_or(0) as usize, one(0x117).unwrap_or(0) as usize);
        let tiles = one(0x142).zip(one(0x143)).map(|(tw, th)| (tw as usize, th as usize, v(0x144)));
        let curve = match v(0x7010)[..] {
            [a, b, c, d] => [a, b, c, d],
            _ => [0; 4],
        };

        // SR2 first (as dcraw/rawler), the raw IFD's own copies as fallback.
        let sr2 = self.sr2(&i0);
        let pick = |tag: u16| -> Vec<u32> {
            let s = sr2.as_ref().map(|(b, t)| vals(b, t, tag)).unwrap_or_default();
            if s.is_empty() { v(tag) } else { s }
        };
        let black4 = |b: &[u32]| -> Option<[u16; 4]> {
            match *b {
                [a, b2, c, d, ..] => Some([a as u16, b2 as u16, c as u16, d as u16]),
                [a] => Some([a as u16; 4]),
                _ => None,
            }
        };
        let black = black4(&pick(0x7310)).or_else(|| black4(&pick(0x7300))).unwrap_or([512; 4]);
        let white = pick(0x787f).first().or(v(0xc61d).first()).map_or(16383, |&x| x as u16);
        let wb = match (&pick(0x7313)[..], &pick(0x7303)[..]) {
            ([r, g1, g2, b, ..], _) => [*r as f32, *g1 as f32, *g2 as f32, *b as f32],
            (_, [g1, r, b, g2, ..]) => [*r as f32, *g1 as f32, *g2 as f32, *b as f32],
            _ => [1.0; 4],
        };

        // CFA 0x828e (2x2, 0 R 1 G 2 B) and DefaultCrop 0xc61f / 0xc620.
        let cfa: [u32; 4] = v(0x828e).try_into().unwrap_or([0, 1, 1, 2]);
        let (cx, cy) = match v(0xc61f)[..] {
            [x, y] => (x as usize, y as usize),
            _ => (0, 0),
        };
        let (cw, ch) = match v(0xc620)[..] {
            [a, b] => (a as usize, b as usize),
            _ => (w - cx, h - cy),
        };
        let at = |y: usize, x: usize| cfa[(y & 1) * 2 + (x & 1)];
        let (dx, dy) = [(0, 0), (1, 0), (0, 1), (1, 1)]
            .into_iter()
            .find(|&(dx, dy)| at(cy + dy, cx + dx) == 0 && at(cy + dy + 1, cx + dx + 1) == 2)
            .ok_or_else(|| Error::Unsupported(format!("ARW CFA pattern {cfa:?}")))?;
        let crop = (cx + dx, cy + dy, (cw - dx) & !1, (ch - dy) & !1);
        if crop.2 < 16 || crop.3 < 16 || crop.0 + crop.2 > w || crop.1 + crop.3 > h {
            return Err(Error::Format(format!("ARW: bad crop {crop:?} in {w}x{h}")));
        }
        // black and WB are in colour order R G G B, which is the crop's CFA order now.
        Ok(RawInfo { model, w, h, compression, data, tiles, curve, crop, black, white, wb })
    }

    fn unpack(&self, r: &RawInfo) -> Result<Vec<u16>> {
        let src = self.d.get(r.data.0..).ok_or_else(oob)?;
        match (r.compression, &r.tiles) {
            (1, _) => decode::uncompressed(src, r.w, r.h),
            (32767, _) if r.data.1 == r.w * r.h => decode::craw(src, r.w, r.h, &decode::curve(r.curve)),
            (7, Some((tw, th, offs))) => decode::ljpeg_tiles(&self.d, offs, r.w, r.h, *tw, *th),
            (c, _) => Err(Error::Unsupported(format!("ARW compression {c}"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Pack one cRAW block the way the camera does, then decode it.
    #[test]
    fn craw_block_synthetic() {
        let (max, min, imax, imin) = (1500u128, 1000u128, 3u128, 9u128); // range 500 -> shift 2
        let deltas: Vec<u128> = (0..14).map(|i| i * 9 % 128).collect();
        let mut v = max | min << 11 | imax << 22 | imin << 26;
        for (k, d) in deltas.iter().enumerate() {
            v |= d << (30 + 7 * k);
        }
        let mut pix = [0u16; 16];
        decode::craw_block(&v.to_le_bytes(), &mut pix);
        let mut d = deltas.iter();
        for (i, &p) in pix.iter().enumerate() {
            let want = match i {
                3 => 1500,
                9 => 1000,
                _ => ((*d.next().unwrap() as u16) << 2) + 1000,
            };
            assert_eq!(p, want.min(0x7ff), "pixel {i}");
        }
        // Range < 128: no shift; a delta that overflows 11 bits clips at 0x7ff.
        let v = 2040u128 | 2000 << 11 | 1 << 26 /* imax 0 */ | 127 << 30;
        decode::craw_block(&v.to_le_bytes(), &mut pix);
        assert_eq!(pix[..3], [2040, 2000, 0x7ff]);
        // Curve: identity up to the first knot, then slope 2, 4, 8, 16.
        let c = decode::curve([8000, 10400, 12900, 14100]);
        assert_eq!((c[2000], c[2001], c[2600], c[2601]), (2000, 2002, 3200, 3204));
    }

    /// Camera white -> sRGB white, and the a7R V matrix is invertible and sane.
    #[test]
    fn matrix_maps_white_to_white() {
        let m = cam_to_srgb(&XYZ_TO_CAM_7RM5);
        for row in m {
            assert!((row.iter().sum::<f32>() - 1.0).abs() < 1e-4, "{row:?}");
            assert!(row.iter().all(|v| v.is_finite() && v.abs() < 3.0));
        }
    }

    /// `ARW_SAMPLES`: folder with the raw.pixls.us ILCE-7RM5 files (CC0); skipped if unset.
    fn samples() -> Vec<std::path::PathBuf> {
        let Some(dir) = std::env::var_os("ARW_SAMPLES") else { return vec![] };
        let mut v: Vec<_> = std::fs::read_dir(dir).unwrap().flatten().map(|e| e.path()).filter(|p| is_arw(p)).collect();
        v.sort();
        v
    }

    /// Raw frame vs rawler (dev-dependency only). Uncompressed and lossless: bit-exact.
    /// Lossy (cRAW): rawler dithers inside each tone-curve step, we take the step's centre,
    /// so values agree within half a step (<= 8 DN at 14 bits), mean difference +0.6 DN.
    /// `ARW_SAMPLES=… cargo test -p arw --release -- --ignored`
    #[test]
    #[ignore]
    fn rawler_parity() {
        for p in samples() {
            let (ours, w) = raw_frame(&p).unwrap();
            let theirs = rawler::decode_file(&p).unwrap();
            let rawler::RawImageData::Integer(r) = &theirs.data else { panic!() };
            assert_eq!((w, ours.len()), (theirs.width, r.len()), "{p:?} size");
            let f = Arw::open(&p).unwrap();
            let (b, t) = f.sr2(&f.ifd0().unwrap()).expect("SR2 decrypts");
            assert_eq!(vals(&b, &t, 0x787f), [15360; 3]); // white, as rawler reads it
            let lossy = f.raw_info().unwrap().compression == 32767;
            let (mut diff, mut worst, mut sum) = (0usize, 0i32, 0i64);
            for (&a, &b) in ours.iter().zip(r) {
                let d = a as i32 - b as i32;
                diff += (d != 0) as usize;
                worst = worst.max(d.abs());
                sum += d as i64;
            }
            let mean = sum as f64 / ours.len() as f64;
            eprintln!("{}: {}x{}, {diff} px differ, max |d| {worst}, mean d {mean:.3}", p.display(), w, ours.len() / w);
            if lossy {
                // rawler's dither spans [centre - step/2 - 1/2, centre]: ~+0.6 DN mean offset.
                assert!(worst <= 8 && mean.abs() < 1.0);
            } else {
                assert_eq!(diff, 0);
            }
        }
    }

    /// Developed output: right size, sensible histogram, close to the camera's own JPEG.
    #[test]
    #[ignore]
    fn develop_sanity() {
        for p in samples() {
            let half = decode_half(&p).unwrap();
            assert_eq!((half.width, half.height), (4752, 3168));
            let Pixels::U16(px) = &half.pixels else { panic!() };
            let mut hist = [0usize; 16];
            px.iter().for_each(|&v| hist[v as usize >> 12] += 1);
            let n = px.len() as f64;
            let mean = px.iter().map(|&v| v as f64).sum::<f64>() / n;
            let (dark, clip) = (hist[0] as f64 / n, px.iter().filter(|&&v| v == 0xffff).count() as f64 / n);
            let (mad, emd) = crate::preview_match(&half, &read_preview(&p).unwrap()).unwrap();
            eprintln!("{}: mean {mean:.0} dark {dark:.3} clipped {clip:.4} preview MAD {mad:.2} EMD {emd:.2}", p.display());
            assert!((15000.0..50000.0).contains(&mean) && dark < 0.3 && clip < 0.05);
            assert!(hist.iter().filter(|&&c| c as f64 > n * 0.01).count() >= 6, "histogram {hist:?}");
            assert!(mad < 8.0 && emd < 3.0, "MAD {mad} EMD {emd}");
        }
    }
}
