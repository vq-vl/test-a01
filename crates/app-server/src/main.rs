use std::path::PathBuf;
use std::process::ExitCode;

use codenova_app_server::browser_launcher::launch_browser;
use codenova_app_server::cli_args::{parse_args, usage_text, CliArgs};
use codenova_app_server::{
    bind_loopback, build_router, create_app_state, spawn_heartbeat_watcher, write_ready_file,
};
use codenova_common::version::{CODENOVA_NAME, CODENOVA_VERSION};
use codenova_ide_core::cpp_toolchain::{doctor_report, format_doctor_text};
use tracing_subscriber::EnvFilter;

fn resolve_initial_workspace(args: &CliArgs) -> Result<(PathBuf, Option<String>), String> {
    if let Some(ref ws) = args.workspace {
        return Ok((ws.clone(), None));
    }
    if let Some(ref target) = args.target {
        if target.is_file() {
            let file_name = target.file_name().map(|n| n.to_string_lossy().into_owned());
            let parent = target
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("."));
            return Ok((parent, file_name));
        }
        return Ok((target.clone(), None));
    }
    std::env::current_dir()
        .map(|cwd| (cwd, None))
        .map_err(|e| format!("failed resolving current working directory: {e}"))
}

async fn wait_for_shutdown(mut rx: tokio::sync::watch::Receiver<bool>) {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };

    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sig) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            sig.recv().await;
        } else {
            std::future::pending::<()>().await;
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    let heartbeat = async {
        while !*rx.borrow() {
            if rx.changed().await.is_err() {
                std::future::pending::<()>().await;
            }
        }
    };

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
        _ = heartbeat => {},
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    let args = match parse_args(raw_args) {
        Ok(a) => a,
        Err(msg) => {
            eprintln!("error: {msg}\n\n{}", usage_text());
            return ExitCode::from(2);
        }
    };

    if args.version {
        println!("{CODENOVA_NAME} {CODENOVA_VERSION}");
        return ExitCode::SUCCESS;
    }
    if args.help {
        print!("{}", usage_text());
        return ExitCode::SUCCESS;
    }
    if args.doctor {
        let report = doctor_report();
        if args.json {
            match serde_json::to_string_pretty(&report) {
                Ok(text) => println!("{text}"),
                Err(err) => {
                    eprintln!("error serializing doctor report: {err}");
                    return ExitCode::from(1);
                }
            }
        } else {
            print!("{}", format_doctor_text(&report));
        }
        return ExitCode::SUCCESS;
    }

    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("warn"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .try_init();

    let (workspace_dir, initial_file) = match resolve_initial_workspace(&args) {
        Ok(pair) => pair,
        Err(msg) => {
            eprintln!("error: {msg}");
            return ExitCode::from(1);
        }
    };

    let (listener, port) = match bind_loopback(args.port).await {
        Ok(pair) => pair,
        Err(msg) => {
            eprintln!("error: {msg}");
            return ExitCode::from(1);
        }
    };

    let (state, shutdown_rx) = match create_app_state(
        workspace_dir,
        initial_file,
        args.config_dir.as_deref(),
        port,
        !args.no_auto_exit,
    ) {
        Ok(pair) => pair,
        Err(msg) => {
            eprintln!("error: {msg}");
            return ExitCode::from(1);
        }
    };

    let launch_url = format!("http://127.0.0.1:{port}/?token={}", state.auth.token());
    if let Some(ref ready_path) = args.ready_file {
        if let Err(msg) = write_ready_file(ready_path, port, state.auth.token()) {
            eprintln!("error writing ready-file {}: {msg}", ready_path.display());
            return ExitCode::from(1);
        }
    }

    if !args.no_browser {
        launch_browser(&launch_url);
    }

    spawn_heartbeat_watcher(state.heartbeat.clone());

    let runner_cleanup = state.runner.clone();
    let clangd_cleanup = state.clangd.clone();
    let debug_cleanup = state.debug.clone();
    let pty_cleanup = state.pty.clone();
    let app = build_router(state);

    let res = axum::serve(listener, app)
        .with_graceful_shutdown(wait_for_shutdown(shutdown_rx))
        .await;

    debug_cleanup.stop().await;
    clangd_cleanup.shutdown().await;
    runner_cleanup.stop(None);
    pty_cleanup.kill_all();

    if let Err(err) = res {
        eprintln!("server error: {err}");
        return ExitCode::from(1);
    }
    ExitCode::SUCCESS
}
