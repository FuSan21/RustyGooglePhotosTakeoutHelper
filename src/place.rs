//! Phase 4: put every file where it belongs.
//!
//! Planning is pure and sequential, so destinations and collision numbers are
//! the same on every run. The plan is saved before anything is touched, which
//! makes an interrupted run resumable file by file. Execution is parallel.

use crate::config::{AlbumMode, Config, PixelTransform};
use crate::constants::UNTITLED_ALBUMS;
use crate::mime;
use crate::model::{Content, Item, MediaFile};
use crate::motion;
use crate::names::{file_name, fs_key, sanitize_component, split_ext};
use crate::ui::{self, Progress};
use anyhow::{Context, Result, bail};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::Once;
use std::thread;
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Op {
    /// Move `files[file]` (or write its transformed content) to `to`.
    Place { file: usize, to: PathBuf },
    /// Copy the already placed `files[file]`.
    Copy { file: usize, to: PathBuf },
    /// Link at `at` to the placed `files[file]`. If `replaces` is set, the link
    /// stands in for that file, whose original is then deleted.
    Link { file: usize, at: PathBuf, replaces: Option<usize> },
    /// Delete an original whose content is already in the output.
    Delete { file: usize },
}

/// Hands out unique names per output folder.
#[derive(Default)]
struct Names(HashMap<PathBuf, HashSet<String>>);

impl Names {
    fn claim(&mut self, dir: &Path, name: &str) -> PathBuf {
        let used = self.0.entry(dir.to_owned()).or_insert_with(|| {
            fs::read_dir(dir)
                .map(|d| d.flatten().map(|e| fs_key(&e.file_name().to_string_lossy())).collect())
                .unwrap_or_default()
        });
        let name = sanitize_component(name);
        if used.insert(fs_key(&name)) {
            return dir.join(name);
        }
        let (stem, ext) = split_ext(&name);
        for n in 1.. {
            let candidate = format!("{stem}({n}){ext}");
            if used.insert(fs_key(&candidate)) {
                return dir.join(candidate);
            }
        }
        unreachable!()
    }
}

pub struct Plan {
    /// One list of operations per item, in item order.
    pub ops: Vec<Vec<Op>>,
    /// Contents of `albums-info.json`.
    pub albums_info: Option<Value>,
}

fn is_untitled(album: &str) -> bool {
    let a = album.to_lowercase();
    UNTITLED_ALBUMS
        .iter()
        .any(|u| a.strip_prefix(u).is_some_and(|r| r.chars().all(|c| c.is_ascii_digit() || " ()_-".contains(c))))
}

struct Planner<'a> {
    cfg: &'a Config,
    names: Names,
    info: BTreeMap<String, Vec<Value>>,
}

impl Planner<'_> {
    fn root(&self, item: &Item) -> PathBuf {
        let out = &self.cfg.output;
        if self.cfg.divide_partner_shared && item.partner_shared { out.join("PARTNER_SHARED") } else { out.clone() }
    }

    fn all_photos(&self, item: &Item) -> PathBuf {
        let mut d = self.root(item);
        if !self.cfg.all_photos_dir.is_empty() {
            d.push(&self.cfg.all_photos_dir);
        }
        d.join(self.cfg.layout.path(item.date_taken.map(|t| t.clock(self.cfg.local_timezone))))
    }

    fn album_dir(&self, item: &Item, album: &str) -> PathBuf {
        let group = if is_untitled(album) { "Untitled Albums" } else { "Albums" };
        self.root(item).join(group).join(sanitize_component(album))
    }

    fn place(&mut self, ops: &mut Vec<Op>, dir: &Path, file: usize, name: &str) -> PathBuf {
        let to = self.names.claim(dir, name);
        ops.push(Op::Place { file, to: to.clone() });
        to
    }

    fn item(&mut self, item: &Item) -> Vec<Op> {
        let mut ops = Vec::new();
        let files = &item.files;
        // Archive, trash and locked folders keep their own place in every mode.
        for (i, f) in files.iter().enumerate() {
            if let Some(s) = &f.special {
                let dir = self.cfg.output.join("Special Folders").join(s);
                self.place(&mut ops, &dir, i, &f.name());
            }
        }
        let usable: Vec<usize> = (0..files.len()).filter(|i| files[*i].special.is_none()).collect();
        // `files` is sorted best first, so this prefers a year-folder copy.
        let Some(&best) = usable.first() else { return ops };
        let (canonical, in_albums): (Vec<usize>, Vec<usize>) = usable.iter().partition(|i| files[**i].is_canonical);
        let all_photos = self.all_photos(item);
        // Albums known only from a sidecar have no file of their own to place.
        let bare: Vec<&String> = item.albums.keys().filter(|a| !files.iter().any(|f| item.in_album(f, a))).collect();
        let album_of = |i: usize| item.album_of(&files[i]).unwrap_or("Unknown Album");

        match self.cfg.albums {
            AlbumMode::Shortcut => {
                let to = self.place(&mut ops, &all_photos, best, &files[best].name());
                for &i in &in_albums {
                    let dir = self.album_dir(item, album_of(i));
                    let at = self.names.claim(&dir, &files[i].name());
                    ops.push(Op::Link { file: best, at, replaces: Some(i) });
                }
                self.link_bare(&mut ops, item, &bare, best, &to);
            }
            AlbumMode::ReverseShortcut => {
                let Some(&anchor) = in_albums.first() else {
                    let to = self.place(&mut ops, &all_photos, best, &files[best].name());
                    self.link_bare(&mut ops, item, &bare, best, &to);
                    return ops;
                };
                let mut anchor_at = PathBuf::new();
                for &i in &in_albums {
                    let dir = self.album_dir(item, album_of(i));
                    let to = self.place(&mut ops, &dir, i, &files[i].name());
                    if i == anchor {
                        anchor_at = to;
                    }
                }
                // Copies from several year folders are still one photo.
                if let Some(&c) = canonical.first() {
                    let at = self.names.claim(&all_photos, &files[c].name());
                    ops.push(Op::Link { file: anchor, at, replaces: Some(c) });
                }
                self.link_bare(&mut ops, item, &bare, anchor, &anchor_at);
            }
            AlbumMode::DuplicateCopy => {
                if let Some(&c) = canonical.first() {
                    self.place(&mut ops, &all_photos, c, &files[c].name());
                }
                for &i in &in_albums {
                    let dir = self.album_dir(item, album_of(i));
                    self.place(&mut ops, &dir, i, &files[i].name());
                }
                if canonical.is_empty() {
                    let to = self.names.claim(&all_photos, &files[best].name());
                    ops.push(Op::Copy { file: best, to });
                }
                for a in bare {
                    let dir = self.album_dir(item, a);
                    let to = self.names.claim(&dir, &files[best].name());
                    ops.push(Op::Copy { file: best, to });
                }
            }
            AlbumMode::Json | AlbumMode::Nothing => {
                let to = self.place(&mut ops, &all_photos, best, &files[best].name());
                ops.extend(usable[1..].iter().map(|&file| Op::Delete { file }));
                if self.cfg.albums == AlbumMode::Json {
                    for &i in &in_albums {
                        self.record(item, album_of(i), &files[i].name(), &to);
                    }
                    for a in bare {
                        self.record(item, a, &file_name(&to), &to);
                    }
                }
            }
            AlbumMode::Ignore => {
                if !canonical.is_empty() {
                    self.place(&mut ops, &all_photos, best, &files[best].name());
                }
                let skip = usize::from(!canonical.is_empty());
                ops.extend(usable[skip..].iter().map(|&file| Op::Delete { file }));
            }
        }
        ops
    }

    fn link_bare(&mut self, ops: &mut Vec<Op>, item: &Item, albums: &[&String], file: usize, target: &Path) {
        for a in albums {
            let at = self.names.claim(&self.album_dir(item, a), &file_name(target));
            ops.push(Op::Link { file, at, replaces: None });
        }
    }

    fn record(&mut self, item: &Item, album: &str, name: &str, target: &Path) {
        let rel = |p: &Path| p.strip_prefix(&self.cfg.output).unwrap_or(p).to_string_lossy().replace('\\', "/");
        let dir = rel(&self.album_dir(item, album));
        let entry = json!({
            "albumName": album,
            "albumPath": dir,
            "fileName": name,
            "filePath": format!("{dir}/{name}"),
            "targetPath": rel(target),
        });
        self.info.entry(album.to_owned()).or_default().push(entry);
    }
}

pub fn plan(items: &[Item], cfg: &Config) -> Plan {
    let mut p = Planner { cfg, names: Names::default(), info: BTreeMap::new() };
    let ops = items.iter().map(|i| p.item(i)).collect();
    let albums_info = (cfg.albums == AlbumMode::Json).then(|| {
        json!({
            "albums": p.info,
            "metadata": {
                "generated": chrono::Local::now().to_rfc3339(),
                "total_albums": p.info.len(),
                "total_entities": items.len(),
                "strategy": "json",
            },
        })
    });
    Plan { ops, albums_info }
}

// ───────────────────────── Pixel motion photos ─────────────────────────

/// Applies `--transform-pixel-mp`. Nothing is written yet: files get a new name
/// and a note on how to produce their content. Returns the number of motion
/// photos affected. Source files that are not placed stay in the input.
pub fn transform_pixel(items: &mut Vec<Item>, mode: PixelTransform) -> usize {
    let is_motion = |f: &MediaFile| mime::is_motion_photo(&file_name(&f.source));
    let key = |dir: &Path, name: &str| (dir.to_owned(), name.to_lowercase());
    let rename = |f: &mut MediaFile, ext: &str| {
        let n = f.name();
        f.new_name = Some(format!("{}.{ext}", split_ext(&n).0));
    };
    let motion: Vec<usize> = (0..items.len()).filter(|i| is_motion(items[*i].primary())).collect();
    if mode == PixelTransform::Mp4 {
        for &i in &motion {
            items[i].files.iter_mut().for_each(|f| rename(f, "mp4"));
        }
        return motion.len();
    }

    let mut by_path = HashMap::new();
    for (i, item) in items.iter().enumerate() {
        for f in &item.files {
            by_path.insert(key(f.dir(), &file_name(&f.source)), i);
        }
    }
    let mut absorbed = HashSet::new();
    for &i in &motion {
        // The still is exported next to the video as X.MP.jpg or X.jpg.
        let companion = items[i].files.iter().find_map(|f| {
            let name = file_name(&f.source);
            let stem = split_ext(&name).0;
            [format!("{name}.jpg"), format!("{name}.jpeg"), format!("{stem}.jpg"), format!("{stem}.jpeg")]
                .iter()
                .find_map(|n| by_path.get(&key(f.dir(), n)).copied())
                .filter(|c| *c != i && items[*c].primary().mime == "image/jpeg")
        });
        if let Some(c) = companion {
            let video = std::mem::take(&mut items[i]);
            let has_video = fs::read(&items[c].primary().source).is_ok_and(|b| motion::split(&b).is_some());
            let still = &mut items[c];
            for f in &mut still.files {
                match mode {
                    PixelTransform::Still if has_video => {
                        f.content = Content::StillOnly;
                        let n = f.name();
                        let (stem, ext) = split_ext(&n);
                        // X.MP.jpg -> X.jpg, now that it is a plain photo.
                        if mime::is_motion_photo(stem) {
                            f.new_name = Some(format!("{}{ext}", split_ext(stem).0));
                        }
                    }
                    PixelTransform::Jpg if !has_video => {
                        f.content = Content::WithVideo(video.primary().source.clone());
                    }
                    _ => {}
                }
            }
            for (album, dirs) in video.albums {
                still.albums.entry(album).or_default().extend(dirs);
            }
            still.partner_shared |= video.partner_shared;
            still.gps = still.gps.or(video.gps);
            still.description = still.description.take().or(video.description);
            if still.method > video.method {
                (still.date_taken, still.method) = (video.date_taken, video.method);
            }
            absorbed.insert(i);
            continue;
        }
        // No separate still. Some containers embed one; plain videos do not.
        let embedded = fs::read(&items[i].primary().source).is_ok_and(|b| motion::embedded_still(&b).is_some());
        for f in &mut items[i].files {
            if embedded {
                f.content = match mode {
                    PixelTransform::Still => Content::StillOnly,
                    _ => Content::WithVideo(f.source.clone()),
                };
                f.mime = "image/jpeg".into();
                rename(f, "jpg");
            } else {
                rename(f, "mp4");
            }
        }
    }
    let mut n = 0;
    items.retain(|_| {
        n += 1;
        !absorbed.contains(&(n - 1))
    });
    motion.len()
}

/// Produces transformed file content.
fn render(f: &MediaFile) -> Result<Vec<u8>> {
    let bytes = fs::read(&f.source)?;
    // A JPEG is its own still; otherwise it is embedded in the video container.
    let image = if mime::sniff(&bytes) == Some("image/jpeg") {
        &bytes[..]
    } else {
        motion::embedded_still(&bytes).context("no embedded still image")?
    };
    match &f.content {
        Content::WithVideo(v) if *v == f.source => motion::build(image, &bytes),
        Content::WithVideo(v) => motion::build(image, &fs::read(v)?),
        _ => motion::still(image),
    }
}

// ───────────────────────────── execution ─────────────────────────────

/// Retries operations that virus scanners and indexers briefly block.
pub fn patiently<T>(mut f: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    let mut wait = 20;
    loop {
        match f() {
            Err(e) if cfg!(windows) && wait <= 640 && matches!(e.raw_os_error(), Some(5 | 32 | 33)) => {
                thread::sleep(Duration::from_millis(wait));
                wait *= 2;
            }
            r => return r,
        }
    }
}

/// Moves a file, copying and verifying across drives. The copy only appears
/// under its final name once complete.
pub fn move_file(from: &Path, to: &Path) -> io::Result<()> {
    match patiently(|| fs::rename(from, to)) {
        Err(e) if e.kind() == io::ErrorKind::CrossesDevices => {
            copy_file(from, to)?;
            patiently(|| fs::remove_file(from))
        }
        r => r,
    }
}

fn copy_file(from: &Path, to: &Path) -> io::Result<()> {
    let tmp = crate::meta::write::temp_path(to);
    let r = fs::copy(from, &tmp).and_then(|n| {
        if n != fs::metadata(from)?.len() || n != fs::metadata(&tmp)?.len() {
            return Err(io::Error::other("copy is incomplete"));
        }
        patiently(|| fs::rename(&tmp, to))
    });
    if r.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    r
}

/// Path of `to` as seen from inside `dir`.
fn relative(dir: &Path, to: &Path) -> PathBuf {
    let (d, t): (Vec<_>, Vec<_>) = (dir.components().collect(), to.components().collect());
    let same = d.iter().zip(&t).take_while(|(a, b)| a == b).count();
    let up = d[same..].iter().map(|_| Component::ParentDir);
    up.chain(t[same..].iter().copied()).collect()
}

fn symlink(target: &Path, at: &Path) -> io::Result<()> {
    #[cfg(windows)]
    return std::os::windows::fs::symlink_file(target, at);
    #[cfg(unix)]
    return std::os::unix::fs::symlink(target, at);
}

/// Links are relative, so the output folder can be moved as a whole.
pub fn link(target: &Path, at: &Path, hard: bool) -> io::Result<()> {
    static NOTE: Once = Once::new();
    if !hard {
        match symlink(&relative(at.parent().unwrap_or(Path::new("")), target), at) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => return Err(e),
            Err(e) => NOTE.call_once(|| {
                ui::info(format!("Symbolic links are not permitted here ({e}); using hard links instead."));
            }),
        }
    }
    fs::hard_link(target, at)
}

/// Checks a link left by an interrupted run. Windows creates symbolic links in
/// two steps, so a kill can leave an empty file behind; that is cleared away.
fn is_link_to(target: &Path, at: &Path) -> Result<bool> {
    let Ok(m) = fs::symlink_metadata(at) else { return Ok(false) };
    if m.is_symlink() || same_file::is_same_file(target, at).unwrap_or(false) {
        return Ok(true);
    }
    if m.len() > 0 {
        bail!("{} is in the way of an album link", at.display());
    }
    fs::remove_file(at)?;
    Ok(false)
}

/// Whether the output drive supports links at all (FAT and exFAT do not).
pub fn links_supported(dir: &Path, hard: bool) -> bool {
    let (a, b) = (dir.join(".gpth-link-test"), dir.join(".gpth-link-test-2"));
    let _ = fs::remove_file(&b);
    let ok = fs::write(&a, b"x").is_ok()
        && ((!hard && symlink(Path::new(".gpth-link-test"), &b).is_ok()) || fs::hard_link(&a, &b).is_ok());
    let _ = fs::remove_file(&b);
    let _ = fs::remove_file(&a);
    ok
}

#[derive(Default, Debug, Clone, Serialize)]
pub struct PlaceStats {
    pub placed: usize,
    pub copies: usize,
    pub links: usize,
    pub deleted: usize,
    pub failed: usize,
}

impl PlaceStats {
    pub fn count(ops: &[Vec<Op>]) -> Self {
        let mut s = PlaceStats::default();
        ops.iter().flatten().for_each(|o| s.add(o));
        s
    }

    fn add(&mut self, op: &Op) {
        match op {
            Op::Place { .. } => self.placed += 1,
            Op::Copy { .. } => self.copies += 1,
            Op::Link { .. } => self.links += 1,
            Op::Delete { .. } => self.deleted += 1,
        }
    }

    fn join(mut self, o: Self) -> Self {
        self.placed += o.placed;
        self.copies += o.copies;
        self.links += o.links;
        self.deleted += o.deleted;
        self.failed += o.failed;
        self
    }
}

/// Runs one operation. `resumed` tolerates work an interrupted run already did.
fn run(item: &mut Item, op: &Op, hard: bool, resumed: bool) -> Result<()> {
    let placed = |item: &Item, i: usize| item.files[i].target.clone().context("the file it depends on was not placed");
    let discard = |f: &mut MediaFile| -> Result<()> {
        match patiently(|| fs::remove_file(&f.source)) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e.into()),
            _ => f.is_deleted = true,
        }
        Ok(())
    };
    let exists = |p: &Path| fs::symlink_metadata(p).is_ok();
    match op {
        Op::Place { file, to } => {
            let f = &mut item.files[*file];
            let done = resumed && exists(to) && !exists(&f.source);
            if !done {
                if f.content == Content::AsIs {
                    move_file(&f.source, to)?;
                } else {
                    fs::write(to, render(f)?)?;
                }
            }
            f.target = Some(to.clone());
        }
        Op::Copy { file, to } => {
            copy_file(&placed(item, *file)?, to)?;
            let f = MediaFile { target: Some(to.clone()), is_duplicate_copy: true, ..item.files[*file].clone() };
            item.files.push(f);
        }
        Op::Link { file, at, replaces } => {
            let target = placed(item, *file)?;
            if !(resumed && is_link_to(&target, at)?) {
                link(&target, at, hard)?;
            }
            let represented = replaces.unwrap_or(*file);
            let shortcut = MediaFile { target: Some(at.clone()), is_shortcut: true, ..item.files[represented].clone() };
            match replaces {
                Some(r) if r != file => {
                    item.files[*r] = shortcut;
                    discard(&mut item.files[*r])?;
                }
                _ => item.files.push(shortcut),
            }
        }
        Op::Delete { file } => {
            // Never remove an original unless its content is safe elsewhere.
            // Only `--albums ignore` plans a deletion without a placed copy.
            discard(&mut item.files[*file])?;
        }
    }
    Ok(())
}

pub fn execute(items: &mut [Item], ops: &[Vec<Op>], cfg: &Config, resumed: bool) -> Result<PlaceStats> {
    let dirs: BTreeSet<&Path> = ops
        .iter()
        .flatten()
        .filter_map(|o| match o {
            Op::Place { to, .. } | Op::Copy { to, .. } => to.parent(),
            Op::Link { at, .. } => at.parent(),
            Op::Delete { .. } => None,
        })
        .collect();
    for d in dirs {
        fs::create_dir_all(d).with_context(|| format!("cannot create {}", d.display()))?;
    }
    if items.len() != ops.len() {
        bail!("the saved plan does not match the saved items; run again with --no-resume");
    }
    let bar = Progress::new("Moving files", items.len());
    let stats = items
        .par_iter_mut()
        .zip(ops)
        .map(|(item, ops)| {
            let mut s = PlaceStats::default();
            for op in ops {
                if let Err(e) = run(item, op, cfg.hardlink, resumed) {
                    s.failed += 1;
                    let f = match op {
                        Op::Place { file, .. }
                        | Op::Copy { file, .. }
                        | Op::Link { file, .. }
                        | Op::Delete { file } => file,
                    };
                    ui::error(format!("Failed to process {}: {e:#}", item.files[*f].source.display()));
                    // Later steps rely on earlier ones; stop before deleting.
                    break;
                }
                s.add(op);
            }
            bar.inc();
            s
        })
        .reduce(PlaceStats::default, PlaceStats::join);
    Ok(stats)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn untitled_albums_are_whole_names() {
        assert!(is_untitled("Untitled") && is_untitled("Untitled(2)") && is_untitled("Ohne Titel 3"));
        assert!(!is_untitled("Unknown Pleasures") && !is_untitled("Holiday"));
    }

    #[test]
    fn relative_paths() {
        let p = |a: &str, b: &str| relative(Path::new(a), Path::new(b));
        assert_eq!(p("/o/Albums/X", "/o/ALL/2020/a.jpg"), Path::new("../../ALL/2020/a.jpg"));
        assert_eq!(p("/o", "/o/a.jpg"), Path::new("a.jpg"));
    }

    #[test]
    fn claims_unique_names() {
        let mut n = Names::default();
        let d = Path::new("/nonexistent-gpth");
        let names: Vec<_> = ["a.jpg", "a.jpg", "a(1).jpg", "b"].iter().map(|x| file_name(&n.claim(d, x))).collect();
        assert_eq!(names, ["a.jpg", "a(1).jpg", "a(1)(1).jpg", "b"]);
    }
}
