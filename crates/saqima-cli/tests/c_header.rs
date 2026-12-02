//! `saq header` generates a C header for the FFI surface.

use std::process::Command;

fn saq() -> &'static str {
    env!("CARGO_BIN_EXE_saq")
}

fn write_program(dir: &std::path::Path) -> std::path::PathBuf {
    let path = dir.join("main.sqi");
    std::fs::write(
        &path,
        r#"
        module demo;

        #[ffi(C)]
        pub extern "C" fn add(a: i32, b: i32) -> i32 { a + b }

        #[ffi(C)]
        #[safety("callback must be a valid function pointer")]
        pub unsafe extern "C" fn apply(
            callback: fn(i32) -> i32,
            value: i32
        ) -> i32 {
            callback(value)
        }

        fn double(value: i32) -> i32 { value * 2 }

        #[ffi(C)]
        #[safety("returned callback is valid for the module lifetime")]
        pub unsafe extern "C" fn get_callback() -> fn(i32) -> i32 { double }

        #[ffi(C)]
        #[ownership(text = borrow_shared, ret = copy)]
        #[safety("text must be a valid NUL-terminated string")]
        pub extern "C" fn length(text: String) -> i32 { 0 }

        #[ffi(C)]
        unsafe extern "C" fn printf(format: String, ...) -> i32;

        fn main() -> i32 { add(40, 2) }
        "#,
    )
    .unwrap();
    path
}

#[test]
fn prints_ffi_header_to_stdout() {
    let dir = tempfile::tempdir().unwrap();
    let source = write_program(dir.path());
    let output = Command::new(saq())
        .arg("header")
        .arg(&source)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let header = String::from_utf8_lossy(&output.stdout);
    assert!(header.contains("#ifndef SAQIMA_DEMO_H"));
    assert!(header.contains("typedef int32_t (*saq_callback_0)(int32_t);"));
    assert!(header.contains("int32_t add(int32_t arg0, int32_t arg1);"));
    assert!(header.contains("int32_t apply(saq_callback_0 arg0, int32_t arg1);"));
    assert!(header.contains("saq_callback_0 get_callback(void);"));
    assert!(header.contains("int32_t length(const char * arg0);"));
    assert!(header.contains(
        "/* ownership: arg0=borrow_shared; return=copy; safety: text must be a valid NUL-terminated string */"
    ));
    assert!(header.contains("int32_t printf(const char * arg0, ...);"));
    assert!(header.contains("extern \"C\" {"));
}

#[test]
fn writes_ffi_header_to_output_file() {
    let dir = tempfile::tempdir().unwrap();
    let source = write_program(dir.path());
    let output_path = dir.path().join("demo.h");
    let output = Command::new(saq())
        .arg("header")
        .arg(&source)
        .arg("--output")
        .arg(&output_path)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let header = std::fs::read_to_string(&output_path).unwrap();
    assert!(header.contains("int32_t add(int32_t arg0, int32_t arg1);"));
    assert!(header.contains("#endif /* SAQIMA_DEMO_H */"));
}
