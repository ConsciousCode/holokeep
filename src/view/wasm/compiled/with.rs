//! Compiling, what's kept of it, and running it.

use std::fmt;
use std::fs;
use std::future::{Future, poll_fn};
use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::io::{self, Write as _};
use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _};
use std::path::{Path, PathBuf};
use std::pin::pin;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, OnceLock, PoisonError};
use std::task::{Context, Poll, Waker};
use std::time::SystemTime;

use sha2::{Digest as _, Sha256};
use wasmtime::{Caller, Config, Engine, Error, Extern, Func, Instance, Linker, Memory, Module, Store, StoreLimits, StoreLimitsBuilder, Trap, Val};

use super::super::{Asks, Ended, MEMORY_MOST, Machine as Runs, Num, reason, refuelled};
use crate::dag::len64;

/// How many compiled programs are kept, those loaded longest ago going
/// first.
const KEPT_MOST: usize = 64;

/// How long the sum at the start of one that's kept is.
const SUM: usize = 32;

/// None if there's no compiling for this CPU.
static ENGINE: LazyLock<Option<Engine>> = LazyLock::new(|| {
    let mut config = Config::new();
    config.consume_fuel(true).wasm_backtrace_max_frames(None);
    Engine::new(&config).ok()
});

/// What a program's compiled to, if it's been.
pub struct Compiled {
    bytes: Vec<u8>,
    /// Where it's kept.
    kept: Option<PathBuf>,
    /// Whether it was loaded from where it's kept, which tests ask.
    #[cfg(test)]
    loaded: bool,
    /// None if it can't be compiled.
    module: OnceLock<Option<Module>>,
}

impl Compiled {
    /// What's kept in a place of a program of this name, or what it's being
    /// compiled to, to be kept there.
    pub fn new(name: &str, bytes: &[u8], kept: Option<&Path>) -> Arc<Self> {
        let kept = ENGINE.as_ref().zip(kept).map(|(engine, dir)| kept_at(engine, dir, name));
        let module = OnceLock::new();
        let loaded = ENGINE.as_ref().zip(kept.as_deref()).and_then(|(engine, kept)| load(engine, kept)).is_some_and(|loaded| module.set(Some(loaded)).is_ok());
        let this = Arc::new(Self { bytes: bytes.to_vec(), kept, #[cfg(test)] loaded, module });
        if !loaded && this.kept.is_some() {
            let compiling = Arc::clone(&this);
            // If there's no thread to be had, it's interpreted still
            let _ = std::thread::Builder::new().name("compiling a view".to_owned()).spawn(move || compiling.compile());
        }
        this
    }

    #[cfg(test)]
    pub const fn loaded(&self) -> bool { self.loaded }

    /// Wait till it's compiled, or can't be.
    #[cfg(test)]
    pub fn wait(&self) { self.module.wait(); }

    /// One ready to run for this long, if it's been compiled.
    pub fn machine(&self, fuel: u64) -> Option<Box<dyn Runs>> {
        let machine = Machine::new(self.module.get()?.as_ref()?, fuel).ok()?;
        Some(Box::new(machine))
    }

    /// Compile it, and keep that.
    pub fn compile(&self) {
        let module = ENGINE.as_ref().and_then(|engine| Module::new(engine, &self.bytes).ok());
        if let (Some(module), Some(kept)) = (&module, &self.kept)
            && let Err(e) = save(kept, module)
        {
            eprintln!("a view compiled couldn't be kept at {}: {e}", kept.display());
        }
        // It may have been, by the time this one's done
        let _ = self.module.set(module);
    }
}

/// Where what an engine compiled of a program of this name is kept, in a
/// directory: by the engine's version, its settings and the CPU too.
fn kept_at(engine: &Engine, dir: &Path, name: &str) -> PathBuf {
    let mut hasher = DefaultHasher::new();
    engine.precompile_compatibility_hash().hash(&mut hasher);
    dir.join(format!("{name}-{:016x}", hasher.finish()))
}

/// A program compiled by an engine of its own, as a job's is, all at once:
/// what's kept of it in a directory, if it's there and whole, or else
/// compiled now, and kept there.
pub fn compiled_by(engine: &Engine, name: &str, bytes: &[u8], dir: Option<&Path>) -> Result<Module, String> {
    let kept = dir.map(|dir| kept_at(engine, dir, name));
    if let Some(module) = kept.as_deref().and_then(|kept| load(engine, kept)) {
        return Ok(module);
    }
    let module = Module::new(engine, bytes).map_err(|e| e.to_string())?;
    if let Some(kept) = &kept
        && let Err(e) = save(kept, &module)
    {
        eprintln!("{name} compiled couldn't be kept at {}: {e}", kept.display());
    }
    Ok(module)
}

/// Whether a directory's this user's, and only theirs to write to, as what's
/// in it is run as it is.
fn own(dir: &Path) -> bool {
    let Ok((dir, us)) = fs::symlink_metadata(dir).and_then(|dir| Ok((dir, fs::metadata("/proc/self")?))) else {
        return false;
    };
    dir.is_dir() && dir.uid() == us.uid() && dir.mode() & 0o022 == 0
}

/// What's kept at a path, if it's whole.
fn load(engine: &Engine, path: &Path) -> Option<Module> {
    if !path.parent().is_some_and(own) {
        return None;
    }
    let file = fs::read(path).ok()?;
    let (sum, code) = file.split_at_checked(SUM)?;
    if *sum != *Sha256::digest(code) {
        return None;
    }
    // Used now, so it's not the next to go. It's only a hint
    let _ = fs::File::open(path).and_then(|file| file.set_modified(SystemTime::now()));
    // SAFETY: it's what `save` was given of a module compiled here: it's in
    // a directory only this user writes to, and is as its sum says. The
    // engine refuses one of another version, settings or CPU.
    unsafe { Module::deserialize(engine, code) }.ok()
}

/// Keep what a program's compiled to, letting go of those used longest ago.
fn save(path: &Path, module: &Module) -> io::Result<()> {
    let dir = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    if !own(dir) {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "others can write there"));
    }
    let code = module.serialize().map_err(|e| io::Error::other(e.to_string()))?;
    let mut name = path.file_name().unwrap_or_default().to_owned();
    name.push(format!(".{}", std::process::id()));
    let new = dir.join(name);
    let mut file = fs::File::create(&new)?;
    file.write_all(&Sha256::digest(&code))?;
    file.write_all(&code)?;
    fs::rename(&new, path)?;
    let mut kept: Vec<(SystemTime, PathBuf)> = fs::read_dir(dir)?.filter_map(|entry| {
        let entry = entry.ok()?;
        Some((entry.metadata().ok()?.modified().ok()?, entry.path()))
    }).collect();
    kept.sort();
    let over = kept.len().saturating_sub(KEPT_MOST);
    kept.iter().take(over).try_for_each(|(_, path)| fs::remove_file(path))
}

/// What a program's asked for and been answered, while it's stopped.
#[derive(Default)]
struct Post {
    asked: Option<Asked>,
    answer: Option<Answer>,
}

enum Asked {
    Read(u64, usize),
    Size,
}

enum Answer {
    Read(Vec<u8>, u64),
    Size(u64),
}

struct State {
    limits: StoreLimits,
    post: Arc<Mutex<Post>>,
}

/// Why a program was ended by what it called.
#[derive(Debug)]
enum Halt {
    NoRoom,
    Failed(String),
}

impl fmt::Display for Halt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { write!(f, "{self:?}") }
}

impl std::error::Error for Halt {}

/// A compiled program being run.
struct Machine {
    store: Store<State>,
    instance: Instance,
    memory: Memory,
    post: Arc<Mutex<Post>>,
}

/// Nothing's asked for as a program's made ready.
struct Nothing;

impl Asks for Nothing {
    fn read(&mut self, _: u64, _: usize) -> io::Result<(Vec<u8>, u64)> { Err(io::ErrorKind::Unsupported.into()) }
    fn size(&mut self) -> io::Result<u64> { Err(io::ErrorKind::Unsupported.into()) }
}

impl Machine {
    fn new(module: &Module, fuel: u64) -> Result<Self, String> {
        let wrong = |e: &Error| e.to_string();
        let limits = StoreLimitsBuilder::new().memory_size(MEMORY_MOST).table_elements(1 << 16).instances(1).memories(1).tables(8).build();
        let post = Arc::<Mutex<Post>>::default();
        let mut store = Store::new(module.engine(), State { limits, post: Arc::clone(&post) });
        store.limiter(|state| &mut state.limits);
        store.set_fuel(fuel).map_err(|e| wrong(&e))?;
        let linker = linker(module.engine()).map_err(|e| wrong(&e))?;
        let instance = driven(linker.instantiate_async(&mut store, module), &post, &mut Nothing).map_err(|e| e.to_string())?.map_err(|e| wrong(&e))?;
        let memory = instance.get_memory(&mut store, "memory").ok_or("it has no memory")?;
        Ok(Self { store, instance, memory, post })
    }

    fn func(&mut self, name: &str) -> Option<Func> { self.instance.get_func(&mut self.store, name) }
}

impl Runs for Machine {
    fn has(&mut self, name: &str) -> bool { self.func(name).is_some() }

    fn call(&mut self, name: &str, with: &[Num], asks: &mut dyn Asks) -> Result<Option<Num>, Ended> {
        let func = self.func(name).ok_or_else(|| Ended::Wrong(format!("it has no {name}")))?;
        let with: Vec<Val> = with.iter().map(|num| match num {
            Num::I32(num) => Val::I32(num.cast_signed()),
            Num::I64(num) => Val::I64(num.cast_signed()),
        }).collect();
        let mut gives = vec![Val::I32(0); func.ty(&self.store).results().len()];
        driven(func.call_async(&mut self.store, &with, &mut gives), &self.post, asks).map_err(Ended::Unread)?.map_err(|e| {
            match (e.downcast_ref::<Halt>(), e.downcast_ref::<Trap>()) {
                (Some(Halt::NoRoom), _) => Ended::NoRoom,
                (Some(Halt::Failed(why)), _) => Ended::Failed(why.clone()),
                (_, Some(Trap::OutOfFuel)) => Ended::TooLong,
                (_, Some(trap)) => Ended::Wrong(trap.to_string()),
                _ => Ended::Wrong(e.to_string()),
            }
        })?;
        Ok(match gives.first() {
            Some(Val::I32(num)) => Some(Num::I32(num.cast_unsigned())),
            Some(Val::I64(num)) => Some(Num::I64(num.cast_unsigned())),
            _ => None,
        })
    }

    fn memory(&self) -> &[u8] { self.memory.data(&self.store) }

    fn remember(&mut self, memory: &[u8]) -> Result<(), String> {
        let more = memory.len().saturating_sub(self.memory.data_size(&self.store)).div_ceil(64 << 10);
        self.memory.grow(&mut self.store, u64::try_from(more).unwrap_or(u64::MAX)).map_err(|e| e.to_string())?;
        self.memory.write(&mut self.store, 0, memory).map_err(|e| e.to_string())
    }

    // It's counted, so neither of these fails
    fn fuel(&self) -> u64 { self.store.get_fuel().unwrap_or_default() }

    fn set_fuel(&mut self, fuel: u64) { let _ = self.store.set_fuel(fuel); }
}

fn at(post: &Mutex<Post>) -> MutexGuard<'_, Post> { post.lock().unwrap_or_else(PoisonError::into_inner) }

/// Run something to its end, answering what it stops to ask for. Nothing
/// else ever wakes it, so there's no more to it than asking again.
fn driven<F: Future>(run: F, post: &Mutex<Post>, asks: &mut dyn Asks) -> io::Result<F::Output> {
    let mut run = pin!(run);
    let mut context = Context::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(ended) = run.as_mut().poll(&mut context) {
            return Ok(ended);
        }
        let asked = at(post).asked.take();
        let answer = match asked {
            Some(Asked::Read(from, len)) => asks.read(from, len).map(|(bytes, more)| Answer::Read(bytes, more))?,
            Some(Asked::Size) => Answer::Size(asks.size()?),
            None => return Err(io::Error::other("a view stopped, asking for nothing")),
        };
        at(post).answer = Some(answer);
    }
}

/// Stop, and wait for what's asked for.
async fn answered(post: Arc<Mutex<Post>>, asked: Asked) -> Answer {
    at(&post).asked = Some(asked);
    poll_fn(|_| at(&post).answer.take().map_or(Poll::Pending, Poll::Ready)).await
}

/// Put some of the file in a program's memory, saying how much.
async fn put(mut caller: Caller<'_, State>, (from, into, len): (u64, u32, u32)) -> Result<u32, Error> {
    let room = || Error::new(Halt::NoRoom);
    let (into, len) = (usize::try_from(into).map_err(|_| room())?, usize::try_from(len).map_err(|_| room())?);
    let memory = caller.get_export("memory").and_then(Extern::into_memory).ok_or_else(room)?;
    if into.checked_add(len).is_none_or(|end| end > memory.data_size(&caller)) {
        return Err(room());
    }
    let post = Arc::clone(&caller.data().post);
    let Answer::Read(bytes, more) = answered(post, Asked::Read(from, len)).await else {
        return Err(room());
    };
    memory.write(&mut caller, into, &bytes).map_err(|_| room())?;
    let fuel = caller.get_fuel()?;
    caller.set_fuel(refuelled(fuel, len64(&bytes), more))?;
    u32::try_from(bytes.len()).map_err(|_| room())
}

/// What a program's given to call, as `interpreted`'s.
fn linker(engine: &Engine) -> Result<Linker<State>, Error> {
    let mut linker = Linker::new(engine);
    linker.func_wrap_async("hk", "read", |caller: Caller<'_, State>, asked: (u64, u32, u32)| Box::new(put(caller, asked)))?;
    linker.func_wrap_async("hk", "size", |caller: Caller<'_, State>, (): ()| {
        let post = Arc::clone(&caller.data().post);
        Box::new(async move {
            match answered(post, Asked::Size).await {
                Answer::Size(size) => Ok(size),
                Answer::Read(..) => Err(Error::new(Halt::NoRoom)),
            }
        })
    })?;
    linker.func_wrap("hk", "fail", |mut caller: Caller<'_, State>, text: u32, len: u32| -> Result<(), Error> {
        let memory = caller.get_export("memory").and_then(Extern::into_memory);
        Err(Error::new(Halt::Failed(reason(memory.map(|memory| memory.data(&caller)), text, len))))
    })?;
    Ok(linker)
}
