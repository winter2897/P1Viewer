//! Downloads one real Google satellite tile and one Esri tile into a temp folder:
//! `cargo run -p maptiles --example fetch_tile`
use maptiles::{fetch, image_format, Provider};
use walkers::TileId;

fn main() {
    let dir = std::env::temp_dir().join("maptiles-fetch-tile");
    std::fs::create_dir_all(&dir).expect("temp folder");
    // Paris at zoom 15: y is in 10000..100000, so Google's URL carries QGC's "&s=" quirk
    let tile = TileId { x: 16592, y: 11273, zoom: 15 };
    let mut failed = false;
    for provider in [Provider::GoogleSatellite, Provider::EsriWorldImagery] {
        let url = provider.url(tile.x, tile.y, tile.zoom);
        match fetch(provider, tile) {
            Ok(body) => {
                let format = image_format(&body).unwrap_or("?");
                let path = dir.join(format!("{}.{format}", provider.id()));
                std::fs::write(&path, &body).expect("write tile");
                println!("{}: {url} -> HTTP 200, {} bytes of {format}, saved {}", provider.name(), body.len(), path.display());
            }
            Err(e) => {
                println!("{}: FAILED {e}", provider.name());
                failed = true;
            }
        }
    }
    if failed {
        std::process::exit(1);
    }
}
