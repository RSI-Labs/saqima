//! End-to-end priority preemption through the real `saq` binary.
//!
//! A background build is executing in a worker child process when a foreground
//! build is queued. The manager flags the background action, the worker kills
//! the child, requeues the action and later completes both builds.

use std::net::TcpListener;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

fn saq() -> &'static str {
    env!("CARGO_BIN_EXE_saq")
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

struct Process {
    child: Child,
}

impl Process {
    fn spawn(mut command: Command) -> Self {
        let child = command.spawn().expect("spawn child process");
        Self { child }
    }

    fn wait_success(&mut self, timeout: Duration, name: &str) -> ExitStatus {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                assert!(status.success(), "{name} failed with {status}");
                return status;
            }
            assert!(
                Instant::now() < deadline,
                "{name} did not finish within {timeout:?}"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn log_file(path: &std::path::Path) -> std::fs::File {
    std::fs::File::create(path).unwrap()
}

fn wait_health(url: &str) {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if ureq::get(&format!("{url}/health")).call().is_ok() {
            return;
        }
        assert!(Instant::now() < deadline, "manager did not become healthy");
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn actions(url: &str) -> Vec<serde_json::Value> {
    ureq::get(&format!("{url}/v1/actions"))
        .call()
        .unwrap()
        .into_json()
        .unwrap()
}

fn wait_for_running_action(url: &str) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if actions(url)
            .iter()
            .any(|action| action["state"] == "running")
        {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "no action reached the running state"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn action_key_from_log(path: &std::path::Path) -> String {
    let text = std::fs::read_to_string(path).unwrap();
    let marker = "remote action: queued (";
    let start = text.find(marker).unwrap() + marker.len();
    let rest = &text[start..];
    rest[..rest.find(')').unwrap()].to_string()
}

fn run_binary(path: &std::path::Path) -> i32 {
    Command::new(path)
        .status()
        .unwrap()
        .code()
        .expect("exit status")
}

#[test]
fn priority_preemption_kills_and_requeues_a_running_background_build() {
    let directory = tempfile::tempdir().unwrap();
    let port = free_port();
    let url = format!("http://127.0.0.1:{port}");
    let manager_log = directory.path().join("manager.log");
    let worker_log = directory.path().join("worker.log");
    let slow_source = directory.path().join("slow.sqi");
    let fast_source = directory.path().join("fast.sqi");
    std::fs::write(&slow_source, "module demo.slow; fn main() -> i32 { 42 }").unwrap();
    std::fs::write(&fast_source, "module demo.fast; fn main() -> i32 { 42 }").unwrap();

    let mut server = Command::new(saq());
    server
        .args([
            "server",
            "--bind",
            &format!("127.0.0.1:{port}"),
            "--db",
            &directory.path().join("manager.db").display().to_string(),
            "--cas",
            &directory.path().join("cas").display().to_string(),
            "--maintenance-interval",
            "0",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::from(log_file(&manager_log)));
    let _server = Process::spawn(server);
    wait_health(&url);

    let mut worker = Command::new(saq());
    worker
        .args([
            "worker",
            "--server",
            &url,
            "--poll-ms",
            "50",
            "--cpus",
            "2",
            "--memory-mb",
            "2048",
        ])
        .env("SAQ_WORKER_EXEC_DELAY_MS", "5000")
        .stdout(Stdio::from(log_file(&worker_log)))
        .stderr(Stdio::from(log_file(
            &directory.path().join("worker.err.log"),
        )));
    let worker = Process::spawn(worker);

    let slow_log = directory.path().join("slow-build.log");
    let mut slow = Command::new(saq());
    slow.args([
        "build",
        &slow_source.display().to_string(),
        "--optimization",
        "release",
        "--server",
        &url,
        "--remote",
        "--priority",
        "background",
        "--root",
        &directory.path().join("slow-cache").display().to_string(),
        "--output",
        &directory.path().join("slow-bin").display().to_string(),
    ])
    .stdout(Stdio::from(log_file(&slow_log)))
    .stderr(Stdio::from(log_file(
        &directory.path().join("slow-build.err.log"),
    )));
    let mut slow = Process::spawn(slow);
    wait_for_running_action(&url);

    let fast_log = directory.path().join("fast-build.log");
    let mut fast = Command::new(saq());
    fast.args([
        "build",
        &fast_source.display().to_string(),
        "--optimization",
        "release",
        "--server",
        &url,
        "--remote",
        "--priority",
        "foreground",
        "--root",
        &directory.path().join("fast-cache").display().to_string(),
        "--output",
        &directory.path().join("fast-bin").display().to_string(),
    ])
    .stdout(Stdio::from(log_file(&fast_log)))
    .stderr(Stdio::from(log_file(
        &directory.path().join("fast-build.err.log"),
    )));
    let mut fast = Process::spawn(fast);

    slow.wait_success(Duration::from_secs(60), "background build");
    fast.wait_success(Duration::from_secs(60), "foreground build");
    drop(worker);

    assert_eq!(run_binary(&directory.path().join("slow-bin")), 42);
    assert_eq!(run_binary(&directory.path().join("fast-bin")), 42);

    let key = action_key_from_log(&slow_log);
    let record: serde_json::Value = ureq::get(&format!("{url}/v1/actions/{key}"))
        .call()
        .unwrap()
        .into_json()
        .unwrap();
    assert_eq!(record["state"], "done");
    assert!(
        record["attempts"].as_u64().unwrap() >= 2,
        "preempted action should have been claimed twice: {record}"
    );

    let worker_output = std::fs::read_to_string(&worker_log).unwrap();
    assert!(
        worker_output.contains("worker preempted:"),
        "worker did not report preemption:\n{worker_output}"
    );
}
