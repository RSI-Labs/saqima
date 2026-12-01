//! Struct invariants across module boundaries.
//!
//! The invariant is implementation detail: it is not in `.smi`, but project
//! codegen merges the defining module's struct metadata so constructing an
//! imported struct still runs its checks.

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
fn builds_and_runs_imported_struct_invariants() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("lib.sqi"),
        r#"
        module lib;

        pub struct Range {
            pub start: i32,
            pub end: i32,
            invariant { self.start <= self.end }
        }

        pub fn make(start: i32, end: i32) -> Range {
            Range { start: start, end: end }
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
            let good = make(1, 2);
            let bad_lib = catch {
                let bad = make(5, 4);
                bad.start
            } with message { 7 };
            let bad_local = catch {
                let bad = Range { start: 3, end: 2 };
                bad.start
            } with message { 8 };
            if good.end == 2 && bad_lib == 7 && bad_local == 8 {
                42
            } else {
                1
            }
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
}

#[test]
fn builds_and_runs_imported_generic_struct_invariants() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("lib.sqi"),
        r#"
        module lib;

        pub struct Tagged<T> {
            pub tag: T,
            pub value: i32,
            invariant { self.value >= 0 }
        }

        pub fn make<T>(tag: T, value: i32) -> Tagged<T> {
            Tagged { tag: tag, value: value }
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
            let good = make(1, 42);
            let bad_lib = catch {
                let bad = make(2, -1);
                bad.value
            } with message { 7 };
            let bad_local = catch {
                let bad = Tagged { tag: 3, value: -2 };
                bad.value
            } with message { 8 };
            if good.value == 42 && bad_lib == 7 && bad_local == 8 {
                42
            } else {
                1
            }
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
}

#[test]
fn builds_and_runs_imported_tuple_struct_invariants() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("lib.sqi"),
        r#"
        module lib;

        pub struct Range(i32, i32)
            invariant { self.0 <= self.1 };

        pub fn make(start: i32, end: i32) -> Range {
            Range(start, end)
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
            let good = make(1, 2);
            let bad_lib = catch {
                let bad = make(5, 4);
                bad.0
            } with message { 7 };
            let bad_local = catch {
                let bad = Range(3, 2);
                bad.0
            } with message { 8 };
            if good.1 == 2 && bad_lib == 7 && bad_local == 8 {
                42
            } else {
                1
            }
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
}
