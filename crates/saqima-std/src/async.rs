//! Async-task helpers mirroring the compiled `async` module.
//!
//! Rust callers should normally use `tokio` or the language runtime; these
//! types provide the same vocabulary (executor configuration, cancellation,
//! poll state, task counters) as the Saqima library.

use std::sync::atomic::{AtomicI32, AtomicUsize, Ordering};

/// A view of the process-wide executor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Executor {
    workers: usize,
}

impl Executor {
    pub fn new(workers: usize) -> Self {
        Self {
            workers: workers.clamp(1, 16),
        }
    }

    pub fn workers(&self) -> usize {
        self.workers
    }
}

/// A cooperative cancellation token.
#[derive(Debug, Default)]
pub struct Cancellation {
    cancelled: AtomicI32,
}

impl Cancellation {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.cancelled.store(1, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst) != 0
    }

    pub fn reset(&self) {
        self.cancelled.store(0, Ordering::SeqCst);
    }

    pub fn check(&self) -> Result<(), &'static str> {
        if self.is_cancelled() {
            Err("cancelled")
        } else {
            Ok(())
        }
    }
}

/// A poll result for user-defined futures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PollState<T> {
    Ready(T),
    Pending,
}

/// A minimal future-like polling interface.
pub trait FutureLike {
    type Output;
    fn poll(&mut self) -> PollState<Self::Output>;
}

/// A completed poll value.
pub fn poll_ready<T>(value: T) -> PollState<T> {
    PollState::Ready(value)
}

/// Yield to the OS scheduler.
pub fn task_yield() {
    std::thread::yield_now();
}

/// Block the current thread for `ms` milliseconds.
pub fn task_sleep_ms(ms: u64) {
    std::thread::sleep(std::time::Duration::from_millis(ms));
}

pub fn async_supported() -> bool {
    true
}

/// A task counter backed by an atomic integer.
#[derive(Debug, Default)]
pub struct TaskCounter {
    completed: AtomicUsize,
}

impl TaskCounter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn complete(&self) -> usize {
        self.completed.fetch_add(1, Ordering::SeqCst) + 1
    }

    pub fn completed(&self) -> usize {
        self.completed.load(Ordering::SeqCst)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancellation_and_task_counters_work() {
        let executor = Executor::new(2);
        assert_eq!(executor.workers(), 2);
        assert!(async_supported());

        let token = Cancellation::new();
        assert!(!token.is_cancelled());
        assert!(token.check().is_ok());
        token.cancel();
        assert!(token.is_cancelled());
        assert!(token.check().is_err());
        token.reset();
        assert!(!token.is_cancelled());

        let counter = TaskCounter::new();
        assert_eq!(counter.complete(), 1);
        assert_eq!(counter.complete(), 2);
        assert_eq!(counter.completed(), 2);

        assert_eq!(poll_ready(42), PollState::Ready(42));
        let mut value = 0;
        let poll = poll_ready(7);
        if let PollState::Ready(inner) = poll {
            value = inner;
        }
        assert_eq!(value, 7);
    }
}
