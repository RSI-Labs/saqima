//! Test, benchmark, mock and fuzz helpers mirroring the compiled `test`
//! module.

use std::time::Instant;

pub fn check(condition: bool) {
    assert!(condition, "check failed");
}

pub fn check_with(condition: bool, message: &str) {
    assert!(condition, "{message}");
}

pub fn check_true(value: bool) {
    assert!(value, "expected true");
}

pub fn check_false(value: bool) {
    assert!(!value, "expected false");
}

pub fn check_eq_i32(actual: i32, expected: i32) {
    assert_eq!(actual, expected);
}

pub fn check_ne_i32(actual: i32, unexpected: i32) {
    assert_ne!(actual, unexpected);
}

pub fn check_eq_str(actual: &str, expected: &str) {
    assert_eq!(actual, expected);
}

pub fn check_contains(value: &str, needle: &str) {
    assert!(value.contains(needle), "substring missing");
}

pub fn check_lt(left: i32, right: i32) {
    assert!(left < right, "left is not less than right");
}

pub fn check_le(left: i32, right: i32) {
    assert!(left <= right, "left is not less than or equal to right");
}

/// Accumulates pass/fail counts for named test functions.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct TestSuite {
    pub passed: usize,
    pub failed: usize,
}

impl TestSuite {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn run(&mut self, name: &str, test: impl FnOnce() -> bool) -> bool {
        let ok = test();
        if ok {
            self.passed += 1;
        } else {
            self.failed += 1;
            eprintln!("[FAIL] {name}");
        }
        ok
    }

    pub fn is_success(&self) -> bool {
        self.failed == 0
    }

    pub fn total(&self) -> usize {
        self.passed + self.failed
    }

    pub fn summary(&self) -> String {
        format!("{} passed, {} failed", self.passed, self.failed)
    }
}

/// A wall-clock benchmark.
#[derive(Debug, Clone, Copy)]
pub struct Benchmark {
    start: Instant,
    pub elapsed_ns: i64,
    pub iterations: i64,
}

impl Benchmark {
    pub fn start() -> Self {
        Self {
            start: Instant::now(),
            elapsed_ns: 0,
            iterations: 0,
        }
    }

    pub fn record(&mut self, iterations: i64) {
        self.elapsed_ns = self.start.elapsed().as_nanos().min(i64::MAX as u128) as i64;
        self.iterations = iterations;
    }

    pub fn elapsed_ms(&self) -> i64 {
        self.elapsed_ns / 1_000_000
    }

    pub fn iterations_per_sec(&self) -> i64 {
        if self.elapsed_ns <= 0 {
            0
        } else {
            self.iterations.saturating_mul(1_000_000_000) / self.elapsed_ns
        }
    }

    pub fn nanos_per_iteration(&self) -> i64 {
        if self.iterations <= 0 {
            0
        } else {
            self.elapsed_ns / self.iterations
        }
    }
}

/// A manually advanced clock for tests.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MockClock {
    now_ns: i64,
}

impl MockClock {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn now_ns(&self) -> i64 {
        self.now_ns
    }

    pub fn advance_ms(&mut self, ms: i32) {
        self.now_ns += i64::from(ms) * 1_000_000;
    }

    pub fn advance_ns(&mut self, ns: i64) {
        self.now_ns += ns;
    }
}

/// A simple call counter used as a mock.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MockCounter {
    calls: i32,
    value: i32,
}

impl MockCounter {
    pub fn new(initial: i32) -> Self {
        Self {
            calls: 0,
            value: initial,
        }
    }

    pub fn call(&mut self, delta: i32) -> i32 {
        self.calls += 1;
        self.value += delta;
        self.value
    }

    pub fn calls(&self) -> i32 {
        self.calls
    }

    pub fn value(&self) -> i32 {
        self.value
    }

    pub fn reset(&mut self) {
        self.calls = 0;
        self.value = 0;
    }
}

/// A deterministic fuzz input generator.
#[derive(Debug, Clone)]
pub struct Fuzz {
    state: u64,
}

impl Fuzz {
    pub fn new(seed: u64) -> Self {
        Self {
            state: if seed == 0 { 1 } else { seed },
        }
    }

    pub fn next_u64(&mut self) -> u64 {
        self.state = self
            .state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.state
    }

    pub fn next_i32(&mut self) -> i32 {
        ((self.next_u64() >> 33) as i32) & 0x7FFF_FFFF
    }

    pub fn next_below(&mut self, bound: i32) -> i32 {
        if bound <= 0 {
            0
        } else {
            self.next_i32() % bound
        }
    }

    pub fn run(&mut self, iterations: i32, property: impl Fn(i32) -> bool) -> bool {
        (0..iterations).all(|_| property(self.next_i32()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suites_benchmarks_mocks_and_fuzz_work() {
        let mut suite = TestSuite::new();
        assert!(suite.run("addition", || 1 + 1 == 2));
        assert!(suite.run("again", || 2 + 2 == 4));
        assert!(suite.is_success());
        assert_eq!(suite.total(), 2);
        assert_eq!(suite.summary(), "2 passed, 0 failed");

        let mut benchmark = Benchmark::start();
        benchmark.record(1000);
        assert!(benchmark.elapsed_ms() >= 0);
        assert!(benchmark.iterations_per_sec() >= 0);
        assert!(benchmark.nanos_per_iteration() >= 0);

        let mut clock = MockClock::new();
        clock.advance_ms(25);
        assert_eq!(clock.now_ns(), 25_000_000);

        let mut counter = MockCounter::new(10);
        assert_eq!(counter.call(5), 15);
        assert_eq!(counter.call(5), 20);
        assert_eq!(counter.calls(), 2);
        counter.reset();
        assert_eq!(counter.value(), 0);

        let mut fuzz = Fuzz::new(42);
        assert!(fuzz.run(100, |value| value >= 0));
        let value = fuzz.next_below(10);
        assert!((0..10).contains(&value));
    }
}
