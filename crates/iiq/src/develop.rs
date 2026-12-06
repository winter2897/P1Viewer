//! Bayer -> sRGB: WB, RCD demosaic (Luis Sanz Rodríguez, as in darktable/librtprocess),
//! camera->sRGB matrix, camera-look tone curve (sRGB-encoded) to U16. Tiled, parallel over row bands.

use crate::raw::{fc, Cfa};
use rayon::prelude::*;

const BAND: usize = 64; // output rows per rayon task
const TW: usize = 512; // output cols per tile
const B: usize = 9; // RCD needs 9 px of context
const EPS: f32 = 1e-5;
const EPSSQ: f32 = 1e-10;

/// "Camera look": linear sRGB -> sRGB-encoded output, at log2(linear) = -12, -11.75, … 0.
/// Fitted (one curve for R, G, B) so the RAW matches the camera's embedded preview:
/// ~1.5 stop lift + S-curve, white at linear ~0.42. Fitted on 104 frames of both sample
/// folders (after vignetting + ISO gain), checked on 103 others; see `iiqcheck`.
const LOOK: [f32; 49] = [
    0.0079, 0.0079, 0.0079, 0.0079, 0.0079, 0.0079, 0.0079, 0.0079, 0.0096, 0.0118, 0.0146, 0.0184, 0.0238,
    0.0307, 0.0392, 0.0495, 0.0624, 0.0779, 0.0955, 0.1152, 0.1367, 0.1604, 0.1865, 0.2159, 0.2487, 0.2847,
    0.3242, 0.3680, 0.4153, 0.4662, 0.5188, 0.5732, 0.6294, 0.6840, 0.7357, 0.7856, 0.8306, 0.8708, 0.9056,
    0.9360, 0.9628, 0.9820, 0.9964, 0.9999, 1.0000, 1.0000, 1.0000, 1.0000, 1.0000,
];
fn look(v: f32) -> f32 {
    if v <= 1.0 / 4096.0 {
        return LOOK[0];
    }
    let t = (v.log2() + 12.0) * 4.0;
    let i = (t as usize).min(LOOK.len() - 2);
    let f = (t - i as f32).min(1.0);
    LOOK[i] + f * (LOOK[i + 1] - LOOK[i])
}

struct Colour {
    mul: [f32; 3], // wb * exposure / white
    m: [[f32; 3]; 3],
    lut: Vec<u16>, // linear [0,1] in 1/65535 steps -> output u16
    vig: [f32; 2], // radial gain 1 + a r² + b r⁴, r = 1 at the corners
    half_w: f32,
    half_h: f32,
    inv_d2: f32,
}
impl Colour {
    fn new(c: &Cfa) -> Self {
        let lut = (0..=0xffff).map(|i| (look(i as f32 / 65535.0) * 65535.0 + 0.5) as u16).collect();
        let (half_w, half_h) = (c.w as f32 / 2.0, c.h as f32 / 2.0);
        let inv_d2 = 1.0 / (half_w * half_w + half_h * half_h);
        Colour { mul: c.wb.map(|g| g * c.exposure / c.white), m: c.cam_to_srgb, lut, vig: c.vignette, half_w, half_h, inv_d2 }
    }
    /// Vignetting gain at active-area pixel centre (y, x).
    #[inline(always)]
    fn gain(&self, y: f32, x: f32) -> f32 {
        let (dy, dx) = (y + 0.5 - self.half_h, x + 0.5 - self.half_w);
        let r2 = (dx * dx + dy * dy) * self.inv_d2;
        1.0 + r2 * (self.vig[0] + r2 * self.vig[1])
    }
    #[inline(always)]
    fn out(&self, r: f32, g: f32, b: f32, o: &mut [u16]) {
        for i in 0..3 {
            let v = self.m[i][0] * r + self.m[i][1] * g + self.m[i][2] * b;
            o[i] = self.lut[(v.clamp(0.0, 1.0) * 65535.0 + 0.5) as usize];
        }
    }
}

/// 2x2 binning, no demosaic: each Bayer quad -> one RGB pixel.
pub(crate) fn half(c: &Cfa) -> (usize, usize, Vec<u16>) {
    let col = Colour::new(c);
    let (w, h) = (c.w / 2, c.h / 2);
    let mut out = vec![0u16; w * h * 3];
    out.par_chunks_mut(w * 3).enumerate().for_each(|(y, o)| {
        for x in 0..w {
            let mut s = [0f32; 3];
            for (dy, dx) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
                let (r, cc) = (2 * y + dy, 2 * x + dx);
                let k = fc(r, cc);
                s[k] += c.data[r * c.w + cc] as f32;
            }
            let g = col.gain(2.0 * y as f32 + 0.5, 2.0 * x as f32 + 0.5);
            let v: [f32; 3] = std::array::from_fn(|k| (s[k] * g * col.mul[k] * if k == 1 { 0.5 } else { 1.0 }).min(1.0));
            col.out(v[0], v[1], v[2], &mut o[x * 3..x * 3 + 3]);
        }
    });
    (w, h, out)
}

/// Full-resolution RCD demosaic + colour.
pub(crate) fn full(c: &Cfa) -> Vec<u16> {
    let col = Colour::new(c);
    let w = c.w;
    let mut out = vec![0u16; w * c.h * 3];
    out.par_chunks_mut(w * 3 * BAND).enumerate().for_each_init(Tile::new, |t, (band, o)| {
        let (y0, bh) = (band * BAND, o.len() / (w * 3));
        for x0 in (0..w).step_by(TW) {
            let bw = TW.min(w - x0);
            t.run(c, &col, y0, x0, bh, bw, o);
        }
    });
    out
}

struct Tile {
    cfa: Vec<f32>,
    rgb: [Vec<f32>; 3],
    hv: Vec<f32>, // vertical high-pass², later reused for P diagonal
    hh: Vec<f32>, // horizontal high-pass², later reused for Q diagonal
    vh: Vec<f32>,
    lpf: Vec<f32>,
    pq: Vec<f32>,
}

impl Tile {
    fn new() -> Self {
        let n = (BAND + 2 * B) * (TW + 2 * B);
        let v = || vec![0f32; n];
        Tile { cfa: v(), rgb: [v(), v(), v()], hv: v(), hh: v(), vh: v(), lpf: v(), pq: v() }
    }

    #[allow(clippy::too_many_arguments)]
    fn run(&mut self, c: &Cfa, col: &Colour, y0: usize, x0: usize, bh: usize, bw: usize, out: &mut [u16]) {
        let (th, tw) = (bh + 2 * B, bw + 2 * B);
        let (w1, w2, w3, w4) = (tw, 2 * tw, 3 * tw, 4 * tw);
        // tile (i, j) <-> image (y0 + i - B, x0 + j - B); mirroring keeps Bayer parity.
        let refl = |v: isize, n: usize| -> usize {
            let n = n as isize;
            (if v < 0 { -v } else if v >= n { 2 * (n - 1) - v } else { v }) as usize
        };
        let color = |i: usize, j: usize| fc(y0 + i + B, x0 + j + B); // same parity as -B
        let ng = |i: usize| if color(i, 0) == 1 { 1 } else { 0 }; // first non-green col of tile row i
        let Tile { cfa, rgb, hv, hh, vh, lpf, pq } = self;
        let [r_, g_, b_] = rgb;

        // Step 0: load, vignetting, white balance, clip.
        for i in 0..th {
            let sy = refl(y0 as isize + i as isize - B as isize, c.h);
            let row = &c.data[sy * c.w..(sy + 1) * c.w];
            for j in 0..tw {
                let sx = refl(x0 as isize + j as isize - B as isize, c.w);
                let k = color(i, j);
                let v = (row[sx] as f32 * col.mul[k] * col.gain(sy as f32, sx as f32)).min(1.0);
                let idx = i * tw + j;
                cfa[idx] = v;
                r_[idx] = v;
                g_[idx] = v;
                b_[idx] = v;
            }
        }

        // Step 1: vertical/horizontal discrimination.
        let hp = |x: &[f32], i: usize, s: usize| {
            let d = (x[i - 3 * s] - x[i - s] - x[i + s] + x[i + 3 * s]) - 3.0 * (x[i - 2 * s] + x[i + 2 * s]) + 6.0 * x[i];
            d * d
        };
        for i in 3..th - 3 {
            for j in 3..tw - 3 {
                let idx = i * tw + j;
                hv[idx] = hp(cfa, idx, w1);
                hh[idx] = hp(cfa, idx, 1);
            }
        }
        for i in 4..th - 4 {
            for j in 4..tw - 4 {
                let idx = i * tw + j;
                let v = (hv[idx - w1] + hv[idx] + hv[idx + w1]).max(EPSSQ);
                let h = (hh[idx - 1] + hh[idx] + hh[idx + 1]).max(EPSSQ);
                vh[idx] = v / (v + h);
            }
        }

        // Step 2: low-pass at R/B sites.
        for i in 2..th - 2 {
            for j in (2 + ng(i)..tw - 2).step_by(2) {
                let idx = i * tw + j;
                lpf[idx] = cfa[idx]
                    + 0.5 * (cfa[idx - w1] + cfa[idx + w1] + cfa[idx - 1] + cfa[idx + 1])
                    + 0.25 * (cfa[idx - w1 - 1] + cfa[idx - w1 + 1] + cfa[idx + w1 - 1] + cfa[idx + w1 + 1]);
            }
        }

        // Step 3: green at R/B sites.
        for i in 4..th - 4 {
            for j in (4 + ng(i)..tw - 4).step_by(2) {
                let idx = i * tw + j;
                let x = &cfa[..];
                let ci = x[idx];
                let n_g = EPS + (x[idx - w1] - x[idx + w1]).abs() + (ci - x[idx - w2]).abs() + (x[idx - w1] - x[idx - w3]).abs() + (x[idx - w2] - x[idx - w4]).abs();
                let s_g = EPS + (x[idx - w1] - x[idx + w1]).abs() + (ci - x[idx + w2]).abs() + (x[idx + w1] - x[idx + w3]).abs() + (x[idx + w2] - x[idx + w4]).abs();
                let w_g = EPS + (x[idx - 1] - x[idx + 1]).abs() + (ci - x[idx - 2]).abs() + (x[idx - 1] - x[idx - 3]).abs() + (x[idx - 2] - x[idx - 4]).abs();
                let e_g = EPS + (x[idx - 1] - x[idx + 1]).abs() + (ci - x[idx + 2]).abs() + (x[idx + 1] - x[idx + 3]).abs() + (x[idx + 2] - x[idx + 4]).abs();
                let l = lpf[idx];
                let n_e = x[idx - w1] * (l + l) / (EPS + l + lpf[idx - w2]);
                let s_e = x[idx + w1] * (l + l) / (EPS + l + lpf[idx + w2]);
                let w_e = x[idx - 1] * (l + l) / (EPS + l + lpf[idx - 2]);
                let e_e = x[idx + 1] * (l + l) / (EPS + l + lpf[idx + 2]);
                let v_est = (s_g * n_e + n_g * s_e) / (n_g + s_g);
                let h_est = (w_g * e_e + e_g * w_e) / (e_g + w_g);
                let d = disc(vh, idx, w1);
                g_[idx] = (d * (h_est - v_est) + v_est).max(0.0);
            }
        }

        // Step 4.0/4.1: diagonal discrimination at R/B sites (hv/hh reused as P/Q).
        let (ph, qh) = (hv, hh);
        for i in 3..th - 3 {
            for j in (3 + (1 - ng(i))..tw - 3).step_by(2) {
                let idx = i * tw + j;
                let x = &cfa[..];
                let p = (x[idx - w3 - 3] - x[idx - w1 - 1] - x[idx + w1 + 1] + x[idx + w3 + 3]) - 3.0 * (x[idx - w2 - 2] + x[idx + w2 + 2]) + 6.0 * x[idx];
                let q = (x[idx - w3 + 3] - x[idx - w1 + 1] - x[idx + w1 - 1] + x[idx + w3 - 3]) - 3.0 * (x[idx - w2 + 2] + x[idx + w2 - 2]) + 6.0 * x[idx];
                ph[idx] = p * p;
                qh[idx] = q * q;
            }
        }
        for i in 4..th - 4 {
            for j in (4 + ng(i)..tw - 4).step_by(2) {
                let idx = i * tw + j;
                let p = (ph[idx - w1 - 1] + ph[idx] + ph[idx + w1 + 1]).max(EPSSQ);
                let q = (qh[idx - w1 + 1] + qh[idx] + qh[idx + w1 - 1]).max(EPSSQ);
                pq[idx] = p / (p + q);
            }
        }

        // Step 4.2: R at B sites, B at R sites.
        for i in 6..th - 6 {
            for j in (6 + ng(i)..tw - 6).step_by(2) {
                let idx = i * tw + j;
                let (cc, g) = if color(i, j) == 0 { (&mut *b_, &*g_) } else { (&mut *r_, &*g_) };
                let d = disc(pq, idx, w1);
                let nw_g = EPS + (cc[idx - w1 - 1] - cc[idx + w1 + 1]).abs() + (cc[idx - w1 - 1] - cc[idx - w3 - 3]).abs() + (g[idx] - g[idx - w2 - 2]).abs();
                let ne_g = EPS + (cc[idx - w1 + 1] - cc[idx + w1 - 1]).abs() + (cc[idx - w1 + 1] - cc[idx - w3 + 3]).abs() + (g[idx] - g[idx - w2 + 2]).abs();
                let sw_g = EPS + (cc[idx - w1 + 1] - cc[idx + w1 - 1]).abs() + (cc[idx + w1 - 1] - cc[idx + w3 - 3]).abs() + (g[idx] - g[idx + w2 - 2]).abs();
                let se_g = EPS + (cc[idx - w1 - 1] - cc[idx + w1 + 1]).abs() + (cc[idx + w1 + 1] - cc[idx + w3 + 3]).abs() + (g[idx] - g[idx + w2 + 2]).abs();
                let nw_e = cc[idx - w1 - 1] - g[idx - w1 - 1];
                let ne_e = cc[idx - w1 + 1] - g[idx - w1 + 1];
                let sw_e = cc[idx + w1 - 1] - g[idx + w1 - 1];
                let se_e = cc[idx + w1 + 1] - g[idx + w1 + 1];
                let p_est = (nw_g * se_e + se_g * nw_e) / (nw_g + se_g);
                let q_est = (ne_g * sw_e + sw_g * ne_e) / (ne_g + sw_g);
                cc[idx] = (g[idx] + d * (q_est - p_est) + p_est).max(0.0);
            }
        }

        // Step 4.3: R and B at G sites (output region only), then colour + store.
        for i in B..B + bh {
            for j in B..B + bw {
                let idx = i * tw + j;
                if color(i, j) == 1 {
                    let d = disc(vh, idx, w1);
                    let g = &*g_;
                    let g0 = g[idx];
                    let n1 = EPS + (g0 - g[idx - w2]).abs();
                    let s1 = EPS + (g0 - g[idx + w2]).abs();
                    let w1g = EPS + (g0 - g[idx - 2]).abs();
                    let e1 = EPS + (g0 - g[idx + 2]).abs();
                    for cc in [&mut *r_, &mut *b_] {
                        let sn = (cc[idx - w1] - cc[idx + w1]).abs();
                        let ew = (cc[idx - 1] - cc[idx + 1]).abs();
                        let n_g = n1 + sn + (cc[idx - w1] - cc[idx - w3]).abs();
                        let s_g = s1 + sn + (cc[idx + w1] - cc[idx + w3]).abs();
                        let w_g = w1g + ew + (cc[idx - 1] - cc[idx - 3]).abs();
                        let e_g = e1 + ew + (cc[idx + 1] - cc[idx + 3]).abs();
                        let n_e = cc[idx - w1] - g[idx - w1];
                        let s_e = cc[idx + w1] - g[idx + w1];
                        let w_e = cc[idx - 1] - g[idx - 1];
                        let e_e = cc[idx + 1] - g[idx + 1];
                        let v_est = (n_g * s_e + s_g * n_e) / (n_g + s_g);
                        let h_est = (e_g * w_e + w_g * e_e) / (e_g + w_g);
                        cc[idx] = (g0 + d * (h_est - v_est) + v_est).max(0.0);
                    }
                }
            }
            let ob = (i - B) * c.w * 3;
            for j in B..B + bw {
                let idx = i * tw + j;
                let o = ob + (x0 + j - B) * 3;
                col.out(r_[idx], g_[idx], b_[idx], &mut out[o..o + 3]);
            }
        }
    }
}

/// Refined discrimination: use the 4-diagonal neighbourhood if it is more decisive.
#[inline(always)]
fn disc(d: &[f32], idx: usize, w1: usize) -> f32 {
    let c = d[idx];
    let n = 0.25 * (d[idx - w1 - 1] + d[idx - w1 + 1] + d[idx + w1 - 1] + d[idx + w1 + 1]);
    if (0.5 - c).abs() < (0.5 - n).abs() {
        n
    } else {
        c
    }
}
