//! Compiler-generated plugin packaging metadata.
//!
//! A `#[plugin(...)]` attribute on a C-exported init function asks codegen to
//! emit the stable plugin descriptor and export table defined by
//! `saqima-abi::plugin`.

use saqima_ast::FnDef;
use serde::{Deserialize, Serialize};

use crate::FnSig;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginSpec {
    pub name: String,
    pub version: String,
    pub capabilities: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shutdown: Option<String>,
}

/// Parse and validate `#[plugin(...)]` metadata for a candidate init function.
///
/// Shutdown linkage is checked after all functions have been collected, because
/// the referenced shutdown export may appear later in the module.
pub fn parse_plugin_spec(
    function: &FnDef,
    signature: &FnSig,
) -> Result<Option<PluginSpec>, String> {
    let attributes: Vec<_> = function
        .attrs
        .iter()
        .filter(|attribute| attribute.name == "plugin")
        .collect();
    if attributes.is_empty() {
        return Ok(None);
    }
    if attributes.len() > 1 {
        return Err("duplicate `#[plugin]` attribute".to_string());
    }
    if function.abi.as_deref() != Some("C") {
        return Err("`#[plugin]` requires a `#[ffi(C)]` exported function".to_string());
    }
    if function.body.is_none() {
        return Err("`#[plugin]` requires an exported function body".to_string());
    }
    if function.vis != saqima_ast::Visibility::Public {
        return Err("a plugin init function must be public".to_string());
    }
    if function.name.name == "main" {
        return Err("the plugin init function cannot be `main`".to_string());
    }
    if !function.params.is_empty() {
        return Err("a plugin init function cannot take parameters".to_string());
    }
    if signature.ret != crate::Ty::I32 {
        return Err("a plugin init function must return `i32`".to_string());
    }
    if signature.is_async || !signature.generic_params.is_empty() || !signature.effects.is_empty() {
        return Err("a plugin init function cannot be async, generic or effectful".to_string());
    }

    let mut name = None;
    let mut version = None;
    let mut capabilities = Vec::new();
    let mut shutdown = None;
    for arg in &attributes[0].args {
        let Some((key, value)) = arg.split_once('=') else {
            return Err(format!(
                "malformed plugin metadata `{arg}`; expected `name = value`"
            ));
        };
        let key = key.trim();
        let value = value.trim().trim_matches('"').trim();
        match key {
            "name" => {
                if name.replace(value.to_string()).is_some() {
                    return Err("duplicate plugin name".to_string());
                }
            }
            "version" => {
                if version.replace(value.to_string()).is_some() {
                    return Err("duplicate plugin version".to_string());
                }
            }
            "capabilities" => {
                for capability in value.split(',') {
                    let capability = capability.trim();
                    if !capability.is_empty() {
                        capabilities.push(capability.to_string());
                    }
                }
            }
            "capability" => {
                if !value.is_empty() {
                    capabilities.push(value.to_string());
                }
            }
            "shutdown" => {
                if shutdown.replace(value.to_string()).is_some() {
                    return Err("duplicate plugin shutdown export".to_string());
                }
            }
            other => return Err(format!("unknown plugin metadata key `{other}`")),
        }
    }
    let name = name.ok_or_else(|| "`#[plugin]` requires `name = \"...\"`".to_string())?;
    let version = version.ok_or_else(|| "`#[plugin]` requires `version = \"...\"`".to_string())?;
    if name.is_empty() || name.len() > 128 || name.chars().any(char::is_control) {
        return Err("plugin name must be 1..=128 non-control bytes".to_string());
    }
    if version.is_empty() || version.len() > 128 || version.chars().any(char::is_control) {
        return Err("plugin version must be 1..=128 non-control bytes".to_string());
    }
    let capabilities = saqima_common::normalize_capabilities(&capabilities)
        .map_err(|reason| format!("invalid plugin capability: {reason}"))?;
    let shutdown = shutdown.filter(|value| !value.is_empty());
    if let Some(shutdown) = &shutdown {
        if shutdown == &function.name.name {
            return Err("plugin init and shutdown exports must differ".to_string());
        }
        if !is_c_identifier(shutdown) {
            return Err(format!(
                "plugin shutdown `{shutdown}` is not a C identifier"
            ));
        }
    }
    Ok(Some(PluginSpec {
        name,
        version,
        capabilities,
        shutdown,
    }))
}

fn is_c_identifier(value: &str) -> bool {
    let mut chars = value.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}
