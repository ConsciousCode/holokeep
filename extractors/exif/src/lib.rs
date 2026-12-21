//! What a photo says of itself, in its EXIF: when and where it was taken,
//! with what, and how. JPEG, TIFF, HEIF, PNG and WebP, as the
//! `kamadak-exif` crate reads them. Each is said as `hk.exif.<name>`:
//!
//! - `taken`: when, as `2019-06-01 14:03:07`, with `+02:00` where it says
//!   which zone;
//! - `make`, `model`, `lens`, `software`;
//! - `width`, `height`, in pixels, and `orientation`, 1 to 8;
//! - `latitude`, `longitude` in degrees, south and west below 0, and
//!   `altitude` in metres;
//! - `exposure` (`1/250`), `aperture` (the f-number), `iso`, `focal` (mm).
//!
//! `extractors/hk.rs` has how this and hk call each other.

#[path = "../../hk.rs"]
mod hk;

use hk::{File, Said};
use kexif::{DateTime, Exif, Field, In, Reader, Tag, Value};

const ABOUT: &str = "interface = 1\ngives = \"attrs\"\n";

/// What it says of the file, if it has EXIF.
fn said(mut file: File) -> Option<Said> {
    let exif = Reader::new().read_from_container(&mut file).ok()?;
    let mut said = Said::new("exif");
    if let Some(taken) = taken(&exif) {
        said.text("taken", &taken);
    }
    for (name, tag) in [("make", Tag::Make), ("model", Tag::Model), ("lens", Tag::LensModel), ("software", Tag::Software)] {
        if let Some(text) = field(&exif, tag).and_then(ascii) {
            said.text(name, &text);
        }
    }
    for (name, tags) in [("width", [Tag::PixelXDimension, Tag::ImageWidth]), ("height", [Tag::PixelYDimension, Tag::ImageLength])] {
        if let Some(n) = tags.into_iter().find_map(|tag| field(&exif, tag)?.value.get_uint(0)) {
            said.number(name, n.into());
        }
    }
    if let Some(n) = field(&exif, Tag::Orientation).and_then(|field| field.value.get_uint(0)) {
        said.number("orientation", n.into());
    }
    if let Some(n) = field(&exif, Tag::PhotographicSensitivity).and_then(|field| field.value.get_uint(0)) {
        said.number("iso", n.into());
    }
    place(&exif, &mut said);
    if let Some(Value::Rational(time)) = field(&exif, Tag::ExposureTime).map(|field| &field.value)
        && let Some(time) = time.first()
    {
        let shown = if time.num == 1 || time.num == 0 || time.denom == 0 { format!("{}/{}", time.num, time.denom) } else { format!("{}", time.to_f64()) };
        said.text("exposure", &shown);
    }
    for (name, tag) in [("aperture", Tag::FNumber), ("focal", Tag::FocalLength)] {
        if let Some(n) = field(&exif, tag).and_then(rational) {
            said.fraction(name, n);
        }
    }
    Some(said)
}

fn field(exif: &Exif, tag: Tag) -> Option<&Field> { exif.get_field(tag, In::PRIMARY) }

fn ascii(field: &Field) -> Option<String> {
    match &field.value {
        Value::Ascii(texts) => Some(String::from_utf8_lossy(texts.first()?).into_owned()),
        _ => None,
    }
}

fn rational(field: &Field) -> Option<f64> {
    match &field.value {
        Value::Rational(n) => n.first().filter(|n| n.denom != 0).map(|n| n.to_f64()),
        _ => None,
    }
}

/// When it was taken, or else made.
fn taken(exif: &Exif) -> Option<String> {
    let (tag, offset) = [(Tag::DateTimeOriginal, Tag::OffsetTimeOriginal), (Tag::DateTime, Tag::OffsetTime)].into_iter().find(|(tag, _)| field(exif, *tag).is_some())?;
    let Value::Ascii(texts) = &field(exif, tag)?.value else {
        return None;
    };
    let mut at = DateTime::from_ascii(texts.first()?).ok()?;
    if let Some(Value::Ascii(offset)) = field(exif, offset).map(|field| &field.value)
        && let Some(offset) = offset.first()
    {
        let _ = at.parse_offset(offset);
    }
    let mut shown = format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}", at.year, at.month, at.day, at.hour, at.minute, at.second);
    if let Some(offset) = at.offset {
        let sign = if offset < 0 { '-' } else { '+' };
        shown += &format!("{sign}{:02}:{:02}", offset.unsigned_abs() / 60, offset.unsigned_abs() % 60);
    }
    Some(shown)
}

/// Where it was taken.
fn place(exif: &Exif, said: &mut Said) {
    for (name, tag, refer, negative) in [("latitude", Tag::GPSLatitude, Tag::GPSLatitudeRef, b'S'), ("longitude", Tag::GPSLongitude, Tag::GPSLongitudeRef, b'W')] {
        let Some(Value::Rational(dms)) = field(exif, tag).map(|field| &field.value) else {
            continue;
        };
        if dms.len() < 3 || dms.iter().any(|n| n.denom == 0) {
            continue;
        }
        let degrees = dms[0].to_f64() + dms[1].to_f64() / 60.0 + dms[2].to_f64() / 3600.0;
        let south = matches!(field(exif, refer).map(|field| &field.value), Some(Value::Ascii(texts)) if texts.first().and_then(|text| text.first()) == Some(&negative));
        said.fraction(name, if south { -degrees } else { degrees });
    }
    if let Some(metres) = field(exif, Tag::GPSAltitude).and_then(rational) {
        let below = field(exif, Tag::GPSAltitudeRef).and_then(|field| field.value.get_uint(0)) == Some(1);
        said.fraction("altitude", if below { -metres } else { metres });
    }
}
