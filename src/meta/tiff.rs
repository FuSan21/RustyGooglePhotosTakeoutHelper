//! TIFF/EXIF blocks: reading tags and adding tags without touching the rest.
//!
//! Edits never re-serialise the block. New directories are appended and the
//! pointers to them updated, so maker notes (which contain absolute offsets),
//! thumbnails and unknown tags stay byte-identical.

use super::{Edit, Source};
use anyhow::{Context, Result, ensure};
use std::collections::BTreeMap;

pub const DESCRIPTION: u16 = 0x010E;
pub const DATETIME: u16 = 0x0132;
pub const EXIF_IFD: u16 = 0x8769;
pub const GPS_IFD: u16 = 0x8825;
pub const DATETIME_ORIGINAL: u16 = 0x9003;
pub const DATETIME_DIGITIZED: u16 = 0x9004;
pub const OFFSET_TIME: u16 = 0x9010;
pub const OFFSET_ORIGINAL: u16 = 0x9011;
pub const OFFSET_DIGITIZED: u16 = 0x9012;

const ASCII: u16 = 2;
const LONG: u16 = 4;
const RATIONAL: u16 = 5;
const MAX_ENTRIES: u16 = 2000;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Endian {
    Little,
    Big,
}

impl Endian {
    fn u16(self, b: &[u8]) -> u16 {
        let a = [b[0], b[1]];
        if self == Endian::Little { u16::from_le_bytes(a) } else { u16::from_be_bytes(a) }
    }
    fn u32(self, b: &[u8]) -> u32 {
        let a = [b[0], b[1], b[2], b[3]];
        if self == Endian::Little { u32::from_le_bytes(a) } else { u32::from_be_bytes(a) }
    }
    fn p16(self, v: u16) -> [u8; 2] {
        if self == Endian::Little { v.to_le_bytes() } else { v.to_be_bytes() }
    }
    fn p32(self, v: u32) -> [u8; 4] {
        if self == Endian::Little { v.to_le_bytes() } else { v.to_be_bytes() }
    }
}

/// Tag -> raw 12-byte directory entry.
type Entries = BTreeMap<u16, [u8; 12]>;

/// A TIFF structure starting at `base` within a source.
pub struct Tiff<'a, S: Source + ?Sized> {
    src: &'a S,
    base: u64,
    pub endian: Endian,
    first_ifd: u32,
}

impl<'a, S: Source + ?Sized> Tiff<'a, S> {
    pub fn open(src: &'a S, base: u64) -> Option<Self> {
        let h: [u8; 8] = src.array(base).ok()?;
        let endian = match &h[..2] {
            b"II" => Endian::Little,
            b"MM" => Endian::Big,
            _ => return None,
        };
        // 42 is TIFF; the others are Panasonic RW2 and Olympus ORF.
        matches!(endian.u16(&h[2..]), 42 | 0x55 | 0x4F52 | 0x5352).then(|| Tiff {
            src,
            base,
            endian,
            first_ifd: endian.u32(&h[4..]),
        })
    }

    fn ifd(&self, off: u32) -> Option<(Entries, u32)> {
        let at = self.base + u64::from(off);
        let n = self.endian.u16(&self.src.array::<2>(at).ok()?);
        if off < 8 || n > MAX_ENTRIES {
            return None;
        }
        let raw = self.src.bytes(at + 2, u64::from(n) * 12).ok()?;
        let entries = raw.as_chunks::<12>().0.iter().map(|e| (self.endian.u16(e), *e)).collect();
        let next = self.src.array::<4>(at + 2 + u64::from(n) * 12).map_or(0, |b| self.endian.u32(&b));
        Some((entries, next))
    }

    pub fn root(&self) -> Entries {
        self.ifd(self.first_ifd).map(|i| i.0).unwrap_or_default()
    }

    pub fn sub(&self, parent: &Entries, tag: u16) -> Entries {
        parent.get(&tag).and_then(|e| self.ifd(self.endian.u32(&e[8..]))).map(|i| i.0).unwrap_or_default()
    }

    fn value(&self, e: &[u8; 12]) -> Option<Vec<u8>> {
        let size = match self.endian.u16(&e[2..]) {
            1 | 2 | 6 | 7 => 1,
            3 | 8 => 2,
            4 | 9 | 11 | 13 => 4,
            5 | 10 | 12 => 8,
            _ => return None,
        };
        let len = u64::from(self.endian.u32(&e[4..])) * size;
        if len <= 4 {
            return Some(e[8..8 + len as usize].to_vec());
        }
        let off = u64::from(self.endian.u32(&e[8..]));
        (len <= 1 << 20).then(|| self.src.bytes(self.base + off, len).ok()).flatten()
    }

    pub fn text(&self, ifd: &Entries, tag: u16) -> Option<String> {
        let v = self.value(ifd.get(&tag)?)?;
        let end = v.iter().position(|b| *b == 0).unwrap_or(v.len());
        let s = String::from_utf8_lossy(&v[..end]).trim().to_owned();
        (!s.is_empty()).then_some(s)
    }

    fn degrees(&self, ifd: &Entries, tag: u16) -> Option<f64> {
        let v = self.value(ifd.get(&tag)?)?;
        if v.len() < 24 {
            return None;
        }
        let part = |i: usize| {
            let n = f64::from(self.endian.u32(&v[i * 8..]));
            let d = f64::from(self.endian.u32(&v[i * 8 + 4..]));
            if d == 0.0 { 0.0 } else { n / d }
        };
        Some(part(0) + part(1) / 60.0 + part(2) / 3600.0)
    }

    pub fn gps(&self, gps: &Entries) -> Option<(f64, f64)> {
        let sign = |tag, neg: &str| {
            if self.text(gps, tag).is_some_and(|r| r.eq_ignore_ascii_case(neg)) { -1.0 } else { 1.0 }
        };
        let lat = self.degrees(gps, 2)? * sign(1, "S");
        let lon = self.degrees(gps, 4)? * sign(3, "W");
        (lat != 0.0 || lon != 0.0).then_some((lat, lon))
    }
}

/// Collects appended data for [`edit`].
struct Builder {
    out: Vec<u8>,
    e: Endian,
}

impl Builder {
    fn align(&mut self) -> u32 {
        if self.out.len() % 2 == 1 {
            self.out.push(0);
        }
        self.out.len() as u32
    }

    fn set(&mut self, ifd: &mut Entries, tag: u16, kind: u16, count: u32, data: &[u8]) {
        let mut entry = [0; 12];
        entry[..2].copy_from_slice(&self.e.p16(tag));
        entry[2..4].copy_from_slice(&self.e.p16(kind));
        entry[4..8].copy_from_slice(&self.e.p32(count));
        if data.len() <= 4 {
            entry[8..8 + data.len()].copy_from_slice(data);
        } else {
            let at = self.align();
            self.out.extend_from_slice(data);
            entry[8..].copy_from_slice(&self.e.p32(at));
        }
        ifd.insert(tag, entry);
    }

    /// EXIF text is written as UTF-8, matching ExifTool.
    fn text(&mut self, ifd: &mut Entries, tag: u16, s: &str) {
        let mut data: Vec<u8> = s.bytes().filter(|b| *b != 0).collect();
        data.push(0);
        self.set(ifd, tag, ASCII, data.len() as u32, &data);
    }

    fn degrees(&mut self, ifd: &mut Entries, tag: u16, v: f64) {
        const SCALE: u64 = 10_000;
        let total = (v.abs() * 3600.0 * SCALE as f64).round() as u64;
        let (rest, sec) = (total / (60 * SCALE), total % (60 * SCALE));
        let parts = [((rest / 60) as u32, 1), ((rest % 60) as u32, 1), (sec as u32, SCALE as u32)];
        let data: Vec<u8> = parts.iter().flat_map(|(n, d)| [self.e.p32(*n), self.e.p32(*d)]).flatten().collect();
        self.set(ifd, tag, RATIONAL, 3, &data);
    }

    fn directory(&mut self, ifd: &Entries, next: u32) -> u32 {
        let at = self.align();
        self.out.extend_from_slice(&self.e.p16(ifd.len() as u16));
        for e in ifd.values() {
            self.out.extend_from_slice(e);
        }
        self.out.extend_from_slice(&self.e.p32(next));
        at
    }
}

/// Returns `original` (or a fresh block) with `edit` applied.
pub fn edit(original: Option<&[u8]>, edit: &Edit) -> Result<Vec<u8>> {
    let fresh = [b'I', b'I', 42, 0, 0, 0, 0, 0];
    let (block, mut root, next, mut exif, mut gps, e) = match original {
        Some(o) => {
            let t = Tiff::open(o, 0).context("existing EXIF block has no valid header")?;
            let (root, next) = t.ifd(t.first_ifd).context("existing EXIF directory is damaged")?;
            // A pointer to an unreadable directory must not be replaced by an
            // empty one: that would silently drop its tags.
            for tag in [EXIF_IFD, GPS_IFD] {
                if let Some(p) = root.get(&tag) {
                    ensure!(t.ifd(t.endian.u32(&p[8..])).is_some(), "existing EXIF sub-directory is damaged");
                }
            }
            let (exif, gps) = (t.sub(&root, EXIF_IFD), t.sub(&root, GPS_IFD));
            (o, root, next, exif, gps, t.endian)
        }
        None => (&fresh[..], Entries::new(), 0, Entries::new(), Entries::new(), Endian::Little),
    };
    let mut b = Builder { out: block.to_vec(), e };

    if let Some(d) = &edit.description {
        b.text(&mut root, DESCRIPTION, d);
    }
    if let Some(clock) = &edit.clock {
        b.text(&mut root, DATETIME, clock);
        b.text(&mut exif, DATETIME_ORIGINAL, clock);
        b.text(&mut exif, DATETIME_DIGITIZED, clock);
        for tag in [OFFSET_TIME, OFFSET_ORIGINAL, OFFSET_DIGITIZED] {
            match &edit.offset {
                Some(o) => b.text(&mut exif, tag, o),
                // A leftover offset would reinterpret the new clock.
                None => drop(exif.remove(&tag)),
            }
        }
        exif.entry(0x9000).or_insert_with(|| {
            let mut v = [0; 12];
            v[..2].copy_from_slice(&e.p16(0x9000));
            v[2..4].copy_from_slice(&e.p16(7));
            v[4..8].copy_from_slice(&e.p32(4));
            v[8..].copy_from_slice(b"0232");
            v
        });
        let at = b.directory(&exif, 0);
        b.set(&mut root, EXIF_IFD, LONG, 1, &e.p32(at));
    }
    if let Some((lat, lon)) = edit.gps {
        b.set(&mut gps, 0, 1, 4, &[2, 3, 0, 0]);
        b.text(&mut gps, 1, if lat < 0.0 { "S" } else { "N" });
        b.degrees(&mut gps, 2, lat);
        b.text(&mut gps, 3, if lon < 0.0 { "W" } else { "E" });
        b.degrees(&mut gps, 4, lon);
        let at = b.directory(&gps, 0);
        b.set(&mut root, GPS_IFD, LONG, 1, &e.p32(at));
    }
    let at = b.directory(&root, next);
    b.out[4..8].copy_from_slice(&e.p32(at));
    Ok(b.out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn full() -> Edit {
        Edit {
            clock: Some("2020:01:02 03:04:05".into()),
            offset: Some("+02:00".into()),
            unix: None,
            gps: Some((-33.856784, 151.215297)),
            description: Some("Grüße 🎉".into()),
        }
    }

    #[test]
    fn writes_and_reads_a_fresh_block() {
        let out = edit(None, &full()).unwrap();
        let t = Tiff::open(&out[..], 0).unwrap();
        let root = t.root();
        assert_eq!(t.text(&root, DESCRIPTION).as_deref(), Some("Grüße 🎉"));
        let exif = t.sub(&root, EXIF_IFD);
        assert_eq!(t.text(&exif, DATETIME_ORIGINAL).as_deref(), Some("2020:01:02 03:04:05"));
        assert_eq!(t.text(&exif, OFFSET_ORIGINAL).as_deref(), Some("+02:00"));
        let (lat, lon) = t.gps(&t.sub(&root, GPS_IFD)).unwrap();
        assert!((lat + 33.856784).abs() < 1e-6 && (lon - 151.215297).abs() < 1e-6);
    }

    #[test]
    fn keeps_existing_bytes_and_tags() {
        for e in [Endian::Little, Endian::Big] {
            // IFD0 { Make, ExifIFD { MakerNote } } -> next IFD at 0x1234.
            let mut b = Builder { out: Vec::new(), e };
            b.out.extend_from_slice(if e == Endian::Little { b"II" } else { b"MM" });
            b.out.extend_from_slice(&e.p16(42));
            b.out.extend_from_slice(&[0; 4]);
            let (mut root, mut exif) = (Entries::new(), Entries::new());
            b.set(&mut exif, 0x927C, 7, 9, b"MAKERNOTE");
            let at = b.directory(&exif, 0);
            b.set(&mut root, EXIF_IFD, LONG, 1, &e.p32(at));
            b.text(&mut root, 0x010F, "Camera");
            let at = b.directory(&root, 0x1234);
            b.out[4..8].copy_from_slice(&e.p32(at));
            let before = b.out;

            let after = edit(Some(&before), &full()).unwrap();
            assert_eq!(after[8..before.len()], before[8..], "old bytes must not move");
            let t = Tiff::open(&after[..], 0).unwrap();
            let (root, next) = t.ifd(t.first_ifd).unwrap();
            assert_eq!(next, 0x1234, "thumbnail directory link survives");
            assert_eq!(t.text(&root, 0x010F).as_deref(), Some("Camera"));
            assert_eq!(t.text(&t.sub(&root, EXIF_IFD), 0x927C).as_deref(), Some("MAKERNOTE"));
        }
    }

    #[test]
    fn refuses_damaged_blocks() {
        assert!(edit(Some(b"garbage!"), &full()).is_err());
        assert!(edit(Some(b"II*\0\xff\xff\xff\x00"), &full()).is_err());
    }

    #[test]
    fn hostile_input_does_not_panic() {
        let seed = edit(None, &full()).unwrap();
        for i in 0..seed.len() {
            for v in [0, 1, 0x7f, 0xff] {
                let mut m = seed.clone();
                m[i] = v;
                if let Some(t) = Tiff::open(&m[..], 0) {
                    let r = t.root();
                    t.gps(&t.sub(&r, GPS_IFD));
                    t.text(&t.sub(&r, EXIF_IFD), DATETIME_ORIGINAL);
                }
                let _ = edit(Some(&m), &full());
                let _ = edit(Some(&m[..i]), &full());
            }
        }
    }
}
