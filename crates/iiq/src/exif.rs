//! EXIF + XMP metadata of JPEG / TIFF files (Sony ILX-LR1 and Phase One iXM JPGs) into the
//! same `Meta` IIQ fills; PNG gives its size only.
// ponytail: own little TIFF walker (both byte orders, over a slice) instead of `Iiq`, which is
// little-endian only and bound to the IIQ mmap; JPEG EXIF from other cameras is often big-endian.

use super::{gps_coord, rational, xmp, Error, Meta, Result, Tag};

const XMP_NS: &[u8] = b"http://ns.adobe.com/xap/1.0/\0";

/// `d` is the whole file. `width`/`height` come out as displayed: swapped for EXIF orientation 5–8.
pub(crate) fn read(d: &[u8]) -> Result<Meta> {
    let mut m = Meta { file_size: d.len() as u64, ..Default::default() };
    let mut x = None;
    if d.starts_with(&[0xFF, 0xD8]) {
        let mut i = 2;
        while i + 4 <= d.len() && d[i] == 0xFF {
            let mk = d[i + 1];
            if mk == 0xFF {
                i += 1; // fill byte
                continue;
            }
            if matches!(mk, 0xDA | 0xD9) {
                break; // image data: no metadata after it
            }
            let len = u16::from_be_bytes([d[i + 2], d[i + 3]]) as usize;
            let seg = d.get(i + 4..i + 2 + len).ok_or_else(super::oob)?;
            match mk {
                0xE1 if seg.starts_with(b"Exif\0\0") => tiff(&seg[6..], &mut m, &mut x),
                0xE1 if seg.starts_with(XMP_NS) => x = Some(String::from_utf8_lossy(&seg[XMP_NS.len()..]).into_owned()),
                0xC0..=0xCF if !matches!(mk, 0xC4 | 0xC8 | 0xCC) && seg.len() >= 5 => {
                    m.height = u16::from_be_bytes([seg[1], seg[2]]) as u32;
                    m.width = u16::from_be_bytes([seg[3], seg[4]]) as u32;
                }
                _ => {}
            }
            i += 2 + len;
        }
    } else if d.starts_with(b"\x89PNG\r\n\x1a\n") && d.len() >= 24 {
        let be32 = |o: usize| u32::from_be_bytes(d[o..o + 4].try_into().unwrap());
        (m.width, m.height) = (be32(16), be32(20));
    } else if d.starts_with(b"II*\0") || d.starts_with(b"MM\0*") {
        tiff(d, &mut m, &mut x);
    } else {
        return Err(Error::Unsupported("not a JPEG, TIFF or PNG".into()));
    }
    if let Some(x) = x {
        xmp_fill(&mut m, &x);
    }
    if (5..=8).contains(&m.orientation) {
        (m.width, m.height) = (m.height, m.width);
    }
    Ok(m)
}

/// GPS, attitude and firmware from an XMP packet, where EXIF didn't give them. IIQ uses this too.
pub(crate) fn xmp_fill(m: &mut Meta, x: &str) {
    let num = |k| xmp(x, k).and_then(rational);
    m.gps_latitude = m.gps_latitude.or_else(|| xmp(x, "exif:GPSLatitude").and_then(gps_coord));
    m.gps_longitude = m.gps_longitude.or_else(|| xmp(x, "exif:GPSLongitude").and_then(gps_coord));
    m.gps_altitude = m.gps_altitude.or_else(|| num("exif:GPSAltitude").map(|a| if xmp(x, "exif:GPSAltitudeRef") == Some("1") { -a } else { a }));
    m.yaw = m.yaw.or_else(|| num("Camera:Yaw"));
    m.pitch = m.pitch.or_else(|| num("Camera:Pitch"));
    m.roll = m.roll.or_else(|| num("Camera:Roll"));
    if m.firmware.is_empty() {
        m.firmware = xmp(x, "aux:Firmware").unwrap_or_default().to_string();
    }
}

/// A TIFF block (EXIF segment or whole TIFF file); bad offsets just leave fields empty.
fn tiff(d: &[u8], m: &mut Meta, xmp: &mut Option<String>) {
    let t = Tiff { d, be: d.starts_with(b"MM") };
    let Some(ifd0) = t.u32(4).map(|o| t.ifd(o as usize)) else { return };
    let mut offset = None;
    for e in &ifd0 {
        match e.tag {
            0x100 => m.width = t.val(e).unwrap_or(0),
            0x101 => m.height = t.val(e).unwrap_or(0),
            0x10f => m.make = t.str(e),
            0x110 => m.model = t.str(e),
            0x112 => m.orientation = t.val(e).unwrap_or(0) as u16,
            0x131 => m.firmware = t.str(e),
            0x2bc => *xmp = Some(t.str(e)),
            0x8769 => {
                for e in t.val(e).map(|o| t.ifd(o as usize)).unwrap_or_default() {
                    match e.tag {
                        0x829a => m.exposure_time = t.rat(&e, 0),
                        0x829d => m.f_number = t.rat(&e, 0),
                        0x8827 => m.iso = t.val(&e),
                        0x920a => m.focal_length = t.rat(&e, 0),
                        0x9003 => m.datetime = Some(t.str(&e)).filter(|s| !s.is_empty()),
                        0x9011 => offset = Some(t.str(&e)).filter(|s| !s.is_empty()),
                        0xa431 => m.serial = t.str(&e),
                        0xa434 => m.lens = t.str(&e),
                        _ => {}
                    }
                }
            }
            0x8825 => {
                let gps = t.val(e).map(|o| t.ifd(o as usize)).unwrap_or_default();
                let get = |tag| gps.iter().find(|e| e.tag == tag);
                let dms = |tag| get(tag).and_then(|e| Some(t.rat(e, 0)? + t.rat(e, 1).unwrap_or(0.0) / 60.0 + t.rat(e, 2).unwrap_or(0.0) / 3600.0));
                let neg = |tag, c: &str| get(tag).is_some_and(|e| t.str(e) == c);
                m.gps_latitude = dms(2).map(|v| if neg(1, "S") { -v } else { v });
                m.gps_longitude = dms(4).map(|v| if neg(3, "W") { -v } else { v });
                let below = get(5).is_some_and(|e| t.d.get(e.at) == Some(&1));
                m.gps_altitude = get(6).and_then(|e| t.rat(e, 0)).map(|a| if below { -a } else { a });
            }
            _ => {}
        }
    }
    // "YYYY:MM:DD HH:MM:SS+07:00" when the camera wrote OffsetTimeOriginal.
    if let (Some(dt), Some(o)) = (&mut m.datetime, offset) {
        dt.push_str(&o);
    }
}

struct Tiff<'a> {
    d: &'a [u8],
    be: bool,
}

impl Tiff<'_> {
    fn u16(&self, o: usize) -> Option<u16> {
        let b = self.d.get(o..o + 2)?.try_into().ok()?;
        Some(if self.be { u16::from_be_bytes(b) } else { u16::from_le_bytes(b) })
    }
    fn u32(&self, o: usize) -> Option<u32> {
        let b = self.d.get(o..o + 4)?.try_into().ok()?;
        Some(if self.be { u32::from_be_bytes(b) } else { u32::from_le_bytes(b) })
    }
    /// Entries of the IFD at `o`; stops at the first entry out of bounds.
    fn ifd(&self, o: usize) -> Vec<Tag> {
        let n = self.u16(o).unwrap_or(0) as usize;
        (0..n)
            .map_while(|i| {
                let e = o + 2 + i * 12;
                let (tag, typ, count) = (self.u16(e)?, self.u16(e + 2)?, self.u32(e + 4)?);
                let size = [0, 1, 1, 2, 4, 8, 1, 1, 2, 4, 8, 4, 8].get(typ as usize).copied().unwrap_or(1) * count as usize;
                let at = if size <= 4 { e + 8 } else { self.u32(e + 8)? as usize };
                Some(Tag { tag, typ, count, at })
            })
            .collect()
    }
    fn val(&self, t: &Tag) -> Option<u32> {
        if t.typ == 3 { self.u16(t.at).map(u32::from) } else { self.u32(t.at) }
    }
    /// `i`-th RATIONAL (5) / SRATIONAL (10).
    fn rat(&self, t: &Tag, i: usize) -> Option<f64> {
        let (n, d) = (self.u32(t.at + i * 8)?, self.u32(t.at + i * 8 + 4)?);
        let v = if t.typ == 10 { n as i32 as f64 / d as i32 as f64 } else { n as f64 / d as f64 };
        (i < t.count as usize && v.is_finite()).then_some(v)
    }
    fn str(&self, t: &Tag) -> String {
        let b = self.d.get(t.at..t.at + t.count as usize).unwrap_or(&[]);
        let end = b.iter().position(|&c| c == 0).unwrap_or(b.len());
        String::from_utf8_lossy(&b[..end]).trim().to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One big-endian IFD at `base` (offset in the TIFF block): entries, next-IFD 0, then out-of-line values.
    fn ifd(base: usize, entries: &[(u16, u16, u32, Vec<u8>)]) -> Vec<u8> {
        let mut head = (entries.len() as u16).to_be_bytes().to_vec();
        let mut data: Vec<u8> = Vec::new();
        let data_at = base + 2 + entries.len() * 12 + 4;
        for (tag, typ, count, v) in entries {
            head.extend(tag.to_be_bytes());
            head.extend(typ.to_be_bytes());
            head.extend(count.to_be_bytes());
            if v.len() <= 4 {
                head.extend(v);
                head.extend(vec![0; 4 - v.len()]);
            } else {
                head.extend(((data_at + data.len()) as u32).to_be_bytes());
                data.extend(v);
            }
        }
        head.extend([0; 4]);
        head.extend(data);
        head
    }
    fn ascii(s: &str) -> (u16, u32, Vec<u8>) {
        let mut v = s.as_bytes().to_vec();
        v.push(0);
        (2, v.len() as u32, v)
    }
    fn rats(r: &[(u32, u32)]) -> Vec<u8> {
        r.iter().flat_map(|(n, d)| [n.to_be_bytes(), d.to_be_bytes()].concat()).collect()
    }
    fn e(tag: u16, (typ, n, v): (u16, u32, Vec<u8>)) -> (u16, u16, u32, Vec<u8>) {
        (tag, typ, n, v)
    }

    /// Synthetic camera JPEG: big-endian EXIF, orientation 6, made-up position.
    fn jpeg() -> Vec<u8> {
        let exif = |gps: u32, exif: u32| {
            vec![
                e(0x10f, ascii("TestMake")),
                e(0x110, ascii("TM-1")),
                (0x112, 3, 1, 6u16.to_be_bytes().to_vec()),
                (0x8769, 4, 1, exif.to_be_bytes().to_vec()),
                (0x8825, 4, 1, gps.to_be_bytes().to_vec()),
            ]
        };
        let len0 = ifd(8, &exif(0, 0)).len();
        let exif_ifd = [
            e(0x9003, ascii("2001:02:03 04:05:06")),
            e(0x9011, ascii("-03:30")),
            (0x8827, 3, 1, 400u16.to_be_bytes().to_vec()),
            (0x920a, 5, 1, rats(&[(355, 10)])),
            (0x829a, 5, 1, rats(&[(1, 1000)])),
        ];
        let exif_at = 8 + len0;
        let exif_bytes = ifd(exif_at, &exif_ifd);
        let gps_at = exif_at + exif_bytes.len();
        let gps = [
            e(1, ascii("S")),
            (2, 5, 3, rats(&[(12, 1), (30, 1), (0, 1)])),
            e(3, ascii("W")),
            (4, 5, 3, rats(&[(45, 1), (0, 1), (36, 1)])),
            (5, 1, 1, vec![0]),
            (6, 5, 1, rats(&[(1234, 10)])),
        ];
        let mut t = b"MM\0*\0\0\0\x08".to_vec();
        t.extend(ifd(8, &exif(gps_at as u32, exif_at as u32)));
        t.extend(exif_bytes);
        t.extend(ifd(gps_at, &gps));

        let mut j = vec![0xFF, 0xD8];
        let mut seg = |mk: u8, body: &[u8]| {
            j.extend([0xFF, mk]);
            j.extend(((body.len() + 2) as u16).to_be_bytes());
            j.extend(body);
        };
        seg(0xE1, &[b"Exif\0\0".as_slice(), &t].concat());
        let x = r#"<x:xmpmeta><rdf:Description aerialgps:GPSIMUYaw="1/1" Camera:Yaw="-12.5" Camera:Pitch='3/2' aux:Firmware="v9"/></x:xmpmeta>"#;
        seg(0xE1, &[XMP_NS, x.as_bytes()].concat());
        seg(0xC0, &[8, 0, 20, 0, 30, 3]); // 30 wide, 20 high as stored
        j.extend([0xFF, 0xDA, 0, 2, 0xFF, 0xD9]);
        j
    }

    #[test]
    fn synthetic_jpeg() {
        let m = read(&jpeg()).unwrap();
        assert_eq!((m.make.as_str(), m.model.as_str(), m.orientation), ("TestMake", "TM-1", 6));
        assert_eq!((m.width, m.height), (20, 30), "orientation 6 swaps");
        assert_eq!(m.datetime.as_deref(), Some("2001:02:03 04:05:06-03:30"));
        assert_eq!((m.iso, m.focal_length, m.exposure_time), (Some(400), Some(35.5), Some(0.001)));
        assert!((m.gps_latitude.unwrap() + 12.5).abs() < 1e-9);
        assert!((m.gps_longitude.unwrap() + 45.01).abs() < 1e-9);
        assert_eq!(m.gps_altitude, Some(123.4));
        assert_eq!((m.yaw, m.pitch, m.roll), (Some(-12.5), Some(1.5), None));
        assert_eq!(m.firmware, "v9");
    }

    #[test]
    fn garbage_does_not_panic() {
        let j = jpeg();
        for n in 0..j.len() {
            let _ = read(&j[..n]);
        }
        let mut bad = j.clone();
        bad[30..60].fill(0xFF);
        let _ = read(&bad);
        assert!(read(b"GIF89a").is_err());
    }

    #[test]
    fn xmp_forms() {
        assert_eq!(xmp("<a:B>7</a:B>", "a:B"), Some("7"));
        assert_eq!(xmp(r#" xa:B="1" a:B="2""#, "a:B"), Some("2"));
        assert_eq!(xmp(" a:BC='3'", "a:B"), None);
    }

    /// Real camera files, local only: `EXIF_SAMPLES=a.JPG:b.jpg cargo test -p iiq exif`.
    /// Checks presence only, so no position ends up in the repo.
    #[test]
    fn local_samples() {
        for p in std::env::var("EXIF_SAMPLES").unwrap_or_default().split(':').filter(|p| !p.is_empty()) {
            let m = crate::meta_any(p).unwrap();
            eprintln!("{p}: {} {} {}x{} o{} {:?} iso {:?} f {:?} yaw {:?}", m.make, m.model, m.width, m.height, m.orientation, m.datetime, m.iso, m.focal_length, m.yaw);
            assert!(!m.make.is_empty() && m.width > 0 && m.datetime.is_some(), "{p}");
            assert!(m.gps_latitude.is_some() && m.gps_longitude.is_some() && m.gps_altitude.is_some(), "{p}");
        }
    }
}
