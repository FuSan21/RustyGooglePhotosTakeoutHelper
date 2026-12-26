//! Phase 1: find every media file, its true type, its sidecar and its albums.

use crate::config::{Config, FixExtensions};
use crate::meta::read_file_at;
use crate::mime;
use crate::model::{Item, MediaFile, special_folder};
use crate::names::{decode_hex_emoji, file_name, fs_key, is_extra, nfc, sanitize_component, split_ext, year_folder};
use crate::sidecar::{self, Listing, Metadata};
use crate::ui::{self, Progress};
use anyhow::{Context, Result};
use chrono::{DateTime, Datelike};
use rayon::prelude::*;
use regex::Regex;
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};

pub struct Dir {
    pub path: PathBuf,
    pub files: Vec<(PathBuf, String, u64)>,
    pub jsons: Vec<String>,
}

/// Lists a folder tree in parallel. Links are not followed.
pub fn walk(root: &Path, skip: Option<&Path>) -> Vec<Dir> {
    let mut dir = Dir { path: root.to_owned(), files: Vec::new(), jsons: Vec::new() };
    let mut subs = Vec::new();
    let entries = match fs::read_dir(root) {
        Ok(e) => e,
        Err(e) => {
            ui::error(format!("Cannot read folder {}: {e}", root.display()));
            return Vec::new();
        }
    };
    for e in entries.flatten() {
        let path = e.path();
        let Ok(kind) = e.file_type() else { continue };
        if path.to_str().is_none() {
            // Progress and reports are JSON, which cannot represent such names.
            ui::error(format!("Left in place, name is not valid Unicode: {}", path.display()));
            continue;
        }
        if kind.is_dir() {
            if skip != Some(&path) {
                subs.push(path);
            }
        } else if kind.is_file() {
            let name = file_name(&path);
            if name.len() > 5 && name[name.floor_char_boundary(name.len() - 5)..].eq_ignore_ascii_case(".json") {
                dir.jsons.push(name);
            } else {
                dir.files.push((path, name, e.metadata().map_or(0, |m| m.len())));
            }
        } else {
            ui::debug(format!("Skipping link {}", path.display()));
        }
    }
    dir.files.sort_by(|a, b| a.0.cmp(&b.0));
    dir.jsons.sort();
    subs.sort();
    let mut out = vec![dir];
    out.extend(subs.par_iter().flat_map(|s| walk(s, skip)).collect::<Vec<_>>());
    out
}

fn sniff(path: &Path) -> Option<&'static str> {
    let mut buf = [0; mime::HEADER_LEN];
    let n = read_file_at(&File::open(path).ok()?, 0, &mut buf).ok()?;
    mime::sniff(&buf[..n])
}

/// Full name from the sidecar's title when Takeout cut the file name short.
fn untruncated(name: &str, title: &str) -> Option<String> {
    // Pixel names carry a second extension that belongs to the name on disk.
    static DOUBLE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\.[a-zA-Z0-9]{2,5}\.[a-zA-Z0-9]{2,5}$").unwrap());
    static SINGLE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\.[a-zA-Z0-9~]{2,8}$").unwrap());
    let (stem, ext) = match DOUBLE.find(name) {
        Some(m) => name.split_at(m.start()),
        None => split_ext(name),
    };
    let title_stem = DOUBLE.find(title).or_else(|| SINGLE.find(title)).map_or(title, |m| &title[..m.start()]);
    let (short, long) = (nfc(stem).trim().to_lowercase(), nfc(title_stem).trim().to_lowercase());
    if short.is_empty() || short.len() >= long.len() || !long.starts_with(&short) {
        return None;
    }
    let mut full = sanitize_component(title_stem);
    // Leave room for "(123)" within the 255-byte limit of common filesystems.
    full.truncate(full.floor_char_boundary(240usize.saturating_sub(ext.len())));
    Some(format!("{}{ext}", full.trim_end()))
}

#[derive(Default, Debug, Clone, serde::Serialize)]
pub struct ScanStats {
    pub year_folder_files: usize,
    pub album_files: usize,
    pub extensions_fixed: usize,
    pub names_restored: usize,
    pub extras_skipped: usize,
    pub without_sidecar: usize,
    pub albums_recovered: usize,
    pub albums_unmatched: usize,
    pub ignored_files: usize,
}

struct Found {
    file: MediaFile,
    related_partner_shared: bool,
}

/// Identifies one file. `None` if it is not media.
fn identify(cfg: &Config, listing: &Listing, dir: &Path, path: &Path, name: &str, size: u64) -> Option<Found> {
    let named = mime::from_name(name);
    let fixing = cfg.fix_extensions != FixExtensions::None;
    let content = if fixing || named.is_none() { sniff(path) } else { None };
    let m = listing.find(name);
    if named.is_none() && content.is_none() && !m.as_ref().is_some_and(|m| m.own) {
        return None;
    }
    // A TIFF header under a RAW name is that RAW format.
    let kind = match (named, content) {
        (Some(n), Some("image/tiff")) if n == mime::RAW => n,
        (n, c) => c.or(n).unwrap_or("application/octet-stream"),
    };
    let mut new_name = None;
    let skip_jpeg = cfg.fix_extensions == FixExtensions::Conservative && content == Some("image/jpeg");
    if let Some(ext) = content.filter(|_| fixing && !skip_jpeg).and_then(|c| mime::corrected_ext(name, c)) {
        let stem = if named.is_some() { split_ext(name).0 } else { name };
        new_name = Some(format!("{stem}.{ext}"));
    }
    let meta = m.as_ref().and_then(|m| {
        let meta = Metadata::read(&dir.join(&m.json));
        if meta.is_none() {
            ui::warn(format!("Unreadable sidecar {}", dir.join(&m.json).display()));
        }
        meta
    });
    let own = m.is_some_and(|m| m.own);
    if own && let Some(title) = meta.as_ref().and_then(|m| m.title.as_deref()) {
        let current = new_name.as_deref().unwrap_or(name);
        if let Some(full) = untruncated(current, title) {
            ui::debug(format!("Restoring truncated name {name} -> {full}"));
            new_name = Some(full);
        }
    }
    let related = meta.as_ref().filter(|_| !own);
    Some(Found {
        related_partner_shared: related.is_some_and(|m| m.partner_shared),
        file: MediaFile {
            source: path.to_owned(),
            new_name,
            mime: kind.to_owned(),
            size,
            partner_taken: related.and_then(|m| m.taken),
            sidecar: meta.filter(|_| own).map(Arc::new),
            ..Default::default()
        },
    })
}

pub fn scan(cfg: &Config) -> Result<(Vec<Item>, ScanStats)> {
    let root = &cfg.input;
    fs::read_dir(root).with_context(|| format!("cannot read {}", root.display()))?;
    let dirs = walk(root, Some(&cfg.output));
    let total = dirs.iter().map(|d| d.files.len()).sum();
    let bar = Progress::new("Scanning files", total);

    let found: Vec<(usize, Vec<Option<Found>>)> = dirs
        .par_iter()
        .enumerate()
        .map(|(i, d)| {
            let listing = Listing::new(&d.jsons);
            let v = d
                .files
                .par_iter()
                .map(|(path, name, size)| {
                    let f = identify(cfg, &listing, &d.path, path, name, *size);
                    if f.is_none() {
                        ui::debug(format!("Not a media file: {}", path.display()));
                    }
                    bar.inc();
                    f
                })
                .collect();
            (i, v)
        })
        .collect();
    drop(bar);

    let mut stats = ScanStats::default();
    let mut items = Vec::with_capacity(total);
    // Lowercase name -> year-folder items, for albums that only list sidecars.
    let mut by_name: HashMap<String, Vec<usize>> = HashMap::new();
    for (i, files) in found {
        let rel = dirs[i].path.strip_prefix(root).unwrap_or(Path::new(""));
        let parts: Vec<String> = rel.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
        let top = parts.first().map(String::as_str);
        let canonical = top.is_none_or(|t| year_folder(t).is_some());
        let album = top.filter(|_| !canonical).map(album_name);
        let special = parts.iter().find_map(|p| special_folder(p));
        for f in files {
            let Some(Found { mut file, related_partner_shared }) = f else {
                stats.ignored_files += 1;
                continue;
            };
            let disk_name = file_name(&file.source);
            if cfg.skip_extras && is_extra(&disk_name) {
                stats.extras_skipped += 1;
                continue;
            }
            if let Some(n) = &file.new_name {
                if split_ext(n).1 != split_ext(&disk_name).1 {
                    stats.extensions_fixed += 1;
                }
                if split_ext(n).0 != split_ext(&disk_name).0 && mime::from_name(&disk_name).is_some() {
                    stats.names_restored += 1;
                }
            }
            stats.without_sidecar += usize::from(file.sidecar.is_none());
            file.is_canonical = canonical;
            file.special.clone_from(&special);
            let mut item = Item::new(file);
            item.partner_shared = related_partner_shared || item.sidecars().any(|m| m.partner_shared);
            match &album {
                Some(a) => {
                    stats.album_files += 1;
                    item.add_album(a, &dirs[i].path);
                }
                None => {
                    stats.year_folder_files += 1;
                    by_name.entry(fs_key(&disk_name).to_lowercase()).or_default().push(items.len());
                }
            }
            items.push(item);
        }
    }

    for d in &dirs {
        let top = d.path.strip_prefix(root).ok().and_then(|r| r.components().next());
        if let Some(top) = top.map(|c| c.as_os_str().to_string_lossy()).filter(|t| year_folder(t).is_none()) {
            recover_albums(d, &album_name(&top), &by_name, &mut items, &mut stats);
        }
    }
    Ok((items, stats))
}

fn album_name(folder: &str) -> String {
    let n = decode_hex_emoji(folder);
    let t = n.trim();
    if t.is_empty() { n } else { t.to_owned() }
}

/// Takeout sometimes exports an album folder that holds only the sidecar of a
/// photo, with the photo itself in a year folder. Links the two again.
fn recover_albums(
    dir: &Dir,
    album: &str,
    by_name: &HashMap<String, Vec<usize>>,
    items: &mut [Item],
    stats: &mut ScanStats,
) {
    let present: HashSet<String> = dir.files.iter().map(|f| fs_key(&f.1).to_lowercase()).collect();
    let key = |s: &str| fs_key(s).to_lowercase();
    for json in dir.jsons.iter().filter(|j| sidecar::is_media_sidecar(j)) {
        let Some(parsed) = sidecar::parse_name(json) else { continue };
        let candidates = parsed.candidates();
        if candidates.iter().any(|c| present.contains(&key(c))) {
            continue;
        }
        let meta = Metadata::read(&dir.path.join(json)).unwrap_or_default();
        // The title keeps the plain name for every numbered copy.
        let numbered =
            meta.title.as_deref().zip(parsed.number.as_deref()).and_then(|(t, n)| sidecar::number_media_name(t, n));
        if numbered.as_ref().or(meta.title.as_ref()).is_some_and(|t| present.contains(&key(t))) {
            continue;
        }
        let plain = candidates.last().cloned();
        let first = (candidates.len() > 1).then(|| candidates[0].clone());
        let names: Vec<String> = [numbered, first, meta.title.clone(), plain].into_iter().flatten().collect();
        let year = meta.taken.and_then(|t| DateTime::from_timestamp(t, 0)).map(|d| d.year());
        let in_year = |i: &usize| {
            let f = items[*i].primary().dir();
            f.components().any(|c| year_folder(&c.as_os_str().to_string_lossy()) == year)
        };
        // "(N)" is counted per folder, so a numbered hit must fit the year.
        let hits: Vec<&Vec<usize>> = names.iter().filter_map(|n| by_name.get(&key(n))).collect();
        let matches: Vec<usize> = hits
            .iter()
            .map(|v| v.iter().copied().filter(|i| year.is_none() || in_year(i)).collect::<Vec<_>>())
            .find(|v| !v.is_empty())
            .or_else(|| hits.first().map(|v| v.to_vec()))
            .unwrap_or_default();
        if matches.is_empty() {
            stats.albums_unmatched += 1;
            ui::warn(format!(
                "Album \"{album}\": the photo described by {} is not part of this export",
                dir.path.join(json).display()
            ));
            continue;
        }
        stats.albums_recovered += 1;
        for i in matches {
            items[i].add_album(album, &dir.path);
        }
    }
}

/// `--fix-extensions solo`: renames files and sidecars inside the input.
pub fn fix_extensions_in_place(cfg: &Config) -> Result<usize> {
    let (items, _) = scan(&Config { skip_extras: false, ..cfg.clone() })?;
    let mut done = 0;
    for f in items.iter().flat_map(|i| &i.files) {
        let old = file_name(&f.source);
        let Some(new) = f.new_name.as_deref() else { continue };
        let ext = split_ext(new).1;
        if split_ext(&old).1 == ext {
            continue; // only a truncated name; not what was asked for
        }
        let stem = if mime::from_name(&old).is_some() { split_ext(&old).0 } else { &old };
        let dir = f.dir();
        let free = (0..).map(|n| if n == 0 { format!("{stem}{ext}") } else { format!("{stem}({n}){ext}") });
        let Some(name) = free.into_iter().find(|n| !dir.join(n).exists()) else { continue };
        let json = Listing::new(fs::read_dir(dir)?.flatten().map(|e| e.file_name().to_string_lossy().into_owned()))
            .find(&old)
            .filter(|m| m.own);
        if cfg.dry_run {
            ui::info(format!("Would rename {} -> {name}", f.source.display()));
            done += 1;
            continue;
        }
        if let Err(e) = fs::rename(&f.source, dir.join(&name)) {
            ui::error(format!("Cannot rename {}: {e}", f.source.display()));
            continue;
        }
        if let Some(m) = json {
            let to = dir.join(format!("{name}.supplemental-metadata.json"));
            if to.exists() || fs::rename(dir.join(&m.json), &to).is_err() {
                ui::warn(format!("Could not rename sidecar {}", dir.join(&m.json).display()));
            }
        }
        ui::debug(format!("Renamed {old} -> {name}"));
        done += 1;
    }
    Ok(done)
}

#[cfg(test)]
mod tests {
    use super::untruncated;

    #[test]
    fn restores_truncated_names() {
        let t = |n, title| untruncated(n, title);
        assert_eq!(t("Long_na.jpg", "Long_name_of_file.jpg").as_deref(), Some("Long_name_of_file.jpg"));
        assert_eq!(t("Long_na.jpg", "Long_name.heic").as_deref(), Some("Long_name.jpg"), "corrected extension stays");
        assert_eq!(t("Long_na.jpg", "Long_na: what?").as_deref(), Some("Long_na_ what_.jpg"));
        assert_eq!(t("PXL_1.PANO.jpg", "PXL_123.PANO.jpg").as_deref(), Some("PXL_123.PANO.jpg"));
        assert_eq!(t("photo.jpg", "photo.jpg"), None);
        assert_eq!(t("photo(1).jpg", "photo.jpg"), None);
        assert_eq!(t("other.jpg", "photo.jpg"), None);
        assert_eq!(t("IMG_0002.mp4", "IMG_0002.mp~2"), None);
    }
}
