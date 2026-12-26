//! ISO base media files: MP4, MOV, 3GP, and the HEIC/AVIF/CR3/JXL still
//! formats built on the same box structure.

use super::{Edit, Source, xmp};
use crate::dates::{Taken, parse_date, plausible};
use anyhow::{Context, Result, bail, ensure};
use chrono::DateTime;
use std::fs::OpenOptions;
use std::io::{Seek, SeekFrom, Write};
use std::path::Path;

/// Seconds between the QuickTime epoch (1904) and the Unix epoch.
const EPOCH: i64 = 2_082_844_800;
const XMP_UUID: [u8; 16] =
    [0xBE, 0x7A, 0xCF, 0xCB, 0x97, 0xA9, 0x42, 0xE8, 0x9C, 0x71, 0x99, 0x94, 0x91, 0xE3, 0xAF, 0xAC];
const CR3_UUID: [u8; 16] =
    [0x85, 0xC0, 0xB6, 0x87, 0x82, 0x0F, 0x11, 0xE0, 0x81, 0x11, 0xF4, 0xCE, 0x46, 0x2B, 0x6A, 0x48];
const XYZ: &[u8; 4] = b"\xA9xyz";

#[derive(Debug, Clone)]
pub struct Atom {
    pub kind: [u8; 4],
    pub start: u64,
    pub body: u64,
    pub end: u64,
    /// Size field 0: extends to the end of the file.
    open: bool,
}

/// Consecutive boxes that exactly fill `from..to`.
pub fn atoms<S: Source + ?Sized>(src: &S, from: u64, to: u64) -> Result<Vec<Atom>> {
    let (mut at, mut out) = (from, Vec::new());
    while at + 8 <= to {
        let h: [u8; 8] = src.array(at)?;
        let kind = [h[4], h[5], h[6], h[7]];
        let (size, head) = match u32::from_be_bytes([h[0], h[1], h[2], h[3]]) {
            0 => (to - at, 8),
            1 => (u64::from_be_bytes(src.array(at + 8)?), 16),
            n => (u64::from(n), 8),
        };
        ensure!(size >= head && at.checked_add(size).is_some_and(|e| e <= to), "damaged box structure");
        out.push(Atom { kind, start: at, body: at + head, end: at + size, open: h[..4] == [0; 4] });
        ensure!(out.len() < 100_000, "damaged box structure");
        at += size;
    }
    // QuickTime ends some containers with a 32-bit zero.
    ensure!(at == to || to - at == 4, "damaged box structure");
    Ok(out)
}

fn child<S: Source + ?Sized>(src: &S, parent: &Atom, skip: u64, kind: &[u8; 4]) -> Option<Atom> {
    atoms(src, parent.body + skip, parent.end).ok()?.into_iter().find(|a| &a.kind == kind)
}

fn top<S: Source + ?Sized>(src: &S, kind: &[u8; 4]) -> Option<Atom> {
    // Tolerates trailing junk, unlike `atoms`.
    let mut at = 0;
    for _ in 0..100_000 {
        let h: [u8; 8] = src.array(at).ok()?;
        let size = match u32::from_be_bytes([h[0], h[1], h[2], h[3]]) {
            0 => src.size() - at,
            1 => u64::from_be_bytes(src.array(at + 8).ok()?),
            n => u64::from(n),
        };
        let end = at.checked_add(size.max(8)).filter(|e| *e <= src.size())?;
        if h[4..] == kind[..] {
            return atoms(src, at, end).ok()?.into_iter().next();
        }
        at = end;
    }
    None
}

fn body<S: Source + ?Sized>(src: &S, a: &Atom) -> Option<Vec<u8>> {
    src.bytes(a.body, a.end - a.body).ok()
}

fn be(b: &[u8]) -> u64 {
    b.iter().fold(0, |v, x| v << 8 | u64::from(*x))
}

// ───────────────────────────── reading videos ─────────────────────────────

#[derive(Debug, Default, PartialEq)]
pub struct Video {
    pub date: Option<Taken>,
    pub gps: Option<(f64, f64)>,
}

fn header_time(b: &[u8]) -> Option<Taken> {
    let secs = if b.first()? == &1 { be(b.get(4..12)?) } else { be(b.get(4..8)?) } as i64;
    let t = DateTime::from_timestamp(secs.checked_sub(EPOCH)?, 0)?;
    (secs != 0 && plausible(t.naive_utc())).then_some(Taken::Utc(t))
}

/// `+27.5916+086.5640+8850/`
fn iso6709(s: &str) -> Option<(f64, f64)> {
    let s = s.trim().trim_end_matches('/');
    let mut cuts: Vec<usize> = s.match_indices(['+', '-']).map(|(i, _)| i).collect();
    cuts.push(s.len());
    let part = |i: usize| s.get(*cuts.get(i)?..*cuts.get(i + 1)?)?.parse::<f64>().ok();
    let (lat, lon) = (part(0)?, part(1)?);
    ((lat != 0.0 || lon != 0.0) && lat.abs() <= 90.0 && lon.abs() <= 180.0).then_some((lat, lon))
}

/// Apple's `mdta` metadata list.
fn apple_keys<S: Source + ?Sized>(src: &S, moov: &Atom) -> Vec<(String, String)> {
    let read = || -> Option<Vec<(String, String)>> {
        let meta = child(src, moov, 0, b"meta")?;
        let keys = body(src, &child(src, &meta, 0, b"keys")?)?;
        let mut names = Vec::new();
        let mut at = 8;
        while let Some(size) = keys.get(at..at + 4).map(|b| be(b) as usize).filter(|s| *s >= 8) {
            names.push(String::from_utf8_lossy(keys.get(at + 8..at + size)?).into_owned());
            at += size;
        }
        let ilst = child(src, &meta, 0, b"ilst")?;
        let items = atoms(src, ilst.body, ilst.end).ok()?;
        Some(
            items
                .iter()
                .filter_map(|i| {
                    let name = names.get((be(&i.kind) as usize).checked_sub(1)?)?;
                    let data = body(src, &child(src, i, 0, b"data")?)?;
                    Some((name.clone(), String::from_utf8_lossy(data.get(8..)?).into_owned()))
                })
                .collect(),
        )
    };
    read().unwrap_or_default()
}

pub fn read_video<S: Source + ?Sized>(src: &S) -> Option<Video> {
    let moov = top(src, b"moov")?;
    let keys = apple_keys(src, &moov);
    let key = |k: &str| keys.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
    let header = || header_time(&body(src, &child(src, &moov, 0, b"mvhd")?)?);
    let xyz = || {
        let b = body(src, &child(src, &child(src, &moov, 0, b"udta")?, 0, XYZ)?)?;
        iso6709(&String::from_utf8_lossy(b.get(4..)?))
    };
    Some(Video {
        date: key("com.apple.quicktime.creationdate").and_then(parse_date).or_else(header),
        gps: key("com.apple.quicktime.location.ISO6709").and_then(iso6709).or_else(xyz),
    })
}

// ───────────────────────────── EXIF in stills ─────────────────────────────

/// Offset of the TIFF header inside a HEIC/AVIF file.
pub fn heif_exif<S: Source + ?Sized>(src: &S) -> Option<u64> {
    let meta = top(src, b"meta")?;
    let iinf = body(src, &child(src, &meta, 4, b"iinf")?)?;
    let skip = if iinf[0] == 0 { 6 } else { 8 };
    let id = atoms(&iinf[..], skip, iinf.len() as u64).ok()?.iter().find_map(|a| {
        let b = iinf.get(a.body as usize..a.end as usize)?;
        let (id, kind) = match b.first()? {
            2 => (be(b.get(4..6)?), b.get(8..12)?),
            3 => (be(b.get(4..8)?), b.get(10..14)?),
            _ => return None,
        };
        (&a.kind == b"infe" && kind == b"Exif").then_some(id)
    })?;

    let b = body(src, &child(src, &meta, 4, b"iloc")?)?;
    let version = *b.first()?;
    let (offset_size, length_size) = (usize::from(b.get(4)? >> 4), usize::from(b[4] & 15));
    let (base_size, index_size) = (usize::from(b.get(5)? >> 4), if version > 0 { usize::from(b[5] & 15) } else { 0 });
    let mut at = 6;
    let mut take = |n: usize| {
        let v = b.get(at..at + n).map(be);
        at += n;
        v
    };
    let wide = if version < 2 { 2 } else { 4 };
    for _ in 0..take(wide)? {
        let item = take(wide)?;
        let method = if version > 0 { take(2)? & 15 } else { 0 };
        take(2)?;
        let base = take(base_size)?;
        let mut first = None;
        for _ in 0..take(2)? {
            take(index_size)?;
            let off = take(offset_size)?;
            take(length_size)?;
            first.get_or_insert(off);
        }
        if item == id {
            let mut pos = base.checked_add(first?)?;
            if method == 1 {
                pos = pos.checked_add(child(src, &meta, 4, b"idat")?.body)?;
            }
            // Item data: 32-bit offset to the TIFF header, usually past "Exif\0\0".
            return pos.checked_add(4 + be(&src.array::<4>(pos).ok()?));
        }
    }
    None
}

/// TIFF headers of the CMT1 (camera), CMT2 (EXIF) and CMT4 (GPS) blocks.
pub fn cr3_blocks<S: Source + ?Sized>(src: &S) -> Option<[Option<u64>; 3]> {
    let moov = top(src, b"moov")?;
    let canon = atoms(src, moov.body, moov.end)
        .ok()?
        .into_iter()
        .find(|a| &a.kind == b"uuid" && src.array::<16>(a.body).is_ok_and(|u| u == CR3_UUID))?;
    let inner = atoms(src, canon.body + 16, canon.end).ok()?;
    let at = |k: &[u8; 4]| inner.iter().find(|a| &a.kind == k).map(|a| a.body);
    Some([at(b"CMT1"), at(b"CMT2"), at(b"CMT4")])
}

pub fn jxl_exif<S: Source + ?Sized>(src: &S) -> Option<u64> {
    let a = top(src, b"Exif")?;
    a.body.checked_add(4 + be(&src.array::<4>(a.body).ok()?))
}

// ───────────────────────────── writing videos ─────────────────────────────

fn atom(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(body.len() + 8);
    v.extend_from_slice(&(body.len() as u32 + 8).to_be_bytes());
    v.extend_from_slice(kind);
    v.extend_from_slice(body);
    v
}

/// Fills unset creation times in movie, track and media headers.
fn fill_times(moov: &mut [u8], from: usize, to: usize, time: u64) -> Result<bool> {
    let mut changed = false;
    for a in atoms(&*moov, from as u64, to as u64)? {
        let (body, end) = (a.body as usize, a.end as usize);
        match &a.kind {
            b"trak" | b"mdia" => changed |= fill_times(moov, body, end, time)?,
            b"mvhd" | b"tkhd" | b"mdhd" => {
                ensure!(end - body >= 20, "damaged movie header");
                if header_time(&moov[body..end]).is_some() {
                    continue;
                }
                if moov[body] == 1 {
                    for at in [body + 4, body + 12] {
                        moov[at..at + 8].copy_from_slice(&time.to_be_bytes());
                    }
                } else {
                    let t = u32::try_from(time).context("date does not fit into the movie header")?;
                    for at in [body + 4, body + 8] {
                        moov[at..at + 4].copy_from_slice(&t.to_be_bytes());
                    }
                }
                changed = true;
            }
            _ => {}
        }
    }
    Ok(changed)
}

/// Adds a location to the `moov` box (given including its header).
fn add_location(moov: &[u8], (lat, lon): (f64, f64)) -> Result<Vec<u8>> {
    let text = format!("{lat:+08.4}{lon:+09.4}/");
    let mut xyz = (text.len() as u16).to_be_bytes().to_vec();
    xyz.extend_from_slice(&0x15C7u16.to_be_bytes()); // language: undetermined
    xyz.extend_from_slice(text.as_bytes());
    let xyz = atom(XYZ, &xyz);

    let mut out = moov[8..].to_vec();
    match atoms(&out[..], 0, out.len() as u64)?.iter().find(|a| &a.kind == b"udta") {
        Some(u) => {
            ensure!(u.body - u.start == 8, "unsupported user data box");
            let (s, e) = (u.start as usize, u.end as usize);
            let mut inner = xyz;
            for c in atoms(&out[..], u.body, u.end)?.iter().filter(|c| &c.kind != XYZ) {
                inner.extend_from_slice(&out[c.start as usize..c.end as usize]);
            }
            out.splice(s..e, atom(b"udta", &inner));
        }
        None => out.extend_from_slice(&atom(b"udta", &xyz)),
    }
    Ok(atom(b"moov", &out))
}

/// Embeds `edit` without moving any media data.
///
/// Header times are patched in place. Anything that grows the index is written
/// as a new `moov` at the end of the file, after which the old one is turned
/// into free space by a single 4-byte write; media offsets stay valid because
/// `mdat` never moves.
pub fn write(path: &Path, edit: &Edit) -> Result<()> {
    let (moov, mut buf, end, has_xmp) = {
        let src = super::FileSource::open(path)?;
        let all = atoms(&src, 0, src.size())?;
        ensure!(all.iter().all(|a| &a.kind != b"moof"), "fragmented video");
        ensure!(all.iter().all(|a| !a.open), "video data has no declared size");
        let [moov] = &all.iter().filter(|a| &a.kind == b"moov").collect::<Vec<_>>()[..] else {
            bail!("video has no single index");
        };
        ensure!(moov.body - moov.start == 8, "unsupported video index");
        let has_xmp = all.iter().any(|a| &a.kind == b"uuid" && src.array::<16>(a.body).is_ok_and(|u| u == XMP_UUID));
        let buf = src.bytes(moov.start, moov.end - moov.start)?;
        ((*moov).clone(), buf, all.last().map_or(0, |a| a.end), has_xmp)
    };
    ensure!(edit.description.is_none() || !has_xmp, "video already carries XMP metadata");

    let mut patched = false;
    if let Some(t) = edit.unix {
        let time = u64::try_from(t + EPOCH).context("date predates the QuickTime epoch")?;
        let len = buf.len();
        patched = fill_times(&mut buf, 8, len, time)?;
    }
    let mut tail = Vec::new();
    if let Some(gps) = edit.gps {
        tail = add_location(&buf, gps)?;
    }
    if edit.description.is_some() {
        let mut data = XMP_UUID.to_vec();
        data.extend_from_slice(xmp::packet(edit, &xmp::Extra::default()).as_bytes());
        tail.extend_from_slice(&atom(b"uuid", &data));
    }

    let mut f = OpenOptions::new().write(true).open(path)?;
    if !tail.is_empty() {
        f.seek(SeekFrom::Start(end))?;
        if let Err(e) = f.write_all(&tail) {
            let _ = f.set_len(end);
            return Err(e.into());
        }
    }
    if edit.gps.is_some() {
        f.seek(SeekFrom::Start(moov.start + 4))?;
        f.write_all(b"free")?;
    } else if patched {
        f.seek(SeekFrom::Start(moov.start))?;
        f.write_all(&buf)?;
    }
    Ok(())
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A tiny but structurally complete video. `time` is the header timestamp.
    pub fn sample(time: u32, moov_first: bool) -> Vec<u8> {
        let header = |n: usize| {
            let mut b = vec![0; n];
            b[4..8].copy_from_slice(&time.to_be_bytes());
            b
        };
        let mdia = atom(b"mdia", &atom(b"mdhd", &header(24)));
        let trak = atom(b"trak", &[atom(b"tkhd", &header(84)), mdia].concat());
        let moov = atom(b"moov", &[atom(b"mvhd", &header(100)), trak].concat());
        let ftyp = atom(b"ftyp", b"isom\0\0\x02\0isommp42");
        let mdat = atom(b"mdat", &[7; 5000]);
        if moov_first { [ftyp, moov, mdat].concat() } else { [ftyp, mdat, moov].concat() }
    }

    #[test]
    fn writes_date_location_and_caption_without_moving_media() {
        for first in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let p = dir.path().join("v.mp4");
            let before = sample(0, first);
            std::fs::write(&p, &before).unwrap();
            let e = Edit {
                clock: Some("2020:01:02 03:04:05".into()),
                offset: Some("+00:00".into()),
                unix: Some(1577934245),
                gps: Some((-33.8568, 151.2153)),
                description: Some("Caption".into()),
            };
            write(&p, &e).unwrap();
            let after = std::fs::read(&p).unwrap();
            let at = |b: &[u8]| b.windows(4).position(|w| w == b"mdat").unwrap();
            assert_eq!(at(&before), at(&after));
            assert_eq!(after[at(&after)..][..5000], before[at(&before)..][..5000]);
            atoms(&after[..], 0, after.len() as u64).expect("valid structure");
            let v = read_video(&after[..]).unwrap();
            assert_eq!(v.date, Taken::from_timestamp(1577934245));
            assert_eq!(v.gps, Some((-33.8568, 151.2153)));
            assert!(String::from_utf8_lossy(&after).contains("Caption"));
            // Track and media headers are filled as well.
            assert!(write(&p, &Edit { unix: Some(1), ..Default::default() }).is_ok());
            assert_eq!(read_video(&std::fs::read(&p).unwrap()[..]).unwrap().date, v.date, "valid dates are kept");
        }
    }

    #[test]
    fn refuses_structures_it_cannot_edit_safely() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("v.mp4");
        let edit = Edit { unix: Some(1577934245), gps: Some((1.0, 2.0)), ..Default::default() };
        for bytes in [
            [sample(0, true), atom(b"moof", &[])].concat(),
            [sample(0, true), b"trailing junk that is no box".to_vec()].concat(),
            b"not a video".to_vec(),
        ] {
            std::fs::write(&p, &bytes).unwrap();
            assert!(write(&p, &edit).is_err());
            assert_eq!(std::fs::read(&p).unwrap(), bytes, "file must stay untouched");
        }
    }

    #[test]
    fn parses_locations() {
        assert_eq!(iso6709("+27.5916+086.5640+8850/"), Some((27.5916, 86.564)));
        assert_eq!(iso6709("-33.8568+151.2153/"), Some((-33.8568, 151.2153)));
        assert_eq!(iso6709("+00.0000+000.0000/"), None);
        assert_eq!(iso6709("junk"), None);
    }

    #[test]
    fn hostile_input_does_not_panic() {
        let seed = sample(3_600_000_000, true);
        for i in 0..400 {
            for v in [0, 1, 0x7f, 0xff] {
                let mut m = seed.clone();
                m[i] = v;
                read_video(&m[..]);
                heif_exif(&m[..]);
                cr3_blocks(&m[..]);
            }
        }
    }
}
