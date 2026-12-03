//! Ordinary builds fetch registry packages named by `saqima.lock`.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::process::Command;

fn saq() -> &'static str {
    env!("CARGO_BIN_EXE_saq")
}

#[test]
fn ordinary_build_fetches_a_locked_registry_dependency() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("root");
    std::fs::create_dir_all(root.join("src")).unwrap();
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

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let package = saqima_package::RegistryPackage {
        name: "dep".to_string(),
        version: "1.0.0".to_string(),
        source: format!("registry+http://{address}"),
        checksum: Some("dep-1".to_string()),
        source_hash: None,
        interface_hash: None,
        dependencies: BTreeMap::new(),
        source_files: BTreeMap::from([(
            "src/lib.sqi".to_string(),
            "module dep.lib;\npub fn helper() -> i32 { 42 }\n".to_string(),
        )]),
        artifacts: Vec::new(),
        signature: None,
    };
    let body = serde_json::to_vec(&package).unwrap();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = [0u8; 4096];
        let read = stream.read(&mut request).unwrap_or(0);
        let request = String::from_utf8_lossy(&request[..read]);
        assert!(
            request.starts_with("GET /v1/packages/dep/1.0.0 "),
            "unexpected request: {request}"
        );
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .unwrap();
        stream.write_all(&body).unwrap();
    });

    let lockfile = saqima_package::Lockfile {
        version: 1,
        packages: vec![saqima_package::LockedPackage {
            name: "dep".to_string(),
            version: "1.0.0".to_string(),
            source: format!("registry+http://{address}"),
            checksum: Some("dep-1".to_string()),
            source_hash: None,
            interface_hash: None,
            dependencies: BTreeMap::new(),
            publisher_public_key: None,
        }],
    };
    std::fs::write(root.join("saqima.lock"), lockfile.to_toml().unwrap()).unwrap();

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
    server.join().unwrap();
    assert!(root.join(".saqima/registry/dep-1.0.0/.complete").is_file());
}
