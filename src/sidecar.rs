//! Matching media files to their Takeout JSON sidecars.
//!
//! Takeout sidecar names are messy: truncated to 51 characters, numbered in
//! two different places, missing for edited copies and shared between the photo
//! and video halves of a live photo. Each strategy rewrites the media name one
//! way and looks the result up in an in-memory listing of the folder, so
//! matching costs no filesystem calls.
//!
//! A match is *own* when the JSON names this exact file. Other matches point to
//! a related file (the unedited original, the photo half of a live photo); their
//! date, location and caption must never be copied over.

use crate::constants::EXTRA_SUFFIXES;
use crate::mime;
use crate::names::{fs_key, nfc, split_ext, strip_suffix_ci, utf16_len, utf16_prefix};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::path::Path;

/// Takeout's limit for a sidecar file name, including `.json`.
const NAME_LIMIT: usize = 51;
const SUPPLEMENTAL: &str = "supplemental-metadata";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Match {
    /// Name on disk of the JSON file.
    pub json: String,
    pub own: bool,
}

/// What a sidecar file name says about the media file it belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedName {
    pub media: String,
    pub number: Option<String>,
}

impl ParsedName {
    /// Media names this sidecar may refer to, most specific first.
    pub fn candidates(&self) -> Vec<String> {
        let numbered = self.number.as_deref().and_then(|n| number_media_name(&self.media, n));
        numbered.into_iter().chain([self.media.clone()]).collect()
    }
}

/// `pic.jpg` + `1` -> `pic(1).jpg`
pub fn number_media_name(media: &str, number: &str) -> Option<String> {
    let (stem, ext) = split_ext(media);
    (!ext.is_empty()).then(|| format!("{stem}({number}){ext}"))
}

/// Splits a trailing `(N)` off `s`.
fn trailing_number(s: &str) -> Option<(&str, &str)> {
    let inner = s.strip_suffix(')')?;
    let open = inner.rfind('(')?;
    let digits = &inner[open + 1..];
    (!digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())).then(|| (&s[..open], digits))
}

/// Parses `photo.jpg.supplemental-metadata(1).json` and all its variations.
pub fn parse_name(json: &str) -> Option<ParsedName> {
    let mut rest = strip_suffix_ci(json, ".json")?;
    let mut number = None;
    if let Some((head, n)) = trailing_number(rest) {
        (rest, number) = (head, Some(n.to_owned()));
    }
    // No media extension is a prefix of "supplemental-metadata", so stripping
    // any truncation of it is unambiguous.
    if let Some(dot) = rest.rfind('.').filter(|d| *d > 0) {
        let segment = rest[dot + 1..].to_lowercase();
        if !segment.is_empty() && SUPPLEMENTAL.starts_with(&segment) {
            rest = &rest[..dot];
        }
    }
    if number.is_none()
        && let Some((head, n)) = trailing_number(rest)
    {
        (rest, number) = (head, Some(n.to_owned()));
    }
    (!rest.is_empty()).then(|| ParsedName { media: rest.to_owned(), number })
}

/// True for per-photo sidecars, false for `metadata.json` and friends.
pub fn is_media_sidecar(json: &str) -> bool {
    parse_name(json).is_some_and(|p| mime::from_name(&p.media).is_some())
}

/// The JSON files of one folder, indexed for matching.
#[derive(Debug, Default)]
pub struct Listing {
    by_name: HashMap<String, String>,
    /// Duplicate number -> (media key, json name), sorted by json name.
    numbered: HashMap<String, Vec<(String, String)>>,
}

impl Listing {
    pub fn new<S: AsRef<str>>(names: impl IntoIterator<Item = S>) -> Self {
        let mut l = Listing::default();
        for name in names {
            let name = name.as_ref();
            let Some(p) = parse_name(name) else { continue };
            l.by_name.insert(fs_key(name), name.to_owned());
            if let Some(n) = p.number {
                l.numbered.entry(n).or_default().push((fs_key(&p.media), name.to_owned()));
            }
        }
        for v in l.numbered.values_mut() {
            v.sort_by(|a, b| a.1.cmp(&b.1));
        }
        l
    }

    fn get(&self, name: &str) -> Option<&String> {
        self.by_name.get(&fs_key(name))
    }

    /// Finds the sidecar for `media`, preferring an own match over any other.
    pub fn find(&self, media: &str) -> Option<Match> {
        if self.by_name.is_empty() {
            return None;
        }
        let media = nfc(media);
        let (stem, _) = split_ext(&media);
        let number = last_number(stem).map(|(_, n, _)| n);
        let mut related = None;
        for (transform, own) in STRATEGIES {
            let Some(name) = transform(&media) else { continue };
            let Some((json, tier_own)) = self.lookup(&name, number) else { continue };
            let m = Match { json, own: *own && tier_own };
            if m.own {
                return Some(m);
            }
            related.get_or_insert(m);
        }
        related
    }

    fn lookup(&self, name: &str, number: Option<&str>) -> Option<(String, bool)> {
        let full = format!("{name}.{SUPPLEMENTAL}.json");
        if let Some(j) = self.get(&full) {
            return Some((j.clone(), true));
        }
        if utf16_len(&full) > NAME_LIMIT {
            for i in (1..SUPPLEMENTAL.len()).rev() {
                let candidate = format!("{name}.{}.json", &SUPPLEMENTAL[..i]);
                if utf16_len(&candidate) <= NAME_LIMIT
                    && let Some(j) = self.get(&candidate)
                {
                    return Some((j.clone(), true));
                }
            }
        }
        if let Some(j) = self.get(&format!("{name}.json")) {
            return Some((j.clone(), true));
        }
        self.lookup_numbered(name, number?)
    }

    /// `IMG(1).jpg` may be described by `IMG.jpg.supplemental-metadata(1).json`,
    /// `IMG.jpg(1).json` or `IMG(1).jpg.suppl(1).json`.
    fn lookup_numbered(&self, name: &str, number: &str) -> Option<(String, bool)> {
        let candidates = self.numbered.get(number)?;
        let (stem, ext) = split_ext(name);
        let base_stem = match last_number(stem) {
            Some((head, _, tail)) => format!("{head}{tail}"),
            None => stem.to_owned(),
        };
        let exact = fs_key(&format!("{base_stem}{ext}"));
        let base = fs_key(&base_stem);
        let pick =
            |own: bool, f: &dyn Fn(&str) -> bool| candidates.iter().find(|(m, _)| f(m)).map(|(_, j)| (j.clone(), own));
        pick(true, &|m| m == exact)
            .or_else(|| {
                pick(true, &|m| {
                    // `base(N).ext` with this file's own extension.
                    m.strip_prefix(base.as_str())
                        .and_then(|r| r.strip_prefix('('))
                        .and_then(|r| r.split_once(')'))
                        .is_some_and(|(n, e)| n == number && e == fs_key(ext))
                })
            })
            .or_else(|| pick(false, &|m| m.strip_prefix(base.as_str()).is_some_and(|r| r.starts_with('.'))))
    }
}

/// Last `(N)` in `stem` as (before, digits, after).
fn last_number(stem: &str) -> Option<(&str, &str, &str)> {
    let mut end = stem.len();
    while let Some(close) = stem[..end].rfind(')') {
        if let Some((head, n)) = trailing_number(&stem[..=close]) {
            return Some((head, n, &stem[close + 1..]));
        }
        end = close;
    }
    None
}

type Strategy = (fn(&str) -> Option<String>, bool);

/// Ordered from exact to heuristic. The flag says whether a hit names this file.
const STRATEGIES: &[Strategy] = &[
    (|n| Some(n.to_owned()), true),
    (shortened, true),
    (bracket_swapped, true),
    (|n| Some(split_ext(n).0.to_owned()), true),
    (pixel_motion, true),
    (without_extra_suffix, false),
    (|n| with_ext(n, &[".mp4", ".mov", ".jpg", ".jpeg", ".mp", ".mv"], ".HEIC"), false),
    (|n| with_ext(n, &[".mp4", ".mov", ".mp", ".mv"], ".JPG"), false),
    (without_partial_suffix, false),
];

/// Sidecar names were cut so that `<name>.json` fits the limit.
fn shortened(n: &str) -> Option<String> {
    (utf16_len(n) + 5 > NAME_LIMIT).then(|| utf16_prefix(n, NAME_LIMIT - 5).to_owned())
}

/// `image(11).jpg` is described by `image.jpg(11).json`.
fn bracket_swapped(n: &str) -> Option<String> {
    let (stem, ext) = split_ext(n);
    let (head, num) = trailing_number(stem)?;
    (!ext.is_empty()).then(|| format!("{head}{ext}({num})"))
}

/// `PXL_1.MP` shares the sidecar of `PXL_1.MP.jpg`.
fn pixel_motion(n: &str) -> Option<String> {
    let (stem, ext) = split_ext(n);
    ext.eq_ignore_ascii_case(".mp").then(|| format!("{stem}.MP.jpg"))
}

fn with_ext(n: &str, from: &[&str], to: &str) -> Option<String> {
    let (stem, ext) = split_ext(n);
    from.iter().any(|e| ext.eq_ignore_ascii_case(e)).then(|| format!("{stem}{to}"))
}

/// `photo-edited(1).jpg` -> `photo.jpg`
fn without_extra_suffix(n: &str) -> Option<String> {
    let (stem, ext) = split_ext(n);
    let stem = trailing_number(stem).map_or(stem, |(h, _)| h);
    EXTRA_SUFFIXES.iter().find_map(|s| strip_suffix_ci(stem, s)).map(|clean| format!("{clean}{ext}"))
}

/// `very_long_name-edi.jpg` -> `very_long_name.jpg`, also restoring an
/// extension that was cut short (`.jp` -> `.jpg`).
fn without_partial_suffix(n: &str) -> Option<String> {
    let (stem, ext) = split_ext(n);
    let stem = trailing_number(stem).map_or(stem, |(h, _)| h);
    let dash = stem.rfind('-').filter(|d| *d > 0)?;
    let tail = stem[dash..].to_lowercase();
    if tail.chars().count() < 3 || !EXTRA_SUFFIXES.iter().any(|s| s.starts_with(&tail)) {
        return None;
    }
    let ext = match ext.to_lowercase().as_str() {
        ".j" | ".jp" => ".jpg",
        ".p" | ".pn" => ".png",
        ".h" | ".he" | ".hei" => ".heic",
        ".mp" | ".m" => ".mp4",
        _ => ext,
    };
    Some(format!("{}{ext}", &stem[..dash]))
}

/// The parts of a sidecar GPTH uses.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Metadata {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Unix seconds, UTC.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub taken: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gps: Option<(f64, f64)>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub people: Vec<String>,
    pub favorite: bool,
    pub partner_shared: bool,
}

impl Metadata {
    pub fn read(path: &Path) -> Option<Self> {
        Self::parse(&fs::read(path).ok()?)
    }

    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
        let v: Value =
            serde_json::from_slice(bytes).or_else(|_| serde_json::from_str(&String::from_utf8_lossy(bytes))).ok()?;
        v.as_object()?;
        let text = |v: &Value| v.as_str().filter(|s| !s.trim().is_empty()).map(str::to_owned);
        let ts = &v["photoTakenTime"]["timestamp"];
        Some(Metadata {
            title: text(&v["title"]),
            taken: ts.as_i64().or_else(|| ts.as_str()?.trim().parse().ok()),
            // geoDataExif is the camera's own reading; geoData may be inferred.
            gps: coordinates(&v["geoDataExif"]).or_else(|| coordinates(&v["geoData"])),
            description: text(&v["description"]),
            people: v["people"]
                .as_array()
                .map(|a| a.iter().filter_map(|p| text(&p["name"])).collect())
                .unwrap_or_default(),
            favorite: v["favorited"].as_bool().unwrap_or(false),
            partner_shared: v["googlePhotosOrigin"].get("fromPartnerSharing").is_some(),
        })
    }
}

fn coordinates(v: &Value) -> Option<(f64, f64)> {
    let (lat, lon) = (v["latitude"].as_f64()?, v["longitude"].as_f64()?);
    let valid = (lat != 0.0 || lon != 0.0) && lat.abs() <= 90.0 && lon.abs() <= 180.0;
    valid.then_some((lat, lon))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find(media: &str, jsons: &[&str]) -> Option<(String, bool)> {
        Listing::new(jsons).find(media).map(|m| (m.json, m.own))
    }
    fn own(j: &str) -> Option<(String, bool)> {
        Some((j.into(), true))
    }
    fn related(j: &str) -> Option<(String, bool)> {
        Some((j.into(), false))
    }

    #[test]
    fn plain_and_supplemental_names() {
        assert_eq!(find("a.jpg", &["a.jpg.json"]), own("a.jpg.json"));
        let s = "a.jpg.supplemental-metadata.json";
        assert_eq!(find("a.jpg", &[s, "a.jpg.json"]), own(s));
        assert_eq!(find("a.jpg", &["b.jpg.json"]), None);
        assert_eq!(find("a.jpg", &["metadata.json"]), None);
    }

    #[test]
    fn truncated_names() {
        let j = "Screenshot_20230518-095458_Some_App.jpg.supplem.json";
        assert_eq!(utf16_len(j), 52); // one over the limit: never produced by Takeout
        assert_eq!(find("Screenshot_20230518-095458_Some_App.jpg", &[j]), None);
        let j = "Screenshot_20230518-095458_Some_App.jpg.supple.json";
        assert_eq!(find("Screenshot_20230518-095458_Some_App.jpg", &[j]), own(j));
        let long = "Urlaub in Knaufspesch in der Schneifel (38).JPG";
        let j = "Urlaub in Knaufspesch in der Schneifel (38).JP.json";
        assert_eq!(find(long, &[j]), own(j));
    }

    #[test]
    fn numbered_names() {
        for j in [
            "image.jpg(11).json",
            "image.jpg.supplemental-metadata(11).json",
            "image.jpg.suppl(11).json",
            "image(11).jpg.supplemental-metadata.json",
            "image(11).supplemental-metadata.json",
        ] {
            assert_eq!(find("image(11).jpg", &[j]), own(j), "{j}");
        }
        let j = "FullSizeRender(1)(1).HEIC.supplemental-metadata.json";
        assert_eq!(find("FullSizeRender(1)(1).HEIC", &[j]), own(j));
        // A number that is part of the real name is not a duplicate marker.
        let j = "Kaefersteige (10).jpg.supplemental-metadata(1).json";
        assert_eq!(find("Kaefersteige (10)(1).jpg", &[j]), own(j));
    }

    #[test]
    fn numbered_match_requires_the_same_photo() {
        let (a, b) = ("photo.jpg.supplemental-metadata(1).json", "photograph.jpg.supplemental-metadata(1).json");
        assert_eq!(find("photo(1).jpg", &[b, a]), own(a));
        assert_eq!(find("photo(1).jpg", &[b]), None);
        assert_eq!(find("photo.jpg", &[a]), None);
    }

    #[test]
    fn live_photo_videos_only_get_related_matches() {
        let heic = "IMG_1.HEIC.supplemental-metadata.json";
        assert_eq!(find("IMG_1.MP4", &[heic]), related(heic));
        let numbered = "IMG_1.HEIC.supplemental-metadata(1).json";
        assert_eq!(find("IMG_1(1).MP4", &[numbered]), related(numbered));
        let direct = "IMG_1.MP4.supplemental-metadata(1).json";
        assert_eq!(find("IMG_1(1).MP4", &[numbered, direct]), own(direct));
        let jpg = "IMG_1.JPG.supplemental-metadata.json";
        assert_eq!(find("IMG_1.MOV", &[jpg]), related(jpg));
    }

    #[test]
    fn edited_copies_only_get_related_matches() {
        let j = "photo.jpg.supplemental-metadata.json";
        assert_eq!(find("photo-edited.jpg", &[j]), related(j));
        assert_eq!(find("photo-bearbeitet.jpg", &[j]), related(j));
        assert_eq!(find("photo-edi.jpg", &[j]), related(j));
        let n = "photo.jpg.supplemental-metadata(1).json";
        assert_eq!(find("photo-edited(1).jpg", &[n]), related(n));
        assert_eq!(find("photo-holiday.jpg", &[j]), None);
    }

    #[test]
    fn pixel_motion_video_uses_the_still_sidecar() {
        let j = "PXL_1.MP.jpg.supplemental-metadata.json";
        assert_eq!(find("PXL_1.MP", &[j]), own(j));
    }

    #[test]
    fn matches_across_unicode_normal_forms() {
        assert_eq!(find("Mu\u{308}ller.jpg", &["Müller.jpg.json"]), own("Müller.jpg.json"));
    }

    #[test]
    fn parses_sidecar_names() {
        let p = |s: &str| parse_name(s).unwrap().candidates();
        assert_eq!(p("photo.jpg.supplemental-metadata.json"), ["photo.jpg"]);
        assert_eq!(p("photo.jpg.supplemental-metadata(1).json"), ["photo(1).jpg", "photo.jpg"]);
        assert_eq!(p("photo.jpg(1).supplemental-metadata.json"), ["photo(1).jpg", "photo.jpg"]);
        assert_eq!(p("photo.jpg.su.json"), ["photo.jpg"]);
        assert!(is_media_sidecar("photo.jpg.json"));
        assert!(!is_media_sidecar("metadata.json"));
        assert!(!is_media_sidecar("print-subscriptions.json"));
        assert!(parse_name("photo.jpg").is_none());
    }

    #[test]
    fn reads_metadata() {
        let m = Metadata::parse(
            br#"{"title":"a.jpg","description":"Hi \u00e9","photoTakenTime":{"timestamp":"1599078832"},
            "geoData":{"latitude":1.5,"longitude":-2.5},"geoDataExif":{"latitude":0.0,"longitude":0.0},
            "people":[{"name":"Ann"},{"name":""}],"favorited":true,
            "googlePhotosOrigin":{"fromPartnerSharing":{}}}"#,
        )
        .unwrap();
        assert_eq!(m.taken, Some(1599078832));
        assert_eq!(m.gps, Some((1.5, -2.5)));
        assert_eq!(m.description.as_deref(), Some("Hi é"));
        assert_eq!(m.people, ["Ann"]);
        assert!(m.favorite && m.partner_shared);
        assert_eq!(Metadata::parse(br#"{"photoTakenTime":{"timestamp":-86400}}"#).unwrap().taken, Some(-86400));
        assert!(Metadata::parse(b"{{{").is_none());
        assert!(Metadata::parse(b"[]").is_none());
        let bad = br#"{"geoData":{"latitude":95.0,"longitude":3.0}}"#;
        assert_eq!(Metadata::parse(bad).unwrap().gps, None);
    }
}
