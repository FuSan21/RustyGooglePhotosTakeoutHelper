# gpth

Turns a Google Photos Takeout into a clean photo library: right dates, right names, albums intact.

This is a Rust port of [GooglePhotosTakeoutHelper Neo](https://github.com/Xentraxx/GooglePhotosTakeoutHelper_Neo)
(v6.4.4). It is one self-contained program that uses all CPU cores and does not need ExifTool for common formats.

> **Files are moved out of the input folder.** Keep your Takeout archives until you have checked the result, use
> `--keep-input`, or look at `--dry-run` first.

## Download

Get the program for your system from the
[releases page](https://github.com/FuSan21/RustyGooglePhotosTakeoutHelper/releases) and unpack it. It needs no
installation. It is not code-signed, so Windows (*More info*, *Run anyway*) and macOS
(`xattr -d com.apple.quarantine gpth`) ask for confirmation the first time.

To build it yourself, use `cargo build --release` with Rust 1.100 or newer.

## Use

```sh
# Straight from the downloaded archives (.zip, .tgz, .tar)
gpth -i ~/Downloads/takeout -o ~/Photos

# From an extracted folder, checking first
gpth -i "~/Takeout/Google Photos" -o ~/Photos --dry-run

# Only correct the dates of photos in some folder
gpth --fix ~/old-photos
```

Started without options, it asks for everything step by step. `gpth --help` lists all options.

## What it does

1. **Scan** – finds photos and videos by name *and* content, matches JSON sidecars (truncated, numbered, localised),
   corrects wrong extensions and restores names Takeout cut short.
2. **Merge duplicates** – by content hash, keeping the best copy and all album memberships.
3. **Find dates** – sidecar, `--json-dates`, embedded metadata, file name, live-photo partner, folder year, in this order.
4. **Move** – into `ALL_PHOTOS/2020/06`, `Albums/…`, `Special Folders/…` (Archive, Trash, Locked) and so on.
5. **Write metadata** – dates, locations and captions that the files do not contain yet.
6. **Set file dates** to the capture date.

### Albums (`--albums`)

| Mode | Result |
|---|---|
| `shortcut` (default) | Photos in `ALL_PHOTOS`, album folders with links to them |
| `reverse-shortcut` | Photos in album folders, links in `ALL_PHOTOS` |
| `duplicate-copy` | Full copies in both; works on every drive |
| `json` | One folder plus `albums-info.json` |
| `nothing` | One folder, no album information |
| `ignore` | **Permanently deletes** photos that exist only in albums |

### Metadata

| Format | Dates | Location | Caption | Needs |
|---|---|---|---|---|
| JPEG, PNG, WebP | ✓ | ✓ | ✓ | – |
| MP4, MOV, M4V, 3GP | ✓ | ✓ | ✓ | – |
| HEIC, AVIF, TIFF, GIF, … | ✓ | ✓ | ✓ | [ExifTool](https://exiftool.org) in `PATH` or next to `gpth` |
| AVI, MKV, WebM, MPEG, WMV, BMP | – | – | – | cannot store it; `--xmp-sidecars fallback` writes `.xmp` files |

Images are written to a temporary file that replaces the original once complete. Existing maker notes, thumbnails and
unknown tags stay byte-identical. Videos are not rewritten: the new index is appended, media data never moves.
Metadata a file already has is not overwritten.

### Interrupted?

Run the same command again. It continues where it stopped, down to the individual file. `--no-resume` starts over.

## Speed

10,000 files (1.5 GB: 90 % JPEG, 5 % PNG, 5 % MP4) plus 3,000 album copies, same machine (8 threads, SSD), both
programs producing the same list of files:

| | GPTH Neo 6.4.4 | gpth | |
|---|---|---|---|
| Linux (WSL 2, ext4) | 25.4 s | 1.4 s | 18× |
| Windows 11 (NTFS, Defender on) | 47.8 s | 11.2 s | 4.3× |

On Windows most of the time goes into the virus scanner checking each written file. ExifTool was available on Windows
only. The files are synthetic; expect other numbers with your library and drive.

## Differences from GPTH Neo

Options and defaults are the same. New: `--dry-run`, `--append`, `--verify-duplicates`, `--xmp-sidecars`, `--report`,
`--threads`, `--exiftool`, `--skip-bad-archives`; `--hardlink` also works outside Windows.

Behaviour that changed on purpose:

- **RAW files** (NEF, ARW, CR3, RAF, ORF, RW2, …) are organized. Neo leaves most of them in the input folder.
- **Nothing is renamed inside the input folder**; corrected names are applied when moving.
- **Links are relative**, so the library can be moved or renamed. Emoji in album names are kept on Windows.
- **Videos** get a correct UTC creation date in the standard header field.
- **Date guessing** also understands `IMG-20190523-WA0012.jpg`, `FB_IMG_1546300800000.jpg` and macOS screenshots.
  Live-photo videos and edited copies without a sidecar use their partner's date instead of January 1st, but never its
  location or caption.
- **Special folders** are recognised only inside the export, not in the path leading to it (`D:\Archive\Takeout`).
- **An album named like a year** (`2019`) stays an album.
- **Damaged archives stop the run** instead of quietly producing an incomplete library.
- **Archives** of a full account export: only the Google Photos part of ZIP files is extracted.
- **`--fix`** changes files in place and never moves them.
- `--transform-pixel-mp` was rewritten; the source video always stays in the input folder when it is not used.
- `progress.json` has its own format and is removed after a successful run.

## Exit codes

`0` success · `1` some files failed · `2` invalid option · `10` missing path · `11` input not found · `12` no usable
export · `13` output not empty · `14` output drive has no link support

## License

Apache 2.0, like the original. See [NOTICE](NOTICE) for credits.
