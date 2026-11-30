//! Real `std.time` helpers.

use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Wall-clock time in nanoseconds since the Unix epoch.
pub fn now_ns() -> i64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(duration) => duration.as_nanos().min(i64::MAX as u128) as i64,
        Err(_) => 0,
    }
}

/// Wall-clock time in milliseconds since the Unix epoch.
pub fn now_ms() -> i64 {
    now_ns() / 1_000_000
}

/// Milliseconds elapsed since `start_ns`.
pub fn elapsed_ms(start_ns: i64) -> i64 {
    now_ns().saturating_sub(start_ns) / 1_000_000
}

/// A deadline `ms` milliseconds from now, in nanoseconds.
pub fn deadline_after_ms(ms: i64) -> i64 {
    now_ns().saturating_add(ms.max(0).saturating_mul(1_000_000))
}

/// Whether the deadline has passed.
pub fn is_past(deadline_ns: i64) -> bool {
    now_ns() >= deadline_ns
}

/// Block the current OS thread for `ms` milliseconds.
pub fn sleep_ms(ms: u64) {
    thread::sleep(Duration::from_millis(ms));
}

/// Measure the duration of a closure in nanoseconds.
pub fn measure_ns<T>(body: impl FnOnce() -> T) -> (T, i64) {
    let start = Instant::now();
    let value = body();
    (
        value,
        start.elapsed().as_nanos().min(i64::MAX as u128) as i64,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clocks_advance_and_deadlines_expire() {
        let start = now_ns();
        assert!(start > 0);
        sleep_ms(15);
        assert!(elapsed_ms(start) >= 10);
        let deadline = deadline_after_ms(5);
        assert!(!is_past(deadline + 1_000_000));
        sleep_ms(10);
        assert!(is_past(deadline));
    }

    #[test]
    fn measure_reports_elapsed_time() {
        let (value, elapsed) = measure_ns(|| {
            sleep_ms(5);
            42
        });
        assert_eq!(value, 42);
        assert!(elapsed >= 3_000_000);
    }
}
