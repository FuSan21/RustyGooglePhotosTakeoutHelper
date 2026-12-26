use anyhow::{Context, Result};
use clap::Parser;
use gpth::cli::Cli;
use gpth::config::{AlbumMode, Config, FixExtensions};
use gpth::interactive::{self, Source};
use gpth::{archive, pipeline, place, resolve, scan, state, ui};
use rayon::prelude::*;
use std::fs;
use std::io::{self, IsTerminal};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

#[cfg(target_env = "musl")]
#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

/// An error with the exit code scripts can rely on.
#[derive(Debug)]
struct Exit(u8, String);

impl std::fmt::Display for Exit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.1)
    }
}
impl std::error::Error for Exit {}

const BAD_ARGUMENT: u8 = 2;
const MISSING_PATH: u8 = 10;
const NO_INPUT: u8 = 11;
const BAD_INPUT: u8 = 12;
const OUTPUT_NOT_EMPTY: u8 = 13;
const NO_LINKS: u8 = 14;

fn fail<T>(code: u8, msg: impl Into<String>) -> Result<T> {
    Err(Exit(code, msg.into()).into())
}

fn coded<T>(code: u8, r: Result<T>) -> Result<T> {
    r.or_else(|e| fail(code, format!("{e:#}")))
}

/// Absolute path without `.` and `..`, tolerant of trailing separators.
fn absolute(p: &Path) -> Result<PathBuf> {
    // `"C:\dir\"` on Windows swallows the rest of the command line.
    if cfg!(windows) && p.to_string_lossy().contains("\" --") {
        return fail(MISSING_PATH, "a path ends with a backslash before the closing quote; remove that backslash");
    }
    let mut out = PathBuf::new();
    for c in std::path::absolute(p)?.components() {
        if c == std::path::Component::ParentDir {
            out.pop();
        } else {
            out.push(c)
        }
    }
    Ok(out)
}

struct Input {
    /// Resolved Google Photos folder.
    photos: PathBuf,
    /// Temporary copy made by --keep-input, deleted after a clean run.
    clone: Option<PathBuf>,
    extracted: Option<PathBuf>,
}

fn unpack(archives: &[PathBuf], dir: PathBuf, cfg: &Config, skip_bad: bool) -> Result<Input> {
    if cfg.dry_run {
        return fail(BAD_ARGUMENT, "--dry-run needs an extracted folder; extract the archives first");
    }
    // A finished extraction is only intact if no run has moved files out of it,
    // unless that very run is being resumed.
    if archive::is_complete(archives, &dir) && cfg.resume && state::exists(&cfg.output) {
        ui::info(format!("Reusing extracted files in {}", dir.display()));
    } else {
        if state::exists(&cfg.output) && !cfg.resume {
            state::clear(&cfg.output);
        }
        coded(BAD_INPUT, archive::extract(archives, &dir, skip_bad))?;
    }
    Ok(Input { photos: coded(BAD_INPUT, resolve::google_photos(&dir))?, clone: None, extracted: Some(dir) })
}

fn copy_tree(from: &Path, to: &Path, skip: &Path) -> Result<()> {
    let dirs = scan::walk(from, Some(skip));
    let size: u64 = dirs.iter().flat_map(|d| &d.files).map(|f| f.2).sum();
    if fs4::available_space(from).is_ok_and(|free| free < size) {
        return fail(BAD_INPUT, format!("not enough space to copy the input ({} needed)", ui::human_bytes(size)));
    }
    let map = |p: &Path| to.join(p.strip_prefix(from).unwrap_or(p));
    for d in &dirs {
        fs::create_dir_all(map(&d.path))?;
    }
    let bar = ui::Progress::bytes("Copying input", size);
    dirs.par_iter().try_for_each(|d| {
        let jsons = d.jsons.iter().map(|j| (d.path.join(j), 0)).collect::<Vec<_>>();
        let files = d.files.par_iter().map(|(p, _, n)| (p.clone(), *n)).chain(jsons.into_par_iter());
        files.try_for_each(|(p, n)| {
            fs::copy(&p, map(&p)).with_context(|| format!("cannot copy {}", p.display()))?;
            bar.add(n);
            Ok(())
        })
    })
}

fn from_folder(root: &Path, cfg: &Config, keep: bool) -> Result<Input> {
    if !root.exists() {
        return fail(NO_INPUT, format!("input does not exist: {}", root.display()));
    }
    // Checked before copying, so a wrong path fails fast.
    let photos = coded(BAD_INPUT, resolve::google_photos(root))?;
    ui::info(format!("Google Photos folder: {}", photos.display()));
    if !keep || cfg.dry_run {
        return Ok(Input { photos, clone: None, extracted: None });
    }
    let name = |n: u32| {
        let mut s = root.file_name().unwrap_or_default().to_owned();
        s.push(if n == 0 { "_tmp".into() } else { format!("_tmp{}", n + 1) });
        root.with_file_name(s)
    };
    if let (true, Ok(Some(s))) = (cfg.resume, state::load(&cfg.output))
        && let Some(copy) = (0..100).map(name).find(|c| s.input.starts_with(c))
    {
        ui::info(format!("Continuing with the working copy {}", copy.display()));
        return Ok(Input { photos: s.input, clone: Some(copy), extracted: None });
    }
    let Some(copy) = (0..100).map(name).find(|c| !c.exists()) else {
        return fail(BAD_INPUT, "too many leftover working copies next to the input folder");
    };
    ui::info(format!("Creating working copy {}", copy.display()));
    copy_tree(root, &copy, &cfg.output)?;
    let photos = copy.join(photos.strip_prefix(root).unwrap_or(Path::new("")));
    Ok(Input { photos, clone: Some(copy), extracted: None })
}

/// Only logs, JSON files and the input itself may already be in the output.
fn is_occupied(output: &Path, input: &Path) -> bool {
    fs::read_dir(output).is_ok_and(|d| {
        d.flatten().any(|e| {
            let p = e.path();
            let ext = p.extension().map(|x| x.to_ascii_lowercase());
            let harmless = p.is_file() && ext.is_some_and(|x| x == "log" || x == "json");
            // Traces of a run that was interrupted before it did anything.
            let name = e.file_name();
            let ours = name.to_string_lossy().starts_with(".gpth-") || name == "progress.json.tmp";
            !harmless && !ours && !input.starts_with(&p)
        })
    })
}

fn organize(cli: &Cli, mut cfg: Config, source: Source, keep: bool) -> Result<bool> {
    cfg.output = absolute(&cfg.output)?;
    let root = match &source {
        Source::Folder(p) => absolute(p)?,
        Source::Archives(a) => absolute(a[0].parent().unwrap_or(Path::new(".")))?,
    };
    let resuming = cfg.resume && !cfg.dry_run && state::exists(&cfg.output);
    if cfg.output == root {
        return fail(OUTPUT_NOT_EMPTY, "input and output are the same folder");
    }
    let solo = cfg.fix_extensions == FixExtensions::Solo;
    if !cli.safety.append() && !resuming && !solo && is_occupied(&cfg.output, &root) {
        return fail(
            OUTPUT_NOT_EMPTY,
            format!("{} is not empty. Choose an empty folder, or use --append to add to it.", cfg.output.display()),
        );
    }
    if !cfg.dry_run && !solo {
        fs::create_dir_all(&cfg.output).with_context(|| format!("cannot create {}", cfg.output.display()))?;
        if cli.misc.save_log() {
            let path = ui::open_log(&cfg.output)?;
            ui::info(format!("Log file: {}", path.display()));
            ui::debug(format!("Command: {:?}", std::env::args().collect::<Vec<_>>()));
        }
        if pipeline::needs_links(cfg.albums) && !place::links_supported(&cfg.output, cfg.hardlink) {
            return fail(
                NO_LINKS,
                "the output drive does not support links (FAT/exFAT?). Use --albums duplicate-copy or another drive.",
            );
        }
    }
    if cfg.albums == AlbumMode::Ignore {
        ui::error("--albums ignore PERMANENTLY DELETES every photo that is only in an album.");
    }

    let skip_bad = cli.safety.skip_bad_archives();
    let input = match source {
        Source::Folder(_) if archive::is_archive(&root) => {
            let dir = root.with_file_name(".gpth-unzipped");
            unpack(&[root], dir, &cfg, skip_bad)?
        }
        Source::Folder(_) => match archive::in_dir(&root) {
            a if a.is_empty() => from_folder(&root, &cfg, keep)?,
            a => unpack(&a, root.join(".gpth-unzipped"), &cfg, skip_bad)?,
        },
        Source::Archives(a) => unpack(&a, root.join(".gpth-unzipped"), &cfg, skip_bad)?,
    };
    cfg.input.clone_from(&input.photos);

    let sum = pipeline::run(&cfg)?;
    let failures = sum.placed.failed;
    if solo {
        return Ok(true);
    }
    ui::info(format!(
        "\n{} {} photos and videos, {} albums, in {:.1} s",
        if cfg.dry_run { "Dry run:" } else { "Finished:" },
        sum.items,
        sum.albums,
        sum.seconds
    ));
    if cfg.dry_run {
        ui::info("Nothing was changed.");
        return Ok(true);
    }
    ui::info(format!("Your library: {}", cfg.output.display()));
    if failures > 0 {
        ui::error(format!(
            "{failures} photo(s) could not be moved completely and are still in {}",
            cfg.input.display()
        ));
    }
    if ui::warnings() > 0
        && let Some(log) = ui::log_path()
    {
        ui::info(format!("{} warning(s), see {}", ui::warnings(), log.display()));
    }
    if let Some(copy) = input.clone.filter(|_| failures == 0) {
        // Everything in it still exists in the untouched original.
        if let Err(e) = fs::remove_dir_all(&copy) {
            ui::warn(format!("Could not delete the working copy {}: {e}", copy.display()));
        }
    }
    if let Some(dir) = input.extracted {
        ui::info(format!("Once you have checked the result, you can delete {}", dir.display()));
    }
    Ok(failures == 0)
}

fn start(cli: &Cli, interactive: bool) -> Result<bool> {
    ui::set_verbose(cli.misc.verbose());
    // Mostly waiting for storage, so more threads than cores pay off.
    let threads = cli
        .misc
        .threads
        .map_or_else(|| std::thread::available_parallelism().map_or(8, |n| (n.get() * 2).clamp(8, 32)), usize::from);
    rayon::ThreadPoolBuilder::new().num_threads(threads).build_global()?;
    let mut cfg = coded(BAD_ARGUMENT, cli.config())?;

    if let Some(dir) = &cli.fix {
        let dir = absolute(dir)?;
        if !dir.is_dir() {
            return fail(NO_INPUT, format!("folder does not exist: {}", dir.display()));
        }
        // Nothing in the output exists in this mode, so nothing gets skipped.
        (cfg.output, cfg.input) = (PathBuf::new(), dir);
        let n = pipeline::fix_dates(&cfg)?;
        if !cfg.dry_run {
            ui::info(format!("Corrected the dates of {n} file(s)."));
        }
        return Ok(true);
    }
    if interactive {
        let a = interactive::ask(cfg)?;
        return organize(cli, a.config, a.source, a.keep_input);
    }
    let Some(input) = cli.input.clone() else {
        return fail(MISSING_PATH, "missing --input. Run gpth --help for the options.");
    };
    cfg.output = match (&cli.output, cfg.fix_extensions) {
        (Some(o), _) => o.clone(),
        (None, FixExtensions::Solo) => std::env::temp_dir().join("gpth-unused"),
        _ => return fail(MISSING_PATH, "missing --output. Run gpth --help for the options."),
    };
    organize(cli, cfg, Source::Folder(input), cli.safety.keep_input())
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let no_args = std::env::args_os().len() == 1;
    let interactive = cli.interactive || (no_args && io::stdin().is_terminal());
    let result = start(&cli, interactive);
    let code = match result {
        Ok(true) => 0,
        Ok(false) => 1,
        Err(e) => {
            ui::error(format!("{e:#}"));
            e.downcast_ref::<Exit>().map_or(1, |e| e.0)
        }
    };
    ui::flush();
    if interactive && no_args {
        interactive::pause();
    }
    ExitCode::from(code)
}
