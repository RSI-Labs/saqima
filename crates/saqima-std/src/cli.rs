//! Command-line argument parsing and interactive terminal helpers mirroring
//! the compiled `cli` tool module.

use std::io::{self, Write};

/// Snapshot of the process argument vector.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Args {
    values: Vec<String>,
}

impl Args {
    /// Read `std::env::args`.
    pub fn new() -> Self {
        Self {
            values: std::env::args().collect(),
        }
    }

    /// Build from an explicit argument vector.
    pub fn from_values(values: impl IntoIterator<Item = String>) -> Self {
        Self {
            values: values.into_iter().collect(),
        }
    }

    pub fn len(&self) -> usize {
        self.values.len()
    }

    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    pub fn program(&self) -> &str {
        self.values.first().map(String::as_str).unwrap_or("")
    }

    pub fn get(&self, index: usize) -> Option<&str> {
        self.values.get(index).map(String::as_str)
    }

    pub fn has_flag(&self, flag: &str) -> bool {
        self.values.iter().skip(1).any(|value| value == flag)
    }

    pub fn value_of(&self, flag: &str) -> Option<&str> {
        self.values
            .iter()
            .enumerate()
            .skip(1)
            .find(|(_, value)| value.as_str() == flag)
            .and_then(|(index, _)| self.values.get(index + 1))
            .map(String::as_str)
    }

    pub fn positional_count(&self) -> usize {
        self.values
            .iter()
            .skip(1)
            .filter(|value| !value.starts_with('-'))
            .count()
    }

    pub fn positional(&self, position: usize) -> Option<&str> {
        self.values
            .iter()
            .skip(1)
            .filter(|value| !value.starts_with('-'))
            .nth(position)
            .map(String::as_str)
    }

    pub fn usage(&self, summary: &str) {
        println!("{} {}", self.program(), summary);
    }
}

/// Write a prompt and read one line from stdin.
pub fn prompt(message: &str) -> String {
    print!("{message}");
    let _ = io::stdout().flush();
    let mut line = String::new();
    let _ = io::stdin().read_line(&mut line);
    line.trim_end_matches(['\n', '\r']).to_string()
}

/// Ask a yes/no question. Accepts `y`, `yes`, `true` and `1`.
pub fn confirm(message: &str) -> bool {
    let answer = prompt(&format!("{message} [y/N] ")).to_lowercase();
    matches!(answer.as_str(), "y" | "yes" | "true" | "1")
}

/// Print a simple progress bar.
pub fn progress(current: i32, total: i32, width: i32) {
    if total <= 0 || width <= 0 {
        return;
    }
    let clamped = current.clamp(0, total);
    let filled = (clamped * width / total) as usize;
    let empty = width as usize - filled;
    println!("[{}{}]", "#".repeat(filled), "-".repeat(empty));
}

/// Print a numbered menu and read a zero-based selection.
pub fn select(message: &str, options: i32) -> i32 {
    println!("{message}");
    for index in 0..options {
        println!("{index}) {index}");
    }
    prompt("> ")
        .parse::<i32>()
        .ok()
        .filter(|value| *value >= 0 && *value < options)
        .unwrap_or(-1)
}

/// Print a line to stdout.
pub fn say(message: &str) {
    println!("{message}");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_and_progress_work() {
        let args = Args::from_values([
            "app".to_string(),
            "--verbose".to_string(),
            "--output".to_string(),
            "out".to_string(),
            "input".to_string(),
        ]);
        assert_eq!(args.len(), 5);
        assert_eq!(args.program(), "app");
        assert!(args.has_flag("--verbose"));
        assert_eq!(args.value_of("--output"), Some("out"));
        assert_eq!(args.positional_count(), 2);
        assert_eq!(args.positional(0), Some("out"));
        assert_eq!(args.positional(1), Some("input"));
        progress(1, 2, 10);
        say("ready");
    }
}
