//! Views that are WASM programs, rather than part of `hk`.
//!
//! A program is given a file's bytes, and nothing else: no clock, network,
//! path or CID. Where it wants some, it stops, they're read out here, and
//! it's gone on with, so it never waits on a block, nor knows there are
//! any. What it may use is bounded: its memory, and how much it runs, which
//! grows with what it reads, so one that never ends is stopped. Any of it
//! going wrong is an error, never a shorter file.
//!
//! One's interpreted (`interpreted`) until it's been compiled (`compiled`),
//! which is begun in the background as it's loaded, so a short read never
//! waits for that, and a long one isn't slow for long. All there is of
//! most between calls is their memory, so one can go on in the other
//! part way through a file. Nothing else here knows which it is.
//!
//! The interface, which the wiki's "Views" page says more of:
//!
//! - A custom section, `hk-view`, says what it is, as TOML (see `About`).
//! - `hk.size()` is how long the file is, `hk.read(at, into, len)` puts
//!   some of it in memory, and `hk.fail(text, len)` ends it, saying why.
//! - It exports `memory`, and `open()`, called first whenever it's started:
//!   0 if the file's none it reads, or else how what it gives is read.
//! - A file read in order is had by `next()`, its next piece, and one read
//!   from anywhere by `length()` and `give(at, len)`. Each piece is where it
//!   is in memory, in the high 32 bits, and how long, in the low. One read
//!   in order may have `length()` too, so it needn't all be made to know.
//! - One that gives a tree has `list()`, the next of its entries (see
//!   `entry`), each with a number by which `pick(id)` says which file's to
//!   be read. What's made of the list, and of its names, is `Tree`'s to say.
//!
//! A program may say where a file's cut into leaves as it's imported,
//! rather than what's in it: see `cuts`; or what's said of it, as its
//! attributes: see `attrs`.

use std::fmt;
use std::io;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

use super::pieces::{InOrder, PIECE, Reading};
use super::tree::{self, Member, Tree, path};
use super::{Bytes, Fields, Opened, Way, invalid};
use crate::dag::len64;
use crate::model::Link;
use crate::unixfs::Meta;

mod attrs;
pub use attrs::flat as flat_attrs;
#[cfg(test)]
pub use attrs::tests as attrs_tests;
mod compiled;
mod cuts;
mod interpreted;

use compiled::Compiled;
pub use compiled::cache;
#[cfg(feature = "compile")]
pub use compiled::compiled_by;
pub use cuts::Cuts;

/// The section saying what it is.
const SECTION: &str = "hk-view";

/// The longest program, and the longest its section may be.
pub const PROGRAM_MOST: u64 = 16 << 20;
const SECTION_MOST: usize = 16 << 10;

/// The furthest into a file that how it begins may be told.
const BEGINS_MOST: usize = 64 << 10;

/// The most memory one may have.
const MEMORY_MOST: usize = 128 << 20;

/// How much one may run, in wasmi's fuel: to say whether it reads a file,
/// to list what's in it or begin a file, and for each byte it reads; and
/// for each read of a file that's read from anywhere. A loop of
/// nothing gets through some 3 billion a second (on ender), so that's a
/// tenth of a second, 23 seconds, and 1.4 a read. Unpacking bzip2 takes some 10,000 a
/// byte, or 17 a byte of zeros it gives, which are packed in nearly none.
const FUEL_TO_OPEN: u64 = 1 << 28;
const FUEL_AT_FIRST: u64 = 64 << 30;
const FUEL_A_BYTE: u64 = 64 << 10;
const FUEL_A_READ: u64 = 4 << 30;

/// The longest reason one may give for failing.
const REASON_MOST: usize = 200;

/// A number given to a function of a program, or by it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Num {
    I32(u32),
    I64(u64),
}

/// What a program stops for while it's run.
trait Asks {
    /// Up to this many bytes of the file from a place, and how much longer it
    /// may run for them.
    fn read(&mut self, at: u64, len: usize) -> io::Result<(Vec<u8>, u64)>;
    fn size(&mut self) -> io::Result<u64>;
}

/// Why a program ended other than by finishing.
#[derive(Debug)]
enum Ended {
    /// The file couldn't be read.
    Unread(io::Error),
    /// It ran for as long as it may.
    TooLong,
    /// It asked for bytes to go in memory it hasn't got.
    NoRoom,
    /// It said why itself.
    Failed(String),
    /// Anything else, as the engine says it.
    Wrong(String),
}

/// A program being run, interpreted or compiled.
trait Machine: Send {
    fn has(&mut self, name: &str) -> bool;

    /// Call a function of it, seeing to what it stops for.
    fn call(&mut self, name: &str, with: &[Num], asks: &mut dyn Asks) -> Result<Option<Num>, Ended>;

    fn memory(&self) -> &[u8];

    /// Make its memory this.
    fn remember(&mut self, memory: &[u8]) -> Result<(), String>;

    /// How much longer it may run.
    fn fuel(&self) -> u64;

    fn set_fuel(&mut self, fuel: u64);
}

/// The text a program gives as why it failed, from its memory.
fn reason(memory: Option<&[u8]>, text: u32, len: u32) -> String {
    let said = || {
        let from = memory?.get(usize::try_from(text).ok()?..)?;
        let text = from.get(..usize::try_from(len).ok()?.min(REASON_MOST))?;
        Some(String::from_utf8_lossy(text).replace(char::is_control, "?"))
    };
    said().unwrap_or_else(|| "a view failed".to_owned())
}

/// What's left to run by once this many bytes are read, which it pays for,
/// and is given more for.
const fn refuelled(fuel: u64, read: u64, more: u64) -> u64 { fuel.saturating_sub(read).saturating_add(more) }

/// What a program's section says.
#[derive(serde::Deserialize)]
struct About {
    /// Which interface it's made to.
    interface: u64,
    gives: Gives,
    /// Whether all there is of it between calls is its memory, so it can be
    /// gone back to by putting that back.
    #[serde(default)]
    resumes: bool,
    /// What files it reads have in them, any of these.
    #[serde(default)]
    begins: Vec<Begins>,
}

/// What a program gives. Any other is for a newer `hk`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
enum Gives {
    /// One file.
    File,
    /// Files and directories.
    Tree,
    /// Where to cut a file into leaves, as it's imported: no view.
    Cuts,
    /// What's said of a file, as it's imported: no view.
    Attrs,
    #[serde(other)]
    Newer,
}

#[derive(serde::Deserialize)]
struct Begins {
    at: usize,
    hex: String,
}

/// A view that's a WASM program.
pub struct Program {
    cid: Link,
    /// Its CID, as text.
    name: String,
    module: wasmi::Module,
    compiled: Arc<Compiled>,
    gives: Gives,
    resumes: bool,
    begins: Vec<(usize, Vec<u8>)>,
}

impl fmt::Debug for Program {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.write_str(&self.name) }
}

impl PartialEq for Program {
    fn eq(&self, other: &Self) -> bool { self.cid == other.cid }
}

impl Eq for Program {}

impl Program {
    /// A program, if these bytes are one this build can run.
    ///
    /// What it's compiled to is kept in `kept`, if there's such a place.
    pub fn load(cid: Link, bytes: &[u8], kept: Option<&Path>) -> io::Result<Self> {
        let name = cid.to_string();
        let cant = |why: &str| invalid(format!("{name} isn't a view that can be run: {why}"));
        let module = interpreted::module(bytes).map_err(|e| cant(&e))?;
        let about = module.custom_sections()
            .find(|section| section.name() == SECTION)
            .ok_or_else(|| cant("it has no `hk-view` section"))?
            .data().to_vec();
        let about = std::str::from_utf8(&about).ok().filter(|about| about.len() <= SECTION_MOST).ok_or_else(|| cant("its `hk-view` section isn't text, or is too long"))?;
        let about: About = toml::from_str(about).map_err(|e| cant(&e.to_string()))?;
        if about.interface != 1 || about.gives == Gives::Newer {
            return Err(cant("it's made for a newer hk"));
        }
        let begins = about.begins.into_iter().map(|begins| {
            let bytes = multibase::Base::Base16Lower.decode(begins.hex.to_ascii_lowercase()).ok()?;
            (!bytes.is_empty() && begins.at.saturating_add(bytes.len()) <= BEGINS_MOST).then_some((begins.at, bytes))
        }).collect::<Option<_>>().ok_or_else(|| cant("what it begins with is no hex, or too far in"))?;
        let compiled = Compiled::new(&name, bytes, kept);
        Ok(Self { cid, name, module, compiled, gives: about.gives, resumes: about.resumes, begins })
    }

    /// Its CID, as text: what it's known by in links and keys.
    pub fn name(&self) -> &str { &self.name }

    pub const fn cid(&self) -> &Link { &self.cid }

    /// What files it reads have in them, any of these, and where.
    pub fn begins(&self) -> &[(usize, Vec<u8>)] { &self.begins }

    /// Whether it gives one file, rather than a tree of them.
    pub fn is_file(&self) -> bool { self.gives == Gives::File }

    /// Whether it's a view, giving files, rather than saying something of
    /// them as they're imported.
    pub const fn shows(&self) -> bool { matches!(self.gives, Gives::File | Gives::Tree) }

    /// What it finds in some bytes, or none if they aren't what it reads.
    pub fn open(self: &Arc<Self>, src: &dyn Bytes) -> io::Result<Option<Opened>> {
        if !self.shows() {
            return Err(self.wrong("it says something of files as they're imported, and shows nothing"));
        }
        let mut running = Running::new(self, FUEL_TO_OPEN)?;
        let Some(way) = running.open(self, src)? else {
            return Ok(None);
        };
        Ok(Some(if self.is_file() { Opened::File(Meta::default(), way) } else { Opened::Tree(self.listed(running, src)?) }))
    }

    /// All it lists, as a tree.
    fn listed(self: &Arc<Self>, mut running: Running, src: &dyn Bytes) -> io::Result<Tree> {
        running.fuelled(FUEL_AT_FIRST);
        let mut tree = Tree::default();
        loop {
            let given = running.long(self, src, "list", &[])?;
            let mut entries = Fields(running.at(self, given)?);
            if entries.0.is_empty() {
                return Ok(tree);
            }
            while !entries.0.is_empty() {
                let (name, member) = self.entry(&mut entries).ok_or_else(|| invalid(format!("view {} lists what can't be read", self.name)))?;
                if let Some(path) = path(name) {
                    tree.put(&path, member)?;
                }
            }
        }
    }

    /// One entry of a list, its numbers little-endian: what it is (`f`, `d`
    /// or `l`, a symlink, whose target is its contents), how it's read, its
    /// mode (or 0xffff), its mtime's nanoseconds (or 0xffffffff, for none)
    /// and seconds, its size, its number, and how long its path is, then
    /// that.
    fn entry<'a>(self: &Arc<Self>, fields: &mut Fields<'a>) -> Option<(&'a [u8], Member)> {
        let [what, way] = fields.array()?;
        let (mode, nanos) = (fields.u16()?, fields.u32()?);
        let (seconds, size, id) = (fields.u64()?.cast_signed(), fields.u64()?, fields.u64()?);
        let name = fields.u32()?;
        let name = fields.take(usize::try_from(name).ok()?)?;
        let dir = what == b'd';
        if !dir && !matches!(what, b'f' | b'l') {
            return None;
        }
        let way = if dir { Way::InOrder } else { way_of(way.into())? };
        let meta = Meta {
            mode: (mode != u16::MAX && !dir).then_some(u32::from(mode & 0o777)),
            mtime: (nanos < 1_000_000_000).then_some((seconds, nanos)),
        };
        let kept = tree::Kept::Ran(Asked { program: Arc::clone(self), way, member: Some((id, size)) });
        Some((name, Member { size: if dir { 0 } else { size }, meta, symlink: what == b'l', dir, kept }))
    }

    fn wrong(&self, why: &str) -> io::Error {
        invalid(format!("view {}: {why}", self.name))
    }
}

/// How a program says what it gives is read.
const fn way_of(said: u32) -> Option<Way> {
    match said {
        1 => Some(Way::InOrder),
        2 => Some(Way::Anywhere),
        _ => None,
    }
}

/// A file of those a program gives.
#[derive(Debug, Clone)]
pub struct Asked {
    program: Arc<Program>,
    way: Way,
    /// Of a tree, its number there, and its size.
    member: Option<(u64, u64)>,
}

impl Asked {
    /// The one file it gives.
    pub fn file(program: &Arc<Program>, way: Way) -> Self { Self { program: Arc::clone(program), way, member: None } }

    /// That it isn't as long as it's said to be, if it isn't.
    fn check(&self, made: u64, ended: bool) -> io::Result<()> {
        match self.member {
            Some((_, size)) if made > size || ended && made < size => Err(invalid(format!("view {} gives a file of another size than it lists", self.program.name))),
            _ => Ok(()),
        }
    }
}

/// A program part way through giving what's in some bytes.
pub struct Running {
    machine: Box<dyn Machine>,
    compiled: bool,
    resumes: bool,
    /// How far into the file it's read, since it was last let run on.
    read: u64,
    /// What it's given that's yet to be made a piece of.
    given: Vec<u8>,
    made: u64,
}

/// What's kept of one, to go on from.
pub struct Kept {
    memory: Vec<u8>,
    fuel: u64,
    read: u64,
    given: Vec<u8>,
    made: u64,
}

/// The file a program's of, as it's read while it runs.
struct Reads<'a> {
    src: &'a dyn Bytes,
    /// How far into it it's read.
    furthest: &'a mut u64,
}

impl Asks for Reads<'_> {
    fn read(&mut self, at: u64, len: usize) -> io::Result<(Vec<u8>, u64)> {
        let bytes = self.src.read_at(at, len)?;
        let to = at.saturating_add(len64(&bytes));
        // What it reads again gives it no longer
        let fresh = to.saturating_sub(*self.furthest).min(len64(&bytes));
        *self.furthest = to.max(*self.furthest);
        Ok((bytes, fresh.saturating_mul(FUEL_A_BYTE)))
    }

    fn size(&mut self) -> io::Result<u64> { self.src.size() }
}

impl Running {
    fn new(program: &Program, fuel: u64) -> io::Result<Self> {
        let (machine, compiled): (Box<dyn Machine>, _) = match program.compiled.machine(fuel) {
            Some(machine) => (machine, true),
            None => (Box::new(interpreted::Machine::new(&program.module, fuel).map_err(|e| program.wrong(&e))?), false),
        };
        Ok(Self { machine, compiled, resumes: program.resumes, read: 0, given: Vec::new(), made: 0 })
    }

    /// Let it run for this long, and for what it reads from now, read
    /// before or not.
    fn fuelled(&mut self, fuel: u64) {
        self.read = 0;
        self.machine.set_fuel(fuel);
    }

    /// Whether the file's one it reads, and how what it gives is read.
    fn open(&mut self, program: &Program, src: &dyn Bytes) -> io::Result<Option<Way>> {
        match self.run(program, src, "open", &[])? {
            Some(Num::I32(0)) => Ok(None),
            Some(Num::I32(said)) if let Some(way) = way_of(said) => Ok(Some(way)),
            _ => Err(invalid(format!("view {} says what it reads in no way known", program.name))),
        }
    }

    /// One that's ready to give a file.
    fn ready(of: &Asked, src: &dyn Bytes) -> io::Result<Self> {
        let program = &of.program;
        let mut running = Self::new(program, FUEL_TO_OPEN)?;
        running.open(program, src)?.ok_or_else(|| invalid(format!("not something {} can open", program.name)))?;
        if let Some((id, _)) = of.member {
            running.fuelled(FUEL_A_READ);
            running.run(program, src, "pick", &[Num::I64(id)])?;
        }
        running.fuelled(FUEL_AT_FIRST);
        Ok(running)
    }

    /// Go on compiled from here, if it's been compiled since it was begun,
    /// and can be gone on with by its memory alone.
    fn hasten(&mut self, program: &Program) {
        if self.resumes
            && !self.compiled
            && let Some(mut machine) = program.compiled.machine(self.machine.fuel())
            && machine.remember(self.machine.memory()).is_ok()
        {
            self.machine = machine;
            self.compiled = true;
        }
    }

    /// A piece of its memory it says is something, by where and how long.
    fn at(&self, program: &Program, given: u64) -> io::Result<&[u8]> {
        let (at, len) = (usize::try_from(given >> 32).unwrap_or(usize::MAX), usize::try_from(given & u64::from(u32::MAX)).unwrap_or(usize::MAX));
        if len == 0 {
            return Ok(&[]);
        }
        self.machine.memory().get(at..).and_then(|from| from.get(..len))
            .ok_or_else(|| invalid(format!("view {} gives memory it hasn't got", program.name)))
    }

    /// Call a function of it, reading what it stops for.
    fn run(&mut self, program: &Program, src: &dyn Bytes, name: &str, with: &[Num]) -> io::Result<Option<Num>> {
        let mut reads = Reads { src, furthest: &mut self.read };
        self.machine.call(name, with, &mut reads).map_err(|ended| match ended {
            Ended::Unread(e) => e,
            Ended::TooLong => invalid(format!("view {} ran for too long", program.name)),
            Ended::NoRoom => invalid(format!("view {} reads into memory it hasn't got", program.name)),
            Ended::Failed(why) => invalid(why),
            Ended::Wrong(why) => program.wrong(&why),
        })
    }

    /// Call one that gives a long number.
    fn long(&mut self, program: &Program, src: &dyn Bytes, name: &str, with: &[Num]) -> io::Result<u64> {
        match self.run(program, src, name, with)? {
            Some(Num::I64(number)) => Ok(number),
            _ => Err(program.wrong(&format!("{name} doesn't give an i64"))),
        }
    }
}

impl InOrder for Running {
    type Of = Asked;
    type Kept = Kept;

    fn start(src: &dyn Bytes, of: &Asked) -> io::Result<Self> { Self::ready(of, src) }

    fn made(&self) -> u64 { self.made }

    fn piece(&mut self, src: &dyn Bytes, of: &Asked) -> io::Result<(Vec<u8>, bool)> {
        let program = &of.program;
        self.hasten(program);
        let mut ended = false;
        while self.given.len() < PIECE {
            let given = self.long(program, src, "next", &[])?;
            let piece = self.at(program, given)?.to_vec();
            if piece.is_empty() {
                ended = true;
                break;
            }
            self.given.extend_from_slice(&piece);
        }
        let rest = self.given.split_off(self.given.len().min(PIECE));
        let piece = std::mem::replace(&mut self.given, rest);
        self.made = self.made.saturating_add(len64(&piece));
        of.check(self.made, ended)?;
        Ok((piece, ended))
    }

    fn keep(&self) -> Option<Kept> {
        self.resumes.then(|| Kept {
            memory: self.machine.memory().to_vec(),
            fuel: self.machine.fuel(),
            read: self.read,
            given: self.given.clone(),
            made: self.made,
        })
    }

    fn go_on(kept: &Kept, of: &Asked) -> io::Result<Self> {
        let program = &of.program;
        let mut running = Self::new(program, kept.fuel)?;
        running.machine.remember(&kept.memory).map_err(|e| program.wrong(&e))?;
        Ok(Self { read: kept.read, given: kept.given.clone(), made: kept.made, ..running })
    }

    fn held(&self) -> usize { self.machine.memory().len().saturating_add(self.given.len()) }
}

/// A program kept ready to give any part of a file, unless the last read
/// stopped part way, as at a block that isn't here.
#[derive(Default)]
pub struct Anywhere(Mutex<Option<Running>>);

impl Anywhere {
    /// Call it, started if it isn't, and let it run for a read.
    fn with<T>(&self, src: &dyn Bytes, of: &Asked, what: impl FnOnce(&mut Running) -> io::Result<T>) -> io::Result<T> {
        let mut kept = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let mut running = match kept.take() {
            Some(running) => running,
            None => Running::ready(of, src)?,
        };
        running.hasten(&of.program);
        running.fuelled(FUEL_A_READ);
        let given = what(&mut running)?;
        *kept = Some(running);
        drop(kept);
        Ok(given)
    }

    fn length(&self, src: &dyn Bytes, of: &Asked) -> io::Result<u64> {
        self.with(src, of, |running| running.long(&of.program, src, "length", &[]))
    }

    /// This many bytes from `offset`, which it has.
    fn read(&self, src: &dyn Bytes, of: &Asked, offset: u64, size: usize) -> io::Result<Vec<u8>> {
        self.with(src, of, |running| {
            let mut out = Vec::new();
            while out.len() < size {
                let left = size.saturating_sub(out.len());
                let with = [Num::I64(offset.saturating_add(len64(&out))), Num::I32(u32::try_from(left).unwrap_or(u32::MAX))];
                let given = running.long(&of.program, src, "give", &with)?;
                let part = running.at(&of.program, given)?;
                if part.is_empty() || part.len() > left {
                    return Err(invalid(format!("view {} gives {} bytes where it has {left}", of.program.name, part.len())));
                }
                out.extend_from_slice(part);
            }
            Ok(out)
        })
    }

    pub fn held(&self) -> usize {
        self.0.try_lock().map_or(0, |kept| kept.as_ref().map_or(0, InOrder::held))
    }
}

/// What a program gives of some bytes.
pub struct Contents<'a> {
    pub src: Box<dyn Bytes + 'a>,
    pub of: Asked,
    pub reading: Arc<Reading>,
}

impl Contents<'_> {
    /// How long a program says the one file it makes in order is, if it
    /// says.
    fn said(&self) -> io::Result<Option<u64>> {
        if let Some(&said) = self.reading.says.get() {
            return Ok(said);
        }
        let program = &self.of.program;
        let mut running = Running::ready(&self.of, &*self.src)?;
        let said = if running.machine.has("length") { Some(running.long(program, &*self.src, "length", &[])?) } else { None };
        let said = said.filter(|&said| said != u64::MAX);
        Ok(*self.reading.says.get_or_init(|| said))
    }
}

impl Bytes for Contents<'_> {
    fn size(&self) -> io::Result<u64> {
        match (self.of.member, self.of.way) {
            (Some((_, size)), _) => Ok(size),
            (None, Way::InOrder) => self.said()?.map_or_else(|| self.reading.ran.size(&*self.src, &self.of), Ok),
            (None, Way::Anywhere) => self.reading.anywhere.length(&*self.src, &self.of),
        }
    }

    fn read_at(&self, offset: u64, size: usize) -> io::Result<Vec<u8>> {
        if self.of.way == Way::InOrder {
            // What one file's said to be counts only if it's been asked, as
            // saying so may take reading all it's made from
            let ran = &self.reading.ran;
            return self.of.member.map(|(_, long)| long).or_else(|| self.reading.says.get().copied().flatten()).map_or_else(
                || ran.read_at(&*self.src, &self.of, offset, size),
                |long| ran.read_of(&*self.src, &self.of, (offset, size), long),
            );
        }
        let left = usize::try_from(self.size()?.saturating_sub(offset)).unwrap_or(usize::MAX).min(size);
        if left == 0 { Ok(Vec::new()) } else { self.reading.anywhere.read(&*self.src, &self.of, offset, left) }
    }
}

#[cfg(test)]
pub mod tests;
