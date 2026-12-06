//! Non-destructive adjustments: one definition, two implementations
//! (GPU for the live view, CPU for export) that must produce the same pixels.
//! Owner: pipeline session. Public API below is the contract with `app`.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub mod gpu;

/// Slider ranges/defaults mirror the UI reference (docs/ui-reference.webp).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Adjustments {
    /// EV, -5..=5, default 0.
    pub exposure: f32,
    /// %, 0..=200, default 100 (lift/crush shadows).
    pub shadows: f32,
    /// %, 0..=200, default 100 (recover/boost highlights).
    pub highlights: f32,
    /// Relative, -100..=100, default 0 (warm <-> cool).
    pub temperature: f32,
    /// Relative, -100..=100, default 0 (green <-> magenta).
    pub tint: f32,
    /// Degrees, -180..=180, default 0.
    pub hue: f32,
    /// %, 0..=200, default 100.
    pub saturation: f32,
    /// %, 0..=200, default 100.
    pub brightness: f32,
    /// %, 0..=200, default 100.
    pub contrast: f32,
    /// Straighten, degrees, -45..=45, default 0.
    pub angle: f32,
    /// Perspective, degrees, -30..=30, default 0.
    pub perspective_h: f32,
    pub perspective_v: f32,
    /// `.cube` 3D LUT file.
    pub lut: Option<PathBuf>,
    /// %, 0..=100, default 100.
    pub lut_strength: f32,
    pub curves: Curves,
}

/// Control points in 0..=1 (x = input, y = output), sorted by x, always
/// including the endpoints. Identity = [[0,0],[1,1]].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Curves {
    pub master: Vec<[f32; 2]>,
    pub red: Vec<[f32; 2]>,
    pub green: Vec<[f32; 2]>,
    pub blue: Vec<[f32; 2]>,
}

impl Default for Curves {
    fn default() -> Self {
        let id = vec![[0.0, 0.0], [1.0, 1.0]];
        Curves { master: id.clone(), red: id.clone(), green: id.clone(), blue: id }
    }
}

impl Default for Adjustments {
    fn default() -> Self {
        Adjustments {
            exposure: 0.0,
            shadows: 100.0,
            highlights: 100.0,
            temperature: 0.0,
            tint: 0.0,
            hue: 0.0,
            saturation: 100.0,
            brightness: 100.0,
            contrast: 100.0,
            angle: 0.0,
            perspective_h: 0.0,
            perspective_v: 0.0,
            lut: None,
            lut_strength: 100.0,
            curves: Curves::default(),
        }
    }
}

impl Adjustments {
    pub fn is_identity(&self) -> bool {
        *self == Self::default()
    }
}

/// CPU path for export. Must match the GPU output. STUB: returns input unchanged.
pub fn apply_cpu(img: &iiq::Image, adj: &Adjustments) -> iiq::Image {
    let _ = adj;
    img.clone()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportFormat {
    Jpeg { quality: u8 },
    Tiff16,
    Png,
}

/// Apply `adj`, optionally downscale so the long edge <= `max_edge`, write file.
/// STUB.
pub fn export(img: &iiq::Image, adj: &Adjustments, path: &Path, fmt: ExportFormat, max_edge: Option<u32>) -> Result<(), String> {
    let _ = (img, adj, path, fmt, max_edge);
    Err("export not implemented yet".into())
}

/// Named presets stored as JSON in ~/Library/Application Support/P1Viewer/presets/.
/// STUB.
pub fn list_presets() -> Vec<String> {
    Vec::new()
}
pub fn load_preset(name: &str) -> Result<Adjustments, String> {
    let _ = name;
    Err("presets not implemented yet".into())
}
pub fn save_preset(name: &str, adj: &Adjustments) -> Result<(), String> {
    let _ = (name, adj);
    Err("presets not implemented yet".into())
}
