//! Capture dates, time zone offsets and date-based folder layouts.

use crate::names::{file_name, sanitize_component, split_ext};
use anyhow::{Result, bail};
use chrono::{DateTime, Datelike, Duration, FixedOffset, Local, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Utc};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::SystemTime;

/// A capture time. Sidecars and videos store an exact instant; EXIF and file
/// names store the clock on the wall without saying where that wall was.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Taken {
    Utc(DateTime<Utc>),
    Local(NaiveDateTime),
}

impl Taken {
    pub fn from_timestamp(secs: i64) -> Option<Self> {
        DateTime::from_timestamp(secs, 0).map(Taken::Utc)
    }

    pub fn instant(self) -> DateTime<Utc> {
        match self {
            Taken::Utc(t) => t,
            Taken::Local(n) => {
                Local.from_local_datetime(&n).earliest().map_or_else(|| n.and_utc(), |t| t.with_timezone(&Utc))
            }
        }
    }

    pub fn system_time(self) -> SystemTime {
        self.instant().into()
    }

    /// Wall clock used for folders and EXIF. With `--local-timezone`, instants
    /// are shifted to that offset; naive clocks already are local.
    pub fn clock(self, tz: Option<Offset>) -> NaiveDateTime {
        match self {
            Taken::Utc(t) => t.naive_utc() + Duration::minutes(tz.map_or(0, |o| o.0.into())),
            Taken::Local(n) => n,
        }
    }

    pub fn is_utc(self) -> bool {
        matches!(self, Taken::Utc(_))
    }

    pub fn exif_clock(self, tz: Option<Offset>) -> String {
        self.clock(tz).format("%Y:%m:%d %H:%M:%S").to_string()
    }
}

/// How a date was found. Ordered from most to least trustworthy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Method {
    Json,
    /// `--json-dates` dictionary.
    Dictionary,
    Exif,
    Guess,
    /// Sidecar of the live-photo partner, used only when nothing else is known.
    JsonTryHard,
    FolderYear,
    None,
}

impl Method {
    pub const ALL: [Method; 7] = [
        Method::Json,
        Method::Dictionary,
        Method::Exif,
        Method::Guess,
        Method::JsonTryHard,
        Method::FolderYear,
        Method::None,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Method::Json => "json",
            Method::Dictionary => "dictionary",
            Method::Exif => "exif",
            Method::Guess => "guess",
            Method::JsonTryHard => "jsonTryHard",
            Method::FolderYear => "folderYear",
            Method::None => "none",
        }
    }
}

/// UTC offset in minutes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Offset(pub i32);

impl Offset {
    /// Accepts `+08:00`, `-5`, `+0530`, `Z`, `UTC`.
    pub fn parse(input: &str) -> Result<Self> {
        let s = input.trim();
        if s.is_empty() {
            bail!("time zone offset cannot be empty");
        }
        if s.eq_ignore_ascii_case("z") || s.eq_ignore_ascii_case("utc") {
            return Ok(Offset(0));
        }
        let (neg, body) = match s.as_bytes()[0] {
            b'-' => (true, &s[1..]),
            b'+' => (false, &s[1..]),
            _ => (false, s),
        };
        let num = |t: &str| t.bytes().all(|b| b.is_ascii_digit()).then(|| t.parse::<i32>().ok()).flatten();
        let parts = match body.split_once(':') {
            Some((h, m)) => num(h).zip(num(m)),
            None if body.len() <= 2 => num(body).map(|h| (h, 0)),
            None if body.len() <= 4 => num(body).map(|v| (v / 100, v % 100)),
            None => None,
        };
        let Some((h, m)) = parts.filter(|(_, m)| *m < 60) else {
            bail!("invalid time zone offset \"{input}\" (expected something like +08:00 or -5)");
        };
        let total = (h * 60 + m) * if neg { -1 } else { 1 };
        if !(-720..=840).contains(&total) {
            bail!("time zone offset \"{input}\" is outside -12:00..+14:00");
        }
        Ok(Offset(total))
    }
}

impl std::fmt::Display for Offset {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let a = self.0.abs();
        write!(f, "{}{:02}:{:02}", if self.0 < 0 { '-' } else { '+' }, a / 60, a % 60)
    }
}

/// Folder template such as `yyyy/yyyy-mm`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderLayout(pub String);

static TOKEN: LazyLock<Regex> = LazyLock::new(|| Regex::new("(?i)yyyy|yy|mm|dd").unwrap());

impl FolderLayout {
    /// Accepts presets `0`-`3` or a custom template.
    pub fn parse(input: &str) -> Result<Self> {
        let t = input.trim();
        Ok(FolderLayout(match t {
            "0" => String::new(),
            "1" => "yyyy".into(),
            "2" => "yyyy/mm".into(),
            "3" => "yyyy/mm/dd".into(),
            _ if TOKEN.is_match(t) => t.replace('\\', "/"),
            _ => bail!(
                "invalid --divide-to-dates value \"{input}\": use 0-3 or a format with yyyy, yy, mm, dd (e.g. \"yyyy/yyyy-mm\")"
            ),
        }))
    }

    pub fn path(&self, date: Option<NaiveDateTime>) -> PathBuf {
        if self.0.is_empty() {
            return PathBuf::new();
        }
        let Some(d) = date else { return PathBuf::from("date-unknown") };
        TOKEN
            .replace_all(&self.0, |c: &regex::Captures| match c[0].to_ascii_lowercase().as_str() {
                "yyyy" => format!("{:04}", d.year()),
                "yy" => format!("{:02}", d.year().rem_euclid(100)),
                "mm" => format!("{:02}", d.month()),
                _ => format!("{:02}", d.day()),
            })
            .split('/')
            .map(str::trim)
            .filter(|c| !c.is_empty())
            .map(sanitize_component)
            .collect()
    }
}

/// Rejects placeholder values cameras and muxers write when the clock is unset.
pub fn plausible(d: NaiveDateTime) -> bool {
    let epoch = |y| NaiveDate::from_ymd_opt(y, 1, 1);
    d.year() >= 1901
        && d.year() <= Utc::now().year() + 1
        && Some(d.date()) != epoch(1904)
        && !(Some(d.date()) == epoch(1970) && d.time() == NaiveTime::MIN)
}

/// Parses EXIF-style and ISO 8601 date strings, with or without an offset.
pub fn parse_date(raw: &str) -> Option<Taken> {
    static RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"^\s*(\d{4})[-:/.](\d{1,2})[-:/.](\d{1,2})(?:[T ]+(\d{1,2})[:.](\d{1,2})(?:[:.]\s?(\d{1,2}))?(?:[.,]\d+)?)?\s*(Z|[+-]\d{2}:?\d{2}|[+-]\d{2})?",
        )
        .unwrap()
    });
    let c = RE.captures(raw)?;
    let n = |i: usize| c.get(i).map_or(Some(0), |m| m.as_str().parse::<u32>().ok());
    let date = NaiveDate::from_ymd_opt(n(1)? as i32, n(2)?, n(3)?)?;
    let naive = date.and_hms_opt(n(4)?, n(5)?, n(6)?.min(59))?;
    if !plausible(naive) {
        return None;
    }
    Some(match c.get(7).and_then(|z| Offset::parse(z.as_str()).ok()) {
        Some(o) => {
            let tz = FixedOffset::east_opt(o.0 * 60)?;
            Taken::Utc(tz.from_local_datetime(&naive).single()?.with_timezone(&Utc))
        }
        None => Taken::Local(naive),
    })
}

/// Reads a date out of a file name (`IMG_20190509_154733.jpg`).
pub fn from_filename(name: &str) -> Option<Taken> {
    const D: &str = r"((?:20|19|18)\d{2})";
    static RES: LazyLock<Vec<Regex>> = LazyLock::new(|| {
        [
            // Date and time, in the notations phones and apps use.
            format!(r"{D}(\d{{2}})(\d{{2}})-(\d{{2}})(\d{{2}})(\d{{2}})"),
            format!(r"{D}(\d{{2}})(\d{{2}})_(\d{{2}})(\d{{2}})(\d{{2}})"),
            format!(r"{D}-(\d{{2}})-(\d{{2}})-(\d{{2}})-(\d{{2}})-(\d{{2}})"),
            format!(r"{D}-(\d{{2}})-(\d{{2}})-(\d{{2}})(\d{{2}})(\d{{2}})"),
            format!(r"{D}(\d{{2}})(\d{{2}})(\d{{2}})(\d{{2}})(\d{{2}})"),
            format!(r"{D}_(\d{{2}})_(\d{{2}})_(\d{{2}})_(\d{{2}})_(\d{{2}})"),
            format!(r"{D}-(\d{{2}})-(\d{{2}})[ _T](?:at )?(\d{{2}})[.:_-](\d{{2}})[.:_-](\d{{2}})"),
            // Date only (`IMG-20190523-WA0012.jpg`), if it stands alone.
            format!(r"(?:^|\D){D}(\d{{2}})(\d{{2}})(?:\D|$)"),
            format!(r"(?:^|\D){D}-(\d{{2}})-(\d{{2}})(?:\D|$)"),
        ]
        .iter()
        .map(|p| Regex::new(p).unwrap())
        .collect()
    });
    static MILLIS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?:FB_IMG_)?(1\d{12})(?:\D|$)").unwrap());

    for re in RES.iter() {
        for c in re.captures_iter(name) {
            let n = |i: usize| c.get(i).and_then(|m| m.as_str().parse::<u32>().ok()).unwrap_or(0);
            let date = NaiveDate::from_ymd_opt(n(1) as i32, n(2), n(3)).and_then(|d| d.and_hms_opt(n(4), n(5), n(6)));
            if let Some(d) = date.filter(|d| d.year() <= Utc::now().year() + 1) {
                return Some(Taken::Local(d));
            }
        }
    }
    let ms: i64 = MILLIS.captures(split_ext(name).0)?[1].parse().ok()?;
    Taken::from_timestamp(ms / 1000)
}

/// January 1st of the year named by the parent folder.
pub fn from_folder(path: &Path) -> Option<Taken> {
    static RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?:^|\D)(\d{4})(?:\D|$)").unwrap());
    let folder = file_name(path.parent()?);
    let max = Utc::now().year() + 1;
    let year = RE.captures_iter(&folder).filter_map(|c| c[1].parse::<i32>().ok()).find(|y| (1900..=max).contains(y))?;
    NaiveDate::from_ymd_opt(year, 1, 1)?.and_hms_opt(0, 0, 0).map(Taken::Local)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn local(s: &str) -> Option<Taken> {
        Some(Taken::Local(NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S").unwrap()))
    }

    #[test]
    fn guesses_dates_from_names() {
        for (name, want) in [
            ("Screenshot_20190919-053857_Camera-edited.jpg", "2019-09-19 05:38:57"),
            ("MVIMG_20190215_193501.MP4", "2019-02-15 19:35:01"),
            ("IMG_20190221_112112042_BURST000_COVER_TOP.MP4", "2019-02-21 11:21:12"),
            ("Screenshot_2019-04-16-11-19-37-232_com.google.a.jpg", "2019-04-16 11:19:37"),
            ("signal-2020-10-26-163832.jpg", "2020-10-26 16:38:32"),
            ("00004XTR_00004_BURST20190216172030.jpg", "2019-02-16 17:20:30"),
            ("201801261147521000.jpg", "2018-01-26 11:47:52"),
            ("2016_01_30_11_49_15.mp4", "2016-01-30 11:49:15"),
            ("Screen Shot 2021-03-04 at 10.11.12.png", "2021-03-04 10:11:12"),
            ("IMG-20190523-WA0012.jpg", "2019-05-23 00:00:00"),
        ] {
            assert_eq!(from_filename(name), local(want), "{name}");
        }
        assert_eq!(from_filename("FB_IMG_1546300800000.jpg"), Taken::from_timestamp(1546300800));
        for name in ["IMG_1234.jpg", "20191345_999999.jpg", "123456789012345.jpg", "DSC20189999.jpg"] {
            assert_eq!(from_filename(name), None, "{name}");
        }
    }

    #[test]
    fn parses_date_strings() {
        assert_eq!(parse_date("2020:01:02 03:04:05"), local("2020-01-02 03:04:05"));
        assert_eq!(parse_date("2020-1-2"), local("2020-01-02 00:00:00"));
        assert_eq!(parse_date("2020:01:02 03:04: 5"), local("2020-01-02 03:04:05"));
        let utc = Some(Taken::Utc(Utc.with_ymd_and_hms(2020, 1, 1, 22, 4, 5).unwrap()));
        assert_eq!(parse_date("2020-01-02T00:04:05.123+02:00"), utc);
        assert_eq!(parse_date("2020:01:01 22:04:05Z"), utc);
        for bad in ["0000:00:00 00:00:00", "1904:01:01 00:00:00", "1970:01:01 00:00:00", "", "    :  :     :  :"] {
            assert_eq!(parse_date(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn folder_years() {
        let f = |d: &str| from_folder(&Path::new("x").join(d).join("a.jpg"));
        assert_eq!(f("Photos from 2005"), local("2005-01-01 00:00:00"));
        assert_eq!(f("Fotos von 2005"), local("2005-01-01 00:00:00"));
        assert_eq!(f("2005-07"), local("2005-01-01 00:00:00"));
        assert_eq!(f("Room 9999"), None);
        assert_eq!(f("Holiday"), None);
    }

    #[test]
    fn offsets() {
        for (s, m) in [("+08:00", 480), ("-5", -300), ("0530", 330), ("+05:30", 330), ("Z", 0), ("-12", -720)] {
            assert_eq!(Offset::parse(s).unwrap().0, m, "{s}");
        }
        for s in ["", "+", "+15:00", "-13", "+5:99", "+-5", "abc", "12345"] {
            assert!(Offset::parse(s).is_err(), "{s}");
        }
        assert_eq!(Offset(-330).to_string(), "-05:30");
    }

    #[test]
    fn layouts() {
        let d = NaiveDate::from_ymd_opt(2026, 7, 4).unwrap().and_hms_opt(1, 2, 3);
        let p = |s: &str| FolderLayout::parse(s).unwrap().path(d);
        assert_eq!(p("0"), PathBuf::new());
        assert_eq!(p("3"), Path::new("2026").join("07").join("04"));
        assert_eq!(p("YYYY/yyyy-MM"), Path::new("2026").join("2026-07"));
        assert_eq!(p("yy"), Path::new("26"));
        assert_eq!(FolderLayout::parse("1").unwrap().path(None), Path::new("date-unknown"));
        assert!(FolderLayout::parse("4").is_err());
        assert!(FolderLayout::parse("foo").is_err());
    }

    #[test]
    fn local_timezone_shifts_only_instants() {
        let t = Taken::from_timestamp(1577836800 - 3600).unwrap(); // 2019-12-31T23:00Z
        assert_eq!(t.exif_clock(None), "2019:12:31 23:00:00");
        assert_eq!(t.exif_clock(Some(Offset(120))), "2020:01:01 01:00:00");
        let n = local("2019-12-31 23:00:00").unwrap();
        assert_eq!(n.exif_clock(Some(Offset(120))), "2019:12:31 23:00:00");
    }
}
