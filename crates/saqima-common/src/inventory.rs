//! Client inventory payload used by remote repositories.
//!
//! A remote client can expose an authenticated `/v1/inventory` endpoint so the
//! manager can reconcile modules and package dependencies instead of relying
//! only on leases.

use serde::{Deserialize, Serialize};

pub const CLIENT_INVENTORY_SCHEMA: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientInventory {
    pub schema: u32,
    pub root_path: String,
    pub generated_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    #[serde(default)]
    pub modules: Vec<InventoryModule>,
    #[serde(default)]
    pub packages: Vec<InventoryPackage>,
}

impl ClientInventory {
    pub fn new(
        root_path: impl Into<String>,
        generated_at: i64,
        modules: Vec<InventoryModule>,
        packages: Vec<InventoryPackage>,
    ) -> Self {
        Self {
            schema: CLIENT_INVENTORY_SCHEMA,
            root_path: root_path.into(),
            generated_at,
            client_id: None,
            modules,
            packages,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InventoryModule {
    pub module: String,
    pub content_hash: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InventoryPackage {
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interface_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binary_hash: Option<String>,
    #[serde(default)]
    pub target: String,
    #[serde(default)]
    pub optimization: String,
    #[serde(default)]
    pub compiler_version: String,
    #[serde(default)]
    pub abi_version: u32,
}
