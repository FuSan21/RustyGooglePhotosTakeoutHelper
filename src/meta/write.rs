//! Embedding metadata natively. Images are rewritten to a temporary file that
//! replaces the original only once complete.

use super::read::{self, Embedded};
use super::{Edit, FileSource, jpeg, mp4, png, webp};
use crate::mime;
use crate::place::patiently;
use anyhow::{Context, Result, bail};
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};

pub fn supported(mime: &str) -> bool {
    matches!(mime, "image/jpeg" | "image/png" | "image/webp") || mime::is_iso_video(mime)
}

/// Images up to this size are edited in memory with a single read.
const IN_MEMORY: u64 = 64 * 1024 * 1024;

/// Reads what the file contains, lets `decide` choose the edit and applies it.
/// Returns the edit; an empty one means the file was not touched.
pub fn update(path: &Path, mime: &str, decide: impl FnOnce(&Embedded) -> Edit) -> (Edit, Result<()>) {
    if mime::is_iso_video(mime) || fs::metadata(path).is_ok_and(|m| m.len() > IN_MEMORY) {
        let edit = decide(&read::read(path, mime).unwrap_or_default());
        let r = write(path, mime, &edit);
        return (edit, r);
    }
    match fs::read(path) {
        Ok(bytes) => {
            let edit = decide(&read::read_source(&bytes[..], mime));
            let r = if edit.is_empty() { Ok(()) } else { write_image(path, mime, &bytes, &edit) };
            (edit, r)
        }
        Err(e) => (decide(&Embedded::default()), Err(e.into())),
    }
}

fn write_image(path: &Path, mime: &str, bytes: &[u8], edit: &Edit) -> Result<()> {
    let (range, new) = match mime {
        "image/jpeg" => jpeg::exif_patch(bytes, edit)?,
        "image/png" => png::patch(bytes, edit)?,
        "image/webp" => (0..bytes.len() as u64, webp::rewrite(bytes, edit)?),
        m => bail!("{m} cannot be written natively"),
    };
    replace(path, |f| {
        f.write_all(&bytes[..range.start as usize])?;
        f.write_all(&new)?;
        f.write_all(&bytes[range.end as usize..])
    })
}

pub fn write(path: &Path, mime: &str, edit: &Edit) -> Result<()> {
    if edit.is_empty() {
        return Ok(());
    }
    if mime::is_iso_video(mime) {
        return mp4::write(path, edit);
    }
    if mime == "image/jpeg" && fs::metadata(path)?.len() > IN_MEMORY {
        let (range, bytes) = jpeg::exif_patch(&FileSource::open(path)?, edit)?;
        return splice(path, range, &bytes);
    }
    write_image(path, mime, &fs::read(path)?, edit)
}

/// Replaces `range` of a large file with `bytes`.
fn splice(path: &Path, range: Range<u64>, bytes: &[u8]) -> Result<()> {
    let mut src = File::open(path)?;
    replace(path, |out| {
        io::copy(&mut (&mut src).take(range.start), out)?;
        out.write_all(bytes)?;
        src.seek(SeekFrom::Start(range.end))?;
        io::copy(&mut src, out).map(drop)
    })
}

fn replace(path: &Path, fill: impl FnOnce(&mut File) -> io::Result<()>) -> Result<()> {
    let tmp = temp_path(path);
    let result = File::create(&tmp).and_then(|mut f| fill(&mut f)).and_then(|()| patiently(|| fs::rename(&tmp, path)));
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result.with_context(|| format!("could not rewrite {}", path.display()))
}

pub fn temp_path(path: &Path) -> PathBuf {
    let mut n = path.file_name().unwrap_or_default().to_owned();
    n.push(".gpth-tmp");
    path.with_file_name(n)
}

/// Convenience for in-memory JPEG edits.
pub fn insert_app1(jpeg_bytes: &[u8], id: &[u8], payload: &[u8]) -> Result<Vec<u8>> {
    let at = jpeg::segments(jpeg_bytes)?
        .iter()
        .take_while(|s| s.marker == 0xE0 || (s.marker == 0xE1 && s.starts_with(jpeg_bytes, jpeg::EXIF_ID)))
        .last()
        .map_or(2, |s| s.range.end) as usize;
    Ok([&jpeg_bytes[..at], &jpeg::app1(id, payload)?, &jpeg_bytes[at..]].concat())
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::dates::parse_date;
    use crate::meta::read::read;

    /// 1x1 images, structurally valid.
    pub const JPEG: &[u8] = &[
        0xFF, 0xD8, 0xFF, 0xE0, 0, 16, b'J', b'F', b'I', b'F', 0, 1, 1, 0, 0, 1, 0, 1, 0, 0, 0xFF, 0xDB, 0, 4, 0, 1,
        0xFF, 0xDA, 0, 4, 1, 1, 0x55, 0xFF, 0x00, 0x66, 0xFF, 0xD9,
    ];
    pub fn png() -> Vec<u8> {
        let mut v = b"\x89PNG\r\n\x1a\n".to_vec();
        for (k, d) in [(b"IHDR", &[0, 0, 0, 1, 0, 0, 0, 1, 8, 0, 0, 0, 0][..]), (b"IDAT", b"xx"), (b"IEND", b"")] {
            v.extend_from_slice(&(d.len() as u32).to_be_bytes());
            v.extend_from_slice(k);
            v.extend_from_slice(d);
            let mut c = flate2::Crc::new();
            c.update(k);
            c.update(d);
            v.extend_from_slice(&c.sum().to_be_bytes());
        }
        v
    }
    pub fn webp() -> Vec<u8> {
        let vp8l = [0x2F, 4, 0xC0, 0, 0, 9, 9]; // 5x4, odd length
        let mut v = b"RIFF\0\0\0\0WEBPVP8L\x07\0\0\0".to_vec();
        v.extend_from_slice(&vp8l);
        v.push(0);
        let n = (v.len() - 8) as u32;
        v[4..8].copy_from_slice(&n.to_le_bytes());
        v
    }

    #[test]
    fn round_trips_every_native_format() {
        let dir = tempfile::tempdir().unwrap();
        let video = mp4::tests::sample(0, false);
        let motion = [JPEG, b"trailing motion video"].concat();
        for (name, mime, bytes) in [
            ("a.jpg", "image/jpeg", JPEG.to_vec()),
            ("m.jpg", "image/jpeg", motion),
            ("a.png", "image/png", png()),
            ("a.webp", "image/webp", webp()),
            ("a.mp4", "video/mp4", video),
        ] {
            let p = dir.path().join(name);
            fs::write(&p, &bytes).unwrap();
            let e = Edit {
                clock: Some("2020:01:02 03:04:05".into()),
                offset: Some("+00:00".into()),
                unix: Some(1577934245),
                gps: Some((48.8584, 2.2945)),
                description: Some("Été 🎉".into()),
            };
            write(&p, mime, &e).unwrap();
            // A second edit must replace, not duplicate.
            if !mime::is_video(mime) {
                write(&p, mime, &Edit { gps: Some((-1.0, 2.0)), ..Default::default() }).unwrap();
            }
            let r = read(&p, mime).unwrap();
            let clock = r.date.unwrap().exif_clock(None);
            assert_eq!(clock, "2020:01:02 03:04:05", "{name}");
            let gps = r.gps.unwrap();
            let want = if mime::is_video(mime) { (48.8584, 2.2945) } else { (-1.0, 2.0) };
            assert!((gps.0 - want.0).abs() < 1e-4 && (gps.1 - want.1).abs() < 1e-4, "{name}: {gps:?}");
            if !mime::is_video(mime) {
                assert_eq!(r.description.as_deref(), Some("Été 🎉"), "{name}");
            }
            if name == "m.jpg" {
                assert!(fs::read(&p).unwrap().ends_with(b"trailing motion video"));
            }
        }
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 5, "no temporary files left");
    }

    #[test]
    fn webp_becomes_a_valid_extended_file() {
        let e = Edit { clock: Some("2020:01:02 03:04:05".into()), ..Default::default() };
        let out = webp::rewrite(&webp(), &e).unwrap();
        let kinds: Vec<_> = webp::chunks(&out[..]).unwrap().iter().map(|c| c.kind).collect();
        assert_eq!(kinds, [*b"VP8X", *b"VP8L", *b"EXIF"]);
        assert_eq!(out[24..30], [4, 0, 0, 3, 0, 0], "canvas is 5x4");
        assert_eq!(u32::from_le_bytes(out[4..8].try_into().unwrap()) as usize, out.len() - 8);
    }

    #[test]
    fn damaged_files_are_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let e = Edit { clock: Some("2020:01:02 03:04:05".into()), ..Default::default() };
        for (mime, bytes) in [("image/jpeg", &JPEG[..12]), ("image/png", &png()[..20]), ("image/webp", &b"RIFF"[..])] {
            let p = dir.path().join("x");
            fs::write(&p, bytes).unwrap();
            assert!(write(&p, mime, &e).is_err());
            assert_eq!(fs::read(&p).unwrap(), bytes);
        }
    }

    #[test]
    fn image_end_skips_stuffed_bytes_and_thumbnails() {
        assert_eq!(jpeg::image_end(JPEG), Some(JPEG.len()));
        let with_thumb = insert_app1(JPEG, b"Exif\0\0", JPEG).unwrap();
        let motion = [&with_thumb[..], b"video"].concat();
        assert_eq!(jpeg::image_end(&motion), Some(with_thumb.len()));
        assert_eq!(jpeg::image_end(&JPEG[..20]), None);
    }

    #[test]
    fn exif_is_preferred_over_xmp_but_xmp_is_read() {
        let packet = crate::meta::xmp::packet(
            &Edit { clock: Some("2011:01:01 01:01:01".into()), ..Default::default() },
            &Default::default(),
        );
        let j = insert_app1(JPEG, crate::meta::xmp::JPEG_NS, packet.as_bytes()).unwrap();
        let r = crate::meta::read::read_source(&j[..], "image/jpeg");
        assert_eq!(r.date, parse_date("2011-01-01 01:01:01"));
    }
}
