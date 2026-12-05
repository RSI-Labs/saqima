//! End-to-end coverage for the `cli` command framework.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use saqima_codegen_llvm::{CodegenOptions, OptLevel};
use saqima_driver::Project;

fn options() -> CodegenOptions {
    CodegenOptions {
        opt_level: OptLevel::O0,
        debug_info: false,
        target: "host".to_string(),
        ..CodegenOptions::default()
    }
}

fn copy_module(source: &Path, directory: &Path, module: &str) {
    std::fs::copy(
        source.join(format!("{module}.sqi")),
        directory.join(format!("{module}.sqi")),
    )
    .unwrap();
}

fn build_cli_demo(directory: &Path) -> PathBuf {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../libs/saqima-std/src");
    for module in ["core", "collections", "string", "cli"] {
        copy_module(&source, directory, module);
    }
    let demo = include_str!("../../../examples/cli_demo.sqi")
        .replace("module example.cli_demo;", "module app.main;");
    std::fs::write(directory.join("main.sqi"), demo).unwrap();

    let project = Project::load(directory).unwrap();
    let output = directory.join("cli-demo");
    let checked = project.build(&output, &options()).unwrap();
    assert!(checked.is_ok(), "{:?}", checked.diagnostics);
    output
}

fn run(app: &Path, arguments: &[&str]) -> Output {
    Command::new(app).args(arguments).output().unwrap()
}

#[test]
fn cli_generates_help_version_and_completion_and_routes_commands() {
    let directory = tempfile::tempdir().unwrap();
    let app = build_cli_demo(directory.path());

    let build = run(&app, &["build", "--verbose"]);
    assert_eq!(build.status.code(), Some(42));

    let run_build = run(&app, &["run", "--output", "app"]);
    assert_eq!(run_build.status.code(), Some(42));

    let inline_value = run(&app, &["run", "--output=app"]);
    assert_eq!(inline_value.status.code(), Some(42));

    let help = run(&app, &["--help"]);
    assert_eq!(help.status.code(), Some(0));
    let help = String::from_utf8_lossy(&help.stdout);
    assert!(help.contains("Usage:"), "{help}");
    assert!(help.contains("Commands:"), "{help}");
    assert!(help.contains("build  Build the project"), "{help}");

    let help_command = run(&app, &["help"]);
    assert_eq!(help_command.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&help_command.stdout).contains("Usage:"));

    let version = run(&app, &["--version"]);
    assert_eq!(version.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&version.stdout), "demo 1.0.0\n");

    let bash = run(&app, &["completion", "--shell", "bash"]);
    assert_eq!(bash.status.code(), Some(0));
    let bash = String::from_utf8_lossy(&bash.stdout);
    assert!(bash.contains("complete -W \"build run\" demo"), "{bash}");

    let zsh = run(&app, &["completion", "--shell", "zsh"]);
    assert_eq!(zsh.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&zsh.stdout).contains("#compdef demo"));

    let fish = run(&app, &["completion", "--shell", "fish"]);
    assert_eq!(fish.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&fish.stdout).contains("complete -c demo"));

    let inline_completion = run(&app, &["--completion=bash"]);
    assert_eq!(inline_completion.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&inline_completion.stdout).contains("complete -W"));

    let missing_shell = run(&app, &["completion"]);
    assert_eq!(missing_shell.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&missing_shell.stderr)
        .contains("completion requires --shell bash|zsh|fish"));

    let unknown_shell = run(&app, &["completion", "--shell", "elvish"]);
    assert_eq!(unknown_shell.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&unknown_shell.stderr).contains("unknown completion shell"));

    let unknown = run(&app, &["missing"]);
    assert_eq!(unknown.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&unknown.stderr);
    assert!(stderr.contains("missing or unknown command"), "{stderr}");
    assert!(stderr.contains("Usage:"), "{stderr}");
}
