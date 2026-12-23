//! A job's program compiled, by `wasmtime`, before it's run: a job's
//! long enough that compiling's soon paid for. What's compiled is kept as
//! views' is (see `view::wasm::compiled`), so it's paid once a machine.

use std::fmt;
use std::path::Path;
use std::sync::LazyLock;

use wasmtime::{Caller, Config, Engine, Error, Extern, Linker, Module, Store, StoreLimits, StoreLimitsBuilder};

use super::Ended;
use super::interpreted::MEMORY_MOST;
use super::ask;
use super::wasi::{self, Done, MODULE, Wasi};

/// None if there's no compiling for this CPU. Nothing's counted as it runs:
/// a job is stopped as any process is.
static ENGINE: LazyLock<Option<Engine>> = LazyLock::new(|| Engine::new(&Config::new()).ok());

/// The program, compiled, or kept from when it was, in `kept`; none if
/// there's no compiling here, and why if it can't be.
pub fn module(name: &str, program: &[u8], kept: Option<&Path>) -> Option<Result<Module, String>> {
    Some(crate::view::wasm::compiled_by(ENGINE.as_ref()?, name, program, kept))
}

/// What the program's run with.
struct Hosted {
    wasi: Wasi,
    limits: StoreLimits,
}

/// How the program said it ended, by `proc_exit`.
#[derive(Debug)]
struct Exit(u32);

impl fmt::Display for Exit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { write!(f, "it ended with {}", self.0) }
}

impl std::error::Error for Exit {}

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
        fn linker(engine: &Engine) -> Result<Linker<Hosted>, Error> {
            let mut linker = Linker::new(engine);
            $(
                linker.func_wrap(MODULE, stringify!($name), |mut caller: Caller<'_, Hosted>, $($arg: $ty),*| -> u32 {
                    with(&mut caller, |mem, wasi| wasi.$name(mem, $($arg),*))
                })?;
            )*
            linker.func_wrap(MODULE, "proc_exit", |code: u32| -> Result<(), Error> { Err(Error::new(Exit(code))) })?;
            linker.func_wrap(ask::MODULE, "ask", |mut caller: Caller<'_, Hosted>, request: u32, len: u32, len_at: u32| -> Result<u32, Error> {
                hosted(&mut caller, |mem, wasi| wasi.ask(mem, request, len, len_at)).unwrap_or(Ok(Err(wasi::FAULT))).map(|done| done.err().map_or(0, wasi::Errno::code)).map_err(Error::msg)
            })?;
            linker.func_wrap(ask::MODULE, "answer", |mut caller: Caller<'_, Hosted>, buf: u32, len: u32| -> u32 {
                with(&mut caller, |mem, wasi| wasi.answer(mem, buf, len))
            })?;
            Ok(linker)
        }
    };
}
wasi::calls!(wrap);

/// Run a compiled program's `_start` till it's done, as `interpreted::run`.
pub fn run(module: &Module, wasi: Wasi) -> Result<(Wasi, Ended), String> {
    let limits = StoreLimitsBuilder::new().memory_size(MEMORY_MOST).build();
    let mut store = Store::new(module.engine(), Hosted { wasi, limits });
    store.limiter(|hosted| &mut hosted.limits);
    let instance = linker(module.engine()).and_then(|linker| linker.instantiate(&mut store, module)).map_err(|e| e.to_string())?;
    let start = instance.get_typed_func::<(), ()>(&mut store, "_start").map_err(|_| "it has no _start: it's no WASI command".to_owned())?;
    let ended = match start.call(&mut store, ()) {
        Ok(()) => Ended::Exit(0),
        Err(e) => e.downcast_ref::<Exit>().map_or_else(|| {
            let why = e.to_string();
            store.data_mut().wasi.complain(&format!("\n{why}\n"));
            Ended::Trap(why)
        }, |&Exit(code)| Ended::Exit(code)),
    };
    Ok((store.into_data().wasi, ended))
}
