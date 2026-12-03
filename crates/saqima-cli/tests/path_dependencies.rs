//! Path dependencies are resolved from `saqima.toml` by ordinary project builds.

use std::process::Command;

fn saq() -> &'static str {
    env!("CARGO_BIN_EXE_saq")
}

fn write_project(directory: &std::path::Path, version: &str) {
    std::fs::create_dir_all(directory.join("root/src")).unwrap();
    std::fs::create_dir_all(directory.join("dep/src")).unwrap();
    std::fs::write(
        directory.join("root/saqima.toml"),
        format!(
            "[package]\nname = \"root\"\nversion = \"0.1.0\"\n[dependencies]\ndep = {{ path = \"../dep\", version = \"{version}\" }}\n"
        ),
    )
    .unwrap();
    std::fs::write(
        directory.join("root/src/main.sqi"),
        "module app.main;\nimport dep.lib;\nfn main() -> i32 { helper() }\n",
    )
    .unwrap();
    std::fs::write(
        directory.join("dep/saqima.toml"),
        "[package]\nname = \"dep\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    std::fs::write(
        directory.join("dep/src/lib.sqi"),
        "module dep.lib;\npub fn helper() -> i32 { 42 }\n",
    )
    .unwrap();
}

#[test]
fn ordinary_build_resolves_path_dependencies_from_manifest() {
    let directory = tempfile::tempdir().unwrap();
    write_project(directory.path(), "^0.1");
    let output = directory.path().join("app");
    let build = Command::new(saq())
        .arg("build")
        .arg(directory.path().join("root"))
        .arg("--optimization")
        .arg("release")
        .arg("--root")
        .arg(directory.path().join("cache"))
        .arg("--output")
        .arg(&output)
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "build failed: {}",
        String::from_utf8_lossy(&build.stderr)
    );
    let run = Command::new(&output).output().unwrap();
    assert_eq!(
        run.status.code(),
        Some(42),
        "stderr: {}",
        String::from_utf8_lossy(&run.stderr)
    );
}

#[test]
fn path_dependency_version_mismatch_is_rejected() {
    let directory = tempfile::tempdir().unwrap();
    write_project(directory.path(), "^0.2");
    let build = Command::new(saq())
        .arg("build")
        .arg(directory.path().join("root"))
        .arg("--optimization")
        .arg("release")
        .arg("--root")
        .arg(directory.path().join("cache"))
        .arg("--output")
        .arg(directory.path().join("app"))
        .output()
        .unwrap();
    assert!(!build.status.success());
    let stderr = String::from_utf8_lossy(&build.stderr);
    assert!(
        stderr.contains("does not satisfy"),
        "unexpected stderr: {stderr}"
    );
}

#[test]
fn ordinary_build_uses_a_vendored_registry_dependency() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("root");
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::create_dir_all(root.join("vendor/packages/dep-1.0.0/files/src")).unwrap();
    std::fs::write(
        root.join("saqima.toml"),
        "[package]\nname = \"root\"\nversion = \"0.1.0\"\n[dependencies]\ndep = \"^1.0\"\n",
    )
    .unwrap();
    std::fs::write(
        root.join("src/main.sqi"),
        "module app.main;\nimport dep.lib;\nfn main() -> i32 { helper() }\n",
    )
    .unwrap();
    std::fs::write(
        root.join("vendor/packages/dep-1.0.0/files/src/lib.sqi"),
        "module dep.lib;\npub fn helper() -> i32 { 42 }\n",
    )
    .unwrap();
    let output = directory.path().join("app");
    let build = Command::new(saq())
        .arg("build")
        .arg(&root)
        .arg("--optimization")
        .arg("release")
        .arg("--root")
        .arg(directory.path().join("cache"))
        .arg("--output")
        .arg(&output)
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "build failed: {}",
        String::from_utf8_lossy(&build.stderr)
    );
    let run = Command::new(&output).output().unwrap();
    assert_eq!(run.status.code(), Some(42));
}
