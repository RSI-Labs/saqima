//! Cancellable child processes for worker actions.
//!
//! Worker builds run in a child `worker-exec` process so the worker can kill
//! them when the manager requests preemption. The child is polled while a
//! cancellation token is observed; stdout/stderr are drained concurrently to
//! avoid pipe deadlocks.

use std::io::Read;
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// A cloneable cancellation signal.
#[derive(Debug, Clone, Default)]
pub struct CancellationToken {
    requested: Arc<AtomicBool>,
}

impl CancellationToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn request(&self) {
        self.requested.store(true, Ordering::SeqCst);
    }

    pub fn is_requested(&self) -> bool {
        self.requested.load(Ordering::SeqCst)
    }
}

#[derive(Debug)]
pub struct ChildOutcome {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    /// True when the child was killed because cancellation was requested.
    pub preempted: bool,
}

/// Run `command`, killing it when `token` is requested.
///
/// The child's stdout/stderr are captured by reader threads. `poll` controls
/// cancellation latency; values below 10 ms are clamped.
pub fn run_child_cancellable(
    command: &mut Command,
    token: &CancellationToken,
    poll: Duration,
) -> std::io::Result<ChildOutcome> {
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // Kill the whole process tree, not just the direct child.
        command.process_group(0);
    }
    let mut child = command.spawn()?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let stdout_reader = stdout.map(drain);
    let stderr_reader = stderr.map(drain);
    let poll = poll.max(Duration::from_millis(10));

    let mut preempted = false;
    let status = loop {
        if !preempted && token.is_requested() {
            preempted = true;
            #[cfg(unix)]
            unsafe {
                libc::kill(-(child.id() as i32), libc::SIGKILL);
            }
            #[cfg(not(unix))]
            let _ = child.kill();
        }
        if let Some(status) = child.try_wait()? {
            break status;
        }
        std::thread::sleep(poll);
    };

    let stdout = join(stdout_reader);
    let stderr = join(stderr_reader);
    Ok(ChildOutcome {
        status,
        stdout,
        stderr,
        preempted,
    })
}

const MAX_CAPTURE_BYTES: usize = 1024 * 1024;

fn drain(mut reader: impl Read + Send + 'static) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let mut buffer = [0u8; 8192];
        loop {
            match reader.read(&mut buffer) {
                Ok(0) => break,
                Ok(read) => {
                    let room = MAX_CAPTURE_BYTES.saturating_sub(bytes.len());
                    if room > 0 {
                        bytes.extend_from_slice(&buffer[..read.min(room)]);
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
        bytes
    })
}

fn join(handle: Option<std::thread::JoinHandle<Vec<u8>>>) -> Vec<u8> {
    handle
        .and_then(|handle| handle.join().ok())
        .unwrap_or_default()
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn captures_output_without_preemption() {
        let token = CancellationToken::new();
        let mut command = Command::new("sh");
        command.arg("-c").arg("printf out; printf err >&2");
        let outcome =
            run_child_cancellable(&mut command, &token, Duration::from_millis(20)).unwrap();
        assert!(outcome.status.success());
        assert!(!outcome.preempted);
        assert_eq!(outcome.stdout, b"out");
        assert_eq!(outcome.stderr, b"err");
    }

    #[test]
    fn cancellation_kills_a_long_child_and_keeps_partial_output() {
        let token = CancellationToken::new();
        let signal = token.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            signal.request();
        });
        let mut command = Command::new("sh");
        command
            .arg("-c")
            .arg("printf started; sleep 5; printf done");
        let start = Instant::now();
        let outcome =
            run_child_cancellable(&mut command, &token, Duration::from_millis(20)).unwrap();
        assert!(outcome.preempted);
        assert!(!outcome.status.success());
        assert!(start.elapsed() < Duration::from_secs(3));
        assert_eq!(outcome.stdout, b"started");
    }
}
