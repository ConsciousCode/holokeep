//! What the programs here that cut files share: how hk is asked for the
//! file's bytes, and how where to cut it is said.
//!
//! A chunker with this as its `mod hk` has these at its top:
//!
//! - `ABOUT`, what hk reads before running any of it, saying `gives = "cuts"`;
//! - `cuts(size)`, where to cut the file, in order, or none if it's no file
//!   it cuts, when hk cuts it by size alone.
//!
//! hk cuts it by size between these too, from each, so a cut need only be
//! where something begins or ends. Between calls all there is of it is its
//! memory.

// Not every chunker uses all of it
#![allow(dead_code)]

use std::cell::RefCell;
use std::io::{self, BufReader, Read};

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

/// How much is asked for at a time, read in order.
const READ: usize = 256 << 10;

/// Where to cut, as `cuts` says.
pub type Cuts = Box<dyn Iterator<Item = u64>>;

/// A stretch of the file, read in order.
struct Stretch {
    at: u64,
    end: u64,
}

impl Read for Stretch {
    fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
        let len = into.len().min(usize::try_from(self.end - self.at).unwrap_or(usize::MAX));
        // SAFETY: hk writes no more than `len` there
        let had = if len == 0 { 0 } else { unsafe { read(self.at, into.as_mut_ptr(), len) } };
        self.at += had as u64;
        Ok(had)
    }
}

/// The file from one place to another, read in order.
pub fn stretch(at: u64, end: u64) -> impl Read + 'static {
    BufReader::with_capacity(READ, Stretch { at, end: end.max(at) })
}

/// This many bytes of the file, or none if it ends before that.
pub fn bytes(at: u64, len: usize) -> Option<Vec<u8>> {
    let mut out = vec![0; len];
    // SAFETY: hk writes no more than `len` there
    (unsafe { read(at, out.as_mut_ptr(), len) } == len).then_some(out)
}

pub fn failed(why: &str) -> ! {
    // SAFETY: hk only reads it
    unsafe { fail(why.as_ptr(), why.len()) }
}

thread_local! {
    static CUTS: RefCell<Option<Cuts>> = const { RefCell::new(None) };
}

/// 0 if the file's none this cuts, else 1.
#[unsafe(no_mangle)]
pub extern "C" fn open() -> u32 {
    // SAFETY: it only says how long the file is
    let cuts = crate::cuts(unsafe { size() });
    let some = cuts.is_some();
    CUTS.set(cuts);
    u32::from(some)
}

/// The next place to cut, or -1 after the last.
#[unsafe(no_mangle)]
pub extern "C" fn next() -> u64 {
    CUTS.with_borrow_mut(|cuts| cuts.as_mut().and_then(Iterator::next).unwrap_or(u64::MAX))
}

/// These places, in order, each once, leaving out the file's start and
/// what's not before `end`: what the formats here make of where their
/// parts are.
pub fn in_order(mut places: Vec<u64>, end: u64) -> Cuts {
    places.retain(|&at| at > 0 && at < end);
    places.sort_unstable();
    places.dedup();
    Box::new(places.into_iter())
}
