//! Programs that say where a file's cut into leaves as it's imported,
//! rather than what's in it: `hk add -s tar` cuts a tar where each of its
//! files begins and ends, so their leaves are those of the files alone.
//!
//! One says `gives = "cuts"` in its section. It's given the file's bytes
//! as a view is, and `open()` says whether it's a file it cuts: 0 if not,
//! when it's cut by size as any other, or 1. Then each `next()` is the next
//! place to cut, after the last and before the file's end, or -1 when
//! there are no more. Between its cuts the file's cut by size too, from
//! each cut, so no leaf is longer than any other import's.
//!
//! What it says decides CIDs, but only which: the leaves are the file's
//! bytes whatever it says, so a program that's wrong makes leaves that are
//! shared less, never a file that's wrong.

use std::io;
use std::sync::Arc;

use super::{FUEL_AT_FIRST, FUEL_TO_OPEN, Num, Program, Running};
use crate::view::Bytes;

impl Program {
    /// Whether it says where files are cut, rather than what's in them.
    pub fn cuts(&self) -> bool { self.gives == super::Gives::Cuts }

    /// Where it cuts some bytes, or none if they're none it cuts.
    pub fn cut<'a>(self: &Arc<Self>, src: &'a dyn Bytes) -> io::Result<Option<Cuts<'a>>> {
        if !self.cuts() {
            return Err(self.wrong("it's a view, which says nothing of where files are cut"));
        }
        let mut running = Running::new(self, FUEL_TO_OPEN)?;
        match running.run(self, src, "open", &[])? {
            Some(Num::I32(0)) => return Ok(None),
            Some(Num::I32(1)) => {},
            _ => return Err(self.wrong("`open` says neither 0 nor 1")),
        }
        running.fuelled(FUEL_AT_FIRST);
        Ok(Some(Cuts { program: Arc::clone(self), running, src, size: src.size()?, last: 0 }))
    }
}

/// Where a program cuts a file, as it's asked.
pub struct Cuts<'a> {
    program: Arc<Program>,
    running: Running,
    src: &'a dyn Bytes,
    size: u64,
    /// Where it last cut.
    last: u64,
}

impl Cuts<'_> {
    /// The next place to cut, or none after the last.
    pub fn next_cut(&mut self) -> io::Result<Option<u64>> {
        self.running.hasten(&self.program);
        let at = self.running.long(&self.program, self.src, "next", &[])?;
        if at == u64::MAX {
            return Ok(None);
        }
        if at <= self.last || at >= self.size {
            return Err(self.program.wrong(&format!("it cuts at {at}, which isn't after {} and before the end, {}", self.last, self.size)));
        }
        self.last = at;
        Ok(Some(at))
    }
}

#[cfg(test)]
mod tests;
