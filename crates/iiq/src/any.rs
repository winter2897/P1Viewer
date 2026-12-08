//! One decoder for every image the app opens: viewer, training-set export and Find all go
//! through here, so they see the same pixels in the same orientation (labels are stored
//! normalised to what the viewer shows).

use crate::{Error, Image, Pixels, Result};
use image::{DynamicImage, ImageDecoder, ImageReader};
use std::path::Path;

/// Extensions (lowercase) `decode_any` reads.
pub const EXTENSIONS: [&str; 7] = ["iiq", "arw", "jpg", "jpeg", "tif", "tiff", "png"];

fn ext(p: &Path) -> String {
    p.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default()
}

pub fn is_iiq(p: &Path) -> bool {
    ext(p) == "iiq"
}

/// Sony ARW (ILX-LR1) by extension; `arw::is_arw` also sniffs the header.
pub fn is_arw(p: &Path) -> bool {
    ext(p) == "arw"
}

/// A camera RAW this crate develops itself (IIQ, ARW): U16 output, half-size path, embedded preview.
pub fn is_raw(p: &Path) -> bool {
    is_iiq(p) || is_arw(p)
}

/// Full-resolution pixels of any supported image, in display orientation (EXIF orientation
/// applied). IIQ: `decode_raw` (U16). JPEG/PNG: U8. 16-bit TIFF/PNG: U16, else U8.
pub fn decode_any(path: impl AsRef<Path>) -> Result<Image> {
    let p = path.as_ref();
    match ext(p).as_str() {
        "iiq" => crate::decode_raw(p),
        "arw" => crate::arw::decode(p),
        _ => Ok(from_dynamic(open(p)?)),
    }
}

/// Fast view, U8: IIQ's embedded camera preview; other formats decoded (oriented) and shrunk to
/// `max_edge` on the long side.
pub fn preview_any(path: impl AsRef<Path>, max_edge: u32) -> Result<Image> {
    let p = path.as_ref();
    if is_iiq(p) {
        return crate::read_preview(p);
    }
    if is_arw(p) {
        return crate::arw::read_preview(p);
    }
    let img = open(p)?;
    let img = if img.width().max(img.height()) > max_edge { img.thumbnail(max_edge, max_edge) } else { img };
    let rgb = img.into_rgb8();
    Ok(Image { width: rgb.width(), height: rgb.height(), pixels: Pixels::U8(rgb.into_raw()) })
}

/// Size of `decode_any`'s image (display orientation), from the header only.
pub fn dimensions_any(path: impl AsRef<Path>) -> Result<(u32, u32)> {
    let p = path.as_ref();
    if is_iiq(p) {
        let m = crate::read_meta(p)?;
        return Ok((m.width, m.height));
    }
    if is_arw(p) {
        return crate::arw::dimensions(p);
    }
    let mut d = reader(p)?.into_decoder().map_err(img_err)?;
    let (w, h) = d.dimensions();
    use image::metadata::Orientation::*;
    Ok(match d.orientation().unwrap_or(NoTransforms) {
        Rotate90 | Rotate270 | Rotate90FlipH | Rotate270FlipH => (h, w),
        _ => (w, h),
    })
}

fn reader(p: &Path) -> Result<ImageReader<std::io::BufReader<std::fs::File>>> {
    let mut r = ImageReader::open(p)?.with_guessed_format()?;
    r.no_limits(); // local files; our own 16-bit TIFF exports of a 100 MP RAW pass the 512 MB default
    Ok(r)
}

fn open(p: &Path) -> Result<DynamicImage> {
    let mut d = reader(p)?.into_decoder().map_err(img_err)?;
    let o = d.orientation().unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut img = DynamicImage::from_decoder(d).map_err(img_err)?;
    img.apply_orientation(o);
    Ok(img)
}

fn from_dynamic(img: DynamicImage) -> Image {
    use DynamicImage::*;
    let (width, height) = (img.width(), img.height());
    let pixels = match img {
        ImageRgb16(_) | ImageRgba16(_) | ImageLuma16(_) | ImageLumaA16(_) => Pixels::U16(img.into_rgb16().into_raw()),
        _ => Pixels::U8(img.into_rgb8().into_raw()),
    };
    Image { width, height, pixels }
}

fn img_err(e: image::ImageError) -> Error {
    match e {
        image::ImageError::IoError(e) => Error::Io(e),
        image::ImageError::Unsupported(e) => Error::Unsupported(e.to_string()),
        e => Error::Image(e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 16x8 JPEG whose left half is red, tagged with EXIF `orientation` (APP1 inserted by hand).
    fn jpeg(orientation: u8) -> Vec<u8> {
        let img = image::RgbImage::from_fn(16, 8, |x, _| if x < 8 { image::Rgb([255, 0, 0]) } else { image::Rgb([0, 0, 255]) });
        let mut j = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut j, 100).encode_image(&img).unwrap();
        // TIFF II, IFD0 at 8 with one entry: 0x0112 SHORT 1 = orientation.
        let tiff = [b"II*\0".as_slice(), &8u32.to_le_bytes(), &1u16.to_le_bytes(), &0x112u16.to_le_bytes(), &3u16.to_le_bytes(), &1u32.to_le_bytes(), &[orientation, 0, 0, 0], &0u32.to_le_bytes()].concat();
        let app1 = [b"Exif\0\0".as_slice(), &tiff].concat();
        [&j[..2], &[0xff, 0xe1], &(app1.len() as u16 + 2).to_be_bytes(), &app1, &j[2..]].concat()
    }

    #[test]
    fn orientation_applied_everywhere() {
        let dir = std::env::temp_dir().join(format!("iiq-any-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (o, size, red_at) in [(1u8, (16, 8), (0, 0)), (6, (8, 16), (7, 0)), (8, (8, 16), (0, 15)), (3, (16, 8), (15, 7))] {
            let f = dir.join(format!("o{o}.JPG"));
            std::fs::write(&f, jpeg(o)).unwrap();
            let img = decode_any(&f).unwrap();
            assert_eq!((img.width, img.height), size, "orientation {o}");
            assert_eq!(dimensions_any(&f).unwrap(), size, "orientation {o}");
            let prev = preview_any(&f, 2560).unwrap();
            assert_eq!((prev.width, prev.height), size);
            let Pixels::U8(px) = &img.pixels else { panic!("jpeg is U8") };
            let at = |x: u32, y: u32| px[((y * img.width + x) * 3) as usize];
            assert!(at(red_at.0, red_at.1) > 200, "orientation {o}: red corner moved");
        }
        // 16-bit PNG stays 16-bit; preview shrinks to the long edge.
        let f = dir.join("deep.png");
        image::ImageBuffer::<image::Rgb<u16>, _>::from_pixel(300, 100, image::Rgb([65535, 0, 1000])).save(&f).unwrap();
        let img = decode_any(&f).unwrap();
        assert!(matches!(&img.pixels, Pixels::U16(p) if p[..3] == [65535, 0, 1000]));
        let prev = preview_any(&f, 150).unwrap();
        assert_eq!((prev.width, prev.height), (150, 50));
        assert!(decode_any(dir.join("missing.jpg")).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
