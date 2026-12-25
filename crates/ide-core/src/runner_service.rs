use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use codenova_common::fs_safe::{atomic_write_file, ensure_dir, resolve_contained_path};
use codenova_common::process::{kill_process_group, run_command, ProcessOptions};
use codenova_common::schemas::{CppProjectConfig, Settings};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;
use tokio::sync::{broadcast, mpsc, oneshot};
use walkdir::WalkDir;

use crate::cpp_toolchain::{find_tool_path, resolve_compiler};
use crate::diagnostics_parser::{parse_diagnostics, Diagnostic};
use crate::error::{IdeError, Result};
use crate::workspace_service::relative_slash_path;

const DEFAULT_RUN_TIMEOUT_MS: u64 = 30_000;
const MAX_RUN_TIMEOUT_MS: u64 = 300_000;
const MAX_CAPTURE_BYTES: usize = 16 * 1024 * 1024;
const CHUNK_SIZE: usize = 8 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RunnerEvent {
    #[serde(rename_all = "camelCase")]
    BuildOut { job_id: String, data: String },
    #[serde(rename_all = "camelCase")]
    BuildErr { job_id: String, data: String },
    #[serde(rename_all = "camelCase")]
    BuildDone {
        job_id: String,
        success: bool,
        exit_code: i32,
        diagnostics: Vec<Diagnostic>,
    },
    #[serde(rename_all = "camelCase")]
    RunOut { job_id: String, data: String },
    #[serde(rename_all = "camelCase")]
    RunErr { job_id: String, data: String },
    #[serde(rename_all = "camelCase")]
    RunExit {
        job_id: String,
        exit_code: i32,
        duration_ms: u64,
        timed_out: bool,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BuildResult {
    pub job_id: String,
    pub command: Vec<String>,
    pub success: bool,
    pub exit_code: i32,
    pub duration_ms: u64,
    pub stdout: String,
    pub stderr: String,
    pub binary_path: String,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunRequest {
    pub binary_path: Option<String>,
    pub args: Option<Vec<String>>,
    pub stdin: Option<String>,
    pub timeout_ms: Option<u64>,
    #[serde(default)]
    pub sync: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunResponse {
    pub job_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stdout: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stderr: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timed_out: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FormatResponse {
    pub formatted: String,
    pub available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

#[cfg(windows)]
pub(crate) struct SharedJobObject(windows_sys::Win32::Foundation::HANDLE);

#[cfg(windows)]
unsafe impl Send for SharedJobObject {}
#[cfg(windows)]
unsafe impl Sync for SharedJobObject {}

#[cfg(windows)]
impl SharedJobObject {
    pub(crate) fn new_and_assign(child: &tokio::process::Child) -> Option<Self> {
        use windows_sys::Win32::Foundation::HANDLE;
        use windows_sys::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
            SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        };

        let raw_child = child.raw_handle()?;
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
        let assigned = unsafe { AssignProcessToJobObject(guard.0, raw_child as HANDLE) };
        if assigned == 0 {
            return None;
        }
        Some(guard)
    }

    pub(crate) fn terminate(&self) -> bool {
        use windows_sys::Win32::System::JobObjects::TerminateJobObject;
        unsafe { TerminateJobObject(self.0, 1) != 0 }
    }
}

#[cfg(windows)]
impl Drop for SharedJobObject {
    fn drop(&mut self) {
        use windows_sys::Win32::Foundation::CloseHandle;
        if !self.0.is_null() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

struct ActiveJob {
    stdin_tx: Option<mpsc::Sender<Vec<u8>>>,
    kill_tx: Option<oneshot::Sender<()>>,
    pid: Option<u32>,
    #[cfg(windows)]
    job_obj: Option<Arc<SharedJobObject>>,
}

#[derive(Clone)]
pub struct RunnerService {
    events_tx: broadcast::Sender<RunnerEvent>,
    jobs: Arc<Mutex<HashMap<String, ActiveJob>>>,
    seq: Arc<AtomicU64>,
}

impl Default for RunnerService {
    fn default() -> Self {
        Self::new()
    }
}

impl RunnerService {
    pub fn new() -> Self {
        let (events_tx, _) = broadcast::channel(512);
        Self {
            events_tx,
            jobs: Arc::new(Mutex::new(HashMap::new())),
            seq: Arc::new(AtomicU64::new(1)),
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<RunnerEvent> {
        self.events_tx.subscribe()
    }

    fn next_job_id(&self, prefix: &str) -> String {
        let id = self.seq.fetch_add(1, Ordering::Relaxed);
        format!("{prefix}-{id}")
    }

    fn emit(&self, ev: RunnerEvent) {
        let _ = self.events_tx.send(ev);
    }

    pub fn load_config(workspace: &Path) -> Result<(CppProjectConfig, bool)> {
        let cfg_path = resolve_contained_path(workspace, "codenova.json")?;
        if !cfg_path.is_file() {
            return Ok((CppProjectConfig::default(), false));
        }
        let raw = fs::read_to_string(&cfg_path)
            .map_err(|e| IdeError::internal("CONFIG_READ", e.to_string()))?;
        let cfg: CppProjectConfig = serde_json::from_str(&raw).map_err(|e| {
            IdeError::bad_request("INVALID_CONFIG", format!("invalid codenova.json: {e}"))
        })?;
        cfg.validate()
            .map_err(|e| IdeError::bad_request("INVALID_CONFIG", e.to_string()))?;
        Ok((cfg, true))
    }

    pub fn save_config(workspace: &Path, cfg: &CppProjectConfig) -> Result<CppProjectConfig> {
        cfg.validate()
            .map_err(|e| IdeError::bad_request("INVALID_CONFIG", e.to_string()))?;
        let cfg_path = resolve_contained_path(workspace, "codenova.json")?;
        let bytes = serde_json::to_vec_pretty(cfg)
            .map_err(|e| IdeError::internal("CONFIG_SERIALIZE", e.to_string()))?;
        atomic_write_file(&cfg_path, &bytes, None)?;
        Ok(cfg.clone())
    }

    pub async fn build(&self, workspace: &Path, active_file: Option<&str>) -> Result<BuildResult> {
        self.build_with_settings(workspace, active_file, None).await
    }

    pub async fn build_with_settings(
        &self,
        workspace: &Path,
        active_file: Option<&str>,
        settings: Option<&Settings>,
    ) -> Result<BuildResult> {
        let (mut cfg, has_config) = Self::load_config(workspace)?;
        if !has_config {
            if let Some(s) = settings {
                cfg.compiler = s.compiler.clone();
                cfg.std = s.cpp_std.clone();
                cfg.flags = s.cpp_flags.clone();
            }
        }
        let compiler = resolve_compiler(&cfg.compiler, &cfg.language)?;
        let sources = resolve_build_sources(workspace, &cfg, has_config, active_file)?;
        if sources.is_empty() {
            return Err(IdeError::bad_request(
                "NO_SOURCES",
                "no C/C++ source files found to compile",
            ));
        }

        let output_abs = resolve_contained_path(workspace, &cfg.output)?;
        if let Some(parent) = output_abs.parent() {
            ensure_dir(parent)?;
        }
        let output_rel = relative_slash_path(workspace, &output_abs);

        let mut argv = Vec::new();
        argv.push(compiler.to_string_lossy().into_owned());
        argv.push(format!("-std={}", cfg.std));
        argv.extend(cfg.flags.iter().cloned());
        for inc in &cfg.include_dirs {
            let inc_abs = resolve_contained_path(workspace, inc)?;
            if inc_abs.is_dir() {
                argv.push(format!("-I{}", inc_abs.to_string_lossy()));
            }
        }
        for src in &sources {
            argv.push(src.to_string_lossy().into_owned());
        }
        argv.push("-o".to_string());
        argv.push(output_abs.to_string_lossy().into_owned());
        argv.extend(cfg.links.iter().cloned());

        let job_id = self.next_job_id("build");
        let start = Instant::now();

        let mut cmd = Command::new(&argv[0]);
        cmd.args(&argv[1..])
            .current_dir(workspace)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        configure_process_group(&mut cmd);

        let mut child = cmd.spawn().map_err(|e| {
            IdeError::internal("BUILD_SPAWN", format!("failed spawning compiler: {e}"))
        })?;
        let pid = child.id();
        #[cfg(windows)]
        let job_obj = SharedJobObject::new_and_assign(&child).map(Arc::new);

        let (kill_tx, mut kill_rx) = oneshot::channel();
        {
            let mut jobs = self.jobs.lock().unwrap_or_else(|e| e.into_inner());
            jobs.insert(
                job_id.clone(),
                ActiveJob {
                    stdin_tx: None,
                    kill_tx: Some(kill_tx),
                    pid,
                    #[cfg(windows)]
                    job_obj: job_obj.clone(),
                },
            );
        }

        let stdout_pipe = child.stdout.take();
        let stderr_pipe = child.stderr.take();
        let out_task = spawn_stream_reader(
            stdout_pipe,
            self.events_tx.clone(),
            job_id.clone(),
            StreamKind::BuildOut,
        );
        let err_task = spawn_stream_reader(
            stderr_pipe,
            self.events_tx.clone(),
            job_id.clone(),
            StreamKind::BuildErr,
        );

        let timeout = Duration::from_millis(MAX_RUN_TIMEOUT_MS);
        let mut timed_out = false;
        let exit_code = tokio::select! {
            status_res = child.wait() => {
                status_res.ok().and_then(|s| s.code()).unwrap_or(-1)
            }
            _ = &mut kill_rx => {
                terminate_process_tree(
                    pid,
                    #[cfg(windows)]
                    job_obj.as_deref(),
                ).await;
                let _ = child.wait().await;
                -1
            }
            _ = tokio::time::sleep(timeout) => {
                timed_out = true;
                terminate_process_tree(
                    pid,
                    #[cfg(windows)]
                    job_obj.as_deref(),
                ).await;
                let _ = child.wait().await;
                -1
            }
        };

        self.jobs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&job_id);

        let stdout = join_capture_bounded(out_task).await;
        let mut stderr = join_capture_bounded(err_task).await;
        if timed_out && stderr.is_empty() {
            stderr = "build timed out".to_string();
        }
        let duration_ms = start.elapsed().as_millis() as u64;
        let diagnostics = parse_diagnostics(&stderr, Some(workspace));
        let success = !timed_out && exit_code == 0;

        self.emit(RunnerEvent::BuildDone {
            job_id: job_id.clone(),
            success,
            exit_code,
            diagnostics: diagnostics.clone(),
        });

        Ok(BuildResult {
            job_id,
            command: argv,
            success,
            exit_code,
            duration_ms,
            stdout,
            stderr,
            binary_path: output_rel,
            diagnostics,
        })
    }

    pub async fn run(&self, workspace: &Path, req: RunRequest) -> Result<RunResponse> {
        let (cfg, _) = Self::load_config(workspace)?;
        let bin_rel = req.binary_path.as_deref().unwrap_or(&cfg.output);
        let bin_abs = resolve_contained_path(workspace, bin_rel)?;
        if !bin_abs.exists() {
            return Err(IdeError::not_found(
                "BINARY_NOT_FOUND",
                format!("executable not found: {bin_rel}"),
            ));
        }
        if !bin_abs.is_file() {
            return Err(IdeError::bad_request(
                "INVALID_BINARY",
                format!("target is not a file: {bin_rel}"),
            ));
        }
        let cwd_abs = resolve_contained_path(workspace, &cfg.cwd)?;
        if !cwd_abs.is_dir() {
            return Err(IdeError::bad_request(
                "INVALID_CWD",
                format!("working directory does not exist: {}", cfg.cwd),
            ));
        }

        let args = req.args.unwrap_or(cfg.args);
        for a in &args {
            if a.bytes().any(|b| b == 0) {
                return Err(IdeError::bad_request(
                    "INVALID_ARG",
                    "argument must not contain NUL bytes",
                ));
            }
        }
        let timeout_ms = req
            .timeout_ms
            .unwrap_or(DEFAULT_RUN_TIMEOUT_MS)
            .clamp(50, MAX_RUN_TIMEOUT_MS);

        let mut cmd = Command::new(&bin_abs);
        cmd.args(&args)
            .current_dir(&cwd_abs)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        configure_process_group(&mut cmd);

        let job_id = self.next_job_id("run");
        let start = Instant::now();
        let mut child = cmd
            .spawn()
            .map_err(|e| IdeError::internal("RUN_SPAWN", format!("failed running binary: {e}")))?;
        let pid = child.id();
        #[cfg(windows)]
        let job_obj = SharedJobObject::new_and_assign(&child).map(Arc::new);

        let (stdin_tx, mut stdin_rx) = mpsc::channel::<Vec<u8>>(64);
        let (kill_tx, mut kill_rx) = oneshot::channel::<()>();

        let close_stdin_after_initial = req.stdin.is_some();
        let initial_stdin = req.stdin.map(String::into_bytes);
        if let Some(mut stdin_pipe) = child.stdin.take() {
            tokio::spawn(async move {
                if let Some(data) = initial_stdin {
                    let _ = stdin_pipe.write_all(&data).await;
                    let _ = stdin_pipe.flush().await;
                    if close_stdin_after_initial {
                        return;
                    }
                }
                while let Some(chunk) = stdin_rx.recv().await {
                    if stdin_pipe.write_all(&chunk).await.is_err() {
                        break;
                    }
                    let _ = stdin_pipe.flush().await;
                }
            });
        }

        // Insert BEFORE returning job_id so immediate WS run_stdin / stop requests never race.
        {
            let mut jobs = self.jobs.lock().unwrap_or_else(|e| e.into_inner());
            jobs.insert(
                job_id.clone(),
                ActiveJob {
                    stdin_tx: if close_stdin_after_initial {
                        None
                    } else {
                        Some(stdin_tx)
                    },
                    kill_tx: Some(kill_tx),
                    pid,
                    #[cfg(windows)]
                    job_obj: job_obj.clone(),
                },
            );
        }

        let stdout_pipe = child.stdout.take();
        let stderr_pipe = child.stderr.take();
        let events_tx = self.events_tx.clone();
        let jobs_map = self.jobs.clone();
        let jid_task = job_id.clone();

        let supervisor = tokio::spawn(async move {
            let out_task = spawn_stream_reader(
                stdout_pipe,
                events_tx.clone(),
                jid_task.clone(),
                StreamKind::RunOut,
            );
            let err_task = spawn_stream_reader(
                stderr_pipe,
                events_tx.clone(),
                jid_task.clone(),
                StreamKind::RunErr,
            );

            let mut timed_out = false;
            let exit_code = tokio::select! {
                status_res = child.wait() => {
                    status_res.ok().and_then(|s| s.code()).unwrap_or(-1)
                }
                _ = &mut kill_rx => {
                    terminate_process_tree(
                        pid,
                        #[cfg(windows)]
                        job_obj.as_deref(),
                    ).await;
                    let _ = child.wait().await;
                    -1
                }
                _ = tokio::time::sleep(Duration::from_millis(timeout_ms)) => {
                    timed_out = true;
                    terminate_process_tree(
                        pid,
                        #[cfg(windows)]
                        job_obj.as_deref(),
                    ).await;
                    let _ = child.wait().await;
                    -1
                }
            };

            jobs_map
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&jid_task);

            let stdout = join_capture_bounded(out_task).await;
            let stderr = join_capture_bounded(err_task).await;
            let duration_ms = start.elapsed().as_millis() as u64;

            let _ = events_tx.send(RunnerEvent::RunExit {
                job_id: jid_task,
                exit_code,
                duration_ms,
                timed_out,
            });
            (exit_code, stdout, stderr, duration_ms, timed_out)
        });

        if req.sync {
            let (exit_code, stdout, stderr, duration_ms, timed_out) = supervisor
                .await
                .map_err(|e| IdeError::internal("RUN_JOIN", e.to_string()))?;
            Ok(RunResponse {
                job_id,
                exit_code: Some(exit_code),
                stdout: Some(stdout),
                stderr: Some(stderr),
                duration_ms: Some(duration_ms),
                timed_out: Some(timed_out),
            })
        } else {
            Ok(RunResponse {
                job_id,
                exit_code: None,
                stdout: None,
                stderr: None,
                duration_ms: None,
                timed_out: None,
            })
        }
    }

    pub fn send_stdin(&self, job_id: &str, data: &str) -> Result<()> {
        let tx = {
            let jobs = self.jobs.lock().unwrap_or_else(|e| e.into_inner());
            jobs.get(job_id)
                .and_then(|job| job.stdin_tx.clone())
                .ok_or_else(|| {
                    IdeError::not_found("JOB_NOT_FOUND", format!("no writable job: {job_id}"))
                })?
        };
        tx.try_send(data.as_bytes().to_vec())
            .map_err(|e| IdeError::internal("STDIN_SEND", e.to_string()))
    }

    pub fn stop(&self, job_id: Option<&str>) -> usize {
        struct StopTarget {
            kill_tx: Option<oneshot::Sender<()>>,
            pid: Option<u32>,
            #[cfg(windows)]
            job_obj: Option<Arc<SharedJobObject>>,
        }

        let to_kill: Vec<StopTarget> = {
            let mut jobs = self.jobs.lock().unwrap_or_else(|e| e.into_inner());
            match job_id {
                Some(id) => {
                    if let Some(job) = jobs.get_mut(id) {
                        vec![StopTarget {
                            kill_tx: job.kill_tx.take(),
                            pid: job.pid,
                            #[cfg(windows)]
                            job_obj: job.job_obj.clone(),
                        }]
                    } else {
                        Vec::new()
                    }
                }
                None => jobs
                    .values_mut()
                    .map(|job| StopTarget {
                        kill_tx: job.kill_tx.take(),
                        pid: job.pid,
                        #[cfg(windows)]
                        job_obj: job.job_obj.clone(),
                    })
                    .collect(),
            }
        };

        let mut stopped = 0usize;
        for target in to_kill {
            let mut signalled = false;
            if let Some(tx) = target.kill_tx {
                let _ = tx.send(());
                signalled = true;
            }
            #[cfg(windows)]
            if let Some(job) = target.job_obj {
                let _ = job.terminate();
                signalled = true;
            }
            if let Some(p) = target.pid {
                #[cfg(unix)]
                if let Ok(pgid) = i32::try_from(p) {
                    let _ = kill_process_group(pgid, libc::SIGTERM);
                    signalled = true;
                }
                #[cfg(windows)]
                if !signalled {
                    if let Ok(wpid) = i32::try_from(p) {
                        let _ = kill_process_group(wpid, 1);
                        signalled = true;
                    }
                }
            }
            if signalled {
                stopped += 1;
            }
        }
        stopped
    }
}

pub fn format_cpp(workspace: &Path, path_hint: Option<&str>, content: &str) -> FormatResponse {
    let Some(clang_format) = find_tool_path(crate::cpp_toolchain::CLANG_FORMAT_CANDIDATES) else {
        return FormatResponse {
            formatted: content.to_string(),
            available: false,
            message: Some("clang-format is not installed".to_string()),
        };
    };
    let assume = path_hint
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.bytes().any(|b| b == 0 || b < 0x20))
        .unwrap_or("main.cpp");
    let argv = vec![
        clang_format.to_string_lossy().into_owned(),
        format!("--assume-filename={assume}"),
    ];
    let opts = ProcessOptions {
        cwd: if workspace.is_dir() {
            Some(workspace.to_path_buf())
        } else {
            None
        },
        stdin_data: Some(content.as_bytes().to_vec()),
        timeout: Some(Duration::from_secs(10)),
        max_output_bytes: Some(MAX_CAPTURE_BYTES),
        ..Default::default()
    };
    match run_command(&argv, &opts) {
        Ok(out) if !out.timed_out && out.exit_code == Some(0) => FormatResponse {
            formatted: String::from_utf8_lossy(&out.stdout).into_owned(),
            available: true,
            message: None,
        },
        Ok(out) => FormatResponse {
            formatted: content.to_string(),
            available: true,
            message: Some(String::from_utf8_lossy(&out.stderr).trim().to_string()),
        },
        Err(err) => FormatResponse {
            formatted: content.to_string(),
            available: false,
            message: Some(err.to_string()),
        },
    }
}

#[derive(Clone, Copy)]
enum StreamKind {
    BuildOut,
    BuildErr,
    RunOut,
    RunErr,
}

fn spawn_stream_reader<R: tokio::io::AsyncRead + Unpin + Send + 'static>(
    pipe: Option<R>,
    events_tx: broadcast::Sender<RunnerEvent>,
    job_id: String,
    kind: StreamKind,
) -> tokio::task::JoinHandle<String> {
    tokio::spawn(async move {
        let Some(mut reader) = pipe else {
            return String::new();
        };
        let mut buf = [0u8; CHUNK_SIZE];
        let mut captured = Vec::new();
        let mut pending_utf8 = Vec::new();
        loop {
            match reader.read(&mut buf).await {
                Ok(0) => break,
                Ok(n) => {
                    if captured.len() < MAX_CAPTURE_BYTES {
                        let take = (MAX_CAPTURE_BYTES - captured.len()).min(n);
                        captured.extend_from_slice(&buf[..take]);
                    }
                    let text = decode_utf8_streaming(&mut pending_utf8, &buf[..n]);
                    if !text.is_empty() {
                        let ev = match kind {
                            StreamKind::BuildOut => RunnerEvent::BuildOut {
                                job_id: job_id.clone(),
                                data: text,
                            },
                            StreamKind::BuildErr => RunnerEvent::BuildErr {
                                job_id: job_id.clone(),
                                data: text,
                            },
                            StreamKind::RunOut => RunnerEvent::RunOut {
                                job_id: job_id.clone(),
                                data: text,
                            },
                            StreamKind::RunErr => RunnerEvent::RunErr {
                                job_id: job_id.clone(),
                                data: text,
                            },
                        };
                        let _ = events_tx.send(ev);
                    }
                }
                Err(_) => break,
            }
        }
        if !pending_utf8.is_empty() {
            let tail = String::from_utf8_lossy(&pending_utf8).into_owned();
            let ev = match kind {
                StreamKind::BuildOut => RunnerEvent::BuildOut { job_id, data: tail },
                StreamKind::BuildErr => RunnerEvent::BuildErr { job_id, data: tail },
                StreamKind::RunOut => RunnerEvent::RunOut { job_id, data: tail },
                StreamKind::RunErr => RunnerEvent::RunErr { job_id, data: tail },
            };
            let _ = events_tx.send(ev);
        }
        String::from_utf8_lossy(&captured).into_owned()
    })
}

pub(crate) fn decode_utf8_streaming(pending: &mut Vec<u8>, chunk: &[u8]) -> String {
    pending.extend_from_slice(chunk);
    let mut out = String::new();
    loop {
        match std::str::from_utf8(pending) {
            Ok(valid) => {
                out.push_str(valid);
                pending.clear();
                break;
            }
            Err(err) => {
                let valid_up_to = err.valid_up_to();
                if valid_up_to > 0 {
                    let s = std::str::from_utf8(&pending[..valid_up_to]).expect("valid prefix");
                    out.push_str(s);
                    pending.drain(..valid_up_to);
                }
                if let Some(error_len) = err.error_len() {
                    out.push('\u{FFFD}');
                    pending.drain(..error_len);
                } else {
                    // Incomplete multi-byte sequence at chunk end; retain for next read.
                    break;
                }
            }
        }
    }
    out
}

async fn join_capture_bounded(mut handle: tokio::task::JoinHandle<String>) -> String {
    tokio::select! {
        res = &mut handle => res.unwrap_or_default(),
        _ = tokio::time::sleep(Duration::from_millis(500)) => {
            handle.abort();
            String::new()
        }
    }
}

pub(crate) fn configure_process_group(cmd: &mut Command) {
    #[cfg(unix)]
    cmd.process_group(0);

    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::CREATE_NEW_PROCESS_GROUP;
        cmd.creation_flags(CREATE_NEW_PROCESS_GROUP);
    }
}

pub(crate) async fn terminate_process_tree(
    pid: Option<u32>,
    #[cfg(windows)] job_obj: Option<&SharedJobObject>,
) {
    #[cfg(unix)]
    if let Some(p) = pid {
        if let Ok(pgid) = i32::try_from(p) {
            let _ = kill_process_group(pgid, libc::SIGTERM);
            tokio::time::sleep(Duration::from_millis(100)).await;
            let _ = kill_process_group(pgid, libc::SIGKILL);
        }
    }
    #[cfg(windows)]
    {
        if let Some(job) = job_obj {
            if job.terminate() {
                return;
            }
        }
        if let Some(p) = pid {
            if let Ok(wpid) = i32::try_from(p) {
                let _ = kill_process_group(wpid, 1);
            }
        }
    }
}

fn resolve_build_sources(
    workspace: &Path,
    cfg: &CppProjectConfig,
    has_config: bool,
    active_file: Option<&str>,
) -> Result<Vec<PathBuf>> {
    if !has_config {
        if let Some(active) = active_file {
            if !active.trim().is_empty() && is_source_file(active, &cfg.language) {
                let full = resolve_contained_path(workspace, active)?;
                if !full.is_file() {
                    return Err(IdeError::not_found(
                        "SOURCE_NOT_FOUND",
                        format!("source file not found: {active}"),
                    ));
                }
                return Ok(vec![full]);
            }
        }
    }

    let auto_scan = cfg.sources.is_empty() || (cfg.sources.len() == 1 && cfg.sources[0] == "auto");
    if auto_scan {
        let mut sources = Vec::new();
        let walker = WalkDir::new(workspace).follow_links(false).into_iter();
        for entry_res in walker.filter_entry(|e| {
            if e.depth() == 0 {
                return true;
            }
            let name = e.file_name().to_string_lossy();
            !matches!(
                name.as_ref(),
                ".git" | ".codenova" | "build" | "dist" | "target" | "node_modules"
            )
        }) {
            let Ok(entry) = entry_res else {
                continue;
            };
            if !entry.file_type().is_file() {
                continue;
            }
            let name = entry.file_name().to_string_lossy();
            if is_source_file(&name, &cfg.language) {
                sources.push(entry.into_path());
            }
        }
        sources.sort();
        return Ok(sources);
    }

    let mut out = Vec::new();
    for rel in &cfg.sources {
        let full = resolve_contained_path(workspace, rel)?;
        if !full.is_file() {
            return Err(IdeError::not_found(
                "SOURCE_NOT_FOUND",
                format!("source file not found: {rel}"),
            ));
        }
        out.push(full);
    }
    Ok(out)
}

pub(crate) fn is_source_file(name: &str, language: &str) -> bool {
    let ext = name
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    if language == "c" {
        ext == "c"
    } else {
        matches!(ext.as_str(), "cpp" | "cc" | "cxx")
    }
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    #[tokio::test]
    async fn real_build_run_stdin_args_and_error_diagnostics() {
        let tmp = TempDir::new().unwrap();
        let ws = tmp.path();
        fs::write(
            ws.join("io.cpp"),
            r#"#include <iostream>
#include <string>
int main(int argc, char** argv) {
    for (int i = 1; i < argc; ++i) std::cout << "A:" << argv[i] << '\n';
    std::string line;
    std::getline(std::cin, line);
    std::cout << "S:" << line << '\n';
    return 0;
}
"#,
        )
        .unwrap();

        let runner = RunnerService::new();
        let build = runner.build(ws, Some("io.cpp")).await.unwrap();
        assert!(build.success, "stderr={}", build.stderr);
        assert_eq!(build.exit_code, 0);
        assert!(ws.join(&build.binary_path).is_file());

        // Sync run with args & stdin.
        let run = runner
            .run(
                ws,
                RunRequest {
                    binary_path: Some(build.binary_path.clone()),
                    args: Some(vec!["hello".into(), "two words".into()]),
                    stdin: Some("viet chào\n".into()),
                    timeout_ms: Some(5000),
                    sync: true,
                },
            )
            .await
            .unwrap();
        assert_eq!(run.exit_code, Some(0));
        assert_eq!(run.timed_out, Some(false));
        let out = run.stdout.unwrap();
        assert!(out.contains("A:hello\n"));
        assert!(out.contains("A:two words\n"));
        assert!(out.contains("S:viet chào\n"));

        // Async run + live stdin over channel.
        let mut rx = runner.subscribe();
        let async_run = runner
            .run(
                ws,
                RunRequest {
                    binary_path: Some(build.binary_path),
                    args: None,
                    stdin: None,
                    timeout_ms: Some(5000),
                    sync: false,
                },
            )
            .await
            .unwrap();
        runner.send_stdin(&async_run.job_id, "live!\n").unwrap();
        let mut collected = String::new();
        let mut exited = false;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while tokio::time::Instant::now() < deadline {
            if let Ok(Ok(ev)) = tokio::time::timeout(Duration::from_secs(2), rx.recv()).await {
                match ev {
                    RunnerEvent::RunOut { job_id, data } if job_id == async_run.job_id => {
                        collected.push_str(&data);
                    }
                    RunnerEvent::RunExit {
                        job_id, exit_code, ..
                    } if job_id == async_run.job_id => {
                        assert_eq!(exit_code, 0);
                        exited = true;
                        break;
                    }
                    _ => {}
                }
            }
        }
        assert!(exited);
        assert!(collected.contains("S:live!"));

        // Syntax error produces parsed diagnostics.
        fs::write(
            ws.join("broken.cpp"),
            "int main() {\n    missing_sym();\n    return 0;\n}\n",
        )
        .unwrap();
        let bad = runner.build(ws, Some("broken.cpp")).await.unwrap();
        assert!(!bad.success);
        assert!(bad
            .diagnostics
            .iter()
            .any(|d| d.severity == "error" && d.file == "broken.cpp"));
    }

    #[tokio::test]
    async fn real_timeout_kills_infinite_loop() {
        let tmp = TempDir::new().unwrap();
        let ws = tmp.path();
        fs::write(
            ws.join("loop.cpp"),
            "#include <thread>\n#include <chrono>\nint main(){ while(true){ std::this_thread::sleep_for(std::chrono::milliseconds(50)); } }\n",
        )
        .unwrap();

        let runner = RunnerService::new();
        let build = runner.build(ws, Some("loop.cpp")).await.unwrap();
        assert!(build.success);

        let start = Instant::now();
        let run = runner
            .run(
                ws,
                RunRequest {
                    binary_path: Some(build.binary_path),
                    args: None,
                    stdin: None,
                    timeout_ms: Some(300),
                    sync: true,
                },
            )
            .await
            .unwrap();
        assert_eq!(run.timed_out, Some(true));
        assert!(start.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn decode_utf8_streaming_preserves_split_vietnamese_codepoint() {
        let full = "Xin chào ệ!".as_bytes();
        let mut pending = Vec::new();
        let mut out = String::new();
        for chunk in full.chunks(2) {
            out.push_str(&decode_utf8_streaming(&mut pending, chunk));
        }
        assert!(pending.is_empty());
        assert_eq!(out, "Xin chào ệ!");
    }

    #[tokio::test]
    async fn build_with_settings_defaults_and_config_override() {
        let tmp = TempDir::new().unwrap();
        let ws = tmp.path();
        fs::write(
            ws.join("flag.cpp"),
            "#include <iostream>\nint main(){ std::cout << CN_VAL << '\\n'; return 0; }\n",
        )
        .unwrap();

        let settings = Settings {
            cpp_std: "c++20".into(),
            cpp_flags: vec!["-DCN_VAL=77".into()],
            ..Settings::default()
        };
        let runner = RunnerService::new();
        let res = runner
            .build_with_settings(ws, Some("flag.cpp"), Some(&settings))
            .await
            .unwrap();
        assert!(res.success, "stderr: {}", res.stderr);
        assert!(res.command.iter().any(|a| a == "-DCN_VAL=77"));

        let cfg = CppProjectConfig {
            flags: vec!["-DCN_VAL=99".into()],
            ..CppProjectConfig::default()
        };
        RunnerService::save_config(ws, &cfg).unwrap();
        let res_override = runner
            .build_with_settings(ws, Some("flag.cpp"), Some(&settings))
            .await
            .unwrap();
        assert!(res_override.success, "stderr: {}", res_override.stderr);
        assert!(res_override.command.iter().any(|a| a == "-DCN_VAL=99"));
        assert!(!res_override.command.iter().any(|a| a == "-DCN_VAL=77"));
    }
}
