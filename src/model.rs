//! Media items and the physical files behind them.

use crate::constants::SPECIAL_FOLDERS;
use crate::dates::{Method, Taken};
use crate::names::file_name;
use crate::sidecar::Metadata;
use indexmap::{IndexMap, IndexSet};
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::path::{Path, PathBuf};
use std::sync::Arc;

fn is_false(b: &bool) -> bool {
    !b
}

/// What to do with a file's content when it is placed in the output.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Content {
    #[default]
    AsIs,
    /// Keep only the still image of a motion photo.
    StillOnly,
    /// Append this video to the still image, producing a motion photo.
    WithVideo(PathBuf),
}

impl Content {
    fn is_as_is(&self) -> bool {
        *self == Content::AsIs
    }
}

/// One physical file of the export.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MediaFile {
    #[serde(rename = "sourcePath")]
    pub source: PathBuf,
    #[serde(rename = "targetPath", skip_serializing_if = "Option::is_none")]
    pub target: Option<PathBuf>,
    /// Corrected name, when the one on disk is wrong or cut short.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub new_name: Option<String>,
    pub mime: String,
    pub size: u64,
    /// Lives in a "Photos from YYYY" folder rather than an album.
    pub is_canonical: bool,
    /// Localised name of the Archive/Trash/Locked folder it lives in.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub special: Option<String>,
    #[serde(skip_serializing_if = "is_false")]
    pub is_shortcut: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub is_duplicate_copy: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub is_deleted: bool,
    #[serde(skip_serializing_if = "Content::is_as_is")]
    pub content: Content,
    /// Metadata of this file's own sidecar.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sidecar: Option<Arc<Metadata>>,
    /// Capture time of a live-photo partner's sidecar.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub partner_taken: Option<i64>,
}

impl MediaFile {
    pub fn name(&self) -> String {
        self.new_name.clone().unwrap_or_else(|| file_name(&self.source))
    }

    pub fn dir(&self) -> &Path {
        self.source.parent().unwrap_or(Path::new(""))
    }

    /// Where the file is right now.
    pub fn current(&self) -> &Path {
        self.target.as_deref().unwrap_or(&self.source)
    }

    /// Best file first: year folder, then the shortest and simplest name.
    pub fn rank(&self, other: &Self) -> Ordering {
        let key = |f: &Self| {
            let name = file_name(&f.source).chars().count();
            (f.special.is_some(), !f.is_canonical, name, f.source.as_os_str().len())
        };
        key(self).cmp(&key(other)).then_with(|| self.source.cmp(&other.source))
    }
}

/// `Archive`, `Papierkorb`, ... with only the first letter capitalised.
pub fn special_folder(name: &str) -> Option<String> {
    let lower = name.trim().to_lowercase();
    SPECIAL_FOLDERS.contains(&lower.as_str()).then(|| {
        let mut c = lower.chars();
        c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
    })
}

/// A photo or video, however many copies of it the export contains.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Item {
    /// Copies in different folders, best first. Never empty.
    pub files: Vec<MediaFile>,
    /// Redundant copies next to a better one in the same folder.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub duplicates: Vec<MediaFile>,
    /// Album name -> folders the album's files are in.
    #[serde(skip_serializing_if = "IndexMap::is_empty")]
    pub albums: IndexMap<String, IndexSet<PathBuf>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub date_taken: Option<Taken>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub method: Option<Method>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gps: Option<(f64, f64)>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub people: Vec<String>,
    #[serde(skip_serializing_if = "is_false")]
    pub favorite: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub partner_shared: bool,
}

impl Item {
    pub fn new(file: MediaFile) -> Self {
        Item { files: vec![file], ..Default::default() }
    }

    pub fn primary(&self) -> &MediaFile {
        &self.files[0]
    }

    pub fn add_album(&mut self, name: &str, dir: &Path) {
        self.albums.entry(name.to_owned()).or_default().insert(dir.to_owned());
    }

    /// Absorbs another item with identical content.
    pub fn merge(&mut self, other: Item) {
        self.files.extend(other.files);
        self.duplicates.extend(other.duplicates);
        for (name, dirs) in other.albums {
            self.albums.entry(name).or_default().extend(dirs);
        }
        self.partner_shared |= other.partner_shared;
    }

    /// Sorts the copies and separates same-folder duplicates.
    pub fn normalize(&mut self) {
        let mut all = std::mem::take(&mut self.files);
        all.append(&mut self.duplicates);
        all.sort_by(MediaFile::rank);
        for f in all {
            if self.files.iter().any(|k| k.dir() == f.dir()) {
                self.duplicates.push(f);
            } else {
                self.files.push(f);
            }
        }
    }

    pub fn in_album(&self, file: &MediaFile, album: &str) -> bool {
        self.albums.get(album).is_some_and(|dirs| dirs.iter().any(|d| file.dir().starts_with(d)))
    }

    /// Album a file physically belongs to.
    pub fn album_of(&self, file: &MediaFile) -> Option<&str> {
        self.albums.keys().find(|a| self.in_album(file, a)).map(String::as_str)
    }

    /// Everything the sidecars of all copies say, best copy first.
    pub fn sidecars(&self) -> impl Iterator<Item = &Metadata> {
        self.files.iter().chain(&self.duplicates).filter_map(|f| f.sidecar.as_deref())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str, canonical: bool) -> MediaFile {
        MediaFile { source: path.into(), is_canonical: canonical, ..Default::default() }
    }

    #[test]
    fn splits_copies_by_folder() {
        let mut i = Item::new(file("in/Album/IMG(1).jpg", false));
        i.add_album("Album", Path::new("in/Album"));
        i.merge(Item::new(file("in/Photos from 2020/IMG(1).jpg", true)));
        i.merge(Item::new(file("in/Album/IMG.jpg", false)));
        i.merge(Item::new(file("in/Photos from 2020/IMG.jpg", true)));
        i.normalize();
        let p = |v: &[MediaFile]| v.iter().map(|f| f.source.to_str().unwrap().to_owned()).collect::<Vec<_>>();
        assert_eq!(p(&i.files), ["in/Photos from 2020/IMG.jpg", "in/Album/IMG.jpg"]);
        assert_eq!(p(&i.duplicates), ["in/Photos from 2020/IMG(1).jpg", "in/Album/IMG(1).jpg"]);
        assert_eq!(i.album_of(&i.files[1]), Some("Album"));
        assert_eq!(i.album_of(&i.files[0]), None);
    }

    #[test]
    fn special_folders_are_localised() {
        assert_eq!(special_folder("PAPIERKORB").as_deref(), Some("Papierkorb"));
        assert_eq!(special_folder("Locked Folder").as_deref(), Some("Locked folder"));
        assert_eq!(special_folder("архив").as_deref(), Some("Архив"));
        assert_eq!(special_folder("Archive 2019"), None);
    }
}
