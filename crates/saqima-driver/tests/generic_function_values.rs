//! Cross-module generic function values.
//!
//! A generic function has no address until it is instantiated. The importer
//! infers the type arguments from the expected `fn(...)` type and the codegen
//! resolver emits a local monomorphization.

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
fn builds_and_runs_imported_generic_function_values() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("lib.sqi"),
        r#"
        module lib;
        pub fn id<T>(value: T) -> T { value }
        pub fn apply(f: fn(i32) -> i32, value: i32) -> i32 { f(value) }
        "#,
    )
    .unwrap();
    std::fs::write(
        dir.path().join("main.sqi"),
        r#"
        module app.main;
        import lib;

        fn main() -> i32 {
            let f: fn(i32) -> i32 = id;
            let a = f(41);
            let b = apply(id, 42);
            if a == 41 && b == 42 { 42 } else { 1 }
        }
        "#,
    )
    .unwrap();
    let project = Project::load(dir.path()).unwrap();
    let output = dir.path().join("app");
    let checked = project.build(&output, &options()).unwrap();
    assert!(checked.is_ok(), "{:?}", checked.diagnostics);
    let first = Command::new(&output).output().unwrap();
    assert_eq!(first.status.code(), Some(42));
    assert!(first.stderr.is_empty(), "{:?}", first.stderr);

    let cached = project.build(&output, &options()).unwrap();
    assert!(cached.is_ok(), "{:?}", cached.diagnostics);
    let second = Command::new(&output).output().unwrap();
    assert_eq!(second.status.code(), Some(42));
}

#[test]
fn builds_and_runs_imported_async_generic_function_values() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("lib.sqi"),
        r#"
        module lib;
        pub async fn id<T>(value: T) -> T {
            await yield_now();
            value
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
            let f: fn(i32) -> i32 = id;
            f(42)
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
