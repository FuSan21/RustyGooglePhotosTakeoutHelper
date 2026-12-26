//! Phase 6: set file timestamps to the capture date.

use crate::model::Item;
use crate::ui::{self, Progress};
use rayon::prelude::*;
use std::io;
use std::path::Path;
use std::time::SystemTime;

/// Sets modification (and optionally creation) time. Links are changed
/// themselves, not the file they point to.
pub fn set(path: &Path, time: SystemTime, creation: bool, is_link: bool) -> io::Result<()> {
    #[cfg(windows)]
    {
        use std::fs::{FileTimes, OpenOptions};
        use std::os::windows::fs::{FileTimesExt, OpenOptionsExt};
        const WRITE_ATTRIBUTES: u32 = 0x100;
        const BACKUP_SEMANTICS: u32 = 0x0200_0000;
        const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        let flags = BACKUP_SEMANTICS | if is_link { OPEN_REPARSE_POINT } else { 0 };
        let f = OpenOptions::new().access_mode(WRITE_ATTRIBUTES).custom_flags(flags).open(path)?;
        let mut t = FileTimes::new().set_modified(time);
        if creation {
            t = t.set_created(time);
        }
        f.set_times(t)
    }
    #[cfg(not(windows))]
    {
        use std::fs::{self, FileTimes};
        let t = FileTimes::new().set_modified(time);
        if is_link {
            return fs::set_times_nofollow(path, t);
        }
        #[cfg(target_os = "macos")]
        let t = if creation { std::os::macos::fs::FileTimesExt::set_created(t, time) } else { t };
        let _ = creation;
        fs::set_times(path, t)
    }
}

pub fn set_all(items: &[Item], creation: bool) -> usize {
    let bar = Progress::new("Setting file dates", items.len());
    items
        .par_iter()
        .map(|item| {
            let mut n = 0;
            if let Some(t) = item.date_taken.map(|t| t.system_time()) {
                for f in &item.files {
                    let Some(p) = &f.target else { continue };
                    match set(p, t, creation, f.is_shortcut) {
                        Ok(()) => n += 1,
                        Err(e) => ui::warn(format!("Cannot set file date of {}: {e}", p.display())),
                    }
                }
            }
            bar.inc();
            n
        })
        .sum()
}
