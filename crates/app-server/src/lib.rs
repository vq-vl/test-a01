pub mod api;
pub mod auth;
pub mod browser_launcher;
pub mod cli_args;
pub mod state;
pub mod static_assets;
pub mod ws;

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::DefaultBodyLimit;
use axum::http::Uri;
use axum::response::Response;
use axum::routing::{delete, get, post, put};
use axum::Router;
use codenova_common::fs_safe::atomic_write_file;
use codenova_common::version::CODENOVA_VERSION;
use codenova_ide_core::clangd_client::ClangdClient;
use codenova_ide_core::gdb_session::GdbSession;
use codenova_ide_core::pty_service::PtyManager;
use codenova_ide_core::runner_service::RunnerService;
use codenova_ide_core::settings_service::{resolve_config_dir, SettingsService};
use codenova_ide_core::workspace_service::WorkspaceService;
use serde_json::json;
use tokio::net::TcpListener;
use tokio::sync::watch;
use tower_http::trace::TraceLayer;

use crate::auth::AuthState;
use crate::state::{now_epoch_ms, AppState, HeartbeatState};
use crate::static_assets::serve_static;

const MAX_BODY_BYTES: usize = 16 * 1024 * 1024;
const HEARTBEAT_IDLE_TIMEOUT_MS: u64 = 30_000;

async fn fallback_static(uri: Uri) -> Response {
    serve_static(uri.path())
}

pub fn build_router(state: AppState) -> Router {
    Router::new()
        .route("/", get(api::index_handler))
        .route("/api/health", get(api::health_handler))
        .route("/api/auth/session", get(api::auth_session_handler))
        .route("/api/heartbeat", post(api::heartbeat_handler))
        .route("/api/doctor", get(api::doctor_handler))
        .route("/api/workspace", get(api::workspace_get_handler))
        .route("/api/workspace/open", post(api::workspace_open_handler))
        .route(
            "/api/workspace/new-cpp",
            post(api::workspace_new_cpp_handler),
        )
        .route("/api/fs/tree", get(api::fs_tree_handler))
        .route("/api/fs/read", get(api::fs_read_handler))
        .route("/api/fs/write", put(api::fs_write_handler))
        .route("/api/fs/create", post(api::fs_create_handler))
        .route("/api/fs/rename", post(api::fs_rename_handler))
        .route("/api/fs/delete", delete(api::fs_delete_handler))
        .route("/api/fs/search", get(api::fs_search_handler))
        .route(
            "/api/cpp/config",
            get(api::cpp_config_get_handler).put(api::cpp_config_put_handler),
        )
        .route("/api/cpp/build", post(api::cpp_build_handler))
        .route("/api/cpp/run", post(api::cpp_run_handler))
        .route("/api/cpp/stop", post(api::cpp_stop_handler))
        .route("/api/cpp/format", post(api::cpp_format_handler))
        .route("/api/cpp/symbols", get(api::cpp_symbols_handler))
        .route("/api/cpp/lint", post(api::cpp_lint_handler))
        .route("/api/lsp/status", get(api::lsp_status_handler))
        .route("/api/lsp/completion", post(api::lsp_completion_handler))
        .route("/api/lsp/hover", post(api::lsp_hover_handler))
        .route("/api/lsp/definition", post(api::lsp_definition_handler))
        .route("/api/lsp/diagnostics", post(api::lsp_diagnostics_handler))
        .route("/api/debug/start", post(api::debug_start_handler))
        .route("/api/debug/breakpoint", post(api::debug_breakpoint_handler))
        .route("/api/debug/control", post(api::debug_control_handler))
        .route("/api/debug/state", get(api::debug_state_handler))
        .route("/api/debug/eval", post(api::debug_eval_handler))
        .route(
            "/api/settings",
            get(api::settings_get_handler).put(api::settings_put_handler),
        )
        .route("/ws/events", get(ws::ws_events_handler))
        .route("/ws/terminal", get(ws::ws_terminal_handler))
        .fallback(fallback_static)
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}

pub fn create_app_state(
    workspace_dir: PathBuf,
    initial_file: Option<String>,
    config_dir_override: Option<&Path>,
    port: u16,
    auto_exit: bool,
) -> Result<(AppState, watch::Receiver<bool>), String> {
    let auth = Arc::new(AuthState::new(port)?);
    let workspace = WorkspaceService::new(workspace_dir).map_err(|e| e.to_string())?;
    let cfg_dir = resolve_config_dir(config_dir_override);
    let settings = SettingsService::new(cfg_dir);
    settings.add_recent_workspace(&workspace.root());
    let runner = RunnerService::new();
    let clangd = ClangdClient::new();
    let debug = GdbSession::new();
    let pty = PtyManager::new();
    let (hb, shutdown_rx) = HeartbeatState::new(auto_exit);
    let state = AppState {
        auth,
        workspace,
        runner,
        clangd,
        debug,
        pty,
        settings,
        initial_file,
        heartbeat: Arc::new(hb),
    };
    Ok((state, shutdown_rx))
}

pub fn write_ready_file(path: &Path, port: u16, token: &str) -> Result<(), String> {
    let base_url = format!("http://127.0.0.1:{port}");
    let url = format!("{base_url}/?token={token}");
    let payload = json!({
        "url": url,
        "baseUrl": base_url,
        "port": port,
        "pid": std::process::id(),
        "token": token,
        "version": CODENOVA_VERSION,
    });
    let bytes = serde_json::to_vec_pretty(&payload).map_err(|e| e.to_string())?;
    atomic_write_file(path, &bytes, Some(0o600)).map_err(|e| e.to_string())
}

pub fn spawn_heartbeat_watcher(heartbeat: Arc<HeartbeatState>) {
    if !heartbeat.auto_exit {
        return;
    }
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(5));
        loop {
            interval.tick().await;
            if !heartbeat.ever_connected.load(Ordering::Acquire) {
                continue;
            }
            if heartbeat.active_ws.load(Ordering::Acquire) > 0 {
                continue;
            }
            let last = heartbeat.last_ping_ms.load(Ordering::Acquire);
            if now_epoch_ms().saturating_sub(last) >= HEARTBEAT_IDLE_TIMEOUT_MS {
                heartbeat.trigger_shutdown();
                break;
            }
        }
    });
}

pub async fn bind_loopback(port: u16) -> Result<(TcpListener, u16), String> {
    let addr = format!("127.0.0.1:{port}");
    let listener = TcpListener::bind(&addr)
        .await
        .map_err(|e| format!("failed binding {addr}: {e}"))?;
    let actual_port = listener
        .local_addr()
        .map_err(|e| format!("failed reading bound address: {e}"))?
        .port();
    Ok((listener, actual_port))
}
