//! Standard library facade.
//!
//! The real `std` will be a set of independently compiled modules (`core`,
//! `collections`, `io`, `network`, `async`, ...). This crate is the placeholder
//! that pins the intended public surface and re-exports runtime primitives.

pub use saqima_runtime::{block_on, CapabilitySet, EffectContext, Runtime};

pub mod math;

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
