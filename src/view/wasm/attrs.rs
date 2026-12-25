//! Programs that say something of a file as it's imported, rather than
//! what's in it: where and when a photo was taken, who sang a song.
//!
//! One says `gives = "attrs"` in its section. It's given the file's bytes
//! as a view is, and `open()` says whether it's a file it reads: 0 if not,
//! or 1. Then `attrs()` gives what it says, as TOML, where and how long in
//! its memory as a view's pieces are: each key a name, under a table of
//! its own (`[exif]` then `taken = ...`, or `exif.taken = ...`), so no
//! program says what hk itself does; each value text, a whole number, or
//! as text, a fraction, a time or true or false. Each becomes the file's
//! attribute `hk.` and its name (`hk.exif.taken`), as what a machine
//! worked out: any that read the same file say the same.

use std::io;
use std::sync::Arc;

use super::{FUEL_AT_FIRST, FUEL_TO_OPEN, Num, Program, Running};
use crate::claim::{Attr, Value};
use crate::view::Bytes;

/// The most it may say of a file, as TOML.
const SAID_MOST: usize = 64 << 10;

impl Program {
    /// Whether it says something of files as they're imported.
    pub fn extracts(&self) -> bool { self.gives == super::Gives::Attrs }

    /// What it says of some bytes, by name, each with `hk.` before it:
    /// nothing if they're none it reads.
    pub fn extract(self: &Arc<Self>, src: &dyn Bytes) -> io::Result<Vec<(String, Value)>> {
        if !self.extracts() {
            return Err(self.wrong("it says nothing of what files are"));
        }
        let mut running = Running::new(self, FUEL_TO_OPEN)?;
        match running.run(self, src, "open", &[])? {
            Some(Num::I32(0)) => return Ok(Vec::new()),
            Some(Num::I32(1)) => {},
            _ => return Err(self.wrong("`open` says neither 0 nor 1")),
        }
        running.fuelled(FUEL_AT_FIRST);
        let given = running.long(self, src, "attrs", &[])?;
        let text = running.at(self, given)?;
        if text.len() > SAID_MOST {
            return Err(self.wrong(&format!("it says more than {SAID_MOST} bytes of a file")));
        }
        let table: toml::Table = std::str::from_utf8(text).ok().and_then(|text| toml::from_str(text).ok())
            .ok_or_else(|| self.wrong("what it says isn't TOML"))?;
        let mut said = Vec::new();
        for (name, value) in table {
            let toml::Value::Table(table) = value else {
                return Err(self.wrong(&format!("{name} is under no table of its own")));
            };
            flat(&format!("{}{name}", Attr::WORKED_OUT), table, &mut said).map_err(|why| self.wrong(&why))?;
        }
        Ok(said)
    }
}

/// What's in a TOML table, as attributes by its names under `under`.
///
/// Each value is text, a whole number, or as text, a fraction, a time or
/// true or false; a table's are under its name in turn. Jobs say what they
/// made of a file this way too.
pub fn flat(under: &str, table: toml::Table, said: &mut Vec<(String, Value)>) -> Result<(), String> {
    for (name, value) in table {
        let name = format!("{under}.{name}");
        let value = match value {
            toml::Value::Table(table) => {
                flat(&name, table, said)?;
                continue;
            },
            toml::Value::String(text) => Value::Text(text),
            toml::Value::Integer(n) => Value::Integer(n.into()),
            toml::Value::Float(n) => Value::Text(n.to_string()),
            toml::Value::Boolean(yes) => Value::Text(yes.to_string()),
            toml::Value::Datetime(at) => Value::Text(at.to_string()),
            toml::Value::Array(_) => return Err(format!("{name} is a list, which an attribute can't be")),
        };
        if !Attr::fits(&name) {
            return Err(format!("{name:?} can't be an attribute's name"));
        }
        said.push((name, value));
    }
    Ok(())
}

#[cfg(test)]
pub mod tests;
