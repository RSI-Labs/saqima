//! `saqdoc` — standalone documentation generator.

use std::path::PathBuf;
use std::process::ExitCode;

use saqima_doc::generate;

fn main() -> ExitCode {
    let mut path: Option<PathBuf> = None;
    let mut output: Option<PathBuf> = None;
    let mut html = false;
    let mut arguments = std::env::args().skip(1);
    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--html" => html = true,
            "--json" => html = false,
            "--output" => {
                let Some(value) = arguments.next() else {
                    eprintln!("saqdoc: --output requires a path");
                    return ExitCode::FAILURE;
                };
                output = Some(PathBuf::from(value));
            }
            "-h" | "--help" => {
                println!("usage: saqdoc [--json|--html] [--output PATH] <file.sqi>");
                return ExitCode::SUCCESS;
            }
            other if other.starts_with('-') => {
                eprintln!("saqdoc: unknown option `{other}`");
                return ExitCode::FAILURE;
            }
            other => {
                if path.is_some() {
                    eprintln!("saqdoc: only one input file is supported");
                    return ExitCode::FAILURE;
                }
                path = Some(PathBuf::from(other));
            }
        }
    }
    let Some(path) = path else {
        eprintln!("usage: saqdoc [--json|--html] [--output PATH] <file.sqi>");
        return ExitCode::FAILURE;
    };
    let source = match std::fs::read_to_string(&path) {
        Ok(source) => source,
        Err(error) => {
            eprintln!("saqdoc: {}: {error}", path.display());
            return ExitCode::FAILURE;
        }
    };
    let docs = match generate(&source) {
        Ok(docs) => docs,
        Err(error) => {
            eprintln!("saqdoc: {}: {error}", path.display());
            return ExitCode::FAILURE;
        }
    };
    let rendered = if html {
        docs.to_html()
    } else {
        match docs.to_json_pretty() {
            Ok(json) => json + "\n",
            Err(error) => {
                eprintln!("saqdoc: {error}");
                return ExitCode::FAILURE;
            }
        }
    };
    match output {
        Some(output) => {
            if let Err(error) = std::fs::write(&output, rendered) {
                eprintln!("saqdoc: {}: {error}", output.display());
                return ExitCode::FAILURE;
            }
            println!("docs: {}", output.display());
            println!("docs hash: {}", docs.content_hash());
        }
        None => print!("{rendered}"),
    }
    ExitCode::SUCCESS
}
