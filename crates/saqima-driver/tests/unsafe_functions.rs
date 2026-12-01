//! Unsafe signatures across module interfaces.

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

fn project(source: &str) -> Project {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.keep();
    std::fs::write(
        path.join("lib.sqi"),
        r#"
        module lib;
        pub unsafe fn danger(value: i32) -> i32 { value }
        "#,
    )
    .unwrap();
    std::fs::write(path.join("main.sqi"), source).unwrap();
    Project::load(&path).unwrap()
}

#[test]
fn builds_and_runs_imported_unsafe_functions() {
    let project = project(
        r#"
        module app.main;
        import lib;

        fn main() -> i32 {
            unsafe { danger(42) }
        }
        "#,
    );
    let output = project.root.join("app");
    let checked = project.build(&output, &options()).unwrap();
    assert!(checked.is_ok(), "{:?}", checked.diagnostics);
    let result = Command::new(&output).output().unwrap();
    assert_eq!(result.status.code(), Some(42));
}

#[test]
fn rejects_imported_unsafe_call_outside_unsafe_block() {
    let project = project(
        r#"
        module app.main;
        import lib;

        fn main() -> i32 {
            danger(42)
        }
        "#,
    );
    let checked = project.check();
    assert!(!checked.is_ok(), "check unexpectedly succeeded");
    assert!(
        checked.diagnostics.iter().any(|diagnostic| {
            diagnostic.code == "SAQ1036" && diagnostic.message.contains("unsafe")
        }),
        "{:?}",
        checked.diagnostics
    );
}
