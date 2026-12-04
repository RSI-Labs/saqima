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

#[test]
fn ordinary_build_resolves_manifest_dependencies_from_a_registry_url() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("root");
    std::fs::create_dir_all(root.join("src")).unwrap();

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let source = format!("registry+http://{address}");
    let index = saqima_package::RegistryIndex {
        packages: vec![saqima_package::RegistryPackage {
            name: "dep".to_string(),
            version: "1.0.0".to_string(),
            source: source.clone(),
            checksum: Some("dep-1".to_string()),
            source_hash: None,
            interface_hash: None,
            dependencies: BTreeMap::new(),
            source_files: BTreeMap::new(),
            artifacts: Vec::new(),
            signature: None,
        }],
    };
    let package = saqima_package::RegistryPackage {
        name: "dep".to_string(),
        version: "1.0.0".to_string(),
        source,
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
    let index_body = serde_json::to_vec(&index).unwrap();
    let package_body = serde_json::to_vec(&package).unwrap();
    let server = std::thread::spawn(move || {
        for _ in 0..2 {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0u8; 4096];
            let read = stream.read(&mut request).unwrap_or(0);
            let request = String::from_utf8_lossy(&request[..read]);
            let body = if request.starts_with("GET /v1/index ") {
                &index_body
            } else if request.starts_with("GET /v1/packages/dep/1.0.0 ") {
                &package_body
            } else {
                panic!("unexpected request: {request}");
            };
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .unwrap();
            stream.write_all(body).unwrap();
        }
    });

    std::fs::write(
        root.join("saqima.toml"),
        format!(
            "[package]\nname = \"root\"\nversion = \"0.1.0\"\n[build]\nregistry_url = \"http://{address}\"\n[dependencies]\ndep = \"^1.0\"\n"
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
    server.join().unwrap();
    assert!(root.join(".saqima/registry/dep-1.0.0/.complete").is_file());
}

#[test]
fn ordinary_build_resolves_transitive_registry_dependencies() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("root");
    std::fs::create_dir_all(root.join("src")).unwrap();

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let source = format!("registry+http://{address}");
    let make_package =
        |name: &str,
         version: &str,
         dependencies: BTreeMap<String, String>,
         files: BTreeMap<String, String>| saqima_package::RegistryPackage {
            name: name.to_string(),
            version: version.to_string(),
            source: source.clone(),
            checksum: Some(format!("{name}-{version}")),
            source_hash: None,
            interface_hash: None,
            dependencies,
            source_files: files,
            artifacts: Vec::new(),
            signature: None,
        };
    let dep = make_package(
        "dep",
        "1.0.0",
        BTreeMap::from([("subdep".to_string(), "^1.0".to_string())]),
        BTreeMap::from([(
            "src/lib.sqi".to_string(),
            "module dep.lib;\nimport subdep.util;\npub fn helper() -> i32 { util() + 1 }\n"
                .to_string(),
        )]),
    );
    let subdep = make_package(
        "subdep",
        "1.0.0",
        BTreeMap::new(),
        BTreeMap::from([(
            "src/lib.sqi".to_string(),
            "module subdep.util;\npub fn util() -> i32 { 41 }\n".to_string(),
        )]),
    );
    let index = saqima_package::RegistryIndex {
        packages: vec![dep.clone(), subdep.clone()],
    };
    let index_body = serde_json::to_vec(&index).unwrap();
    let dep_body = serde_json::to_vec(&dep).unwrap();
    let subdep_body = serde_json::to_vec(&subdep).unwrap();
    let server = std::thread::spawn(move || {
        let mut served = 0;
        while served < 3 {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0u8; 4096];
            let read = stream.read(&mut request).unwrap_or(0);
            let request = String::from_utf8_lossy(&request[..read]);
            let body = if request.starts_with("GET /v1/index ") {
                &index_body
            } else if request.starts_with("GET /v1/packages/dep/1.0.0 ") {
                &dep_body
            } else if request.starts_with("GET /v1/packages/subdep/1.0.0 ") {
                &subdep_body
            } else {
                panic!("unexpected request: {request}");
            };
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .unwrap();
            stream.write_all(body).unwrap();
            served += 1;
        }
    });

    std::fs::write(
        root.join("saqima.toml"),
        format!(
            "[package]\nname = \"root\"\nversion = \"0.1.0\"\n[build]\nregistry_url = \"http://{address}\"\n[dependencies]\ndep = \"^1.0\"\n"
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
    server.join().unwrap();
    assert!(root.join(".saqima/registry/dep-1.0.0/.complete").is_file());
    assert!(root
        .join(".saqima/registry/subdep-1.0.0/.complete")
        .is_file());
}

#[test]
fn ordinary_build_resolves_registry_and_path_dependencies_together() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("root");
    let local = directory.path().join("local");
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::create_dir_all(local.join("src")).unwrap();
    std::fs::write(
        local.join("saqima.toml"),
        "[package]\nname = \"local\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    std::fs::write(
        local.join("src/lib.sqi"),
        "module local.util;\npub fn local_value() -> i32 { 2 }\n",
    )
    .unwrap();

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let source = format!("registry+http://{address}");
    let package = saqima_package::RegistryPackage {
        name: "dep".to_string(),
        version: "1.0.0".to_string(),
        source: source.clone(),
        checksum: Some("dep-1".to_string()),
        source_hash: None,
        interface_hash: None,
        dependencies: BTreeMap::new(),
        source_files: BTreeMap::from([(
            "src/lib.sqi".to_string(),
            "module dep.lib;\npub fn helper() -> i32 { 40 }\n".to_string(),
        )]),
        artifacts: Vec::new(),
        signature: None,
    };
    let index = saqima_package::RegistryIndex {
        packages: vec![package.clone()],
    };
    let index_body = serde_json::to_vec(&index).unwrap();
    let package_body = serde_json::to_vec(&package).unwrap();
    let server = std::thread::spawn(move || {
        let mut served = 0;
        while served < 2 {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0u8; 4096];
            let read = stream.read(&mut request).unwrap_or(0);
            let request = String::from_utf8_lossy(&request[..read]);
            let body = if request.starts_with("GET /v1/index ") {
                &index_body
            } else if request.starts_with("GET /v1/packages/dep/1.0.0 ") {
                &package_body
            } else {
                panic!("unexpected request: {request}");
            };
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .unwrap();
            stream.write_all(body).unwrap();
            served += 1;
        }
    });

    std::fs::write(
        root.join("saqima.toml"),
        format!(
            "[package]\nname = \"root\"\nversion = \"0.1.0\"\n[build]\nregistry_url = \"http://{address}\"\n[dependencies]\ndep = \"^1.0\"\nlocal = {{ path = \"../local\", version = \"^0.1\" }}\n"
        ),
    )
    .unwrap();
    std::fs::write(
        root.join("src/main.sqi"),
        "module app.main;\nimport dep.lib;\nimport local.util;\nfn main() -> i32 { helper() + local_value() }\n",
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
    server.join().unwrap();
    assert!(root.join(".saqima/registry/dep-1.0.0/.complete").is_file());
}
