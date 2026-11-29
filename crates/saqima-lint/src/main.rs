//! `saqlint` — standalone rule-based linter.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::process::ExitCode;

use saqima_lint::{line_column, lint_source_with, LintOptions};

fn main() -> ExitCode {
    let mut path: Option<PathBuf> = None;
    let mut json = false;
    let mut deny = false;
    let mut allow = BTreeSet::new();
    let mut arguments = std::env::args().skip(1);
    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--json" => json = true,
            "--deny" => deny = true,
            "--allow" => {
                let Some(rule) = arguments.next() else {
                    eprintln!("saqlint: --allow requires a rule ID");
                    return ExitCode::FAILURE;
                };
                allow.insert(rule);
            }
            "-h" | "--help" => {
                println!("usage: saqlint [--json] [--deny] [--allow RULE] <file.sqi>");
                return ExitCode::SUCCESS;
            }
            other if other.starts_with('-') => {
                eprintln!("saqlint: unknown option `{other}`");
                return ExitCode::FAILURE;
            }
            other => {
                if path.is_some() {
                    eprintln!("saqlint: only one input file is supported");
                    return ExitCode::FAILURE;
                }
                path = Some(PathBuf::from(other));
            }
        }
    }
    let Some(path) = path else {
        eprintln!("usage: saqlint [--json] [--deny] [--allow RULE] <file.sqi>");
        return ExitCode::FAILURE;
    };
    let source = match std::fs::read_to_string(&path) {
        Ok(source) => source,
        Err(error) => {
            eprintln!("saqlint: {}: {error}", path.display());
            return ExitCode::FAILURE;
        }
    };
    let output = lint_source_with(
        &source,
        &LintOptions {
            allow: allow.clone(),
        },
    );
    if json {
        let diagnostics = output
            .diagnostics
            .iter()
            .map(|diagnostic| {
                let (line, column) = line_column(&source, diagnostic.span.start);
                let (end_line, end_column) = line_column(&source, diagnostic.span.end);
                serde_json::json!({
                    "file": path.display().to_string(),
                    "rule": &diagnostic.rule,
                    "severity": &diagnostic.severity,
                    "message": &diagnostic.message,
                    "start": { "line": line, "column": column },
                    "end": { "line": end_line, "column": end_column },
                    "fix": &diagnostic.fix,
                })
            })
            .collect::<Vec<_>>();
        println!(
            "{}",
            serde_json::to_string_pretty(&diagnostics).unwrap_or_default()
        );
    } else {
        for diagnostic in &output.diagnostics {
            let (line, column) = line_column(&source, diagnostic.span.start);
            println!(
                "{}:{}:{}: {:?}[{}]: {}",
                path.display(),
                line,
                column,
                diagnostic.severity,
                diagnostic.rule,
                diagnostic.message
            );
        }
        println!(
            "{} warning(s), {} error(s)",
            output
                .diagnostics
                .iter()
                .filter(|diagnostic| diagnostic.severity == saqima_common::Severity::Warning)
                .count(),
            output
                .diagnostics
                .iter()
                .filter(|diagnostic| diagnostic.severity == saqima_common::Severity::Error)
                .count()
        );
    }
    if !output.is_ok() || (deny && output.has_warnings()) {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}
