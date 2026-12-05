//! Sanitizer gate for generated executables.
//!
//! `saq build --emit-ir` leaves the emitted IR and runtime C next to the
//! executable. Re-link them with clang's sanitizers and run the result. UBSan
//! runs on every Unix host; ASan is additionally enabled on Linux, where the
//! runtime is reliable in CI. macOS's ASan runtime currently deadlocks during
//! initialization for this custom `main` wrapper, so the macOS gate uses UBSan.

use std::process::Command;

fn saq() -> &'static str {
    env!("CARGO_BIN_EXE_saq")
}

#[cfg(unix)]
#[test]
fn generated_program_runs_under_ubsan_and_asan_where_supported() {
    let clang = std::env::var_os("CLANG").unwrap_or_else(|| "clang".into());
    if Command::new(&clang).arg("--version").output().is_err() {
        eprintln!("skipping sanitizer gate: clang not available");
        return;
    }

    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("main.sqi");
    std::fs::write(
        &source,
        r#"
        module demo;
        fn main() -> i32 {
            let a = box_new(40);
            let b = box_new(2);
            let value = box_get(&a) + box_get(&b);
            let values = [1, 2, 3];
            value + values[1] - 2
        }
        "#,
    )
    .unwrap();
    let executable = directory.path().join("app");
    let build = Command::new(saq())
        .arg("build")
        .arg(&source)
        .arg("--optimization")
        .arg("debug")
        .arg("--root")
        .arg(directory.path().join("cache"))
        .arg("--output")
        .arg(&executable)
        .arg("--emit-ir")
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "build failed: {}",
        String::from_utf8_lossy(&build.stderr)
    );

    let ir = executable.with_extension("ll");
    let multishot = executable.with_extension("multishot.c");
    let tasks = executable.with_extension("tasks.c");
    let stdlib = executable.with_extension("stdlib.c");
    assert!(ir.is_file(), "missing emitted IR: {}", ir.display());
    assert!(tasks.is_file(), "missing runtime C: {}", tasks.display());
    assert!(
        stdlib.is_file(),
        "missing stdlib runtime C: {}",
        stdlib.display()
    );

    let sanitized = directory.path().join("app-sanitized");
    let mut command = Command::new(&clang);
    command
        .arg("-fsanitize=undefined")
        .arg("-fno-omit-frame-pointer")
        .arg("-g")
        .arg("-O1");
    for directory in [
        "/opt/homebrew/opt/zstd/include",
        "/opt/homebrew/opt/openssl@3/include",
        "/opt/homebrew/include",
        "/usr/local/include",
        "/usr/include",
    ] {
        if std::path::Path::new(directory).is_dir() {
            command.arg(format!("-I{directory}"));
        }
    }
    command
        .arg("-x")
        .arg("ir")
        .arg(&ir)
        .arg("-x")
        .arg("c")
        .arg(&multishot)
        .arg(&tasks)
        .arg(&stdlib)
        .arg("-o")
        .arg(&sanitized)
        .arg("-pthread")
        .arg("-Wno-override-module");
    for directory in [
        "/opt/homebrew/opt/zstd/lib",
        "/opt/homebrew/opt/openssl@3/lib",
        "/opt/homebrew/lib",
        "/usr/local/lib",
        "/usr/lib",
    ] {
        if std::path::Path::new(directory).is_dir() {
            command.arg(format!("-L{directory}"));
        }
    }
    command
        .arg("-lzstd")
        .arg("-lz")
        .arg("-lcrypto")
        .arg("-lcurl");
    if cfg!(target_os = "linux") {
        command.arg("-fsanitize=address,undefined");
    }
    let link = command.output().unwrap();
    assert!(
        link.status.success(),
        "sanitizer link failed: {}",
        String::from_utf8_lossy(&link.stderr)
    );

    let run = Command::new(&sanitized)
        .env("ASAN_OPTIONS", "detect_leaks=0")
        .env("UBSAN_OPTIONS", "halt_on_error=1")
        .output()
        .unwrap();
    assert_eq!(
        run.status.code(),
        Some(42),
        "stderr: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert!(
        !stderr.contains("runtime error:")
            && !stderr.contains("AddressSanitizer")
            && !stderr.contains("UndefinedBehaviorSanitizer"),
        "sanitizer reported an error: {stderr}"
    );
}
