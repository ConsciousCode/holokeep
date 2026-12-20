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
//! The interface, all of it so far being for views that give one file:
//!
//! - A custom section, `hk-view`, says what it is, as TOML (see `About`).
//! - `hk.size()` is how long the file is, `hk.read(at, into, len)` puts
//!   some of it in memory, and `hk.fail(text, len)` ends it, saying why.
//! - It exports `memory`, `open()`, 1 if the file's one it reads or else 0,
//!   and `next()`, the next piece of what it gives, where in the high 32
//!   bits and how long in the low, none empty but the one after the last.

use std::fmt;
use std::io;
use std::sync::{Arc, LazyLock};

use wasmi::{Caller, Config, EnforcedLimits, Engine, Error, Instance, Linker, Memory, Module, Store, StoreLimits, StoreLimitsBuilder, TypedFunc, TypedResumableCall, Val, WasmResults};

use super::pieces::{InOrder, PIECE, Reading};
use super::{Bytes, invalid};
use crate::dag::len64;
use crate::model::Link;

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
/// before it's read any of it, and for each byte it reads. A loop of
/// nothing gets through some 3 billion a second (on ender), so that's a
/// tenth of a second, and 23 seconds. Unpacking bzip2 takes some 10,000 a
/// byte, or 17 a byte of zeros it gives, which are packed in nearly none.
const FUEL_TO_OPEN: u64 = 1 << 28;
const FUEL_AT_FIRST: u64 = 64 << 30;
const FUEL_A_BYTE: u64 = 64 << 10;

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
    /// What it gives: only `file`, so far.
    gives: String,
    /// Whether all there is of it between calls is its memory, so it can be
    /// gone back to by putting that back.
    #[serde(default)]
    resumes: bool,
    /// What files it reads have in them, any of these.
    #[serde(default)]
    begins: Vec<Begins>,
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
        if about.interface != 1 || about.gives != "file" {
            return Err(cant("it's made for a newer hk"));
        }
        let begins = about.begins.into_iter().map(|begins| {
            let bytes = multibase::Base::Base16Lower.decode(begins.hex.to_ascii_lowercase()).ok()?;
            (!bytes.is_empty() && begins.at.saturating_add(bytes.len()) <= BEGINS_MOST).then_some((begins.at, bytes))
        }).collect::<Option<_>>().ok_or_else(|| cant("what it begins with is no hex, or too far in"))?;
        Ok(Self { cid, name, module, resumes: about.resumes, begins })
    }

    /// Its CID, as text: what it's known by in links and keys.
    pub fn name(&self) -> &str { &self.name }

    pub const fn cid(&self) -> &Link { &self.cid }

    /// What files it reads have in them, any of these, and where.
    pub fn begins(&self) -> &[(usize, Vec<u8>)] { &self.begins }

    /// Whether some bytes are what it reads.
    pub fn open(&self, src: &dyn Bytes) -> io::Result<bool> {
        let mut running = Running::new(self, FUEL_TO_OPEN)?;
        let open = running.export::<u32>(self, "open")?;
        Ok(running.run(self, src, open)? != 0)
    }

    fn wrong(&self, e: &Error) -> io::Error {
        invalid(format!("view {}: {e}", self.name))
    }
}

/// A program part way through giving what's in some bytes.
pub struct Running {
    store: Store<StoreLimits>,
    instance: Instance,
    memory: Memory,
    next: TypedFunc<(), u64>,
    resumes: bool,
    /// How far into the file it's read.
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
        let next = instance.get_typed_func(&store, "next").map_err(|e| wrong(&e))?;
        Ok(Self { store, instance, memory, next, resumes: program.resumes, read: 0, given: Vec::new(), made: 0 })
    }

    fn export<R: WasmResults>(&self, program: &Program, name: &str) -> io::Result<TypedFunc<(), R>> {
        self.instance.get_typed_func(&self.store, name).map_err(|e| program.wrong(&e))
    }

    /// Call a function of it, reading what it stops for.
    fn run<R: WasmResults>(&mut self, program: &Program, src: &dyn Bytes, func: TypedFunc<(), R>) -> io::Result<R> {
        let wrong = |e: &Error| program.wrong(e);
        let mut call = func.call_resumable(&mut self.store, ()).map_err(|e| wrong(&e))?;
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
    type Of = Arc<Program>;
    type Kept = Kept;

    fn start(program: &Arc<Program>) -> io::Result<Self> { Self::new(program, FUEL_AT_FIRST) }

    fn made(&self) -> u64 { self.made }

    fn piece(&mut self, src: &dyn Bytes, program: &Arc<Program>) -> io::Result<(Vec<u8>, bool)> {
        let mut ended = false;
        while self.given.len() < PIECE {
            let given = self.run(program, src, self.next)?;
            let (at, len) = (usize::try_from(given >> 32).unwrap_or(usize::MAX), usize::try_from(given & u64::from(u32::MAX)).unwrap_or(usize::MAX));
            if len == 0 {
                ended = true;
                break;
            }
            let piece = self.memory.data(&self.store).get(at..).and_then(|from| from.get(..len))
                .ok_or_else(|| invalid(format!("view {} gives memory it hasn't got", program.name)))?;
            self.given.extend_from_slice(piece);
        }
        let rest = self.given.split_off(self.given.len().min(PIECE));
        let piece = std::mem::replace(&mut self.given, rest);
        self.made = self.made.saturating_add(len64(&piece));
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

    fn go_on(kept: &Kept, program: &Arc<Program>) -> io::Result<Self> {
        let mut running = Self::new(program, kept.fuel)?;
        let wrong = |why: &dyn fmt::Display| invalid(format!("view {}: {why}", program.name));
        let more = kept.memory.len().saturating_sub(running.memory.data_size(&running.store)).div_ceil(64 << 10);
        running.memory.grow(&mut running.store, u64::try_from(more).unwrap_or(u64::MAX)).map_err(|e| wrong(&e))?;
        running.memory.write(&mut running.store, 0, &kept.memory).map_err(|e| wrong(&e))?;
        Ok(Self { read: kept.read, given: kept.given.clone(), made: kept.made, ..running })
    }

    fn held(&self) -> usize { self.memory.data_size(&self.store).saturating_add(self.given.len()) }
}

/// What a program gives of some bytes.
pub struct Contents<'a> {
    pub src: Box<dyn Bytes + 'a>,
    pub program: Arc<Program>,
    pub reading: Arc<Reading>,
}

impl Bytes for Contents<'_> {
    fn size(&self) -> io::Result<u64> { self.reading.ran.size(&*self.src, &self.program) }

    fn read_at(&self, offset: u64, size: usize) -> io::Result<Vec<u8>> {
        self.reading.ran.read_at(&*self.src, &self.program, offset, size)
    }
}

#[cfg(test)]
pub mod tests;
