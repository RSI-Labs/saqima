//! `saqfmt` — standalone canonical formatter.
//!
//! The `saq fmt` command is the primary entry point; this binary exists for
//! editor/build integrations that want a small formatter-only tool.

use std::path::PathBuf;
use std::process::ExitCode;

use saqima_format::format_source;

fn main() -> ExitCode {
    let mut path: Option<PathBuf> = None;
    let mut check = false;
    let mut write = false;
    for argument in std::env::args().skip(1) {
        match argument.as_str() {
            "--check" => check = true,
            "--write" => write = true,
            "-h" | "--help" => {
                println!("usage: saqfmt [--check|--write] <file.sqi>");
                return ExitCode::SUCCESS;
            }
            other if other.starts_with('-') => {
                eprintln!("saqfmt: unknown option `{other}`");
                return ExitCode::FAILURE;
            }
            other => {
                if path.is_some() {
                    eprintln!("saqfmt: only one input file is supported");
                    return ExitCode::FAILURE;
                }
                path = Some(PathBuf::from(other));
            }
        }
    }
    let Some(path) = path else {
        eprintln!("usage: saqfmt [--check|--write] <file.sqi>");
        return ExitCode::FAILURE;
    };
    if check && write {
        eprintln!("saqfmt: --check and --write are mutually exclusive");
        return ExitCode::FAILURE;
    }
    let source = match std::fs::read_to_string(&path) {
        Ok(source) => source,
        Err(error) => {
            eprintln!("saqfmt: {}: {error}", path.display());
            return ExitCode::FAILURE;
        }
    };
    let formatted = match format_source(&source) {
        Ok(formatted) => formatted,
        Err(error) => {
            eprintln!("saqfmt: {}: {error}", path.display());
            return ExitCode::FAILURE;
        }
    };
    if check {
        if formatted == source {
            println!("formatted: {}", path.display());
            return ExitCode::SUCCESS;
        }
        println!("would reformat: {}", path.display());
        return ExitCode::FAILURE;
    }
    if write {
        if let Err(error) = std::fs::write(&path, formatted) {
            eprintln!("saqfmt: {}: {error}", path.display());
            return ExitCode::FAILURE;
        }
        println!("formatted: {}", path.display());
        return ExitCode::SUCCESS;
    }
    print!("{formatted}");
    ExitCode::SUCCESS
}
