<div align="center">

<img src="docs/logo.png" width="128" height="128" alt="Rawsight logo">

# Rawsight

**A fast, native macOS & Windows viewer for RAW aerial images.**

Browse hundreds of 100-megapixel aerial frames instantly, inspect every pixel of the RAW,<br>
adjust non-destructively on the GPU, label what you look for and let a model you train find it.

[![macOS 13.4+](https://img.shields.io/badge/macOS-13.4%2B-000000?logo=apple&logoColor=white)](#install)
[![Windows 10/11](https://img.shields.io/badge/Windows-10%20%2F%2011%20x64-0078D4)](#windows)
[![Apple Silicon](https://img.shields.io/badge/Apple%20Silicon-native-0A84FF)](#performance)
[![Rust](https://img.shields.io/badge/Rust-1.95%2B-B7410E?logo=rust&logoColor=white)](#build-from-source)
[![Metal](https://img.shields.io/badge/GPU-Metal%20%2F%20wgpu-8E8E93)](#architecture)
[![License: GPL-3.0](https://img.shields.io/badge/License-GPL--3.0-blue.svg)](LICENSE)

<br>

<img src="docs/screenshots/hero.jpg" alt="Rawsight main window" width="100%">

</div>

---

## Why Rawsight

Phase One iXM cameras produce ~100 MB IIQ files that macOS cannot open: Finder, Preview and Quick Look don't decode them. Desktop RAW editors can, but they're heavy when all you need is to **look through a flight's worth of frames and flag problems**.

Rawsight is built for exactly that:

- **Instant browsing.** Each IIQ embeds a camera-rendered preview; Rawsight memory-maps it and shows it in about 1–2 ms. Arrow through 400 frames without waiting. Pause on a frame and a sharper half-resolution RAW replaces the preview a moment later.
- **Full RAW quality, without the wait.** While you look at a frame, its 102-megapixel RAW is decoded in the background, so zooming to 100 % is instant. In *inspection mode* the next frame is pre-decoded too: step through a flight at 100 %, keeping the same zoom and position. The RAW is rendered to match the camera's own look, so nothing jumps.
- **Annotate.** Draw boxes of your own classes (defects, objects, people…) or pin a note on anything. Mark a frame done with <kbd>D</kbd>. Export a report of a folder to XLSX / CSV / JSON, with pixel coordinates and the frame's GPS & attitude.
- **Detect.** Train an RF-DETR model on your labelled frames, on this computer, then run it over a whole flight. Its boxes come back as suggestions to accept or reject; train again with what you reviewed. Models move between computers as one `.rsmodel` file.
- **Map.** Every frame of the folder as a dot on Google or Esri satellite imagery, joined in capture order into the flight track; the frame you're looking at is highlighted with its camera heading. Click a dot to open that frame.
- **Native and light.** One small Rust binary drawing with Metal. Idle CPU ≈ 0 %. No Electron, no web view, no subscriptions.

## Features

<table>
<tr>
<td width="50%" valign="top">

### Viewing
- Edge-to-edge image under a transparent title bar, dark glass controls
- Fit, 100 % (1 screen pixel = 1 RAW pixel), smooth pinch / scroll zoom around the cursor, drag to pan
- Mipmapped GPU textures: clean downscaling of 100 MP images, nearest-neighbour pixel peeping at ≥ 200 %
- Filmstrip, grid view, slideshow, full screen, 90° rotation
- Folder and file switchers in the title bar, drag-and-drop, *Open With* from Finder
- Also opens JPEG, TIFF and PNG

</td>
<td width="50%" valign="top">

### Adjustments (non-destructive)
- Exposure, shadows, highlights
- Colour temperature & tint
- Hue, saturation, brightness, contrast
- Straighten horizon, perspective correction (with automatic crop)
- Crop with aspect presets and rule-of-thirds grid
- RGB / per-channel colour curves
- 3D LUTs (`.cube`) with strength
- Presets, live RGB histogram with clipping indicators, before/after compare
- Edits are saved in a sidecar; **your IIQ files are never modified**

</td>
</tr>
<tr>
<td width="50%" valign="top">

### Annotate (<kbd>N</kbd>)
- Projects with your own classes, each with a colour and a one-key shortcut
- Boxes of a class, or plain notes (a pin or a box with text) that are never trained on
- Boxes stay on the right pixels through crop, straighten and perspective
- Mark frames done (<kbd>D</kbd>); filter the filmstrip by All / To do / Done / Suggestions
- Export a folder's report to **XLSX / CSV / JSON** with RAW pixel coordinates, GPS (lat/lon/alt) and yaw/pitch/roll

</td>
<td width="50%" valign="top">

### Export
- JPEG (quality), 16-bit TIFF, PNG
- Optional long-edge resize (Lanczos3)
- The same adjustment maths as the GPU view, so exports match what you see
- Atomic writes (temp file + rename)

### Metadata
- Camera, firmware, serial, lens, ISO, shutter, aperture, focal length, capture time, GPS & attitude

</td>
</tr>
<tr>
<td width="50%" valign="top">

### Training
- RF-DETR (Apache-2.0), sizes Nano / Small / Medium / Large
- Trains on this computer: Apple Silicon GPU, or an NVIDIA GPU on Windows
- The training tools (Python, PyTorch) install on demand, managed by the app
- A class trains once it has 50 labels in frames marked done
- Training sets are versioned; export one to train on another computer

</td>
<td width="50%" valign="top">

### Detect (<kbd>A</kbd>)
- Pick or import a model, run it on this frame or on the folder's frames not done yet
- Progress with time left, and Stop
- Confidence slider (shared with the Annotate list)
- Review suggestions: <kbd>S</kbd> next, <kbd>↩</kbd> accept, <kbd>⌫</kbd> reject, or Accept all
- Runs without Python (ONNX Runtime)

</td>
</tr>
<tr>
<td width="50%" valign="top">

### Map (<kbd>M</kbd>)
- Mini map in the corner: every frame of the folder with GPS, the flight track in capture order, the current frame highlighted with its camera heading
- Click the mini map to make it the main view (the photo goes to the corner); click the photo to swap back
- Click a dot to open that frame, hover for its file name
- Google Satellite / Hybrid / Street, or Esri World Imagery; tiles are cached on disk, so places you have seen also show offline
- Tells you how many frames have no GPS

</td>
<td width="50%" valign="top">

### Grid (<kbd>G</kbd>)
- Select with click, <kbd>⌘</kbd>-click, <kbd>⇧</kbd>-click or <kbd>⌘</kbd> <kbd>A</kbd>; move the selection to the Trash (asks first, can be undone)
- Star favourites (<kbd>S</kbd>), and an *All / Favourites* switch
- Sort by name, capture time or file size
- Filter by name, file type (IIQ / ARW / JPG) and capture day or date range

</td>
</tr>
</table>

## Screenshots

| | |
|:---:|:---:|
| <img src="docs/screenshots/adjustments.jpg" alt="Adjustments panel with histogram"> | <img src="docs/screenshots/notes.jpg" alt="Inspection notes"> |
| **Adjustments**, histogram, curves and LUTs | **Notes**: mark anomalies in colour |
| <img src="docs/screenshots/grid.jpg" alt="Grid view"> | <img src="docs/screenshots/crop.jpg" alt="Crop tool"> |
| **Grid**: a whole flight at a glance | **Crop** with aspect presets |

<p align="center">
  <img src="docs/screenshots/detail.jpg" alt="156% RAW detail: insulator string and conductor clamp" width="100%"><br>
  <sub>156 % zoom into the full-resolution RAW (11664 × 8750): insulator string, conductor clamp and rusted lattice</sub>
</p>

## Performance

Measured on a MacBook Pro M4 Max (release build) over 414 real iXM-100 IIQ files (~100 MB each):

| Operation | Time |
|---|---|
| Next / previous image (pre-fetched) | **1–2 ms** |
| Next / previous image (cold) | 18–38 ms |
| Sharp at fit (half-res RAW swaps in after a 250 ms pause) | ~0.35 s |
| Zoom to 100 % after pausing ~1 s on an image | **instant** (full RAW is pre-decoded) |
| Zoom to 100 % immediately, cold file | ~0.6 s (half-res shown meanwhile) |
| Next / previous while zoomed in (inspection mode) | **instant** (next frame pre-decoded) |
| Full RAW decode, 11664 × 8750 | 0.24 s avg |
| Half-size RAW decode, 5832 × 4375 | 0.09 s avg |
| Live adjustments on a 100 MP texture | 120 fps (8.3 ms/frame) |
| Export 100 MP JPEG / 16-bit TIFF | 1.7 s / 1.2 s |
| Idle CPU | ≈ 0 % |

The RAW decoder is a from-scratch pure-Rust implementation (unpacking, sensor calibration, bad-pixel repair, RCD demosaic, colour matrix, vignetting correction for the RSM 80 mm, and a tone curve fitted so the RAW matches the camera's embedded preview), parallelised across all cores. It was cross-checked against an independent decoder to within ±1 on every sensor value.

## Supported cameras

| Camera | Status |
|---|---|
| Phase One **iXM-100** | ✅ Tested on 414 files, no failures |
| Phase One **iXM-GS120** | 🟡 Expected to work (decoding is driven by the file's own header tags), not yet validated on real files |
| Other Phase One IIQ (IIQ L / S / L16) | 🟡 Implemented, untested |
| Sony **ILX-LR1** (ARW) | ✅ Supported (uncompressed, lossless and lossy compressed) |

Found a file that doesn't open? Please [open an issue](https://github.com/winter2897/rawsight/issues) with the camera model and firmware.

## Install

### macOS

1. Download `Rawsight.dmg` from [Releases](https://github.com/winter2897/rawsight/releases), or [build it yourself](#build-from-source).
2. Open the DMG and drag **Rawsight** into **Applications**.
3. First launch: the app is ad-hoc signed, so **right-click → Open** once and confirm.
4. Optional: to make Rawsight the default for IIQ files, select any `.IIQ` in Finder → **Get Info** → **Open with: Rawsight** → **Change All…**

Requires macOS 13.4 or later on Apple Silicon.

### Windows

1. Download `Rawsight-<version>-Setup.exe` (installer: Start-menu entry, *Open with* for `.IIQ`) or the portable `Rawsight-<version>-windows-x64.zip` from [Releases](https://github.com/winter2897/rawsight/releases).
2. The build is unsigned, so SmartScreen may warn on first run: **More info → Run anyway**.

Requires Windows 10 or 11 (x64) with a DirectX 12 or Vulkan capable GPU.

## Keyboard shortcuts

| Action | Keys | | Action | Keys |
|---|---|---|---|---|
| Previous / next image | <kbd>←</kbd> <kbd>→</kbd> | | Adjustments panel | <kbd>E</kbd> |
| First / last image | <kbd>Home</kbd> <kbd>End</kbd> | | Info panel | <kbd>I</kbd> |
| Fit ↔ 100 % | <kbd>Space</kbd> | | Grid view | <kbd>G</kbd> |
| Zoom in / out | <kbd>⌘</kbd> <kbd>+</kbd> / <kbd>⌘</kbd> <kbd>−</kbd> | | Rotate 90° | <kbd>R</kbd> |
| Fit to window | <kbd>⌘</kbd> <kbd>0</kbd> | | Annotate | <kbd>N</kbd> |
| Full screen | <kbd>F</kbd> | | Detect panel | <kbd>A</kbd> |
| Mark frame done (Annotate) | <kbd>D</kbd> | | Delete selected box / note | <kbd>⌫</kbd> |
| Open file / folder | <kbd>⌘</kbd> <kbd>O</kbd> / <kbd>⇧</kbd> <kbd>⌘</kbd> <kbd>O</kbd> | | Export | <kbd>⌘</kbd> <kbd>E</kbd> |
| Move to Trash (asks first) | <kbd>⌘</kbd> <kbd>⌫</kbd> | | Close panel / cancel | <kbd>Esc</kbd> |
| Map | <kbd>M</kbd> | | Star as favourite | <kbd>S</kbd> |
| Select all (grid) | <kbd>⌘</kbd> <kbd>A</kbd> | | Trash the selection (grid) | <kbd>⌫</kbd> |

## Your data

Rawsight never writes next to your images. Everything it stores lives in your user Library:

| What | Where |
|---|---|
| Adjustments (per image) | `~/Library/Application Support/Rawsight/sidecars/` |
| Labels and notes (per image) | `~/Library/Application Support/Rawsight/notes/` |
| Projects (classes) | `~/Library/Application Support/Rawsight/projects/` |
| Training sets and models | `~/Library/Application Support/Rawsight/datasets/`, `models/` |
| Training tools (removable in the app) | `~/Library/Application Support/Rawsight/ai-env/` |
| Presets | `~/Library/Application Support/Rawsight/presets/` |
| Favourites | `~/Library/Application Support/Rawsight/favourites.json` |
| Thumbnail and map tile cache (safe to delete) | `~/Library/Caches/Rawsight/` |

*Move to Trash* uses the macOS Trash, so it can be undone from Finder.

**Map tiles.** With the map open, Rawsight downloads map tiles of the area shown from Google or Esri, so those servers see roughly where the map is looking (never your images or their exact positions). Google tiles are fetched the way [QGroundControl](https://github.com/mavlink/qgroundcontrol) fetches them, from Google's public tile servers without an API key; that is not an official Google API and may stop working, in which case pick Esri World Imagery. Close the map (<kbd>M</kbd>) and nothing is downloaded.

## Build from source

```bash
# Rust 1.95 or newer
rustup update stable

git clone https://github.com/winter2897/rawsight.git
cd Rawsight

cargo run --release -p rawsight -- /path/to/folder-or-file.IIQ   # run directly
./packaging/build_app.sh                                          # → target/Rawsight.app
./packaging/make_dmg.sh                                           # → target/Rawsight.dmg
cargo test --workspace                                            # tests
```

## Architecture

```text
Rawsight
├── crates/iiq        IIQ reader: header & EXIF/XMP metadata, embedded preview (mmap),
│                     pure-Rust RAW decoder (calibration, RCD demosaic, colour)
├── crates/pipeline   Non-destructive adjustments: one definition, two implementations
│                     (WGSL shader for the live Metal view, Rayon CPU path for export),
│                     curves, .cube LUTs, crop/geometry, presets, histogram
├── crates/notes      Annotation model, projects, storage and XLSX/CSV/JSON export
├── crates/dataset    Training sets: tiles cut from done frames, versioned
├── crates/train      Training tools install, RF-DETR training, .rsmodel packages
├── crates/detect     Inference with ONNX Runtime, tiled over the full RAW
├── crates/maptiles   Google / Esri map tiles fetched and cached the way QGroundControl does
├── app               eframe/egui UI: glass chrome, browsing, cache & prefetch, panels
└── packaging         Info.plist, app icon, .app and .dmg scripts
```

- **UI:** [egui](https://github.com/emilk/egui) / eframe with the wgpu renderer (Metal)
- **Concurrency:** worker threads for IO and decoding; the UI thread only draws, and only when something changes
- **Memory:** a full RAW on the GPU is a 10-bit texture with mipmaps (≈ 544 MB); at most two full RAWs (current + next) are kept, one on Macs with less than 16 GB of RAM, and everything else is released as you move on

## Roadmap

- [ ] Validate on iXM-GS120 files
- [ ] Vignetting profiles for more lenses (RSM 80 mm is built in)
- [ ] Burn notes into exported images
- [ ] Side-by-side compare of two frames
- [x] Map of the frames from GPS
- [ ] Frame footprints (ground coverage) on the map

## License

Rawsight is released under the [GNU General Public License v3.0](LICENSE).

<sub>Phase One, IIQ and iXM are trademarks of Phase One A/S. Rawsight is an independent project and is not affiliated with or endorsed by Phase One.</sub>
