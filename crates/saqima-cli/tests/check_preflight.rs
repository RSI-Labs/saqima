//! `saq check` includes the same LLVM lowering preflight that `saq build` uses.

use std::process::Command;

fn saq() -> &'static str {
    env!("CARGO_BIN_EXE_saq")
}

#[test]
fn check_json_reports_a_clean_codegen_preflight() {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("main.sqi");
    std::fs::write(
        &source,
        "module demo; fn main() -> i32 { let values = [1, 2, 3]; values[1] }\n",
    )
    .unwrap();
    let output = Command::new(saq())
        .arg("check")
        .arg(&source)
        .arg("--json")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        value["codegen_preflight"],
        serde_json::json!([]),
        "preflight diagnostics should be empty for a buildable program"
    );
    assert_eq!(value["diagnostics"], serde_json::json!([]));
}
