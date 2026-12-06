//! Memory probe for the full-RAW path: decode_raw -> gpu::upload -> paint
//! (real egui paint callback, offscreen) -> gpu::release. Prints process RSS
//! and macOS `footprint` (total + top categories) after each step.
//!
//!   cargo run -p pipeline --example mem_probe --release [-- file.IIQ]
//!
//! Findings (M4 Max, macOS 26): `(unmapped) (graphics)` = GPU memory; Metal frees
//! it ~2 s late, hence the "+ 2 s" rows. Any rendering adds ~340 MB of transient
//! driver memory (also with no image at all). `Malloc Large` after the decoded
//! image is dropped is libmalloc's large-block cache (reused, not a leak); launch
//! with `MallocLargeCache=0` to have it returned to the OS.

use egui_wgpu::wgpu;
use pipeline::gpu::{self, ImageId, View};
use std::time::Instant;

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
    gpu::init(&rs);
    report("device ready");

    let t = Instant::now();
    let img = iiq::decode_raw(&path).expect("decode_raw");
    println!("decode {}x{}: {:?}", img.width, img.height, t.elapsed());
    report("decoded");

    let t = Instant::now();
    gpu::upload(&rs, ImageId(1), &img);
    println!("upload: {:?}", t.elapsed());
    report("uploaded");
    drop(img);
    report("source image dropped");
    std::thread::sleep(std::time::Duration::from_secs(2));
    report("uploaded + 2 s");

    // Paint a 1500x950 pt window at 2x through the real egui callback path.
    let ctx = egui::Context::default();
    let (pw, ph) = (3000u32, 1900u32);
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d { width: pw, height: ph, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let tview = target.create_view(&Default::default());
    for (i, scale) in [0.12f32, 1.0, 1.0, 0.12].into_iter().enumerate() {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1500.0, 950.0))),
            ..Default::default()
        };
        let out = ctx.run_ui(input, |ui| {
            let rect = ui.max_rect();
            gpu::paint(ui, rect, ImageId(1), View { scale, offset: egui::Vec2::ZERO, quarter_turns: 0 }, &Default::default());
        });
        let prims = ctx.tessellate(out.shapes, 2.0);
        let sd = egui_wgpu::ScreenDescriptor { size_in_pixels: [pw, ph], pixels_per_point: 2.0 };
        let mut enc = device.create_command_encoder(&Default::default());
        let mut r = rs.renderer.write();
        let mut cmds = r.update_buffers(&device, &queue, &mut enc, &prims, &sd);
        {
            let mut pass = enc
                .begin_render_pass(&wgpu::RenderPassDescriptor {
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &tview,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                    })],
                    ..Default::default()
                })
                .forget_lifetime();
            r.render(&mut pass, &prims, &sd);
        }
        drop(r);
        cmds.push(enc.finish());
        queue.submit(cmds);
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let _ = gpu::histogram(&rs, ImageId(1));
        if i == 1 {
            report("painted fit + 100%");
        }
    }
    report("painted x4 + histogram");
    std::thread::sleep(std::time::Duration::from_secs(2));
    report("painted + 2 s");

    gpu::release(&rs, ImageId(1));
    report("released");
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    report("released + poll");
    std::thread::sleep(std::time::Duration::from_secs(2));
    report("released + 2 s");
}
