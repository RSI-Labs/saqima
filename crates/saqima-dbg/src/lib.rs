//! Debug-build orchestration and LLDB integration for Saqima.
//!
//! `saqdbg` builds a debug executable through the same compiler/codegen path as
//! `saq build --optimization debug`, then launches LLDB with Saqima function
//! breakpoints. On macOS the code generator also produces a `.dSYM` bundle.

use std::path::{Path, PathBuf};
use std::process::Command;

use saqima_codegen_llvm::{compile_ir_text_to_executable, CodegenOptions, OptLevel};
use saqima_driver::{debug_map_from_program, Compiler, Project};
use thiserror::Error;

pub const LLDB_SCRIPT: &str = include_str!("../lldb/saqima.py");
pub const WINDBG_SCRIPT: &str = include_str!("../windbg/saqima.js");
pub const WINDBG_NATVIS: &str = include_str!("../windbg/saqima.natvis");
pub const WINDBG_README: &str = include_str!("../windbg/README.md");

#[derive(Debug, Error)]
pub enum DbgError {
    #[error("I/O error at {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("build failed: {0}")]
    Build(String),
    #[error("source has errors")]
    Diagnostics,
    #[error("debugger failed: {0}")]
    Debugger(String),
}

#[derive(Debug, Clone)]
pub struct DebugBuildOptions {
    pub output: Option<PathBuf>,
    pub root: PathBuf,
}

impl Default for DebugBuildOptions {
    fn default() -> Self {
        Self {
            output: None,
            root: PathBuf::from(".saqima/cache"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct DebugSession {
    pub executable: PathBuf,
    pub dsym: Option<PathBuf>,
    pub breakpoint: Option<String>,
    pub run: bool,
    pub batch: bool,
    pub program_args: Vec<String>,
    pub lldb_commands: Vec<String>,
}

impl DebugSession {
    /// Build the debug executable for a single file or project directory.
    pub fn build(source: &Path, options: &DebugBuildOptions) -> Result<Self, DbgError> {
        if !source.exists() {
            return Err(DbgError::Build(format!(
                "input `{}` does not exist",
                source.display()
            )));
        }
        let output = options
            .output
            .clone()
            .unwrap_or_else(|| default_output(source));
        if source.is_dir() {
            build_project(source, &output, options)?;
        } else {
            build_file(source, &output, options)?;
        }
        let dsym = dsym_path(&output).filter(|path| path.exists());
        Ok(Self {
            executable: output,
            dsym,
            breakpoint: None,
            run: false,
            batch: false,
            program_args: Vec::new(),
            lldb_commands: Vec::new(),
        })
    }

    pub fn with_breakpoint(mut self, function: impl Into<String>) -> Self {
        self.breakpoint = Some(function.into());
        self
    }

    pub fn with_breakpoint_opt(mut self, function: Option<String>) -> Self {
        self.breakpoint = function;
        self
    }

    pub fn with_run(mut self, run: bool) -> Self {
        self.run = run;
        self
    }

    pub fn with_batch(mut self, batch: bool) -> Self {
        self.batch = batch;
        self
    }

    pub fn with_program_args(mut self, args: Vec<String>) -> Self {
        self.program_args = args;
        self
    }

    pub fn with_lldb_command(mut self, command: impl Into<String>) -> Self {
        self.lldb_commands.push(command.into());
        self
    }

    pub fn with_lldb_options(mut self, commands: &[String]) -> Self {
        self.lldb_commands.extend(commands.iter().cloned());
        self
    }

    /// LLDB command-line arguments for this session.
    pub fn lldb_args(&self) -> Vec<String> {
        let mut args = Vec::new();
        if self.batch {
            args.push("--batch".to_string());
        }
        if let Some(breakpoint) = &self.breakpoint {
            args.push("-o".to_string());
            args.push(format!("breakpoint set -n {breakpoint}"));
        }
        if self.run || self.breakpoint.is_some() {
            args.push("-o".to_string());
            args.push("run".to_string());
        }
        for command in &self.lldb_commands {
            args.push("-o".to_string());
            args.push(command.clone());
        }
        if self.batch {
            if self.breakpoint.is_some() {
                args.push("-o".to_string());
                args.push("bt 6".to_string());
                args.push("-o".to_string());
                args.push("frame variable".to_string());
            }
            args.push("-o".to_string());
            args.push("quit".to_string());
        }
        args.push("--".to_string());
        args.push(self.executable.display().to_string());
        if !self.program_args.is_empty() {
            args.push("--".to_string());
            args.extend(self.program_args.iter().cloned());
        }
        args
    }

    /// Launch LLDB (or another debugger selected with `SAQ_DEBUGGER`).
    pub fn launch(&self) -> Result<std::process::ExitStatus, DbgError> {
        let debugger = std::env::var("SAQ_DEBUGGER").unwrap_or_else(|_| {
            if cfg!(target_os = "macos") && Path::new("/usr/bin/lldb").exists() {
                "/usr/bin/lldb".to_string()
            } else {
                "lldb".to_string()
            }
        });
        let (script, script_dir) = write_lldb_script()?;
        let mut args = vec![
            "-o".to_string(),
            format!("command script import \"{}\"", script.display()),
        ];
        args.extend(self.lldb_args());
        let status = Command::new(&debugger)
            .args(&args)
            .status()
            .map_err(|error| DbgError::Debugger(format!("{debugger}: {error}")));
        let _ = std::fs::remove_dir_all(script_dir);
        status
    }
}

fn write_lldb_script() -> Result<(PathBuf, PathBuf), DbgError> {
    let directory = std::env::temp_dir().join(format!(
        "saqima-lldb-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    std::fs::create_dir_all(&directory).map_err(|source| DbgError::Io {
        path: directory.clone(),
        source,
    })?;
    let path = directory.join("saqima.py");
    std::fs::write(&path, LLDB_SCRIPT).map_err(|source| DbgError::Io {
        path: path.clone(),
        source,
    })?;
    Ok((path, directory))
}

fn default_output(source: &Path) -> PathBuf {
    let name = source
        .file_name()
        .map(|name| name.to_os_string())
        .unwrap_or_else(|| "program".into());
    let mut file = name;
    file.push(".debug");
    PathBuf::from(".saqima/debug").join(file)
}

fn dsym_path(executable: &Path) -> Option<PathBuf> {
    let mut name = executable.as_os_str().to_os_string();
    name.push(".dSYM");
    Some(PathBuf::from(name))
}

fn build_file(source: &Path, output: &Path, options: &DebugBuildOptions) -> Result<(), DbgError> {
    let compiler = Compiler::new();
    let checked = compiler
        .check_path(source)
        .map_err(|error| DbgError::Build(error.to_string()))?;
    if !checked.is_ok() {
        return Err(DbgError::Diagnostics);
    }
    let text = std::fs::read_to_string(source).map_err(|error| DbgError::Io {
        path: source.to_path_buf(),
        source: error,
    })?;
    let program = checked
        .typed
        .as_ref()
        .ok_or_else(|| DbgError::Build("checked program is missing".to_string()))?;
    let codegen_options = CodegenOptions {
        opt_level: OptLevel::O0,
        debug_info: true,
        target: compiler.fingerprint.target.triple.clone(),
        debug_map: Some(debug_map_from_program(
            program,
            &text,
            source.display().to_string(),
        )),
        ..CodegenOptions::default()
    };
    let ir = compiler
        .emit_llvm_ir(&checked, &codegen_options)
        .map_err(|error| DbgError::Build(error.to_string()))?;
    if let Some(parent) = output.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|error| DbgError::Io {
                path: parent.to_path_buf(),
                source: error,
            })?;
        }
    }
    compile_ir_text_to_executable(&ir, &codegen_options, output)
        .map_err(|error| DbgError::Build(error.to_string()))?;
    let _ = options;
    Ok(())
}

fn build_project(
    source: &Path,
    output: &Path,
    options: &DebugBuildOptions,
) -> Result<(), DbgError> {
    let project = Project::load(source).map_err(|error| DbgError::Build(error.to_string()))?;
    let checked = project.check();
    if !checked.is_ok() {
        for diagnostic in checked.diagnostics.iter().filter(|d| d.is_error()) {
            eprintln!("{}: {}", diagnostic.code, diagnostic.message);
        }
        return Err(DbgError::Diagnostics);
    }
    let codegen_options = CodegenOptions {
        opt_level: OptLevel::O0,
        debug_info: true,
        ..CodegenOptions::default()
    };
    project
        .build_checked_cached(
            &checked,
            output,
            &codegen_options,
            &options.root.join("project-modules"),
        )
        .map_err(|error| DbgError::Build(error.to_string()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "macos")]
    #[test]
    fn builds_debug_executable_and_runs_lldb_breakpoint() {
        if !Path::new("/usr/bin/lldb").exists() {
            return;
        }
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("debug.sqi");
        std::fs::write(
            &source,
            "module demo;\nfn add(a: i32, b: i32) -> i32 {\n    let result = a + b;\n    result\n}\nfn main() -> i32 { add(40, 2) }\n",
        )
        .unwrap();
        let session = DebugSession::build(
            &source,
            &DebugBuildOptions {
                output: Some(directory.path().join("debug-bin")),
                root: directory.path().join("cache"),
            },
        )
        .unwrap();
        assert!(session.executable.is_file(), "executable");
        assert!(session.dsym.is_some(), "dSYM");
        let session = session
            .with_breakpoint("saq_demo_add")
            .with_run(true)
            .with_batch(true);
        let status = session.launch().unwrap();
        assert!(status.success());
        assert!(session
            .lldb_args()
            .iter()
            .any(|arg| arg.contains("breakpoint set -n saq_demo_add")));
    }

    fn balanced(text: &str, open: char, close: char) -> bool {
        let mut depth = 0i32;
        for ch in text.chars() {
            if ch == open {
                depth += 1;
            } else if ch == close {
                depth -= 1;
                if depth < 0 {
                    return false;
                }
            }
        }
        depth == 0
    }

    #[test]
    fn windbg_assets_cover_async_state_and_process_handles() {
        for needle in [
            "initializeScript",
            "host.functionAlias",
            "__saqima_deref",
            "__saqima_state",
            "__saqima_process",
            "saq_process",
            r#""child" + index"#,
            "term_signal",
            "user_freed",
        ] {
            assert!(WINDBG_SCRIPT.contains(needle), "missing `{needle}`");
        }
        assert!(balanced(WINDBG_SCRIPT, '{', '}'));
        assert!(balanced(WINDBG_SCRIPT, '(', ')'));
        assert_eq!(WINDBG_SCRIPT.matches('"').count() % 2, 0);

        for needle in [
            "<AutoVisualizer",
            "async.*",
            "saq_process",
            "<DisplayString>",
            "term_signal",
            "Optional=\"true\"",
        ] {
            assert!(WINDBG_NATVIS.contains(needle), "missing `{needle}`");
        }
        assert!(balanced(WINDBG_NATVIS, '<', '>'));
        assert!(WINDBG_NATVIS.contains("</AutoVisualizer>"));

        for needle in [".scriptload", ".natvis", "!saqima_state", "!saqima_process"] {
            assert!(WINDBG_README.contains(needle), "missing `{needle}`");
        }
    }

    #[test]
    fn rejects_missing_and_invalid_inputs() {
        let directory = tempfile::tempdir().unwrap();
        assert!(DebugSession::build(
            &directory.path().join("missing.sqi"),
            &DebugBuildOptions::default()
        )
        .is_err());
        let source = directory.path().join("bad.sqi");
        std::fs::write(&source, "module demo; fn main( {").unwrap();
        assert!(matches!(
            DebugSession::build(
                &source,
                &DebugBuildOptions {
                    output: Some(directory.path().join("bad-bin")),
                    root: directory.path().join("cache"),
                }
            ),
            Err(DbgError::Build(_)) | Err(DbgError::Diagnostics)
        ));
    }

    #[test]
    fn lldb_args_include_breakpoint_run_and_quit() {
        let session = DebugSession {
            executable: PathBuf::from("/tmp/demo"),
            dsym: None,
            breakpoint: Some("saq_demo_main".to_string()),
            run: true,
            batch: true,
            program_args: vec!["arg".to_string()],
            lldb_commands: vec!["next".to_string(), "saqima-state task".to_string()],
        };
        let args = session.lldb_args();
        assert!(args.contains(&"--batch".to_string()));
        assert!(args.iter().any(|arg| arg.contains("saq_demo_main")));
        assert!(args.contains(&"run".to_string()));
        assert!(args.contains(&"quit".to_string()));
        assert!(args.contains(&"next".to_string()));
        assert!(args.contains(&"saqima-state task".to_string()));
    }
    #[test]
    fn lldb_script_declares_async_state_helpers() {
        assert!(LLDB_SCRIPT.contains("saqima-state"));
        assert!(LLDB_SCRIPT.contains("type summary add"));
        assert!(LLDB_SCRIPT.contains("Saqima async state="));
    }
}
