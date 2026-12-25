use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use codenova_common::fs_safe::{atomic_write_file, resolve_contained_path, strip_windows_verbatim};
use codenova_common::process::kill_process_group;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{broadcast, oneshot, Mutex, Notify};
use walkdir::WalkDir;

use crate::cpp_symbols::{complete_fallback, CompletionItem};
use crate::cpp_toolchain::{detect_version, find_tool_path, CLANGD_CANDIDATES};
use crate::diagnostics_parser::Diagnostic;
use crate::error::{IdeError, Result};
#[cfg(windows)]
use crate::runner_service::SharedJobObject;
use crate::runner_service::{configure_process_group, terminate_process_tree, RunnerService};
use crate::workspace_service::detect_language;

const MAX_LSP_MESSAGE_BYTES: usize = 64 * 1024 * 1024;
const LSP_INIT_TIMEOUT: Duration = Duration::from_secs(10);
const LSP_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const LSP_DIAGNOSTICS_WAIT_TIMEOUT: Duration = Duration::from_secs(8);
const MAX_COMPLETION_ITEMS: usize = 100;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum LspEvent {
    #[serde(rename_all = "camelCase")]
    LspDiagnostics {
        path: String,
        diagnostics: Vec<Diagnostic>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LspStatus {
    pub available: bool,
    pub running: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub binary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub root: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LspCompletionResponse {
    pub source: String,
    pub items: Vec<CompletionItem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LspHoverResponse {
    pub available: bool,
    pub source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub contents: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LspLocation {
    pub path: String,
    pub line: u32,
    pub col: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LspDefinitionResponse {
    pub available: bool,
    pub locations: Vec<LspLocation>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LspDiagnosticsResponse {
    pub source: String,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PositionEncoding {
    Utf8,
    Utf16,
}

#[derive(Debug, Clone, Default)]
struct CachedDiagnostics {
    seq: u64,
    version: Option<i64>,
    diagnostics: Vec<Diagnostic>,
}

struct OpenDoc {
    version: i64,
    content: String,
}

struct ClangdProcess {
    root: PathBuf,
    binary: PathBuf,
    stdin: Mutex<ChildStdin>,
    child: Mutex<Option<Child>>,
    pid: Option<u32>,
    #[cfg(windows)]
    job_obj: Option<SharedJobObject>,
    next_id: AtomicU64,
    diag_seq: AtomicU64,
    alive: AtomicBool,
    encoding: StdMutex<PositionEncoding>,
    pending: StdMutex<HashMap<u64, oneshot::Sender<std::result::Result<Value, Value>>>>,
    open_docs: Mutex<HashMap<PathBuf, OpenDoc>>,
    diag_cache: StdMutex<HashMap<String, CachedDiagnostics>>,
    diag_notify: Notify,
    events_tx: broadcast::Sender<LspEvent>,
}

impl ClangdProcess {
    fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Acquire)
    }

    fn encoding(&self) -> PositionEncoding {
        *self.encoding.lock().unwrap_or_else(|e| e.into_inner())
    }

    async fn send_message(&self, msg: &Value) -> std::result::Result<(), String> {
        let bytes = serde_json::to_vec(msg).map_err(|e| e.to_string())?;
        let header = format!("Content-Length: {}\r\n\r\n", bytes.len());
        let mut stdin = self.stdin.lock().await;
        stdin
            .write_all(header.as_bytes())
            .await
            .map_err(|e| e.to_string())?;
        stdin.write_all(&bytes).await.map_err(|e| e.to_string())?;
        stdin.flush().await.map_err(|e| e.to_string())
    }

    async fn send_notification(
        &self,
        method: &str,
        params: Value,
    ) -> std::result::Result<(), String> {
        let msg = json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
        });
        self.send_message(&msg).await
    }

    async fn send_request(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> std::result::Result<Value, String> {
        if !self.is_alive() {
            return Err("clangd process is not running".to_string());
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        {
            let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            pending.insert(id, tx);
        }
        let msg = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        if let Err(err) = self.send_message(&msg).await {
            self.pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&id);
            self.alive.store(false, Ordering::Release);
            return Err(err);
        }
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(Ok(val))) => Ok(val),
            Ok(Ok(Err(rpc_err))) => Err(rpc_err
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("LSP error")
                .to_string()),
            Ok(Err(_)) => Err("clangd closed before responding".to_string()),
            Err(_) => {
                self.pending
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&id);
                Err(format!("clangd request timed out: {method}"))
            }
        }
    }

    /// Synchronizes an open or changed document with clangd without touching disk.
    /// Returns `(doc_version, changed_or_opened)`.
    async fn sync_document(
        &self,
        abs_path: &Path,
        content: &str,
    ) -> std::result::Result<(i64, bool), String> {
        let mut docs = self.open_docs.lock().await;
        let uri = path_to_file_uri(abs_path);
        if let Some(doc) = docs.get_mut(abs_path) {
            if doc.content == content {
                return Ok((doc.version, false));
            }
            let next_ver = doc.version + 1;
            self.send_notification(
                "textDocument/didChange",
                json!({
                    "textDocument": { "uri": uri, "version": next_ver },
                    "contentChanges": [{ "text": content }],
                }),
            )
            .await?;
            doc.version = next_ver;
            doc.content = content.to_string();
            Ok((next_ver, true))
        } else {
            let lang_id = lsp_language_id(abs_path);
            self.send_notification(
                "textDocument/didOpen",
                json!({
                    "textDocument": {
                        "uri": uri,
                        "languageId": lang_id,
                        "version": 1,
                        "text": content,
                    }
                }),
            )
            .await?;
            docs.insert(
                abs_path.to_path_buf(),
                OpenDoc {
                    version: 1,
                    content: content.to_string(),
                },
            );
            Ok((1, true))
        }
    }

    async fn shutdown_gracefully(&self) {
        if self.alive.swap(false, Ordering::AcqRel) {
            let id = self.next_id.fetch_add(1, Ordering::Relaxed);
            let (tx, rx) = oneshot::channel();
            {
                let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
                pending.insert(id, tx);
            }
            let _ = self
                .send_message(&json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "method": "shutdown",
                    "params": Value::Null,
                }))
                .await;
            let _ = tokio::time::timeout(Duration::from_millis(800), rx).await;
            let _ = self.send_notification("exit", Value::Null).await;
        }

        let child_opt = self.child.lock().await.take();
        if let Some(mut child) = child_opt {
            match tokio::time::timeout(Duration::from_millis(500), child.wait()).await {
                Ok(_) => {}
                Err(_) => {
                    terminate_process_tree(
                        self.pid,
                        #[cfg(windows)]
                        self.job_obj.as_ref(),
                    )
                    .await;
                    let _ = tokio::time::timeout(Duration::from_millis(500), child.wait()).await;
                }
            }
        }
        fail_all_pending(&self.pending, "clangd shutting down");
        self.diag_notify.notify_waiters();
    }
}

impl Drop for ClangdProcess {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::Release);
        #[cfg(windows)]
        if let Some(ref job) = self.job_obj {
            let _ = job.terminate();
        }
        if let Some(pid) = self.pid {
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

fn fail_all_pending(
    pending: &StdMutex<HashMap<u64, oneshot::Sender<std::result::Result<Value, Value>>>>,
    reason: &str,
) {
    let mut map = pending.lock().unwrap_or_else(|e| e.into_inner());
    for (_, tx) in map.drain() {
        let _ = tx.send(Err(json!({ "message": reason })));
    }
}

type VersionCache = Option<(PathBuf, Option<String>)>;

#[derive(Clone)]
pub struct ClangdClient {
    proc_guard: Arc<Mutex<Option<Arc<ClangdProcess>>>>,
    events_tx: broadcast::Sender<LspEvent>,
    version_cache: Arc<StdMutex<VersionCache>>,
}

impl Default for ClangdClient {
    fn default() -> Self {
        Self::new()
    }
}

impl ClangdClient {
    pub fn new() -> Self {
        let (events_tx, _) = broadcast::channel(256);
        Self {
            proc_guard: Arc::new(Mutex::new(None)),
            events_tx,
            version_cache: Arc::new(StdMutex::new(None)),
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<LspEvent> {
        self.events_tx.subscribe()
    }

    fn cached_version(&self, binary: &Path) -> Option<String> {
        let mut cache = self.version_cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((ref path, ref ver)) = *cache {
            if path == binary {
                return ver.clone();
            }
        }
        let ver = detect_version(binary);
        *cache = Some((binary.to_path_buf(), ver.clone()));
        ver
    }

    pub async fn status(&self) -> LspStatus {
        let binary = find_tool_path(CLANGD_CANDIDATES);
        let active = {
            let guard = self.proc_guard.lock().await;
            guard
                .as_ref()
                .filter(|p| p.is_alive())
                .map(|p| (p.binary.clone(), p.root.clone()))
        };

        let Some(bin_path) = binary else {
            return LspStatus {
                available: false,
                running: false,
                binary: None,
                version: None,
                root: None,
            };
        };

        let ver = self.cached_version(&bin_path);
        match active {
            Some((active_bin, root)) => LspStatus {
                available: true,
                running: true,
                binary: Some(strip_windows_verbatim(&active_bin.to_string_lossy()).into_owned()),
                version: ver,
                root: Some(strip_windows_verbatim(&root.to_string_lossy()).into_owned()),
            },
            None => LspStatus {
                available: true,
                running: false,
                binary: Some(strip_windows_verbatim(&bin_path.to_string_lossy()).into_owned()),
                version: ver,
                root: None,
            },
        }
    }

    pub async fn switch_root(&self, _new_root: &Path) {
        self.shutdown().await;
    }

    pub async fn shutdown(&self) {
        let proc_opt = {
            let mut guard = self.proc_guard.lock().await;
            guard.take()
        };
        if let Some(proc) = proc_opt {
            proc.shutdown_gracefully().await;
        }
    }

    async fn ensure_started(&self, ws_root: &Path) -> Option<Arc<ClangdProcess>> {
        let binary = find_tool_path(CLANGD_CANDIDATES)?;
        let canon_root = fs::canonicalize(ws_root).unwrap_or_else(|_| ws_root.to_path_buf());
        let clean_root =
            PathBuf::from(strip_windows_verbatim(&canon_root.to_string_lossy()).into_owned());

        let mut guard = self.proc_guard.lock().await;
        if let Some(ref existing) = *guard {
            if existing.is_alive() && existing.root == clean_root {
                return Some(Arc::clone(existing));
            }
            let old = guard.take();
            if let Some(o) = old {
                o.shutdown_gracefully().await;
            }
        }

        // Auto-generate compile_flags.txt only when neither compile_commands.json
        // nor compile_flags.txt exists and workspace contains C/C++ files.
        let _ = maybe_generate_compile_flags(&clean_root);

        let spawned = spawn_clangd(&binary, &clean_root, self.events_tx.clone()).await;
        match spawned {
            Ok(proc) => {
                *guard = Some(Arc::clone(&proc));
                Some(proc)
            }
            Err(err) => {
                tracing::warn!("failed starting clangd ({binary:?}): {err}");
                None
            }
        }
    }

    fn resolve_target_and_content(
        ws_root: &Path,
        rel_path: &str,
        content_override: Option<&str>,
    ) -> Result<(PathBuf, String, String)> {
        let abs = resolve_contained_path(ws_root, rel_path)?;
        let rel_norm = crate::workspace_service::relative_slash_path(ws_root, &abs);
        let content = match content_override {
            Some(c) => c.to_string(),
            None => {
                if !abs.is_file() {
                    return Err(IdeError::not_found(
                        "NOT_FOUND",
                        format!("file not found: {rel_path}"),
                    ));
                }
                fs::read_to_string(&abs)
                    .map_err(|e| IdeError::internal("READ_FAILED", e.to_string()))?
            }
        };
        Ok((abs, rel_norm, content))
    }

    fn validate_position(line: i64, col: i64) -> Result<(u32, u32)> {
        if line < 1 || col < 1 {
            return Err(IdeError::bad_request(
                "INVALID_POSITION",
                "line and col must be 1-based positive integers",
            ));
        }
        Ok((
            line.min(u32::MAX as i64) as u32,
            col.min(u32::MAX as i64) as u32,
        ))
    }

    pub async fn completion(
        &self,
        ws_root: &Path,
        rel_path: &str,
        line: i64,
        col: i64,
        content_override: Option<&str>,
    ) -> Result<LspCompletionResponse> {
        let (line_1, col_1) = Self::validate_position(line, col)?;
        let (abs, _rel_norm, content) =
            Self::resolve_target_and_content(ws_root, rel_path, content_override)?;

        if let Some(proc) = self.ensure_started(ws_root).await {
            if let Ok((_ver, _)) = proc.sync_document(&abs, &content).await {
                if let Some((lsp_line, lsp_char)) =
                    pos_1based_to_lsp(&content, line_1, col_1, proc.encoding())
                {
                    let params = json!({
                        "textDocument": { "uri": path_to_file_uri(&abs) },
                        "position": { "line": lsp_line, "character": lsp_char },
                    });
                    if let Ok(result) = proc
                        .send_request("textDocument/completion", params, LSP_REQUEST_TIMEOUT)
                        .await
                    {
                        let items = parse_completion_result(&result);
                        return Ok(LspCompletionResponse {
                            source: "clangd".to_string(),
                            items,
                        });
                    }
                } else {
                    return Ok(LspCompletionResponse {
                        source: "clangd".to_string(),
                        items: Vec::new(),
                    });
                }
            }
        }

        Ok(LspCompletionResponse {
            source: "symbols".to_string(),
            items: complete_fallback(&content, line_1, col_1),
        })
    }

    pub async fn hover(
        &self,
        ws_root: &Path,
        rel_path: &str,
        line: i64,
        col: i64,
        content_override: Option<&str>,
    ) -> Result<LspHoverResponse> {
        let (line_1, col_1) = Self::validate_position(line, col)?;
        let (abs, _rel_norm, content) =
            Self::resolve_target_and_content(ws_root, rel_path, content_override)?;

        let Some(proc) = self.ensure_started(ws_root).await else {
            return Ok(LspHoverResponse {
                available: false,
                source: "none".to_string(),
                contents: None,
            });
        };
        if proc.sync_document(&abs, &content).await.is_err() {
            return Ok(LspHoverResponse {
                available: false,
                source: "none".to_string(),
                contents: None,
            });
        }
        let Some((lsp_line, lsp_char)) =
            pos_1based_to_lsp(&content, line_1, col_1, proc.encoding())
        else {
            return Ok(LspHoverResponse {
                available: false,
                source: "clangd".to_string(),
                contents: None,
            });
        };

        let params = json!({
            "textDocument": { "uri": path_to_file_uri(&abs) },
            "position": { "line": lsp_line, "character": lsp_char },
        });
        match proc
            .send_request("textDocument/hover", params, LSP_REQUEST_TIMEOUT)
            .await
        {
            Ok(result) => {
                let text = extract_hover_contents(&result);
                Ok(LspHoverResponse {
                    available: text.is_some(),
                    source: "clangd".to_string(),
                    contents: text,
                })
            }
            Err(_) => Ok(LspHoverResponse {
                available: false,
                source: "none".to_string(),
                contents: None,
            }),
        }
    }

    pub async fn definition(
        &self,
        ws_root: &Path,
        rel_path: &str,
        line: i64,
        col: i64,
        content_override: Option<&str>,
    ) -> Result<LspDefinitionResponse> {
        let (line_1, col_1) = Self::validate_position(line, col)?;
        let (abs, _rel_norm, content) =
            Self::resolve_target_and_content(ws_root, rel_path, content_override)?;

        let Some(proc) = self.ensure_started(ws_root).await else {
            return Ok(LspDefinitionResponse {
                available: false,
                locations: Vec::new(),
            });
        };
        if proc.sync_document(&abs, &content).await.is_err() {
            return Ok(LspDefinitionResponse {
                available: false,
                locations: Vec::new(),
            });
        }
        let Some((lsp_line, lsp_char)) =
            pos_1based_to_lsp(&content, line_1, col_1, proc.encoding())
        else {
            return Ok(LspDefinitionResponse {
                available: true,
                locations: Vec::new(),
            });
        };

        let params = json!({
            "textDocument": { "uri": path_to_file_uri(&abs) },
            "position": { "line": lsp_line, "character": lsp_char },
        });
        match proc
            .send_request("textDocument/definition", params, LSP_REQUEST_TIMEOUT)
            .await
        {
            Ok(result) => {
                let locations = parse_definition_locations(&result, &proc.root, proc.encoding());
                Ok(LspDefinitionResponse {
                    available: true,
                    locations,
                })
            }
            Err(_) => Ok(LspDefinitionResponse {
                available: false,
                locations: Vec::new(),
            }),
        }
    }

    pub async fn diagnostics(
        &self,
        ws_root: &Path,
        rel_path: &str,
        content: &str,
    ) -> Result<LspDiagnosticsResponse> {
        let (abs, rel_norm, _) =
            Self::resolve_target_and_content(ws_root, rel_path, Some(content))?;

        let Some(proc) = self.ensure_started(ws_root).await else {
            return Ok(LspDiagnosticsResponse {
                source: "none".to_string(),
                diagnostics: Vec::new(),
            });
        };

        let prev_seq = {
            let cache = proc.diag_cache.lock().unwrap_or_else(|e| e.into_inner());
            cache.get(&rel_norm).map(|c| c.seq).unwrap_or(0)
        };

        let (doc_ver, changed) = match proc.sync_document(&abs, content).await {
            Ok(pair) => pair,
            Err(_) => {
                return Ok(LspDiagnosticsResponse {
                    source: "none".to_string(),
                    diagnostics: Vec::new(),
                });
            }
        };

        if !changed {
            let cached = {
                let cache = proc.diag_cache.lock().unwrap_or_else(|e| e.into_inner());
                cache.get(&rel_norm).cloned()
            };
            if let Some(entry) = cached {
                let _ = proc.events_tx.send(LspEvent::LspDiagnostics {
                    path: rel_norm,
                    diagnostics: entry.diagnostics.clone(),
                });
                return Ok(LspDiagnosticsResponse {
                    source: "clangd".to_string(),
                    diagnostics: entry.diagnostics,
                });
            }
        }

        let deadline = tokio::time::Instant::now() + LSP_DIAGNOSTICS_WAIT_TIMEOUT;
        loop {
            let notified = proc.diag_notify.notified();
            {
                let cache = proc.diag_cache.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(entry) = cache.get(&rel_norm) {
                    if entry.version == Some(doc_ver)
                        || (entry.version.is_none() && entry.seq > prev_seq)
                    {
                        return Ok(LspDiagnosticsResponse {
                            source: "clangd".to_string(),
                            diagnostics: entry.diagnostics.clone(),
                        });
                    }
                }
            }
            if !proc.is_alive() {
                break;
            }
            let now = tokio::time::Instant::now();
            if now >= deadline {
                break;
            }
            let _ = tokio::time::timeout(deadline - now, notified).await;
        }

        let fallback = {
            let cache = proc.diag_cache.lock().unwrap_or_else(|e| e.into_inner());
            cache
                .get(&rel_norm)
                .map(|c| c.diagnostics.clone())
                .unwrap_or_default()
        };
        let _ = proc.events_tx.send(LspEvent::LspDiagnostics {
            path: rel_norm,
            diagnostics: fallback.clone(),
        });
        Ok(LspDiagnosticsResponse {
            source: "clangd".to_string(),
            diagnostics: fallback,
        })
    }
}

async fn spawn_clangd(
    binary: &Path,
    ws_root: &Path,
    events_tx: broadcast::Sender<LspEvent>,
) -> std::result::Result<Arc<ClangdProcess>, String> {
    let mut cmd = Command::new(binary);
    cmd.args([
        "--header-insertion=never",
        "--pch-storage=memory",
        "--log=error",
        "-j=2",
    ])
    .current_dir(ws_root)
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .kill_on_drop(true);
    configure_process_group(&mut cmd);

    let mut child = cmd.spawn().map_err(|e| format!("spawn failed: {e}"))?;
    let pid = child.id();
    #[cfg(windows)]
    let job_obj = SharedJobObject::new_and_assign(&child);

    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| "missing clangd stdin pipe".to_string())?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "missing clangd stdout pipe".to_string())?;
    let stderr = child.stderr.take();

    let proc = Arc::new(ClangdProcess {
        root: ws_root.to_path_buf(),
        binary: binary.to_path_buf(),
        stdin: Mutex::new(stdin),
        child: Mutex::new(Some(child)),
        pid,
        #[cfg(windows)]
        job_obj,
        next_id: AtomicU64::new(1),
        diag_seq: AtomicU64::new(1),
        alive: AtomicBool::new(true),
        encoding: StdMutex::new(PositionEncoding::Utf16),
        pending: StdMutex::new(HashMap::new()),
        open_docs: Mutex::new(HashMap::new()),
        diag_cache: StdMutex::new(HashMap::new()),
        diag_notify: Notify::new(),
        events_tx,
    });

    // Drain stderr so clangd never stalls on a full pipe.
    if let Some(mut err_pipe) = stderr {
        tokio::spawn(async move {
            let mut reader = BufReader::new(&mut err_pipe);
            let mut line = String::new();
            while let Ok(n) = reader.read_line(&mut line).await {
                if n == 0 {
                    break;
                }
                tracing::debug!("clangd stderr: {}", line.trim_end());
                line.clear();
            }
        });
    }

    // Spawn JSON-RPC stdout reader task.
    let reader_proc = Arc::clone(&proc);
    tokio::spawn(async move {
        let mut reader = BufReader::new(stdout);
        while let Ok(Some(msg)) = read_lsp_message(&mut reader).await {
            handle_incoming_lsp_message(&reader_proc, msg).await;
        }
        reader_proc.alive.store(false, Ordering::Release);
        fail_all_pending(&reader_proc.pending, "clangd exited");
        reader_proc.diag_notify.notify_waiters();
    });

    let root_uri = path_to_file_uri(ws_root);
    let init_params = json!({
        "processId": std::process::id(),
        "rootUri": root_uri,
        "workspaceFolders": [{
            "uri": root_uri,
            "name": ws_root.file_name().and_then(|n| n.to_str()).unwrap_or("workspace"),
        }],
        "capabilities": {
            "general": {
                "positionEncodings": ["utf-8", "utf-16"],
            },
            "textDocument": {
                "synchronization": {
                    "didSave": false,
                    "willSave": false,
                    "dynamicRegistration": false,
                },
                "completion": {
                    "completionItem": {
                        "snippetSupport": false,
                        "documentationFormat": ["markdown", "plaintext"],
                    }
                },
                "hover": {
                    "contentFormat": ["markdown", "plaintext"],
                },
                "definition": {
                    "linkSupport": true,
                },
                "publishDiagnostics": {
                    "relatedInformation": false,
                },
            }
        }
    });

    let init_res = match proc
        .send_request("initialize", init_params, LSP_INIT_TIMEOUT)
        .await
    {
        Ok(val) => val,
        Err(err) => {
            proc.shutdown_gracefully().await;
            return Err(format!("initialize failed: {err}"));
        }
    };

    if let Some(enc) = init_res
        .pointer("/capabilities/positionEncoding")
        .and_then(Value::as_str)
    {
        let mut guard = proc.encoding.lock().unwrap_or_else(|e| e.into_inner());
        *guard = if enc.eq_ignore_ascii_case("utf-8") {
            PositionEncoding::Utf8
        } else {
            PositionEncoding::Utf16
        };
    }

    if let Err(err) = proc.send_notification("initialized", json!({})).await {
        proc.shutdown_gracefully().await;
        return Err(format!("initialized notify failed: {err}"));
    }

    Ok(proc)
}

async fn read_lsp_message<R: tokio::io::AsyncBufRead + Unpin>(
    reader: &mut R,
) -> std::io::Result<Option<Value>> {
    let mut content_len: Option<usize> = None;
    let mut header_line = String::new();
    loop {
        header_line.clear();
        let n = reader.read_line(&mut header_line).await?;
        if n == 0 {
            return Ok(None);
        }
        let trimmed = header_line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some((name, val)) = trimmed.split_once(':') {
            if name.trim().eq_ignore_ascii_case("content-length") {
                if let Ok(len) = val.trim().parse::<usize>() {
                    if len > MAX_LSP_MESSAGE_BYTES {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::InvalidData,
                            "LSP message exceeds size cap",
                        ));
                    }
                    content_len = Some(len);
                }
            }
        }
    }
    let Some(len) = content_len else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "missing Content-Length header",
        ));
    };
    let mut payload = vec![0u8; len];
    reader.read_exact(&mut payload).await?;
    let val: Value = serde_json::from_slice(&payload)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    Ok(Some(val))
}

async fn handle_incoming_lsp_message(proc: &Arc<ClangdProcess>, msg: Value) {
    let id_val = msg.get("id").cloned();
    let method = msg.get("method").and_then(Value::as_str);

    match (id_val, method) {
        // Response to client->server request.
        (Some(id_v), None) => {
            if let Some(id) = id_v.as_u64() {
                let tx_opt = proc
                    .pending
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&id);
                if let Some(tx) = tx_opt {
                    if let Some(err) = msg.get("error") {
                        let _ = tx.send(Err(err.clone()));
                    } else {
                        let _ = tx.send(Ok(msg.get("result").cloned().unwrap_or(Value::Null)));
                    }
                }
            }
        }
        // Server->client request: reply null immediately so clangd never blocks.
        (Some(id_v), Some(_method)) => {
            let _ = proc
                .send_message(&json!({
                    "jsonrpc": "2.0",
                    "id": id_v,
                    "result": Value::Null,
                }))
                .await;
        }
        // Server->client notification.
        (None, Some("textDocument/publishDiagnostics")) => {
            if let Some(params) = msg.get("params") {
                handle_publish_diagnostics(proc, params).await;
            }
        }
        _ => {}
    }
}

async fn handle_publish_diagnostics(proc: &Arc<ClangdProcess>, params: &Value) {
    let Some(uri) = params.get("uri").and_then(Value::as_str) else {
        return;
    };
    let rel = normalize_uri_to_workspace_rel(uri, &proc.root);
    let version = params.get("version").and_then(Value::as_i64);
    let doc_text = {
        let abs_opt = file_uri_to_path(uri);
        if let Some(abs) = abs_opt {
            proc.open_docs
                .lock()
                .await
                .get(&abs)
                .map(|d| d.content.clone())
        } else {
            None
        }
    };
    let enc = proc.encoding();

    let mut diags = Vec::new();
    if let Some(arr) = params.get("diagnostics").and_then(Value::as_array) {
        for item in arr {
            let Some(range) = item.get("range") else {
                continue;
            };
            let start = range.get("start");
            let end = range.get("end");
            let start_line_0 = start
                .and_then(|s| s.get("line"))
                .and_then(Value::as_u64)
                .unwrap_or(0) as u32;
            let start_char_0 = start
                .and_then(|s| s.get("character"))
                .and_then(Value::as_u64)
                .unwrap_or(0) as u32;
            let col = lsp_char_to_col_1based(doc_text.as_deref(), start_line_0, start_char_0, enc);

            let end_col = end.and_then(|e| {
                let end_line_0 = e.get("line").and_then(Value::as_u64)? as u32;
                let end_char_0 = e.get("character").and_then(Value::as_u64)? as u32;
                if end_line_0 == start_line_0 && end_char_0 > start_char_0 {
                    Some(lsp_char_to_col_1based(
                        doc_text.as_deref(),
                        end_line_0,
                        end_char_0,
                        enc,
                    ))
                } else {
                    None
                }
            });

            let severity = match item.get("severity").and_then(Value::as_u64) {
                Some(1) => "error",
                Some(2) => "warning",
                _ => "note",
            }
            .to_string();
            let message = item
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let code = item.get("code").and_then(|c| {
                c.as_str()
                    .map(String::from)
                    .or_else(|| c.as_i64().map(|n| n.to_string()))
            });

            diags.push(Diagnostic {
                file: rel.clone(),
                line: start_line_0.saturating_add(1),
                col,
                end_col,
                severity,
                message,
                code,
            });
        }
    }

    let seq = proc.diag_seq.fetch_add(1, Ordering::Relaxed);
    {
        let mut cache = proc.diag_cache.lock().unwrap_or_else(|e| e.into_inner());
        cache.insert(
            rel.clone(),
            CachedDiagnostics {
                seq,
                version,
                diagnostics: diags.clone(),
            },
        );
    }
    let _ = proc.events_tx.send(LspEvent::LspDiagnostics {
        path: rel,
        diagnostics: diags,
    });
    proc.diag_notify.notify_waiters();
}

/// Auto-generates `<ws_root>/compile_flags.txt` only when neither
/// `compile_commands.json` nor `compile_flags.txt` already exists and the
/// workspace contains C/C++ files.
pub fn maybe_generate_compile_flags(ws_root: &Path) -> bool {
    if ws_root.join("compile_commands.json").is_file()
        || ws_root.join("compile_flags.txt").is_file()
    {
        return false;
    }
    if !workspace_has_cpp_files(ws_root) {
        return false;
    }

    let (cfg, _) = RunnerService::load_config(ws_root).unwrap_or_default();
    let mut lines = Vec::new();
    let std_flag = if cfg.language == "c" {
        if cfg.std.starts_with('c') && !cfg.std.starts_with("c++") {
            format!("-std={}", cfg.std)
        } else {
            "-std=c17".to_string()
        }
    } else {
        format!("-std={}", cfg.std)
    };
    lines.push(std_flag);

    for inc in &cfg.include_dirs {
        let norm = inc.replace('\\', "/");
        if !norm.is_empty() && ws_root.join(inc).is_dir() {
            lines.push(format!("-I{norm}"));
        }
    }
    if lines.len() == 1 && ws_root.join("include").is_dir() {
        lines.push("-Iinclude".to_string());
    }

    for flag in &cfg.flags {
        if (flag.starts_with("-W")
            || flag.starts_with("-D")
            || flag.starts_with("-I")
            || flag.starts_with("-f"))
            && !lines.contains(flag)
        {
            lines.push(flag.clone());
        }
    }

    let content = lines.join("\n") + "\n";
    atomic_write_file(&ws_root.join("compile_flags.txt"), content.as_bytes(), None).is_ok()
}

fn workspace_has_cpp_files(ws_root: &Path) -> bool {
    let walker = WalkDir::new(ws_root)
        .max_depth(4)
        .follow_links(false)
        .into_iter();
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
        if entry.file_type().is_file() {
            let name = entry.file_name().to_string_lossy();
            if let Some((_, ext)) = name.rsplit_once('.') {
                if matches!(
                    ext.to_ascii_lowercase().as_str(),
                    "cpp" | "cc" | "cxx" | "c" | "hpp" | "hh" | "hxx" | "h"
                ) {
                    return true;
                }
            }
        }
    }
    false
}

fn lsp_language_id(path: &Path) -> &'static str {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    if detect_language(name) == "c" {
        "c"
    } else {
        "cpp"
    }
}

/// Converts a filesystem path (POSIX or Windows, stripping `\\?\`) to a `file://` URI.
pub fn path_to_file_uri(path: &Path) -> String {
    let raw = strip_windows_verbatim(&path.to_string_lossy()).replace('\\', "/");
    let with_leading_slash = if raw.starts_with('/') {
        raw
    } else {
        format!("/{raw}")
    };
    let mut out = String::from("file://");
    let bytes = with_leading_slash.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        let is_drive_colon =
            i == 2 && b == b':' && bytes.get(1).is_some_and(|c| c.is_ascii_alphabetic());
        if b.is_ascii_alphanumeric()
            || matches!(b, b'/' | b'-' | b'_' | b'.' | b'~')
            || is_drive_colon
        {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Converts a `file://` URI (including Windows `file:///C:/...`) into a `PathBuf`.
pub fn file_uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let path_part = if let Some(after_local) = rest.strip_prefix("localhost") {
        after_local
    } else if rest.starts_with('/') {
        rest
    } else {
        // UNC form `file://server/share/...`.
        let decoded = percent_decode(rest)?;
        return Some(PathBuf::from(format!("//{decoded}")));
    };
    let decoded = percent_decode(path_part)?;
    let b = decoded.as_bytes();
    // Windows drive URI `/C:/...` -> `C:/...`.
    let normalized = if b.len() >= 4 && b[0] == b'/' && b[1].is_ascii_alphabetic() && b[2] == b':' {
        &decoded[1..]
    } else {
        &decoded
    };
    Some(PathBuf::from(normalized))
}

fn percent_decode(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = hex_val(bytes[i + 1])?;
            let lo = hex_val(bytes[i + 2])?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Normalizes a `file://` URI (POSIX or Windows `file:///C:/...`) into a
/// workspace-relative forward-slash path when contained under `ws_root`.
pub fn normalize_uri_to_workspace_rel(uri: &str, ws_root: &Path) -> String {
    let path_str = match file_uri_to_path(uri) {
        Some(p) => strip_windows_verbatim(&p.to_string_lossy()).replace('\\', "/"),
        None => strip_windows_verbatim(uri).replace('\\', "/"),
    };
    let root_str = strip_windows_verbatim(&ws_root.to_string_lossy()).replace('\\', "/");
    let root_trim = root_str.trim_end_matches('/');
    let pb = path_str.as_bytes();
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
            let rel = path_str[rb.len()..].trim_start_matches('/');
            if !rel.is_empty() {
                return rel.to_string();
            }
        }
    }
    path_str
}

/// Converts 1-based `(line, char_col)` into LSP 0-based `(line, character)` respecting encoding.
/// Returns `None` if line is out of bounds of the document.
fn pos_1based_to_lsp(
    content: &str,
    line_1: u32,
    col_1: u32,
    encoding: PositionEncoding,
) -> Option<(u32, u32)> {
    let line_0 = line_1.checked_sub(1)?;
    let line_text = content.split('\n').nth(line_0 as usize)?;
    let line_text = line_text.strip_suffix('\r').unwrap_or(line_text);
    let target_chars = col_1.saturating_sub(1) as usize;

    let mut lsp_col = 0u32;
    for (idx, ch) in line_text.chars().enumerate() {
        if idx >= target_chars {
            break;
        }
        lsp_col = lsp_col.saturating_add(match encoding {
            PositionEncoding::Utf8 => ch.len_utf8() as u32,
            PositionEncoding::Utf16 => ch.len_utf16() as u32,
        });
    }
    Some((line_0, lsp_col))
}

/// Converts LSP 0-based `(line, character)` back into 1-based Unicode scalar column.
fn lsp_char_to_col_1based(
    doc_text: Option<&str>,
    line_0: u32,
    lsp_char: u32,
    encoding: PositionEncoding,
) -> u32 {
    let Some(content) = doc_text else {
        return lsp_char.saturating_add(1);
    };
    let Some(line_raw) = content.split('\n').nth(line_0 as usize) else {
        return lsp_char.saturating_add(1);
    };
    let line_text = line_raw.strip_suffix('\r').unwrap_or(line_raw);
    let mut acc = 0u32;
    let mut char_idx = 0u32;
    for ch in line_text.chars() {
        if acc >= lsp_char {
            break;
        }
        acc = acc.saturating_add(match encoding {
            PositionEncoding::Utf8 => ch.len_utf8() as u32,
            PositionEncoding::Utf16 => ch.len_utf16() as u32,
        });
        char_idx += 1;
    }
    char_idx + 1
}

fn parse_completion_result(val: &Value) -> Vec<CompletionItem> {
    let raw_items = if let Some(arr) = val.as_array() {
        arr
    } else if let Some(arr) = val.get("items").and_then(Value::as_array) {
        arr
    } else {
        return Vec::new();
    };

    let mut ranked: Vec<(String, CompletionItem)> = Vec::new();
    for item in raw_items {
        let Some(raw_label) = item.get("label").and_then(Value::as_str) else {
            continue;
        };
        let label = raw_label
            .trim_start_matches(|c: char| c.is_whitespace() || c == '•')
            .trim_end();
        if label.is_empty() {
            continue;
        }
        let kind = match item.get("kind").and_then(Value::as_u64) {
            Some(1) => "text",
            Some(2) => "method",
            Some(3) => "function",
            Some(4) => "constructor",
            Some(5) => "field",
            Some(6) => "variable",
            Some(7) => "class",
            Some(8) => "interface",
            Some(9) => "module",
            Some(10) => "property",
            Some(12) => "value",
            Some(13) => "enum",
            Some(14) => "keyword",
            Some(15) => "snippet",
            Some(22) => "struct",
            Some(25) => "type",
            _ => "identifier",
        }
        .to_string();
        let detail = item
            .get("detail")
            .and_then(Value::as_str)
            .map(str::to_string)
            .filter(|s| !s.is_empty());
        let insert_text = item
            .get("insertText")
            .and_then(Value::as_str)
            .or_else(|| item.pointer("/textEdit/newText").and_then(Value::as_str))
            .map(str::to_string)
            .or_else(|| Some(label.to_string()));
        let sort_key = item
            .get("sortText")
            .and_then(Value::as_str)
            .unwrap_or(label)
            .to_string();
        ranked.push((
            sort_key,
            CompletionItem {
                label: label.to_string(),
                kind,
                detail,
                insert_text,
            },
        ));
    }

    ranked.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.label.cmp(&b.1.label)));
    ranked.truncate(MAX_COMPLETION_ITEMS);
    ranked.into_iter().map(|(_, item)| item).collect()
}

fn extract_hover_contents(val: &Value) -> Option<String> {
    let contents = val.get("contents")?;
    if let Some(s) = contents.as_str() {
        let t = s.trim();
        return (!t.is_empty()).then(|| t.to_string());
    }
    if let Some(obj) = contents.as_object() {
        if let Some(v) = obj.get("value").and_then(Value::as_str) {
            let t = v.trim();
            return (!t.is_empty()).then(|| t.to_string());
        }
    }
    if let Some(arr) = contents.as_array() {
        let mut parts = Vec::new();
        for elem in arr {
            if let Some(s) = elem.as_str() {
                if !s.trim().is_empty() {
                    parts.push(s.trim().to_string());
                }
            } else if let Some(v) = elem.get("value").and_then(Value::as_str) {
                if !v.trim().is_empty() {
                    parts.push(v.trim().to_string());
                }
            }
        }
        if !parts.is_empty() {
            return Some(parts.join("\n\n"));
        }
    }
    None
}

fn parse_definition_locations(
    val: &Value,
    ws_root: &Path,
    encoding: PositionEncoding,
) -> Vec<LspLocation> {
    let mut out = Vec::new();
    let push_one = |item: &Value, out: &mut Vec<LspLocation>| {
        let uri = item
            .get("uri")
            .or_else(|| item.get("targetUri"))
            .and_then(Value::as_str);
        let range = item
            .get("range")
            .or_else(|| item.get("targetSelectionRange"))
            .or_else(|| item.get("targetRange"));
        let (Some(uri), Some(range)) = (uri, range) else {
            return;
        };
        let line_0 = range
            .pointer("/start/line")
            .and_then(Value::as_u64)
            .unwrap_or(0) as u32;
        let char_0 = range
            .pointer("/start/character")
            .and_then(Value::as_u64)
            .unwrap_or(0) as u32;
        let doc_text = file_uri_to_path(uri).and_then(|p| fs::read_to_string(p).ok());
        let col = lsp_char_to_col_1based(doc_text.as_deref(), line_0, char_0, encoding);
        out.push(LspLocation {
            path: normalize_uri_to_workspace_rel(uri, ws_root),
            line: line_0.saturating_add(1),
            col,
        });
    };

    if let Some(arr) = val.as_array() {
        for item in arr {
            push_one(item, &mut out);
        }
    } else if val.is_object() {
        push_one(val, &mut out);
    }
    out
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    #[test]
    fn uri_conversion_handles_posix_windows_and_unicode() {
        assert_eq!(
            path_to_file_uri(Path::new("/home/dev/my proj/chào.cpp")),
            "file:///home/dev/my%20proj/ch%C3%A0o.cpp"
        );
        assert_eq!(
            path_to_file_uri(Path::new(r"\\?\C:\Users\dev\proj\main.cpp")),
            "file:///C:/Users/dev/proj/main.cpp"
        );
        assert_eq!(
            normalize_uri_to_workspace_rel(
                "file:///C:/Users/dev/proj/src/math.cpp",
                Path::new(r"c:\Users\dev\proj"),
            ),
            "src/math.cpp"
        );
        assert_eq!(
            normalize_uri_to_workspace_rel(
                "file:///home/dev/my%20proj/src/ch%C3%A0o.cpp",
                Path::new("/home/dev/my proj"),
            ),
            "src/chào.cpp"
        );
    }

    #[test]
    fn position_conversion_handles_utf8_and_utf16_with_vietnamese() {
        let content = "// chào bạn\nint main() {}\n";
        // 'c'=col 4, 'h'=5, 'à'=6 (2 UTF-8 bytes, 1 UTF-16 unit), 'o'=7
        assert_eq!(
            pos_1based_to_lsp(content, 1, 7, PositionEncoding::Utf8),
            Some((0, 7))
        );
        assert_eq!(
            pos_1based_to_lsp(content, 1, 7, PositionEncoding::Utf16),
            Some((0, 6))
        );
        assert_eq!(
            lsp_char_to_col_1based(Some(content), 0, 7, PositionEncoding::Utf8),
            7
        );
        assert_eq!(
            lsp_char_to_col_1based(Some(content), 0, 6, PositionEncoding::Utf16),
            7
        );
        assert_eq!(
            pos_1based_to_lsp(content, 999, 1, PositionEncoding::Utf8),
            None
        );
    }

    #[tokio::test]
    async fn real_clangd_completion_hover_definition_diagnostics_and_no_overwrite() {
        let tmp = TempDir::new().unwrap();
        let ws = tmp.path();
        let client = ClangdClient::new();
        let status = client.status().await;
        assert!(status.available, "expected clangd-18 installed: {status:?}");

        let comp_src = "struct Point { int alphaX; int betaY; };\nint computeSum(int a, int b) { return a + b; }\nint main() {\n  Point p;\n  p.\n}\n";
        fs::write(ws.join("main.cpp"), comp_src).unwrap();

        // Auto-generates compile_flags.txt when absent.
        let comp = client
            .completion(ws, "main.cpp", 5, 5, Some(comp_src))
            .await
            .unwrap();
        assert_eq!(comp.source, "clangd");
        assert!(
            comp.items.iter().any(|i| i.label == "alphaX")
                && comp.items.iter().any(|i| i.label == "betaY"),
            "missing struct fields in completion: {:?}",
            comp.items
        );
        assert!(ws.join("compile_flags.txt").is_file());
        assert!(fs::read_to_string(ws.join("compile_flags.txt"))
            .unwrap()
            .contains("-std="));

        // Hover & definition.
        let hd_src =
            "int helperDef(int n) { return n * 2; }\nint main() { return helperDef(5); }\n";
        fs::write(ws.join("hd.cpp"), hd_src).unwrap();
        let hov = client
            .hover(ws, "hd.cpp", 2, 22, Some(hd_src))
            .await
            .unwrap();
        assert!(hov.available, "hover={hov:?}");
        assert!(hov
            .contents
            .unwrap_or_default()
            .to_ascii_lowercase()
            .contains("int"));

        let def = client
            .definition(ws, "hd.cpp", 2, 22, Some(hd_src))
            .await
            .unwrap();
        assert!(def.available && !def.locations.is_empty(), "def={def:?}");
        assert_eq!(def.locations[0].path, "hd.cpp");
        assert_eq!(def.locations[0].line, 1);

        // Live diagnostics on syntax_error.cpp fixture.
        let broken = "#include <iostream>\n\nint main() {\n    std::cout << \"Missing\" << std::endl\n    int x = unknown_identifier + 1;\n    return x;\n}\n";
        fs::write(ws.join("syntax_error.cpp"), broken).unwrap();
        let mut rx = client.subscribe();
        let diags = client
            .diagnostics(ws, "syntax_error.cpp", broken)
            .await
            .unwrap();
        assert_eq!(diags.source, "clangd");
        assert!(
            diags.diagnostics.iter().any(|d| d.severity == "error"),
            "expected error diagnostics: {diags:?}"
        );

        let mut saw_ws_event = false;
        for _ in 0..8 {
            if let Ok(Ok(LspEvent::LspDiagnostics { path, diagnostics })) =
                tokio::time::timeout(Duration::from_secs(2), rx.recv()).await
            {
                if path == "syntax_error.cpp" && diagnostics.iter().any(|d| d.severity == "error") {
                    saw_ws_event = true;
                    break;
                }
            }
        }
        assert!(saw_ws_event, "expected LspDiagnostics broadcast event");

        // Does not overwrite existing compile_commands.json.
        let tmp2 = TempDir::new().unwrap();
        let ws2 = tmp2.path();
        let sentinel = format!(
            "[{{\"directory\":\"{}\",\"command\":\"g++ -std=c++20 -DCNOVA_SENTINEL=1 a.cpp\",\"file\":\"a.cpp\"}}]",
            ws2.display()
        );
        fs::write(ws2.join("compile_commands.json"), &sentinel).unwrap();
        fs::write(ws2.join("a.cpp"), "int main(){return 0;}\n").unwrap();
        client.switch_root(ws2).await;
        let _ = client.completion(ws2, "a.cpp", 1, 5, None).await.unwrap();
        assert_eq!(
            fs::read_to_string(ws2.join("compile_commands.json")).unwrap(),
            sentinel
        );

        client.shutdown().await;
        assert!(!client.status().await.running);
    }
}
