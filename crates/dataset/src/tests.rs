use super::*;
use serde_json::Value;

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("p1v-dataset-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

fn set() -> LabelSet {
    let c = |id: &str, name: &str| notes::Class { id: id.into(), name: name.into(), color: [255, 0, 0, 255], key: None };
    LabelSet { name: "Poles".into(), classes: vec![c("crack", "Crack"), c("rust", "Rust")], ..Default::default() }
}

/// Tests that write notes share one temp HOME (env vars are process-wide).
fn home() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let home = std::env::temp_dir().join(format!("p1v-dataset-home-{}", std::process::id()));
    std::env::set_var("HOME", &home);
    std::env::set_var("APPDATA", &home);
    g
}

fn opts() -> Opts {
    Opts { tile: 256, classes: vec!["crack".into(), "rust".into()], ..Default::default() }
}

#[test]
fn keep_rule_and_clip() {
    let b = [90.0, 0.0, 110.0, 10.0]; // 20 x 10
    assert_eq!(clip(&b, 0, 0, 100, 100), Some([90.0, 0.0, 10.0, 10.0])); // exactly 50 % kept
    assert_eq!(clip(&b, 0, 0, 99, 100), None); // 45 %
    assert_eq!(clip(&b, 100, 0, 100, 100), Some([0.0, 0.0, 10.0, 10.0]));
    assert_eq!(clip(&b, 200, 0, 100, 100), None);
    assert_eq!(grid(1000, 256, 205), vec![0, 205, 410, 615, 744]);
    assert_eq!(grid(256, 256, 205), vec![0]);
}

#[test]
fn label_selection() {
    let n = |kind, class: Option<&str>, status| Note { class: class.map(Into::into), status, ..Note::new(0, kind, [0.3, 0.3, 0.1, 0.1], [0; 4]) };
    let notes = [
        n(Kind::Rect, Some("rust"), Status::Manual),
        n(Kind::Rect, Some("other"), Status::Manual),
        n(Kind::Rect, None, Status::Manual),
        n(Kind::Pin, Some("crack"), Status::Manual),
        n(Kind::Rect, Some("crack"), Status::Suggested { model: "m".into(), score: 0.9 }),
        n(Kind::Rect, Some("crack"), Status::Rejected),
    ];
    let l = labels_of(&notes, &opts().classes);
    assert_eq!(l.boxes, vec![(1, [0.1, 0.1, 0.3, 0.3])]); // normalised order
    assert_eq!(l.rejected.len(), 1);
    assert_eq!(l.avoid.len(), 4);
}

#[test]
fn plan_tiles() {
    let o = Opts { neg_per_image: 3, ..opts() };
    let l = Labels { boxes: vec![(0, [500.0, 500.0, 540.0, 530.0]), (1, [10.0, 10.0, 30.0, 30.0])], rejected: vec![[1500.0, 900.0, 1510.0, 910.0]], avoid: vec![[1800.0, 100.0, 1800.0, 100.0]] };
    let t = plan(2000, 1000, &l, &[1, 3], &o, &mut Rng(1));
    let inside = |t: &Tile, b: &[f32; 4]| b[0] >= t.x as f32 && b[2] <= (t.x + t.w) as f32 && b[1] >= t.y as f32 && b[3] <= (t.y + t.h) as f32;
    assert!(t.iter().all(|t| t.w == 256 && t.h == 256 && t.x + 256 <= 2000 && t.y + 256 <= 1000));
    for (c, b) in &l.boxes {
        assert!(t.iter().any(|t| inside(t, b) && t.anns.iter().any(|a| a.0 == *c)), "box {b:?} never fully in a tile");
    }
    // Every kept box is inside its tile and at least KEEP of the original.
    for tt in &t {
        for (c, a) in &tt.anns {
            let b = l.boxes.iter().find(|x| x.0 == *c).unwrap().1;
            assert!(a[0] >= 0.0 && a[1] >= 0.0 && a[0] + a[2] <= 256.0 && a[1] + a[3] <= 256.0);
            assert!(a[2] * a[3] >= KEEP * (b[2] - b[0]) * (b[3] - b[1]) - 1e-3);
        }
    }
    let unique: HashSet<_> = t.iter().map(|t| (t.x, t.y)).collect();
    assert_eq!(unique.len(), t.len());
    let negs: Vec<_> = t.iter().filter(|t| t.anns.is_empty()).collect();
    assert_eq!(negs.len(), 1 + 3); // rejected + random
    assert!(negs.iter().any(|t| inside(t, &l.rejected[0])));
    for n in &negs {
        assert!(!l.boxes.iter().any(|(_, b)| overlaps(b, n.x, n.y, n.w, n.h)));
    }
    // Rust (class 1, mult 3) gets up to 3x the jitter crops.
    assert!(t.len() > 4 + 2);
    // Same rng seed, same plan.
    let t2 = plan(2000, 1000, &l, &[1, 3], &o, &mut Rng(1));
    assert_eq!(t.iter().map(|t| (t.x, t.y)).collect::<Vec<_>>(), t2.iter().map(|t| (t.x, t.y)).collect::<Vec<_>>());
}

#[test]
fn split_by_flight_deterministic() {
    let flights: Vec<PathBuf> = (0..10).flat_map(|f| (0..10).map(move |i| PathBuf::from(format!("/d/F{f}/P{i:04}.IIQ")))).collect();
    let a = split(&flights.iter().map(|p| p.as_path()).collect::<Vec<_>>(), 0.15);
    let mut rev: Vec<&Path> = flights.iter().map(|p| p.as_path()).collect();
    rev.reverse();
    let b = split(&rev, 0.15);
    for (i, p) in flights.iter().enumerate() {
        assert_eq!(a[i], b[flights.len() - 1 - i], "{p:?} depends on input order");
    }
    for f in 0..10 {
        assert!(a[f * 10..f * 10 + 10].iter().all(|&s| s == a[f * 10]), "flight {f} split across");
    }
    let n = |s| a.iter().filter(|&&x| x == s).count();
    assert_eq!((n(0), n(1), n(2)), (70, 20, 10));

    // One folder: contiguous blocks.
    let one: Vec<PathBuf> = (0..200).map(|i| PathBuf::from(format!("/d/F/P{i:04}.IIQ"))).collect();
    let s = split(&one.iter().map(|p| p.as_path()).collect::<Vec<_>>(), 0.15);
    let changes = s.windows(2).filter(|w| w[0] != w[1]).count();
    assert!(changes <= 2 * 4, "{changes} split changes: not contiguous");
    assert!(s.contains(&1) && s.contains(&2) && s.iter().filter(|&&x| x == 0).count() >= 150);
}

/// Grey gradient image with a bright square per box.
fn synth(w: u32, h: u32) -> iiq::Image {
    let mut p = vec![0u16; (w * h * 3) as usize];
    for (i, v) in p.iter_mut().enumerate() {
        *v = ((i / 3) as u32 % w * 65535 / w) as u16;
    }
    iiq::Image { width: w, height: h, pixels: iiq::Pixels::U16(p) }
}

#[test]
fn export_coco() {
    let out = tmp("coco");
    let mut items = Vec::new();
    for f in 0..4 {
        for i in 0..3 {
            let l = Labels { boxes: vec![(0, [0.2, 0.2, 0.22, 0.23]), ((i % 2) as usize, [0.7, 0.6, 0.73, 0.62])], rejected: vec![[0.9, 0.9, 0.91, 0.91]], avoid: vec![] };
            items.push((PathBuf::from(format!("/x/F{f}/P{i}.IIQ")), l));
        }
    }
    let p = std::cell::Cell::new(0.0);
    let stats = run(&items, &set(), &opts(), &out, "fp", &|_| Ok(synth(1500, 1000)), &|v| p.set(v), &AtomicBool::new(false)).unwrap();
    assert_eq!(p.get(), 1.0);
    assert_eq!(stats.images, 12);
    assert_eq!(stats.labels.values().collect::<Vec<_>>(), [&20, &4], "{:?}", stats.labels); // source boxes, not tiles
    assert!(stats.tiles[0] > 0 && stats.tiles[1] > 0 && stats.tiles[2] == 0, "{stats:?}"); // 12 images: no room for test under the 30 % cap
    assert!(stats.negatives >= 12);

    let mut total = 0;
    for (si, s) in SPLITS.iter().enumerate() {
        let c: Value = serde_json::from_slice(&std::fs::read(out.join(s).join("_annotations.coco.json")).unwrap()).unwrap();
        let cats: Vec<u64> = c["categories"].as_array().unwrap().iter().map(|c| c["id"].as_u64().unwrap()).collect();
        assert_eq!(cats, vec![0, 1, 2]);
        assert_eq!(c["categories"][1]["name"], "Crack");
        assert_eq!(c["categories"][2]["supercategory"], "Poles");
        let imgs = c["images"].as_array().unwrap();
        assert_eq!(imgs.len(), stats.tiles[si]);
        for (k, im) in imgs.iter().enumerate() {
            assert_eq!(im["id"], k);
            let d = image::image_dimensions(out.join(s).join(im["file_name"].as_str().unwrap())).unwrap();
            assert_eq!(d, (256, 256));
        }
        for (k, a) in c["annotations"].as_array().unwrap().iter().enumerate() {
            assert_eq!(a["id"], k);
            let b: Vec<f64> = a["bbox"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
            assert!(a["image_id"].as_u64().unwrap() < imgs.len() as u64);
            assert!((1..=2).contains(&a["category_id"].as_u64().unwrap()));
            assert!(b[0] >= 0.0 && b[1] >= 0.0 && b[0] + b[2] <= 256.0 && b[1] + b[3] <= 256.0 && b[2] > 0.0);
            total += 1;
        }
        // Tiles of one source image all land in one split.
        let n_files = std::fs::read_dir(out.join(s)).unwrap().count();
        assert_eq!(n_files, imgs.len() + 1);
    }
    assert_eq!(total, stats.per_class.values().sum::<usize>());
    let meta: Value = serde_json::from_slice(&std::fs::read(out.join("dataset.json")).unwrap()).unwrap();
    assert_eq!(meta["stats"]["tiles"], serde_json::to_value(stats.tiles).unwrap());
    assert_eq!(meta["label_set"]["name"], "Poles");

    // Re-export over a previous export is allowed; a foreign folder is not.
    run(&items, &set(), &opts(), &out, "fp", &|_| Ok(synth(1500, 1000)), &|_| {}, &AtomicBool::new(false)).unwrap();
    let foreign = tmp("foreign");
    std::fs::create_dir_all(&foreign).unwrap();
    std::fs::write(foreign.join("x.txt"), "keep").unwrap();
    assert!(run(&items, &set(), &opts(), &foreign, "fp", &|_| Ok(synth(1500, 1000)), &|_| {}, &AtomicBool::new(false)).is_err());
    assert!(run(&items, &set(), &opts(), &out, "fp", &|_| Ok(synth(1500, 1000)), &|_| {}, &AtomicBool::new(true)).is_err());
    let _ = std::fs::remove_dir_all(&out);
    let _ = std::fs::remove_dir_all(&foreign);
}

/// Real samples with fake labels through the public `export` (notes read from a temp HOME).
/// Skipped when the samples aren't there. Output kept in `P1V_DATASET_OUT` if set.
#[test]
fn real_samples() {
    let dir = Path::new("/Users/haiquan/UDT/PhaseOne/P1/100PHASE");
    let files: Vec<PathBuf> = ["P0041706", "P0041707", "P0041708"].iter().map(|s| dir.join(format!("{s}.IIQ"))).filter(|p| p.exists()).collect();
    if files.is_empty() {
        eprintln!("samples missing, skipped");
        return;
    }
    let _home = home();
    for (i, f) in files.iter().enumerate() {
        let notes = json!({"path": f, "notes": [
            {"id": 1, "kind": "rect", "pos": [0.40, 0.40, 0.41, 0.415], "color": [255,0,0,255], "text": "", "created": 0, "modified": 0, "class": "crack", "status": "manual"},
            {"id": 2, "kind": "rect", "pos": [0.60, 0.30, 0.62, 0.32], "color": [255,0,0,255], "text": "", "created": 0, "modified": 0, "class": if i == 0 { "rust" } else { "crack" }, "status": "manual"},
            {"id": 3, "kind": "rect", "pos": [0.10, 0.80, 0.11, 0.81], "color": [255,0,0,255], "text": "", "created": 0, "modified": 0, "class": "crack", "status": "rejected"},
            {"id": 4, "kind": "pin", "pos": [0.5, 0.5, 0.5, 0.5], "color": [255,0,0,255], "text": "", "created": 0, "modified": 0}
        ]});
        std::fs::create_dir_all(notes::dir()).unwrap();
        std::fs::write(notes::file_for(f), serde_json::to_vec(&notes).unwrap()).unwrap();
        notes::set_done(f, "Poles", true).unwrap();
        assert_eq!(notes::load(f).len(), 4);
    }
    let out = std::env::var_os("P1V_DATASET_OUT").map(PathBuf::from).unwrap_or_else(|| tmp("real"));
    let t = std::time::Instant::now();
    let stats = export(&files, &set(), &Opts { classes: vec!["crack".into(), "rust".into()], ..Default::default() }, &out, &|p| eprintln!("progress {p:.2}"), &AtomicBool::new(false)).unwrap();
    let dt = t.elapsed().as_secs_f32();
    eprintln!("{} images in {dt:.1}s ({:.1}s/image, {DECODERS} decoders): {stats:?}", files.len(), dt / files.len() as f32);
    assert_eq!(stats.images, files.len());
    assert!(stats.per_class["crack"] >= files.len());
    if std::env::var_os("P1V_DATASET_OUT").is_none() {
        let _ = std::fs::remove_dir_all(&out);
    }
}

/// Only done images are exported; a done image without labels gives negative tiles only;
/// the fingerprint follows done marks and labels, and `versions` reads it back.
#[test]
fn done_only_export_and_fingerprint() {
    let _home = home();
    let root = tmp("done");
    let img = |f: u32, i: u32| root.join(format!("F{f}/P{i}.IIQ"));
    let files: Vec<PathBuf> = (0..3).flat_map(|f| (0..3).map(move |i| (f, i))).map(|(f, i)| img(f, i)).collect();
    let rect = |class: &str, status| Note { class: Some(class.into()), status, ..Note::new(1, Kind::Rect, [0.2, 0.2, 0.22, 0.23], [0; 4]) };
    for f in &files {
        let _ = notes::set_done(f, "Poles", false);
        notes::save(f, &[]).unwrap();
    }
    // Labelled + done, labelled but not done, done without labels ("no defects"), untouched.
    for (f, done) in [(img(0, 0), true), (img(1, 0), true), (img(2, 0), true), (img(0, 1), false)] {
        notes::save(&f, &[rect("crack", Status::Manual)]).unwrap();
        notes::set_done(&f, "Poles", done).unwrap();
    }
    notes::set_done(&img(1, 1), "Poles", true).unwrap();
    notes::set_done(&img(2, 2), "Other project", true).unwrap();

    let o = Opts { neg_per_image: 2, ..opts() };
    let fp0 = fingerprint(&files, &set(), &o);
    let out = tmp("done-out");
    let decoded = std::sync::Mutex::new(Vec::new());
    let decode = |p: &Path| {
        decoded.lock().unwrap().push(p.to_path_buf());
        Ok(synth(1500, 1000))
    };
    let stats = export_with(&files, &set(), &o, &out, &decode, &|_| {}, &AtomicBool::new(false)).unwrap();
    let mut got = decoded.lock().unwrap().clone();
    got.sort();
    assert_eq!(got, vec![img(0, 0), img(1, 0), img(1, 1), img(2, 0)]);
    assert_eq!(stats.images, 4);
    assert!(stats.per_class["crack"] >= 3);
    // The "no defects" image gives exactly its random negatives, nothing else.
    let p11 = file_stem(&img(1, 1));
    let tiles_11: usize = SPLITS.iter().map(|s| std::fs::read_dir(out.join(s)).unwrap().filter(|e| e.as_ref().unwrap().file_name().to_string_lossy().starts_with(&p11)).count()).sum();
    assert_eq!(tiles_11, 2);

    let v = versions(&root);
    assert!(v.is_empty()); // not a datasets dir
    let v = versions(out.parent().unwrap()).into_iter().find(|v| v.path == out).unwrap();
    assert_eq!((v.fingerprint.as_str(), v.stats.images, v.opts.neg_per_image), (fp0.as_str(), 4, 2));
    assert!(v.bytes > 0);

    // Unchanged state: same fingerprint. Each kind of change: a new one.
    assert_eq!(fingerprint(&files, &set(), &o), fp0);
    notes::set_done(&img(0, 1), "Poles", true).unwrap();
    let fp1 = fingerprint(&files, &set(), &o);
    assert_ne!(fp1, fp0);
    notes::save(&img(0, 1), &[rect("crack", Status::Rejected)]).unwrap();
    let fp2 = fingerprint(&files, &set(), &o);
    assert_ne!(fp2, fp1);
    notes::save(&img(0, 0), &[Note { text: "only a comment".into(), ..rect("crack", Status::Manual) }]).unwrap();
    assert_eq!(fingerprint(&files, &set(), &o), fp2); // note text is not a label
    notes::save(&img(0, 2), &[rect("crack", Status::Manual)]).unwrap();
    assert_eq!(fingerprint(&files, &set(), &o), fp2); // not done: not in the dataset
    assert_ne!(fingerprint(&files, &set(), &Opts { tile: 512, ..o.clone() }), fp2);

    // Nothing done: refuse instead of writing an empty dataset.
    let none: Vec<PathBuf> = vec![img(2, 1)];
    assert!(export_with(&none, &set(), &o, &tmp("done-empty"), &decode, &|_| {}, &AtomicBool::new(false)).is_err());
    for f in &files {
        let _ = notes::set_done(f, "Poles", false);
        let _ = notes::set_done(f, "Other project", false);
        let _ = notes::save(f, &[]);
    }
    let _ = std::fs::remove_dir_all(&out);
}

#[test]
fn done_needed_matches_split() {
    let own: Vec<PathBuf> = (0..3).map(|i| PathBuf::from(format!("/f/a/{i:04}.IIQ"))).collect();
    let refs: Vec<&Path> = own.iter().map(PathBuf::as_path).collect();
    let k = done_needed(&refs, 0.15);
    assert!(k > 0 && !split_of(&refs, 0.15).contains(&1));
    let more: Vec<PathBuf> = (3..3 + k).map(|i| PathBuf::from(format!("/f/a/{i:04}.IIQ"))).collect();
    let all: Vec<&Path> = own.iter().chain(&more).map(PathBuf::as_path).collect();
    assert_eq!(done_needed(&all, 0.15), 0);
    assert!(split_of(&all, 0.15).contains(&1));
    // three flights split at once
    let fl: Vec<PathBuf> = ["a", "b", "c"].iter().map(|d| PathBuf::from(format!("/f/{d}/0001.IIQ"))).collect();
    assert_eq!(done_needed(&fl.iter().map(PathBuf::as_path).collect::<Vec<_>>(), 0.15), 0);
    // 0 exactly when the split has a valid set; otherwise that many more frames give one
    for n in 1..=40 {
        let p: Vec<PathBuf> = (0..n).map(|i| PathBuf::from(format!("/f/a/{i:04}.IIQ"))).collect();
        let refs: Vec<&Path> = p.iter().map(PathBuf::as_path).collect();
        let k = done_needed(&refs, 0.15);
        assert_eq!(k == 0, split_of(&refs, 0.15).contains(&1), "{n}");
        let more: Vec<PathBuf> = (n..n + k).map(|i| PathBuf::from(format!("/f/a/{i:04}.IIQ"))).collect();
        assert!(split_of(&p.iter().chain(&more).map(PathBuf::as_path).collect::<Vec<_>>(), 0.15).contains(&1), "{n} + {k}");
    }
}

#[test]
fn pack_unpack() {
    let d = tmp("pack");
    let v = d.join("a").join("20261207-0941");
    for (f, b) in [("dataset.json", r#"{"label_set": {"name": "Poles", "classes": []}}"#), ("train/0001.jpg", "jpg"), ("run/train.log", "log")] {
        std::fs::create_dir_all(v.join(f).parent().unwrap()).unwrap();
        std::fs::write(v.join(f), b).unwrap();
    }
    let file = d.join("x.p1dataset");
    pack(&v, &file).unwrap();
    let root = d.join("b");
    let (set, out) = unpack(&file, &|p| root.join(p)).unwrap();
    assert_eq!((set.name.as_str(), out.clone()), ("Poles", root.join("Poles/20261207-0941")));
    assert_eq!(std::fs::read_to_string(out.join("train/0001.jpg")).unwrap(), "jpg");
    assert!(!out.join("run").exists(), "training runs stay home");
    assert_eq!(unpack(&file, &|p| root.join(p)).unwrap_err().kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(unpack(&v.join("dataset.json"), &|p| root.join(p)).unwrap_err().kind(), io::ErrorKind::InvalidData);
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn hard_negatives_capped() {
    let o = Opts { neg_per_image: 0, jitter: 0, ..opts() };
    let rejected: Vec<[f32; 4]> = (0..20).map(|i| [i as f32 * 300.0 + 10.0, 10.0, i as f32 * 300.0 + 20.0, 20.0]).collect();
    let l = Labels { rejected, ..Default::default() };
    let t = plan(6000, 1000, &l, &[1, 1], &o, &mut Rng(1));
    assert_eq!(t.len(), MAX_REJECTED_TILES);
    assert!(t.iter().all(|t| t.anns.is_empty()) && t[0].x == 0, "first notes first");
}

fn counts(paths: &[PathBuf]) -> (usize, usize, usize) {
    let s = split_of(&paths.iter().map(PathBuf::as_path).collect::<Vec<_>>(), 0.15);
    let n = |k| s.iter().filter(|&&x| x == k).count();
    (n(0), n(1), n(2))
}

/// Small and uneven projects keep most images in train (review I3).
#[test]
fn split_small_and_uneven() {
    let one = |n: usize| (0..n).map(|i| PathBuf::from(format!("/d/F/P{i:04}.IIQ"))).collect::<Vec<_>>();
    let flights = |sizes: &[usize]| sizes.iter().enumerate().flat_map(|(f, &n)| (0..n).map(move |i| PathBuf::from(format!("/d/F{f}/P{i:04}.IIQ")))).collect::<Vec<_>>();
    assert_eq!(counts(&one(14)), (10, 4, 0));
    assert_eq!(counts(&one(15)), (10, 5, 0));
    assert_eq!(counts(&flights(&[5, 5, 100])), (100, 10, 0));
    assert_eq!(counts(&flights(&[100, 5, 5])), (100, 10, 0));
    assert_eq!(counts(&flights(&[30, 30, 30, 5, 5])), (90, 10, 0)); // smallest first; a 30 would pass the 30 % cap
    assert_eq!(counts(&flights(&[10; 10])), (70, 20, 10));
    for n in 1..=300 {
        let (train, ..) = counts(&one(n));
        assert!(train as f32 >= n as f32 * (1.0 - MAX_HELD_OUT) - 0.5, "{n} images: only {train} in train");
    }
    for n in [3, 5, 8, 11, 14, 15] {
        let p = one(n);
        eprintln!("{n} images in one folder: {:?}, done_needed {}", counts(&p), done_needed(&p.iter().map(PathBuf::as_path).collect::<Vec<_>>(), 0.15));
    }
}

fn zip_of(entries: &[(&str, &str)], file: &Path) {
    let mut z = zip::ZipWriter::new(std::fs::File::create(file).unwrap());
    for (name, body) in entries {
        z.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
        io::Write::write_all(&mut z, body.as_bytes()).unwrap();
    }
    z.finish().unwrap();
}

/// Crafted `.p1dataset` files can't write outside their version folder (review C1, I1).
#[test]
fn unpack_rejects_escapes() {
    let d = tmp("escape");
    std::fs::create_dir_all(&d).unwrap();
    let root = d.join("datasets");
    let meta = |name: &str| format!(r#"{{"label_set": {{"name": {name:?}, "classes": []}}}}"#);
    for bad in ["../x", "..", ".", "", "a/b", "a\\b", "x..y"] {
        let f = d.join("bad.p1dataset");
        zip_of(&[("v/dataset.json", &meta(bad))], &f);
        assert_eq!(unpack(&f, &|p| root.join(p)).unwrap_err().kind(), io::ErrorKind::InvalidData, "{bad:?}");
    }
    let f = d.join("sib.p1dataset");
    zip_of(&[("v/dataset.json", &meta("Poles")), ("v/../sib/x", "owned"), ("v/train/a.jpg", "jpg")], &f);
    let (_, out) = unpack(&f, &|p| root.join(p)).unwrap();
    assert_eq!(std::fs::read_to_string(out.join("train/a.jpg")).unwrap(), "jpg");
    assert!(!root.join("Poles/sib").exists() && !out.join("sib").exists() && !d.join("sib").exists());
    assert!(!root.parent().unwrap().join("x").exists());

    // A failed pack leaves no `.part` behind.
    let o = d.join("fail.p1dataset");
    assert!(pack(&d.join("missing/v1"), &o).is_err());
    assert!(!o.with_extension("part").exists() && !o.exists());
    std::fs::remove_dir_all(&d).unwrap();
}

/// JPEG and PNG done images go through the public `export` (real decoder, `iiq::decode_any`).
/// Same stem in one folder (Phase One's `P0001.IIQ` + `P0001.jpg`) must not share tile names.
#[test]
fn jpg_and_png_export() {
    let _home = home();
    let root = tmp("jpgpng");
    std::fs::create_dir_all(root.join("F1")).unwrap();
    let (w, h) = (900u32, 600u32);
    // A red 60x40 patch at (300, 200) on grey.
    let img = image::RgbImage::from_fn(w, h, |x, y| if (300..360).contains(&x) && (200..240).contains(&y) { image::Rgb([255, 0, 0]) } else { image::Rgb([128, 128, 128]) });
    let files = vec![root.join("F1/P0001.JPG"), root.join("F1/P0001.png")];
    img.save_with_format(&files[0], image::ImageFormat::Jpeg).unwrap();
    img.save(&files[1]).unwrap();
    let pos = [300.0 / w as f32, 200.0 / h as f32, 360.0 / w as f32, 240.0 / h as f32];
    for f in &files {
        notes::save(f, &[Note { class: Some("crack".into()), status: Status::Manual, ..Note::new(1, Kind::Rect, pos, [0; 4]) }]).unwrap();
        notes::set_done(f, "Poles", true).unwrap();
    }
    let out = tmp("jpgpng-out");
    let stats = export(&files, &set(), &opts(), &out, &|_| {}, &AtomicBool::new(false)).unwrap();
    assert_eq!(stats.images, 2);
    assert!(stats.per_class["crack"] >= 2, "{stats:?}");
    let (mut stems, mut red_boxes) = (HashSet::new(), 0);
    for s in SPLITS {
        let c: Value = serde_json::from_slice(&std::fs::read(out.join(s).join("_annotations.coco.json")).unwrap()).unwrap();
        let imgs = c["images"].as_array().unwrap();
        for a in c["annotations"].as_array().unwrap() {
            let name = imgs[a["image_id"].as_u64().unwrap() as usize]["file_name"].as_str().unwrap();
            stems.insert(name.rsplitn(3, '_').nth(2).unwrap().to_string());
            let tile = image::open(out.join(s).join(name)).unwrap().into_rgb8();
            let b: Vec<f64> = a["bbox"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
            let px = tile.get_pixel((b[0] + b[2] / 2.0) as u32, (b[1] + b[3] / 2.0) as u32);
            assert!(px[0] > 200 && px[1] < 60, "{name}: box centre is {px:?}, not the red patch");
            red_boxes += 1;
        }
    }
    assert_eq!(stems, HashSet::from(["F1_P0001-JPG".to_string(), "F1_P0001-png".to_string()]));
    assert!(red_boxes >= 2);
    for f in &files {
        let _ = notes::set_done(f, "Poles", false);
        let _ = notes::save(f, &[]);
    }
    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&out);
}
