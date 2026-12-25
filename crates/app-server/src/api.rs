use std::collections::HashMap;
use std::fs;
use std::path::{Component, Path, PathBuf};

use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use codenova_common::fs_safe::{atomic_write_file, ensure_dir, validate_relative_path};
use codenova_common::schemas::{CppProjectConfig, Settings};
use codenova_common::version::CODENOVA_VERSION;
use codenova_ide_core::cpp_symbols::{parse_cpp_symbols, run_lint};
use codenova_ide_core::cpp_toolchain::doctor_report;
use codenova_ide_core::gdb_session::DebugStartRequest;
use codenova_ide_core::runner_service::{format_cpp, RunRequest, RunnerService};
use codenova_ide_core::workspace_service::canonicalize_workspace_dir;
use codenova_ide_core::IdeError;
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::auth::json_error;
use crate::state::AppState;
use crate::static_assets::serve_static;

fn ide_err_response(err: IdeError) -> Response {
    let status =
        StatusCode::from_u16(err.http_status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    json_error(status, err.code(), err.to_string())
}

fn parse_json_body<T: DeserializeOwned>(body: &Bytes) -> Result<T, Response> {
    serde_json::from_slice(body).map_err(|e| {
        json_error(
            StatusCode::BAD_REQUEST,
            "INVALID_JSON",
            format!("invalid JSON body: {e}"),
        )
    })
}

fn parse_json_or_default<T: DeserializeOwned + Default>(body: &Bytes) -> Result<T, Response> {
    if body.iter().all(|b| b.is_ascii_whitespace()) {
        return Ok(T::default());
    }
    parse_json_body(body)
}

fn parse_bool_flag(raw: Option<&str>) -> bool {
    matches!(
        raw.map(str::trim),
        Some("1") | Some("true") | Some("TRUE") | Some("yes") | Some("on")
    )
}

pub async fn index_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if !state.auth.validate_host(&headers) {
        return json_error(
            StatusCode::FORBIDDEN,
            "INVALID_HOST",
            "Host header must target loopback server",
        );
    }
    if let Some(tok) = query.get("token") {
        if !state.auth.validate_origin(&headers) {
            return json_error(
                StatusCode::FORBIDDEN,
                "INVALID_ORIGIN",
                "Origin header is not permitted",
            );
        }
        if !state.auth.verify_token(tok) {
            return json_error(
                StatusCode::FORBIDDEN,
                "INVALID_TOKEN",
                "invalid authentication token",
            );
        }
        state.heartbeat.touch();
        return state.auth.session_redirect_response();
    }
    if let Err(resp) = state.auth.authorize(&headers, None) {
        if resp.status() == StatusCode::UNAUTHORIZED {
            return (
                StatusCode::UNAUTHORIZED,
                [(
                    axum::http::header::CONTENT_TYPE,
                    "text/html; charset=utf-8",
                )],
                "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><title>CodeNova</title></head><body><h1>Authentication Required</h1><p>Open CodeNova using the generated launch URL containing the session token.</p></body></html>",
            )
                .into_response();
        }
        return resp;
    }
    serve_static("/")
}

pub async fn health_handler(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if !state.auth.validate_host(&headers) {
        return json_error(
            StatusCode::FORBIDDEN,
            "INVALID_HOST",
            "Host header must target loopback server",
        );
    }
    (
        StatusCode::OK,
        Json(json!({
            "version": CODENOVA_VERSION,
            "pid": std::process::id(),
            "authRequired": true,
        })),
    )
        .into_response()
}

pub async fn auth_session_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if !state.auth.validate_host(&headers) {
        return json_error(
            StatusCode::FORBIDDEN,
            "INVALID_HOST",
            "Host header must target loopback server",
        );
    }
    if !state.auth.validate_origin(&headers) {
        return json_error(
            StatusCode::FORBIDDEN,
            "INVALID_ORIGIN",
            "Origin header is not permitted",
        );
    }
    let Some(tok) = query.get("token") else {
        return json_error(
            StatusCode::UNAUTHORIZED,
            "UNAUTHORIZED",
            "missing token query parameter",
        );
    };
    if !state.auth.verify_token(tok) {
        return json_error(
            StatusCode::FORBIDDEN,
            "INVALID_TOKEN",
            "invalid authentication token",
        );
    }
    state.heartbeat.touch();
    state.auth.session_redirect_response()
}

pub async fn heartbeat_handler(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(resp) = state.auth.authorize(&headers, None) {
        return resp;
    }
    state.heartbeat.touch();
    (StatusCode::OK, Json(json!({ "ok": true }))).into_response()
}

pub async fn doctor_handler(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(resp) = state.auth.authorize(&headers, None) {
        return resp;
    }
    match tokio::task::spawn_blocking(doctor_report).await {
        Ok(report) => (StatusCode::OK, Json(report)).into_response(),
        Err(err) => json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "DOCTOR_FAILED",
            err.to_string(),
        ),
    }
}

pub async fn workspace_get_handler(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(resp) = state.auth.authorize(&headers, None) {
        return resp;
    }
    let mut obj = json!({
        "workspace": state.workspace.root_string(),
        "name": state.workspace.workspace_name(),
        "recent": state.settings.get().recent_workspaces,
        "hasConfig": state.workspace.has_config(),
    });
    if let Some(ref initial) = state.initial_file {
        if let Value::Object(ref mut map) = obj {
            map.insert("initialFile".to_string(), json!(initial));
        }
    }
    (StatusCode::OK, Json(obj)).into_response()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OpenWorkspaceReq {
    path: String,
}

pub async fn workspace_open_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(resp) = state.auth.authorize(&headers, None) {
        return resp;
    }
    let req: OpenWorkspaceReq = match parse_json_body(&body) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    let canon = match state.workspace.open(Path::new(&req.path)) {
        Ok(p) => p,
        Err(err) => return ide_err_response(err),
    };
    state.debug.stop().await;
    state.debug.clear_breakpoints();
    state.clangd.switch_root(&canon).await;
    state.settings.add_recent_workspace(&canon);
    let tree = match state.workspace.tree(".", 2) {
        Ok(t) => t,
        Err(err) => return ide_err_response(err),
    };
    let config = match RunnerService::load_config(&canon) {
        Ok((cfg, _)) => cfg,
        Err(err) => return ide_err_response(err),
    };
    (
        StatusCode::OK,
        Json(json!({
            "workspace": state.workspace.root_string(),
            "tree": tree,
            "config": config,
        })),
    )
        .into_response()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NewCppReq {
    parent_dir: String,
    name: String,
    template: String,
}

pub async fn workspace_new_cpp_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(resp) = state.auth.authorize(&headers, None) {
        return resp;
    }
    let req: NewCppReq = match parse_json_body(&body) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    let tpl = req.template.trim();
    if !matches!(tpl, "hello" | "multifile" | "algo") {
        return json_error(
            StatusCode::BAD_REQUEST,
            "INVALID_TEMPLATE",
            "template must be 'hello', 'multifile', or 'algo'",
        );
    }

    let norm_name = match validate_relative_path(&req.name) {
        Ok(p) => p,
        Err(err) => return json_error(StatusCode::BAD_REQUEST, err.code(), err.to_string()),
    };
    let mut comps = norm_name.components();
    let single_ok = matches!(comps.next(), Some(Component::Normal(_)))
        && comps.next().is_none()
        && norm_name != Path::new(".");
    if !single_ok {
        return json_error(
            StatusCode::BAD_REQUEST,
            "INVALID_PROJECT_NAME",
            "project name must be a single safe directory name",
        );
    }

    let parent_canon = match canonicalize_workspace_dir(Path::new(&req.parent_dir)) {
        Ok(p) => p,
        Err(err) => return ide_err_response(err),
    };
    let project_dir = parent_canon.join(&norm_name);
    if project_dir.exists() {
        return json_error(
            StatusCode::CONFLICT,
            "ALREADY_EXISTS",
            format!("target directory already exists: {}", project_dir.display()),
        );
    }

    if let Err(err) = ensure_dir(&project_dir) {
        return json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            err.code(),
            err.to_string(),
        );
    }

    let created_files = match scaffold_cpp_template(&project_dir, tpl) {
        Ok(files) => files,
        Err(err) => {
            let _ = fs::remove_dir_all(&project_dir);
            return ide_err_response(err);
        }
    };

    let ws_display =
        codenova_common::fs_safe::strip_windows_verbatim(&project_dir.to_string_lossy())
            .into_owned();
    (
        StatusCode::OK,
        Json(json!({
            "workspace": ws_display,
            "files": created_files,
        })),
    )
        .into_response()
}

pub async fn fs_tree_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Err(resp) = state.auth.authorize(&headers, None) {
        return resp;
    }
    let rel = query.get("path").map(String::as_str).unwrap_or(".");
    let depth = query
        .get("depth")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(2);
    match state.workspace.tree(rel, depth) {
        Ok(tree) => (StatusCode::OK, Json(tree)).into_response(),
        Err(err) => ide_err_response(err),
    }
}

pub async fn fs_read_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Err(resp) = state.auth.authorize(&headers, None) {
        return resp;
    }
    let Some(rel) = query.get("path") else {
        return json_error(
            StatusCode::BAD_REQUEST,
            "MISSING_PATH",
            "missing path query param",
        );
    };
    match state.workspace.read_file(rel) {
        Ok(res) => (StatusCode::OK, Json(res)).into_response(),
        Err(err) => ide_err_response(err),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WriteFileReq {
    path: String,
    content: String,
    expected_mtime: Option<u64>,
}

pub async fn fs_write_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(resp) = state.auth.authorize(&headers, None) {
        return resp;
    }
    let req: WriteFileReq = match parse_json_body(&body) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    match state
        .workspace
        .write_file(&req.path, &req.content, req.expected_mtime)
    {
        Ok(res) => (StatusCode::OK, Json(res)).into_response(),
        Err(err) => ide_err_response(err),
    }
}

#[derive(Deserialize)]
struct CreateFsReq {
    path: String,
    #[serde(rename = "type")]
    kind: String,
    content: Option<String>,
}

pub async fn fs_create_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(resp) = state.auth.authorize(&headers, None) {
        return resp;
    }
    let req: CreateFsReq = match parse_json_body(&body) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    match state
        .workspace
        .create(&req.path, &req.kind, req.content.as_deref())
    {
        Ok(path) => (StatusCode::OK, Json(json!({ "ok": true, "path": path }))).into_response(),
        Err(err) => ide_err_response(err),
    }
}

#[derive(Deserialize)]
struct RenameFsReq {
    from: String,
    to: String,
}

pub async fn fs_rename_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(resp) = state.auth.authorize(&headers, None) {
        return resp;
    }
    let req: RenameFsReq = match parse_json_body(&body) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    match state.workspace.rename(&req.from, &req.to) {
        Ok(path) => (StatusCode::OK, Json(json!({ "ok": true, "path": path }))).into_response(),
        Err(err) => ide_err_response(err),
    }
}

pub async fn fs_delete_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Err(resp) = state.auth.authorize(&headers, None) {
        return resp;
    }
    let Some(rel) = query.get("path") else {
        return json_error(
            StatusCode::BAD_REQUEST,
            "MISSING_PATH",
            "missing path query param",
        );
    };
    match state.workspace.delete(rel) {
        Ok(()) => (StatusCode::OK, Json(json!({ "ok": true }))).into_response(),
        Err(err) => ide_err_response(err),
    }
}

pub async fn fs_search_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Err(resp) = state.auth.authorize(&headers, None) {
        return resp;
    }
    let q = query.get("q").map(String::as_str).unwrap_or("");
    let case_sensitive = parse_bool_flag(query.get("caseSensitive").map(String::as_str));
    let use_regex = parse_bool_flag(query.get("regex").map(String::as_str));
    let max_results = query
        .get("maxResults")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(200);
    match state
        .workspace
        .search(q, case_sensitive, use_regex, max_results)
    {
        Ok(matches) => (StatusCode::OK, Json(json!({ "matches": matches }))).into_response(),
        Err(err) => ide_err_response(err),
    }
}

pub async fn cpp_config_get_handler(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(resp) = state.auth.authorize(&headers, None) {
        return resp;
    }
    let ws = state.workspace.root();
    match RunnerService::load_config(&ws) {
        Ok((cfg, _)) => (StatusCode::OK, Json(cfg)).into_response(),
        Err(err) => ide_err_response(err),
    }
}

pub async fn cpp_config_put_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(resp) = state.auth.authorize(&headers, None) {
        return resp;
    }
    let cfg: CppProjectConfig = match parse_json_body(&body) {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let ws = state.workspace.root();
    match RunnerService::save_config(&ws, &cfg) {
        Ok(saved) => (StatusCode::OK, Json(saved)).into_response(),
        Err(err) => ide_err_response(err),
    }
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BuildReq {
    active_file: Option<String>,
}

pub async fn cpp_build_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(resp) = state.auth.authorize(&headers, None) {
        return resp;
    }
    let req: BuildReq = match parse_json_or_default(&body) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    let ws = state.workspace.root();
    let settings = state.settings.get();
    match state
        .runner
        .build_with_settings(&ws, req.active_file.as_deref(), Some(&settings))
        .await
    {
        Ok(res) => (StatusCode::OK, Json(res)).into_response(),
        Err(err) => ide_err_response(err),
    }
}

pub async fn cpp_run_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(resp) = state.auth.authorize(&headers, None) {
        return resp;
    }
    let req: RunRequest = match parse_json_or_default(&body) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    let ws = state.workspace.root();
    match state.runner.run(&ws, req).await {
        Ok(res) => (StatusCode::OK, Json(res)).into_response(),
        Err(err) => ide_err_response(err),
    }
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StopReq {
    job_id: Option<String>,
}

pub async fn cpp_stop_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(resp) = state.auth.authorize(&headers, None) {
        return resp;
    }
    let req: StopReq = match parse_json_or_default(&body) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    let stopped = state.runner.stop(req.job_id.as_deref());
    (
        StatusCode::OK,
        Json(json!({ "ok": true, "stopped": stopped })),
    )
        .into_response()
}

#[derive(Deserialize)]
struct FormatReq {
    path: Option<String>,
    content: String,
}

pub async fn cpp_format_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(resp) = state.auth.authorize(&headers, None) {
        return resp;
    }
    let req: FormatReq = match parse_json_body(&body) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    let ws = state.workspace.root();
    let res =
        tokio::task::spawn_blocking(move || format_cpp(&ws, req.path.as_deref(), &req.content))
            .await;
    match res {
        Ok(out) => (StatusCode::OK, Json(out)).into_response(),
        Err(err) => json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "FORMAT_FAILED",
            err.to_string(),
        ),
    }
}

pub async fn cpp_symbols_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Err(resp) = state.auth.authorize(&headers, None) {
        return resp;
    }
    let Some(rel) = query.get("path") else {
        return json_error(
            StatusCode::BAD_REQUEST,
            "MISSING_PATH",
            "missing path query param",
        );
    };
    match state.workspace.read_file(rel) {
        Ok(file) => {
            let symbols = parse_cpp_symbols(&file.content);
            (StatusCode::OK, Json(json!({ "symbols": symbols }))).into_response()
        }
        Err(err) => ide_err_response(err),
    }
}

#[derive(Default, Deserialize)]
struct LintReq {
    path: Option<String>,
}

pub async fn cpp_lint_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(resp) = state.auth.authorize(&headers, None) {
        return resp;
    }
    let req: LintReq = match parse_json_or_default(&body) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    let ws = state.workspace.root();
    match tokio::task::spawn_blocking(move || run_lint(&ws, req.path.as_deref())).await {
        Ok(Ok(res)) => (StatusCode::OK, Json(res)).into_response(),
        Ok(Err(err)) => ide_err_response(err),
        Err(err) => json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "LINT_FAILED",
            err.to_string(),
        ),
    }
}

pub async fn lsp_status_handler(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(resp) = state.auth.authorize(&headers, None) {
        return resp;
    }
    let status = state.clangd.status().await;
    (StatusCode::OK, Json(status)).into_response()
}

#[derive(Deserialize)]
struct LspPosReq {
    path: String,
    line: i64,
    col: i64,
    content: Option<String>,
}

pub async fn lsp_completion_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(resp) = state.auth.authorize(&headers, None) {
        return resp;
    }
    let req: LspPosReq = match parse_json_body(&body) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    let ws = state.workspace.root();
    match state
        .clangd
        .completion(&ws, &req.path, req.line, req.col, req.content.as_deref())
        .await
    {
        Ok(res) => (StatusCode::OK, Json(res)).into_response(),
        Err(err) => ide_err_response(err),
    }
}

pub async fn lsp_hover_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(resp) = state.auth.authorize(&headers, None) {
        return resp;
    }
    let req: LspPosReq = match parse_json_body(&body) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    let ws = state.workspace.root();
    match state
        .clangd
        .hover(&ws, &req.path, req.line, req.col, req.content.as_deref())
        .await
    {
        Ok(res) => (StatusCode::OK, Json(res)).into_response(),
        Err(err) => ide_err_response(err),
    }
}

pub async fn lsp_definition_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(resp) = state.auth.authorize(&headers, None) {
        return resp;
    }
    let req: LspPosReq = match parse_json_body(&body) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    let ws = state.workspace.root();
    match state
        .clangd
        .definition(&ws, &req.path, req.line, req.col, req.content.as_deref())
        .await
    {
        Ok(res) => (StatusCode::OK, Json(res)).into_response(),
        Err(err) => ide_err_response(err),
    }
}

#[derive(Deserialize)]
struct LspDiagReq {
    path: String,
    content: String,
}

pub async fn lsp_diagnostics_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(resp) = state.auth.authorize(&headers, None) {
        return resp;
    }
    let req: LspDiagReq = match parse_json_body(&body) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    let ws = state.workspace.root();
    match state.clangd.diagnostics(&ws, &req.path, &req.content).await {
        Ok(res) => (StatusCode::OK, Json(res)).into_response(),
        Err(err) => ide_err_response(err),
    }
}

pub async fn debug_start_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(resp) = state.auth.authorize(&headers, None) {
        return resp;
    }
    let req: DebugStartRequest = match parse_json_or_default(&body) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    let ws = state.workspace.root();
    match state.debug.start(&ws, req).await {
        Ok(res) => (StatusCode::OK, Json(res)).into_response(),
        Err(err) => ide_err_response(err),
    }
}

#[derive(Deserialize)]
struct DebugBreakpointReq {
    file: String,
    line: i64,
    #[serde(default = "default_bp_enabled")]
    enabled: bool,
}

fn default_bp_enabled() -> bool {
    true
}

pub async fn debug_breakpoint_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(resp) = state.auth.authorize(&headers, None) {
        return resp;
    }
    let req: DebugBreakpointReq = match parse_json_body(&body) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    let ws = state.workspace.root();
    match state
        .debug
        .set_breakpoint(&ws, &req.file, req.line, req.enabled)
        .await
    {
        Ok(bps) => (StatusCode::OK, Json(json!({ "breakpoints": bps }))).into_response(),
        Err(err) => ide_err_response(err),
    }
}

#[derive(Deserialize)]
struct DebugControlReq {
    action: String,
}

pub async fn debug_control_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(resp) = state.auth.authorize(&headers, None) {
        return resp;
    }
    let req: DebugControlReq = match parse_json_body(&body) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    match state.debug.control(&req.action).await {
        Ok(res) => (StatusCode::OK, Json(res)).into_response(),
        Err(err) => ide_err_response(err),
    }
}

pub async fn debug_state_handler(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(resp) = state.auth.authorize(&headers, None) {
        return resp;
    }
    (StatusCode::OK, Json(state.debug.state())).into_response()
}

#[derive(Deserialize)]
struct DebugEvalReq {
    expr: String,
}

pub async fn debug_eval_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(resp) = state.auth.authorize(&headers, None) {
        return resp;
    }
    let req: DebugEvalReq = match parse_json_body(&body) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    match state.debug.eval(&req.expr).await {
        Ok(res) => (StatusCode::OK, Json(res)).into_response(),
        Err(err) => ide_err_response(err),
    }
}

pub async fn settings_get_handler(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(resp) = state.auth.authorize(&headers, None) {
        return resp;
    }
    (StatusCode::OK, Json(state.settings.get())).into_response()
}

pub async fn settings_put_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if let Err(resp) = state.auth.authorize(&headers, None) {
        return resp;
    }
    let patch_val: Value = match parse_json_body(&body) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let Value::Object(patch_map) = patch_val else {
        return json_error(
            StatusCode::BAD_REQUEST,
            "INVALID_SETTINGS",
            "settings payload must be a JSON object",
        );
    };
    let mut merged_val = match serde_json::to_value(state.settings.get()) {
        Ok(v) => v,
        Err(err) => {
            return json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "SETTINGS_SERIALIZE",
                err.to_string(),
            );
        }
    };
    if let Value::Object(ref mut base_map) = merged_val {
        for (k, v) in patch_map {
            base_map.insert(k, v);
        }
    }
    let cfg: Settings = match serde_json::from_value(merged_val) {
        Ok(c) => c,
        Err(e) => {
            return json_error(
                StatusCode::BAD_REQUEST,
                "INVALID_SETTINGS",
                format!("invalid settings payload: {e}"),
            );
        }
    };
    match state.settings.update(cfg) {
        Ok(saved) => (StatusCode::OK, Json(saved)).into_response(),
        Err(err) => ide_err_response(err),
    }
}

fn find_template_dir(template_name: &str) -> Option<PathBuf> {
    let folder = format!("cpp-{template_name}");
    let mut candidates = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("templates").join(&folder));
            candidates.push(dir.join("..").join("templates").join(&folder));
            candidates.push(
                dir.join("..")
                    .join("share")
                    .join("codenova")
                    .join("templates")
                    .join(&folder),
            );
        }
    }
    candidates.push(PathBuf::from("templates").join(&folder));
    candidates.into_iter().find(|p| p.is_dir())
}

fn copy_dir_recursive(
    src: &Path,
    dst: &Path,
    root: &Path,
    out: &mut Vec<String>,
) -> Result<(), IdeError> {
    for entry in
        fs::read_dir(src).map_err(|e| IdeError::internal("TEMPLATE_READ", e.to_string()))?
    {
        let entry = entry.map_err(|e| IdeError::internal("TEMPLATE_READ", e.to_string()))?;
        let file_type = entry
            .file_type()
            .map_err(|e| IdeError::internal("TEMPLATE_READ", e.to_string()))?;
        let src_path = entry.path();
        let dst_path = dst.join(entry.file_name());
        if file_type.is_symlink() {
            continue;
        }
        if file_type.is_dir() {
            ensure_dir(&dst_path)?;
            copy_dir_recursive(&src_path, &dst_path, root, out)?;
        } else if file_type.is_file() {
            let bytes = fs::read(&src_path)
                .map_err(|e| IdeError::internal("TEMPLATE_READ", e.to_string()))?;
            atomic_write_file(&dst_path, &bytes, None)?;
            if let Ok(rel) = dst_path.strip_prefix(root) {
                out.push(rel.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    Ok(())
}

fn scaffold_cpp_template(project_dir: &Path, template_name: &str) -> Result<Vec<String>, IdeError> {
    let mut created = Vec::new();
    if let Some(tpl_dir) = find_template_dir(template_name) {
        copy_dir_recursive(&tpl_dir, project_dir, project_dir, &mut created)?;
        if !project_dir.join("codenova.json").is_file() {
            let cfg_bytes = serde_json::to_vec_pretty(&CppProjectConfig::default())
                .map_err(|e| IdeError::internal("TEMPLATE_CONFIG", e.to_string()))?;
            atomic_write_file(&project_dir.join("codenova.json"), &cfg_bytes, None)?;
            created.push("codenova.json".to_string());
        }
        created.sort();
        return Ok(created);
    }

    // Embedded fallback C++20 templates when templates/ directory is not present alongside binary.
    let files: Vec<(&str, &str)> = match template_name {
        "hello" => vec![(
            "main.cpp",
            "#include <iostream>\n\nint main() {\n    std::cout << \"Hello, CodeNova!\\n\";\n    return 0;\n}\n",
        )],
        "multifile" => vec![
            (
                "include/math_util.hpp",
                "#pragma once\n\nint add(int a, int b);\nint mul(int a, int b);\n",
            ),
            (
                "src/math_util.cpp",
                "#include \"math_util.hpp\"\n\nint add(int a, int b) { return a + b; }\nint mul(int a, int b) { return a * b; }\n",
            ),
            (
                "src/main.cpp",
                "#include <iostream>\n\n#include \"math_util.hpp\"\n\nint main() {\n    std::cout << \"2 + 3 = \" << add(2, 3) << \"\\n\";\n    std::cout << \"6 * 7 = \" << mul(6, 7) << \"\\n\";\n    return 0;\n}\n",
            ),
        ],
        "algo" => vec![(
            "main.cpp",
            "#include <algorithm>\n#include <iostream>\n#include <vector>\n\nint main() {\n    std::ios::sync_with_stdio(false);\n    std::cin.tie(nullptr);\n\n    int n = 0;\n    if (!(std::cin >> n) || n < 0) {\n        return 0;\n    }\n    std::vector<int> values(static_cast<std::size_t>(n));\n    for (int& v : values) {\n        std::cin >> v;\n    }\n    std::sort(values.begin(), values.end());\n    for (std::size_t i = 0; i < values.size(); ++i) {\n        if (i > 0) std::cout << ' ';\n        std::cout << values[i];\n    }\n    std::cout << '\\n';\n    return 0;\n}\n",
        )],
        _ => {
            return Err(IdeError::bad_request(
                "INVALID_TEMPLATE",
                "unsupported template",
            ));
        }
    };

    for (rel, content) in files {
        let dst = project_dir.join(rel);
        atomic_write_file(&dst, content.as_bytes(), None)?;
        created.push(rel.to_string());
    }

    let cfg_bytes = serde_json::to_vec_pretty(&CppProjectConfig::default())
        .map_err(|e| IdeError::internal("TEMPLATE_CONFIG", e.to_string()))?;
    atomic_write_file(&project_dir.join("codenova.json"), &cfg_bytes, None)?;
    created.push("codenova.json".to_string());
    created.sort();
    Ok(created)
}
