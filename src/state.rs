//! `progress.json`: resuming interrupted runs.

use crate::model::Item;
use crate::place::Op;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};

const FORMAT: &str = "gpth-rs/1";
pub const FILE: &str = "progress.json";

/// Work that is finished. Each stage implies the ones before it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Stage {
    Scanned,
    Deduplicated,
    Dated,
    /// Destinations are decided; moving may have started.
    Planned,
    Placed,
    Embedded,
}

#[derive(Serialize, Deserialize)]
pub struct State {
    format: String,
    pub stage: Stage,
    pub input: PathBuf,
    /// Settings that must not change between the interrupted run and its
    /// continuation.
    pub settings: String,
    pub items: Vec<Item>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<Vec<Vec<Op>>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub albums_info: Option<Value>,
}

/// Borrowed view for saving without cloning the collection.
#[derive(Serialize)]
pub struct Snapshot<'a> {
    pub format: &'static str,
    pub stage: Stage,
    pub input: &'a Path,
    pub settings: &'a str,
    pub items: &'a [Item],
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan: Option<&'a [Vec<Op>]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub albums_info: Option<&'a Value>,
}

impl<'a> Snapshot<'a> {
    pub fn new(stage: Stage, input: &'a Path, settings: &'a str, items: &'a [Item]) -> Self {
        Snapshot { format: FORMAT, stage, input, settings, items, plan: None, albums_info: None }
    }

    pub fn save(&self, output: &Path) -> Result<()> {
        let (path, tmp) = (output.join(FILE), output.join("progress.json.tmp"));
        let mut w = BufWriter::with_capacity(1 << 20, File::create(&tmp)?);
        serde_json::to_writer(&mut w, self).context("cannot save progress")?;
        w.flush()?;
        w.into_inner().map_err(|e| e.into_error())?.sync_all()?;
        fs::rename(&tmp, &path).with_context(|| format!("cannot save {}", path.display()))
    }
}

/// Loads saved progress. `Ok(None)` when there is nothing to resume.
pub fn load(output: &Path) -> Result<Option<State>> {
    let path = output.join(FILE);
    let Ok(f) = File::open(&path) else { return Ok(None) };
    let s: State = serde_json::from_reader(BufReader::with_capacity(1 << 20, f))
        .with_context(|| format!("{} is damaged or was written by a different version", path.display()))?;
    Ok((s.format == FORMAT).then_some(s))
}

pub fn exists(output: &Path) -> bool {
    output.join(FILE).is_file()
}

pub fn clear(output: &Path) {
    let _ = fs::remove_file(output.join(FILE));
}
