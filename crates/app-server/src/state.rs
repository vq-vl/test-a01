use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use codenova_ide_core::clangd_client::ClangdClient;
use codenova_ide_core::gdb_session::GdbSession;
use codenova_ide_core::pty_service::PtyManager;
use codenova_ide_core::runner_service::RunnerService;
use codenova_ide_core::settings_service::SettingsService;
use codenova_ide_core::workspace_service::WorkspaceService;
use tokio::sync::watch;

use crate::auth::AuthState;

pub fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub struct HeartbeatState {
    pub auto_exit: bool,
    pub ever_connected: AtomicBool,
    pub active_ws: AtomicUsize,
    pub last_ping_ms: AtomicU64,
    shutdown_tx: watch::Sender<bool>,
}

impl HeartbeatState {
    pub fn new(auto_exit: bool) -> (Self, watch::Receiver<bool>) {
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        (
            Self {
                auto_exit,
                ever_connected: AtomicBool::new(false),
                active_ws: AtomicUsize::new(0),
                last_ping_ms: AtomicU64::new(now_epoch_ms()),
                shutdown_tx,
            },
            shutdown_rx,
        )
    }

    pub fn touch(&self) {
        self.ever_connected.store(true, Ordering::Release);
        self.last_ping_ms.store(now_epoch_ms(), Ordering::Release);
    }

    pub fn ws_opened(&self) {
        self.ever_connected.store(true, Ordering::Release);
        self.active_ws.fetch_add(1, Ordering::AcqRel);
        self.last_ping_ms.store(now_epoch_ms(), Ordering::Release);
    }

    pub fn ws_closed(&self) {
        self.active_ws.fetch_sub(1, Ordering::AcqRel);
        self.last_ping_ms.store(now_epoch_ms(), Ordering::Release);
    }

    pub fn trigger_shutdown(&self) {
        let _ = self.shutdown_tx.send(true);
    }
}

#[derive(Clone)]
pub struct AppState {
    pub auth: Arc<AuthState>,
    pub workspace: WorkspaceService,
    pub runner: RunnerService,
    pub clangd: ClangdClient,
    pub debug: GdbSession,
    pub pty: PtyManager,
    pub settings: SettingsService,
    pub initial_file: Option<String>,
    pub heartbeat: Arc<HeartbeatState>,
}
