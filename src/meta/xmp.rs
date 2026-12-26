//! XMP packets: reading dates, writing packets for PNG/MP4 and `.xmp` sidecars.

use super::Edit;
use crate::dates::{Taken, parse_date};
use regex::Regex;
use std::fmt::Write;
use std::sync::LazyLock;

pub const JPEG_NS: &[u8] = b"http://ns.adobe.com/xap/1.0/\0";

/// Best capture date in an XMP packet.
pub fn date(packet: &str) -> Option<Taken> {
    static RES: LazyLock<Vec<Regex>> = LazyLock::new(|| {
        ["exif:DateTimeOriginal", "photoshop:DateCreated", "xmp:CreateDate"]
            .iter()
            .map(|k| Regex::new(&format!(r#"{k}(?:\s*=\s*["']|\s*>)\s*([0-9][^"'<]*)"#)).unwrap())
            .collect()
    });
    RES.iter().find_map(|r| parse_date(&r.captures(packet)?[1]))
}

/// Fields only sidecar files carry.
#[derive(Default)]
pub struct Extra<'a> {
    pub people: &'a [String],
    pub albums: &'a [String],
    pub favorite: bool,
}

fn escape(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            // Not representable in XML 1.0.
            c if c < ' ' && !matches!(c, '\n' | '\t' | '\r') => {}
            c => o.push(c),
        }
    }
    o
}

/// XMP coordinate notation: `33,51.40704S`.
fn coordinate(v: f64, pos: char, neg: char) -> String {
    let a = v.abs();
    format!("{},{:.7}{}", a.trunc(), a.fract() * 60.0, if v < 0.0 { neg } else { pos })
}

pub fn packet(edit: &Edit, extra: &Extra) -> String {
    let mut attrs = String::new();
    let mut body = String::new();
    if let Some(c) = &edit.clock {
        // `2020:01:02 03:04:05` -> `2020-01-02T03:04:05+00:00`
        let iso = format!("{}T{}{}", c[..10].replace(':', "-"), &c[11..], edit.offset.as_deref().unwrap_or(""));
        for k in ["exif:DateTimeOriginal", "xmp:CreateDate", "photoshop:DateCreated"] {
            let _ = write!(attrs, "\n   {k}=\"{iso}\"");
        }
    }
    if let Some((lat, lon)) = edit.gps {
        let _ = write!(
            attrs,
            "\n   exif:GPSLatitude=\"{}\"\n   exif:GPSLongitude=\"{}\"",
            coordinate(lat, 'N', 'S'),
            coordinate(lon, 'E', 'W')
        );
    }
    if extra.favorite {
        attrs.push_str("\n   xmp:Rating=\"5\"");
    }
    if let Some(d) = &edit.description {
        let _ = write!(
            body,
            "\n   <dc:description><rdf:Alt><rdf:li xml:lang=\"x-default\">{}</rdf:li></rdf:Alt></dc:description>",
            escape(d)
        );
    }
    for (tag, items) in [("Iptc4xmpExt:PersonInImage", extra.people), ("dc:subject", extra.albums)] {
        if !items.is_empty() {
            let li: String = items.iter().map(|i| format!("<rdf:li>{}</rdf:li>", escape(i))).collect();
            let _ = write!(body, "\n   <{tag}><rdf:Bag>{li}</rdf:Bag></{tag}>");
        }
    }
    format!(
        r#"<?xpacket begin="{bom}" id="W5M0MpCehiHzreSzNTczkc9d"?>
<x:xmpmeta xmlns:x="adobe:ns:meta/">
 <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about=""
   xmlns:exif="http://ns.adobe.com/exif/1.0/"
   xmlns:xmp="http://ns.adobe.com/xap/1.0/"
   xmlns:dc="http://purl.org/dc/elements/1.1/"
   xmlns:photoshop="http://ns.adobe.com/photoshop/1.0/"
   xmlns:Iptc4xmpExt="http://iptc.org/std/Iptc4xmpExt/2008-02-29/"{attrs}>{body}
  </rdf:Description>
 </rdf:RDF>
</x:xmpmeta>
<?xpacket end="w"?>"#,
        bom = '\u{feff}'
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_dates_and_escapes_text() {
        let e = Edit {
            clock: Some("2020:01:02 03:04:05".into()),
            offset: Some("+01:00".into()),
            gps: Some((-33.5, 151.25)),
            description: Some("<a> & \"b\"".into()),
            ..Default::default()
        };
        let p = packet(&e, &Extra { people: &["Ann".into()], albums: &[], favorite: true });
        assert_eq!(date(&p), parse_date("2020-01-02T03:04:05+01:00"));
        assert!(p.contains("&lt;a&gt; &amp; &quot;b&quot;"));
        assert!(p.contains("33,30.0000000S") && p.contains("151,15.0000000E"));
        assert!(p.contains("PersonInImage") && !p.contains("dc:subject"));
    }

    #[test]
    fn reads_element_and_attribute_forms() {
        let want = parse_date("2019-05-06T07:08:09");
        assert_eq!(date("<xmp:CreateDate>2019-05-06T07:08:09</xmp:CreateDate>"), want);
        assert_eq!(date("photoshop:DateCreated='2019-05-06T07:08:09'"), want);
        assert_eq!(date("<nothing/>"), None);
    }
}
