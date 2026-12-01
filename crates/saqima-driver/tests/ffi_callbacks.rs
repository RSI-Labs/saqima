//! C callback/function-pointer FFI across modules.
//!
//! A function value exported by one module is passed to the C `atexit`
//! callback registration and invoked by libc when the process exits.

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
fn builds_and_runs_cross_module_c_callbacks() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("lib.sqi"),
        r#"
        module lib;

        pub fn done() {
            println_str("callback");
        }
        "#,
    )
    .unwrap();
    std::fs::write(
        dir.path().join("main.sqi"),
        r#"
        module app.main;
        import lib;

        #[ffi(C)]
        unsafe extern "C" fn atexit(callback: fn()) -> i32;

        fn main() -> i32 {
            let _ = unsafe { atexit(done) };
            0
        }
        "#,
    )
    .unwrap();
    let project = Project::load(dir.path()).unwrap();
    let output = dir.path().join("app");
    let checked = project.build(&output, &options()).unwrap();
    assert!(checked.is_ok(), "{:?}", checked.diagnostics);
    let result = Command::new(&output).output().unwrap();
    assert_eq!(result.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&result.stdout), "callback\n");
}
