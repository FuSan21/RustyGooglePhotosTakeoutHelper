//! Runs the phases in order, saving progress between them.

use crate::config::{AlbumMode, Config, FixExtensions};
use crate::dates::Method;
use crate::embed::{self, EmbedStats};
use crate::exiftool::ExifTool;
use crate::extract::{self, Dictionary};
use crate::model::Item;
use crate::place::{self, Op, PlaceStats};
use crate::scan::{self, ScanStats};
use crate::state::{self, Snapshot, Stage, State};
use crate::ui::{self, human_duration};
use crate::{dedupe, times};
use anyhow::{Context, Result, bail};
use rayon::prelude::*;
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::fs;
use std::path::Path;
use std::time::Instant;

#[derive(Default, Debug, Serialize)]
pub struct Summary {
    pub scan: ScanStats,
    pub items: usize,
    pub albums: usize,
    pub merged: usize,
    pub duplicates_removed: usize,
    pub dates: Vec<(Method, usize)>,
    pub motion_photos: usize,
    pub placed: PlaceStats,
    pub embedded: EmbedStats,
    pub timestamps: usize,
    pub seconds: f64,
}

fn step<T>(n: u8, name: &str, f: impl FnOnce() -> Result<T>) -> Result<T> {
    ui::info(format!("\n[{n}/6] {name}"));
    let t = Instant::now();
    let r = f().with_context(|| format!("{name} failed"))?;
    ui::info(format!("      done in {}", human_duration(t.elapsed())));
    Ok(r)
}

fn detail(msg: String) {
    ui::info(format!("      {msg}"));
}

/// Settings that determine the result. A resumed run must use the same ones.
pub fn settings(c: &Config) -> String {
    format!(
        "{:?} {:?} {:?} {:?} {:?} {:?} {:?}",
        (c.albums, c.hardlink, &c.layout, &c.all_photos_dir, c.divide_partner_shared),
        (c.skip_extras, c.keep_duplicates, c.guess_from_name, c.fix_extensions),
        (c.transform_pixel_mp, c.local_timezone),
        (&c.json_dates, c.limit_filesize),
        c.write_exif,
        c.xmp_sidecars,
        c.update_creation_time,
    )
}

fn resume_state(cfg: &Config, settings: &str) -> Result<Option<State>> {
    if cfg.dry_run {
        return Ok(None);
    }
    if !cfg.resume {
        state::clear(&cfg.output);
        return Ok(None);
    }
    let Some(s) = state::load(&cfg.output)? else { return Ok(None) };
    if s.input != cfg.input {
        bail!(
            "{} belongs to an unfinished run on {}. Finish that run first, or use --no-resume.",
            cfg.output.display(),
            s.input.display()
        );
    }
    if s.settings != settings {
        bail!("the interrupted run used different options. Repeat it with the same ones, or use --no-resume.");
    }
    Ok(Some(s))
}

/// Early warning when files must be copied to another drive.
fn check_space(items: &[Item], ops: &[Vec<Op>], cfg: &Config) -> Result<()> {
    let copied: u64 = items
        .iter()
        .zip(ops)
        .flat_map(|(i, ops)| ops.iter().map(move |o| (i, o)))
        .map(|(i, o)| match o {
            Op::Place { file, .. } if !same_volume(&cfg.input, &cfg.output) => i.files[*file].size,
            Op::Copy { file, .. } => i.files[*file].size,
            _ => 0,
        })
        .sum();
    if copied > 0
        && let Ok(free) = fs4::available_space(&cfg.output)
        && free < copied
    {
        bail!(
            "not enough space on the output drive: {} needed, {} free. Nothing was moved yet.",
            ui::human_bytes(copied),
            ui::human_bytes(free)
        );
    }
    Ok(())
}

fn same_volume(a: &Path, b: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let dev = |p: &Path| fs::metadata(p).map(|m| m.dev()).ok();
        dev(a) == dev(b)
    }
    #[cfg(not(unix))]
    {
        let root = |p: &Path| {
            std::path::absolute(p).ok().and_then(|p| p.components().next().map(|c| c.as_os_str().to_ascii_lowercase()))
        };
        root(a) == root(b)
    }
}

pub fn run(cfg: &Config) -> Result<Summary> {
    let start = Instant::now();
    let mut sum = Summary::default();
    if cfg.fix_extensions == FixExtensions::Solo {
        let n = scan::fix_extensions_in_place(cfg)?;
        ui::info(format!("Corrected {n} file extension(s)."));
        sum.scan.extensions_fixed = n;
        return Ok(sum);
    }
    let settings = settings(cfg);
    let previous = resume_state(cfg, &settings)?;
    let at = previous.as_ref().map(|s| s.stage);
    if let Some(s) = at {
        ui::info(format!("Resuming the interrupted run (last completed step: {s:?})"));
    }
    let save = |stage, items: &[Item], plan: Option<&[Vec<Op>]>, info: Option<&Value>| {
        if cfg.dry_run {
            return Ok(());
        }
        let mut s = Snapshot::new(stage, &cfg.input, &settings, items);
        (s.plan, s.albums_info) = (plan, info);
        s.save(&cfg.output)
    };
    let done = |stage| at.is_some_and(|a| a >= stage);

    let threads = rayon::current_num_threads();
    let tool = ExifTool::find(cfg.exiftool.as_deref(), threads.min(8));
    match &tool {
        Some(t) => ui::info(format!("ExifTool {} found", t.version)),
        None if cfg.exiftool.is_some() => bail!("the given --exiftool path does not work"),
        None => ui::info(
            "ExifTool not found: JPEG, PNG, WebP, MP4 and MOV are handled natively, other formats keep the metadata they have.",
        ),
    }
    let dict = cfg.json_dates.as_deref().map(Dictionary::load).transpose()?;
    if let Some(d) = &dict {
        ui::info(format!("Loaded {} dates from the dictionary", d.len()));
    }

    let (mut items, saved_plan, saved_info) = match previous {
        Some(s) => (s.items, s.plan, s.albums_info),
        None => (Vec::new(), None, None),
    };

    if !done(Stage::Scanned) {
        step(1, "Scanning files", || {
            (items, sum.scan) = scan::scan(cfg)?;
            let s = &sum.scan;
            detail(format!("{} files in year folders, {} in albums", s.year_folder_files, s.album_files));
            for (n, what) in [
                (s.extensions_fixed, "wrong file extensions corrected"),
                (s.names_restored, "truncated file names restored"),
                (s.albums_recovered, "album entries recovered from sidecars"),
                (s.extras_skipped, "edited versions skipped (left in the input folder)"),
                (s.without_sidecar, "files without their own JSON sidecar"),
                (s.ignored_files, "non-media files ignored"),
            ] {
                if n > 0 {
                    detail(format!("{n} {what}"));
                }
            }
            save(Stage::Scanned, &items, None, None)
        })?;
        if items.is_empty() {
            bail!("no photos or videos found in {}", cfg.input.display());
        }
    }
    if !done(Stage::Deduplicated) {
        step(2, "Merging duplicates", || {
            sum.merged = dedupe::merge(&mut items, cfg.verify_duplicates);
            // Saved first: if deletion is interrupted, it is simply not repeated
            // for files that are already gone.
            save(Stage::Deduplicated, &items, None, None)?;
            sum.duplicates_removed = dedupe::remove_duplicates(&mut items, cfg);
            let verb = if cfg.keep_duplicates { "moved to _Duplicates" } else { "removed" };
            detail(format!("{} copies merged, {} redundant files {verb}", sum.merged, sum.duplicates_removed));
            Ok(())
        })?;
    }
    if !done(Stage::Dated) {
        step(3, "Finding dates", || {
            sum.dates = extract::extract(&mut items, cfg, dict.as_ref(), tool.as_ref());
            for (m, n) in sum.dates.iter().filter(|d| d.1 > 0) {
                detail(format!("{:<12} {n}", m.name()));
            }
            save(Stage::Dated, &items, None, None)
        })?;
    }
    if !done(Stage::Placed) {
        step(4, if cfg.dry_run { "Planning (dry run)" } else { "Moving files" }, || {
            let (ops, info, resumed) = match saved_plan.filter(|_| done(Stage::Planned)) {
                Some(ops) => (ops, saved_info, true),
                None => {
                    if let Some(mode) = cfg.transform_pixel_mp {
                        sum.motion_photos = place::transform_pixel(&mut items, mode);
                        detail(format!("{} Pixel motion photos converted", sum.motion_photos));
                    }
                    let plan = place::plan(&items, cfg);
                    if !cfg.dry_run {
                        check_space(&items, &plan.ops, cfg)?;
                    }
                    save(Stage::Planned, &items, Some(&plan.ops), plan.albums_info.as_ref())?;
                    (plan.ops, plan.albums_info, false)
                }
            };
            if cfg.dry_run {
                sum.placed = PlaceStats::count(&ops);
                write_report(cfg, &sum, &items, Some(&ops))?;
            } else {
                sum.placed = place::execute(&mut items, &ops, cfg, resumed)?;
                if let Some(v) = &info {
                    fs::write(cfg.output.join("albums-info.json"), serde_json::to_vec_pretty(v)?)?;
                }
            }
            let p = &sum.placed;
            detail(format!(
                "{} moved, {} linked, {} copied, {} deleted, {} failed",
                p.placed, p.links, p.copies, p.deleted, p.failed
            ));
            save(Stage::Placed, &items, None, None)
        })?;
    }
    sum.items = items.len();
    sum.albums = items.iter().flat_map(|i| i.albums.keys()).collect::<HashSet<_>>().len();
    if cfg.dry_run {
        sum.seconds = start.elapsed().as_secs_f64();
        return Ok(sum);
    }
    if !done(Stage::Embedded) {
        step(5, "Writing metadata", || {
            sum.embedded = embed::embed_all(&items, cfg, tool.as_ref());
            let e = &sum.embedded;
            detail(format!("{} dates, {} locations, {} captions written", e.dates, e.locations, e.captions));
            detail(format!(
                "{} files natively, {} with ExifTool, {} already complete",
                e.native, e.exiftool, e.unchanged
            ));
            if e.unsupported + e.failed > 0 {
                detail(format!("{} files cannot hold the metadata, {} failed (see log)", e.unsupported, e.failed));
            }
            if e.xmp_files > 0 {
                detail(format!("{} XMP sidecar files written", e.xmp_files));
            }
            save(Stage::Embedded, &items, None, None)
        })?;
    }
    step(6, "Setting file dates", || {
        sum.timestamps = times::set_all(&items, cfg.update_creation_time);
        detail(format!("{} files", sum.timestamps));
        Ok(())
    })?;
    sum.seconds = start.elapsed().as_secs_f64();
    write_report(cfg, &sum, &items, None)?;
    state::clear(&cfg.output);
    Ok(sum)
}

fn write_report(cfg: &Config, sum: &Summary, items: &[Item], plan: Option<&[Vec<Op>]>) -> Result<()> {
    let Some(path) = &cfg.report else { return Ok(()) };
    let v = json!({ "version": crate::constants::VERSION, "dryRun": cfg.dry_run, "summary": sum, "items": items, "plan": plan });
    fs::write(path, serde_json::to_vec(&v)?).with_context(|| format!("cannot write {}", path.display()))
}

/// `--fix`: corrects the dates of files in any folder, in place. A dry run only
/// lists the dates it found.
pub fn fix_dates(cfg: &Config) -> Result<usize> {
    let tool = ExifTool::find(cfg.exiftool.as_deref(), rayon::current_num_threads().min(8));
    let dict = cfg.json_dates.as_deref().map(Dictionary::load).transpose()?;
    let (mut items, _) = scan::scan(cfg)?;
    extract::extract(&mut items, cfg, dict.as_ref(), tool.as_ref());
    if cfg.dry_run {
        for i in &items {
            let date = i.date_taken.map_or("unknown".into(), |t| t.exif_clock(cfg.local_timezone));
            ui::info(format!(
                "{date}  {:<11} {}",
                i.method.unwrap_or(Method::None).name(),
                i.primary().source.display()
            ));
        }
        return Ok(0);
    }
    items.par_iter_mut().for_each(|i| i.files.iter_mut().for_each(|f| f.target = Some(f.source.clone())));
    if cfg.write_exif {
        let e = embed::embed_all(&items, cfg, tool.as_ref());
        ui::info(format!("Metadata written to {} files", e.native + e.exiftool));
    }
    Ok(times::set_all(&items, cfg.update_creation_time))
}

/// Whether the album mode needs a filesystem with links.
pub fn needs_links(mode: AlbumMode) -> bool {
    matches!(mode, AlbumMode::Shortcut | AlbumMode::ReverseShortcut)
}
