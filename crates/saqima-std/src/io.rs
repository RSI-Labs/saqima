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

/// A line reader.
pub trait Reader {
    fn read_line(&mut self) -> std::io::Result<Option<String>>;
}

/// A line writer.
pub trait Writer {
    fn write_line(&mut self, line: &str) -> std::io::Result<()>;
    fn flush(&mut self) -> std::io::Result<()>;
}

/// A buffered line reader over any `BufRead`.
pub struct LineReader<R> {
    inner: R,
}

impl<R: BufRead> LineReader<R> {
    pub fn new(inner: R) -> Self {
        Self { inner }
    }
}

impl<R: BufRead> Reader for LineReader<R> {
    fn read_line(&mut self) -> std::io::Result<Option<String>> {
        let mut line = String::new();
        if self.inner.read_line(&mut line)? == 0 {
            return Ok(None);
        }
        while line.ends_with('\n') || line.ends_with('\r') {
            line.pop();
        }
        Ok(Some(line))
    }
}

/// A buffered line writer over any `Write`.
pub struct LineWriter<W> {
    inner: W,
}

impl<W: Write> LineWriter<W> {
    pub fn new(inner: W) -> Self {
        Self { inner }
    }
}

impl<W: Write> Writer for LineWriter<W> {
    fn write_line(&mut self, line: &str) -> std::io::Result<()> {
        self.inner.write_all(line.as_bytes())?;
        self.inner.write_all(b"\n")
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

/// An in-memory line buffer.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Buffer {
    lines: Vec<String>,
}

impl Buffer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, line: impl Into<String>) {
        self.lines.push(line.into());
    }

    pub fn len(&self) -> usize {
        self.lines.len()
    }

    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    pub fn get(&self, index: usize) -> Option<&str> {
        self.lines.get(index).map(String::as_str)
    }

    pub fn lines(&self) -> impl Iterator<Item = &str> {
        self.lines.iter().map(String::as_str)
    }

    pub fn clear(&mut self) {
        self.lines.clear();
    }
}

impl Reader for Buffer {
    fn read_line(&mut self) -> std::io::Result<Option<String>> {
        if self.lines.is_empty() {
            Ok(None)
        } else {
            Ok(Some(self.lines.remove(0)))
        }
    }
}

impl Writer for Buffer {
    fn write_line(&mut self, line: &str) -> std::io::Result<()> {
        self.lines.push(line.to_string());
        Ok(())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Write one line to stdout.
pub fn stdout_write_line(line: &str) -> std::io::Result<()> {
    use std::io::Write as _;
    let mut stdout = std::io::stdout().lock();
    stdout.write_all(line.as_bytes())?;
    stdout.write_all(b"\n")?;
    stdout.flush()
}

/// Write one line to stderr.
pub fn stderr_write_line(line: &str) -> std::io::Result<()> {
    use std::io::Write as _;
    let mut stderr = std::io::stderr().lock();
    stderr.write_all(line.as_bytes())?;
    stderr.write_all(b"\n")?;
    stderr.flush()
}

/// Read one line from stdin, without the trailing newline.
pub fn stdin_read_line() -> std::io::Result<Option<String>> {
    let mut line = String::new();
    if std::io::stdin().read_line(&mut line)? == 0 {
        return Ok(None);
    }
    while line.ends_with('\n') || line.ends_with('\r') {
        line.pop();
    }
    Ok(Some(line))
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

    #[test]
    fn buffers_implement_reader_and_writer() {
        let mut buffer = Buffer::new();
        Writer::write_line(&mut buffer, "alpha").unwrap();
        Writer::write_line(&mut buffer, "beta").unwrap();
        assert_eq!(buffer.len(), 2);
        assert_eq!(
            Reader::read_line(&mut buffer).unwrap(),
            Some("alpha".into())
        );
        assert_eq!(Reader::read_line(&mut buffer).unwrap(), Some("beta".into()));
        assert_eq!(Reader::read_line(&mut buffer).unwrap(), None);
        assert!(buffer.is_empty());
    }
}
