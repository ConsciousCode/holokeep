//! Where to cut a file by what's in it, not by where: FastCDC (Xia et al.,
//! 2020), as the `fastcdc` crate has it. A cut's made where a hash of the
//! 64 bytes before it has some bits clear, so bytes added or taken away
//! move only the cuts near them, and a file changed in the middle, as a
//! disk image or a database is, shares its other leaves with what it was.
//! Cut by size, every leaf after the change would be another.
//!
//! Leaves are 64 KiB to 1 MiB, some 256 KiB as a rule: smaller than
//! Kubo's 1 MiB, so more are shared, for more blocks. `chunkers/hk.rs` has
//! how this and hk call each other.

#[path = "../../hk.rs"]
mod hk;

use fastcdc::v2020::StreamCDC;
use hk::{Cuts, failed, stretch};

const ABOUT: &str = "interface = 1\ngives = \"cuts\"\nresumes = true\n";

const LEAST: usize = 64 << 10;
const AS_A_RULE: usize = 256 << 10;
const MOST: usize = 1 << 20;

/// Where to cut it: any file's cut.
fn cuts(size: u64) -> Option<Cuts> {
    let chunks = StreamCDC::new(stretch(0, size), LEAST, AS_A_RULE, MOST);
    Some(Box::new(chunks.map(move |chunk| match chunk {
        Ok(chunk) => chunk.offset + chunk.length as u64,
        Err(e) => failed(&e.to_string()),
    }).filter(move |&at| at < size)))
}
