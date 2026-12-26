//! ExifTool, for formats GPTH cannot handle natively.
//!
//! Several `-stay_open` processes run side by side; starting one costs far more
//! than any single command.

use anyhow::{Context, Result, anyhow, bail};
use serde_json::Value;
use std::env;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Condvar, Mutex};
use std::thread;
use std::time::Duration;

const TIMEOUT: Duration = Duration::from_secs(300);

struct Worker {
    child: Child,
    stdin: ChildStdin,
    out: Receiver<String>,
    err: Receiver<String>,
    next: u32,
}

fn lines(r: impl Read + Send + 'static) -> Receiver<String> {
    let (tx, rx) = channel();
    thread::spawn(move || {
        let mut r = BufReader::new(r);
        let mut buf = Vec::new();
        while r.read_until(b'\n', &mut buf).is_ok_and(|n| n > 0) {
            let line = String::from_utf8_lossy(&buf).trim_end().to_owned();
            buf.clear();
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    rx
}

fn command(exe: &Path) -> Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let mut c = Command::new(exe);
        c.creation_flags(0x0800_0000); // no console window
        c
    }
    #[cfg(not(windows))]
    Command::new(exe)
}

impl Worker {
    fn start(exe: &Path) -> Result<Self> {
        let mut child = command(exe)
            .args(["-stay_open", "True", "-@", "-"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .context("could not start ExifTool")?;
        let stdin = child.stdin.take().unwrap();
        let out = lines(child.stdout.take().unwrap());
        let err = lines(child.stderr.take().unwrap());
        Ok(Worker { child, stdin, out, err, next: 0 })
    }

    /// Runs one command and returns (stdout, stderr).
    fn run(&mut self, args: &[String]) -> Result<(String, String)> {
        if args.iter().any(|a| a.contains(['\n', '\r'])) {
            bail!("argument contains a line break");
        }
        self.next += 1;
        let id = self.next;
        let mut msg = args.join("\n");
        // `-echo4` marks the end of stderr, `{ready}` the end of stdout.
        msg.push_str(&format!("\n-echo4\n{{done{id}}}\n-execute{id}\n"));
        self.stdin.write_all(msg.as_bytes())?;
        self.stdin.flush()?;
        let collect = |rx: &Receiver<String>, end: String| -> Result<String> {
            let mut text = String::new();
            loop {
                let line = rx.recv_timeout(TIMEOUT).map_err(|e| anyhow!("ExifTool did not answer: {e}"))?;
                // Output without a final newline shares its line with the marker.
                if let Some(rest) = line.strip_suffix(&end) {
                    text.push_str(rest);
                    return Ok(text);
                }
                text.push_str(&line);
                text.push('\n');
            }
        };
        Ok((collect(&self.out, format!("{{ready{id}}}"))?, collect(&self.err, format!("{{done{id}}}"))?))
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.stdin.write_all(b"-stay_open\nFalse\n");
        let _ = self.stdin.flush();
        for _ in 0..50 {
            if !matches!(self.child.try_wait(), Ok(None)) {
                return;
            }
            thread::sleep(Duration::from_millis(20));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[derive(Default)]
struct Pool {
    idle: Vec<Worker>,
    running: usize,
}

pub struct ExifTool {
    exe: PathBuf,
    pub version: String,
    max: usize,
    pool: Mutex<Pool>,
    freed: Condvar,
}

impl ExifTool {
    /// Looks on `PATH`, next to the program and in the usual install locations.
    pub fn find(explicit: Option<&Path>, max: usize) -> Option<Self> {
        let try_exe = |exe: PathBuf| {
            let out = command(&exe).arg("-ver").stdin(Stdio::null()).output().ok()?;
            let version = String::from_utf8_lossy(&out.stdout).trim().to_owned();
            (out.status.success() && version.starts_with(|c: char| c.is_ascii_digit())).then(|| ExifTool {
                exe,
                version,
                max: max.max(1),
                pool: Mutex::default(),
                freed: Condvar::new(),
            })
        };
        if let Some(p) = explicit {
            return try_exe(p.to_owned());
        }
        let name = if cfg!(windows) { "exiftool.exe" } else { "exiftool" };
        let here = env::current_exe().ok().and_then(|e| e.parent().map(Path::to_owned));
        let mut places = Vec::new();
        for dir in [here, env::current_dir().ok()].into_iter().flatten() {
            places.push(dir.join(name));
            places.push(dir.join("exif_tool").join(name));
        }
        if cfg!(windows) {
            for p in [
                r"C:\Program Files\exiftool\exiftool.exe",
                r"C:\Program Files (x86)\exiftool\exiftool.exe",
                r"C:\exiftool\exiftool.exe",
                r"C:\ProgramData\chocolatey\bin\exiftool.exe",
            ] {
                places.push(p.into());
            }
        } else {
            for p in ["/usr/bin/exiftool", "/usr/local/bin/exiftool", "/opt/homebrew/bin/exiftool"] {
                places.push(p.into());
            }
        }
        try_exe(name.into()).or_else(|| places.into_iter().filter(|p| p.is_file()).find_map(try_exe))
    }

    fn run(&self, args: &[String]) -> Result<(String, String)> {
        let mut worker = {
            let mut p = self.pool.lock().unwrap();
            loop {
                if let Some(w) = p.idle.pop() {
                    break w;
                }
                if p.running < self.max {
                    p.running += 1;
                    drop(p);
                    match Worker::start(&self.exe) {
                        Ok(w) => break w,
                        Err(e) => {
                            self.retire();
                            return Err(e);
                        }
                    }
                }
                p = self.freed.wait(p).unwrap();
            }
        };
        let result = worker.run(args);
        if result.is_ok() {
            self.pool.lock().unwrap().idle.push(worker);
            self.freed.notify_one();
        } else {
            // Its streams may be out of step; never reuse it.
            drop(worker);
            self.retire();
        }
        result
    }

    fn retire(&self) {
        self.pool.lock().unwrap().running -= 1;
        self.freed.notify_one();
    }

    /// Reads all tags of a file as JSON.
    pub fn read(&self, path: &Path) -> Result<Value> {
        let mut args: Vec<String> =
            ["-q", "-q", "-fast", "-j", "-n", "-api", "QuickTimeUTC=1", "-charset", "filename=UTF8"]
                .map(String::from)
                .to_vec();
        args.push(path_arg(path)?);
        let (out, err) = self.run(&args)?;
        let v: Value = serde_json::from_str(&out).with_context(|| format!("ExifTool: {}", err.trim()))?;
        Ok(v[0].clone())
    }

    /// Writes tags to a file, preserving its timestamps.
    pub fn write(&self, path: &Path, tags: &[(&str, String)]) -> Result<()> {
        let mut args: Vec<String> =
            ["-P", "-overwrite_original", "-m", "-F", "-E", "-api", "QuickTimeUTC=1", "-charset", "filename=UTF8"]
                .map(String::from)
                .to_vec();
        args.extend(tags.iter().map(|(k, v)| format!("-{k}={}", escape(v))));
        args.push(path_arg(path)?);
        let (out, err) = self.run(&args)?;
        if out.contains("1 image files updated") {
            return Ok(());
        }
        let tmp = path.with_file_name(format!("{}_exiftool_tmp", crate::names::file_name(path)));
        let _ = std::fs::remove_file(tmp);
        let msg = err.lines().find(|l| l.contains("Error")).or(err.lines().next()).unwrap_or("nothing was written");
        bail!("{}", msg.trim())
    }
}

/// With `-E`, values are HTML-decoded. Escaping keeps multi-line captions from
/// being read as further arguments.
fn escape(v: &str) -> String {
    v.replace('&', "&amp;").replace('\r', "&#xd;").replace('\n', "&#xa;")
}

fn path_arg(path: &Path) -> Result<String> {
    let abs = std::path::absolute(path)?;
    let s = abs.to_str().context("file name is not valid Unicode")?;
    // ExifTool needs the extended form for paths beyond MAX_PATH.
    Ok(if cfg!(windows) && s.len() >= 248 && !s.starts_with(r"\\") { format!(r"\\?\{s}") } else { s.to_owned() })
}
