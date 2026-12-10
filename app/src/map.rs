//! Folder map: the open folder's photos as GPS dots joined in capture order (the flight track) on
//! satellite tiles (walkers), drawn as a corner overlay or as the main view. GPS comes from a
//! background header read of every file of the folder.

use crate::ui::{glass, DIM, TEXT};
use egui::{pos2, vec2, Align2, Color32, FontId, Pos2, Rect, Sense, Stroke, Ui, UiBuilder, Vec2};
use maptiles_stub::{Provider, QgcTiles}; // merge: `use maptiles::{Provider, QgcTiles};` and delete `mod maptiles_stub`
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use walkers::{lat_lon, MercatorProjection, Position, Projection as _, Tiles as _};

const GOLD: Color32 = Color32::from_rgb(232, 182, 62);
/// Pointer distance (points) that counts as "on" a dot.
const HIT: f32 = 9.0;

#[derive(Clone, Debug, PartialEq)]
struct Geo {
    lat: f64,
    lon: f64,
    yaw: Option<f64>,
    time: Option<String>,
}

pub enum Action {
    /// Map and photo trade places.
    Swap,
    /// A dot of the big map was clicked: open that file (index into `files`).
    Open(usize),
}

pub struct FolderMap {
    pub show: bool,
    /// The map is the main view, the photo sits in the corner.
    pub big: bool,
    provider: Provider,
    tiles: Option<(Provider, QgcTiles)>,
    mem: walkers::MapMemory,
    /// Folder the index belongs to, and the file count it was last fed for.
    dir: Option<PathBuf>,
    fed: usize,
    rx: Option<Receiver<(PathBuf, Option<Geo>)>>,
    geo: HashMap<PathBuf, Option<Geo>>,
    /// New folder: fit all dots (again as more arrive) until the index is complete.
    fit_pending: bool,
    /// Photo the map was last panned to.
    centered: Option<PathBuf>,
}

impl FolderMap {
    pub fn new(show: bool, provider_id: Option<String>) -> Self {
        FolderMap {
            show,
            big: false,
            provider: provider_id.as_deref().and_then(Provider::from_id).unwrap_or(Provider::GoogleSatellite),
            tiles: None,
            mem: walkers::MapMemory::default(),
            dir: None,
            fed: 0,
            rx: None,
            geo: HashMap::new(),
            fit_pending: true,
            centered: None,
        }
    }

    /// Map and photo trade places; the map re-centres on the current photo (same zoom).
    pub fn swap(&mut self) {
        self.big = !self.big;
        self.centered = None;
    }

    pub fn provider_id(&self) -> &'static str {
        self.provider.id()
    }

    /// Start / continue the background GPS index of `files` and take in what it found so far.
    fn sync(&mut self, ctx: &egui::Context, dir: Option<&PathBuf>, files: &[PathBuf]) {
        if self.dir.as_ref() != dir {
            self.dir = dir.cloned();
            self.geo.clear();
            self.fed = usize::MAX;
            self.fit_pending = true;
            self.centered = None;
        }
        if self.fed != files.len() {
            // re-listed or a file trashed: read only what isn't known yet
            self.fed = files.len();
            let todo: Vec<PathBuf> = files.iter().filter(|p| !self.geo.contains_key(*p)).cloned().collect();
            let (tx, rx) = channel();
            self.rx = Some(rx); // dropping the old receiver stops the old thread
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                for (n, p) in todo.into_iter().enumerate() {
                    let g = iiq::meta_any(&p).ok().and_then(|m| Some(Geo { lat: m.gps_latitude?, lon: m.gps_longitude?, yaw: m.yaw, time: m.datetime }));
                    if tx.send((p, g)).is_err() {
                        return;
                    }
                    if n % 64 == 63 {
                        ctx.request_repaint();
                    }
                }
                ctx.request_repaint();
            });
        }
        if let Some(rx) = &self.rx {
            loop {
                match rx.try_recv() {
                    Ok((p, g)) => {
                        self.geo.insert(p, g);
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        self.rx = None;
                        break;
                    }
                }
            }
        }
    }

    /// The map in `rect` (the corner box, or the main area when `big`); `cur` = current file index.
    pub fn ui(&mut self, ui: &mut Ui, rect: Rect, dir: Option<&PathBuf>, files: &[PathBuf], cur: usize, big: bool) -> Option<Action> {
        let ctx = ui.ctx().clone();
        self.sync(&ctx, dir, files);
        let indexing = self.rx.is_some();
        // ponytail: rebuilt every frame (a sort of the folder's dots); cache it if folders of 10k+ files lag
        let mut dots: Vec<(usize, &Geo)> = files.iter().enumerate().filter_map(|(i, p)| Some((i, self.geo.get(p)?.as_ref()?))).collect();
        track_order(&mut dots);
        let read = files.iter().filter(|p| self.geo.contains_key(*p)).count();
        let missing = read - dots.len();
        let cur_dot = dots.iter().find(|d| d.0 == cur).map(|d| (d.1.lat, d.1.lon));

        ui.painter().rect_filled(rect, if big { 0.0 } else { 8.0 }, Color32::from_gray(38));
        // overlays stay clear of the title bar, the toolbar and the status bar on the big map
        let o = if big { Rect::from_min_max(rect.min + vec2(12.0, 88.0), rect.max - vec2(12.0, 36.0)) } else { rect.shrink(6.0) };
        if dots.is_empty() {
            let msg = if indexing { format!("Reading GPS… {read} of {}", files.len()) } else { "No GPS in this folder".into() };
            ui.painter().text(rect.center(), Align2::CENTER_CENTER, msg, FontId::proportional(if big { 14.0 } else { 12.0 }), DIM);
            let r = ui.interact(rect, egui::Id::unique("map_empty"), Sense::click());
            return (r.clicked() && !big).then_some(Action::Swap);
        }

        let fit_to: Vec<Position> = dots.iter().map(|d| lat_lon(d.1.lat, d.1.lon)).collect();
        let cur_path = files.get(cur).cloned();
        if self.fit_pending {
            if let Some((c, z)) = fit(&fit_to, rect.size()) {
                self.mem.center_at(c);
                let _ = self.mem.set_zoom(z);
            }
            self.fit_pending = indexing;
            self.centered = cur_path.filter(|_| cur_dot.is_some());
        } else if self.centered != cur_path {
            if let Some((lat, lon)) = cur_dot {
                self.mem.center_at(lat_lon(lat, lon)); // keeps the zoom
                self.centered = cur_path;
            }
        }

        if self.tiles.as_ref().map(|t| t.0) != Some(self.provider) {
            self.tiles = Some((self.provider, QgcTiles::new(self.provider, iiq::user_dir(true).join("map-tiles"), ctx.clone())));
        }
        let (_, tiles) = self.tiles.as_mut().expect("just set");
        let attribution = tiles.attribution().text;
        let mut child = ui.new_child(UiBuilder::new().max_rect(rect));
        let shown = walkers::Map::new(Some(tiles), &mut self.mem, fit_to[0])
            .zoom_with_ctrl(false)
            .show(&mut child, |_, _, proj, _| fit_to.iter().map(|p| proj.project(*p).to_pos2()).collect::<Vec<Pos2>>());
        let (pts, resp) = (shown.inner, shown.response);

        let painter = ui.painter().with_clip_rect(rect);
        painter.add(egui::Shape::line(pts.clone(), Stroke::new(1.5, Color32::from_white_alpha(110))));
        for (k, p) in pts.iter().enumerate() {
            if dots[k].0 != cur {
                painter.circle(*p, 3.5, Color32::from_white_alpha(150), Stroke::new(1.0, Color32::from_black_alpha(140)));
            }
        }
        if let Some(k) = dots.iter().position(|d| d.0 == cur) {
            let p = pts[k];
            if let Some(yaw) = dots[k].1.yaw {
                let dir = vec2(yaw.to_radians().sin() as f32, -yaw.to_radians().cos() as f32);
                painter.arrow(p + dir * 6.0, dir * 20.0, Stroke::new(2.5, GOLD));
            }
            painter.circle(p, 6.5, GOLD, Stroke::new(2.0, Color32::WHITE));
        }

        let hit = resp.hover_pos().and_then(|h| nearest(&pts, h, HIT));
        if let (Some(k), Some(h)) = (hit, resp.hover_pos()) {
            let name = files[dots[k].0].file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            pill(&painter, h + vec2(12.0, -14.0), Align2::LEFT_BOTTOM, &name, 11.5);
            if big {
                ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
            }
        }
        let mut act = None;
        if resp.clicked() {
            act = if big { resp.interact_pointer_pos().and_then(|p| nearest(&pts, p, HIT)).map(|k| Action::Open(dots[k].0)) } else { Some(Action::Swap) };
        }

        if let Some(t) = badge(missing, read) {
            pill(&painter, o.left_top(), Align2::LEFT_TOP, &t, 11.0);
        }
        pill(&painter, o.right_bottom(), Align2::RIGHT_BOTTOM, attribution, 9.5);
        if big {
            let r = Rect::from_min_max(pos2(o.right() - 170.0, o.bottom() - 54.0), pos2(o.right(), o.bottom() - 22.0));
            ui.scope_builder(UiBuilder::new().max_rect(r).layout(egui::Layout::right_to_left(egui::Align::Center)), |ui| {
                glass(8).inner_margin(egui::Margin::symmetric(6, 3)).show(ui, |ui| {
                    egui::ComboBox::from_id_salt("map_provider").selected_text(self.provider.name()).width(140.0).show_ui(ui, |ui| {
                        for p in Provider::ALL {
                            ui.selectable_value(&mut self.provider, p, p.name());
                        }
                    });
                });
            });
        }
        act
    }
}

/// Flight-track order: capture time when every dot has one (ties and gaps: file order).
fn track_order(dots: &mut [(usize, &Geo)]) {
    if dots.iter().all(|d| d.1.time.is_some()) {
        dots.sort_by(|a, b| (&a.1.time, a.0).cmp(&(&b.1.time, b.0)));
    } else {
        dots.sort_by_key(|d| d.0);
    }
}

/// Centre and zoom that show every point in a `size` view with a margin. None without points.
fn fit(points: &[Position], size: Vec2) -> Option<(Position, f64)> {
    let px: Vec<Position> = points.iter().map(|p| MercatorProjection.project(*p, 0.0)).collect(); // 256 px world
    let (mut lo, mut hi) = (*px.first()?, *px.first()?);
    for p in &px {
        lo = Position::new(lo.x().min(p.x()), lo.y().min(p.y()));
        hi = Position::new(hi.x().max(p.x()), hi.y().max(p.y()));
    }
    let centre = MercatorProjection.unproject(Position::new((lo.x() + hi.x()) / 2.0, (lo.y() + hi.y()) / 2.0), 0.0);
    let room = (size - Vec2::splat(48.0)).max(Vec2::splat(16.0));
    let scale = (room.x as f64 / (hi.x() - lo.x())).min(room.y as f64 / (hi.y() - lo.y()));
    Some((centre, if scale.is_finite() { scale.log2().clamp(1.0, 19.0) } else { 17.0 }))
}

/// Index of the point nearest `p`, if within `r`.
fn nearest(pts: &[Pos2], p: Pos2, r: f32) -> Option<usize> {
    pts.iter().enumerate().map(|(i, q)| (i, q.distance(p))).filter(|d| d.1 <= r).min_by(|a, b| a.1.total_cmp(&b.1)).map(|d| d.0)
}

/// Corner note about photos without GPS, out of the `read` ones.
fn badge(missing: usize, read: usize) -> Option<String> {
    match missing {
        0 => None,
        m if m == read => Some("No GPS in this folder".into()),
        m => Some(format!("{m} of {read} photos have no GPS")),
    }
}

fn pill(p: &egui::Painter, at: Pos2, align: Align2, t: &str, size: f32) {
    let g = p.layout_no_wrap(t.to_string(), FontId::proportional(size), TEXT);
    let r = align.anchor_size(at, g.size() + vec2(12.0, 6.0));
    p.rect_filled(r, r.height() / 2.0, crate::ui::GLASS);
    p.galley(r.center() - g.size() / 2.0, g, TEXT);
}

/// Stand-in for the `maptiles` crate (same API) until it is merged: no tiles, grey map.
mod maptiles_stub {
    use std::path::PathBuf;

    #[derive(Clone, Copy, PartialEq, Debug)]
    pub enum Provider {
        GoogleSatellite,
        GoogleHybrid,
        GoogleStreet,
        EsriWorldImagery,
    }

    impl Provider {
        pub const ALL: [Provider; 4] = [Provider::GoogleSatellite, Provider::GoogleHybrid, Provider::GoogleStreet, Provider::EsriWorldImagery];
        pub fn id(self) -> &'static str {
            match self {
                Provider::GoogleSatellite => "google-satellite",
                Provider::GoogleHybrid => "google-hybrid",
                Provider::GoogleStreet => "google-street",
                Provider::EsriWorldImagery => "esri-world-imagery",
            }
        }
        pub fn from_id(s: &str) -> Option<Provider> {
            Provider::ALL.into_iter().find(|p| p.id() == s)
        }
        pub fn name(self) -> &'static str {
            match self {
                Provider::GoogleSatellite => "Google Satellite",
                Provider::GoogleHybrid => "Google Hybrid",
                Provider::GoogleStreet => "Google Street",
                Provider::EsriWorldImagery => "Esri World Imagery",
            }
        }
    }

    pub struct QgcTiles(Provider);

    impl QgcTiles {
        pub fn new(provider: Provider, _cache_dir: PathBuf, _ctx: egui::Context) -> Self {
            QgcTiles(provider)
        }
    }

    impl walkers::Tiles for QgcTiles {
        fn at(&mut self, _: walkers::TileId) -> Option<walkers::TilePiece> {
            None
        }
        fn attribution(&self) -> walkers::sources::Attribution {
            let text = if self.0 == Provider::EsriWorldImagery { "© Esri" } else { "© Google" };
            walkers::sources::Attribution { text, url: "", logo_light: None, logo_dark: None }
        }
        fn tile_size(&self) -> u32 {
            256
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn g(lat: f64, lon: f64, time: Option<&str>) -> Geo {
        Geo { lat, lon, yaw: None, time: time.map(String::from) }
    }

    #[test]
    fn track_follows_capture_time_then_file_order() {
        let (a, b, c) = (g(0.0, 0.0, Some("2026:01:01 10:00:02")), g(0.0, 0.0, Some("2026:01:01 10:00:01")), g(0.0, 0.0, Some("2026:01:01 10:00:01")));
        let mut v = vec![(0, &a), (2, &c), (1, &b)];
        track_order(&mut v);
        assert_eq!(v.iter().map(|d| d.0).collect::<Vec<_>>(), [1, 2, 0]); // tie 10:00:01 -> file order
        let n = g(0.0, 0.0, None);
        let mut v = vec![(2, &a), (0, &n), (1, &b)];
        track_order(&mut v);
        assert_eq!(v.iter().map(|d| d.0).collect::<Vec<_>>(), [0, 1, 2]); // a time missing -> file order
    }

    #[test]
    fn fit_contains_all_points() {
        let pts = [lat_lon(10.00, 106.00), lat_lon(10.01, 106.02), lat_lon(10.02, 106.01)];
        let size = vec2(370.0, 200.0);
        let (c, z) = fit(&pts, size).unwrap();
        assert!((c.y() - 10.01).abs() < 1e-3 && (c.x() - 106.01).abs() < 1e-6);
        // every point lands inside the view at that zoom, and one zoom step more would not fit
        let mem_px = |p: Position, z: f64| MercatorProjection.project(p, z);
        for zz in [z, z + 1.0] {
            let cp = mem_px(c, zz);
            let inside = pts.iter().all(|p| {
                let q = mem_px(*p, zz);
                (q.x() - cp.x()).abs() <= size.x as f64 / 2.0 && (q.y() - cp.y()).abs() <= size.y as f64 / 2.0
            });
            assert_eq!(inside, zz == z, "zoom {zz}");
        }
        // one point: centred on it at a close zoom; nothing: None
        let (c, z) = fit(&pts[..1], size).unwrap();
        assert!((c.y() - 10.0).abs() < 1e-9 && z == 17.0);
        assert!(fit(&[], size).is_none());
    }

    #[test]
    fn nearest_dot_within_radius() {
        let pts = [pos2(0.0, 0.0), pos2(10.0, 0.0), pos2(30.0, 0.0)];
        assert_eq!(nearest(&pts, pos2(6.0, 1.0), 9.0), Some(1));
        assert_eq!(nearest(&pts, pos2(20.0, 0.0), 9.0), None);
        assert_eq!(nearest(&[], pos2(0.0, 0.0), 9.0), None);
    }

    #[test]
    fn missing_gps_badge() {
        assert_eq!(badge(0, 16), None);
        assert_eq!(badge(3, 16).as_deref(), Some("3 of 16 photos have no GPS"));
        assert_eq!(badge(16, 16).as_deref(), Some("No GPS in this folder"));
    }

    #[test]
    fn provider_ids_round_trip() {
        for p in Provider::ALL {
            assert_eq!(Provider::from_id(p.id()), Some(p));
        }
    }
}
