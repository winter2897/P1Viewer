//! Manages the Python training env and RF-DETR training runs. Contract: PLAN.md §9.2.
//!
//! `<user_dir>/ai-env/`: `uv` (standalone, checksum-pinned), `python/` (uv-managed CPython),
//! `venv/`, `weights/` (RF_HOME, pretrained checkpoints), `train.py` (written from the binary),
//! `state.json` (written last: its presence + matching requirements hash = Ready).
//! Python talks back through stdout JSON lines (`ai/train.py`); its stderr goes to `<out>/train.log`.

use serde_json::{json, Value};
use std::ffi::OsStr;
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::Mutex;
use std::time::Duration;

#[cfg(test)]
mod tests;

const TRAIN_PY: &str = include_str!("../../../ai/train.py");
const REQUIREMENTS: &str = include_str!("../../../ai/requirements.txt");
const UV_VERSION: &str = "0.13.13";
/// Release asset + its sha256 (from the release's `.sha256` file) for this platform.
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
const UV_ASSET: (&str, &str) = ("uv-aarch64-apple-darwin.tar.gz", "9e859ab62a9ad9a37ad8f33bb6982fd1529f1d6cd166355b77eb30fec703a5e5");
#[cfg(all(windows, target_arch = "x86_64"))]
const UV_ASSET: (&str, &str) = ("uv-x86_64-pc-windows-msvc.zip", "b656d0fee47bfac6d2656743c74131b248aaadcfa7359fa0b0c05b07d8ed576a");
#[cfg(not(any(all(target_os = "macos", target_arch = "aarch64"), all(windows, target_arch = "x86_64"))))]
const UV_ASSET: (&str, &str) = ("", "");
const PYTHON: &str = "3.12";
/// torch 2.15 Windows CUDA wheels exist only for CUDA 13.2+ (cu132 / cu134).
const CUDA_MIN: (u32, u32) = (13, 2);
/// `Event::Failed` text when the run was stopped by `Run::cancel` (checkpoint kept: `start` again resumes).
pub const CANCELLED: &str = "cancelled";

/// Download size of `install_env` (uv + Python + PyTorch/RF-DETR wheels + pretrained weights), for the Install button.
#[cfg(not(windows))]
pub const INSTALL_SIZE: &str = "≈ 1 GB download, 1.7 GB on disk"; // measured, macOS arm64
#[cfg(windows)]
pub const INSTALL_SIZE: &str = "≈ 1 GB download (≈ 3 GB with NVIDIA CUDA), up to 6 GB on disk"; // cu132 torch wheel alone is 2.1 GB

static INSTALLING: AtomicBool = AtomicBool::new(false);
static APP_VERSION: Mutex<String> = Mutex::new(String::new());

/// Version written to `meta.json` `app_version` (call once at startup with the app's version).
pub fn set_app_version(v: &str) {
    *APP_VERSION.lock().unwrap() = v.into();
}

/// Model sizes offered: (arch, name, default resolution). Only RF-DETR detection sizes whose code
/// and weights are Apache-2.0 (rfdetr 1.13.0 README "License"); never Atto/Femto/Pico/XL/2XL (PML 1.0).
pub const SIZES: [(&str, &str, u32); 4] = [("rfdetr-n", "Nano", 384), ("rfdetr-s", "Small", 512), ("rfdetr-m", "Medium", 576), ("rfdetr-l", "Large", 704)];

/// Resolutions a size trains at: its default plus the larger tile sizes, all divisible by
/// `patch_size * num_windows` (16 * 2 for N/S/M/L in rfdetr 1.13.0 `config.py`).
pub fn resolutions(arch: &str) -> Vec<u32> {
    let Some(&(_, _, def)) = SIZES.iter().find(|s| s.0 == arch) else { return Vec::new() };
    let mut v: Vec<u32> = [def, 640, 896, 1120, 1344].into_iter().filter(|r| r % 32 == 0 && *r >= def).collect();
    v.sort_unstable();
    v.dedup();
    v
}

/// `res` if `arch` trains at it, else that size's default (1120-style values stay across sizes).
pub fn valid_resolution(arch: &str, res: u32) -> u32 {
    let v = resolutions(arch);
    if v.contains(&res) { res } else { v.first().copied().unwrap_or(res) }
}

/// "Medium" for "rfdetr-m"; the arch itself when unknown.
pub fn size_name(arch: &str) -> &str {
    SIZES.iter().find(|s| s.0 == arch).map_or(arch, |s| s.1)
}

#[derive(Clone, Debug, PartialEq)]
pub enum EnvState {
    Missing,
    Installing,
    Ready { torch: String, device: String /* "mps" | "cuda" | "cpu" */ },
}

#[derive(Clone, Debug, PartialEq)]
pub struct TrainOpts {
    pub arch: String,
    pub epochs: u32,
    /// MPS at 1120: batch 2 ≈ 17 GB, batch 1 ≈ 9 GB of unified memory.
    pub batch: u32,
    /// One of `resolutions(arch)`. Use the dataset tile size (no downscale).
    pub resolution: u32,
    pub device: Option<String>,
    /// Weights to start from: a `.rsmodel` of the same size (its `weights.pth`) or an RF-DETR
    /// `.pth`; None = RF-DETR's COCO weights. A matching resume checkpoint wins over it.
    pub start: Option<PathBuf>,
}

impl Default for TrainOpts {
    fn default() -> Self {
        TrainOpts { arch: "rfdetr-m".into(), epochs: 50, batch: 2, resolution: 640, device: None, start: None }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Log(String),
    Epoch { epoch: u32, epochs: u32, loss: f32, map50: Option<f32>, map50_95: Option<f32> },
    Done { model: PathBuf /* .rsmodel */ },
    Failed(String),
}

pub fn env_dir() -> PathBuf {
    iiq::user_dir(false).join("ai-env")
}

pub fn models_dir() -> PathBuf {
    iiq::user_dir(false).join("models")
}

pub fn env_state() -> EnvState {
    if INSTALLING.load(Relaxed) {
        return EnvState::Installing;
    }
    let env = env_dir();
    relink(&env);
    let state: Value = fs::read(env.join("state.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    if state["req"] != sha256_hex(REQUIREMENTS.as_bytes()) || !venv_python(&env).exists() {
        return EnvState::Missing; // also after an app update that changed the pinned requirements
    }
    let s = |k: &str| state[k].as_str().unwrap_or_default().to_string();
    EnvState::Ready { torch: s("torch"), device: s("device") }
}

/// Download uv, Python, PyTorch + RF-DETR and the pretrained weights into `env_dir()`.
/// Several minutes and ~2 GB of downloads; re-running repairs/updates an existing env.
pub fn install_env(progress: &dyn Fn(&str, f32), cancel: &AtomicBool) -> io::Result<()> {
    if INSTALLING.swap(true, Relaxed) {
        return Err(io::Error::new(io::ErrorKind::ResourceBusy, "already installing"));
    }
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            INSTALLING.store(false, Relaxed);
        }
    }
    let _reset = Reset;
    install_into(&env_dir(), progress, cancel)
}

fn install_into(env: &Path, progress: &dyn Fn(&str, f32), cancel: &AtomicBool) -> io::Result<()> {
    let (asset, sha) = UV_ASSET;
    if asset.is_empty() {
        return Err(io::Error::new(io::ErrorKind::Unsupported, "training needs macOS on Apple Silicon or Windows x64"));
    }
    fs::create_dir_all(env)?;
    let _ = fs::remove_file(env.join("state.json"));
    let uv = env.join(if cfg!(windows) { "uv.exe" } else { "uv" });
    if !uv.exists() {
        progress("Downloading uv", 0.0);
        let dl = env.join("dl");
        let _ = fs::remove_dir_all(&dl);
        fs::create_dir_all(&dl)?;
        let arc = dl.join(asset);
        let url = format!("https://github.com/astral-sh/uv/releases/download/{UV_VERSION}/{asset}");
        run(command("curl").args(["-fsSL", "--retry", "3", "-o"]).arg(&arc).arg(&url), cancel, &mut |_| {})?;
        if sha256_hex(&fs::read(&arc)?) != sha {
            return Err(io::Error::new(io::ErrorKind::InvalidData, format!("{asset}: checksum mismatch")));
        }
        run(command("tar").arg("-xf").arg(&arc).arg("-C").arg(&dl), cancel, &mut |_| {})?; // Windows 10+ tar.exe reads zip
        let name = uv.file_name().unwrap();
        let found = [dl.join(name), dl.join(asset.trim_end_matches(".tar.gz").trim_end_matches(".zip")).join(name)].into_iter().find(|p| p.exists());
        fs::rename(found.ok_or_else(|| io::Error::other(format!("{asset}: no uv binary inside")))?, &uv)?;
        let _ = fs::remove_dir_all(&dl);
    }
    let uv_cmd = || {
        let mut c = command(&uv);
        c.current_dir(env)
            .env("UV_CACHE_DIR", env.join("cache"))
            .env("UV_PYTHON_INSTALL_DIR", env.join("python"))
            .env("UV_PYTHON_PREFERENCE", "only-managed") // never the user's own Python
            .env("UV_NO_CONFIG", "1");
        c
    };
    progress("Installing Python", 0.05);
    let _ = fs::remove_dir_all(env.join("venv"));
    run(uv_cmd().args(["venv", "--python", PYTHON, "venv"]), cancel, &mut |_| {})?;

    progress("Installing PyTorch and RF-DETR", 0.1);
    fs::write(env.join("requirements.txt"), REQUIREMENTS)?;
    let mut c = uv_cmd();
    c.args(["pip", "install", "--python"]).arg(venv_python(env)).args(["-r", "requirements.txt"]);
    if let Some(backend) = torch_backend() {
        c.args(["--torch-backend", backend]);
    }
    let mut f = 0.1f32;
    run(&mut c, cancel, &mut |l| {
        f = (f + 0.004).min(0.8); // ponytail: uv gives no total; creep per output line
        progress(l, f);
    })?;
    let _ = fs::remove_dir_all(env.join("cache")); // wheels are already in the venv

    progress("Downloading RF-DETR weights", 0.85);
    fs::write(env.join("train.py"), TRAIN_PY)?;
    let mut done = Value::Null;
    run(python(env).arg(env.join("train.py")).arg("--probe"), cancel, &mut |l| {
        if let Ok(v) = serde_json::from_str::<Value>(l) {
            if v["event"] == "done" {
                done = v;
            }
        }
    })?;
    let state = json!({"torch": done["torch"], "device": done["device"], "req": sha256_hex(REQUIREMENTS.as_bytes()), "uv": UV_VERSION});
    fs::write(env.join("state.json"), serde_json::to_vec_pretty(&state)?)?;
    progress("Ready", 1.0);
    Ok(())
}

/// `--torch-backend` for uv: CUDA wheels when an NVIDIA driver new enough for them is present.
fn torch_backend() -> Option<&'static str> {
    if !cfg!(windows) {
        return None; // macOS: PyPI torch has MPS
    }
    let out = command("nvidia-smi").output().ok()?;
    (cuda_version(&String::from_utf8_lossy(&out.stdout))? >= CUDA_MIN).then_some("cu132")
}

/// "CUDA Version: 13.2" from `nvidia-smi` output.
fn cuda_version(smi: &str) -> Option<(u32, u32)> {
    let v = smi.split("CUDA Version:").nth(1)?.split_whitespace().next()?;
    let (a, b) = v.split_once('.')?;
    Some((a.parse().ok()?, b.parse().ok()?))
}

/// Whether this computer can train (`hardware`). Finding defects, labelling and Import work on any.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Hardware {
    /// Why it can't train, to follow "This computer can't train: " (None = it can).
    pub why: Option<String>,
    /// Above the minimum, below the recommendation: train Nano / Small at batch 1.
    pub tight: bool,
    /// What was detected: "Apple M4 Max · 64 GB", "NVIDIA GeForce RTX 3060 · 12 GB · CUDA 13.2".
    pub summary: String,
}

/// Training minimum (GB): Mac unified memory, NVIDIA graphics memory; below the recommendation = `tight`.
/// ponytail: estimates. Only measured on an M4 Max (Medium at 576 px, batch 2 ≈ 5 GB); the NVIDIA
/// numbers are guesses from that. Retune after a run on a real 6 / 8 GB card.
const MAC_GB: (u64, u64) = (16, 32);
const VRAM_GB: (u64, u64) = (6, 8);
/// CUDA 13 dropped GPUs older than Turing (RTX 20 / GTX 16 series).
const CC_MIN: (u32, u32) = (7, 5);

/// Checks the training minimum (a few ms: `sysctl` on a Mac, `nvidia-smi` elsewhere; no Python).
/// Call it off the UI thread.
pub fn hardware() -> Hardware {
    let out = |c: &mut Command| c.output().ok().filter(|o| o.status.success()).map(|o| String::from_utf8_lossy(&o.stdout).into_owned());
    let mut h = if cfg!(target_os = "macos") {
        // without -n: "key: value" lines, and an Intel Mac just lacks the arm64 key
        mac_hardware(&out(command("sysctl").args(["hw.optional.arm64", "hw.memsize", "machdep.cpu.brand_string"])).unwrap_or_default())
    } else {
        let query = out(command("nvidia-smi").args(["--query-gpu=name,memory.total,compute_cap", "--format=csv,noheader,nounits"]));
        let header = out(&mut command("nvidia-smi"));
        nvidia_hardware(query.as_deref(), header.as_deref())
    };
    if h.why.is_none() && UV_ASSET.0.is_empty() {
        h.why = Some("training runs on macOS with Apple Silicon or on Windows x64".into()); // no uv build here: install_env can't run
    }
    h
}

/// `sysctl hw.optional.arm64 hw.memsize machdep.cpu.brand_string`.
fn mac_hardware(sysctl: &str) -> Hardware {
    let get = |k: &str| sysctl.lines().find_map(|l| l.strip_prefix(k)?.strip_prefix(':')).map(str::trim);
    let arm = get("hw.optional.arm64") == Some("1");
    let gb = get("hw.memsize").and_then(|v| v.parse::<u64>().ok()).unwrap_or(0) >> 30;
    let chip = get("machdep.cpu.brand_string").unwrap_or("Mac");
    let why = if !arm {
        Some("it needs a Mac with Apple Silicon (M1 or newer)".to_string())
    } else if gb < MAC_GB.0 {
        Some(format!("it has {gb} GB of memory, training needs {} GB", MAC_GB.0))
    } else {
        None
    };
    Hardware { tight: why.is_none() && gb < MAC_GB.1, why, summary: format!("{chip} · {gb} GB") }
}

/// `nvidia-smi --query-gpu=name,memory.total,compute_cap --format=csv,noheader,nounits` and plain
/// `nvidia-smi` (its header has the driver's CUDA version); None = no nvidia-smi or it failed.
fn nvidia_hardware(query: Option<&str>, header: Option<&str>) -> Hardware {
    let no = |why: &str, summary: String| Hardware { why: Some(why.into()), tight: false, summary };
    let Some(header) = header else { return no("it needs an NVIDIA graphics card (RTX 20 / GTX 16 series or newer)", "no NVIDIA graphics card".into()) };
    let cuda = cuda_version(header);
    let cuda_s = cuda.map_or("CUDA ?".into(), |(a, b)| format!("CUDA {a}.{b}"));
    // name, MiB, "7.5"; a driver too old for `compute_cap` fails the query: CUDA tells then
    let gpus: Vec<_> = query
        .unwrap_or_default()
        .lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split(',').map(str::trim).collect();
            let cc = f.get(2).and_then(|c| c.split_once('.')).and_then(|(a, b)| Some((a.parse::<u32>().ok()?, b.parse::<u32>().ok()?)));
            Some((*f.first().filter(|n| !n.is_empty())?, f.get(1)?.parse::<u64>().ok()?, cc))
        })
        .collect();
    // ponytail: judge the best card (most memory); train.py lets torch pick, which on a
    // two-card machine may be the other one. Pin CUDA_VISIBLE_DEVICES if that ever matters.
    let old_driver = cuda.is_none_or(|v| v < CUDA_MIN);
    let driver = format!("its NVIDIA driver is too old ({cuda_s}): update it to one with CUDA {}.{} or newer, then restart Rawsight", CUDA_MIN.0, CUDA_MIN.1);
    let Some(&(name, mib, cc)) = gpus.iter().max_by_key(|g| g.1) else { return no(&driver, format!("NVIDIA ? · {cuda_s}")) };
    let gb = (mib + 512) / 1024; // a "6 GB" card reports a little under 6144 MiB on some drivers
    let summary = format!("{name} · {gb} GB · {cuda_s}");
    let why = if cc.is_some_and(|cc| cc < CC_MIN) {
        Some(format!("its {name} is too old, training needs an RTX 20 / GTX 16 series card or newer"))
    } else if gb < VRAM_GB.0 {
        Some(format!("its {name} has {gb} GB of graphics memory, training needs {} GB", VRAM_GB.0))
    } else if old_driver {
        Some(driver)
    } else {
        None
    };
    Hardware { tight: why.is_none() && gb < VRAM_GB.1, why, summary }
}

pub struct Run {
    rx: Receiver<Event>,
    stdin: Mutex<Option<ChildStdin>>,
}

impl Run {
    pub fn events(&self) -> &Receiver<Event> {
        &self.rx
    }

    /// Ask Python to checkpoint and stop; ends with `Event::Failed(CANCELLED)`. Dropping the Run does the same.
    pub fn cancel(&self) {
        if let Some(mut s) = self.stdin.lock().unwrap().take() {
            let _ = s.write_all(b"stop\n"); // then dropped: EOF also means stop
        }
    }
}

/// Train on a `dataset::export` folder. `out_dir` keeps checkpoints and `train.log`; if it holds
/// `last.ckpt` from a cancelled run, training resumes from it. Ends with `Done` (the `.rsmodel` in
/// `models_dir()/<project>/`) or `Failed`.
pub fn start(dataset: &Path, opts: &TrainOpts, out_dir: &Path) -> io::Result<Run> {
    if !matches!(env_state(), EnvState::Ready { .. }) {
        return Err(io::Error::new(io::ErrorKind::NotFound, "training environment is not installed"));
    }
    start_in(&env_dir(), &models_dir(), dataset, opts, out_dir)
}

fn start_in(env: &Path, models: &Path, dataset: &Path, opts: &TrainOpts, out: &Path) -> io::Result<Run> {
    let mut ds: Value = serde_json::from_slice(&fs::read(dataset.join("dataset.json"))?)?;
    ds["version"] = dataset.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default().into();
    fs::create_dir_all(out)?;
    let script = env.join("train.py");
    fs::write(&script, TRAIN_PY)?;
    let last = out.join("last.ckpt");
    // A checkpoint made with other settings would fail late or ignore them: resume only on a match.
    let resume = resumable(out, opts);
    if !resume {
        let _ = fs::remove_file(&last);
    }
    let key = opts_key(opts);
    let (pretrain, note) = match (&opts.start, resume) {
        (Some(p), false) => start_weights(p, opts, &ds, out)?,
        _ => (None, None),
    };
    fs::write(out.join("opts.json"), key.to_string())?;
    let mut py_opts = key;
    py_opts["resume"] = json!(resume.then_some(&last));
    py_opts["pretrain"] = json!(pretrain);
    let log_path = out.join("train.log");
    let log = fs::OpenOptions::new().create(true).append(true).open(&log_path)?;
    let mut child = python(env)
        .arg(&script)
        .arg(dataset)
        .arg(out)
        .arg(py_opts.to_string())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(log)
        .spawn()?;
    let stdout = child.stdout.take().unwrap();
    let stdin = child.stdin.take();
    let (tx, rx) = mpsc::channel();
    if let Some(n) = note {
        let _ = tx.send(Event::Log(n));
    }
    let (models, opts, out) = (models.to_path_buf(), opts.clone(), out.to_path_buf());
    std::thread::spawn(move || {
        let mut finished = false;
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            let ev = match parse_line(&line) {
                Some(Line::Event(e)) => e,
                Some(Line::Done { onnx, metrics, resolution }) => match package(&models, &ds, &onnx, Some(&out.join(BEST)).filter(|w| w.exists()).map(PathBuf::as_path), &metrics, resolution, &opts) {
                    Ok(model) => {
                        clean_run(&out);
                        Event::Done { model }
                    }
                    Err(e) => Event::Failed(format!("packaging the model: {e}")),
                },
                None => continue,
            };
            finished |= matches!(ev, Event::Done { .. } | Event::Failed(_));
            let _ = tx.send(ev); // keep draining stdout even if the app dropped the receiver
        }
        let status = child.wait();
        if !finished {
            let tail = fs::read_to_string(&log_path).unwrap_or_default();
            let tail: Vec<&str> = tail.lines().rev().take(15).collect();
            let tail: Vec<&str> = tail.into_iter().rev().collect();
            let _ = tx.send(Event::Failed(format!("training stopped ({status:?}); {}:\n{}", log_path.display(), tail.join("\n"))));
        }
    });
    Ok(Run { rx, stdin: Mutex::new(stdin) })
}

/// The run's best weights (train.py evaluates and exports them), kept in the `.rsmodel`.
const BEST: &str = "checkpoint_best_total.pth";
/// `.rsmodel` entry with the PyTorch weights (a start point for later training; detection ignores it).
const WEIGHTS: &str = "weights.pth";

/// Weights file for `opts.start` (a `.rsmodel`'s are extracted into `out`) and a line for the log.
/// Refuses another size, or a model saved without weights.
fn start_weights(start: &Path, opts: &TrainOpts, ds: &Value, out: &Path) -> io::Result<(Option<PathBuf>, Option<String>)> {
    let name = start.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    if !is_model(start) {
        return Ok((Some(start.to_path_buf()), Some(format!("Starting from {name}"))));
    }
    let meta = read_meta(start)?;
    let arch = meta["arch"].as_str().unwrap_or_default();
    if arch != opts.arch {
        let msg = format!("{name} is an RF-DETR {} model; Details is set to {}. Pick the same size to start from it.", size_name(arch), size_name(&opts.arch));
        return Err(io::Error::new(io::ErrorKind::InvalidInput, msg));
    }
    let mut z = zip::ZipArchive::new(fs::File::open(start)?).map_err(io::Error::other)?;
    let mut w = z.by_name(WEIGHTS).map_err(|_| io::Error::new(io::ErrorKind::NotFound, format!("{name} was saved without training weights: start from RF-DETR base")))?;
    let dst = out.join("start.pth");
    io::copy(&mut w, &mut fs::File::create(&dst)?)?;
    let ids = |v: &Value, k: &str| -> Vec<String> { v.as_array().into_iter().flatten().filter_map(|c| (if k.is_empty() { c } else { &c[k] }).as_str().map(String::from)).collect() };
    let same = ids(&meta["classes"], "id") == ids(&ds["opts"]["classes"], "");
    let note = if same { format!("Starting from {name}") } else { format!("Starting from {name}; its classes differ, so the class head is trained anew") };
    Ok((Some(dst), Some(note)))
}

/// The `.rsmodel` carries training weights (`start` can use it).
pub fn has_weights(file: &Path) -> bool {
    fs::File::open(file).ok().and_then(|f| zip::ZipArchive::new(f).ok()).is_some_and(|z| z.index_for_name(WEIGHTS).is_some())
}

/// `out_dir` holds a stopped run's `last.ckpt` made with exactly `opts`: `start` continues it.
pub fn resumable(out_dir: &Path, opts: &TrainOpts) -> bool {
    let saved = fs::read(out_dir.join("opts.json")).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok());
    out_dir.join("last.ckpt").exists() && saved == Some(opts_key(opts))
}

/// The options a checkpoint depends on, as saved next to it (`opts.json`).
fn opts_key(o: &TrainOpts) -> Value {
    json!({"arch": o.arch, "epochs": o.epochs, "batch": o.batch, "resolution": o.resolution, "device": o.device})
}

#[derive(Debug, PartialEq)]
enum Line {
    Event(Event),
    Done { onnx: PathBuf, metrics: Value, resolution: u32 },
}

/// One stdout line of train.py; `None` for anything that isn't an event.
fn parse_line(line: &str) -> Option<Line> {
    let v: Value = serde_json::from_str(line).ok()?;
    let f = |k: &str| v[k].as_f64().map(|x| x as f32);
    let s = |k: &str| v[k].as_str().unwrap_or_default().to_string();
    Some(match v["event"].as_str()? {
        "log" => Line::Event(Event::Log(s("msg"))),
        "epoch" => Line::Event(Event::Epoch {
            epoch: v["epoch"].as_u64()? as u32,
            epochs: v["epochs"].as_u64()? as u32,
            loss: f("loss").unwrap_or(f32::NAN),
            map50: f("map50"),
            map50_95: f("map50_95"),
        }),
        "failed" => Line::Event(Event::Failed(s("error"))),
        "done" => Line::Done { onnx: s("onnx").into(), metrics: v["metrics"].clone(), resolution: v["resolution"].as_u64()? as u32 },
        _ => return None,
    })
}

/// Write `<models>/<project>/<yyyymmdd-hhmm>.rsmodel` (UTC) from a finished run. `ds` is the
/// dataset's `dataset.json` plus `version` (its folder name), kept as `meta.dataset.version`.
fn package(models: &Path, ds: &Value, onnx: &Path, weights: Option<&Path>, metrics: &Value, resolution: u32, opts: &TrainOpts) -> io::Result<PathBuf> {
    let set = &ds["label_set"];
    let project = set["name"].as_str().unwrap_or_default();
    let ids: Vec<&str> = ds["opts"]["classes"].as_array().map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
    let classes: Vec<Value> = ids
        .iter()
        .enumerate()
        .map(|(i, id)| {
            let c = set["classes"].as_array().and_then(|a| a.iter().find(|c| c["id"] == *id)).cloned().unwrap_or_default();
            // logit: column of this class in the ONNX `labels` output. rfdetr drops the unused
            // supercategory (cat 0) and renumbers cats 1..N to columns 0..N-1, so class i = column i
            // (checked end to end on a trained model: the +1 layout mislabels every class).
            json!({"id": id, "name": c["name"].as_str().unwrap_or(id), "color": c.get("color").cloned().unwrap_or(json!([255, 69, 58, 255])), "logit": i})
        })
        .collect();
    // train.py keys per-class AP by COCO category id ("1".."N"); the contract keys by class id
    let by_class = |m: &Value| -> Value {
        let map = m.as_object().into_iter().flatten();
        map.filter_map(|(k, v)| Some((ids.get(k.parse::<usize>().ok()?.checked_sub(1)?)?.to_string(), v.clone()))).collect::<serde_json::Map<_, _>>().into()
    };
    let mut test = metrics["test"].clone();
    if test.is_object() {
        test["per_class"] = by_class(&test["per_class"]);
    }
    let (y, mo, d, h, mi, s) = civil(now_secs());
    let meta = json!({
        "format": 1, "arch": opts.arch, "resolution": resolution, "epochs": opts.epochs, "batch": opts.batch,
        "tile": ds["opts"]["tile"], "overlap": ds["opts"]["overlap"], "classes": classes,
        "metrics": {"map50": metrics["map50"], "map50_95": metrics["map50_95"], "per_class": by_class(&metrics["per_class"]),
                    "best_epoch": metrics["best_epoch"], "test": test},
        "start_from": opts.start.as_ref().and_then(|p| p.file_name()).map_or("coco".into(), |n| n.to_string_lossy().into_owned()),
        "project": project, "trained_at": format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}Z"),
        "dataset": {"tiles": ds["stats"]["tiles"], "per_class": ds["stats"]["per_class"], "version": ds["version"]}, "app_version": APP_VERSION.lock().unwrap().clone(),
    });
    let path = unique(&models.join(dir_name(project)), &format!("{y:04}{mo:02}{d:02}-{h:02}{mi:02}"));
    write_model(&path, onnx, weights, &meta)?;
    Ok(path)
}

/// After a successful run the weights live in the `.rsmodel`: drop the ~1.5 GB of checkpoints,
/// keep `train.log`, `metrics.csv`, `metrics.json`.
fn clean_run(out: &Path) {
    for e in fs::read_dir(out).into_iter().flatten().flatten() {
        let p = e.path();
        if matches!(p.extension().and_then(OsStr::to_str), Some("pth" | "ckpt" | "onnx")) {
            let _ = fs::remove_file(&p);
        } else if p.file_name() == Some(OsStr::new("export")) {
            let _ = fs::remove_dir_all(&p);
        }
    }
}

/// `.rsmodel` = zip of `meta.json` + `model.onnx` (+ `weights.pth`, the PyTorch weights to start
/// later training from), written via a temp file so a crash never leaves half a model.
pub fn write_model(path: &Path, onnx: &Path, weights: Option<&Path>, meta: &Value) -> io::Result<()> {
    fs::create_dir_all(path.parent().unwrap_or(Path::new(".")))?;
    let tmp = path.with_extension("rsmodel.part");
    let mut z = zip::ZipWriter::new(fs::File::create(&tmp)?);
    let o = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored).large_file(true);
    z.start_file("meta.json", o).map_err(io::Error::other)?;
    z.write_all(&serde_json::to_vec_pretty(meta)?)?;
    z.start_file("model.onnx", o).map_err(io::Error::other)?;
    io::copy(&mut fs::File::open(onnx)?, &mut z)?;
    if let Some(w) = weights {
        z.start_file(WEIGHTS, o).map_err(io::Error::other)?;
        io::copy(&mut fs::File::open(w)?, &mut z)?;
    }
    z.finish().map_err(io::Error::other)?;
    fs::rename(&tmp, path)
}

/// `meta.json` of a `.rsmodel`.
pub fn read_meta(file: &Path) -> io::Result<Value> {
    let mut z = zip::ZipArchive::new(fs::File::open(file)?).map_err(io::Error::other)?;
    let mut s = String::new();
    z.by_name("meta.json").map_err(io::Error::other)?.read_to_string(&mut s)?;
    let meta: Value = serde_json::from_str(&s)?;
    if meta["format"] != 1 || z.by_name("model.onnx").is_err() {
        return Err(io::Error::new(io::ErrorKind::InvalidData, format!("{}: not a Rawsight model", file.display())));
    }
    Ok(meta)
}

/// Copy a `.rsmodel` (e.g. trained on another machine) into `models_dir()/<project>/`: the
/// project it was trained for, or `to` (another project with the same class ids).
pub fn import_model(path: &Path, to: Option<&str>) -> io::Result<PathBuf> {
    import_into(&models_dir(), path, to)
}

fn import_into(models: &Path, path: &Path, to: Option<&str>) -> io::Result<PathBuf> {
    let meta = read_meta(path)?;
    let stem = path.file_stem().and_then(OsStr::to_str).unwrap_or("model");
    let dest = unique(&models.join(dir_name(to.unwrap_or(meta["project"].as_str().unwrap_or_default()))), stem);
    fs::create_dir_all(dest.parent().unwrap())?;
    fs::copy(path, &dest)?;
    Ok(dest)
}

/// Models of a project, newest first.
pub fn list_models(project: &str) -> Vec<PathBuf> {
    list_in(&models_dir(), project)
}

fn list_in(models: &Path, project: &str) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = fs::read_dir(models.join(dir_name(project)))
        .into_iter()
        .flatten()
        .filter_map(|e| Some(e.ok()?.path()))
        .filter(|p| is_model(p))
        .collect();
    v.sort_by(|a, b| b.cmp(a)); // names are timestamps
    v
}

/// Project name as a folder name on macOS and Windows.
pub fn dir_name(project: &str) -> String {
    let s: String = project.chars().map(|c| if c.is_control() || r#"<>:"/\|?*"#.contains(c) { '_' } else { c }).collect();
    let s = s.trim_end_matches(['.', ' ']).trim();
    if s.is_empty() { "default".into() } else { s.into() }
}

/// `<dir>/<stem>.rsmodel`, or `<stem>-2…` if taken.
fn unique(dir: &Path, stem: &str) -> PathBuf {
    let mut p = dir.join(format!("{stem}.rsmodel"));
    let mut n = 2;
    while p.exists() {
        p = dir.join(format!("{stem}-{n}.rsmodel"));
        n += 1;
    }
    p
}

fn now_secs() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

/// UTC (year, month, day, hour, minute, second) of a Unix time (Hinnant's civil_from_days).
fn civil(secs: i64) -> (i64, u32, u32, u32, u32, u32) {
    let (days, rem) = (secs.div_euclid(86400), secs.rem_euclid(86400) as u32);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d, rem / 3600, rem % 3600 / 60, rem % 60)
}

fn sha256_hex(b: &[u8]) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(b).iter().map(|x| format!("{x:02x}")).collect()
}

/// The env was moved (the app's folder was renamed from P1Viewer): point it at itself again.
/// uv's Python alias (`python/cpython-3.12-…` on macOS / Linux), `venv/bin/python` and
/// `venv/pyvenv.cfg` hold absolute paths into the old place.
pub fn relink(env: &Path) {
    let moved = |p: &str| p.split_once("/ai-env/").or_else(|| p.split_once("\\ai-env\\")).map(|(_, rest)| env.join(rest)).filter(|n| n.exists());
    #[cfg(unix)]
    {
        let fix = |link: &Path| {
            if let (Ok(t), false) = (fs::read_link(link), link.exists()) {
                if let Some(n) = moved(&t.to_string_lossy()) {
                    let _ = fs::remove_file(link);
                    let _ = std::os::unix::fs::symlink(n, link);
                }
            }
        };
        // the alias first: the venv's paths go through it
        for e in fs::read_dir(env.join("python")).into_iter().flatten().flatten() {
            fix(&e.path());
        }
        fix(&env.join("venv/bin/python"));
    }
    let cfg = env.join("venv/pyvenv.cfg");
    if let Ok(s) = fs::read_to_string(&cfg) {
        let fixed: String = s
            .lines()
            .map(|l| match l.split_once(" = ") {
                Some(("home", h)) if !Path::new(h).exists() => moved(h).map_or(l.to_string(), |n| format!("home = {}", n.display())),
                _ => l.to_string(),
            })
            .map(|l| l + "\n")
            .collect();
        if fixed != s {
            let _ = fs::write(&cfg, fixed);
        }
    }
}

/// A model file: `.rsmodel`, or `.p1model` from before the app was renamed.
pub fn is_model(p: &Path) -> bool {
    p.extension().is_some_and(|e| MODEL_EXTS.iter().any(|x| e.eq_ignore_ascii_case(x)))
}

/// Model and training-set file extensions (new first; the old names still open).
pub const MODEL_EXTS: [&str; 2] = ["rsmodel", "p1model"];
pub const DATASET_EXTS: [&str; 2] = ["rsdataset", "p1dataset"];

fn venv_python(env: &Path) -> PathBuf {
    env.join(if cfg!(windows) { "venv/Scripts/python.exe" } else { "venv/bin/python" })
}

fn python(env: &Path) -> Command {
    let mut c = command(venv_python(env));
    c.env("RF_HOME", env.join("weights"))
        .env("PYTORCH_ENABLE_MPS_FALLBACK", "1")
        .env("PYTHONNOUSERSITE", "1")
        .env("PYTHONUTF8", "1");
    c
}

/// A child process that never flashes a console window on Windows.
fn command(program: impl AsRef<OsStr>) -> Command {
    #[allow(unused_mut)]
    let mut c = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    c
}

/// Run to completion, feeding stdout+stderr lines to `on_line`; kill on `cancel`.
fn run(c: &mut Command, cancel: &AtomicBool, on_line: &mut dyn FnMut(&str)) -> io::Result<()> {
    let mut child = c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()
        .map_err(|e| io::Error::new(e.kind(), format!("{:?}: {e}", c.get_program())))?;
    let (tx, rx) = mpsc::channel();
    let pipes: [Box<dyn Read + Send>; 2] = [Box::new(child.stdout.take().unwrap()), Box::new(child.stderr.take().unwrap())];
    for p in pipes {
        let tx = tx.clone();
        std::thread::spawn(move || BufReader::new(p).lines().map_while(Result::ok).for_each(|l| drop(tx.send(l))));
    }
    drop(tx);
    let mut tail = Vec::new();
    loop {
        if cancel.load(Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::Error::new(io::ErrorKind::Interrupted, CANCELLED));
        }
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(l) => {
                on_line(&l);
                tail.push(l);
                if tail.len() > 20 {
                    tail.remove(0);
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    let st = child.wait()?;
    if st.success() { Ok(()) } else { Err(io::Error::other(format!("{:?} failed ({st}):\n{}", c.get_program(), tail.join("\n")))) }
}
