//! Functional tests for IO, filesystem, OS, synchronization and testing tools.

use std::io::Cursor;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use saqima_std::async_std::{
    async_supported, poll_ready, Cancellation, Executor, FutureLike, PollState, TaskCounter,
};
use saqima_std::cli::{
    completion_script, count_between, dispatch, help_text, one_of, required_value, usage_error,
    usage_text, version_text, Args, Command,
};
use saqima_std::debug::{assert_debug, profile, Span, Stopwatch};
use saqima_std::fs::{
    fs_copy, fs_exists, fs_is_dir, fs_is_file, fs_list_dir, fs_metadata, fs_mkdir,
    fs_read_to_string, fs_remove, fs_remove_dir, fs_rename, fs_size, fs_write_string,
    path_extension, path_file_name, path_is_absolute, path_join, path_parent,
};
use saqima_std::io::{
    append_lines, read_lines, write_lines, Buffer, LineReader, LineWriter, Reader, Writer,
};
use saqima_std::log::{Level, Logger};
use saqima_std::os::{
    arch, cpu_count, env_get, env_has, env_set, env_unset, os_name, pid, signal_number, system_info,
};
use saqima_std::sync::{AtomicBool, AtomicI32, Barrier, Condvar, Mutex, RwLock, Semaphore};
use saqima_std::test::{Benchmark, Fuzz, MockClock, MockCounter, TestSuite};
use saqima_std::thread::{parallel_add, parallel_sum, Channel, Thread, ThreadPool};

#[test]
fn io_file_helpers_cover_write_append_read_and_missing_file() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("lines.txt");
    write_lines(&path, &["alpha", "beta"]).unwrap();
    assert_eq!(
        read_lines(&path).unwrap(),
        vec!["alpha".to_string(), "beta".to_string()]
    );
    append_lines(&path, &["gamma", "delta"]).unwrap();
    assert_eq!(
        read_lines(&path).unwrap(),
        vec![
            "alpha".to_string(),
            "beta".to_string(),
            "gamma".to_string(),
            "delta".to_string()
        ]
    );
    assert!(read_lines(directory.path().join("missing.txt")).is_err());
}

#[test]
fn io_buffer_and_generic_line_adapters_round_trip() {
    let mut buffer = Buffer::new();
    assert!(buffer.is_empty());
    Writer::write_line(&mut buffer, "one").unwrap();
    Writer::write_line(&mut buffer, "two").unwrap();
    assert_eq!(buffer.len(), 2);
    assert_eq!(buffer.get(1), Some("two"));
    assert_eq!(buffer.lines().collect::<Vec<_>>(), vec!["one", "two"]);
    assert_eq!(
        Reader::read_line(&mut buffer).unwrap().as_deref(),
        Some("one")
    );
    buffer.clear();
    assert!(buffer.is_empty());

    let cursor = Cursor::new(b"alpha\r\nbeta\n".to_vec());
    let mut reader = LineReader::new(cursor);
    assert_eq!(reader.read_line().unwrap().as_deref(), Some("alpha"));
    assert_eq!(reader.read_line().unwrap().as_deref(), Some("beta"));
    assert_eq!(reader.read_line().unwrap(), None);

    let mut sink = Vec::new();
    {
        let mut writer = LineWriter::new(&mut sink);
        writer.write_line("alpha").unwrap();
        writer.write_line("beta").unwrap();
        writer.flush().unwrap();
    }
    assert_eq!(sink, b"alpha\nbeta\n");
}

#[test]
fn filesystem_lifecycle_and_sorted_directory_listing() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("nested");
    fs_mkdir(&root, true).unwrap();
    let file = root.join("hello.txt");
    fs_write_string(&file, "hello fs").unwrap();
    assert!(fs_exists(&file));
    assert!(fs_is_file(&file));
    assert!(!fs_is_dir(&file));
    assert_eq!(fs_read_to_string(&file).unwrap(), "hello fs");
    assert_eq!(fs_size(&file), Some(8));
    let metadata = fs_metadata(&file);
    assert!(metadata.is_file);
    assert!(!metadata.is_dir);
    assert_eq!(metadata.size, 8);
    assert!(metadata.modified_ns > 0);

    fs_write_string(root.join("a.txt"), "a").unwrap();
    fs_write_string(root.join("z.txt"), "z").unwrap();
    assert_eq!(
        fs_list_dir(&root).unwrap(),
        vec![
            "a.txt".to_string(),
            "hello.txt".to_string(),
            "z.txt".to_string()
        ]
    );

    let copy = root.join("copy.txt");
    assert_eq!(fs_copy(&file, &copy).unwrap(), 8);
    assert_eq!(fs_read_to_string(&copy).unwrap(), "hello fs");
    let renamed = root.join("renamed.txt");
    fs_rename(&copy, &renamed).unwrap();
    assert!(!fs_exists(&copy));
    assert!(fs_exists(&renamed));
    fs_remove(&renamed).unwrap();
    assert!(!fs_exists(&renamed));
    fs_remove_dir(&root, true).unwrap();
    assert!(!fs_exists(&root));
}

#[test]
fn filesystem_error_and_metadata_boundaries_are_explicit() {
    let directory = tempfile::tempdir().unwrap();
    let missing = directory.path().join("missing");
    assert!(fs_read_to_string(&missing).is_err());
    assert!(fs_remove(&missing).is_err());
    assert_eq!(fs_size(&missing), None);
    let metadata = fs_metadata(&missing);
    assert_eq!(metadata.size, -1);
    assert_eq!(metadata.modified_ns, -1);
    assert!(!metadata.is_file);
    assert!(!metadata.is_dir);
    assert!(fs_mkdir(&missing, false).is_ok());
    assert!(fs_mkdir(&missing, false).is_err());
    fs_remove_dir(&missing, false).unwrap();
}

#[test]
fn path_helpers_cover_relative_root_and_extension_cases() {
    assert_eq!(path_file_name("/a/b/c.txt"), Some("c.txt"));
    assert_eq!(path_extension("/a/b/c.txt"), Some("txt"));
    assert_eq!(path_parent("/a/b/c.txt"), Some("/a/b"));
    assert_eq!(path_join("", "c.txt"), std::path::PathBuf::from("c.txt"));
    assert_eq!(
        path_join("/a/b", "c.txt"),
        std::path::PathBuf::from("/a/b/c.txt")
    );
    assert!(path_is_absolute("/a/b"));
    assert!(!path_is_absolute("a/b"));
    assert_eq!(path_file_name("/"), None);
    assert_eq!(path_extension("README"), None);
}

#[test]
fn environment_and_system_information_are_readable_and_reversible() {
    let key = format!("SAQIMA_FUNCTIONAL_ENV_{}", std::process::id());
    env_set(&key, "hello").unwrap();
    assert_eq!(env_get(&key).as_deref(), Some("hello"));
    assert!(env_has(&key));
    env_unset(&key).unwrap();
    assert!(!env_has(&key));

    let info = system_info();
    assert_eq!(info.pid, pid());
    assert_eq!(info.cpus, cpu_count());
    assert!(info.pid > 0);
    assert!(!os_name().is_empty());
    assert!(!arch().is_empty());
    assert!(signal_number("TERM").is_some());
    assert!(signal_number("KILL").is_some());
    assert!(signal_number("NOT_A_SIGNAL").is_none());
}

#[cfg(unix)]
#[test]
fn os_run_and_spawn_capture_child_io() {
    let output = saqima_std::os::run("/bin/echo", &["hello"]).unwrap();
    assert!(output.status.success());
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "hello");
    let mut child = saqima_std::os::spawn("/bin/sh", &["-c", "printf child"]).unwrap();
    let mut stdout = String::new();
    use std::io::Read;
    child
        .stdout
        .take()
        .unwrap()
        .read_to_string(&mut stdout)
        .unwrap();
    assert_eq!(stdout, "child");
    assert!(child.wait().unwrap().success());
}

#[test]
fn mutex_and_atomic_concurrent_updates_do_not_lose_writes() {
    let counter = Arc::new(Mutex::new(0));
    let atomic = Arc::new(AtomicI32::new(0));
    let mut handles = Vec::new();
    for _ in 0..8 {
        let counter = Arc::clone(&counter);
        let atomic = Arc::clone(&atomic);
        handles.push(std::thread::spawn(move || {
            for _ in 0..250 {
                counter.with(|value| *value += 1);
                atomic.fetch_add(1);
            }
        }));
    }
    for handle in handles {
        handle.join().unwrap();
    }
    assert_eq!(counter.get(), 2000);
    assert_eq!(atomic.load(), 2000);
}

#[test]
fn semaphore_and_barrier_synchronize_real_threads() {
    let semaphore = Arc::new(Semaphore::new(0));
    let (tx, rx) = std::sync::mpsc::channel();
    let waiter = {
        let semaphore = Arc::clone(&semaphore);
        std::thread::spawn(move || {
            semaphore.acquire();
            tx.send(()).unwrap();
        })
    };
    assert_eq!(semaphore.count(), 0);
    semaphore.release();
    rx.recv_timeout(Duration::from_secs(2)).unwrap();
    waiter.join().unwrap();

    let barrier = Arc::new(Barrier::new(4));
    let leaders = Arc::new(AtomicUsize::new(0));
    let mut handles = Vec::new();
    for _ in 0..4 {
        let barrier = Arc::clone(&barrier);
        let leaders = Arc::clone(&leaders);
        handles.push(std::thread::spawn(move || {
            if barrier.wait() {
                leaders.fetch_add(1, Ordering::SeqCst);
            }
        }));
    }
    for handle in handles {
        handle.join().unwrap();
    }
    assert_eq!(leaders.load(Ordering::SeqCst), 1);
}

#[test]
fn condvar_wakes_waiter_and_rwlock_reads_and_writes() {
    let shared = Arc::new(std::sync::Mutex::new(false));
    let condvar = Condvar::new();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    let waiter = {
        let shared = Arc::clone(&shared);
        let condvar = condvar.clone();
        std::thread::spawn(move || {
            let mut guard = shared.lock().unwrap();
            ready_tx.send(()).unwrap();
            while !*guard {
                guard = condvar.wait(guard);
            }
            *guard
        })
    };
    ready_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    std::thread::sleep(Duration::from_millis(10));
    *shared.lock().unwrap() = true;
    condvar.notify_all();
    assert!(waiter.join().unwrap());

    let rwlock = RwLock::new(5);
    assert_eq!(rwlock.read(), 5);
    rwlock.write(9);
    assert_eq!(rwlock.read(), 9);
    let flag = AtomicBool::new(false);
    flag.store(true);
    assert!(flag.load());
    assert!(flag.swap(false));
    assert!(!flag.load());
}

#[test]
fn thread_channels_pool_and_parallel_helpers_work() {
    let channel = Channel::new();
    let sender = channel.sender();
    sender.send(41).unwrap();
    assert_eq!(channel.recv(), Some(41));
    assert_eq!(channel.try_recv(), None);

    let producers = 4;
    let per_producer = 50;
    let (tx, rx) = std::sync::mpsc::channel();
    let mut handles = Vec::new();
    for producer in 0..producers {
        let tx = tx.clone();
        handles.push(std::thread::spawn(move || {
            for index in 0..per_producer {
                tx.send(producer * per_producer + index).unwrap();
            }
        }));
    }
    drop(tx);
    let mut values = Vec::new();
    for _ in 0..producers * per_producer {
        values.push(rx.recv().unwrap());
    }
    values.sort_unstable();
    assert_eq!(values, (0..producers * per_producer).collect::<Vec<_>>());
    for handle in handles {
        handle.join().unwrap();
    }

    let pool = ThreadPool::new(3);
    let jobs: Vec<Box<dyn FnOnce() -> i32 + Send>> =
        (0..10).map(|value| Box::new(move || value) as _).collect();
    let mut results = pool.run(jobs);
    results.sort_unstable();
    assert_eq!(results, (0..10).collect::<Vec<_>>());
    assert_eq!(parallel_add(20, 22), 42);
    assert_eq!(parallel_sum(1, 2, 3, 4), 10);
    let current = Thread::current();
    assert!(current.is_current());
}

#[test]
fn async_helpers_cancel_count_and_poll() {
    assert!(async_supported());
    assert_eq!(Executor::new(0).workers(), 1);
    assert_eq!(Executor::new(99).workers(), 16);
    assert_eq!(poll_ready(42), PollState::Ready(42));

    let token = Cancellation::new();
    assert!(!token.is_cancelled());
    assert!(token.check().is_ok());
    token.cancel();
    assert!(token.is_cancelled());
    assert!(token.check().is_err());
    token.reset();
    assert!(!token.is_cancelled());

    let counter = Arc::new(TaskCounter::new());
    let threads = 4;
    let mut handles = Vec::new();
    for _ in 0..threads {
        let counter = Arc::clone(&counter);
        handles.push(std::thread::spawn(move || {
            for _ in 0..100 {
                counter.complete();
            }
        }));
    }
    for handle in handles {
        handle.join().unwrap();
    }
    assert_eq!(counter.completed(), 400);
}

struct OnePollFuture {
    value: i32,
    polls: usize,
}

impl FutureLike for OnePollFuture {
    type Output = i32;

    fn poll(&mut self) -> PollState<i32> {
        self.polls += 1;
        if self.polls == 1 {
            PollState::Pending
        } else {
            PollState::Ready(self.value)
        }
    }
}

#[test]
fn future_like_supports_pending_then_ready() {
    let mut future = OnePollFuture { value: 7, polls: 0 };
    assert_eq!(future.poll(), PollState::Pending);
    assert_eq!(future.poll(), PollState::Ready(7));
}

#[test]
fn log_levels_and_debug_timing_tools_are_ordered_and_measurable() {
    assert!(Level::Trace.rank() < Level::Debug.rank());
    assert!(Level::Info.rank() < Level::Warn.rank());
    assert!(Level::Warn.rank() < Level::Error.rank());
    assert_eq!(Level::Info.name(), "INFO");
    let logger = Logger::new(Level::Warn);
    logger.trace("hidden");
    logger.debug("hidden");
    logger.info("hidden");
    logger.warn("visible");
    logger.structured(Level::Error, "key", "value");

    let span = Span::start("work");
    assert!(span.elapsed_ns() >= 0);
    let report = span.finish();
    assert!(report.starts_with("work: "));
    let mut stopwatch = Stopwatch::start();
    std::thread::sleep(Duration::from_millis(5));
    assert!(stopwatch.elapsed_ns() > 0);
    stopwatch.reset();
    assert_eq!(profile("profile", || 42), 42);
    assert!(!saqima_std::debug::backtrace().is_empty());
    assert_debug(true, "must not panic");
}

#[test]
fn test_helpers_track_pass_fail_benchmark_mock_and_fuzz() {
    let mut suite = TestSuite::new();
    assert!(suite.run("pass", || true));
    assert!(!suite.run("fail", || false));
    assert!(!suite.is_success());
    assert_eq!(suite.total(), 2);
    assert_eq!(suite.summary(), "1 passed, 1 failed");

    let mut benchmark = Benchmark::start();
    benchmark.record(0);
    assert_eq!(benchmark.iterations_per_sec(), 0);
    assert_eq!(benchmark.nanos_per_iteration(), 0);

    let mut clock = MockClock::new();
    clock.advance_ms(25);
    clock.advance_ns(5);
    assert_eq!(clock.now_ns(), 25_000_005);

    let mut counter = MockCounter::new(10);
    assert_eq!(counter.call(5), 15);
    assert_eq!(counter.calls(), 1);
    counter.reset();
    assert_eq!(counter.value(), 0);

    let mut fuzz = Fuzz::new(42);
    assert!(fuzz.run(100, |value| value >= 0));
    assert!(!fuzz.run(1, |_| false));
    assert!((0..10).contains(&fuzz.next_below(10)));
    assert_eq!(fuzz.next_below(0), 0);
}

#[test]
fn test_assertions_and_debug_assertions_panic_on_false() {
    assert!(std::panic::catch_unwind(|| saqima_std::test::check(false)).is_err());
    assert!(std::panic::catch_unwind(|| saqima_std::test::check_eq_i32(1, 2)).is_err());
    assert!(std::panic::catch_unwind(|| assert_debug(false, "bad")).is_err());
    assert!(std::panic::catch_unwind(|| {
        saqima_std::test::check(true);
        saqima_std::test::check_eq_str("a", "a");
        saqima_std::test::check_contains("abc", "b");
        saqima_std::test::check_lt(1, 2);
        saqima_std::test::check_le(2, 2);
    })
    .is_ok());
}

#[test]
fn cli_parses_flags_positionals_help_and_completion() {
    let args = Args::from_values([
        "demo".to_string(),
        "--verbose".to_string(),
        "--output=app".to_string(),
        "--mode".to_string(),
        "fast".to_string(),
        "input".to_string(),
    ]);
    assert_eq!(args.program(), "demo");
    assert!(args.has_flag("--verbose"));
    assert!(args.has_flag("--output"));
    assert_eq!(args.value_of("--output"), Some("app"));
    assert_eq!(args.value_of("--mode"), Some("fast"));
    assert_eq!(args.value_of("--missing"), None);
    assert_eq!(required_value(&args, "--output").as_deref(), Some("app"));
    assert!(one_of("fast", &["fast", "safe"]));
    assert!(!one_of("slow", &["fast", "safe"]));
    assert!(count_between(2, 1, 3));
    assert!(!count_between(0, 1, 3));
    assert_eq!(version_text("demo", "1.0.0"), "demo 1.0.0\n");
    assert_eq!(usage_text("demo", "<COMMAND>"), "demo <COMMAND>\n");

    fn build(_: &Args) -> i32 {
        42
    }

    let command = Command::new("build", "Build", build);
    let commands = [&command];
    let help = help_text("demo", "1.0.0", "Description", "<COMMAND>", &commands);
    assert!(help.contains("Usage:"));
    assert!(help.contains("build  Build"));
    assert!(completion_script("demo", "bash", &commands).contains("complete -W"));
    assert!(completion_script("demo", "zsh", &commands).contains("_arguments '1:command:(build)'"));
    assert!(completion_script("demo", "fish", &commands).contains("complete -c demo"));
    assert!(completion_script("demo", "unknown", &commands).is_empty());
    assert_eq!(
        dispatch(
            "demo",
            "1.0.0",
            "Description",
            "<COMMAND>",
            &Args::from_values(["demo".into(), "build".into()]),
            &commands,
        ),
        42
    );
    assert_eq!(
        dispatch(
            "demo",
            "1.0.0",
            "Description",
            "<COMMAND>",
            &Args::from_values(["demo".into(), "missing".into()]),
            &commands,
        ),
        2
    );
    assert_eq!(usage_error("bad input"), 2);
}
