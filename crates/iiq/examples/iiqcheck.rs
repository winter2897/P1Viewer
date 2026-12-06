//! Decode every IIQ in the sample folders (or the files given as args), report failures
//! and min/avg/max timings. For frames with a Capture One `.jpg` next to them, write
//! side-by-side PNG crops (ours | C1) to `target/iiqcheck/`.
//!
//!   cargo run -p iiq --release --example iiqcheck [files...]

use iiq::{Image, Pixels};
use std::{path::PathBuf, time::Instant};

const DIRS: [&str; 2] = ["/Users/haiquan/UDT/PhaseOne/P1/100PHASE", "/Users/haiquan/UDT/PhaseOne/P1/101PHASE"];

fn main() {
    let mut files: Vec<PathBuf> = std::env::args().skip(1).map(PathBuf::from).collect();
    if files.is_empty() {
        for d in DIRS {
            let Ok(rd) = std::fs::read_dir(d) else { continue };
            files.extend(rd.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("iiq"))));
        }
        files.sort();
    }
    let out_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/iiqcheck");
    std::fs::create_dir_all(&out_dir).unwrap();

    let (mut tf, mut th, mut fails) = (vec![], vec![], vec![]);
    for p in &files {
        let t = Instant::now();
        let half = iiq::decode_raw_half(p).map(drop); // free before the full decode (RAM measurement)
        let dh = t.elapsed().as_secs_f64();
        let t = Instant::now();
        let full = iiq::decode_raw(p);
        let df = t.elapsed().as_secs_f64();
        match (half, full) {
            (Ok(_), Ok(f)) => {
                th.push(dh);
                tf.push(df);
                println!("{} full {df:.3}s half {dh:.3}s {}x{} mean {:.0}", p.display(), f.width, f.height, mean(&f));
                let jpg = p.with_extension("jpg");
                if jpg.exists() {
                    compare(&f, &jpg, &out_dir, p.file_stem().unwrap().to_str().unwrap());
                }
            }
            (h, f) => {
                let e = h.err().or(f.err()).unwrap();
                println!("{} FAILED: {e}", p.display());
                fails.push(p.clone());
            }
        }
    }
    let stat = |v: &[f64]| {
        let (mn, mx) = v.iter().fold((f64::MAX, 0f64), |(a, b), &x| (a.min(x), b.max(x)));
        format!("min {mn:.3}s avg {:.3}s max {mx:.3}s", v.iter().sum::<f64>() / v.len().max(1) as f64)
    };
    println!("\n{} files, {} failed", files.len(), fails.len());
    println!("decode_raw      {}", stat(&tf));
    println!("decode_raw_half {}", stat(&th));
    for f in &fails {
        println!("FAILED {}", f.display());
    }
    std::process::exit(!fails.is_empty() as i32);
}

fn px(img: &Image) -> &[u16] {
    match &img.pixels {
        Pixels::U16(v) => v,
        Pixels::U8(_) => panic!("expected U16"),
    }
}

fn mean(img: &Image) -> f64 {
    let v = px(img);
    v.iter().step_by(97).map(|&x| x as f64).sum::<f64>() / (v.len() / 97) as f64
}

/// Crops (x, y, w, h) of ours and the C1 JPEG side by side, 8-bit PNG.
fn compare(ours: &Image, jpg: &std::path::Path, dir: &std::path::Path, stem: &str) {
    let c1 = image::open(jpg).unwrap().to_rgb8();
    let (w, h) = (ours.width, ours.height);
    if c1.dimensions() != (w, h) {
        println!("  {}: size {:?} != ours, skipping crops", jpg.display(), c1.dimensions());
        return;
    }
    // (name, x, y, size, zoom)
    for (name, x, y, s, k) in [
        ("center", w / 2 - 500, h / 2 - 500, 1000, 1),
        ("corner", 0, 0, 1000, 1),
        ("seam", 5956 - 100 - 500, 4489 - 104 - 500, 1000, 1), // sensor split col/row, active coords
        ("zoom", w / 2 - 125, h / 2 - 125, 250, 4),
    ] {
        let mut img = image::RgbImage::new(2 * s * k + 8, s * k);
        let o = px(ours);
        for yy in 0..s * k {
            for xx in 0..s * k {
                let (sx, sy) = (x + xx / k, y + yy / k);
                let i = ((sy * w + sx) * 3) as usize;
                img.put_pixel(xx, yy, image::Rgb([0, 1, 2].map(|c| (o[i + c] >> 8) as u8)));
                img.put_pixel(s * k + 8 + xx, yy, *c1.get_pixel(sx, sy));
            }
        }
        let path = dir.join(format!("{stem}_{name}.png"));
        img.save(&path).unwrap();
        println!("  wrote {}", path.display());
    }
}
