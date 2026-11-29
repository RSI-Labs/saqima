//! Independent version numbers required by the specification.
//!
//! These are intentionally separate: a compiler upgrade must not automatically
//! invalidate every artifact, and a runtime upgrade must not silently change a
//! module ABI.

pub const SPEC_VERSION: &str = "0.1.0";
pub const LANGUAGE_EDITION: &str = "2026";

pub const MODULE_ABI_VERSION: u32 = 1;
pub const RUNTIME_ABI_VERSION: u32 = 1;
pub const INTERFACE_FORMAT_VERSION: u32 = 1;
pub const CANONICAL_IR_VERSION: u32 = 2;
pub const ARTIFACT_FORMAT_VERSION: u32 = 1;
