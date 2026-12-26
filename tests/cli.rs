mod common;

use common::{Export, T, jpg, names, tree};
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn gpth(args: &[&dyn AsRef<std::ffi::OsStr>]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_gpth")).args(args.iter().map(|a| a.as_ref())).output().unwrap()
}

fn code(o: &Output) -> i32 {
    o.status.code().unwrap()
}

fn sample() -> Export {
    let e = Export::new();
    e.photo("Photos from 2020/a.jpg", "a", T).photo("Trip/a.jpg", "a", T);
    e
}

const WANT: [&str; 2] = ["ALL_PHOTOS/2020/06/a.jpg", "Albums/Trip/a.jpg"];

fn zip_input(e: &Export, zip: &Path) {
    let mut z = zip::ZipWriter::new(fs::File::create(zip).unwrap());
    for p in tree(&e.input).keys() {
        z.start_file(format!("Takeout/Google Photos/{p}"), zip::write::SimpleFileOptions::default()).unwrap();
        std::io::Write::write_all(&mut z, &fs::read(e.input.join(p)).unwrap()).unwrap();
    }
    z.finish().unwrap();
}

#[test]
fn organizes_a_folder_and_cleans_up() {
    let e = sample();
    let o = gpth(&[&"-i", &e.dir.path(), &"-o", &e.output]);
    assert_eq!(code(&o), 0, "{o:?}");
    assert_eq!(names(&e.out()), WANT);
    assert!(fs::read_dir(&e.output).unwrap().flatten().any(|f| f.path().extension().is_some_and(|x| x == "log")));
    assert!(!e.output.join("progress.json").exists());
}

#[test]
fn accepts_archives() {
    let e = sample();
    let zips = e.dir.path().join("zips");
    fs::create_dir(&zips).unwrap();
    let zip = zips.join("takeout-001.zip");
    zip_input(&e, &zip);
    let bytes = fs::read(&zip).unwrap();
    for input in [&zips, &zip] {
        let _ = fs::remove_dir_all(&e.output);
        let o = gpth(&[&"-i", input, &"-o", &e.output, &"--no-save-log"]);
        assert_eq!(code(&o), 0, "{o:?}");
        assert_eq!(names(&e.out()), WANT);
        assert_eq!(fs::read(&zip).unwrap(), bytes, "archives are never touched");
    }
    assert_eq!(code(&gpth(&[&"-i", &zip, &"-o", &e.dir.path().join("n"), &"--dry-run"])), 2);
}

#[test]
fn keep_input_leaves_the_original_untouched() {
    let e = sample();
    let before = tree(&e.input);
    let root = e.dir.path().join("Takeout");
    let o = gpth(&[&"-i", &root, &"-o", &e.output, &"--keep-input"]);
    assert_eq!(code(&o), 0, "{o:?}");
    assert_eq!(tree(&e.input), before);
    assert_eq!(fs::read(e.input.join("Trip/a.jpg")).unwrap(), jpg("a"));
    assert_eq!(names(&e.out()), WANT);
    assert!(!e.dir.path().join("Takeout_tmp").exists(), "working copy is removed");
}

#[test]
fn never_mixes_into_a_foreign_folder() {
    let e = sample();
    fs::create_dir(&e.output).unwrap();
    fs::write(e.output.join("mine.jpg"), b"keep").unwrap();
    let o = gpth(&[&"-i", &e.input, &"-o", &e.output]);
    assert_eq!(code(&o), 13);
    assert_eq!(names(&e.out()), ["mine.jpg"]);
    assert_eq!(e.left().len(), 2);
    assert_eq!(code(&gpth(&[&"-i", &e.input, &"-o", &e.output, &"--append"])), 0);
    assert_eq!(e.read("mine.jpg"), b"keep");
}

#[test]
fn reports_mistakes_with_distinct_codes() {
    let e = sample();
    let missing = e.dir.path().join("nope");
    let empty = e.dir.path().join("empty");
    fs::create_dir(&empty).unwrap();
    assert_eq!(code(&gpth(&[&"-i", &e.input])), 10);
    assert_eq!(code(&gpth(&[&"-o", &e.output])), 10);
    assert_eq!(code(&gpth(&[&"-i", &missing, &"-o", &e.output])), 11);
    assert_eq!(code(&gpth(&[&"-i", &empty, &"-o", &e.output])), 12);
    assert_eq!(code(&gpth(&[&"-i", &e.input, &"-o", &e.output, &"--divide-to-dates", &"9"])), 2);
    assert_eq!(code(&gpth(&[&"-i", &e.input, &"-o", &e.input])), 13);
    assert_eq!(code(&gpth(&[&"--fix", &missing])), 11);
    assert_eq!(e.left().len(), 2);
}

#[test]
fn ambiguous_exports_are_not_guessed() {
    let e = sample();
    let other = e.dir.path().join("Takeout/Google Fotos/Photos from 2021");
    fs::create_dir_all(&other).unwrap();
    fs::write(other.join("b.jpg"), jpg("b")).unwrap();
    let o = gpth(&[&"-i", &e.dir.path(), &"-o", &e.output]);
    assert_eq!(code(&o), 12);
    assert!(String::from_utf8_lossy(&o.stderr).contains("Google Fotos"));
}

#[test]
fn other_takeout_services_are_ignored() {
    let e = sample();
    let drive = e.dir.path().join("Takeout/Drive/Pictures");
    fs::create_dir_all(&drive).unwrap();
    fs::write(drive.join("private.jpg"), jpg("p")).unwrap();
    assert_eq!(code(&gpth(&[&"-i", &e.dir.path().join("Takeout"), &"-o", &e.output])), 0);
    assert_eq!(names(&e.out()), WANT);
    assert!(drive.join("private.jpg").exists());
}

#[test]
fn traces_of_an_early_interruption_do_not_block_a_restart() {
    let e = sample();
    fs::create_dir(&e.output).unwrap();
    for f in [".gpth-link-test", "progress.json.tmp"] {
        fs::write(e.output.join(f), b"x").unwrap();
    }
    let o = gpth(&[&"-i", &e.input, &"-o", &e.output]);
    assert_eq!(code(&o), 0, "{o:?}");
    assert_eq!(names(&e.out()), WANT);
}
