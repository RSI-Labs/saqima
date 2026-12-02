//! `saq header-import` generates Saqima bindings from ABI-safe C prototypes.

use std::process::Command;

fn saq() -> &'static str {
    env!("CARGO_BIN_EXE_saq")
}

#[test]
fn imports_header_builds_and_runs_bindings() {
    let dir = tempfile::tempdir().unwrap();
    let header = dir.path().join("libc_ffi.h");
    std::fs::write(
        &header,
        r#"
        #include <stddef.h>

        int abs(int value);
        size_t strlen(const char *text);
        int printf(const char *format, ...);
        "#,
    )
    .unwrap();
    let bindings = dir.path().join("ffi_libc.sqi");
    let output = Command::new(saq())
        .arg("header-import")
        .arg(&header)
        .arg("--output")
        .arg(&bindings)
        .arg("--module")
        .arg("ffi_libc")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let generated = std::fs::read_to_string(&bindings).unwrap();
    assert!(generated.contains("pub unsafe extern \"C\" fn abs(arg0: i32) -> i32;"));
    assert!(generated.contains("pub unsafe extern \"C\" fn strlen(arg0: String) -> usize;"));
    assert!(generated.contains("pub unsafe extern \"C\" fn printf(arg0: String, ...) -> i32;"));

    std::fs::write(
        dir.path().join("main.sqi"),
        r#"
        module app.main;
        import ffi_libc;

        fn main() -> i32 {
            let a = unsafe { abs(-42) };
            let b = unsafe { strlen("abc") };
            let c = unsafe { printf("value=%d\n", 42) };
            if a == 42 && b == 3 as usize && c == 9 { 42 } else { 1 }
        }
        "#,
    )
    .unwrap();
    let app = dir.path().join("app");
    let cache = dir.path().join("cache");
    let build = Command::new(saq())
        .arg("build")
        .arg(dir.path())
        .arg("--optimization")
        .arg("debug")
        .arg("--root")
        .arg(&cache)
        .arg("--output")
        .arg(&app)
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let run = Command::new(&app).output().unwrap();
    assert_eq!(run.status.code(), Some(42));
    assert_eq!(String::from_utf8_lossy(&run.stdout), "value=42\n");
}

#[test]
fn preprocesses_includes_macros_conditionals_and_typedefs() {
    let dir = tempfile::tempdir().unwrap();
    let include_dir = dir.path().join("include");
    std::fs::create_dir_all(&include_dir).unwrap();
    std::fs::write(
        include_dir.join("types.h"),
        r#"
        #pragma once
        #ifndef DEMO_TYPES_H
        #define DEMO_TYPES_H
        typedef int demo_int;
        typedef const char *demo_text;
        #define DEMO_API
        #endif
        "#,
    )
    .unwrap();
    let header = dir.path().join("api.h");
    std::fs::write(
        &header,
        r#"
        #include "types.h"
        #include <stddef.h>
        #if defined(DEMO_EXTRA) && DEMO_EXTRA > 0
        DEMO_API int extra(demo_int value);
        #else
        DEMO_API int base(demo_int value);
        #endif
        int use(demo_text text, size_t length);
        "#,
    )
    .unwrap();

    let output = Command::new(saq())
        .arg("header-import")
        .arg(&header)
        .arg("-I")
        .arg(&include_dir)
        .arg("-D")
        .arg("DEMO_EXTRA=1")
        .arg("--module")
        .arg("demo_ffi")
        .arg("--strict")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let generated = String::from_utf8_lossy(&output.stdout);
    assert!(generated.contains("pub unsafe extern \"C\" fn extra(arg0: i32) -> i32;"));
    assert!(!generated.contains("fn base"));
    assert!(generated.contains("pub unsafe extern \"C\" fn use(arg0: String, arg1: usize) -> i32;"));
}

#[test]
fn strict_header_import_rejects_unsupported_declarations() {
    let dir = tempfile::tempdir().unwrap();
    let header = dir.path().join("unsupported.h");
    std::fs::write(
        &header,
        r#"
        struct Point { int x; int y; };
        struct Point make_point(void);
        bool flag(bool value);
        int abs(int value);
        "#,
    )
    .unwrap();
    let permissive = Command::new(saq())
        .arg("header-import")
        .arg(&header)
        .arg("--module")
        .arg("demo_ffi")
        .output()
        .unwrap();
    assert!(
        permissive.status.success(),
        "{}",
        String::from_utf8_lossy(&permissive.stderr)
    );
    let generated = String::from_utf8_lossy(&permissive.stdout);
    assert!(generated.contains("// Skipped:"));
    assert!(generated.contains("pub unsafe extern \"C\" fn abs(arg0: i32) -> i32;"));

    let strict = Command::new(saq())
        .arg("header-import")
        .arg(&header)
        .arg("--module")
        .arg("demo_ffi")
        .arg("--strict")
        .output()
        .unwrap();
    assert!(
        !strict.status.success(),
        "strict import unexpectedly passed"
    );
    assert!(
        String::from_utf8_lossy(&strict.stderr).contains("unsupported C declarations"),
        "{}",
        String::from_utf8_lossy(&strict.stderr)
    );
}
