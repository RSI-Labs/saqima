//! `saq` — the Saqima toolchain entry point.
//!
//! The v0 CLI is a thin composition layer: every command calls a library crate
//! that can also be used by the language server, the build coordinator or a
//! future IDE.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result};
use clap::{Args, Parser, Subcommand, ValueEnum};
use saqima_build::{ActionCache, ActionKind, ActionSpec};
use saqima_client::{
    scan_inventory, wait_for_action_artifact, ClientConfig, GlobalManager, HttpGlobalManager,
    LocalCache, PackagePrepareOptions,
};
use saqima_codegen_llvm::{
    compile_ir_text_to_executable, emit_c_header, CodegenBackend, CodegenOptions, OptLevel,
    StubBackend,
};
use saqima_common::{
    hash_bytes, hash_canonical_json, ActionPriority, ActionRequirements, ContentHash,
    WorkerResources,
};
use saqima_db::{now_unix, ArtifactVariantRecord, ClientKind};
use saqima_dbg::{DebugBuildOptions, DebugSession};
use saqima_doc::generate as generate_docs;
use saqima_driver::c_header_import::{
    import_c_header_with_options, sanitize_module_name, HeaderImportOptions,
};
use saqima_driver::{debug_map_from_program, Compiler, CompilerFingerprint, Project, ThinLtoIndex};
use saqima_format::format_source;
use saqima_lint::{line_column, lint_source_with, LintOptions};
use saqima_package::{
    path_dependency_roots, resolve_manifest, vendor_packages, vendor_packages_with_blobs_filtered,
    Lockfile, Manifest, PackageCache, PackageGraph, PackageSigner, PackageTrustStore,
    RegistryIndex, VendorArtifactPolicy, VendorBundle,
};
use saqima_query::QueryDatabase;
use saqima_registry::RegistryClient;
use saqima_server::{DownloadStrategy, ServerConfig};
use saqima_test::{discover_tests, run_path, TestOptions};
use saqima_worker::{
    detect_hostname, detect_pressure, detect_resources, run_child_cancellable, CancellationToken,
    Sandbox, SandboxConfig,
};

#[derive(Debug, Parser)]
#[command(
    name = "saq",
    version,
    about = "Saqima compiler, package manager and global build coordinator"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

/// Offline project dependency options for build/run.
#[derive(Debug, Clone)]
struct DependencyBuildOptions {
    offline: bool,
    lockfile: Option<PathBuf>,
    vendor: Option<PathBuf>,
    package_cache: PathBuf,
    require_signature: bool,
}

/// Scheduler admission requirements for remote actions.
#[derive(Debug, Clone, Default, Args)]
struct RemoteRequirementsArgs {
    /// Repeatable capability tag the worker must declare, e.g. `arm64`.
    #[arg(long = "require-capability", value_name = "TAG")]
    capabilities: Vec<String>,
    /// Minimum CPU count on the worker.
    #[arg(long, default_value_t = 0)]
    min_cpus: u32,
    /// Minimum worker memory in MiB.
    #[arg(long, default_value_t = 0)]
    min_memory_mb: u64,
    /// Maximum compiler threads the action may use (0 = worker default).
    #[arg(long, default_value_t = 0)]
    max_threads: u32,
    /// Require a worker that executes actions in a sandbox.
    #[arg(long)]
    require_sandbox: bool,
    /// Scheduler priority: background, foreground or interactive.
    #[arg(long, value_enum, default_value_t = PriorityArg::Foreground)]
    priority: PriorityArg,
    /// POST the action result to this HTTP(S) URL on completion/failure.
    #[arg(long)]
    callback_url: Option<String>,
}

impl RemoteRequirementsArgs {
    fn to_requirements(&self) -> Result<ActionRequirements> {
        let mut requirements = ActionRequirements {
            capabilities: self.capabilities.clone(),
            min_cpus: self.min_cpus,
            min_memory_mb: self.min_memory_mb,
            sandbox: self.require_sandbox,
            max_threads: self.max_threads,
        };
        requirements.normalize();
        if requirements.sandbox && requirements.min_memory_mb == 0 {
            anyhow::bail!(
                "--require-sandbox needs --min-memory-mb so the worker declares a bounded capacity"
            );
        }
        requirements
            .validate()
            .map_err(|message| anyhow::anyhow!("invalid remote requirements: {message}"))?;
        Ok(requirements)
    }

    fn priority(&self) -> ActionPriority {
        self.priority.into_action()
    }
}

#[derive(Debug, Clone, Copy, ValueEnum, Default)]
enum PriorityArg {
    Background,
    #[default]
    Foreground,
    Interactive,
}

impl PriorityArg {
    fn into_action(self) -> ActionPriority {
        match self {
            Self::Background => ActionPriority::Background,
            Self::Foreground => ActionPriority::Foreground,
            Self::Interactive => ActionPriority::Interactive,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, ValueEnum)]
enum DebugFormatArg {
    #[default]
    Dwarf,
    SplitDwarf,
    Pdb,
}

impl DebugFormatArg {
    fn into_codegen(self) -> saqima_codegen_llvm::DebugInfoFormat {
        match self {
            Self::Dwarf => saqima_codegen_llvm::DebugInfoFormat::Dwarf,
            Self::SplitDwarf => saqima_codegen_llvm::DebugInfoFormat::SplitDwarf,
            Self::Pdb => saqima_codegen_llvm::DebugInfoFormat::Pdb,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, ValueEnum)]
enum PanicArg {
    /// Unwind to the main/worker panic handler; exit 101 on panic.
    #[default]
    Unwind,
    /// Print the panic message and abort with SIGABRT.
    Abort,
}

impl PanicArg {
    fn is_abort(self) -> bool {
        matches!(self, Self::Abort)
    }
}

#[derive(Debug, Clone, Copy, Default, ValueEnum)]
enum AllocatorArg {
    /// System allocator; no bookkeeping.
    #[default]
    System,
    /// Track live allocations and bytes.
    Tracking,
}

impl AllocatorArg {
    fn into_options(self, fail_after: Option<u64>) -> saqima_codegen_llvm::AllocatorOptions {
        let mode = match self {
            Self::System => saqima_codegen_llvm::AllocatorMode::System,
            Self::Tracking => saqima_codegen_llvm::AllocatorMode::Tracking,
        };
        saqima_codegen_llvm::AllocatorOptions { mode, fail_after }
    }
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Parse a source file, extract its interface and report syntax diagnostics.
    Check {
        path: PathBuf,
        #[arg(long)]
        json: bool,
        #[arg(long)]
        query_db: Option<PathBuf>,
        /// Report function-granular cache reuse (requires --query-db).
        #[arg(long)]
        functions: bool,
    },
    /// Print the versioned canonical IR for a source file.
    Ir {
        path: PathBuf,
        #[arg(long)]
        json: bool,
        /// Print the per-function canonical hashes instead of the module text.
        #[arg(long)]
        functions: bool,
    },
    /// Type-check, lower to LLVM IR and produce a native executable.
    Build {
        path: PathBuf,
        #[arg(long, default_value = "debug")]
        optimization: String,
        /// Emit ThinLTO bitcode objects and link with -flto=thin.
        #[arg(long)]
        thin_lto: bool,
        /// Debug info container: dwarf, split-dwarf or pdb.
        #[arg(long, value_enum, default_value_t = DebugFormatArg::Dwarf)]
        debug_format: DebugFormatArg,
        /// Panic strategy: unwind (exit 101) or abort (SIGABRT).
        #[arg(long, value_enum, default_value_t = PanicArg::Unwind)]
        panic: PanicArg,
        /// Allocator: system or tracking.
        #[arg(long, value_enum, default_value_t = AllocatorArg::System)]
        allocator: AllocatorArg,
        /// Fail allocation calls at or after this zero-based index (testing).
        #[arg(long)]
        allocator_fail_after: Option<u64>,
        #[arg(long, value_enum, default_value_t = BackendArg::Llvm)]
        backend: BackendArg,
        #[arg(long)]
        output: Option<PathBuf>,
        #[arg(long)]
        emit_ir: bool,
        #[arg(long)]
        run: bool,
        #[arg(long)]
        server: Option<String>,
        /// Queue a remote worker action and fetch its artifact.
        #[arg(long)]
        remote: bool,
        #[arg(long, default_value = ".saqima/cache")]
        root: PathBuf,
        #[arg(long)]
        query_db: Option<PathBuf>,
        /// Build a project offline from a lockfile and local package cache.
        #[arg(long)]
        offline: bool,
        /// Lockfile to use for an offline build (defaults to <project>/saqima.lock).
        #[arg(long)]
        lockfile: Option<PathBuf>,
        /// Signed vendor directory produced by `saq package vendor`.
        #[arg(long)]
        vendor: Option<PathBuf>,
        /// Persistent package metadata cache used by offline builds.
        #[arg(long, default_value = ".saqima/package-cache")]
        package_cache: PathBuf,
        /// Require signatures when reading a vendor bundle offline.
        #[arg(long)]
        require_signature: bool,
        #[command(flatten)]
        requirements: RemoteRequirementsArgs,
    },
    /// Build and run a source file.
    Run {
        path: PathBuf,
        #[arg(long, default_value = "debug")]
        optimization: String,
        #[arg(long)]
        thin_lto: bool,
        /// Debug info container: dwarf, split-dwarf or pdb.
        #[arg(long, value_enum, default_value_t = DebugFormatArg::Dwarf)]
        debug_format: DebugFormatArg,
        /// Panic strategy: unwind (exit 101) or abort (SIGABRT).
        #[arg(long, value_enum, default_value_t = PanicArg::Unwind)]
        panic: PanicArg,
        /// Allocator: system or tracking.
        #[arg(long, value_enum, default_value_t = AllocatorArg::System)]
        allocator: AllocatorArg,
        /// Fail allocation calls at or after this zero-based index (testing).
        #[arg(long)]
        allocator_fail_after: Option<u64>,
        #[arg(long)]
        query_db: Option<PathBuf>,
        /// Build a project offline from a lockfile and local package cache.
        #[arg(long)]
        offline: bool,
        /// Lockfile to use for an offline build (defaults to <project>/saqima.lock).
        #[arg(long)]
        lockfile: Option<PathBuf>,
        /// Signed vendor directory produced by `saq package vendor`.
        #[arg(long)]
        vendor: Option<PathBuf>,
        /// Persistent package metadata cache used by offline builds.
        #[arg(long, default_value = ".saqima/package-cache")]
        package_cache: PathBuf,
        /// Require signatures when reading a vendor bundle offline.
        #[arg(long)]
        require_signature: bool,
        #[command(flatten)]
        requirements: RemoteRequirementsArgs,
        #[arg(last = true)]
        args: Vec<String>,
    },
    /// Print the canonical `.smi` interface for a source file.
    Interface {
        path: PathBuf,
        /// Write a versioned `.smi` artifact envelope.
        #[arg(long)]
        artifact: Option<PathBuf>,
        /// Encode the artifact in the versioned binary `.smi` format.
        #[arg(long)]
        binary: bool,
        /// Ed25519 private key used to sign the artifact.
        #[arg(long)]
        sign_key: Option<PathBuf>,
        /// Publisher name used with --sign-key.
        #[arg(long)]
        publisher: Option<String>,
    },
    /// Decode a versioned `.smi` artifact and typecheck a source against it.
    InterfaceCheck {
        artifact: PathBuf,
        source: PathBuf,
        #[arg(long)]
        json: bool,
        /// Reject unsigned interface artifacts.
        #[arg(long)]
        require_signature: bool,
    },
    /// Generate a C header for `#[ffi(C)]` exports and extern declarations.
    Header {
        path: PathBuf,
        /// Write the header to a file instead of stdout.
        #[arg(long)]
        output: Option<PathBuf>,
    },
    /// Import a C header as Saqima `extern "C"` declarations.
    HeaderImport {
        header: PathBuf,
        /// Write the generated Saqima module to a file instead of stdout.
        #[arg(long)]
        output: Option<PathBuf>,
        /// Module name for the generated bindings.
        #[arg(long)]
        module: Option<String>,
        /// Fail when a declaration is not ABI-safe instead of skipping it.
        #[arg(long)]
        strict: bool,
        /// Add a C include search directory.
        #[arg(short = 'I', long = "include", value_name = "DIR")]
        include: Vec<PathBuf>,
        /// Predefine a macro as `NAME` or `NAME=VALUE`.
        #[arg(short = 'D', long = "define", value_name = "NAME[=VALUE]")]
        define: Vec<String>,
    },
    /// Print the stable ABI descriptor and optionally check compatibility.
    Abi {
        path: PathBuf,
        #[arg(long)]
        check: bool,
        /// Write the versioned ABI descriptor as JSON.
        #[arg(long)]
        manifest_output: Option<PathBuf>,
    },
    /// Check a versioned ABI descriptor against the current host.
    AbiCheck {
        manifest: PathBuf,
        /// Dependencies available on the host; repeatable.
        #[arg(long = "available-dependency")]
        available_dependencies: Vec<String>,
        #[arg(long)]
        json: bool,
    },
    /// Print the content hash of a file.
    Hash { path: PathBuf },
    /// Format a source file, or check/rewrite every file in a directory.
    Fmt {
        path: PathBuf,
        /// Report whether files are already formatted; exit 1 on differences.
        #[arg(long)]
        check: bool,
        /// Rewrite files in place.
        #[arg(long)]
        write: bool,
    },
    /// Discover and run `#[test]` functions.
    Test {
        path: PathBuf,
        #[arg(long)]
        filter: Option<String>,
        /// Worker count; 0 uses the host's available parallelism.
        #[arg(long, default_value_t = 0)]
        jobs: usize,
        #[arg(long)]
        no_cache: bool,
        #[arg(long, default_value = ".saqima/test-cache")]
        cache_root: PathBuf,
        #[arg(long, default_value = "debug")]
        optimization: String,
        #[arg(long)]
        list: bool,
        #[arg(long)]
        json: bool,
    },
    /// Build a debug executable and launch LLDB.
    Dbg {
        path: PathBuf,
        #[arg(long = "break")]
        breakpoint: Option<String>,
        #[arg(long)]
        run: bool,
        #[arg(long)]
        batch: bool,
        #[arg(long)]
        output: Option<PathBuf>,
        #[arg(long, default_value = ".saqima/cache")]
        root: PathBuf,
        /// Extra LLDB command, executed after `run` (repeatable).
        #[arg(long = "lldb-command")]
        lldb_commands: Vec<String>,
        #[arg(last = true)]
        args: Vec<String>,
    },
    /// Generate public-interface documentation as JSON or HTML.
    Doc {
        path: PathBuf,
        #[arg(long)]
        html: bool,
        #[arg(long)]
        output: Option<PathBuf>,
        /// Print only the content hash.
        #[arg(long)]
        hash: bool,
    },
    /// Run the rule-based linter.
    Lint {
        path: PathBuf,
        #[arg(long)]
        json: bool,
        /// Exit non-zero when warnings are present.
        #[arg(long)]
        deny: bool,
        /// Disable a rule ID; repeatable.
        #[arg(long = "allow")]
        allow: Vec<String>,
    },
    /// Inspect or populate the local content-addressed cache.
    Cache {
        #[command(subcommand)]
        command: CacheCommand,
        #[arg(long, default_value = ".saqima/cache")]
        root: PathBuf,
    },
    /// Inspect or maintain the persistent compiler query database.
    Query {
        #[command(subcommand)]
        command: QueryCommand,
        #[arg(long, global = true, default_value = ".saqima/query.db")]
        db: PathBuf,
    },
    /// Run the Global Manager server.
    Server {
        /// TOML configuration file; explicit CLI flags override it.
        #[arg(long)]
        config: Option<PathBuf>,
        #[arg(long)]
        bind: Option<String>,
        #[arg(long)]
        db: Option<PathBuf>,
        #[arg(long)]
        cas: Option<PathBuf>,
        #[arg(long)]
        lease_ttl: Option<i64>,
        #[arg(long)]
        gc_grace: Option<i64>,
        /// Bearer token required from worker control-plane requests.
        #[arg(long, env = "SAQIMA_WORKER_TOKEN")]
        worker_token: Option<String>,
        /// Maximum running actions per worker host (0 or omitted = unlimited).
        #[arg(long)]
        max_actions_per_host: Option<u32>,
        /// Let live load/memory pressure block worker claims.
        #[arg(long)]
        enforce_pressure: bool,
        /// Disable pressure admission even if the config file enables it.
        #[arg(long)]
        no_enforce_pressure: bool,
        /// Grace before suspect clients lose their references.
        #[arg(long)]
        suspect_grace: Option<i64>,
        /// Default optimization profile when a package reference omits one.
        #[arg(long)]
        default_optimization: Option<String>,
        /// Default compiler fingerprint when a package/artifact omits one.
        #[arg(long)]
        default_compiler_version: Option<String>,
        /// Bearer token sent to authenticated remote client inventory endpoints.
        #[arg(long)]
        client_inventory_token: Option<String>,
        /// Maximum CAS bytes; GC purges trash until the limit holds.
        #[arg(long)]
        max_cache_bytes: Option<u64>,
        /// Soft/high/hard GC watermarks as percentages of max_cache_bytes.
        #[arg(long)]
        cache_soft_watermark: Option<u8>,
        #[arg(long)]
        cache_high_watermark: Option<u8>,
        #[arg(long)]
        cache_hard_watermark: Option<u8>,
        /// Per-client reachable byte quota.
        #[arg(long)]
        per_client_bytes: Option<u64>,
        /// Per-client reachable artifact-count quota.
        #[arg(long)]
        per_client_artifacts: Option<u64>,
        /// Maximum accepted artifact body size in bytes.
        #[arg(long)]
        max_artifact_bytes: Option<u64>,
        /// Package artifact download strategy: source_only, host_platform, all.
        #[arg(long)]
        download_strategy: Option<String>,
        /// HTTP(S) webhook notified when monitor warnings appear or clear.
        #[arg(long)]
        alert_webhook: Option<String>,
        /// Periodic reconciliation/GC interval in seconds (0 disables).
        #[arg(long)]
        maintenance_interval: Option<i64>,
        /// Disable pin roots; pinned-but-unreferenced data becomes collectable.
        #[arg(long)]
        no_pins: bool,
        /// Disable the trash window and delete unreferenced artifacts directly.
        #[arg(long)]
        no_trash: bool,
        /// Write manager logs to this file.
        #[arg(long)]
        log_file: Option<PathBuf>,
        /// Rotate the log file when it exceeds this many bytes.
        #[arg(long)]
        max_log_bytes: Option<u64>,
    },
    /// Register as a remote compiling worker and execute claimed actions.
    Worker {
        #[arg(long, default_value = "http://127.0.0.1:7878")]
        server: String,
        #[arg(long, default_value = "remote")]
        kind: String,
        #[arg(long, default_value = "http://127.0.0.1:0")]
        endpoint: String,
        /// Repeatable capability tag, for example `--capability arm64`.
        #[arg(long = "capability")]
        capabilities: Vec<String>,
        /// Claim and execute at most one action, then exit.
        #[arg(long)]
        once: bool,
        #[arg(long, default_value_t = 200)]
        poll_ms: u64,
        /// Declared CPU capacity; defaults to the host's available parallelism.
        #[arg(long)]
        cpus: Option<u32>,
        /// Declared memory in MiB; defaults to the host's physical memory.
        #[arg(long)]
        memory_mb: Option<u64>,
        /// Execute actions in an isolated sandbox and advertise sandbox support.
        #[arg(long)]
        sandbox: bool,
        /// Root directory for per-action sandbox trees.
        #[arg(long, default_value = ".saqima/worker-sandbox")]
        sandbox_root: PathBuf,
        /// Keep sandbox directories after successful actions.
        #[arg(long)]
        keep_sandbox: bool,
        /// Hard CPU-time limit for a sandboxed action.
        #[arg(long, default_value_t = 600)]
        cpu_limit_secs: u64,
        /// Bearer token for worker control-plane requests.
        #[arg(long, env = "SAQIMA_WORKER_TOKEN")]
        token: Option<String>,
        /// Host identity used for per-host scheduling quotas.
        #[arg(long)]
        host: Option<String>,
    },
    /// Internal: execute one sandboxed action payload.
    #[command(hide = true)]
    WorkerExec {
        #[arg(long)]
        payload: PathBuf,
        #[arg(long)]
        output: PathBuf,
    },
    /// Client operations.
    Client {
        #[command(subcommand)]
        command: ClientCommand,
    },
    /// Package manifest operations.
    Package {
        #[command(subcommand)]
        command: PackageCommand,
    },
    /// Build a project and persist its ThinLTO index (optionally upload objects).
    LtoIndex {
        path: PathBuf,
        #[arg(long, default_value = "release")]
        optimization: String,
        #[arg(long, default_value = ".saqima/cache")]
        root: PathBuf,
        #[arg(long)]
        output: Option<PathBuf>,
        #[arg(long)]
        server: Option<String>,
    },
    /// Link a persisted ThinLTO index, importing missing bitcode objects.
    LtoLink {
        index: PathBuf,
        #[arg(long, default_value = ".saqima/cache")]
        root: PathBuf,
        #[arg(long)]
        output: Option<PathBuf>,
        #[arg(long)]
        server: Option<String>,
    },
    /// Print the deterministic action key for a source file.
    ActionKey {
        path: PathBuf,
        #[arg(long, default_value = "codegen")]
        action: ActionArg,
        #[arg(long, default_value = "debug")]
        optimization: String,
    },
    /// Run the package registry server.
    Registry {
        #[arg(long, default_value = "examples/registry.toml")]
        index: PathBuf,
        #[arg(long, default_value = "127.0.0.1:7879")]
        bind: String,
        /// Development escape hatch: accept publishes without signatures.
        #[arg(long)]
        allow_unsigned_packages: bool,
        /// Do not pin the first key seen for a publisher.
        #[arg(long)]
        no_pin_first_use: bool,
        /// Preconfigured pin as `PUBLISHER=PUBLIC_KEY` (repeatable).
        #[arg(long = "pin", value_name = "PUBLISHER=KEY")]
        pins: Vec<String>,
        /// Preconfigured revoked publisher (repeatable).
        #[arg(long = "revoke-publisher")]
        revoked_publishers: Vec<String>,
        /// Preconfigured revoked public key (repeatable).
        #[arg(long = "revoke-key")]
        revoked_keys: Vec<String>,
        /// Bearer token required by pin/revoke admin endpoints.
        #[arg(long, env = "SAQIMA_REGISTRY_ADMIN_TOKEN")]
        registry_admin_token: Option<String>,
        /// Durable publisher accounts, pinned keys and transparency log.
        #[arg(long)]
        publisher_store: Option<PathBuf>,
    },
    /// Run the language server over stdin/stdout.
    Lsp,
    /// Print toolchain and ABI versions.
    Version,
}

#[derive(Debug, Subcommand)]
enum CacheCommand {
    /// Store a file in the local CAS and print its hash.
    Put { file: PathBuf },
    /// Retrieve an object by hash.
    Get { hash: String, output: PathBuf },
    /// Print the CAS path for a hash.
    Path { hash: String },
}

#[derive(Debug, Subcommand)]
enum QueryCommand {
    /// Print entry/byte/hit totals, overall and per kind.
    Stats,
    /// Evict least-recently-used entries until the quotas hold.
    Evict {
        #[arg(long)]
        max_entries: Option<u64>,
        #[arg(long)]
        max_bytes: Option<u64>,
    },
    /// Remove every entry of one query kind.
    Prune { kind: String },
    /// Remove every query entry.
    Clear,
}

#[derive(Debug, Subcommand)]
enum ClientCommand {
    /// Register this workspace with a Global Manager.
    Register {
        #[arg(long, default_value = "http://127.0.0.1:7878")]
        server: String,
        #[arg(long, default_value = ".")]
        path: PathBuf,
        #[arg(long, value_enum, default_value_t = ClientKindArg::Native)]
        kind: ClientKindArg,
        #[arg(long)]
        endpoint: Option<String>,
        /// Mark the client as running on the manager host.
        #[arg(long)]
        same_host: bool,
        /// Do not expose an inbound endpoint (remote clients).
        #[arg(long)]
        outbound_only: bool,
        /// none, docker, nsjail or seatbelt.
        #[arg(long)]
        sandbox: Option<String>,
        /// Host-to-client path mapping, repeatable: --mount HOST:CLIENT.
        #[arg(long = "mount")]
        mounted_paths: Vec<String>,
    },
    /// Serve an authenticated module/package inventory for a remote manager.
    Serve {
        #[arg(long, default_value = "127.0.0.1:0")]
        listen: String,
        #[arg(long, default_value = ".")]
        path: PathBuf,
        /// Bearer token required by `/v1/inventory` when set.
        #[arg(long)]
        token: Option<String>,
        #[arg(long)]
        client_id: Option<String>,
    },
    /// Renew a client lease, optionally as a foreground heartbeat loop.
    Heartbeat {
        #[arg(long, default_value = "http://127.0.0.1:7878")]
        server: String,
        #[arg(long)]
        client_id: String,
        /// Keep renewing until the process is stopped.
        #[arg(long)]
        watch: bool,
        /// Heartbeat interval in seconds (default 30).
        #[arg(long)]
        interval: Option<u64>,
    },
    /// Explicitly release a client lease and all of its roots.
    Remove {
        #[arg(long, default_value = "http://127.0.0.1:7878")]
        server: String,
        #[arg(long)]
        client_id: String,
    },
    /// Report a package dependency for a client.
    PackageAdd {
        #[arg(long, default_value = "http://127.0.0.1:7878")]
        server: String,
        #[arg(long)]
        client_id: String,
        #[arg(long)]
        package: String,
        #[arg(long)]
        version: String,
        #[arg(long, default_value = "")]
        source: String,
        #[arg(long)]
        source_hash: Option<String>,
        #[arg(long)]
        interface_hash: Option<String>,
        /// Compiled binary digest the client wants kept available.
        #[arg(long)]
        binary_hash: Option<String>,
        /// Binary target triple (defaults to the host).
        #[arg(long)]
        target: Option<String>,
        /// Binary optimization profile (defaults to `default`).
        #[arg(long)]
        optimization: Option<String>,
        /// Compiler fingerprint that produced the binary (defaults to current).
        #[arg(long)]
        compiler_version: Option<String>,
        /// Module ABI version of the binary (defaults to the current ABI).
        #[arg(long)]
        abi_version: Option<u32>,
        /// Action key that produces the binary when it is missing.
        #[arg(long)]
        action_key: Option<String>,
    },
    /// Ask the manager to prepare a package binary, queueing a build if needed.
    PackagePrepare {
        #[arg(long, default_value = "http://127.0.0.1:7878")]
        server: String,
        #[arg(long)]
        client_id: String,
        #[arg(long)]
        package: String,
        #[arg(long)]
        version: String,
        /// Worker ActionSpec JSON; required when the binary is absent.
        #[arg(long)]
        payload: Option<String>,
        /// Registry HTTP endpoint to fetch declared artifacts from.
        #[arg(long)]
        registry_url: Option<String>,
        /// source_only, host_platform or all.
        #[arg(long)]
        download_strategy: Option<String>,
        #[arg(long)]
        target: Option<String>,
        #[arg(long)]
        optimization: Option<String>,
        #[arg(long)]
        priority: Option<String>,
        #[arg(long)]
        callback_url: Option<String>,
    },
    /// Remove a package dependency report.
    PackageRemove {
        #[arg(long, default_value = "http://127.0.0.1:7878")]
        server: String,
        #[arg(long)]
        client_id: String,
        #[arg(long)]
        package: String,
        #[arg(long)]
        version: String,
    },
    /// Report a module reference for a client.
    ModuleAdd {
        #[arg(long, default_value = "http://127.0.0.1:7878")]
        server: String,
        #[arg(long)]
        client_id: String,
        #[arg(long)]
        module: String,
        #[arg(long)]
        content_hash: String,
        #[arg(long)]
        interface_hash: Option<String>,
        #[arg(long)]
        binary_hash: Option<String>,
    },
    /// Remove a module reference report.
    ModuleRemove {
        #[arg(long, default_value = "http://127.0.0.1:7878")]
        server: String,
        #[arg(long)]
        client_id: String,
        #[arg(long)]
        module: String,
    },
    /// List module reference reports.
    ModuleList {
        #[arg(long, default_value = "http://127.0.0.1:7878")]
        server: String,
        #[arg(long)]
        client_id: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// List package dependency reports.
    PackageList {
        #[arg(long, default_value = "http://127.0.0.1:7878")]
        server: String,
        #[arg(long)]
        client_id: Option<String>,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Subcommand)]
enum PackageCommand {
    /// Parse and validate a `saqima.toml` manifest.
    Check { manifest: PathBuf },
    /// Resolve dependencies against a registry index or a vendor directory.
    Resolve {
        manifest: PathBuf,
        #[arg(long)]
        registry: Option<PathBuf>,
        #[arg(long)]
        output: Option<PathBuf>,
        /// Persistent package metadata cache.
        #[arg(long, default_value = ".saqima/package-cache")]
        cache_dir: PathBuf,
        /// Resolve from a vendor directory without reading the registry.
        #[arg(long)]
        offline: bool,
        /// Directory produced by `saq package vendor`.
        #[arg(long)]
        vendor: Option<PathBuf>,
        /// Reject unsigned registry packages.
        #[arg(long)]
        require_signature: bool,
    },
    /// Print the package dependency graph and optional incremental invalidation.
    Graph {
        manifest: PathBuf,
        #[arg(long)]
        lockfile: PathBuf,
        /// Compare against a previous lockfile.
        #[arg(long)]
        baseline: Option<PathBuf>,
        #[arg(long)]
        json: bool,
        /// Persistent package metadata cache.
        #[arg(long, default_value = ".saqima/package-cache")]
        cache_dir: PathBuf,
    },
    /// Generate an Ed25519 package signing key pair.
    Keygen {
        #[arg(long)]
        output: PathBuf,
        #[arg(long)]
        public_output: Option<PathBuf>,
    },
    /// Bundle a local package directory into signed-ready metadata.
    Bundle {
        #[arg(long)]
        manifest: PathBuf,
        /// Replace/add the package entry in an existing registry index.
        #[arg(long)]
        registry: Option<PathBuf>,
        #[arg(long)]
        output: PathBuf,
    },
    /// Sign every package in a registry index with a private key.
    Sign {
        #[arg(long)]
        registry: PathBuf,
        #[arg(long)]
        key: PathBuf,
        #[arg(long)]
        publisher: String,
        #[arg(long)]
        output: PathBuf,
    },
    /// Verify publisher signatures in a registry index.
    Verify {
        #[arg(long)]
        registry: PathBuf,
        /// Allow unsigned packages.
        #[arg(long)]
        allow_unsigned: bool,
        /// Publisher pin file (`[publishers]` name = "public key").
        #[arg(long)]
        trust: Option<PathBuf>,
    },
    /// Copy signed package metadata and a lockfile into a vendor directory.
    Vendor {
        #[arg(long)]
        manifest: PathBuf,
        #[arg(long)]
        lockfile: PathBuf,
        #[arg(long)]
        registry: PathBuf,
        #[arg(long)]
        output: PathBuf,
        #[arg(long, default_value = ".saqima/package-cache")]
        cache_dir: PathBuf,
        /// Allow unsigned packages during vendoring.
        #[arg(long)]
        allow_unsigned: bool,
        /// Download declared binary/object artifacts from this registry.
        #[arg(long)]
        registry_url: Option<String>,
        /// Artifact download strategy: source_only, host_platform, all.
        #[arg(long, default_value = "all")]
        download_strategy: String,
        /// Target triple for host_platform filtering; defaults to the local host.
        #[arg(long)]
        target: Option<String>,
        /// Only vendor this optimization profile (all profiles when omitted).
        #[arg(long)]
        optimization: Option<String>,
    },
    /// Select the best declared artifact for a target and optimization profile.
    Artifacts {
        #[arg(long)]
        registry: PathBuf,
        #[arg(long)]
        package: String,
        #[arg(long)]
        version: String,
        #[arg(long, default_value = "host")]
        target: String,
        #[arg(long, default_value = "default")]
        optimization: String,
        #[arg(long)]
        json: bool,
    },
    /// Upload a binary/object blob to a running registry.
    Upload {
        #[arg(long, default_value = "http://127.0.0.1:7879")]
        registry_url: String,
        #[arg(long)]
        file: PathBuf,
    },
    /// Download and verify a registry blob.
    Download {
        #[arg(long, default_value = "http://127.0.0.1:7879")]
        registry_url: String,
        #[arg(long)]
        hash: String,
        #[arg(long)]
        output: PathBuf,
    },
    /// Pin a publisher to an Ed25519 public key in a running registry.
    Pin {
        #[arg(long, default_value = "http://127.0.0.1:7879")]
        registry_url: String,
        #[arg(long)]
        publisher: String,
        #[arg(long)]
        public_key: String,
        #[arg(long, env = "SAQIMA_REGISTRY_ADMIN_TOKEN")]
        admin_token: Option<String>,
    },
    /// Revoke a publisher, or one publisher key, in a running registry.
    Revoke {
        #[arg(long, default_value = "http://127.0.0.1:7879")]
        registry_url: String,
        #[arg(long)]
        publisher: String,
        /// Revoke only this public key instead of the whole publisher.
        #[arg(long)]
        public_key: Option<String>,
        #[arg(long, env = "SAQIMA_REGISTRY_ADMIN_TOKEN")]
        admin_token: Option<String>,
    },
    /// Print persistent package cache statistics.
    CacheStats {
        #[arg(long, default_value = ".saqima/package-cache")]
        cache_dir: PathBuf,
    },
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum ClientKindArg {
    Native,
    LocalDocker,
    Remote,
}

impl ClientKindArg {
    fn into_db(self) -> ClientKind {
        match self {
            ClientKindArg::Native => ClientKind::Native,
            ClientKindArg::LocalDocker => ClientKind::LocalDocker,
            ClientKindArg::Remote => ClientKind::Remote,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum BackendArg {
    Llvm,
    Stub,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum ActionArg {
    Parse,
    Check,
    Interface,
    Codegen,
    Link,
    Test,
}

impl ActionArg {
    fn into_build(self) -> ActionKind {
        match self {
            ActionArg::Parse => ActionKind::Parse,
            ActionArg::Check => ActionKind::Check,
            ActionArg::Interface => ActionKind::Interface,
            ActionArg::Codegen => ActionKind::Codegen,
            ActionArg::Link => ActionKind::Link,
            ActionArg::Test => ActionKind::Test,
        }
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Command::Check {
            path,
            json,
            query_db,
            functions,
        } => run_check(&path, json, query_db.as_deref(), functions),
        Command::Ir {
            path,
            json,
            functions,
        } => run_ir(&path, json, functions),
        Command::Build {
            path,
            optimization,
            thin_lto,
            debug_format,
            panic,
            allocator,
            allocator_fail_after,
            backend,
            output,
            emit_ir,
            run,
            server,
            remote,
            root,
            query_db,
            offline,
            lockfile,
            vendor,
            package_cache,
            require_signature,
            requirements,
        } => run_build_with_dependencies(
            &path,
            &optimization,
            thin_lto,
            debug_format.into_codegen(),
            panic.is_abort(),
            allocator.into_options(allocator_fail_after),
            &requirements.to_requirements()?,
            requirements.priority(),
            requirements.callback_url.as_deref(),
            backend,
            output.as_deref(),
            emit_ir,
            run,
            server.as_deref(),
            remote,
            &root,
            query_db.as_deref(),
            &[],
            &DependencyBuildOptions {
                offline,
                lockfile,
                vendor,
                package_cache,
                require_signature,
            },
        ),
        Command::Run {
            path,
            optimization,
            thin_lto,
            debug_format,
            panic,
            allocator,
            allocator_fail_after,
            query_db,
            offline,
            lockfile,
            vendor,
            package_cache,
            require_signature,
            requirements,
            args,
        } => run_build_with_dependencies(
            &path,
            &optimization,
            thin_lto,
            debug_format.into_codegen(),
            panic.is_abort(),
            allocator.into_options(allocator_fail_after),
            &requirements.to_requirements()?,
            requirements.priority(),
            requirements.callback_url.as_deref(),
            BackendArg::Llvm,
            None,
            false,
            true,
            None,
            false,
            &PathBuf::from(".saqima/cache"),
            query_db.as_deref(),
            &args,
            &DependencyBuildOptions {
                offline,
                lockfile,
                vendor,
                package_cache,
                require_signature,
            },
        ),
        Command::Interface {
            path,
            artifact,
            binary,
            sign_key,
            publisher,
        } => run_interface(
            &path,
            artifact.as_deref(),
            binary,
            sign_key.as_deref(),
            publisher.as_deref(),
        ),
        Command::InterfaceCheck {
            artifact,
            source,
            json,
            require_signature,
        } => run_interface_check(&artifact, &source, json, require_signature),
        Command::Header { path, output } => run_header(&path, output.as_deref()),
        Command::HeaderImport {
            header,
            output,
            module,
            strict,
            include,
            define,
        } => run_header_import(
            &header,
            output.as_deref(),
            module.as_deref(),
            strict,
            &include,
            &define,
        ),
        Command::Abi {
            path,
            check,
            manifest_output,
        } => run_abi(&path, check, manifest_output.as_deref()),
        Command::AbiCheck {
            manifest,
            available_dependencies,
            json,
        } => run_abi_check(&manifest, &available_dependencies, json),
        Command::Hash { path } => run_hash(&path),
        Command::Fmt { path, check, write } => run_fmt(&path, check, write),
        Command::Dbg {
            path,
            breakpoint,
            run,
            batch,
            output,
            root,
            lldb_commands,
            args,
        } => run_dbg(
            &path,
            breakpoint,
            run,
            batch,
            output,
            &root,
            &lldb_commands,
            &args,
        ),
        Command::Doc {
            path,
            html,
            output,
            hash,
        } => run_doc(&path, html, output.as_deref(), hash),
        Command::Lint {
            path,
            json,
            deny,
            allow,
        } => run_lint(&path, json, deny, &allow),
        Command::Test {
            path,
            filter,
            jobs,
            no_cache,
            cache_root,
            optimization,
            list,
            json,
        } => {
            let options = test_options(
                filter.as_deref(),
                jobs,
                no_cache,
                &cache_root,
                &optimization,
            )?;
            run_test(&path, &options, list, json)
        }
        Command::Cache { command, root } => run_cache(command, &root),
        Command::Query { command, db } => run_query(command, &db),
        Command::Server {
            config: config_file,
            bind,
            db,
            cas,
            lease_ttl,
            gc_grace,
            worker_token,
            max_actions_per_host,
            enforce_pressure,
            no_enforce_pressure,
            suspect_grace,
            default_optimization,
            default_compiler_version,
            client_inventory_token,
            max_cache_bytes,
            cache_soft_watermark,
            cache_high_watermark,
            cache_hard_watermark,
            per_client_bytes,
            per_client_artifacts,
            max_artifact_bytes,
            download_strategy,
            alert_webhook,
            maintenance_interval,
            no_pins,
            no_trash,
            log_file,
            max_log_bytes,
        } => {
            let mut config = match config_file {
                Some(path) => ServerConfig::from_file(&path)
                    .with_context(|| format!("reading {}", path.display()))?,
                None => ServerConfig::default(),
            };
            if let Some(value) = bind {
                config.bind = value;
            }
            if let Some(value) = db {
                config.db_path = value;
            }
            if let Some(value) = cas {
                config.cas_root = value;
            }
            if let Some(value) = lease_ttl {
                config.lease_ttl_secs = value;
            }
            if let Some(value) = gc_grace {
                config.gc_grace_secs = value;
            }
            if let Some(value) = worker_token {
                config.worker_token = Some(value);
            }
            if let Some(value) = max_actions_per_host {
                config.max_actions_per_host = Some(value);
            }
            if enforce_pressure {
                config.enforce_pressure = true;
            }
            if no_enforce_pressure {
                config.enforce_pressure = false;
            }
            if let Some(value) = suspect_grace {
                config.suspect_grace_secs = value;
            }
            if let Some(value) = default_optimization {
                config.default_optimization = value;
            }
            if let Some(value) = default_compiler_version {
                config.default_compiler_version = Some(value);
            }
            if let Some(value) = client_inventory_token {
                config.client_inventory_token = Some(value);
            }
            if let Some(value) = max_cache_bytes {
                config.max_cache_bytes = Some(value);
            }
            if let Some(value) = cache_soft_watermark {
                config.cache_soft_watermark_percent = value;
            }
            if let Some(value) = cache_high_watermark {
                config.cache_high_watermark_percent = value;
            }
            if let Some(value) = cache_hard_watermark {
                config.cache_hard_watermark_percent = value;
            }
            if let Some(value) = per_client_bytes {
                config.per_client_byte_quota = Some(value);
            }
            if let Some(value) = per_client_artifacts {
                config.per_client_artifact_quota = Some(value);
            }
            if let Some(value) = max_artifact_bytes {
                config.max_artifact_bytes = Some(value);
            }
            if let Some(value) = download_strategy {
                config.download_strategy = DownloadStrategy::parse(&value).ok_or_else(|| {
                    anyhow::anyhow!(
                        "invalid --download-strategy `{value}` (source_only, host_platform, all)"
                    )
                })?;
            }
            if let Some(value) = alert_webhook {
                config.alert_webhook = Some(value);
            }
            if let Some(value) = maintenance_interval {
                config.maintenance_interval_secs = value;
            }
            if no_pins {
                config.pins_enabled = false;
            }
            if no_trash {
                config.trash_enabled = false;
            }
            if let Some(value) = log_file {
                config.log_file = Some(value);
            }
            if let Some(value) = max_log_bytes {
                config.max_log_bytes = Some(value);
            }
            init_server_tracing(config.log_file.as_deref(), config.max_log_bytes);
            saqima_server::run(config).await
        }
        Command::Worker {
            server,
            kind,
            endpoint,
            capabilities,
            once,
            poll_ms,
            cpus,
            memory_mb,
            sandbox,
            sandbox_root,
            keep_sandbox,
            cpu_limit_secs,
            token,
            host,
        } => run_worker(
            &server,
            &kind,
            &endpoint,
            &capabilities,
            once,
            poll_ms,
            cpus,
            memory_mb,
            sandbox,
            &sandbox_root,
            keep_sandbox,
            cpu_limit_secs,
            token.as_deref(),
            host.as_deref(),
        ),
        Command::WorkerExec { payload, output } => run_worker_exec(&payload, &output),
        Command::Client { command } => match command {
            ClientCommand::Serve {
                listen,
                path,
                token,
                client_id,
            } => run_client_serve(&listen, path, token, client_id).await,
            command => run_client(command),
        },
        Command::Package { command } => run_package(command),
        Command::LtoIndex {
            path,
            optimization,
            root,
            output,
            server,
        } => run_lto_index(
            &path,
            &optimization,
            &root,
            output.as_deref(),
            server.as_deref(),
        ),
        Command::LtoLink {
            index,
            root,
            output,
            server,
        } => run_lto_link(&index, &root, output.as_deref(), server.as_deref()),
        Command::ActionKey {
            path,
            action,
            optimization,
        } => run_action_key(&path, action, &optimization),
        Command::Registry {
            index,
            bind,
            allow_unsigned_packages,
            no_pin_first_use,
            pins,
            revoked_publishers,
            revoked_keys,
            registry_admin_token,
            publisher_store,
        } => {
            let text = std::fs::read_to_string(&index)
                .with_context(|| format!("reading {}", index.display()))?;
            let registry = RegistryIndex::parse(&text)?;
            let mut pinned = std::collections::BTreeMap::new();
            for pin in pins {
                let (publisher, key) = pin.split_once('=').ok_or_else(|| {
                    anyhow::anyhow!("--pin must be PUBLISHER=PUBLIC_KEY, got `{pin}`")
                })?;
                if publisher.trim().is_empty() || key.trim().is_empty() {
                    anyhow::bail!("--pin must not contain empty publisher/key");
                }
                pinned.insert(
                    publisher.trim().to_string(),
                    key.trim().to_ascii_lowercase(),
                );
            }
            let policy = saqima_registry::RegistryPolicy {
                require_signatures: !allow_unsigned_packages,
                pin_first_use: !no_pin_first_use,
                pinned,
                revoked_publishers: revoked_publishers.into_iter().collect(),
                revoked_keys: revoked_keys
                    .into_iter()
                    .map(|key| key.trim().to_ascii_lowercase())
                    .collect(),
                admin_token: registry_admin_token,
            };
            match publisher_store {
                Some(path) => {
                    saqima_registry::run_with_publisher_store(&bind, registry, policy, path).await
                }
                None => saqima_registry::run_with_policy(&bind, registry, policy).await,
            }
        }
        Command::Lsp => {
            saqima_lsp::run_stdio()?;
            Ok(())
        }
        Command::Version => {
            println!("saq {}", env!("CARGO_PKG_VERSION"));
            println!("spec {}", saqima_common::SPEC_VERSION);
            println!("language edition {}", saqima_common::LANGUAGE_EDITION);
            println!("module ABI {}", saqima_common::MODULE_ABI_VERSION);
            println!("runtime ABI {}", saqima_common::RUNTIME_ABI_VERSION);
            println!(
                "interface format {}",
                saqima_common::INTERFACE_FORMAT_VERSION
            );
            Ok(())
        }
    }
}

fn run_check(
    path: &PathBuf,
    json: bool,
    query_db: Option<&std::path::Path>,
    functions: bool,
) -> Result<()> {
    if path.is_dir() {
        return run_project_check(path, json, query_db, functions);
    }
    let compiler = match query_db {
        Some(path) => Compiler::open_query_database(path)?,
        None => Compiler::new(),
    };
    let output = compiler.check_path(path)?;
    let preflight = output.codegen_preflight();
    let reuse = if functions {
        compiler.index_functions(&output)?
    } else {
        None
    };

    let ok = output.is_ok() && preflight.is_empty();
    if json {
        let value = serde_json::json!({
            "module": &output.module,
            "source_hash": &output.source_hash,
            "interface_hash": &output.interface_hash,
            "ir_version": output.ir.as_ref().map(|ir| ir.ir_version),
            "ir_hash": &output.ir_hash(),
            "interface": &output.interface,
            "abi": &output.abi,
            "function_reuse": &reuse,
            "diagnostics": &output.diagnostics,
            "codegen_preflight": &preflight,
        });
        println!("{}", serde_json::to_string_pretty(&value)?);
    } else {
        println!("module: {}", output.module);
        println!("source hash: {}", output.source_hash);
        match output.interface_hash {
            Some(hash) => println!("interface hash: {hash}"),
            None => println!("interface hash: <invalid>"),
        }
        if let Some(ir) = &output.ir {
            println!("canonical ir: v{} {}", ir.ir_version, ir.content_hash());
        }
        if let Some(stats) = compiler.query_stats() {
            println!(
                "query cache: hits={} misses={} entries={}",
                compiler.query_hits(),
                compiler.query_misses(),
                stats.entries
            );
        }
        if functions {
            match &reuse {
                Some(report) => {
                    println!(
                        "function cache: reused={} invalidated={} removed={} bytes={}",
                        report.reused.len(),
                        report.invalidated.len(),
                        report.removed.len(),
                        report.stored_bytes
                    );
                    println!(
                        "function bodies: skipped={} checked={}",
                        report.bodies_skipped.len(),
                        report.bodies_checked.len()
                    );
                    if !report.bodies_skipped.is_empty() {
                        println!(
                            "  skipped typecheck: {}",
                            report
                                .bodies_skipped
                                .iter()
                                .cloned()
                                .collect::<Vec<_>>()
                                .join(", ")
                        );
                    }
                    if !report.bodies_checked.is_empty() {
                        println!(
                            "  checked typecheck: {}",
                            report
                                .bodies_checked
                                .iter()
                                .cloned()
                                .collect::<Vec<_>>()
                                .join(", ")
                        );
                    }
                    for name in &report.reused {
                        println!("  reused {name}");
                    }
                    for name in &report.invalidated {
                        println!("  invalidated {name}");
                    }
                    for name in &report.removed {
                        println!("  removed {name}");
                    }
                }
                None if compiler.has_query_database() => {
                    println!("function cache: unavailable (no canonical IR)")
                }
                None => println!("function cache: disabled (no query database)"),
            }
        }
        if output.diagnostics.is_empty() && preflight.is_empty() {
            println!("diagnostics: none");
        } else {
            for diagnostic in output.diagnostics.iter().chain(&preflight) {
                println!(
                    "{:?}[{}]: {}",
                    diagnostic.severity, diagnostic.code, diagnostic.message
                );
            }
        }
    }

    if !ok {
        std::process::exit(1);
    }
    Ok(())
}

fn run_ir(path: &PathBuf, json: bool, functions: bool) -> Result<()> {
    let compiler = Compiler::new();
    let output = compiler.check_path(path)?;
    let ir = output
        .ir
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("source did not produce canonical IR"))?;
    if functions {
        let hashes = ir.function_hashes();
        if json {
            println!("{}", serde_json::to_string_pretty(&hashes)?);
        } else {
            for (name, hash) in hashes {
                println!("{name} {hash}");
            }
        }
    } else if json {
        println!("{}", ir.to_json_pretty()?);
    } else {
        print!("{}", ir.to_text());
        println!("ir hash: {}", ir.content_hash());
    }
    Ok(())
}

fn run_project_check(
    path: &std::path::Path,
    json: bool,
    query_db: Option<&std::path::Path>,
    functions: bool,
) -> Result<()> {
    let project = load_project_tree(path)?;
    let check = match query_db {
        Some(path) => {
            let database = QueryDatabase::open(path)?;
            project.check_incremental(Arc::new(Mutex::new(database)))?
        }
        None => project.check(),
    };
    let preflight = check.codegen_preflight();
    if json {
        let modules = check
            .modules
            .iter()
            .map(|module| {
                serde_json::json!({
                    "module": &module.name,
                    "path": module.path.display().to_string(),
                    "interface_hash": module.interface_hash,
                    "ok": module.diagnostics.iter().all(|diagnostic| !diagnostic.is_error()),
                    "diagnostics": &module.diagnostics,
                })
            })
            .collect::<Vec<_>>();
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "modules": modules,
                "diagnostics": &check.diagnostics,
                "codegen_preflight": &preflight,
                "reuse": &check.reuse,
                "graph": &check.graph,
            }))?
        );
    } else {
        println!("project: {}", path.display());
        println!("modules: {}", check.modules.len());
        for module in &check.modules {
            println!(
                "  {}  {}  {} diagnostic(s)",
                module.name,
                module.interface_hash,
                module.diagnostics.len()
            );
            for diagnostic in &module.diagnostics {
                println!(
                    "    {:?}[{}]: {}",
                    diagnostic.severity, diagnostic.code, diagnostic.message
                );
            }
        }
        if let Some(reuse) = &check.reuse {
            println!(
                "project reuse: modules reused={} checked={} functions reused={} checked={}",
                reuse.modules_reused.len(),
                reuse.modules_checked.len(),
                reuse.functions_reused.len(),
                reuse.functions_checked.len()
            );
            if functions {
                for key in &reuse.functions_reused {
                    println!("  reused {key}");
                }
                for key in &reuse.functions_checked {
                    println!("  checked {key}");
                }
            }
        }
        if functions {
            for (key, function) in &check.graph.functions {
                let dependencies = function.dependencies.iter().cloned().collect::<Vec<_>>();
                println!(
                    "  graph {key} -> {}",
                    if dependencies.is_empty() {
                        "-".to_string()
                    } else {
                        dependencies.join(", ")
                    }
                );
            }
        }
        for diagnostic in &preflight {
            println!(
                "  {:?}[{}]: {}",
                diagnostic.severity, diagnostic.code, diagnostic.message
            );
        }
        if check.diagnostics.is_empty() && preflight.is_empty() {
            println!("diagnostics: none");
        }
    }
    if !check.is_ok() || !preflight.is_empty() {
        std::process::exit(1);
    }
    Ok(())
}

fn load_project_tree(path: &std::path::Path) -> Result<Project> {
    let manifest = path.join("saqima.toml");
    let mut extra_roots = if manifest.is_file() {
        path_dependency_roots(&manifest)?
    } else {
        Vec::new()
    };
    // A vendored registry dependency is already materialized under
    // `vendor/packages/<name>-<version>/files`; ordinary builds can consume it
    // without running a network resolver first.
    let vendor_packages = path.join("vendor/packages");
    if vendor_packages.is_dir() {
        for entry in std::fs::read_dir(&vendor_packages)? {
            let entry = entry?;
            let files = entry.path().join("files");
            if files.is_dir() {
                extra_roots.push(files);
            }
        }
    }
    extra_roots.extend(registry_lock_roots(path)?);
    extra_roots.extend(registry_manifest_roots(path)?);
    Ok(Project::load_with_extra_roots(path, &extra_roots)?)
}

fn registry_lock_roots(path: &std::path::Path) -> Result<Vec<PathBuf>> {
    let lockfile = path.join("saqima.lock");
    if !lockfile.is_file() {
        return Ok(Vec::new());
    }
    let text = std::fs::read_to_string(&lockfile)
        .with_context(|| format!("reading {}", lockfile.display()))?;
    let lock = Lockfile::parse(&text)?;
    let mut roots = Vec::new();
    for package in lock.packages {
        let Some(url) = package.source.strip_prefix("registry+") else {
            continue;
        };
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            continue;
        }
        roots.push(materialize_registry_package(
            path,
            url,
            &package.name,
            &package.version,
            package.checksum.as_deref(),
        )?);
    }
    Ok(roots)
}

fn registry_manifest_roots(path: &std::path::Path) -> Result<Vec<PathBuf>> {
    if path.join("saqima.lock").is_file() {
        return Ok(Vec::new());
    }
    let manifest_path = path.join("saqima.toml");
    if !manifest_path.is_file() {
        return Ok(Vec::new());
    }
    let manifest = Manifest::load(&manifest_path)?;
    let Some(url) = manifest.build.registry_url.as_deref() else {
        return Ok(Vec::new());
    };
    // A manifest may mix registry, path and git dependencies.  Only the
    // registry entries belong to this resolver; path/git roots are added by
    // `path_dependency_roots` and the git loader separately.
    let mut registry_manifest = manifest.clone();
    registry_manifest.dependencies.retain(|_, spec| match spec {
        saqima_package::DependencySpec::Simple(_) => true,
        saqima_package::DependencySpec::Detailed(detail) => {
            detail.path.is_none() && detail.git.is_none() && detail.version.is_some()
        }
    });
    if registry_manifest.dependencies.is_empty() {
        return Ok(Vec::new());
    }
    let client = RegistryClient::new(url);
    let index = client
        .fetch_index()
        .map_err(|error| anyhow::anyhow!("fetching registry index from `{url}`: {error}"))?;
    let lock = resolve_manifest(&registry_manifest, &index)?;
    let mut roots = Vec::new();
    for package in lock.packages {
        roots.push(materialize_registry_package(
            path,
            url,
            &package.name,
            &package.version,
            package.checksum.as_deref(),
        )?);
    }
    Ok(roots)
}

fn materialize_registry_package(
    path: &std::path::Path,
    url: &str,
    name: &str,
    version: &str,
    checksum: Option<&str>,
) -> Result<PathBuf> {
    let key: String = format!("{name}-{version}")
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '.' {
                ch
            } else {
                '_'
            }
        })
        .collect();
    let directory = path.join(".saqima").join("registry").join(key);
    let marker = directory.join(".complete");
    if !marker.is_file() {
        let client = RegistryClient::new(url);
        let fetched = client.package(name, version).map_err(|error| {
            anyhow::anyhow!("fetching registry package `{name} {version}`: {error}")
        })?;
        if let Some(expected) = checksum {
            if fetched.checksum.as_deref() != Some(expected) {
                anyhow::bail!("registry package `{name} {version}` checksum mismatch");
            }
        }
        if fetched.source_files.is_empty() {
            anyhow::bail!("registry package `{name} {version}` has no source files");
        }
        for (relative, contents) in &fetched.source_files {
            let relative_path = std::path::Path::new(relative);
            if relative_path.is_absolute()
                || relative_path
                    .components()
                    .any(|component| matches!(component, std::path::Component::ParentDir))
            {
                anyhow::bail!(
                    "registry package `{name} {version}` contains unsafe source path `{relative}`"
                );
            }
            let destination = directory.join(relative_path);
            if let Some(parent) = destination.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(&destination, contents)?;
        }
        std::fs::write(&marker, b"ok")?;
    }
    Ok(directory)
}

#[allow(clippy::too_many_arguments)]
fn run_project_build(
    path: &std::path::Path,
    optimization: &str,
    thin_lto: bool,
    debug_format: saqima_codegen_llvm::DebugInfoFormat,
    panic_abort: bool,
    allocator: saqima_codegen_llvm::AllocatorOptions,
    output_path: Option<&std::path::Path>,
    run: bool,
    root: &std::path::Path,
    query_db: Option<&std::path::Path>,
    program_args: &[String],
    server: Option<&str>,
) -> Result<()> {
    let project = load_project_tree(path)?;
    let check = match query_db {
        Some(path) => {
            let database = QueryDatabase::open(path)?;
            project.check_incremental(Arc::new(Mutex::new(database)))?
        }
        None => project.check(),
    };
    if !check.is_ok() {
        for diagnostic in &check.diagnostics {
            eprintln!(
                "{:?}[{}]: {}",
                diagnostic.severity, diagnostic.code, diagnostic.message
            );
        }
        anyhow::bail!("project build failed: source has errors");
    }

    let opt_level = parse_opt_level(optimization)?;
    let options = CodegenOptions {
        opt_level,
        debug_info: matches!(opt_level, OptLevel::O0),
        target: "host".to_string(),
        thin_lto,
        debug_format,
        panic_abort,
        allocator,
        ..CodegenOptions::default()
    };
    let executable = output_path
        .map(PathBuf::from)
        .unwrap_or_else(|| default_output_path(path));
    let project_key = project_action_key(&check, optimization, &options);
    let server_key = format!("project:{}", project_key.to_hex());
    let mut server_client: Option<(HttpGlobalManager, String)> = None;
    let mut restored_from_server = false;
    if let Some(server_url) = server {
        let manager = HttpGlobalManager::new(server_url);
        let config = ClientConfig::new(manager.base_url().to_string(), client_root_path(path));
        match manager.register(&config) {
            Ok(registration) => {
                println!("server: {}", manager.base_url());
                println!("client: {}", registration.client_id);
                keep_client_lease_alive(
                    &manager,
                    &registration.client_id,
                    registration.lease_expires_at,
                );
                match manager.find_artifact_by_action_key(&server_key, "binary") {
                    Ok(Some(metadata)) => {
                        let hash = ContentHash::from_hex(&metadata.content_hash)
                            .map_err(|error| anyhow::anyhow!("invalid artifact hash: {error}"))?;
                        match manager.get_artifact(&hash) {
                            Ok(bytes) => {
                                std::fs::write(&executable, &bytes)?;
                                make_executable(&executable)?;
                                if let Err(error) = manager.add_lease(
                                    &registration.client_id,
                                    &format!("binary:{}", metadata.content_hash),
                                    3_600,
                                ) {
                                    eprintln!("server lease could not be created: {error}");
                                }
                                println!("server cache: hit ({})", metadata.content_hash);
                                restored_from_server = true;
                            }
                            Err(error) => {
                                eprintln!("server cache entry could not be fetched: {error}");
                            }
                        }
                    }
                    Ok(None) => println!("server cache: miss"),
                    Err(error) => eprintln!("server cache lookup failed: {error}"),
                }
                server_client = Some((manager, registration.client_id));
            }
            Err(error) => {
                eprintln!(
                    "server unavailable ({error}); building the project locally without shared cache"
                );
            }
        }
    }
    if !restored_from_server {
        let action_cache = ActionCache::new(root.join("project-build"))?;
        let cached = if options.debug_info {
            None
        } else {
            action_cache.get(&project_key)
        };
        if let Some(cached) = cached {
            std::fs::copy(&cached, &executable).with_context(|| {
                format!(
                    "restoring cached project {} -> {}",
                    cached.display(),
                    executable.display()
                )
            })?;
            make_executable(&executable)?;
            println!("project cache: hit ({})", cached.display());
        } else {
            let module_cache = root.join("project-modules");
            let codegen =
                project.build_checked_cached(&check, &executable, &options, &module_cache)?;
            action_cache.put_file(&project_key, &executable)?;
            println!("project cache: miss");
            println!(
                "module codegen: ir reused={} emitted={} objects reused={} compiled={}",
                codegen.ir_reused.len(),
                codegen.ir_emitted.len(),
                codegen.objects_reused.len(),
                codegen.objects_compiled.len()
            );
            println!(
                "project link: mode={} reused={} changed={} bundled={} bundle_reused={} key={}",
                codegen.link_mode,
                codegen.link_reused,
                codegen.changed_modules.len(),
                codegen.bundled_modules.len(),
                codegen.bundle_reused,
                codegen
                    .link_key
                    .map(|key| key.to_hex())
                    .unwrap_or_else(|| "<none>".to_string())
            );
        }
        if let Some((manager, client_id)) = &server_client {
            match (|| -> Result<()> {
                let bytes = std::fs::read(&executable)
                    .with_context(|| format!("reading {}", executable.display()))?;
                let hash = ContentHash::new(hash_bytes(&bytes));
                let fingerprint = CompilerFingerprint::current();
                let mut variant = ArtifactVariantRecord::new(hash.to_hex(), "binary", now_unix());
                variant.target = fingerprint.target.triple.clone();
                variant.optimization = optimization.to_string();
                variant.compiler_version = fingerprint.as_string();
                variant.abi_version = saqima_common::MODULE_ABI_VERSION;
                variant.action_key = Some(server_key.clone());
                manager.put_artifact_with_variant(
                    &hash,
                    &bytes,
                    "binary",
                    0,
                    Some(&server_key),
                    &variant,
                )?;
                manager.add_lease(client_id, &format!("binary:{hash}"), 3_600)?;
                for module in &check.modules {
                    if let Ok(source) = std::fs::read(&module.path) {
                        let source_hash = ContentHash::new(hash_bytes(&source));
                        manager.add_client_module(
                            client_id,
                            &module.name,
                            &source_hash.to_hex(),
                            Some(&module.interface_hash.to_hex()),
                            None,
                        )?;
                    }
                }
                println!("server artifact: binary:{hash}");
                Ok(())
            })() {
                Ok(()) => {}
                Err(error) => eprintln!("server publish failed (local build kept): {error}"),
            }
        }
    }

    println!("project: {}", path.display());
    println!("modules: {}", check.modules.len());
    for module in &check.modules {
        println!("  {}  {}", module.name, module.interface_hash);
    }
    println!("project key: {project_key}");
    if let Some(reuse) = &check.reuse {
        println!(
            "project reuse: modules reused={} checked={} functions reused={} checked={}",
            reuse.modules_reused.len(),
            reuse.modules_checked.len(),
            reuse.functions_reused.len(),
            reuse.functions_checked.len()
        );
    }
    println!("output: {}", executable.display());
    if options.debug_info {
        let dsym = PathBuf::from(format!("{}.dSYM", executable.display()));
        if dsym.exists() {
            println!("dSYM: {}", dsym.display());
        }
    }
    if run {
        run_program(&executable, program_args)?;
    }
    Ok(())
}

fn project_action_key(
    check: &saqima_driver::ProjectCheck,
    optimization: &str,
    options: &CodegenOptions,
) -> ContentHash {
    let mut bytes = Vec::new();
    for module in &check.modules {
        bytes.extend_from_slice(module.name.as_bytes());
        bytes.push(0);
        bytes.extend_from_slice(module.interface_hash.as_bytes());
        bytes.push(0);
        // Trait supertraits, FFI declarations and private bodies are not all in
        // the interface hash. Include the checked program itself so a semantic
        // change cannot restore a stale executable.
        bytes.extend_from_slice(&hash_canonical_json(&module.program).unwrap_or_default());
        bytes.push(0);
    }
    // Interface hashes cover signatures, but a private body change must also
    // produce a new executable. The project graph fingerprints every function
    // source span, including private helpers.
    for (key, function) in &check.graph.functions {
        bytes.extend_from_slice(key.as_bytes());
        bytes.push(0);
        bytes.extend_from_slice(function.fingerprint.as_bytes());
        bytes.push(0);
        for dependency in &function.dependencies {
            bytes.extend_from_slice(dependency.as_bytes());
            bytes.push(0);
        }
    }
    bytes.extend_from_slice(optimization.as_bytes());
    if let Ok(options) = hash_canonical_json(options) {
        bytes.extend_from_slice(&options);
    }
    bytes.extend_from_slice(env!("CARGO_PKG_VERSION").as_bytes());
    ContentHash::new(hash_bytes(&bytes))
}

/// Native clients register a repository root, not a single source file, so the
/// manager can reconcile the whole workspace during maintenance.
fn client_root_path(path: &std::path::Path) -> PathBuf {
    let root = if path.is_dir() {
        path.to_path_buf()
    } else {
        path.parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| std::path::Path::new("."))
            .to_path_buf()
    };
    root.canonicalize().unwrap_or(root)
}

/// Report the module and its artifact hashes to the manager. This turns the
/// build into a durable reference, not just an anonymous client registration.
fn report_module_reference(
    manager: &HttpGlobalManager,
    client_id: &str,
    module: &str,
    source_hash: &ContentHash,
    interface_hash: &ContentHash,
    binary_hash: Option<&str>,
) {
    if let Err(error) = manager.add_client_module(
        client_id,
        module,
        &source_hash.to_hex(),
        Some(&interface_hash.to_hex()),
        binary_hash,
    ) {
        eprintln!("server module reference could not be reported: {error}");
    }
}

/// Keep a build client's lease alive while the command runs. Builds can take
/// longer than the default one-hour lease; without this the server would treat
/// the still-running build as suspect and release its roots.
fn keep_client_lease_alive(manager: &HttpGlobalManager, client_id: &str, lease_expires_at: i64) {
    let interval = (lease_expires_at.saturating_sub(now_unix()).max(60) / 3).max(10) as u64;
    let manager = manager.clone();
    let client_id = client_id.to_string();
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_secs(interval));
        if manager.heartbeat(&client_id).is_err() {
            // The manager may be restarting. Keep trying; the build process
            // itself is the authority on when this thread should stop.
            std::thread::sleep(Duration::from_secs(30));
        }
    });
}

/// Materialize a project plus its locked dependency sources into a temporary
/// staging directory, then let the normal project compiler discover all
/// modules without touching the network.
fn stage_offline_project(
    project: &std::path::Path,
    dependencies: &DependencyBuildOptions,
) -> Result<tempfile::TempDir> {
    let manifest_path = project.join("saqima.toml");
    if !manifest_path.is_file() {
        anyhow::bail!("offline project build requires {}", manifest_path.display());
    }
    if dependencies.vendor.is_some() && dependencies.lockfile.is_some() {
        anyhow::bail!("use either --vendor (which carries its own lockfile) or --lockfile");
    }
    let manifest = Manifest::load(&manifest_path)?;
    let mut packages = std::collections::BTreeMap::new();
    if let Some(vendor) = &dependencies.vendor {
        let bundle = VendorBundle::load(vendor, dependencies.require_signature)?;
        PackageGraph::from_lockfile(&manifest, &bundle.lockfile)?;
        for locked in &bundle.lockfile.packages {
            let package = bundle
                .index
                .package(&locked.name, &locked.version)
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "vendored package `{} {}` is missing from the vendor index",
                        locked.name,
                        locked.version
                    )
                })?;
            packages.insert(
                format!("{}-{}", package.name, package.version),
                package.source_files.clone(),
            );
        }
        println!(
            "offline vendor: {} (packages={}, signed={}, artifacts={})",
            vendor.display(),
            bundle.report.packages,
            bundle.report.signed_packages,
            bundle.report.artifacts
        );
    } else {
        let lockfile_path = dependencies
            .lockfile
            .clone()
            .unwrap_or_else(|| project.join("saqima.lock"));
        if !lockfile_path.is_file() {
            anyhow::bail!(
                "offline build requires a lockfile ({} is missing) or --vendor",
                lockfile_path.display()
            );
        }
        let lockfile = Lockfile::parse(&std::fs::read_to_string(&lockfile_path)?)?;
        PackageGraph::from_lockfile(&manifest, &lockfile)?;
        let cache = PackageCache::open(&dependencies.package_cache)?;
        for locked in &lockfile.packages {
            let package = cache.load_package(&locked.name, &locked.version)?.ok_or_else(|| {
                anyhow::anyhow!(
                    "offline and missing package metadata for `{} {}`; run `saq package vendor` or resolve with a package cache first",
                    locked.name,
                    locked.version
                )
            })?;
            if let Some(expected) = locked.checksum.as_deref() {
                if package.checksum.as_deref() != Some(expected) {
                    anyhow::bail!(
                        "offline package cache checksum mismatch for `{} {}`",
                        locked.name,
                        locked.version
                    );
                }
            }
            if let Some(expected) = locked.source_hash {
                if package.source_hash != Some(expected) {
                    anyhow::bail!(
                        "offline package cache source hash mismatch for `{} {}`",
                        locked.name,
                        locked.version
                    );
                }
            }
            if dependencies.require_signature && locked.publisher_public_key.is_none() {
                anyhow::bail!(
                    "lockfile has no publisher key pin for `{} {}`; regenerate it with signatures enabled",
                    locked.name,
                    locked.version
                );
            }
            package
                .verify_signature_with_pin(
                    dependencies.require_signature,
                    locked.publisher_public_key.as_deref(),
                )
                .with_context(|| {
                    format!(
                        "verifying offline package `{} {}`",
                        locked.name, locked.version
                    )
                })?;
            packages.insert(
                format!("{}-{}", package.name, package.version),
                package.source_files.clone(),
            );
        }
        println!(
            "offline lockfile: {} (packages={})",
            lockfile_path.display(),
            lockfile.packages.len()
        );
    }

    let staging = tempfile::tempdir()?;
    copy_project_sources(project, staging.path())?;
    let mut files = 0usize;
    for (package, sources) in &packages {
        if sources.is_empty() {
            eprintln!("offline package `{package}` has no embedded source files");
            continue;
        }
        for (relative, text) in sources {
            let relative = std::path::Path::new(relative);
            if relative.is_absolute()
                || relative
                    .components()
                    .any(|component| !matches!(component, std::path::Component::Normal(_)))
            {
                anyhow::bail!(
                    "offline package `{package}` contains an unsafe source path `{}`",
                    relative.display()
                );
            }
            let target = staging.path().join("vendor").join(package).join(relative);
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(&target, text)?;
            files += 1;
        }
    }
    println!(
        "offline dependencies: {} package(s), {} source file(s)",
        packages.len(),
        files
    );
    Ok(staging)
}

fn copy_project_sources(source: &std::path::Path, destination: &std::path::Path) -> Result<()> {
    fn ignored(name: &str) -> bool {
        matches!(
            name,
            ".git" | ".hg" | ".svn" | ".saqima" | "target" | "node_modules" | "vendor"
        )
    }
    for entry in std::fs::read_dir(source)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if ignored(&name) {
            continue;
        }
        let path = entry.path();
        let target = destination.join(name.as_ref());
        if path.is_dir() {
            std::fs::create_dir_all(&target)?;
            copy_project_sources(&path, &target)?;
        } else if path.is_file() {
            std::fs::copy(&path, &target)?;
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn run_build_with_dependencies(
    path: &PathBuf,
    optimization: &str,
    thin_lto: bool,
    debug_format: saqima_codegen_llvm::DebugInfoFormat,
    panic_abort: bool,
    allocator: saqima_codegen_llvm::AllocatorOptions,
    requirements: &ActionRequirements,
    priority: ActionPriority,
    callback_url: Option<&str>,
    backend: BackendArg,
    output_path: Option<&std::path::Path>,
    emit_ir: bool,
    run: bool,
    server: Option<&str>,
    remote: bool,
    root: &PathBuf,
    query_db: Option<&std::path::Path>,
    program_args: &[String],
    dependencies: &DependencyBuildOptions,
) -> Result<()> {
    if !dependencies.offline {
        if dependencies.lockfile.is_some() || dependencies.vendor.is_some() {
            anyhow::bail!("--lockfile and --vendor require --offline for build/run");
        }
        return run_build(
            path,
            optimization,
            thin_lto,
            debug_format,
            panic_abort,
            allocator,
            requirements,
            priority,
            callback_url,
            backend,
            output_path,
            emit_ir,
            run,
            server,
            remote,
            root,
            query_db,
            program_args,
        );
    }
    if !path.is_dir() {
        anyhow::bail!("--offline build/run currently requires a project directory");
    }
    if server.is_some() || remote {
        anyhow::bail!("--offline cannot be combined with --server or --remote");
    }
    if !matches!(backend, BackendArg::Llvm) {
        anyhow::bail!("offline project builds require the LLVM backend");
    }
    let staged = stage_offline_project(path, dependencies)?;
    println!(
        "offline project: {} (staged {})",
        path.display(),
        staged.path().display()
    );
    let output = output_path
        .map(PathBuf::from)
        .unwrap_or_else(|| default_output_path(path));
    let staged_path = staged.path().to_path_buf();
    run_project_build(
        &staged_path,
        optimization,
        thin_lto,
        debug_format,
        panic_abort,
        allocator,
        Some(&output),
        run,
        root,
        query_db,
        program_args,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
fn run_build(
    path: &PathBuf,
    optimization: &str,
    thin_lto: bool,
    debug_format: saqima_codegen_llvm::DebugInfoFormat,
    panic_abort: bool,
    allocator: saqima_codegen_llvm::AllocatorOptions,
    requirements: &ActionRequirements,
    priority: ActionPriority,
    callback_url: Option<&str>,
    backend: BackendArg,
    output_path: Option<&std::path::Path>,
    emit_ir: bool,
    run: bool,
    server: Option<&str>,
    remote: bool,
    root: &PathBuf,
    query_db: Option<&std::path::Path>,
    program_args: &[String],
) -> Result<()> {
    if remote && server.is_none() {
        anyhow::bail!("--remote requires --server");
    }
    if thin_lto && remote {
        anyhow::bail!("--thin-lto is not supported for remote actions yet");
    }
    if remote && debug_format != saqima_codegen_llvm::DebugInfoFormat::Dwarf {
        anyhow::bail!("--debug-format is not supported for remote actions yet");
    }
    let opt_level = parse_opt_level(optimization)?;
    if thin_lto && matches!(opt_level, OptLevel::O0) {
        anyhow::bail!("--thin-lto requires -O1 or higher");
    }
    if thin_lto && matches!(backend, BackendArg::Stub) {
        anyhow::bail!("--thin-lto requires the LLVM backend");
    }
    if path.is_dir() {
        if matches!(backend, BackendArg::Stub) {
            anyhow::bail!("project builds require the LLVM backend");
        }
        if remote {
            anyhow::bail!("--remote is currently supported for single-file builds");
        }
        return run_project_build(
            path,
            optimization,
            thin_lto,
            debug_format,
            panic_abort,
            allocator,
            output_path,
            run,
            root,
            query_db,
            program_args,
            server,
        );
    }
    let compiler = match query_db {
        Some(path) => Compiler::open_query_database(path)?,
        None => Compiler::new(),
    };
    let output = compiler.check_path(path)?;
    if !output.is_ok() {
        for diagnostic in &output.diagnostics {
            eprintln!(
                "{:?}[{}]: {}",
                diagnostic.severity, diagnostic.code, diagnostic.message
            );
        }
        anyhow::bail!("build failed: source has errors");
    }

    let interface = output
        .interface
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("source did not produce a valid interface"))?;
    let opt_level = parse_opt_level(optimization)?;
    let mut options = CodegenOptions {
        opt_level,
        debug_info: matches!(opt_level, OptLevel::O0),
        target: compiler.fingerprint.target.triple.clone(),
        thin_lto,
        debug_format,
        panic_abort,
        allocator,
        ..CodegenOptions::default()
    };
    let source = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    if options.debug_info {
        if let Some(program) = &output.typed {
            let source_text = String::from_utf8_lossy(&source);
            options.debug_map = Some(debug_map_from_program(
                program,
                &source_text,
                path.display().to_string(),
            ));
        }
    }

    let cache = LocalCache::new(root)?;
    let source_hash = cache.put(&source)?;
    let interface_hash = interface.interface_content_hash();
    let interface_object = cache.put(&interface.to_bytes()?)?;
    let mut codegen_flags = match &options.debug_map {
        Some(map) => vec![format!(
            "debug-map:{}",
            ContentHash::new(hash_canonical_json(map).unwrap_or_default())
        )],
        None => Vec::new(),
    };
    codegen_flags.push(format!("opt-level:{}", options.opt_level.as_str()));
    if options.thin_lto {
        codegen_flags.push("thin-lto".to_string());
    }
    if options.debug_format != saqima_codegen_llvm::DebugInfoFormat::Dwarf {
        codegen_flags.push(format!("debug-format:{:?}", options.debug_format));
    }
    append_codegen_options_flags(&mut codegen_flags, &options);
    let key = compiler
        .action_key(
            ActionKind::Codegen,
            &output,
            optimization,
            &[],
            &codegen_flags,
        )
        .ok_or_else(|| anyhow::anyhow!("could not compute action key"))?;

    println!("module: {}", output.module);
    println!("source hash: {source_hash}");
    println!("interface hash: {interface_hash}");
    println!("interface object: {interface_object}");
    println!("action key: {}", key.content_hash());
    if let Some(ir) = &output.ir {
        println!("canonical ir: v{} {}", ir.ir_version, ir.content_hash());
    }

    match backend {
        BackendArg::Stub => {
            let unit = compiler
                .codegen_unit(&output)
                .ok_or_else(|| anyhow::anyhow!("source did not produce a codegen unit"))?;
            let backend = StubBackend;
            let object = backend.emit(&unit, &options)?;
            let object_hash = cache.put(&object.object)?;
            println!("backend: stub");
            println!("object hash: {object_hash}");
            println!("object bytes: {}", object.object.len());
        }
        BackendArg::Llvm => {
            let executable = output_path
                .map(PathBuf::from)
                .unwrap_or_else(|| default_output_path(path));
            if let Some(parent) = executable.parent() {
                if !parent.as_os_str().is_empty() {
                    std::fs::create_dir_all(parent)?;
                }
            }

            let action_key = key.content_hash();
            let action_key_hex = action_key.to_hex();
            let mut server_client: Option<(HttpGlobalManager, String)> = None;
            if let Some(server_url) = server {
                let manager = HttpGlobalManager::new(server_url);
                let config =
                    ClientConfig::new(manager.base_url().to_string(), client_root_path(path));
                let registration = match manager.register(&config) {
                    Ok(registration) => Some(registration),
                    Err(error) if remote => {
                        return Err(error).context("registering with the global manager");
                    }
                    Err(error) => {
                        eprintln!(
                            "server unavailable ({error}); building locally without shared cache"
                        );
                        None
                    }
                };
                if let Some(registration) = registration {
                    println!("server: {}", manager.base_url());
                    println!("client: {}", registration.client_id);
                    keep_client_lease_alive(
                        &manager,
                        &registration.client_id,
                        registration.lease_expires_at,
                    );
                    match manager.find_artifact_by_action_key(&action_key_hex, "binary") {
                        Ok(Some(metadata)) => {
                            let content =
                                ContentHash::from_hex(&metadata.content_hash).map_err(|error| {
                                    anyhow::anyhow!("invalid artifact hash: {error}")
                                })?;
                            match manager.get_artifact(&content) {
                                Ok(bytes) => {
                                    cache.put(&bytes)?;
                                    std::fs::write(&executable, &bytes)?;
                                    make_executable(&executable)?;
                                    if let Err(error) = manager.add_lease(
                                        &registration.client_id,
                                        &format!("binary:{}", metadata.content_hash),
                                        3_600,
                                    ) {
                                        eprintln!("server lease could not be created: {error}");
                                    }
                                    report_module_reference(
                                        &manager,
                                        &registration.client_id,
                                        &output.module,
                                        &source_hash,
                                        &interface_hash,
                                        Some(&metadata.content_hash),
                                    );
                                    println!("backend: llvm (clang)");
                                    println!("server cache: hit ({})", metadata.content_hash);
                                    println!("output: {}", executable.display());
                                    if run {
                                        run_program(&executable, program_args)?;
                                    }
                                    println!("cache root: {}", cache.store().root().display());
                                    return Ok(());
                                }
                                Err(error) => {
                                    eprintln!("server cache entry could not be fetched: {error}");
                                }
                            }
                        }
                        Ok(None) => println!("server cache: miss"),
                        Err(error) => {
                            eprintln!("server cache lookup failed: {error}");
                        }
                    }
                    if remote {
                        let source_text = String::from_utf8(source.clone())
                            .context("remote actions require UTF-8 source")?;
                        let source_name = path
                            .file_name()
                            .and_then(|name| name.to_str())
                            .unwrap_or("source.sqi")
                            .to_string();
                        let spec = ActionSpec::binary(
                            output.module.clone(),
                            source_name,
                            source_text,
                            optimization,
                            compiler.fingerprint.target.triple.clone(),
                            compiler.fingerprint.as_string(),
                        )
                        .with_requirements(requirements.clone());
                        manager.queue_action_with_options(
                            &action_key_hex,
                            Some(&spec.encode()),
                            requirements,
                            priority,
                            callback_url,
                        )?;
                        if requirements.is_empty() {
                            println!("remote action: queued ({action_key_hex})");
                        } else {
                            println!(
                                "remote action: queued ({action_key_hex}, admission: {})",
                                describe_requirements(requirements)
                            );
                        }
                        let metadata = wait_for_action_artifact(
                            &manager,
                            &action_key_hex,
                            "binary",
                            Duration::from_secs(300),
                        )?;
                        let content = ContentHash::from_hex(&metadata.content_hash)
                            .map_err(|error| anyhow::anyhow!("invalid artifact hash: {error}"))?;
                        let bytes = manager.get_artifact(&content)?;
                        cache.put(&bytes)?;
                        std::fs::write(&executable, &bytes)?;
                        make_executable(&executable)?;
                        if let Err(error) = manager.add_lease(
                            &registration.client_id,
                            &format!("binary:{}", metadata.content_hash),
                            3_600,
                        ) {
                            eprintln!("server lease could not be created: {error}");
                        }
                        report_module_reference(
                            &manager,
                            &registration.client_id,
                            &output.module,
                            &source_hash,
                            &interface_hash,
                            Some(&metadata.content_hash),
                        );
                        println!("remote action: completed ({})", metadata.content_hash);
                        println!("backend: llvm (clang, remote worker)");
                        println!("output: {}", executable.display());
                        if run {
                            run_program(&executable, program_args)?;
                        }
                        println!("cache root: {}", cache.store().root().display());
                        return Ok(());
                    }
                    server_client = Some((manager, registration.client_id));
                }
            }

            let action_cache = ActionCache::new(root.join("build"))?;
            // The executable cache stores only the binary; debug builds also
            // need the adjacent dSYM, so regenerate them through codegen.
            let cached = if options.debug_info {
                None
            } else {
                action_cache.get(&action_key)
            };
            if let Some(cached) = cached {
                std::fs::copy(&cached, &executable).with_context(|| {
                    format!(
                        "restoring cached build {} -> {}",
                        cached.display(),
                        executable.display()
                    )
                })?;
                make_executable(&executable)?;
                println!("backend: llvm (clang)");
                println!("cache: hit ({})", cached.display());
                println!("output: {}", executable.display());
            } else {
                let hits_before = compiler.codegen_query_hits();
                let ir = compiler.emit_llvm_ir(&output, &options)?;
                let codegen_hit = compiler.codegen_query_hits() > hits_before;
                let ir_hash = cache.put(ir.as_bytes())?;
                compile_ir_text_to_executable(&ir, &options, &executable)?;
                action_cache.put_file(&action_key, &executable)?;
                println!("backend: llvm (clang)");
                println!("cache: miss");
                if compiler.has_query_database() {
                    println!(
                        "codegen cache: {} (hits={} misses={})",
                        if codegen_hit { "hit" } else { "miss" },
                        compiler.codegen_query_hits(),
                        compiler.codegen_query_misses()
                    );
                }
                println!("ir hash: {ir_hash}");
                println!("output: {}", executable.display());
                if options.debug_info {
                    let dsym = PathBuf::from(format!("{}.dSYM", executable.display()));
                    if dsym.exists() {
                        println!("dSYM: {}", dsym.display());
                    }
                }
                if emit_ir {
                    println!("ir: {}", executable.with_extension("ll").display());
                }
            }

            if let Some((manager, client_id)) = &server_client {
                match (|| -> Result<()> {
                    let bytes = std::fs::read(&executable)
                        .with_context(|| format!("reading {}", executable.display()))?;
                    let hash = ContentHash::new(hash_bytes(&bytes));
                    let mut variant =
                        ArtifactVariantRecord::new(hash.to_hex(), "binary", now_unix());
                    variant.target = compiler.fingerprint.target.triple.clone();
                    variant.optimization = optimization.to_string();
                    variant.compiler_version = compiler.fingerprint.as_string();
                    variant.abi_version = saqima_common::MODULE_ABI_VERSION;
                    variant.interface_hash = Some(interface_hash.to_hex());
                    variant.source_hash = Some(source_hash.to_hex());
                    variant.action_key = Some(action_key_hex.clone());
                    manager.put_artifact_with_variant(
                        &hash,
                        &bytes,
                        "binary",
                        0,
                        Some(&action_key_hex),
                        &variant,
                    )?;
                    // The binary is the critical object. Root it before
                    // uploading auxiliary metadata so an auxiliary failure
                    // cannot leave the result unprotected.
                    let root = manager.add_lease(client_id, &format!("binary:{hash}"), 3_600)?;
                    println!("server artifact: binary:{hash}");
                    println!("server root: {}", root.root_id);
                    if let Err(error) = (|| -> Result<()> {
                        // Store the source and interface with the binary so a
                        // later client can reproduce or inspect the build, and
                        // record the dependency edges that keep them reachable.
                        let interface_bytes = interface.to_bytes()?;
                        let interface_server_hash = ContentHash::new(hash_bytes(&interface_bytes));
                        manager.put_artifact(&source_hash, &source, "source", 0)?;
                        manager.put_artifact(
                            &interface_server_hash,
                            &interface_bytes,
                            "interface",
                            0,
                        )?;
                        manager.add_artifact_dependency(
                            &format!("binary:{hash}"),
                            &format!("source:{source_hash}"),
                        )?;
                        manager.add_artifact_dependency(
                            &format!("binary:{hash}"),
                            &format!("interface:{interface_server_hash}"),
                        )?;
                        manager.add_client_module(
                            client_id,
                            &output.module,
                            &source_hash.to_hex(),
                            Some(&interface_hash.to_hex()),
                            Some(&hash.to_hex()),
                        )?;
                        Ok(())
                    })() {
                        eprintln!("server metadata publish failed (binary kept): {error}");
                    }
                    Ok(())
                })() {
                    Ok(()) => {}
                    Err(error) => eprintln!("server publish failed (local build kept): {error}"),
                }
            }

            if run {
                run_program(&executable, program_args)?;
            }
        }
    }
    println!("cache root: {}", cache.store().root().display());
    Ok(())
}

fn make_executable(path: &std::path::Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = std::fs::metadata(path)?.permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(path, permissions)?;
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}

fn run_program(executable: &std::path::Path, args: &[String]) -> Result<()> {
    let status = std::process::Command::new(executable)
        .args(args)
        .status()
        .with_context(|| format!("running {}", executable.display()))?;
    if let Some(code) = status.code() {
        println!("exit code: {code}");
        if code != 0 {
            std::process::exit(code);
        }
    }
    Ok(())
}

fn default_output_path(path: &std::path::Path) -> PathBuf {
    if path.extension().is_some() {
        path.with_extension("")
    } else {
        path.with_extension("out")
    }
}

/// Add every code-generation option that changes the emitted artifact to the
/// action key.  Allocator mode/fail-after and panic strategy used to be absent,
/// so switching them could return a stale binary from the action cache.
fn append_codegen_options_flags(
    flags: &mut Vec<String>,
    options: &saqima_codegen_llvm::CodegenOptions,
) {
    flags.push(format!("allocator-mode:{:?}", options.allocator.mode));
    if let Some(fail_after) = options.allocator.fail_after {
        flags.push(format!("allocator-fail-after:{fail_after}"));
    }
    if options.panic_abort {
        flags.push("panic:abort".to_string());
    }
    for feature in &options.cpu_features {
        flags.push(format!("cpu-feature:{feature}"));
    }
    if let Some(entry) = &options.entry_function {
        flags.push(format!("entry:{entry}"));
    }
    if !options.effect_runtime {
        flags.push("effect-runtime:off".to_string());
    }
    if !options.task_runtime {
        flags.push("task-runtime:off".to_string());
    }
    // The C runtime is compiled into every executable.  Its source must be
    // part of the action identity even when the compiler version string is
    // unchanged (for example during local development).
    let mut runtime_source = include_bytes!("../../saqima-codegen-llvm/runtime/tasks.c").to_vec();
    runtime_source.extend_from_slice(include_bytes!("../../saqima-codegen-llvm/runtime/stdlib.c"));
    let runtime_hash = hash_bytes(&runtime_source);
    flags.push(format!("runtime:{}", saqima_common::to_hex(&runtime_hash)));
}

fn parse_opt_level(value: &str) -> Result<OptLevel> {
    match value {
        "debug" | "o0" | "0" => Ok(OptLevel::O0),
        "o1" | "1" => Ok(OptLevel::O1),
        "o2" | "2" => Ok(OptLevel::O2),
        "release" | "o3" | "3" => Ok(OptLevel::O3),
        "os" | "s" => Ok(OptLevel::Os),
        "oz" | "z" => Ok(OptLevel::Oz),
        other => anyhow::bail!("unknown optimization profile `{other}`"),
    }
}

fn run_interface(
    path: &PathBuf,
    artifact: Option<&std::path::Path>,
    binary: bool,
    sign_key: Option<&std::path::Path>,
    publisher: Option<&str>,
) -> Result<()> {
    let compiler = Compiler::new();
    let output = compiler.check_path(path)?;
    let interface = output
        .interface
        .ok_or_else(|| anyhow::anyhow!("source did not produce a valid interface"))?;
    println!("{}", interface.to_json_pretty()?);
    if let Some(path) = artifact {
        let mut artifact =
            saqima_interface::InterfaceArtifact::new(interface, env!("CARGO_PKG_VERSION"));
        if let Some(key) = sign_key {
            let publisher =
                publisher.ok_or_else(|| anyhow::anyhow!("--sign-key requires --publisher"))?;
            let key_text = std::fs::read_to_string(key)
                .with_context(|| format!("reading {}", key.display()))?;
            let signer =
                saqima_interface::InterfaceSigner::from_private_key_hex(publisher, &key_text)?;
            artifact.sign(&signer)?;
            println!("interface publisher: {}", signer.public_key_hex());
        }
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        if binary {
            std::fs::write(path, artifact.encode_binary()?)
                .with_context(|| format!("writing {}", path.display()))?;
            println!("interface artifact: {} (binary)", path.display());
        } else {
            std::fs::write(path, artifact.encode_json()?)
                .with_context(|| format!("writing {}", path.display()))?;
            println!("interface artifact: {}", path.display());
        }
    }
    Ok(())
}

fn run_header(path: &std::path::Path, output: Option<&std::path::Path>) -> Result<()> {
    let header = if path.is_dir() {
        let project = load_project_tree(path)?;
        let check = project.check();
        if !check.is_ok() {
            for diagnostic in check.diagnostics.iter().filter(|item| item.is_error()) {
                eprintln!(
                    "{:?}[{}]: {}",
                    diagnostic.severity, diagnostic.code, diagnostic.message
                );
            }
            anyhow::bail!("C header generation failed: source has errors");
        }
        let programs = check
            .modules
            .iter()
            .filter_map(|module| module.program.as_ref())
            .collect::<Vec<_>>();
        emit_c_header(&programs).map_err(|error| anyhow::anyhow!(error))?
    } else {
        let compiler = Compiler::new();
        let check = compiler.check_path(path)?;
        if !check.is_ok() {
            for diagnostic in check.diagnostics.iter().filter(|item| item.is_error()) {
                eprintln!(
                    "{:?}[{}]: {}",
                    diagnostic.severity, diagnostic.code, diagnostic.message
                );
            }
            anyhow::bail!("C header generation failed: source has errors");
        }
        let typed = check
            .typed
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("source did not produce a typed program"))?;
        emit_c_header(&[typed]).map_err(|error| anyhow::anyhow!(error))?
    };
    match output {
        Some(output) => {
            if let Some(parent) = output.parent() {
                if !parent.as_os_str().is_empty() {
                    std::fs::create_dir_all(parent)
                        .with_context(|| format!("creating {}", parent.display()))?;
                }
            }
            std::fs::write(output, &header)
                .with_context(|| format!("writing {}", output.display()))?;
            println!("header: {}", output.display());
        }
        None => print!("{header}"),
    }
    Ok(())
}

fn run_header_import(
    header: &std::path::Path,
    output: Option<&std::path::Path>,
    module: Option<&str>,
    strict: bool,
    include: &[PathBuf],
    define: &[String],
) -> Result<()> {
    let source =
        std::fs::read_to_string(header).with_context(|| format!("reading {}", header.display()))?;
    let module = module
        .map(sanitize_module_name)
        .or_else(|| {
            header
                .file_stem()
                .and_then(|stem| stem.to_str())
                .map(sanitize_module_name)
        })
        .unwrap_or_else(|| "ffi_bindings".to_string());
    let options = HeaderImportOptions {
        include_dirs: include.to_vec(),
        defines: define
            .iter()
            .map(|definition| {
                definition
                    .split_once('=')
                    .map(|(name, value)| (name.to_string(), value.to_string()))
                    .unwrap_or_else(|| (definition.clone(), "1".to_string()))
            })
            .collect(),
    };
    let generated = import_c_header_with_options(
        &source,
        &header.display().to_string(),
        &module,
        strict,
        &options,
    )
    .map_err(|error| anyhow::anyhow!(error))?;
    match output {
        Some(output) => {
            if let Some(parent) = output.parent() {
                if !parent.as_os_str().is_empty() {
                    std::fs::create_dir_all(parent)
                        .with_context(|| format!("creating {}", parent.display()))?;
                }
            }
            std::fs::write(output, &generated)
                .with_context(|| format!("writing {}", output.display()))?;
            println!("bindings: {}", output.display());
        }
        None => print!("{generated}"),
    }
    Ok(())
}

fn run_interface_check(
    artifact_path: &std::path::Path,
    source_path: &std::path::Path,
    json: bool,
    require_signature: bool,
) -> Result<()> {
    let bytes = std::fs::read(artifact_path)
        .with_context(|| format!("reading {}", artifact_path.display()))?;
    let artifact = if bytes.starts_with(b"SMI1") {
        saqima_interface::InterfaceArtifact::decode_binary(&bytes)?
    } else {
        let text = String::from_utf8(bytes)
            .map_err(|error| anyhow::anyhow!("interface artifact is not UTF-8: {error}"))?;
        saqima_interface::InterfaceArtifact::decode_json(&text)?
    };
    artifact.verify_signature(require_signature)?;
    let host = saqima_interface::InterfaceHost::current();
    let report = artifact.check_compatibility(&host);
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "module": artifact.interface.module,
                "producer_version": artifact.producer_version,
                "interface_hash": artifact.interface_hash,
                "signed": artifact.signature.is_some(),
                "publisher": artifact.signature.as_ref().map(|signature| &signature.publisher),
                "compatibility": report,
            }))?
        );
    } else {
        println!(
            "interface: {} producer={} format={}.{} module_abi={}.{}",
            artifact.interface.module,
            artifact.producer_version,
            artifact.format_version,
            artifact.format_minor,
            artifact.module_abi_version,
            artifact.module_abi_minor
        );
        for check in &report.checks {
            println!(
                "  {}: {} ({})",
                check.rule,
                if check.passed { "ok" } else { "FAILED" },
                check.detail
            );
        }
    }
    if !report.compatible {
        for error in &report.errors {
            eprintln!("incompatible: {error}");
        }
        anyhow::bail!("interface artifact is incompatible with the host");
    }
    let source = std::fs::read_to_string(source_path)
        .with_context(|| format!("reading {}", source_path.display()))?;
    let compiler = Compiler::new();
    let output = compiler.check_source_with_interface(
        &source,
        &source_path.display().to_string(),
        &artifact.interface,
    );
    if !json {
        for diagnostic in &output.diagnostics {
            if diagnostic.is_error() {
                eprintln!(
                    "{:?}[{}]: {}",
                    diagnostic.severity, diagnostic.code, diagnostic.message
                );
            }
        }
    }
    if !output.is_ok() {
        anyhow::bail!("cross-version interface typecheck failed");
    }
    if !json {
        println!("typecheck: ok (cross-version: {})", report.cross_version);
    }
    Ok(())
}

fn run_abi(path: &PathBuf, check: bool, manifest_output: Option<&std::path::Path>) -> Result<()> {
    let compiler = Compiler::new();
    let output = compiler.check_path(path)?;
    let abi = output
        .abi
        .ok_or_else(|| anyhow::anyhow!("source did not produce an ABI descriptor"))?;
    let encoded = serde_json::to_string_pretty(&abi)?;
    println!("{encoded}");
    if let Some(output) = manifest_output {
        if let Some(parent) = output.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        std::fs::write(output, format!("{encoded}\n"))
            .with_context(|| format!("writing {}", output.display()))?;
        println!("artifact manifest: {}", output.display());
    }
    if check {
        let mut host = saqima_abi::AbiHost::current();
        // A source check already has its direct dependencies available.
        host.available_dependencies = abi.dependencies.clone();
        let report = saqima_abi::check_artifact_compatibility(&abi, &host);
        report_compatibility(&report, false)?;
    }
    Ok(())
}

fn run_abi_check(
    manifest: &std::path::Path,
    available_dependencies: &[String],
    json: bool,
) -> Result<()> {
    let text = std::fs::read_to_string(manifest)
        .with_context(|| format!("reading {}", manifest.display()))?;
    let artifact: saqima_abi::ModuleAbiDescriptor = serde_json::from_str(&text)
        .map_err(|error| anyhow::anyhow!("invalid ABI manifest: {error}"))?;
    let mut host = saqima_abi::AbiHost::current();
    host.available_dependencies = available_dependencies.to_vec();
    let report = saqima_abi::check_artifact_compatibility(&artifact, &host);
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!(
            "artifact: {} compiler={} abi={}.{} interface={}.{} artifact_format={} edition={}",
            artifact.module,
            artifact.compiler_version,
            artifact.abi_version,
            artifact.abi_minor,
            artifact.interface_format_version,
            artifact.interface_format_minor,
            artifact.artifact_format_version,
            artifact.language_edition
        );
        println!(
            "host: compiler={} abi={}.{} interface={}.{}",
            host.compiler_fingerprint,
            host.module_abi_version,
            host.module_abi_minor,
            host.interface_format_version,
            host.interface_format_minor
        );
        report_compatibility(&report, true)?;
    }
    if !report.compatible {
        anyhow::bail!("ABI artifact is incompatible with the host");
    }
    Ok(())
}

fn report_compatibility(
    report: &saqima_abi::CompatibilityReport,
    print_checks: bool,
) -> Result<()> {
    if print_checks {
        for check in &report.checks {
            println!(
                "  {}: {} ({})",
                check.rule,
                if check.passed { "ok" } else { "FAILED" },
                check.detail
            );
        }
    }
    if report.compatible {
        println!(
            "compatibility: ok (cross-compiler: {})",
            report.cross_compiler
        );
        Ok(())
    } else {
        for error in &report.errors {
            eprintln!("incompatible: {error}");
        }
        anyhow::bail!("ABI compatibility check failed");
    }
}

fn run_hash(path: &PathBuf) -> Result<()> {
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    let hash = ContentHash::new(hash_bytes(&bytes));
    println!("{hash}");
    Ok(())
}

fn run_cache(command: CacheCommand, root: &PathBuf) -> Result<()> {
    let cache = LocalCache::new(root)?;
    match command {
        CacheCommand::Put { file } => {
            let bytes =
                std::fs::read(&file).with_context(|| format!("reading {}", file.display()))?;
            let hash = cache.put(&bytes)?;
            println!("{hash}");
        }
        CacheCommand::Get { hash, output } => {
            let hash = ContentHash::from_hex(&hash)
                .map_err(|error| anyhow::anyhow!("invalid hash: {error}"))?;
            let bytes = cache.get(&hash)?;
            if let Some(parent) = output.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(&output, bytes)
                .with_context(|| format!("writing {}", output.display()))?;
            println!("{}", output.display());
        }
        CacheCommand::Path { hash } => {
            let hash = ContentHash::from_hex(&hash)
                .map_err(|error| anyhow::anyhow!("invalid hash: {error}"))?;
            println!("{}", cache.store().path_for(&hash).display());
        }
    }
    Ok(())
}

fn run_query(command: QueryCommand, db_path: &PathBuf) -> Result<()> {
    let mut database = QueryDatabase::open(db_path)?;
    match command {
        QueryCommand::Stats => {
            let stats = database.stats()?;
            println!(
                "queries: entries={} bytes={} hits={}",
                stats.entries, stats.bytes, stats.total_hits
            );
            for kind in database.stats_by_kind()? {
                println!(
                    "  {}: entries={} bytes={} hits={}",
                    kind.kind, kind.entries, kind.bytes, kind.total_hits
                );
            }
        }
        QueryCommand::Evict {
            max_entries,
            max_bytes,
        } => {
            if max_entries.is_none() && max_bytes.is_none() {
                anyhow::bail!("provide --max-entries and/or --max-bytes");
            }
            let evicted = database.enforce_quota(max_entries, max_bytes)?;
            let stats = database.stats()?;
            println!(
                "evicted: {evicted}\nremaining: entries={} bytes={}",
                stats.entries, stats.bytes
            );
        }
        QueryCommand::Prune { kind } => {
            let removed = database.prune_kind(&kind)?;
            println!("pruned: {removed} ({kind})");
        }
        QueryCommand::Clear => {
            database.clear()?;
            println!("cleared: {}", db_path.display());
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn run_worker(
    server: &str,
    kind: &str,
    endpoint: &str,
    capabilities: &[String],
    once: bool,
    poll_ms: u64,
    cpus: Option<u32>,
    memory_mb: Option<u64>,
    sandbox: bool,
    sandbox_root: &std::path::Path,
    keep_sandbox: bool,
    cpu_limit_secs: u64,
    token: Option<&str>,
    host: Option<&str>,
) -> Result<()> {
    let detected = detect_resources();
    let resources = WorkerResources::new(
        cpus.unwrap_or(detected.cpus),
        memory_mb.unwrap_or(detected.memory_mb),
        sandbox,
    );
    resources
        .validate()
        .map_err(|message| anyhow::anyhow!("invalid worker resources: {message}"))?;
    let normalized_capabilities = saqima_common::normalize_capabilities(capabilities)
        .map_err(|message| anyhow::anyhow!("invalid worker capability: {message}"))?;
    let manager = match token {
        Some(token) => HttpGlobalManager::with_token(server, token),
        None => HttpGlobalManager::new(server),
    };
    let host = host.map(str::to_string).unwrap_or_else(detect_hostname);
    let result_lease_secs = std::env::var("SAQ_WORKER_RESULT_LEASE_SECS")
        .ok()
        .and_then(|value| value.parse::<i64>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(600);
    let pressure = detect_pressure();
    let worker = manager.register_worker_with_identity(
        kind,
        endpoint,
        &host,
        &normalized_capabilities,
        &resources,
        &pressure,
    )?;
    println!(
        "worker: {} (state={}, host={}, cpus={}, memory_mb={}, sandbox={}, load={}%, available_memory={}MiB, capabilities=[{}], lease={:?})",
        worker.worker_id,
        worker.state,
        host,
        resources.cpus,
        resources.memory_mb,
        resources.sandbox,
        pressure.load_percent,
        pressure.available_memory_mb,
        normalized_capabilities.join(","),
        worker.lease_expires_at
    );
    loop {
        let pressure = detect_pressure();
        if let Err(error) = manager.heartbeat_worker_pressure(&worker.worker_id, &pressure) {
            eprintln!("worker heartbeat failed: {error}");
        }
        let report = match manager.claim_action_report(&worker.worker_id) {
            Ok(report) => report,
            Err(error) if once => {
                return Err(error).context("claiming a remote action");
            }
            Err(error) => {
                eprintln!("worker claim failed: {error}");
                std::thread::sleep(Duration::from_millis(poll_ms.max(200)));
                continue;
            }
        };
        for blocked in &report.blocked {
            println!("worker blocked: {}: {}", blocked.action_key, blocked.reason);
        }
        match report.action {
            Some(action) => {
                println!(
                    "worker claim: {} (attempt {})",
                    action.action_key, action.attempts
                );
                let stop = Arc::new(AtomicBool::new(false));
                let preempt = CancellationToken::new();
                let heartbeat = {
                    let manager = manager.clone();
                    let action_key = action.action_key.clone();
                    let worker_id = worker.worker_id.clone();
                    let stop = Arc::clone(&stop);
                    let preempt = preempt.clone();
                    std::thread::spawn(move || {
                        while !stop.load(Ordering::Relaxed) {
                            std::thread::sleep(Duration::from_millis(500));
                            if stop.load(Ordering::Relaxed) {
                                break;
                            }
                            if let Ok(updated) = manager.heartbeat_action(&action_key, &worker_id) {
                                if updated.preempt_requested {
                                    preempt.request();
                                }
                            }
                        }
                    })
                };
                let outcome = (|| -> Result<Option<ContentHash>> {
                    let payload = action
                        .payload
                        .as_deref()
                        .ok_or_else(|| anyhow::anyhow!("action has no remote execution payload"))?;
                    let spec = ActionSpec::decode(payload)?;
                    // The manager performs admission, but the worker rechecks
                    // its own declaration before executing: a stale worker
                    // record must never run a sandbox-required action.
                    if let Some(reason) = spec
                        .requirements
                        .admission_failure(&normalized_capabilities, &resources)
                    {
                        anyhow::bail!("worker no longer satisfies action requirements: {reason}");
                    }
                    let bytes = if resources.sandbox {
                        let config = SandboxConfig::new(sandbox_root, resources.clone())
                            .with_cpu_seconds(cpu_limit_secs)
                            .keep(keep_sandbox);
                        execute_remote_spec_sandboxed(&spec, &action.action_key, &config, &preempt)?
                    } else {
                        execute_remote_spec_process(&spec, &action.action_key, &preempt)?
                    };
                    let Some(bytes) = bytes else {
                        return Ok(None);
                    };
                    let hash = ContentHash::new(hash_bytes(&bytes));
                    let mut variant =
                        ArtifactVariantRecord::new(hash.to_hex(), "binary", now_unix());
                    variant.target = spec.target.clone();
                    variant.optimization = spec.optimization.clone();
                    variant.compiler_version = spec.compiler_fingerprint.clone();
                    variant.abi_version = saqima_common::MODULE_ABI_VERSION;
                    variant.action_key = Some(action.action_key.clone());
                    variant.source_hash =
                        Some(ContentHash::new(hash_bytes(spec.source.as_bytes())).to_hex());
                    manager.put_artifact_with_variant(
                        &hash,
                        &bytes,
                        "binary",
                        0,
                        Some(&action.action_key),
                        &variant,
                    )?;
                    // Hold a short lease so an aggressive GC cannot reclaim the
                    // fresh result before the waiting client creates its own
                    // root that traverses these dependency edges.
                    if let Err(error) = manager.add_lease(
                        &worker.worker_id,
                        &format!("binary:{hash}"),
                        result_lease_secs,
                    ) {
                        eprintln!("worker lease could not be created: {error}");
                    }
                    // Remember the exact source the worker consumed and link
                    // it to the binary for reference-aware GC. This is
                    // auxiliary: a failure must not discard the binary result.
                    if let Err(error) = (|| -> Result<()> {
                        let source_bytes = spec.source.as_bytes();
                        let source_hash = ContentHash::new(hash_bytes(source_bytes));
                        manager.put_artifact(&source_hash, source_bytes, "source", 0)?;
                        manager.add_artifact_dependency(
                            &format!("binary:{hash}"),
                            &format!("source:{source_hash}"),
                        )?;
                        Ok(())
                    })() {
                        eprintln!("worker source metadata publish failed: {error}");
                    }
                    Ok(Some(hash))
                })();
                stop.store(true, Ordering::Relaxed);
                let _ = heartbeat.join();
                match outcome {
                    Ok(Some(hash)) => {
                        let done = manager.complete_action(
                            &action.action_key,
                            &worker.worker_id,
                            true,
                            Some(&hash.to_hex()),
                            Some("binary"),
                            None,
                        )?;
                        println!(
                            "worker complete: {} ({}) state={}",
                            action.action_key, hash, done.state
                        );
                    }
                    Ok(None) => {
                        let requeued =
                            manager.preempt_action(&action.action_key, &worker.worker_id)?;
                        println!(
                            "worker preempted: {} (state={}, priority={})",
                            action.action_key,
                            requeued.state,
                            requeued.priority.as_str()
                        );
                    }
                    Err(error) => {
                        let _ = manager.complete_action(
                            &action.action_key,
                            &worker.worker_id,
                            false,
                            None,
                            None,
                            Some(&error.to_string()),
                        );
                        eprintln!("worker failed: {}: {error}", action.action_key);
                    }
                }
                if once {
                    break;
                }
            }
            None => {
                println!("worker idle");
                if once {
                    break;
                }
                std::thread::sleep(Duration::from_millis(poll_ms));
            }
        }
    }
    Ok(())
}

fn describe_requirements(requirements: &ActionRequirements) -> String {
    let mut parts = Vec::new();
    if !requirements.capabilities.is_empty() {
        parts.push(format!(
            "capabilities=[{}]",
            requirements.capabilities.join(",")
        ));
    }
    if requirements.min_cpus > 0 {
        parts.push(format!("cpus>={}", requirements.min_cpus));
    }
    if requirements.min_memory_mb > 0 {
        parts.push(format!("memory>={}MiB", requirements.min_memory_mb));
    }
    if requirements.max_threads > 0 {
        parts.push(format!("threads<={}", requirements.max_threads));
    }
    if requirements.sandbox {
        parts.push("sandbox".to_string());
    }
    if parts.is_empty() {
        "none".to_string()
    } else {
        parts.join(" ")
    }
}

fn execute_remote_spec_sandboxed(
    spec: &ActionSpec,
    action_key: &str,
    config: &SandboxConfig,
    preempt: &CancellationToken,
) -> Result<Option<Vec<u8>>> {
    let sandbox = Sandbox::create(config, action_key)?;
    let payload = sandbox.work_dir().join("action.json");
    std::fs::write(&payload, spec.encode())
        .with_context(|| format!("writing {}", payload.display()))?;
    let output = sandbox.work_dir().join("artifact.bin");
    let executable = worker_executable()?;
    let mut command = sandbox.command(&executable)?;
    command
        .arg("worker-exec")
        .arg("--payload")
        .arg(&payload)
        .arg("--output")
        .arg(&output);
    apply_thread_limit(&mut command, &spec.requirements);
    let result = run_child_cancellable(&mut command, preempt, Duration::from_millis(100))
        .with_context(|| format!("spawning {}", executable.display()))?;
    sandbox.append_log(b"--- worker-exec stdout ---\n");
    sandbox.append_log(&result.stdout);
    sandbox.append_log(b"\n--- worker-exec stderr ---\n");
    sandbox.append_log(&result.stderr);
    if result.preempted {
        let _ = sandbox.finish();
        return Ok(None);
    }
    if !result.status.success() {
        let tail = sandbox.log_tail(4096);
        let directory = sandbox.preserve();
        let stderr = String::from_utf8_lossy(&result.stderr);
        anyhow::bail!(
            "sandboxed action failed ({}); sandbox retained at {}\n{}",
            result.status,
            directory.display(),
            if tail.trim().is_empty() {
                stderr.trim().to_string()
            } else {
                tail.trim().to_string()
            }
        );
    }
    let bytes = std::fs::read(&output)
        .with_context(|| format!("reading sandboxed artifact {}", output.display()))?;
    if let Some(path) = sandbox.finish()? {
        println!("worker sandbox kept: {}", path.display());
    }
    Ok(Some(bytes))
}

/// Run a non-sandboxed action in a child process so it can be preempted.
fn execute_remote_spec_process(
    spec: &ActionSpec,
    action_key: &str,
    preempt: &CancellationToken,
) -> Result<Option<Vec<u8>>> {
    let directory = tempfile::tempdir().context("creating worker staging directory")?;
    let payload = directory.path().join("action.json");
    std::fs::write(&payload, spec.encode())
        .with_context(|| format!("writing {}", payload.display()))?;
    let output = directory.path().join("artifact.bin");
    let executable = worker_executable()?;
    let mut command = std::process::Command::new(&executable);
    command
        .arg("worker-exec")
        .arg("--payload")
        .arg(&payload)
        .arg("--output")
        .arg(&output);
    apply_thread_limit(&mut command, &spec.requirements);
    let result = run_child_cancellable(&mut command, preempt, Duration::from_millis(100))
        .with_context(|| format!("spawning {} for {action_key}", executable.display()))?;
    if result.preempted {
        return Ok(None);
    }
    if !result.status.success() {
        anyhow::bail!(
            "worker-exec failed ({}): {}",
            result.status,
            String::from_utf8_lossy(&result.stderr).trim()
        );
    }
    let bytes =
        std::fs::read(&output).with_context(|| format!("reading artifact {}", output.display()))?;
    Ok(Some(bytes))
}

fn apply_thread_limit(command: &mut std::process::Command, requirements: &ActionRequirements) {
    if requirements.max_threads > 0 {
        let limit = requirements.max_threads.to_string();
        command.env("SAQ_MAX_THREADS", &limit);
        command.env("RAYON_NUM_THREADS", &limit);
        command.env("OMP_NUM_THREADS", &limit);
    }
}

fn worker_executable() -> Result<PathBuf> {
    if let Some(path) = std::env::var_os("SAQ_WORKER_EXECUTABLE") {
        return Ok(PathBuf::from(path));
    }
    if let Some(path) = std::env::var_os("CARGO_BIN_EXE_saq") {
        let path = PathBuf::from(path);
        // In unit tests Cargo may point this at the libtest harness
        // (`deps/saq-<hash>`), which does not understand `worker-exec`.
        if path.file_name().and_then(|name| name.to_str()) == Some("saq") && path.is_file() {
            return Ok(path);
        }
    }
    let current = std::env::current_exe().context("resolving the saq executable")?;
    // Unit tests run as `target/debug/deps/saq-<hash>`; the real binary is the
    // sibling `target/debug/saq`. Prefer it so tests exercise the same child
    // path as production.
    if current
        .parent()
        .and_then(|parent| parent.file_name())
        .is_some_and(|name| name == "deps")
    {
        if let Some(candidate) = current
            .parent()
            .and_then(|parent| parent.parent())
            .map(|parent| parent.join("saq"))
        {
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }
    Ok(current)
}

fn run_worker_exec(payload: &std::path::Path, output: &std::path::Path) -> Result<()> {
    let text = std::fs::read_to_string(payload)
        .with_context(|| format!("reading {}", payload.display()))?;
    let spec = ActionSpec::decode(&text)?;
    if let Ok(millis) = std::env::var("SAQ_WORKER_EXEC_DELAY_MS") {
        if let Ok(millis) = millis.parse::<u64>() {
            std::thread::sleep(Duration::from_millis(millis.min(60_000)));
        }
    }
    let bytes = execute_remote_spec(&spec)?;
    std::fs::write(output, &bytes).with_context(|| format!("writing {}", output.display()))?;
    println!("worker-exec: {} bytes", bytes.len());
    Ok(())
}

fn execute_remote_spec(spec: &ActionSpec) -> Result<Vec<u8>> {
    if !(1..=2).contains(&spec.schema_version) {
        anyhow::bail!("unsupported remote action schema {}", spec.schema_version);
    }
    spec.requirements
        .validate()
        .map_err(|message| anyhow::anyhow!("invalid action requirements: {message}"))?;
    if spec.requirements.max_threads > 0 {
        let limit = spec.requirements.max_threads.to_string();
        std::env::set_var("SAQ_MAX_THREADS", &limit);
        std::env::set_var("RAYON_NUM_THREADS", &limit);
        std::env::set_var("OMP_NUM_THREADS", &limit);
    }
    if spec.output_kind != "binary" {
        anyhow::bail!("unsupported remote output kind `{}`", spec.output_kind);
    }
    let fingerprint = CompilerFingerprint::current();
    if spec.compiler_fingerprint != fingerprint.as_string() {
        anyhow::bail!(
            "action requires compiler `{}`, worker has `{}`",
            spec.compiler_fingerprint,
            fingerprint.as_string()
        );
    }
    if spec.target != fingerprint.target.triple {
        anyhow::bail!(
            "action requires target `{}`, worker has `{}`",
            spec.target,
            fingerprint.target.triple
        );
    }
    let compiler = Compiler::new();
    let output = compiler.check_source(&spec.source, &spec.module);
    if !output.is_ok() {
        let diagnostics = output
            .diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.is_error())
            .map(|diagnostic| format!("{}[{}]: {}", "error", diagnostic.code, diagnostic.message))
            .collect::<Vec<_>>()
            .join("\n");
        anyhow::bail!("remote type check failed:\n{diagnostics}");
    }
    let optimization = parse_opt_level(&spec.optimization)?;
    let mut options = CodegenOptions {
        opt_level: optimization,
        debug_info: matches!(optimization, OptLevel::O0),
        target: fingerprint.target.triple.clone(),
        ..CodegenOptions::default()
    };
    if options.debug_info {
        if let Some(program) = &output.typed {
            options.debug_map = Some(debug_map_from_program(
                program,
                &spec.source,
                spec.module.clone(),
            ));
        }
    }
    let ir = compiler.emit_llvm_ir(&output, &options)?;
    let directory = std::env::temp_dir().join(format!(
        "saq-remote-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    std::fs::create_dir_all(&directory)?;
    let executable = directory.join("remote.bin");
    let result = (|| -> Result<Vec<u8>> {
        compile_ir_text_to_executable(&ir, &options, &executable)?;
        Ok(std::fs::read(&executable)?)
    })();
    let _ = std::fs::remove_dir_all(&directory);
    result
}

#[derive(Clone)]
struct InventoryServerState {
    path: PathBuf,
    token: Option<String>,
    client_id: Option<String>,
}

fn client_inventory_router(state: InventoryServerState) -> axum::Router {
    axum::Router::new()
        .route(
            "/health",
            axum::routing::get(|| async {
                axum::Json(serde_json::json!({
                    "status": "ok",
                    "service": "saqima-client",
                }))
            }),
        )
        .route("/v1/inventory", axum::routing::get(inventory_payload))
        .with_state(state)
}

async fn inventory_payload(
    axum::extract::State(state): axum::extract::State<InventoryServerState>,
    headers: axum::http::HeaderMap,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    if let Some(token) = state.token.as_deref() {
        let expected = format!("Bearer {token}");
        let actual = headers
            .get(axum::http::header::AUTHORIZATION)
            .and_then(|value: &axum::http::HeaderValue| value.to_str().ok());
        if actual != Some(expected.as_str()) {
            return (
                axum::http::StatusCode::UNAUTHORIZED,
                axum::Json(serde_json::json!({"error": "unauthorized"})),
            )
                .into_response();
        }
    }
    let fingerprint = CompilerFingerprint::current();
    match scan_inventory(
        &state.path,
        saqima_db::now_unix(),
        &fingerprint.target.triple,
        "debug",
        &fingerprint.as_string(),
        saqima_common::MODULE_ABI_VERSION,
    ) {
        Ok(mut inventory) => {
            inventory.client_id = state.client_id.clone();
            axum::Json(inventory).into_response()
        }
        Err(error) => (
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            axum::Json(serde_json::json!({"error": error.to_string()})),
        )
            .into_response(),
    }
}

async fn run_client_serve(
    listen: &str,
    path: PathBuf,
    token: Option<String>,
    client_id: Option<String>,
) -> Result<()> {
    let path = path.canonicalize().unwrap_or(path);
    let app = client_inventory_router(InventoryServerState {
        path,
        token,
        client_id,
    });
    let listener = tokio::net::TcpListener::bind(listen)
        .await
        .with_context(|| format!("binding client inventory listener `{listen}`"))?;
    let address = listener.local_addr()?;
    println!("client inventory: http://{address}");
    println!("inventory endpoint: http://{address}/v1/inventory");
    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    Ok(())
}

fn run_client(command: ClientCommand) -> Result<()> {
    match command {
        ClientCommand::Serve { .. } => {
            unreachable!("client serve is handled by the async command dispatcher")
        }
        ClientCommand::Register {
            server,
            path,
            kind,
            endpoint,
            same_host,
            outbound_only,
            sandbox,
            mounted_paths,
        } => {
            let manager = HttpGlobalManager::new(server);
            let mut config = ClientConfig::new(
                manager.base_url().to_string(),
                path.canonicalize().unwrap_or(path),
            )
            .with_kind(kind.into_db())
            .with_outbound_only(outbound_only);
            if same_host {
                config = config.with_same_host(true);
            }
            if let Some(sandbox) = sandbox {
                config = config.with_sandbox(sandbox);
            }
            for mapping in mounted_paths {
                let (host_path, client_path) = mapping.split_once(':').ok_or_else(|| {
                    anyhow::anyhow!("--mount must be HOST_PATH:CLIENT_PATH, got `{mapping}`")
                })?;
                if host_path.is_empty() || client_path.is_empty() {
                    anyhow::bail!("--mount requires non-empty host and client paths");
                }
                config = config.with_mount(host_path, client_path);
            }
            if let Some(endpoint) = endpoint {
                config = config.with_endpoint(endpoint);
            }
            let registration = manager.register(&config)?;
            println!("{}", serde_json::to_string_pretty(&registration)?);
        }
        ClientCommand::Heartbeat {
            server,
            client_id,
            watch,
            interval,
        } => {
            let manager = HttpGlobalManager::new(server);
            if !watch {
                let heartbeat = manager.heartbeat(&client_id)?;
                println!("{}", serde_json::to_string_pretty(&heartbeat)?);
            } else {
                let interval = Duration::from_secs(interval.unwrap_or(30).max(1));
                loop {
                    match manager.heartbeat(&client_id) {
                        Ok(heartbeat) => println!(
                            "client {client_id} lease_expires_at={}",
                            heartbeat.lease_expires_at
                        ),
                        Err(error) => eprintln!("heartbeat failed: {error}"),
                    }
                    std::thread::sleep(interval);
                }
            }
        }
        ClientCommand::Remove { server, client_id } => {
            let manager = HttpGlobalManager::new(server);
            let removed = manager.remove_client(&client_id)?;
            println!("removed: {removed}");
        }
        ClientCommand::PackageAdd {
            server,
            client_id,
            package,
            version,
            source,
            source_hash,
            interface_hash,
            binary_hash,
            target,
            optimization,
            compiler_version,
            abi_version,
            action_key,
        } => {
            let manager = HttpGlobalManager::new(server);
            let fingerprint = CompilerFingerprint::current();
            let target = target.unwrap_or_else(|| fingerprint.target.triple.clone());
            let optimization = optimization.unwrap_or_else(|| "default".to_string());
            let compiler_version = compiler_version.unwrap_or_else(|| fingerprint.as_string());
            let record = manager.add_client_package_with_artifacts(
                &client_id,
                &package,
                &version,
                &source,
                source_hash.as_deref(),
                interface_hash.as_deref(),
                binary_hash.as_deref(),
                &target,
                &optimization,
                &compiler_version,
                abi_version.unwrap_or(saqima_common::MODULE_ABI_VERSION),
                action_key.as_deref(),
            )?;
            println!("{}", serde_json::to_string_pretty(&record)?);
        }
        ClientCommand::PackagePrepare {
            server,
            client_id,
            package,
            version,
            payload,
            registry_url,
            download_strategy,
            target,
            optimization,
            priority,
            callback_url,
        } => {
            if let Some(strategy) = &download_strategy {
                DownloadStrategy::parse(strategy).ok_or_else(|| {
                    anyhow::anyhow!(
                        "invalid --download-strategy `{strategy}` (source_only, host_platform, all)"
                    )
                })?;
            }
            let manager = HttpGlobalManager::new(server);
            let options = PackagePrepareOptions {
                registry_url,
                download_strategy,
                target,
                optimization,
                payload,
                priority,
                callback_url,
                ..PackagePrepareOptions::default()
            };
            let result = manager.prepare_package(&client_id, &package, &version, &options)?;
            println!("{}", serde_json::to_string_pretty(&result)?);
        }
        ClientCommand::PackageRemove {
            server,
            client_id,
            package,
            version,
        } => {
            let manager = HttpGlobalManager::new(server);
            let removed = manager.remove_client_package(&client_id, &package, &version)?;
            println!("removed: {removed}");
        }
        ClientCommand::ModuleAdd {
            server,
            client_id,
            module,
            content_hash,
            interface_hash,
            binary_hash,
        } => {
            let manager = HttpGlobalManager::new(server);
            let record = manager.add_client_module(
                &client_id,
                &module,
                &content_hash,
                interface_hash.as_deref(),
                binary_hash.as_deref(),
            )?;
            println!("{}", serde_json::to_string_pretty(&record)?);
        }
        ClientCommand::ModuleRemove {
            server,
            client_id,
            module,
        } => {
            let manager = HttpGlobalManager::new(server);
            let removed = manager.remove_client_module(&client_id, &module)?;
            println!("removed: {removed}");
        }
        ClientCommand::ModuleList {
            server,
            client_id,
            json,
        } => {
            let manager = HttpGlobalManager::new(server);
            match client_id {
                Some(client_id) => {
                    let modules = manager.client_modules(&client_id)?;
                    if json {
                        println!("{}", serde_json::to_string_pretty(&modules)?);
                    } else {
                        for module in modules {
                            println!(
                                "{} content_hash={} interface_hash={:?} binary_hash={:?}",
                                module.module,
                                module.content_hash,
                                module.interface_hash,
                                module.binary_hash
                            );
                        }
                    }
                }
                None => {
                    let references = manager.module_references()?;
                    if json {
                        println!("{}", serde_json::to_string_pretty(&references)?);
                    } else {
                        for reference in references {
                            println!("{} clients={}", reference.module, reference.clients);
                        }
                    }
                }
            }
        }
        ClientCommand::PackageList {
            server,
            client_id,
            json,
        } => {
            let manager = HttpGlobalManager::new(server);
            match client_id {
                Some(client_id) => {
                    let packages = manager.client_packages(&client_id)?;
                    if json {
                        println!("{}", serde_json::to_string_pretty(&packages)?);
                    } else {
                        for package in packages {
                            println!(
                                "{} {} source={} source_hash={:?} interface_hash={:?} binary_hash={:?} target={} optimization={}",
                                package.name,
                                package.version,
                                package.source,
                                package.source_hash,
                                package.interface_hash,
                                package.binary_hash,
                                package.target,
                                package.optimization
                            );
                        }
                    }
                }
                None => {
                    let references = manager.package_references()?;
                    if json {
                        println!("{}", serde_json::to_string_pretty(&references)?);
                    } else {
                        for reference in references {
                            println!(
                                "{} {} clients={}",
                                reference.name, reference.version, reference.clients
                            );
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

fn run_package(command: PackageCommand) -> Result<()> {
    match command {
        PackageCommand::Check { manifest } => {
            let manifest = Manifest::load(&manifest)?;
            println!(
                "package: {} {}",
                manifest.package.name, manifest.package.version
            );
            println!("dependencies: {}", manifest.dependencies.len());
            println!("optimization: {}", manifest.build.optimization);
            if let Some(minimum) = &manifest.abi.minimum {
                println!("minimum ABI: {minimum}");
            }
        }
        PackageCommand::Resolve {
            manifest,
            registry,
            output,
            cache_dir,
            offline,
            vendor,
            require_signature,
        } => {
            let manifest_value = Manifest::load(&manifest)?;
            let cache = PackageCache::open(&cache_dir)?;
            let lockfile = if offline {
                let vendor = vendor.ok_or_else(|| {
                    anyhow::anyhow!("--offline requires --vendor <vendor-directory>")
                })?;
                let bundle = VendorBundle::load(&vendor, require_signature)?;
                PackageGraph::from_lockfile(&manifest_value, &bundle.lockfile)?;
                for locked in &bundle.lockfile.packages {
                    if let Some(package) = bundle.index.package(&locked.name, &locked.version) {
                        cache.store_package(package)?;
                    }
                }
                println!(
                    "package cache: offline vendor={} packages={} signed={}",
                    bundle.directory.display(),
                    bundle.lockfile.packages.len(),
                    bundle.report.signed_packages
                );
                bundle.lockfile
            } else {
                let registry_path = registry.ok_or_else(|| {
                    anyhow::anyhow!("resolve requires --registry unless --offline is set")
                })?;
                let registry_text = std::fs::read_to_string(&registry_path)
                    .with_context(|| format!("reading {}", registry_path.display()))?;
                let registry_value = RegistryIndex::parse(&registry_text)?;
                if require_signature {
                    registry_value.verify_signatures(true)?;
                }
                let key = cache.resolve_key(&manifest_value, &registry_value)?;
                let lockfile = match cache.load_lockfile(key)? {
                    Some(lockfile) => {
                        println!("package cache: hit ({key})");
                        lockfile
                    }
                    None => {
                        let lockfile = resolve_manifest(&manifest_value, &registry_value)?;
                        cache.store_lockfile(key, &lockfile)?;
                        println!("package cache: miss ({key})");
                        lockfile
                    }
                };
                for locked in &lockfile.packages {
                    if let Some(package) = registry_value.package(&locked.name, &locked.version) {
                        cache.store_package(package)?;
                    }
                }
                lockfile
            };
            let output = output.unwrap_or_else(|| default_lockfile_path(&manifest));
            std::fs::write(&output, lockfile.to_toml()?)
                .with_context(|| format!("writing {}", output.display()))?;
            println!("resolved {} package(s)", lockfile.packages.len());
            for package in &lockfile.packages {
                match &package.checksum {
                    Some(checksum) => {
                        println!("  {} {} ({checksum})", package.name, package.version)
                    }
                    None => println!("  {} {}", package.name, package.version),
                }
            }
            println!("lockfile: {}", output.display());
            println!("cache root: {}", cache.root().display());
        }
        PackageCommand::Graph {
            manifest,
            lockfile,
            baseline,
            json,
            cache_dir,
        } => {
            let manifest_value = Manifest::load(&manifest)?;
            let lockfile_text = std::fs::read_to_string(&lockfile)
                .with_context(|| format!("reading {}", lockfile.display()))?;
            let lock_value = Lockfile::parse(&lockfile_text)?;
            let cache = PackageCache::open(&cache_dir)?;
            let graph_key = cache.graph_key(&manifest_value, &lock_value)?;
            let graph = match cache.load_graph(graph_key)? {
                Some(graph) => {
                    println!("package graph cache: hit ({graph_key})");
                    graph
                }
                None => {
                    let graph = PackageGraph::from_lockfile(&manifest_value, &lock_value)?;
                    cache.store_graph(graph_key, &graph)?;
                    println!("package graph cache: miss ({graph_key})");
                    graph
                }
            };
            let invalidation = if let Some(baseline) = baseline {
                let baseline_text = std::fs::read_to_string(&baseline)
                    .with_context(|| format!("reading {}", baseline.display()))?;
                let baseline_value = Lockfile::parse(&baseline_text)?;
                let baseline_graph = PackageGraph::from_lockfile(&manifest_value, &baseline_value)?;
                Some(graph.compare(&baseline_graph))
            } else {
                None
            };
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "graph": &graph,
                        "graph_hash": graph.content_hash(),
                        "invalidation": &invalidation,
                    }))?
                );
            } else {
                println!(
                    "package graph: {} {}",
                    manifest_value.package.name, manifest_value.package.version
                );
                println!(
                    "nodes: {} edges: {} hash: {}",
                    graph.nodes.len(),
                    graph.edges().len(),
                    graph.content_hash()
                );
                for node in graph.nodes.values() {
                    println!(
                        "  {} {} source={} check={} build={}",
                        node.name, node.version, node.source, node.check_hash, node.build_hash
                    );
                }
                println!("edges:");
                for (dependent, dependency) in graph.edges() {
                    println!("  {dependent} -> {dependency}");
                }
                if let Some(report) = &invalidation {
                    println!(
                        "invalidation: {} invalidated, {} reused, {} rechecked, {} source-changed, {} interface-changed, {} added, {} removed",
                        report.invalidated.len(),
                        report.reused.len(),
                        report.rechecked.len(),
                        report.source_changed.len(),
                        report.interface_changed.len(),
                        report.added.len(),
                        report.removed.len()
                    );
                    for name in &report.invalidated {
                        println!("  invalidated {name}");
                    }
                }
            }
            if invalidation
                .as_ref()
                .is_some_and(|report| !report.is_clean())
            {
                anyhow::bail!("package graph invalidation detected");
            }
            if !json {
                println!("cache root: {}", cache.root().display());
            }
        }
        PackageCommand::Keygen {
            output,
            public_output,
        } => {
            let signer = PackageSigner::generate("keygen")?;
            let private = signer.private_key_hex()?;
            write_private_file(&output, private.as_bytes())?;
            let public = signer.public_key_hex();
            if let Some(path) = public_output {
                std::fs::write(&path, format!("{public}\n"))
                    .with_context(|| format!("writing {}", path.display()))?;
                println!("public key: {}", path.display());
            }
            println!("private key: {}", output.display());
            println!("publisher public key: {public}");
        }
        PackageCommand::Bundle {
            manifest,
            registry,
            output,
        } => {
            let manifest_value = Manifest::load(&manifest)?;
            let root = manifest
                .parent()
                .unwrap_or_else(|| std::path::Path::new("."));
            let source_files = collect_package_sources(root)?;
            let source_hash = ContentHash::new(
                hash_canonical_json(&source_files)
                    .map_err(|error| anyhow::anyhow!("hashing package sources: {error}"))?,
            );
            let package = saqima_package::RegistryPackage {
                name: manifest_value.package.name.clone(),
                version: manifest_value.package.version.clone(),
                source: "workspace+local".to_string(),
                checksum: Some(format!("blake3:{source_hash}")),
                source_hash: Some(source_hash),
                interface_hash: None,
                dependencies: manifest_value
                    .dependencies
                    .iter()
                    .filter_map(|(name, dependency)| {
                        dependency
                            .requirement()
                            .map(|requirement| (name.clone(), requirement.to_string()))
                    })
                    .collect(),
                source_files: source_files.clone(),
                artifacts: Vec::new(),
                signature: None,
            };
            if let Some(registry) = registry {
                let text = std::fs::read_to_string(&registry)
                    .with_context(|| format!("reading {}", registry.display()))?;
                let mut index = RegistryIndex::parse(&text)?;
                index.packages.retain(|existing| {
                    !(existing.name == package.name && existing.version == package.version)
                });
                index.packages.push(package);
                index
                    .packages
                    .sort_by(|a, b| a.name.cmp(&b.name).then(a.version.cmp(&b.version)));
                std::fs::write(&output, index.to_toml()?)
                    .with_context(|| format!("writing {}", output.display()))?;
                println!(
                    "bundled {} {} with {} source file(s) into {}",
                    manifest_value.package.name,
                    manifest_value.package.version,
                    source_files.len(),
                    output.display()
                );
            } else {
                let bytes = serde_json::to_vec_pretty(&package)?;
                std::fs::write(&output, bytes)
                    .with_context(|| format!("writing {}", output.display()))?;
                println!(
                    "bundled {} {} with {} source file(s): {}",
                    package.name,
                    package.version,
                    source_files.len(),
                    output.display()
                );
            }
        }
        PackageCommand::Sign {
            registry,
            key,
            publisher,
            output,
        } => {
            let registry_text = std::fs::read_to_string(&registry)
                .with_context(|| format!("reading {}", registry.display()))?;
            let mut index = RegistryIndex::parse(&registry_text)?;
            let key_text = std::fs::read_to_string(&key)
                .with_context(|| format!("reading {}", key.display()))?;
            let signer = PackageSigner::from_private_key_hex(&publisher, &key_text)?;
            let count = signer.sign_index(&mut index)?;
            std::fs::write(&output, index.to_toml()?)
                .with_context(|| format!("writing {}", output.display()))?;
            println!(
                "signed {count} package(s) as {} (public key {})",
                signer.publisher(),
                signer.public_key_hex()
            );
            println!("signed index: {}", output.display());
        }
        PackageCommand::Verify {
            registry,
            allow_unsigned,
            trust,
        } => {
            let registry_text = std::fs::read_to_string(&registry)
                .with_context(|| format!("reading {}", registry.display()))?;
            let index = RegistryIndex::parse(&registry_text)?;
            let require = !allow_unsigned;
            let trust = match trust {
                Some(path) => {
                    let text = std::fs::read_to_string(&path)
                        .with_context(|| format!("reading {}", path.display()))?;
                    PackageTrustStore::parse(&text)?
                }
                None => PackageTrustStore::default(),
            };
            if require && trust.is_empty() {
                anyhow::bail!(
                    "`package verify` requires `--trust <publishers.toml>` when signatures are required; otherwise a package can embed any self-signed key"
                );
            }
            let signed = if trust.is_empty() {
                index.verify_signatures(require)?
            } else {
                trust.verify_index(&index, require)?
            };
            let pinned = trust.publishers.len();
            println!(
                "verified {} package(s): {} signed, {} unsigned (require signatures: {require}, trusted publishers: {pinned})",
                index.packages.len(),
                signed,
                index.packages.len() - signed
            );
        }
        PackageCommand::Vendor {
            manifest,
            lockfile,
            registry,
            output,
            cache_dir,
            allow_unsigned,
            registry_url,
            download_strategy,
            target,
            optimization,
        } => {
            let manifest_value = Manifest::load(&manifest)?;
            let lockfile_text = std::fs::read_to_string(&lockfile)
                .with_context(|| format!("reading {}", lockfile.display()))?;
            let lockfile_value = Lockfile::parse(&lockfile_text)?;
            PackageGraph::from_lockfile(&manifest_value, &lockfile_value)?;
            let registry_text = std::fs::read_to_string(&registry)
                .with_context(|| format!("reading {}", registry.display()))?;
            let registry_value = RegistryIndex::parse(&registry_text)?;
            let cache = PackageCache::open(&cache_dir)?;
            let strategy = DownloadStrategy::parse(&download_strategy).ok_or_else(|| {
                anyhow::anyhow!(
                    "invalid --download-strategy `{download_strategy}` (source_only, host_platform, all)"
                )
            })?;
            let policy = VendorArtifactPolicy {
                source_only: strategy == DownloadStrategy::SourceOnly,
                target: (strategy == DownloadStrategy::HostPlatform).then(|| {
                    target
                        .clone()
                        .unwrap_or_else(saqima_server::host_target_triple)
                }),
                optimization: optimization.clone(),
            };
            let report = match registry_url {
                Some(url) => {
                    let client = saqima_registry::RegistryClient::new(&url);
                    let mut blobs = std::collections::BTreeMap::new();
                    for package in &registry_value.packages {
                        for artifact in package
                            .artifacts
                            .iter()
                            .filter(|artifact| policy.includes(artifact))
                        {
                            if blobs.contains_key(&artifact.content_hash) {
                                continue;
                            }
                            let bytes = client
                                .get_blob(&artifact.content_hash)
                                .map_err(|error| anyhow::anyhow!(error))?;
                            blobs.insert(artifact.content_hash, bytes);
                        }
                    }
                    vendor_packages_with_blobs_filtered(
                        &cache,
                        &lockfile_value,
                        &registry_value,
                        &output,
                        !allow_unsigned,
                        &blobs,
                        &policy,
                    )?
                }
                None => vendor_packages(
                    &cache,
                    &lockfile_value,
                    &registry_value,
                    &output,
                    !allow_unsigned,
                )?,
            };
            println!(
                "vendored {} package(s): {} signed, {} unsigned, {} artifact(s), {} source file(s)",
                report.packages,
                report.signed_packages,
                report.packages - report.signed_packages,
                report.artifacts,
                report.source_files
            );
            println!("vendor root: {}", output.display());
            println!("vendor lockfile: {}", output.join("saqima.lock").display());
            println!("cache root: {}", cache.root().display());
        }
        PackageCommand::Artifacts {
            registry,
            package,
            version,
            target,
            optimization,
            json,
        } => {
            let text = std::fs::read_to_string(&registry)
                .with_context(|| format!("reading {}", registry.display()))?;
            let index = RegistryIndex::parse(&text)?;
            let artifact = index
                .artifact_for(&package, &version, &target, &optimization)
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "no artifact for `{package} {version}` target `{target}` optimization `{optimization}`"
                    )
                })?;
            if json {
                println!("{}", serde_json::to_string_pretty(artifact)?);
            } else {
                println!(
                    "artifact: kind={} target={} optimization={} abi={} hash={}",
                    artifact.kind,
                    artifact.target,
                    artifact.optimization,
                    artifact.abi,
                    artifact.content_hash
                );
            }
        }
        PackageCommand::Upload { registry_url, file } => {
            let bytes =
                std::fs::read(&file).with_context(|| format!("reading {}", file.display()))?;
            let client = saqima_registry::RegistryClient::new(&registry_url);
            let hash = client
                .put_blob(&bytes)
                .map_err(|error| anyhow::anyhow!(error))?;
            println!("uploaded {} bytes as {hash}", bytes.len());
        }
        PackageCommand::Download {
            registry_url,
            hash,
            output,
        } => {
            let hash = ContentHash::from_hex(&hash)
                .map_err(|error| anyhow::anyhow!("invalid hash: {error}"))?;
            let client = saqima_registry::RegistryClient::new(&registry_url);
            let bytes = client
                .get_blob(&hash)
                .map_err(|error| anyhow::anyhow!(error))?;
            if let Some(parent) = output.parent() {
                if !parent.as_os_str().is_empty() {
                    std::fs::create_dir_all(parent)?;
                }
            }
            std::fs::write(&output, &bytes)
                .with_context(|| format!("writing {}", output.display()))?;
            println!("downloaded {} bytes to {}", bytes.len(), output.display());
        }
        PackageCommand::Pin {
            registry_url,
            publisher,
            public_key,
            admin_token,
        } => {
            let client = saqima_registry::RegistryClient::new(&registry_url);
            let policy = client
                .pin_publisher(&publisher, &public_key, admin_token.as_deref())
                .map_err(|error| anyhow::anyhow!(error))?;
            println!(
                "pinned publisher `{publisher}` to {}",
                policy.pinned.get(&publisher).cloned().unwrap_or_default()
            );
        }
        PackageCommand::Revoke {
            registry_url,
            publisher,
            public_key,
            admin_token,
        } => {
            let client = saqima_registry::RegistryClient::new(&registry_url);
            let policy = client
                .revoke_publisher(&publisher, public_key.as_deref(), admin_token.as_deref())
                .map_err(|error| anyhow::anyhow!(error))?;
            match public_key {
                Some(key) => println!("revoked publisher `{publisher}` key {key}"),
                None => println!("revoked publisher `{publisher}`"),
            }
            println!(
                "registry: pinned={} revoked_publishers={} revoked_keys={}",
                policy.pinned.len(),
                policy.revoked_publishers.len(),
                policy.revoked_keys.len()
            );
        }
        PackageCommand::CacheStats { cache_dir } => {
            let cache = PackageCache::open(&cache_dir)?;
            let stats = cache.stats()?;
            println!("package cache: {}", cache.root().display());
            println!(
                "entries: locks={} graphs={} packages={} indexes={}",
                stats.lockfiles, stats.graphs, stats.packages, stats.indexes
            );
        }
    }
    Ok(())
}

fn collect_package_sources(
    root: &std::path::Path,
) -> Result<std::collections::BTreeMap<String, String>> {
    fn walk(
        root: &std::path::Path,
        directory: &std::path::Path,
        files: &mut std::collections::BTreeMap<String, String>,
    ) -> Result<()> {
        let mut entries = std::fs::read_dir(directory)
            .with_context(|| format!("reading {}", directory.display()))?
            .collect::<std::io::Result<Vec<_>>>()
            .with_context(|| format!("reading {}", directory.display()))?;
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().to_string();
            if path.is_dir() {
                if matches!(
                    name.as_str(),
                    ".git" | "target" | ".saqima" | "vendor" | "node_modules"
                ) {
                    continue;
                }
                walk(root, &path, files)?;
                continue;
            }
            let is_source = path.extension().and_then(|extension| extension.to_str())
                == Some("sqi")
                || name == "saqima.toml";
            if !is_source {
                continue;
            }
            let relative = path
                .strip_prefix(root)
                .with_context(|| format!("{} is outside {}", path.display(), root.display()))?
                .to_string_lossy()
                .replace('\\', "/");
            let contents = std::fs::read_to_string(&path)
                .with_context(|| format!("reading {}", path.display()))?;
            files.insert(relative, contents);
        }
        Ok(())
    }
    let mut files = std::collections::BTreeMap::new();
    walk(root, root, &mut files)?;
    if files.is_empty() {
        anyhow::bail!(
            "package source directory {} contains no .sqi or saqima.toml files",
            root.display()
        );
    }
    Ok(files)
}

fn default_lockfile_path(manifest: &std::path::Path) -> PathBuf {
    manifest
        .parent()
        .unwrap_or_else(|| std::path::Path::new("."))
        .join("saqima.lock")
}

fn write_private_file(path: &std::path::Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("creating {}", parent.display()))?;
        }
    }
    std::fs::write(path, bytes).with_context(|| format!("writing {}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = std::fs::metadata(path)
            .with_context(|| format!("reading metadata for {}", path.display()))?
            .permissions();
        permissions.set_mode(0o600);
        std::fs::set_permissions(path, permissions)
            .with_context(|| format!("setting permissions on {}", path.display()))?;
    }
    Ok(())
}

fn source_files(path: &std::path::Path) -> Result<Vec<PathBuf>> {
    fn collect(path: &std::path::Path, out: &mut Vec<PathBuf>) -> Result<()> {
        let metadata = std::fs::metadata(path)
            .with_context(|| format!("reading metadata for {}", path.display()))?;
        if metadata.is_dir() {
            let mut entries = std::fs::read_dir(path)
                .with_context(|| format!("reading directory {}", path.display()))?
                .collect::<std::io::Result<Vec<_>>>()
                .with_context(|| format!("reading directory {}", path.display()))?;
            entries.sort_by_key(|entry| entry.path());
            for entry in entries {
                collect(&entry.path(), out)?;
            }
        } else if path.extension().and_then(|ext| ext.to_str()) == Some("sqi") {
            out.push(path.to_path_buf());
        }
        Ok(())
    }
    let mut files = Vec::new();
    collect(path, &mut files)?;
    if files.is_empty() {
        anyhow::bail!("no .sqi files found at {}", path.display());
    }
    Ok(files)
}

fn run_fmt(path: &std::path::Path, check: bool, write: bool) -> Result<()> {
    if check && write {
        anyhow::bail!("--check and --write are mutually exclusive");
    }
    let files = source_files(path)?;
    if path.is_dir() && !check && !write {
        anyhow::bail!("formatting a directory requires --check or --write");
    }
    let mut different = false;
    for file in &files {
        let source =
            std::fs::read_to_string(file).with_context(|| format!("reading {}", file.display()))?;
        let formatted = match format_source(&source) {
            Ok(formatted) => formatted,
            Err(error) => {
                eprintln!("saqfmt: {}: {error}", file.display());
                different = true;
                continue;
            }
        };
        if check {
            if formatted == source {
                println!("formatted: {}", file.display());
            } else {
                println!("would reformat: {}", file.display());
                different = true;
            }
        } else if write {
            if formatted == source {
                println!("unchanged: {}", file.display());
            } else {
                std::fs::write(file, formatted)
                    .with_context(|| format!("writing {}", file.display()))?;
                println!("formatted: {}", file.display());
            }
        } else {
            print!("{formatted}");
        }
    }
    if different {
        anyhow::bail!("format check failed");
    }
    Ok(())
}

fn run_lint(path: &std::path::Path, json: bool, deny: bool, allow: &[String]) -> Result<()> {
    let files = source_files(path)?;
    let options = LintOptions {
        allow: allow.iter().cloned().collect(),
    };
    let mut diagnostics = Vec::new();
    let mut failed = false;
    let mut warnings = 0usize;
    let mut errors = 0usize;
    for file in &files {
        let source =
            std::fs::read_to_string(file).with_context(|| format!("reading {}", file.display()))?;
        let output = lint_source_with(&source, &options);
        if !output.is_ok() || (deny && output.has_warnings()) {
            failed = true;
        }
        for diagnostic in output.diagnostics {
            match diagnostic.severity {
                saqima_common::Severity::Error => errors += 1,
                saqima_common::Severity::Warning => warnings += 1,
                _ => {}
            }
            let (line, column) = line_column(&source, diagnostic.span.start);
            let (end_line, end_column) = line_column(&source, diagnostic.span.end);
            if json {
                diagnostics.push(serde_json::json!({
                    "file": file.display().to_string(),
                    "rule": &diagnostic.rule,
                    "severity": &diagnostic.severity,
                    "message": &diagnostic.message,
                    "start": { "line": line, "column": column },
                    "end": { "line": end_line, "column": end_column },
                    "fix": &diagnostic.fix,
                }));
            } else {
                println!(
                    "{}:{}:{}: {:?}[{}]: {}",
                    file.display(),
                    line,
                    column,
                    diagnostic.severity,
                    diagnostic.rule,
                    diagnostic.message
                );
            }
        }
    }
    if json {
        println!("{}", serde_json::to_string_pretty(&diagnostics)?);
    } else {
        println!("{warnings} warning(s), {errors} error(s)");
    }
    if failed {
        anyhow::bail!("lint failed");
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn run_dbg(
    path: &std::path::Path,
    breakpoint: Option<String>,
    run: bool,
    batch: bool,
    output: Option<PathBuf>,
    root: &std::path::Path,
    lldb_commands: &[String],
    args: &[String],
) -> Result<()> {
    let session = DebugSession::build(
        path,
        &DebugBuildOptions {
            output,
            root: root.to_path_buf(),
        },
    )
    .map_err(|error| anyhow::anyhow!(error.to_string()))?
    .with_breakpoint_opt(breakpoint)
    .with_run(run)
    .with_batch(batch)
    .with_program_args(args.to_vec())
    .with_lldb_options(lldb_commands);
    println!("debug executable: {}", session.executable.display());
    if let Some(dsym) = &session.dsym {
        println!("dSYM: {}", dsym.display());
    }
    let mut last_status = None;
    for attempt in 0..5 {
        let status = session
            .launch()
            .map_err(|error| anyhow::anyhow!(error.to_string()))?;
        if status.success() {
            return Ok(());
        }
        last_status = Some(status);
        if attempt < 4 {
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
    }
    anyhow::bail!(
        "debugger exited with {}",
        last_status.expect("at least one attempt")
    )
}

fn run_doc(
    path: &std::path::Path,
    html: bool,
    output: Option<&std::path::Path>,
    hash_only: bool,
) -> Result<()> {
    let files = source_files(path)?;
    if files.len() > 1 && output.is_none() && !hash_only {
        anyhow::bail!("documenting a directory requires --output");
    }
    let output_is_dir = output.is_some_and(|output| output.is_dir()) || path.is_dir();
    if files.len() > 1 && output.is_some() && !output_is_dir {
        anyhow::bail!("multiple documentation files require an output directory");
    }
    if let Some(output) = output {
        if output_is_dir || files.len() > 1 {
            std::fs::create_dir_all(output)
                .with_context(|| format!("creating {}", output.display()))?;
        }
    }
    for file in &files {
        let source =
            std::fs::read_to_string(file).with_context(|| format!("reading {}", file.display()))?;
        let docs = generate_docs(&source)
            .map_err(|error| anyhow::anyhow!("{}: {error}", file.display()))?;
        let hash = docs.content_hash();
        if hash_only {
            println!("{} {}", docs.module, hash);
            continue;
        }
        let rendered = if html {
            docs.to_html()
        } else {
            format!(
                "{}
",
                docs.to_json_pretty()?
            )
        };
        match output {
            Some(output) if output_is_dir || files.len() > 1 => {
                let name = docs
                    .module
                    .chars()
                    .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '_' })
                    .collect::<String>();
                let extension = if html { "html" } else { "json" };
                let target = output.join(format!("{name}.{extension}"));
                std::fs::write(&target, rendered)
                    .with_context(|| format!("writing {}", target.display()))?;
                println!("docs: {}", target.display());
                println!("docs hash: {hash}");
            }
            Some(output) => {
                std::fs::write(output, rendered)
                    .with_context(|| format!("writing {}", output.display()))?;
                println!("docs: {}", output.display());
                println!("docs hash: {hash}");
            }
            None => print!("{rendered}"),
        }
    }
    Ok(())
}

fn test_options(
    filter: Option<&str>,
    jobs: usize,
    no_cache: bool,
    cache_root: &std::path::Path,
    optimization: &str,
) -> Result<TestOptions> {
    let opt_level = parse_opt_level(optimization)?;
    Ok(TestOptions {
        filter: filter.map(str::to_string),
        jobs,
        cache_root: (!no_cache).then(|| cache_root.to_path_buf()),
        opt_level,
        debug_info: matches!(opt_level, OptLevel::O0),
    })
}

fn run_test(path: &std::path::Path, options: &TestOptions, list: bool, json: bool) -> Result<()> {
    let files = source_files(path)?;
    if list {
        for file in &files {
            let source = std::fs::read_to_string(file)
                .with_context(|| format!("reading {}", file.display()))?;
            let tests = discover_tests(&source)
                .map_err(|error| anyhow::anyhow!("{}: {error}", file.display()))?;
            for test in tests {
                println!("{}: test", test.qualified);
            }
        }
        return Ok(());
    }

    let mut files_output = Vec::new();
    let mut total_passed = 0usize;
    let mut total_failed = 0usize;
    let mut total_cached = 0usize;
    let mut failed = false;
    for file in &files {
        let report = match run_path(file, options) {
            Ok(report) => report,
            Err(error) => {
                eprintln!("{}: {error}", file.display());
                failed = true;
                continue;
            }
        };
        total_passed += report.passed;
        total_failed += report.failed;
        total_cached += report.cached;
        if !report.is_ok() {
            failed = true;
        }
        if json {
            files_output.push(serde_json::json!({
                "file": file.display().to_string(),
                "outcomes": &report.outcomes,
                "passed": report.passed,
                "failed": report.failed,
                "cached": report.cached,
            }));
        } else {
            if files.len() > 1 {
                println!("{}:", file.display());
            }
            for outcome in &report.outcomes {
                let status = if outcome.passed { "ok" } else { "FAILED" };
                let cached = if outcome.cached { " (cached)" } else { "" };
                println!("test {} ... {status}{cached}", outcome.qualified);
                if let Some(error) = &outcome.error {
                    println!("  {error}");
                }
            }
            println!(
                "test result: {}. {} passed; {} failed; {} cached",
                if report.is_ok() { "ok" } else { "FAILED" },
                report.passed,
                report.failed,
                report.cached
            );
        }
    }
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "files": files_output,
                "passed": total_passed,
                "failed": total_failed,
                "cached": total_cached,
            }))?
        );
    } else if files.len() > 1 {
        println!("total: {total_passed} passed; {total_failed} failed; {total_cached} cached");
    }
    if failed {
        anyhow::bail!("test run failed");
    }
    Ok(())
}

fn run_lto_index(
    path: &std::path::Path,
    optimization: &str,
    root: &std::path::Path,
    output: Option<&std::path::Path>,
    server: Option<&str>,
) -> Result<()> {
    let opt_level = parse_opt_level(optimization)?;
    if matches!(opt_level, OptLevel::O0) {
        anyhow::bail!("ThinLTO requires -O1 or higher");
    }
    let project = load_project_tree(path)?;
    let check = project.check();
    if !check.is_ok() {
        for diagnostic in &check.diagnostics {
            if diagnostic.is_error() {
                eprintln!(
                    "{:?}[{}]: {}",
                    diagnostic.severity, diagnostic.code, diagnostic.message
                );
            }
        }
        anyhow::bail!("project type check failed");
    }
    let options = CodegenOptions {
        opt_level,
        debug_info: false,
        target: "host".to_string(),
        thin_lto: true,
        ..CodegenOptions::default()
    };
    let module_cache = root.join("project-modules");
    let build_output = root.join("lto-index-build");
    let reuse = project.build_checked_cached(&check, &build_output, &options, &module_cache)?;
    let digest = reuse
        .thin_lto_index
        .ok_or_else(|| anyhow::anyhow!("project did not produce a ThinLTO index"))?;
    let index_path = module_cache
        .join("thinlto")
        .join(format!("{}.json", digest.to_hex()));
    let index = ThinLtoIndex::load(&index_path)?;
    let output = output
        .map(std::path::Path::to_path_buf)
        .unwrap_or_else(|| root.join("thinlto-index.json"));
    index.store(&output)?;
    println!("ThinLTO index: {}", output.display());
    println!("digest: {digest}");
    println!("modules: {}", index.modules.len());
    for module in &index.modules {
        println!(
            "  {} object={} interface={}",
            module.module, module.object_hash, module.interface_hash
        );
    }
    if let Some(server) = server {
        let manager = HttpGlobalManager::new(server);
        for module in &index.modules {
            let object_path = module_cache
                .join("obj")
                .join(format!("{}.o", module.cache_key.to_hex()));
            let bytes = std::fs::read(&object_path)
                .with_context(|| format!("reading {}", object_path.display()))?;
            index.verify_object_bytes(module, &bytes)?;
            manager.put_artifact_with_key(
                &module.object_hash,
                &bytes,
                "bitcode",
                0,
                Some(&format!("thinlto:{}", module.object_hash)),
            )?;
        }
        let bytes = std::fs::read(&index_path)?;
        let index_content = ContentHash::new(hash_bytes(&bytes));
        manager.put_artifact_with_key(
            &index_content,
            &bytes,
            "thinlto-index",
            0,
            Some(&format!("thinlto-index:{}", index.digest)),
        )?;
        println!("uploaded: {} bitcode object(s)", index.modules.len());
    }
    Ok(())
}

fn run_lto_link(
    index_path: &std::path::Path,
    root: &std::path::Path,
    output: Option<&std::path::Path>,
    server: Option<&str>,
) -> Result<()> {
    let index = ThinLtoIndex::load(index_path)?;
    let module_cache = root.join("project-modules");
    let mut objects = std::collections::BTreeMap::new();
    for module in &index.modules {
        let object_path = module_cache
            .join("obj")
            .join(format!("{}.o", module.cache_key.to_hex()));
        if !object_path.is_file() {
            if let Some(server) = server {
                let manager = HttpGlobalManager::new(server);
                let bytes = manager.get_artifact(&module.object_hash)?;
                index.verify_object_bytes(module, &bytes)?;
                if let Some(parent) = object_path.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                std::fs::write(&object_path, &bytes)
                    .with_context(|| format!("writing {}", object_path.display()))?;
                println!("imported: {} {} bytes", module.module, bytes.len());
            }
        }
        objects.insert(module.object_hash, object_path);
    }
    let opt_level = parse_opt_level(&index.optimization)?;
    let options = CodegenOptions {
        opt_level,
        debug_info: false,
        target: index.target.clone(),
        thin_lto: true,
        ..CodegenOptions::default()
    };
    let output = output
        .map(std::path::Path::to_path_buf)
        .unwrap_or_else(|| index_path.with_extension("bin"));
    if let Some(parent) = output.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    index.link_with_objects(
        &objects,
        &output,
        &options,
        &CompilerFingerprint::current().as_string(),
    )?;
    make_executable(&output)?;
    println!("linked: {}", output.display());
    Ok(())
}

fn run_action_key(path: &PathBuf, action: ActionArg, optimization: &str) -> Result<()> {
    let compiler = Compiler::new();
    let output = compiler.check_path(path)?;
    let opt_level = parse_opt_level(optimization)?;
    let mut options = CodegenOptions {
        opt_level,
        debug_info: matches!(opt_level, OptLevel::O0),
        target: compiler.fingerprint.target.triple.clone(),
        ..CodegenOptions::default()
    };
    let mut codegen_flags = vec![format!("opt-level:{}", options.opt_level.as_str())];
    if options.debug_info {
        if let Some(program) = &output.typed {
            let source = std::fs::read_to_string(path)?;
            let map = debug_map_from_program(program, &source, path.display().to_string());
            options.debug_map = Some(map);
            codegen_flags.push(format!(
                "debug-map:{}",
                ContentHash::new(hash_canonical_json(options.debug_map.as_ref().unwrap())?)
            ));
        }
    }
    append_codegen_options_flags(&mut codegen_flags, &options);
    let key = compiler
        .action_key(
            action.into_build(),
            &output,
            optimization,
            &[],
            &codegen_flags,
        )
        .expect("action key");
    println!("module: {}", output.module);
    println!("action: {:?}", key.action);
    println!("action key: {}", key.content_hash());
    Ok(())
}

fn env_filter() -> tracing_subscriber::EnvFilter {
    tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| "saqima_server=info,saq=info".into())
}

fn init_tracing() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(env_filter())
        .try_init();
}

fn init_server_tracing(log_file: Option<&std::path::Path>, max_log_bytes: Option<u64>) {
    saqima_server::set_log_limit_bytes(max_log_bytes);
    let Some(path) = log_file else {
        init_tracing();
        return;
    };
    let path = path.to_path_buf();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let writer_path = path.clone();
    let _ = tracing_subscriber::fmt()
        .with_env_filter(env_filter())
        .with_ansi(false)
        .with_writer(move || RotatingWriter::new(&writer_path))
        .try_init();
}

struct RotatingWriter {
    path: std::path::PathBuf,
    file: Option<std::fs::File>,
}

impl RotatingWriter {
    fn new(path: &std::path::Path) -> Self {
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .unwrap_or_else(|_| std::fs::File::create(path).expect("create log file"));
        Self {
            path: path.to_path_buf(),
            file: Some(file),
        }
    }

    fn rotate(&mut self) -> std::io::Result<()> {
        let name = self
            .path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("saqima.log");
        let rotated = self.path.with_file_name(format!("{name}.1"));
        self.file.take();
        std::fs::rename(&self.path, &rotated)?;
        self.file = Some(
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.path)?,
        );
        Ok(())
    }
}

impl std::io::Write for RotatingWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if let Some(max) = saqima_server::log_limit_bytes().filter(|max| *max > 0) {
            let len = self
                .file
                .as_ref()
                .and_then(|file| file.metadata().ok())
                .map(|metadata| metadata.len())
                .unwrap_or(0);
            if len > 0 && len.saturating_add(buf.len() as u64) > max {
                self.rotate()?;
            }
        }
        match self.file.as_mut() {
            Some(file) => std::io::Write::write(file, buf),
            None => Err(std::io::Error::other("log file is not open")),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self.file.as_mut() {
            Some(file) => std::io::Write::flush(file),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    /// LLDB attaches are process-global on macOS; running two debugger tests in
    /// parallel makes the second attach fail under load. Keep them serial.
    #[cfg(target_os = "macos")]
    static DEBUGGER_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn package_graph_cli_reports_clean_and_invalidated_graphs() {
        let directory = tempfile::tempdir().unwrap();
        let manifest = directory.path().join("saqima.toml");
        std::fs::write(
            &manifest,
            "[package]\nname = \"root\"\nversion = \"0.1.0\"\n[dependencies]\napp = \"1.0\"\n",
        )
        .unwrap();
        let lock = directory.path().join("saqima.lock");
        std::fs::write(
            &lock,
            "version = 1\n[[package]]\nname = \"app\"\nversion = \"1.0.0\"\nsource = \"registry+test\"\nchecksum = \"app-1\"\n",
        )
        .unwrap();
        assert!(run_package(PackageCommand::Graph {
            manifest: manifest.clone(),
            lockfile: lock.clone(),
            baseline: Some(lock.clone()),
            json: false,
            cache_dir: directory.path().join("package-cache"),
        })
        .is_ok());

        let changed = directory.path().join("changed.lock");
        std::fs::write(
            &changed,
            "version = 1\n[[package]]\nname = \"app\"\nversion = \"1.0.0\"\nsource = \"registry+test\"\nchecksum = \"app-2\"\n",
        )
        .unwrap();
        assert!(run_package(PackageCommand::Graph {
            manifest: manifest.clone(),
            lockfile: changed,
            baseline: Some(lock.clone()),
            json: false,
            cache_dir: directory.path().join("package-cache"),
        })
        .is_err());

        let missing = directory.path().join("missing.lock");
        std::fs::write(&missing, "version = 1\n").unwrap();
        assert!(run_package(PackageCommand::Graph {
            manifest,
            lockfile: missing,
            baseline: None,
            json: false,
            cache_dir: directory.path().join("package-cache"),
        })
        .is_err());
    }

    #[test]
    fn interface_check_cli_accepts_old_smi_and_rejects_future_or_bad_source() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("app.sqi");
        std::fs::write(
            &source,
            "module app;\nimport lib;\nfn main() -> i32 {\n    let point = origin();\n    add(point.x, 2)\n}\n",
        )
        .unwrap();
        let fixtures =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../saqima-interface/fixtures");
        run_interface_check(&fixtures.join("old-lib.smi.json"), &source, false, false).unwrap();
        assert!(run_interface_check(
            &fixtures.join("future-format-minor.smi.json"),
            &source,
            false,
            false
        )
        .is_err());

        let bad = directory.path().join("bad.sqi");
        std::fs::write(
            &bad,
            "module app;\nimport lib;\nfn main() -> i32 { add(true, 2) }\n",
        )
        .unwrap();
        assert!(
            run_interface_check(&fixtures.join("old-lib.smi.json"), &bad, false, false).is_err()
        );
    }

    #[test]
    fn interface_check_cli_reconstructs_trait_and_effect_methods() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("trait-app.sqi");
        std::fs::write(
            &source,
            "module app;\nimport lib;\nstruct Local { x: i32 }\nimpl Show for Local {\n    fn show(&self) -> i32 { self.x }\n    fn label(&self, prefix: i32) -> i32 { prefix + self.x }\n}\nfn describe<T: Show>(value: T) -> i32 { value.show() + value.label(1) }\nfn emit() -> i32 !{Telemetry} { Telemetry.record(\"boot\") }\nfn main() -> i32 { describe(Local { x: 40 }) }\n",
        )
        .unwrap();
        let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../saqima-interface/fixtures/old-trait-lib.smi.json");
        run_interface_check(&fixture, &source, false, false).unwrap();

        let bad = directory.path().join("trait-bad.sqi");
        std::fs::write(
            &bad,
            "module app;\nimport lib;\nfn bad<T: Show>(value: T) -> i32 { value.show(1) }\nfn main() -> i32 { 0 }\n",
        )
        .unwrap();
        assert!(run_interface_check(&fixture, &bad, false, false).is_err());
    }

    #[test]
    fn debug_format_validation_is_platform_aware() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("debug-format.sqi");
        std::fs::write(&source, "module demo; fn main() -> i32 { 42 }").unwrap();
        let dependencies = DependencyBuildOptions {
            offline: false,
            lockfile: None,
            vendor: None,
            package_cache: directory.path().join("package-cache"),
            require_signature: false,
        };
        let build = |format, output: &std::path::Path| {
            run_build_with_dependencies(
                &source,
                "debug",
                false,
                format,
                false,
                saqima_codegen_llvm::AllocatorOptions::default(),
                &ActionRequirements::default(),
                ActionPriority::Foreground,
                None,
                BackendArg::Llvm,
                Some(output),
                false,
                false,
                None,
                false,
                &directory.path().join("cache"),
                None,
                &[],
                &dependencies,
            )
        };
        build(
            saqima_codegen_llvm::DebugInfoFormat::Dwarf,
            &directory.path().join("dwarf-bin"),
        )
        .unwrap();

        #[cfg(not(target_os = "windows"))]
        {
            let error = build(
                saqima_codegen_llvm::DebugInfoFormat::Pdb,
                &directory.path().join("pdb-bin"),
            )
            .unwrap_err();
            assert!(error.to_string().contains("PDB"), "{error}");
        }
        #[cfg(not(any(target_os = "linux", target_os = "android", target_os = "freebsd")))]
        {
            let error = build(
                saqima_codegen_llvm::DebugInfoFormat::SplitDwarf,
                &directory.path().join("split-bin"),
            )
            .unwrap_err();
            assert!(error.to_string().contains("split DWARF"), "{error}");
        }
    }

    #[test]
    fn interface_cli_writes_signed_binary_artifacts_and_rejects_tampering() {
        let directory = tempfile::tempdir().unwrap();
        let library = directory.path().join("lib.sqi");
        std::fs::write(
            &library,
            "module lib;\npub trait Show { fn show(&self) -> i32; }\npub struct Point { pub x: i32 }\n",
        )
        .unwrap();
        let consumer = directory.path().join("app.sqi");
        std::fs::write(
            &consumer,
            "module app;\nimport lib;\nstruct Local { x: i32 }\nimpl Show for Local { fn show(&self) -> i32 { self.x } }\nfn read<T: Show>(value: T) -> i32 { value.show() }\nfn main() -> i32 { read(Local { x: 40 }) }\n",
        )
        .unwrap();
        let key = directory.path().join("publisher.key");
        let signer = saqima_package::PackageSigner::generate("alice").unwrap();
        std::fs::write(&key, signer.private_key_hex().unwrap()).unwrap();

        let artifact = directory.path().join("lib.smi");
        run_interface(&library, Some(&artifact), true, Some(&key), Some("alice")).unwrap();
        let bytes = std::fs::read(&artifact).unwrap();
        assert!(bytes.starts_with(b"SMI1"));
        run_interface_check(&artifact, &consumer, false, true).unwrap();

        let mut tampered = bytes.clone();
        let index = tampered.len() / 2;
        tampered[index] ^= 0x01;
        let tampered_path = directory.path().join("tampered.smi");
        std::fs::write(&tampered_path, tampered).unwrap();
        assert!(run_interface_check(&tampered_path, &consumer, false, true).is_err());

        let unsigned = directory.path().join("unsigned.smi");
        run_interface(&library, Some(&unsigned), true, None, None).unwrap();
        assert!(run_interface_check(&unsigned, &consumer, false, true).is_err());
    }

    #[test]
    fn abi_check_cli_accepts_stable_cross_compiler_and_rejects_major_mismatch() {
        let directory = tempfile::tempdir().unwrap();
        let mut artifact = saqima_abi::ModuleAbiDescriptor::v0("demo.cross");
        artifact.compiler_version = "0.0.9".to_string();
        artifact.compiler_fingerprint = format!("saqc 0.0.9 ({})", artifact.target.triple);
        let path = directory.path().join("abi.json");
        std::fs::write(&path, serde_json::to_vec_pretty(&artifact).unwrap()).unwrap();
        run_abi_check(&path, &[], false).unwrap();

        artifact.abi_version += 1;
        let bad = directory.path().join("abi-bad.json");
        std::fs::write(&bad, serde_json::to_vec_pretty(&artifact).unwrap()).unwrap();
        assert!(run_abi_check(&bad, &[], false).is_err());
    }

    #[test]
    fn abi_check_cli_accepts_async_effect_dictionary_fixture_and_rejects_future_layout() {
        let fixtures =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../saqima-abi/fixtures");
        run_abi_check(&fixtures.join("v1-conformance.json"), &[], false).unwrap();
        assert!(run_abi_check(&fixtures.join("v2-dictionary-layout.json"), &[], false).is_err());
    }

    #[test]
    fn package_signing_vendoring_and_cache_cli_roundtrip() {
        let directory = tempfile::tempdir().unwrap();
        let manifest = directory.path().join("saqima.toml");
        std::fs::write(
            &manifest,
            "[package]\nname = \"root\"\nversion = \"0.1.0\"\n[dependencies]\nmath = \"^1.0\"\n",
        )
        .unwrap();
        let registry = directory.path().join("registry.toml");
        std::fs::write(
            &registry,
            r#"
            [[package]]
            name = "core"
            version = "1.0.0"
            source = "registry+test"
            checksum = "core-1"

            [[package]]
            name = "math"
            version = "1.2.0"
            source = "registry+test"
            checksum = "math-1"
            dependencies = { core = "^1.0" }
            "#,
        )
        .unwrap();
        let key = directory.path().join("publisher.key");
        let public = directory.path().join("publisher.pub");
        run_package(PackageCommand::Keygen {
            output: key.clone(),
            public_output: Some(public.clone()),
        })
        .unwrap();
        assert!(key.is_file());
        assert!(std::fs::read_to_string(&public)
            .unwrap()
            .trim()
            .chars()
            .all(|ch| ch.is_ascii_hexdigit()));

        let signed = directory.path().join("registry.signed.toml");
        run_package(PackageCommand::Sign {
            registry: registry.clone(),
            key: key.clone(),
            publisher: "alice".to_string(),
            output: signed.clone(),
        })
        .unwrap();
        assert!(run_package(PackageCommand::Verify {
            registry: signed.clone(),
            allow_unsigned: false,
            trust: None,
        })
        .is_err());
        let trust = directory.path().join("trust.toml");
        let public_key = std::fs::read_to_string(&public).unwrap();
        std::fs::write(
            &trust,
            format!("[publishers]\nalice = \"{}\"\n", public_key.trim()),
        )
        .unwrap();
        run_package(PackageCommand::Verify {
            registry: signed.clone(),
            allow_unsigned: false,
            trust: Some(trust.clone()),
        })
        .unwrap();
        let wrong_trust = directory.path().join("wrong-trust.toml");
        std::fs::write(
            &wrong_trust,
            format!("[publishers]\nalice = \"{}\"\n", "00".repeat(32)),
        )
        .unwrap();
        assert!(run_package(PackageCommand::Verify {
            registry: signed.clone(),
            allow_unsigned: false,
            trust: Some(wrong_trust),
        })
        .is_err());
        assert!(run_package(PackageCommand::Verify {
            registry: registry.clone(),
            allow_unsigned: false,
            trust: Some(trust.clone()),
        })
        .is_err());

        let tampered = directory.path().join("registry.tampered.toml");
        let text = std::fs::read_to_string(&signed).unwrap();
        std::fs::write(&tampered, text.replace("math-1", "math-evil")).unwrap();
        assert!(run_package(PackageCommand::Verify {
            registry: tampered,
            allow_unsigned: false,
            trust: Some(trust.clone()),
        })
        .is_err());

        let cache_dir = directory.path().join("package-cache");
        let lockfile = directory.path().join("saqima.lock");
        for _ in 0..2 {
            run_package(PackageCommand::Resolve {
                manifest: manifest.clone(),
                registry: Some(signed.clone()),
                output: Some(lockfile.clone()),
                cache_dir: cache_dir.clone(),
                offline: false,
                vendor: None,
                require_signature: true,
            })
            .unwrap();
        }
        assert!(lockfile.is_file());
        run_package(PackageCommand::CacheStats {
            cache_dir: cache_dir.clone(),
        })
        .unwrap();

        let vendor = directory.path().join("vendor");
        run_package(PackageCommand::Vendor {
            manifest: manifest.clone(),
            lockfile: lockfile.clone(),
            registry: signed.clone(),
            output: vendor.clone(),
            cache_dir: cache_dir.clone(),
            allow_unsigned: false,
            registry_url: None,
            download_strategy: "all".to_string(),
            target: None,
            optimization: None,
        })
        .unwrap();
        assert!(vendor.join("index.toml").is_file());
        assert!(vendor.join("saqima.lock").is_file());
        assert!(vendor.join("vendor.json").is_file());

        let offline_lock = directory.path().join("offline.lock");
        run_package(PackageCommand::Resolve {
            manifest: manifest.clone(),
            registry: None,
            output: Some(offline_lock.clone()),
            cache_dir: cache_dir.clone(),
            offline: true,
            vendor: Some(vendor.clone()),
            require_signature: true,
        })
        .unwrap();
        let offline = Lockfile::parse(&std::fs::read_to_string(&offline_lock).unwrap()).unwrap();
        assert_eq!(offline.packages.len(), 2);
        assert_eq!(offline.checksum_for("math", "1.2.0"), Some("math-1"));

        assert!(run_package(PackageCommand::Vendor {
            manifest: manifest.clone(),
            lockfile,
            registry,
            output: directory.path().join("unsigned-vendor"),
            cache_dir,
            allow_unsigned: false,
            registry_url: None,
            download_strategy: "all".to_string(),
            target: None,
            optimization: None,
        })
        .is_err());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&key).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        let _ = manifest;
    }

    #[test]
    fn rotating_log_writer_rotates_at_the_runtime_limit() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("server.log");
        saqima_server::set_log_limit_bytes(Some(10));
        let mut writer = RotatingWriter::new(&path);
        std::io::Write::write_all(&mut writer, b"12345678").unwrap();
        std::io::Write::write_all(&mut writer, b"abcdefgh").unwrap();
        std::io::Write::flush(&mut writer).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"abcdefgh");
        let rotated = directory.path().join("server.log.1");
        assert_eq!(std::fs::read(&rotated).unwrap(), b"12345678");
        saqima_server::set_log_limit_bytes(None);
    }

    #[test]
    fn package_artifacts_cli_selects_target_and_optimization() {
        let directory = tempfile::tempdir().unwrap();
        let registry = directory.path().join("registry.toml");
        std::fs::write(
            &registry,
            r#"
            [[package]]
            name = "math"
            version = "1.2.0"
            source = "registry+test"
            checksum = "math-1"

            [[package.artifacts]]
            kind = "object"
            target = "any"
            abi = "1.0"
            optimization = "default"
            content_hash = "1111111111111111111111111111111111111111111111111111111111111111"

            [[package.artifacts]]
            kind = "object"
            target = "aarch64-apple-darwin"
            abi = "1.0"
            optimization = "release"
            content_hash = "2222222222222222222222222222222222222222222222222222222222222222"
            "#,
        )
        .unwrap();
        run_package(PackageCommand::Artifacts {
            registry: registry.clone(),
            package: "math".to_string(),
            version: "1.2.0".to_string(),
            target: "aarch64-apple-darwin".to_string(),
            optimization: "release".to_string(),
            json: false,
        })
        .unwrap();
        assert!(run_package(PackageCommand::Artifacts {
            registry,
            package: "missing".to_string(),
            version: "1.2.0".to_string(),
            target: "aarch64-apple-darwin".to_string(),
            optimization: "release".to_string(),
            json: false,
        })
        .is_err());
    }

    #[test]
    fn package_bundle_vendors_source_files() {
        let directory = tempfile::tempdir().unwrap();
        let math = directory.path().join("math");
        std::fs::create_dir_all(math.join("src")).unwrap();
        std::fs::write(
            math.join("saqima.toml"),
            "[package]\nname = \"math\"\nversion = \"1.2.0\"\n[dependencies]\ncore = \"^1.0\"\n",
        )
        .unwrap();
        std::fs::write(
            math.join("src/lib.sqi"),
            "module math;\npub fn add(a: i32, b: i32) -> i32 { a + b }\n",
        )
        .unwrap();

        let base_registry = directory.path().join("base.toml");
        std::fs::write(
            &base_registry,
            r#"
            [[package]]
            name = "core"
            version = "1.0.0"
            source = "registry+test"
            checksum = "core-1"
            "#,
        )
        .unwrap();
        let bundled = directory.path().join("bundled.toml");
        run_package(PackageCommand::Bundle {
            manifest: math.join("saqima.toml"),
            registry: Some(base_registry),
            output: bundled.clone(),
        })
        .unwrap();
        let index = RegistryIndex::parse(&std::fs::read_to_string(&bundled).unwrap()).unwrap();
        let math_package = index.package("math", "1.2.0").unwrap();
        assert_eq!(math_package.source_files.len(), 2);
        assert!(math_package.source_files.contains_key("src/lib.sqi"));

        let key = directory.path().join("key");
        run_package(PackageCommand::Keygen {
            output: key.clone(),
            public_output: None,
        })
        .unwrap();
        let signed = directory.path().join("signed.toml");
        run_package(PackageCommand::Sign {
            registry: bundled,
            key,
            publisher: "alice".to_string(),
            output: signed.clone(),
        })
        .unwrap();
        let root = directory.path().join("root.toml");
        std::fs::write(
            &root,
            "[package]\nname = \"root\"\nversion = \"0.1.0\"\n[dependencies]\nmath = \"^1.0\"\n",
        )
        .unwrap();
        let cache = directory.path().join("cache");
        let lock = directory.path().join("saqima.lock");
        run_package(PackageCommand::Resolve {
            manifest: root.clone(),
            registry: Some(signed.clone()),
            output: Some(lock.clone()),
            cache_dir: cache.clone(),
            offline: false,
            vendor: None,
            require_signature: true,
        })
        .unwrap();
        let vendor = directory.path().join("vendor");
        run_package(PackageCommand::Vendor {
            manifest: root.clone(),
            lockfile: lock,
            registry: signed,
            output: vendor.clone(),
            cache_dir: cache,
            allow_unsigned: false,
            registry_url: None,
            download_strategy: "all".to_string(),
            target: None,
            optimization: None,
        })
        .unwrap();
        let source =
            std::fs::read_to_string(vendor.join("packages/math-1.2.0/files/src/lib.sqi")).unwrap();
        assert!(source.contains("pub fn add"), "{source}");
    }

    #[test]
    fn lto_index_and_link_roundtrip_locally_and_reject_missing_objects() {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(
            directory.path().join("lib.sqi"),
            "module lib;\npub fn base() -> i32 { 40 }\n",
        )
        .unwrap();
        std::fs::write(
            directory.path().join("main.sqi"),
            "module app;\nimport lib;\nfn main() -> i32 { base() + 2 }\n",
        )
        .unwrap();
        let root = directory.path().join("cache");
        let index_path = directory.path().join("thinlto.json");
        run_lto_index(directory.path(), "release", &root, Some(&index_path), None).unwrap();
        let index = saqima_driver::ThinLtoIndex::load(&index_path).unwrap();
        assert_eq!(index.modules.len(), 2);
        assert_eq!(index.digest, index.compute_digest().unwrap());

        let output = directory.path().join("bin");
        run_lto_link(&index_path, &root, Some(&output), None).unwrap();
        assert_eq!(
            std::process::Command::new(&output).status().unwrap().code(),
            Some(42)
        );

        std::fs::remove_dir_all(root.join("project-modules/obj")).unwrap();
        assert!(run_lto_link(
            &index_path,
            &root,
            Some(&directory.path().join("bin-missing")),
            None
        )
        .is_err());

        let mut tampered: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&index_path).unwrap()).unwrap();
        tampered["modules"][0]["object_hash"] = serde_json::json!(ContentHash::new([3; 32]));
        std::fs::write(&index_path, serde_json::to_vec_pretty(&tampered).unwrap()).unwrap();
        assert!(run_lto_link(
            &index_path,
            &root,
            Some(&directory.path().join("bin-tampered")),
            None
        )
        .is_err());
    }

    #[test]
    fn offline_vendor_project_build_stages_dependency_sources() {
        let directory = tempfile::tempdir().unwrap();
        let project = directory.path().join("offline-app");
        std::fs::create_dir_all(project.join("src")).unwrap();
        std::fs::write(
            project.join("saqima.toml"),
            "[package]\nname = \"offline-app\"\nversion = \"0.1.0\"\n\n[dependencies]\nmath = \"^1.0\"\n",
        )
        .unwrap();
        std::fs::write(
            project.join("src/main.sqi"),
            "module app.main;\nimport math;\nfn main() -> i32 { add(40, 2) }\n",
        )
        .unwrap();
        let mut sources = std::collections::BTreeMap::new();
        sources.insert(
            "src/lib.sqi".to_string(),
            "module math;\npub fn add(a: i32, b: i32) -> i32 { a + b }\n".to_string(),
        );
        let index = RegistryIndex {
            packages: vec![saqima_package::RegistryPackage {
                name: "math".to_string(),
                version: "1.0.0".to_string(),
                source: "registry+test".to_string(),
                checksum: Some("math-1".to_string()),
                source_hash: None,
                interface_hash: None,
                dependencies: std::collections::BTreeMap::new(),
                source_files: sources,
                artifacts: Vec::new(),
                signature: None,
            }],
        };
        let manifest = Manifest::load(project.join("saqima.toml")).unwrap();
        let lockfile = resolve_manifest(&manifest, &index).unwrap();
        let cache = PackageCache::open(directory.path().join("package-cache")).unwrap();
        let vendor = directory.path().join("vendor");
        vendor_packages(&cache, &lockfile, &index, &vendor, false).unwrap();
        let output = directory.path().join("offline-bin");
        run_build_with_dependencies(
            &project,
            "release",
            false,
            saqima_codegen_llvm::DebugInfoFormat::Dwarf,
            false,
            saqima_codegen_llvm::AllocatorOptions::default(),
            &ActionRequirements::default(),
            ActionPriority::Foreground,
            None,
            BackendArg::Llvm,
            Some(&output),
            false,
            false,
            None,
            false,
            &directory.path().join("cache"),
            None,
            &[],
            &DependencyBuildOptions {
                offline: true,
                lockfile: None,
                vendor: Some(vendor),
                package_cache: directory.path().join("package-cache"),
                require_signature: false,
            },
        )
        .unwrap();
        let status = std::process::Command::new(&output).status().unwrap();
        assert_eq!(status.code(), Some(42));
    }

    #[test]
    fn offline_lockfile_build_uses_cached_package_sources() {
        let directory = tempfile::tempdir().unwrap();
        let project = directory.path().join("offline-lock-app");
        std::fs::create_dir_all(project.join("src")).unwrap();
        std::fs::write(
            project.join("saqima.toml"),
            "[package]\nname = \"offline-lock-app\"\nversion = \"0.1.0\"\n\n[dependencies]\nmath = \"^1.0\"\n",
        )
        .unwrap();
        std::fs::write(
            project.join("src/main.sqi"),
            "module app.main;\nimport math;\nfn main() -> i32 { add(40, 2) }\n",
        )
        .unwrap();
        let mut sources = std::collections::BTreeMap::new();
        sources.insert(
            "src/lib.sqi".to_string(),
            "module math;\npub fn add(a: i32, b: i32) -> i32 { a + b }\n".to_string(),
        );
        let package = saqima_package::RegistryPackage {
            name: "math".to_string(),
            version: "1.0.0".to_string(),
            source: "registry+test".to_string(),
            checksum: Some("math-1".to_string()),
            source_hash: None,
            interface_hash: None,
            dependencies: std::collections::BTreeMap::new(),
            source_files: sources,
            artifacts: Vec::new(),
            signature: None,
        };
        let index = RegistryIndex {
            packages: vec![package.clone()],
        };
        let manifest = Manifest::load(project.join("saqima.toml")).unwrap();
        let lockfile = resolve_manifest(&manifest, &index).unwrap();
        std::fs::write(project.join("saqima.lock"), lockfile.to_toml().unwrap()).unwrap();
        let cache = PackageCache::open(directory.path().join("package-cache")).unwrap();
        cache.store_package(&package).unwrap();
        let output = directory.path().join("offline-lock-bin");
        run_build_with_dependencies(
            &project,
            "release",
            false,
            saqima_codegen_llvm::DebugInfoFormat::Dwarf,
            false,
            saqima_codegen_llvm::AllocatorOptions::default(),
            &ActionRequirements::default(),
            ActionPriority::Foreground,
            None,
            BackendArg::Llvm,
            Some(&output),
            false,
            false,
            None,
            false,
            &directory.path().join("cache"),
            None,
            &[],
            &DependencyBuildOptions {
                offline: true,
                lockfile: None,
                vendor: None,
                package_cache: directory.path().join("package-cache"),
                require_signature: false,
            },
        )
        .unwrap();
        let status = std::process::Command::new(&output).status().unwrap();
        assert_eq!(status.code(), Some(42));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn dbg_cli_builds_dsym_and_stops_at_a_breakpoint() {
        let _guard = DEBUGGER_TEST_LOCK.lock().unwrap();
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("debug.sqi");
        std::fs::write(
            &source,
            "module demo;\nfn add(a: i32, b: i32) -> i32 {\n    let result = a + b;\n    result\n}\nfn main() -> i32 { add(40, 2) }\n",
        )
        .unwrap();
        let output = directory.path().join("debug-bin");
        run_dbg(
            &source,
            Some("saq_demo_add".to_string()),
            true,
            true,
            Some(output.clone()),
            &directory.path().join("cache"),
            &[],
            &[],
        )
        .unwrap();
        assert!(output.is_file());
        assert!(directory.path().join("debug-bin.dSYM").is_dir());
    }

    #[test]
    fn allocator_cli_arguments_parse() {
        let cli = Cli::try_parse_from([
            "saq",
            "build",
            "app.sqi",
            "--allocator",
            "tracking",
            "--allocator-fail-after",
            "3",
        ])
        .unwrap();
        match cli.command {
            Command::Build {
                allocator,
                allocator_fail_after,
                ..
            } => {
                assert!(matches!(allocator, AllocatorArg::Tracking));
                assert_eq!(allocator_fail_after, Some(3));
            }
            _ => panic!("expected build command"),
        }
    }

    #[test]
    fn allocator_and_panic_options_change_the_action_key_flags() {
        let mut options = saqima_codegen_llvm::CodegenOptions::default();
        let mut default_flags = Vec::new();
        append_codegen_options_flags(&mut default_flags, &options);

        options.allocator.mode = saqima_codegen_llvm::AllocatorMode::Tracking;
        options.allocator.fail_after = Some(3);
        options.panic_abort = true;
        let mut changed_flags = Vec::new();
        append_codegen_options_flags(&mut changed_flags, &options);

        assert_ne!(default_flags, changed_flags);
        assert!(changed_flags
            .iter()
            .any(|flag| flag.contains("allocator-mode")));
        assert!(changed_flags.iter().any(|flag| flag == "panic:abort"));
        assert!(changed_flags
            .iter()
            .any(|flag| flag == "allocator-fail-after:3"));
    }

    #[test]
    fn allocator_cli_options_track_and_fail_allocations() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("alloc.sqi");
        std::fs::write(
            &source,
            r#"module demo;
fn main() -> i32 {
    let block = unsafe { alloc(8) };
    if block == 0 { return 1; }
    unsafe { ptr_store_i32(block, 42); };
    let tracked = allocator_live_count() == 1 && allocator_live_bytes() == 8;
    let failed = unsafe { alloc(8) } == 0;
    unsafe { dealloc(block); };
    if tracked && failed && allocator_live_count() == 0 { 42 } else { 2 }
}
"#,
        )
        .unwrap();
        let output = directory.path().join("alloc-bin");
        run_build(
            &source,
            "debug",
            false,
            saqima_codegen_llvm::DebugInfoFormat::Dwarf,
            false,
            saqima_codegen_llvm::AllocatorOptions {
                mode: saqima_codegen_llvm::AllocatorMode::Tracking,
                fail_after: Some(1),
            },
            &ActionRequirements::default(),
            ActionPriority::Foreground,
            None,
            BackendArg::Llvm,
            Some(&output),
            false,
            false,
            None,
            false,
            &directory.path().join("cache"),
            None,
            &[],
        )
        .unwrap();
        let result = std::process::Command::new(&output).output().unwrap();
        assert_eq!(result.status.code(), Some(42));
    }

    #[test]
    fn thin_lto_cli_rejects_debug_and_stub_backends() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("hello.sqi");
        std::fs::write(&source, "module demo; fn main() -> i32 { 0 }").unwrap();
        let root = directory.path().join("cache");
        assert!(run_build(
            &source,
            "debug",
            true,
            saqima_codegen_llvm::DebugInfoFormat::Dwarf,
            false,
            saqima_codegen_llvm::AllocatorOptions::default(),
            &ActionRequirements::default(),
            ActionPriority::Foreground,
            None,
            BackendArg::Llvm,
            None,
            false,
            false,
            None,
            false,
            &root,
            None,
            &[],
        )
        .is_err());
        assert!(run_build(
            &source,
            "release",
            true,
            saqima_codegen_llvm::DebugInfoFormat::Dwarf,
            false,
            saqima_codegen_llvm::AllocatorOptions::default(),
            &ActionRequirements::default(),
            ActionPriority::Foreground,
            None,
            BackendArg::Stub,
            None,
            false,
            false,
            None,
            false,
            &root,
            None,
            &[],
        )
        .is_err());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn dbg_cli_runs_async_state_pretty_printer() {
        let _guard = DEBUGGER_TEST_LOCK.lock().unwrap();
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("async-debug.sqi");
        std::fs::write(
            &source,
            "module demo;\nasync fn step(value: i32) -> i32 {\n    await yield_now();\n    value + 1\n}\nasync fn pipeline() -> i32 {\n    await step(40)\n}\nfn main() -> i32 { pipeline() }\n",
        )
        .unwrap();
        let output = directory.path().join("async-debug-bin");
        run_dbg(
            &source,
            Some("saq_demo_pipeline_poll".to_string()),
            true,
            true,
            Some(output.clone()),
            &directory.path().join("cache"),
            &["next".to_string(), "saqima-state task".to_string()],
            &[],
        )
        .unwrap();
        assert!(output.is_file());
        assert!(directory.path().join("async-debug-bin.dSYM").is_dir());
    }

    #[test]
    fn dbg_cli_rejects_invalid_source() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("bad.sqi");
        std::fs::write(&source, "module demo; fn main( {").unwrap();
        assert!(run_dbg(
            &source,
            None,
            false,
            true,
            Some(directory.path().join("bad-bin")),
            &directory.path().join("cache"),
            &[],
            &[],
        )
        .is_err());
    }

    #[test]
    fn doc_cli_writes_json_and_html() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("docs.sqi");
        std::fs::write(
            &source,
            "module demo.docs;\n/// Point.\npub struct Point { /// X.\n pub x: i32 }\n",
        )
        .unwrap();
        let json = directory.path().join("docs.json");
        assert!(run_doc(&source, false, Some(&json), false).is_ok());
        let value = std::fs::read_to_string(&json).unwrap();
        assert!(value.contains("\"module\": \"demo.docs\""));
        assert!(value.contains("Point."));

        let html = directory.path().join("docs.html");
        assert!(run_doc(&source, true, Some(&html), false).is_ok());
        let value = std::fs::read_to_string(&html).unwrap();
        assert!(value.contains("<html"));
        assert!(value.contains("Point."));
    }

    #[test]
    fn doc_cli_rejects_invalid_source() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("bad.sqi");
        std::fs::write(&source, "module demo; pub fn f( {").unwrap();
        assert!(run_doc(&source, false, None, false).is_err());
    }

    #[test]
    fn test_cli_runs_caches_and_reports_failures() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("tests.sqi");
        std::fs::write(
            &path,
            "module demo.tests;\n#[test]\nfn pass() { assert_eq_i32(2 + 2, 4); }\n",
        )
        .unwrap();
        let cache = directory.path().join("test-cache");
        let options = test_options(None, 2, false, &cache, "debug").unwrap();
        assert!(run_test(&path, &options, false, false).is_ok());
        assert!(run_test(&path, &options, false, false).is_ok());
        assert!(cache.is_dir());

        std::fs::write(
            &path,
            "module demo.tests;\n#[test]\nfn fail() { assert(false); }\n",
        )
        .unwrap();
        let options = test_options(None, 2, true, &cache, "debug").unwrap();
        assert!(run_test(&path, &options, false, false).is_err());
    }

    #[test]
    fn test_cli_lists_and_filters() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("tests.sqi");
        std::fs::write(
            &path,
            "module demo.tests;\n#[test]\nfn one() {}\n#[test]\nfn two() {}\n",
        )
        .unwrap();
        let cache = directory.path().join("c");
        let options = test_options(None, 2, true, &cache, "debug").unwrap();
        assert!(run_test(&path, &options, true, false).is_ok());
        let options = test_options(Some("two"), 1, true, &cache, "debug").unwrap();
        assert!(run_test(&path, &options, false, false).is_ok());
    }

    #[test]
    fn fmt_cli_checks_and_rewrites() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("demo.sqi");
        std::fs::write(&path, "module demo;\nfn main()->i32{1}\n").unwrap();

        assert!(run_fmt(&path, true, false).is_err());
        assert!(run_fmt(&path, false, true).is_ok());
        assert!(run_fmt(&path, true, false).is_ok());
        let formatted = std::fs::read_to_string(&path).unwrap();
        assert!(formatted.contains("fn main() -> i32 {"));
        assert!(formatted.contains(" 1\n"));
    }

    #[test]
    fn lint_cli_denies_warnings_and_honors_allow() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("demo.sqi");
        std::fs::write(&path, "module demo;\n\npub struct Point { pub x: i32 }\n").unwrap();

        assert!(run_lint(&path, false, false, &[]).is_ok());
        assert!(run_lint(&path, true, true, &[]).is_err());
        assert!(run_lint(&path, false, true, &["missing-docs".to_string()]).is_ok());
    }

    #[test]
    fn cli_definition_is_valid() {
        Cli::command().debug_assert();
    }

    #[test]
    fn client_kind_mapping() {
        assert_eq!(ClientKindArg::Native.into_db(), ClientKind::Native);
        assert_eq!(
            ClientKindArg::LocalDocker.into_db(),
            ClientKind::LocalDocker
        );
        assert_eq!(ClientKindArg::Remote.into_db(), ClientKind::Remote);
    }

    #[test]
    fn action_mapping() {
        assert_eq!(ActionArg::Codegen.into_build(), ActionKind::Codegen);
        assert_eq!(ActionArg::Check.into_build(), ActionKind::Check);
    }

    #[test]
    fn remote_requirements_validate_and_describe_admission() {
        let invalid = RemoteRequirementsArgs {
            capabilities: vec!["arm64".to_string()],
            min_cpus: 2,
            min_memory_mb: 0,
            max_threads: 0,
            require_sandbox: true,
            priority: PriorityArg::Foreground,
            callback_url: None,
        };
        assert!(invalid.to_requirements().is_err());
        let invalid = RemoteRequirementsArgs {
            capabilities: vec!["bad tag".to_string()],
            min_cpus: 0,
            min_memory_mb: 0,
            max_threads: 0,
            require_sandbox: false,
            priority: PriorityArg::Foreground,
            callback_url: None,
        };
        assert!(invalid.to_requirements().is_err());

        let args = RemoteRequirementsArgs {
            capabilities: vec!["ARM64".to_string(), "arm64".to_string()],
            min_cpus: 4,
            min_memory_mb: 4096,
            max_threads: 6,
            require_sandbox: true,
            priority: PriorityArg::Foreground,
            callback_url: None,
        };
        let requirements = args.to_requirements().unwrap();
        assert_eq!(requirements.capabilities, vec!["arm64"]);
        let text = describe_requirements(&requirements);
        assert!(text.contains("capabilities=[arm64]"), "{text}");
        assert!(text.contains("cpus>=4"), "{text}");
        assert!(text.contains("threads<=6"), "{text}");
        assert!(text.contains("memory>=4096MiB"), "{text}");
        assert!(text.contains("sandbox"), "{text}");
        assert_eq!(
            describe_requirements(&ActionRequirements::default()),
            "none"
        );
    }

    #[tokio::test]
    async fn client_inventory_endpoint_requires_a_bearer_token() {
        use axum::body::Body;
        use axum::http::Request;
        use http_body_util::BodyExt;
        use tower::ServiceExt;

        let directory = tempfile::tempdir().unwrap();
        std::fs::write(directory.path().join("main.sqi"), "module demo.app;\n").unwrap();
        let app = client_inventory_router(InventoryServerState {
            path: directory.path().to_path_buf(),
            token: Some("secret".to_string()),
            client_id: Some("client-1".to_string()),
        });
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/v1/inventory")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), axum::http::StatusCode::UNAUTHORIZED);

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/v1/inventory")
                    .header("authorization", "Bearer secret")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), axum::http::StatusCode::OK);
        let body = response.into_body().collect().await.unwrap().to_bytes();
        let inventory: saqima_common::ClientInventory = serde_json::from_slice(&body).unwrap();
        assert_eq!(inventory.client_id.as_deref(), Some("client-1"));
        assert_eq!(inventory.modules[0].module, "demo.app");

        let response = app
            .oneshot(
                Request::builder()
                    .uri("/health")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), axum::http::StatusCode::OK);
    }

    #[test]
    fn compiler_thread_limit_is_propagated_to_child_env() {
        let mut command = std::process::Command::new("true");
        apply_thread_limit(
            &mut command,
            &ActionRequirements::default().with_max_threads(3),
        );
        let envs = command.get_envs().collect::<Vec<_>>();
        for key in ["SAQ_MAX_THREADS", "RAYON_NUM_THREADS", "OMP_NUM_THREADS"] {
            assert!(
                envs.iter().any(|(name, value)| {
                    name.to_string_lossy() == key
                        && value.is_some_and(|value| value.to_string_lossy() == "3")
                }),
                "{key} missing from {envs:?}"
            );
        }
    }

    #[test]
    fn remote_worker_builds_a_source_end_to_end() {
        use saqima_server::{router, AppState, ServerConfig};
        use tokio::sync::oneshot;

        let directory = tempfile::tempdir().unwrap();
        let source_path = directory.path().join("remote.sqi");
        std::fs::write(&source_path, "module demo.remote; fn main() -> i32 { 42 }").unwrap();
        let output = directory.path().join("remote-bin");
        let root = directory.path().join("cache");

        let config = ServerConfig {
            db_path: directory.path().join("manager.db"),
            cas_root: directory.path().join("cas"),
            ..ServerConfig::default()
        };
        let app = router(AppState::new(config).unwrap());
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
        let server = std::thread::spawn(move || {
            let runtime = tokio::runtime::Runtime::new().unwrap();
            runtime.block_on(async move {
                let listener = tokio::net::TcpListener::from_std(listener).unwrap();
                axum::serve(listener, app)
                    .with_graceful_shutdown(async {
                        let _ = shutdown_rx.await;
                    })
                    .await
                    .unwrap();
            });
        });
        std::thread::sleep(std::time::Duration::from_millis(200));
        let url = format!("http://{address}");

        let compiler = Compiler::new();
        let checked = compiler.check_path(&source_path).unwrap();
        // Keep this in sync with the codegen flags `run_build` adds to the
        // action key (allocator/panic/runtime identity).
        let mut codegen_flags = Vec::new();
        append_codegen_options_flags(
            &mut codegen_flags,
            &saqima_codegen_llvm::CodegenOptions::default(),
        );
        codegen_flags.push(format!("opt-level:{}", OptLevel::O3.as_str()));
        let action_key = compiler
            .action_key(
                ActionKind::Codegen,
                &checked,
                "release",
                &[],
                &codegen_flags,
            )
            .unwrap()
            .content_hash()
            .to_hex();

        let client_url = url.clone();
        let client_source = source_path.clone();
        let client_output = output.clone();
        let client_root = root.clone();
        let client = std::thread::spawn(move || {
            run_build(
                &client_source,
                "release",
                false,
                saqima_codegen_llvm::DebugInfoFormat::Dwarf,
                false,
                saqima_codegen_llvm::AllocatorOptions::default(),
                &ActionRequirements::default(),
                ActionPriority::Foreground,
                None,
                BackendArg::Llvm,
                Some(&client_output),
                false,
                false,
                Some(&client_url),
                true,
                &client_root,
                None,
                &[],
            )
        });

        let manager = HttpGlobalManager::new(&url);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            if manager
                .get_action(&action_key)
                .ok()
                .flatten()
                .is_some_and(|action| action.state == "queued")
            {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "action was not queued"
            );
            std::thread::sleep(std::time::Duration::from_millis(25));
        }

        run_worker(
            &url,
            "remote",
            "http://worker",
            &[],
            true,
            25,
            Some(2),
            Some(2048),
            false,
            &directory.path().join("worker-sandbox"),
            false,
            600,
            None,
            None,
        )
        .unwrap();
        client.join().unwrap().unwrap();

        let status = std::process::Command::new(&output).status().unwrap();
        assert_eq!(status.code(), Some(42));
        let _ = shutdown_tx.send(());
        server.join().unwrap();
    }

    #[test]
    fn remote_spec_rejects_a_different_compiler_fingerprint() {
        let fingerprint = CompilerFingerprint::current();
        let spec = ActionSpec::binary(
            "demo",
            "demo.sqi",
            "module demo; fn main() -> i32 { 42 }",
            "debug",
            fingerprint.target.triple.clone(),
            "saqc other",
        );
        let error = execute_remote_spec(&spec).unwrap_err().to_string();
        assert!(error.contains("requires compiler"), "{error}");
    }

    #[test]
    fn remote_spec_rejects_invalid_source() {
        let fingerprint = CompilerFingerprint::current();
        let spec = ActionSpec::binary(
            "demo",
            "demo.sqi",
            "module demo; fn main() -> i32 { missing }",
            "debug",
            fingerprint.target.triple.clone(),
            fingerprint.as_string(),
        );
        let error = execute_remote_spec(&spec).unwrap_err().to_string();
        assert!(error.contains("remote type check failed"), "{error}");
    }

    #[test]
    fn optimization_profiles_map_to_backend_levels() {
        assert_eq!(parse_opt_level("debug").unwrap(), OptLevel::O0);
        assert_eq!(parse_opt_level("release").unwrap(), OptLevel::O3);
        assert_eq!(parse_opt_level("o3").unwrap(), OptLevel::O3);
        assert!(parse_opt_level("fastest").is_err());
    }
}
