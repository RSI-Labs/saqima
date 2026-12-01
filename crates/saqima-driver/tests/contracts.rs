//! Cross-module runtime contracts.
//!
//! Contracts are part of the function body, not the `.smi` signature: the
//! importing module checks calls against the declared signature while the
//! library body keeps its `requires`/`ensures` checks.

use std::process::Command;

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

#[test]
fn builds_and_runs_imported_contracts() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("lib.sqi"),
        r#"
        module lib;

        pub fn divide(a: i32, b: i32) -> i32
            requires b != 0
            ensures result * b == a
        {
            a / b
        }
        "#,
    )
    .unwrap();
    std::fs::write(
        dir.path().join("main.sqi"),
        r#"
        module app.main;
        import lib;

        fn main() -> i32 {
            let ok = divide(42, 1);
            let failed = catch { divide(1, 0) } with message { 7 };
            if ok == 42 && failed == 7 { 42 } else { 1 }
        }
        "#,
    )
    .unwrap();
    let project = Project::load(dir.path()).unwrap();
    let output = dir.path().join("app");
    let checked = project.build(&output, &options()).unwrap();
    assert!(checked.is_ok(), "{:?}", checked.diagnostics);
    let result = Command::new(&output).output().unwrap();
    assert_eq!(result.status.code(), Some(42));
    assert!(result.stderr.is_empty(), "{:?}", result.stderr);
}

#[test]
fn builds_and_runs_imported_async_contracts() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("lib.sqi"),
        r#"
        module lib;

        pub async fn divide(a: i32, b: i32) -> i32
            requires b != 0
            ensures result * b == a
        {
            await yield_now();
            a / b
        }
        "#,
    )
    .unwrap();
    std::fs::write(
        dir.path().join("main.sqi"),
        r#"
        module app.main;
        import lib;

        fn main() -> i32 {
            let ok = divide(42, 1);
            let failed = catch { divide(1, 0) } with message { 7 };
            if ok == 42 && failed == 7 { 42 } else { 1 }
        }
        "#,
    )
    .unwrap();
    let project = Project::load(dir.path()).unwrap();
    let output = dir.path().join("app");
    let checked = project.build(&output, &options()).unwrap();
    assert!(checked.is_ok(), "{:?}", checked.diagnostics);
    let result = Command::new(&output).output().unwrap();
    assert_eq!(result.status.code(), Some(42));
    assert!(result.stderr.is_empty(), "{:?}", result.stderr);
}
