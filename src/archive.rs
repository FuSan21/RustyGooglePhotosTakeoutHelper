//! Unpacking Takeout archives.
//!
//! ZIP files keep an index, so the entries of all parts are extracted in one
//! parallel pass. TGZ files are streams; there, each part gets its own thread.

use crate::meta::read_file_at;
use crate::names::{fs_key, sanitize_component, year_folder};
use crate::ui::{self, Progress};
use anyhow::{Context, Result, bail};
use flate2::read::MultiGzDecoder;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use zip::ZipArchive;

const MARKER: &str = ".gpth-extraction.json";

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Zip,
    Tar,
    Tgz,
}

fn kind(path: &Path) -> Option<Kind> {
    let n = path.file_name()?.to_string_lossy().to_lowercase();
    if n.ends_with(".zip") {
        Some(Kind::Zip)
    } else if n.ends_with(".tgz") || n.ends_with(".tar.gz") {
        Some(Kind::Tgz)
    } else {
        n.ends_with(".tar").then_some(Kind::Tar)
    }
}

pub fn is_archive(path: &Path) -> bool {
    path.is_file() && kind(path).is_some()
}

/// Archives directly inside a folder.
pub fn in_dir(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<_> = fs::read_dir(dir)
        .map(|d| d.flatten().map(|e| e.path()).filter(|p| is_archive(p)).collect())
        .unwrap_or_default();
    v.sort();
    v
}

/// Independent buffered cursor over a shared file handle.
struct Shared {
    file: Arc<File>,
    size: u64,
    pos: u64,
    buf: Vec<u8>,
    buf_at: u64,
}

impl Shared {
    fn open(path: &Path) -> io::Result<Self> {
        let file = File::open(path)?;
        let size = file.metadata()?.len();
        Ok(Shared { file: Arc::new(file), size, pos: 0, buf: Vec::new(), buf_at: 0 })
    }
}

impl Clone for Shared {
    fn clone(&self) -> Self {
        Shared { file: self.file.clone(), size: self.size, pos: 0, buf: Vec::new(), buf_at: 0 }
    }
}

impl Read for Shared {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        const BUFFER: usize = 128 * 1024;
        if out.len() >= BUFFER {
            let n = read_file_at(&self.file, self.pos, out)?;
            self.pos += n as u64;
            return Ok(n);
        }
        if self.pos < self.buf_at || self.pos >= self.buf_at + self.buf.len() as u64 {
            self.buf.resize(BUFFER, 0);
            self.buf_at = self.pos;
            let n = read_file_at(&self.file, self.pos, &mut self.buf);
            self.buf.truncate(*n.as_ref().unwrap_or(&0));
            n?;
        }
        let have = &self.buf[(self.pos - self.buf_at) as usize..];
        let n = have.len().min(out.len());
        out[..n].copy_from_slice(&have[..n]);
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for Shared {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let at = match to {
            SeekFrom::Start(n) => Some(n),
            SeekFrom::End(d) => self.size.checked_add_signed(d),
            SeekFrom::Current(d) => self.pos.checked_add_signed(d),
        };
        self.pos = at.ok_or(io::ErrorKind::InvalidInput)?;
        Ok(self.pos)
    }
}

/// Relative output path for an archive entry. Absolute paths and `..` are
/// dropped, so nothing can be written outside the target folder.
fn safe_path(name: &str) -> Option<PathBuf> {
    let p: PathBuf =
        name.split(['/', '\\']).filter(|s| !s.is_empty() && *s != "." && *s != "..").map(sanitize_component).collect();
    (p.components().count() > 0 && p.components().all(|c| matches!(c, Component::Normal(_)))).then_some(p)
}

/// Folder that contains the "Photos from YYYY" folders, if it is unambiguous.
/// Lets full-account exports skip Drive, Mail and so on.
fn photos_prefix<'a>(paths: impl Iterator<Item = &'a PathBuf>) -> Option<PathBuf> {
    let mut found = BTreeSet::new();
    for p in paths {
        let parts: Vec<_> = p.components().collect();
        let year =
            parts[..parts.len() - 1].iter().position(|c| year_folder(&c.as_os_str().to_string_lossy()).is_some());
        if let Some(i) = year {
            found.insert(parts[..i].iter().collect::<PathBuf>());
        }
    }
    (found.len() == 1).then(|| found.pop_first()).flatten()
}

fn write_file(to: &Path, from: &mut impl Read) -> io::Result<u64> {
    let mut w = BufWriter::with_capacity(128 * 1024, File::create(to)?);
    let n = io::copy(from, &mut w)?;
    w.flush()?;
    Ok(n)
}

struct Job {
    zip: usize,
    entry: usize,
    to: PathBuf,
    size: u64,
}

fn extract_zips(zips: &[PathBuf], dir: &Path) -> Vec<String> {
    let mut errors = Vec::new();
    let mut open = Vec::new();
    let mut entries = Vec::new();
    for path in zips {
        let archive = Shared::open(path).and_then(|f| ZipArchive::new(f).map_err(io::Error::other));
        let mut z = match archive {
            Ok(z) => z,
            Err(e) => {
                errors.push(format!("{}: {e}", path.display()));
                continue;
            }
        };
        for i in 0..z.len() {
            match z.by_index_raw(i) {
                Ok(e) if e.is_dir() || e.is_symlink() => {}
                Ok(e) => {
                    // Names without the UTF-8 flag are still UTF-8 in practice.
                    let name = std::str::from_utf8(e.name_raw())
                        .map_or_else(|_| e.name().map(|n| n.into_owned()).unwrap_or_default(), str::to_owned);
                    if let Some(p) = safe_path(&name) {
                        entries.push((open.len(), i, p, e.size(), e.crc32()));
                    }
                }
                Err(e) => errors.push(format!("{}: {e}", path.display())),
            }
        }
        open.push((path, z));
    }

    if let Some(prefix) = photos_prefix(entries.iter().map(|e| &e.2)) {
        let before = entries.len();
        entries.retain(|e| e.2.starts_with(&prefix));
        if entries.len() < before {
            ui::info(format!("Skipping {} files that are not part of Google Photos", before - entries.len()));
        }
    }
    // Parts may repeat a file. Same content is written once; anything else is
    // kept under a second name rather than overwritten.
    let mut seen = BTreeMap::new();
    let mut jobs = Vec::new();
    for (zip, entry, path, size, crc) in entries {
        let key = fs_key(&path.to_string_lossy());
        let mut to = dir.join(&path);
        match seen.get(&key) {
            Some(c) if *c == (size, crc) => continue,
            Some(_) => {
                let name = crate::names::file_name(&path);
                let (stem, ext) = crate::names::split_ext(&name);
                to = to.with_file_name(format!("{stem}(part {}){ext}", zip + 1));
            }
            None => drop(seen.insert(key, (size, crc))),
        }
        jobs.push(Job { zip, entry, to, size });
    }
    let parents: BTreeSet<_> = jobs.iter().filter_map(|j| j.to.parent()).collect();
    for p in parents {
        if let Err(e) = fs::create_dir_all(p) {
            errors.push(format!("{}: {e}", p.display()));
            return errors;
        }
    }
    let bar = Progress::bytes("Extracting", jobs.iter().map(|j| j.size).sum());
    let failed: Vec<String> = jobs
        .par_iter()
        .with_max_len(1)
        .map_init(
            || open.iter().map(|(_, z)| z.clone()).collect::<Vec<_>>(),
            |zips, job| {
                // The reader checks the CRC once the entry is read to its end.
                let r = zips[job.zip].by_index(job.entry).map_err(io::Error::other).and_then(|mut e| {
                    let n = write_file(&job.to, &mut e)?;
                    if n == job.size { Ok(()) } else { Err(io::ErrorKind::UnexpectedEof.into()) }
                });
                bar.add(job.size);
                r.err().map(|e| {
                    let _ = fs::remove_file(&job.to);
                    format!("{}: {}: {e}", open[job.zip].0.display(), job.to.display())
                })
            },
        )
        .flatten()
        .collect();
    errors.extend(failed);
    errors
}

/// Reports how far a stream has been read.
struct Counted<'a, R>(R, &'a Progress);

impl<R: Read> Read for Counted<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.0.read(buf)?;
        self.1.add(n as u64);
        Ok(n)
    }
}

fn extract_tar(path: &Path, dir: &Path, bar: &Progress) -> Result<()> {
    let raw = BufReader::with_capacity(1 << 20, Counted(File::open(path)?, bar));
    let reader: Box<dyn Read> =
        if kind(path) == Some(Kind::Tgz) { Box::new(MultiGzDecoder::new(raw)) } else { Box::new(raw) };
    let mut tar = tar::Archive::new(BufReader::with_capacity(256 * 1024, reader));
    let mut made = HashSet::new();
    for entry in tar.entries()? {
        let mut e = entry.context("archive is damaged or cut short")?;
        if !e.header().entry_type().is_file() {
            continue;
        }
        let name = String::from_utf8_lossy(&e.path_bytes()).into_owned();
        let Some(rel) = safe_path(&name) else { continue };
        let to = dir.join(rel);
        if let Some(p) = to.parent().filter(|p| !made.contains(*p)) {
            fs::create_dir_all(p)?;
            made.insert(p.to_owned());
        }
        let size = e.size();
        if write_file(&to, &mut e)? != size {
            bail!("archive is cut short at {name}");
        }
    }
    Ok(())
}

#[derive(Serialize, Deserialize, PartialEq, Clone)]
struct Marker {
    complete: bool,
    archives: Vec<(String, u64)>,
}

fn marker_for(archives: &[PathBuf], complete: bool) -> Marker {
    let one = |p: &PathBuf| (crate::names::file_name(p), fs::metadata(p).map_or(0, |m| m.len()));
    Marker { complete, archives: archives.iter().map(one).collect() }
}

fn read_marker(dir: &Path) -> Option<Marker> {
    serde_json::from_slice(&fs::read(dir.join(MARKER)).ok()?).ok()
}

/// Whether `dir` holds the finished extraction of exactly these archives.
pub fn is_complete(archives: &[PathBuf], dir: &Path) -> bool {
    read_marker(dir) == Some(marker_for(archives, true))
}

/// Extracts all archives into `dir`, which must be empty or a leftover of an
/// earlier extraction. Unless `skip_bad`, any damaged archive is an error:
/// continuing would silently produce an incomplete library.
pub fn extract(archives: &[PathBuf], dir: &Path, skip_bad: bool) -> Result<()> {
    if fs::read_dir(dir).is_ok_and(|mut d| d.next().is_some()) {
        if read_marker(dir).is_none() {
            bail!("{} is not empty. Choose a new, empty folder for extraction.", dir.display());
        }
        fs::remove_dir_all(dir).with_context(|| format!("cannot clear {}", dir.display()))?;
    }
    fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    let save = |complete| {
        let json = serde_json::to_vec(&marker_for(archives, complete)).unwrap();
        fs::write(dir.join(MARKER), json)
    };
    save(false)?;

    let need: u64 = archives.iter().filter_map(|a| fs::metadata(a).ok()).map(|m| m.len()).sum();
    if let Ok(free) = fs4::available_space(dir)
        && free < need
    {
        bail!(
            "not enough space in {}: about {} needed, {} free",
            dir.display(),
            ui::human_bytes(need),
            ui::human_bytes(free)
        );
    }
    ui::info(format!("Extracting {} archive(s), {}", archives.len(), ui::human_bytes(need)));
    let (zips, tars): (Vec<PathBuf>, Vec<PathBuf>) = archives.iter().cloned().partition(|a| kind(a) == Some(Kind::Zip));
    let mut errors = if zips.is_empty() { Vec::new() } else { extract_zips(&zips, dir) };
    if !tars.is_empty() {
        let bar =
            Progress::bytes("Extracting", tars.iter().filter_map(|t| fs::metadata(t).ok()).map(|m| m.len()).sum());
        errors.par_extend(
            tars.par_iter()
                .with_max_len(1)
                .filter_map(|t| extract_tar(t, dir, &bar).err().map(|e| format!("{}: {e:#}", t.display()))),
        );
    }
    for e in &errors {
        ui::error(format!("Extraction problem: {e}"));
    }
    if !errors.is_empty() && !skip_bad {
        bail!(
            "{} file(s) could not be extracted. Download the damaged archives again, or accept an incomplete result \
             with --skip-bad-archives.",
            errors.len()
        );
    }
    save(true)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use zip::write::SimpleFileOptions;

    fn zip(path: &Path, files: &[(&str, &[u8])]) {
        let mut z = zip::ZipWriter::new(File::create(path).unwrap());
        for (n, b) in files {
            z.start_file(*n, SimpleFileOptions::default()).unwrap();
            z.write_all(b).unwrap();
        }
        z.finish().unwrap();
    }

    fn tgz(path: &Path, files: &[(&str, &[u8])]) {
        let gz = flate2::write::GzEncoder::new(File::create(path).unwrap(), flate2::Compression::fast());
        let mut t = tar::Builder::new(gz);
        for (n, b) in files {
            let mut h = tar::Header::new_gnu();
            h.set_size(b.len() as u64);
            h.set_mode(0o644);
            t.append_data(&mut h, n, *b).unwrap();
        }
        t.into_inner().unwrap().finish().unwrap();
    }

    #[test]
    fn merges_parts_and_skips_other_services() {
        let d = tempfile::tempdir().unwrap();
        let (a, b, out) = (d.path().join("1.zip"), d.path().join("2.zip"), d.path().join("out"));
        let long = "x".repeat(300_000);
        zip(&a, &[("Takeout/Google Photos/Photos from 2020/a.jpg", b"A"), ("Takeout/Drive/secret.jpg", b"no")]);
        zip(
            &b,
            &[
                ("Takeout/Google Photos/Trip 😀/b.jpg", long.as_bytes()),
                ("Takeout/Google Photos/Photos from 2020/a.jpg", b"A"),
            ],
        );
        let archives = [a, b];
        extract(&archives, &out, false).unwrap();
        let g = out.join("Takeout/Google Photos");
        assert_eq!(fs::read(g.join("Photos from 2020/a.jpg")).unwrap(), b"A");
        assert_eq!(fs::read(g.join("Trip 😀/b.jpg")).unwrap(), long.as_bytes());
        assert!(!out.join("Takeout/Drive").exists());
        assert!(is_complete(&archives, &out));
        extract(&archives, &out, false).expect("own leftovers may be replaced");
    }

    #[test]
    fn extracts_tgz_with_long_names() {
        let d = tempfile::tempdir().unwrap();
        let (a, out) = (d.path().join("t.tgz"), d.path().join("out"));
        let name = format!("Takeout/Google Photos/{}/ü.jpg", "n".repeat(150));
        tgz(&a, &[(&name, b"data")]);
        extract(&[a], &out, false).unwrap();
        assert_eq!(fs::read(out.join(name)).unwrap(), b"data");
    }

    #[test]
    fn cannot_escape_the_target_folder() {
        for (n, want) in
            [("../../evil", Some("evil")), ("/abs/x", Some("abs/x")), ("..\\..\\w", Some("w")), ("../", None)]
        {
            assert_eq!(safe_path(n), want.map(PathBuf::from), "{n}");
        }
        assert_eq!(safe_path("C:/x"), Some(PathBuf::from("C_/x")));
    }

    #[test]
    fn damaged_archives_are_reported() {
        let d = tempfile::tempdir().unwrap();
        let (a, b) = (d.path().join("a.zip"), d.path().join("b.tgz"));
        fs::write(&a, b"PK not really").unwrap();
        tgz(&b, &[("x/y.jpg", &[7; 100_000])]);
        let bytes = fs::read(&b).unwrap();
        fs::write(&b, &bytes[..bytes.len() / 2]).unwrap();
        for p in [a, b] {
            let out = d.path().join("out");
            assert!(extract(std::slice::from_ref(&p), &out, false).is_err());
            assert!(!is_complete(std::slice::from_ref(&p), &out));
            extract(std::slice::from_ref(&p), &out, true).unwrap();
        }
    }

    #[test]
    fn refuses_foreign_folders() {
        let d = tempfile::tempdir().unwrap();
        let a = d.path().join("a.zip");
        zip(&a, &[("x.jpg", b"1")]);
        let pictures = d.path().join("Pictures");
        fs::create_dir(&pictures).unwrap();
        fs::write(pictures.join("mine.jpg"), b"1").unwrap();
        assert!(extract(&[a], &pictures, false).is_err());
        assert!(pictures.join("mine.jpg").exists());
    }
}
