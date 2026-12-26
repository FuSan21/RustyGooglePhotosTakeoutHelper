//! Command line definition.

use crate::config::{AlbumMode, Config, FixExtensions, PixelTransform, XmpSidecars};
use crate::dates::{FolderLayout, Offset};
use clap::builder::styling::{AnsiColor, Styles};
use clap::{ArgAction, Args, Parser};
use std::path::PathBuf;

const STYLES: Styles = Styles::styled()
    .header(AnsiColor::Cyan.on_default().bold())
    .usage(AnsiColor::Cyan.on_default().bold())
    .literal(AnsiColor::Green.on_default())
    .placeholder(AnsiColor::Yellow.on_default());

/// Turns a Google Photos Takeout into a clean photo library: right dates, right
/// names, albums intact.
///
/// Files are MOVED out of the input folder. Keep your Takeout archives until you
/// have checked the result, or use --keep-input. Every on/off option also exists
/// as --no-<option>.
#[derive(Parser, Debug)]
#[command(name = "gpth", version, styles = STYLES, max_term_width = 100, after_help = "\
Examples:
  gpth -i ~/Downloads/takeout-zips -o ~/Photos
  gpth -i \"~/Takeout/Google Photos\" -o ~/Photos --albums duplicate-copy --dry-run
  gpth --fix ~/old-photos")]
pub struct Cli {
    /// Google Photos folder, or the archives (.zip, .tgz, .tar) / a folder containing them
    #[arg(short, long, value_name = "PATH")]
    pub input: Option<PathBuf>,

    /// Folder for the organized library
    #[arg(short, long, value_name = "FOLDER")]
    pub output: Option<PathBuf>,

    /// Ask for everything step by step (default when started without options)
    #[arg(long)]
    pub interactive: bool,

    /// Show what would happen without changing anything
    #[arg(long)]
    pub dry_run: bool,

    /// Only correct the dates of photos in this folder, in place
    #[arg(long, value_name = "FOLDER", conflicts_with_all = ["input", "output", "interactive"])]
    pub fix: Option<PathBuf>,

    #[command(flatten, next_help_heading = "Organization")]
    pub organize: Organize,
    #[command(flatten, next_help_heading = "Dates and metadata")]
    pub metadata: MetadataArgs,
    #[command(flatten, next_help_heading = "Safety and resuming")]
    pub safety: Safety,
    #[command(flatten, next_help_heading = "Output and performance")]
    pub misc: Misc,
}

/// Declares `--name` / `--no-name` pairs.
macro_rules! switches {
    ($(#[$sm:meta])* struct $s:ident { $($(#[$m:meta])* $on:ident / $off:ident = $def:literal,)* ; $($(#[$om:meta])* $f:ident: $t:ty,)* }) => {
        $(#[$sm])*
        #[derive(Args, Debug)]
        pub struct $s {
            $($(#[$m])* #[arg(long, action = ArgAction::SetTrue, overrides_with = stringify!($off))] $on: bool,
              #[arg(long, action = ArgAction::SetTrue, hide = true)] $off: bool,)*
            $($(#[$om])* pub $f: $t,)*
        }
        impl $s {
            $(pub fn $on(&self) -> bool { if self.$off { false } else { self.$on || $def } })*
        }
    };
}

switches! {
    struct Organize {
        /// Use hard links instead of symbolic links
        hardlink / no_hardlink = false,
        /// Put photos shared by your partner into PARTNER_SHARED
        divide_partner_shared / no_divide_partner_shared = false,
        /// Leave out edited versions ("-edited", "-bearbeitet", ...)
        skip_extras / no_skip_extras = false,
        /// Move redundant copies to _Duplicates instead of deleting them
        keep_duplicates / no_keep_duplicates = false,
        ;
        /// What to do with albums
        #[arg(long, value_enum, value_name = "MODE", default_value = "shortcut")]
        albums: AlbumMode,
        /// Date folders: 0 = none, 1 = year, 2 = year/month, 3 = year/month/day, or a format like "yyyy/yyyy-mm"
        #[arg(long, value_name = "LAYOUT", default_value = "2")]
        divide_to_dates: String,
        /// Name of the folder for all photos ("" = directly in the output folder)
        #[arg(long, value_name = "NAME", default_value = "ALL_PHOTOS")]
        all_photos_dir: String,
        /// Correct extensions that contradict the file content
        #[arg(long, value_enum, value_name = "MODE", default_value = "standard")]
        fix_extensions: FixExtensions,
        /// Convert Pixel motion photos (.MP/.MV)
        #[arg(long, value_enum, value_name = "FORMAT")]
        transform_pixel_mp: Option<PixelTransform>,
    }
}

switches! {
    struct MetadataArgs {
        /// Write dates, locations and captions into the files [default: on]
        write_exif / no_write_exif = true,
        /// Guess dates from file names [default: on]
        guess_from_name / no_guess_from_name = true,
        /// Set the creation time to the capture date (Windows, macOS) [default: on]
        update_creation_time / no_update_creation_time = true,
        /// Do not read dates from files over 64 MB
        limit_filesize / no_limit_filesize = false,
        ;
        /// Write .xmp sidecar files
        #[arg(long, value_enum, value_name = "MODE", default_value = "none")]
        xmp_sidecars: XmpSidecars,
        /// Convert UTC dates to this offset, e.g. +08:00 (for re-uploading to Google Photos)
        #[arg(long, value_name = "OFFSET", allow_hyphen_values = true, value_parser = |s: &str| Offset::parse(s).map_err(|e| e.to_string()))]
        local_timezone: Option<Offset>,
        /// JSON file with dates per path, for files without a sidecar
        #[arg(long, value_name = "FILE")]
        json_dates: Option<PathBuf>,
        /// ExifTool program to use [default: search PATH and next to gpth]
        #[arg(long, value_name = "FILE")]
        exiftool: Option<PathBuf>,
    }
}

switches! {
    struct Safety {
        /// Work on a temporary copy of the input
        keep_input / no_keep_input = false,
        /// Compare duplicates byte by byte before removing them
        verify_duplicates / no_verify_duplicates = false,
        /// Continue an interrupted run [default: on]
        resume / no_resume = true,
        /// Allow an output folder that already contains files
        append / no_append = false,
        /// Continue with what could be extracted from damaged archives
        skip_bad_archives / no_skip_bad_archives = false,
        ;
    }
}

switches! {
    struct Misc {
        /// Save a log file in the output folder [default: on]
        #[arg(short = 'l')]
        save_log / no_save_log = true,
        /// Show warnings and details
        #[arg(short = 'v')]
        verbose / no_verbose = false,
        ;
        /// Write a machine-readable report of everything that was done
        #[arg(long, value_name = "FILE")]
        report: Option<PathBuf>,
        /// Worker threads [default: chosen for this computer]
        #[arg(long, value_name = "N", value_parser = clap::value_parser!(u16).range(1..=256))]
        threads: Option<u16>,
    }
}

impl Cli {
    /// Configuration without input and output, which need resolving first.
    pub fn config(&self) -> anyhow::Result<Config> {
        let (o, m, s) = (&self.organize, &self.metadata, &self.safety);
        Ok(Config {
            albums: o.albums,
            hardlink: o.hardlink(),
            layout: FolderLayout::parse(&o.divide_to_dates)?,
            all_photos_dir: match o.all_photos_dir.trim() {
                "" => String::new(),
                n => crate::names::sanitize_component(n),
            },
            divide_partner_shared: o.divide_partner_shared(),
            skip_extras: o.skip_extras(),
            keep_duplicates: o.keep_duplicates(),
            verify_duplicates: s.verify_duplicates(),
            guess_from_name: m.guess_from_name(),
            fix_extensions: o.fix_extensions,
            transform_pixel_mp: o.transform_pixel_mp,
            write_exif: m.write_exif(),
            xmp_sidecars: m.xmp_sidecars,
            update_creation_time: m.update_creation_time(),
            limit_filesize: m.limit_filesize(),
            json_dates: m.json_dates.clone(),
            local_timezone: m.local_timezone,
            exiftool: m.exiftool.clone(),
            resume: s.resume(),
            dry_run: self.dry_run,
            report: self.misc.report.clone(),
            ..Default::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    fn cfg(args: &[&str]) -> Config {
        Cli::try_parse_from([&["gpth"], args].concat()).unwrap().config().unwrap()
    }

    #[test]
    fn definition_is_consistent() {
        Cli::command().debug_assert();
    }

    #[test]
    fn defaults_match_the_original() {
        let c = cfg(&[]);
        assert_eq!(c.albums, AlbumMode::Shortcut);
        assert_eq!(c.layout.0, "yyyy/mm");
        assert_eq!(c.all_photos_dir, "ALL_PHOTOS");
        assert!(c.write_exif && c.guess_from_name && c.resume && c.update_creation_time);
        assert!(!c.skip_extras && !c.keep_duplicates && !c.hardlink);
    }

    #[test]
    fn switches_can_be_negated() {
        assert!(!cfg(&["--no-write-exif"]).write_exif);
        assert!(!cfg(&["--no-resume"]).resume);
        let misc = |a: &[&str]| Cli::try_parse_from([&["gpth"], a].concat()).unwrap().misc;
        assert!(misc(&["-l", "-v"]).save_log() && misc(&["-v"]).verbose() && !misc(&["--no-verbose"]).verbose());
        assert!(cfg(&["--skip-extras"]).skip_extras);
        assert!(!cfg(&["--skip-extras", "--no-skip-extras"]).skip_extras);
    }

    #[test]
    fn values() {
        let c = cfg(&["--local-timezone", "-5", "--all-photos-dir", "", "--divide-to-dates", "yyyy/yyyy-mm"]);
        assert_eq!(c.local_timezone, Some(Offset(-300)));
        assert_eq!(c.all_photos_dir, "");
        assert_eq!(c.layout.0, "yyyy/yyyy-mm");
        for bad in [&["--albums", "x"][..], &["--local-timezone", "99"], &["--transform-pixel-mp", "gif"]] {
            assert!(Cli::try_parse_from([&["gpth"], bad].concat()).is_err());
        }
    }
}
