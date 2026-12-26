//! JPEG segment handling.

use super::{Edit, Source, tiff, xmp};
use anyhow::{Context, Result, ensure};
use std::ops::Range;

pub const EXIF_ID: &[u8] = b"Exif\0\0";

pub struct Segment {
    pub marker: u8,
    /// Whole segment including the marker.
    pub range: Range<u64>,
}

impl Segment {
    pub fn payload(&self) -> Range<u64> {
        self.range.start + 4..self.range.end
    }

    pub fn starts_with<S: Source + ?Sized>(&self, src: &S, id: &[u8]) -> bool {
        let p = self.payload();
        p.end - p.start >= id.len() as u64 && src.bytes(p.start, id.len() as u64).is_ok_and(|b| b == id)
    }
}

/// Header segments between SOI and the image data.
pub fn segments<S: Source + ?Sized>(src: &S) -> Result<Vec<Segment>> {
    ensure!(src.array::<2>(0)? == [0xFF, 0xD8], "not a JPEG");
    let mut out = Vec::new();
    let mut at = 2;
    loop {
        let b: [u8; 4] = src.array(at).context("JPEG header is cut short")?;
        ensure!(b[0] == 0xFF, "JPEG header is damaged");
        match b[1] {
            0xFF => at += 1, // fill byte
            0xDA | 0xD9 => return Ok(out),
            0x01 | 0xD0..=0xD7 => at += 2,
            marker => {
                let len = u64::from(u16::from_be_bytes([b[2], b[3]]));
                ensure!(len >= 2 && at + 2 + len <= src.size(), "JPEG header is damaged");
                out.push(Segment { marker, range: at..at + 2 + len });
                at += 2 + len;
            }
        }
    }
}

/// Builds the replacement EXIF segment: (range to replace, new bytes).
pub fn exif_patch<S: Source + ?Sized>(src: &S, edit: &Edit) -> Result<(Range<u64>, Vec<u8>)> {
    let segs = segments(src)?;
    let old = segs.iter().find(|s| s.marker == 0xE1 && s.starts_with(src, EXIF_ID));
    let (range, block) = match old {
        Some(s) => {
            let p = s.payload();
            let from = p.start + EXIF_ID.len() as u64;
            (s.range.clone(), Some(src.bytes(from, p.end - from)?))
        }
        None => {
            // JFIF requires its APP0 to come first.
            let at = segs.iter().take_while(|s| s.marker == 0xE0).last().map_or(2, |s| s.range.end);
            (at..at, None)
        }
    };
    let tiff = tiff::edit(block.as_deref(), edit)?;
    Ok((range, app1(EXIF_ID, &tiff)?))
}

pub fn app1(id: &[u8], payload: &[u8]) -> Result<Vec<u8>> {
    let len = 2 + id.len() + payload.len();
    ensure!(len <= 0xFFFF, "metadata does not fit into a JPEG segment");
    let mut out = Vec::with_capacity(len + 2);
    out.extend_from_slice(&[0xFF, 0xE1]);
    out.extend_from_slice(&(len as u16).to_be_bytes());
    out.extend_from_slice(id);
    out.extend_from_slice(payload);
    Ok(out)
}

pub fn xmp_packet<S: Source + ?Sized>(src: &S) -> Option<String> {
    segments(src).ok()?.iter().filter(|s| s.marker == 0xE1).find_map(|s| {
        s.starts_with(src, xmp::JPEG_NS).then(|| {
            let p = s.payload();
            let b = src.bytes(p.start, p.end - p.start).ok()?;
            Some(String::from_utf8_lossy(&b[xmp::JPEG_NS.len()..]).into_owned())
        })?
    })
}

/// End of the primary image (just past its EOI), found by walking the scans.
/// `None` when the image is not well-formed.
pub fn image_end(b: &[u8]) -> Option<usize> {
    if !b.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return None;
    }
    let mut i = 2;
    loop {
        if *b.get(i)? != 0xFF {
            return None;
        }
        let m = *b.get(i + 1)?;
        match m {
            0xFF => i += 1,
            0xD9 => return Some(i + 2),
            0x01 | 0xD0..=0xD7 => i += 2,
            _ => {
                let len = usize::from(u16::from_be_bytes([*b.get(i + 2)?, *b.get(i + 3)?]));
                if len < 2 {
                    return None;
                }
                i += 2 + len;
                if m == 0xDA {
                    // Entropy-coded data ends at the next real marker.
                    loop {
                        i += b.get(i..)?.iter().position(|x| *x == 0xFF)?;
                        match *b.get(i + 1)? {
                            0x00 | 0xD0..=0xD7 => i += 2,
                            0xFF => i += 1,
                            _ => break,
                        }
                    }
                }
            }
        }
    }
}
