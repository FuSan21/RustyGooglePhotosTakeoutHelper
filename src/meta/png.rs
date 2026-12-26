//! PNG chunk handling.

use super::{Edit, Source, tiff, xmp};
use anyhow::{Result, bail, ensure};
use std::ops::Range;

const SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
const XMP_KEY: &[u8] = b"XML:com.adobe.xmp\0";

pub struct Chunk {
    pub kind: [u8; 4],
    pub data: Range<u64>,
}

pub fn chunks<S: Source + ?Sized>(src: &S) -> Result<Vec<Chunk>> {
    ensure!(&src.array::<8>(0)? == SIGNATURE, "not a PNG");
    let (mut at, mut out) = (8, Vec::new());
    loop {
        let h: [u8; 8] = src.array(at)?;
        let len = u64::from(u32::from_be_bytes([h[0], h[1], h[2], h[3]]));
        let kind = [h[4], h[5], h[6], h[7]];
        if at + 12 + len > src.size() {
            bail!("PNG is cut short");
        }
        out.push(Chunk { kind, data: at + 8..at + 8 + len });
        if &kind == b"IEND" {
            return Ok(out);
        }
        at += 12 + len;
    }
}

pub fn exif<S: Source + ?Sized>(src: &S) -> Option<Vec<u8>> {
    let c = chunks(src).ok()?.into_iter().find(|c| &c.kind == b"eXIf")?;
    src.bytes(c.data.start, c.data.end - c.data.start).ok()
}

pub fn xmp_packet<S: Source + ?Sized>(src: &S) -> Option<String> {
    chunks(src).ok()?.iter().filter(|c| &c.kind == b"iTXt").find_map(|c| {
        let b = src.bytes(c.data.start, c.data.end - c.data.start).ok()?;
        let rest = b.strip_prefix(XMP_KEY)?;
        // Compression flag and method, then two empty strings.
        (rest.first() == Some(&0)).then(|| String::from_utf8_lossy(rest).into_owned())
    })
}

fn chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut crc = flate2::Crc::new();
    crc.update(kind);
    crc.update(data);
    let mut out = Vec::with_capacity(data.len() + 12);
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    out.extend_from_slice(&crc.sum().to_be_bytes());
    out
}

/// Replacement for the EXIF chunk, plus an XMP packet when there is none yet
/// (many PNG viewers read only one of the two).
pub fn patch<S: Source + ?Sized>(src: &S, edit: &Edit) -> Result<(Range<u64>, Vec<u8>)> {
    let all = chunks(src)?;
    ensure!(all.first().is_some_and(|c| &c.kind == b"IHDR"), "PNG has no header chunk");
    let whole = |c: &Chunk| c.data.start - 8..c.data.end + 4;
    let (range, block) = match all.iter().find(|c| &c.kind == b"eXIf") {
        Some(c) => (whole(c), Some(src.bytes(c.data.start, c.data.end - c.data.start)?)),
        None => {
            let at = whole(&all[0]).end;
            (at..at, None)
        }
    };
    let mut out = chunk(b"eXIf", &tiff::edit(block.as_deref(), edit)?);
    if xmp_packet(src).is_none() {
        let mut data = XMP_KEY.to_vec();
        data.extend_from_slice(&[0, 0, 0, 0]);
        data.extend_from_slice(xmp::packet(edit, &xmp::Extra::default()).as_bytes());
        out.extend_from_slice(&chunk(b"iTXt", &data));
    }
    Ok((range, out))
}
