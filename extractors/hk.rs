//! What the programs here that say something of files share: how hk is
//! asked for the file's bytes, and how what's said is given back.
//!
//! An extractor with this as its `mod hk` has these at its top:
//!
//! - `ABOUT`, what hk reads before running any of it, saying
//!   `gives = "attrs"`;
//! - `said(file)`, what it says of the file, or none if it's no file it
//!   reads. `file` is read from anywhere, as `std::io::Seek` and `Read`.
//!
//! What's said is TOML, a table of the program's own (`[exif]`), each
//! name in it an attribute's, `hk.exif.taken`. `Said` writes it.

// Not every extractor uses all of it
#![allow(dead_code)]

use std::cell::RefCell;
use std::fmt::Write as _;
use std::io::{self, BufReader, Read, Seek, SeekFrom};

#[link(wasm_import_module = "hk")]
unsafe extern "C" {
    fn size() -> u64;
    /// Up to `len` bytes of the file from `at`, put at `into`: how many,
    /// fewer only at its end.
    fn read(at: u64, into: *mut u8, len: usize) -> usize;
    /// End here, saying why.
    fn fail(text: *const u8, len: usize) -> !;
}

#[used]
#[unsafe(link_section = "hk-view")]
static SECTION: [u8; crate::ABOUT.len()] = {
    let mut out = [0; crate::ABOUT.len()];
    let mut at = 0;
    while at < out.len() {
        out[at] = crate::ABOUT.as_bytes()[at];
        at += 1;
    }
    out
};

/// How much is asked for at a time.
const READ: usize = 64 << 10;

/// The file, read from anywhere.
pub struct Whole {
    at: u64,
    size: u64,
}

impl Read for Whole {
    fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
        let len = into.len().min(usize::try_from(self.size.saturating_sub(self.at)).unwrap_or(usize::MAX));
        // SAFETY: hk writes no more than `len` there
        let had = if len == 0 { 0 } else { unsafe { read(self.at, into.as_mut_ptr(), len) } };
        self.at += had as u64;
        Ok(had)
    }
}

impl Seek for Whole {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let at = match to {
            SeekFrom::Start(at) => Some(at),
            SeekFrom::End(by) => self.size.checked_add_signed(by),
            SeekFrom::Current(by) => self.at.checked_add_signed(by),
        };
        self.at = at.ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "before the file's start"))?;
        Ok(self.at)
    }
}

pub type File = BufReader<Whole>;

pub fn failed(why: &str) -> ! {
    // SAFETY: hk only reads it
    unsafe { fail(why.as_ptr(), why.len()) }
}

/// What a program says of a file, as TOML under its table.
pub struct Said(String);

impl Said {
    pub fn new(table: &str) -> Self { Self(format!("[{table}]\n")) }

    pub fn text(&mut self, name: &str, value: &str) {
        let value = value.trim_matches(|c: char| c.is_whitespace() || c == '\0');
        if value.is_empty() {
            return;
        }
        let _ = write!(self.0, "{name} = \"");
        for c in value.chars() {
            match c {
                '"' => self.0.push_str("\\\""),
                '\\' => self.0.push_str("\\\\"),
                c if c.is_control() => { let _ = write!(self.0, "\\u{:04x}", u32::from(c)); },
                c => self.0.push(c),
            }
        }
        self.0.push_str("\"\n");
    }

    pub fn number(&mut self, name: &str, value: i64) {
        let _ = writeln!(self.0, "{name} = {value}");
    }

    /// A fraction, as TOML has it: one that's no number is left out.
    pub fn fraction(&mut self, name: &str, value: f64) {
        if value.is_finite() {
            let _ = writeln!(self.0, "{name} = {value:?}");
        }
    }
}

thread_local! {
    static SAID: RefCell<String> = const { RefCell::new(String::new()) };
}

/// Whether the file may be one this reads: any may, till it's read.
#[unsafe(no_mangle)]
pub extern "C" fn open() -> u32 { 1 }

/// What's said, where it is in memory, in the high 32 bits, and how long:
/// nothing, if it's no file this reads.
#[unsafe(no_mangle)]
pub extern "C" fn attrs() -> u64 {
    // SAFETY: it only says how long the file is
    let file = BufReader::with_capacity(READ, Whole { at: 0, size: unsafe { size() } });
    let said = crate::said(file).map(|said| said.0).unwrap_or_default();
    SAID.with_borrow_mut(|kept| {
        *kept = said;
        ((kept.as_ptr() as u64) << 32) | kept.len() as u64
    })
}
