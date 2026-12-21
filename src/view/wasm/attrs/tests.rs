use std::fmt::Write as _;
use std::io;
use std::sync::Arc;

use super::super::Program;
use crate::claim::Value;

/// The extractors built in `extractors/`.
pub const EXIF: &[u8] = include_bytes!("../../../../extractors/exif.wasm");
pub const AUDIO: &[u8] = include_bytes!("../../../../extractors/audio.wasm");

/// Bytes, as a view's given them.
struct Plain(Vec<u8>);

impl crate::view::Bytes for Plain {
    fn size(&self) -> io::Result<u64> { Ok(crate::dag::len64(&self.0)) }

    fn read_at(&self, offset: u64, size: usize) -> io::Result<Vec<u8>> {
        let from = self.0.get(usize::try_from(offset).expect("small")..).unwrap_or_default();
        Ok(from.get(..size.min(from.len())).unwrap_or_default().to_vec())
    }
}

fn program(bytes: &[u8]) -> Arc<Program> {
    Arc::new(Program::load(crate::claim::tag("an extractor").expect("cid"), bytes, None).expect("program"))
}

fn said(program: &[u8], file: Vec<u8>) -> io::Result<Vec<(String, Value)>> {
    self::program(program).extract(&Plain(file))
}

fn text(said: &[(String, Value)], name: &str) -> Option<String> {
    said.iter().find(|(said, _)| said == name).map(|(_, value)| value.to_string())
}

/// One entry of a TIFF directory, little-endian: its tag, type, count and
/// value, which is put after the directory if it's longer than 4 bytes.
type Entry = (u16, u16, u32, Vec<u8>);

const ASCII: u16 = 2;
const SHORT: u16 = 3;
const LONG: u16 = 4;
const RATIONAL: u16 = 5;

fn ascii(tag: u16, text: &str) -> Entry {
    let bytes = [text.as_bytes(), b"\0"].concat();
    (tag, ASCII, u32::try_from(bytes.len()).expect("short"), bytes)
}

fn rationals(tag: u16, values: &[(u32, u32)]) -> Entry {
    (tag, RATIONAL, u32::try_from(values.len()).expect("few"), values.iter().flat_map(|(num, denom)| [num.to_le_bytes(), denom.to_le_bytes()].concat()).collect())
}

/// A directory at `at` in the TIFF, then what didn't fit in its entries.
fn directory(at: u32, entries: &[Entry]) -> Vec<u8> {
    let count = u16::try_from(entries.len()).expect("few");
    let mut out = count.to_le_bytes().to_vec();
    let mut data = Vec::new();
    let data_at = at.saturating_add(6).saturating_add(u32::from(count).saturating_mul(12));
    for (tag, kind, n, value) in entries {
        out.extend(tag.to_le_bytes());
        out.extend(kind.to_le_bytes());
        out.extend(n.to_le_bytes());
        if value.len() <= 4 {
            out.extend(value);
            out.resize(out.len().saturating_add(4).saturating_sub(value.len()), 0);
        } else {
            out.extend(data_at.saturating_add(u32::try_from(data.len()).expect("small")).to_le_bytes());
            data.extend(value);
            data.resize(data.len().next_multiple_of(2), 0);
        }
    }
    out.extend(0_u32.to_le_bytes());
    out.extend(data);
    out
}

/// A JPEG whose EXIF says a camera took it at a time and place.
pub fn photo() -> Vec<u8> {
    // The main directory at 8, then the EXIF one at 200, and GPS at 400
    let main = directory(8, &[
        ascii(0x010f, "Dragonlens"),
        ascii(0x0110, "Hoard 1"),
        (0x0112, SHORT, 1, 6_u16.to_le_bytes().to_vec()),
        (0x8769, LONG, 1, 200_u32.to_le_bytes().to_vec()),
        (0x8825, LONG, 1, 400_u32.to_le_bytes().to_vec()),
    ]);
    let exif = directory(200, &[
        rationals(0x829a, &[(1, 250)]),
        rationals(0x829d, &[(28, 10)]),
        (0x8827, SHORT, 1, 400_u16.to_le_bytes().to_vec()),
        ascii(0x9003, "2019:06:01 14:03:07"),
        ascii(0x9011, "+02:00"),
    ]);
    let gps = directory(400, &[
        ascii(0x0001, "S"),
        rationals(0x0002, &[(33, 1), (51, 1), (36, 1)]),
        ascii(0x0003, "E"),
        rationals(0x0004, &[(151, 1), (12, 1), (36, 1)]),
    ]);
    let mut tiff = b"II*\0".to_vec();
    tiff.extend(8_u32.to_le_bytes());
    for (at, part) in [(8, main), (200, exif), (400, gps)] {
        assert!(tiff.len() <= at, "the parts overlap");
        tiff.resize(at, 0);
        tiff.extend(part);
    }
    let app1 = [b"Exif\0\0".as_slice(), &tiff].concat();
    let len = u16::try_from(app1.len().saturating_add(2)).expect("short");
    [&[0xff, 0xd8, 0xff, 0xe1][..], &len.to_be_bytes(), &app1, &[0xff, 0xd9]].concat()
}

/// A FLAC of three seconds of nothing, whose tags say what it is, and
/// no frames.
pub fn song() -> Vec<u8> {
    let mut info = Vec::new();
    info.extend(4096_u16.to_be_bytes());
    info.extend(4096_u16.to_be_bytes());
    info.extend([0; 6]);
    // 44100 a second, in 20 bits; 2 channels and 16 bits a sample, less
    // one each, in 3 and 5; 3 seconds of samples, in 36
    let samples: u64 = 3 * 44100;
    let packed: u64 = (44100 << 44) | (1 << 41) | (15 << 36) | samples;
    info.extend(packed.to_be_bytes());
    info.extend([0; 16]);
    let mut comments = Vec::new();
    let vendor = b"hk";
    comments.extend(u32::try_from(vendor.len()).expect("short").to_le_bytes());
    comments.extend(vendor);
    let tags = ["TITLE=Hoard Song", "ARTIST=Hale", "ALBUM=Of the Hollow", "TRACKNUMBER=7", "DATE=2026"];
    comments.extend(u32::try_from(tags.len()).expect("few").to_le_bytes());
    for tag in tags {
        comments.extend(u32::try_from(tag.len()).expect("short").to_le_bytes());
        comments.extend(tag.as_bytes());
    }
    let block = |last: bool, kind: u8, data: &[u8]| {
        let len = u32::try_from(data.len()).expect("short").to_be_bytes();
        [&[u8::from(last) << 7 | kind][..], &len[1..], data].concat()
    };
    [b"fLaC".as_slice(), &block(false, 0, &info), &block(true, 4, &comments)].concat()
}

#[test]
fn a_photo_says_when_where_and_with_what_it_was_taken() {
    let said = said(EXIF, photo()).expect("extract");
    assert_eq!(text(&said, "hk.exif.taken").as_deref(), Some("2019-06-01 14:03:07+02:00"));
    assert_eq!(text(&said, "hk.exif.make").as_deref(), Some("Dragonlens"));
    assert_eq!(text(&said, "hk.exif.model").as_deref(), Some("Hoard 1"));
    assert!(said.contains(&("hk.exif.orientation".to_owned(), Value::Integer(6))));
    assert!(said.contains(&("hk.exif.iso".to_owned(), Value::Integer(400))));
    assert_eq!(text(&said, "hk.exif.exposure").as_deref(), Some("1/250"));
    assert_eq!(text(&said, "hk.exif.aperture").as_deref(), Some("2.8"));
    let degrees = |name| text(&said, name).and_then(|text| text.parse::<f64>().ok()).expect(name);
    assert!((degrees("hk.exif.latitude") + 33.86).abs() < 0.01, "south's below 0");
    assert!((degrees("hk.exif.longitude") - 151.21).abs() < 0.01);
}

#[test]
fn a_song_says_what_it_is_and_how_long() {
    let said = said(AUDIO, song()).expect("extract");
    assert_eq!(text(&said, "hk.audio.title").as_deref(), Some("Hoard Song"));
    assert_eq!(text(&said, "hk.audio.artist").as_deref(), Some("Hale"));
    assert_eq!(text(&said, "hk.audio.album").as_deref(), Some("Of the Hollow"));
    assert!(said.contains(&("hk.audio.track".to_owned(), Value::Integer(7))));
    assert!(said.contains(&("hk.audio.seconds".to_owned(), Value::Integer(3))));
}

#[test]
fn what_an_extractor_doesnt_read_it_says_nothing_of() {
    for program in [EXIF, AUDIO] {
        assert_eq!(said(program, b"just some text".to_vec()).expect("extract"), []);
    }
    assert_eq!(said(EXIF, song()).expect("extract"), []);
}

/// A program that says this TOML of any file.
fn saying(toml: &str) -> Vec<u8> {
    let data = toml.bytes().fold(String::new(), |mut data, byte| {
        let _ = write!(data, "\\{byte:02x}");
        data
    });
    let wat = format!(
        r#"(module (@custom "hk-view" "interface = 1\ngives = \"attrs\"")
            (memory (export "memory") 1)
            (data (i32.const 0) "{data}")
            (func (export "open") (result i32) i32.const 1)
            (func (export "attrs") (result i64) i64.const {}))"#,
        toml.len()
    );
    wat::parse_str(wat).expect("wat")
}

#[test]
fn an_extractor_says_only_what_s_under_a_table_of_its_own() {
    let mut got = said(&saying("[mine]\nname = \"a\"\nn = 3\nyes = true\nat = 1979-05-27T07:32:00Z\n[mine.deeper]\nx = 1.5\n"), Vec::new()).expect("extract");
    got.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(got, [
        ("hk.mine.at".to_owned(), Value::Text("1979-05-27T07:32:00Z".to_owned())),
        ("hk.mine.deeper.x".to_owned(), Value::Text("1.5".to_owned())),
        ("hk.mine.n".to_owned(), Value::Integer(3)),
        ("hk.mine.name".to_owned(), Value::Text("a".to_owned())),
        ("hk.mine.yes".to_owned(), Value::Text("true".to_owned())),
    ]);
    for (wrong, why) in [("chunker = \"x\"", "under no table"), ("[mine]\nlist = [1, 2]", "a list"), ("[mine", "no TOML")] {
        assert!(said(&saying(wrong), Vec::new()).is_err(), "{why}");
    }
}

#[test]
fn an_extractor_is_no_view_nor_chunker() {
    let extractor = program(EXIF);
    let src = Plain(photo());
    assert!(extractor.open(&src).is_err());
    assert!(extractor.cut(&src).is_err());
    assert!(program(super::super::tests::BZ2).extract(&src).is_err());
}
