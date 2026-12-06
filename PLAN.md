# P1Viewer — Plan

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
| Đóng gói | `cargo-bundle` → `P1Viewer.app` + DMG, ký ad-hoc | Cài bằng kéo-thả, mở `.iiq` từ Finder |

Loại bỏ: Electron/Tauri (nặng RAM), Python (chậm), Swift thuần (được, nhưng anh yêu cầu Rust và decoder IIQ có sẵn bên Rust/C).

## 3. Kiến trúc tốc độ (điểm mấu chốt)

1. **Duyệt ảnh tức thì**: hiển thị preview 1920×1440 nhúng sẵn (memcpy từ mmap, < 20 ms/ảnh). Bấm → tới ảnh sau là thấy ngay.
2. **RAW full-res chỉ khi cần**: khi zoom > mức "fit" hoặc bấm 1:1, decode RAW ở background thread, hiện spinner nhỏ, xong thì thay texture.
3. **Prefetch**: preview của ±5 ảnh lân cận đọc trước; RAW của ảnh kế tiếp decode trước nếu đang ở chế độ zoom.
4. **Cache LRU có giới hạn RAM** (mặc định 2–3 ảnh full-res ≈ 400 MB/ảnh RGBA8) + cache thumbnail ra đĩa (`~/Library/Caches/P1Viewer`) để mở lại folder 400 ảnh không phải đọc lại.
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
