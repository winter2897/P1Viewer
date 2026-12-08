//! The three ARW raw encodings of the a7R V / ILX-LR1 family. Each returns the whole
//! raw frame (w x h, row-major, sensor values before black subtraction), like rawler.
//! Algorithms follow dcraw / LibRaw (sony_arw2_load_raw, ljpeg_start/ljpeg_row).

use crate::{Error, Result};
use rayon::prelude::*;

fn short() -> Error {
    Error::Format("ARW: raw data truncated".into())
}

/// Compression 1: one little-endian u16 per pixel (14-bit values).
pub fn uncompressed(d: &[u8], w: usize, h: usize) -> Result<Vec<u16>> {
    let d = d.get(..w * h * 2).ok_or_else(short)?;
    let mut out = vec![0u16; w * h];
    out.par_chunks_mut(w).zip(d.par_chunks(w * 2)).for_each(|(o, s)| {
        for (o, s) in o.iter_mut().zip(s.as_chunks::<2>().0) {
            *o = u16::from_le_bytes(*s);
        }
    });
    Ok(out)
}

/// Sony's tone curve for cRAW: 4 knots (tag 0x7010, 14-bit) split 0..4095 into 5
/// segments whose slope doubles each time. Index = 11-bit value << 1; output is 14-bit.
pub fn curve(knots: [u32; 4]) -> Vec<u16> {
    let mut k = [0usize, 0, 0, 0, 0, 4095];
    for i in 0..4 {
        k[i + 1] = ((knots[i] >> 2) & 0xfff) as usize;
    }
    let mut c = vec![0u16; 4096];
    for i in 0..5 {
        for j in k[i] + 1..=k[i + 1] {
            c[j] = c[j - 1].wrapping_add(1 << i);
        }
    }
    c
}

/// One cRAW block: 16 bytes -> 16 same-colour pixels (11-bit): max, min (11 bits each),
/// their positions (4 bits each), then 14 deltas of 7 bits shifted by the block's range.
pub fn craw_block(b: &[u8], pix: &mut [u16; 16]) {
    let v = u128::from_le_bytes(b[..16].try_into().unwrap());
    let max = (v & 0x7ff) as u16;
    let min = (v >> 11 & 0x7ff) as u16;
    let (imax, imin) = ((v >> 22 & 0xf) as usize, (v >> 26 & 0xf) as usize);
    let range = max.saturating_sub(min);
    let sh = (16 - range.leading_zeros()).saturating_sub(7).min(4);
    let mut bit = 30;
    for (i, p) in pix.iter_mut().enumerate() {
        *p = if i == imax {
            max
        } else if i == imin {
            min
        } else {
            let d = (v >> bit & 0x7f) as u16;
            bit += 7;
            ((d << sh) + min).min(0x7ff)
        };
    }
}

/// Compression 32767 at 8 bits/pixel ("Compressed RAW", lossy): each row is w bytes of
/// 32-pixel groups = two 16-byte blocks, the first for even columns, the second for odd.
// ponytail: no dither on the curve (rawler/rawspeed dither, dcraw/LibRaw don't): values sit
// on the curve's steps, at most 8 DN (14-bit) from rawler's dithered ones.
pub fn craw(d: &[u8], w: usize, h: usize, curve: &[u16]) -> Result<Vec<u16>> {
    if !w.is_multiple_of(32) {
        return Err(Error::Unsupported(format!("ARW cRAW width {w}")));
    }
    let d = d.get(..w * h).ok_or_else(short)?;
    let mut out = vec![0u16; w * h];
    out.par_chunks_mut(w).zip(d.par_chunks(w)).for_each(|(o, s)| {
        let mut pix = [0u16; 16];
        for (o, s) in o.as_chunks_mut::<32>().0.iter_mut().zip(s.as_chunks::<32>().0) {
            for half in 0..2 {
                craw_block(&s[half * 16..], &mut pix);
                for (i, &p) in pix.iter().enumerate() {
                    o[2 * i + half] = curve[(p as usize) << 1];
                }
            }
        }
    });
    Ok(out)
}

/// Compression 7 (lossless, a1 / a7R V and later): tw x th tiles, each a lossless-JPEG
/// stream of (tw/2) x (th/2) "pixels" of 4 components = one 2x2 Bayer quad (R G / G B).
pub fn ljpeg_tiles(file: &[u8], offsets: &[u32], w: usize, h: usize, tw: usize, th: usize) -> Result<Vec<u16>> {
    let (cols, rows) = (w.div_ceil(tw), h.div_ceil(th));
    if offsets.len() != cols * rows || !tw.is_multiple_of(2) || !th.is_multiple_of(2) {
        return Err(Error::Format(format!("ARW: {} tiles for {cols}x{rows}", offsets.len())));
    }
    // Decode every tile in parallel, then place them; tiles past the frame edge are cut.
    let tiles: Vec<Vec<u16>> = offsets
        .par_iter()
        .map(|&o| {
            let src = file.get(o as usize..).ok_or_else(short)?;
            let (jw, jh, nc, px) = ljpeg(src)?;
            if (jw, jh, nc) != (tw / 2, th / 2, 4) {
                return Err(Error::Unsupported(format!("ARW LJPEG tile {jw}x{jh}x{nc}")));
            }
            Ok(px)
        })
        .collect::<Result<_>>()?;
    let mut out = vec![0u16; w * h];
    out.par_chunks_mut(w).enumerate().for_each(|(y, o)| {
        let (ty, ry) = (y / th, y % th);
        for tx in 0..cols {
            let t = &tiles[ty * cols + tx];
            // quad row ry/2 holds image rows ry&!1 (components 0,1) and ry|1 (components 2,3)
            let line = &t[(ry / 2) * tw * 2..][..tw * 2];
            let x0 = tx * tw;
            for (q, c) in line.as_chunks::<4>().0.iter().enumerate() {
                for k in 0..2 {
                    if let Some(p) = o.get_mut(x0 + 2 * q + k) {
                        *p = c[(ry & 1) * 2 + k];
                    }
                }
            }
        }
    });
    Ok(out)
}

/// Baseline lossless JPEG (SOF3), all components 1x1, no restart markers.
/// Returns (width, height, components, interleaved samples).
pub fn ljpeg(src: &[u8]) -> Result<(usize, usize, usize, Vec<u16>)> {
    let bad = |s: &str| Error::Format(format!("ARW LJPEG: {s}"));
    if src.get(..2) != Some(&[0xff, 0xd8]) {
        return Err(bad("no SOI"));
    }
    let mut tables: [Option<Huff>; 4] = Default::default();
    let (mut prec, mut w, mut h, mut comps) = (0usize, 0usize, 0usize, Vec::<u8>::new());
    let mut p = 2;
    loop {
        // markers: FF xx, then a big-endian length that includes itself
        while src.get(p) == Some(&0xff) && src.get(p + 1) == Some(&0xff) {
            p += 1;
        }
        let (m, len) = match src.get(p..p + 4) {
            Some(b) if b[0] == 0xff => (b[1], u16::from_be_bytes([b[2], b[3]]) as usize),
            _ => return Err(bad("bad marker")),
        };
        let seg = src.get(p + 4..p + 2 + len).ok_or_else(|| bad("segment past end"))?;
        p += 2 + len;
        match m {
            0xc3 => {
                prec = seg[0] as usize;
                h = u16::from_be_bytes([seg[1], seg[2]]) as usize;
                w = u16::from_be_bytes([seg[3], seg[4]]) as usize;
                let n = seg[5] as usize;
                comps = (0..n).map(|i| seg[6 + 3 * i]).collect();
                if (0..n).any(|i| seg[7 + 3 * i] != 0x11) {
                    return Err(Error::Unsupported("ARW LJPEG: subsampled (YCbCr M/S RAW)".into()));
                }
            }
            0xc4 => {
                let mut s = seg;
                while s.len() > 17 {
                    let id = (s[0] & 3) as usize;
                    let counts: [u8; 16] = s[1..17].try_into().unwrap();
                    let n: usize = counts.iter().map(|&c| c as usize).sum();
                    let vals = s.get(17..17 + n).ok_or_else(|| bad("DHT"))?;
                    tables[id] = Some(Huff::new(&counts, vals));
                    s = &s[17 + n..];
                }
            }
            0xdd => return Err(Error::Unsupported("ARW LJPEG: restart markers".into())),
            0xda => {
                let n = seg[0] as usize;
                if n != comps.len() || w == 0 || !(2..=16).contains(&prec) {
                    return Err(bad("SOS before/unlike SOF3"));
                }
                let tbl: Vec<&Huff> = (0..n)
                    .map(|i| tables[(seg[2 + 2 * i] >> 4 & 3) as usize].as_ref().ok_or_else(|| bad("missing DHT")))
                    .collect::<Result<_>>()?;
                let pred = seg[1 + 2 * n] as usize;
                let pt = (seg[3 + 2 * n] & 0xf) as usize;
                if !(1..=7).contains(&pred) || pt >= prec {
                    return Err(bad("predictor"));
                }
                let px = scan(&src[p..], &tbl, w, h, pred, 1 << (prec - pt - 1));
                return Ok((w, h, n, px));
            }
            _ => {}
        }
    }
}

fn scan(d: &[u8], tbl: &[&Huff], w: usize, h: usize, pred: usize, base: u16) -> Vec<u16> {
    let nc = tbl.len();
    let s = w * nc;
    let mut out = vec![0u16; s * h];
    let mut bits = Bits { d, pos: 0, acc: 0, n: 0 };
    for y in 0..h {
        for x in 0..w {
            for (c, t) in tbl.iter().enumerate() {
                let i = y * s + x * nc + c;
                let p = if x == 0 && y == 0 {
                    base
                } else if y == 0 {
                    out[i - nc]
                } else if x == 0 {
                    out[i - s]
                } else {
                    let (a, b, cc) = (out[i - nc] as i32, out[i - s] as i32, out[i - s - nc] as i32);
                    (match pred {
                        1 => a,
                        2 => b,
                        3 => cc,
                        4 => a + b - cc,
                        5 => a + ((b - cc) >> 1),
                        6 => b + ((a - cc) >> 1),
                        _ => (a + b) >> 1,
                    }) as u16
                };
                out[i] = p.wrapping_add(t.diff(&mut bits) as u16);
            }
        }
    }
    out
}

/// Huffman table as a 16-bit lookup: code (left-aligned) -> (code length, SSSS).
struct Huff {
    lut: Vec<(u8, u8)>,
}
impl Huff {
    fn new(counts: &[u8; 16], vals: &[u8]) -> Self {
        let mut lut = vec![(0u8, 0u8); 1 << 16];
        let (mut code, mut k) = (0usize, 0);
        for len in 1..=16 {
            for _ in 0..counts[len - 1] {
                let span = 1 << (16 - len);
                if let Some(e) = lut.get_mut(code * span..(code + 1) * span) {
                    e.fill((len as u8, vals[k]));
                }
                code += 1;
                k += 1;
            }
            code <<= 1;
        }
        Huff { lut }
    }
    #[inline(always)]
    fn diff(&self, b: &mut Bits) -> i32 {
        let (len, ssss) = self.lut[b.peek16() as usize];
        b.skip(len.max(1) as u32); // len 0 = invalid code: skip a bit rather than spin
        match ssss {
            0 => 0,
            16 => -32768,
            n => {
                let v = b.get(n as u32) as i32;
                if v < 1 << (n - 1) { v - (1 << n) + 1 } else { v }
            }
        }
    }
}

/// MSB-first JPEG entropy bits: FF 00 is a literal FF, any other FF xx ends the data.
struct Bits<'a> {
    d: &'a [u8],
    pos: usize,
    acc: u64,
    n: u32,
}
impl Bits<'_> {
    #[inline(always)]
    fn fill(&mut self) {
        while self.n <= 56 {
            let mut b = 0;
            if let Some(&x) = self.d.get(self.pos) {
                if x != 0xff {
                    b = x;
                    self.pos += 1;
                } else if self.d.get(self.pos + 1) == Some(&0) {
                    b = 0xff;
                    self.pos += 2;
                }
            }
            self.acc |= (b as u64) << (56 - self.n);
            self.n += 8;
        }
    }
    #[inline(always)]
    fn peek16(&mut self) -> u32 {
        self.fill();
        (self.acc >> 48) as u32
    }
    #[inline(always)]
    fn skip(&mut self, k: u32) {
        self.acc <<= k;
        self.n -= k;
    }
    #[inline(always)]
    fn get(&mut self, k: u32) -> u32 {
        self.fill();
        let v = (self.acc >> (64 - k)) as u32;
        self.skip(k);
        v
    }
}
