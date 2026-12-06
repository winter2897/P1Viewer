//! Memory probe for the full-RAW path: decode_raw -> gpu::upload -> paint
//! (real egui paint callback, offscreen) -> gpu::release. Prints process RSS
//! and macOS `footprint` (total + top categories) after each step.
//!
//!   cargo run -p pipeline --example mem_probe --release [-- file.IIQ]
//!   NOWARM=1 ... skips gpu::warmup (to see the cold first upload/paint)
//!
//! Findings (M4 Max, macOS 26): `(unmapped) (graphics)` = GPU memory; Metal frees
//! it ~2 s late, hence the "+ 2 s" rows. Any rendering adds ~340 MB of transient
//! driver memory (also with no image at all). `Malloc Large` after the decoded
//! image is dropped is libmalloc's large-block cache (reused, not a leak); launch
//! with `MallocLargeCache=0` to have it returned to the OS.

use egui_wgpu::wgpu;
use pipeline::gpu::{self, ImageId, View};
use std::time::{Duration, Instant};

const DEFAULT: &str = "/Users/haiquan/UDT/PhaseOne/P1/100PHASE/P0041706.IIQ";

fn report(step: &str) {
    let pid = std::process::id().to_string();
    let rss = std::process::Command::new("ps").args(["-o", "rss=", "-p", &pid]).output().unwrap();
    let rss_mb = String::from_utf8_lossy(&rss.stdout).trim().parse::<f64>().unwrap_or(0.0) / 1024.0;
    let fp = std::process::Command::new("footprint").arg(&pid).output().unwrap();
    let fp = String::from_utf8_lossy(&fp.stdout);
    let total = fp.lines().find_map(|l| l.split("Footprint:").nth(1)).map(|s| s.split('(').next().unwrap().trim().to_string()).unwrap_or_default();
    let top: Vec<String> = fp
        .lines()
        .skip_while(|l| !l.trim_start().starts_with("---"))
        .skip(1)
        .take(4)
        .map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            format!("{} {} {}", f.first().unwrap_or(&""), f.get(1).unwrap_or(&""), f[f.len().saturating_sub(2).max(8)..].join(" "))
        })
        .collect();
    println!("{step:<28} RSS {rss_mb:7.0} MB | footprint {total:>9} | {}", top.join(" ; "));
}

fn block_on<F: std::future::Future>(f: F) -> F::Output {
    let mut f = std::pin::pin!(f);
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    loop {
        if let std::task::Poll::Ready(v) = f.as_mut().poll(&mut cx) {
            return v;
        }
        std::thread::yield_now();
    }
}

struct Gfx {
    rs: egui_wgpu::RenderState,
    ctx: egui::Context,
    tview: wgpu::TextureView,
}

const PW: u32 = 3000;
const PH: u32 = 1900;

impl Gfx {
    /// One 1500x950 pt frame at 2x through the real egui callback path.
    /// Returns (CPU time incl. lock waits up to submit, time until the GPU finished it).
    fn frame(&self, id: ImageId, scale: f32) -> (Duration, Duration) {
        let t = Instant::now();
        let (device, queue) = (&self.rs.device, &self.rs.queue);
        let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1500.0, 950.0))), ..Default::default() };
        let out = self.ctx.run_ui(input, |ui| {
            gpu::paint(ui, ui.max_rect(), id, View { scale, offset: egui::Vec2::ZERO, quarter_turns: 0 }, &Default::default());
        });
        let prims = self.ctx.tessellate(out.shapes, 2.0);
        let sd = egui_wgpu::ScreenDescriptor { size_in_pixels: [PW, PH], pixels_per_point: 2.0 };
        let mut enc = device.create_command_encoder(&Default::default());
        let mut r = self.rs.renderer.write();
        let mut cmds = r.update_buffers(device, queue, &mut enc, &prims, &sd);
        drop(r);
        {
            let r = self.rs.renderer.read();
            let mut pass = enc
                .begin_render_pass(&wgpu::RenderPassDescriptor {
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &self.tview,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                    })],
                    ..Default::default()
                })
                .forget_lifetime();
            r.render(&mut pass, &prims, &sd);
        }
        cmds.push(enc.finish());
        let si = queue.submit(cmds);
        let cpu = t.elapsed();
        device.poll(wgpu::PollType::Wait { submission_index: Some(si), timeout: None }).unwrap();
        (cpu, t.elapsed())
    }

    fn upload(&self, id: u64, img: &iiq::Image) -> Duration {
        let t = Instant::now();
        gpu::upload(&self.rs, ImageId(id), img);
        self.rs.device.poll(wgpu::PollType::wait_indefinitely()).unwrap(); // GPU work (mips) done too
        t.elapsed()
    }

    /// Frames at 60 Hz on this thread while `work` runs on another; worst frame.
    fn frames_during(&self, id: ImageId, work: impl FnOnce() + Send) -> (Duration, Duration, usize) {
        let done = std::sync::atomic::AtomicBool::new(false);
        let (mut cpu, mut all, mut n) = (Duration::ZERO, Duration::ZERO, 0);
        std::thread::scope(|s| {
            s.spawn(|| {
                work();
                done.store(true, std::sync::atomic::Ordering::SeqCst);
            });
            while !done.load(std::sync::atomic::Ordering::SeqCst) {
                let t = Instant::now();
                let (c, a) = self.frame(id, 1.0);
                (cpu, all, n) = (cpu.max(c), all.max(a), n + 1);
                std::thread::sleep(Duration::from_micros(16_667).saturating_sub(t.elapsed()));
            }
        });
        (cpu, all, n)
    }
}

fn ms(d: Duration) -> String {
    format!("{:.0} ms", d.as_secs_f64() * 1e3)
}

fn main() {
    let path = std::env::args().nth(1).unwrap_or(DEFAULT.into());
    report("start");
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = block_on(instance.request_adapter(&Default::default())).unwrap();
    let mut limits = wgpu::Limits::default();
    limits.max_texture_dimension_2d = adapter.limits().max_texture_dimension_2d;
    let (device, queue) = block_on(adapter.request_device(&wgpu::DeviceDescriptor { required_limits: limits, ..Default::default() })).unwrap();
    let format = wgpu::TextureFormat::Bgra8Unorm;
    let renderer = egui_wgpu::Renderer::new(&device, format, Default::default());
    let rs = egui_wgpu::RenderState {
        adapter: adapter.clone(),
        available_adapters: vec![adapter],
        instance,
        device: device.clone(),
        queue: queue.clone(),
        target_format: format,
        renderer: std::sync::Arc::new(egui::mutex::RwLock::new(renderer)),
    };
    let t = Instant::now();
    gpu::init(&rs);
    println!("init: {}", ms(t.elapsed()));
    if std::env::var_os("NOWARM").is_none() {
        let t = Instant::now();
        gpu::warmup(&rs);
        println!("warmup: {}", ms(t.elapsed()));
    }
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d { width: PW, height: PH, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let g = Gfx { tview: target.create_view(&Default::default()), rs, ctx: egui::Context::default() };
    report("device ready");

    let t = Instant::now();
    let img = iiq::decode_raw(&path).expect("decode_raw");
    println!("decode {}x{}: {}", img.width, img.height, ms(t.elapsed()));
    let t = Instant::now();
    let half = iiq::decode_raw_half(&path).expect("decode_raw_half");
    println!("decode_half {}x{}: {}", half.width, half.height, ms(t.elapsed()));
    report("decoded");

    // --- one full RAW: cold upload, first paint, release.
    println!("upload #1 (cold, new texture): {}", ms(g.upload(1, &img)));
    let (c, a) = g.frame(ImageId(1), 0.12);
    println!("first paint: cpu {} / gpu done {}", ms(c), ms(a));
    report("uploaded");
    std::thread::sleep(Duration::from_secs(2));
    report("uploaded + 2 s");
    for scale in [1.0, 1.0, 0.12] {
        g.frame(ImageId(1), scale);
        let _ = gpu::histogram(&g.rs, ImageId(1));
    }
    std::thread::sleep(Duration::from_secs(2));
    report("painted + 2 s");
    gpu::release(&g.rs, ImageId(1));
    std::thread::sleep(Duration::from_secs(2));
    report("released (1 pooled) + 2 s");
    println!("upload #2 (pooled texture): {}", ms(g.upload(2, &img)));
    gpu::release(&g.rs, ImageId(2));
    gpu::trim(&g.rs);
    println!("upload #3 (new texture, warm): {}", ms(g.upload(3, &img)));
    gpu::release(&g.rs, ImageId(3));
    gpu::trim(&g.rs);
    std::thread::sleep(Duration::from_secs(2));
    report("released + trim + 2 s");

    // --- working set the app keeps: 2 full + 2 half.
    for (id, im) in [(10, &img), (11, &img), (20, &half), (21, &half)] {
        g.upload(id, im);
    }
    g.frame(ImageId(10), 1.0);
    std::thread::sleep(Duration::from_secs(2));
    report("2 full + 2 half live + 2 s");

    // --- frame times while a worker uploads (display 10; next RAW replaces 11).
    let mut base = (Duration::ZERO, Duration::ZERO);
    for _ in 0..30 {
        let (c, a) = g.frame(ImageId(10), 1.0);
        base = (base.0.max(c), base.1.max(a));
    }
    println!("idle frames: worst cpu {} / gpu done {}", ms(base.0), ms(base.1));
    gpu::release(&g.rs, ImageId(11));
    let (c, a, n) = g.frames_during(ImageId(10), || {
        println!("  bg upload (pooled): {}", ms(g.upload(12, &img)));
    });
    println!("frames during bg upload (pooled): {n}, worst cpu {} / gpu done {}", ms(c), ms(a));
    gpu::release(&g.rs, ImageId(12));
    gpu::trim(&g.rs);
    let (c, a, n) = g.frames_during(ImageId(10), || {
        println!("  bg upload (new texture): {}", ms(g.upload(13, &img)));
    });
    println!("frames during bg upload (new texture): {n}, worst cpu {} / gpu done {}", ms(c), ms(a));
    let (c, a, n) = g.frames_during(ImageId(10), || {
        let t = Instant::now();
        let im = iiq::decode_raw(&path).unwrap();
        println!("  bg decode: {}", ms(t.elapsed()));
        gpu::release(&g.rs, ImageId(13));
        println!("  bg upload (pooled): {}", ms(g.upload(14, &im)));
    });
    println!("frames during bg decode + upload: {n}, worst cpu {} / gpu done {}", ms(c), ms(a));
    drop(img);
    drop(half);

    for id in [10, 14, 20, 21] {
        gpu::release(&g.rs, ImageId(id));
    }
    std::thread::sleep(Duration::from_secs(2));
    report("all released (pooled) + 2 s");
    gpu::trim(&g.rs);
    std::thread::sleep(Duration::from_secs(2));
    report("trim + 2 s");
}
