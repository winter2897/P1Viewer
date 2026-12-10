//! Map tiles fetched, cached and served the way QGroundControl does (`src/MapTiles` and
//! `src/GeoMap/TileImageSource.cc` in github.com/mavlink/qgroundcontrol), as a [`walkers::Tiles`]
//! source.
//!
//! - URLs, headers and image check are QGC's, constant for constant.
//! - Tiles go to a disk cache in `cache_dir`, one file per tile named by QGC's tile hash, kept
//!   until QGC's default 1 GiB cap and then pruned oldest-saved first, as QGC prunes its database.
//! - A tile is looked up on disk before the network, so the cache works offline.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};
use std::{fs, process, thread};

use egui::{pos2, Rect};
use walkers::sources::Attribution;
use walkers::{Stats, Tile, TileId, TilePiece, Tiles};

/// A map layer, as QGC's providers of the same name.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Provider {
    GoogleSatellite,
    GoogleHybrid,
    GoogleStreet,
    EsriWorldImagery,
}

impl Provider {
    pub const ALL: [Provider; 4] = [
        Provider::GoogleSatellite,
        Provider::GoogleHybrid,
        Provider::GoogleStreet,
        Provider::EsriWorldImagery,
    ];

    /// Stable: persisted in settings.
    pub fn id(self) -> &'static str {
        match self {
            Provider::GoogleSatellite => "google-satellite",
            Provider::GoogleHybrid => "google-hybrid",
            Provider::GoogleStreet => "google-street",
            Provider::EsriWorldImagery => "esri-world-imagery",
        }
    }

    pub fn from_id(s: &str) -> Option<Provider> {
        Self::ALL.into_iter().find(|p| p.id() == s)
    }

    /// UI label: QGC's provider names (GoogleMapProvider.h, EsriMapProvider.h).
    pub fn name(self) -> &'static str {
        match self {
            Provider::GoogleSatellite => "Google Satellite",
            Provider::GoogleHybrid => "Google Hybrid",
            Provider::GoogleStreet => "Google Street Map",
            Provider::EsriWorldImagery => "Esri World Satellite",
        }
    }

    /// Deepest zoom the server has tiles for; deeper ones show part of a tile at this zoom.
    pub fn max_zoom(self) -> u8 {
        match self {
            // GoogleMapProvider.h: "maxZoom: 20"
            Provider::GoogleSatellite | Provider::GoogleHybrid | Provider::GoogleStreet => 20,
            // MapProvider.h: QGC_MAX_MAP_ZOOM, what QGC allows for every other provider
            Provider::EsriWorldImagery => 23,
        }
    }

    /// The tile's URL, byte for byte as QGC builds it (`MapProvider::getTileURL`).
    pub fn url(self, x: u32, y: u32, zoom: u8) -> String {
        match self {
            // GoogleMapProvider.h: _versionRequest "lyrs", _version "s" / "y" / "m"
            Provider::GoogleSatellite => google_url("lyrs", "s", x, y, zoom),
            Provider::GoogleHybrid => google_url("lyrs", "y", x, y, zoom),
            Provider::GoogleStreet => google_url("lyrs", "m", x, y, zoom),
            // EsriMapProvider.h: EsriWorldSatelliteMapProvider's map type id
            Provider::EsriWorldImagery => esri_url("World_Imagery", x, y, zoom),
        }
    }

    /// Referer header. GoogleMapProvider.h passes "https://www.google.com/maps/preview";
    /// EsriMapProvider.h an empty one, which QGCMapUrlEngine.cpp then leaves out.
    fn referrer(self) -> Option<&'static str> {
        match self {
            Provider::EsriWorldImagery => None,
            _ => Some("https://www.google.com/maps/preview"),
        }
    }

    /// QGCMapUrlEngine.cpp `UrlFactory::_providers`: the permanent number QGC's cache stores with
    /// every tile of a provider.
    fn cache_id(self) -> u32 {
        match self {
            Provider::GoogleStreet => 1,
            Provider::GoogleSatellite => 2,
            Provider::GoogleHybrid => 4,
            Provider::EsriWorldImagery => 16,
        }
    }
}

// GoogleMapProvider.h `_secGoogleWord`
const SEC_GOOGLE_WORD: &str = "Galileo";
// GoogleMapProvider.h `_scale`
const GOOGLE_SCALE: &str = "1";
// MapProvider.cpp: `_language` is the system UI language, "en" when there is none. ponytail: always
// "en", only Google's street labels follow it; read the OS locale if users ask for theirs.
const LANGUAGE: &str = "en";

/// GoogleMapProvider.cpp `_getURL` over GoogleMapProvider.h `_mapUrl`
/// ("http://mt%1.google.com/vt/%2=%3&hl=%4&x=%5%6&y=%7&z=%8&s=%9&scale=%10").
fn google_url(version_request: &str, version: &str, x: u32, y: u32, zoom: u8) -> String {
    // GoogleMapProvider.cpp `_getSecGoogleWords`
    let sec_len = ((u64::from(x) * 3 + u64::from(y)) % 8) as usize;
    let sec2 = &SEC_GOOGLE_WORD[..sec_len.min(SEC_GOOGLE_WORD.len())];
    let sec1 = if (10_000..100_000).contains(&y) { "&s=" } else { "" };
    let server = server_num(x, y, 4);
    format!(
        "http://mt{server}.google.com/vt/{version_request}={version}&hl={LANGUAGE}&x={x}{sec1}&y={y}&z={zoom}&s={sec2}&scale={GOOGLE_SCALE}"
    )
}

/// EsriMapProvider.h `_mapUrl` ("http://services.arcgisonline.com/ArcGIS/rest/services/%1/MapServer/tile/%2/%3/%4"),
/// filled by EsriMapProvider.cpp `_getURL` with type id, zoom, y, x.
fn esri_url(map_type_id: &str, x: u32, y: u32, zoom: u8) -> String {
    format!("http://services.arcgisonline.com/ArcGIS/rest/services/{map_type_id}/MapServer/tile/{zoom}/{y}/{x}")
}

/// MapProvider.cpp `_getServerNum`: which of the `max` mirror servers serves the tile.
fn server_num(x: u32, y: u32, max: u32) -> u32 {
    ((u64::from(x) + 2 * u64::from(y)) % u64::from(max)) as u32
}

/// MapProvider.cpp `getImageFormat`: the image format from the first bytes, or None for a body
/// that is no image (an error page sent with HTTP 200), which must never be saved as a tile.
pub fn image_format(body: &[u8]) -> Option<&'static str> {
    if body.starts_with(b"\x89\x50\x4E\x47\x0D\x0A\x1A\x0A") {
        Some("png")
    } else if body.starts_with(b"\xFF\xD8\xFF") {
        Some("jpg")
    } else if body.starts_with(b"\x47\x49\x46\x38") {
        Some("gif")
    } else if body.len() >= 12 && body.starts_with(b"RIFF") && &body[8..12] == b"WEBP" {
        Some("webp")
    } else {
        None
    }
}

/// QGCMapUrlEngine.cpp `getTileHash`: "%010d%08d%08d%03d" of cache id, x, y, zoom
/// (QGCMapUrlEngine.h kHashCacheIdDigits 10, kHashXYDigits 8, kHashZoomDigits 3).
fn tile_hash(provider: Provider, tile: TileId) -> String {
    format!("{:010}{:08}{:08}{:03}", provider.cache_id(), tile.x, tile.y, tile.zoom)
}

/// QGCMapUrlEngine.cpp `kTileUserAgent`, per OS.
const USER_AGENT: &str = if cfg!(target_os = "macos") {
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 14.5; rv:125.0) Gecko/20100101 Firefox/125.0"
} else if cfg!(windows) {
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:100.0) Gecko/20100101 Firefox/112.0"
} else if cfg!(target_os = "linux") {
    "Mozilla/5.0 (X11; Linux x86_64; rv:109.0) Gecko/20100101 Firefox/112.0"
} else {
    "Qt Location based application"
};

/// QGCMapUrlEngine.cpp `getNetworkRequest`: `setTransferTimeout(10000)`.
const TIMEOUT: Duration = Duration::from_secs(10);

fn agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
        let tls = TlsConfig::builder()
            .provider(TlsProvider::NativeTls)
            .root_certs(RootCerts::PlatformVerifier)
            .build();
        ureq::Agent::config_builder()
            .tls_config(tls)
            .timeout_global(Some(TIMEOUT))
            .user_agent(USER_AGENT)
            .build()
            .into()
    })
}

/// Download one tile with QGC's headers. Ok only for a body that is an image.
///
/// QGC asks for `http://`; this asks for the same URL over `https://`, which both servers serve,
/// so that the places in the photos do not cross the network in the clear.
pub fn fetch(provider: Provider, tile: TileId) -> Result<Vec<u8>, String> {
    let url = provider.url(tile.x, tile.y, tile.zoom).replacen("http://", "https://", 1);
    // QGCMapUrlEngine.cpp `getNetworkRequest`: Accept, User-Agent (agent), Referer
    let mut request = agent().get(&url).header("Accept", "*/*");
    if let Some(referrer) = provider.referrer() {
        request = request.header("Referer", referrer);
    }
    let mut response = request.call().map_err(|e| format!("{url}: {e}"))?;
    let body = response.body_mut().read_to_vec().map_err(|e| format!("{url}: {e}"))?;
    match image_format(&body) {
        Some(_) => Ok(body),
        None => Err(format!("{url}: not an image ({} bytes)", body.len())),
    }
}

/// Maps.SettingsGroup.json `maxCacheDiskSize` default: 1024 MB.
const DISK_CACHE_CAP: u64 = 1024 * 1024 * 1024;

/// One file per tile, `<QGC tile hash>.tile`, in a flat folder.
struct DiskCache {
    dir: PathBuf,
    cap: u64,
    /// Bytes in the folder; None until the first save counts them.
    total: Mutex<Option<u64>>,
}

impl DiskCache {
    fn new(dir: PathBuf, cap: u64) -> Self {
        Self { dir, cap, total: Mutex::new(None) }
    }

    fn path(&self, provider: Provider, tile: TileId) -> PathBuf {
        self.dir.join(format!("{}.tile", tile_hash(provider, tile)))
    }

    fn load(&self, provider: Provider, tile: TileId) -> Option<Vec<u8>> {
        fs::read(self.path(provider, tile)).ok()
    }

    fn save(&self, provider: Provider, tile: TileId, body: &[u8]) {
        let path = self.path(provider, tile);
        // Written aside and renamed, so a reader never sees half a tile
        let part = path.with_extension(format!("{}-{:?}.part", process::id(), thread::current().id()));
        let saved = fs::create_dir_all(&self.dir).is_ok()
            && fs::write(&part, body).is_ok()
            && fs::rename(&part, &path).is_ok();
        if !saved {
            let _ = fs::remove_file(&part);
            return;
        }
        let mut total = self.total.lock().unwrap();
        let now = match *total {
            Some(bytes) => bytes + body.len() as u64,
            None => self.files().iter().map(|f| f.1).sum(),
        };
        // QGCMapEngine.cpp `_updateTotals`: prune once the cache is past its cap
        *total = Some(if now > self.cap { self.prune() } else { now });
    }

    /// The cached tiles: path, size, when saved.
    fn files(&self) -> Vec<(PathBuf, u64, SystemTime)> {
        let Ok(entries) = fs::read_dir(&self.dir) else { return Vec::new() };
        entries
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "tile"))
            .filter_map(|e| {
                let meta = e.metadata().ok()?;
                Some((e.path(), meta.len(), meta.modified().ok()?))
            })
            .collect()
    }

    /// QGCTileCacheDatabase.cpp `pruneCache`: delete the oldest saved tiles first (`ORDER BY date
    /// ASC`). Returns the bytes left.
    fn prune(&self) -> u64 {
        let mut files = self.files();
        files.sort_by_key(|f| f.2);
        let mut total: u64 = files.iter().map(|f| f.1).sum();
        // ponytail: QGC prunes just the overflow, on a timer; this prunes to 90 % of the cap so
        // it does not list the folder again on every save that follows.
        let target = self.cap / 10 * 9;
        for (path, size, _) in files {
            if total <= target {
                break;
            }
            if fs::remove_file(&path).is_ok() {
                total -= size;
            }
        }
        total
    }
}

/// Downloads at a time. Qt's QNetworkAccessManager, which QGC fetches with, opens 6 connections
/// per host.
const MAX_PARALLEL: usize = 6;
/// Tiles waiting for a download; past this the oldest asked for are dropped (panned away).
const MAX_QUEUED: usize = 256;
/// Textures kept in memory, least recently drawn dropped first (256 × 256 KiB = 64 MiB).
const MAX_TEXTURES: usize = 256;
/// A failed tile is asked for again after 5 s, then twice as long each time, up to 5 min.
const RETRY_FIRST: Duration = Duration::from_secs(5);
const RETRY_MAX: Duration = Duration::from_secs(300);
/// TileImageSource.h `kMaxTilesWithoutImagery`: the failed tiles remembered, cleared past this.
const MAX_FAILED: usize = 10_000;

#[derive(Default)]
struct Queue {
    /// Newest last: workers take from the end, so what is on screen now comes first.
    wanted: Vec<TileId>,
    closed: bool,
}

type SharedQueue = Arc<(Mutex<Queue>, Condvar)>;

/// A [`walkers::Tiles`] source of one provider's tiles, fetched on background threads and cached
/// on disk in `cache_dir`.
pub struct QgcTiles {
    provider: Provider,
    queue: SharedQueue,
    results: Receiver<(TileId, Option<Tile>)>,
    /// Texture and when it was last drawn.
    textures: HashMap<TileId, (Tile, u64)>,
    clock: u64,
    requested: HashSet<TileId>,
    /// When to try again, and how many times it failed.
    failed: HashMap<TileId, (Instant, u32)>,
}

impl QgcTiles {
    pub fn new(provider: Provider, cache_dir: PathBuf, ctx: egui::Context) -> Self {
        let queue: SharedQueue = Arc::default();
        let (sender, results) = channel();
        let disk = Arc::new(DiskCache::new(cache_dir, DISK_CACHE_CAP));
        for _ in 0..MAX_PARALLEL {
            let (queue, sender, disk, ctx) = (queue.clone(), sender.clone(), disk.clone(), ctx.clone());
            thread::Builder::new()
                .name("maptiles".into())
                .spawn(move || worker(provider, &queue, &sender, &disk, &ctx))
                .expect("spawn map tile thread");
        }
        Self {
            provider,
            queue,
            results,
            textures: HashMap::new(),
            clock: 0,
            requested: HashSet::new(),
            failed: HashMap::new(),
        }
    }

    fn receive(&mut self) {
        while let Ok((id, tile)) = self.results.try_recv() {
            self.requested.remove(&id);
            match tile {
                Some(tile) => {
                    self.failed.remove(&id);
                    if self.textures.len() >= MAX_TEXTURES {
                        let oldest = self.textures.iter().min_by_key(|(_, t)| t.1).map(|(id, _)| *id);
                        // ponytail: O(n) scan per new texture, n ≤ 256
                        self.textures.remove(&oldest.expect("full"));
                    }
                    self.clock += 1;
                    self.textures.insert(id, (tile, self.clock));
                }
                None => {
                    if self.failed.len() >= MAX_FAILED {
                        self.failed.clear();
                    }
                    let attempts = self.failed.get(&id).map_or(0, |f| f.1) + 1;
                    let wait = RETRY_FIRST.saturating_mul(1 << (attempts - 1).min(10)).min(RETRY_MAX);
                    self.failed.insert(id, (Instant::now() + wait, attempts));
                }
            }
        }
    }

    fn texture(&mut self, id: TileId) -> Option<Tile> {
        let (tile, used) = self.textures.get_mut(&id)?;
        self.clock += 1;
        *used = self.clock;
        Some(tile.clone())
    }

    fn request(&mut self, id: TileId) {
        if self.requested.contains(&id) || self.failed.get(&id).is_some_and(|f| Instant::now() < f.0) {
            return;
        }
        let (lock, wake) = &*self.queue;
        let mut queue = lock.lock().unwrap();
        queue.wanted.push(id);
        if queue.wanted.len() > MAX_QUEUED {
            let dropped = queue.wanted.remove(0);
            self.requested.remove(&dropped);
        }
        self.requested.insert(id);
        wake.notify_one();
    }
}

impl Drop for QgcTiles {
    fn drop(&mut self) {
        let (lock, wake) = &*self.queue;
        lock.lock().unwrap().closed = true;
        wake.notify_all();
    }
}

impl Tiles for QgcTiles {
    fn at(&mut self, tile_id: TileId) -> Option<TilePiece> {
        self.receive();
        let wanted = ancestor(tile_id, tile_id.zoom.min(self.provider.max_zoom())).0;
        if !self.textures.contains_key(&wanted) {
            self.request(wanted);
        }
        // The tile, else the nearest coarser one in memory, of which it shows its part
        (0..=wanted.zoom).rev().find_map(|zoom| {
            let (id, uv) = ancestor(tile_id, zoom);
            self.texture(id).map(|tile| TilePiece::new(tile, uv))
        })
    }

    fn attribution(&self) -> Attribution {
        let (text, url) = match self.provider {
            Provider::EsriWorldImagery => (
                "Esri, Maxar, Earthstar Geographics, and the GIS User Community",
                "https://www.esri.com",
            ),
            _ => ("Google", "https://www.google.com/maps"),
        };
        Attribution { text, url, logo_light: None, logo_dark: None }
    }

    fn tile_size(&self) -> u32 {
        256
    }

    fn stats(&self) -> Stats {
        Stats { in_progress: self.requested.len() }
    }
}

fn worker(provider: Provider, queue: &SharedQueue, results: &Sender<(TileId, Option<Tile>)>, disk: &DiskCache, ctx: &egui::Context) {
    loop {
        let tile = {
            let (lock, wake) = &**queue;
            let mut queue = lock.lock().unwrap();
            loop {
                if queue.closed {
                    return;
                }
                if let Some(tile) = queue.wanted.pop() {
                    break tile;
                }
                queue = wake.wait(queue).unwrap();
            }
        };
        if results.send((tile, load(provider, tile, disk, ctx))).is_err() {
            return;
        }
        ctx.request_repaint();
    }
}

/// TileImageSource.cc: the cache first, then the network; only a body that decodes is cached.
fn load(provider: Provider, tile: TileId, disk: &DiskCache, ctx: &egui::Context) -> Option<Tile> {
    // `_deliver`: an unusable cached body is a miss, not a failure
    if let Some(texture) = disk.load(provider, tile).and_then(|body| decode(&body, ctx)) {
        return Some(texture);
    }
    let body = fetch(provider, tile).ok()?;
    let texture = decode(&body, ctx)?; // `_fetchFromNetwork`: never cache undecodable bodies
    disk.save(provider, tile, &body);
    Some(texture)
}

fn decode(body: &[u8], ctx: &egui::Context) -> Option<Tile> {
    let image = image::load_from_memory(body).ok()?.to_rgba8();
    let size = [image.width() as usize, image.height() as usize];
    let image = egui::ColorImage::from_rgba_unmultiplied(size, image.as_raw());
    Some(Tile::Raster(ctx.load_texture("maptile", image, Default::default())))
}

/// The tile at `zoom` that `tile` is within, and which part of it `tile` is (walkers'
/// `interpolate_from_lower_zoom`, which it does not export).
fn ancestor(tile: TileId, zoom: u8) -> (TileId, Rect) {
    let scale = 1u32 << (tile.zoom - zoom);
    let id = TileId { x: tile.x / scale, y: tile.y / scale, zoom };
    let step = 1.0 / scale as f32;
    let (u, v) = ((tile.x % scale) as f32 * step, (tile.y % scale) as f32 * step);
    (id, Rect::from_min_max(pos2(u, v), pos2(u + step, v + step)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(x: u32, y: u32, zoom: u8) -> TileId {
        TileId { x, y, zoom }
    }

    /// A temp folder of its own per test, removed first.
    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("maptiles-test-{}-{name}", process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    // Expected strings worked out by hand from GoogleMapProvider.cpp:
    // server (x + 2y) % 4, "Galileo"[..(3x + y) % 8], "&s=" after x when 10000 <= y < 100000.
    #[test]
    fn google_urls() {
        // server (1+4)%4 = 1, prefix (3+2)%8 = 5
        assert_eq!(
            Provider::GoogleSatellite.url(1, 2, 3),
            "http://mt1.google.com/vt/lyrs=s&hl=en&x=1&y=2&z=3&s=Galil&scale=1"
        );
        // server 4%4 = 0, prefix 7: the whole word
        assert_eq!(
            Provider::GoogleStreet.url(2, 1, 2),
            "http://mt0.google.com/vt/lyrs=m&hl=en&x=2&y=1&z=2&s=Galileo&scale=1"
        );
        // Paris z15: y in 10000..100000 adds "&s=", server 39138%4 = 2, prefix 61049%8 = 1
        assert_eq!(
            Provider::GoogleHybrid.url(16592, 11273, 15),
            "http://mt2.google.com/vt/lyrs=y&hl=en&x=16592&s=&y=11273&z=15&s=G&scale=1"
        );
        // y = 100000 is past the "&s=" range; prefix 100000%8 = 0: empty
        assert_eq!(
            Provider::GoogleSatellite.url(0, 100_000, 17),
            "http://mt0.google.com/vt/lyrs=s&hl=en&x=0&y=100000&z=17&s=&scale=1"
        );
        assert!(Provider::GoogleSatellite.url(0, 9_999, 14).contains("&x=0&y=9999&"));
        assert!(Provider::GoogleSatellite.url(0, 10_000, 14).contains("&x=0&s=&y=10000"));
        assert!(Provider::GoogleSatellite.url(0, 99_999, 17).contains("&x=0&s=&y=99999"));
    }

    #[test]
    fn esri_url() {
        assert_eq!(
            Provider::EsriWorldImagery.url(16592, 11273, 15),
            "http://services.arcgisonline.com/ArcGIS/rest/services/World_Imagery/MapServer/tile/15/11273/16592"
        );
    }

    #[test]
    fn server_numbers() {
        assert_eq!(server_num(0, 0, 4), 0);
        assert_eq!(server_num(1, 0, 4), 1);
        assert_eq!(server_num(0, 1, 4), 2);
        assert_eq!(server_num(1, 1, 4), 3);
        assert_eq!(server_num(3, 1, 4), 1);
    }

    #[test]
    fn image_signatures() {
        assert_eq!(image_format(b"\x89PNG\r\n\x1a\n...."), Some("png"));
        assert_eq!(image_format(b"\xFF\xD8\xFF\xE0"), Some("jpg"));
        assert_eq!(image_format(b"GIF89a"), Some("gif"));
        assert_eq!(image_format(b"RIFF\0\0\0\0WEBPVP8 "), Some("webp"));
        assert_eq!(image_format(b"RIFF\0\0\0\0WAVE"), None);
        assert_eq!(image_format(b"RIFF"), None);
        assert_eq!(image_format(b"<html><body>quota exceeded"), None);
        assert_eq!(image_format(b""), None);
    }

    #[test]
    fn ids_round_trip() {
        for p in Provider::ALL {
            assert_eq!(Provider::from_id(p.id()), Some(p));
        }
        assert_eq!(Provider::from_id("bing"), None);
    }

    #[test]
    fn hash_is_qgcs() {
        assert_eq!(tile_hash(Provider::GoogleSatellite, t(1, 2, 3)), "00000000020000000100000002003");
        assert_eq!(tile_hash(Provider::EsriWorldImagery, t(16592, 11273, 15)), "00000000160001659200011273015");
    }

    #[test]
    fn ancestors() {
        let (id, uv) = ancestor(t(5, 6, 4), 2);
        assert_eq!(id, t(1, 1, 2));
        assert_eq!(uv, Rect::from_min_max(pos2(0.25, 0.5), pos2(0.5, 0.75)));
        assert_eq!(ancestor(t(5, 6, 4), 4), (t(5, 6, 4), Rect::from_min_max(pos2(0., 0.), pos2(1., 1.))));
    }

    #[test]
    fn disk_cache_prunes_oldest_past_cap() {
        let dir = temp_dir("prune");
        let cache = DiskCache::new(dir.clone(), 1000);
        let p = Provider::GoogleSatellite;
        let body = [7u8; 400];
        cache.save(p, t(0, 0, 1), &body);
        cache.save(p, t(1, 0, 1), &body);
        assert_eq!(cache.load(p, t(0, 0, 1)).as_deref(), Some(&body[..]));
        assert_eq!(cache.path(p, t(1, 0, 1)), dir.join("00000000020000000100000000001.tile"));
        // Saved an hour, then a minute ago
        let ago = |s| SystemTime::now() - Duration::from_secs(s);
        let touch = |id, s| fs::File::options().write(true).open(cache.path(p, id)).unwrap().set_modified(ago(s)).unwrap();
        touch(t(0, 0, 1), 3600);
        touch(t(1, 0, 1), 60);
        // 1200 > 1000: the oldest goes, down to 800 <= 900
        cache.save(p, t(0, 1, 1), &body);
        assert_eq!(cache.load(p, t(0, 0, 1)), None);
        assert!(cache.load(p, t(1, 0, 1)).is_some());
        assert!(cache.load(p, t(0, 1, 1)).is_some());
        assert_eq!(*cache.total.lock().unwrap(), Some(800));
        let _ = fs::remove_dir_all(&dir);
    }

    /// Offline: a tile on disk is served without the network, and a zoom past the provider's
    /// deepest shows its part of the deepest tile.
    #[test]
    fn serves_from_disk_past_max_zoom() {
        let dir = temp_dir("offline");
        let p = Provider::GoogleSatellite;
        let mut png = Vec::new();
        image::RgbaImage::new(256, 256)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        DiskCache::new(dir.clone(), DISK_CACHE_CAP).save(p, t(10, 20, 20), &png);

        let mut tiles = QgcTiles::new(p, dir.clone(), egui::Context::default());
        let deadline = Instant::now() + Duration::from_secs(10);
        let piece = loop {
            if let Some(piece) = tiles.at(t(21, 41, 21)) {
                break piece;
            }
            assert!(Instant::now() < deadline, "tile never loaded");
            thread::sleep(Duration::from_millis(10));
        };
        assert_eq!(piece.uv, Rect::from_min_max(pos2(0.5, 0.5), pos2(1.0, 1.0)));
        assert_eq!(tiles.stats().in_progress, 0);
        drop(tiles);
        let _ = fs::remove_dir_all(&dir);
    }
}
