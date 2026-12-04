//! Debugging, backtraces and lightweight profiling mirroring the compiled
//! `debug` tool module.

use std::time::Instant;

/// Capture a native backtrace.
pub fn backtrace() -> String {
    std::backtrace::Backtrace::force_capture().to_string()
}

/// Trap into the debugger (SIGTRAP) on Unix.
pub fn breakpoint() {
    #[cfg(unix)]
    unsafe {
        libc::raise(libc::SIGTRAP);
    }
}

/// Print a backtrace followed by `message`.
pub fn dump_backtrace(message: &str) {
    println!("{message}");
    print!("{}", backtrace());
}

pub fn dump_i32(label: &str, value: i32) {
    println!("{label}: {value}");
}

pub fn dump_bool(label: &str, value: bool) {
    println!("{label}: {value}");
}

pub fn dump_str(label: &str, value: &str) {
    println!("{label}: {value}");
}

pub fn assert_debug(condition: bool, message: &str) {
    if !condition {
        println!("{message}");
        panic!("debug assertion failed");
    }
}

/// A named timing span.
#[derive(Debug)]
pub struct Span {
    label: String,
    start: Instant,
}

impl Span {
    pub fn start(label: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            start: Instant::now(),
        }
    }

    pub fn elapsed_ns(&self) -> i64 {
        self.start.elapsed().as_nanos().min(i64::MAX as u128) as i64
    }

    pub fn elapsed_ms(&self) -> i64 {
        self.elapsed_ns() / 1_000_000
    }

    pub fn finish(self) -> String {
        format!("{}: {}ms", self.label, self.elapsed_ms())
    }

    pub fn report(self) {
        println!("{}", self.finish());
    }
}

/// Run `f` once and report how long it took.
pub fn profile(label: impl Into<String>, f: impl FnOnce() -> i32) -> i32 {
    let span = Span::start(label);
    let result = f();
    span.report();
    result
}

/// A monotonic stopwatch.
#[derive(Debug, Clone, Copy)]
pub struct Stopwatch {
    start: Instant,
}

impl Stopwatch {
    pub fn start() -> Self {
        Self {
            start: Instant::now(),
        }
    }

    pub fn elapsed_ns(&self) -> i64 {
        self.start.elapsed().as_nanos().min(i64::MAX as u128) as i64
    }

    pub fn elapsed_ms(&self) -> i64 {
        self.elapsed_ns() / 1_000_000
    }

    pub fn reset(&mut self) {
        self.start = Instant::now();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spans_and_stopwatches_measure_time() {
        let frames = backtrace();
        assert!(!frames.is_empty());
        let mut stopwatch = Stopwatch::start();
        std::thread::sleep(std::time::Duration::from_millis(5));
        assert!(stopwatch.elapsed_ms() >= 3);
        stopwatch.reset();
        assert!(stopwatch.elapsed_ms() >= 0);

        let span = Span::start("work");
        let value = profile("inner", || 42);
        assert_eq!(value, 42);
        let report = span.finish();
        assert!(report.starts_with("work: "));
        dump_i32("value", 42);
        dump_bool("ok", true);
        dump_str("name", "saqima");
        assert_debug(true, "unused");
    }
}
