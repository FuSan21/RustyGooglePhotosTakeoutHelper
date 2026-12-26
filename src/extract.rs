//! Phase 3: decide when and where each item was taken.

use crate::config::Config;
use crate::constants::MAX_FILE_SIZE;
use crate::dates::{self, Method, Taken, parse_date};
use crate::exiftool::ExifTool;
use crate::meta::read;
use crate::model::{Item, MediaFile};
use crate::names::{file_name, year_folder};
use crate::ui::{self, Progress};
use anyhow::{Context, Result, ensure};
use chrono::Datelike;
use rayon::prelude::*;
use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::path::Path;

/// `--json-dates`: capture dates by file path.
pub struct Dictionary(HashMap<String, Taken>);

fn dict_key(p: &str) -> String {
    p.replace('\\', "/")
}

impl Dictionary {
    pub fn load(path: &Path) -> Result<Self> {
        let text = fs::read_to_string(path).with_context(|| format!("cannot read {}", path.display()))?;
        let v: Value = serde_json::from_str(&text).with_context(|| format!("{} is not valid JSON", path.display()))?;
        let map = v.as_object().context("the date dictionary must be a JSON object")?;
        let mut out = HashMap::new();
        for (k, e) in map {
            let date = e["OldestDate"].as_str().or(e["oldestDate"].as_str()).and_then(parse_date);
            let Some(date) = date else { continue };
            let keys = [Some(k.as_str()), e["TargetFile"].as_str(), e["SourceFile"].as_str()];
            out.extend(keys.into_iter().flatten().map(|k| (dict_key(k), date)));
        }
        ensure!(map.is_empty() || !out.is_empty(), "no entry has a usable \"OldestDate\"");
        Ok(Dictionary(out))
    }

    fn get(&self, path: &Path) -> Option<Taken> {
        let lookup = |p: &Path| self.0.get(&dict_key(&p.to_string_lossy())).copied();
        lookup(path).or_else(|| lookup(&std::path::absolute(path).ok()?)).or_else(|| lookup(&path.canonicalize().ok()?))
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// Earliest date ExifTool finds in a file GPTH cannot read itself.
fn exiftool_date(tool: &ExifTool, f: &MediaFile) -> Option<Taken> {
    const TAGS: &[&str] = &[
        "DateTimeOriginal",
        "CreateDate",
        "DateCreated",
        "CreationDate",
        "MediaCreateDate",
        "TrackCreateDate",
        "ModifyDate",
    ];
    match tool.read(&f.source) {
        Ok(v) => TAGS.iter().filter_map(|t| parse_date(v[*t].as_str()?)).min_by_key(|t| t.instant()),
        Err(e) => {
            ui::warn(format!("ExifTool could not read {}: {e:#}", f.source.display()));
            None
        }
    }
}

fn embedded_date(cfg: &Config, tool: Option<&ExifTool>, f: &MediaFile) -> Option<Taken> {
    if cfg.limit_filesize && f.size > MAX_FILE_SIZE {
        ui::warn(format!("Not reading {}: larger than 64 MB", f.source.display()));
        return None;
    }
    let native = if read::supported(&f.mime) { read::read(&f.source, &f.mime).ok().and_then(|e| e.date) } else { None };
    // GIF has no date of its own and is common; do not waste a call on it.
    let ask = !read::supported(&f.mime) && f.mime != "image/gif" || f.mime == crate::mime::RAW;
    native.or_else(|| exiftool_date(tool.filter(|_| ask)?, f))
}

/// The sidecar date of a related file, if it is consistent with the folder.
fn partner_date(f: &MediaFile) -> Option<Taken> {
    let t = Taken::from_timestamp(f.partner_taken?)?;
    let folder = f.source.parent().map(file_name).and_then(|n| year_folder(&n));
    let year = t.instant().year();
    folder.is_none_or(|y| (y - year).abs() <= 1).then_some(t)
}

pub fn date_of(
    cfg: &Config,
    dict: Option<&Dictionary>,
    tool: Option<&ExifTool>,
    item: &Item,
) -> (Option<Taken>, Method) {
    let first = |f: &dyn Fn(&MediaFile) -> Option<Taken>| item.files.iter().chain(&item.duplicates).find_map(f);
    let by_name = |f: &MediaFile| {
        let title = f.sidecar.as_ref().and_then(|s| s.title.as_deref());
        dates::from_filename(&file_name(&f.source)).or_else(|| dates::from_filename(title?))
    };
    let sources: [(Method, &dyn Fn() -> Option<Taken>); 6] = [
        (Method::Json, &|| item.sidecars().find_map(|m| Taken::from_timestamp(m.taken?))),
        (Method::Dictionary, &|| dict.and_then(|d| first(&|f| d.get(&f.source)))),
        (Method::Exif, &|| embedded_date(cfg, tool, item.primary())),
        (Method::Guess, &|| cfg.guess_from_name.then(|| first(&by_name)).flatten()),
        (Method::JsonTryHard, &|| first(&partner_date)),
        (Method::FolderYear, &|| first(&|f| dates::from_folder(&f.source))),
    ];
    for (m, f) in sources {
        if let Some(d) = f() {
            return (Some(d), m);
        }
    }
    (None, Method::None)
}

/// Fills in dates, locations and captions.
pub fn extract(
    items: &mut [Item],
    cfg: &Config,
    dict: Option<&Dictionary>,
    tool: Option<&ExifTool>,
) -> Vec<(Method, usize)> {
    let bar = Progress::new("Reading dates", items.len());
    items.par_iter_mut().for_each(|item| {
        let (date, method) = date_of(cfg, dict, tool, item);
        let gps = item.sidecars().find_map(|m| m.gps);
        let description = item.sidecars().find_map(|m| m.description.clone());
        let people = item.sidecars().map(|m| &m.people).find(|p| !p.is_empty()).cloned();
        let favorite = item.sidecars().any(|m| m.favorite);
        (item.gps, item.description, item.people, item.favorite) =
            (gps, description, people.unwrap_or_default(), favorite);
        if date.is_none() {
            ui::warn(format!("No date found for {}", item.primary().source.display()));
        }
        item.date_taken = date;
        item.method = Some(method);
        bar.inc();
    });
    Method::ALL.iter().map(|m| (*m, items.iter().filter(|i| i.method == Some(*m)).count())).collect()
}
