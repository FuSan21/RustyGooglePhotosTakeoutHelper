//! Media type detection from extensions and leading bytes.

use crate::names::lower_ext;

/// Bytes of header needed to classify any supported format (EBML DocType is
/// the deepest marker).
pub const HEADER_LEN: usize = 1024;

pub const RAW: &str = "image/x-raw";

/// Media type implied by the extension, `None` for non-media extensions.
pub fn from_name(name: &str) -> Option<&'static str> {
    let ext = lower_ext(name);
    let ext = ext.strip_prefix('.')?;
    if is_motion_ext(ext) {
        return Some("video/mp4");
    }
    Some(match ext {
        // Camera RAW formats.
        "dng" | "cr2" | "cr3" | "crw" | "nef" | "nrw" | "arw" | "srf" | "sr2" | "raf" | "orf" | "rw2" | "pef"
        | "srw" | "3fr" | "erf" | "kdc" | "dcr" | "mrw" | "rwl" | "iiq" | "x3f" | "raw" => RAW,
        "jfif" => "image/jpeg",
        "hif" => "image/heif",
        "3ds" => "image/x-3ds",
        "3g2" => "video/3gpp2",
        "3gp" => "video/3gpp",
        "asf" | "asx" => "video/x-ms-asf",
        "avi" => "video/x-msvideo",
        "avif" => "image/avif",
        "bmp" => "image/bmp",
        "btif" => "image/prs.btif",
        "cgm" => "image/cgm",
        "cmx" => "image/x-cmx",
        "djv" | "djvu" => "image/vnd.djvu",
        "dvb" => "video/vnd.dvb.file",
        "dwg" => "image/vnd.dwg",
        "dxf" => "image/vnd.dxf",
        "f4v" => "video/x-f4v",
        "fbs" => "image/vnd.fastbidsheet",
        "fh" | "fh4" | "fh5" | "fh7" | "fhc" => "image/x-freehand",
        "fli" => "video/x-fli",
        "flv" => "video/x-flv",
        "fpx" => "image/vnd.fpx",
        "fst" => "image/vnd.fst",
        "fvt" => "video/vnd.fvt",
        "g3" => "image/g3fax",
        "gif" => "image/gif",
        "h261" => "video/h261",
        "h263" => "video/h263",
        "h264" => "video/h264",
        "heic" => "image/heic",
        "heif" => "image/heif",
        "ico" => "image/x-icon",
        "ief" => "image/ief",
        "jpe" | "jpeg" | "jpg" => "image/jpeg",
        "jpgm" | "jpm" => "video/jpm",
        "jpgv" => "video/jpeg",
        "jxl" => "image/jxl",
        "ktx" => "image/ktx",
        "m1v" | "m2v" | "mpe" | "mpeg" | "mpg" => "video/mpeg",
        "m2t" | "m2ts" | "mts" | "ts" => "video/mp2t",
        "m4u" | "mxu" => "video/vnd.mpegurl",
        "m4v" => "video/x-m4v",
        "mdi" => "image/vnd.ms-modi",
        "mj2" | "mjp2" => "video/mj2",
        "mk3d" | "mks" | "mkv" => "video/x-matroska",
        "mmr" => "image/vnd.fujixerox.edmics-mmr",
        "mng" => "video/x-mng",
        "mov" | "qt" => "video/quicktime",
        "movie" => "video/x-sgi-movie",
        "mp4" | "mp4v" | "mpg4" => "video/mp4",
        "npx" => "image/vnd.net-fpx",
        "ogv" => "video/ogg",
        "pbm" => "image/x-portable-bitmap",
        "pct" | "pic" => "image/x-pict",
        "pcx" => "image/x-pcx",
        "pgm" => "image/x-portable-graymap",
        "png" => "image/png",
        "pnm" => "image/x-portable-anymap",
        "ppm" => "image/x-portable-pixmap",
        "psd" => "image/vnd.adobe.photoshop",
        "pyv" => "video/vnd.ms-playready.media.pyv",
        "ras" => "image/x-cmu-raster",
        "rgb" => "image/x-rgb",
        "rlc" => "image/vnd.fujixerox.edmics-rlc",
        "sgi" => "image/sgi",
        "sid" => "image/x-mrsid-image",
        "smv" => "video/x-smv",
        "sub" => "image/vnd.dvb.subtitle",
        "svg" | "svgz" => "image/svg+xml",
        "tga" => "image/x-tga",
        "tif" | "tiff" => "image/tiff",
        "uvg" | "uvi" | "uvvg" | "uvvi" => "image/vnd.dece.graphic",
        "uvh" | "uvvh" => "video/vnd.dece.hd",
        "uvm" | "uvvm" => "video/vnd.dece.mobile",
        "uvp" | "uvvp" => "video/vnd.dece.pd",
        "uvs" | "uvvs" => "video/vnd.dece.sd",
        "uvu" | "uvvu" => "video/vnd.uvvu.mp4",
        "uvv" | "uvvv" => "video/vnd.dece.video",
        "viv" => "video/vnd.vivo",
        "vob" => "video/x-ms-vob",
        "wbmp" => "image/vnd.wap.wbmp",
        "wdp" => "image/vnd.ms-photo",
        "webm" => "video/webm",
        "webp" => "image/webp",
        "wm" => "video/x-ms-wm",
        "wmv" => "video/x-ms-wmv",
        "wmx" => "video/x-ms-wmx",
        "wvx" => "video/x-ms-wvx",
        "xbm" => "image/x-xbitmap",
        "xif" => "image/vnd.xiff",
        "xpm" => "image/x-xpixmap",
        "xwd" => "image/x-xwindowdump",
        _ => return None,
    })
}

fn is_motion_ext(ext: &str) -> bool {
    matches!(ext, "mp" | "mv" | "cover")
        || ext.strip_prefix("mp~").is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()))
}

/// Pixel motion-photo video parts: `.MP`, `.MV`, `.COVER` and edited `.MP~2`.
pub fn is_motion_photo(name: &str) -> bool {
    lower_ext(name).strip_prefix('.').is_some_and(is_motion_ext)
}

/// Media type implied by the file's leading bytes.
pub fn sniff(h: &[u8]) -> Option<&'static str> {
    if h.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Some("image/jpeg");
    }
    if h.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some("image/png");
    }
    if h.starts_with(b"GIF87a") || h.starts_with(b"GIF89a") {
        return Some("image/gif");
    }
    if h.starts_with(b"II*\0") || h.starts_with(b"MM\0*") {
        return Some("image/tiff");
    }
    if h.len() >= 12 && h.starts_with(b"RIFF") {
        return match &h[8..12] {
            b"WEBP" => Some("image/webp"),
            b"AVI " => Some("video/x-msvideo"),
            _ => None,
        };
    }
    if h.len() >= 12 && &h[4..8] == b"ftyp" {
        return Some(match &h[8..12] {
            b"heic" | b"heix" | b"heim" | b"heis" | b"hevc" => "image/heic",
            b"mif1" | b"msf1" => "image/heif",
            b"avif" | b"avis" => "image/avif",
            b"crx " => RAW,
            b"qt  " => "video/quicktime",
            b if b.starts_with(b"3g2") => "video/3gpp2",
            b if b.starts_with(b"3g") => "video/3gpp",
            b"M4A " | b"M4B " => return None,
            _ => "video/mp4",
        });
    }
    if h.starts_with(&[0xFF, 0x0A]) || h.starts_with(b"\0\0\0\x0cJXL \r\n\x87\n") {
        return Some("image/jxl");
    }
    if h.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]) {
        let head = &h[..h.len().min(256)];
        let has = |n: &[u8]| head.windows(n.len()).any(|w| w == n);
        return if has(b"webm") {
            Some("video/webm")
        } else if has(b"matroska") {
            Some("video/x-matroska")
        } else {
            None
        };
    }
    if h.len() >= 14 && h.starts_with(b"BM") && h[6..10] == [0; 4] {
        return Some("image/bmp");
    }
    if h.starts_with(b"FLV\x01") {
        return Some("video/x-flv");
    }
    if h.starts_with(b"FUJIFILMCCD-RAW") || h.starts_with(b"IIU\0") || h.starts_with(b"IIRO") {
        return Some(RAW);
    }
    None
}

fn preferred_ext(mime: &str) -> Option<&'static str> {
    Some(match mime {
        "image/jpeg" => "jpg",
        "image/png" => "png",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "image/heic" => "heic",
        "image/avif" => "avif",
        "image/jxl" => "jxl",
        "image/bmp" => "bmp",
        "video/mp4" => "mp4",
        "video/quicktime" => "mov",
        "video/x-msvideo" => "avi",
        "video/webm" => "webm",
        "video/x-matroska" => "mkv",
        "video/3gpp" => "3gp",
        "video/x-flv" => "flv",
        _ => return None,
    })
}

/// Extension the file should have instead of its current one, if the content
/// clearly contradicts the name.
pub fn corrected_ext(name: &str, content: &str) -> Option<&'static str> {
    // Motion-photo parts are handled by --transform-pixel-mp. TIFF headers are
    // shared by most RAW formats, so a "mismatch" there means nothing.
    if is_motion_photo(name) || matches!(content, "image/tiff" | RAW) {
        return None;
    }
    let named = from_name(name);
    if named == Some(content) {
        return None;
    }
    // ISO video containers share one structure: phones freely mix brands such
    // as "qt  " in .mp4 or "mp42" in .3gp, and renaming those helps nobody.
    if named.is_some_and(is_iso_video) && is_iso_video(content) {
        return None;
    }
    preferred_ext(content)
}

pub fn is_iso_video(mime: &str) -> bool {
    matches!(mime, "video/mp4" | "video/quicktime" | "video/x-m4v" | "video/3gpp" | "video/3gpp2")
}

pub fn is_video(mime: &str) -> bool {
    mime.starts_with("video/")
}

/// Label of a format ExifTool can only read, never write.
pub fn exiftool_readonly(mime: &str) -> Option<&'static str> {
    Some(match mime {
        "video/x-msvideo" => "AVI",
        "video/x-flv" => "FLV",
        "video/x-matroska" => "MKV",
        "video/webm" => "WEBM",
        "video/mpeg" => "MPEG",
        "video/mp2t" => "MTS",
        "video/x-ms-wmv" => "WMV",
        "image/bmp" => "BMP",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_by_name() {
        assert_eq!(from_name("a.JPG"), Some("image/jpeg"));
        assert_eq!(from_name("a.nef"), Some(RAW));
        assert_eq!(from_name("PXL.MP"), Some("video/mp4"));
        assert_eq!(from_name("a.mts"), Some("video/mp2t"));
        assert_eq!(from_name("a.json"), None);
        assert_eq!(from_name("a.html"), None);
    }

    #[test]
    fn motion_photo_family() {
        for n in ["a.MP", "a.mv", "a.COVER", "a.mp~2", "a.MP~12"] {
            assert!(is_motion_photo(n), "{n}");
        }
        for n in ["a.mp~", "a.mp~x", "a.mp4", "a.MP.jpg"] {
            assert!(!is_motion_photo(n), "{n}");
        }
    }

    #[test]
    fn corrects_only_real_mismatches() {
        assert_eq!(corrected_ext("a.heic", "image/jpeg"), Some("jpg"));
        assert_eq!(corrected_ext("a.mp4", "video/x-msvideo"), Some("avi"));
        assert_eq!(corrected_ext("a", "image/png"), Some("png"));
        assert_eq!(corrected_ext("a.jpeg", "image/jpeg"), None);
        assert_eq!(corrected_ext("a.CR2", "image/tiff"), None);
        assert_eq!(corrected_ext("a.mov", "video/mp4"), None);
        assert_eq!(corrected_ext("a.MP", "video/mp4"), None);
    }

    #[test]
    fn sniffs_containers() {
        assert_eq!(sniff(b"\0\0\0\x18ftypheic0000"), Some("image/heic"));
        assert_eq!(sniff(b"\0\0\0\x18ftypqt  0000"), Some("video/quicktime"));
        assert_eq!(sniff(b"RIFF\0\0\0\0AVI LIST"), Some("video/x-msvideo"));
        assert_eq!(sniff(b"\x1A\x45\xDF\xA3\x01\0\0\0\0\0\0\x1f\x42\x82\x84webm"), Some("video/webm"));
        assert_eq!(sniff(b"not media at all"), None);
    }
}
