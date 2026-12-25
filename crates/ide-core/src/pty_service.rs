use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use codenova_common::process::kill_process_group;
use portable_pty::{native_pty_system, ChildKiller, CommandBuilder, MasterPty, PtySize};
use tokio::sync::{mpsc, oneshot};

use crate::cpp_toolchain::bundled_toolchain_dirs;
use crate::error::{IdeError, Result};
use crate::runner_service::decode_utf8_streaming;

const PTY_READ_BUF_SIZE: usize = 8 * 1024;
const PTY_CHANNEL_CAPACITY: usize = 256;

#[derive(Debug, Clone)]
pub enum PtyEvent {
    Data(String),
    Exit(i32),
}

pub fn default_shell_path() -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(pwsh) = crate::cpp_toolchain::find_tool_path(&["powershell.exe"]) {
            return clean_win_path(&pwsh);
        }
        if let Some(cmd_exe) = crate::cpp_toolchain::find_tool_path(&["cmd.exe"]) {
            return clean_win_path(&cmd_exe);
        }
        for dir in bundled_toolchain_dirs() {
            let bash = dir.join("bash.exe");
            if bash.is_file() {
                return clean_win_path(&bash);
            }
        }
        PathBuf::from("cmd.exe")
    }

    #[cfg(not(windows))]
    {
        let _ = bundled_toolchain_dirs;
        if let Some(sh) = std::env::var_os("SHELL") {
            let p = PathBuf::from(sh);
            if p.is_file() {
                return p;
            }
        }
        for fallback in ["/bin/bash", "/bin/sh"] {
            let p = PathBuf::from(fallback);
            if p.is_file() {
                return p;
            }
        }
        PathBuf::from("/bin/sh")
    }
}

#[cfg(windows)]
fn clean_win_path(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    PathBuf::from(codenova_common::fs_safe::strip_windows_verbatim(&raw).into_owned())
}

#[cfg(any(windows, test))]
fn count_dsr_queries(tail: &mut String, chunk: &str) -> usize {
    const DSR: &str = "\x1b[6n";
    let mut combined = String::with_capacity(tail.len() + chunk.len());
    combined.push_str(tail);
    combined.push_str(chunk);
    let mut count = 0usize;
    let mut search_from = 0usize;
    while let Some(pos) = combined[search_from..].find(DSR) {
        count += 1;
        search_from += pos + DSR.len();
    }
    let rem = &combined[search_from..];
    let keep = rem.len().min(DSR.len() - 1);
    let mut start = rem.len() - keep;
    while start < rem.len() && !rem.is_char_boundary(start) {
        start += 1;
    }
    tail.clear();
    tail.push_str(&rem[start..]);
    count
}

pub struct PtySession {
    master: Mutex<Box<dyn MasterPty + Send>>,
    writer: Mutex<Box<dyn Write + Send>>,
    killer: Mutex<Box<dyn ChildKiller + Send + Sync>>,
    child_pid: Option<u32>,
    closed: AtomicBool,
}

impl PtySession {
    pub fn spawn(
        cwd: &Path,
        cols: u16,
        rows: u16,
    ) -> Result<(Arc<Self>, mpsc::Receiver<PtyEvent>)> {
        let pty_system = native_pty_system();
        let size = PtySize {
            rows: rows.clamp(1, 1000),
            cols: cols.clamp(1, 1000),
            pixel_width: 0,
            pixel_height: 0,
        };
        let pair = pty_system
            .openpty(size)
            .map_err(|e| IdeError::internal("PTY_OPEN", format!("failed opening PTY: {e}")))?;

        let shell = default_shell_path();
        let mut cmd = CommandBuilder::new(&shell);
        #[cfg(windows)]
        {
            let is_powershell = shell
                .file_name()
                .and_then(|n| n.to_str())
                .map(|s| {
                    let lower = s.to_ascii_lowercase();
                    lower == "powershell.exe" || lower == "powershell" || lower == "pwsh.exe"
                })
                .unwrap_or(false);
            if is_powershell {
                cmd.arg("-NoLogo");
            }
            let mut paths: Vec<PathBuf> = bundled_toolchain_dirs()
                .into_iter()
                .map(|p| clean_win_path(&p))
                .collect();
            if let Some(existing) = std::env::var_os("PATH") {
                paths.extend(std::env::split_paths(&existing));
            }
            if let Ok(joined) = std::env::join_paths(paths) {
                cmd.env("PATH", joined);
            }
            if cwd.is_dir() {
                cmd.cwd(clean_win_path(cwd));
            }
        }
        #[cfg(not(windows))]
        if cwd.is_dir() {
            cmd.cwd(cwd);
        }
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");

        let mut child = pair.slave.spawn_command(cmd).map_err(|e| {
            IdeError::internal("PTY_SPAWN", format!("failed spawning shell {shell:?}: {e}"))
        })?;
        // Drop slave end immediately so reads observe EOF once the shell exits.
        drop(pair.slave);

        let child_pid = child.process_id();
        let killer = child.clone_killer();
        let mut reader = pair
            .master
            .try_clone_reader()
            .map_err(|e| IdeError::internal("PTY_READER", format!("cloning PTY reader: {e}")))?;
        let writer = pair
            .master
            .take_writer()
            .map_err(|e| IdeError::internal("PTY_WRITER", format!("opening PTY writer: {e}")))?;

        let (tx, rx) = mpsc::channel::<PtyEvent>(PTY_CHANNEL_CAPACITY);
        let (exit_tx, exit_rx) = oneshot::channel::<i32>();
        let exit_sent = Arc::new(AtomicBool::new(false));
        #[cfg(windows)]
        let waiter_tx = tx.clone();
        #[cfg(windows)]
        let waiter_exit_sent = Arc::clone(&exit_sent);

        // Reap the child on a dedicated waiter thread to prevent zombies and capture exit code.
        thread::spawn(move || {
            let code = match child.wait() {
                Ok(status) => status.exit_code() as i32,
                Err(_) => -1,
            };
            let _ = exit_tx.send(code);
            #[cfg(windows)]
            {
                // ConPTY may keep the output pipe open after the child exits until
                // ClosePseudoConsole runs. Drain briefly, then emit Exit so clients
                // do not deadlock waiting on EOF before closing the session.
                thread::sleep(Duration::from_millis(250));
                if !waiter_exit_sent.swap(true, Ordering::AcqRel) {
                    let _ = waiter_tx.blocking_send(PtyEvent::Exit(code));
                }
            }
        });

        let session = Arc::new(Self {
            master: Mutex::new(pair.master),
            writer: Mutex::new(writer),
            killer: Mutex::new(killer),
            child_pid,
            closed: AtomicBool::new(false),
        });

        let session_flag = Arc::clone(&session);
        let reader_exit_sent = Arc::clone(&exit_sent);
        thread::spawn(move || {
            let mut buf = [0u8; PTY_READ_BUF_SIZE];
            let mut pending_utf8 = Vec::new();
            #[cfg(windows)]
            let mut dsr_tail = String::new();
            loop {
                match reader.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        let text = decode_utf8_streaming(&mut pending_utf8, &buf[..n]);
                        #[cfg(windows)]
                        if !text.is_empty() && !session_flag.closed.load(Ordering::Relaxed) {
                            // portable-pty 0.9.0 passes PSEUDOCONSOLE_INHERIT_CURSOR, which
                            // emits ESC[6n and stalls ConPTY output/close until replied to.
                            let hits = count_dsr_queries(&mut dsr_tail, &text);
                            for _ in 0..hits {
                                let _ = session_flag.write(b"\x1b[1;1R");
                            }
                        }
                        if !text.is_empty() && tx.blocking_send(PtyEvent::Data(text)).is_err() {
                            break;
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
            if !pending_utf8.is_empty() && !session_flag.closed.load(Ordering::Relaxed) {
                let tail = String::from_utf8_lossy(&pending_utf8).into_owned();
                let _ = tx.blocking_send(PtyEvent::Data(tail));
            }
            let code = exit_rx.blocking_recv().unwrap_or(-1);
            if !reader_exit_sent.swap(true, Ordering::AcqRel) {
                let _ = tx.blocking_send(PtyEvent::Exit(code));
            }
        });

        Ok((session, rx))
    }

    pub fn write(&self, data: &[u8]) -> Result<()> {
        if self.closed.load(Ordering::Relaxed) {
            return Err(IdeError::bad_request(
                "PTY_CLOSED",
                "terminal session is closed",
            ));
        }
        let mut writer = self.writer.lock().unwrap_or_else(|e| e.into_inner());
        writer
            .write_all(data)
            .map_err(|e| IdeError::internal("PTY_WRITE", e.to_string()))?;
        writer
            .flush()
            .map_err(|e| IdeError::internal("PTY_FLUSH", e.to_string()))?;
        Ok(())
    }

    pub fn resize(&self, cols: i64, rows: i64) -> Result<()> {
        if cols <= 0 || rows <= 0 {
            return Ok(());
        }
        let clamped_cols = cols.clamp(1, 1000) as u16;
        let clamped_rows = rows.clamp(1, 1000) as u16;
        let master = self.master.lock().unwrap_or_else(|e| e.into_inner());
        master
            .resize(PtySize {
                rows: clamped_rows,
                cols: clamped_cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| IdeError::internal("PTY_RESIZE", e.to_string()))
    }

    pub fn kill(&self) {
        if self.closed.swap(true, Ordering::AcqRel) {
            return;
        }
        // Kill the entire process group / session so background jobs spawned in the shell are reaped.
        if let Some(pid) = self.child_pid {
            #[cfg(unix)]
            if let Ok(pgid) = i32::try_from(pid) {
                let mut session_pids = collect_session_pids(pgid);
                signal_pids(&session_pids, libc::SIGHUP);
                let _ = kill_process_group(pgid, libc::SIGHUP);
                signal_pids(&session_pids, libc::SIGTERM);
                let _ = kill_process_group(pgid, libc::SIGTERM);
                let mut killer = self.killer.lock().unwrap_or_else(|e| e.into_inner());
                let _ = killer.kill();
                drop(killer);
                // Brief escalation ensures stubborn background descendants die promptly.
                thread::spawn(move || {
                    thread::sleep(Duration::from_millis(120));
                    for extra in collect_session_pids(pgid) {
                        if !session_pids.contains(&extra) {
                            session_pids.push(extra);
                        }
                    }
                    signal_pids(&session_pids, libc::SIGKILL);
                    let _ = kill_process_group(pgid, libc::SIGKILL);
                });
                return;
            }
            #[cfg(windows)]
            if let Ok(wpid) = i32::try_from(pid) {
                let _ = kill_process_group(wpid, 1);
            }
        }
        let mut killer = self.killer.lock().unwrap_or_else(|e| e.into_inner());
        let _ = killer.kill();
    }
}

#[cfg(unix)]
fn collect_session_pids(target_sid: i32) -> Vec<i32> {
    if target_sid <= 1 {
        return Vec::new();
    }
    let self_pid = std::process::id() as i32;
    let self_sid = unsafe { libc::getsid(0) };
    if self_sid == target_sid {
        return Vec::new();
    }
    let mut pids = Vec::new();
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return pids;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        let Ok(cand_pid) = name_str.parse::<i32>() else {
            continue;
        };
        if cand_pid <= 1 || cand_pid == self_pid {
            continue;
        }
        let stat_path = entry.path().join("stat");
        let Ok(stat) = std::fs::read_to_string(stat_path) else {
            continue;
        };
        let Some(rparen) = stat.rfind(')') else {
            continue;
        };
        // After ") ": state(0), ppid(1), pgrp(2), session(3).
        let fields: Vec<&str> = stat[rparen + 1..].split_whitespace().collect();
        if fields.len() < 4 {
            continue;
        }
        let pgrp = fields[2].parse::<i32>().unwrap_or(0);
        let sid = fields[3].parse::<i32>().unwrap_or(0);
        if sid == target_sid || pgrp == target_sid {
            pids.push(cand_pid);
        }
    }
    pids
}

#[cfg(unix)]
fn signal_pids(pids: &[i32], signal: i32) {
    let self_pid = std::process::id() as i32;
    for &pid in pids {
        if pid > 1 && pid != self_pid {
            unsafe {
                let _ = libc::kill(pid, signal);
            }
        }
    }
}

impl Drop for PtySession {
    fn drop(&mut self) {
        self.kill();
    }
}

#[derive(Clone, Default)]
pub struct PtyManager {
    sessions: Arc<Mutex<HashMap<String, Arc<PtySession>>>>,
}

impl PtyManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn spawn_session(
        &self,
        id: String,
        cwd: &Path,
        cols: u16,
        rows: u16,
    ) -> Result<(Arc<PtySession>, mpsc::Receiver<PtyEvent>)> {
        // Replace and cleanly kill any prior session sharing the same id.
        let prev = self
            .sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&id);
        if let Some(old) = prev {
            old.kill();
        }
        let (session, rx) = PtySession::spawn(cwd, cols, rows)?;
        self.sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id, Arc::clone(&session));
        Ok((session, rx))
    }

    pub fn remove_and_kill(&self, id: &str) {
        let removed = self
            .sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(id);
        if let Some(session) = removed {
            session.kill();
        }
    }

    pub fn kill_all(&self) {
        let all: Vec<Arc<PtySession>> = self
            .sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .drain()
            .map(|(_, s)| s)
            .collect();
        for session in all {
            session.kill();
        }
    }
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    #[tokio::test]
    async fn pty_echo_resize_and_exit() {
        let tmp = TempDir::new().unwrap();
        let mgr = PtyManager::new();
        let (session, mut rx) = mgr.spawn_session("t1".into(), tmp.path(), 80, 24).unwrap();

        session.resize(120, 36).unwrap();
        // Extreme values must not crash or kill the PTY.
        session.resize(0, -5).unwrap();
        session.resize(9999, 9999).unwrap();

        session
            .write(b"echo CNVA_PTY_TEST_OK\r\nexit 5\r\n")
            .unwrap();

        let mut output = String::new();
        let mut exit_code = None;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
        while tokio::time::Instant::now() < deadline {
            if let Ok(Some(ev)) = tokio::time::timeout(Duration::from_secs(2), rx.recv()).await {
                match ev {
                    PtyEvent::Data(s) => output.push_str(&s),
                    PtyEvent::Exit(c) => {
                        exit_code = Some(c);
                        break;
                    }
                }
            }
        }
        assert!(output.contains("CNVA_PTY_TEST_OK"), "pty output={output:?}");
        assert_eq!(exit_code, Some(5));
        mgr.kill_all();
    }

    #[test]
    fn count_dsr_queries_handles_split_and_multiple_queries() {
        let mut tail = String::new();
        assert_eq!(count_dsr_queries(&mut tail, "hello"), 0);
        assert_eq!(count_dsr_queries(&mut tail, "abc\x1b["), 0);
        assert_eq!(count_dsr_queries(&mut tail, "6nxyz\x1b[6n\x1b[6n"), 3);
        assert_eq!(count_dsr_queries(&mut tail, "tiếng Việt\x1b"), 0);
        assert_eq!(count_dsr_queries(&mut tail, "[6n"), 1);
    }
}
