//! Public variadic C declarations across module interfaces.
//!
//! The `.smi` signature string carries `extern "C"`, `unsafe` and `...`; the
//! driver reconstructs an FFI variadic `FnSig` bound to the raw C symbol.

use std::process::Command;

use saqima_codegen_llvm::{CodegenOptions, OptLevel};
use saqima_driver::Project;
use saqima_interface::InterfaceItem;

fn options() -> CodegenOptions {
    CodegenOptions {
        opt_level: OptLevel::O0,
        debug_info: false,
        target: "host".to_string(),
        ..CodegenOptions::default()
    }
}

fn project(main: &str) -> (tempfile::TempDir, Project) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("lib.sqi"),
        r#"
        module lib;

        #[ffi(C)]
        pub unsafe extern "C" fn printf(format: String, ...) -> i32;
        "#,
    )
    .unwrap();
    std::fs::write(dir.path().join("main.sqi"), main).unwrap();
    let project = Project::load(dir.path()).unwrap();
    (dir, project)
}

#[test]
fn builds_and_runs_imported_public_variadic_ffi() {
    let (dir, project) = project(
        r#"
        module app.main;
        import lib;

        fn main() -> i32 {
            let written = unsafe { printf("value=%d\n", 42) };
            if written == 9 { 42 } else { 1 }
        }
        "#,
    );
    let output = dir.path().join("app");
    let checked = project.build(&output, &options()).unwrap();
    assert!(checked.is_ok(), "{:?}", checked.diagnostics);
    let result = Command::new(&output).output().unwrap();
    assert_eq!(result.status.code(), Some(42));
    assert_eq!(String::from_utf8_lossy(&result.stdout), "value=42\n");
}

#[test]
fn exports_variadic_signature_in_smi() {
    let (_dir, project) = project(
        r#"
        module app.main;
        import lib;
        fn main() -> i32 { 0 }
        "#,
    );
    let checked = project.check();
    assert!(checked.is_ok(), "{:?}", checked.diagnostics);
    let lib = checked.module("lib").expect("lib module");
    let signature = lib
        .interface
        .items
        .iter()
        .find_map(|item| match item {
            InterfaceItem::Function {
                name, signature, ..
            } if name == "printf" => Some(signature.clone()),
            _ => None,
        })
        .expect("printf signature");
    assert_eq!(
        signature,
        "unsafe extern \"C\" fn printf(format: String, ...) -> i32"
    );
}

#[test]
fn rejects_non_c_safe_variadic_argument_across_modules() {
    let (_dir, project) = project(
        r#"
        module app.main;
        import lib;

        fn main() -> i32 {
            let _ = unsafe { printf("x", true) };
            0
        }
        "#,
    );
    let checked = project.check();
    assert!(!checked.is_ok(), "check unexpectedly succeeded");
    assert!(
        checked
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "SAQ1029"
                && diagnostic.message.contains("non-C-ABI-safe")),
        "{:?}",
        checked.diagnostics
    );
}
