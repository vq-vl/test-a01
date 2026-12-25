use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::response::Response;
use codenova_ide_core::pty_service::PtyEvent;
use serde::Deserialize;
use serde_json::json;
use tokio::sync::broadcast::error::RecvError;

use crate::state::AppState;

struct WsActivityGuard {
    state: AppState,
}

impl WsActivityGuard {
    fn new(state: AppState) -> Self {
        state.heartbeat.ws_opened();
        Self { state }
    }
}

impl Drop for WsActivityGuard {
    fn drop(&mut self) {
        self.state.heartbeat.ws_closed();
    }
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum EventsClientMsg {
    Ping,
    #[serde(rename_all = "camelCase")]
    RunStdin {
        job_id: String,
        data: String,
    },
}

pub async fn ws_events_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
    ws: WebSocketUpgrade,
) -> Response {
    let tok = query.get("token").map(String::as_str);
    if let Err(resp) = state.auth.authorize(&headers, tok) {
        return resp;
    }
    ws.on_upgrade(move |socket| handle_events_socket(socket, state))
}

async fn handle_events_socket(mut socket: WebSocket, state: AppState) {
    let _guard = WsActivityGuard::new(state.clone());
    let mut rx_runner = state.runner.subscribe();
    let mut rx_lsp = state.clangd.subscribe();
    let mut rx_debug = state.debug.subscribe();

    loop {
        tokio::select! {
            ev_res = rx_runner.recv() => {
                match ev_res {
                    Ok(ev) => {
                        if let Ok(text) = serde_json::to_string(&ev) {
                            if socket.send(Message::Text(text.into())).await.is_err() {
                                break;
                            }
                        }
                    }
                    Err(RecvError::Lagged(_)) => continue,
                    Err(RecvError::Closed) => break,
                }
            }
            lsp_res = rx_lsp.recv() => {
                match lsp_res {
                    Ok(ev) => {
                        if let Ok(text) = serde_json::to_string(&ev) {
                            if socket.send(Message::Text(text.into())).await.is_err() {
                                break;
                            }
                        }
                    }
                    Err(RecvError::Lagged(_)) => continue,
                    Err(RecvError::Closed) => break,
                }
            }
            dbg_res = rx_debug.recv() => {
                match dbg_res {
                    Ok(ev) => {
                        if let Ok(text) = serde_json::to_string(&ev) {
                            if socket.send(Message::Text(text.into())).await.is_err() {
                                break;
                            }
                        }
                    }
                    Err(RecvError::Lagged(_)) => continue,
                    Err(RecvError::Closed) => break,
                }
            }
            msg_opt = socket.recv() => {
                let Some(Ok(msg)) = msg_opt else {
                    break;
                };
                match msg {
                    Message::Text(txt) => {
                        state.heartbeat.touch();
                        if let Ok(parsed) = serde_json::from_str::<EventsClientMsg>(&txt) {
                            match parsed {
                                EventsClientMsg::Ping => {
                                    let pong = json!({ "type": "pong" }).to_string();
                                    if socket.send(Message::Text(pong.into())).await.is_err() {
                                        break;
                                    }
                                }
                                EventsClientMsg::RunStdin { job_id, data } => {
                                    let _ = state.runner.send_stdin(&job_id, &data);
                                }
                            }
                        }
                    }
                    Message::Ping(payload) => {
                        state.heartbeat.touch();
                        if socket.send(Message::Pong(payload)).await.is_err() {
                            break;
                        }
                    }
                    Message::Close(_) => break,
                    _ => {}
                }
            }
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum TerminalClientMsg {
    Data { data: String },
    Resize { cols: i64, rows: i64 },
}

pub async fn ws_terminal_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
    ws: WebSocketUpgrade,
) -> Response {
    let tok = query.get("token").map(String::as_str);
    if let Err(resp) = state.auth.authorize(&headers, tok) {
        return resp;
    }
    let session_id = query
        .get("id")
        .cloned()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "default".to_string());
    ws.on_upgrade(move |socket| handle_terminal_socket(socket, state, session_id))
}

async fn handle_terminal_socket(mut socket: WebSocket, state: AppState, session_id: String) {
    let _guard = WsActivityGuard::new(state.clone());
    let cwd = state.workspace.root();
    let (session, mut rx) = match state.pty.spawn_session(session_id.clone(), &cwd, 80, 24) {
        Ok(pair) => pair,
        Err(err) => {
            let payload = json!({
                "type": "data",
                "data": format!("\r\n[CodeNova PTY error: {err}]\r\n"),
            })
            .to_string();
            let _ = socket.send(Message::Text(payload.into())).await;
            let exit_msg = json!({ "type": "exit", "code": -1 }).to_string();
            let _ = socket.send(Message::Text(exit_msg.into())).await;
            return;
        }
    };

    struct PtyCleanup {
        state: AppState,
        id: String,
        session: Arc<codenova_ide_core::pty_service::PtySession>,
    }
    impl Drop for PtyCleanup {
        fn drop(&mut self) {
            self.session.kill();
            self.state.pty.remove_and_kill(&self.id);
        }
    }
    let _cleanup = PtyCleanup {
        state: state.clone(),
        id: session_id,
        session: Arc::clone(&session),
    };

    loop {
        tokio::select! {
            ev_opt = rx.recv() => {
                match ev_opt {
                    Some(PtyEvent::Data(data)) => {
                        let msg = json!({ "type": "data", "data": data }).to_string();
                        if socket.send(Message::Text(msg.into())).await.is_err() {
                            break;
                        }
                    }
                    Some(PtyEvent::Exit(code)) => {
                        let msg = json!({ "type": "exit", "code": code }).to_string();
                        let _ = socket.send(Message::Text(msg.into())).await;
                        break;
                    }
                    None => break,
                }
            }
            msg_opt = socket.recv() => {
                let Some(Ok(msg)) = msg_opt else {
                    break;
                };
                match msg {
                    Message::Text(txt) => {
                        state.heartbeat.touch();
                        // Ignore malformed JSON or unknown message types without tearing down PTY.
                        if let Ok(parsed) = serde_json::from_str::<TerminalClientMsg>(&txt) {
                            match parsed {
                                TerminalClientMsg::Data { data } => {
                                    let _ = session.write(data.as_bytes());
                                }
                                TerminalClientMsg::Resize { cols, rows } => {
                                    let _ = session.resize(cols, rows);
                                }
                            }
                        }
                    }
                    Message::Ping(payload) => {
                        state.heartbeat.touch();
                        if socket.send(Message::Pong(payload)).await.is_err() {
                            break;
                        }
                    }
                    Message::Close(_) => break,
                    _ => {}
                }
            }
        }
    }
}
