//! `saqdbg` — build a debug executable and launch LLDB.

use std::path::PathBuf;
use std::process::ExitCode;

use saqima_dbg::{DebugBuildOptions, DebugSession};

fn main() -> ExitCode {
    let mut source: Option<PathBuf> = None;
    let mut breakpoint: Option<String> = None;
    let mut run = false;
    let mut batch = false;
    let mut output: Option<PathBuf> = None;
    let mut root = PathBuf::from(".saqima/cache");
    let mut program_args = Vec::new();
    let mut lldb_commands = Vec::new();
    let mut arguments = std::env::args().skip(1).peekable();
    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--break" | "--breakpoint" => {
                let Some(value) = arguments.next() else {
                    eprintln!("saqdbg: --break requires a function name");
                    return ExitCode::FAILURE;
                };
                breakpoint = Some(value);
            }
            "--run" => run = true,
            "--batch" => batch = true,
            "--output" => {
                let Some(value) = arguments.next() else {
                    eprintln!("saqdbg: --output requires a path");
                    return ExitCode::FAILURE;
                };
                output = Some(PathBuf::from(value));
            }
            "--root" => {
                let Some(value) = arguments.next() else {
                    eprintln!("saqdbg: --root requires a path");
                    return ExitCode::FAILURE;
                };
                root = PathBuf::from(value);
            }
            "--lldb-command" => {
                let Some(value) = arguments.next() else {
                    eprintln!("saqdbg: --lldb-command requires a command");
                    return ExitCode::FAILURE;
                };
                lldb_commands.push(value);
            }
            "--" => {
                program_args.extend(arguments.by_ref());
                break;
            }
            "-h" | "--help" => {
                println!("usage: saqdbg [--break FN] [--run] [--batch] [--output PATH] [--root DIR] [--lldb-command CMD]... <file-or-project> [-- args]");
                return ExitCode::SUCCESS;
            }
            other if other.starts_with('-') => {
                eprintln!("saqdbg: unknown option `{other}`");
                return ExitCode::FAILURE;
            }
            other => {
                if source.is_some() {
                    eprintln!("saqdbg: only one input is supported");
                    return ExitCode::FAILURE;
                }
                source = Some(PathBuf::from(other));
            }
        }
    }
    let Some(source) = source else {
        eprintln!("usage: saqdbg [--break FN] [--run] [--batch] [--output PATH] [--root DIR] [--lldb-command CMD]... <file-or-project> [-- args]");
        return ExitCode::FAILURE;
    };
    let session = match DebugSession::build(&source, &DebugBuildOptions { output, root }) {
        Ok(session) => session
            .with_breakpoint_opt(breakpoint)
            .with_run(run)
            .with_batch(batch)
            .with_program_args(program_args)
            .with_lldb_options(&lldb_commands),
        Err(error) => {
            eprintln!("saqdbg: {error}");
            return ExitCode::FAILURE;
        }
    };
    println!("debug executable: {}", session.executable.display());
    if let Some(dsym) = &session.dsym {
        println!("dSYM: {}", dsym.display());
    }
    match session.launch() {
        Ok(status) if status.success() => ExitCode::SUCCESS,
        Ok(_) => ExitCode::FAILURE,
        Err(error) => {
            eprintln!("saqdbg: {error}");
            ExitCode::FAILURE
        }
    }
}
