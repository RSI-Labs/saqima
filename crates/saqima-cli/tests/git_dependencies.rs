//! Git dependencies are cloned from an ordinary project manifest.

use std::process::Command;

fn saq() -> &'static str {
    env!("CARGO_BIN_EXE_saq")
}

fn git(repository: &std::path::Path, args: &[&str]) {
    let output = Command::new("git")
        .arg("-C")
        .arg(repository)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn ordinary_build_clones_and_builds_a_git_dependency() {
    let directory = tempfile::tempdir().unwrap();
    let repository = directory.path().join("dep-repo");
    std::fs::create_dir_all(repository.join("src")).unwrap();
    std::fs::write(
        repository.join("saqima.toml"),
        "[package]\nname = \"dep\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    std::fs::write(
        repository.join("src/lib.sqi"),
        "module dep.lib;\npub fn helper() -> i32 { 42 }\n",
    )
    .unwrap();
    git(&repository, &["init", "--quiet"]);
    git(&repository, &["config", "user.email", "ci@example.invalid"]);
    git(&repository, &["config", "user.name", "CI"]);
    git(&repository, &["add", "."]);
    git(&repository, &["commit", "--quiet", "-m", "initial"]);

    let root = directory.path().join("root");
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(
        root.join("saqima.toml"),
        format!(
            "[package]\nname = \"root\"\nversion = \"0.1.0\"\n[dependencies]\ndep = {{ git = \"file://{}\", version = \"^0.1\" }}\n",
            repository.display()
        ),
    )
    .unwrap();
    std::fs::write(
        root.join("src/main.sqi"),
        "module app.main;\nimport dep.lib;\nfn main() -> i32 { helper() }\n",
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
    assert!(
        root.join(".saqima/git").is_dir(),
        "git checkout cache was not created"
    );
}
