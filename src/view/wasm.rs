//! Views that are WASM programs, rather than part of `hk`.
//!
//! A program is given a file's bytes, and nothing else: no clock, network,
//! path or CID. Where it wants some, it stops, they're read out here, and
//! it's gone on with, so it never waits on a block, nor knows there are
//! any. What it may use is bounded: its memory, and how much it runs, which
//! grows with what it reads, so one that never ends is stopped. Any of it
//! going wrong is an error, never a shorter file.
//!
//! This is all that knows there's an engine, `wasmi`, which interprets. One
//! that compiles would be another way to `run` here.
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

use std::fmt;
use std::io;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use wasmi::{Caller, Config, EnforcedLimits, Engine, Error, Instance, Linker, Memory, Module, Store, StoreLimits, StoreLimitsBuilder, TypedFunc, TypedResumableCall, Val, WasmParams, WasmResults};

use super::pieces::{InOrder, PIECE, Reading};
use super::tree::{self, Member, Tree, path};
use super::{Bytes, Fields, Opened, Way, invalid};
use crate::dag::len64;
use crate::model::Link;
use crate::unixfs::Meta;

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

static ENGINE: LazyLock<Engine> = LazyLock::new(|| {
    let mut config = Config::default();
    config.consume_fuel(true).allow_start_fn(false).enforced_limits(EnforcedLimits::strict());
    Engine::new(&config)
});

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
    module: Module,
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

/// What a program stops for.
#[derive(Debug)]
enum Wants {
    Read { at: u64, into: u32, len: u32 },
    Size,
    Fail(String),
}

impl fmt::Display for Wants {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { write!(f, "{self:?}") }
}

impl wasmi::errors::HostError for Wants {}

impl Program {
    /// A program, if these bytes are one this build can run.
    pub fn load(cid: Link, bytes: &[u8]) -> io::Result<Self> {
        let name = cid.to_string();
        let cant = |why: &str| invalid(format!("{name} isn't a view that can be run: {why}"));
        let module = Module::new(&ENGINE, bytes).map_err(|e| cant(&e.to_string()))?;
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
        Ok(Self { cid, name, module, gives: about.gives, resumes: about.resumes, begins })
    }

    /// Its CID, as text: what it's known by in links and keys.
    pub fn name(&self) -> &str { &self.name }

    pub const fn cid(&self) -> &Link { &self.cid }

    /// What files it reads have in them, any of these, and where.
    pub fn begins(&self) -> &[(usize, Vec<u8>)] { &self.begins }

    /// Whether it gives one file, rather than a tree of them.
    pub fn is_file(&self) -> bool { self.gives == Gives::File }

    /// What it finds in some bytes, or none if they aren't what it reads.
    pub fn open(self: &Arc<Self>, src: &dyn Bytes) -> io::Result<Option<Opened>> {
        let mut running = Running::new(self, FUEL_TO_OPEN)?;
        let Some(way) = running.open(self, src)? else {
            return Ok(None);
        };
        Ok(Some(if self.is_file() { Opened::File(Meta::default(), way) } else { Opened::Tree(self.listed(running, src)?) }))
    }

    /// All it lists, as a tree.
    fn listed(self: &Arc<Self>, mut running: Running, src: &dyn Bytes) -> io::Result<Tree> {
        let list = running.export::<(), u64>(self, "list")?;
        running.fuelled(self, FUEL_AT_FIRST)?;
        let mut tree = Tree::default();
        loop {
            let given = running.run(self, src, list, ())?;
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

    fn wrong(&self, e: &Error) -> io::Error {
        invalid(format!("view {}: {e}", self.name))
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
    store: Store<StoreLimits>,
    instance: Instance,
    memory: Memory,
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

impl Running {
    fn new(program: &Program, fuel: u64) -> io::Result<Self> {
        let wrong = |e: &Error| program.wrong(e);
        let limits = StoreLimitsBuilder::new().memory_size(MEMORY_MOST).table_elements(1 << 16).instances(1).memories(1).tables(8).build();
        let mut store = Store::new(&ENGINE, limits);
        store.limiter(|limits| limits);
        store.set_fuel(fuel).map_err(|e| wrong(&e))?;
        let instance = linker().and_then(|linker| linker.instantiate_and_start(&mut store, &program.module)).map_err(|e| wrong(&e))?;
        let memory = instance.get_memory(&store, "memory").ok_or_else(|| invalid(format!("view {} has no memory", program.name)))?;
        Ok(Self { store, instance, memory, resumes: program.resumes, read: 0, given: Vec::new(), made: 0 })
    }

    fn export<P: WasmParams, R: WasmResults>(&self, program: &Program, name: &str) -> io::Result<TypedFunc<P, R>> {
        self.instance.get_typed_func(&self.store, name).map_err(|e| program.wrong(&e))
    }

    /// Let it run for this long, and for what it reads from now, read
    /// before or not.
    fn fuelled(&mut self, program: &Program, fuel: u64) -> io::Result<()> {
        self.read = 0;
        self.store.set_fuel(fuel).map_err(|e| program.wrong(&e))
    }

    /// Whether the file's one it reads, and how what it gives is read.
    fn open(&mut self, program: &Program, src: &dyn Bytes) -> io::Result<Option<Way>> {
        let open = self.export::<(), u32>(program, "open")?;
        match self.run(program, src, open, ())? {
            0 => Ok(None),
            said => way_of(said).map(Some).ok_or_else(|| invalid(format!("view {} says what it reads in no way known", program.name))),
        }
    }

    /// One that's ready to give a file.
    fn ready(of: &Asked, src: &dyn Bytes) -> io::Result<Self> {
        let program = &of.program;
        let mut running = Self::new(program, FUEL_TO_OPEN)?;
        running.open(program, src)?.ok_or_else(|| invalid(format!("not something {} can open", program.name)))?;
        if let Some((id, _)) = of.member {
            let pick = running.export::<u64, ()>(program, "pick")?;
            running.fuelled(program, FUEL_A_READ)?;
            running.run(program, src, pick, id)?;
        }
        running.fuelled(program, FUEL_AT_FIRST)?;
        Ok(running)
    }

    /// A piece of its memory it says is something, by where and how long.
    fn at(&self, program: &Program, given: u64) -> io::Result<&[u8]> {
        let (at, len) = (usize::try_from(given >> 32).unwrap_or(usize::MAX), usize::try_from(given & u64::from(u32::MAX)).unwrap_or(usize::MAX));
        if len == 0 {
            return Ok(&[]);
        }
        self.memory.data(&self.store).get(at..).and_then(|from| from.get(..len))
            .ok_or_else(|| invalid(format!("view {} gives memory it hasn't got", program.name)))
    }

    /// Call a function of it, reading what it stops for.
    fn run<P: WasmParams, R: WasmResults>(&mut self, program: &Program, src: &dyn Bytes, func: TypedFunc<P, R>, with: P) -> io::Result<R> {
        let wrong = |e: &Error| program.wrong(e);
        let mut call = func.call_resumable(&mut self.store, with).map_err(|e| wrong(&e))?;
        loop {
            let stopped = match call {
                TypedResumableCall::Finished(result) => return Ok(result),
                TypedResumableCall::OutOfFuel(_) => return Err(invalid(format!("view {} ran for too long", program.name))),
                TypedResumableCall::HostTrap(stopped) => stopped,
            };
            let answer = match stopped.host_error().downcast_ref::<Wants>() {
                Some(&Wants::Read { at, into, len }) => Val::I32(self.put(program, src, (at, into, len))?.cast_signed()),
                Some(Wants::Size) => Val::I64(src.size()?.cast_signed()),
                Some(Wants::Fail(why)) => return Err(invalid(why.clone())),
                None => return Err(wrong(stopped.host_error())),
            };
            call = stopped.resume(&mut self.store, &[answer]).map_err(|e| wrong(&e))?;
        }
    }

    /// Put some of the file in its memory, saying how much, and let it run
    /// for longer by what it hadn't read.
    fn put(&mut self, program: &Program, src: &dyn Bytes, (at, into, len): (u64, u32, u32)) -> io::Result<u32> {
        let bad = || invalid(format!("view {} reads into memory it hasn't got", program.name));
        let (into, len) = (usize::try_from(into).map_err(|_| bad())?, usize::try_from(len).map_err(|_| bad())?);
        let end = into.checked_add(len).ok_or_else(bad)?;
        if end > self.memory.data_size(&self.store) {
            return Err(bad());
        }
        let bytes = src.read_at(at, len)?;
        self.memory.write(&mut self.store, into, &bytes).map_err(|_| bad())?;
        let (count, to) = (len64(&bytes), at.saturating_add(len64(&bytes)));
        let fresh = to.saturating_sub(self.read).min(count);
        self.read = self.read.max(to);
        // What it reads again, it pays for
        let fuel = self.store.get_fuel().unwrap_or_default().saturating_sub(count).saturating_add(fresh.saturating_mul(FUEL_A_BYTE));
        self.store.set_fuel(fuel).map_err(|e| program.wrong(&e))?;
        u32::try_from(count).map_err(|_| bad())
    }
}

/// What a program's given to call. Each stops it, for what it wants to be
/// seen to out here, where the file is.
fn linker() -> Result<Linker<StoreLimits>, Error> {
    let mut linker = Linker::new(&ENGINE);
    linker.func_wrap("hk", "read", |at: u64, into: u32, len: u32| -> Result<u32, Error> { Err(Error::host(Wants::Read { at, into, len })) })?;
    linker.func_wrap("hk", "size", || -> Result<u64, Error> { Err(Error::host(Wants::Size)) })?;
    linker.func_wrap("hk", "fail", |caller: Caller<'_, StoreLimits>, text: u32, len: u32| -> Result<(), Error> {
        let memory = caller.get_export("memory").and_then(wasmi::Extern::into_memory);
        let why = memory.and_then(|memory| {
            let from = memory.data(&caller).get(usize::try_from(text).ok()?..)?;
            let text = from.get(..usize::try_from(len).ok()?.min(REASON_MOST))?;
            Some(String::from_utf8_lossy(text).replace(char::is_control, "?"))
        });
        Err(Error::host(Wants::Fail(why.unwrap_or_else(|| "a view failed".to_owned()))))
    })?;
    Ok(linker)
}

impl InOrder for Running {
    type Of = Asked;
    type Kept = Kept;

    fn start(src: &dyn Bytes, of: &Asked) -> io::Result<Self> { Self::ready(of, src) }

    fn made(&self) -> u64 { self.made }

    fn piece(&mut self, src: &dyn Bytes, of: &Asked) -> io::Result<(Vec<u8>, bool)> {
        let program = &of.program;
        let next = self.export::<(), u64>(program, "next")?;
        let mut ended = false;
        while self.given.len() < PIECE {
            let given = self.run(program, src, next, ())?;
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
            memory: self.memory.data(&self.store).to_vec(),
            fuel: self.store.get_fuel().unwrap_or_default(),
            read: self.read,
            given: self.given.clone(),
            made: self.made,
        })
    }

    fn go_on(kept: &Kept, of: &Asked) -> io::Result<Self> {
        let program = &of.program;
        let mut running = Self::new(program, kept.fuel)?;
        let wrong = |why: &dyn fmt::Display| invalid(format!("view {}: {why}", program.name));
        let more = kept.memory.len().saturating_sub(running.memory.data_size(&running.store)).div_ceil(64 << 10);
        running.memory.grow(&mut running.store, u64::try_from(more).unwrap_or(u64::MAX)).map_err(|e| wrong(&e))?;
        running.memory.write(&mut running.store, 0, &kept.memory).map_err(|e| wrong(&e))?;
        Ok(Self { read: kept.read, given: kept.given.clone(), made: kept.made, ..running })
    }

    fn held(&self) -> usize { self.memory.data_size(&self.store).saturating_add(self.given.len()) }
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
        running.fuelled(&of.program, FUEL_A_READ)?;
        let given = what(&mut running)?;
        *kept = Some(running);
        drop(kept);
        Ok(given)
    }

    fn length(&self, src: &dyn Bytes, of: &Asked) -> io::Result<u64> {
        self.with(src, of, |running| {
            let length = running.export(&of.program, "length")?;
            running.run(&of.program, src, length, ())
        })
    }

    /// This many bytes from `offset`, which it has.
    fn read(&self, src: &dyn Bytes, of: &Asked, offset: u64, size: usize) -> io::Result<Vec<u8>> {
        self.with(src, of, |running| {
            let give = running.export::<(u64, u32), u64>(&of.program, "give")?;
            let mut out = Vec::new();
            while out.len() < size {
                let left = size.saturating_sub(out.len());
                let given = running.run(&of.program, src, give, (offset.saturating_add(len64(&out)), u32::try_from(left).unwrap_or(u32::MAX)))?;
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
        let said = match running.export(program, "length") {
            Ok(length) => Some(running.run::<(), u64>(program, &*self.src, length, ())?).filter(|&said| said != u64::MAX),
            Err(_) => None,
        };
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
