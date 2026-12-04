//! Synchronization primitives mirroring the compiled `sync` module.

use std::sync::atomic::{AtomicBool as StdAtomicBool, AtomicI32 as StdAtomicI32, Ordering};
use std::sync::{Arc, Condvar as StdCondvar, Mutex as StdMutex, RwLock as StdRwLock};

/// A mutex around an `i32`.
#[derive(Debug)]
pub struct Mutex {
    inner: StdMutex<i32>,
}

impl Mutex {
    pub fn new(value: i32) -> Self {
        Self {
            inner: StdMutex::new(value),
        }
    }

    pub fn lock(&self) -> std::sync::MutexGuard<'_, i32> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn get(&self) -> i32 {
        *self.lock()
    }

    pub fn set(&self, value: i32) {
        *self.lock() = value;
    }

    pub fn with<R>(&self, body: impl FnOnce(&mut i32) -> R) -> R {
        let mut guard = self.lock();
        body(&mut guard)
    }
}

/// A readers-writer lock around an `i32`.
#[derive(Debug)]
pub struct RwLock {
    inner: StdRwLock<i32>,
}

impl RwLock {
    pub fn new(value: i32) -> Self {
        Self {
            inner: StdRwLock::new(value),
        }
    }

    pub fn read(&self) -> i32 {
        *self
            .inner
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn write(&self, value: i32) {
        *self
            .inner
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = value;
    }
}

/// A counting semaphore.
#[derive(Debug)]
pub struct Semaphore {
    permits: StdMutex<i64>,
    available: StdCondvar,
}

impl Semaphore {
    pub fn new(count: i64) -> Self {
        Self {
            permits: StdMutex::new(count.max(0)),
            available: StdCondvar::new(),
        }
    }

    pub fn acquire(&self) {
        let mut permits = self
            .permits
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        while *permits <= 0 {
            permits = self
                .available
                .wait(permits)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
        }
        *permits -= 1;
    }

    pub fn try_acquire(&self) -> bool {
        let mut permits = self
            .permits
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if *permits > 0 {
            *permits -= 1;
            true
        } else {
            false
        }
    }

    pub fn release(&self) {
        let mut permits = self
            .permits
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *permits += 1;
        self.available.notify_one();
    }

    pub fn count(&self) -> i64 {
        *self
            .permits
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// A mutex-backed atomic `i32`.
#[derive(Debug)]
pub struct AtomicI32 {
    inner: StdAtomicI32,
}

impl AtomicI32 {
    pub fn new(value: i32) -> Self {
        Self {
            inner: StdAtomicI32::new(value),
        }
    }

    pub fn load(&self) -> i32 {
        self.inner.load(Ordering::SeqCst)
    }

    pub fn store(&self, value: i32) {
        self.inner.store(value, Ordering::SeqCst);
    }

    pub fn fetch_add(&self, value: i32) -> i32 {
        self.inner.fetch_add(value, Ordering::SeqCst)
    }

    pub fn fetch_sub(&self, value: i32) -> i32 {
        self.inner.fetch_sub(value, Ordering::SeqCst)
    }

    pub fn swap(&self, value: i32) -> i32 {
        self.inner.swap(value, Ordering::SeqCst)
    }

    pub fn compare_exchange(&self, expected: i32, desired: i32) -> bool {
        self.inner
            .compare_exchange(expected, desired, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
    }
}

/// An atomic boolean.
#[derive(Debug)]
pub struct AtomicBool {
    inner: StdAtomicBool,
}

impl AtomicBool {
    pub fn new(value: bool) -> Self {
        Self {
            inner: StdAtomicBool::new(value),
        }
    }

    pub fn load(&self) -> bool {
        self.inner.load(Ordering::SeqCst)
    }

    pub fn store(&self, value: bool) {
        self.inner.store(value, Ordering::SeqCst);
    }

    pub fn swap(&self, value: bool) -> bool {
        self.inner.swap(value, Ordering::SeqCst)
    }
}

/// A condition variable sharing a mutex with its waiters.
#[derive(Debug, Clone, Default)]
pub struct Condvar {
    inner: Arc<StdCondvar>,
}

impl Condvar {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn wait<'a, T>(&self, guard: std::sync::MutexGuard<'a, T>) -> std::sync::MutexGuard<'a, T> {
        self.inner
            .wait(guard)
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn notify_one(&self) {
        self.inner.notify_one();
    }

    pub fn notify_all(&self) {
        self.inner.notify_all();
    }
}

/// A barrier for a fixed number of participants.
#[derive(Debug)]
pub struct Barrier {
    inner: Arc<std::sync::Barrier>,
}

impl Barrier {
    pub fn new(total: usize) -> Self {
        Self {
            inner: Arc::new(std::sync::Barrier::new(total.max(1))),
        }
    }

    pub fn wait(&self) -> bool {
        self.inner.wait().is_leader()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mutexes_rwlocks_and_atomics_hold_values() {
        let mutex = Mutex::new(1);
        mutex.with(|value| *value += 1);
        assert_eq!(mutex.get(), 2);

        let rwlock = RwLock::new(5);
        assert_eq!(rwlock.read(), 5);
        rwlock.write(9);
        assert_eq!(rwlock.read(), 9);

        let atom = AtomicI32::new(10);
        assert_eq!(atom.fetch_add(5), 10);
        assert_eq!(atom.load(), 15);
        assert_eq!(atom.swap(20), 15);
        assert!(atom.compare_exchange(20, 30));
        assert_eq!(atom.load(), 30);

        let flag = AtomicBool::new(false);
        assert!(!flag.load());
        flag.store(true);
        assert!(flag.load());
    }

    #[test]
    fn semaphores_and_barriers_coordinate() {
        let semaphore = Semaphore::new(2);
        assert!(semaphore.try_acquire());
        assert!(semaphore.try_acquire());
        assert!(!semaphore.try_acquire());
        semaphore.release();
        assert_eq!(semaphore.count(), 1);

        let barrier = Barrier::new(1);
        assert!(barrier.wait());
    }
}
