//! Finding the Google Photos folder, whatever folder the user points at.

use crate::mime;
use crate::names::{file_name, year_folder};
use crate::sidecar::is_media_sidecar;
use anyhow::{Result, bail};
use regex::Regex;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

fn subdirs(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<_> = fs::read_dir(dir)
        .map(|d| d.flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_dir())).map(|e| e.path()).collect())
        .unwrap_or_default();
    v.sort();
    v
}

fn any_file(dir: &Path, test: impl Fn(&str) -> bool) -> bool {
    fs::read_dir(dir).is_ok_and(|d| {
        d.flatten().any(|e| e.file_type().is_ok_and(|t| t.is_file()) && test(&e.file_name().to_string_lossy()))
    })
}

fn is_takeout_root(dir: &Path) -> bool {
    static RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?i)takeout(\s*\d+)?\s*$").unwrap());
    RE.is_match(&file_name(dir))
}

fn has_year_folders(dir: &Path) -> bool {
    subdirs(dir).iter().any(|d| year_folder(&file_name(d)).is_some())
}

/// Album-only exports have no year folders, but every album has sidecars,
/// which other Google services do not produce.
fn has_sidecars(dir: &Path) -> bool {
    subdirs(dir).iter().any(|d| any_file(d, is_media_sidecar))
}

fn has_media(dir: &Path) -> bool {
    subdirs(dir).iter().any(|d| any_file(d, |n| mime::from_name(n).is_some()))
}

/// Picks the Google Photos folder among the services of a Takeout folder.
fn inside_takeout(dir: &Path) -> Result<Option<PathBuf>> {
    let children: Vec<_> = subdirs(dir).into_iter().filter(|d| !is_takeout_root(d)).collect();
    for test in [has_year_folders, has_sidecars] {
        let mut hits: Vec<_> = children.iter().filter(|d| test(d)).cloned().collect();
        match hits.len() {
            0 => {}
            1 => return Ok(hits.pop()),
            _ => {
                let names: Vec<_> = hits.iter().map(|h| file_name(h)).collect();
                bail!(
                    "several folders in {} could be Google Photos: {}\nPoint --input directly at the right one.",
                    dir.display(),
                    names.join(", ")
                );
            }
        }
    }
    Ok(None)
}

pub fn google_photos(input: &Path) -> Result<PathBuf> {
    if !input.is_dir() {
        bail!("input folder does not exist: {}", input.display());
    }
    // A Takeout root holds one folder per Google service and is never itself
    // the photo folder, even if e.g. a Drive folder in it contains pictures.
    if !is_takeout_root(input) && (has_year_folders(input) || has_sidecars(input)) {
        return Ok(input.to_owned());
    }
    let nested = subdirs(input).into_iter().find(|d| is_takeout_root(d));
    for dir in nested.iter().map(PathBuf::as_path).chain([input]) {
        if let Some(found) = inside_takeout(dir)? {
            return Ok(found);
        }
    }
    if !is_takeout_root(input) && nested.is_none() && has_media(input) {
        return Ok(input.to_owned());
    }
    bail!(
        "no Google Photos export found in {}\nExpected something like <path>/Takeout/Google Photos/Photos from 2024 \
         (the folder names depend on your account language).",
        input.display()
    )
}
