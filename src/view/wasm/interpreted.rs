//! WASM interpreted, by `wasmi`: ready at once.

use std::fmt;
use std::sync::LazyLock;

use wasmi::{Caller, Config, EnforcedLimits, Engine, Error, Func, Instance, Linker, Memory, Module, ResumableCall, Store, StoreLimits, StoreLimitsBuilder, Val};

use super::{Asks, Ended, MEMORY_MOST, Num, reason, refuelled};
use crate::dag::len64;

static ENGINE: LazyLock<Engine> = LazyLock::new(|| {
    let mut config = Config::default();
    config.consume_fuel(true).allow_start_fn(false).enforced_limits(EnforcedLimits::strict());
    Engine::new(&config)
});

/// A program, checked to be one that can be run.
pub(super) fn module(bytes: &[u8]) -> Result<Module, String> { Module::new(&ENGINE, bytes).map_err(|e| e.to_string()) }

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

/// A program being interpreted.
pub(super) struct Machine {
    store: Store<StoreLimits>,
    instance: Instance,
    memory: Memory,
}

impl Machine {
    pub fn new(module: &Module, fuel: u64) -> Result<Self, String> {
        let limits = StoreLimitsBuilder::new().memory_size(MEMORY_MOST).table_elements(1 << 16).instances(1).memories(1).tables(8).build();
        let mut store = Store::new(&ENGINE, limits);
        store.limiter(|limits| limits);
        store.set_fuel(fuel).map_err(|e| e.to_string())?;
        let instance = linker().and_then(|linker| linker.instantiate_and_start(&mut store, module)).map_err(|e| e.to_string())?;
        let memory = instance.get_memory(&store, "memory").ok_or("it has no memory")?;
        Ok(Self { store, instance, memory })
    }

    fn func(&self, name: &str) -> Option<Func> { self.instance.get_func(&self.store, name) }

    /// Put some of the file in its memory, saying how much.
    fn put(&mut self, asks: &mut dyn Asks, (at, into, len): (u64, u32, u32)) -> Result<u32, Ended> {
        let (into, len) = (usize::try_from(into).map_err(|_| Ended::NoRoom)?, usize::try_from(len).map_err(|_| Ended::NoRoom)?);
        if into.checked_add(len).is_none_or(|end| end > self.memory.data_size(&self.store)) {
            return Err(Ended::NoRoom);
        }
        let (bytes, more) = asks.read(at, len).map_err(Ended::Unread)?;
        self.memory.write(&mut self.store, into, &bytes).map_err(|_| Ended::NoRoom)?;
        let fuel = self.store.get_fuel().unwrap_or_default();
        let _ = self.store.set_fuel(refuelled(fuel, len64(&bytes), more));
        u32::try_from(bytes.len()).map_err(|_| Ended::NoRoom)
    }
}

impl super::Machine for Machine {
    fn has(&mut self, name: &str) -> bool { self.func(name).is_some() }

    fn call(&mut self, name: &str, with: &[Num], asks: &mut dyn Asks) -> Result<Option<Num>, Ended> {
        let wrong = |e: &Error| Ended::Wrong(e.to_string());
        let func = self.func(name).ok_or_else(|| Ended::Wrong(format!("it has no {name}")))?;
        let with: Vec<Val> = with.iter().map(|num| match num {
            Num::I32(num) => Val::I32(num.cast_signed()),
            Num::I64(num) => Val::I64(num.cast_signed()),
        }).collect();
        let mut gives = vec![Val::I32(0); func.ty(&self.store).results().len()];
        let mut call = func.call_resumable(&mut self.store, &with, &mut gives).map_err(|e| wrong(&e))?;
        loop {
            let stopped = match call {
                ResumableCall::Finished => break,
                ResumableCall::OutOfFuel(_) => return Err(Ended::TooLong),
                ResumableCall::HostTrap(stopped) => stopped,
            };
            let answer = match stopped.host_error().downcast_ref::<Wants>() {
                Some(&Wants::Read { at, into, len }) => Val::I32(self.put(asks, (at, into, len))?.cast_signed()),
                Some(Wants::Size) => Val::I64(asks.size().map_err(Ended::Unread)?.cast_signed()),
                Some(Wants::Fail(why)) => return Err(Ended::Failed(why.clone())),
                None => return Err(wrong(stopped.host_error())),
            };
            call = stopped.resume(&mut self.store, &[answer], &mut gives).map_err(|e| wrong(&e))?;
        }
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

/// What a program's given to call. Each stops it, for what it wants to be
/// seen to out here, where the file is.
fn linker() -> Result<Linker<StoreLimits>, Error> {
    let mut linker = Linker::new(&ENGINE);
    linker.func_wrap("hk", "read", |at: u64, into: u32, len: u32| -> Result<u32, Error> { Err(Error::host(Wants::Read { at, into, len })) })?;
    linker.func_wrap("hk", "size", || -> Result<u64, Error> { Err(Error::host(Wants::Size)) })?;
    linker.func_wrap("hk", "fail", |caller: Caller<'_, StoreLimits>, text: u32, len: u32| -> Result<(), Error> {
        let memory = caller.get_export("memory").and_then(wasmi::Extern::into_memory);
        Err(Error::host(Wants::Fail(reason(memory.map(|memory| memory.data(&caller)), text, len))))
    })?;
    Ok(linker)
}
