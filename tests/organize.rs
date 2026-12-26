mod common;

use common::{Export, T, jpg, mp4, names};
use gpth::config::{AlbumMode, Config, FixExtensions, PixelTransform, XmpSidecars};
use gpth::dates::{FolderLayout, Offset, Taken};
use gpth::meta::read::read;
use gpth::model::Item;
use gpth::state::{Snapshot, Stage};
use gpth::{motion, pipeline, place, scan};
use std::fs;
use std::path::Path;
use std::time::{Duration, SystemTime};

const Y: &str = "Photos from 2020";
const P: &str = "ALL_PHOTOS/2020/06";

/// One photo in a year folder and an album, one only in an album, one album
/// known only from a sidecar, one archived.
fn typical() -> Export {
    let e = Export::new();
    e.photo(&format!("{Y}/a.jpg"), "a", T)
        .photo("Trip/a.jpg", "a", T)
        .photo("Trip/only.jpg", "only", T)
        .sidecar("Best of/a.jpg", "a.jpg", T)
        .photo("Archive/old.jpg", "old", T);
    e
}

fn run(e: &Export, f: impl FnOnce(&mut Config)) -> pipeline::Summary {
    let mut c = e.config();
    f(&mut c);
    pipeline::run(&c).unwrap()
}

/// Links may be hard links where symbolic ones are not permitted.
fn same_photo(e: &Export, a: &str, b: &str) -> bool {
    e.read(a) == e.read(b)
}

#[test]
fn shortcut_mode() {
    let e = typical();
    let s = run(&e, |_| {});
    let out = e.out();
    assert_eq!(
        names(&out),
        [
            &format!("{P}/a.jpg"),
            &format!("{P}/only.jpg"),
            "Albums/Best of/a.jpg",
            "Albums/Trip/a.jpg",
            "Albums/Trip/only.jpg",
            "Special Folders/Archive/old.jpg",
        ]
    );
    for l in ["Albums/Best of/a.jpg", "Albums/Trip/a.jpg"] {
        assert!(same_photo(&e, l, &format!("{P}/a.jpg")));
    }
    assert!(e.left().is_empty());
    assert_eq!((s.items, s.placed.failed, s.embedded.failed), (3, 0, 0));
}

#[test]
fn links_survive_moving_the_library() {
    let e = typical();
    run(&e, |_| {});
    let moved = e.dir.path().join("elsewhere");
    fs::rename(&e.output, &moved).unwrap();
    assert!(fs::read(moved.join("Albums/Trip/a.jpg")).is_ok());
}

#[test]
fn hard_links_stay_connected_after_metadata_is_written() {
    let e = typical();
    run(&e, |c| c.hardlink = true);
    let (a, b) = (e.output.join(P).join("a.jpg"), e.output.join("Albums/Trip/a.jpg"));
    assert!(!fs::symlink_metadata(&b).unwrap().is_symlink());
    assert!(same_file::is_same_file(&a, &b).unwrap());
    assert!(read(&b, "image/jpeg").unwrap().date.is_some());
}

#[test]
fn reverse_shortcut_mode() {
    let e = typical();
    run(&e, |c| c.albums = AlbumMode::ReverseShortcut);
    let out = e.out();
    assert_eq!(
        names(&out),
        [
            &format!("{P}/a.jpg"),
            "Albums/Best of/a.jpg",
            "Albums/Trip/a.jpg",
            "Albums/Trip/only.jpg",
            "Special Folders/Archive/old.jpg",
        ]
    );
    assert_eq!(out["Albums/Trip/a.jpg"], "file");
    assert!(same_photo(&e, &format!("{P}/a.jpg"), "Albums/Trip/a.jpg"));
    assert!(e.left().is_empty());
}

#[test]
fn duplicate_copy_mode() {
    let e = typical();
    run(&e, |c| c.albums = AlbumMode::DuplicateCopy);
    let out = e.out();
    assert_eq!(out.len(), 6);
    assert!(out.values().all(|k| k == "file"));
    let (a, b) = (e.output.join(P).join("only.jpg"), e.output.join("Albums/Trip/only.jpg"));
    assert!(!same_file::is_same_file(a, b).unwrap());
    assert!(e.left().is_empty());
}

#[test]
fn json_and_nothing_modes() {
    for mode in [AlbumMode::Json, AlbumMode::Nothing] {
        let e = typical();
        run(&e, |c| c.albums = mode);
        let mut want = vec![format!("{P}/a.jpg"), format!("{P}/only.jpg"), "Special Folders/Archive/old.jpg".into()];
        if mode == AlbumMode::Json {
            want.push("albums-info.json".into());
            let v: serde_json::Value = serde_json::from_slice(&e.read("albums-info.json")).unwrap();
            let trip = v["albums"]["Trip"].as_array().unwrap();
            assert_eq!(trip.len(), 2);
            assert_eq!(trip[0]["targetPath"], format!("{P}/a.jpg"));
            assert_eq!(trip[0]["filePath"], "Albums/Trip/a.jpg");
            assert_eq!(v["albums"]["Best of"][0]["targetPath"], format!("{P}/a.jpg"));
        }
        assert_eq!(names(&e.out()), want);
        assert!(e.left().is_empty());
    }
}

#[test]
fn ignore_mode_deletes_album_only_photos() {
    let e = typical();
    run(&e, |c| c.albums = AlbumMode::Ignore);
    assert_eq!(names(&e.out()), [&format!("{P}/a.jpg"), "Special Folders/Archive/old.jpg"]);
    assert!(e.left().is_empty());
}

#[test]
fn dry_run_changes_nothing() {
    let e = typical();
    let before = common::tree(&e.input);
    let report = e.dir.path().join("report.json");
    let s = run(&e, |c| (c.dry_run, c.report) = (true, Some(report.clone())));
    assert_eq!(common::tree(&e.input), before);
    assert!(e.out().is_empty());
    assert_eq!((s.placed.placed, s.placed.links), (3, 3));
    let v: serde_json::Value = serde_json::from_slice(&fs::read(report).unwrap()).unwrap();
    assert_eq!(v["plan"].as_array().unwrap().len(), 3);
}

#[test]
fn metadata_and_timestamps() {
    let e = Export::new();
    let json = format!(
        r#"{{"title":"a.jpg","description":"Line 1\nLine 2","photoTakenTime":{{"timestamp":"{T}"}},
        "geoData":{{"latitude":48.8584,"longitude":2.2945}},"people":[{{"name":"Ann"}}],"favorited":true}}"#
    );
    e.file(&format!("{Y}/a.jpg"), &jpg("a")).file(&format!("{Y}/a.jpg.json"), json.as_bytes());
    e.file(&format!("{Y}/v.mp4"), &mp4("v")).sidecar(&format!("{Y}/v.mp4"), "v.mp4", T + 5);
    let s = run(&e, |c| c.xmp_sidecars = XmpSidecars::All);
    let p = e.output.join(P).join("a.jpg");
    let r = read(&p, "image/jpeg").unwrap();
    assert_eq!(r.date.unwrap().exif_clock(None), "2020:06:15 12:00:00");
    assert_eq!(r.description.as_deref(), Some("Line 1\nLine 2"));
    assert!((r.gps.unwrap().0 - 48.8584).abs() < 1e-5);
    assert_eq!(fs::metadata(&p).unwrap().modified().unwrap(), SystemTime::UNIX_EPOCH + Duration::from_secs(T as u64));
    let v = read(&e.output.join(P).join("v.mp4"), "video/mp4").unwrap();
    assert_eq!(v.date, Taken::from_timestamp(T + 5));
    let xmp = String::from_utf8(e.read(&format!("{P}/a.jpg.xmp"))).unwrap();
    assert!(xmp.contains("<rdf:li>Ann</rdf:li>") && xmp.contains("Rating=\"5\""));
    assert_eq!((s.embedded.native, s.embedded.xmp_files), (2, 2));
}

#[test]
fn existing_metadata_is_respected() {
    let e = Export::new();
    let exif = |clock: &str| {
        let t = gpth::meta::tiff::edit(None, &gpth::meta::Edit { clock: Some(clock.into()), ..Default::default() });
        gpth::meta::write::insert_app1(&jpg(clock), b"Exif\0\0", &t.unwrap()).unwrap()
    };
    let (with_json, without) = (exif("2020:06:15 14:00:00"), exif("2018:03:04 05:06:07"));
    e.file(&format!("{Y}/a.jpg"), &with_json).sidecar(&format!("{Y}/a.jpg"), "a.jpg", T);
    e.file(&format!("{Y}/b.jpg"), &without);
    let s = run(&e, |_| {});
    assert_eq!(e.read(&format!("{P}/a.jpg")), with_json, "camera date is not overwritten");
    assert_eq!(e.read("ALL_PHOTOS/2018/03/b.jpg"), without);
    assert_eq!(s.embedded.unchanged, 2);
}

#[test]
fn local_timezone_changes_folder_and_exif() {
    let e = Export::new();
    e.photo(&format!("{Y}/a.jpg"), "a", 1_593_561_600); // 2020-07-01T00:00Z
    run(&e, |c| c.local_timezone = Some(Offset(-300)));
    let r = read(&e.output.join(P).join("a.jpg"), "image/jpeg").unwrap();
    assert_eq!(r.date.unwrap().exif_clock(None), "2020:06:30 19:00:00");
}

#[test]
fn names_extensions_and_collisions() {
    let e = Export::new();
    e.photo(&format!("{Y}/x.heic"), "converted", T).photo(&format!("{Y}/x.jpg"), "other", T);
    e.file(&format!("{Y}/noext"), &jpg("noext")).sidecar(&format!("{Y}/noext"), "noext", T);
    // Same title, different photos: the sidecar number tells them apart.
    e.photo(&format!("{Y}/n.jpg"), "n0", T).file(&format!("{Y}/n(1).jpg"), &jpg("n1"));
    let json = format!(r#"{{"title":"n.jpg","photoTakenTime":{{"timestamp":"{}"}}}}"#, T + 86400 * 60);
    e.file(&format!("{Y}/n.jpg.supplemental-metadata(1).json"), json.as_bytes());
    let s = run(&e, |_| {});
    assert_eq!(
        names(&e.out()),
        [
            &format!("{P}/n.jpg"),
            &format!("{P}/noext.jpg"),
            &format!("{P}/x(1).jpg"),
            &format!("{P}/x.jpg"),
            "ALL_PHOTOS/2020/08/n(1).jpg",
        ]
    );
    assert_eq!(s.scan.extensions_fixed, 2);
    assert!(e.left().is_empty());
}

#[test]
fn extension_fixing_can_be_limited() {
    for (mode, want) in
        [(FixExtensions::None, "x.heic"), (FixExtensions::Conservative, "x.heic"), (FixExtensions::Standard, "x.jpg")]
    {
        let e = Export::new();
        e.photo(&format!("{Y}/x.heic"), "x", T);
        run(&e, |c| c.fix_extensions = mode);
        assert_eq!(names(&e.out()), [format!("{P}/{want}")], "{mode:?}");
    }
}

#[test]
fn solo_mode_renames_in_place() {
    let e = Export::new();
    e.photo(&format!("{Y}/x.heic"), "x", T).photo(&format!("{Y}/y.jpg"), "y", T);
    run(&e, |c| c.fix_extensions = FixExtensions::Solo);
    let t = common::tree(&e.input);
    assert!(t.contains_key(&format!("{Y}/x.jpg")) && t.contains_key(&format!("{Y}/x.jpg.supplemental-metadata.json")));
    assert_eq!(t.len(), 4);
    assert!(e.out().is_empty());
}

#[test]
fn duplicates() {
    for keep in [false, true] {
        let e = Export::new();
        e.photo(&format!("{Y}/d.jpg"), "d", T).file(&format!("{Y}/d(1).jpg"), &jpg("d"));
        e.file(&format!("{Y}/e1.jpg"), b"").file(&format!("{Y}/e2.jpg"), b"");
        let s = run(&e, |c| (c.keep_duplicates, c.verify_duplicates) = (keep, true));
        assert_eq!(s.duplicates_removed, 1);
        let out = e.out();
        assert_eq!(out.contains_key(&format!("_Duplicates/{Y}/d(1).jpg")), keep);
        assert!(out.contains_key(&format!("{P}/d.jpg")));
        assert_eq!(out.keys().filter(|k| k.contains("/e")).count(), 2, "empty files are not duplicates");
    }
}

#[test]
fn extras_partner_layout_and_untitled() {
    let e = Export::new();
    e.photo(&format!("{Y}/a.jpg"), "a", T).file(&format!("{Y}/a-edited.jpg"), &jpg("edit"));
    let json = format!(
        r#"{{"title":"p.jpg","photoTakenTime":{{"timestamp":"{T}"}},"googlePhotosOrigin":{{"fromPartnerSharing":{{}}}}}}"#
    );
    e.file(&format!("{Y}/p.jpg"), &jpg("p")).file(&format!("{Y}/p.jpg.json"), json.as_bytes());
    e.photo("Untitled(3)/u.jpg", "u", T).photo("Unknown Pleasures/k.jpg", "k", T);
    let s = run(&e, |c| {
        c.skip_extras = true;
        c.divide_partner_shared = true;
        c.all_photos_dir = String::new();
        c.layout = FolderLayout::parse("yyyy/yyyy-mm").unwrap();
    });
    assert_eq!(
        names(&e.out()),
        [
            "2020/2020-06/a.jpg",
            "2020/2020-06/k.jpg",
            "2020/2020-06/u.jpg",
            "Albums/Unknown Pleasures/k.jpg",
            "PARTNER_SHARED/2020/2020-06/p.jpg",
            "Untitled Albums/Untitled(3)/u.jpg",
        ]
    );
    assert_eq!(s.scan.extras_skipped, 1);
    assert_eq!(e.left(), [format!("{Y}/a-edited.jpg")]);
}

#[test]
fn archive_in_the_input_path_is_not_a_special_folder() {
    let e = Export::new();
    let input = e.dir.path().join("Archive/Takeout/Google Photos");
    fs::create_dir_all(input.join(Y)).unwrap();
    fs::write(input.join(Y).join("a.jpg"), jpg("a")).unwrap();
    run(&e, |c| c.input = input);
    assert_eq!(names(&e.out()), ["ALL_PHOTOS/2020/01/a.jpg"]);
}

#[test]
fn photo_in_archive_and_album_keeps_its_album() {
    let e = Export::new();
    e.photo("Archive/a.jpg", "a", T).photo("Trip/a.jpg", "a", T);
    run(&e, |_| {});
    assert_eq!(names(&e.out()), [&format!("{P}/a.jpg"), "Albums/Trip/a.jpg", "Special Folders/Archive/a.jpg"]);
    assert!(e.left().is_empty());
}

#[test]
fn related_sidecars_never_leak_location_or_caption() {
    let e = Export::new();
    let json = format!(
        r#"{{"title":"i.HEIC","description":"secret","photoTakenTime":{{"timestamp":"{T}"}},"geoData":{{"latitude":1.0,"longitude":2.0}}}}"#
    );
    e.file(&format!("{Y}/i.HEIC"), &jpg("i")).file(&format!("{Y}/i.HEIC.supplemental-metadata.json"), json.as_bytes());
    e.file(&format!("{Y}/i.MP4"), &mp4("i"));
    // Same name in a folder whose year contradicts the sidecar.
    e.file("Photos from 2012/j.MP4", &mp4("j")).file("Photos from 2012/j.JPG", &jpg("j")).sidecar(
        "Photos from 2012/j.JPG",
        "j.JPG",
        T,
    );
    run(&e, |_| {});
    let v = read(&e.output.join(P).join("i.MP4"), "video/mp4").unwrap();
    assert_eq!((v.date, v.gps), (Taken::from_timestamp(T), None));
    assert!(!String::from_utf8_lossy(&e.read(&format!("{P}/i.MP4"))).contains("secret"));
    assert!(e.out().contains_key("ALL_PHOTOS/2012/01/j.MP4"));
}

fn pixel(still: &[u8]) -> Export {
    let e = Export::new();
    e.file(&format!("{Y}/PXL_1.MP"), &mp4("clip")).file(&format!("{Y}/PXL_1.MP.jpg"), still);
    e.sidecar(&format!("{Y}/PXL_1.MP.jpg"), "PXL_1.MP.jpg", T);
    e.file(&format!("{Y}/PXL_2.MP"), &mp4("alone")).sidecar(&format!("{Y}/PXL_2.MP"), "PXL_2.MP", T);
    e
}

#[test]
fn pixel_motion_photos() {
    let motion = motion::build(&jpg("still"), &mp4("clip")).unwrap();
    let e = pixel(&motion);
    run(&e, |c| c.transform_pixel_mp = Some(PixelTransform::Mp4));
    assert_eq!(names(&e.out()), [format!("{P}/PXL_1.MP.jpg"), format!("{P}/PXL_1.mp4"), format!("{P}/PXL_2.mp4")]);

    // The exported still already contains the video.
    let e = pixel(&motion);
    run(&e, |c| c.transform_pixel_mp = Some(PixelTransform::Jpg));
    assert_eq!(names(&e.out()), [format!("{P}/PXL_1.MP.jpg"), format!("{P}/PXL_2.mp4")]);
    assert!(motion::split(&e.read(&format!("{P}/PXL_1.MP.jpg"))).is_some());

    // A plain still gets the video appended.
    let e = pixel(&jpg("plain"));
    run(&e, |c| c.transform_pixel_mp = Some(PixelTransform::Jpg));
    let bytes = e.read(&format!("{P}/PXL_1.MP.jpg"));
    assert_eq!(motion::split(&bytes).expect("motion photo").1, mp4("clip"));
    assert!(read(&e.output.join(P).join("PXL_1.MP.jpg"), "image/jpeg").unwrap().date.is_some());

    let e = pixel(&motion);
    run(&e, |c| c.transform_pixel_mp = Some(PixelTransform::Still));
    assert_eq!(names(&e.out()), [format!("{P}/PXL_1.jpg"), format!("{P}/PXL_2.mp4")]);
    assert!(motion::split(&e.read(&format!("{P}/PXL_1.jpg"))).is_none());
    assert!(e.left().contains(&format!("{Y}/PXL_1.MP")), "the video is not destroyed");
}

/// Interrupts the move phase after some files and continues from there.
#[test]
fn resumes_in_the_middle_of_moving() {
    for finished in 0..=3 {
        let e = typical();
        let cfg = e.config();
        let (mut items, _) = scan::scan(&cfg).unwrap();
        gpth::dedupe::merge(&mut items, false);
        gpth::extract::extract(&mut items, &cfg, None, None);
        let plan = place::plan(&items, &cfg);
        let settings = pipeline::settings(&cfg);
        let mut s = Snapshot::new(Stage::Planned, &cfg.input, &settings, &items);
        s.plan = Some(&plan.ops);
        s.save(&cfg.output).unwrap();
        let mut part: Vec<Item> = items[..finished].to_vec();
        place::execute(&mut part, &plan.ops[..finished], &cfg, false).unwrap();

        // Killed while creating a link: Windows leaves an empty file.
        if finished == 0 {
            fs::create_dir_all(e.output.join("Albums/Trip")).unwrap();
            fs::write(e.output.join("Albums/Trip/a.jpg"), b"").unwrap();
        }

        let sum = pipeline::run(&cfg).unwrap();
        assert_eq!(sum.placed.failed, 0, "after {finished} items");
        assert!(same_photo(&e, "Albums/Trip/a.jpg", &format!("{P}/a.jpg")), "after {finished} items");
        assert_eq!(e.out().len(), 6, "after {finished} items: {:?}", e.out());
        assert!(e.left().is_empty());
        assert!(read(&e.output.join(P).join("a.jpg"), "image/jpeg").unwrap().date.is_some());
    }
}

#[test]
fn refuses_to_resume_with_other_settings() {
    let e = typical();
    let cfg = e.config();
    Snapshot::new(Stage::Scanned, &cfg.input, "other", &[]).save(&cfg.output).unwrap();
    assert!(pipeline::run(&cfg).unwrap_err().to_string().contains("different options"));
    assert_eq!(e.left().len(), 4);
}

#[test]
fn results_are_deterministic() {
    let build = || {
        let e = Export::new();
        for i in 0..200 {
            e.photo(&format!("{Y}/{}/same.jpg", i % 7), &format!("{}", i % 50), T);
            e.photo(&format!("Album {}/same.jpg", i % 11), &format!("{}", i % 13), T);
        }
        run(&e, |_| {});
        e.out().into_iter().map(|(p, k)| (e.read(&p), p, k)).collect::<Vec<_>>()
    };
    assert_eq!(build(), build());
}

#[test]
fn date_dictionary() {
    let e = Export::new();
    e.file(&format!("{Y}/a.jpg"), &jpg("a"));
    let dict = e.dir.path().join("dates.json");
    let key = e.input.join(Y).join("a.jpg").to_string_lossy().replace('\\', "/");
    fs::write(&dict, format!(r#"{{"{key}":{{"OldestDate":"2012-08-05T00:30:00+02:00"}}}}"#)).unwrap();
    run(&e, |c| c.json_dates = Some(dict));
    assert_eq!(names(&e.out()), ["ALL_PHOTOS/2012/08/a.jpg"]);
}

#[test]
fn fix_mode_corrects_dates_in_place() {
    let e = Export::new();
    let dir = e.dir.path().join("pictures");
    fs::create_dir(&dir).unwrap();
    let p = dir.join("IMG_20190509_154733.jpg");
    fs::write(&p, jpg("x")).unwrap();
    let cfg = Config { input: dir.clone(), ..Default::default() };
    assert_eq!(pipeline::fix_dates(&cfg).unwrap(), 1);
    assert_eq!(read(&p, "image/jpeg").unwrap().date.unwrap().exif_clock(None), "2019:05:09 15:47:33");
    let want: SystemTime = gpth::dates::from_filename("20190509_154733").unwrap().system_time();
    assert_eq!(fs::metadata(&p).unwrap().modified().unwrap(), want);
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
    assert!(Path::new(&dir).exists());
}

#[cfg(target_os = "linux")]
#[test]
fn undecodable_names_do_not_stop_the_run() {
    use std::os::unix::ffi::OsStrExt;
    let e = typical();
    let bad = e.input.join(Y).join(std::ffi::OsStr::from_bytes(b"caf\xe9.jpg"));
    fs::write(&bad, jpg("bad")).unwrap();
    run(&e, |_| {});
    assert_eq!(e.out().len(), 6);
    assert!(bad.exists());
}
