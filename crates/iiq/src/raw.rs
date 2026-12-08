//! IIQ RAW unpacking + Phase One sensor calibration (black, flat field, defects).
//! Everything is driven by the Phase One directory tags, not by camera model.
//! Algorithms follow LibRaw / rawler (phase_one_load_raw_c/_s, phase_one_correct,
//! phase_one_flat_field); `tests::rawler_parity` checks we match rawler bit-for-bit.

use crate::{oob, Error, Iiq, Result};
use rayon::prelude::*;
use std::path::Path;

/// Black-subtracted, calibrated Bayer data of the active area, 16-bit scale.
pub struct Cfa {
    pub data: Vec<u16>,
    pub w: usize,
    pub h: usize,
    /// Clip level of `data` (raw max minus black).
    pub white: f32,
    /// As-shot WB multipliers, green = 1.
    pub wb: [f32; 3],
    /// Linear camera RGB (white balanced) -> linear sRGB.
    pub cam_to_srgb: [[f32; 3]; 3],
    /// Linear gain the camera's rendering applies: its sensor gain steps in whole stops
    /// from ISO 125, in-between ISOs (100, 160, 640…) are a ±1/3 stop push in rendering.
    pub exposure: f32,
    /// Radial falloff correction 1 + a r² + b r⁴ (r = 1 at the corners); zero if lens unknown.
    pub vignette: [f32; 2],
}

/// Bayer colour at active-area (row, col): 0 R, 1 G, 2 B.
// ponytail: RGGB hardcoded (rawler's DB says RGGB for every iXM); no IIQ tag carries it.
#[inline(always)]
pub(crate) fn fc(row: usize, col: usize) -> usize {
    [[0, 1], [1, 2]][row & 1][col & 1]
}

/// ROMM (ProPhoto) -> linear sRGB, for files that only carry tag 0x106 (camera -> ROMM).
const RGB_ROMM: [[f32; 3]; 3] =
    [[2.034193, -0.727420, -0.306766], [-0.228811, 1.231729, -0.002922], [-0.008565, -0.153273, 1.161839]];

/// `bad_pixels`: also fix single bad pixels (rawler doesn't; off only for the parity test).
pub(crate) fn load(path: &Path, bad_pixels: bool) -> Result<Cfa> {
    let f = Iiq::open(path)?;
    let dir = f.p1_dir()?;
    let tag = |t: u32| dir.iter().find(|e| e.0 == t).map(|e| (e.1 as usize, e.2 as usize));
    let val = |t: u32| tag(t).map(|e| e.1).ok_or_else(|| Error::Format(format!("missing tag {t:#x}")));
    let f32s = |t: u32, n: usize| -> Option<Vec<f32>> {
        let (len, off) = tag(t)?;
        let b = f.d.get(8 + off..8 + off + 4 * n).filter(|_| len >= 4 * n)?;
        Some(b.as_chunks::<4>().0.iter().map(|c| f32::from_le_bytes(*c)).collect())
    };

    let (rw, rh) = (val(0x108)?, val(0x109)?);
    let (left, top, w, h) = (val(0x10a)?, val(0x10b)?, val(0x10c)?, val(0x10d)?);
    let fmt = val(0x10e)?;
    if w < 16 || h < 16 || left + w > rw || top + h > rh {
        return Err(Error::Format(format!("bad geometry {rw}x{rh} active {w}x{h}+{left}+{top}")));
    }
    // LibRaw: 14-bit formats are scaled by 4, black (0x21d) is in that 16-bit scale.
    let shift = match fmt {
        3 | 5 | 6 => 2,
        8 => 0,
        _ => return Err(Error::Unsupported(format!("IIQ compression {fmt}"))),
    };
    let black = tag(0x21d).map_or(0, |e| e.1) as i32;
    let data = f.d.get(8 + val(0x10f)?..).ok_or_else(oob)?;
    let strips = 8 + val(0x21c)?;
    f.d.get(strips..strips + rh * 4).ok_or_else(oob)?;

    let wb = f32s(0x107, 3).filter(|v| v.iter().all(|x| x.is_finite() && *x > 0.0));
    let wb = wb.map_or([1.0; 3], |v| [v[0] / v[1], 1.0, v[2] / v[1]]);
    // 0x226 matches the Adobe-derived camera->sRGB matrix closely; 0x106 is camera->ROMM.
    let cam_to_srgb = if let Some(m) = f32s(0x226, 9) {
        mat(&m)
    } else if let Some(m) = f32s(0x106, 9) {
        mul(&RGB_ROMM, &mat(&m))
    } else {
        [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]]
    };

    let calib = tag(0x110).map(|(_, off)| sensor_calibration(&f, 8 + off)).transpose()?.unwrap_or_default();
    let flats: Vec<Flat> = calib.flats.into_iter().filter_map(|f| f.prepare(left, top)).collect();

    let mut out = vec![0u16; w * h];
    let res: Result<()> = out.par_chunks_mut(w).enumerate().try_for_each_init(
        || vec![0u16; rw],
        |row, (y, o)| {
            let sy = y + top;
            let off = f.u32(strips + sy * 4)? as usize;
            let src = data.get(off..).ok_or_else(oob)?;
            match fmt {
                6 => decode_sv2(src, row),
                _ => decode_l(src, row, fmt == 5),
            }
            for (o, &v) in o.iter_mut().zip(&row[left..left + w]) {
                *o = (((v as i32) << shift) - black).clamp(0, 0xffff) as u16;
            }
            for fl in &flats {
                fl.apply_row(y, o);
            }
            Ok(())
        },
    );
    res?;
    let defects: Vec<_> = calib.defects.into_iter().filter(|d| bad_pixels || d[2] != 129).collect();
    fix_defects(&mut out, w, h, &defects, left, top);
    let white = (if shift == 2 { 0x3fff << 2 } else { 0xffff } - black) as f32;
    // Measured against the (vignetting-corrected) embedded previews of 414 frames at f/5.6-9;
    // residual within ±2% across the radius. Other lenses: no correction (no data).
    let lens = tag(0x412).map(|(len, off)| f.str_at(8 + off, len)).unwrap_or_default();
    let vignette = if lens.contains("RSM 80mm") { [0.1899, 0.0156] } else { [0.0; 2] };
    // Measured on the samples: preview vs RAW offset is -1/3 stop at ISO 100/400, 0 at
    // 125/250/500/1000/4000, +1/3 at 160/640/1250 (sd < 0.05 stop). // ponytail: GS120 ISO ladder unverified.
    let exposure = f.meta()?.iso.filter(|&i| i > 0).map_or(1.0, |i| {
        let r = i as f32 / 125.0;
        r / 2f32.powf(r.log2().round())
    });
    Ok(Cfa { data: out, w, h, white, wb, cam_to_srgb, exposure, vignette })
}

fn mat(v: &[f32]) -> [[f32; 3]; 3] {
    [[v[0], v[1], v[2]], [v[3], v[4], v[5]], [v[6], v[7], v[8]]]
}
fn mul(a: &[[f32; 3]; 3], b: &[[f32; 3]; 3]) -> [[f32; 3]; 3] {
    std::array::from_fn(|i| std::array::from_fn(|j| (0..3).map(|k| a[i][k] * b[k][j]).sum()))
}

// --- bitstream ---------------------------------------------------------------

/// MSB-first bits out of little-endian u32 words; reads zeros past the end.
#[derive(Clone)]
struct Bits<'a> {
    d: &'a [u8],
    pos: usize,
    buf: u64, // valid bits are left-aligned
    n: u32,
}
impl<'a> Bits<'a> {
    fn new(d: &'a [u8]) -> Self {
        Bits { d, pos: 0, buf: 0, n: 0 }
    }
    #[inline(always)]
    fn fill(&mut self) {
        if self.n <= 32 {
            let w = match self.d.get(self.pos..self.pos + 4) {
                Some(b) => u32::from_le_bytes(b.try_into().unwrap()),
                None => {
                    let mut b = [0u8; 4];
                    let rest = self.d.get(self.pos..).unwrap_or(&[]);
                    b[..rest.len().min(4)].copy_from_slice(&rest[..rest.len().min(4)]);
                    u32::from_le_bytes(b)
                }
            };
            self.buf |= (w as u64) << (32 - self.n);
            self.n += 32;
            self.pos += 4;
        }
    }
    #[inline(always)]
    fn peek(&mut self, k: u32) -> u32 {
        self.fill();
        self.buf.checked_shr(64 - k).unwrap_or(0) as u32
    }
    #[inline(always)]
    fn skip(&mut self, k: u32) {
        self.buf = self.buf.checked_shl(k).unwrap_or(0);
        self.n -= k;
    }
    #[inline(always)]
    fn get(&mut self, k: u32) -> u32 {
        let v = self.peek(k);
        self.skip(k);
        v
    }
}

// --- decoders (output: 14-bit values, or 16-bit for format 8) ----------------

/// IIQ L / L16 / S (formats 3, 8, 5). // ponytail: untested, no sample in these formats.
fn decode_l(src: &[u8], out: &mut [u16], nonlinear: bool) {
    const LEN: [u32; 10] = [8, 7, 6, 9, 11, 10, 5, 12, 14, 13];
    let mut b = Bits::new(src);
    let (mut pred, mut len) = ([0u32; 2], [0u32; 2]);
    let w8 = out.len() & !7;
    for (col, o) in out.iter_mut().enumerate() {
        if col >= w8 {
            len = [14, 14];
        } else if col & 7 == 0 {
            for l in &mut len {
                let mut j = 0;
                while j < 5 && b.get(1) == 0 {
                    j += 1;
                }
                if j > 0 {
                    *l = LEN[(j - 1) * 2 + b.get(1) as usize];
                }
            }
        }
        let i = len[col & 1];
        let p = &mut pred[col & 1];
        *p = if i == 14 { b.get(16) } else { p.wrapping_add(b.get(i)).wrapping_add(1).wrapping_sub(1 << (i - 1)) };
        let v = *p as u16;
        *o = if nonlinear && v < 256 { (v as f32 * v as f32 / 3.969 + 0.5) as u16 } else { v };
    }
}

/// IIQ S v2 ("IIQ 14 Smart"), format 6: clusters of 8 pixels, even/odd predictors.
fn decode_sv2(src: &[u8], out: &mut [u16]) {
    const USED_CORR: [u32; 8] = [3, 3, 3, 3, 1, 1, 1, 1];
    const EXTRA: [u32; 8] = [1, 2, 3, 4, 0, 0, 0, 0];
    const IND: [u32; 32] = [
        9, 8, 0, 7, 6, 6, 5, 5, 1, 1, 1, 1, 4, 4, 4, 4, 3, 3, 3, 3, 3, 3, 3, 3, 2, 2, 2, 2, 2, 2, 2, 2,
    ];
    const SKIP: [u32; 32] = [
        5, 5, 5, 5, 4, 4, 4, 4, 3, 3, 3, 3, 3, 3, 3, 3, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2,
    ];
    let mut b = Bits::new(src);
    let base = b.get(16) & 7;
    let sub = 17 - base;
    let (mut bc, mut prev) = ([0u32; 2], [0u32; 2]);
    for cl in out.chunks_mut(8) {
        if cl.len() < 8 {
            cl.iter_mut().for_each(|p| *p = b.get(14) as u16);
            continue;
        }
        for c in &mut bc {
            let idx = b.peek(7);
            b.skip(2);
            if idx >= 32 {
                *c = ((idx >> 5) + *c).saturating_sub(2).min(9); // clamp only bites on corrupt data
            } else {
                *c = IND[idx as usize];
                b.skip(SKIP[idx as usize]);
            }
        }
        let save = b.clone();
        let x = b.peek(3) as usize;
        b.skip(USED_CORR[x]);
        let nbits = base + EXTRA[x];
        let corr = bc.map(|c| c.saturating_sub(EXTRA[x]));
        let diff = bc.map(|c| 0xffffu32 >> (sub - c));
        let p0 = prev;
        let mut check = 0;
        for (i, px) in cl.iter_mut().enumerate() {
            let k = i & 1;
            let v = if bc[k] == 9 {
                b.get(14)
            } else {
                let t = prev[k].wrapping_add(b.get(nbits) << corr[k]).wrapping_sub(diff[k]);
                check |= t;
                t
            };
            *px = v as u16;
            prev[k] = v;
        }
        if check & !0x3fff != 0 {
            // Same recovery as rawler: redo the cluster with signed, clamped maths.
            b = save;
            b.skip(USED_CORR[x]);
            prev = p0;
            for (i, px) in cl.iter_mut().enumerate() {
                let k = i & 1;
                let v = if bc[k] == 9 {
                    b.get(14)
                } else {
                    (prev[k] as i32 + (b.get(nbits) << corr[k]) as i32 - diff[k] as i32).clamp(0, 0x3fff) as u32
                };
                *px = v as u16;
                prev[k] = v;
            }
        }
    }
}

// --- sensor calibration (tag 0x110) --------------------------------------------

#[derive(Default)]
struct Calib {
    defects: Vec<[u16; 3]>, // col, row, type (sensor coordinates)
    flats: Vec<RawFlat>,
}
struct RawFlat {
    nc: usize,
    head: [usize; 8],
    vals: Vec<f32>,
}

fn sensor_calibration(f: &Iiq, base: usize) -> Result<Calib> {
    let entries = base + f.u32(base + 8)? as usize;
    let n = f.u32(entries)? as usize;
    let mut c = Calib::default();
    for i in 0..n.min(4096) {
        let e = entries + 8 + i * 12;
        let (tag, len, off) = (f.u32(e)?, f.u32(e + 4)? as usize, base + f.u32(e + 8)? as usize);
        let u16s = |n: usize| -> Result<Vec<u16>> { (0..n).map(|k| f.u16(off + 2 * k)).collect() };
        match tag {
            0x400 => {
                c.defects = u16s(len / 2)?.as_chunks::<4>().0.iter().map(|d| [d[0], d[1], d[2]]).collect();
            }
            0x401 | 0x410 | 0x416 | 0x40b => {
                let head = u16s(8)?.iter().map(|&v| v as usize).collect::<Vec<_>>().try_into().unwrap();
                let vals = if tag == 0x401 {
                    (0..len.saturating_sub(16) / 4)
                        .map(|k| f.u32(off + 16 + 4 * k).map(f32::from_bits))
                        .collect::<Result<_>>()?
                } else {
                    (0..len.saturating_sub(16) / 2).map(|k| f.u16(off + 16 + 2 * k).map(|v| v as f32 / 32768.0)).collect::<Result<_>>()?
                };
                c.flats.push(RawFlat { nc: if tag == 0x40b { 4 } else { 2 }, head, vals });
            }
            _ => {} // 0x43a/0x43b etc: unknown, neutral in the samples
        }
    }
    Ok(c)
}

/// Flat field: gains on a grid (head[4] x head[5] px cells), bilinearly interpolated.
/// nc=2: one gain for all pixels; nc=4: separate R and B gains, green untouched.
struct Flat {
    nc: usize,
    wide: usize,
    // grid origin / step / covered extent, in active-area coordinates
    x0: isize,
    y0: isize,
    sx: usize,
    sy: usize,
    x_end: isize,
    y_end: isize,
    vals: Vec<f32>, // [node_y][node_x][nc/2]
}
impl RawFlat {
    fn prepare(self, left: usize, top: usize) -> Option<Flat> {
        let h = self.head;
        if h[2] * h[3] * h[4] * h[5] == 0 {
            return None;
        }
        let wide = h[2].div_ceil(h[4]);
        let high = h[3].div_ceil(h[5]);
        if self.vals.len() < wide * high * self.nc / 2 {
            return None;
        }
        let (x0, y0) = (h[0] as isize - left as isize, h[1] as isize - top as isize);
        Some(Flat {
            nc: self.nc,
            wide,
            x0,
            y0,
            sx: h[4],
            sy: h[5],
            x_end: x0 + (h[2] - h[4]) as isize,
            y_end: y0 + (h[3] - h[5]) as isize,
            vals: self.vals,
        })
    }
}
impl Flat {
    fn apply_row(&self, y: usize, row: &mut [u16]) {
        let yy = y as isize;
        if yy < self.y0 || yy >= self.y_end {
            return;
        }
        let k = self.nc / 2;
        let (yi, t) = ((yy - self.y0) as usize / self.sy, ((yy - self.y0) as usize % self.sy) as f32 / self.sy as f32);
        let node = |gy: usize, gx: usize, c: usize| self.vals[(gy * self.wide + gx) * k + c];
        let start = self.x0.max(0) as usize;
        let end = (self.x_end.max(0) as usize).min(row.len());
        for (col, v) in row.iter_mut().enumerate().take(end).skip(start) {
            let c = if k == 2 {
                match fc(y, col) {
                    0 => 0,
                    2 => 1,
                    _ => continue,
                }
            } else {
                0
            };
            let rel = (col as isize - self.x0) as usize;
            let (xi, s) = (rel / self.sx, (rel % self.sx) as f32 / self.sx as f32);
            let a = node(yi, xi, c) + t * (node(yi + 1, xi, c) - node(yi, xi, c));
            let b = node(yi, xi + 1, c) + t * (node(yi + 1, xi + 1, c) - node(yi, xi + 1, c));
            let g = a + s * (b - a);
            *v = ((*v as f32 * g) as i32).clamp(0, 0xffff) as u16;
        }
    }
}

/// LibRaw phase_one_correct, tag 0x400: bad columns (131/137) and bad pixels (129).
fn fix_defects(img: &mut [u16], w: usize, h: usize, defects: &[[u16; 3]], left: usize, top: usize) {
    let px = |img: &[u16], r: isize, c: isize| {
        let r = if r < 0 { -r } else if r >= h as isize { 2 * (h as isize - 1) - r } else { r };
        let c = if c < 0 { -c } else if c >= w as isize { 2 * (w as isize - 1) - c } else { c };
        img[r as usize * w + c as usize] as i32
    };
    const DIR: [(isize, isize); 12] =
        [(-1, -1), (-1, 1), (1, -1), (1, 1), (-2, 0), (0, -2), (0, 2), (2, 0), (-2, -2), (-2, 2), (2, -2), (2, 2)];
    for &[col, row, typ] in defects {
        let Some(c) = (col as usize).checked_sub(left).filter(|&c| c < w) else { continue };
        let fix = |img: &[u16], r: usize| -> u16 {
            let (ri, ci) = (r as isize, c as isize);
            if typ == 129 {
                let j = if fc(r, c) == 1 { 0 } else { 4 };
                let s: i32 = DIR[j..j + 8].iter().map(|d| px(img, ri + d.0, ci + d.1)).sum();
                ((s + 4) / 8) as u16
            } else if fc(r, c) == 1 {
                let v: [i32; 4] = std::array::from_fn(|i| px(img, ri + DIR[i].0, ci + DIR[i].1));
                let sum: i32 = v.iter().sum();
                let max = (0..4).max_by_key(|&i| ((v[i] << 2) - sum).abs()).unwrap();
                ((sum - v[max]) as f32 / 3.0 + 0.5) as u16
            } else {
                let diag: i32 = DIR[8..].iter().map(|d| px(img, ri + d.0, ci + d.1)).sum();
                let horiz = px(img, ri, ci - 2) + px(img, ri, ci + 2);
                (0.5 + diag as f32 * 0.0732233 + horiz as f32 * 0.3535534) as u16
            }
        };
        match typ {
            131 | 137 => {
                for r in 0..h {
                    img[r * w + c] = fix(img, r);
                }
            }
            129 => {
                let Some(r) = (row as usize).checked_sub(top).filter(|&r| r < h) else { continue };
                img[r * w + c] = fix(img, r);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    /// Our raw (before demosaic) vs rawler 0.8 on the same file. Slow-ish: run with
    /// `cargo test -p iiq --release -- --ignored`.
    #[test]
    #[ignore]
    fn rawler_parity() {
        for p in [
            "/Users/haiquan/UDT/PhaseOne/P1/100PHASE/P0041706.IIQ",
            "/Users/haiquan/UDT/PhaseOne/P1/101PHASE/P0041900.IIQ",
        ] {
            if !std::path::Path::new(p).exists() {
                continue;
            }
            let ours = super::load(p.as_ref(), false).unwrap();
            let theirs = rawler::decode_file(p).unwrap();
            let rawler::RawImageData::Integer(r) = &theirs.data else { panic!() };
            let (mut diff, mut big) = (0usize, 0usize);
            for y in 0..ours.h {
                for x in 0..ours.w {
                    let a = ours.data[y * ours.w + x] as i32;
                    let b = r[(y + 104) * theirs.width + x + 100] as i32;
                    diff += (a != b) as usize;
                    big += ((a - b).abs() > 1) as usize;
                }
            }
            eprintln!("{p}: {diff} px differ, {big} by more than 1");
            assert_eq!(big, 0);
        }
    }
}
