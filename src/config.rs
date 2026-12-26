//! Everything a run can be configured with.

use crate::constants::ALL_PHOTOS;
use crate::dates::{FolderLayout, Offset};
use clap::ValueEnum;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum AlbumMode {
    /// Album folders with links to the photos in ALL_PHOTOS (recommended)
    Shortcut,
    /// Originals in album folders, links to them in ALL_PHOTOS
    ReverseShortcut,
    /// A full copy of each photo in every album and in ALL_PHOTOS
    DuplicateCopy,
    /// One folder plus albums-info.json describing album membership
    Json,
    /// One folder, album information is dropped
    Nothing,
    /// Year folders only. PERMANENTLY DELETES photos that exist only in albums
    Ignore,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum FixExtensions {
    /// Keep every name as it is
    None,
    /// Correct names that contradict the content, never touching RAW/TIFF
    Standard,
    /// Like standard, but also leave files that contain JPEG data alone
    Conservative,
    /// Correct names inside the input folder, then exit
    Solo,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum PixelTransform {
    /// Rename .MP/.MV to .mp4
    Mp4,
    /// Combine still and video into one motion photo (.jpg)
    Jpg,
    /// Keep only the still image
    Still,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum XmpSidecars {
    /// Never write .xmp files
    None,
    /// Only for files whose format cannot hold the metadata
    Fallback,
    /// For every file, including people, albums and favourites
    All,
}

#[derive(Debug, Clone)]
pub struct Config {
    /// The resolved Google Photos folder.
    pub input: PathBuf,
    pub output: PathBuf,
    pub albums: AlbumMode,
    pub hardlink: bool,
    pub layout: FolderLayout,
    pub all_photos_dir: String,
    pub divide_partner_shared: bool,
    pub skip_extras: bool,
    pub keep_duplicates: bool,
    pub verify_duplicates: bool,
    pub guess_from_name: bool,
    pub fix_extensions: FixExtensions,
    pub transform_pixel_mp: Option<PixelTransform>,
    pub write_exif: bool,
    pub xmp_sidecars: XmpSidecars,
    pub update_creation_time: bool,
    pub limit_filesize: bool,
    pub json_dates: Option<PathBuf>,
    pub local_timezone: Option<Offset>,
    pub exiftool: Option<PathBuf>,
    pub resume: bool,
    pub dry_run: bool,
    pub report: Option<PathBuf>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            input: PathBuf::new(),
            output: PathBuf::new(),
            albums: AlbumMode::Shortcut,
            hardlink: false,
            layout: FolderLayout("yyyy/mm".into()),
            all_photos_dir: ALL_PHOTOS.into(),
            divide_partner_shared: false,
            skip_extras: false,
            keep_duplicates: false,
            verify_duplicates: false,
            guess_from_name: true,
            fix_extensions: FixExtensions::Standard,
            transform_pixel_mp: None,
            write_exif: true,
            xmp_sidecars: XmpSidecars::None,
            update_creation_time: true,
            limit_filesize: false,
            json_dates: None,
            local_timezone: None,
            exiftool: None,
            resume: true,
            dry_run: false,
            report: None,
        }
    }
}
