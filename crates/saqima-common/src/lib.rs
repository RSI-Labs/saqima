//! Shared primitives used by every Saqima crate.
//!
//! This crate deliberately has almost no dependencies: hashes, spans,
//! diagnostics and the independent version numbers from the specification.

pub mod cancel;
pub mod diagnostic;
pub mod hash;
pub mod inventory;
pub mod scheduling;
pub mod span;
pub mod version;

pub use cancel::CancellationToken;
pub use diagnostic::{Diagnostic, Severity};
pub use hash::{
    canonical_json, from_hex, hash_bytes, hash_canonical_json, hash_str, to_hex, ContentHash, Hash,
    HashParseError,
};
pub use inventory::{ClientInventory, InventoryModule, InventoryPackage, CLIENT_INVENTORY_SCHEMA};
pub use scheduling::{
    normalize_capabilities, normalize_capability, validate_capability, ActionPriority,
    ActionRequirements, WorkerPressure, WorkerResources,
};
pub use span::Span;
pub use version::{
    ARTIFACT_FORMAT_VERSION, CANONICAL_IR_VERSION, INTERFACE_FORMAT_VERSION, LANGUAGE_EDITION,
    MODULE_ABI_VERSION, RUNTIME_ABI_VERSION, SPEC_VERSION,
};
