//! Logging and structured logging mirroring the compiled `log` tool module.

use std::time::{SystemTime, UNIX_EPOCH};

/// Log severity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Trace,
    Debug,
    Info,
    Warn,
    Error,
}

impl Level {
    pub fn rank(self) -> i32 {
        match self {
            Level::Trace => 0,
            Level::Debug => 1,
            Level::Info => 2,
            Level::Warn => 3,
            Level::Error => 4,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Level::Trace => "TRACE",
            Level::Debug => "DEBUG",
            Level::Info => "INFO",
            Level::Warn => "WARN",
            Level::Error => "ERROR",
        }
    }
}

fn timestamp() -> String {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|value| value.as_secs())
        .unwrap_or(0);
    let hour = (seconds / 3600) % 24;
    let minute = (seconds / 60) % 60;
    let second = seconds % 60;
    format!("{hour:02}:{minute:02}:{second:02}")
}

/// A logger with a minimum severity threshold.
#[derive(Debug, Clone, Copy)]
pub struct Logger {
    minimum: Level,
}

impl Logger {
    pub fn new(minimum: Level) -> Self {
        Self { minimum }
    }

    pub fn log(&self, level: Level, message: &str) {
        if level.rank() < self.minimum.rank() {
            return;
        }
        println!("[{}] {} {}", timestamp(), level.name(), message);
    }

    pub fn trace(&self, message: &str) {
        self.log(Level::Trace, message);
    }

    pub fn debug(&self, message: &str) {
        self.log(Level::Debug, message);
    }

    pub fn info(&self, message: &str) {
        self.log(Level::Info, message);
    }

    pub fn warn(&self, message: &str) {
        self.log(Level::Warn, message);
    }

    pub fn error(&self, message: &str) {
        self.log(Level::Error, message);
    }

    /// Emit a structured `LEVEL key=value` record.
    pub fn structured(&self, level: Level, key: &str, value: &str) {
        if level.rank() < self.minimum.rank() {
            return;
        }
        println!("{} {}={}", level.name(), key, value);
    }
}

pub fn info(message: &str) {
    Logger::new(Level::Info).info(message);
}

pub fn warn(message: &str) {
    Logger::new(Level::Info).warn(message);
}

pub fn error(message: &str) {
    Logger::new(Level::Info).error(message);
}

pub fn debug(message: &str) {
    Logger::new(Level::Info).debug(message);
}

pub fn info_kv(key: &str, value: &str) {
    Logger::new(Level::Info).structured(Level::Info, key, value);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_order_and_filter() {
        assert!(Level::Info.rank() > Level::Debug.rank());
        assert!(Level::Error.rank() > Level::Warn.rank());
        assert_eq!(Level::Info.name(), "INFO");
        let logger = Logger::new(Level::Warn);
        logger.debug("hidden");
        logger.warn("visible");
        logger.structured(Level::Info, "hidden", "yes");
    }
}

pub fn level_name(level: Level) -> &'static str {
    match level {
        Level::Trace => "TRACE",
        Level::Debug => "DEBUG",
        Level::Info => "INFO",
        Level::Warn => "WARN",
        Level::Error => "ERROR",
    }
}

pub fn level_rank(level: Level) -> i32 {
    level.rank()
}
