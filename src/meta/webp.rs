//! WebP (RIFF) chunk handling.

use super::{Edit, Source, tiff};
use anyhow::{Result, bail, ensure};
use std::ops::Range;

pub struct Chunk {
    pub kind: [u8; 4],
    pub data: Range<u64>,
}

pub fn chunks<S: Source + ?Sized>(src: &S) -> Result<Vec<Chunk>> {
    let h: [u8; 12] = src.array(0)?;
    ensure!(&h[..4] == b"RIFF" && &h[8..] == b"WEBP", "not a WebP");
    let end = 8 + u64::from(u32::from_le_bytes([h[4], h[5], h[6], h[7]]));
    ensure!(end <= src.size() + 1, "WebP is cut short");
    let (mut at, mut out) = (12, Vec::new());
    while at + 8 <= end {
        let c: [u8; 8] = src.array(at)?;
        let len = u64::from(u32::from_le_bytes([c[4], c[5], c[6], c[7]]));
        ensure!(at + 8 + len <= src.size(), "WebP is cut short");
        out.push(Chunk { kind: [c[0], c[1], c[2], c[3]], data: at + 8..at + 8 + len });
        at += 8 + len + len % 2;
    }
    Ok(out)
}

pub fn exif<S: Source + ?Sized>(src: &S) -> Option<Vec<u8>> {
    let c = chunks(src).ok()?.into_iter().find(|c| &c.kind == b"EXIF")?;
    let b = src.bytes(c.data.start, c.data.end - c.data.start).ok()?;
    Some(b.strip_prefix(super::jpeg::EXIF_ID).map(<[u8]>::to_vec).unwrap_or(b))
}

/// Canvas size and alpha flag of a simple (non-extended) file.
fn canvas<S: Source + ?Sized>(src: &S, c: &Chunk) -> Result<(u32, u32, bool)> {
    let mut b = [0; 10];
    src.read_at(c.data.start, &mut b)?;
    match &c.kind {
        b"VP8 " if b[3..6] == [0x9D, 0x01, 0x2A] => {
            let dim = |i: usize| u32::from(u16::from_le_bytes([b[i], b[i + 1]]) & 0x3FFF);
            Ok((dim(6), dim(8), false))
        }
        b"VP8L" if b[0] == 0x2F => {
            let v = u32::from_le_bytes([b[1], b[2], b[3], b[4]]);
            Ok(((v & 0x3FFF) + 1, (v >> 14 & 0x3FFF) + 1, v >> 28 & 1 == 1))
        }
        _ => bail!("unrecognised WebP bitstream"),
    }
}

/// Rewrites the whole file: the RIFF size and feature flags sit at the front.
pub fn rewrite(src: &[u8], edit: &Edit) -> Result<Vec<u8>> {
    const HAS_EXIF: u8 = 0x08;
    let all = chunks(src)?;
    let Some(first) = all.first() else { bail!("empty WebP") };
    let block = tiff::edit(exif(src).as_deref(), edit)?;
    let mut out = Vec::with_capacity(src.len() + block.len() + 32);
    out.extend_from_slice(b"RIFF\0\0\0\0WEBP");
    let mut push = |kind: &[u8; 4], data: &[u8]| {
        out.extend_from_slice(kind);
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(data);
        if data.len() % 2 == 1 {
            out.push(0);
        }
    };
    let data = |c: &Chunk| &src[c.data.start as usize..c.data.end as usize];
    let mut rest = &all[..];
    if &first.kind == b"VP8X" {
        let mut header = data(first).to_vec();
        ensure!(header.len() >= 10, "WebP header is damaged");
        header[0] |= HAS_EXIF;
        push(b"VP8X", &header);
        rest = &all[1..];
    } else {
        let (w, h, alpha) = canvas(src, first)?;
        ensure!(w > 0 && h > 0, "WebP has no size");
        let mut header = [0; 10];
        header[0] = HAS_EXIF | if alpha { 0x10 } else { 0 };
        header[4..7].copy_from_slice(&(w - 1).to_le_bytes()[..3]);
        header[7..].copy_from_slice(&(h - 1).to_le_bytes()[..3]);
        push(b"VP8X", &header);
    }
    // Specified order: image data, EXIF, XMP.
    let is_xmp = |c: &&Chunk| &c.kind == b"XMP ";
    for c in rest.iter().filter(|c| !is_xmp(c) && &c.kind != b"EXIF") {
        push(&c.kind, data(c));
    }
    push(b"EXIF", &block);
    for c in rest.iter().filter(is_xmp) {
        push(&c.kind, data(c));
    }
    let size = (out.len() - 8) as u32;
    out[4..8].copy_from_slice(&size.to_le_bytes());
    Ok(out)
}
