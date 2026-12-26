//! Motion photos: splitting and building JPEG files with an appended video.

use crate::meta::{jpeg, write::insert_app1, xmp};
use anyhow::{Context, Result, ensure};
use std::ops::Range;

/// Start of an MP4 `ftyp` box at or after `from`.
fn find_video(b: &[u8], from: usize) -> Option<usize> {
    let tail = b.get(from..)?;
    tail.windows(8).enumerate().find_map(|(i, w)| {
        let plausible = &w[4..] == b"ftyp" && w[..3] == [0; 3] && (12..=128).contains(&w[3]);
        plausible.then_some(from + i)
    })
}

/// Splits a motion photo into (still, video). `None` for ordinary photos.
pub fn split(b: &[u8]) -> Option<(&[u8], &[u8])> {
    let end = jpeg::image_end(b)?;
    let at = find_video(b, end)?;
    Some((&b[..at], &b[at..]))
}

fn is_motion_xmp(seg: &[u8]) -> bool {
    let has = |n: &[u8]| seg.windows(n.len()).any(|w| w == n);
    has(b"MicroVideo") || has(b"MotionPhoto")
}

/// Removes XMP packets that announce an embedded video.
fn without_motion_xmp(b: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(b.len());
    let mut from = 0;
    for s in jpeg::segments(b)? {
        let r: Range<usize> = s.range.start as usize..s.range.end as usize;
        if s.marker == 0xE1 && s.starts_with(b, xmp::JPEG_NS) && is_motion_xmp(&b[r.clone()]) {
            out.extend_from_slice(&b[from..r.start]);
            from = r.end;
        }
    }
    out.extend_from_slice(&b[from..]);
    Ok(out)
}

/// The plain still image of a motion photo.
pub fn still(b: &[u8]) -> Result<Vec<u8>> {
    let end = jpeg::image_end(b).context("no complete JPEG image found")?;
    without_motion_xmp(&b[..end])
}

/// A complete JPEG embedded in an MP4 container, if there is one. Every
/// candidate is validated marker by marker, since `FF D8` also occurs by
/// chance inside compressed video.
pub fn embedded_still(b: &[u8]) -> Option<&[u8]> {
    let mut from = 0;
    loop {
        let at = from + b[from..].windows(3).position(|w| w == [0xFF, 0xD8, 0xFF])?;
        if let Some(len) = jpeg::image_end(&b[at..])
            && len > 1024
            && jpeg::segments(&b[at..at + len]).is_ok_and(|s| s.iter().any(|s| matches!(s.marker, 0xC0..=0xC2)))
        {
            return Some(&b[at..at + len]);
        }
        from = at + 3;
    }
}

/// Builds a motion photo readable as both the old (MicroVideo) and the current
/// (Motion Photo 1.0 container) Google format.
pub fn build(still: &[u8], video: &[u8]) -> Result<Vec<u8>> {
    ensure!(video.len() > 12 && &video[4..8] == b"ftyp", "not an MP4 video");
    let end = jpeg::image_end(still).context("still image is not a complete JPEG")?;
    let clean = without_motion_xmp(&still[..end])?;
    let n = video.len();
    let packet = format!(
        r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about="" xmlns:GCamera="http://ns.google.com/photos/1.0/camera/" xmlns:Container="http://ns.google.com/photos/1.0/container/" xmlns:Item="http://ns.google.com/photos/1.0/container/item/" GCamera:MotionPhoto="1" GCamera:MotionPhotoVersion="1" GCamera:MotionPhotoPresentationTimestampUs="-1" GCamera:MicroVideo="1" GCamera:MicroVideoVersion="1" GCamera:MicroVideoOffset="{n}"><Container:Directory><rdf:Seq><rdf:li rdf:parseType="Resource"><Container:Item Item:Mime="image/jpeg" Item:Semantic="Primary" Item:Length="0" Item:Padding="0"/></rdf:li><rdf:li rdf:parseType="Resource"><Container:Item Item:Mime="video/mp4" Item:Semantic="MotionPhoto" Item:Length="{n}" Item:Padding="0"/></rdf:li></rdf:Seq></Container:Directory></rdf:Description></rdf:RDF></x:xmpmeta>"#
    );
    let mut out = insert_app1(&clean, xmp::JPEG_NS, packet.as_bytes())?;
    out.extend_from_slice(video);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::meta::{mp4::tests::sample, write::tests::JPEG};

    #[test]
    fn build_and_split_are_inverse() {
        let video = sample(1, true);
        let motion = build(JPEG, &video).unwrap();
        let (_, v) = split(&motion).unwrap();
        assert_eq!(v, video);
        assert_eq!(still(&motion).unwrap(), JPEG, "still carries no motion marker");
        let again = build(&motion, &video).unwrap();
        assert_eq!(again, motion, "old markers are replaced, not stacked");
        assert!(String::from_utf8_lossy(&motion).contains(&format!("MicroVideoOffset=\"{}\"", video.len())));
    }

    #[test]
    fn ordinary_files_are_not_motion_photos() {
        assert!(split(JPEG).is_none());
        assert!(split(&sample(1, true)).is_none());
        assert!(build(JPEG, b"nope").is_err());
        assert!(build(b"nope", &sample(1, true)).is_err());
    }

    #[test]
    fn finds_only_real_embedded_images() {
        let mut big = JPEG[..20].to_vec();
        big.extend_from_slice(&[0xFF, 0xC0, 0, 4, 8, 8, 0xFF, 0xDA, 0, 2]);
        big.extend_from_slice(&[0x11; 2000]);
        big.extend_from_slice(&[0xFF, 0xD9]);
        let container = [&b"\0\0\0\x18ftypmp42 \xFF\xD8\xFF\xE0 random "[..], &big, b"rest"].concat();
        assert!(embedded_still(&container) == Some(&big[..]));
        assert_eq!(embedded_still(&sample(1, true)), None);
    }
}
