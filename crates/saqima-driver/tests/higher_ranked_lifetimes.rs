//! Higher-ranked lifetimes in imported signatures.
//!
//! `for<'a> fn(&'a i32) -> &'a i32` survives the `.smi` round-trip even though
//! the type checker erases lifetime regions before IR.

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
fn builds_and_runs_imported_higher_ranked_lifetimes() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("lib.sqi"),
        r#"
        module lib;

        pub fn identity<'a>(value: &'a i32) -> &'a i32 { value }

        pub fn apply(f: for<'a> fn(&'a i32) -> &'a i32, value: &i32) -> i32 {
            *f(value)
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
            let x = 42;
            apply(identity, &x)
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
