use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use serde_json::{json, Value};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

fn codenova_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_codenova"))
}

struct ServerGuard {
    child: Child,
    port: u16,
    token: String,
    _tmp: TempDir,
}

impl ServerGuard {
    fn start(ws: &Path, cfg_dir: &Path) -> Self {
        let tmp = TempDir::new().unwrap();
        let ready = tmp.path().join("ready.json");
        let mut child = Command::new(codenova_bin())
            .args([
                "--workspace",
                ws.to_str().unwrap(),
                "--config-dir",
                cfg_dir.to_str().unwrap(),
                "--port",
                "0",
                "--no-browser",
                "--no-auto-exit",
                "--ready-file",
                ready.to_str().unwrap(),
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn codenova binary");

        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while std::time::Instant::now() < deadline {
            if ready.is_file() {
                if let Ok(raw) = std::fs::read_to_string(&ready) {
                    if let Ok(v) = serde_json::from_str::<Value>(&raw) {
                        let port = v["port"].as_u64().unwrap() as u16;
                        let token = v["token"].as_str().unwrap().to_string();
                        assert_eq!(v["version"], "1.0.0");
                        assert_eq!(v["baseUrl"], format!("http://127.0.0.1:{port}"));
                        assert_eq!(v["url"], format!("http://127.0.0.1:{port}/?token={token}"));
                        assert!(token.len() == 64);
                        return Self {
                            child,
                            port,
                            token,
                            _tmp: tmp,
                        };
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        let _ = child.kill();
        let _ = child.wait();
        panic!("timed out waiting for codenova --ready-file");
    }
}

impl Drop for ServerGuard {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct HttpResp {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

impl HttpResp {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    fn json(&self) -> Value {
        serde_json::from_str(&self.body)
            .unwrap_or_else(|e| panic!("invalid JSON body ({e}): {:?}", self.body))
    }
}

async fn http_req(
    port: u16,
    method: &str,
    path: &str,
    extra_headers: &[(&str, &str)],
    body: Option<&str>,
) -> HttpResp {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let has_host = extra_headers
        .iter()
        .any(|(k, _)| k.eq_ignore_ascii_case("host"));
    let body_bytes = body.unwrap_or("").as_bytes();

    let mut req = format!("{method} {path} HTTP/1.1\r\n");
    if !has_host {
        req.push_str(&format!("Host: 127.0.0.1:{port}\r\n"));
    }
    for (k, v) in extra_headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    if body.is_some() {
        req.push_str("Content-Type: application/json\r\n");
        req.push_str(&format!("Content-Length: {}\r\n", body_bytes.len()));
    }
    req.push_str("Connection: close\r\n\r\n");

    stream.write_all(req.as_bytes()).await.unwrap();
    if !body_bytes.is_empty() {
        stream.write_all(body_bytes).await.unwrap();
    }
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.unwrap();
    let text = String::from_utf8_lossy(&raw);
    let (head, resp_body) = text.split_once("\r\n\r\n").unwrap();
    let mut lines = head.split("\r\n");
    let status_line = lines.next().unwrap();
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    let mut headers = Vec::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.push((k.trim().to_string(), v.trim().to_string()));
        }
    }
    HttpResp {
        status,
        headers,
        body: resp_body.to_string(),
    }
}

struct MiniWs {
    stream: TcpStream,
    buf: Vec<u8>,
}

impl MiniWs {
    async fn connect(port: u16, path: &str, extra_headers: &[(&str, &str)]) -> Result<Self, u16> {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let has_host = extra_headers
            .iter()
            .any(|(k, _)| k.eq_ignore_ascii_case("host"));
        let mut req = format!("GET {path} HTTP/1.1\r\n");
        if !has_host {
            req.push_str(&format!("Host: 127.0.0.1:{port}\r\n"));
        }
        req.push_str("Upgrade: websocket\r\n");
        req.push_str("Connection: Upgrade\r\n");
        req.push_str("Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n");
        req.push_str("Sec-WebSocket-Version: 13\r\n");
        for (k, v) in extra_headers {
            req.push_str(&format!("{k}: {v}\r\n"));
        }
        req.push_str("\r\n");
        stream.write_all(req.as_bytes()).await.unwrap();

        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        let split_pos = loop {
            let n = stream.read(&mut chunk).await.unwrap();
            assert!(n > 0, "unexpected EOF during WS handshake");
            buf.extend_from_slice(&chunk[..n]);
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos;
            }
        };
        let head = String::from_utf8_lossy(&buf[..split_pos]);
        let status: u16 = head
            .lines()
            .next()
            .unwrap()
            .split_whitespace()
            .nth(1)
            .unwrap()
            .parse()
            .unwrap();
        if status != 101 {
            return Err(status);
        }
        let remainder = buf.split_off(split_pos + 4);
        Ok(Self {
            stream,
            buf: remainder,
        })
    }

    async fn send_json(&mut self, val: &Value) {
        let payload = val.to_string().into_bytes();
        let mask = [0x12u8, 0x34, 0x56, 0x78];
        let mut frame = Vec::new();
        frame.push(0x81u8); // FIN + text
        if payload.len() < 126 {
            frame.push(0x80u8 | (payload.len() as u8));
        } else if payload.len() <= u16::MAX as usize {
            frame.push(0x80u8 | 126);
            frame.extend_from_slice(&(payload.len() as u16).to_be_bytes());
        } else {
            frame.push(0x80u8 | 127);
            frame.extend_from_slice(&(payload.len() as u64).to_be_bytes());
        }
        frame.extend_from_slice(&mask);
        for (i, b) in payload.iter().enumerate() {
            frame.push(b ^ mask[i % 4]);
        }
        self.stream.write_all(&frame).await.unwrap();
    }

    async fn send_raw_text(&mut self, text: &str) {
        let payload = text.as_bytes();
        let mask = [0x01u8, 0x02, 0x03, 0x04];
        let mut frame = vec![0x81u8, 0x80u8 | (payload.len() as u8)];
        frame.extend_from_slice(&mask);
        for (i, b) in payload.iter().enumerate() {
            frame.push(b ^ mask[i % 4]);
        }
        self.stream.write_all(&frame).await.unwrap();
    }

    async fn ensure_bytes(&mut self, needed: usize) {
        let mut tmp = [0u8; 4096];
        while self.buf.len() < needed {
            let n = tokio::time::timeout(Duration::from_secs(6), self.stream.read(&mut tmp))
                .await
                .expect("WS read timeout")
                .unwrap();
            assert!(n > 0, "unexpected WS EOF");
            self.buf.extend_from_slice(&tmp[..n]);
        }
    }

    async fn recv_json(&mut self) -> Value {
        loop {
            self.ensure_bytes(2).await;
            let opcode = self.buf[0] & 0x0f;
            let len_byte = self.buf[1] & 0x7f;
            let mut offset = 2usize;
            let payload_len = if len_byte < 126 {
                len_byte as usize
            } else if len_byte == 126 {
                self.ensure_bytes(4).await;
                offset = 4;
                u16::from_be_bytes([self.buf[2], self.buf[3]]) as usize
            } else {
                self.ensure_bytes(10).await;
                offset = 10;
                u64::from_be_bytes(self.buf[2..10].try_into().unwrap()) as usize
            };
            self.ensure_bytes(offset + payload_len).await;
            let payload: Vec<u8> = self
                .buf
                .drain(..offset + payload_len)
                .skip(offset)
                .collect();
            if opcode == 0x1 {
                return serde_json::from_slice(&payload).unwrap();
            }
            if opcode == 0x8 {
                panic!("WS closed unexpectedly");
            }
        }
    }
}

#[test]
fn cli_version_help_doctor_and_bad_flag() {
    let ver = Command::new(codenova_bin())
        .arg("--version")
        .output()
        .unwrap();
    assert!(ver.status.success());
    assert_eq!(
        String::from_utf8_lossy(&ver.stdout).trim(),
        "CodeNova 1.0.0"
    );

    let help = Command::new(codenova_bin()).arg("--help").output().unwrap();
    assert!(help.status.success());
    let help_txt = String::from_utf8_lossy(&help.stdout);
    for flag in [
        "--version",
        "--help",
        "--doctor",
        "--no-browser",
        "--no-auto-exit",
        "--port",
        "--ready-file",
        "--workspace",
        "--config-dir",
    ] {
        assert!(help_txt.contains(flag), "missing flag {flag}");
    }

    let doc = Command::new(codenova_bin())
        .args(["--doctor", "--json"])
        .output()
        .unwrap();
    assert!(doc.status.success());
    let parsed: Value = serde_json::from_slice(&doc.stdout).unwrap();
    assert_eq!(parsed["status"], "ok");
    assert!(parsed["compilers"]
        .as_array()
        .unwrap()
        .iter()
        .any(|c| c["smokeTestOk"] == true));
    assert!(parsed["browsers"].is_array());
    for tool in [
        "clangd",
        "gdb",
        "clangFormat",
        "clangTidy",
        "cppcheck",
        "cmake",
        "make",
        "ninja",
    ] {
        assert!(parsed["tools"].get(tool).is_some(), "missing tools.{tool}");
    }

    let bad = Command::new(codenova_bin())
        .arg("--does-not-exist")
        .output()
        .unwrap();
    assert_eq!(bad.status.code(), Some(2));
}

#[tokio::test]
async fn auth_cookie_host_origin_and_ws_guards() {
    let tmp = TempDir::new().unwrap();
    let ws = tmp.path().join("ws");
    let cfg = tmp.path().join("cfg");
    std::fs::create_dir_all(&ws).unwrap();
    let srv = ServerGuard::start(&ws, &cfg);

    // Unauthenticated health is minimal.
    let h = http_req(srv.port, "GET", "/api/health", &[], None).await;
    assert_eq!(h.status, 200);
    assert_eq!(h.json()["version"], "1.0.0");
    assert_eq!(h.json()["authRequired"], true);
    assert!(!h.body.contains(&srv.token));

    // Missing auth -> 401.
    let r401 = http_req(srv.port, "GET", "/api/workspace", &[], None).await;
    assert_eq!(r401.status, 401);
    assert!(r401.json()["error"].is_string());
    assert!(r401.json()["code"].is_string());

    // Wrong token -> 403.
    let r403_tok = http_req(
        srv.port,
        "GET",
        "/api/workspace",
        &[("X-CodeNova-Token", "badtoken")],
        None,
    )
    .await;
    assert_eq!(r403_tok.status, 403);

    // Bad Host -> 403.
    let r403_host = http_req(
        srv.port,
        "GET",
        "/api/workspace",
        &[
            ("Host", "evil.example:9999"),
            ("X-CodeNova-Token", &srv.token),
        ],
        None,
    )
    .await;
    assert_eq!(r403_host.status, 403);

    // Bad Origin -> 403.
    let r403_origin = http_req(
        srv.port,
        "PUT",
        "/api/fs/write",
        &[
            ("Origin", "https://evil.example"),
            ("X-CodeNova-Token", &srv.token),
        ],
        Some(r#"{"path":"a.cpp","content":"x"}"#),
    )
    .await;
    assert_eq!(r403_origin.status, 403);

    // Session token exchange -> 302 + HttpOnly; SameSite=Strict cookie.
    let sess = http_req(
        srv.port,
        "GET",
        &format!("/api/auth/session?token={}", srv.token),
        &[],
        None,
    )
    .await;
    assert_eq!(sess.status, 302);
    assert_eq!(sess.header("Location"), Some("/"));
    let cookie = sess.header("Set-Cookie").unwrap();
    assert!(cookie.starts_with("codenova_session="));
    assert!(cookie.to_ascii_lowercase().contains("httponly"));
    assert!(cookie.to_ascii_lowercase().contains("samesite=strict"));
    let cookie_pair = cookie.split(';').next().unwrap().to_string();

    // Cookie authenticates REST.
    let authed_ws = http_req(
        srv.port,
        "GET",
        "/api/workspace",
        &[("Cookie", &cookie_pair)],
        None,
    )
    .await;
    assert_eq!(authed_ws.status, 200);

    // Root ?token= redirects cleanly to /.
    let root_tok = http_req(
        srv.port,
        "GET",
        &format!("/?token={}", srv.token),
        &[],
        None,
    )
    .await;
    assert_eq!(root_tok.status, 302);
    assert_eq!(root_tok.header("Location"), Some("/"));

    // Unauthenticated GET / returns 401; authenticated GET / serves CodeNova HTML.
    let unauth_root = http_req(srv.port, "GET", "/", &[], None).await;
    assert_eq!(unauth_root.status, 401);
    let root_page = http_req(srv.port, "GET", "/", &[("Cookie", &cookie_pair)], None).await;
    assert_eq!(root_page.status, 200);
    assert!(root_page.body.contains("CodeNova"));

    // WS rejects missing/bad auth and bad Origin/Host.
    assert_eq!(
        MiniWs::connect(srv.port, "/ws/events", &[]).await.err(),
        Some(401)
    );
    assert_eq!(
        MiniWs::connect(srv.port, "/ws/events?token=wrong", &[])
            .await
            .err(),
        Some(403)
    );
    assert_eq!(
        MiniWs::connect(
            srv.port,
            "/ws/terminal?id=1",
            &[("Cookie", &cookie_pair), ("Origin", "https://evil.example")]
        )
        .await
        .err(),
        Some(403)
    );
    assert_eq!(
        MiniWs::connect(
            srv.port,
            "/ws/terminal?id=1",
            &[("Cookie", &cookie_pair), ("Host", "evil.example:1234")]
        )
        .await
        .err(),
        Some(403)
    );
}

#[tokio::test]
async fn end_to_end_fs_cpp_settings_and_ws_terminal() {
    let tmp = TempDir::new().unwrap();
    let ws = tmp.path().join("ws");
    let cfg = tmp.path().join("cfg");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::create_dir_all(&cfg).unwrap();
    // Corrupt settings.json must recover cleanly at startup.
    let mut f = std::fs::File::create(cfg.join("settings.json")).unwrap();
    f.write_all(b"{broken-json").unwrap();
    drop(f);

    let srv = ServerGuard::start(&ws, &cfg);
    let tok_hdr = [("X-CodeNova-Token", srv.token.as_str())];

    // Settings recovered to defaults and persists updates.
    let s0 = http_req(srv.port, "GET", "/api/settings", &tok_hdr, None).await;
    assert_eq!(s0.status, 200);
    assert_eq!(s0.json()["theme"], "dark");

    // new-cpp creates valid multifile project and rejects invalid template / traversal / duplicate.
    let parent = tmp.path().join("projects");
    std::fs::create_dir_all(&parent).unwrap();
    let bad_tpl = http_req(
        srv.port,
        "POST",
        "/api/workspace/new-cpp",
        &tok_hdr,
        Some(&json!({"parentDir": parent, "name": "x", "template": "nope"}).to_string()),
    )
    .await;
    assert_eq!(bad_tpl.status, 400);

    let bad_name = http_req(
        srv.port,
        "POST",
        "/api/workspace/new-cpp",
        &tok_hdr,
        Some(&json!({"parentDir": parent, "name": "../evil", "template": "hello"}).to_string()),
    )
    .await;
    assert_eq!(bad_name.status, 400);

    let created = http_req(
        srv.port,
        "POST",
        "/api/workspace/new-cpp",
        &tok_hdr,
        Some(&json!({"parentDir": parent, "name": "mf_app", "template": "multifile"}).to_string()),
    )
    .await;
    assert_eq!(created.status, 200, "{}", created.body);
    let created_ws = created.json()["workspace"].as_str().unwrap().to_string();

    let dup = http_req(
        srv.port,
        "POST",
        "/api/workspace/new-cpp",
        &tok_hdr,
        Some(&json!({"parentDir": parent, "name": "mf_app", "template": "multifile"}).to_string()),
    )
    .await;
    assert_eq!(dup.status, 409);

    // Open created workspace.
    let opened = http_req(
        srv.port,
        "POST",
        "/api/workspace/open",
        &tok_hdr,
        Some(&json!({"path": created_ws}).to_string()),
    )
    .await;
    assert_eq!(opened.status, 200);

    // Connect /ws/events and verify ping/pong + build_done.
    let mut ws_ev = MiniWs::connect(srv.port, &format!("/ws/events?token={}", srv.token), &[])
        .await
        .unwrap();
    ws_ev.send_json(&json!({"type": "ping"})).await;
    let pong = ws_ev.recv_json().await;
    assert_eq!(pong["type"], "pong");

    let build = http_req(srv.port, "POST", "/api/cpp/build", &tok_hdr, Some("{}")).await;
    assert_eq!(build.status, 200, "{}", build.body);
    let bj = build.json();
    assert_eq!(bj["success"], true);
    let bin_path = bj["binaryPath"].as_str().unwrap().to_string();

    let mut saw_build_done = false;
    for _ in 0..20 {
        let ev = ws_ev.recv_json().await;
        if ev["type"] == "build_done" && ev["jobId"] == bj["jobId"] {
            assert_eq!(ev["success"], true);
            saw_build_done = true;
            break;
        }
    }
    assert!(saw_build_done);

    // Run sync.
    let run = http_req(
        srv.port,
        "POST",
        "/api/cpp/run",
        &tok_hdr,
        Some(&json!({"binaryPath": bin_path, "sync": true, "timeoutMs": 5000}).to_string()),
    )
    .await;
    assert_eq!(run.status, 200);
    assert_eq!(run.json()["exitCode"], 0);
    assert!(run.json()["stdout"].as_str().unwrap().contains("42"));

    // FS CRUD, optimistic mtime lock (409), root delete rejection (400), traversal (403), search.
    let f_create = http_req(
        srv.port,
        "POST",
        "/api/fs/create",
        &tok_hdr,
        Some(
            &json!({"path": "extra/stdin_echo.cpp", "type": "file", "content": "int tmp = 0;\n"})
                .to_string(),
        ),
    )
    .await;
    assert_eq!(f_create.status, 200);
    let f_tree = http_req(
        srv.port,
        "GET",
        "/api/fs/tree?path=.&depth=3",
        &tok_hdr,
        None,
    )
    .await;
    assert_eq!(f_tree.status, 200);
    let f_read = http_req(
        srv.port,
        "GET",
        "/api/fs/read?path=extra/stdin_echo.cpp",
        &tok_hdr,
        None,
    )
    .await;
    assert_eq!(f_read.status, 200);
    let m1 = f_read.json()["mtime"].as_u64().unwrap();
    let echo_src = "#include <chrono>\n#include <iostream>\n#include <string>\n#include <thread>\nint main(int argc, char** argv) {\n    if (argc > 1 && std::string(argv[1]) == \"sleep\") {\n        std::cout << \"SLEEPING\" << std::endl;\n        std::this_thread::sleep_for(std::chrono::seconds(30));\n        return 0;\n    }\n    std::string s;\n    std::getline(std::cin, s);\n    std::cout << \"LIVE:\" << s << std::endl;\n    return 0;\n}\n";
    let f_write = http_req(
        srv.port,
        "PUT",
        "/api/fs/write",
        &tok_hdr,
        Some(
            &json!({"path": "extra/stdin_echo.cpp", "content": echo_src, "expectedMtime": m1})
                .to_string(),
        ),
    )
    .await;
    assert_eq!(f_write.status, 200);
    let f_conflict = http_req(
        srv.port,
        "PUT",
        "/api/fs/write",
        &tok_hdr,
        Some(&json!({"path": "extra/stdin_echo.cpp", "content": "stale", "expectedMtime": m1.saturating_sub(5000)}).to_string()),
    )
    .await;
    assert_eq!(f_conflict.status, 409);
    let f_search = http_req(
        srv.port,
        "GET",
        "/api/fs/search?q=SLEEPING&caseSensitive=1&regex=0",
        &tok_hdr,
        None,
    )
    .await;
    assert_eq!(f_search.status, 200);
    assert_eq!(f_search.json()["matches"].as_array().unwrap().len(), 1);
    let f_root_del = http_req(srv.port, "DELETE", "/api/fs/delete?path=.", &tok_hdr, None).await;
    assert_eq!(f_root_del.status, 400);
    let f_esc = http_req(
        srv.port,
        "GET",
        "/api/fs/read?path=../escape.txt",
        &tok_hdr,
        None,
    )
    .await;
    assert!(matches!(f_esc.status, 400 | 403));

    // Rename & delete round-trip.
    let f_ren = http_req(
        srv.port,
        "POST",
        "/api/fs/rename",
        &tok_hdr,
        Some(&json!({"from": "extra/stdin_echo.cpp", "to": "echo_live.cpp"}).to_string()),
    )
    .await;
    assert_eq!(f_ren.status, 200);
    let f_del_dir = http_req(
        srv.port,
        "DELETE",
        "/api/fs/delete?path=extra",
        &tok_hdr,
        None,
    )
    .await;
    assert_eq!(f_del_dir.status, 200);

    // Build single file via config update + async run + WS run_stdin + /api/cpp/stop.
    let custom_cfg = json!({
        "version": 1,
        "language": "cpp",
        "compiler": "auto",
        "std": "c++20",
        "flags": ["-Wall"],
        "includeDirs": [],
        "sources": ["echo_live.cpp"],
        "links": [],
        "output": ".codenova/build/echo_live",
        "args": [],
        "cwd": "."
    });
    let put_cfg = http_req(
        srv.port,
        "PUT",
        "/api/cpp/config",
        &tok_hdr,
        Some(&custom_cfg.to_string()),
    )
    .await;
    assert_eq!(put_cfg.status, 200);
    let b2 = http_req(srv.port, "POST", "/api/cpp/build", &tok_hdr, None).await;
    assert_eq!(b2.status, 200, "{}", b2.body);
    let bin2 = b2.json()["binaryPath"].as_str().unwrap().to_string();

    let run_async = http_req(
        srv.port,
        "POST",
        "/api/cpp/run",
        &tok_hdr,
        Some(&json!({"binaryPath": bin2, "sync": false, "timeoutMs": 5000}).to_string()),
    )
    .await;
    assert_eq!(run_async.status, 200);
    let jid_live = run_async.json()["jobId"].as_str().unwrap().to_string();
    ws_ev
        .send_json(&json!({"type": "run_stdin", "jobId": jid_live, "data": "ws_hello\n"}))
        .await;
    let mut live_out = String::new();
    let mut live_done = false;
    for _ in 0..40 {
        let ev = ws_ev.recv_json().await;
        if ev["type"] == "run_out" && ev["jobId"] == jid_live {
            live_out.push_str(ev["data"].as_str().unwrap_or(""));
        } else if ev["type"] == "run_exit" && ev["jobId"] == jid_live {
            assert_eq!(ev["exitCode"], 0);
            live_done = true;
            break;
        }
    }
    assert!(
        live_done && live_out.contains("LIVE:ws_hello"),
        "out={live_out:?}"
    );

    let run_sleep = http_req(
        srv.port,
        "POST",
        "/api/cpp/run",
        &tok_hdr,
        Some(
            &json!({"binaryPath": bin2, "args": ["sleep"], "sync": false, "timeoutMs": 30000})
                .to_string(),
        ),
    )
    .await;
    assert_eq!(run_sleep.status, 200);
    let jid_sleep = run_sleep.json()["jobId"].as_str().unwrap().to_string();
    let stop = http_req(
        srv.port,
        "POST",
        "/api/cpp/stop",
        &tok_hdr,
        Some(&json!({"jobId": jid_sleep}).to_string()),
    )
    .await;
    assert_eq!(stop.status, 200);
    assert!(stop.json()["stopped"].as_u64().unwrap() >= 1);

    // Format endpoint works gracefully (either real clang-format or available: false).
    let fmt = http_req(
        srv.port,
        "POST",
        "/api/cpp/format",
        &tok_hdr,
        Some(&json!({"path": "src/main.cpp", "content": "int   main(){return 0;}"}).to_string()),
    )
    .await;
    assert_eq!(fmt.status, 200);
    assert!(fmt.json()["formatted"].is_string());

    // WS terminal: resize extreme values, malformed JSON recovery, echo, and exit code.
    let mut ws_pty = MiniWs::connect(
        srv.port,
        &format!("/ws/terminal?id=9&token={}", srv.token),
        &[],
    )
    .await
    .unwrap();
    ws_pty.send_raw_text("{broken").await;
    ws_pty
        .send_json(&json!({"type": "resize", "cols": 0, "rows": -5}))
        .await;
    ws_pty
        .send_json(&json!({"type": "resize", "cols": 100, "rows": 30}))
        .await;
    ws_pty
        .send_json(&json!({"type": "data", "data": "echo CNVA_SRV_PTY_OK\r\nexit 3\r\n"}))
        .await;
    let mut pty_out = String::new();
    let mut pty_exit = None;
    for _ in 0..200 {
        let msg = ws_pty.recv_json().await;
        if msg["type"] == "data" {
            pty_out.push_str(msg["data"].as_str().unwrap_or(""));
        } else if msg["type"] == "exit" {
            pty_exit = msg["code"].as_i64();
            break;
        }
    }
    assert!(pty_out.contains("CNVA_SRV_PTY_OK"), "pty_out={pty_out:?}");
    assert_eq!(pty_exit, Some(3));
}

#[tokio::test]
async fn m4_symbols_lint_lsp_debug_and_embedded_ui() {
    let tmp = TempDir::new().unwrap();
    let ws = tmp.path().join("ws");
    let cfg = tmp.path().join("cfg");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::create_dir_all(&cfg).unwrap();

    // Write fixtures into workspace.
    let sym_src = "namespace math {\nstruct Vec {\n  int length() const { return 3; }\n};\nint helper(int a) { return a + 1; }\n}\nint main() { return math::helper(1); }\n";
    std::fs::write(ws.join("sym.cpp"), sym_src).unwrap();
    std::fs::write(ws.join("empty.cpp"), "").unwrap();

    let comp_src = "struct Point { int alphaX; int betaY; };\nint helperDef(int n) { return n * 2; }\nint main() {\n  Point p;\n  p.\n}\n";
    std::fs::write(ws.join("comp.cpp"), comp_src).unwrap();

    let def_src = "int helperDef(int n) { return n * 2; }\nint main() { return helperDef(5); }\n";
    std::fs::write(ws.join("def.cpp"), def_src).unwrap();

    let broken_src = "#include <iostream>\n\nint main() {\n    std::cout << \"Missing\" << std::endl\n    int x = unknown_identifier + 1;\n    return x;\n}\n";
    std::fs::write(ws.join("syntax_error.cpp"), broken_src).unwrap();

    let dbg_src = "#include <iostream>\nint compute(int x, int y) {\n  int sum = x + y;\n  int doubled = sum * 2;\n  return doubled;\n}\nint main() {\n  int input = 0;\n  std::cin >> input;\n  int res = compute(input, 4);\n  std::cout << \"DBG=\" << res << std::endl;\n  return 0;\n}\n";
    std::fs::write(ws.join("dbg.cpp"), dbg_src).unwrap();

    let srv = ServerGuard::start(&ws, &cfg);
    let tok_hdr = [("X-CodeNova-Token", srv.token.as_str())];

    // 1. Embedded UI static assets (rust-embed) & API 404 JSON envelope.
    let idx = http_req(srv.port, "GET", "/", &tok_hdr, None).await;
    assert_eq!(idx.status, 200);
    assert!(idx.body.contains("CodeNova"));
    assert!(idx
        .header("content-type")
        .unwrap_or("")
        .contains("text/html"));
    let js_app = http_req(srv.port, "GET", "/js/app.js", &[], None).await;
    assert_eq!(js_app.status, 200);
    assert!(js_app
        .header("content-type")
        .unwrap_or("")
        .contains("javascript"));
    let css = http_req(srv.port, "GET", "/styles/tokens.css", &[], None).await;
    assert_eq!(css.status, 200);
    assert!(css
        .header("content-type")
        .unwrap_or("")
        .contains("text/css"));
    let api_404 = http_req(srv.port, "GET", "/api/does/not/exist", &tok_hdr, None).await;
    assert_eq!(api_404.status, 404);
    assert_eq!(api_404.json()["code"], "NOT_FOUND");

    // 2. Symbols outline & boundaries.
    let sym_resp = http_req(
        srv.port,
        "GET",
        "/api/cpp/symbols?path=sym.cpp",
        &tok_hdr,
        None,
    )
    .await;
    assert_eq!(sym_resp.status, 200, "{}", sym_resp.body);
    let syms = sym_resp.json()["symbols"].as_array().unwrap().clone();
    for name in ["math", "Vec", "length", "helper", "main"] {
        assert!(
            syms.iter().any(|s| s["name"] == name),
            "missing {name} in {syms:?}"
        );
    }
    assert_eq!(
        http_req(
            srv.port,
            "GET",
            "/api/cpp/symbols?path=empty.cpp",
            &tok_hdr,
            None
        )
        .await
        .json()["symbols"],
        json!([])
    );
    assert_eq!(
        http_req(
            srv.port,
            "GET",
            "/api/cpp/symbols?path=missing.cpp",
            &tok_hdr,
            None
        )
        .await
        .status,
        404
    );
    assert!(matches!(
        http_req(
            srv.port,
            "GET",
            "/api/cpp/symbols?path=../escape.cpp",
            &tok_hdr,
            None
        )
        .await
        .status,
        400 | 403
    ));

    // 3. Lint endpoint.
    let lint_missing = http_req(
        srv.port,
        "POST",
        "/api/cpp/lint",
        &tok_hdr,
        Some(&json!({"path": "missing.cpp"}).to_string()),
    )
    .await;
    assert_eq!(lint_missing.status, 404);
    let lint_ok = http_req(
        srv.port,
        "POST",
        "/api/cpp/lint",
        &tok_hdr,
        Some(&json!({"path": "sym.cpp"}).to_string()),
    )
    .await;
    assert_eq!(lint_ok.status, 200, "{}", lint_ok.body);
    assert!(lint_ok.json()["available"].is_boolean());
    assert!(lint_ok.json()["diagnostics"].is_array());

    // 4. LSP status, completion, hover, definition, diagnostics + WS lsp_diagnostics.
    let lsp_st = http_req(srv.port, "GET", "/api/lsp/status", &tok_hdr, None).await;
    assert_eq!(lsp_st.status, 200);
    assert_eq!(lsp_st.json()["available"], true, "{}", lsp_st.body);

    let comp = http_req(
        srv.port,
        "POST",
        "/api/lsp/completion",
        &tok_hdr,
        Some(&json!({"path": "comp.cpp", "line": 5, "col": 5, "content": comp_src}).to_string()),
    )
    .await;
    assert_eq!(comp.status, 200, "{}", comp.body);
    assert_eq!(comp.json()["source"], "clangd");
    let items = comp.json()["items"].as_array().unwrap().clone();
    assert!(items.iter().any(|i| i["label"] == "alphaX"));
    assert!(items.iter().any(|i| i["label"] == "betaY"));

    assert_eq!(
        http_req(
            srv.port,
            "POST",
            "/api/lsp/completion",
            &tok_hdr,
            Some(&json!({"path": "comp.cpp", "line": 0, "col": 0}).to_string())
        )
        .await
        .status,
        400
    );
    assert!(matches!(
        http_req(
            srv.port,
            "POST",
            "/api/lsp/hover",
            &tok_hdr,
            Some(&json!({"path": "../secret.cpp", "line": 1, "col": 1}).to_string())
        )
        .await
        .status,
        400 | 403
    ));

    let hov = http_req(
        srv.port,
        "POST",
        "/api/lsp/hover",
        &tok_hdr,
        Some(&json!({"path": "def.cpp", "line": 2, "col": 22, "content": def_src}).to_string()),
    )
    .await;
    assert_eq!(hov.status, 200, "{}", hov.body);
    assert_eq!(hov.json()["available"], true);

    let def = http_req(
        srv.port,
        "POST",
        "/api/lsp/definition",
        &tok_hdr,
        Some(&json!({"path": "def.cpp", "line": 2, "col": 22, "content": def_src}).to_string()),
    )
    .await;
    assert_eq!(def.status, 200, "{}", def.body);
    assert_eq!(def.json()["available"], true);
    assert_eq!(def.json()["locations"][0]["line"], 1);

    let mut ws_ev = MiniWs::connect(srv.port, &format!("/ws/events?token={}", srv.token), &[])
        .await
        .unwrap();
    let diag = http_req(
        srv.port,
        "POST",
        "/api/lsp/diagnostics",
        &tok_hdr,
        Some(&json!({"path": "syntax_error.cpp", "content": broken_src}).to_string()),
    )
    .await;
    assert_eq!(diag.status, 200, "{}", diag.body);
    assert_eq!(diag.json()["source"], "clangd");
    assert!(diag.json()["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d["severity"] == "error"));

    let mut saw_lsp_diag = false;
    for _ in 0..16 {
        let ev = ws_ev.recv_json().await;
        if ev["type"] == "lsp_diagnostics" && ev["path"] == "syntax_error.cpp" {
            saw_lsp_diag = true;
            break;
        }
    }
    assert!(saw_lsp_diag, "expected lsp_diagnostics over /ws/events");

    // 5. Debug API: boundaries, breakpoint, start with stdin, stop at bp, locals, eval + injection block, next, continue to exit.
    assert_eq!(
        http_req(
            srv.port,
            "POST",
            "/api/debug/control",
            &tok_hdr,
            Some(&json!({"action": "next"}).to_string())
        )
        .await
        .status,
        409
    );
    assert_eq!(
        http_req(
            srv.port,
            "POST",
            "/api/debug/breakpoint",
            &tok_hdr,
            Some(&json!({"file": "dbg.cpp", "line": 0, "enabled": true}).to_string())
        )
        .await
        .status,
        400
    );
    assert!(matches!(
        http_req(
            srv.port,
            "POST",
            "/api/debug/breakpoint",
            &tok_hdr,
            Some(&json!({"file": "../evil.cpp", "line": 1, "enabled": true}).to_string())
        )
        .await
        .status,
        400 | 403
    ));
    assert_eq!(
        http_req(
            srv.port,
            "POST",
            "/api/debug/start",
            &tok_hdr,
            Some(&json!({"binaryPath": "nope_missing_bin"}).to_string())
        )
        .await
        .status,
        404
    );

    let bp = http_req(
        srv.port,
        "POST",
        "/api/debug/breakpoint",
        &tok_hdr,
        Some(&json!({"file": "dbg.cpp", "line": 4, "enabled": true}).to_string()),
    )
    .await;
    assert_eq!(bp.status, 200, "{}", bp.body);

    let start = http_req(
        srv.port,
        "POST",
        "/api/debug/start",
        &tok_hdr,
        Some(&json!({"sourceFile": "dbg.cpp", "stdin": "3\n"}).to_string()),
    )
    .await;
    assert_eq!(start.status, 200, "{}", start.body);

    let mut saw_stopped = false;
    for _ in 0..40 {
        let ev = ws_ev.recv_json().await;
        if ev["type"] == "debug_event" && ev["event"] == "stopped" {
            saw_stopped = true;
            break;
        }
    }
    assert!(saw_stopped, "expected debug_event stopped over /ws/events");

    let st = http_req(srv.port, "GET", "/api/debug/state", &tok_hdr, None)
        .await
        .json();
    assert_eq!(st["status"], "stopped", "{st}");
    assert!(st["stack"].as_array().unwrap().len() >= 2, "{st}");
    assert!(
        st["locals"]
            .as_array()
            .unwrap()
            .iter()
            .any(|l| l["name"] == "sum" && l["value"] == "7"),
        "{st}"
    );

    let eval_ok = http_req(
        srv.port,
        "POST",
        "/api/debug/eval",
        &tok_hdr,
        Some(&json!({"expr": "x + y"}).to_string()),
    )
    .await;
    assert_eq!(eval_ok.status, 200);
    assert_eq!(eval_ok.json()["value"], "7");

    // Injection payloads blocked cleanly while session remains stopped.
    let marker = tmp.path().join("pwn_marker");
    for bad_expr in [
        format!("shell touch {}", marker.display()),
        "1\n-gdb-exit\n".to_string(),
        format!("system(\"touch {}\")", marker.display()),
    ] {
        let bad = http_req(
            srv.port,
            "POST",
            "/api/debug/eval",
            &tok_hdr,
            Some(&json!({"expr": bad_expr}).to_string()),
        )
        .await;
        assert_eq!(
            bad.status, 400,
            "expected 400 for {bad_expr:?}: {}",
            bad.body
        );
        assert!(!marker.exists());
    }
    assert_eq!(
        http_req(srv.port, "GET", "/api/debug/state", &tok_hdr, None)
            .await
            .json()["status"],
        "stopped"
    );

    let cont = http_req(
        srv.port,
        "POST",
        "/api/debug/control",
        &tok_hdr,
        Some(&json!({"action": "continue"}).to_string()),
    )
    .await;
    assert_eq!(cont.status, 200);

    let mut saw_exited = false;
    for _ in 0..40 {
        let ev = ws_ev.recv_json().await;
        if ev["type"] == "debug_event" && ev["event"] == "exited" {
            saw_exited = true;
            break;
        }
    }
    assert!(saw_exited, "expected debug_event exited over /ws/events");

    let stop = http_req(
        srv.port,
        "POST",
        "/api/debug/control",
        &tok_hdr,
        Some(&json!({"action": "stop"}).to_string()),
    )
    .await;
    assert_eq!(stop.status, 200);
    assert_eq!(stop.json()["status"], "idle");
}

#[tokio::test]
async fn initial_workspace_recent_and_partial_settings_merge() {
    let tmp = TempDir::new().unwrap();
    let ws = tmp.path().join("ws");
    let cfg = tmp.path().join("cfg");
    std::fs::create_dir_all(&ws).unwrap();
    let srv = ServerGuard::start(&ws, &cfg);
    let tok_hdr = [("X-CodeNova-Token", srv.token.as_str())];

    let initial_ws = std::fs::canonicalize(&ws).unwrap();
    let get_s = http_req(srv.port, "GET", "/api/settings", &tok_hdr, None).await;
    assert_eq!(get_s.status, 200);
    let recent = get_s.json()["recentWorkspaces"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .map(std::path::PathBuf::from)
        .collect::<Vec<_>>();
    assert!(recent.contains(&initial_ws));

    let p1 = http_req(
        srv.port,
        "PUT",
        "/api/settings",
        &tok_hdr,
        Some(&json!({"fontSize": 18, "cppFlags": ["-DMY_FLAG=1"]}).to_string()),
    )
    .await;
    assert_eq!(p1.status, 200);

    let p2 = http_req(
        srv.port,
        "PUT",
        "/api/settings",
        &tok_hdr,
        Some(&json!({"theme": "light"}).to_string()),
    )
    .await;
    assert_eq!(p2.status, 200);
    let merged = p2.json();
    assert_eq!(merged["theme"], "light");
    assert_eq!(merged["fontSize"], 18);
    assert_eq!(merged["cppFlags"], json!(["-DMY_FLAG=1"]));
    assert!(!merged["recentWorkspaces"].as_array().unwrap().is_empty());

    let bad_shape = http_req(srv.port, "PUT", "/api/settings", &tok_hdr, Some("[]")).await;
    assert_eq!(bad_shape.status, 400);
    let bad_val = http_req(
        srv.port,
        "PUT",
        "/api/settings",
        &tok_hdr,
        Some(&json!({"fontSize": 999}).to_string()),
    )
    .await;
    assert_eq!(bad_val.status, 400);
}
