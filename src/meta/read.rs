//! Reading capture dates and locations out of media files.

use super::{FileSource, Source, jpeg, mp4, png, tiff, webp, xmp};
use crate::dates::{Taken, parse_date};
use crate::mime;
use std::path::Path;
use tiff::Tiff;

/// What a file already says about itself.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Embedded {
    pub date: Option<Taken>,
    pub gps: Option<(f64, f64)>,
    pub description: Option<String>,
}

/// Formats [`read`] understands. For anything else ask ExifTool.
pub fn supported(mime: &str) -> bool {
    mime::is_iso_video(mime)
        || mime == mime::RAW
        || matches!(
            mime,
            "image/jpeg"
                | "image/tiff"
                | "image/png"
                | "image/webp"
                | "image/heic"
                | "image/heif"
                | "image/avif"
                | "image/jxl"
        )
}

pub fn read(path: &Path, mime: &str) -> std::io::Result<Embedded> {
    Ok(read_source(&FileSource::open(path)?, mime))
}

pub fn read_source<S: Source + ?Sized>(src: &S, mime: &str) -> Embedded {
    let mut head = [0; 16];
    let _ = src.read_at(0, &mut head);
    // Trust the content over the name: RAW extensions cover many containers.
    let kind = mime::sniff(&head).unwrap_or(mime);
    let mut out = match kind {
        "image/jpeg" => jpeg_at(src),
        "image/png" => png::exif(src).map(|b| from_tiff(&b[..], 0)).unwrap_or_default(),
        "image/webp" => webp::exif(src).map(|b| from_tiff(&b[..], 0)).unwrap_or_default(),
        "image/heic" | "image/heif" | "image/avif" => {
            mp4::heif_exif(src).map(|o| from_tiff(src, o)).unwrap_or_default()
        }
        "image/jxl" => mp4::jxl_exif(src).map(|o| from_tiff(src, o)).unwrap_or_default(),
        k if mime::is_iso_video(k) => {
            let v = mp4::read_video(src).unwrap_or_default();
            Embedded { date: v.date, gps: v.gps, description: None }
        }
        _ if &head[4..12] == b"ftypcrx " => cr3(src),
        _ if head.starts_with(b"FUJIFILMCCD-RAW") => raf(src),
        _ => from_tiff(src, 0),
    };
    if out.date.is_none() {
        let packet = match kind {
            "image/jpeg" => jpeg::xmp_packet(src),
            "image/png" => png::xmp_packet(src),
            _ => None,
        };
        out.date = packet.and_then(|p| xmp::date(&p));
    }
    out
}

fn jpeg_at<S: Source + ?Sized>(src: &S) -> Embedded {
    let Ok(segs) = jpeg::segments(src) else { return Embedded::default() };
    segs.iter()
        .find(|s| s.marker == 0xE1 && s.starts_with(src, jpeg::EXIF_ID))
        .map(|s| from_tiff(src, s.payload().start + jpeg::EXIF_ID.len() as u64))
        .unwrap_or_default()
}

/// Capture time from an EXIF directory. The clock is kept as wall time.
fn from_tiff<S: Source + ?Sized>(src: &S, base: u64) -> Embedded {
    let Some(t) = Tiff::open(src, base) else { return Embedded::default() };
    let root = t.root();
    let exif = t.sub(&root, tiff::EXIF_IFD);
    let date = |ifd, tag| t.text(ifd, tag).and_then(|s| parse_date(&s));
    Embedded {
        date: date(&exif, tiff::DATETIME_ORIGINAL)
            .or_else(|| date(&root, tiff::DATETIME_ORIGINAL))
            .or_else(|| date(&exif, tiff::DATETIME_DIGITIZED))
            .or_else(|| date(&root, tiff::DATETIME)),
        gps: t.gps(&t.sub(&root, tiff::GPS_IFD)),
        description: t.text(&root, tiff::DESCRIPTION),
    }
}

fn cr3<S: Source + ?Sized>(src: &S) -> Embedded {
    let Some([camera, exif, gps]) = mp4::cr3_blocks(src) else { return Embedded::default() };
    let read = |o: Option<u64>| o.map(|o| from_tiff(src, o)).unwrap_or_default();
    Embedded {
        date: read(exif).date.or(read(camera).date),
        gps: gps.and_then(|o| Tiff::open(src, o)).and_then(|t| t.gps(&t.root())),
        description: None,
    }
}

/// Fujifilm RAW: a JPEG preview with full EXIF sits behind a fixed header.
fn raf<S: Source + ?Sized>(src: &S) -> Embedded {
    let Ok(h) = src.array::<8>(84) else { return Embedded::default() };
    let at = u64::from(u32::from_be_bytes([h[0], h[1], h[2], h[3]]));
    let len = u64::from(u32::from_be_bytes([h[4], h[5], h[6], h[7]])).min(1 << 20);
    src.bytes(at, len.min(src.size().saturating_sub(at))).map(|b| jpeg_at(&b[..])).unwrap_or_default()
}
