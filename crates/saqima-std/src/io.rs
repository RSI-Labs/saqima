//! Real `std.io` file helpers.

use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::Path;

/// Read every line from `path`, stripping trailing newlines.
pub fn read_lines(path: impl AsRef<Path>) -> std::io::Result<Vec<String>> {
    let file = fs::File::open(path)?;
    let reader = BufReader::new(file);
    reader.lines().collect()
}

/// Write `lines` to `path`, one newline-terminated line each, replacing it.
pub fn write_lines(path: impl AsRef<Path>, lines: &[impl AsRef<str>]) -> std::io::Result<()> {
    let mut file = fs::File::create(path)?;
    for line in lines {
        file.write_all(line.as_ref().as_bytes())?;
        file.write_all(b"\n")?;
    }
    file.flush()
}

/// Append `lines` to `path`.
pub fn append_lines(path: impl AsRef<Path>, lines: &[impl AsRef<str>]) -> std::io::Result<()> {
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    for line in lines {
        file.write_all(line.as_ref().as_bytes())?;
        file.write_all(b"\n")?;
    }
    file.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_reads_and_appends_lines() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("lines.txt");
        write_lines(&path, &["alpha", "beta"]).unwrap();
        assert_eq!(
            read_lines(&path).unwrap(),
            vec!["alpha".to_string(), "beta".to_string()]
        );
        append_lines(&path, &["gamma"]).unwrap();
        assert_eq!(
            read_lines(&path).unwrap(),
            vec!["alpha".to_string(), "beta".to_string(), "gamma".to_string()]
        );
    }

    #[test]
    fn missing_files_report_errors() {
        let directory = tempfile::tempdir().unwrap();
        assert!(read_lines(directory.path().join("missing.txt")).is_err());
    }
}
