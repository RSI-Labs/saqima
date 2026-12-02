//! Stable plugin ABI v1.
//!
//! A plugin is a dynamic library that exports one C symbol:
//! [`PLUGIN_DESCRIPTOR_SYMBOL`]. The descriptor is versioned, carries the
//! capabilities the plugin needs, and exposes named entry points by raw C
//! symbol. The host validates the descriptor before resolving exports or
//! calling `init`, so a missing capability or incompatible ABI version never
//! reaches plugin code.

use std::ffi::{c_char, c_int, CStr};
use std::mem::size_of;

use saqima_common::{normalize_capabilities, validate_capability};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// ABI revision of the descriptor and host structures in this module.
pub const PLUGIN_ABI_VERSION: u32 = 1;
/// Magic value at the start of every plugin descriptor (`"SAQIPLUG"`).
pub const PLUGIN_DESCRIPTOR_MAGIC: u64 = 0x5341_5149_504C_5547;
/// Exported symbol that must resolve to a [`SaqPluginDescriptorV1`].
pub const PLUGIN_DESCRIPTOR_SYMBOL: &str = "saq_plugin_descriptor";
/// Maximum number of capabilities or exports accepted from one descriptor.
pub const PLUGIN_DESCRIPTOR_MAX_ENTRIES: usize = 4096;

/// One named entry point exported by a plugin.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct SaqPluginExportV1 {
    /// Human-readable name used by the loader (`add`, `state`, ...).
    pub name: *const c_char,
    /// Unmangled C symbol carrying the function.
    pub symbol: *const c_char,
    /// ABI version of this entry point.
    pub abi_version: u32,
    /// Reserved for future flags; must be zero in v1.
    pub reserved: u32,
}

/// Host information passed to a plugin's `init` function.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct SaqPluginHostV1 {
    pub abi_version: u32,
    /// Null-terminated host/toolchain name.
    pub host_name: *const c_char,
    /// Null-terminated granted capability names.
    pub capabilities: *const *const c_char,
    pub capability_count: usize,
}

/// Versioned stable descriptor exported by a plugin shared library.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct SaqPluginDescriptorV1 {
    pub magic: u64,
    /// `size_of::<SaqPluginDescriptorV1>()` at the producer.
    pub struct_size: u32,
    pub abi_version: u32,
    pub name: *const c_char,
    pub version: *const c_char,
    pub capabilities: *const *const c_char,
    pub capability_count: usize,
    pub exports: *const SaqPluginExportV1,
    pub export_count: usize,
    /// Called once after validation and symbol resolution. Non-zero aborts
    /// loading; the loader then calls `shutdown` if present.
    pub init: Option<unsafe extern "C" fn(*const SaqPluginHostV1) -> c_int>,
    /// Called once when the host unloads the plugin (or after a failed init).
    pub shutdown: Option<unsafe extern "C" fn()>,
}

/// Owned, safe projection of a plugin descriptor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginDescriptor {
    pub abi_version: u32,
    pub name: String,
    pub version: String,
    pub capabilities: Vec<String>,
    pub exports: Vec<PluginExport>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginExport {
    pub name: String,
    pub symbol: String,
    pub abi_version: u32,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum PluginAbiError {
    #[error("plugin descriptor pointer is null")]
    NullDescriptor,
    #[error("invalid plugin descriptor magic 0x{found:016x}")]
    InvalidMagic { found: u64 },
    #[error("plugin descriptor is truncated: {found} bytes, need {required}")]
    TruncatedDescriptor { found: u32, required: u32 },
    #[error("plugin ABI version {found} is not supported (expected {supported})")]
    UnsupportedAbiVersion { found: u32, supported: u32 },
    #[error("plugin descriptor field `{field}` is null")]
    NullField { field: &'static str },
    #[error("invalid plugin descriptor field `{field}`: {reason}")]
    InvalidField { field: &'static str, reason: String },
    #[error("plugin requires capability `{0}` which the host does not provide")]
    MissingCapability(String),
    #[error("plugin declares duplicate capability `{0}`")]
    DuplicateCapability(String),
    #[error("plugin export `{0}` is declared more than once")]
    DuplicateExport(String),
    #[error("plugin export `{export}` is invalid: {reason}")]
    InvalidExport { export: String, reason: String },
    #[error("plugin descriptor count `{field}` = {count} exceeds the safety limit")]
    CountTooLarge { field: &'static str, count: usize },
    #[error("host capability `{0}` is invalid")]
    InvalidHostCapability(String),
}

impl PluginDescriptor {
    /// Validate ABI version, labels, capability requirements and exports.
    pub fn validate(&self, host_capabilities: &[String]) -> Result<(), PluginAbiError> {
        if self.abi_version != PLUGIN_ABI_VERSION {
            return Err(PluginAbiError::UnsupportedAbiVersion {
                found: self.abi_version,
                supported: PLUGIN_ABI_VERSION,
            });
        }
        validate_label("name", &self.name)?;
        validate_label("version", &self.version)?;

        let normalized = normalize_capabilities(&self.capabilities).map_err(|reason| {
            PluginAbiError::InvalidField {
                field: "capabilities",
                reason,
            }
        })?;
        if normalized.len() != self.capabilities.len() {
            let duplicate = self
                .capabilities
                .iter()
                .find(|capability| {
                    self.capabilities
                        .iter()
                        .filter(|other| other.eq_ignore_ascii_case(capability))
                        .count()
                        > 1
                })
                .cloned()
                .unwrap_or_default();
            return Err(PluginAbiError::DuplicateCapability(duplicate));
        }
        let host = normalize_capabilities(host_capabilities)
            .map_err(PluginAbiError::InvalidHostCapability)?;
        for capability in &normalized {
            if !host.contains(capability) {
                return Err(PluginAbiError::MissingCapability(capability.clone()));
            }
        }

        let mut names = std::collections::BTreeSet::new();
        let mut symbols = std::collections::BTreeSet::new();
        for export in &self.exports {
            validate_label("export name", &export.name)?;
            if export.abi_version != PLUGIN_ABI_VERSION {
                return Err(PluginAbiError::InvalidExport {
                    export: export.name.clone(),
                    reason: format!(
                        "ABI version {} is not supported (expected {PLUGIN_ABI_VERSION})",
                        export.abi_version
                    ),
                });
            }
            if !is_c_identifier(&export.symbol) {
                return Err(PluginAbiError::InvalidExport {
                    export: export.name.clone(),
                    reason: format!("`{}` is not a C identifier", export.symbol),
                });
            }
            if !names.insert(export.name.clone()) {
                return Err(PluginAbiError::DuplicateExport(export.name.clone()));
            }
            if !symbols.insert(export.symbol.clone()) {
                return Err(PluginAbiError::DuplicateExport(export.symbol.clone()));
            }
        }
        Ok(())
    }

    /// Read and validate a C descriptor. Host capability and export version
    /// checks are performed by [`Self::validate`] after this conversion.
    ///
    /// # Safety
    ///
    /// `raw` must point to a live, properly aligned `SaqPluginDescriptorV1`
    /// whose string, capability and export arrays remain valid for the
    /// duration of this call.
    pub unsafe fn from_raw(raw: *const SaqPluginDescriptorV1) -> Result<Self, PluginAbiError> {
        if raw.is_null() {
            return Err(PluginAbiError::NullDescriptor);
        }
        let raw = &*raw;
        if raw.magic != PLUGIN_DESCRIPTOR_MAGIC {
            return Err(PluginAbiError::InvalidMagic { found: raw.magic });
        }
        let required = size_of::<SaqPluginDescriptorV1>() as u32;
        if raw.struct_size < required {
            return Err(PluginAbiError::TruncatedDescriptor {
                found: raw.struct_size,
                required,
            });
        }
        if raw.abi_version != PLUGIN_ABI_VERSION {
            return Err(PluginAbiError::UnsupportedAbiVersion {
                found: raw.abi_version,
                supported: PLUGIN_ABI_VERSION,
            });
        }
        let name = read_cstr("name", raw.name)?;
        let version = read_cstr("version", raw.version)?;
        let capabilities = read_strings("capabilities", raw.capabilities, raw.capability_count)?;
        if raw.export_count > PLUGIN_DESCRIPTOR_MAX_ENTRIES {
            return Err(PluginAbiError::CountTooLarge {
                field: "export_count",
                count: raw.export_count,
            });
        }
        let mut exports = Vec::with_capacity(raw.export_count);
        if raw.export_count > 0 {
            if raw.exports.is_null() {
                return Err(PluginAbiError::NullField { field: "exports" });
            }
            let slice = std::slice::from_raw_parts(raw.exports, raw.export_count);
            for export in slice {
                if export.reserved != 0 {
                    return Err(PluginAbiError::InvalidExport {
                        export: read_cstr("export.name", export.name).unwrap_or_default(),
                        reason: "reserved flags must be zero in v1".to_string(),
                    });
                }
                exports.push(PluginExport {
                    name: read_cstr("export.name", export.name)?,
                    symbol: read_cstr("export.symbol", export.symbol)?,
                    abi_version: export.abi_version,
                });
            }
        }
        Ok(Self {
            abi_version: raw.abi_version,
            name,
            version,
            capabilities,
            exports,
        })
    }

    pub fn has_export(&self, name: &str) -> bool {
        self.exports.iter().any(|export| export.name == name)
    }
}

fn read_cstr(field: &'static str, value: *const c_char) -> Result<String, PluginAbiError> {
    if value.is_null() {
        return Err(PluginAbiError::NullField { field });
    }
    // SAFETY: callers pass pointers from a validated descriptor; the contract
    // requires them to be NUL-terminated for the duration of the call.
    let value = unsafe { CStr::from_ptr(value) };
    value
        .to_str()
        .map(str::to_string)
        .map_err(|error| PluginAbiError::InvalidField {
            field,
            reason: error.to_string(),
        })
}

fn read_strings(
    field: &'static str,
    values: *const *const c_char,
    count: usize,
) -> Result<Vec<String>, PluginAbiError> {
    if count > PLUGIN_DESCRIPTOR_MAX_ENTRIES {
        return Err(PluginAbiError::CountTooLarge { field, count });
    }
    if count == 0 {
        return Ok(Vec::new());
    }
    if values.is_null() {
        return Err(PluginAbiError::NullField { field });
    }
    let values = unsafe { std::slice::from_raw_parts(values, count) };
    values
        .iter()
        .map(|value| read_cstr(field, *value))
        .collect()
}

fn validate_label(field: &'static str, value: &str) -> Result<(), PluginAbiError> {
    if value.is_empty() {
        return Err(PluginAbiError::InvalidField {
            field,
            reason: "must not be empty".to_string(),
        });
    }
    if value.len() > 128 {
        return Err(PluginAbiError::InvalidField {
            field,
            reason: "must be at most 128 bytes".to_string(),
        });
    }
    if value.chars().any(char::is_control) {
        return Err(PluginAbiError::InvalidField {
            field,
            reason: "must not contain control characters".to_string(),
        });
    }
    Ok(())
}

fn is_c_identifier(value: &str) -> bool {
    let mut chars = value.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

/// Validate one capability before it is placed into a host grant list.
pub fn validate_host_capability(capability: &str) -> Result<(), PluginAbiError> {
    validate_capability(capability).map_err(|reason| PluginAbiError::InvalidField {
        field: "host capabilities",
        reason,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn descriptor() -> PluginDescriptor {
        PluginDescriptor {
            abi_version: PLUGIN_ABI_VERSION,
            name: "demo.plugin".to_string(),
            version: "1.0.0".to_string(),
            capabilities: vec!["network".to_string()],
            exports: vec![
                PluginExport {
                    name: "add".to_string(),
                    symbol: "plugin_add".to_string(),
                    abi_version: PLUGIN_ABI_VERSION,
                },
                PluginExport {
                    name: "state".to_string(),
                    symbol: "plugin_state".to_string(),
                    abi_version: PLUGIN_ABI_VERSION,
                },
            ],
        }
    }

    #[test]
    fn accepts_a_valid_descriptor() {
        descriptor()
            .validate(&["network".to_string(), "effects".to_string()])
            .unwrap();
    }

    #[test]
    fn rejects_missing_capability() {
        assert_eq!(
            descriptor().validate(&["effects".to_string()]),
            Err(PluginAbiError::MissingCapability("network".to_string()))
        );
    }

    #[test]
    fn rejects_wrong_abi_version_and_duplicate_exports() {
        let mut value = descriptor();
        value.abi_version = 2;
        assert!(matches!(
            value.validate(&["network".to_string()]),
            Err(PluginAbiError::UnsupportedAbiVersion { found: 2, .. })
        ));

        let mut value = descriptor();
        value.exports[1].name = "add".to_string();
        assert_eq!(
            value.validate(&["network".to_string()]),
            Err(PluginAbiError::DuplicateExport("add".to_string()))
        );

        let mut value = descriptor();
        value.exports[0].symbol = "not a symbol".to_string();
        assert!(matches!(
            value.validate(&["network".to_string()]),
            Err(PluginAbiError::InvalidExport { .. })
        ));
    }

    #[test]
    fn rejects_duplicate_capabilities() {
        let mut value = descriptor();
        value.capabilities = vec!["network".to_string(), "NETWORK".to_string()];
        assert_eq!(
            value.validate(&["network".to_string()]),
            Err(PluginAbiError::DuplicateCapability("network".to_string()))
        );
    }
}
