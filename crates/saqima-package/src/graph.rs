//! Package-level dependency graph and incremental invalidation.
//!
//! Nodes come from a root manifest plus a lockfile. Edges are direct package
//! dependencies. Each node has two identities:
//!
//! * `check_hash` — own source/interface plus the *interface* hashes of direct
//!   dependencies. A dependency implementation change with an unchanged public
//!   interface does not re-check dependents.
//! * `build_hash` — own source/interface plus the recursive *build* hashes of
//!   dependencies. Any source change propagates to every dependent's build.
//!
//! Comparing two graphs gives the incremental package report used by
//! `saq package graph --baseline`.

use std::collections::{BTreeMap, BTreeSet};

use saqima_common::{hash_canonical_json, hash_str, ContentHash};
use serde::{Deserialize, Serialize};

use crate::{requirement_matches, Lockfile, Manifest, PackageError};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageNode {
    pub name: String,
    pub version: String,
    pub source: String,
    pub source_hash: ContentHash,
    pub interface_hash: ContentHash,
    pub dependencies: BTreeSet<String>,
    /// Own source + metadata identity.
    pub own_hash: ContentHash,
    /// Type-check identity: own identity + dependency interfaces.
    pub check_hash: ContentHash,
    /// Build identity: own identity + recursive dependency builds.
    pub build_hash: ContentHash,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageGraph {
    pub root: String,
    pub nodes: BTreeMap<String, PackageNode>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageInvalidation {
    pub reused: BTreeSet<String>,
    pub invalidated: BTreeSet<String>,
    pub rechecked: BTreeSet<String>,
    pub source_changed: BTreeSet<String>,
    pub interface_changed: BTreeSet<String>,
    pub added: BTreeSet<String>,
    pub removed: BTreeSet<String>,
}

impl PackageInvalidation {
    pub fn is_clean(&self) -> bool {
        self.invalidated.is_empty() && self.added.is_empty() && self.removed.is_empty()
    }
}

impl PackageGraph {
    pub fn from_lockfile(manifest: &Manifest, lockfile: &Lockfile) -> Result<Self, PackageError> {
        if lockfile
            .packages
            .iter()
            .any(|package| package.name == manifest.package.name)
        {
            return Err(PackageError::Invalid(format!(
                "lockfile contains the root package `{}`",
                manifest.package.name
            )));
        }
        let mut seen = BTreeSet::new();
        for package in &lockfile.packages {
            if !seen.insert(package.name.clone()) {
                return Err(PackageError::Invalid(format!(
                    "duplicate locked package `{}`",
                    package.name
                )));
            }
        }

        let root_source = ContentHash::new(
            hash_canonical_json(manifest)
                .map_err(|error| PackageError::Invalid(error.to_string()))?,
        );
        let root_interface = root_source;
        let root_own = own_hash(
            &manifest.package.name,
            &manifest.package.version,
            "workspace",
            root_source,
        )?;
        let root_dependencies = manifest
            .dependencies
            .keys()
            .cloned()
            .collect::<BTreeSet<_>>();
        for (name, dependency) in &manifest.dependencies {
            let Some(package) = lockfile
                .packages
                .iter()
                .find(|package| &package.name == name)
            else {
                return Err(PackageError::Invalid(format!(
                    "root depends on missing package `{name}`"
                )));
            };
            if let Some(requirement) = dependency.requirement() {
                if !requirement_matches(requirement, &package.version)? {
                    return Err(PackageError::Invalid(format!(
                        "root requires `{name} {requirement}`, lockfile has {}",
                        package.version
                    )));
                }
            }
        }
        for package in &lockfile.packages {
            for (name, version) in &package.dependencies {
                if let Some(locked) = lockfile.packages.iter().find(|locked| &locked.name == name) {
                    if &locked.version != version {
                        return Err(PackageError::Invalid(format!(
                            "package `{}` depends on `{name} {version}`, lockfile has {}",
                            package.name, locked.version
                        )));
                    }
                }
            }
        }

        let mut nodes = BTreeMap::new();
        nodes.insert(
            manifest.package.name.clone(),
            PackageNode {
                name: manifest.package.name.clone(),
                version: manifest.package.version.clone(),
                source: "workspace".to_string(),
                source_hash: root_source,
                interface_hash: root_interface,
                dependencies: root_dependencies,
                own_hash: root_own,
                check_hash: ContentHash::ZERO,
                build_hash: ContentHash::ZERO,
            },
        );

        for package in &lockfile.packages {
            let source_hash = package.source_hash.unwrap_or_else(|| {
                package
                    .checksum
                    .as_deref()
                    .map(|checksum| ContentHash::new(hash_str(&format!("checksum:{checksum}"))))
                    .unwrap_or_else(|| {
                        ContentHash::new(hash_str(&format!(
                            "source:{}@{}:{}",
                            package.name, package.version, package.source
                        )))
                    })
            });
            let interface_hash = package.interface_hash.unwrap_or(source_hash);
            let own_hash = own_hash(
                &package.name,
                &package.version,
                &package.source,
                source_hash,
            )?;
            let dependencies = package.dependencies.keys().cloned().collect();
            nodes.insert(
                package.name.clone(),
                PackageNode {
                    name: package.name.clone(),
                    version: package.version.clone(),
                    source: package.source.clone(),
                    source_hash,
                    interface_hash,
                    dependencies,
                    own_hash,
                    check_hash: ContentHash::ZERO,
                    build_hash: ContentHash::ZERO,
                },
            );
        }

        for node in nodes.values() {
            for dependency in &node.dependencies {
                if !nodes.contains_key(dependency) {
                    return Err(PackageError::Invalid(format!(
                        "package `{}` depends on missing package `{dependency}`",
                        node.name
                    )));
                }
            }
        }

        let mut state = BTreeMap::new();
        let mut computed = BTreeMap::new();
        let names: Vec<String> = nodes.keys().cloned().collect();
        for name in names {
            visit(&name, &mut nodes, &mut state, &mut computed)?;
        }
        Ok(Self {
            root: manifest.package.name.clone(),
            nodes,
        })
    }

    pub fn content_hash(&self) -> ContentHash {
        ContentHash::new(hash_canonical_json(self).expect("package graph must serialize"))
    }

    pub fn edges(&self) -> Vec<(String, String)> {
        let mut edges = Vec::new();
        for node in self.nodes.values() {
            for dependency in &node.dependencies {
                edges.push((node.name.clone(), dependency.clone()));
            }
        }
        edges.sort();
        edges
    }

    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string(self)
    }

    pub fn to_json_pretty(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }

    pub fn from_json(value: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(value)
    }

    pub fn compare(&self, previous: &PackageGraph) -> PackageInvalidation {
        let mut report = PackageInvalidation::default();
        for (name, node) in &self.nodes {
            let Some(old) = previous.nodes.get(name) else {
                report.added.insert(name.clone());
                report.invalidated.insert(name.clone());
                report.rechecked.insert(name.clone());
                report.source_changed.insert(name.clone());
                report.interface_changed.insert(name.clone());
                continue;
            };
            if old.own_hash != node.own_hash {
                report.source_changed.insert(name.clone());
            }
            if old.interface_hash != node.interface_hash {
                report.interface_changed.insert(name.clone());
            }
            if old.check_hash != node.check_hash {
                report.rechecked.insert(name.clone());
            }
            if old.build_hash != node.build_hash {
                report.invalidated.insert(name.clone());
            } else {
                report.reused.insert(name.clone());
            }
        }
        for name in previous.nodes.keys() {
            if !self.nodes.contains_key(name) {
                report.removed.insert(name.clone());
            }
        }
        report
    }
}

fn own_hash(
    name: &str,
    version: &str,
    source: &str,
    source_hash: ContentHash,
) -> Result<ContentHash, PackageError> {
    Ok(ContentHash::new(
        hash_canonical_json(&(name, version, source, source_hash))
            .map_err(|error| PackageError::Invalid(error.to_string()))?,
    ))
}

fn visit(
    name: &str,
    nodes: &mut BTreeMap<String, PackageNode>,
    state: &mut BTreeMap<String, u8>,
    computed: &mut BTreeMap<String, (ContentHash, ContentHash)>,
) -> Result<(ContentHash, ContentHash), PackageError> {
    match state.get(name).copied() {
        Some(2) => {
            return computed
                .get(name)
                .copied()
                .ok_or_else(|| PackageError::Invalid(format!("missing fingerprint for `{name}`")));
        }
        Some(1) => {
            return Err(PackageError::Invalid(format!(
                "package dependency cycle involving `{name}`"
            )));
        }
        _ => {}
    }
    state.insert(name.to_string(), 1);
    let dependencies = nodes
        .get(name)
        .map(|node| node.dependencies.iter().cloned().collect::<Vec<_>>())
        .unwrap_or_default();
    let mut dependency_builds = Vec::new();
    let mut dependency_interfaces = Vec::new();
    for dependency in dependencies {
        let (_check_hash, build_hash) = visit(&dependency, nodes, state, computed)?;
        let interface_hash = nodes
            .get(&dependency)
            .map(|node| node.interface_hash)
            .unwrap_or(ContentHash::ZERO);
        dependency_interfaces.push((dependency.clone(), interface_hash));
        dependency_builds.push((dependency, build_hash));
    }
    let (own_hash, interface_hash) = nodes
        .get(name)
        .map(|node| (node.own_hash, node.interface_hash))
        .ok_or_else(|| PackageError::Invalid(format!("missing package `{name}`")))?;
    let check_hash = ContentHash::new(
        hash_canonical_json(&(own_hash, interface_hash, dependency_interfaces))
            .map_err(|error| PackageError::Invalid(error.to_string()))?,
    );
    let build_hash = ContentHash::new(
        hash_canonical_json(&(own_hash, interface_hash, &check_hash, dependency_builds))
            .map_err(|error| PackageError::Invalid(error.to_string()))?,
    );
    if let Some(node) = nodes.get_mut(name) {
        node.check_hash = check_hash;
        node.build_hash = build_hash;
    }
    state.insert(name.to_string(), 2);
    computed.insert(name.to_string(), (check_hash, build_hash));
    Ok((check_hash, build_hash))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{LockedPackage, Manifest};

    fn manifest() -> Manifest {
        Manifest::parse(
            r#"
            [package]
            name = "root"
            version = "0.1.0"
            [dependencies]
            app = "1.0"
            "#,
        )
        .unwrap()
    }

    fn lock() -> Lockfile {
        Lockfile {
            version: 1,
            packages: vec![
                LockedPackage {
                    name: "app".to_string(),
                    version: "1.0.0".to_string(),
                    source: "registry+test".to_string(),
                    checksum: Some("app-1".to_string()),
                    source_hash: Some(ContentHash::new(hash_str("app-source"))),
                    interface_hash: Some(ContentHash::new(hash_str("app-iface"))),
                    dependencies: BTreeMap::from([("lib".to_string(), "1.0.0".to_string())]),
                    publisher_public_key: None,
                },
                LockedPackage {
                    name: "lib".to_string(),
                    version: "1.0.0".to_string(),
                    source: "registry+test".to_string(),
                    checksum: Some("lib-1".to_string()),
                    source_hash: Some(ContentHash::new(hash_str("lib-source"))),
                    interface_hash: Some(ContentHash::new(hash_str("lib-iface"))),
                    dependencies: BTreeMap::new(),
                    publisher_public_key: None,
                },
            ],
        }
    }

    #[test]
    fn builds_nodes_and_edges() {
        let graph = PackageGraph::from_lockfile(&manifest(), &lock()).unwrap();
        assert_eq!(graph.root, "root");
        assert_eq!(graph.nodes.len(), 3);
        assert_eq!(
            graph.edges(),
            vec![
                ("app".to_string(), "lib".to_string()),
                ("root".to_string(), "app".to_string())
            ]
        );
        assert_ne!(graph.nodes["root"].build_hash, ContentHash::ZERO);
    }

    #[test]
    fn unchanged_graph_reuses_everything() {
        let graph = PackageGraph::from_lockfile(&manifest(), &lock()).unwrap();
        let report = graph.compare(&graph);
        assert!(report.is_clean());
        assert_eq!(report.reused.len(), 3);
        assert!(report.invalidated.is_empty());
        assert!(report.rechecked.is_empty());
    }

    #[test]
    fn source_change_invalidates_dependents_builds_but_not_checks() {
        let old = PackageGraph::from_lockfile(&manifest(), &lock()).unwrap();
        let mut changed = lock();
        changed.packages[1].source_hash = Some(ContentHash::new(hash_str("lib-source-2")));
        let new = PackageGraph::from_lockfile(&manifest(), &changed).unwrap();
        let report = new.compare(&old);
        assert!(report.source_changed.contains("lib"));
        assert!(report.invalidated.contains("lib"));
        assert!(report.invalidated.contains("app"));
        assert!(report.invalidated.contains("root"));
        assert!(report.rechecked.contains("lib"));
        assert!(!report.rechecked.contains("app"));
        assert!(!report.rechecked.contains("root"));
    }

    #[test]
    fn interface_change_invalidates_dependents_checks() {
        let old = PackageGraph::from_lockfile(&manifest(), &lock()).unwrap();
        let mut changed = lock();
        changed.packages[1].interface_hash = Some(ContentHash::new(hash_str("lib-iface-2")));
        let new = PackageGraph::from_lockfile(&manifest(), &changed).unwrap();
        let report = new.compare(&old);
        assert!(report.interface_changed.contains("lib"));
        assert!(report.rechecked.contains("lib"));
        assert!(report.rechecked.contains("app"));
        // app's public interface is explicitly unchanged, so root need not be
        // re-checked; its build still changes because app's build changed.
        assert!(!report.rechecked.contains("root"));
        assert!(report.invalidated.contains("root"));
    }

    #[test]
    fn interface_change_at_a_direct_dependency_rechecks_the_root() {
        let old = PackageGraph::from_lockfile(&manifest(), &lock()).unwrap();
        let mut changed = lock();
        changed.packages[0].interface_hash = Some(ContentHash::new(hash_str("app-iface-2")));
        let new = PackageGraph::from_lockfile(&manifest(), &changed).unwrap();
        let report = new.compare(&old);
        assert!(report.interface_changed.contains("app"));
        assert!(report.rechecked.contains("app"));
        assert!(report.rechecked.contains("root"));
    }

    #[test]
    fn rejects_version_mismatches() {
        let mut root_mismatch = lock();
        root_mismatch.packages[0].version = "2.0.0".to_string();
        assert!(PackageGraph::from_lockfile(&manifest(), &root_mismatch).is_err());

        let mut edge_mismatch = lock();
        edge_mismatch.packages[1].dependencies =
            BTreeMap::from([("app".to_string(), "9.9.9".to_string())]);
        assert!(PackageGraph::from_lockfile(&manifest(), &edge_mismatch).is_err());
    }

    #[test]
    fn rejects_missing_and_cyclic_dependencies() {
        let mut missing = lock();
        missing.packages[1].dependencies =
            BTreeMap::from([("gone".to_string(), "1.0.0".to_string())]);
        assert!(PackageGraph::from_lockfile(&manifest(), &missing).is_err());

        let mut cyclic = lock();
        cyclic.packages[1].dependencies =
            BTreeMap::from([("app".to_string(), "1.0.0".to_string())]);
        assert!(PackageGraph::from_lockfile(&manifest(), &cyclic).is_err());
    }

    #[test]
    fn reports_added_and_removed_packages() {
        let old = PackageGraph::from_lockfile(&manifest(), &lock()).unwrap();
        let mut changed = lock();
        changed.packages.pop();
        let new = PackageGraph::from_lockfile(
            &Manifest::parse(
                r#"
                [package]
                name = "root"
                version = "0.1.0"
                [dependencies]
                app = "1.0"
                "#,
            )
            .unwrap(),
            &changed,
        );
        assert!(new.is_err(), "app still references lib");

        let mut smaller = lock();
        smaller.packages[0].dependencies.clear();
        smaller.packages[1].dependencies.clear();
        smaller.packages.pop();
        let new = PackageGraph::from_lockfile(&manifest(), &smaller).unwrap();
        let report = new.compare(&old);
        assert!(report.removed.contains("lib"));
        assert!(report.invalidated.contains("app"));
    }
}
