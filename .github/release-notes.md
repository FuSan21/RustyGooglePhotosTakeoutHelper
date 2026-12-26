Turns a Google Photos Takeout into a clean photo library: right dates, right names, albums intact.

**Files are moved out of the input folder.** Keep your Takeout archives until you have checked the result, and try
`--dry-run` on an extracted folder first. This is an early release that has been tested mostly with generated files.

| System | File |
|---|---|
| Windows | `windows-x64.zip` |
| macOS, Apple Silicon | `macos-arm64.tar.gz` |
| macOS, Intel | `macos-x64.tar.gz` |
| Linux, any distribution | `linux-x64.tar.gz` |
| Linux on ARM (NAS, Raspberry Pi) | `linux-arm64.tar.gz` |

The programs are not code-signed. Windows may show "Windows protected your PC": choose *More info*, then *Run anyway*.
On macOS, run `xattr -d com.apple.quarantine gpth` once. `SHA256SUMS` lists the checksums.

See the [README](https://github.com/FuSan21/RustyGooglePhotosTakeoutHelper#readme) for how to use it.
