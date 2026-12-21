//! Where to cut a tar: at the start and end of each file's bytes in it, so
//! they're leaves of their own, the same leaves as the file imported alone.
//! A tar and the files it holds are then mostly the same blocks.
//!
//! A tar is a header of 512 bytes before each file, its bytes, then zeros
//! to the next 512. Files smaller than `SMALLEST` aren't cut around, as a
//! block of their own would cost more than sharing it saves; between the
//! cuts, hk cuts by size. `chunkers/hk.rs` has how this and hk call each
//! other.

#[path = "../../hk.rs"]
mod hk;

use hk::{Cuts, bytes, in_order};

const ABOUT: &str = "interface = 1\ngives = \"cuts\"\nresumes = true\n";

const BLOCK: u64 = 512;

/// The least a file's bytes may be to be cut around.
const SMALLEST: u64 = 16 << 10;

/// Where to cut it, if it's a tar: none if its first header isn't one.
fn cuts(size: u64) -> Option<Cuts> {
    let mut places = Vec::new();
    let mut at = 0;
    while at + BLOCK <= size {
        let header = bytes(at, BLOCK as usize)?;
        if header.iter().all(|&byte| byte == 0) {
            break;
        }
        if !summed(&header) {
            // Not a tar at all, or past its end something else
            if at == 0 {
                return None;
            }
            break;
        }
        let long = length(header.get(124..136)?)?;
        let start = at + BLOCK;
        // Only a file's, or a hard link's, header is followed by its bytes
        // that are worth cutting around: others hold names and attributes
        if matches!(header.get(156), Some(b'0' | b'\0' | b'7')) && long >= SMALLEST {
            places.extend([at, start, start + long]);
        }
        at = start.checked_add(long.div_ceil(BLOCK) * BLOCK)?;
    }
    (at > 0).then(|| in_order(places, size))
}

/// Whether a header's sum is as it says.
fn summed(header: &[u8]) -> bool {
    let Some(said) = header.get(148..156).and_then(octal) else {
        return false;
    };
    let sum: u64 = header.iter().enumerate().map(|(at, &byte)| if (148..156).contains(&at) { u64::from(b' ') } else { u64::from(byte) }).sum();
    sum == said
}

/// A size as a header says it: octal, or for one too big for that, a
/// number in binary after a byte with its top bit set.
fn length(field: &[u8]) -> Option<u64> {
    match field.first() {
        Some(&first) if first & 0x80 != 0 => {
            let rest = field.get(1..)?;
            (rest.len() <= 11 && rest.iter().take(rest.len().saturating_sub(8)).all(|&byte| byte == 0))
                .then(|| rest.iter().fold(0u64, |n, &byte| n << 8 | u64::from(byte)))
        },
        _ => octal(field),
    }
}

/// An octal number, ended by a space or a zero, perhaps after spaces.
fn octal(field: &[u8]) -> Option<u64> {
    let digits: Vec<u8> = field.iter().copied().skip_while(|&byte| byte == b' ').take_while(|&byte| byte != b' ' && byte != 0).collect();
    if digits.is_empty() {
        return Some(0);
    }
    digits.iter().try_fold(0u64, |n, &digit| (b'0'..=b'7').contains(&digit).then(|| n * 8 + u64::from(digit - b'0')))
}
