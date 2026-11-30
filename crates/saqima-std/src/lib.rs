//! Standard library modules.
//!
//! `core`, `math`, `io` and `time` have real Rust implementations alongside
//! their compiled Saqima modules; `collections` and the remaining surfaces are
//! still planned. The crate also re-exports the runtime primitives.

pub use saqima_runtime::{block_on, CapabilitySet, EffectContext, Runtime};

pub mod core;
pub mod io;
pub mod math;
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
