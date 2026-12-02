//! Name resolution, type checking, effect checking and basic ownership
//! checking for the Saqima 0.1 executable subset.
//!
//! The checker produces a typed program that the LLVM backend consumes. It is
//! deliberately a separate crate from the parser so that the language server
//! and the build driver share the same semantics.

mod borrow;
mod checker;
mod ffi_contract;
mod hir;
mod plugin;
mod ty;

pub use borrow::check_ownership;
pub use checker::{check_module, collect_exports, exports_from_program, CheckOutput, TypeChecker};
pub use ffi_contract::{metadata_from_attributes, FfiContract, OwnershipKind};
pub use hir::*;
pub use plugin::{parse_plugin_spec, PluginSpec};
pub use ty::{impl_allows_specialization, impl_covers, DynBinding, Ty};

#[cfg(test)]
mod tests;
