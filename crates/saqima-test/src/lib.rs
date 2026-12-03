//! `saq test` — discover, build and run `#[test]` functions.
//!
//! Tests are ordinary zero-argument functions annotated with `#[test]`. A test
//! passes when its process exits 0: unit tests simply return, while `i32` tests
//! must return 0. Assertions call the normal `assert`/`panic` builtins, which
//! exit non-zero on failure.
//!
//! Each test is compiled with the codegen entry point set to that function and
//! executed as its own process. Tests are built and run on a small worker pool.
//! Hermetic tests (synchronous, no effects) cache their runtime result in the
//! local action cache.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use saqima_ast::{FnDef, Item, Type};
use saqima_build::ActionCache;
use saqima_codegen_llvm::{compile_ir_text_to_executable, CodegenOptions, OptLevel};
use saqima_common::{hash_str, ContentHash, Diagnostic, Severity, Span};
use saqima_driver::{CheckOutput, Compiler, DriverError};
use saqima_parser::parse_module;
use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum TestError {
    #[error("I/O error at {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("test cache error: {0}")]
    Cache(String),
    #[error("parse error: {0}")]
    Parse(String),
    #[error("type check failed:\n{}", render_diagnostics(.0))]
    Check(Vec<Diagnostic>),
    #[error("compiler error: {0}")]
    Compiler(#[from] DriverError),
}

/// One discovered top-level `#[test]` function.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestItem {
    pub module: String,
    pub name: String,
    pub qualified: String,
    pub span: Span,
    pub is_async: bool,
    /// Set when the signature is not a valid test entry point.
    pub invalid: Option<String>,
}

#[derive(Debug, Clone)]
pub struct TestOptions {
    /// Only run tests whose qualified name contains this substring.
    pub filter: Option<String>,
    /// Worker count. `0` uses the host's available parallelism.
    pub jobs: usize,
    /// `None` disables result caching.
    pub cache_root: Option<PathBuf>,
    pub opt_level: OptLevel,
    pub debug_info: bool,
}

impl Default for TestOptions {
    fn default() -> Self {
        Self {
            filter: None,
            jobs: 0,
            cache_root: Some(PathBuf::from(".saqima/test-cache")),
            opt_level: OptLevel::O0,
            debug_info: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestOutcome {
    pub module: String,
    pub name: String,
    pub qualified: String,
    pub passed: bool,
    pub cached: bool,
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl TestOutcome {
    fn failed(&self) -> bool {
        !self.passed
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestReport {
    pub outcomes: Vec<TestOutcome>,
    pub passed: usize,
    pub failed: usize,
    pub cached: usize,
}

impl TestReport {
    fn finish(&mut self) {
        self.passed = self.outcomes.iter().filter(|test| test.passed).count();
        self.failed = self.outcomes.iter().filter(|test| test.failed()).count();
        self.cached = self.outcomes.iter().filter(|test| test.cached).count();
    }

    pub fn is_ok(&self) -> bool {
        self.failed == 0
    }

    pub fn total(&self) -> usize {
        self.outcomes.len()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CachedOutcome {
    passed: bool,
    exit_code: Option<i32>,
    stdout: String,
    stderr: String,
}

/// Discover `#[test]` functions without type checking.
pub fn discover_tests(source: &str) -> Result<Vec<TestItem>, TestError> {
    let parsed = parse_module(source);
    if let Some(error) = parsed.errors.first() {
        return Err(TestError::Parse(format!(
            "{} at {}",
            error.message, error.span
        )));
    }
    let module = parsed
        .module
        .ok_or_else(|| TestError::Parse("parser produced no module".to_string()))?;
    let module_name = module.name.as_dotted_string();
    let mut tests = Vec::new();
    for item in &module.items {
        let Item::Fn(function) = item else {
            continue;
        };
        if !is_test_function(function) {
            continue;
        }
        let invalid = validate_ast(function);
        tests.push(TestItem {
            module: module_name.clone(),
            name: function.name.name.clone(),
            qualified: format!("{module_name}::{}", function.name.name),
            span: function.span,
            is_async: function.is_async,
            invalid,
        });
    }
    Ok(tests)
}

fn is_test_function(function: &FnDef) -> bool {
    function
        .attrs
        .iter()
        .any(|attribute| attribute.name == "test")
}

fn validate_ast(function: &FnDef) -> Option<String> {
    if function.body.is_none() {
        return Some("test functions must have a body".to_string());
    }
    if !function.generics.is_empty() {
        return Some("test functions cannot be generic".to_string());
    }
    if !function.params.is_empty() {
        return Some("test functions must not take parameters".to_string());
    }
    match &function.ret {
        None | Some(Type::Unit(_)) => None,
        Some(Type::Path(path)) if path.as_string() == "i32" => None,
        Some(other) => Some(format!(
            "test functions must return `()` or `i32`, found `{}`",
            type_name(other)
        )),
    }
}

fn type_name(ty: &Type) -> String {
    match ty {
        Type::Path(path) => path.as_string(),
        Type::Unit(_) => "()".to_string(),
        Type::Never(_) => "!".to_string(),
        Type::Infer(_) => "_".to_string(),
        _ => "<type>".to_string(),
    }
}

/// Run all `#[test]` functions in a source string.
pub fn run_source(
    source: &str,
    fallback_module: &str,
    options: &TestOptions,
) -> Result<TestReport, TestError> {
    let tests = discover_tests(source)?;
    let mut selected = Vec::new();
    for test in tests {
        if let Some(filter) = &options.filter {
            if !test.qualified.contains(filter) {
                continue;
            }
        }
        selected.push(test);
    }
    if selected.is_empty() {
        return Ok(TestReport::default());
    }

    let compiler = Compiler::new();
    let checked = compiler.check_source(source, fallback_module);
    if !checked.is_ok() {
        return Err(TestError::Check(checked.diagnostics));
    }
    let program = checked
        .typed
        .as_ref()
        .ok_or_else(|| TestError::Parse("checked program is missing".to_string()))?;

    let mut validated = Vec::new();
    for mut test in selected {
        match program.functions.get(&test.name) {
            Some(function) => {
                test.is_async = function.is_async;
                if !function.params.is_empty() {
                    test.invalid = Some("test functions must not take parameters".to_string());
                } else if !function.generic_params.is_empty() {
                    test.invalid = Some("test functions cannot be generic".to_string());
                } else if !matches!(
                    function.ret,
                    saqima_typeck::Ty::Unit | saqima_typeck::Ty::I32
                ) {
                    test.invalid = Some(format!(
                        "test functions must return `()` or `i32`, found `{}`",
                        function.ret.display()
                    ));
                }
            }
            None => {
                test.invalid = Some("test function is missing from the typed program".to_string());
            }
        }
        validated.push(test);
    }

    let cache = match &options.cache_root {
        Some(root) => {
            Some(ActionCache::new(root).map_err(|error| TestError::Cache(error.to_string()))?)
        }
        None => None,
    };
    let workers = worker_count(options.jobs, validated.len());
    let checked = Arc::new(checked);
    let validated = Arc::new(validated);
    let next = AtomicUsize::new(0);
    let results: Vec<Mutex<Option<TestOutcome>>> =
        (0..validated.len()).map(|_| Mutex::new(None)).collect();

    std::thread::scope(|scope| {
        for _ in 0..workers {
            let checked = Arc::clone(&checked);
            let validated = Arc::clone(&validated);
            let next = &next;
            let results = &results;
            let cache = cache.clone();
            scope.spawn(move || {
                let compiler = Compiler::new();
                loop {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    if index >= validated.len() {
                        break;
                    }
                    let test = &validated[index];
                    let outcome = run_one(
                        &compiler,
                        &checked,
                        test,
                        options,
                        cache.as_ref(),
                        source,
                        fallback_module,
                    );
                    if let Ok(mut slot) = results[index].lock() {
                        *slot = Some(outcome);
                    }
                }
            });
        }
    });

    let mut report = TestReport {
        outcomes: results
            .into_iter()
            .filter_map(|slot| slot.into_inner().ok().flatten())
            .collect(),
        ..TestReport::default()
    };
    report
        .outcomes
        .sort_by(|left, right| left.qualified.cmp(&right.qualified));
    report.finish();
    Ok(report)
}

pub fn run_path(path: impl AsRef<Path>, options: &TestOptions) -> Result<TestReport, TestError> {
    let path = path.as_ref();
    let source = std::fs::read_to_string(path).map_err(|source| TestError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    run_source(&source, &path.display().to_string(), options)
}

fn worker_count(jobs: usize, tests: usize) -> usize {
    if tests == 0 {
        return 0;
    }
    let jobs = if jobs == 0 {
        std::thread::available_parallelism()
            .map(|value| value.get())
            .unwrap_or(1)
    } else {
        jobs
    };
    jobs.clamp(1, tests)
}

fn run_one(
    compiler: &Compiler,
    checked: &CheckOutput,
    test: &TestItem,
    options: &TestOptions,
    cache: Option<&ActionCache>,
    source: &str,
    fallback_module: &str,
) -> TestOutcome {
    let mut outcome = TestOutcome {
        module: test.module.clone(),
        name: test.name.clone(),
        qualified: test.qualified.clone(),
        passed: false,
        cached: false,
        exit_code: None,
        stdout: String::new(),
        stderr: String::new(),
        error: None,
    };
    if let Some(reason) = &test.invalid {
        outcome.error = Some(reason.clone());
        return outcome;
    }

    let program = checked.typed.as_ref().expect("checked program");
    let function = program
        .functions
        .get(&test.name)
        .expect("validated test function");
    let hermetic =
        !function.is_async && function.effects.is_empty() && function_is_hermetic(function);
    let cache_key = ContentHash::new(hash_str(&format!(
        "test-v1:{}:{}:{}:{}:{}",
        checked.source_hash,
        test.module,
        test.name,
        compiler.fingerprint.as_string(),
        options.opt_level.as_str()
    )));
    if hermetic {
        if let Some(cache) = cache {
            if let Ok(Some(bytes)) = cache.get_bytes(&cache_key) {
                if let Ok(cached) = serde_json::from_slice::<CachedOutcome>(&bytes) {
                    outcome.passed = cached.passed;
                    outcome.cached = true;
                    outcome.exit_code = cached.exit_code;
                    outcome.stdout = cached.stdout;
                    outcome.stderr = cached.stderr;
                    return outcome;
                }
            }
        }
    }

    let started = Instant::now();
    let directory = match tempfile::tempdir() {
        Ok(directory) => directory,
        Err(error) => {
            outcome.error = Some(format!("could not create test directory: {error}"));
            return outcome;
        }
    };
    let executable = directory.path().join("test.bin");
    let mut codegen_options = CodegenOptions {
        opt_level: options.opt_level,
        debug_info: options.debug_info,
        entry_function: Some(test.name.clone()),
        ..CodegenOptions::default()
    };
    if codegen_options.debug_info {
        if let Some(program) = &checked.typed {
            codegen_options.debug_map = Some(saqima_driver::debug_map_from_program(
                program,
                source,
                fallback_module,
            ));
        }
    }
    let ir = match compiler.emit_llvm_ir(checked, &codegen_options) {
        Ok(ir) => ir,
        Err(error) => {
            outcome.error = Some(format!("codegen failed: {error}"));
            return outcome;
        }
    };
    if let Err(error) = compile_ir_text_to_executable(&ir, &codegen_options, &executable) {
        outcome.error = Some(format!("compile failed: {error}"));
        return outcome;
    }
    let run = match std::process::Command::new(&executable).output() {
        Ok(output) => output,
        Err(error) => {
            outcome.error = Some(format!("could not execute test: {error}"));
            return outcome;
        }
    };
    outcome.exit_code = run.status.code();
    outcome.passed = run.status.success();
    outcome.stdout = String::from_utf8_lossy(&run.stdout).to_string();
    outcome.stderr = String::from_utf8_lossy(&run.stderr).to_string();
    let _elapsed = started.elapsed();

    if hermetic {
        if let Some(cache) = cache {
            let cached = CachedOutcome {
                passed: outcome.passed,
                exit_code: outcome.exit_code,
                stdout: outcome.stdout.clone(),
                stderr: outcome.stderr.clone(),
            };
            if let Ok(bytes) = serde_json::to_vec(&cached) {
                let _ = cache.put_bytes(&cache_key, &bytes);
            }
        }
    }
    outcome
}

/// Conservative hermeticity check.
///
/// Declared effects are not yet attached to builtins such as `file_open` or
/// `fs_exists`.  Serializing the typed body and rejecting any known
/// environment/IO/allocator builtin prevents a stale cached test result from
/// being reused after the file system or allocator state changes.
fn function_is_hermetic(function: &saqima_typeck::TypedFunction) -> bool {
    const IMPURE_MARKERS: &[&str] = &[
        "\"file_",
        "\"fs_",
        "\"process_",
        "\"tcp_",
        "\"udp_",
        "\"unix_",
        "\"wait_io\"",
        "\"timer_",
        "\"timer_sleep_ms\"",
        "\"alloc\"",
        "\"dealloc\"",
        "\"realloc\"",
        "\"ptr_load_",
        "\"ptr_store_",
        "\"arena_",
        "\"executor_",
        "\"blocking_pool_",
        "\"waker_",
        "\"task_park\"",
        "\"yield_now\"",
    ];
    let Ok(json) = serde_json::to_string(function) else {
        return false;
    };
    !IMPURE_MARKERS.iter().any(|marker| json.contains(marker))
}

fn render_diagnostics(diagnostics: &[Diagnostic]) -> String {
    diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.severity == Severity::Error)
        .map(|diagnostic| {
            format!(
                "{}: {} at {}",
                diagnostic.code,
                diagnostic.message,
                diagnostic
                    .span
                    .map(|span| span.to_string())
                    .unwrap_or_else(|| "<no span>".to_string())
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options(cache: Option<PathBuf>) -> TestOptions {
        TestOptions {
            cache_root: cache,
            jobs: 2,
            ..TestOptions::default()
        }
    }

    const TESTS: &str = r#"
        module demo.tests;

        #[test]
        fn arithmetic() {
            assert_eq_i32(2 + 2, 4);
        }

        #[test]
        fn returns_zero() -> i32 {
            0
        }

        fn main() -> i32 { 0 }
    "#;

    #[test]
    fn discovers_only_test_functions() {
        let tests = discover_tests(TESTS).unwrap();
        assert_eq!(tests.len(), 2);
        assert_eq!(tests[0].qualified, "demo.tests::arithmetic");
        assert_eq!(tests[1].name, "returns_zero");
    }

    #[test]
    fn runs_tests_and_caches_hermetic_results() {
        let dir = tempfile::tempdir().unwrap();
        let options = options(Some(dir.path().join("cache")));
        let first = run_source(TESTS, "tests.sqi", &options).unwrap();
        assert!(first.is_ok(), "{:?}", first.outcomes);
        assert_eq!(first.passed, 2);
        assert_eq!(first.cached, 0);

        let second = run_source(TESTS, "tests.sqi", &options).unwrap();
        assert!(second.is_ok());
        assert_eq!(second.passed, 2);
        assert_eq!(second.cached, 2);
    }

    #[test]
    fn tests_reading_the_filesystem_are_not_cached() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("marker");
        let source = format!(
            r#"
            module demo.tests;
            #[test]
            fn marker_exists() {{ assert(fs_exists("{}")); }}
            "#,
            marker.display()
        );
        let options = options(Some(dir.path().join("cache")));
        let first = run_source(&source, "tests.sqi", &options).unwrap();
        assert!(!first.is_ok(), "missing marker should fail");
        assert_eq!(first.cached, 0);

        std::fs::write(&marker, b"present").unwrap();
        let second = run_source(&source, "tests.sqi", &options).unwrap();
        assert!(second.is_ok(), "{:?}", second.outcomes);
        assert_eq!(second.cached, 0, "filesystem-dependent tests must re-run");
    }

    #[test]
    fn reports_failing_tests() {
        let source = r#"
            module demo.tests;
            #[test]
            fn fails() { assert(false); }
        "#;
        let report = run_source(source, "tests.sqi", &options(None)).unwrap();
        assert_eq!(report.failed, 1);
        assert_eq!(report.outcomes[0].exit_code, Some(101));
    }

    #[test]
    fn filter_selects_tests() {
        let mut options = options(None);
        options.filter = Some("returns_zero".to_string());
        let report = run_source(TESTS, "tests.sqi", &options).unwrap();
        assert_eq!(report.total(), 1);
        assert_eq!(report.outcomes[0].name, "returns_zero");
    }

    #[test]
    fn rejects_invalid_test_signatures() {
        let source = r#"
            module demo.tests;
            #[test]
            fn takes_argument(value: i32) { }
        "#;
        let report = run_source(source, "tests.sqi", &options(None)).unwrap();
        assert_eq!(report.failed, 1);
        assert!(report.outcomes[0]
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("parameters"));
    }

    #[test]
    fn rejects_unsupported_return_types() {
        let source = r#"
            module demo.tests;
            #[test]
            fn wrong() -> bool { true }
        "#;
        let report = run_source(source, "tests.sqi", &options(None)).unwrap();
        assert_eq!(report.failed, 1);
        assert!(report.outcomes[0]
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("return"));
    }

    #[test]
    fn async_tests_run_but_are_not_cached() {
        let source = r#"
            module demo.tests;
            #[test]
            async fn later() -> i32 {
                await yield_now();
                0
            }
        "#;
        let dir = tempfile::tempdir().unwrap();
        let options = options(Some(dir.path().join("cache")));
        let first = run_source(source, "tests.sqi", &options).unwrap();
        assert!(first.is_ok(), "{:?}", first.outcomes);
        assert_eq!(first.cached, 0);
        let second = run_source(source, "tests.sqi", &options).unwrap();
        assert_eq!(second.cached, 0);
    }

    #[test]
    fn check_errors_abort_before_running() {
        let source = "module demo.tests; #[test] fn bad() { missing(); }";
        let error = run_source(source, "tests.sqi", &options(None)).unwrap_err();
        assert!(matches!(error, TestError::Check(_)));
    }
}
