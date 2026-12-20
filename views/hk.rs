//! What the views here that unpack one file share: how hk is asked for the
//! file's bytes, and how what's in it is given, in order or from anywhere.
//!
//! A view with this as its `mod hk` has these at its top:
//!
//! - `ABOUT`, what hk reads before running any of it;
//! - `begins(size)`, whether the file's one it reads;
//! - `parts(size)`, the parts of it that can each be unpacked without the
//!   rest, if it says where they are, in order;
//! - `length(size)`, how much is in it, if it says without being unpacked;
//! - `whole(size)` and `part(part)`, what unpacks all of it, or one part.
//!
//! One of several parts is read from anywhere, beginning at the part, and
//! any other in order. Between calls all there is of it is its memory.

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

/// How much is unpacked at a time.
const PIECE: usize = 256 << 10;

/// How much of a part is kept, to go back in it without unpacking it again.
const KEPT: usize = 32 << 20;

/// How much packed is asked for at a time.
const PACKED: usize = 64 << 10;

/// Some of the file that can be unpacked without the rest.
pub struct Part {
    /// Where it is in the file, and how long.
    pub from: u64,
    pub long: u64,
    /// Where what's in it is in all there is, and how long that is.
    pub at: u64,
    pub makes: u64,
    /// What else its view needs to unpack it, if anything.
    #[allow(dead_code)]
    pub with: u64,
}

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

/// The file from one place to another.
pub fn stretch(at: u64, end: u64) -> impl Read + 'static {
    BufReader::with_capacity(PACKED, Stretch { at, end: end.max(at) })
}

/// This many bytes of the file, or none if it ends before that.
pub fn bytes(at: u64, len: usize) -> Option<Vec<u8>> {
    let mut out = vec![0; len];
    // SAFETY: hk writes no more than `len` there
    (unsafe { read(at, out.as_mut_ptr(), len) } == len).then_some(out)
}

fn failed(why: &str) -> ! {
    // SAFETY: hk only reads it
    unsafe { fail(why.as_ptr(), why.len()) }
}

/// What it unpacks next, up to all of `into`; none only at the end.
fn unpack(reader: &mut dyn Read, into: &mut [u8]) -> usize {
    match reader.read(into) {
        Ok(had) => had,
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => failed("cut short"),
        Err(e) => failed(&e.to_string()),
    }
}

/// A part being unpacked.
struct Unpacking {
    number: usize,
    reader: Box<dyn Read>,
    /// What's kept of what's been unpacked, up to where it's got to, and
    /// where that begins in the part.
    kept: Vec<u8>,
    first: u64,
}

impl Unpacking {
    fn done(&self) -> u64 { self.first + self.kept.len() as u64 }

    /// Unpack some more, keeping what's from `at` on. At its end it's made
    /// to say so, as it's only there that its sums are checked.
    fn more(&mut self, part: &Part, at: u64) {
        let step = usize::try_from(part.makes - self.done()).unwrap_or(usize::MAX).min(PIECE);
        if self.kept.len() + step > KEPT {
            let gone = usize::try_from(at - self.first).unwrap_or(usize::MAX).min(KEPT / 2);
            self.kept.drain(..gone);
            self.first += gone as u64;
        }
        let held = self.kept.len();
        self.kept.resize(held + step, 0);
        let had = unpack(&mut *self.reader, &mut self.kept[held..]);
        self.kept.truncate(held + had);
        if had == 0 || self.done() == part.makes && unpack(&mut *self.reader, &mut [0]) != 0 {
            failed("a part of another size than it says");
        }
    }
}

struct State {
    parts: Vec<Part>,
    /// What unpacks it in order, once it's begun, and the last piece.
    whole: Option<Box<dyn Read>>,
    piece: Vec<u8>,
    now: Option<Unpacking>,
}

thread_local! {
    static STATE: RefCell<State> = const { RefCell::new(State { parts: Vec::new(), whole: None, piece: Vec::new(), now: None }) };
}

/// A piece of memory as hk's told it: where it is, in the high 32 bits, and
/// how long, in the low.
fn given(piece: &[u8]) -> u64 { (piece.as_ptr() as u64) << 32 | piece.len() as u64 }

fn all() -> u64 {
    // SAFETY: it only says how long the file is
    unsafe { size() }
}

/// 0 if the file's none this reads, 1 if it's unpacked in order, or 2 if
/// from anywhere.
#[unsafe(no_mangle)]
pub extern "C" fn open() -> u32 {
    let size = all();
    if !crate::begins(size) {
        return 0;
    }
    STATE.with_borrow_mut(|state| {
        state.parts = crate::parts(size).unwrap_or_default();
        if state.parts.len() > 1 { 2 } else { 1 }
    })
}

/// How much is in it, or -1 if it doesn't say.
#[unsafe(no_mangle)]
pub extern "C" fn length() -> u64 {
    STATE.with_borrow(|state| state.parts.last().map(|last| last.at + last.makes))
        .or_else(|| crate::length(all()))
        .unwrap_or(u64::MAX)
}

/// The next piece of what's in it, read in order. None are empty but the
/// one after the last.
#[unsafe(no_mangle)]
pub extern "C" fn next() -> u64 {
    STATE.with_borrow_mut(|state| {
        let reader = state.whole.get_or_insert_with(|| crate::whole(all()));
        state.piece.resize(PIECE, 0);
        let mut held = 0;
        while held < PIECE {
            match unpack(&mut **reader, &mut state.piece[held..]) {
                0 => break,
                had => held += had,
            }
        }
        state.piece.truncate(held);
        given(&state.piece)
    })
}

/// Some of what's in it from `at`, up to `len` bytes of it.
#[unsafe(no_mangle)]
pub extern "C" fn give(at: u64, len: usize) -> u64 {
    STATE.with_borrow_mut(|State { parts, now, .. }| {
        let number = parts.partition_point(|part| part.at + part.makes <= at);
        let Some(part) = parts.get(number) else { failed("past its end") };
        let within = at - part.at;
        if now.as_ref().is_none_or(|now| now.number != number || now.first > within) {
            // What it took is let go of first
            *now = None;
            let kept = Vec::with_capacity(usize::try_from(part.makes).unwrap_or(KEPT).min(KEPT));
            *now = Some(Unpacking { number, reader: crate::part(part), kept, first: 0 });
        }
        let Some(now) = now else { failed("nothing begun") };
        let end = part.makes.min(within + len.min(PIECE) as u64);
        while now.done() < end {
            now.more(part, within);
        }
        let kept = &now.kept[(within - now.first) as usize..];
        given(&kept[..kept.len().min((end - within) as usize)])
    })
}
