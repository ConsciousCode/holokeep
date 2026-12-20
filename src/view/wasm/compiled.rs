//! WASM compiled, by `wasmtime`, some five times as fast as interpreted,
//! once it's been compiled.
//!
//! A program's compiled in the background once it's been interpreted for
//! about as long as that takes, so it costs no more than twice what would
//! have been best, however much of it there turns out to be to run.
//!
//! What's compiled is kept in the user's own cache, by the program's CID and
//! all else it depends on: the engine, its settings and the CPU. It's run as
//! it is, outside of what keeps a program in, so only what this user
//! compiled on this machine is ever loaded, and it's never shared.
//!
//! Built without the `compile` feature, none is ever compiled.

#[cfg(feature = "compile")]
pub use with::Compiled;
#[cfg(not(feature = "compile"))]
pub use without::Compiled;

/// Where compiled programs are kept: the user's cache.
pub fn cache() -> Option<std::path::PathBuf> {
    let cache = std::env::var_os("XDG_CACHE_HOME").map(std::path::PathBuf::from).filter(|dir| dir.is_absolute());
    Some(cache.or_else(|| Some(std::path::PathBuf::from(std::env::var_os("HOME")?).join(".cache")))?.join("holokeep/views"))
}

#[cfg(feature = "compile")]
mod with;

/// What stands in for it where nothing's compiled.
#[cfg(not(feature = "compile"))]
mod without {
    use std::path::Path;
    use std::time::Duration;

    use super::super::Machine;

    pub struct Compiled;

    #[allow(clippy::unused_self, reason = "as the one that compiles has them")]
    impl Compiled {
        pub const fn new(_: &str, _: &[u8], _: Option<&Path>) -> Self { Self }
        pub const fn machine(&self, _: u64) -> Option<Box<dyn Machine>> { None }
        pub const fn ran(&self, _: Duration) {}
    }
}
