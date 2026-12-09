//! Live GPU view: image texture + adjustments shader, drawn inside an egui
//! paint callback. Owner: pipeline session.
//!
//! Texture: `Rgb10a2Unorm` holding the sRGB-encoded pixels (10 bit/channel,
//! 4 B/px) + full mip chain: an 11664x8750 RAW is 408 MB + 136 MB mips = 544 MB.
//! Rgba16Unorm/Float would be 1.09 GB with mips (over budget) and 16-bit-norm
//! needs a device feature eframe doesn't request. The image is linearised in the
//! shader; mips are built in linear light.
//!
//! Requirements on the app: eframe's default device caps textures at 8192 px, so
//! create eframe with `wgpu_options: pipeline::gpu::wgpu_configuration()` (raises it
//! to the adapter max, 16384 on Apple GPUs). Larger images are halved to fit,
//! with a warning. Keep `multisampling: 0` and `depth_buffer: 0` (eframe defaults).

use crate::{
    color::{self, Params},
    Adjustments,
};
use egui_wgpu::{wgpu, CallbackResources, CallbackTrait, RenderState, ScreenDescriptor};
use std::{
    borrow::Cow,
    collections::HashMap,
    path::PathBuf,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
};

/// How the image sits in the canvas rect. The app owns zoom/pan; this only draws.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    /// Screen points per image pixel (1.0 = 100%).
    pub scale: f32,
    /// Image centre relative to canvas centre, in screen points.
    pub offset: egui::Vec2,
    /// Clockwise quarter turns, 0..=3 (display rotation, not an adjustment).
    pub quarter_turns: u8,
}

/// Screen <-> image mapping, shared with `paint` so overlays line up exactly.
/// `size` is the displayed image's pixel size: `pipeline::output_size(w, h, adj)`
/// (= `(w, h)` while editing a crop with `adj.crop = None`). "uv" is normalised
/// 0..=1 across that displayed image, before quarter turns.
///
/// Crop editing: `Adjustments::crop` is defined in the post-straighten/perspective
/// frame, which is exactly what `paint` shows when `crop` is None. So with
/// `crop: None`, crop coords == `screen_to_uv` / `uv_to_screen` coords (identity;
/// these helpers only add the view transform and quarter turns). With a crop set,
/// uv covers the crop: crop coord = x0 + u * (x1 - x0), likewise for y.
impl View {
    /// Screen-space rect the image occupies inside canvas `rect` (rotated size).
    pub fn image_rect(&self, rect: egui::Rect, size: (u32, u32)) -> egui::Rect {
        let mut s = egui::vec2(size.0 as f32, size.1 as f32) * self.scale;
        if self.quarter_turns % 2 == 1 {
            s = egui::vec2(s.y, s.x);
        }
        egui::Rect::from_center_size(rect.center() + self.offset, s)
    }

    /// Screen point -> image uv (may fall outside 0..=1).
    pub fn screen_to_uv(&self, rect: egui::Rect, size: (u32, u32), p: egui::Pos2) -> egui::Pos2 {
        let r = self.image_rect(rect, size);
        let (mut u, mut v) = ((p.x - r.min.x) / r.width(), (p.y - r.min.y) / r.height());
        for _ in 0..self.quarter_turns % 4 {
            (u, v) = (v, 1.0 - u); // undo one clockwise turn
        }
        egui::pos2(u, v)
    }

    /// Image uv -> screen point.
    pub fn uv_to_screen(&self, rect: egui::Rect, size: (u32, u32), uv: egui::Pos2) -> egui::Pos2 {
        let r = self.image_rect(rect, size);
        let (mut u, mut v) = (uv.x, uv.y);
        for _ in 0..self.quarter_turns % 4 {
            (u, v) = (1.0 - v, u); // one clockwise turn
        }
        r.min + egui::vec2(u * r.width(), v * r.height())
    }
}

/// Handle to one uploaded image on the GPU. Cheap to clone.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ImageId(pub u64);

const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgb10a2Unorm;
/// Long edge of the CPU proxy kept for `histogram`.
const PROXY_EDGE: u32 = 256;
/// Zoom (screen px per source px) at which sampling switches to nearest.
const NEAREST_FROM: f32 = 2.0;

/// wgpu backends to try: `WGPU_BACKEND` when set; on Windows DX12 (GL as fallback)
/// rather than Vulkan, whose Intel UHD 620 driver crashes running our shader;
/// elsewhere egui-wgpu's default.
pub fn backends() -> wgpu::Backends {
    wgpu::Backends::from_env().unwrap_or(if cfg!(windows) {
        wgpu::Backends::DX12 | wgpu::Backends::GL
    } else {
        wgpu::Backends::PRIMARY | wgpu::Backends::GL
    })
}

/// eframe wgpu options with the texture-size limit raised to what the adapter
/// supports (needed for full-res RAW). Use as `NativeOptions::wgpu_options`.
pub fn wgpu_configuration() -> egui_wgpu::WgpuConfiguration {
    let mut c = egui_wgpu::WgpuConfiguration::default();
    if let egui_wgpu::WgpuSetup::CreateNew(s) = &mut c.wgpu_setup {
        s.instance_descriptor.backends = backends();
        let base = s.device_descriptor.clone();
        s.device_descriptor = Arc::new(move |adapter| {
            let mut d = base(adapter);
            d.required_limits.max_texture_dimension_2d = adapter.limits().max_texture_dimension_2d;
            // One staging buffer per image: a copy covering the whole level spares
            // wgpu a zero-fill of it first (~25 ms of GPU for a full RAW).
            d.required_limits.max_buffer_size = adapter.limits().max_buffer_size;
            d
        });
    }
    c
}

/// Call once after eframe starts (`cc.wgpu_render_state`).
pub fn init(rs: &RenderState) {
    with_gpu(rs, |_| ());
}

/// An image packed for the GPU by `prepare`, being turned into a texture by
/// `commit`. Holds the pixels in GPU staging buffers (4 B/px, each freed once
/// copied) plus the histogram proxy; the source `iiq::Image` can be dropped.
/// Dropping it mid-commit frees everything; `id` is then never shown.
pub struct Prepared {
    /// Original size (geometry uses the aspect ratio of this).
    w: u32,
    h: u32,
    /// Texture size (the original, halved if over the device limit).
    tw: u32,
    th: u32,
    pitch: u32,
    /// Staging buffer, first row, rows; popped as they are copied.
    bands: std::collections::VecDeque<(wgpu::Buffer, u32, u32)>,
    proxy: iiq::Image,
    tex: Option<wgpu::Texture>,
    scratch: Option<wgpu::Texture>,
    /// Next mip band to build: level, first row.
    mip: (u32, u32),
    done: bool,
}

/// Any thread: packs `img` straight into mapped staging buffers (~15 ms for a
/// full RAW). Only allocates; never submits or polls, so it cannot race the UI
/// thread (wgpu's `Surface::configure` fails if another thread submits meanwhile).
pub fn prepare(rs: &RenderState, img: &iiq::Image) -> Prepared {
    prepare_on(&rs.device, img)
}

/// UI thread only (the thread that renders and configures the surface). Does the
/// next slice of turning `p` into the drawable image `id` (one submit, a few ms of
/// CPU and <= ~8 ms of GPU) and returns true once `id` is drawable (it replaces any
/// image there). Call once per frame, requesting a repaint, until it returns true;
/// a full RAW takes ~6 calls. Calls after that do nothing and return true.
pub fn commit(rs: &RenderState, id: ImageId, p: &mut Prepared) -> bool {
    if p.done {
        return true;
    }
    let up = with_gpu(rs, |g| g.up.clone());
    let Some(new) = up.step(&rs.device, &rs.queue, p) else { return false };
    with_gpu(rs, |g| g.insert(id, new));
    true
}

/// `prepare` + `commit` until done, all at once. UI thread only, since it submits.
/// 11664x8750 fits one Metal texture.
pub fn upload(rs: &RenderState, id: ImageId, img: &iiq::Image) {
    let mut p = prepare(rs, img);
    while !commit(rs, id, &mut p) {}
}

/// GPU work per `commit` call, in bytes written to the texture. Mip bytes count
/// MIP_WEIGHT times (first touch + wgpu's zero-fill of each banded level).
const STEP_BYTES: u64 = 96 << 20;
const MIP_WEIGHT: u32 = 4;
/// Rows packed per rayon task (each maps its own range: wgpu's mapped views
/// can't be shared across threads).
const TASK_BYTES: u64 = 16 << 20;

fn prepare_on(device: &wgpu::Device, img: &iiq::Image) -> Prepared {
    use rayon::prelude::*;
    let src = fit(img, device.limits().max_texture_dimension_2d);
    let (tw, th) = (src.width.max(1), src.height.max(1));
    let pitch = (tw * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    // As few buffers as the device allows (one with `wgpu_configuration`).
    let rows = (device.limits().max_buffer_size / pitch as u64).clamp(1, th as u64) as u32;
    let bands: std::collections::VecDeque<_> = (0..th)
        .step_by(rows as usize)
        .map(|y0| {
            let n = rows.min(th - y0);
            let buf = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("image staging"),
                size: pitch as u64 * n as u64,
                usage: wgpu::BufferUsages::MAP_WRITE | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: true,
            });
            (buf, y0, n)
        })
        .collect();
    let task = (TASK_BYTES / pitch as u64).max(1) as u32;
    let tasks: Vec<_> = bands.iter().flat_map(|(buf, y0, n)| (0..*n).step_by(task as usize).map(move |r| (buf, y0 + r, task.min(n - r), r))).collect();
    tasks.into_par_iter().for_each(|(buf, y, n, r)| {
        let at = r as u64 * pitch as u64;
        let mut view = buf.slice(at..at + n as u64 * pitch as u64).get_mapped_range_mut().expect("mapped at creation");
        pack_rows(&src, y, n, pitch as usize, view.slice(..));
    });
    for (buf, ..) in &bands {
        buf.unmap();
    }
    Prepared {
        w: img.width,
        h: img.height,
        tw,
        th,
        pitch,
        bands,
        proxy: crate::proxy(img, PROXY_EDGE),
        tex: None,
        scratch: None,
        mip: (1, 0),
        done: false,
    }
}

/// Free GPU memory for `id` (destroyed now, not when wgpu next triages).
/// ponytail: no texture pool; reusing a released texture measured no faster
/// (65-78 ms either way) and kept 544 MB per pooled full RAW. See git 6893a90.
pub fn release(rs: &RenderState, id: ImageId) {
    if let Some(img) = with_gpu(rs, |g| g.images.remove(&id)) {
        img.tex.destroy();
    }
    let _ = rs.device.poll(wgpu::PollType::Poll);
}

fn fit(img: &iiq::Image, max: u32) -> Cow<'_, iiq::Image> {
    let mut src = Cow::Borrowed(img);
    while src.width > max || src.height > max {
        eprintln!("pipeline::gpu: {}x{} exceeds the device texture limit {max}; halving (use gpu::wgpu_configuration())", src.width, src.height);
        src = Cow::Owned(crate::half(&src));
    }
    src
}

/// Draw `id` into `rect` with `view` and `adj`.
pub fn paint(ui: &mut egui::Ui, rect: egui::Rect, id: ImageId, view: View, adj: &Adjustments) {
    let cb = Cb { d: Draw { id, rect, view, adj: adj.clone() }, slot: AtomicUsize::new(usize::MAX) };
    ui.painter().add(egui_wgpu::Callback::new_paint_callback(rect, cb));
}

/// RGB histogram (256 bins x 3) of what is currently displayed for `id`
/// (CPU, ~0.5 ms, on a ≤256 px proxy with the adjustments last painted for `id`).
pub fn histogram(rs: &RenderState, id: ImageId) -> Option<[[u32; 256]; 3]> {
    // Small private pool: waiting on the global pool (all P+E cores) from the UI
    // thread gave 50 ms frame spikes on M4 Max; 4 threads stay at vsync.
    static POOL: std::sync::OnceLock<Option<rayon::ThreadPool>> = std::sync::OnceLock::new();
    let (proxy, adj) = {
        let r = rs.renderer.read();
        let img = r.callback_resources.get::<Gpu>()?.images.get(&id)?;
        (img.proxy.clone(), img.last.clone().unwrap_or_default())
    };
    let run = || crate::histogram_cpu(&proxy, &adj);
    Some(match POOL.get_or_init(|| rayon::ThreadPoolBuilder::new().num_threads(4).build().ok()) {
        Some(p) => p.install(run),
        None => run(),
    })
}

fn with_gpu<R>(rs: &RenderState, f: impl FnOnce(&mut Gpu) -> R) -> R {
    let mut r = rs.renderer.write();
    let res = &mut r.callback_resources;
    if res.get::<Gpu>().is_none() {
        res.insert(Gpu::new(&rs.device, rs.target_format));
    }
    f(res.get_mut::<Gpu>().unwrap())
}

// ---------------------------------------------------------------------------

struct Draw {
    id: ImageId,
    rect: egui::Rect,
    view: View,
    adj: Adjustments,
}

struct Cb {
    d: Draw,
    slot: AtomicUsize,
}

impl CallbackTrait for Cb {
    fn prepare(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        sd: &ScreenDescriptor,
        _enc: &mut wgpu::CommandEncoder,
        res: &mut CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        if let Some(g) = res.get_mut::<Gpu>() {
            let screen = egui::vec2(sd.size_in_pixels[0] as f32, sd.size_in_pixels[1] as f32) / sd.pixels_per_point;
            if let Some(s) = g.prepare(device, queue, screen, &self.d) {
                self.slot.store(s, Ordering::Relaxed);
            }
        }
        Vec::new()
    }

    fn finish_prepare(&self, _: &wgpu::Device, _: &wgpu::Queue, _: &mut wgpu::CommandEncoder, res: &mut CallbackResources) -> Vec<wgpu::CommandBuffer> {
        if let Some(g) = res.get_mut::<Gpu>() {
            g.next = 0; // all prepares of this frame are done; slots are reused next frame
        }
        Vec::new()
    }

    fn paint(&self, info: egui::PaintCallbackInfo, pass: &mut wgpu::RenderPass<'static>, res: &CallbackResources) {
        let slot = self.slot.load(Ordering::Relaxed);
        if let (Some(g), true) = (res.get::<Gpu>(), slot != usize::MAX) {
            g.draw(pass, slot, &self.d, &info);
        }
    }
}

/// Uploaded .cube: size, domain min/max, bind group. None = failed to load.
type GpuLut = Option<(u32, [f32; 3], [f32; 3], wgpu::BindGroup)>;

struct Slot {
    ubuf: wgpu::Buffer,
    cbuf: wgpu::Buffer,
    bg: wgpu::BindGroup,
    lut: Option<PathBuf>,
}

struct Img {
    /// Original size (geometry uses the aspect ratio of this).
    w: u32,
    h: u32,
    bg: wgpu::BindGroup,
    tex: wgpu::Texture,
    proxy: iiq::Image,
    last: Option<Adjustments>,
}

/// What an upload needs, cloned out of the lock (wgpu handles are Arcs).
#[derive(Clone)]
struct Uploader {
    mip_pipeline: wgpu::RenderPipeline,
    bgl_img: wgpu::BindGroupLayout,
    bgl_mip: wgpu::BindGroupLayout,
    s_lin: wgpu::Sampler,
    s_near: wgpu::Sampler,
}

pub(crate) struct Gpu {
    pipeline: wgpu::RenderPipeline,
    up: Uploader,
    bgl_frame: wgpu::BindGroupLayout,
    bgl_lut: wgpu::BindGroupLayout,
    no_lut: wgpu::BindGroup,
    luts: HashMap<PathBuf, GpuLut>,
    slots: Vec<Slot>,
    next: usize,
    images: HashMap<ImageId, Img>,
    srgb_target: bool,
}

fn shader_source() -> String {
    color::wgsl_prelude() + include_str!("shader.wgsl")
}

fn storage_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Storage { read_only: true }, has_dynamic_offset: false, min_binding_size: None },
        count: None,
    }
}

fn texture_entry(binding: u32, filterable: bool) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            multisampled: false,
            sample_type: wgpu::TextureSampleType::Float { filterable },
            view_dimension: wgpu::TextureViewDimension::D2,
        },
        count: None,
    }
}

fn make_pipeline(device: &wgpu::Device, module: &wgpu::ShaderModule, layouts: &[&wgpu::BindGroupLayout], vs: &str, fs: &str, format: wgpu::TextureFormat, topology: wgpu::PrimitiveTopology) -> wgpu::RenderPipeline {
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: None,
        bind_group_layouts: &layouts.iter().map(|l| Some(*l)).collect::<Vec<_>>(),
        immediate_size: 0,
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(fs),
        layout: Some(&layout),
        vertex: wgpu::VertexState { module, entry_point: Some(vs), buffers: &[], compilation_options: Default::default() },
        primitive: wgpu::PrimitiveState { topology, ..Default::default() },
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module,
            entry_point: Some(fs),
            targets: &[Some(wgpu::ColorTargetState { format, blend: None, write_mask: wgpu::ColorWrites::ALL })],
            compilation_options: Default::default(),
        }),
        multiview_mask: None,
        cache: None,
    })
}

fn buffer(device: &wgpu::Device, size: u64, usage: wgpu::BufferUsages) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor { label: None, size, usage: usage | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false })
}

fn f32_bytes(v: &[f32]) -> Vec<u8> {
    v.iter().flat_map(|f| f.to_le_bytes()).collect()
}

const UNIFORM_WORDS: usize = 4 * 15 + 4;

impl Gpu {
    pub(crate) fn new(device: &wgpu::Device, target: wgpu::TextureFormat) -> Gpu {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("pipeline"),
            source: wgpu::ShaderSource::Wgsl(Cow::Owned(shader_source())),
        });
        let bgl = |entries: &[wgpu::BindGroupLayoutEntry]| device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: None, entries });
        let bgl_frame = bgl(&[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
                count: None,
            },
            storage_entry(1),
        ]);
        let sampler_entry = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        };
        let bgl_img = bgl(&[texture_entry(0, true), sampler_entry(1), sampler_entry(2)]);
        let bgl_lut = bgl(&[storage_entry(0)]);
        let bgl_mip = bgl(&[
            texture_entry(0, false),
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
                count: None,
            },
        ]);
        let strip = wgpu::PrimitiveTopology::TriangleStrip;
        let pipeline = make_pipeline(device, &module, &[&bgl_frame, &bgl_img, &bgl_lut], "vs_main", "fs_main", target, strip);
        let mip_pipeline = make_pipeline(device, &module, &[&bgl_mip], "vs_full", "fs_mip", FORMAT, wgpu::PrimitiveTopology::TriangleList);
        let sampler = |mag| {
            device.create_sampler(&wgpu::SamplerDescriptor {
                mag_filter: mag,
                min_filter: wgpu::FilterMode::Linear,
                mipmap_filter: wgpu::MipmapFilterMode::Linear,
                ..Default::default()
            })
        };
        let dummy = buffer(device, 16, wgpu::BufferUsages::STORAGE);
        let no_lut = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &bgl_lut,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: dummy.as_entire_binding() }],
        });
        Gpu {
            pipeline,
            up: Uploader { mip_pipeline, bgl_img, bgl_mip, s_lin: sampler(wgpu::FilterMode::Linear), s_near: sampler(wgpu::FilterMode::Nearest) },
            bgl_frame,
            bgl_lut,
            no_lut,
            luts: HashMap::new(),
            slots: Vec::new(),
            next: 0,
            images: HashMap::new(),
            srgb_target: target.is_srgb(),
        }
    }

}

impl Uploader {
    /// Records and submits the next ~STEP_BYTES of `p`'s upload (copies, then
    /// mips level by level in BAND-row bands); the finished image once all is done.
    fn step(&self, device: &wgpu::Device, queue: &wgpu::Queue, p: &mut Prepared) -> Option<Img> {
        const BAND: u32 = 512;
        let (w, h) = (p.tw, p.th);
        let mips = 32 - w.max(h).leading_zeros();
        let tex = p
            .tex
            .get_or_insert_with(|| {
                device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("image"),
                    size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                    mip_level_count: mips,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: FORMAT,
                    // No RENDER_ATTACHMENT: on Metal it made this texture ~1.6x larger
                    // (919 vs 544 MB for a full RAW). Mips are rendered to a scratch band instead.
                    usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                    view_formats: &[],
                })
            })
            .clone();
        let mut enc = device.create_command_encoder(&Default::default());
        let mut budget = STEP_BYTES as i64;
        while budget > 0 {
            if let Some((buf, y0, n)) = p.bands.pop_front() {
                enc.copy_buffer_to_texture(
                    wgpu::TexelCopyBufferInfo { buffer: &buf, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(p.pitch), rows_per_image: None } },
                    wgpu::TexelCopyTextureInfo { texture: &tex, mip_level: 0, origin: wgpu::Origin3d { x: 0, y: y0, z: 0 }, aspect: wgpu::TextureAspect::All },
                    wgpu::Extent3d { width: w, height: n, depth_or_array_layers: 1 },
                );
                budget -= (w * n * 4) as i64;
                continue;
            }
            let (l, y0) = p.mip;
            if l >= mips {
                break;
            }
            let scratch = p.scratch.get_or_insert_with(|| {
                device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("mip band"),
                    size: wgpu::Extent3d { width: (w / 2).max(1), height: BAND.min((h / 2).max(1)), depth_or_array_layers: 1 },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: FORMAT,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                    view_formats: &[],
                })
            });
            let src = tex.create_view(&wgpu::TextureViewDescriptor { base_mip_level: l - 1, mip_level_count: Some(1), ..Default::default() });
            let (lw, lh) = ((w >> l).max(1), (h >> l).max(1));
            let bh = BAND.min(lh - y0);
            let ub = buffer(device, 16, wgpu::BufferUsages::UNIFORM);
            queue.write_buffer(&ub, 0, &[y0.to_le_bytes(), [0; 4], [0; 4], [0; 4]].concat());
            let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: &self.bgl_mip,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&src) },
                    wgpu::BindGroupEntry { binding: 1, resource: ub.as_entire_binding() },
                ],
            });
            {
                let sview = scratch.create_view(&Default::default());
                let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &sview,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                    })],
                    ..Default::default()
                });
                pass.set_viewport(0.0, 0.0, lw as f32, bh as f32, 0.0, 1.0);
                pass.set_pipeline(&self.mip_pipeline);
                pass.set_bind_group(0, &bg, &[]);
                pass.draw(0..3, 0..1);
            }
            enc.copy_texture_to_texture(
                scratch.as_image_copy(),
                wgpu::TexelCopyTextureInfo { texture: &tex, mip_level: l, origin: wgpu::Origin3d { x: 0, y: y0, z: 0 }, aspect: wgpu::TextureAspect::All },
                wgpu::Extent3d { width: lw, height: bh, depth_or_array_layers: 1 },
            );
            budget -= (lw * bh * 4 * MIP_WEIGHT) as i64;
            p.mip = if y0 + BAND < lh { (l, y0 + BAND) } else { (l + 1, 0) };
        }
        queue.submit([enc.finish()]);
        if !p.bands.is_empty() || p.mip.0 < mips {
            return None;
        }

        p.done = true;
        p.scratch = None;
        let view = tex.create_view(&Default::default());
        let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &self.bgl_img,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.s_lin) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&self.s_near) },
            ],
        });
        Some(Img { w: p.w, h: p.h, bg, tex: p.tex.take()?, proxy: p.proxy.clone(), last: None })
    }
}

impl Gpu {
    /// Single-threaded upload (tests): same steps as `gpu::upload`.
    #[cfg(test)]
    pub(crate) fn upload(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, id: ImageId, img: &iiq::Image) {
        let mut p = prepare_on(device, img);
        let new = loop {
            if let Some(new) = self.up.step(device, queue, &mut p) {
                break new;
            }
        };
        self.insert(id, new);
    }

    fn insert(&mut self, id: ImageId, img: Img) {
        if let Some(old) = self.images.insert(id, img) {
            old.tex.destroy();
        }
    }

    fn lut(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, path: &std::path::Path) -> Option<&(u32, [f32; 3], [f32; 3], wgpu::BindGroup)> {
        let bgl = &self.bgl_lut;
        self.luts
            .entry(path.to_path_buf())
            .or_insert_with(|| match color::cube_cached(path) {
                Err(e) => {
                    eprintln!("pipeline::gpu: LUT ignored: {e}");
                    None
                }
                Ok(c) => {
                    let flat: Vec<f32> = c.data.iter().flatten().copied().collect();
                    let buf = buffer(device, flat.len() as u64 * 4, wgpu::BufferUsages::STORAGE);
                    queue.write_buffer(&buf, 0, &f32_bytes(&flat));
                    let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: None,
                        layout: bgl,
                        entries: &[wgpu::BindGroupEntry { binding: 0, resource: buf.as_entire_binding() }],
                    });
                    Some((c.size as u32, c.domain_min, c.domain_max, bg))
                }
            })
            .as_ref()
    }

    /// Writes this draw's uniforms into a per-frame slot; returns the slot index.
    fn prepare(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, screen: egui::Vec2, d: &Draw) -> Option<usize> {
        let (iw, ih) = {
            let img = self.images.get_mut(&d.id)?;
            img.last = Some(d.adj.clone());
            (img.w, img.h)
        };
        let p = Params::new(&d.adj, iw, ih);
        let size = crate::output_size(iw, ih, &d.adj);
        let r = d.view.image_rect(d.rect, size);
        let mut quad = [0f32; 16];
        for (k, pt) in [r.left_top(), r.right_top(), r.left_bottom(), r.right_bottom()].into_iter().enumerate() {
            let uv = d.view.screen_to_uv(d.rect, size, pt);
            quad[k * 4..k * 4 + 4].copy_from_slice(&[pt.x / screen.x * 2.0 - 1.0, 1.0 - pt.y / screen.y * 2.0, uv.x, uv.y]);
        }

        let curve = color::curve_table(&d.adj.curves);
        let lut = d.adj.lut.clone().filter(|path| self.lut(device, queue, path).is_some());
        let (n, dmin, dmax) = match lut.as_ref().and_then(|k| self.luts[k].as_ref()) {
            Some((n, a, b, _)) => (*n, *a, *b),
            None => (0, [0.0; 3], [1.0; 3]),
        };
        let mut u = Vec::with_capacity(UNIFORM_WORDS);
        u.extend_from_slice(&quad);
        u.extend_from_slice(&[p.gain[0], p.gain[1], p.gain[2], p.contrast]);
        u.extend_from_slice(&[p.shadows, p.highlights, p.gamma, p.lut_strength]);
        for r in p.mat.iter().chain(p.geom.iter()) {
            u.extend_from_slice(&[r[0], r[1], r[2], 0.0]);
        }
        u.extend_from_slice(&[dmin[0], dmin[1], dmin[2], 0.0, dmax[0], dmax[1], dmax[2], 0.0]);
        let mut bytes = f32_bytes(&u);
        let nearest = d.view.scale * p.zoom >= NEAREST_FROM;
        for f in [nearest as u32, curve.is_some() as u32, n, self.srgb_target as u32] {
            bytes.extend_from_slice(&f.to_le_bytes());
        }

        let i = self.next;
        self.next += 1;
        if i == self.slots.len() {
            let ubuf = buffer(device, bytes.len() as u64, wgpu::BufferUsages::UNIFORM);
            let cbuf = buffer(device, (color::CURVE_N * 16) as u64, wgpu::BufferUsages::STORAGE);
            let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: &self.bgl_frame,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: ubuf.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 1, resource: cbuf.as_entire_binding() },
                ],
            });
            self.slots.push(Slot { ubuf, cbuf, bg, lut: None });
        }
        let s = &mut self.slots[i];
        queue.write_buffer(&s.ubuf, 0, &bytes);
        if let Some(c) = curve {
            queue.write_buffer(&s.cbuf, 0, &f32_bytes(c.as_flattened()));
        }
        s.lut = lut;
        Some(i)
    }

    fn draw(&self, pass: &mut wgpu::RenderPass<'_>, slot: usize, d: &Draw, info: &egui::PaintCallbackInfo) {
        let (Some(img), Some(s)) = (self.images.get(&d.id), self.slots.get(slot)) else { return };
        let [sw, sh] = info.screen_size_px;
        let clip = info.clip_rect.intersect(d.rect);
        let ppp = info.pixels_per_point;
        let x0 = ((clip.min.x * ppp).round().max(0.0) as u32).min(sw);
        let y0 = ((clip.min.y * ppp).round().max(0.0) as u32).min(sh);
        let x1 = ((clip.max.x * ppp).round().max(0.0) as u32).min(sw);
        let y1 = ((clip.max.y * ppp).round().max(0.0) as u32).min(sh);
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        let lut = s.lut.as_ref().and_then(|k| self.luts.get(k)?.as_ref()).map_or(&self.no_lut, |l| &l.3);
        pass.set_viewport(0.0, 0.0, sw as f32, sh as f32, 0.0, 1.0);
        pass.set_scissor_rect(x0, y0, x1 - x0, y1 - y0);
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &s.bg, &[]);
        pass.set_bind_group(1, &img.bg, &[]);
        pass.set_bind_group(2, lut, &[]);
        pass.draw(0..4, 0..1);
    }
}

/// Packs rows `y0..y0 + n` of `img` to 10:10:10:2 into `out` (`pitch` bytes per row).
fn pack_rows(img: &iiq::Image, y0: u32, n: u32, pitch: usize, mut out: wgpu::WriteOnly<'_, [u8]>) {
    let w = img.width as usize;
    let pack = |r: u32, g: u32, b: u32| (r | g << 10 | b << 20 | 3 << 30).to_le_bytes();
    for y in y0 as usize..(y0 + n) as usize {
        let px = out.slice(..w * 4).into_chunks::<4>().0;
        let src = y * w * 3..(y + 1) * w * 3;
        match &img.pixels {
            iiq::Pixels::U8(v) => px.write_iter(v[src].as_chunks::<3>().0.iter().map(|s| {
                let c = |x: u8| (x as u32 * 1023 + 127) / 255;
                pack(c(s[0]), c(s[1]), c(s[2]))
            })),
            iiq::Pixels::U16(v) => px.write_iter(v[src].as_chunks::<3>().0.iter().map(|s| {
                let c = |x: u16| (x as u32 * 1023 + 32767) / 65535;
                pack(c(s[0]), c(s[1]), c(s[2]))
            })),
        }
        let skip = pitch.min(out.len());
        out = out.into_slice(skip..);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

    /// Renders through the real shader offscreen and compares with `apply_cpu`.
    #[test]
    fn gpu_matches_cpu() {
        let mut desc = wgpu::InstanceDescriptor::new_without_display_handle_from_env();
        desc.backends = super::backends(); // the backends the app uses
        let inst = wgpu::Instance::new(desc);
        let Ok(adapter) = block_on(inst.request_adapter(&Default::default())) else {
            eprintln!("no GPU adapter; skipping");
            return;
        };
        let (device, queue) = block_on(adapter.request_device(&Default::default())).unwrap();
        let (w, h) = (61u32, 48u32); // odd width: staging rows are padded to 256 B
        let px: Vec<u8> = (0..w * h).flat_map(|i| {
            let (x, y) = (i % w, i / w);
            [(x * 4) as u8, (y * 5) as u8, ((x + y) * 2) as u8]
        }).collect();
        let img = iiq::Image { width: w, height: h, pixels: iiq::Pixels::U8(px) };
        let mut cube = String::from("LUT_3D_SIZE 2\n");
        for i in 0..8 {
            let (r, g, b) = ((i & 1) as f32, ((i >> 1) & 1) as f32, (i >> 2) as f32);
            cube += &format!("{} {} {}\n", 1.0 - r * 0.8, g, b * 0.9); // invert-ish red
        }
        let lut_path = std::env::temp_dir().join("pipeline_gpu_test.cube");
        std::fs::write(&lut_path, cube).unwrap();

        let d = Adjustments::default;
        let adjs = [
            d(),
            Adjustments { exposure: 0.7, ..d() },
            Adjustments { shadows: 150.0, highlights: 60.0, ..d() },
            Adjustments { temperature: 30.0, tint: -20.0, ..d() },
            Adjustments { hue: 25.0, saturation: 140.0, ..d() },
            Adjustments { brightness: 120.0, contrast: 130.0, ..d() },
            Adjustments { angle: 4.0, perspective_v: 8.0, ..d() },
            Adjustments { lut: Some(lut_path.clone()), lut_strength: 60.0, ..d() },
            Adjustments { curves: crate::Curves { master: vec![[0.0, 0.05], [0.4, 0.5], [1.0, 1.0]], ..Default::default() }, ..d() },
            Adjustments { crop: Some([0.25, 0.1, 0.75, 0.9]), ..d() },
            Adjustments { crop: Some([0.6, 0.7, 0.05, 0.2]), angle: -7.0, exposure: 0.3, ..d() },
            Adjustments {
                exposure: 0.7, shadows: 150.0, highlights: 60.0, temperature: 30.0, tint: -20.0, hue: 25.0,
                saturation: 140.0, brightness: 120.0, contrast: 130.0, angle: 4.0, perspective_v: 8.0,
                lut: Some(lut_path), lut_strength: 60.0,
                curves: crate::Curves { master: vec![[0.0, 0.05], [0.4, 0.5], [1.0, 1.0]], ..Default::default() },
                ..d()
            },
        ];
        let mut g = Gpu::new(&device, wgpu::TextureFormat::Rgba8Unorm);
        g.upload(&device, &queue, ImageId(1), &img);
        for adj in &adjs {
            let (ow, oh) = crate::output_size(w, h, adj);
            let row = (ow * 4).div_ceil(256) * 256; // copy alignment
            let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(ow as f32, oh as f32));
            let d = Draw { id: ImageId(1), rect, view: View { scale: 1.0, offset: egui::Vec2::ZERO, quarter_turns: 0 }, adj: adj.clone() };
            g.next = 0;
            let slot = g.prepare(&device, &queue, rect.size(), &d).unwrap();
            let target = device.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d { width: ow, height: oh, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            let view = target.create_view(&Default::default());
            let mut enc = device.create_command_encoder(&Default::default());
            {
                let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
                    })],
                    ..Default::default()
                });
                let info = egui::PaintCallbackInfo { viewport: rect, clip_rect: rect, pixels_per_point: 1.0, screen_size_px: [ow, oh] };
                g.draw(&mut pass, slot, &d, &info);
            }
            let rb = buffer(&device, (row * oh) as u64, wgpu::BufferUsages::MAP_READ);
            enc.copy_texture_to_buffer(
                target.as_image_copy(),
                wgpu::TexelCopyBufferInfo { buffer: &rb, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: None } },
                wgpu::Extent3d { width: ow, height: oh, depth_or_array_layers: 1 },
            );
            queue.submit([enc.finish()]);
            rb.slice(..).map_async(wgpu::MapMode::Read, |r| r.unwrap());
            device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            let gpu = rb.slice(..).get_mapped_range().unwrap().to_vec();

            let cpu = crate::apply_cpu(&img, adj);
            assert_eq!((cpu.width, cpu.height), (ow, oh));
            let iiq::Pixels::U8(cpu) = cpu.pixels else { panic!() };
            let mut worst = 0;
            for y in 0..oh as usize {
                for x in 0..ow as usize {
                    for c in 0..3 {
                        let dd = (gpu[y * row as usize + x * 4 + c] as i32 - cpu[(y * ow as usize + x) * 3 + c] as i32).abs();
                        worst = worst.max(dd);
                    }
                }
            }
            // 10-bit texture quantisation, amplified by saturation near the steep
            // sRGB toe, + hardware bilinear weights (5 at most seen, combined case).
            // Formula drift or a staging-row mix-up shows as >> 5.
            eprintln!("worst {worst} LSB for {adj:?}");
            assert!(worst <= 5, "GPU vs CPU differ by {worst} LSB for {adj:?}");
        }
    }

    #[test]
    fn view_mapping_roundtrip() {
        let rect = egui::Rect::from_min_size(egui::pos2(10.0, 20.0), egui::vec2(800.0, 600.0));
        for t in 0..4 {
            let v = View { scale: 0.37, offset: egui::vec2(13.0, -7.0), quarter_turns: t };
            let size = (1920, 1440);
            for uv in [egui::pos2(0.0, 0.0), egui::pos2(1.0, 0.0), egui::pos2(0.3, 0.8)] {
                let back = v.screen_to_uv(rect, size, v.uv_to_screen(rect, size, uv));
                assert!((back - uv).length() < 1e-4, "turns {t}: {uv:?} -> {back:?}");
            }
            // One clockwise turn puts the image's top-left at the screen top-right.
            let tl = v.uv_to_screen(rect, size, egui::pos2(0.0, 0.0));
            let r = v.image_rect(rect, size);
            let want = [r.left_top(), r.right_top(), r.right_bottom(), r.left_bottom()][t as usize];
            assert!((tl - want).length() < 1e-3, "turns {t}");
        }
    }

    #[test]
    fn shader_has_shared_constants() {
        let s = shader_source();
        assert!(s.contains(&format!("const MID_GREY: f32 = {:?};", color::MID_GREY)));
        assert!(s.contains(&format!("const CURVE_N: u32 = {}u;", color::CURVE_N)));
    }
}
