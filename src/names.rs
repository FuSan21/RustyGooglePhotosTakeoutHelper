//! Pure helpers for file names: splitting, normalising, sanitising.

use crate::constants::{EXTRA_SUFFIXES, PHOTOS_FROM};
use regex::Regex;
use std::path::Path;
use std::sync::LazyLock;
use unicode_normalization::{UnicodeNormalization, is_nfc};

/// Whether the platform's default filesystem ignores case.
pub const CASE_INSENSITIVE_FS: bool = cfg!(any(windows, target_os = "macos"));

/// Splits `photo.jpg` into (`photo`, `.jpg`). Dot-files have no extension.
pub fn split_ext(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(i) if i > 0 => name.split_at(i),
        _ => (name, ""),
    }
}

pub fn lower_ext(name: &str) -> String {
    split_ext(name).1.to_lowercase()
}

pub fn nfc(s: &str) -> String {
    if is_nfc(s) { s.to_owned() } else { s.nfc().collect() }
}

/// Lookup key under which two names denote the same file on this platform.
pub fn fs_key(name: &str) -> String {
    let n = nfc(name);
    if CASE_INSENSITIVE_FS { n.to_lowercase() } else { n }
}

pub fn file_name(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// Length in UTF-16 code units, the unit Takeout's name limits are matched in.
pub fn utf16_len(s: &str) -> usize {
    s.chars().map(char::len_utf16).sum()
}

/// Longest prefix of `s` that fits in `max` UTF-16 units.
pub fn utf16_prefix(s: &str, max: usize) -> &str {
    let mut used = 0;
    for (i, c) in s.char_indices() {
        used += c.len_utf16();
        if used > max {
            return &s[..i];
        }
    }
    s
}

/// Case-insensitive `ends_with` that returns the prefix before the suffix.
/// `suffix` must already be lowercase.
pub fn strip_suffix_ci<'a>(s: &'a str, suffix: &str) -> Option<&'a str> {
    let n = suffix.chars().count();
    let start = match s.char_indices().rev().nth(n.checked_sub(1)?) {
        Some((i, _)) => i,
        None => return None,
    };
    let tail = &s[start..];
    tail.chars().flat_map(char::to_lowercase).eq(suffix.chars()).then(|| &s[..start])
}

/// `photo-edited.jpg`, `photo-bearbeitet.jpg`, ...
pub fn is_extra(name: &str) -> bool {
    let name = nfc(name);
    let stem = split_ext(&name).0;
    EXTRA_SUFFIXES.iter().any(|s| strip_suffix_ci(stem, s).is_some())
}

static YEAR_FOLDER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"^(?i:{PHOTOS_FROM}) (\d{{4}})$")).unwrap());

/// Year of a localised "Photos from 2024" folder. Tolerates trailing spaces.
pub fn year_folder(name: &str) -> Option<i32> {
    let name = nfc(name);
    YEAR_FOLDER.captures(name.trim_end())?.get(1)?.as_str().parse().ok()
}

/// Makes one path component safe to create on every supported platform while
/// keeping all Unicode characters (emoji, accents) intact.
pub fn sanitize_component(s: &str) -> String {
    let mut out: String = s
        .chars()
        .filter(|c| *c >= ' ' && *c != '\u{7f}')
        .map(|c| if matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') { '_' } else { c })
        .collect();
    out.truncate(out.trim_end_matches([' ', '.']).len());
    if out.is_empty() {
        return "_".into();
    }
    if cfg!(windows) && is_reserved_windows_name(split_ext(&out).0) {
        let (stem, ext) = split_ext(&out);
        return format!("{stem}_file{ext}");
    }
    out
}

fn is_reserved_windows_name(stem: &str) -> bool {
    let u = stem.to_ascii_uppercase();
    matches!(u.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (u.len() == 4 && (u.starts_with("COM") || u.starts_with("LPT")) && matches!(u.as_bytes()[3], b'1'..=b'9'))
}

static HEX_EMOJI: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"_0x([0-9a-fA-F]{2,6})_").unwrap());

/// Reverses the `_0x1f600_` emoji encoding older GPTH versions left on folders
/// when they crashed on Windows.
pub fn decode_hex_emoji(s: &str) -> String {
    if !s.contains("_0x") {
        return s.to_owned();
    }
    HEX_EMOJI
        .replace_all(s, |c: &regex::Captures| {
            u32::from_str_radix(&c[1], 16).ok().and_then(char::from_u32).map_or_else(|| c[0].to_owned(), String::from)
        })
        .into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_extensions_like_the_original() {
        assert_eq!(split_ext("a.b.jpg"), ("a.b", ".jpg"));
        assert_eq!(split_ext(".hidden"), (".hidden", ""));
        assert_eq!(split_ext("noext"), ("noext", ""));
    }

    #[test]
    fn detects_extras_in_any_language_and_normal_form() {
        assert!(is_extra("IMG_1-edited.jpg"));
        assert!(is_extra("IMG_1-BEARBEITET.jpg"));
        assert!(is_extra("IMG_1-modifie\u{301}.jpg")); // NFD, as listed by macOS
        assert!(is_extra("写真-編集済み.jpg"));
        assert!(!is_extra("IMG_1.jpg"));
        assert!(!is_extra("edited.jpg"));
    }

    #[test]
    fn recognises_localised_year_folders() {
        assert_eq!(year_folder("Photos from 2024"), Some(2024));
        assert_eq!(year_folder("Fotos von 1999"), Some(1999));
        assert_eq!(year_folder("Photos from 2024 "), Some(2024));
        assert_eq!(year_folder("Photos from 2024 trip"), None);
        assert_eq!(year_folder("2024"), None);
    }

    #[test]
    fn sanitises_components_but_keeps_unicode() {
        assert_eq!(sanitize_component("Urlaub 😀 "), "Urlaub 😀");
        assert_eq!(sanitize_component("a:b?c"), "a_b_c");
        assert_eq!(sanitize_component("..."), "_");
    }

    #[test]
    fn decodes_legacy_emoji_names() {
        assert_eq!(decode_hex_emoji("Trip _0x1f600_"), "Trip 😀");
        assert_eq!(decode_hex_emoji("plain"), "plain");
    }

    #[test]
    fn utf16_prefix_never_splits_a_character() {
        assert_eq!(utf16_prefix("a😀b", 2), "a");
        assert_eq!(utf16_prefix("a😀b", 3), "a😀");
    }
}
