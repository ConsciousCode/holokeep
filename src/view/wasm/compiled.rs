//! WASM compiled, by `wasmtime`, some five times as fast as interpreted,
//! once it's been compiled.
//!
//! A program's compiled in the background as soon as it's loaded, if it
//! hasn't been, and there's somewhere to keep it: even a read that's over
//! before that's done will want it next time.
//!
//! What's compiled is kept in the user's own cache, by the program's CID and
//! all else it depends on: the engine, its settings and the CPU. It's run as
//! it is, outside of what keeps a program in, so only what this user
//! compiled on this machine is ever loaded, and it's never shared.
//!
//! Built without the `compile` feature, none is ever compiled.

#[cfg(feature = "compile")]
pub use with::{Compiled, compiled_by};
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
    use std::sync::Arc;

    use super::super::Machine;

    pub struct Compiled;

    #[allow(clippy::unused_self, reason = "as the one that compiles has them")]
    impl Compiled {
        pub fn new(_: &str, _: &[u8], _: Option<&Path>) -> Arc<Self> { Arc::new(Self) }
        pub const fn machine(&self, _: u64) -> Option<Box<dyn Machine>> { None }
    }
}
