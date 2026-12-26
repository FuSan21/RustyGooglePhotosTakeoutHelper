//! Builds small Takeout exports for tests.
#![allow(dead_code)]

use gpth::config::Config;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

/// 2020-06-15T12:00:00Z
pub const T: i64 = 1_592_222_400;

pub struct Export {
    pub dir: TempDir,
    pub input: PathBuf,
    pub output: PathBuf,
}

/// A structurally valid JPEG with unique content.
pub fn jpg(tag: &str) -> Vec<u8> {
    let mut v = vec![0xFF, 0xD8, 0xFF, 0xE0, 0, 16];
    v.extend_from_slice(b"JFIF\0\x01\x01\0\0\x01\0\x01\0\0");
    v.extend_from_slice(&[0xFF, 0xFE]);
    v.extend_from_slice(&(tag.len() as u16 + 2).to_be_bytes());
    v.extend_from_slice(tag.as_bytes());
    v.extend_from_slice(&[0xFF, 0xDA, 0, 4, 1, 1, 0x55, 0xFF, 0x00, 0x66, 0xFF, 0xD9]);
    v
}

fn atom(kind: &[u8], body: &[u8]) -> Vec<u8> {
    [&(body.len() as u32 + 8).to_be_bytes(), kind, body].concat()
}

pub fn mp4(tag: &str) -> Vec<u8> {
    let trak = atom(b"trak", &atom(b"tkhd", &[0; 84]));
    [
        atom(b"ftyp", b"isom\0\0\x02\0isommp42"),
        atom(b"moov", &[atom(b"mvhd", &[0; 100]), trak].concat()),
        atom(b"mdat", tag.as_bytes()),
    ]
    .concat()
}

impl Export {
    pub fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("Takeout").join("Google Photos");
        fs::create_dir_all(&input).unwrap();
        let output = dir.path().join("out");
        Export { dir, input, output }
    }

    pub fn file(&self, path: &str, bytes: &[u8]) -> &Self {
        let p = self.input.join(path);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, bytes).unwrap();
        self
    }

    pub fn sidecar(&self, media: &str, title: &str, time: i64) -> &Self {
        let json = format!(r#"{{"title":{title:?},"photoTakenTime":{{"timestamp":"{time}"}}}}"#);
        self.file(&format!("{media}.supplemental-metadata.json"), json.as_bytes())
    }

    /// A photo together with its sidecar.
    pub fn photo(&self, path: &str, tag: &str, time: i64) -> &Self {
        let title = path.rsplit('/').next().unwrap();
        self.file(path, &jpg(tag)).sidecar(path, title, time)
    }

    pub fn config(&self) -> Config {
        fs::create_dir_all(&self.output).unwrap();
        Config { input: self.input.clone(), output: self.output.clone(), ..Default::default() }
    }

    pub fn out(&self) -> BTreeMap<String, String> {
        tree(&self.output)
    }

    /// Media files still in the input folder.
    pub fn left(&self) -> Vec<String> {
        tree(&self.input).into_keys().filter(|p| !p.ends_with(".json")).collect()
    }

    pub fn read(&self, path: &str) -> Vec<u8> {
        fs::read(self.output.join(path)).unwrap_or_else(|e| panic!("{path}: {e}"))
    }
}

/// Relative path -> kind (`file` or `link`), ignoring logs and progress files.
pub fn tree(root: &Path) -> BTreeMap<String, String> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, String>) {
        for e in fs::read_dir(dir).into_iter().flatten().flatten() {
            let (p, t) = (e.path(), e.file_type().unwrap());
            if t.is_dir() {
                walk(root, &p, out);
                continue;
            }
            let rel = p.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
            if !rel.ends_with(".log") {
                out.insert(rel, if t.is_symlink() { "link" } else { "file" }.into());
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

pub fn names(t: &BTreeMap<String, String>) -> Vec<&str> {
    t.keys().map(String::as_str).collect()
}
