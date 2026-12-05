//! Filesystem and path helpers mirroring the compiled `fs` module.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

/// Metadata for one filesystem entry.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Metadata {
    pub size: i64,
    pub modified_ns: i64,
    pub is_file: bool,
    pub is_dir: bool,
}

pub fn fs_read_to_string(path: impl AsRef<Path>) -> std::io::Result<String> {
    fs::read_to_string(path)
}

pub fn fs_write_string(path: impl AsRef<Path>, contents: &str) -> std::io::Result<()> {
    fs::write(path, contents)
}

pub fn fs_mkdir(path: impl AsRef<Path>, recursive: bool) -> std::io::Result<()> {
    if recursive {
        fs::create_dir_all(path)
    } else {
        fs::create_dir(path)
    }
}

pub fn fs_remove_dir(path: impl AsRef<Path>, recursive: bool) -> std::io::Result<()> {
    if recursive {
        fs::remove_dir_all(path)
    } else {
        fs::remove_dir(path)
    }
}

pub fn fs_rename(from: impl AsRef<Path>, to: impl AsRef<Path>) -> std::io::Result<()> {
    fs::rename(from, to)
}

pub fn fs_copy(from: impl AsRef<Path>, to: impl AsRef<Path>) -> std::io::Result<u64> {
    fs::copy(from, to)
}

pub fn fs_remove(path: impl AsRef<Path>) -> std::io::Result<()> {
    fs::remove_file(path)
}

pub fn fs_exists(path: impl AsRef<Path>) -> bool {
    path.as_ref().exists()
}

pub fn fs_is_file(path: impl AsRef<Path>) -> bool {
    path.as_ref().is_file()
}

pub fn fs_is_dir(path: impl AsRef<Path>) -> bool {
    path.as_ref().is_dir()
}

pub fn fs_size(path: impl AsRef<Path>) -> Option<u64> {
    fs::metadata(path).ok().map(|metadata| metadata.len())
}

pub fn fs_modified_ns(path: impl AsRef<Path>) -> Option<i64> {
    let modified = fs::metadata(path).ok()?.modified().ok()?;
    let duration = modified.duration_since(UNIX_EPOCH).ok()?;
    Some(duration.as_nanos().min(i64::MAX as u128) as i64)
}

pub fn fs_cwd() -> std::io::Result<PathBuf> {
    std::env::current_dir()
}

pub fn fs_chdir(path: impl AsRef<Path>) -> std::io::Result<()> {
    std::env::set_current_dir(path)
}

pub fn fs_list_dir(path: impl AsRef<Path>) -> std::io::Result<Vec<String>> {
    let mut names = Vec::new();
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        names.push(entry.file_name().to_string_lossy().into_owned());
    }
    names.sort();
    Ok(names)
}

pub fn fs_metadata(path: impl AsRef<Path>) -> Metadata {
    match fs::metadata(path) {
        Ok(metadata) => Metadata {
            size: metadata.len().min(i64::MAX as u64) as i64,
            modified_ns: metadata
                .modified()
                .ok()
                .and_then(|value| value.duration_since(UNIX_EPOCH).ok())
                .map(|value| value.as_nanos().min(i64::MAX as u128) as i64)
                .unwrap_or(-1),
            is_file: metadata.is_file(),
            is_dir: metadata.is_dir(),
        },
        Err(_) => Metadata {
            size: -1,
            modified_ns: -1,
            is_file: false,
            is_dir: false,
        },
    }
}

pub fn path_join(base: &str, name: &str) -> PathBuf {
    if base.is_empty() {
        PathBuf::from(name)
    } else {
        Path::new(base).join(name)
    }
}

pub fn path_file_name(path: &str) -> Option<&str> {
    Path::new(path).file_name().and_then(|value| value.to_str())
}

pub fn path_extension(path: &str) -> Option<&str> {
    Path::new(path).extension().and_then(|value| value.to_str())
}

pub fn path_parent(path: &str) -> Option<&str> {
    Path::new(path).parent().and_then(|value| value.to_str())
}

pub fn path_is_absolute(path: &str) -> bool {
    Path::new(path).is_absolute()
}

pub fn fs_exists_path(path: impl AsRef<Path>) -> bool {
    fs_exists(path)
}
pub fn fs_remove_path(path: impl AsRef<Path>) -> std::io::Result<()> {
    fs_remove(path)
}
pub fn fs_list_count(path: impl AsRef<Path>) -> std::io::Result<usize> {
    Ok(fs_list_dir(path)?.len())
}
pub fn path_take_components(path: &str, count: usize) -> String {
    let mut out = std::path::PathBuf::new();
    for component in std::path::Path::new(path).components().take(count) {
        out.push(component.as_os_str());
    }
    out.to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_and_directories_round_trip() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let nested = root.join("nested");
        fs_mkdir(&nested, true).unwrap();
        let file = nested.join("hello.txt");
        fs_write_string(&file, "hello fs").unwrap();
        assert!(fs_exists(&file));
        assert!(fs_is_file(&file));
        assert_eq!(fs_read_to_string(&file).unwrap(), "hello fs");
        let metadata = fs_metadata(&file);
        assert!(metadata.is_file);
        assert!(!metadata.is_dir);
        assert_eq!(metadata.size, 8);
        assert!(metadata.modified_ns > 0);

        let copy = nested.join("copy.txt");
        fs_copy(&file, &copy).unwrap();
        assert_eq!(fs_read_to_string(&copy).unwrap(), "hello fs");
        let renamed = nested.join("renamed.txt");
        fs_rename(&copy, &renamed).unwrap();
        assert!(!fs_exists(&copy));
        assert!(fs_exists(&renamed));
        assert_eq!(fs_list_dir(&nested).unwrap().len(), 2);
        fs_remove_dir(&nested, true).unwrap();
        assert!(!fs_exists(&nested));
    }

    #[test]
    fn path_helpers_expose_components() {
        assert_eq!(path_file_name("/a/b/c.txt"), Some("c.txt"));
        assert_eq!(path_extension("/a/b/c.txt"), Some("txt"));
        assert_eq!(path_parent("/a/b/c.txt"), Some("/a/b"));
        assert!(path_is_absolute("/a/b"));
        assert!(!path_is_absolute("a/b"));
        assert_eq!(path_join("/a/b", "c.txt"), PathBuf::from("/a/b/c.txt"));
    }
}
