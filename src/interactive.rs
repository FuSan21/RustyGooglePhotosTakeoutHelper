//! Guided setup for people who do not use the command line.

use crate::archive;
use crate::config::{AlbumMode, Config, FixExtensions, PixelTransform};
use crate::dates::{FolderLayout, Offset};
use anyhow::{Result, bail};
use std::io::{self, BufRead, Write};
use std::path::PathBuf;

fn read_line() -> Result<String> {
    io::stdout().flush()?;
    let mut s = String::new();
    if io::stdin().lock().read_line(&mut s)? == 0 {
        bail!("no more input");
    }
    Ok(s.trim().to_owned())
}

/// Numbered menu; Enter picks the first entry.
fn choose<T: Clone>(question: &str, options: &[(&str, T)]) -> Result<T> {
    println!("\n\x1b[1m{question}\x1b[0m");
    for (i, (label, _)) in options.iter().enumerate() {
        println!("  {}) {label}{}", i + 1, if i == 0 { " \x1b[2m(default)\x1b[0m" } else { "" });
    }
    loop {
        print!("> ");
        match read_line()?.as_str() {
            "" => return Ok(options[0].1.clone()),
            s => match s.parse::<usize>().ok().and_then(|n| options.get(n.wrapping_sub(1))) {
                Some(o) => return Ok(o.1.clone()),
                None => println!("Please type a number from 1 to {}.", options.len()),
            },
        }
    }
}

fn yes_no(question: &str, default: bool) -> Result<bool> {
    let o = [("No", false), ("Yes", true)];
    if default { choose(question, &[o[1], o[0]]) } else { choose(question, &o) }
}

fn parsed<T>(prompt: &str, parse: impl Fn(&str) -> Result<T>) -> Result<T> {
    loop {
        print!("{prompt}\n> ");
        match parse(&read_line()?) {
            Ok(v) => return Ok(v),
            Err(e) => println!("{e:#}"),
        }
    }
}

/// Dragging a file into a terminal pastes it quoted or with escaped spaces.
pub fn clean_path(s: &str) -> PathBuf {
    let s = s.trim();
    let quoted = |q: char| s.len() > 1 && s.starts_with(q) && s.ends_with(q);
    let s = if quoted('"') || quoted('\'') {
        s[1..s.len() - 1].to_owned()
    } else if cfg!(windows) {
        s.to_owned()
    } else {
        s.replace("\\ ", " ")
    };
    if let Some(rest) = s.strip_prefix("~/")
        && let Some(home) = std::env::var_os("HOME")
    {
        return PathBuf::from(home).join(rest);
    }
    PathBuf::from(s)
}

#[cfg(any(windows, target_os = "macos"))]
fn pick_folder(title: &str) -> Option<PathBuf> {
    rfd::FileDialog::new().set_title(title).pick_folder()
}
#[cfg(not(any(windows, target_os = "macos")))]
fn pick_folder(_: &str) -> Option<PathBuf> {
    None
}

#[cfg(any(windows, target_os = "macos"))]
fn pick_archives() -> Vec<PathBuf> {
    rfd::FileDialog::new()
        .set_title("Select all Takeout archives")
        .add_filter("Takeout archives", &["zip", "tgz", "gz", "tar"])
        .pick_files()
        .unwrap_or_default()
}
#[cfg(not(any(windows, target_os = "macos")))]
fn pick_archives() -> Vec<PathBuf> {
    Vec::new()
}

const HAS_DIALOGS: bool = cfg!(any(windows, target_os = "macos"));

fn folder(title: &str) -> Result<PathBuf> {
    println!("\n\x1b[1m{title}\x1b[0m");
    let hint = if HAS_DIALOGS {
        "Press Enter to browse, or type or drag the folder here"
    } else {
        "Type or drag the folder here"
    };
    loop {
        print!("{hint}\n> ");
        match read_line()?.as_str() {
            "" => {
                if let Some(p) = pick_folder(title) {
                    println!("{}", p.display());
                    return Ok(p);
                }
            }
            s => return Ok(clean_path(s)),
        }
    }
}

fn archives() -> Result<Vec<PathBuf>> {
    println!("\n\x1b[1mWhere are your Takeout archives?\x1b[0m");
    let hint = if HAS_DIALOGS {
        "Press Enter to select them, or type the folder they are in"
    } else {
        "Type the folder they are in"
    };
    loop {
        print!("{hint}\n> ");
        let found = match read_line()?.as_str() {
            "" => pick_archives(),
            s => {
                let p = clean_path(s);
                if archive::is_archive(&p) { vec![p] } else { archive::in_dir(&p) }
            }
        };
        if found.is_empty() {
            println!("No .zip, .tgz or .tar files there.");
            continue;
        }
        println!("{} archive(s) selected", found.len());
        if found.len() == 1 {
            println!(
                "If Google gave you several parts, select all of them: photos and their dates can be in different parts."
            );
        }
        return Ok(found);
    }
}

pub enum Source {
    Folder(PathBuf),
    Archives(Vec<PathBuf>),
}

pub struct Answers {
    pub source: Source,
    pub keep_input: bool,
    pub config: Config,
}

pub fn ask(mut c: Config) -> Result<Answers> {
    println!("\x1b[1mGoogle Photos Takeout Helper {}\x1b[0m", crate::constants::VERSION);
    println!("Get your export at https://takeout.google.com/takeout/custom/photos");
    let source =
        if choose("What do you have?", &[("Takeout archives (.zip / .tgz)", true), ("An extracted folder", false)])? {
            Source::Archives(archives()?)
        } else {
            Source::Folder(folder("Your Google Photos folder")?)
        };
    c.output = folder("Where should the organized library go? (a new, empty folder)")?;
    let keep_input = matches!(source, Source::Folder(_))
        && yes_no("Files are moved out of the input folder. Work on a temporary copy instead?", false)?;

    c.albums = choose(
        "What should happen with albums?",
        &[
            ("Album folders with links to the photos (saves space)", AlbumMode::Shortcut),
            ("Originals in album folders, links in the main folder", AlbumMode::ReverseShortcut),
            ("Full copies in every album (works everywhere, needs more space)", AlbumMode::DuplicateCopy),
            ("No album folders, but a JSON file listing them", AlbumMode::Json),
            ("No albums, all photos in one place", AlbumMode::Nothing),
            ("Delete photos that are only in albums (cannot be undone!)", AlbumMode::Ignore),
        ],
    )?;
    let layout = choose(
        "How should photos be sorted into folders?",
        &[
            ("Year / month", "2"),
            ("Year", "1"),
            ("Year / month / day", "3"),
            ("One big folder", "0"),
            ("Own format", ""),
        ],
    )?;
    c.layout = if layout.is_empty() {
        parsed("Format with yyyy, yy, mm, dd, for example yyyy/yyyy-mm", FolderLayout::parse)?
    } else {
        FolderLayout::parse(layout)?
    };
    if choose("Change advanced settings?", &[("No, use the recommended ones", false), ("Yes", true)])? {
        advanced(&mut c)?;
    }
    Ok(Answers { source, keep_input, config: c })
}

fn advanced(c: &mut Config) -> Result<()> {
    c.write_exif = yes_no("Write dates, locations and captions into the files?", true)?;
    c.fix_extensions = choose(
        "Correct wrong file extensions?",
        &[
            ("Yes", FixExtensions::Standard),
            ("Yes, but leave JPEG files alone", FixExtensions::Conservative),
            ("No", FixExtensions::None),
        ],
    )?;
    c.transform_pixel_mp = choose(
        "What about Pixel motion photos (.MP)?",
        &[
            ("Leave them as they are", None),
            ("Rename the videos to .mp4", Some(PixelTransform::Mp4)),
            ("Combine photo and video into one .jpg", Some(PixelTransform::Jpg)),
            ("Keep only the photo", Some(PixelTransform::Still)),
        ],
    )?;
    c.skip_extras = yes_no("Leave out edited versions?", false)?;
    c.keep_duplicates = yes_no("Keep redundant copies in a _Duplicates folder?", false)?;
    c.divide_partner_shared = yes_no("Separate photos shared by your partner?", false)?;
    if yes_no("Will you upload the result to Google Photos again?", false)? {
        c.local_timezone = Some(parsed(
            "Your UTC offset, for example +08:00 (Google ignores time zones when uploading)",
            Offset::parse,
        )?);
    }
    Ok(())
}

/// Keeps the window open when started by double-click.
pub fn pause() {
    print!("\nPress Enter to close.");
    let _ = read_line();
}
