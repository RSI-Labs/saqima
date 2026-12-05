//! Environment, system information, signals and process helpers mirroring the
//! compiled `os` module.

use std::process::{Command, Output};

/// A snapshot of the current process and host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SystemInfo {
    pub pid: u32,
    pub ppid: u32,
    pub cpus: usize,
    pub uptime_secs: u64,
}

pub fn env_get(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

pub fn env_set(name: &str, value: &str) -> std::io::Result<()> {
    std::env::set_var(name, value);
    Ok(())
}

pub fn env_unset(name: &str) -> std::io::Result<()> {
    std::env::remove_var(name);
    Ok(())
}

pub fn env_has(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|value| !value.is_empty())
}

pub fn pid() -> u32 {
    std::process::id()
}

pub fn ppid() -> u32 {
    parent_pid()
}

#[cfg(unix)]
fn parent_pid() -> u32 {
    unsafe { libc::getppid() as u32 }
}

#[cfg(not(unix))]
fn parent_pid() -> u32 {
    0
}

pub fn os_name() -> &'static str {
    std::env::consts::OS
}

pub fn arch() -> &'static str {
    std::env::consts::ARCH
}

pub fn home_dir() -> Option<String> {
    std::env::var("HOME").ok()
}

pub fn temp_dir() -> std::path::PathBuf {
    std::env::temp_dir()
}

pub fn cpu_count() -> usize {
    std::thread::available_parallelism()
        .map(|value| value.get())
        .unwrap_or(1)
}

pub fn uptime_secs() -> u64 {
    SystemInfo::read().uptime_secs
}

pub fn hostname() -> Option<String> {
    std::env::var("HOSTNAME")
        .ok()
        .or_else(|| std::fs::read_to_string("/proc/sys/kernel/hostname").ok())
        .map(|value| value.trim().to_string())
}

pub fn system_info() -> SystemInfo {
    SystemInfo::read()
}

impl SystemInfo {
    fn read() -> Self {
        Self {
            pid: pid(),
            ppid: ppid(),
            cpus: cpu_count(),
            uptime_secs: uptime(),
        }
    }
}

#[cfg(target_os = "linux")]
fn uptime() -> u64 {
    std::fs::read_to_string("/proc/uptime")
        .ok()
        .and_then(|value| value.split_whitespace().next()?.parse::<f64>().ok())
        .unwrap_or(0.0) as u64
}

#[cfg(not(target_os = "linux"))]
fn uptime() -> u64 {
    0
}

pub fn kill(target: u32, signal: i32) -> bool {
    #[cfg(unix)]
    {
        unsafe { libc::kill(target as i32, signal) == 0 }
    }
    #[cfg(not(unix))]
    {
        let _ = (target, signal);
        false
    }
}

pub fn signal_number(name: &str) -> Option<i32> {
    let number = match name {
        "HUP" => libc::SIGHUP,
        "INT" => libc::SIGINT,
        "QUIT" => libc::SIGQUIT,
        "KILL" => libc::SIGKILL,
        "TERM" => libc::SIGTERM,
        "USR1" => libc::SIGUSR1,
        "USR2" => libc::SIGUSR2,
        "PIPE" => libc::SIGPIPE,
        "CHLD" => libc::SIGCHLD,
        "STOP" => libc::SIGSTOP,
        "CONT" => libc::SIGCONT,
        _ => return None,
    };
    Some(number)
}

/// Run a program to completion and capture its output.
pub fn run(program: &str, args: &[&str]) -> std::io::Result<Output> {
    Command::new(program).args(args).output()
}

/// Spawn a child with piped stdout/stderr.
pub fn spawn(program: &str, args: &[&str]) -> std::io::Result<std::process::Child> {
    Command::new(program)
        .args(args)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
}

pub fn spawn_process(program: &str, args: &[&str]) -> std::io::Result<std::process::Child> {
    spawn(program, args)
}

pub fn sig_int() -> i32 {
    2
}
pub fn sig_term() -> i32 {
    15
}
pub fn sig_kill() -> i32 {
    9
}
pub fn sig_hup() -> i32 {
    1
}
pub fn sig_quit() -> i32 {
    3
}
pub fn sig_usr1() -> i32 {
    30
}
pub fn sig_usr2() -> i32 {
    31
}
pub fn sig_pipe() -> i32 {
    13
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn environment_and_system_information_are_readable() {
        let key = "SAQIMA_STD_RUST_TEST";
        env_set(key, "hello").unwrap();
        assert_eq!(env_get(key).as_deref(), Some("hello"));
        assert!(env_has(key));
        env_unset(key).unwrap();
        assert!(!env_has(key));

        let info = system_info();
        assert_eq!(info.pid, pid());
        assert_eq!(info.cpus, cpu_count());
        assert!(info.pid > 0);
        assert!(!os_name().is_empty());
        assert!(!arch().is_empty());
        assert!(signal_number("TERM").is_some());
        assert!(signal_number("NOT_A_SIGNAL").is_none());
    }

    #[cfg(unix)]
    #[test]
    fn commands_run_and_capture_output() {
        let output = run("/bin/echo", &["hello"]).unwrap();
        assert!(output.status.success());
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "hello");
    }
}
