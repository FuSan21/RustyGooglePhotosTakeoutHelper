//! Native metadata reading and writing.

pub mod jpeg;
pub mod mp4;
pub mod png;
pub mod read;
pub mod tiff;
pub mod webp;
pub mod write;
pub mod xmp;

use std::fs::File;
use std::io;
use std::path::Path;
use std::sync::Mutex;

/// Largest single metadata block GPTH will load.
pub const MAX_BLOCK: u64 = 64 * 1024 * 1024;

/// Random access to a file or an in-memory block.
pub trait Source {
    fn size(&self) -> u64;
    fn read_at(&self, off: u64, buf: &mut [u8]) -> io::Result<usize>;

    /// Reads exactly `len` bytes, or fails.
    fn bytes(&self, off: u64, len: u64) -> io::Result<Vec<u8>> {
        if len > MAX_BLOCK || off.checked_add(len).is_none_or(|e| e > self.size()) {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        let mut v = vec![0; len as usize];
        let mut done = 0;
        while done < v.len() {
            match self.read_at(off + done as u64, &mut v[done..])? {
                0 => return Err(io::ErrorKind::UnexpectedEof.into()),
                n => done += n,
            }
        }
        Ok(v)
    }

    fn array<const N: usize>(&self, off: u64) -> io::Result<[u8; N]> {
        let mut a = [0; N];
        let mut done = 0;
        while done < N {
            match self.read_at(off + done as u64, &mut a[done..])? {
                0 => return Err(io::ErrorKind::UnexpectedEof.into()),
                n => done += n,
            }
        }
        Ok(a)
    }
}

impl Source for [u8] {
    fn size(&self) -> u64 {
        self.len() as u64
    }
    fn read_at(&self, off: u64, buf: &mut [u8]) -> io::Result<usize> {
        let tail = self.get(off as usize..).unwrap_or_default();
        let n = tail.len().min(buf.len());
        buf[..n].copy_from_slice(&tail[..n]);
        Ok(n)
    }
}

/// File access through one sliding window, so that walking small structures
/// costs a handful of reads instead of one per field.
pub struct FileSource {
    file: File,
    size: u64,
    window: Mutex<(u64, Vec<u8>)>,
}

const WINDOW: usize = 32 * 1024;

impl FileSource {
    pub fn open(path: &Path) -> io::Result<Self> {
        let file = File::open(path)?;
        let size = file.metadata()?.len();
        Ok(Self { file, size, window: Mutex::default() })
    }

    fn raw(&self, off: u64, buf: &mut [u8]) -> io::Result<usize> {
        read_file_at(&self.file, off, buf)
    }
}

pub fn read_file_at(file: &File, off: u64, buf: &mut [u8]) -> io::Result<usize> {
    #[cfg(windows)]
    return std::os::windows::fs::FileExt::seek_read(file, buf, off);
    #[cfg(unix)]
    return std::os::unix::fs::FileExt::read_at(file, buf, off);
}

impl Source for FileSource {
    fn size(&self) -> u64 {
        self.size
    }

    fn read_at(&self, off: u64, buf: &mut [u8]) -> io::Result<usize> {
        if buf.len() >= WINDOW {
            return self.raw(off, buf);
        }
        let mut w = self.window.lock().unwrap();
        let hit = off >= w.0 && off + buf.len() as u64 <= w.0 + w.1.len() as u64;
        if !hit {
            w.1.resize(WINDOW, 0);
            let mut filled = 0;
            while filled < buf.len() {
                match self.raw(off + filled as u64, &mut w.1[filled..])? {
                    0 => break,
                    n => filled += n,
                }
            }
            w.0 = off;
            w.1.truncate(filled);
        }
        let start = (off - w.0) as usize;
        let n = w.1.len().saturating_sub(start).min(buf.len());
        buf[..n].copy_from_slice(&w.1[start..start + n]);
        Ok(n)
    }
}

/// Metadata to embed in a file. `None` fields are left as they are.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Edit {
    /// `YYYY:MM:DD HH:MM:SS`
    pub clock: Option<String>,
    /// `+HH:MM`, only together with `clock`.
    pub offset: Option<String>,
    /// Exact instant (Unix seconds) for containers that store UTC.
    pub unix: Option<i64>,
    pub gps: Option<(f64, f64)>,
    pub description: Option<String>,
}

impl Edit {
    pub fn is_empty(&self) -> bool {
        self.clock.is_none() && self.gps.is_none() && self.description.is_none()
    }
}
