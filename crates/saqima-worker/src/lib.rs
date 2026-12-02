//! Worker-side sandbox for remote build actions.
//!
//! The global manager decides *whether* a worker may claim an action from its
//! declared resources. This crate enforces the worker side of that contract:
//! each action runs in a fresh directory tree with a scrubbed environment and
//! OS resource limits, so two actions cannot observe each other's files or
//! inherited secrets.
//!
//! The sandbox is intentionally process-local and portable. It does not create
//! a virtual machine or a network namespace; hard filesystem isolation remains
//! the operator's responsibility (container, jail, VM). It does guarantee:
//!
//! * a unique, empty working directory per action;
//! * `HOME`/`TMPDIR` inside that directory;
//! * an environment allowlist copied from the worker, not the caller;
//! * `RLIMIT_CPU` (and `RLIMIT_AS` on Linux) for the action process tree;
//! * bounded, retained logs on failure.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use saqima_common::{WorkerPressure, WorkerResources};
use thiserror::Error;

mod cancel;
pub use cancel::{run_child_cancellable, CancellationToken, ChildOutcome};

#[derive(Debug, Error)]
pub enum SandboxError {
    #[error("invalid worker resources: {0}")]
    InvalidResources(String),
    #[error("I/O error at {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("failed to configure process limits: {0}")]
    Limits(String),
}

pub type Result<T> = std::result::Result<T, SandboxError>;

/// Environment variables a sandboxed action may inherit. Everything else is
/// removed, including credentials and compiler cache locations.
pub const ALLOWED_ENV: &[&str] = &["PATH", "LANG", "LC_ALL", "TERM"];

#[derive(Debug, Clone)]
pub struct SandboxConfig {
    /// Root under which per-action directories are created.
    pub root: PathBuf,
    pub resources: WorkerResources,
    /// Hard CPU time limit for the action process tree.
    pub cpu_seconds: u64,
    /// Keep the action directory after the worker is done. Failure logs are
    /// retained by the caller; this is for manual debugging.
    pub keep: bool,
}

impl SandboxConfig {
    pub fn new(root: impl Into<PathBuf>, resources: WorkerResources) -> Self {
        Self {
            root: root.into(),
            resources,
            cpu_seconds: 600,
            keep: false,
        }
    }

    pub fn with_cpu_seconds(mut self, seconds: u64) -> Self {
        self.cpu_seconds = seconds;
        self
    }

    pub fn keep(mut self, keep: bool) -> Self {
        self.keep = keep;
        self
    }
}

/// One isolated action workspace.
#[derive(Debug, Clone)]
pub struct Sandbox {
    directory: PathBuf,
    work: PathBuf,
    home: PathBuf,
    tmp: PathBuf,
    log: PathBuf,
    cpu_seconds: u64,
    memory_mb: u64,
    keep: bool,
}

impl Sandbox {
    pub fn create(config: &SandboxConfig, action_key: &str) -> Result<Self> {
        config
            .resources
            .validate()
            .map_err(SandboxError::InvalidResources)?;
        if config.cpu_seconds == 0 {
            return Err(SandboxError::InvalidResources(
                "cpu_seconds must be positive".to_string(),
            ));
        }
        std::fs::create_dir_all(&config.root).map_err(|source| SandboxError::Io {
            path: config.root.clone(),
            source,
        })?;
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        // The clock can return the same value for concurrent creates (its
        // resolution is coarser than a nanosecond on most platforms). Add a
        // process-local sequence number so two actions can never share a
        // sandbox directory, which would mix their files and logs.
        let sequence = next_sandbox_sequence();
        let name = format!(
            "{}-{}-{unique}-{sequence}",
            sanitize(action_key),
            std::process::id()
        );
        let directory = config.root.join(name);
        let work = directory.join("work");
        let home = directory.join("home");
        let tmp = directory.join("tmp");
        for path in [&work, &home, &tmp] {
            std::fs::create_dir_all(path).map_err(|source| SandboxError::Io {
                path: path.clone(),
                source,
            })?;
        }
        let log = directory.join("action.log");
        let metadata = format!(
            "{{\n  \"action_key\": {},\n  \"cpus\": {},\n  \"memory_mb\": {},\n  \"cpu_limit_seconds\": {}\n}}\n",
            serde_json_string(action_key),
            config.resources.cpus,
            config.resources.memory_mb,
            config.cpu_seconds
        );
        std::fs::write(directory.join("sandbox.json"), metadata).map_err(|source| {
            SandboxError::Io {
                path: directory.join("sandbox.json"),
                source,
            }
        })?;
        Ok(Self {
            directory,
            work,
            home,
            tmp,
            log,
            cpu_seconds: config.cpu_seconds,
            memory_mb: config.resources.memory_mb,
            keep: config.keep,
        })
    }

    pub fn directory(&self) -> &Path {
        &self.directory
    }

    pub fn work_dir(&self) -> &Path {
        &self.work
    }

    pub fn home_dir(&self) -> &Path {
        &self.home
    }

    pub fn tmp_dir(&self) -> &Path {
        &self.tmp
    }

    pub fn log_path(&self) -> &Path {
        &self.log
    }

    /// Build a command with a clean environment, the sandbox working directory
    /// and OS limits applied before `exec`.
    pub fn command(&self, program: impl AsRef<Path>) -> Result<Command> {
        let mut command = Command::new(program.as_ref());
        command.current_dir(&self.work);
        command.env_clear();
        for key in ALLOWED_ENV {
            if let Ok(value) = std::env::var(key) {
                command.env(key, value);
            }
        }
        // `clang` must be found even when the caller supplied no PATH.
        if std::env::var_os("PATH").is_none() {
            command.env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin");
        }
        command
            .env("HOME", &self.home)
            .env("TMPDIR", &self.tmp)
            .env("TMP", &self.tmp)
            .env("TEMP", &self.tmp)
            .env("SAQIMA_SANDBOX", "1")
            .env("RUST_BACKTRACE", "0");
        apply_limits(&mut command, self.cpu_seconds, self.memory_mb)?;
        Ok(command)
    }

    /// Read the tail of the sandbox log, bounded so a hostile action cannot
    /// exhaust memory through a giant log.
    pub fn log_tail(&self, max_bytes: usize) -> String {
        use std::io::{Read, Seek, SeekFrom};
        let Ok(mut file) = std::fs::File::open(&self.log) else {
            return String::new();
        };
        let Ok(metadata) = file.metadata() else {
            return String::new();
        };
        let start = metadata.len().saturating_sub(max_bytes as u64);
        if file.seek(SeekFrom::Start(start)).is_err() {
            return String::new();
        }
        let mut bytes = Vec::new();
        if file.read_to_end(&mut bytes).is_err() {
            return String::new();
        }
        // Do not lose the tail if the cut lands inside a UTF-8 code point.
        match String::from_utf8(bytes) {
            Ok(text) => text,
            Err(error) => String::from_utf8_lossy(error.as_bytes()).into_owned(),
        }
    }

    pub fn append_log(&self, bytes: &[u8]) {
        use std::io::Write;
        const MAX_LOG_BYTES: u64 = 16 * 1024 * 1024;
        let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.log)
        else {
            return;
        };
        let existing = file.metadata().map(|metadata| metadata.len()).unwrap_or(0);
        if existing >= MAX_LOG_BYTES {
            return;
        }
        let remaining = (MAX_LOG_BYTES - existing) as usize;
        if bytes.len() > remaining {
            let _ = file.write_all(&bytes[..remaining]);
            let _ = file.write_all(b"\n[log truncated]\n");
        } else {
            let _ = file.write_all(bytes);
        }
    }

    /// Return the action directory without removing it. Used for failed
    /// actions so operators can inspect the log and intermediate files.
    pub fn preserve(self) -> PathBuf {
        self.directory
    }

    /// Remove the action directory. Kept sandboxes are returned so the caller
    /// can print their location.
    pub fn finish(self) -> std::result::Result<Option<PathBuf>, SandboxError> {
        if self.keep {
            return Ok(Some(self.directory));
        }
        match std::fs::remove_dir_all(&self.directory) {
            Ok(()) => Ok(None),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(source) => Err(SandboxError::Io {
                path: self.directory,
                source,
            }),
        }
    }
}

/// Detect the worker's CPU and memory capacity for registration defaults.
pub fn detect_resources() -> WorkerResources {
    let cpus = std::thread::available_parallelism()
        .map(|count| count.get() as u32)
        .unwrap_or(1)
        .clamp(WorkerResources::MIN_CPUS, WorkerResources::MAX_CPUS);
    WorkerResources::new(cpus, detect_memory_mb(), false)
}

pub fn detect_memory_mb() -> u64 {
    let detected = if cfg!(target_os = "macos") {
        Command::new("sysctl")
            .args(["-n", "hw.memsize"])
            .output()
            .ok()
            .and_then(|output| String::from_utf8(output.stdout).ok())
            .and_then(|text| text.trim().parse::<u64>().ok())
            .map(|bytes| bytes / (1024 * 1024))
    } else if cfg!(target_os = "linux") {
        std::fs::read_to_string("/proc/meminfo")
            .ok()
            .and_then(|text| {
                text.lines().find_map(|line| {
                    let rest = line.strip_prefix("MemTotal:")?;
                    let kib = rest.split_whitespace().next()?.parse::<u64>().ok()?;
                    Some(kib / 1024)
                })
            })
    } else {
        None
    };
    detected.unwrap_or(1024).clamp(
        WorkerResources::MIN_MEMORY_MB,
        WorkerResources::MAX_MEMORY_MB,
    )
}

/// Stable host identity for per-host scheduling quotas.
pub fn detect_hostname() -> String {
    std::env::var("HOSTNAME")
        .or_else(|_| std::env::var("HOST"))
        .ok()
        .filter(|host| !host.trim().is_empty())
        .or_else(|| {
            Command::new("hostname")
                .output()
                .ok()
                .and_then(|output| String::from_utf8(output.stdout).ok())
                .map(|host| host.trim().to_string())
                .filter(|host| !host.is_empty())
        })
        .unwrap_or_else(|| "unknown".to_string())
}

/// Sample live host pressure for a heartbeat.
pub fn detect_pressure() -> WorkerPressure {
    WorkerPressure::new(detect_load_percent(), detect_available_memory_mb())
}

/// Host load average scaled by 100 (load 2.5 -> 250).
pub fn detect_load_percent() -> u32 {
    let load = if cfg!(target_os = "macos") {
        Command::new("sysctl")
            .args(["-n", "vm.loadavg"])
            .output()
            .ok()
            .and_then(|output| String::from_utf8(output.stdout).ok())
            .and_then(|text| {
                text.split_whitespace()
                    .find_map(|part| part.parse::<f64>().ok())
            })
    } else if cfg!(target_os = "linux") {
        std::fs::read_to_string("/proc/loadavg")
            .ok()
            .and_then(|text| text.split_whitespace().next()?.parse::<f64>().ok())
    } else {
        None
    };
    load.map(|load| (load * 100.0).round().clamp(0.0, u32::MAX as f64) as u32)
        .unwrap_or(0)
}

/// Memory currently available for new work, in MiB.
pub fn detect_available_memory_mb() -> u64 {
    let available = if cfg!(target_os = "macos") {
        let page_size = Command::new("sysctl")
            .args(["-n", "hw.pagesize"])
            .output()
            .ok()
            .and_then(|output| String::from_utf8(output.stdout).ok())
            .and_then(|text| text.trim().parse::<u64>().ok())
            .unwrap_or(4096);
        Command::new("vm_stat")
            .output()
            .ok()
            .and_then(|output| String::from_utf8(output.stdout).ok())
            .and_then(|text| {
                let mut pages = 0u64;
                for line in text.lines() {
                    let is_available = line.starts_with("Pages free:")
                        || line.starts_with("Pages inactive:")
                        || line.starts_with("Pages speculative:");
                    if !is_available {
                        continue;
                    }
                    let value = line
                        .split(':')
                        .nth(1)?
                        .trim()
                        .trim_end_matches('.')
                        .parse::<u64>()
                        .ok()?;
                    pages = pages.saturating_add(value);
                }
                Some(pages.saturating_mul(page_size) / (1024 * 1024))
            })
    } else if cfg!(target_os = "linux") {
        std::fs::read_to_string("/proc/meminfo")
            .ok()
            .and_then(|text| {
                text.lines().find_map(|line| {
                    let rest = line.strip_prefix("MemAvailable:")?;
                    let kib = rest.split_whitespace().next()?.parse::<u64>().ok()?;
                    Some(kib / 1024)
                })
            })
    } else {
        None
    };
    available.unwrap_or_else(detect_memory_mb)
}

fn next_sandbox_sequence() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

fn sanitize(value: &str) -> String {
    let mut sanitized = value
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_'))
        .take(48)
        .collect::<String>();
    if sanitized.is_empty() {
        sanitized.push_str("action");
    }
    sanitized
}

fn serde_json_string(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len() + 2);
    escaped.push('"');
    for ch in value.chars() {
        match ch {
            '"' => escaped.push_str("\\\""),
            '\\' => escaped.push_str("\\\\"),
            '\n' => escaped.push_str("\\n"),
            '\r' => escaped.push_str("\\r"),
            ch if ch.is_control() => escaped.push_str(&format!("\\u{:04x}", ch as u32)),
            ch => escaped.push(ch),
        }
    }
    escaped.push('"');
    escaped
}

#[cfg(unix)]
#[cfg_attr(not(target_os = "linux"), allow(unused_variables))]
fn apply_limits(command: &mut Command, cpu_seconds: u64, memory_mb: u64) -> Result<()> {
    use std::os::unix::process::CommandExt;

    let cpu = libc::rlimit {
        rlim_cur: cpu_seconds as libc::rlim_t,
        rlim_max: cpu_seconds as libc::rlim_t,
    };
    let memory = libc::rlimit {
        rlim_cur: (memory_mb.saturating_mul(1024 * 1024)) as libc::rlim_t,
        rlim_max: (memory_mb.saturating_mul(1024 * 1024)) as libc::rlim_t,
    };
    // `pre_exec` runs in the forked child before exec. Logging there is not
    // async-signal-safe, so failures are reported through errno only.
    unsafe {
        command.pre_exec(move || {
            if libc::setrlimit(libc::RLIMIT_CPU, &cpu) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            #[cfg(target_os = "linux")]
            if libc::setrlimit(libc::RLIMIT_AS, &memory) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            let core = libc::rlimit {
                rlim_cur: 0,
                rlim_max: 0,
            };
            if libc::setrlimit(libc::RLIMIT_CORE, &core) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    Ok(())
}

#[cfg(not(unix))]
fn apply_limits(_command: &mut Command, _cpu_seconds: u64, _memory_mb: u64) -> Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> SandboxConfig {
        let root = tempfile::tempdir().unwrap().keep();
        SandboxConfig::new(root, WorkerResources::new(2, 2048, true))
    }

    #[test]
    fn creates_a_unique_isolated_tree_per_action() {
        let config = config();
        let first = Sandbox::create(&config, "action-1").unwrap();
        let second = Sandbox::create(&config, "action-1").unwrap();
        assert_ne!(first.directory(), second.directory());
        assert!(first.work_dir().is_dir());
        assert!(first.home_dir().is_dir());
        assert!(first.tmp_dir().is_dir());
        assert!(first.work_dir().starts_with(&config.root));
        assert!(first.directory().join("sandbox.json").is_file());
        let metadata = std::fs::read_to_string(first.directory().join("sandbox.json")).unwrap();
        assert!(metadata.contains("\"memory_mb\": 2048"), "{metadata}");
        let directory = first.directory().to_path_buf();
        first.finish().unwrap();
        assert!(!directory.exists());
        second.finish().unwrap();
    }

    #[test]
    fn concurrent_sandboxes_never_share_a_directory() {
        let config = config();
        let mut handles = Vec::new();
        for _ in 0..32 {
            let config = config.clone();
            handles.push(std::thread::spawn(move || {
                let sandbox = Sandbox::create(&config, "same-key").unwrap();
                let directory = sandbox.directory().to_path_buf();
                sandbox.finish().unwrap();
                directory
            }));
        }
        let directories = handles
            .into_iter()
            .map(|handle| handle.join().unwrap())
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(directories.len(), 32);
    }

    #[test]
    fn command_uses_an_environment_allowlist_and_the_sandbox_cwd() {
        let sandbox = Sandbox::create(&config(), "env-action").unwrap();
        let command = sandbox.command("/usr/bin/env").unwrap();
        let env = command
            .get_envs()
            .map(|(key, value)| {
                (
                    key.to_string_lossy().to_string(),
                    value.map(|value| value.to_string_lossy().to_string()),
                )
            })
            .collect::<Vec<_>>();
        assert!(env.iter().any(|(key, _)| key == "HOME"));
        assert!(env.iter().any(|(key, _)| key == "TMPDIR"));
        assert!(env.iter().any(|(key, _)| key == "SAQIMA_SANDBOX"));
        assert!(!env.iter().any(|(key, _)| key == "AWS_SECRET_ACCESS_KEY"));
        assert_eq!(
            command.get_current_dir(),
            Some(sandbox.work_dir()),
            "action must run in its work directory"
        );
        let home = env
            .iter()
            .find(|(key, _)| key == "HOME")
            .and_then(|(_, value)| value.clone())
            .unwrap();
        assert_eq!(PathBuf::from(home), sandbox.home_dir());
        sandbox.finish().unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn applies_cpu_limit_and_runs_in_the_sandbox() {
        let config = config().with_cpu_seconds(7);
        let sandbox = Sandbox::create(&config, "limit-action").unwrap();
        let output = sandbox
            .command("/bin/sh")
            .unwrap()
            .args(["-c", "ulimit -t; pwd -P"])
            .output()
            .unwrap();
        assert!(output.status.success());
        let stdout = String::from_utf8_lossy(&output.stdout);
        let mut lines = stdout.lines();
        assert_eq!(lines.next(), Some("7"));
        let cwd = lines.next().unwrap();
        assert_eq!(
            std::fs::canonicalize(cwd).unwrap(),
            std::fs::canonicalize(sandbox.work_dir()).unwrap()
        );
        sandbox.finish().unwrap();
    }

    #[test]
    fn rejects_invalid_capacity_and_cpu_budget() {
        let root = tempfile::tempdir().unwrap();
        let invalid = SandboxConfig::new(root.path(), WorkerResources::new(0, 1024, true));
        assert!(Sandbox::create(&invalid, "bad").is_err());
        let invalid = SandboxConfig::new(root.path(), WorkerResources::new(1, 1024, true))
            .with_cpu_seconds(0);
        assert!(Sandbox::create(&invalid, "bad").is_err());
    }

    #[test]
    fn log_tail_is_bounded_and_keep_preserves_the_tree() {
        let config = SandboxConfig::new(
            tempfile::tempdir().unwrap().keep(),
            WorkerResources::new(1, 1024, true),
        )
        .keep(true);
        let sandbox = Sandbox::create(&config, "log-action").unwrap();
        sandbox.append_log(b"first line\nsecond line\n");
        assert_eq!(sandbox.log_tail(12), "second line\n");
        sandbox.append_log(&vec![b'x'; 64 * 1024]);
        assert_eq!(sandbox.log_tail(16).len(), 16);
        let path = sandbox.finish().unwrap().expect("kept sandbox path");
        assert!(path.is_dir());
        std::fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn detected_resources_are_valid_defaults() {
        let resources = detect_resources();
        assert!(resources.validate().is_ok());
        assert!(resources.cpus >= 1);
        assert!(resources.memory_mb >= 64);
        let pressure = detect_pressure();
        assert!(pressure.available_memory_mb >= 1);
    }
}
