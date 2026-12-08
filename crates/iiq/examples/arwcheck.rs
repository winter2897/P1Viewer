//! Time every decode path on the given ARW files and write `<name>_preview.png`
//! (left: our decode_half, right: the camera's embedded JPEG, both at preview size) to `$ARW_OUT`.
//!
//!   ARW_OUT=/some/dir cargo run -p iiq --release --example arwcheck -- files...

use iiq::{Image, Pixels};
use std::time::Instant;

fn main() {
    let out = std::path::PathBuf::from(std::env::var("ARW_OUT").unwrap_or_else(|_| "target/arwcheck".into()));
    std::fs::create_dir_all(&out).unwrap();
    for p in std::env::args().skip(1) {
        let t = |f: &dyn Fn() -> Image| {
            let t = Instant::now();
            let i = f();
            (i, t.elapsed().as_secs_f64())
        };
        let t0 = Instant::now();
        iiq::arw::raw_frame(&p).unwrap();
        let unpack = t0.elapsed().as_secs_f64();
        let (pv, tp) = t(&|| iiq::arw::read_preview(&p).unwrap());
        let (half, th) = t(&|| iiq::arw::decode_half(&p).unwrap());
        let (full, tf) = t(&|| iiq::arw::decode(&p).unwrap());
        let (mad, emd) = iiq::preview_match(&half, &pv).unwrap();
        println!(
            "{p}: unpack {unpack:.3}s preview {tp:.3}s ({}x{}) half {th:.3}s full {tf:.3}s ({}x{}) MAD {mad:.2} EMD {emd:.2}",
            pv.width, pv.height, full.width, full.height
        );
        drop(full);
        side_by_side(&half, &pv, &out.join(format!("{}_preview.png", std::path::Path::new(&p).file_stem().unwrap().to_str().unwrap())));
    }
}

/// Box-downscale `raw` (U16) to the preview size and put it left of the preview.
fn side_by_side(raw: &Image, pv: &Image, path: &std::path::Path) {
    let (Pixels::U16(r), Pixels::U8(p)) = (&raw.pixels, &pv.pixels) else { panic!() };
    let (rw, rh, pw, ph) = (raw.width as usize, raw.height as usize, pv.width as usize, pv.height as usize);
    let mut img = image::RgbImage::new(2 * pw as u32, ph as u32);
    for y in 0..ph {
        for x in 0..pw {
            let (y0, y1, x0, x1) = (y * rh / ph, (y + 1) * rh / ph, x * rw / pw, (x + 1) * rw / pw);
            let mut s = [0u64; 3];
            for yy in y0..y1 {
                for xx in x0..x1 {
                    (0..3).for_each(|c| s[c] += r[(yy * rw + xx) * 3 + c] as u64);
                }
            }
            let n = ((y1 - y0) * (x1 - x0)) as u64 * 257;
            img.put_pixel(x as u32, y as u32, image::Rgb(s.map(|v| (v / n) as u8)));
            let q = (y * pw + x) * 3;
            img.put_pixel((pw + x) as u32, y as u32, image::Rgb([p[q], p[q + 1], p[q + 2]]));
        }
    }
    img.save(path).unwrap();
}
