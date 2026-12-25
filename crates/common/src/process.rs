use std::io::{ErrorKind, Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

#[cfg(unix)]
use std::os::unix::process::{CommandExt, ExitStatusExt};

use crate::error::{CommonError, Result};

pub const DEFAULT_MAX_OUTPUT_BYTES: usize = 16 * 1024 * 1024;
const STREAM_CHUNK_BYTES: usize = 16 * 1024;
const POLL_INTERVAL: Duration = Duration::from_millis(10);
#[cfg(unix)]
const TIMEOUT_GRACE_DURATION: Duration = Duration::from_millis(150);

#[derive(Debug, Clone, Default)]
pub struct ProcessOptions {
    pub cwd: Option<PathBuf>,
    /// When `true`, clears the inherited environment before applying `env_override`.
    /// Callers must pass an absolute `argv[0]` if `PATH` is not re-added (note: on Unix,
    /// glibc `execvp` may still fall back to `_CS_PATH` such as `/bin:/usr/bin` for bare
    /// system binaries when `PATH` is unset in `envp`).
    pub env_clear: bool,
    /// Applied strictly after `env_clear`. Keys must be non-empty and free of `'='` and NUL.
    pub env_override: Vec<(String, String)>,
    pub stdin_data: Option<Vec<u8>>,
    pub timeout: Option<Duration>,
    /// Per-stream retained cap (`None` uses `DEFAULT_MAX_OUTPUT_BYTES`).
    /// Streams continue draining past the cap to avoid pipe deadlocks.
    pub max_output_bytes: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessOutput {
    pub exit_code: Option<i32>,
    pub signal: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub stdout_truncated: bool,
    pub stderr_truncated: bool,
    pub timed_out: bool,
    pub duration: Duration,
    pub pgid: i32,
}

#[cfg(windows)]
struct JobObjectGuard(windows_sys::Win32::Foundation::HANDLE);

#[cfg(windows)]
impl JobObjectGuard {
    fn new_kill_on_close() -> Option<Self> {
        use windows_sys::Win32::System::JobObjects::{
            CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        };

        let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if handle.is_null() {
            return None;
        }
        let guard = Self(handle);
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let ok = unsafe {
            SetInformationJobObject(
                guard.0,
                JobObjectExtendedLimitInformation,
                (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        if ok == 0 {
            return None;
        }
        Some(guard)
    }

    fn assign_process(&self, child: &std::process::Child) -> bool {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::HANDLE;
        use windows_sys::Win32::System::JobObjects::AssignProcessToJobObject;

        let proc_handle = child.as_raw_handle() as HANDLE;
        unsafe { AssignProcessToJobObject(self.0, proc_handle) != 0 }
    }

    fn terminate(&self, exit_code: u32) -> bool {
        use windows_sys::Win32::System::JobObjects::TerminateJobObject;
        unsafe { TerminateJobObject(self.0, exit_code) != 0 }
    }
}

#[cfg(windows)]
impl Drop for JobObjectGuard {
    fn drop(&mut self) {
        use windows_sys::Win32::Foundation::CloseHandle;
        if !self.0.is_null() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

#[cfg(windows)]
fn terminate_windows_tree(pid: u32) -> Result<()> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenProcess, TerminateProcess, PROCESS_TERMINATE};

    // Resolve System32\taskkill.exe via %SystemRoot% to avoid exe-dir/CWD search-order hijack.
    // Invoke directly via argv (never cmd.exe /c) to terminate child + descendants.
    let taskkill_bin = std::env::var_os("SystemRoot")
        .filter(|root| !root.is_empty() && std::path::Path::new(root).is_absolute())
        .map(|root| PathBuf::from(root).join("System32").join("taskkill.exe"))
        .unwrap_or_else(|| PathBuf::from("taskkill"));
    let taskkill_res = Command::new(taskkill_bin)
        .args(["/T", "/F", "/PID", &pid.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    if matches!(taskkill_res, Ok(status) if status.success()) {
        return Ok(());
    }

    // Fallback: terminate the root PID directly if taskkill is unavailable or raced exit.
    let handle = unsafe { OpenProcess(PROCESS_TERMINATE, 0, pid) };
    if handle.is_null() {
        return Ok(());
    }
    let ok = unsafe { TerminateProcess(handle, 1) };
    let err = if ok == 0 {
        Some(std::io::Error::last_os_error())
    } else {
        None
    };
    unsafe {
        let _ = CloseHandle(handle);
    }
    if let Some(e) = err {
        // Process may have exited between OpenProcess and TerminateProcess.
        if e.raw_os_error() == Some(5) {
            return Ok(());
        }
        return Err(CommonError::Process(format!(
            "TerminateProcess({pid}) failed: {e}"
        )));
    }
    Ok(())
}

/// Sends a POSIX signal to an entire process group on Unix, or terminates the process tree
/// (`taskkill /T /F /PID` with `TerminateProcess` fallback) on Windows when `signal != 0`.
///
/// Rejects `pgid <= 0` and `signal < 0`. Treats already-exited targets (`ESRCH`) as `Ok(())`.
/// Note: on Windows, `signal == 0` is currently a no-op returning `Ok(())` without probing
/// whether the PID exists or is accessible.
pub fn kill_process_group(pgid: i32, signal: i32) -> Result<()> {
    if pgid <= 0 {
        return Err(CommonError::InvalidArgument(format!(
            "pgid must be positive, got {pgid}"
        )));
    }
    if signal < 0 {
        return Err(CommonError::InvalidArgument(format!(
            "signal must be non-negative, got {signal}"
        )));
    }

    #[cfg(unix)]
    {
        let rc = unsafe { libc::killpg(pgid, signal) };
        if rc == 0 {
            return Ok(());
        }
        let err = std::io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::ESRCH) {
            return Ok(());
        }
        Err(CommonError::Process(format!(
            "killpg({pgid}, {signal}) failed: {err}"
        )))
    }

    #[cfg(windows)]
    {
        if signal == 0 {
            return Ok(());
        }
        terminate_windows_tree(pgid as u32)
    }

    #[cfg(not(any(unix, windows)))]
    {
        Err(CommonError::Process(
            "kill_process_group is not supported on this platform".into(),
        ))
    }
}

fn spawn_drain_thread<R: Read + Send + 'static>(
    mut reader: R,
    max_bytes: usize,
) -> thread::JoinHandle<(Vec<u8>, bool, Option<std::io::Error>)> {
    thread::spawn(move || {
        let mut captured = Vec::new();
        let mut truncated = false;
        let mut buf = vec![0u8; STREAM_CHUNK_BYTES];
        loop {
            match reader.read(&mut buf) {
                Ok(0) => return (captured, truncated, None),
                Ok(n) => {
                    if captured.len() < max_bytes {
                        let room = max_bytes - captured.len();
                        let take = room.min(n);
                        captured.extend_from_slice(&buf[..take]);
                        if take < n {
                            truncated = true;
                        }
                    } else {
                        truncated = true;
                    }
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => return (captured, truncated, Some(e)),
            }
        }
    })
}

#[cfg(unix)]
fn leader_is_zombie(pid: i32) -> bool {
    #[cfg(target_os = "linux")]
    {
        if let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) {
            if let Some(idx) = stat.rfind(')') {
                return stat[idx + 1..].trim_start().starts_with('Z');
            }
        }
        false
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = pid;
        false
    }
}

/// Runs `argv` directly via OS exec (never through `/bin/sh -c` or `cmd.exe /c`) inside its own
/// process group (`process_group(0)` on Unix; `CREATE_NEW_PROCESS_GROUP` + Job Object on Windows),
/// draining stdout/stderr/stdin on dedicated threads and reaping the child cleanly on exit or timeout.
///
/// Note on Unix: deadline enforcement also covers same-PGID descendants that hold inherited
/// stdout/stderr/stdin pipes open after the leader exits. However, if an adversarial child
/// explicitly calls `setsid()` and keeps inherited pipes open past timeout, `killpg` cannot reach
/// the detached session and joining the I/O threads waits for it to close those pipes (so
/// `duration` still reflects total wall time).
/// Note on Windows: `JobObjectGuard` is assigned immediately after `spawn()`; a grandchild
/// spawned inside that brief pre-assignment window may escape the job object (the
/// `taskkill /T /F /PID` fallback runs if job assignment fails, or if the leader times out and job
/// termination fails).
pub fn run_command(argv: &[String], opts: &ProcessOptions) -> Result<ProcessOutput> {
    if argv.is_empty() || argv[0].is_empty() {
        return Err(CommonError::InvalidArgument(
            "argv must contain a non-empty program name".into(),
        ));
    }
    for (idx, arg) in argv.iter().enumerate() {
        if arg.bytes().any(|b| b == 0) {
            return Err(CommonError::InvalidArgument(format!(
                "argv[{idx}] contains NUL byte"
            )));
        }
    }
    for (key, val) in &opts.env_override {
        if key.is_empty() || key.bytes().any(|b| b == 0 || b == b'=') || val.bytes().any(|b| b == 0)
        {
            return Err(CommonError::InvalidArgument(
                "env_override contains empty key, '=', or NUL byte".into(),
            ));
        }
    }

    let mut cmd = Command::new(&argv[0]);
    cmd.args(&argv[1..]);
    if let Some(cwd) = &opts.cwd {
        cmd.current_dir(cwd);
    }
    if opts.env_clear {
        cmd.env_clear();
    }
    if !opts.env_override.is_empty() {
        cmd.envs(
            opts.env_override
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str())),
        );
    }

    cmd.stdin(if opts.stdin_data.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    });
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());

    #[cfg(unix)]
    cmd.process_group(0);

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as WinCommandExt;
        use windows_sys::Win32::System::Threading::CREATE_NEW_PROCESS_GROUP;
        cmd.creation_flags(CREATE_NEW_PROCESS_GROUP);
    }

    let start = Instant::now();
    let deadline = opts.timeout.and_then(|d| start.checked_add(d));
    let max_bytes = opts.max_output_bytes.unwrap_or(DEFAULT_MAX_OUTPUT_BYTES);

    let mut child = cmd
        .spawn()
        .map_err(|e| CommonError::io(format!("spawning {:?}", argv[0]), e))?;
    let pgid = match i32::try_from(child.id()) {
        Ok(id) => id,
        Err(_) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(CommonError::Process(
                "spawned child PID overflows i32".into(),
            ));
        }
    };

    #[cfg(windows)]
    let job_guard = JobObjectGuard::new_kill_on_close().filter(|j| j.assign_process(&child));

    let stdin_handle = if let Some(data) = opts.stdin_data.clone() {
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| CommonError::Process("failed to capture child stdin".into()))?;
        Some(thread::spawn(move || {
            let mut offset = 0usize;
            while offset < data.len() {
                match stdin.write(&data[offset..]) {
                    Ok(0) => break,
                    Ok(n) => offset += n,
                    Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                    Err(e) if e.kind() == ErrorKind::BrokenPipe => break,
                    Err(e) => return Some(e),
                }
            }
            drop(stdin);
            None
        }))
    } else {
        None
    };

    let stdout_pipe = match child.stdout.take() {
        Some(s) => s,
        None => {
            let _ = child.wait();
            return Err(CommonError::Process(
                "failed to capture child stdout".into(),
            ));
        }
    };
    let stderr_pipe = match child.stderr.take() {
        Some(s) => s,
        None => {
            let _ = child.wait();
            return Err(CommonError::Process(
                "failed to capture child stderr".into(),
            ));
        }
    };

    let stdout_handle = spawn_drain_thread(stdout_pipe, max_bytes);
    let stderr_handle = spawn_drain_thread(stderr_pipe, max_bytes);

    let mut timed_out = false;
    let mut backoff = Duration::from_millis(5);
    let max_backoff = Duration::from_millis(20);

    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if let Some(dl) = deadline {
                    let now = Instant::now();
                    if now >= dl {
                        timed_out = true;
                        #[cfg(unix)]
                        {
                            let _ = kill_process_group(pgid, libc::SIGTERM);
                            // Keep leader unreaped during grace wait so its PID/PGID
                            // cannot be reused before unconditional SIGKILL below.
                            let grace_end = now.checked_add(TIMEOUT_GRACE_DURATION);
                            while let Some(ge) = grace_end {
                                if leader_is_zombie(pgid) || Instant::now() >= ge {
                                    break;
                                }
                                thread::sleep(Duration::from_millis(10));
                            }
                            let _ = kill_process_group(pgid, libc::SIGKILL);
                        }
                        #[cfg(windows)]
                        {
                            let killed_by_job =
                                job_guard.as_ref().map(|j| j.terminate(1)).unwrap_or(false);
                            if !killed_by_job {
                                let _ = terminate_windows_tree(pgid as u32);
                            }
                        }
                        #[cfg(not(any(unix, windows)))]
                        {
                            let _ = child.kill();
                        }
                        break child
                            .wait()
                            .map_err(|e| CommonError::io("reaping timed-out child", e))?;
                    }
                    let sleep_for = backoff.min(dl.saturating_duration_since(now));
                    thread::sleep(sleep_for);
                } else {
                    thread::sleep(backoff);
                }
                backoff = (backoff * 2).min(max_backoff);
            }
            Err(e) => {
                #[cfg(unix)]
                let _ = kill_process_group(pgid, libc::SIGKILL);
                #[cfg(windows)]
                {
                    let killed_by_job = job_guard.as_ref().map(|j| j.terminate(1)).unwrap_or(false);
                    if !killed_by_job {
                        let _ = terminate_windows_tree(pgid as u32);
                    }
                }
                let _ = child.wait();
                return Err(CommonError::io("waiting for child process", e));
            }
        }
    };

    if !timed_out {
        if let Some(dl) = deadline {
            let io_finished = || {
                stdout_handle.is_finished()
                    && stderr_handle.is_finished()
                    && stdin_handle.as_ref().is_none_or(|h| h.is_finished())
            };
            while !io_finished() {
                let now = Instant::now();
                if now >= dl {
                    timed_out = true;
                    #[cfg(unix)]
                    {
                        // Leader is already reaped, but POSIX preserves `pgid` while any
                        // same-PGID descendant stays alive. A `setsid()` detached session is out of
                        // PGID scope; the joins below wait for it to close inherited pipes so
                        // `duration` still reflects total wall time.
                        let _ = kill_process_group(pgid, libc::SIGTERM);
                        let grace_end = now.checked_add(TIMEOUT_GRACE_DURATION);
                        while !io_finished() {
                            let Some(ge) = grace_end else {
                                break;
                            };
                            let gnow = Instant::now();
                            if gnow >= ge {
                                break;
                            }
                            thread::sleep(POLL_INTERVAL.min(ge.saturating_duration_since(gnow)));
                        }
                        if !io_finished() {
                            let _ = kill_process_group(pgid, libc::SIGKILL);
                        }
                    }
                    #[cfg(windows)]
                    {
                        // Prefer the kernel Job Object handle to avoid PID reuse after leader exit;
                        // fall back to `terminate_windows_tree` only when no job object is attached.
                        if let Some(job) = job_guard.as_ref() {
                            let _ = job.terminate(1);
                        } else {
                            let _ = terminate_windows_tree(pgid as u32);
                        }
                    }
                    break;
                }
                thread::sleep(POLL_INTERVAL.min(dl.saturating_duration_since(now)));
            }
        }
    }

    let (stdout, stdout_truncated, stdout_err) = stdout_handle
        .join()
        .map_err(|_| CommonError::Process("stdout reader thread panicked".into()))?;
    let (stderr, stderr_truncated, stderr_err) = stderr_handle
        .join()
        .map_err(|_| CommonError::Process("stderr reader thread panicked".into()))?;
    if let Some(h) = stdin_handle {
        let _ = h.join();
    }

    let duration = start.elapsed();

    if let Some(e) = stdout_err {
        return Err(CommonError::io("reading child stdout", e));
    }
    if let Some(e) = stderr_err {
        return Err(CommonError::io("reading child stderr", e));
    }

    #[cfg(unix)]
    let signal = status.signal();
    #[cfg(not(unix))]
    let signal = None;

    Ok(ProcessOutput {
        exit_code: status.code(),
        signal,
        stdout,
        stderr,
        stdout_truncated,
        stderr_truncated,
        timed_out,
        duration,
        pgid,
    })
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use tempfile::TempDir;

    use super::*;

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|i| (*i).to_string()).collect()
    }

    #[cfg(unix)]
    fn pid_is_gone_or_zombie(pid: i32) -> bool {
        let rc = unsafe { libc::kill(pid, 0) };
        if rc != 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH) {
            return true;
        }
        leader_is_zombie(pid)
    }

    #[test]
    fn rejects_empty_argv_and_nul_bytes() {
        let opts = ProcessOptions::default();
        assert!(matches!(
            run_command(&[], &opts),
            Err(CommonError::InvalidArgument(_))
        ));
        assert!(matches!(
            run_command(&s(&[""]), &opts),
            Err(CommonError::InvalidArgument(_))
        ));
        assert!(matches!(
            run_command(&s(&["/bin/echo", "a\0b"]), &opts),
            Err(CommonError::InvalidArgument(_))
        ));
        let bad_env = ProcessOptions {
            env_override: vec![("KEY".into(), "VAL\0UE".into())],
            ..Default::default()
        };
        assert!(matches!(
            run_command(&s(&["/bin/echo", "ok"]), &bad_env),
            Err(CommonError::InvalidArgument(_))
        ));

        for (k, v) in [
            ("FOO=BAR", "baz"),
            ("PATH=/tmp/evil", "/usr/bin"),
            ("=LEADING_EQ", "val"),
            ("", "val"),
            ("BAD\0KEY", "val"),
        ] {
            let smuggle_env = ProcessOptions {
                env_override: vec![(k.into(), v.into())],
                ..Default::default()
            };
            assert!(
                matches!(
                    run_command(&s(&["/bin/echo", "ok"]), &smuggle_env),
                    Err(CommonError::InvalidArgument(_))
                ),
                "expected InvalidArgument for env key {k:?}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn duration_includes_drain_thread_join_latency() {
        let script = r#"
import subprocess, sys
subprocess.Popen([sys.executable, "-c", "import time; time.sleep(0.25)"])
"#;
        let out = run_command(
            &s(&["/usr/bin/python3", "-c", script]),
            &ProcessOptions::default(),
        )
        .unwrap();
        assert_eq!(out.exit_code, Some(0));
        assert!(
            out.duration >= Duration::from_millis(200),
            "expected duration to include pipe drain wait (>=200ms), got {:?}",
            out.duration
        );
    }

    #[cfg(unix)]
    #[test]
    fn shell_metacharacters_are_passed_verbatim() {
        let dir = TempDir::new().unwrap();
        let pwn = dir.path().join("pwned");
        let payloads = [
            format!("$(touch {})", pwn.display()),
            format!("x; touch {}", pwn.display()),
            format!("`touch {}`", pwn.display()),
        ];

        for payload in payloads {
            let out =
                run_command(&s(&["/bin/echo", &payload]), &ProcessOptions::default()).unwrap();
            assert_eq!(out.exit_code, Some(0));
            assert!(!out.timed_out);
            assert_eq!(String::from_utf8_lossy(&out.stdout), format!("{payload}\n"));
            assert!(!pwn.exists(), "shell metacharacter executed: {payload}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn cwd_and_env_clear_with_override() {
        let dir = TempDir::new().unwrap();
        let opts = ProcessOptions {
            cwd: Some(dir.path().to_path_buf()),
            env_clear: true,
            env_override: vec![("CODENOVA_TEST".into(), "hello-env".into())],
            ..Default::default()
        };
        let out = run_command(&s(&["/usr/bin/env"]), &opts).unwrap();
        assert_eq!(out.exit_code, Some(0));
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(
            text.contains("CODENOVA_TEST=hello-env"),
            "env output: {text}"
        );
        assert!(
            !text.contains("HOME="),
            "expected HOME cleared, got: {text}"
        );

        let pwd_out = run_command(&s(&["/bin/pwd"]), &opts).unwrap();
        assert_eq!(
            String::from_utf8_lossy(&pwd_out.stdout).trim(),
            std::fs::canonicalize(dir.path()).unwrap().to_string_lossy()
        );
    }

    #[cfg(unix)]
    #[test]
    fn stdin_round_trip_large_and_early_exit_broken_pipe() {
        let opts = ProcessOptions {
            stdin_data: Some(b"hello stdin\n".to_vec()),
            ..Default::default()
        };
        let out = run_command(&s(&["/bin/cat"]), &opts).unwrap();
        assert_eq!(out.exit_code, Some(0));
        assert_eq!(out.stdout, b"hello stdin\n");

        let big = vec![b'Z'; 220 * 1024];
        let big_opts = ProcessOptions {
            stdin_data: Some(big.clone()),
            ..Default::default()
        };
        let big_out = run_command(&s(&["/bin/cat"]), &big_opts).unwrap();
        assert_eq!(big_out.exit_code, Some(0));
        assert_eq!(big_out.stdout.len(), big.len());
        assert_eq!(big_out.stdout, big);

        let early_opts = ProcessOptions {
            stdin_data: Some(vec![b'X'; 220 * 1024]),
            ..Default::default()
        };
        let early_out = run_command(&s(&["/bin/true"]), &early_opts).unwrap();
        assert_eq!(early_out.exit_code, Some(0));
    }

    #[cfg(unix)]
    #[test]
    fn simultaneous_large_stdout_and_stderr_do_not_deadlock() {
        let script = r#"
import sys
sys.stdout.buffer.write(b'O' * (200 * 1024))
sys.stdout.buffer.flush()
sys.stderr.buffer.write(b'E' * (200 * 1024))
sys.stderr.buffer.flush()
"#;
        let opts = ProcessOptions {
            timeout: Some(Duration::from_secs(10)),
            ..Default::default()
        };
        let out = run_command(&s(&["/usr/bin/python3", "-c", script]), &opts).unwrap();
        assert_eq!(out.exit_code, Some(0));
        assert!(!out.timed_out);
        assert_eq!(out.stdout.len(), 200 * 1024);
        assert_eq!(out.stderr.len(), 200 * 1024);
        assert!(!out.stdout_truncated);
        assert!(!out.stderr_truncated);
    }

    #[cfg(unix)]
    #[test]
    fn output_truncation_cap_drains_cleanly() {
        let script = "import sys; sys.stdout.buffer.write(b'A' * (100 * 1024))";
        let opts = ProcessOptions {
            max_output_bytes: Some(1024),
            timeout: Some(Duration::from_secs(5)),
            ..Default::default()
        };
        let out = run_command(&s(&["/usr/bin/python3", "-c", script]), &opts).unwrap();
        assert_eq!(out.exit_code, Some(0));
        assert_eq!(out.stdout.len(), 1024);
        assert!(out.stdout_truncated);
        assert!(!out.stderr_truncated);
    }

    #[cfg(unix)]
    #[test]
    fn timeout_kills_child_and_grandchild_without_zombies() {
        let script = r#"
sleep 30 &
gc=$!
echo "$gc"
wait "$gc"
"#;
        let opts = ProcessOptions {
            timeout: Some(Duration::from_millis(300)),
            ..Default::default()
        };
        let out = run_command(&s(&["/bin/bash", "-c", script]), &opts).unwrap();
        assert!(out.timed_out);
        assert!(out.exit_code.is_none());
        assert!(
            matches!(out.signal, Some(libc::SIGTERM) | Some(libc::SIGKILL)),
            "expected SIGTERM or SIGKILL, got {:?}",
            out.signal
        );

        let gc_str = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let gc_pid: i32 = gc_str
            .parse()
            .unwrap_or_else(|e| panic!("expected grandchild pid in {gc_str:?}: {e}"));

        let mut dead = false;
        for _ in 0..40 {
            if pid_is_gone_or_zombie(gc_pid) && pid_is_gone_or_zombie(out.pgid) {
                dead = true;
                break;
            }
            thread::sleep(Duration::from_millis(25));
        }
        assert!(
            dead,
            "child {} or grandchild {} survived timeout killpg",
            out.pgid, gc_pid
        );

        // Even when child and grandchild ignore SIGTERM, unconditional SIGKILL reaps both.
        let stubborn = r#"
trap '' TERM
(trap '' TERM; exec sleep 30) &
gc=$!
echo "$gc"
wait "$gc"
"#;
        let stubborn_out = run_command(&s(&["/bin/bash", "-c", stubborn]), &opts).unwrap();
        assert!(stubborn_out.timed_out);
        assert!(stubborn_out.exit_code.is_none());
        assert_eq!(stubborn_out.signal, Some(libc::SIGKILL));
        let stubborn_gc: i32 = String::from_utf8_lossy(&stubborn_out.stdout)
            .trim()
            .parse()
            .unwrap();
        let mut stubborn_dead = false;
        for _ in 0..40 {
            if pid_is_gone_or_zombie(stubborn_gc) && pid_is_gone_or_zombie(stubborn_out.pgid) {
                stubborn_dead = true;
                break;
            }
            thread::sleep(Duration::from_millis(25));
        }
        assert!(
            stubborn_dead,
            "SIGTERM-ignoring child {} or grandchild {} survived SIGKILL",
            stubborn_out.pgid, stubborn_gc
        );
    }

    #[cfg(unix)]
    #[test]
    fn nonzero_exit_vs_signal_kill() {
        let exit_out = run_command(
            &s(&["/usr/bin/python3", "-c", "import sys; sys.exit(42)"]),
            &ProcessOptions::default(),
        )
        .unwrap();
        assert_eq!(exit_out.exit_code, Some(42));
        assert_eq!(exit_out.signal, None);
        assert!(!exit_out.timed_out);

        let sig_out = run_command(
            &s(&[
                "/usr/bin/python3",
                "-c",
                "import os, signal; os.kill(os.getpid(), signal.SIGKILL)",
            ]),
            &ProcessOptions::default(),
        )
        .unwrap();
        assert_eq!(sig_out.exit_code, None);
        assert_eq!(sig_out.signal, Some(libc::SIGKILL));
        assert!(!sig_out.timed_out);
    }

    #[test]
    fn kill_process_group_guards_and_esrch() {
        assert!(matches!(
            kill_process_group(0, 15),
            Err(CommonError::InvalidArgument(_))
        ));
        assert!(matches!(
            kill_process_group(-1, 15),
            Err(CommonError::InvalidArgument(_))
        ));
        assert!(matches!(
            kill_process_group(i32::MIN, 15),
            Err(CommonError::InvalidArgument(_))
        ));
        assert!(matches!(
            kill_process_group(12345, -1),
            Err(CommonError::InvalidArgument(_))
        ));
        #[cfg(unix)]
        {
            assert!(kill_process_group(999_999, 0).is_ok());
        }
    }

    #[cfg(unix)]
    fn assert_pid_dead_soon(pid: i32, label: &str) {
        for _ in 0..40 {
            if pid_is_gone_or_zombie(pid) {
                return;
            }
            thread::sleep(Duration::from_millis(25));
        }
        panic!("{label}: grandchild pid {pid} survived timeout termination");
    }

    #[cfg(unix)]
    #[test]
    fn timeout_kills_same_pgid_io_holders_after_leader_exit() {
        let timeout = Some(Duration::from_millis(200));
        let max_elapsed = Duration::from_millis(900);

        // 1. Same-PGID stdout holder (leader exits immediately).
        let stdout_script = r#"
import os, sys, time
pid = os.fork()
if pid == 0:
    time.sleep(1.2)
    sys.stdout.write("SAME_PGID_LATE\n")
    sys.stdout.flush()
    os._exit(0)
else:
    print(pid, flush=True)
    os._exit(0)
"#;
        let out = run_command(
            &s(&["/usr/bin/python3", "-c", stdout_script]),
            &ProcessOptions {
                timeout,
                ..Default::default()
            },
        )
        .unwrap();
        assert!(out.timed_out, "expected stdout holder to time out");
        assert_eq!(out.exit_code, Some(0));
        assert!(
            out.duration < max_elapsed,
            "stdout holder bypassed timeout: {:?}",
            out.duration
        );
        let stdout_text = String::from_utf8_lossy(&out.stdout);
        assert!(
            !stdout_text.contains("SAME_PGID_LATE"),
            "late stdout should have been stopped: {stdout_text:?}"
        );
        let gc_stdout: i32 = stdout_text.trim().parse().unwrap();
        assert_pid_dead_soon(gc_stdout, "stdout");

        // 2. Same-PGID stderr-only holder (stdout closed immediately).
        let stderr_script = r#"
import os, sys, time
pid = os.fork()
if pid == 0:
    os.close(1)
    time.sleep(1.2)
    sys.stderr.write("ERR_LATE\n")
    sys.stderr.flush()
    os._exit(0)
else:
    sys.stderr.write(f"{pid}\n")
    sys.stderr.flush()
    os.close(1)
    os._exit(0)
"#;
        let err_out = run_command(
            &s(&["/usr/bin/python3", "-c", stderr_script]),
            &ProcessOptions {
                timeout,
                ..Default::default()
            },
        )
        .unwrap();
        assert!(err_out.timed_out, "expected stderr-only holder to time out");
        assert_eq!(err_out.exit_code, Some(0));
        assert!(
            err_out.duration < max_elapsed,
            "stderr-only holder bypassed timeout: {:?}",
            err_out.duration
        );
        let stderr_text = String::from_utf8_lossy(&err_out.stderr);
        assert!(
            !stderr_text.contains("ERR_LATE"),
            "late stderr should have been stopped: {stderr_text:?}"
        );
        let gc_stderr: i32 = stderr_text.trim().parse().unwrap();
        assert_pid_dead_soon(gc_stderr, "stderr-only");

        // 3. Same-PGID stdin-only holder with 512 KiB stdin (stdout & stderr closed).
        let tmp = TempDir::new().unwrap();
        let pid_file = tmp.path().join("gc_stdin.pid");
        let stdin_script = r#"
import os, sys, time
pid = os.fork()
if pid == 0:
    os.close(1)
    os.close(2)
    time.sleep(1.2)
    os._exit(0)
else:
    with open(sys.argv[1], "w") as f:
        f.write(str(pid))
        f.flush()
    os.close(1)
    os.close(2)
    os._exit(0)
"#;
        let in_out = run_command(
            &s(&[
                "/usr/bin/python3",
                "-c",
                stdin_script,
                &pid_file.to_string_lossy(),
            ]),
            &ProcessOptions {
                timeout,
                stdin_data: Some(vec![b'S'; 512 * 1024]),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(in_out.timed_out, "expected stdin-only holder to time out");
        assert_eq!(in_out.exit_code, Some(0));
        assert!(
            in_out.duration < max_elapsed,
            "stdin-only holder bypassed timeout: {:?}",
            in_out.duration
        );
        let gc_stdin: i32 = std::fs::read_to_string(&pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert_pid_dead_soon(gc_stdin, "stdin-only");

        // 4. Same-PGID SIGTERM-ignoring stdout holder escalates to SIGKILL after grace period.
        let ignore_term_script = r#"
import os, signal, sys, time
pid = os.fork()
if pid == 0:
    signal.signal(signal.SIGTERM, signal.SIG_IGN)
    time.sleep(1.2)
    sys.stdout.write("TERM_IGNORED_LATE\n")
    sys.stdout.flush()
    os._exit(0)
else:
    print(pid, flush=True)
    os._exit(0)
"#;
        let term_out = run_command(
            &s(&["/usr/bin/python3", "-c", ignore_term_script]),
            &ProcessOptions {
                timeout,
                ..Default::default()
            },
        )
        .unwrap();
        assert!(
            term_out.timed_out,
            "expected SIGTERM-ignoring holder to time out"
        );
        assert_eq!(term_out.exit_code, Some(0));
        assert!(
            term_out.duration < max_elapsed,
            "SIGTERM-ignoring holder bypassed timeout: {:?}",
            term_out.duration
        );
        let term_text = String::from_utf8_lossy(&term_out.stdout);
        assert!(
            !term_text.contains("TERM_IGNORED_LATE"),
            "SIGTERM-ignoring grandchild should have been killed: {term_text:?}"
        );
        let gc_term: i32 = term_text.trim().parse().unwrap();
        assert_pid_dead_soon(gc_term, "SIGTERM-ignoring stdout");
    }
}
