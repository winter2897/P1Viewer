# Rawsight — Plan

Image viewer cho file IIQ của camera Phase One iXM (GS120 / iXM-100), chạy native trên macOS Apple Silicon.

## 1. Kết quả khảo sát file mẫu (`/Users/haiquan/UDT/PhaseOne/P1`)

| Mục | Giá trị thực tế |
|---|---|
| Số file | 414 IIQ (100PHASE: 10, 101PHASE: 404) + 2 JPG export, tổng 30 GB |
| Model trong file | **iXM-100**, firmware v5.09.3, lens "Phase One RSM 80mmAF" — *không phải GS120* |
| Kích thước RAW | 11764 × 8854 (sensor), vùng ảnh 11664 × 8750 (≈102 MP), margin trái 100 / trên 104 |
| Định dạng nén | Phase One format code **6** (IIQ nén), black level 1024, sensor chia 2 nửa (split col 5956 / row 4489) |
| Dung lượng / file | 78–103 MB |
| Preview nhúng | **1920 × 1440 RGB 8-bit không nén** (8.3 MB) trong TIFF IFD0 — đọc thẳng bằng mmap, không cần giải mã |
| EXIF | ngày giờ, ISO, tốc độ, khẩu, tiêu cự, serial… ở EXIF IFD chuẩn; metadata Phase One riêng ở tag 0x110 (~0.5 MB) |
| macOS hỗ trợ sẵn? | **Không.** `sips`/ImageIO không decode được, QuickLook treo → phải tự decode |

GS120 (theo datasheet): 12768 × 9564 (≈122 MP), global shutter, IIQ ~95 MB/file. Cấu trúc IIQ giống nhau, nhưng **cần 1 file GS120 thật** để xác nhận decoder.

## 2. Lựa chọn công nghệ

| Lớp | Chọn | Lý do |
|---|---|---|
| Ngôn ngữ | **Rust** (stable 1.90 đã có sẵn trên máy) | Tốc độ ngang C/C++, không GC, an toàn bộ nhớ, 1 binary |
| GUI | **eframe/egui + wgpu (Metal)** | Nhẹ (~10–20 MB app), render bằng GPU, zoom/pan 120 MP mượt; không cần Electron/webview |
| Đọc file | `memmap2` | mmap file 100 MB, chỉ chạm trang cần đọc (preview = 8 MB) |
| Decode RAW | Ưu tiên `rawler` (Rust thuần); dự phòng **LibRaw ≥ 0.21** qua FFI (hỗ trợ IIQ-S v2) | Quyết định ở Phase 0 sau khi đo thật trên file mẫu |
| Song song | `rayon` | Decode 2 nửa sensor + demosaic theo strip trên 14 core M4 Max |
| Demosaic / màu | Compute shader wgpu (fallback CPU) | Đẩy phần nặng nhất sang GPU |
| Export | `image` crate (JPEG/PNG/TIFF 8/16-bit) | Đã đủ, không cần thêm lib |
| Đóng gói | `cargo-bundle` → `Rawsight.app` + DMG, ký ad-hoc | Cài bằng kéo-thả, mở `.iiq` từ Finder |

Loại bỏ: Electron/Tauri (nặng RAM), Python (chậm), Swift thuần (được, nhưng anh yêu cầu Rust và decoder IIQ có sẵn bên Rust/C).

## 3. Kiến trúc tốc độ (điểm mấu chốt)

1. **Duyệt ảnh tức thì**: hiển thị preview 1920×1440 nhúng sẵn (memcpy từ mmap, < 20 ms/ảnh). Bấm → tới ảnh sau là thấy ngay.
2. **RAW full-res chỉ khi cần**: khi zoom > mức "fit" hoặc bấm 1:1, decode RAW ở background thread, hiện spinner nhỏ, xong thì thay texture.
3. **Prefetch**: preview của ±5 ảnh lân cận đọc trước; RAW của ảnh kế tiếp decode trước nếu đang ở chế độ zoom.
4. **Cache LRU có giới hạn RAM** (mặc định 2–3 ảnh full-res ≈ 400 MB/ảnh RGBA8) + cache thumbnail ra đĩa (`~/Library/Caches/Rawsight`) để mở lại folder 400 ảnh không phải đọc lại.
5. **GPU texture + mipmap**: 11664 / 12768 px vẫn < giới hạn 16384 của Metal → 1 texture, zoom/pan 60 fps.

Mục tiêu đo được:

| Thao tác | Mục tiêu |
|---|---|
| Mở app | < 0.5 s |
| Next/prev (preview) | < 50 ms |
| Decode RAW full 100–120 MP | < 1.5 s (M4 Max) |
| Thumbnail grid 400 ảnh (lần đầu / có cache) | < 10 s / < 1 s |
| RAM idle / khi zoom RAW | < 150 MB / < 1.5 GB |

## 4. Tính năng

### MVP (v1)
- Mở file / folder, kéo-thả vào cửa sổ, mở `.IIQ` từ Finder (Open With, gán mặc định)
- Xem ảnh: next/prev (← →), Fit / 100% (1:1 pixel RAW) / zoom bằng cuộn chuột + pinch trackpad, pan bằng kéo
- Filmstrip thumbnail dưới đáy + chế độ Grid (lưới) cho cả folder
- Fullscreen, xoay hiển thị 90°
- Panel thông tin: model, serial, lens, ISO, tốc độ, khẩu, tiêu cự, thời gian chụp, kích thước, dung lượng
- Histogram RGB + cảnh báo cháy sáng / mất chi tiết vùng tối
- Chỉnh hiển thị (không phá file gốc): exposure ±, WB as-shot / auto
- Export ảnh đang xem hoặc nhiều ảnh chọn → JPEG / TIFF 16-bit, chọn kích thước
- Reveal in Finder, Copy path, Move to Trash (có xác nhận)
- Cũng mở được JPG/TIFF thường (ví dụ file .jpg export trong 100PHASE)

### Sau v1 (chỉ làm nếu cần)
- So sánh 2 ảnh cạnh nhau, đồng bộ zoom
- Đánh dấu sao/cờ (lưu file sidecar)
- Hiển thị GPS / bản đồ footprint (cần kiểm tra IIQ iXM có lưu GPS không — EXIF IFD mẫu không có GPS IFD)
- Slideshow
- Batch export nền với tiến độ

## 5. Lộ trình

| Phase | Nội dung | Kết quả nghiệm thu |
|---|---|---|
| 0. Spike decoder (0.5–1 ngày) | Chạy `rawler` và LibRaw trên 3–5 file mẫu (+ file GS120), đo thời gian, so màu với file `.jpg` export | Chọn decoder; nếu cả hai fail → port đoạn decode IIQ của LibRaw sang Rust |
| 1. Core `iiq` | Parse header Phase One + TIFF/EXIF, đọc preview nhúng bằng mmap, struct metadata | CLI in metadata + xuất preview PNG; test trên toàn bộ 414 file |
| 2. Viewer cơ bản | Cửa sổ egui/wgpu, mở folder, hiển thị preview, next/prev, zoom/pan, filmstrip, prefetch | Duyệt 404 ảnh 101PHASE mượt, không giật |
| 3. RAW pipeline | Decode → trừ black → WB → demosaic (GPU) → ma trận màu → gamma; cache LRU | Zoom 1:1 RAW đúng màu so với JPG export, đạt mục tiêu < 1.5 s |
| 4. Hoàn thiện tính năng | Panel metadata, histogram, grid view, chỉnh exposure/WB, export, trash | Đủ checklist MVP |
| 5. Đóng gói | `.app`, icon, gán đuôi `.iiq`, DMG, ký ad-hoc | Cài bằng kéo vào Applications, double-click file IIQ mở được |

## 6. Rủi ro / cần anh xác nhận

1. **Mẫu hiện tại là iXM-100, không phải GS120.** Cần 1–2 file IIQ từ GS120 để đảm bảo decoder đúng (độ phân giải, layout sensor, nén có thể khác).
2. **Format code 6**: có thể là IIQ L hoặc IIQ S (lossy). Hỗ trợ của decoder mã nguồn mở cho biến thể này phải kiểm chứng ở Phase 0 — đây là rủi ro lớn nhất.
3. Màu: không có profile màu chính thức của Phase One/Capture One → màu RAW sẽ gần đúng (ma trận chuẩn), không giống 100% Capture One. Preview nhúng thì đúng màu camera.

## 7. Team: ownership & contracts (bắt buộc cho các phiên song song)

Mỗi phiên chỉ sửa file trong thư mục mình sở hữu. Cần đổi API chung → thêm hàm/field mới (không xoá/đổi tên cái có sẵn) và ghi rõ trong báo cáo.

| Thư mục | Chủ sở hữu | Trách nhiệm |
|---|---|---|
| `crates/iiq` | Decoder | metadata, preview nhúng, **decode RAW full-res** (`decode_raw`), tốc độ |
| `crates/pipeline` | Pipeline | `Adjustments`, shader GPU (`pipeline::gpu`), `apply_cpu`, export, presets, LUT `.cube`, curves |
| `app` | UI | toàn bộ giao diện theo `docs/ui-reference.webp`, điều hướng, zoom/pan, cache/prefetch |
| `packaging` | Packaging | `.app`, icon, Info.plist (gán `.iiq`), DMG |
| `Cargo.toml` gốc, `PLAN.md` | CTO (phiên chính) | không phiên nào sửa; thêm dependency vào `Cargo.toml` của crate mình |

Quy ước chung:
- `iiq::Image`: RGB interleaved, primaries sRGB, **đã gamma sRGB**, `U8` (preview) hoặc `U16` (RAW). Pipeline tự linear hoá bên trong.
- Không thêm crate `wgpu` trực tiếp: dùng `egui_wgpu::wgpu` (v30) để không lệch version với eframe 0.38.
- Rust ≥ 1.95 (máy đang 1.100). Ảnh mẫu: `/Users/haiquan/UDT/PhaseOne/P1/{100PHASE,101PHASE}` (iXM-100, chỉ đọc, không ghi vào đó).
- Mỗi crate giữ ≥ 1 test chạy được trên ảnh mẫu (`cargo test -p <crate>`), bỏ qua nếu không có file.

## 8. Đặc tả UI (theo `docs/ui-reference.webp`)

- **Ảnh tràn toàn cửa sổ** (kể cả dưới title bar: fullsize content view, ẩn title). Nền đen.
- **Panel kiểu "kính tối"**: nền xám đậm bán trong suốt (~#1E1E1E, alpha ~85%), bo góc ~10 px, viền 1 px trắng ~8%, chữ trắng/xám nhạt, cỡ chữ nhỏ (12–13 px). Nút xanh macOS (#0A84FF) cho hành động chính.
- **Title bar**: đèn giao thông macOS bên trái; giữa: nút Grid, `📁 <thư mục> ⇅  >  <tên file> ⇅` (bấm ⇅ mở danh sách thư mục gần đây / file trong thư mục).
- **Toolbar nổi phía trên-giữa**: Hand (pan), Crop, Resize/Export, Rotate 90°, Info (i), Adjustments. (Bỏ các công cụ vẽ/text/tẩy của ảnh mẫu — không cần cho viewer.)
- **Thanh nổi phía dưới-giữa**: Zoom −, Zoom +  |  ←  →  |  Filmstrip, Slideshow, Fit/100%, Fullscreen.
- **Status bar dưới-trái** (chữ nhỏ có icon): `62%` · `83/414` · `11664px × 8750px` · `92.4 MB` · `Taken: Nov 27, 2026 at 11:06:41`.
- **Panel Adjustments bên phải** (ẩn/hiện): header `Adjustments` + `Cancel` + `Apply`; `Presets: [None ⇅] +`; nhóm: Exposure (Exposure EV, Shadows %, Highlights %), Temperature (Color Temperature, Tint), Hue/Saturation/Brightness (Hue °, Saturation, Brightness, Contrast), Straighten Horizon (Angle), Perspective Correction (Horizontal, Vertical), LUT Filters (Select LUT ⇅ +, Strength), Color curve (chọn kênh All/R/G/B, kéo điểm, nút thùng rác reset). Slider mảnh, giá trị căn phải, icon nhỏ hai đầu. Double-click slider → về mặc định.
- **Apply** = lưu adjustments vào sidecar JSON (không sửa file IIQ gốc); **Cancel** = bỏ thay đổi chưa Apply. Ảnh có sidecar sẽ tự áp dụng khi mở lại.
- Phím tắt: ← → (ảnh), Space (fit/100%), Cmd +/− (zoom), F (fullscreen), I (info), E (adjustments), G (grid), Cmd+Delete (trash, có xác nhận), Cmd+E (export).

## 9. AI: gán nhãn → dataset → huấn luyện → phát hiện → vòng lặp (chốt 2026-12-06)

Quyết định đã chốt với anh:
- Model: **RF-DETR-M** (Apache-2.0 cho code + trọng số; tránh XL/2XL = PML). Giữ NOTICE/giấy phép trong app. Không dùng Ultralytics (AGPL).
- Huấn luyện chỉ bật khi **mỗi class được chọn có ≥ 50 vùng (Rect có class)**; thiếu thì báo "cần thêm N". Pin không tính.
- Class (thứ cần phát hiện: lỗi, vật thể, người…) do khách hàng định nghĩa → **bộ nhãn theo dự án** (ví dụ "Cột điện – Khách A").
- Chạy chéo Mac (Apple Silicon) ↔ Windows (NVIDIA). Gói model `.p1model` dùng chung.
- Phát hiện (inference) nằm trong app Rust (ONNX Runtime, không cần Python). Huấn luyện là một phần app: tab Huấn luyện có nút "Cài bộ huấn luyện" (Python + PyTorch tải về khi cần, app tự điều khiển, người dùng không thấy Python).
- Giao diện riêng **AI Studio**: Nhãn · Dataset · Huấn luyện · Mô hình · Phát hiện & duyệt. (Nay: panel **Detect** + Training trong Annotate, xem §12.)
- Phần AI **chưa push** lên repo public cho tới khi anh quyết giấy phép bán (GPL hiện tại vs thương mại).

### 9.1 Ownership (phiên song song)

| Thư mục | Phiên | Trách nhiệm |
|---|---|---|
| `crates/notes`, `app/src/notes.rs` | ai-labels | bộ nhãn dự án, class trên Rect, trạng thái gợi ý/bỏ, đếm & ngưỡng, UI gán nhãn + duyệt gợi ý trong trình xem |
| `crates/dataset` | ai-dataset | cắt ô từ RAW gốc, JPEG 95, COCO, tách theo chuyến bay, làm giàu offline, thống kê |
| `crates/train`, `ai/` (Python) | ai-train | cài môi trường (uv), script huấn luyện RF-DETR, tiến độ JSON-lines, xuất ONNX, đóng gói `.p1model`; spike MPS |
| `crates/detect` | ai-detect | đọc `.p1model`, ONNX Runtime (CoreML/CUDA/CPU), suy luận theo ô trên ảnh RAW, gộp khung |
| `app/src/ai/` (+ móc nhỏ trong `app/src/app.rs`) | ai-studio | cửa sổ AI Studio 5 tab, nối các crate trên, chạy nền, tiến độ |
| `Cargo.toml` gốc, `PLAN.md` | CTO | — |

Mỗi phiên chỉ sửa thư mục của mình; muốn đổi contract dưới đây → thêm (không đổi/xoá) và ghi trong báo cáo. Thư mục dữ liệu: `iiq::user_dir(false)` (`~/Library/Application Support/Rawsight` · `%APPDATA%\Rawsight`). Test dùng HOME/APPDATA tạm, không đụng dữ liệu thật của anh.

### 9.2 Contracts

**notes** (thêm field, `#[serde(default)]` để file cũ vẫn đọc được):
```rust
pub struct Note { /* có sẵn */ pub class: Option<String> /* Class.id */, pub status: Status }
pub enum Status { #[default] Manual, Suggested { model: String, score: f32 }, Rejected } // Rejected = mẫu "phát hiện sai", ẩn khỏi trình xem
pub struct Class { pub id: String /* slug ổn định */, pub name: String, pub color: [u8; 4], pub key: Option<char> }
pub struct LabelSet { pub name: String, pub classes: Vec<Class> }
pub const MIN_PER_CLASS: usize = 50;
pub fn projects_dir() -> PathBuf;                       // <user_dir>/projects/<name>.json
pub fn list_projects() -> Vec<String>; pub fn load_project(name:&str) -> io::Result<LabelSet>; pub fn save_project(s:&LabelSet) -> io::Result<()>;
pub fn active_project() -> Option<String>; pub fn set_active_project(name:&str) -> io::Result<()>;
pub fn label_counts(files: &[PathBuf]) -> BTreeMap<String, usize>; // chỉ Rect, status Manual, có class
```
Gợi ý được Đồng ý → `status = Manual` (giữ class, có thể sửa khung). Bị Bỏ → `Rejected`.

**dataset**:
```rust
pub struct Opts { pub tile: u32 /* px gốc, mặc định 1120 */, pub overlap: f32 /* 0.2 */, pub jpeg_quality: u8 /* 95 */,
                  pub neg_per_image: u32 /* ô không có vật thể lấy mỗi ảnh, mặc định 2 */, pub jitter: u32 /* số ô lệch quanh mỗi vật thể, mặc định 2 */,
                  pub val_frac: f32 /* 0.15, tách theo chuyến bay = thư mục cha */, pub classes: Vec<String> /* class id được chọn */ }
pub struct Stats { pub images: usize, pub tiles: [usize; 3] /* train/valid/test */, pub per_class: BTreeMap<String, usize>, pub negatives: usize }
pub fn export(files:&[PathBuf], set:&notes::LabelSet, opts:&Opts, out:&Path, progress:&dyn Fn(f32), cancel:&AtomicBool) -> io::Result<Stats>;
```
Đầu ra đúng định dạng RF-DETR/COCO: `out/{train,valid,test}/_annotations.coco.json` + ảnh; `out/dataset.json` (opts, stats, bộ nhãn). Ảnh lấy từ `iiq::decode_raw` (full-res), không dùng preview. Rejected → ô âm (hard negative). Khung bị cắt bởi biên ô: giữ nếu còn ≥ 50 % diện tích.

**train** (Rust điều khiển Python):
```rust
pub enum EnvState { Missing, Installing, Ready { torch: String, device: String /* "mps" | "cuda" | "cpu" */ } }
pub fn env_state() -> EnvState; pub fn install_env(progress:&dyn Fn(&str, f32), cancel:&AtomicBool) -> io::Result<()>; // <user_dir>/ai-env
pub struct TrainOpts { pub arch: String /* "rfdetr-m" */, pub epochs: u32, pub batch: u32, pub resolution: u32, pub device: Option<String> }
pub enum Event { Log(String), Epoch { epoch: u32, epochs: u32, loss: f32, map50: Option<f32>, map50_95: Option<f32> }, Done { model: PathBuf /* .p1model */ }, Failed(String) }
pub fn start(dataset: &Path, opts: &TrainOpts, out_dir: &Path) -> io::Result<Run>; // Run: events() -> Receiver<Event>, cancel()
```
Python giao tiếp qua stdout JSON-lines; script nhúng trong binary (`include_str!`), ghi ra `<user_dir>/ai-env` khi chạy.

**`.p1model`** (zip): `model.onnx` + `meta.json`:
```json
{"format":1,"arch":"rfdetr-m","resolution":1120,"tile":1120,"overlap":0.2,
 "classes":[{"id":"broken-insulator","name":"Sứ vỡ","color":[255,69,58,255]}],
 "metrics":{"map50":0.0,"map50_95":0.0,"per_class":{}},"project":"Cột điện – Khách A",
 "trained_at":"2026-12-06T00:00:00Z","dataset":{"tiles":[0,0,0],"per_class":{}},"app_version":"0.1.1"}
```
Model lưu ở `<user_dir>/models/<project>/<yyyymmdd-hhmm>.p1model`.

**detect**:
```rust
pub struct Model { pub meta: Meta /* = meta.json */, pub provider: String /* "CoreML" | "CUDA" | "CPU" */ }
pub struct Detection { pub class: String, pub score: f32, pub pos: [f32; 4] /* chuẩn hoá theo ảnh gốc, như Note.pos */ }
impl Model { pub fn load(p1model: &Path) -> io::Result<Model>;
             pub fn detect(&self, img: &iiq::Image, min_score: f32, progress:&dyn Fn(f32), cancel:&AtomicBool) -> io::Result<Vec<Detection>>; }
```
Cắt ô như dataset (cùng `tile`/`overlap` trong meta), gộp khung giữa các ô (NMS theo class). Gọi từ app → tạo `Note { kind: Rect, status: Suggested{..}, class }`.

## 10. Gán nhãn kiểu Roboflow, bản tinh gọn (chốt 2026-12-07)

Anh: "chỉ lấy phần tinh gọn… user friendly nhất", giữ style Rawsight (nền tối kính mờ, icon Phosphor, font hệ thống, màu nhấn xanh/vàng của app). Tham khảo: trình gán nhãn app.roboflow.com + docs.roboflow.com (bố cục: ảnh ở giữa, cột công cụ, bảng Classes/Layers, thanh zoom, Mark Null, Label Assist, Health Check, Versions).

**Lấy:** chế độ gán nhãn riêng · vẽ box là có loại ngay (nhớ loại vừa dùng) · Undo/Redo · kéo cạnh + góc · giữ Space để kéo ảnh · ẩn/hiện nhãn (H) · trạng thái ảnh Xong/Không có gì · lọc dải ảnh + tiến độ · AI gợi ý ngay trên ảnh đang gán + thanh ngưỡng tin cậy · Health Check · dataset version (tự tạo, xem, xoá).
**Không lấy:** giao việc/nhóm/người duyệt, polygon/mask/SAM, tag, bình luận, thước đo, chép nhãn ảnh trước, chọn nhiều box, nhiều định dạng export, tuỳ chỉnh augmentation/tiền xử lý, chia split bằng tay.

Quyết định (CTO chốt mặc định):
- **Label mode** riêng (phím **L**, nút trên toolbar), tách khỏi Note (N, giữ cho ghi chú khảo sát). Không tạo ghim trong Label mode. Nhãn vẫn lưu là Note Rect có class (dữ liệu cũ dùng tiếp).
- **Ảnh Xong** (`notes::is_done/set_done`, theo dự án). Xong mà không có box = "Không có gì" → mẫu âm. **Chỉ ảnh Xong vào dataset.**
- **Dự án tự nhớ thư mục** (`LabelSet.folders`, `notes::add_folder`): thêm khi đánh dấu Xong hoặc gán box đầu tiên trong thư mục. AI Studio dùng danh sách này, không phụ thuộc thư mục đang mở.

### 10.1 Label mode: trình gán (phiên `label-editor`, sở hữu `app/src/notes.rs`)
- **Bảng phải** (thay bảng Notes khi ở Label mode), từ trên xuống:
  - Tên dự án + đổi dự án (có sẵn).
  - **Classes**: chấm màu · tên · phím · số trong ảnh này · tổng dự án/100 (thanh mảnh). Bấm = loại hiện hành. Nút bút chì sửa loại (có sẵn).
  - **Nhãn của ảnh này**: danh sách box; bấm = chọn + zoom tới; rê chuột = làm nổi.
  - **AI gợi ý**: nút "Suggest" (gọi `Studio::suggest`, có tiến độ `suggest_progress`), thanh ngưỡng tin cậy 5–95 % (mặc định 50 %) lọc tức thì, "Accept all shown", đếm số gợi ý. Không có model thì nút mờ + lý do.
- **Vẽ:** kéo trên ảnh = box mới mang **loại hiện hành** (lần đầu = loại đầu tiên); không bao giờ có box không loại. Popover nhỏ cạnh box mới: danh sách loại + phím, gõ để lọc, ↑↓/1–9 đổi, Enter hoặc bấm ra ngoài = xong, **Esc = huỷ box vừa vẽ**. Đường gióng chữ thập theo con trỏ khi ở Label mode.
- **Sửa:** bấm box = chọn; kéo **góc và cạnh** để đổi cỡ; kéo thân = di chuyển; 1–9 đổi loại; Delete/Backspace = xoá box (app.rs phải chặn xoá file trong Label mode).
- **Cmd+Z / Shift+Cmd+Z** undo/redo theo ảnh (tạo/di chuyển/đổi cỡ/đổi loại/xoá/đồng ý/bỏ gợi ý); đổi ảnh thì xoá lịch sử.
- **Giữ Space + kéo** = kéo ảnh (nhấn nhả Space vẫn là fit/100 %). **H** ẩn/hiện nhãn. **Esc** thoát Label mode (khi không có popover).
- Gợi ý: nét đứt + điểm; Enter đồng ý, Delete bỏ, S gợi ý kế tiếp (có sẵn).
- Gán box đầu tiên trong một thư mục → `notes::add_folder`.

### 10.2 Trạng thái ảnh & điều hướng (phiên `label-flow`, sở hữu phần dải ảnh/lưới/phím trong `app/src/app.rs`)
- Nút **Label** trên toolbar (icon bounding-box) + phím **L** bật/tắt `notes.label`. Đọc `ai.start_labeling` → bật Label mode, nhảy tới ảnh "To label" đầu tiên, xoá cờ.
- **D** = đánh dấu/bỏ Xong ảnh hiện tại (dự án đang chọn) + `add_folder`; khi đánh dấu thì tự sang ảnh chưa Xong kế tiếp theo bộ lọc. Toast: "Done · …" (tiến độ thư mục).
- **Dải ảnh + lưới** (Label mode): huy hiệu trạng thái: ✓ xanh = Xong có nhãn · ⊘ xám = Không có gì · ✦ = còn gợi ý chờ duyệt · không gì = chưa gán; kèm số nhãn.
- **Thanh lọc** trên dải ảnh (chỉ Label mode): All · To label · Done · Suggestions (kèm số) + "132 / 480 done". ←→ và Home/End đi theo bộ lọc. Đếm chạy nền, không chặn UI.
- Label mode: Backspace/Delete **không** chuyển file vào thùng rác.

### 10.3 AI Studio gọn lại (phiên `ai-studio-v2`, sở hữu `app/src/ai/*`, `crates/dataset`, `crates/train`)
- Tab còn: **Overview · Train · Models · Detect**. Phạm vi = `LabelSet.folders` (xem, bỏ thư mục, "Add folder…"); bỏ danh sách thư mục riêng của Studio.
- **Overview (Health Check):**
  - Ảnh Xong / Không có gì / Chưa gán / còn gợi ý.
  - Mỗi loại: số nhãn/100 + "cần thêm N".
  - Cảnh báo: box quá nhỏ, loại không có mẫu ở valid.
  - Nút lớn **"Start labelling"** → `start_labeling = true` và đóng Studio.
- **Train:**
  - Một nút **Train**. Thiếu bộ công cụ thì nút là "Install tools & train". Nhãn đổi kể từ version mới nhất thì tự tạo **dataset version** mới (chỉ ảnh Xong).
  - Danh sách version: ngày · số ảnh · số ô · dung lượng · model đã train từ nó · Reveal in Finder · Delete.
  - Meta model ghi tên version.
- **dataset::export:** chỉ nhận ảnh `is_done`. Ảnh Xong không box → ô âm ngẫu nhiên.
- **Detect:** chạy trên các thư mục của dự án, báo trước thời gian ước tính (~2,4 s/ảnh + biên dịch lần đầu).

### 10.4 Contracts mới (CTO đã commit, chỉ thêm, không đổi)
```rust
// notes crate
pub struct LabelSet { pub name: String, pub classes: Vec<Class>, #[serde(default)] pub folders: Vec<PathBuf> }
pub fn is_done(img: &Path, project: &str) -> bool;
pub fn set_done(img: &Path, project: &str, done: bool) -> io::Result<()>;   // notes::save giữ nguyên dấu Xong
pub fn add_folder(project: &str, dir: &Path) -> io::Result<()>;
// app
pub struct Notes { pub label: bool, .. }                                      // Label mode
impl Studio { pub fn suggest(&mut self, ctx, file: &Path) -> Result<(), &'static str>; pub fn suggest_progress(&self) -> Option<f32>; pub start_labeling: bool }
pub const SUGGEST_MIN: f32 = 0.05;                                             // suggest giữ mọi box >= 0.05
```
Mỗi phiên: test bằng HOME tạm (không đụng dữ liệu thật, thư mục IIQ chỉ đọc), chụp màn hình kiểm tra, commit trên nhánh riêng, **không push**.

## 11. Annotate + AI mượt hơn: "Label → Train → Find" (chốt 2026-12-07)

Nguồn: `docs/ux-review-annotate-ai.md`, bản review UX đi lại toàn bộ quy trình như người dùng mới; ảnh chụp không commit vì là ảnh khảo sát thật. Anh duyệt: "Làm luôn". Làm theo mục (c) Luồng đề xuất và (d) Bỏ/gộp của review. Không thêm tính năng nào ngoài: dòng **Next**, nút **Find in this folder**, câu hỏi khi bấm D lúc còn gợi ý chưa duyệt.

Nguyên tắc: **bảng Annotate là "nhà" và luôn chỉ đúng một việc tiếp theo.** AI Studio chỉ còn **Train** (gồm "Ready?" ở đầu) · **Models**. Nhận diện chạy ngay trong bảng Annotate.

### 11.1 Phân công (song song)
| Phiên | Sở hữu | Mục review |
|---|---|---|
| `annotate-panel` | `app/src/notes.rs` | 3, 4 (Next), 5 (một slider = `LabelSet.min_score`, lọc trong `shown()` ở mọi chế độ), 6 (Accept shown, reject the rest), 7, 8, 9 (Esc giữ box), 16, nút Suggest here / Find in this folder |
| `viewer-flow` | `app/src/app.rs` | 2 (`picked` → bật Annotate + lọc Suggestions), 6 (D khi còn gợi ý → hỏi; tự bỏ gợi ý dưới ngưỡng), 9 (D ngoài Annotate thì bật Annotate), 16 (không có dự án thì không có thanh lọc; huy hiệu đúng loại), S nhảy sang ảnh có gợi ý kế tiếp |
| `ai-studio-v3` | `app/src/ai/*`, `crates/{dataset,train}` | 1 (bỏ tab Detect; `find` thêm thư mục vào dự án), 4 (thông báo có số qua `dataset::done_needed`), 10 (dự án chỉ đọc trong Studio), 11 (ngôn ngữ dễ hiểu, Details), 12 (không nhớ tab), 13 (Thùng rác), 14 (`train::import_model` + kiểm tra class), 15, `next_step` |

### 11.2 Contracts (CTO đã commit; chỉ thêm, không đổi)
```rust
// notes:   LabelSet { .., #[serde(default)] pub min_score: Option<f32> }   // None = 0.5
// dataset: pub fn done_needed(paths: &[&Path], val_frac: f32) -> usize     // 0 = đủ để tách validation
// app/src/ai/mod.rs
pub enum NextStep { NoProject, Label, MarkDone { more: usize }, Train { classes: Vec<String> }, Retrain { new: usize }, Find, Working(f32) }
impl Studio {
    pub fn find(&mut self, ctx, files: Vec<PathBuf>) -> Result<(), &'static str>; // giữ >= SUGGEST_MIN
    pub fn next_step(&mut self, ctx) -> NextStep;   // gọi mỗi frame được; tự quét nền
    pub fn open_train(&mut self, ctx);              // mở Studio ở Train
}
```
"Find in this folder" = các ảnh **chưa Xong** của thư mục đang mở; bảng Annotate tự lọc rồi truyền `files`. Số nhãn ở mọi nơi = nhãn trong ảnh Xong (rê chuột: "+N trong ảnh chưa Xong").
Mỗi phiên: test bằng HOME tạm, chụp màn hình rồi tự soát, commit trên nhánh riêng, **không push**.

## 12. Panel Detect (chốt 2026-12-08)

- Nút AI (✦ / A) mở panel **Detect**: chọn hoặc import model, chạy trên ảnh này hoặc các ảnh chưa Xong của thư mục, thanh tiến trình + thời gian còn lại + Stop, rồi Review. Có thanh **Confidence** (chung giá trị `LabelSet.min_score` với danh sách gợi ý của Annotate).
- Panel rộng bằng Annotate / Adjustments (`adjust::WIDTH`), cùng chỗ; đứng bên trái Adjustments khi Adjustments mở.
- Training mở từ Annotate (nút Train, hoặc "Training…" trong menu dự án).
- Lời trong app chung cho mọi trường hợp phát hiện (lỗi, vật thể, người…), không gói trong "defect": Detect, Detecting…, possible detections, classes.

## 13. Đổi tên: P1Viewer → Rawsight (chốt 2026-12-08)

- Tên app **Rawsight**, repo `winter2897/rawsight`, crate `rawsight`, bundle id `io.github.winter2897.rawsight`. Bỏ "P1" vì app không còn chỉ cho Phase One (đã có Sony LR1) và "P1" gắn với thương hiệu Phase One.
- Thư mục dữ liệu `…/P1Viewer` tự chuyển sang `…/Rawsight` ở lần mở đầu (`iiq::migrate_user_dirs`, đầu `main`, trước khi eframe ghi app.ron); môi trường train được nối lại đường dẫn (`train::relink`), không phải cài lại.
- File model / training set: `.rsmodel` / `.rsdataset`; file `.p1model` / `.p1dataset` cũ vẫn mở được.
- Biến môi trường dev: `P1_*` → `RAWSIGHT_*`. Hạt giống chia dataset giữ nguyên (đổi sẽ xáo lại mọi split).
