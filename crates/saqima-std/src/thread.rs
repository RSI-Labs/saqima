//! Thread, thread-pool and channel helpers mirroring the compiled `thread`
//! module.

use std::sync::mpsc;

/// A thread identity token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Thread {
    id: std::thread::ThreadId,
}

impl Thread {
    pub fn current() -> Self {
        Self {
            id: std::thread::current().id(),
        }
    }

    pub fn is_current(&self) -> bool {
        self.id == std::thread::current().id()
    }

    pub fn yield_now(&self) {
        std::thread::yield_now();
    }

    pub fn sleep_ms(&self, ms: u64) {
        std::thread::sleep(std::time::Duration::from_millis(ms));
    }
}

pub fn current_thread_id() -> std::thread::ThreadId {
    std::thread::current().id()
}

/// A simple worker-count description mirroring the executor configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThreadPool {
    workers: usize,
}

impl ThreadPool {
    pub fn new(workers: usize) -> Self {
        Self {
            workers: workers.clamp(1, 16),
        }
    }

    pub fn workers(&self) -> usize {
        self.workers
    }

    /// Run `jobs` closures on `workers` scoped threads.
    pub fn run<T, F>(&self, jobs: Vec<F>) -> Vec<T>
    where
        T: Send,
        F: FnOnce() -> T + Send,
    {
        let queue = std::sync::Arc::new(std::sync::Mutex::new(jobs.into_iter()));
        std::thread::scope(|scope| {
            let mut handles = Vec::new();
            for _ in 0..self.workers {
                let queue = std::sync::Arc::clone(&queue);
                handles.push(scope.spawn(move || {
                    let mut results = Vec::new();
                    loop {
                        let job = {
                            let mut queue = queue.lock().unwrap();
                            queue.next()
                        };
                        match job {
                            Some(job) => results.push(job()),
                            None => break,
                        }
                    }
                    results
                }));
            }
            handles
                .into_iter()
                .flat_map(|handle| handle.join().unwrap())
                .collect()
        })
    }
}

/// Sending half of a channel.
#[derive(Debug, Clone)]
pub struct Sender {
    inner: mpsc::Sender<i32>,
}

impl Sender {
    pub fn send(&self, value: i32) -> Result<(), mpsc::SendError<i32>> {
        self.inner.send(value)
    }
}

/// Receiving half of a channel.
#[derive(Debug, Clone)]
pub struct Receiver {
    inner: std::sync::Arc<std::sync::Mutex<mpsc::Receiver<i32>>>,
}

impl Receiver {
    pub fn recv(&self) -> Option<i32> {
        self.inner.lock().unwrap().recv().ok()
    }

    pub fn try_recv(&self) -> Option<i32> {
        self.inner.lock().unwrap().try_recv().ok()
    }
}

/// A multi-producer, single-consumer channel of `i32`.
#[derive(Debug, Clone)]
pub struct Channel {
    sender: Sender,
    receiver: Receiver,
}

impl Channel {
    pub fn new() -> Self {
        let (sender, receiver) = mpsc::channel();
        Self {
            sender: Sender { inner: sender },
            receiver: Receiver {
                inner: std::sync::Arc::new(std::sync::Mutex::new(receiver)),
            },
        }
    }

    pub fn sender(&self) -> Sender {
        self.sender.clone()
    }

    pub fn receiver(&self) -> Receiver {
        self.receiver.clone()
    }

    pub fn send(&self, value: i32) -> Result<(), mpsc::SendError<i32>> {
        self.sender.send(value)
    }

    pub fn recv(&self) -> Option<i32> {
        self.receiver.recv()
    }

    pub fn try_recv(&self) -> Option<i32> {
        self.receiver.try_recv()
    }
}

impl Default for Channel {
    fn default() -> Self {
        Self::new()
    }
}

/// Spawn two threads and add their results.
pub fn parallel_add(left: i32, right: i32) -> i32 {
    let first = std::thread::spawn(move || left);
    let second = std::thread::spawn(move || right);
    first.join().unwrap() + second.join().unwrap()
}

/// Spawn four threads and sum their results.
pub fn parallel_sum(first: i32, second: i32, third: i32, fourth: i32) -> i32 {
    let a = std::thread::spawn(move || first);
    let b = std::thread::spawn(move || second);
    let c = std::thread::spawn(move || third);
    let d = std::thread::spawn(move || fourth);
    a.join().unwrap() + b.join().unwrap() + c.join().unwrap() + d.join().unwrap()
}

pub fn thread_sleep_ms(ms: u64) {
    std::thread::sleep(std::time::Duration::from_millis(ms));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channels_and_parallel_helpers_work() {
        let channel = Channel::new();
        let sender = channel.sender();
        sender.send(41).unwrap();
        assert_eq!(channel.recv(), Some(41));
        assert_eq!(channel.try_recv(), None);

        assert_eq!(parallel_add(20, 22), 42);
        assert_eq!(parallel_sum(1, 2, 3, 4), 10);

        let pool = ThreadPool::new(2);
        let results = pool.run(vec![|| 1, || 2, || 3, || 4]);
        assert_eq!(results.iter().sum::<i32>(), 10);
        let current = Thread::current();
        assert!(current.is_current());
    }
}
