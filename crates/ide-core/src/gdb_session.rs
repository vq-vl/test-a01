use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use codenova_common::fs_safe::{ensure_dir, resolve_contained_path, strip_windows_verbatim};
use codenova_common::process::kill_process_group;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{broadcast, oneshot, Mutex};

use crate::cpp_toolchain::{exe_name, find_tool_path, resolve_compiler, GDB_CANDIDATES};
use crate::error::{IdeError, Result};
#[cfg(unix)]
use crate::runner_service::decode_utf8_streaming;
#[cfg(windows)]
use crate::runner_service::SharedJobObject;
use crate::runner_service::{configure_process_group, terminate_process_tree, RunnerService};
use crate::workspace_service::relative_slash_path;

const GDB_CMD_TIMEOUT: Duration = Duration::from_secs(6);
const GDB_BUILD_TIMEOUT: Duration = Duration::from_secs(30);
const GDB_MAX_STACK_FRAMES: usize = 50;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DebugEvent {
    #[serde(rename_all = "camelCase")]
    DebugEvent {
        event: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        signal: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        signal_name: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        exit_code: Option<i32>,
        #[serde(skip_serializing_if = "Option::is_none")]
        frame: Option<DebugFrame>,
        #[serde(skip_serializing_if = "Option::is_none")]
        stream: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        data: Option<String>,
    },
}

impl DebugEvent {
    fn stopped(
        reason: Option<String>,
        signal: Option<String>,
        signal_name: Option<String>,
        frame: Option<DebugFrame>,
    ) -> Self {
        Self::DebugEvent {
            event: "stopped".to_string(),
            reason,
            signal,
            signal_name,
            exit_code: None,
            frame,
            stream: None,
            data: None,
        }
    }

    fn running() -> Self {
        Self::DebugEvent {
            event: "running".to_string(),
            reason: None,
            signal: None,
            signal_name: None,
            exit_code: None,
            frame: None,
            stream: None,
            data: None,
        }
    }

    fn exited(exit_code: Option<i32>) -> Self {
        Self::DebugEvent {
            event: "exited".to_string(),
            reason: None,
            signal: None,
            signal_name: None,
            exit_code,
            frame: None,
            stream: None,
            data: None,
        }
    }

    fn output(stream: &str, data: String) -> Self {
        Self::DebugEvent {
            event: "output".to_string(),
            reason: None,
            signal: None,
            signal_name: None,
            exit_code: None,
            frame: None,
            stream: Some(stream.to_string()),
            data: Some(data),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DebugBreakpoint {
    pub file: String,
    pub line: u32,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartBreakpointReq {
    pub file: String,
    pub line: i64,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DebugStartRequest {
    pub binary_path: Option<String>,
    pub source_file: Option<String>,
    pub breakpoints: Option<Vec<StartBreakpointReq>>,
    pub args: Option<Vec<String>>,
    pub stdin: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DebugStartResponse {
    pub session_id: String,
    pub status: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DebugFrame {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub level: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub addr: Option<String>,
    pub func: String,
    pub file: String,
    pub line: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DebugLocal {
    pub name: String,
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    pub var_type: Option<String>,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DebugStateSnapshot {
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frame: Option<DebugFrame>,
    pub stack: Vec<DebugFrame>,
    pub locals: Vec<DebugLocal>,
    pub breakpoints: Vec<DebugBreakpoint>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signal: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signal_name: Option<String>,
}

impl Default for DebugStateSnapshot {
    fn default() -> Self {
        Self {
            status: "idle".to_string(),
            frame: None,
            stack: Vec::new(),
            locals: Vec::new(),
            breakpoints: Vec::new(),
            reason: None,
            signal: None,
            signal_name: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DebugControlResponse {
    pub ok: bool,
    pub status: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DebugEvalResponse {
    pub value: String,
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    pub value_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

// ---------------------------------------------------------------------------
// GDB/MI2 Record & Value Parser
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MiValue {
    Const(String),
    Tuple(Vec<(String, MiValue)>),
    List(Vec<MiValue>),
    ResultList(Vec<(String, MiValue)>),
}

impl MiValue {
    fn as_str(&self) -> Option<&str> {
        match self {
            Self::Const(s) => Some(s.as_str()),
            _ => None,
        }
    }

    fn get(&self, key: &str) -> Option<&MiValue> {
        match self {
            Self::Tuple(entries) | Self::ResultList(entries) => {
                entries.iter().find(|(k, _)| k == key).map(|(_, v)| v)
            }
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MiRecord {
    Result {
        token: Option<u64>,
        class: String,
        results: Vec<(String, MiValue)>,
    },
    ExecAsync {
        token: Option<u64>,
        class: String,
        results: Vec<(String, MiValue)>,
    },
    StatusAsync {
        class: String,
    },
    NotifyAsync {
        class: String,
        results: Vec<(String, MiValue)>,
    },
    ConsoleStream(String),
    TargetStream(String),
    LogStream(String),
    Prompt,
    Unknown(String),
}

pub fn parse_mi_record(raw_line: &str) -> MiRecord {
    let line = raw_line.trim_end_matches(['\r', '\n']);
    if line == "(gdb)" || line == "(gdb) " {
        return MiRecord::Prompt;
    }
    if let Some(rest) = line.strip_prefix('~') {
        return MiRecord::ConsoleStream(parse_c_string_lossy(rest));
    }
    if let Some(rest) = line.strip_prefix('@') {
        return MiRecord::TargetStream(parse_c_string_lossy(rest));
    }
    if let Some(rest) = line.strip_prefix('&') {
        return MiRecord::LogStream(parse_c_string_lossy(rest));
    }

    let bytes = line.as_bytes();
    let mut pos = 0usize;
    while pos < bytes.len() && bytes[pos].is_ascii_digit() {
        pos += 1;
    }
    let token = if pos > 0 {
        line[..pos].parse::<u64>().ok()
    } else {
        None
    };

    let Some(&sigil) = bytes.get(pos) else {
        return MiRecord::Unknown(line.to_string());
    };
    let rest = &line[pos + 1..];
    match sigil {
        b'^' => {
            let (class, results) = parse_class_and_results(rest);
            MiRecord::Result {
                token,
                class,
                results,
            }
        }
        b'*' => {
            let (class, results) = parse_class_and_results(rest);
            MiRecord::ExecAsync {
                token,
                class,
                results,
            }
        }
        b'+' => {
            let (class, _) = parse_class_and_results(rest);
            MiRecord::StatusAsync { class }
        }
        b'=' => {
            let (class, results) = parse_class_and_results(rest);
            MiRecord::NotifyAsync { class, results }
        }
        _ => MiRecord::Unknown(line.to_string()),
    }
}

fn parse_class_and_results(input: &str) -> (String, Vec<(String, MiValue)>) {
    let mut p = MiParser::new(input);
    let class = p.read_ident();
    let mut results = Vec::new();
    while p.consume_char(',') {
        if let Some(pair) = p.parse_result() {
            results.push(pair);
        } else {
            break;
        }
    }
    (class, results)
}

fn parse_c_string_lossy(input: &str) -> String {
    let mut p = MiParser::new(input.trim_start());
    p.parse_c_string().unwrap_or_else(|| input.to_string())
}

struct MiParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> MiParser<'a> {
    fn new(input: &'a str) -> Self {
        Self {
            bytes: input.as_bytes(),
            pos: 0,
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn consume_char(&mut self, expected: char) -> bool {
        if self.peek() == Some(expected as u8) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn read_ident(&mut self) -> String {
        let start = self.pos;
        while let Some(b) = self.peek() {
            if b.is_ascii_alphanumeric() || b == b'-' || b == b'_' {
                self.pos += 1;
            } else {
                break;
            }
        }
        String::from_utf8_lossy(&self.bytes[start..self.pos]).into_owned()
    }

    fn parse_result(&mut self) -> Option<(String, MiValue)> {
        let key = self.read_ident();
        if key.is_empty() || !self.consume_char('=') {
            return None;
        }
        let val = self.parse_value()?;
        Some((key, val))
    }

    fn parse_value(&mut self) -> Option<MiValue> {
        match self.peek()? {
            b'"' => self.parse_c_string().map(MiValue::Const),
            b'{' => self.parse_tuple(),
            b'[' => self.parse_list(),
            _ => {
                // Fallback for non-quoted atoms if ever emitted.
                let start = self.pos;
                while let Some(b) = self.peek() {
                    if matches!(b, b',' | b'}' | b']') {
                        break;
                    }
                    self.pos += 1;
                }
                Some(MiValue::Const(
                    String::from_utf8_lossy(&self.bytes[start..self.pos]).into_owned(),
                ))
            }
        }
    }

    fn parse_tuple(&mut self) -> Option<MiValue> {
        if !self.consume_char('{') {
            return None;
        }
        let mut entries = Vec::new();
        while let Some(b) = self.peek() {
            if b == b'}' {
                self.pos += 1;
                return Some(MiValue::Tuple(entries));
            }
            if b == b',' {
                self.pos += 1;
                continue;
            }
            if let Some(pair) = self.parse_result() {
                entries.push(pair);
            } else {
                break;
            }
        }
        Some(MiValue::Tuple(entries))
    }

    fn parse_list(&mut self) -> Option<MiValue> {
        if !self.consume_char('[') {
            return None;
        }
        if self.consume_char(']') {
            return Some(MiValue::List(Vec::new()));
        }
        // Peek whether list contains key=value results or bare values.
        let save = self.pos;
        let probe_key = self.read_ident();
        let is_result_list = !probe_key.is_empty() && self.peek() == Some(b'=');
        self.pos = save;

        if is_result_list {
            let mut entries = Vec::new();
            while let Some(b) = self.peek() {
                if b == b']' {
                    self.pos += 1;
                    return Some(MiValue::ResultList(entries));
                }
                if b == b',' {
                    self.pos += 1;
                    continue;
                }
                if let Some(pair) = self.parse_result() {
                    entries.push(pair);
                } else {
                    break;
                }
            }
            Some(MiValue::ResultList(entries))
        } else {
            let mut items = Vec::new();
            while let Some(b) = self.peek() {
                if b == b']' {
                    self.pos += 1;
                    return Some(MiValue::List(items));
                }
                if b == b',' {
                    self.pos += 1;
                    continue;
                }
                if let Some(val) = self.parse_value() {
                    items.push(val);
                } else {
                    break;
                }
            }
            Some(MiValue::List(items))
        }
    }

    fn parse_c_string(&mut self) -> Option<String> {
        if !self.consume_char('"') {
            return None;
        }
        let mut out = Vec::new();
        while let Some(b) = self.peek() {
            self.pos += 1;
            if b == b'"' {
                return Some(String::from_utf8_lossy(&out).into_owned());
            }
            if b == b'\\' {
                let Some(esc) = self.peek() else {
                    break;
                };
                self.pos += 1;
                match esc {
                    b'n' => out.push(b'\n'),
                    b'r' => out.push(b'\r'),
                    b't' => out.push(b'\t'),
                    b'\\' => out.push(b'\\'),
                    b'"' => out.push(b'"'),
                    b'\'' => out.push(b'\''),
                    b'a' => out.push(0x07),
                    b'b' => out.push(0x08),
                    b'f' => out.push(0x0c),
                    b'v' => out.push(0x0b),
                    b'0'..=b'7' => {
                        let mut val = (esc - b'0') as u32;
                        for _ in 0..2 {
                            if let Some(d @ b'0'..=b'7') = self.peek() {
                                val = val * 8 + (d - b'0') as u32;
                                self.pos += 1;
                            } else {
                                break;
                            }
                        }
                        out.push((val & 0xff) as u8);
                    }
                    b'x' => {
                        let mut val = 0u32;
                        let mut digits = 0;
                        while digits < 2 {
                            if let Some(h) = self.peek().and_then(hex_digit) {
                                val = val * 16 + h as u32;
                                self.pos += 1;
                                digits += 1;
                            } else {
                                break;
                            }
                        }
                        if digits > 0 {
                            out.push((val & 0xff) as u8);
                        } else {
                            out.push(b'x');
                        }
                    }
                    other => out.push(other),
                }
            } else {
                out.push(b);
            }
        }
        Some(String::from_utf8_lossy(&out).into_owned())
    }
}

fn hex_digit(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn mi_escape_arg(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            other => out.push(other),
        }
    }
    out
}

fn mi_lookup<'a>(results: &'a [(String, MiValue)], key: &str) -> Option<&'a MiValue> {
    results.iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

fn parse_frame_from_mi(val: &MiValue, ws_root: &Path) -> Option<DebugFrame> {
    let func = val
        .get("func")
        .and_then(MiValue::as_str)
        .unwrap_or("??")
        .to_string();
    let raw_file = val
        .get("fullname")
        .or_else(|| val.get("file"))
        .and_then(MiValue::as_str)
        .unwrap_or("");
    let file = normalize_debug_file(raw_file, ws_root);
    let line = val
        .get("line")
        .and_then(MiValue::as_str)
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(0);
    let level = val
        .get("level")
        .and_then(MiValue::as_str)
        .and_then(|s| s.parse::<u32>().ok());
    let addr = val.get("addr").and_then(MiValue::as_str).map(String::from);
    Some(DebugFrame {
        level,
        addr,
        func,
        file,
        line,
    })
}

fn normalize_debug_file(raw: &str, ws_root: &Path) -> String {
    if raw.is_empty() {
        return String::new();
    }
    let cleaned = strip_windows_verbatim(raw).replace('\\', "/");
    let root_str = strip_windows_verbatim(&ws_root.to_string_lossy()).replace('\\', "/");
    let root_trim = root_str.trim_end_matches('/');
    let pb = cleaned.as_bytes();
    let rb = root_trim.as_bytes();
    let is_win_drive =
        pb.len() >= 3 && pb[0].is_ascii_alphabetic() && pb[1] == b':' && pb[2] == b'/';
    if !rb.is_empty() && pb.len() >= rb.len() {
        let eq = if cfg!(windows) || is_win_drive {
            pb[..rb.len()].eq_ignore_ascii_case(rb)
        } else {
            &pb[..rb.len()] == rb
        };
        if eq && (pb.len() == rb.len() || pb[rb.len()] == b'/') {
            let rel = cleaned[rb.len()..].trim_start_matches('/');
            if !rel.is_empty() {
                return rel.to_string();
            }
        }
    }
    cleaned
}

/// Validates a `/api/debug/eval` expression against MI command injection and
/// side-effecting inferior shell/process calls (e.g. `shell ...`, `system(...)`, newlines).
pub fn validate_eval_expr(expr: &str) -> Result<String> {
    if expr.bytes().any(|b| b == 0 || b == b'\n' || b == b'\r') {
        return Err(IdeError::bad_request(
            "INVALID_EXPR",
            "expression must not contain newlines or NUL bytes",
        ));
    }
    let trimmed = expr.trim();
    if trimmed.is_empty() {
        return Err(IdeError::bad_request(
            "INVALID_EXPR",
            "expression must not be empty",
        ));
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("shell ")
        || lower == "shell"
        || lower.starts_with('!')
        || lower.starts_with("python ")
        || lower.starts_with("source ")
    {
        return Err(IdeError::bad_request(
            "BLOCKED_EXPR",
            "shell and GDB CLI commands are not permitted in eval",
        ));
    }

    // Scan identifiers outside string/char literals and block dangerous inferior calls.
    let chars: Vec<char> = trimmed.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '"' || c == '\'' {
            let quote = c;
            i += 1;
            while i < chars.len() {
                if chars[i] == '\\' {
                    i += 2;
                    continue;
                }
                if chars[i] == quote {
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }
        if c.is_ascii_alphabetic() || c == '_' {
            let start = i;
            while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            let ident: String = chars[start..i].iter().collect();
            let mut j = i;
            while j < chars.len() && chars[j].is_ascii_whitespace() {
                j += 1;
            }
            if chars.get(j) == Some(&'(') && is_blocked_eval_call(&ident) {
                return Err(IdeError::bad_request(
                    "BLOCKED_EXPR",
                    format!("calling '{ident}()' inside debug eval is not permitted"),
                ));
            }
            continue;
        }
        i += 1;
    }

    Ok(trimmed.to_string())
}

fn is_blocked_eval_call(ident: &str) -> bool {
    let lower = ident.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "system"
            | "popen"
            | "pclose"
            | "fork"
            | "vfork"
            | "posix_spawn"
            | "posix_spawnp"
            | "syscall"
            | "dlopen"
            | "fopen"
            | "freopen"
            | "open"
            | "openat"
            | "creat"
            | "unlink"
            | "unlinkat"
            | "remove"
            | "rename"
            | "mkdir"
            | "rmdir"
            | "chmod"
            | "chown"
            | "truncate"
            | "kill"
            | "raise"
            | "exit"
            | "_exit"
            | "abort"
            | "eval"
            | "shellexecute"
            | "shellexecutea"
            | "shellexecutew"
            | "createprocess"
            | "createprocessa"
            | "createprocessw"
            | "winexec"
    ) || lower.starts_with("exec")
}

// ---------------------------------------------------------------------------
// Unix Inferior PTY Helper (zero-shell stdin & stdout capture)
// ---------------------------------------------------------------------------

#[cfg(unix)]
struct InferiorPty {
    master_fd: libc::c_int,
    slave_fd: libc::c_int,
    slave_path: String,
}

#[cfg(unix)]
impl InferiorPty {
    fn open() -> std::result::Result<Self, String> {
        let mut master: libc::c_int = -1;
        let mut slave: libc::c_int = -1;
        let rc = unsafe {
            libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if rc != 0 || master < 0 || slave < 0 {
            return Err(format!(
                "openpty failed: {}",
                std::io::Error::last_os_error()
            ));
        }

        // Disable PTY echo so injected stdin does not pollute stdout events.
        unsafe {
            let mut term: libc::termios = std::mem::zeroed();
            if libc::tcgetattr(slave, &mut term) == 0 {
                term.c_lflag &= !libc::ECHO;
                let _ = libc::tcsetattr(slave, libc::TCSANOW, &term);
            }
        }

        let path_ptr = unsafe { libc::ttyname(slave) };
        if path_ptr.is_null() {
            unsafe {
                libc::close(master);
                libc::close(slave);
            }
            return Err("ttyname returned null".to_string());
        }
        let slave_path = unsafe { std::ffi::CStr::from_ptr(path_ptr) }
            .to_string_lossy()
            .into_owned();

        Ok(Self {
            master_fd: master,
            slave_fd: slave,
            slave_path,
        })
    }

    fn write_stdin(&self, data: &[u8]) {
        let mut written = 0usize;
        while written < data.len() {
            let rc = unsafe {
                libc::write(
                    self.master_fd,
                    data[written..].as_ptr().cast(),
                    data.len() - written,
                )
            };
            if rc <= 0 {
                break;
            }
            written += rc as usize;
        }
    }

    fn spawn_reader(&self, events_tx: broadcast::Sender<DebugEvent>) {
        let dup_fd = unsafe { libc::dup(self.master_fd) };
        if dup_fd < 0 {
            return;
        }
        std::thread::spawn(move || {
            use std::io::Read;
            use std::os::unix::io::FromRawFd;
            let mut reader = unsafe { fs::File::from_raw_fd(dup_fd) };
            let mut buf = [0u8; 4096];
            let mut pending_utf8 = Vec::new();
            loop {
                match reader.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        let text = decode_utf8_streaming(&mut pending_utf8, &buf[..n]);
                        if !text.is_empty() {
                            let _ = events_tx.send(DebugEvent::output("stdout", text));
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
            if !pending_utf8.is_empty() {
                let tail = String::from_utf8_lossy(&pending_utf8).into_owned();
                let _ = events_tx.send(DebugEvent::output("stdout", tail));
            }
        });
    }
}

#[cfg(unix)]
impl Drop for InferiorPty {
    fn drop(&mut self) {
        unsafe {
            if self.slave_fd >= 0 {
                libc::close(self.slave_fd);
            }
            if self.master_fd >= 0 {
                libc::close(self.master_fd);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Active GDB Process & Manager
// ---------------------------------------------------------------------------

type MiResult = std::result::Result<Vec<(String, MiValue)>, String>;

struct ActiveGdb {
    ws_root: PathBuf,
    stdin: Mutex<ChildStdin>,
    child: Mutex<Option<Child>>,
    gdb_pid: Option<u32>,
    inferior_pid: AtomicU64,
    #[cfg(windows)]
    job_obj: Option<SharedJobObject>,
    next_token: AtomicU64,
    alive: AtomicBool,
    pending: StdMutex<HashMap<u64, oneshot::Sender<MiResult>>>,
    #[cfg(unix)]
    _pty: Option<InferiorPty>,
}

impl ActiveGdb {
    fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Acquire)
    }

    async fn send_command(&self, cmd_line: &str, timeout: Duration) -> MiResult {
        if !self.is_alive() {
            return Err("debugger session is not running".to_string());
        }
        let token = self.next_token.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        {
            self.pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(token, tx);
        }
        let line = format!("{token}{cmd_line}\n");
        {
            let mut stdin = self.stdin.lock().await;
            if let Err(err) = stdin.write_all(line.as_bytes()).await {
                self.pending
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&token);
                self.alive.store(false, Ordering::Release);
                return Err(err.to_string());
            }
            let _ = stdin.flush().await;
        }
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(res)) => res,
            Ok(Err(_)) => Err("gdb closed before responding".to_string()),
            Err(_) => {
                self.pending
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&token);
                Err(format!("gdb command timed out: {cmd_line}"))
            }
        }
    }

    async fn send_raw_no_wait(&self, line: &str) {
        let mut stdin = self.stdin.lock().await;
        let _ = stdin.write_all(line.as_bytes()).await;
        let _ = stdin.write_all(b"\n").await;
        let _ = stdin.flush().await;
    }

    async fn terminate_and_reap(&self) {
        if self.alive.swap(false, Ordering::AcqRel) {
            self.send_raw_no_wait("-gdb-exit").await;
        }

        let child_opt = self.child.lock().await.take();
        if let Some(mut child) = child_opt {
            if tokio::time::timeout(Duration::from_millis(300), child.wait())
                .await
                .is_err()
            {
                let inf = self.inferior_pid.swap(0, Ordering::AcqRel);
                kill_inferior_if_alive(inf);
                terminate_process_tree(
                    self.gdb_pid,
                    #[cfg(windows)]
                    self.job_obj.as_ref(),
                )
                .await;
                let _ = tokio::time::timeout(Duration::from_millis(500), child.wait()).await;
            }
        } else {
            let inf = self.inferior_pid.swap(0, Ordering::AcqRel);
            kill_inferior_if_alive(inf);
        }

        fail_all_mi_pending(&self.pending, "gdb exited");
    }
}

impl Drop for ActiveGdb {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::Release);
        let inf = self.inferior_pid.swap(0, Ordering::AcqRel);
        kill_inferior_if_alive(inf);
        #[cfg(windows)]
        if let Some(ref job) = self.job_obj {
            let _ = job.terminate();
        }
        if let Some(pid) = self.gdb_pid {
            #[cfg(unix)]
            if let Ok(pgid) = i32::try_from(pid) {
                let _ = kill_process_group(pgid, libc::SIGKILL);
            }
            #[cfg(windows)]
            if self.job_obj.is_none() {
                if let Ok(wpid) = i32::try_from(pid) {
                    let _ = kill_process_group(wpid, 1);
                }
            }
        }
    }
}

fn kill_inferior_if_alive(inf_pid: u64) {
    if inf_pid == 0 {
        return;
    }
    if let Ok(pid) = i32::try_from(inf_pid) {
        #[cfg(unix)]
        unsafe {
            let _ = libc::kill(pid, libc::SIGKILL);
            let _ = kill_process_group(pid, libc::SIGKILL);
        }
        #[cfg(windows)]
        {
            let _ = kill_process_group(pid, 1);
        }
    }
}

fn fail_all_mi_pending(pending: &StdMutex<HashMap<u64, oneshot::Sender<MiResult>>>, reason: &str) {
    let mut map = pending.lock().unwrap_or_else(|e| e.into_inner());
    for (_, tx) in map.drain() {
        let _ = tx.send(Err(reason.to_string()));
    }
}

#[derive(Clone)]
pub struct GdbSession {
    active: Arc<Mutex<Option<Arc<ActiveGdb>>>>,
    state: Arc<StdMutex<DebugStateSnapshot>>,
    generation: Arc<AtomicU64>,
    session_seq: Arc<AtomicU64>,
    events_tx: broadcast::Sender<DebugEvent>,
}

impl Default for GdbSession {
    fn default() -> Self {
        Self::new()
    }
}

impl GdbSession {
    pub fn new() -> Self {
        let (events_tx, _) = broadcast::channel(256);
        Self {
            active: Arc::new(Mutex::new(None)),
            state: Arc::new(StdMutex::new(DebugStateSnapshot::default())),
            generation: Arc::new(AtomicU64::new(0)),
            session_seq: Arc::new(AtomicU64::new(1)),
            events_tx,
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<DebugEvent> {
        self.events_tx.subscribe()
    }

    pub fn state(&self) -> DebugStateSnapshot {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn clear_breakpoints(&self) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.breakpoints.clear();
    }

    pub async fn start(
        &self,
        ws_root: &Path,
        req: DebugStartRequest,
    ) -> Result<DebugStartResponse> {
        // Validate sourceFile and breakpoints first before tearing down or compiling.
        if let Some(ref src) = req.source_file {
            if !src.trim().is_empty() {
                let _ = resolve_contained_path(ws_root, src)?;
            }
        }

        let mut validated_start_bps: Vec<(PathBuf, String, u32)> = Vec::new();
        if let Some(ref bps) = req.breakpoints {
            for bp in bps {
                if bp.line < 1 {
                    return Err(IdeError::bad_request(
                        "INVALID_LINE",
                        "breakpoint line must be a 1-based positive integer",
                    ));
                }
                let abs = resolve_contained_path(ws_root, &bp.file)?;
                let rel = relative_slash_path(ws_root, &abs);
                validated_start_bps.push((abs, rel, bp.line.min(u32::MAX as i64) as u32));
            }
        }

        if let Some(ref args) = req.args {
            for a in args {
                if a.bytes().any(|b| b == 0) {
                    return Err(IdeError::bad_request(
                        "INVALID_ARG",
                        "argument must not contain NUL bytes",
                    ));
                }
            }
        }

        // Resolve or auto-build debug binary with `-g`.
        let binary_abs = if let Some(ref bin_rel) = req.binary_path {
            let abs = resolve_contained_path(ws_root, bin_rel)?;
            if !abs.is_file() {
                return Err(IdeError::not_found(
                    "BINARY_NOT_FOUND",
                    format!("executable not found: {bin_rel}"),
                ));
            }
            abs
        } else {
            auto_build_debug_binary(ws_root, req.source_file.as_deref()).await?
        };

        let gdb_path = find_tool_path(GDB_CANDIDATES).ok_or_else(|| {
            IdeError::not_found(
                "GDB_NOT_FOUND",
                "gdb debugger was not found (checked bundled w64devkit and PATH)",
            )
        })?;

        // Stop any previous active session cleanly.
        self.stop().await;

        let my_gen = self.generation.fetch_add(1, Ordering::AcqRel) + 1;
        let session_id = format!("dbg-{}", self.session_seq.fetch_add(1, Ordering::Relaxed));

        // Merge explicit start breakpoints with previously toggled breakpoints.
        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            for (_abs, rel, line) in &validated_start_bps {
                if let Some(existing) = st
                    .breakpoints
                    .iter_mut()
                    .find(|b| b.file == *rel && b.line == *line)
                {
                    existing.enabled = true;
                    existing.id = None;
                } else {
                    st.breakpoints.push(DebugBreakpoint {
                        file: rel.clone(),
                        line: *line,
                        enabled: true,
                        id: None,
                    });
                }
            }
            for b in &mut st.breakpoints {
                b.id = None;
            }
            st.status = "running".to_string();
            st.frame = None;
            st.stack.clear();
            st.locals.clear();
            st.reason = None;
            st.signal = None;
            st.signal_name = None;
        }

        let canon_ws = fs::canonicalize(ws_root).unwrap_or_else(|_| ws_root.to_path_buf());
        let clean_ws =
            PathBuf::from(strip_windows_verbatim(&canon_ws.to_string_lossy()).into_owned());

        #[cfg(unix)]
        let pty = InferiorPty::open().map_err(|e| {
            IdeError::internal("PTY_OPEN", format!("failed creating debug PTY: {e}"))
        })?;

        let mut cmd = Command::new(&gdb_path);
        cmd.args(["--interpreter=mi2", "--quiet"]);
        #[cfg(unix)]
        cmd.arg(format!("--tty={}", pty.slave_path));
        cmd.current_dir(&clean_ws)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        configure_process_group(&mut cmd);

        let mut child = cmd.spawn().map_err(|e| {
            self.reset_state_idle();
            IdeError::internal("GDB_SPAWN", format!("failed spawning gdb: {e}"))
        })?;
        let gdb_pid = child.id();
        #[cfg(windows)]
        let job_obj = SharedJobObject::new_and_assign(&child);

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| IdeError::internal("GDB_PIPE", "missing gdb stdin pipe"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| IdeError::internal("GDB_PIPE", "missing gdb stdout pipe"))?;
        let stderr = child.stderr.take();

        #[cfg(unix)]
        {
            pty.spawn_reader(self.events_tx.clone());
            if let Some(ref stdin_text) = req.stdin {
                pty.write_stdin(stdin_text.as_bytes());
            }
        }
        #[cfg(windows)]
        {
            // Zero-shell policy: inferior stdin redirection via cmd/sh `< file` is not invoked on Windows.
            let _ = &req.stdin;
        }

        let proc = Arc::new(ActiveGdb {
            ws_root: clean_ws.clone(),
            stdin: Mutex::new(stdin),
            child: Mutex::new(Some(child)),
            gdb_pid,
            inferior_pid: AtomicU64::new(0),
            #[cfg(windows)]
            job_obj,
            next_token: AtomicU64::new(1),
            alive: AtomicBool::new(true),
            pending: StdMutex::new(HashMap::new()),
            #[cfg(unix)]
            _pty: Some(pty),
        });

        {
            let mut active = self.active.lock().await;
            *active = Some(Arc::clone(&proc));
        }

        // Drain GDB stderr so it cannot block.
        if let Some(err_pipe) = stderr {
            let events_tx = self.events_tx.clone();
            tokio::spawn(async move {
                let mut reader = BufReader::new(err_pipe);
                let mut line = String::new();
                while let Ok(n) = reader.read_line(&mut line).await {
                    if n == 0 {
                        break;
                    }
                    let _ = events_tx.send(DebugEvent::output("stderr", line.clone()));
                    line.clear();
                }
            });
        }

        // Spawn MI2 stdout reader task.
        let mgr = self.clone();
        let reader_proc = Arc::clone(&proc);
        tokio::spawn(async move {
            let mut reader = BufReader::new(stdout);
            let mut line = String::new();
            while let Ok(n) = reader.read_line(&mut line).await {
                if n == 0 {
                    break;
                }
                let rec = parse_mi_record(&line);
                mgr.handle_mi_record(&reader_proc, my_gen, rec);
                line.clear();
            }
            reader_proc.alive.store(false, Ordering::Release);
            fail_all_mi_pending(&reader_proc.pending, "gdb exited");
            if mgr.generation.load(Ordering::Acquire) == my_gen {
                let was_active = {
                    let st = mgr.state.lock().unwrap_or_else(|e| e.into_inner());
                    st.status != "idle"
                };
                if was_active {
                    mgr.reset_state_idle();
                    let _ = mgr.events_tx.send(DebugEvent::exited(None));
                }
            }
        });

        // Configure GDB MI2 session.
        let _ = proc
            .send_command("-gdb-set mi-async on", GDB_CMD_TIMEOUT)
            .await;
        let _ = proc
            .send_command("-gdb-set pagination off", GDB_CMD_TIMEOUT)
            .await;
        let _ = proc
            .send_command("-gdb-set confirm off", GDB_CMD_TIMEOUT)
            .await;
        let _ = proc
            .send_command("-gdb-set print elements 64", GDB_CMD_TIMEOUT)
            .await;

        let bin_str = strip_windows_verbatim(&binary_abs.to_string_lossy()).replace('\\', "/");
        if let Err(err) = proc
            .send_command(
                &format!("-file-exec-and-symbols \"{}\"", mi_escape_arg(&bin_str)),
                GDB_CMD_TIMEOUT,
            )
            .await
        {
            self.stop().await;
            return Err(IdeError::bad_request(
                "GDB_LOAD_FAILED",
                format!("failed loading binary into gdb: {err}"),
            ));
        }

        if let Some(ref args) = req.args {
            if !args.is_empty() {
                let joined = args
                    .iter()
                    .map(|a| format!("\"{}\"", mi_escape_arg(a)))
                    .collect::<Vec<_>>()
                    .join(" ");
                let _ = proc
                    .send_command(&format!("-exec-arguments {joined}"), GDB_CMD_TIMEOUT)
                    .await;
            }
        }

        // Insert all enabled breakpoints.
        let enabled_bps: Vec<(String, u32)> = {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.breakpoints
                .iter()
                .filter(|b| b.enabled)
                .map(|b| (b.file.clone(), b.line))
                .collect()
        };
        for (rel, line) in enabled_bps {
            if let Ok(abs) = resolve_contained_path(&clean_ws, &rel) {
                if let Ok(Some(bp_id)) = insert_gdb_breakpoint(&proc, &abs, line).await {
                    let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(entry) = st
                        .breakpoints
                        .iter_mut()
                        .find(|b| b.file == rel && b.line == line)
                    {
                        entry.id = Some(bp_id);
                    }
                }
            }
        }

        if let Err(err) = proc.send_command("-exec-run", GDB_CMD_TIMEOUT).await {
            self.stop().await;
            return Err(IdeError::internal(
                "GDB_RUN_FAILED",
                format!("failed starting debug target: {err}"),
            ));
        }

        let _ = self.events_tx.send(DebugEvent::running());
        Ok(DebugStartResponse {
            session_id,
            status: self.state().status,
        })
    }

    pub async fn set_breakpoint(
        &self,
        ws_root: &Path,
        file: &str,
        line: i64,
        enabled: bool,
    ) -> Result<Vec<DebugBreakpoint>> {
        if line < 1 {
            return Err(IdeError::bad_request(
                "INVALID_LINE",
                "breakpoint line must be a 1-based positive integer",
            ));
        }
        let abs = resolve_contained_path(ws_root, file)?;
        let rel = relative_slash_path(ws_root, &abs);
        let line_u = line.min(u32::MAX as i64) as u32;

        let active_proc = self.active.lock().await.clone().filter(|p| p.is_alive());

        let old_id = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(existing) = st
                .breakpoints
                .iter_mut()
                .find(|b| b.file == rel && b.line == line_u)
            {
                let prev = existing.id.clone();
                existing.enabled = enabled;
                if !enabled {
                    existing.id = None;
                }
                prev
            } else {
                st.breakpoints.push(DebugBreakpoint {
                    file: rel.clone(),
                    line: line_u,
                    enabled,
                    id: None,
                });
                None
            }
        };

        if let Some(proc) = active_proc {
            if enabled {
                if old_id.is_none() {
                    if let Ok(Some(new_id)) = insert_gdb_breakpoint(&proc, &abs, line_u).await {
                        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                        if let Some(entry) = st
                            .breakpoints
                            .iter_mut()
                            .find(|b| b.file == rel && b.line == line_u)
                        {
                            entry.id = Some(new_id);
                        }
                    }
                }
            } else if let Some(id) = old_id {
                let _ = proc
                    .send_command(&format!("-break-delete {id}"), GDB_CMD_TIMEOUT)
                    .await;
            }
        }

        Ok(self.state().breakpoints)
    }

    pub async fn control(&self, action: &str) -> Result<DebugControlResponse> {
        let act = action.trim().to_ascii_lowercase();
        if act == "stop" {
            self.stop().await;
            return Ok(DebugControlResponse {
                ok: true,
                status: "idle".to_string(),
            });
        }

        if !matches!(
            act.as_str(),
            "continue" | "next" | "step" | "finish" | "pause"
        ) {
            return Err(IdeError::bad_request(
                "INVALID_ACTION",
                format!("unsupported debug action: {action}"),
            ));
        }

        let proc = self
            .active
            .lock()
            .await
            .clone()
            .filter(|p| p.is_alive())
            .ok_or_else(|| IdeError::conflict("DEBUG_IDLE", "no active debug session"))?;

        let cur_status = self.state().status;
        if cur_status == "idle" {
            return Err(IdeError::conflict("DEBUG_IDLE", "no active debug session"));
        }

        let mi_cmd = match act.as_str() {
            "continue" => "-exec-continue",
            "next" => "-exec-next",
            "step" => "-exec-step",
            "finish" => "-exec-finish",
            "pause" => "-exec-interrupt",
            _ => unreachable!(),
        };

        if matches!(act.as_str(), "continue" | "next" | "step" | "finish") {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.status = "running".to_string();
        }

        if let Err(err) = proc.send_command(mi_cmd, GDB_CMD_TIMEOUT).await {
            return Err(IdeError::conflict(
                "DEBUG_CONTROL_FAILED",
                format!("gdb rejected '{act}': {err}"),
            ));
        }

        if act != "pause" {
            let _ = self.events_tx.send(DebugEvent::running());
        }

        Ok(DebugControlResponse {
            ok: true,
            status: self.state().status,
        })
    }

    pub async fn eval(&self, expr: &str) -> Result<DebugEvalResponse> {
        let safe_expr = validate_eval_expr(expr)?;
        let proc = self
            .active
            .lock()
            .await
            .clone()
            .filter(|p| p.is_alive())
            .ok_or_else(|| IdeError::conflict("DEBUG_IDLE", "no active debug session"))?;

        if self.state().status != "stopped" {
            return Err(IdeError::conflict(
                "DEBUG_NOT_STOPPED",
                "target must be stopped to evaluate expressions",
            ));
        }

        let mi_cmd = format!(
            "-data-evaluate-expression \"{}\"",
            mi_escape_arg(&safe_expr)
        );
        match proc.send_command(&mi_cmd, GDB_CMD_TIMEOUT).await {
            Ok(results) => {
                let value = mi_lookup(&results, "value")
                    .and_then(MiValue::as_str)
                    .unwrap_or("")
                    .to_string();
                Ok(DebugEvalResponse {
                    value,
                    value_type: None,
                    error: None,
                })
            }
            Err(err) => Ok(DebugEvalResponse {
                value: String::new(),
                value_type: None,
                error: Some(err),
            }),
        }
    }

    pub async fn stop(&self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
        let proc_opt = {
            let mut guard = self.active.lock().await;
            guard.take()
        };
        if let Some(proc) = proc_opt {
            proc.terminate_and_reap().await;
        }
        self.reset_state_idle();
    }

    fn reset_state_idle(&self) {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.status = "idle".to_string();
        st.frame = None;
        st.stack.clear();
        st.locals.clear();
        st.reason = None;
        st.signal = None;
        st.signal_name = None;
        for b in &mut st.breakpoints {
            b.id = None;
        }
    }

    fn handle_mi_record(&self, proc: &Arc<ActiveGdb>, my_gen: u64, rec: MiRecord) {
        match rec {
            MiRecord::Result {
                token: Some(tok),
                class,
                results,
            } => {
                let tx_opt = proc
                    .pending
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&tok);
                if let Some(tx) = tx_opt {
                    if class == "error" {
                        let msg = mi_lookup(&results, "msg")
                            .and_then(MiValue::as_str)
                            .unwrap_or("gdb MI error")
                            .to_string();
                        let _ = tx.send(Err(msg));
                    } else {
                        let _ = tx.send(Ok(results));
                    }
                }
            }
            MiRecord::NotifyAsync { class, results } => {
                if class == "thread-group-started" {
                    if let Some(pid) = mi_lookup(&results, "pid")
                        .and_then(MiValue::as_str)
                        .and_then(|s| s.parse::<u64>().ok())
                    {
                        proc.inferior_pid.store(pid, Ordering::Release);
                    }
                } else if class == "thread-group-exited" {
                    proc.inferior_pid.store(0, Ordering::Release);
                    let exit_code = mi_lookup(&results, "exit-code")
                        .and_then(MiValue::as_str)
                        .and_then(|s| s.parse::<i32>().ok());
                    if self.generation.load(Ordering::Acquire) == my_gen {
                        let mgr = self.clone();
                        let proc_c = Arc::clone(proc);
                        tokio::spawn(async move {
                            mgr.finish_exited_session(&proc_c, my_gen, exit_code).await;
                        });
                    }
                }
            }
            MiRecord::ExecAsync { class, results, .. } => {
                if self.generation.load(Ordering::Acquire) != my_gen {
                    return;
                }
                if class == "running" {
                    let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    st.status = "running".to_string();
                } else if class == "stopped" {
                    let reason = mi_lookup(&results, "reason")
                        .and_then(MiValue::as_str)
                        .map(String::from);
                    if matches!(
                        reason.as_deref(),
                        Some("exited-normally") | Some("exited") | Some("exited-signalled")
                    ) {
                        let exit_code = mi_lookup(&results, "exit-code")
                            .and_then(MiValue::as_str)
                            .and_then(|s| s.parse::<i32>().ok());
                        let mgr = self.clone();
                        let proc_c = Arc::clone(proc);
                        tokio::spawn(async move {
                            mgr.finish_exited_session(&proc_c, my_gen, exit_code).await;
                        });
                        return;
                    }

                    let signal_name = mi_lookup(&results, "signal-name")
                        .and_then(MiValue::as_str)
                        .map(String::from);
                    let signal_meaning = mi_lookup(&results, "signal-meaning")
                        .and_then(MiValue::as_str)
                        .map(String::from);
                    let signal = signal_name.clone().or(signal_meaning);
                    let frame = mi_lookup(&results, "frame")
                        .and_then(|v| parse_frame_from_mi(v, &proc.ws_root));

                    let mgr = self.clone();
                    let proc_c = Arc::clone(proc);
                    tokio::spawn(async move {
                        mgr.populate_stopped_state(
                            &proc_c,
                            my_gen,
                            reason,
                            signal,
                            signal_name,
                            frame,
                        )
                        .await;
                    });
                }
            }
            MiRecord::ConsoleStream(s) => {
                let _ = self.events_tx.send(DebugEvent::output("console", s));
            }
            MiRecord::TargetStream(s) => {
                let _ = self.events_tx.send(DebugEvent::output("stdout", s));
            }
            MiRecord::LogStream(s) => {
                let _ = self.events_tx.send(DebugEvent::output("log", s));
            }
            MiRecord::Result { token: None, .. }
            | MiRecord::StatusAsync { .. }
            | MiRecord::Prompt
            | MiRecord::Unknown(_) => {}
        }
    }

    async fn populate_stopped_state(
        &self,
        proc: &Arc<ActiveGdb>,
        my_gen: u64,
        reason: Option<String>,
        signal: Option<String>,
        signal_name: Option<String>,
        initial_frame: Option<DebugFrame>,
    ) {
        let mut stack = Vec::new();
        if let Ok(results) = proc
            .send_command(
                &format!(
                    "-stack-list-frames 0 {}",
                    GDB_MAX_STACK_FRAMES.saturating_sub(1)
                ),
                Duration::from_secs(2),
            )
            .await
        {
            if let Some(MiValue::ResultList(entries)) = mi_lookup(&results, "stack") {
                for (k, v) in entries {
                    if k == "frame" {
                        if let Some(f) = parse_frame_from_mi(v, &proc.ws_root) {
                            stack.push(f);
                        }
                    }
                }
            }
        }

        let mut locals = Vec::new();
        if let Ok(results) = proc
            .send_command("-stack-list-locals --simple-values", Duration::from_secs(2))
            .await
        {
            if let Some(MiValue::List(items)) = mi_lookup(&results, "locals") {
                for item in items {
                    if let Some(name) = item.get("name").and_then(MiValue::as_str) {
                        let var_type = item.get("type").and_then(MiValue::as_str).map(String::from);
                        let value = item
                            .get("value")
                            .and_then(MiValue::as_str)
                            .unwrap_or("")
                            .to_string();
                        locals.push(DebugLocal {
                            name: name.to_string(),
                            var_type,
                            value,
                        });
                    }
                }
            }
        }

        if self.generation.load(Ordering::Acquire) != my_gen || !proc.is_alive() {
            return;
        }
        let frame = initial_frame.or_else(|| stack.first().cloned());
        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.status = "stopped".to_string();
            st.frame = frame.clone();
            st.stack = stack;
            st.locals = locals;
            st.reason = reason.clone();
            st.signal = signal.clone();
            st.signal_name = signal_name.clone();
        }
        let _ = self
            .events_tx
            .send(DebugEvent::stopped(reason, signal, signal_name, frame));
    }

    async fn finish_exited_session(
        &self,
        proc: &Arc<ActiveGdb>,
        my_gen: u64,
        exit_code: Option<i32>,
    ) {
        if self.generation.load(Ordering::Acquire) != my_gen {
            return;
        }
        // Only one exit cleanup runs per generation.
        if self
            .generation
            .compare_exchange(my_gen, my_gen + 1, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        {
            let mut active = self.active.lock().await;
            if active.as_ref().is_some_and(|cur| Arc::ptr_eq(cur, proc)) {
                active.take();
            }
        }
        proc.terminate_and_reap().await;
        self.reset_state_idle();
        let _ = self.events_tx.send(DebugEvent::exited(exit_code));
    }
}

async fn insert_gdb_breakpoint(
    proc: &Arc<ActiveGdb>,
    abs_file: &Path,
    line: u32,
) -> std::result::Result<Option<String>, String> {
    let file_str = strip_windows_verbatim(&abs_file.to_string_lossy()).replace('\\', "/");
    let cmd_source = format!(
        "-break-insert --source \"{}\" --line {}",
        mi_escape_arg(&file_str),
        line
    );
    let results = match proc.send_command(&cmd_source, GDB_CMD_TIMEOUT).await {
        Ok(r) => r,
        Err(_) => {
            let fallback = format!("-break-insert \"{}:{}\"", mi_escape_arg(&file_str), line);
            proc.send_command(&fallback, GDB_CMD_TIMEOUT).await?
        }
    };
    let num = mi_lookup(&results, "bkpt")
        .and_then(|v| v.get("number"))
        .and_then(MiValue::as_str)
        .map(String::from);
    Ok(num)
}

async fn auto_build_debug_binary(ws_root: &Path, source_file: Option<&str>) -> Result<PathBuf> {
    let (cfg, _has_cfg) = RunnerService::load_config(ws_root)?;
    let compiler = resolve_compiler(&cfg.compiler, &cfg.language)?;
    let out_dir = ws_root.join(".codenova").join("build");
    ensure_dir(&out_dir)?;
    let out_bin = out_dir.join(exe_name("debug_app"));

    let src_abs = if let Some(src_rel) = source_file.filter(|s| !s.trim().is_empty()) {
        let p = resolve_contained_path(ws_root, src_rel)?;
        if !p.is_file() {
            return Err(IdeError::not_found(
                "SOURCE_NOT_FOUND",
                format!("source file not found: {src_rel}"),
            ));
        }
        p
    } else {
        // Fallback: delegate to workspace RunnerService build when no sourceFile given.
        let runner = RunnerService::new();
        let build_res = runner.build(ws_root, None).await?;
        if !build_res.success {
            return Err(IdeError::bad_request(
                "BUILD_FAILED",
                format!("debug build failed:\n{}", build_res.stderr),
            ));
        }
        return Ok(resolve_contained_path(ws_root, &build_res.binary_path)?);
    };

    let mut argv = vec![
        compiler.to_string_lossy().into_owned(),
        format!("-std={}", cfg.std),
        "-g".to_string(),
        "-O0".to_string(),
    ];
    for inc in &cfg.include_dirs {
        let inc_abs = resolve_contained_path(ws_root, inc)?;
        if inc_abs.is_dir() {
            argv.push(format!("-I{}", inc_abs.to_string_lossy()));
        }
    }
    argv.push(src_abs.to_string_lossy().into_owned());
    argv.push("-o".to_string());
    argv.push(out_bin.to_string_lossy().into_owned());
    argv.extend(cfg.links.iter().cloned());

    let mut cmd = Command::new(&argv[0]);
    cmd.args(&argv[1..])
        .current_dir(ws_root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    configure_process_group(&mut cmd);

    let output = tokio::time::timeout(GDB_BUILD_TIMEOUT, cmd.output())
        .await
        .map_err(|_| IdeError::internal("BUILD_TIMEOUT", "debug build timed out"))?
        .map_err(|e| IdeError::internal("BUILD_SPAWN", format!("failed spawning compiler: {e}")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(IdeError::bad_request(
            "BUILD_FAILED",
            format!("debug build failed:\n{stderr}"),
        ));
    }
    Ok(out_bin)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_gdb_mi2_records_and_escaped_c_strings() {
        let stopped = r#"*stopped,reason="breakpoint-hit",bkptno="1",frame={addr="0x1234",func="sum_values",args=[{name="n",value="4"}],file="debug_sample.cpp",fullname="/ws/debug_sample.cpp",line="7"},thread-id="1""#;
        match parse_mi_record(stopped) {
            MiRecord::ExecAsync { class, results, .. } => {
                assert_eq!(class, "stopped");
                assert_eq!(
                    mi_lookup(&results, "reason").and_then(MiValue::as_str),
                    Some("breakpoint-hit")
                );
                let frame = mi_lookup(&results, "frame").unwrap();
                let parsed = parse_frame_from_mi(frame, Path::new("/ws")).unwrap();
                assert_eq!(parsed.func, "sum_values");
                assert_eq!(parsed.file, "debug_sample.cpp");
                assert_eq!(parsed.line, 7);
            }
            other => panic!("unexpected record: {other:?}"),
        }

        let stack = r#"12^done,stack=[frame={level="0",func="a",line="4",fullname="C:\\proj\\a.cpp"},frame={level="1",func="main",line="10",fullname="C:\\proj\\a.cpp"}]"#;
        match parse_mi_record(stack) {
            MiRecord::Result {
                token: Some(12),
                class,
                results,
            } => {
                assert_eq!(class, "done");
                let MiValue::ResultList(entries) = mi_lookup(&results, "stack").unwrap() else {
                    panic!("expected ResultList");
                };
                assert_eq!(entries.len(), 2);
                let f0 = parse_frame_from_mi(&entries[0].1, Path::new(r"c:\proj")).unwrap();
                assert_eq!(f0.file, "a.cpp");
            }
            other => panic!("unexpected record: {other:?}"),
        }

        match parse_mi_record(r#"~"line1\n\"quoted\"\\end\t\101\n""#) {
            MiRecord::ConsoleStream(s) => assert_eq!(s, "line1\n\"quoted\"\\end\tA\n"),
            other => panic!("unexpected record: {other:?}"),
        }
    }

    #[test]
    fn eval_validator_blocks_injection_and_allows_safe_cpp() {
        assert!(validate_eval_expr("x + y").is_ok());
        assert!(validate_eval_expr("(arr[0] + obj->val) * 2").is_ok());
        assert!(validate_eval_expr("vec.size()").is_ok());

        for bad in [
            "",
            "1\n-gdb-exit\n",
            "shell touch /tmp/x",
            "!ls",
            r#"system("touch /tmp/x")"#,
            r#"popen("id", "r")"#,
            "execve(a,b,c)",
        ] {
            assert!(
                validate_eval_expr(bad).is_err(),
                "expected blocked: {bad:?}"
            );
        }
    }

    #[tokio::test]
    async fn real_gdb_mi2_breakpoint_stack_locals_eval_step_and_exit() {
        let tmp = tempfile::TempDir::new().unwrap();
        let ws = tmp.path();
        let sample = "#include <iostream>\n#include <vector>\n\nint sum_values(const std::vector<int>& values) {\n    int total = 0;\n    for (int v : values) {\n        total += v;\n    }\n    return total;\n}\n\nint main() {\n    std::vector<int> nums = {2, 4, 6, 8};\n    int result = sum_values(nums);\n    std::cout << \"SUM=\" << result << std::endl;\n    return 0;\n}\n";
        fs::write(ws.join("debug_sample.cpp"), sample).unwrap();

        let dbg = GdbSession::new();
        let mut rx = dbg.subscribe();

        // Idle controls rejected cleanly.
        assert_eq!(dbg.control("next").await.unwrap_err().http_status(), 409);

        // Start with auto-build (-g) and breakpoint at line 9 (return total).
        let started = dbg
            .start(
                ws,
                DebugStartRequest {
                    binary_path: None,
                    source_file: Some("debug_sample.cpp".to_string()),
                    breakpoints: Some(vec![StartBreakpointReq {
                        file: "debug_sample.cpp".to_string(),
                        line: 9,
                    }]),
                    args: None,
                    stdin: None,
                },
            )
            .await
            .unwrap();
        assert!(!started.session_id.is_empty());

        // Wait for breakpoint stop event.
        let mut hit_bp = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while tokio::time::Instant::now() < deadline {
            if let Ok(Ok(DebugEvent::DebugEvent { event, .. })) =
                tokio::time::timeout(Duration::from_secs(2), rx.recv()).await
            {
                if event == "stopped" {
                    hit_bp = true;
                    break;
                }
            }
        }
        assert!(hit_bp, "expected breakpoint stop event");

        let st = dbg.state();
        assert_eq!(st.status, "stopped");
        assert!(st.stack.len() >= 2, "stack={:?}", st.stack);
        assert!(
            st.locals
                .iter()
                .any(|l| l.name == "total" && l.value == "20"),
            "locals={:?}",
            st.locals
        );

        let ev = dbg.eval("total * 2").await.unwrap();
        assert_eq!(ev.value, "40", "eval={ev:?}");

        // Continue to clean exit.
        let cont = dbg.control("continue").await.unwrap();
        assert!(cont.ok);

        let mut exited = false;
        let deadline2 = tokio::time::Instant::now() + Duration::from_secs(8);
        while tokio::time::Instant::now() < deadline2 {
            if let Ok(Ok(DebugEvent::DebugEvent { event, .. })) =
                tokio::time::timeout(Duration::from_secs(2), rx.recv()).await
            {
                if event == "exited" {
                    exited = true;
                    break;
                }
            }
        }
        assert!(exited, "expected clean exited event");
        assert_eq!(dbg.state().status, "idle");

        dbg.stop().await;
    }

    #[tokio::test]
    async fn real_gdb_mi2_captures_sigsegv_and_stops_cleanly() {
        let tmp = tempfile::TempDir::new().unwrap();
        let ws = tmp.path();
        fs::write(
            ws.join("segv.cpp"),
            "int main() { volatile int* p = nullptr; return *p; }\n",
        )
        .unwrap();

        let dbg = GdbSession::new();
        dbg.start(
            ws,
            DebugStartRequest {
                binary_path: None,
                source_file: Some("segv.cpp".to_string()),
                breakpoints: None,
                args: None,
                stdin: None,
            },
        )
        .await
        .unwrap();

        let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
        loop {
            let st = dbg.state();
            if st.status == "stopped" && st.signal_name.as_deref() == Some("SIGSEGV") {
                assert_eq!(st.reason.as_deref(), Some("signal-received"));
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting for SIGSEGV, state={st:?}"
            );
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
        dbg.stop().await;
        assert_eq!(dbg.state().status, "idle");
    }
}
