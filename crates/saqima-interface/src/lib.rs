//! The immutable module interface (`.smi`).
//!
//! Version 0 uses canonical JSON as the on-disk representation. The important
//! property is not the encoding but the identity: `interface_hash()` is derived
//! only from public, semantically relevant facts. Private bodies, comments and
//! formatting never change it.

mod artifact;
mod binary;
mod format;
mod model;

pub use artifact::{
    default_runtime_capabilities, InterfaceArtifact, InterfaceCheck, InterfaceCompatibilityError,
    InterfaceCompatibilityReport, InterfaceDecodeError, InterfaceHost, InterfaceSignature,
    InterfaceSigner, INTERFACE_ARTIFACT_SCHEMA,
};

pub use format::{format_fn_signature, format_type};
pub use model::{
    InterfaceDependency, InterfaceEnumVariant, InterfaceField, InterfaceItem, InterfaceParam,
    LayoutMode, ModuleInterface,
};
