//! Worker capacity and action admission.
//!
//! A worker declares static resources (CPU count, memory and whether it runs
//! actions in a sandbox). A queued action declares the minimum resources it
//! needs. Admission is a pure predicate so the database, server, client and
//! worker can apply exactly the same rule.

use serde::{Deserialize, Serialize};

/// Static capacity declared by a remote worker.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkerResources {
    pub cpus: u32,
    pub memory_mb: u64,
    /// Whether this worker executes actions inside an isolated sandbox.
    pub sandbox: bool,
}

impl WorkerResources {
    pub const MIN_CPUS: u32 = 1;
    pub const MAX_CPUS: u32 = 1024;
    pub const MIN_MEMORY_MB: u64 = 64;
    pub const MAX_MEMORY_MB: u64 = 4 * 1024 * 1024;

    pub fn new(cpus: u32, memory_mb: u64, sandbox: bool) -> Self {
        Self {
            cpus,
            memory_mb,
            sandbox,
        }
    }

    /// Validate a declaration before it is stored or used for admission.
    pub fn validate(&self) -> Result<(), String> {
        if !(Self::MIN_CPUS..=Self::MAX_CPUS).contains(&self.cpus) {
            return Err(format!(
                "cpus must be between {} and {}, got {}",
                Self::MIN_CPUS,
                Self::MAX_CPUS,
                self.cpus
            ));
        }
        if !(Self::MIN_MEMORY_MB..=Self::MAX_MEMORY_MB).contains(&self.memory_mb) {
            return Err(format!(
                "memory_mb must be between {} and {}, got {}",
                Self::MIN_MEMORY_MB,
                Self::MAX_MEMORY_MB,
                self.memory_mb
            ));
        }
        Ok(())
    }
}

impl Default for WorkerResources {
    fn default() -> Self {
        Self::new(1, 1024, false)
    }
}

/// Scheduling priority for queued build actions.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionPriority {
    Background = 0,
    #[default]
    Foreground = 1,
    Interactive = 2,
}

impl ActionPriority {
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "background" | "bg" | "low" => Some(Self::Background),
            "foreground" | "normal" | "default" => Some(Self::Foreground),
            "interactive" | "high" => Some(Self::Interactive),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Background => "background",
            Self::Foreground => "foreground",
            Self::Interactive => "interactive",
        }
    }

    pub fn as_i64(self) -> i64 {
        self as i64
    }

    pub fn from_i64(value: i64) -> Self {
        match value {
            0 => Self::Background,
            2 => Self::Interactive,
            _ => Self::Foreground,
        }
    }
}

/// Live pressure reported by a worker heartbeat.
///
/// `load_percent` is the host load average scaled by 100 (load 2.5 -> 250).
/// `available_memory_mb` is the host memory currently available for new work.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkerPressure {
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub load_percent: u32,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub available_memory_mb: u64,
}

impl WorkerPressure {
    pub fn new(load_percent: u32, available_memory_mb: u64) -> Self {
        Self {
            load_percent,
            available_memory_mb,
        }
    }

    /// Whether this worker is currently too loaded to accept a new action.
    pub fn admission_failure(
        &self,
        resources: &WorkerResources,
        min_memory_mb: u64,
    ) -> Option<String> {
        let cpu_budget = resources.cpus.saturating_mul(100);
        if cpu_budget > 0 && self.load_percent >= cpu_budget {
            return Some(format!(
                "host load {}% exceeds the worker's {} CPU budget",
                self.load_percent, resources.cpus
            ));
        }
        if self.available_memory_mb > 0
            && min_memory_mb > 0
            && min_memory_mb > self.available_memory_mb
        {
            return Some(format!(
                "action needs {} MiB but the host has only {} MiB available",
                min_memory_mb, self.available_memory_mb
            ));
        }
        None
    }
}

/// Minimum resources an action requires from the worker that claims it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionRequirements {
    /// Capability tags that must all be present on the worker.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub capabilities: Vec<String>,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub min_cpus: u32,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub min_memory_mb: u64,
    #[serde(default, skip_serializing_if = "is_false")]
    pub sandbox: bool,
    /// Maximum compiler threads the action may use. `0` leaves the worker
    /// default in place. A non-zero value also requires a worker with at least
    /// that many declared CPUs.
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub max_threads: u32,
}

fn is_zero_u32(value: &u32) -> bool {
    *value == 0
}

fn is_zero_u64(value: &u64) -> bool {
    *value == 0
}

fn is_false(value: &bool) -> bool {
    !*value
}

impl ActionRequirements {
    pub fn with_capability(mut self, capability: impl Into<String>) -> Self {
        let capability = normalize_capability(&capability.into());
        if !capability.is_empty() && !self.capabilities.contains(&capability) {
            self.capabilities.push(capability);
        }
        self
    }

    pub fn with_cpus(mut self, cpus: u32) -> Self {
        self.min_cpus = cpus;
        self
    }

    pub fn with_memory_mb(mut self, memory_mb: u64) -> Self {
        self.min_memory_mb = memory_mb;
        self
    }

    pub fn with_sandbox(mut self, sandbox: bool) -> Self {
        self.sandbox = sandbox;
        self
    }

    pub fn with_max_threads(mut self, max_threads: u32) -> Self {
        self.max_threads = max_threads;
        self
    }

    pub fn is_empty(&self) -> bool {
        self.capabilities.is_empty()
            && self.min_cpus == 0
            && self.min_memory_mb == 0
            && !self.sandbox
            && self.max_threads == 0
    }

    /// Normalize tags and sort them so requirements have a canonical shape.
    pub fn normalize(&mut self) {
        self.capabilities = self
            .capabilities
            .iter()
            .map(|capability| normalize_capability(capability))
            .filter(|capability| !capability.is_empty())
            .collect();
        self.capabilities.sort();
        self.capabilities.dedup();
    }

    pub fn validate(&self) -> Result<(), String> {
        for capability in &self.capabilities {
            validate_capability(capability)?;
        }
        if self.min_cpus > WorkerResources::MAX_CPUS {
            return Err(format!(
                "min_cpus must not exceed {}, got {}",
                WorkerResources::MAX_CPUS,
                self.min_cpus
            ));
        }
        if self.min_memory_mb > WorkerResources::MAX_MEMORY_MB {
            return Err(format!(
                "min_memory_mb must not exceed {}, got {}",
                WorkerResources::MAX_MEMORY_MB,
                self.min_memory_mb
            ));
        }
        if self.max_threads > WorkerResources::MAX_CPUS {
            return Err(format!(
                "max_threads must not exceed {}, got {}",
                WorkerResources::MAX_CPUS,
                self.max_threads
            ));
        }
        if self.sandbox && self.min_memory_mb == 0 {
            // Requiring a sandbox also needs a positive memory declaration so a
            // worker cannot claim a sandbox action without a real capacity.
            return Err("sandbox requirements must declare min_memory_mb".to_string());
        }
        Ok(())
    }

    /// Return `None` when the worker satisfies every requirement, otherwise a
    /// human-readable explanation suitable for a blocked-action diagnostic.
    pub fn admission_failure(
        &self,
        worker_capabilities: &[String],
        resources: &WorkerResources,
    ) -> Option<String> {
        let missing = self
            .capabilities
            .iter()
            .filter(|required| {
                !worker_capabilities
                    .iter()
                    .any(|capability| capability.eq_ignore_ascii_case(required))
            })
            .cloned()
            .collect::<Vec<_>>();
        if !missing.is_empty() {
            return Some(format!(
                "worker is missing capabilities: {}",
                missing.join(", ")
            ));
        }
        if resources.cpus < self.min_cpus {
            return Some(format!(
                "action needs {} CPUs, worker has {}",
                self.min_cpus, resources.cpus
            ));
        }
        if resources.memory_mb < self.min_memory_mb {
            return Some(format!(
                "action needs {} MiB, worker has {} MiB",
                self.min_memory_mb, resources.memory_mb
            ));
        }
        if self.max_threads > resources.cpus {
            return Some(format!(
                "action requests up to {} compiler threads, worker has {} CPUs",
                self.max_threads, resources.cpus
            ));
        }
        if self.sandbox && !resources.sandbox {
            return Some("action requires a sandboxed worker".to_string());
        }
        None
    }

    pub fn matches(&self, worker_capabilities: &[String], resources: &WorkerResources) -> bool {
        self.admission_failure(worker_capabilities, resources)
            .is_none()
    }

    /// Merge two requirement sets conservatively. Used when an already queued
    /// action is requested again by another client.
    pub fn merge(&mut self, other: &ActionRequirements) {
        self.capabilities.extend(other.capabilities.iter().cloned());
        self.normalize();
        self.min_cpus = self.min_cpus.max(other.min_cpus);
        self.min_memory_mb = self.min_memory_mb.max(other.min_memory_mb);
        self.sandbox |= other.sandbox;
        self.max_threads = self.max_threads.max(other.max_threads);
    }
}

pub fn normalize_capability(capability: &str) -> String {
    capability.trim().to_ascii_lowercase()
}

pub fn validate_capability(capability: &str) -> Result<(), String> {
    if capability.is_empty() {
        return Err("capability must not be empty".to_string());
    }
    if capability.len() > 64 {
        return Err(format!(
            "capability `{capability}` is longer than 64 characters"
        ));
    }
    if capability.contains(',') {
        return Err(format!(
            "capability `{capability}` must not contain a comma"
        ));
    }
    if capability
        .chars()
        .any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return Err(format!(
            "capability `{capability}` must not contain whitespace or control characters"
        ));
    }
    Ok(())
}

pub fn normalize_capabilities(capabilities: &[String]) -> Result<Vec<String>, String> {
    let mut normalized = Vec::with_capacity(capabilities.len());
    for capability in capabilities {
        let capability = normalize_capability(capability);
        validate_capability(&capability)?;
        normalized.push(capability);
    }
    normalized.sort();
    normalized.dedup();
    Ok(normalized)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn worker(cpus: u32, memory_mb: u64, sandbox: bool) -> WorkerResources {
        WorkerResources::new(cpus, memory_mb, sandbox)
    }

    #[test]
    fn empty_requirements_match_every_worker() {
        let requirements = ActionRequirements::default();
        assert!(requirements.is_empty());
        assert!(requirements.matches(&[], &worker(1, 64, false)));
    }

    #[test]
    fn capabilities_are_case_insensitive_tags() {
        let requirements = ActionRequirements::default().with_capability("Arm64");
        assert_eq!(requirements.capabilities, vec!["arm64"]);
        assert!(requirements.matches(&["arm64".to_string()], &worker(1, 1024, false)));
        assert!(!requirements.matches(&["x86_64".to_string()], &worker(1, 1024, false)));
        let reason = requirements
            .admission_failure(&["x86_64".to_string()], &worker(1, 1024, false))
            .unwrap();
        assert!(reason.contains("arm64"), "{reason}");
    }

    #[test]
    fn cpu_memory_and_sandbox_are_checked() {
        let requirements = ActionRequirements {
            capabilities: Vec::new(),
            min_cpus: 4,
            min_memory_mb: 4096,
            sandbox: true,
            max_threads: 0,
        };
        let reason = requirements
            .admission_failure(&[], &worker(2, 8192, true))
            .unwrap();
        assert!(reason.contains("4 CPUs"), "{reason}");
        let reason = requirements
            .admission_failure(&[], &worker(8, 2048, true))
            .unwrap();
        assert!(reason.contains("4096 MiB"), "{reason}");
        let reason = requirements
            .admission_failure(&[], &worker(8, 8192, false))
            .unwrap();
        assert!(reason.contains("sandbox"), "{reason}");
        assert!(requirements.matches(&[], &worker(4, 4096, true)));
    }

    #[test]
    fn merge_takes_the_most_demanding_requirements() {
        let mut left = ActionRequirements::default()
            .with_capability("arm64")
            .with_cpus(2)
            .with_memory_mb(1024)
            .with_max_threads(2);
        let right = ActionRequirements::default()
            .with_capability("gpu")
            .with_cpus(4)
            .with_memory_mb(2048)
            .with_sandbox(true)
            .with_max_threads(8);
        left.merge(&right);
        assert_eq!(left.capabilities, vec!["arm64", "gpu"]);
        assert_eq!(left.min_cpus, 4);
        assert_eq!(left.min_memory_mb, 2048);
        assert_eq!(left.max_threads, 8);
        assert!(left.sandbox);
    }

    #[test]
    fn max_threads_is_a_worker_capacity_requirement() {
        let requirements = ActionRequirements::default().with_max_threads(4);
        assert!(requirements.matches(&[], &worker(4, 1024, false)));
        let reason = requirements
            .admission_failure(&[], &worker(2, 1024, false))
            .unwrap();
        assert!(reason.contains("4 compiler threads"), "{reason}");
        assert!(ActionRequirements::default()
            .with_max_threads(WorkerResources::MAX_CPUS + 1)
            .validate()
            .is_err());
    }

    #[test]
    fn invalid_declarations_are_rejected() {
        assert!(WorkerResources::new(0, 1024, false).validate().is_err());
        assert!(WorkerResources::new(1, 8, false).validate().is_err());
        assert!(ActionRequirements::default()
            .with_capability("bad tag")
            .validate()
            .is_err());
        assert!(ActionRequirements::default()
            .with_capability("a,b")
            .validate()
            .is_err());
        assert!(ActionRequirements {
            sandbox: true,
            ..ActionRequirements::default()
        }
        .validate()
        .is_err());
    }

    #[test]
    fn capability_normalization_sorts_and_deduplicates() {
        let normalized = normalize_capabilities(&[
            " Arm64 ".to_string(),
            "gpu".to_string(),
            "arm64".to_string(),
        ])
        .unwrap();
        assert_eq!(normalized, vec!["arm64", "gpu"]);
    }
}
