//! Phase 2: merge files with identical content.

use crate::config::Config;
use crate::meta::read_file_at;
use crate::model::Item;
use crate::names::lower_ext;
use crate::place::move_file;
use crate::ui::{self, Progress};
use rayon::prelude::*;
use std::collections::HashMap;
use std::fs::{self, File};
use std::hash::Hash;
use std::io::{self, Read};
use std::path::Path;
use xxhash_rust::xxh3::{Xxh3, xxh3_128};

const SAMPLE: usize = 4096;
/// Below this size, reading everything is as cheap as sampling.
const SMALL: u64 = 64 * 1024;

/// Hash of the first and last block, enough to tell most files apart.
fn sample_hash(path: &Path, size: u64) -> io::Result<u128> {
    if size <= SMALL {
        return Ok(xxh3_128(&fs::read(path)?));
    }
    let f = File::open(path)?;
    let mut buf = [0; SAMPLE * 2];
    let a = read_file_at(&f, 0, &mut buf[..SAMPLE])?;
    let b = read_file_at(&f, size - SAMPLE as u64, &mut buf[SAMPLE..])?;
    if a + b != buf.len() {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(xxh3_128(&buf))
}

fn full_hash(path: &Path) -> io::Result<u128> {
    let mut f = File::open(path)?;
    let mut h = Xxh3::new();
    let mut buf = vec![0; 512 * 1024];
    loop {
        match f.read(&mut buf)? {
            0 => return Ok(h.digest128()),
            n => h.update(&buf[..n]),
        }
    }
}

fn same_bytes(a: &Path, b: &Path) -> io::Result<bool> {
    let (mut a, mut b) = (File::open(a)?, File::open(b)?);
    let (mut x, mut y) = (vec![0; 256 * 1024], vec![0; 256 * 1024]);
    loop {
        let n = a.read(&mut x)?;
        if n == 0 {
            return Ok(b.read(&mut y)? == 0);
        }
        if b.read_exact(&mut y[..n]).is_err() || x[..n] != y[..n] {
            return Ok(false);
        }
    }
}

/// Splits groups further by a key, keeping only groups that still have peers.
/// Files that cannot be read drop out and are therefore never merged.
fn refine<K: Eq + Hash + Send>(
    groups: Vec<Vec<usize>>,
    key: impl Fn(usize) -> io::Result<K> + Sync,
) -> Vec<Vec<usize>> {
    let flat: Vec<(usize, usize)> =
        groups.iter().enumerate().flat_map(|(g, v)| v.iter().map(move |i| (g, *i))).collect();
    let keys: Vec<Option<K>> = flat.par_iter().with_max_len(1).map(|(_, i)| key(*i).ok()).collect();
    let mut map: HashMap<(usize, K), Vec<usize>> = HashMap::new();
    for ((g, i), k) in flat.into_iter().zip(keys) {
        if let Some(k) = k {
            map.entry((g, k)).or_default().push(i);
        }
    }
    map.into_values().filter(|v| v.len() > 1).collect()
}

/// Groups of indices with identical content.
fn identical(items: &[Item]) -> Vec<Vec<usize>> {
    let mut by_size: HashMap<(u64, String), Vec<usize>> = HashMap::new();
    for (i, item) in items.iter().enumerate() {
        let f = item.primary();
        // Empty files are damaged exports, not copies of each other.
        if f.size > 0 {
            by_size.entry((f.size, lower_ext(&f.name()))).or_default().push(i);
        }
    }
    let groups: Vec<_> = by_size.into_values().filter(|v| v.len() > 1).collect();
    let path = |i: usize| items[i].primary().source.as_path();

    let bar = Progress::new("Comparing files", groups.iter().map(Vec::len).sum());
    let groups = refine(groups, |i| {
        let h = sample_hash(path(i), items[i].primary().size);
        bar.inc();
        h
    });
    drop(bar);
    let (small, large): (Vec<_>, Vec<_>) = groups.into_iter().partition(|g| items[g[0]].primary().size <= SMALL);
    let bytes = large.iter().flatten().map(|i| items[*i].primary().size).sum();
    let bar = Progress::bytes("Hashing duplicates", bytes);
    let mut out = refine(large, |i| {
        let h = full_hash(path(i));
        bar.add(items[i].primary().size);
        h
    });
    drop(bar);
    out.extend(small);
    for g in &mut out {
        g.sort_unstable();
    }
    out.sort_unstable();
    out
}

/// Merges identical items. Returns the number that were merged away.
pub fn merge(items: &mut Vec<Item>, verify: bool) -> usize {
    let mut groups = identical(items);
    if verify {
        groups.par_iter_mut().for_each(|g| {
            let first = items[g[0]].primary().source.clone();
            g.retain(|i| {
                let p = &items[*i].primary().source;
                *p == first || same_bytes(&first, p).unwrap_or(false)
            });
        });
    }
    let before = items.len();
    let mut slots: Vec<Option<Item>> = std::mem::take(items).into_iter().map(Some).collect();
    for g in groups {
        let mut kept = slots[g[0]].take().unwrap();
        for i in &g[1..] {
            kept.merge(slots[*i].take().unwrap());
        }
        kept.normalize();
        slots[g[0]] = Some(kept);
    }
    items.extend(slots.into_iter().flatten());
    before - items.len()
}

/// Deletes same-folder duplicates, or moves them to `_Duplicates`.
pub fn remove_duplicates(items: &mut [Item], cfg: &Config) -> usize {
    let total = items.iter().map(|i| i.duplicates.len()).sum();
    if total == 0 || cfg.dry_run {
        return total;
    }
    let bar = Progress::new("Removing duplicates", total);
    let dir = cfg.output.join("_Duplicates");
    items
        .par_iter_mut()
        .flat_map(|i| i.duplicates.par_iter_mut())
        .map(|f| {
            let result = if cfg.keep_duplicates {
                let rel = f.source.strip_prefix(&cfg.input).unwrap_or(&f.source);
                let to = dir.join(rel);
                to.parent().map_or(Ok(()), fs::create_dir_all).and_then(|()| move_file(&f.source, &to))
            } else {
                fs::remove_file(&f.source)
            };
            bar.inc();
            match result {
                Ok(()) => {
                    f.is_deleted = true;
                    1
                }
                Err(e) => {
                    ui::error(format!("Cannot remove duplicate {}: {e}", f.source.display()));
                    0
                }
            }
        })
        .sum()
}
