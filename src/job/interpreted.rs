//! A job's program interpreted, by `wasmi`.

use std::sync::LazyLock;

use wasmi::{Caller, Config, Engine, Error, Extern, Linker, Module, Store, StoreLimits, StoreLimitsBuilder};

use super::Ended;
use super::ask;
use super::wasi::{self, Done, MODULE, Wasi};

/// The most memory a job's program may have.
pub const MEMORY_MOST: usize = 1 << 30;

static ENGINE: LazyLock<Engine> = LazyLock::new(|| Engine::new(&Config::default()));

/// What the program's run with.
struct Hosted {
    wasi: Wasi,
    limits: StoreLimits,
}

/// Call one of the host's calls with the program's memory: none without.
fn hosted<T>(caller: &mut Caller<'_, Hosted>, call: impl FnOnce(&mut [u8], &mut Wasi) -> T) -> Option<T> {
    let memory = caller.get_export("memory").and_then(Extern::into_memory)?;
    let (mem, hosted) = memory.data_and_store_mut(caller);
    Some(call(mem, &mut hosted.wasi))
}

/// Call one of WASI's calls with the program's memory.
fn with(caller: &mut Caller<'_, Hosted>, call: impl FnOnce(&mut [u8], &mut Wasi) -> Done) -> u32 {
    hosted(caller, call).map_or_else(|| wasi::FAULT.code(), |done| done.err().map_or(0, wasi::Errno::code))
}

macro_rules! wrap {
    ($($name:ident($($arg:ident: $ty:ty),*);)*) => {
        /// Each of WASI's calls, `proc_exit`, which ends it, and `hk.ask`
        /// and `hk.answer` (see `ask`).
        fn linker() -> Result<Linker<Hosted>, Error> {
            let mut linker = Linker::new(&ENGINE);
            $(
                linker.func_wrap(MODULE, stringify!($name), |mut caller: Caller<'_, Hosted>, $($arg: $ty),*| -> u32 {
                    with(&mut caller, |mem, wasi| wasi.$name(mem, $($arg),*))
                })?;
            )*
            linker.func_wrap(MODULE, "proc_exit", |code: u32| -> Result<(), Error> { Err(Error::i32_exit(code.cast_signed())) })?;
            linker.func_wrap(ask::MODULE, "ask", |mut caller: Caller<'_, Hosted>, request: u32, len: u32, len_at: u32| -> Result<u32, Error> {
                hosted(&mut caller, |mem, wasi| wasi.ask(mem, request, len, len_at)).unwrap_or(Ok(Err(wasi::FAULT))).map(|done| done.err().map_or(0, wasi::Errno::code)).map_err(Error::new)
            })?;
            linker.func_wrap(ask::MODULE, "answer", |mut caller: Caller<'_, Hosted>, buf: u32, len: u32| -> u32 {
                with(&mut caller, |mem, wasi| wasi.answer(mem, buf, len))
            })?;
            Ok(linker)
        }
    };
}
wasi::calls!(wrap);

/// Run a program's `_start` till it's done: how it ended, or why it
/// couldn't be run at all.
pub fn run(program: &[u8], wasi: Wasi) -> Result<(Wasi, Ended), String> {
    let module = Module::new(&ENGINE, program).map_err(|e| e.to_string())?;
    let limits = StoreLimitsBuilder::new().memory_size(MEMORY_MOST).build();
    let mut store = Store::new(&ENGINE, Hosted { wasi, limits });
    store.limiter(|hosted| &mut hosted.limits);
    let instance = linker().and_then(|linker| linker.instantiate_and_start(&mut store, &module)).map_err(|e| e.to_string())?;
    let start = instance.get_typed_func::<(), ()>(&store, "_start").map_err(|_| "it has no _start: it's no WASI command".to_owned())?;
    let ended = match start.call(&mut store, ()) {
        Ok(()) => Ended::Exit(0),
        Err(e) => e.i32_exit_status().map_or_else(|| {
            let why = e.to_string();
            store.data_mut().wasi.complain(&format!("\n{why}\n"));
            Ended::Trap(why)
        }, |code| Ended::Exit(code.cast_unsigned())),
    };
    Ok((store.into_data().wasi, ended))
}
