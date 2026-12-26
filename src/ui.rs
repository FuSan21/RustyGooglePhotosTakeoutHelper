//! Console output, log file and progress bars.

use indicatif::{ProgressBar, ProgressDrawTarget, ProgressStyle};
use std::fs::File;
use std::io::{self, BufWriter, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

static VERBOSE: AtomicBool = AtomicBool::new(false);
static WARNINGS: AtomicUsize = AtomicUsize::new(0);
static LOG: Mutex<Option<(PathBuf, BufWriter<File>)>> = Mutex::new(None);
static BAR: Mutex<Option<ProgressBar>> = Mutex::new(None);

fn lock<T>(m: &'static Mutex<T>) -> MutexGuard<'static, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Clone, Copy, PartialEq)]
enum Level {
    Debug,
    Info,
    Warn,
    Error,
}

fn emit(level: Level, msg: &str) {
    let (label, color) = match level {
        Level::Debug => ("DEBUG", "36"),
        Level::Info => ("INFO", "32"),
        Level::Warn => ("WARNING", "33"),
        Level::Error => ("ERROR", "31"),
    };
    let verbose = VERBOSE.load(Relaxed);
    if level == Level::Debug && !verbose {
        return;
    }
    if let Some((_, f)) = lock(&LOG).as_mut() {
        let _ = writeln!(f, "{} [{label:^7}] {msg}", chrono::Local::now().format("%H:%M:%S"));
        if level == Level::Error {
            let _ = f.flush();
        }
    }
    // Warnings can number in the thousands; they go to the log and are counted.
    if level == Level::Warn {
        WARNINGS.fetch_add(1, Relaxed);
        if !verbose {
            return;
        }
    }
    let print = || {
        if level == Level::Info {
            println!("{msg}");
        } else if io::stderr().is_terminal() {
            eprintln!("\x1b[{color}m[{label}] {msg}\x1b[0m");
        } else {
            eprintln!("[{label}] {msg}");
        }
    };
    match lock(&BAR).as_ref() {
        Some(b) => b.suspend(print),
        None => print(),
    }
}

pub fn debug(msg: impl AsRef<str>) {
    emit(Level::Debug, msg.as_ref());
}
pub fn info(msg: impl AsRef<str>) {
    emit(Level::Info, msg.as_ref());
}
/// Recorded in the log and counted; shown on the console only with --verbose.
pub fn warn(msg: impl AsRef<str>) {
    emit(Level::Warn, msg.as_ref());
}
pub fn error(msg: impl AsRef<str>) {
    emit(Level::Error, msg.as_ref());
}

pub fn set_verbose(v: bool) {
    VERBOSE.store(v, Relaxed);
}
pub fn verbose() -> bool {
    VERBOSE.load(Relaxed)
}
pub fn warnings() -> usize {
    WARNINGS.load(Relaxed)
}

pub fn open_log(dir: &Path) -> io::Result<PathBuf> {
    let name = format!("gpth_v{}_{}.log", crate::constants::VERSION, chrono::Local::now().format("%Y%m%d-%H%M%S"));
    let path = dir.join(name);
    *lock(&LOG) = Some((path.clone(), BufWriter::new(File::create(&path)?)));
    Ok(path)
}

pub fn log_path() -> Option<PathBuf> {
    lock(&LOG).as_ref().map(|l| l.0.clone())
}

pub fn flush() {
    if let Some((_, f)) = lock(&LOG).as_mut() {
        let _ = f.flush();
    }
}

/// A progress bar that log lines are printed above.
pub struct Progress(ProgressBar);

impl Progress {
    pub fn new(label: &'static str, total: usize) -> Self {
        Self::styled(
            label,
            total as u64,
            "{msg:24} {bar:40.cyan/238} {percent:>3}% {human_pos}/{human_len} {per_sec:>12} {eta:>5}",
        )
    }

    pub fn bytes(label: &'static str, total: u64) -> Self {
        Self::styled(
            label,
            total,
            "{msg:24} {bar:40.cyan/238} {percent:>3}% {bytes}/{total_bytes} {bytes_per_sec:>12} {eta:>5}",
        )
    }

    fn styled(label: &'static str, total: u64, template: &str) -> Self {
        let bar = ProgressBar::with_draw_target(Some(total), ProgressDrawTarget::stderr_with_hz(12));
        bar.set_style(ProgressStyle::with_template(template).unwrap().progress_chars("━━─"));
        bar.set_message(label);
        bar.enable_steady_tick(Duration::from_millis(250));
        *lock(&BAR) = Some(bar.clone());
        Progress(bar)
    }

    pub fn inc(&self) {
        self.0.inc(1);
    }
    pub fn add(&self, n: u64) {
        self.0.inc(n);
    }
}

impl Drop for Progress {
    fn drop(&mut self) {
        lock(&BAR).take();
        self.0.finish_and_clear();
    }
}

pub fn human_bytes(n: u64) -> String {
    indicatif::HumanBytes(n).to_string()
}

pub fn human_duration(d: Duration) -> String {
    let s = d.as_secs();
    match s {
        0 => format!("{} ms", d.as_millis()),
        1..60 => format!("{:.1} s", d.as_secs_f64()),
        60..3600 => format!("{}m {:02}s", s / 60, s % 60),
        _ => format!("{}h {:02}m {:02}s", s / 3600, s / 60 % 60, s % 60),
    }
}
