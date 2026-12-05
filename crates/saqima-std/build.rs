use std::path::Path;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    for directory in [
        "/opt/homebrew/opt/zstd/lib",
        "/opt/homebrew/lib",
        "/usr/local/lib",
        "/usr/lib",
    ] {
        if Path::new(directory).is_dir() {
            println!("cargo:rustc-link-search=native={directory}");
        }
    }
    println!("cargo:rustc-link-lib=zstd");
}
