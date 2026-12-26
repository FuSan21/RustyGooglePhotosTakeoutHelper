//! Phase 5: write dates, locations and captions into the placed files.

use crate::config::{Config, XmpSidecars};
use crate::dates::Method;
use crate::exiftool::ExifTool;
use crate::meta::read::{self, Embedded};
use crate::meta::{Edit, write, xmp};
use crate::mime;
use crate::model::{Item, MediaFile};
use crate::place;
use crate::ui::{self, Progress};
use anyhow::{Result, anyhow};
use rayon::prelude::*;
use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Default, Debug, Clone, Serialize)]
pub struct EmbedStats {
    pub dates: usize,
    pub locations: usize,
    pub captions: usize,
    pub native: usize,
    pub exiftool: usize,
    pub unchanged: usize,
    pub unsupported: usize,
    pub failed: usize,
    pub xmp_files: usize,
}

impl EmbedStats {
    fn join(mut self, o: Self) -> Self {
        self.dates += o.dates;
        self.locations += o.locations;
        self.captions += o.captions;
        self.native += o.native;
        self.exiftool += o.exiftool;
        self.unchanged += o.unchanged;
        self.unsupported += o.unsupported;
        self.failed += o.failed;
        self.xmp_files += o.xmp_files;
        self
    }
}

/// Everything known about an item.
pub fn full_edit(item: &Item, cfg: &Config) -> Edit {
    Edit {
        clock: item.date_taken.map(|t| t.exif_clock(cfg.local_timezone)),
        offset: item
            .date_taken
            .filter(|t| t.is_utc())
            .map(|_| cfg.local_timezone.map_or_else(|| "+00:00".into(), |o| o.to_string())),
        unix: item.date_taken.map(|t| t.instant().timestamp()),
        gps: item.gps,
        description: item.description.clone(),
    }
}

/// Reduces an edit to what the file does not already contain.
fn missing(mut edit: Edit, have: &Embedded, method: Option<Method>) -> Edit {
    let keep_date = have.date.is_some() && method != Some(Method::Dictionary);
    if keep_date || method == Some(Method::Exif) {
        (edit.clock, edit.offset, edit.unix) = (None, None, None);
    }
    let close = |a: (f64, f64), b: (f64, f64)| (a.0 - b.0).abs() < 1e-4 && (a.1 - b.1).abs() < 1e-4;
    if let (Some(a), Some(b)) = (edit.gps, have.gps)
        && close(a, b)
    {
        edit.gps = None;
    }
    if edit.description.as_deref().map(str::trim) == have.description.as_deref().map(str::trim) {
        edit.description = None;
    }
    edit
}

fn tags(e: &Edit) -> Vec<(&'static str, String)> {
    let mut t = Vec::new();
    if let Some(c) = &e.clock {
        t.extend(["DateTimeOriginal", "CreateDate", "ModifyDate"].map(|k| (k, c.clone())));
        if let Some(o) = &e.offset {
            t.extend(["OffsetTime", "OffsetTimeOriginal", "OffsetTimeDigitized"].map(|k| (k, o.clone())));
        }
    }
    if let Some((lat, lon)) = e.gps {
        // The wildcard also sets the matching N/S and E/W reference tags.
        t.push(("GPSLatitude*", lat.to_string()));
        t.push(("GPSLongitude*", lon.to_string()));
    }
    if let Some(d) = &e.description {
        t.push(("ImageDescription", d.clone()));
        t.push(("XMP-dc:Description", d.clone()));
    }
    t
}

fn with_exiftool(tool: &ExifTool, path: &Path, edit: &Edit) -> Result<()> {
    let all = tags(edit);
    let Err(e) = tool.write(path, &all) else { return Ok(()) };
    // Offset tags make ExifTool walk directories some edited photos have
    // damaged. The rest of the metadata can still be written without them.
    let reduced: Vec<_> = all.iter().filter(|(k, _)| !k.starts_with("OffsetTime")).cloned().collect();
    if reduced.len() == all.len() || !e.to_string().contains("IFD") {
        return Err(e);
    }
    tool.write(path, &reduced)
}

enum Outcome {
    Unchanged,
    Native,
    ExifTool,
}

/// Writes whatever `path` is missing. Returns the edit and how it went.
fn embed(
    tool: Option<&ExifTool>,
    path: &Path,
    kind: &str,
    decide: impl FnOnce(&Embedded) -> Edit,
) -> (Edit, Result<Outcome>) {
    let (edit, native) = if write::supported(kind) {
        let (e, r) = write::update(path, kind, decide);
        (e, Some(r))
    } else {
        let have = if read::supported(kind) { read::read(path, kind).unwrap_or_default() } else { Embedded::default() };
        (decide(&have), None)
    };
    let result = match native {
        _ if edit.is_empty() => Ok(Outcome::Unchanged),
        Some(Ok(())) => Ok(Outcome::Native),
        native => match (tool, mime::exiftool_readonly(kind), native) {
            (_, Some(label), _) => Err(anyhow!("{label} files cannot hold this metadata")),
            (Some(t), ..) => with_exiftool(t, path, &edit).map(|()| Outcome::ExifTool),
            (None, _, Some(Err(e))) => Err(e),
            _ => Err(anyhow!("{kind} needs ExifTool, which is not installed")),
        },
    };
    (edit, result)
}

fn xmp_file(path: &Path, item: &Item, cfg: &Config) -> Result<()> {
    let mut name = path.file_name().unwrap_or_default().to_owned();
    name.push(".xmp");
    let albums: Vec<String> = item.albums.keys().cloned().collect();
    let extra = xmp::Extra { people: &item.people, albums: &albums, favorite: item.favorite };
    Ok(fs::write(path.with_file_name(name), xmp::packet(&full_edit(item, cfg), &extra))?)
}

fn process(item: &Item, f: &MediaFile, path: &Path, cfg: &Config, tool: Option<&ExifTool>) -> EmbedStats {
    let mut s = EmbedStats::default();
    let full = full_edit(item, cfg);
    let mut problem = false;
    if cfg.write_exif && !full.is_empty() {
        let kind = f.mime.as_str();
        let (edit, result) = embed(tool, path, kind, |have| {
            // RAW files are camera originals; never rewrite one that has a date.
            if kind == mime::RAW && have.date.is_some() { Edit::default() } else { missing(full, have, item.method) }
        });
        match result {
            Ok(Outcome::Unchanged) => s.unchanged = 1,
            Ok(o) => {
                match o {
                    Outcome::ExifTool => s.exiftool = 1,
                    _ => s.native = 1,
                }
                s.dates = usize::from(edit.clock.is_some());
                s.locations = usize::from(edit.gps.is_some());
                s.captions = usize::from(edit.description.is_some());
            }
            Err(e) => {
                problem = true;
                if write::supported(kind) || (tool.is_some() && mime::exiftool_readonly(kind).is_none()) {
                    s.failed = 1;
                } else {
                    s.unsupported = 1;
                }
                ui::warn(format!("Metadata not written to {}: {e:#}", path.display()));
            }
        }
    }
    let want_xmp = match cfg.xmp_sidecars {
        XmpSidecars::None => false,
        XmpSidecars::Fallback => problem,
        XmpSidecars::All => true,
    };
    if want_xmp {
        match xmp_file(path, item, cfg) {
            Ok(()) => s.xmp_files = 1,
            Err(e) => ui::error(format!("Cannot write XMP file for {}: {e:#}", path.display())),
        }
    }
    s
}

/// Rewriting a file detaches its hard links. Points them at the new version.
fn relink(item: &Item) {
    let real: Vec<&PathBuf> = item.files.iter().filter(|f| !f.is_shortcut).filter_map(|f| f.target.as_ref()).collect();
    let [target] = real[..] else { return };
    for at in item.files.iter().filter(|f| f.is_shortcut).filter_map(|f| f.target.as_ref()) {
        let symlink = fs::symlink_metadata(at).is_ok_and(|m| m.is_symlink());
        if symlink || same_file::is_same_file(target, at).unwrap_or(true) {
            continue;
        }
        let tmp = write::temp_path(at);
        if let Err(e) = place::link(target, &tmp, true).and_then(|()| fs::rename(&tmp, at)) {
            let _ = fs::remove_file(&tmp);
            ui::error(format!("Cannot refresh link {}: {e}", at.display()));
        }
    }
}

pub fn embed_all(items: &[Item], cfg: &Config, tool: Option<&ExifTool>) -> EmbedStats {
    let bar = Progress::new("Writing metadata", items.len());
    items
        .par_iter()
        .map(|item| {
            let s = item
                .files
                .iter()
                .filter(|f| !f.is_shortcut)
                .filter_map(|f| Some(process(item, f, f.target.as_deref()?, cfg, tool)))
                .fold(EmbedStats::default(), EmbedStats::join);
            if s.native + s.exiftool > 0 {
                relink(item);
            }
            bar.inc();
            s
        })
        .reduce(EmbedStats::default, EmbedStats::join)
}
