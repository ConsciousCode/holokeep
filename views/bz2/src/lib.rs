//! What's in a file bzip2 packed: one file, as `name.bz2@bz2`.
//!
//! hk runs this with nothing but the file's bytes, had through `size` and
//! `read`. It says what it is in its `hk-view` section, `open` says whether
//! the file's one it reads, and each `next` gives the next piece of what's
//! in it. Between calls all there is of it is its memory, so hk can go back
//! by putting that back as it was. The wiki's "Views" page has the rest.

use std::cell::RefCell;

use bzip2::{Decompress, Error, Status};

#[link(wasm_import_module = "hk")]
unsafe extern "C" {
    /// Up to `len` bytes of the file from `at`, put at `into`: how many,
    /// fewer only at its end.
    fn read(at: u64, into: *mut u8, len: usize) -> usize;
    /// End here, saying why.
    fn fail(text: *const u8, len: usize) -> !;
}

/// What hk reads before running any of this.
const ABOUT: &str = "interface = 1\ngives = \"file\"\nresumes = true\nbegins = [{ at = 0, hex = \"425a68\" }]\n";

#[used]
#[unsafe(link_section = "hk-view")]
static SECTION: [u8; ABOUT.len()] = {
    let mut out = [0; ABOUT.len()];
    let mut at = 0;
    while at < out.len() {
        out[at] = ABOUT.as_bytes()[at];
        at += 1;
    }
    out
};

const PACKED: usize = 64 << 10;
const PIECE: usize = 256 << 10;

/// How far it's got. A file may be several runs, one after another, as
/// `cat` and `pbzip2` make them.
struct Unpacking {
    run: Option<Decompress>,
    /// Where the next of the file to read is.
    at: u64,
    packed: Vec<u8>,
    used: usize,
    piece: Vec<u8>,
}

thread_local! {
    static STATE: RefCell<Unpacking> = const {
        RefCell::new(Unpacking { run: None, at: 0, packed: Vec::new(), used: 0, piece: Vec::new() })
    };
}

fn had(at: u64, into: &mut [u8]) -> usize {
    // SAFETY: hk writes no more than `len` there
    unsafe { read(at, into.as_mut_ptr(), into.len()) }
}

fn failed(why: &str) -> ! {
    // SAFETY: hk only reads it
    unsafe { fail(why.as_ptr(), why.len()) }
}

/// Whether a run begins so: its size of block, then a block, or the end of
/// one that's empty.
fn begins(start: &[u8]) -> bool {
    start.len() >= 10
        && start.starts_with(b"BZh")
        && (b'1'..=b'9').contains(&start[3])
        && (start[4..10] == *b"\x31\x41\x59\x26\x53\x59" || start[4..10] == *b"\x17\x72\x45\x38\x50\x90")
}

impl Unpacking {
    /// Have at least `least` packed bytes at hand, unless it ends first.
    fn fill(&mut self, least: usize) {
        if self.packed.len() - self.used >= least {
            return;
        }
        self.packed.drain(..self.used);
        self.used = 0;
        let held = self.packed.len();
        self.packed.resize(PACKED, 0);
        let read = had(self.at, &mut self.packed[held..]);
        self.at += read as u64;
        self.packed.truncate(held + read);
    }

    fn next(&mut self) {
        self.piece.clear();
        self.piece.reserve_exact(PIECE);
        while self.piece.len() < PIECE {
            if self.run.is_none() {
                self.fill(10);
                // What's after the last run is ignored, as bzip2 does
                if !begins(&self.packed[self.used..]) {
                    return;
                }
                self.run = Some(Decompress::new(false));
            }
            self.fill(1);
            let Some(run) = &mut self.run else { return };
            let (before_in, before_out) = (run.total_in(), run.total_out());
            let status = run.decompress_vec(&self.packed[self.used..], &mut self.piece);
            let (took, gave) = (run.total_in() - before_in, run.total_out() - before_out);
            self.used += took as usize;
            match status {
                Ok(Status::StreamEnd) => self.run = None,
                Ok(_) if took == 0 && gave == 0 => failed("bzip2 cut short"),
                Ok(_) => {},
                Err(Error::Data | Error::DataMagic) => failed("bzip2 that isn't what its sums say"),
                Err(_) => failed("bytes bzip2 can't unpack"),
            }
        }
    }
}

/// Whether the file's one this reads: 1 if so, or 0.
#[unsafe(no_mangle)]
pub extern "C" fn open() -> u32 {
    let mut start = [0; 10];
    let read = had(0, &mut start);
    begins(&start[..read]).into()
}

/// The next piece of what's in it: where it is, in the high 32 bits, and
/// how long, in the low. None are empty but the one after the last.
#[unsafe(no_mangle)]
pub extern "C" fn next() -> u64 {
    STATE.with_borrow_mut(|state| {
        state.next();
        (state.piece.as_ptr() as u64) << 32 | state.piece.len() as u64
    })
}
