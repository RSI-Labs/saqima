//! Cross-module explicit lifetime annotations.
//!
//! Lifetime parameters survive the `.smi` signature as erased metadata; the
//! importer must not treat them as type parameters when type checking calls.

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
fn builds_and_runs_imported_explicit_lifetimes() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("lib.sqi"),
        r#"
        module lib;
        pub struct Pair<'a> { pub left: &'a i32, pub right: &'a i32 }
        pub fn first<'a>(a: &'a i32, b: &'a i32) -> &'a i32 { b }
        pub fn first_pair<'a>(pair: Pair<'a>) -> &'a i32 { pair.right }
        "#,
    )
    .unwrap();
    std::fs::write(
        dir.path().join("main.sqi"),
        r#"
        module app.main;
        import lib;

        fn use_pair<'a>(pair: Pair<'a>) -> i32 { *first_pair(pair) }
        fn use_static(pair: Pair<'static>) -> i32 { *pair.left }

        fn main() -> i32 {
            let x = 1;
            let y = 41;
            let pair = Pair { left: &x, right: &y };
            let static_pair: Pair<'static> = Pair { left: &x, right: &y };
            *first(&x, &y) + use_pair(pair) - use_static(static_pair)
        }
        "#,
    )
    .unwrap();
    let project = Project::load(dir.path()).unwrap();
    let output = dir.path().join("app");
    let checked = project.build(&output, &options()).unwrap();
    assert!(checked.is_ok(), "{:?}", checked.diagnostics);
    let result = Command::new(&output).output().unwrap();
    assert_eq!(result.status.code(), Some(81));
}
