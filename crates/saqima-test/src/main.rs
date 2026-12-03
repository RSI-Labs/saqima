//! `saqtest` — standalone test runner.

use std::path::PathBuf;
use std::process::ExitCode;

use saqima_codegen_llvm::OptLevel;
use saqima_test::{discover_tests, run_path, TestOptions};

fn main() -> ExitCode {
    let mut path: Option<PathBuf> = None;
    let mut filter: Option<String> = None;
    let mut jobs = 0usize;
    let mut cache_root = Some(PathBuf::from(".saqima/test-cache"));
    let mut optimization = OptLevel::O0;
    let mut list = false;
    let mut json = false;
    let mut arguments = std::env::args().skip(1);
    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--filter" => {
                let Some(value) = arguments.next() else {
                    eprintln!("saqtest: --filter requires a value");
                    return ExitCode::FAILURE;
                };
                filter = Some(value);
            }
            "--jobs" => {
                let Some(value) = arguments.next() else {
                    eprintln!("saqtest: --jobs requires a value");
                    return ExitCode::FAILURE;
                };
                jobs = value.parse().unwrap_or(0);
            }
            "--cache-root" => {
                let Some(value) = arguments.next() else {
                    eprintln!("saqtest: --cache-root requires a value");
                    return ExitCode::FAILURE;
                };
                cache_root = Some(PathBuf::from(value));
            }
            "--no-cache" => cache_root = None,
            "--release" => optimization = OptLevel::O3,
            "--list" => list = true,
            "--json" => json = true,
            "-h" | "--help" => {
                println!("usage: saqtest [--filter TEXT] [--jobs N] [--no-cache] [--release] [--list] [--json] <file.sqi>");
                return ExitCode::SUCCESS;
            }
            other if other.starts_with('-') => {
                eprintln!("saqtest: unknown option `{other}`");
                return ExitCode::FAILURE;
            }
            other => {
                if path.is_some() {
                    eprintln!("saqtest: only one input file is supported");
                    return ExitCode::FAILURE;
                }
                path = Some(PathBuf::from(other));
            }
        }
    }
    let Some(path) = path else {
        eprintln!("usage: saqtest [options] <file.sqi>");
        return ExitCode::FAILURE;
    };
    let source = match std::fs::read_to_string(&path) {
        Ok(source) => source,
        Err(error) => {
            eprintln!("saqtest: {}: {error}", path.display());
            return ExitCode::FAILURE;
        }
    };
    if list {
        match discover_tests(&source) {
            Ok(tests) => {
                for test in tests {
                    println!("{}: test", test.qualified);
                }
                return ExitCode::SUCCESS;
            }
            Err(error) => {
                eprintln!("saqtest: {}: {error}", path.display());
                return ExitCode::FAILURE;
            }
        }
    }
    let options = TestOptions {
        filter,
        jobs,
        cache_root,
        opt_level: optimization,
        debug_info: matches!(optimization, OptLevel::O0),
    };
    match run_path(&path, &options) {
        Ok(report) => {
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&report).unwrap_or_default()
                );
            } else {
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
            if report.is_ok() {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Err(error) => {
            eprintln!("saqtest: {}: {error}", path.display());
            ExitCode::FAILURE
        }
    }
}
