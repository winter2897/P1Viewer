use super::*;

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("p1-train-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn json_lines() {
    assert_eq!(parse_line(r#"{"event": "log", "msg": "hi"}"#), Some(Line::Event(Event::Log("hi".into()))));
    assert_eq!(
        parse_line(r#"{"event": "epoch", "epoch": 2, "epochs": 5, "loss": 1.5, "map50": 0.25, "map50_95": null}"#),
        Some(Line::Event(Event::Epoch { epoch: 2, epochs: 5, loss: 1.5, map50: Some(0.25), map50_95: None }))
    );
    assert_eq!(parse_line(r#"{"event": "failed", "error": "cancelled"}"#), Some(Line::Event(Event::Failed(CANCELLED.into()))));
    let Some(Line::Done { onnx, metrics, resolution }) = parse_line(r#"{"event": "done", "onnx": "/x/model.onnx", "metrics": {"map50": 0.5}, "resolution": 1120}"#) else { panic!() };
    assert_eq!((onnx, metrics["map50"].as_f64(), resolution), (PathBuf::from("/x/model.onnx"), Some(0.5), 1120));
    for junk in ["", "Epoch 1/2 ━━━", "{\"no\": 1}", r#"{"event": "epoch"}"#, r#"{"event": "nope"}"#] {
        assert_eq!(parse_line(junk), None, "{junk}");
    }
}

#[test]
fn helpers() {
    assert_eq!(civil(0), (1970, 1, 1, 0, 0, 0));
    assert_eq!(civil(951_782_400 + 3_661), (2000, 2, 29, 1, 1, 1));
    assert_eq!(civil(1_796_515_200), (2026, 12, 6, 0, 0, 0));
    assert_eq!(cuda_version("| NVIDIA-SMI 590.1   Driver Version: 590.1   CUDA Version: 13.2     |"), Some((13, 2)));
    assert_eq!(cuda_version("no gpu"), None);
    assert!(cuda_version("CUDA Version: 12.8").unwrap() < CUDA_MIN);
    assert_eq!(dir_name("Cột điện – Khách A"), "Cột điện – Khách A");
    assert_eq!(dir_name(r#"a/b:c*?. "#), "a_b_c__");
    assert_eq!(dir_name(""), "default");
}

#[test]
fn hardware_parsing() {
    let why = |h: Hardware| (h.why, h.tight, h.summary);
    let mac = |arm: &str, gb: u64| mac_hardware(&format!("{arm}hw.memsize: {}\nmachdep.cpu.brand_string: Apple M4 Max\n", gb << 30));
    assert_eq!(why(mac("hw.optional.arm64: 1\n", 64)), (None, false, "Apple M4 Max · 64 GB".into()));
    assert_eq!(why(mac("hw.optional.arm64: 1\n", 16)), (None, true, "Apple M4 Max · 16 GB".into()));
    assert_eq!(mac("hw.optional.arm64: 1\n", 8).why.as_deref(), Some("it has 8 GB of memory, training needs 16 GB"));
    assert_eq!(mac("", 64).why.as_deref(), Some("it needs a Mac with Apple Silicon (M1 or newer)")); // Intel: no arm64 key
    assert!(mac_hardware("").why.is_some());

    let head = |cuda: &str| format!("| NVIDIA-SMI 595.10   Driver Version: 595.10   CUDA Version: {cuda}     |\n");
    let nv = |q: &str, cuda: &str| nvidia_hardware(Some(q), Some(&head(cuda)));
    assert_eq!(why(nv("NVIDIA GeForce RTX 3060, 12288, 8.6\n", "13.2")), (None, false, "NVIDIA GeForce RTX 3060 · 12 GB · CUDA 13.2".into()));
    assert_eq!(why(nv("NVIDIA GeForce RTX 2060, 6144, 7.5\n", "13.4")), (None, true, "NVIDIA GeForce RTX 2060 · 6 GB · CUDA 13.4".into()));
    assert!(nv("NVIDIA GeForce GTX 1660 Ti, 5936, 7.5", "13.2").why.is_none()); // reports a bit under 6 GB
    assert_eq!(nv("NVIDIA GeForce GTX 1080, 8192, 6.1", "13.2").why.as_deref(), Some("its NVIDIA GeForce GTX 1080 is too old, training needs an RTX 20 / GTX 16 series card or newer"));
    assert_eq!(nv("NVIDIA GeForce GTX 1650, 4096, 7.5", "13.2").why.as_deref(), Some("its NVIDIA GeForce GTX 1650 has 4 GB of graphics memory, training needs 6 GB"));
    assert_eq!(nv("NVIDIA GeForce RTX 3060, 12288, 8.6", "12.8").why.as_deref(), Some("its NVIDIA driver is too old (CUDA 12.8): update it to one with CUDA 13.2 or newer, then restart Rawsight"));
    // two cards: the larger one counts
    assert!(nv("NVIDIA T400, 2048, 7.5\nNVIDIA RTX A4000, 16376, 8.6\n", "13.2").why.is_none());
    // a driver too old for the compute_cap field: the query fails, the header still has CUDA
    assert_eq!(nvidia_hardware(None, Some(&head("11.4"))).why.as_deref(), Some("its NVIDIA driver is too old (CUDA 11.4): update it to one with CUDA 13.2 or newer, then restart Rawsight"));
    assert_eq!(nvidia_hardware(None, None).why.as_deref(), Some("it needs an NVIDIA graphics card (RTX 20 / GTX 16 series or newer)"));
}

fn dataset_json() -> Value {
    json!({"format": 1,
           "opts": {"tile": 1120, "overlap": 0.2, "classes": ["broken-insulator", "rust"]},
           "version": "20261207-0941",
           "stats": {"images": 3, "tiles": [10, 2, 1], "per_class": {"broken-insulator": 7, "rust": 4}, "negatives": 2},
           "label_set": {"name": "Cột điện – Khách A", "classes": [
               {"id": "rust", "name": "Gỉ", "color": [1, 2, 3, 255], "key": null},
               {"id": "broken-insulator", "name": "Sứ vỡ", "color": [255, 69, 58, 255], "key": "1"}]}})
}

#[test]
fn model_round_trip() {
    let d = tmp("pkg");
    let onnx = d.join("model.onnx");
    fs::write(&onnx, b"not really onnx").unwrap();
    let metrics = json!({"map50": 0.8, "map50_95": 0.5, "per_class": {"1": 0.6, "2": 0.4}, "best_epoch": 3,
                         "test": {"map50": 0.7, "map50_95": 0.45, "per_class": {"2": 0.3}}});
    set_app_version("0.1.1");
    let opts = TrainOpts { arch: "rfdetr-s".into(), ..Default::default() };
    let models = d.join("models");
    let weights = d.join("best.pth");
    fs::write(&weights, b"torch weights").unwrap();
    let p = package(&models, &dataset_json(), &onnx, Some(&weights), &metrics, 1120, &opts).unwrap();
    assert_eq!(p.parent().unwrap(), models.join("Cột điện – Khách A"));
    let m = read_meta(&p).unwrap();
    assert_eq!(m["format"], 1);
    assert_eq!(m["arch"], "rfdetr-s");
    assert_eq!(m["resolution"], 1120);
    assert_eq!(m["tile"], 1120);
    assert_eq!((m["epochs"].as_u64(), m["batch"].as_u64()), (Some(opts.epochs.into()), Some(opts.batch.into())));
    assert_eq!(m["project"], "Cột điện – Khách A");
    assert_eq!(m["app_version"], "0.1.1");
    assert_eq!(m["classes"][0], json!({"id": "broken-insulator", "name": "Sứ vỡ", "color": [255, 69, 58, 255], "logit": 0}));
    assert_eq!(m["classes"][1]["logit"], 1);
    assert_eq!(m["metrics"]["per_class"], json!({"broken-insulator": 0.6, "rust": 0.4}));
    assert_eq!(m["metrics"]["test"]["per_class"], json!({"rust": 0.3}));
    assert_eq!(m["dataset"]["tiles"], json!([10, 2, 1]));
    assert_eq!(m["dataset"]["version"], "20261207-0941");
    assert_eq!(m["trained_at"].as_str().unwrap().len(), 20);
    let mut onnx_back = Vec::new();
    zip::ZipArchive::new(fs::File::open(&p).unwrap()).unwrap().by_name("model.onnx").unwrap().read_to_end(&mut onnx_back).unwrap();
    assert_eq!(onnx_back, b"not really onnx");
    assert!(has_weights(&p));
    assert_eq!(m["start_from"], "coco");

    // start from it: same size extracts its weights; another size or no weights is refused
    let out = d.join("run");
    fs::create_dir_all(&out).unwrap();
    let (w, note) = start_weights(&p, &opts, &dataset_json(), &out).unwrap();
    assert_eq!(fs::read(w.unwrap()).unwrap(), b"torch weights");
    assert_eq!(note.unwrap(), format!("Starting from {}", p.file_name().unwrap().to_string_lossy()));
    let mut other = dataset_json();
    other["opts"]["classes"] = json!(["rust"]);
    assert!(start_weights(&p, &opts, &other, &out).unwrap().1.unwrap().ends_with("class head is trained anew"));
    let medium = TrainOpts { arch: "rfdetr-m".into(), ..opts.clone() };
    assert!(start_weights(&p, &medium, &dataset_json(), &out).unwrap_err().to_string().contains("Small model; Details is set to Medium"));
    let started = TrainOpts { start: Some(p.clone()), ..opts.clone() };
    let bare = package(&models, &dataset_json(), &onnx, None, &metrics, 1120, &started).unwrap();
    assert!(!has_weights(&bare));
    assert_eq!(read_meta(&bare).unwrap()["start_from"], json!(p.file_name().unwrap().to_string_lossy()));
    assert!(start_weights(&bare, &opts, &dataset_json(), &out).unwrap_err().to_string().contains("without training weights"));
    fs::remove_file(&bare).unwrap();

    // same minute: second model gets a suffix; import copies into its project folder
    let p2 = package(&models, &dataset_json(), &onnx, None, &metrics, 1120, &opts).unwrap();
    assert_ne!(p, p2);
    let other = d.join("other-models");
    let imported = import_into(&other, &p, None).unwrap();
    assert_eq!(import_into(&other, &p, Some("Mine")).unwrap().parent().unwrap(), other.join("Mine"));
    assert_eq!(read_meta(&imported).unwrap(), m);
    assert!(has_weights(&imported)); // import copies the weights along
    assert_eq!(list_in(&models, "Cột điện – Khách A").len(), 2);
    assert_eq!(list_in(&other, "Cột điện – Khách A"), vec![imported]);
    assert!(list_in(&models, "nope").is_empty());
    assert!(read_meta(&onnx).is_err());
    fs::remove_dir_all(&d).unwrap();
}

#[test]
fn resolution_per_size() {
    assert_eq!(resolutions("rfdetr-n"), vec![384, 640, 896, 1120, 1344]);
    assert_eq!(resolutions("rfdetr-m"), vec![576, 640, 896, 1120, 1344]);
    assert_eq!(resolutions("rfdetr-l"), vec![704, 896, 1120, 1344]);
    assert!(resolutions("rfdetr-xl").is_empty()); // never offered (PML)
    assert_eq!(valid_resolution("rfdetr-m", 1120), 1120);
    assert_eq!(valid_resolution("rfdetr-m", 384), 576); // N's default isn't an M size
    assert_eq!(valid_resolution("rfdetr-m", 728), 576); // not divisible by 32
    assert_eq!(valid_resolution("rfdetr-l", 640), 704);
    assert_eq!(size_name("rfdetr-s"), "Small");
}

#[test]
fn resume_only_with_same_opts() {
    let out = tmp("resume");
    let opts = TrainOpts::default();
    assert!(!resumable(&out, &opts)); // no checkpoint
    fs::write(out.join("last.ckpt"), b"x").unwrap();
    assert!(!resumable(&out, &opts)); // checkpoint without its options
    fs::write(out.join("opts.json"), opts_key(&opts).to_string()).unwrap();
    assert!(resumable(&out, &opts));
    assert!(!resumable(&out, &TrainOpts { batch: 1, ..opts }));
    fs::remove_dir_all(&out).unwrap();
}

/// Tiny synthetic COCO dataset in the `dataset::export` layout: red/blue boxes on grey.
fn synthetic_dataset(dir: &Path, size: u32) {
    let mut seed = 1u64;
    let mut rnd = |n: u32| {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((seed >> 33) % u64::from(n)) as u32
    };
    for (split, n) in [("train", 16), ("valid", 4), ("test", 4)] {
        fs::create_dir_all(dir.join(split)).unwrap();
        let (mut images, mut anns) = (vec![], vec![]);
        for i in 0..n {
            let mut img = image::RgbImage::from_pixel(size, size, image::Rgb([110, 110, 100]));
            for _ in 0..1 + rnd(3) {
                let c = 1 + rnd(2);
                let (w, h) = (20 + rnd(size / 5), 20 + rnd(size / 5));
                let (x, y) = (rnd(size - w), rnd(size - h));
                for py in y..y + h {
                    for px in x..x + w {
                        img.put_pixel(px, py, if c == 1 { image::Rgb([230, 30, 30]) } else { image::Rgb([30, 30, 230]) });
                    }
                }
                anns.push(json!({"id": anns.len(), "image_id": i, "category_id": c, "bbox": [x, y, w, h], "area": w * h, "iscrowd": 0}));
            }
            let name = format!("{i:04}.jpg");
            img.save(dir.join(split).join(&name)).unwrap();
            images.push(json!({"id": i, "file_name": name, "width": size, "height": size}));
        }
        let cats = json!([{"id": 0, "name": "Cột điện – Khách A", "supercategory": "none"},
                          {"id": 1, "name": "Sứ vỡ", "supercategory": "Cột điện – Khách A"},
                          {"id": 2, "name": "Gỉ", "supercategory": "Cột điện – Khách A"}]);
        let coco = json!({"images": images, "annotations": anns, "categories": cats});
        fs::write(dir.join(split).join("_annotations.coco.json"), coco.to_string()).unwrap();
    }
    fs::write(dir.join("dataset.json"), dataset_json().to_string()).unwrap();
}

/// Real install + 1-epoch training through the public API. Downloads ~2 GB.
/// `RAWSIGHT_TEST_HOME=<dir>` reuses an env installed by a previous run; never the real user dir.
/// cargo test -p train --release -- --ignored --nocapture end_to_end
#[test]
#[ignore]
fn end_to_end() {
    let home = std::env::var_os("RAWSIGHT_TEST_HOME").map(PathBuf::from).unwrap_or_else(|| tmp("home"));
    fs::create_dir_all(&home).unwrap();
    std::env::set_var(if cfg!(windows) { "APPDATA" } else { "HOME" }, &home);
    assert!(env_dir().starts_with(&home));

    if !matches!(env_state(), EnvState::Ready { .. }) {
        let t = std::time::Instant::now();
        install_env(&|msg, f| eprintln!("[install {:3.0}%] {msg}", f * 100.0), &AtomicBool::new(false)).unwrap();
        eprintln!("install took {:?}", t.elapsed());
    }
    let EnvState::Ready { torch, device } = env_state() else { panic!("not ready after install") };
    eprintln!("env ready: torch {torch} on {device}");

    let work = tmp("e2e");
    synthetic_dataset(&work.join("ds"), 576);
    let opts = TrainOpts { arch: "rfdetr-m".into(), epochs: 1, batch: 2, resolution: 576, device: None, start: None }; // the contract's literal
    fn send<T: Send>(_: &T) {}
    let run = start(&work.join("ds"), &opts, &work.join("run")).unwrap();
    send(&run);
    let mut epochs = 0;
    let model = loop {
        match run.events().recv_timeout(Duration::from_secs(1800)).expect("no event for 30 min") {
            Event::Log(m) => eprintln!("log: {m}"),
            e @ Event::Epoch { .. } => {
                eprintln!("{e:?}");
                epochs += 1;
            }
            Event::Done { model } => break model,
            Event::Failed(e) => panic!("training failed: {e}"),
        }
    };
    assert_eq!(epochs, 1);
    assert!(model.starts_with(models_dir().join("Cột điện – Khách A")));
    let meta = read_meta(&model).unwrap();
    eprintln!("{model:?}: {meta:#}");
    assert_eq!(meta["resolution"], 576);
    assert_eq!(meta["classes"].as_array().unwrap().len(), 2);
    assert!(meta["metrics"]["map50"].is_number());
    assert_eq!(list_models("Cột điện – Khách A").first(), Some(&model)); // newest first
    assert!(!work.join("run/last.ckpt").exists() && !work.join("run/checkpoint_best_total.pth").exists());
    assert!(work.join("run/train.log").exists());
    fs::remove_dir_all(&work).unwrap();
}

#[test]
fn relink_after_the_folder_moved() {
    let env = tmp("relink").join("ai-env");
    fs::create_dir_all(env.join("python/cpython-3.12.16/bin")).unwrap();
    fs::write(env.join("python/cpython-3.12.16/bin/python3.12"), "").unwrap();
    let bin = env.join("python/cpython/bin"); // through uv's alias, as the real env
    #[cfg(unix)]
    std::os::unix::fs::symlink("/gone/P1Viewer/ai-env/python/cpython-3.12.16", env.join("python/cpython")).unwrap();
    #[cfg(not(unix))]
    fs::create_dir_all(&bin).unwrap();
    fs::create_dir_all(env.join("venv/bin")).unwrap();
    fs::write(env.join("venv/pyvenv.cfg"), "home = /gone/P1Viewer/ai-env/python/cpython/bin\nversion_info = 3.12\n").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink("/gone/P1Viewer/ai-env/python/cpython/bin/python3.12", env.join("venv/bin/python")).unwrap();
    relink(&env);
    assert_eq!(fs::read_to_string(env.join("venv/pyvenv.cfg")).unwrap(), format!("home = {}\nversion_info = 3.12\n", bin.display()));
    #[cfg(unix)]
    assert_eq!(fs::read_link(env.join("venv/bin/python")).unwrap(), bin.join("python3.12"));
    relink(&env); // nothing to do the second time
    assert!(fs::read_to_string(env.join("venv/pyvenv.cfg")).unwrap().starts_with(&format!("home = {}", bin.display())));
}
