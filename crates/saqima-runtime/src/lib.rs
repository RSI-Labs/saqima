//! Minimal runtime foundation.
//!
//! The production runtime will provide the async executor, reactor, timer,
//! task scheduler and effect context. For the first slice this crate defines
//! the blocking bridge (`block_on`) and the capability vocabulary used by the
//! effect ABI.

pub mod plugin;

use std::collections::BTreeSet;
use std::future::Future;
use std::sync::Arc;
use std::task::{Context, Poll, Wake, Waker};
use std::thread::{self, Thread};

/// A wake handle that unparks the thread blocked in `block_on`.
struct ThreadWaker {
    thread: Thread,
}

impl Wake for ThreadWaker {
    fn wake(self: Arc<Self>) {
        self.thread.unpark();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        self.thread.unpark();
    }
}

/// Drive a future to completion on the current thread.
///
/// This is deliberately tiny. It is enough for tests and for the first CLI,
/// and it keeps the runtime independent from any particular async ecosystem.
pub fn block_on<F: Future>(future: F) -> F::Output {
    let waker = Waker::from(Arc::new(ThreadWaker {
        thread: thread::current(),
    }));
    let mut context = Context::from_waker(&waker);
    let mut future = Box::pin(future);
    loop {
        match future.as_mut().poll(&mut context) {
            Poll::Ready(value) => return value,
            Poll::Pending => thread::park(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CapabilitySet {
    capabilities: BTreeSet<String>,
}

impl CapabilitySet {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn grant(&mut self, capability: impl Into<String>) {
        self.capabilities.insert(capability.into());
    }

    pub fn revoke(&mut self, capability: &str) -> bool {
        self.capabilities.remove(capability)
    }

    pub fn contains(&self, capability: &str) -> bool {
        self.capabilities.contains(capability)
    }

    pub fn iter(&self) -> impl Iterator<Item = &String> {
        self.capabilities.iter()
    }
}

/// The explicit context passed to effectful boundaries.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EffectContext {
    pub capabilities: CapabilitySet,
    pub cancellation_token: Option<String>,
}

impl EffectContext {
    pub fn with_capability(mut self, capability: impl Into<String>) -> Self {
        self.capabilities.grant(capability);
        self
    }
}

#[derive(Debug, Clone, Default)]
pub struct Runtime {
    pub name: String,
}

impl Runtime {
    pub fn new(name: impl Into<String>) -> Self {
        Self { name: name.into() }
    }

    pub fn block_on<F: Future>(&self, future: F) -> F::Output {
        block_on(future)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    struct YieldOnce {
        yielded: AtomicBool,
    }

    impl Future for YieldOnce {
        type Output = u32;

        fn poll(self: std::pin::Pin<&mut Self>, context: &mut Context<'_>) -> Poll<u32> {
            if self.yielded.swap(true, Ordering::SeqCst) {
                Poll::Ready(42)
            } else {
                context.waker().wake_by_ref();
                Poll::Pending
            }
        }
    }

    #[test]
    fn block_on_drives_a_pending_future() {
        let value = block_on(YieldOnce {
            yielded: AtomicBool::new(false),
        });
        assert_eq!(value, 42);
    }

    #[test]
    fn capabilities_are_explicit() {
        let mut context = EffectContext::default();
        assert!(!context.capabilities.contains("network"));
        context.capabilities.grant("network");
        assert!(context.capabilities.contains("network"));
        assert!(context.capabilities.revoke("network"));
        assert!(!context.capabilities.contains("network"));
    }

    #[test]
    fn runtime_wraps_block_on() {
        let runtime = Runtime::new("single-thread");
        assert_eq!(runtime.block_on(async { 7 }), 7);
    }
}
