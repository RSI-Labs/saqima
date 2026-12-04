//! Standard library modules.
//!
//! Every module has a Rust mirror alongside its compiled Saqima counterpart in
//! `libs/saqima-std/src`. The crate also re-exports the runtime primitives.
//!
//! The official toolchain modules `log`, `debug` and `cli` live here as well;
//! they are not part of the runtime standard library.

pub use saqima_runtime::{block_on, CapabilitySet, EffectContext, Runtime};

#[path = "async.rs"]
pub mod async_std;
pub mod cli;
pub mod collections;
pub mod compress;
pub mod core;
pub mod crypto;
pub mod debug;
pub mod encoding;
pub mod fs;
pub mod http;
pub mod io;
pub mod iter;
pub mod log;
pub mod math;
pub mod net;
pub mod os;
pub mod string;
pub mod sync;
pub mod test;
pub mod thread;
pub mod time;

pub mod prelude {
    pub use crate::{block_on, CapabilitySet, EffectContext, Runtime};
}

pub const STD_VERSION: &str = env!("CARGO_PKG_VERSION");

#[cfg(test)]
mod tests {
    #[test]
    fn prelude_is_reachable() {
        use crate::prelude::*;
        let runtime = Runtime::new("test");
        assert_eq!(runtime.block_on(async { 1 + 1 }), 2);
    }
}
