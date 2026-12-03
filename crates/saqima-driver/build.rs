//! Embed a compiler build identity into `CompilerFingerprint`.
//!
//! The package version does not change between local compiler edits, so caches
//! keyed only by `saqc 0.1.0` can silently reuse IR/codegen produced by a
//! different compiler.  Hash the relevant compiler sources, the workspace
//! lockfile and the active rustc identity so every distinct build advertises a
//! distinct fingerprint.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const SOURCE_DIRS: &[&str] = &[
    "crates/saqima-abi/src",
    "crates/saqima-build/src",
    "crates/saqima-codegen-llvm/src",
    "crates/saqima-codegen-llvm/runtime",
    "crates/saqima-common/src",
    "crates/saqima-driver/src",
    "crates/saqima-interface/src",
    "crates/saqima-ir/src",
    "crates/saqima-lexer/src",
    "crates/saqima-parser/src",
    "crates/saqima-query/src",
    "crates/saqima-typeck/src",
];

fn main() {
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("manifest dir"));
    let root = manifest
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
        .to_path_buf();

    let mut files = Vec::new();
    for directory in SOURCE_DIRS {
        collect_files(&root.join(directory), &mut files);
    }
    let lockfile = root.join("Cargo.lock");
    if lockfile.is_file() {
        files.push(lockfile);
    }
    files.sort();

    let mut hash = Fnv::new();
    for file in &files {
        println!("cargo:rerun-if-changed={}", file.display());
        let relative = file.strip_prefix(&root).unwrap_or(file);
        hash.write(relative.to_string_lossy().as_bytes());
        match fs::read(file) {
            Ok(bytes) => hash.write(&bytes),
            Err(error) => panic!("failed to read {}: {error}", file.display()),
        }
    }
    println!("cargo:rerun-if-changed=build.rs");

    let rustc = env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    let output = Command::new(rustc)
        .arg("-vV")
        .output()
        .expect("run rustc -vV");
    if !output.status.success() {
        panic!("rustc -vV failed");
    }
    hash.write(&output.stdout);
    println!("cargo:rustc-env=SAQIMA_BUILD_HASH={:016x}", hash.finish());
}

fn collect_files(path: &Path, files: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(path) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_files(&path, files);
        } else if path.is_file() {
            files.push(path);
        }
    }
}

struct Fnv(u64);

impl Fnv {
    const OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;

    fn new() -> Self {
        Self(Self::OFFSET)
    }

    fn write(&mut self, bytes: &[u8]) {
        for byte in bytes {
            self.0 ^= u64::from(*byte);
            self.0 = self.0.wrapping_mul(Self::PRIME);
        }
        // Domain-separate concatenated files.
        self.0 ^= 0xff;
        self.0 = self.0.wrapping_mul(Self::PRIME);
    }

    fn finish(self) -> u64 {
        self.0
    }
}
