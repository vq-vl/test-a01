"""Tier 2 E2E Tests: Boundary, corner, negative, and security coverage (F1-F15).

Total: 90 tests (6 per feature, >= 75 required).
All negative/security assertions verify exact HTTP status codes (400/401/403/404/409),
error JSON envelopes, raw Host/Origin/traversal bytes, zero shell interpolation,
zero orphan child processes, and installer exit codes 1-5 with zero extraction on corruption.
"""

from __future__ import annotations

import json
import os
import re
import shutil
import stat
import subprocess
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from typing import Any, Dict, List

import pytest

from conftest import (
    EXPECTED_SETTINGS_KEYS,
    CodeNovaClient,
    CodeNovaServer,
    InstalledApp,
    IsolatedEnv,
    assert_error_envelope,
    assert_no_external_urls,
    build_restricted_path_dir,
    click_activity_button,
    count_matching_child_pids,
    ensure_explorer_open,
    exe_suffix,
    find_free_port,
    find_visible_dialog,
    get_editor_text,
    get_editor_textarea,
    get_installer_path,
    get_status_bar_text,
    get_workbench_theme_luminance,
    is_locator_visible,
    is_loopback_ip,
    measure_overlay_parity,
    open_command_palette,
    open_explorer_file,
    open_quick_open,
    open_settings_modal,
    parse_installer_trailer,
    poll_until,
    run_installer,
    run_palette_command,
    server_bound_addresses,
    set_editor_text,
    switch_bottom_tab,
    wait_pid_dead,
    write_corrupted_installer,
)
from ws_client import WebSocketHandshakeError


def _write_file(ws: Path, rel: str, content: str) -> Path:
    path = ws / rel
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(content, encoding="utf-8")
    return path


def _write_bytes(ws: Path, rel: str, data: bytes) -> Path:
    path = ws / rel
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(data)
    return path


def _build_cpp(api: CodeNovaClient, active_file: str | None = None) -> Dict[str, Any]:
    body: Dict[str, Any] = {}
    if active_file is not None:
        body["activeFile"] = active_file
    resp = api.post("/api/cpp/build", body, timeout=45.0)
    assert resp.status == 200, f"Build HTTP {resp.status}: {resp.text}"
    return resp.json()


def _pty_wait_for(ws, marker: str, timeout: float = 10.0) -> str:
    deadline = time.monotonic() + timeout
    buf: List[str] = []
    while time.monotonic() < deadline:
        rem = deadline - time.monotonic()
        if rem <= 0:
            break
        msg = ws.recv_json(timeout=rem)
        if msg.get("type") == "data":
            buf.append(str(msg.get("data", "")))
            joined = "".join(buf)
            if marker in joined:
                return joined
        elif msg.get("type") == "exit":
            raise AssertionError(f"PTY exited early ({msg}) before {marker!r}; saw {''.join(buf)!r}")
    raise AssertionError(f"Timed out waiting for PTY output {marker!r}; saw {''.join(buf)[-500:]!r}")


def _pty_wait_for_regex(ws, pattern: str, timeout: float = 10.0) -> tuple[str, re.Match[str]]:
    compiled = re.compile(pattern)
    deadline = time.monotonic() + timeout
    buf: List[str] = []
    while time.monotonic() < deadline:
        rem = deadline - time.monotonic()
        if rem <= 0:
            break
        msg = ws.recv_json(timeout=rem)
        if msg.get("type") == "data":
            buf.append(str(msg.get("data", "")))
            joined = "".join(buf)
            m = compiled.search(joined)
            if m:
                return joined, m
        elif msg.get("type") == "exit":
            raise AssertionError(f"PTY exited early ({msg}) before matching {pattern!r}; saw {''.join(buf)!r}")
    raise AssertionError(f"Timed out waiting for PTY regex {pattern!r}; saw {''.join(buf)[-500:]!r}")


def _poll_debug_state(
    api: CodeNovaClient,
    predicate=None,
    *,
    statuses: tuple[str, ...] = ("stopped",),
    timeout: float = 10.0,
    desc: str = "debugger state",
) -> Dict[str, Any]:
    def _check():
        s = api.get("/api/debug/state").json()
        if s.get("status") in statuses and (predicate is None or predicate(s)):
            return s
        return None

    return poll_until(_check, timeout=timeout, desc=desc)


# ===========================================================================
# F1: Workbench Layout & Themes (6 tests)
# ===========================================================================


@pytest.mark.tier2
@pytest.mark.feature("F1")
def test_t2_f01_01_very_small_viewport_640x480_no_crash(ui) -> None:
    page = ui.page
    page.set_viewport_size({"width": 640, "height": 480})
    page.wait_for_timeout(200)
    assert page.locator("body").is_visible()
    page.set_viewport_size({"width": 1280, "height": 800})
    page.wait_for_timeout(200)
    box = page.locator('[aria-label="Activity Bar"], nav').first.bounding_box()
    assert box and box["width"] > 0 and box["height"] > 0
    ui.assert_no_errors()


@pytest.mark.tier2
@pytest.mark.feature("F1")
def test_t2_f01_02_rapid_theme_toggles_and_reload(ui) -> None:
    page = ui.page
    for _ in range(6):
        run_palette_command(page, "Toggle Theme")
        page.wait_for_timeout(80)
    lum_before_reload = get_workbench_theme_luminance(page)
    page.reload(wait_until="domcontentloaded")
    page.locator('[role="status"], [aria-label="Status Bar"], footer').first.wait_for(state="visible", timeout=10000)
    lum_after_reload = get_workbench_theme_luminance(page)
    assert abs(lum_before_reload - lum_after_reload) < 25, (
        f"Theme did not persist cleanly across reload: {lum_before_reload} vs {lum_after_reload}"
    )
    ui.assert_no_errors()


@pytest.mark.tier2
@pytest.mark.feature("F1")
def test_t2_f01_03_zero_external_requests_strict_abort(page_factory, server: CodeNovaServer, workspace: Path) -> None:
    _write_file(workspace, "main.cpp", "int main() { return 0; }\n")
    session = page_factory(server, block_external=True)
    page = session.page
    open_explorer_file(page, "main.cpp")
    click_activity_button(page, "Search")
    open_settings_modal(page)
    page.keyboard.press("Escape")
    run_palette_command(page, "Doctor")
    page.keyboard.press("Escape")
    assert session.external_requests == [], f"External requests attempted and blocked: {session.external_requests!r}"
    session.assert_no_errors()


@pytest.mark.tier2
@pytest.mark.feature("F1")
def test_t2_f01_04_unauthenticated_browser_no_workspace_leak(
    page_factory, server: CodeNovaServer, workspace: Path
) -> None:
    secret_name = "TOP_SECRET_WORKSPACE_FILE_XYZ.cpp"
    _write_file(workspace, secret_name, "// SECRET_BODY_TOKEN_987\n")
    session = page_factory(server, authenticate=False, wait_ready=False)
    page = session.page
    body = page.locator("body").inner_text()
    assert secret_name not in body
    assert "SECRET_BODY_TOKEN_987" not in body
    resp = server.unauth_client().get("/", auth="none", origin=None)
    assert resp.status in (401, 403), f"Expected 401/403 on unauthenticated GET /, got {resp.status}"


@pytest.mark.tier2
@pytest.mark.feature("F1")
def test_t2_f01_05_xss_payload_in_filename_escaped(
    page_factory, server: CodeNovaServer, workspace: Path
) -> None:
    # Filename without '/' containing HTML/script XSS payload.
    xss_name = '"><img src=x onerror=window.__xss=1>.txt'
    _write_file(workspace, xss_name, "safe text xssCheck99\n")
    session = page_factory(server)
    page = session.page
    ensure_explorer_open(page)
    sidebar = page.locator('[aria-label="Sidebar"], [role="complementary"], aside').first
    poll_until(lambda: "onerror" in sidebar.inner_text() or "img" in sidebar.inner_text(), timeout=5.0, desc="XSS filename rendered in Explorer")
    assert page.locator("img[onerror]").count() == 0, "Unescaped img[onerror] element injected in Explorer!"
    assert page.evaluate("() => window.__xss") is None, "XSS payload executed in Explorer!"

    # Search preview check.
    click_activity_button(page, "Search")
    sbox = page.get_by_role("textbox", name=re.compile(r"Search Workspace|Search", re.IGNORECASE)).first
    sbox.fill("xssCheck99")
    sbox.press("Enter")
    poll_until(lambda: "xssCheck99" in sidebar.inner_text(), timeout=5.0, desc="Search preview rendered xssCheck99")
    assert page.locator("img[onerror]").count() == 0, "Unescaped img[onerror] element injected in Search preview!"
    assert page.evaluate("() => window.__xss") is None, "XSS payload executed in Search preview!"
    session.assert_no_errors()


@pytest.mark.tier2
@pytest.mark.feature("F1")
def test_t2_f01_06_svg_brand_no_vscode_artifacts(api: CodeNovaClient) -> None:
    r_index = api.get("/")
    assert r_index.status == 200
    html = r_index.text
    assert_no_external_urls(html, context="/")
    for forbidden in ("vscode-webview", "vscodium", "code-server", "eclipse/theia", "monaco-vscode-api"):
        assert forbidden not in html.lower(), f"Forbidden runtime reference {forbidden!r} in /"

    # Fetch referenced local JS/CSS assets and verify zero external CDN URLs.
    asset_paths = set(re.findall(r"""(?:src|href)=["'](/[^"'?#]+)["']""", html))
    for ap in asset_paths:
        if ap.startswith("/api/") or ap == "/":
            continue
        r = api.get(ap)
        if r.status == 200 and r.header("Content-Type") and any(
            t in r.header("Content-Type").lower() for t in ("javascript", "css", "svg", "html")
        ):
            assert_no_external_urls(r.text, context=ap)
            for forbidden in ("vscode-webview", "vscodium", "code-server"):
                assert forbidden not in r.text.lower(), f"Forbidden reference {forbidden!r} in {ap}"


# ===========================================================================
# F2: File Explorer CRUD & Workspace Management (6 tests)
# ===========================================================================


@pytest.mark.tier2
@pytest.mark.feature("F2")
def test_t2_f02_01_path_traversal_dotdot_blocked(api: CodeNovaClient, workspace: Path) -> None:
    outside = workspace.parent / "outside_secret.txt"
    outside.write_text("DO_NOT_LEAK", encoding="utf-8")

    # Tree / read / delete using both literal and percent-encoded traversal.
    for raw in (
        "/api/fs/tree?path=../",
        "/api/fs/tree?path=%2e%2e%2f",
        "/api/fs/read?path=../outside_secret.txt",
        "/api/fs/read?path=a/../../outside_secret.txt",
        "/api/fs/read?path=%2e%2e%2foutside_secret.txt",
    ):
        r = api.request("GET", raw_path=raw)
        assert_error_envelope(r, (400, 403))
        assert "DO_NOT_LEAK" not in r.text

    for payload in ("../outside_secret.txt", "a/../../outside_secret.txt"):
        r_w = api.put("/api/fs/write", {"path": payload, "content": "pwned"})
        assert_error_envelope(r_w, (400, 403))
        r_c = api.post("/api/fs/create", {"path": payload + ".new", "type": "file", "content": "x"})
        assert_error_envelope(r_c, (400, 403))
        r_rn1 = api.post("/api/fs/rename", {"from": payload, "to": "stolen.txt"})
        assert_error_envelope(r_rn1, (400, 403))
        r_rn2 = api.post("/api/fs/rename", {"from": "innocent.txt", "to": payload})
        assert_error_envelope(r_rn2, (400, 403))

    for raw_del in (
        "/api/fs/delete?path=../outside_secret.txt",
        "/api/fs/delete?path=%2e%2e%2foutside_secret.txt",
    ):
        r_d = api.request("DELETE", raw_path=raw_del)
        assert_error_envelope(r_d, (400, 403))

    assert outside.read_text(encoding="utf-8") == "DO_NOT_LEAK"
    assert not (workspace.parent / "outside_secret.txt.new").exists()


@pytest.mark.tier2
@pytest.mark.feature("F2")
def test_t2_f02_02_absolute_path_and_nul_byte_blocked(api: CodeNovaClient, workspace: Path) -> None:
    for raw in (
        "/api/fs/read?path=/etc/passwd",
        "/api/fs/read?path=main.cpp%00.txt",
    ):
        r = api.request("GET", raw_path=raw)
        assert_error_envelope(r, (400, 403))
        assert "root:" not in r.text

    for bad in ("/etc/passwd", "main.cpp\x00.txt"):
        assert_error_envelope(api.put("/api/fs/write", {"path": bad, "content": "x"}), (400, 403))
        assert_error_envelope(api.post("/api/fs/create", {"path": bad, "type": "file", "content": "x"}), (400, 403))

    r_del = api.request("DELETE", raw_path="/api/fs/delete?path=%2Fetc%2Fpasswd")
    assert_error_envelope(r_del, (400, 403))
    r_del2 = api.request("DELETE", raw_path="/api/fs/delete?path=main.cpp%00.txt")
    assert_error_envelope(r_del2, (400, 403))
    assert not list(workspace.iterdir())


@pytest.mark.tier2
@pytest.mark.feature("F2")
def test_t2_f02_03_symlink_escape_blocked(api: CodeNovaClient, workspace: Path) -> None:
    secret_dir = workspace.parent / "ext_secret_dir"
    secret_dir.mkdir()
    secret_file = secret_dir / "secret.txt"
    secret_file.write_text("SYMLINK_SECRET_DATA", encoding="utf-8")

    (workspace / "link_file.txt").symlink_to(secret_file)
    (workspace / "link_dir").symlink_to(secret_dir)

    assert_error_envelope(api.get("/api/fs/read", query={"path": "link_file.txt"}), (400, 403))
    assert_error_envelope(api.get("/api/fs/read", query={"path": "link_dir/secret.txt"}), (400, 403))
    assert_error_envelope(api.get("/api/fs/tree", query={"path": "link_dir"}), (400, 403))
    assert_error_envelope(api.put("/api/fs/write", {"path": "link_file.txt", "content": "overwrite"}), (400, 403))
    assert_error_envelope(api.post("/api/fs/rename", {"from": "link_file.txt", "to": "moved.txt"}), (400, 403))
    assert_error_envelope(api.delete("/api/fs/delete", query={"path": "link_file.txt"}), (400, 403))
    assert secret_file.read_text(encoding="utf-8") == "SYMLINK_SECRET_DATA"


@pytest.mark.tier2
@pytest.mark.feature("F2")
def test_t2_f02_04_write_mtime_conflict_returns_409(api: CodeNovaClient, workspace: Path) -> None:
    f = _write_file(workspace, "conflict.cpp", "int v = 1;\n")
    r_read = api.get("/api/fs/read", query={"path": "conflict.cpp"})
    assert r_read.status == 200
    mtime_v1 = r_read.json()["mtime"]

    # Out-of-band edit advancing mtime by >= 2s so coarse FS timestamps always differ.
    f.write_text("int v = 2; // external\n", encoding="utf-8")
    st = f.stat()
    os.utime(f, (st.st_atime, st.st_mtime + 3.0))

    r_conflict = api.put("/api/fs/write", {"path": "conflict.cpp", "content": "int v = 3;\n", "expectedMtime": mtime_v1})
    assert_error_envelope(r_conflict, (409,))
    assert f.read_text(encoding="utf-8") == "int v = 2; // external\n"


@pytest.mark.tier2
@pytest.mark.feature("F2")
def test_t2_f02_05_binary_invalid_utf8_and_empty_file(api: CodeNovaClient, workspace: Path) -> None:
    _write_bytes(workspace, "empty.txt", b"")
    r_empty = api.get("/api/fs/read", query={"path": "empty.txt"})
    assert r_empty.status == 200
    d_empty = r_empty.json()
    assert d_empty["content"] == "" and d_empty["size"] == 0

    _write_bytes(workspace, "blob.bin", b"\x00\xff\xfe\x80\x01\x02\x03")
    r_bin = api.get("/api/fs/read", query={"path": "blob.bin"})
    assert_error_envelope(r_bin, (400, 415))


@pytest.mark.tier2
@pytest.mark.feature("F2")
def test_t2_f02_06_missing_target_404_root_delete_and_duplicate_create(api: CodeNovaClient, workspace: Path) -> None:
    assert_error_envelope(api.get("/api/fs/read", query={"path": "nope.cpp"}), (404,))
    assert_error_envelope(api.delete("/api/fs/delete", query={"path": "nope.cpp"}), (404,))

    assert_error_envelope(api.delete("/api/fs/delete", query={"path": "."}), (400, 403))
    assert workspace.is_dir(), "Workspace root directory must survive root delete attempt"

    _write_file(workspace, "exists.cpp", "ORIGINAL")
    r_dup = api.post("/api/fs/create", {"path": "exists.cpp", "type": "file", "content": "CLOBBER"})
    assert_error_envelope(r_dup, (400, 409))
    assert (workspace / "exists.cpp").read_text(encoding="utf-8") == "ORIGINAL"

    _write_file(workspace, "src.cpp", "SRC")
    assert_error_envelope(api.post("/api/fs/rename", {"from": "src.cpp", "to": "exists.cpp"}), (400, 409))
    assert_error_envelope(api.post("/api/fs/rename", {"from": "missing.cpp", "to": "dest.cpp"}), (404,))


# ===========================================================================
# F3: Multi-Tab Overlay Code Editor & Dirty Tracking (6 tests)
# ===========================================================================


@pytest.mark.tier2
@pytest.mark.feature("F3")
def test_t2_f03_01_empty_file_edit_save_cursor(page_factory, server: CodeNovaServer, workspace: Path) -> None:
    _write_file(workspace, "zero.txt", "")
    session = page_factory(server)
    page = session.page
    open_explorer_file(page, "zero.txt")
    poll_until(lambda: "Ln 1, Col 1" in get_status_bar_text(page), timeout=5.0, desc="Ln 1, Col 1 on empty file")

    ta = get_editor_textarea(page)
    ta.click()
    page.keyboard.type("A")
    assert get_editor_text(page) == "A"
    page.keyboard.press("Control+Z")
    poll_until(lambda: get_editor_text(page) == "", timeout=4.0, desc="undo back to empty")
    page.keyboard.press("Control+S")
    page.wait_for_timeout(300)
    assert (workspace / "zero.txt").read_bytes() == b""
    session.assert_no_errors()


@pytest.mark.tier2
@pytest.mark.feature("F3")
def test_t2_f03_02_large_file_5000_lines_metric_parity(page_factory, server: CodeNovaServer, workspace: Path) -> None:
    big = "\n".join(f"int item_{i} = {i};" for i in range(1, 5001)) + "\n"
    _write_file(workspace, "big.cpp", big)
    session = page_factory(server)
    page = session.page
    open_explorer_file(page, "big.cpp")
    get_editor_textarea(page).wait_for(state="visible", timeout=8000)

    scrolled = page.evaluate(
        """() => {
            const ta = document.querySelector('textarea[aria-label*="editor" i]');
            ta.scrollTop = ta.scrollHeight * 0.9;
            ta.dispatchEvent(new Event('scroll', { bubbles: true }));
            return new Promise(resolve => requestAnimationFrame(() => {
                const pre = document.querySelector('pre code')?.parentElement || document.querySelector('pre');
                resolve({ taTop: ta.scrollTop, preTop: pre.scrollTop, maxH: ta.scrollHeight });
            }));
        }"""
    )
    assert scrolled["maxH"] > 10000
    assert abs(scrolled["taTop"] - scrolled["preTop"]) <= 1.0, f"5000-line scroll desync: {scrolled}"
    session.assert_no_errors()


@pytest.mark.tier2
@pytest.mark.feature("F3")
def test_t2_f03_03_multibyte_vietnamese_and_emoji_roundtrip(page_factory, server: CodeNovaServer, workspace: Path) -> None:
    sample = "// tiếng Việt: ăâêôơưđ ĂÂÊÔƠƯĐ\n// Rocket 🚀🔥\nconst char* msg = \"xin chào\";\n"
    _write_file(workspace, "unicode.cpp", sample)
    session = page_factory(server)
    page = session.page
    open_explorer_file(page, "unicode.cpp")
    assert get_editor_text(page) == sample
    page.keyboard.press("Control+S")
    page.wait_for_timeout(300)
    assert (workspace / "unicode.cpp").read_bytes() == sample.encode("utf-8")
    session.assert_no_errors()


@pytest.mark.tier2
@pytest.mark.feature("F3")
def test_t2_f03_04_close_dirty_tab_confirm_cancel_vs_discard(page_factory, server: CodeNovaServer, workspace: Path) -> None:
    _write_file(workspace, "dirty.cpp", "ORIGINAL_LINE\n")
    session = page_factory(server)
    page = session.page
    open_explorer_file(page, "dirty.cpp")
    set_editor_text(page, "UNSAVED_EDIT\n")

    close_btn = page.get_by_role("button", name=re.compile(r"Close dirty\.cpp", re.IGNORECASE))
    if is_locator_visible(close_btn, timeout=800):
        close_btn.first.click()
    else:
        page.keyboard.press("Control+W")
    dlg = find_visible_dialog(page, r"unsaved|discard|confirm")
    dlg.wait_for(state="visible", timeout=5000)
    dlg.get_by_role("button", name=re.compile(r"Cancel", re.IGNORECASE)).first.click()
    assert "UNSAVED_EDIT" in get_editor_text(page)

    if is_locator_visible(close_btn, timeout=800):
        close_btn.first.click()
    else:
        page.keyboard.press("Control+W")
    dlg2 = find_visible_dialog(page, r"unsaved|discard|confirm")
    dlg2.wait_for(state="visible", timeout=5000)
    dlg2.get_by_role("button", name=re.compile(r"Discard|Don't Save|Close without saving", re.IGNORECASE)).first.click()
    poll_until(lambda: page.get_by_role("tab", name=re.compile(r"dirty\.cpp")).count() == 0, timeout=4.0, desc="tab discarded")
    assert (workspace / "dirty.cpp").read_text(encoding="utf-8") == "ORIGINAL_LINE\n"
    session.assert_no_errors()


@pytest.mark.tier2
@pytest.mark.feature("F3")
def test_t2_f03_05_undo_redo_empty_stack_boundary(page_factory, server: CodeNovaServer, workspace: Path) -> None:
    _write_file(workspace, "clean.cpp", "int clean = 1;\n")
    session = page_factory(server)
    page = session.page
    open_explorer_file(page, "clean.cpp")
    get_editor_textarea(page).click()
    for _ in range(5):
        page.keyboard.press("Control+Z")
    for _ in range(5):
        page.keyboard.press("Control+Y")
    assert get_editor_text(page) == "int clean = 1;\n"
    tab = page.get_by_role("tab", name=re.compile(r"clean\.cpp")).first
    assert tab.get_attribute("data-dirty") != "true"
    session.assert_no_errors()


@pytest.mark.tier2
@pytest.mark.feature("F3")
def test_t2_f03_06_no_trailing_newline_and_crlf_handling(
    page_factory, server: CodeNovaServer, workspace: Path
) -> None:
    _write_bytes(workspace, "nonl.cpp", b"int a = 1;\nint b = 2;")
    _write_bytes(workspace, "crlf.cpp", b"int a = 1;\r\nint b = 2;\r\nint c = 3;\r\n")
    session = page_factory(server)
    page = session.page

    open_explorer_file(page, "nonl.cpp")
    assert get_editor_text(page).splitlines() == ["int a = 1;", "int b = 2;"]
    assert not measure_overlay_parity(page)["diffs"]

    open_explorer_file(page, "crlf.cpp")
    page.locator('[role="tab"][aria-selected="true"]').filter(has_text=re.compile(r"crlf\.cpp")).first.wait_for(
        state="visible", timeout=5000
    )
    poll_until(lambda: "int c = 3;" in get_editor_text(page), timeout=5.0, desc="crlf.cpp loaded")
    lines = get_editor_text(page).splitlines()
    assert lines == ["int a = 1;", "int b = 2;", "int c = 3;"], f"Unexpected CRLF lines: {lines}"
    page.keyboard.press("Control+S")
    page.wait_for_timeout(300)
    saved_lines = (workspace / "crlf.cpp").read_text(encoding="utf-8").splitlines()
    assert saved_lines == ["int a = 1;", "int b = 2;", "int c = 3;"]
    session.assert_no_errors()


# ===========================================================================
# F4: Find/Replace, Go-to-Line & Workspace Search (6 tests)
# ===========================================================================


@pytest.mark.tier2
@pytest.mark.feature("F4")
def test_t2_f04_01_invalid_regex_returns_400(api: CodeNovaClient, workspace: Path) -> None:
    _write_file(workspace, "a.cpp", "hello\n")
    resp = api.get("/api/fs/search", query={"q": "[unclosed", "regex": 1})
    assert_error_envelope(resp, (400,))


@pytest.mark.tier2
@pytest.mark.feature("F4")
def test_t2_f04_02_empty_query_boundary(api: CodeNovaClient, workspace: Path) -> None:
    _write_file(workspace, "a.cpp", "hello world\n")
    resp = api.get("/api/fs/search", query={"q": ""})
    assert resp.status in (200, 400), f"Unexpected status {resp.status} for empty search: {resp.text}"
    if resp.status == 200:
        assert resp.json().get("matches") == []
    else:
        assert_error_envelope(resp, (400,))


@pytest.mark.tier2
@pytest.mark.feature("F4")
def test_t2_f04_03_max_results_cap_enforced(api: CodeNovaClient, workspace: Path) -> None:
    _write_file(workspace, "many.cpp", "\n".join(f"// HIT_LINE_{i}" for i in range(40)) + "\n")
    resp = api.get("/api/fs/search", query={"q": "HIT_LINE", "maxResults": 5})
    assert resp.status == 200
    matches = resp.json()["matches"]
    assert 1 <= len(matches) <= 5, f"maxResults=5 not enforced: got {len(matches)}"


@pytest.mark.tier2
@pytest.mark.feature("F4")
def test_t2_f04_04_search_skips_binary_and_git(api: CodeNovaClient, workspace: Path) -> None:
    _write_file(workspace, ".git/hidden.txt", "SKIP_ME_TOKEN\n")
    _write_bytes(workspace, "bin.dat", b"SKIP_ME_TOKEN\x00\xff\xfe\x01")
    _write_file(workspace, "visible.cpp", "// SKIP_ME_TOKEN\n")

    resp = api.get("/api/fs/search", query={"q": "SKIP_ME_TOKEN"})
    assert resp.status == 200
    paths = [m["path"] for m in resp.json()["matches"]]
    assert paths == ["visible.cpp"], f"Expected only visible.cpp, got {paths}"


@pytest.mark.tier2
@pytest.mark.feature("F4")
def test_t2_f04_05_regex_backtracking_catastrophic_bounded(api: CodeNovaClient, workspace: Path) -> None:
    _write_file(workspace, "redos.txt", "a" * 400 + "c\n")
    t0 = time.monotonic()
    resp = api.get("/api/fs/search", query={"q": "(a+)+b", "regex": 1}, timeout=6.0)
    elapsed = time.monotonic() - t0
    assert elapsed <= 5.0, f"Regex search hung for {elapsed:.2f}s"
    assert resp.status in (200, 400)
    if resp.status == 200:
        assert resp.json().get("matches") == []


@pytest.mark.tier2
@pytest.mark.feature("F4")
def test_t2_f04_06_ui_goto_line_out_of_bounds(page_factory, server: CodeNovaServer, workspace: Path) -> None:
    _write_file(workspace, "twenty.cpp", "\n".join(f"int line_{i} = {i};" for i in range(1, 21)) + "\n")
    session = page_factory(server)
    page = session.page
    open_explorer_file(page, "twenty.cpp")
    page.locator('[role="tab"][aria-selected="true"]').filter(has_text=re.compile(r"twenty\.cpp")).first.wait_for(
        state="visible", timeout=5000
    )
    get_editor_textarea(page).wait_for(state="visible", timeout=5000)

    for bad_input in ("0", "-5", "999999", "abc"):
        page.keyboard.press("Control+G")
        dlg = find_visible_dialog(page, r"go to line")
        dlg.wait_for(state="visible", timeout=4000)
        page.keyboard.type(bad_input)
        page.keyboard.press("Enter")
        page.keyboard.press("Escape")
        sb = get_status_bar_text(page)
        assert "NaN" not in sb and "Ln 0" not in sb, f"Invalid cursor state after goto {bad_input!r}: {sb!r}"
        m_ln = re.search(r"Ln\s+(\d+)", sb)
        assert m_ln is not None and 1 <= int(m_ln.group(1)) <= 20, f"Cursor out of bounds [1..20] after goto {bad_input!r}: {sb!r}"
    session.assert_no_errors()


# ===========================================================================
# F5: Command Palette, Quick Open & Shortcuts (6 tests)
# ===========================================================================


@pytest.mark.tier2
@pytest.mark.feature("F5")
def test_t2_f05_01_command_palette_no_match_empty_state(ui) -> None:
    page = ui.page
    dlg = open_command_palette(page)
    page.keyboard.type("zzz_nonexistent_cmd_999")
    page.wait_for_timeout(150)
    assert re.search(r"no\s*(matching|results|commands)|0\s*results", dlg.inner_text(), re.IGNORECASE) or page.get_by_role("option").count() == 0
    page.keyboard.press("Enter")
    page.keyboard.press("Escape")
    ui.assert_no_errors()


@pytest.mark.tier2
@pytest.mark.feature("F5")
def test_t2_f05_02_quick_open_special_regex_chars(ui) -> None:
    page = ui.page
    open_quick_open(page)
    page.keyboard.type(".*+?[]()")
    page.wait_for_timeout(150)
    page.keyboard.press("Escape")
    ui.assert_no_errors()


@pytest.mark.tier2
@pytest.mark.feature("F5")
def test_t2_f05_03_quick_open_in_empty_workspace(page_factory, server: CodeNovaServer, workspace: Path) -> None:
    assert not list(workspace.iterdir())
    session = page_factory(server)
    page = session.page
    open_quick_open(page)
    page.wait_for_timeout(200)
    assert page.get_by_role("option").count() == 0
    page.keyboard.press("Escape")
    session.assert_no_errors()


@pytest.mark.tier2
@pytest.mark.feature("F5")
def test_t2_f05_04_escape_closes_nested_overlay_and_restores_focus(ui) -> None:
    page = ui.page
    open_command_palette(page)
    page.keyboard.press("Escape")
    poll_until(
        lambda: page.locator("role=dialog >> visible=true").count() == 0,
        timeout=3.0,
        desc="palette closed on Escape",
    )
    open_quick_open(page)
    page.keyboard.press("Escape")
    poll_until(
        lambda: page.locator("role=dialog >> visible=true").count() == 0,
        timeout=3.0,
        desc="quick open closed on Escape",
    )
    open_settings_modal(page)
    page.keyboard.press("Escape")
    page.keyboard.press("Escape")
    poll_until(
        lambda: page.locator("role=dialog >> visible=true").count() == 0,
        timeout=3.0,
        desc="settings closed on Escape",
    )
    ui.assert_no_errors()


@pytest.mark.tier2
@pytest.mark.feature("F5")
def test_t2_f05_05_repeated_palette_shortcuts_no_duplicate_dialogs(ui) -> None:
    page = ui.page
    for _ in range(3):
        page.keyboard.press("Control+Shift+P")
    page.keyboard.press("Control+P")
    page.wait_for_timeout(200)
    visible_dialogs = page.locator("role=dialog >> visible=true").count()
    assert visible_dialogs <= 1, f"Duplicate visible dialogs stacked: {visible_dialogs}"
    page.keyboard.press("Escape")
    ui.assert_no_errors()


@pytest.mark.tier2
@pytest.mark.feature("F5")
def test_t2_f05_06_shortcuts_do_not_hijack_modal_inputs(ui) -> None:
    page = ui.page
    sidebar = page.locator('[aria-label="Sidebar"], [role="complementary"], aside').first
    was_vis = sidebar.is_visible()
    click_activity_button(page, "Search")
    sbox = page.get_by_role("textbox", name=re.compile(r"Search Workspace|Search", re.IGNORECASE)).first
    sbox.click()
    sbox.type("f b / test")
    assert sbox.input_value() == "f b / test"
    assert sidebar.is_visible() == was_vis
    ui.assert_no_errors()


# ===========================================================================
# F6: Integrated Real PTY Terminal (6 tests)
# ===========================================================================


@pytest.mark.tier2
@pytest.mark.feature("F6")
def test_t2_f06_01_ws_terminal_auth_host_origin_rejected(server: CodeNovaServer) -> None:
    unauth = server.unauth_client()
    with pytest.raises(WebSocketHandshakeError) as e1:
        unauth.ws_connect("/ws/terminal?id=1", use_cookie=False)
    assert e1.value.status_code in (401, 403)

    with pytest.raises(WebSocketHandshakeError) as e2:
        unauth.ws_connect("/ws/terminal?id=1", use_cookie=False, token_query="invalid_token_xyz")
    assert e2.value.status_code in (401, 403)

    authed = server.client(use_session_cookie=True)
    with pytest.raises(WebSocketHandshakeError) as e3:
        authed.ws_connect("/ws/terminal?id=1", origin="https://evil.example")
    assert e3.value.status_code == 403

    with pytest.raises(WebSocketHandshakeError) as e4:
        authed.ws_connect("/ws/terminal?id=1", host="evil.example:1234")
    assert e4.value.status_code == 403


@pytest.mark.tier2
@pytest.mark.feature("F6")
def test_t2_f06_02_ws_terminal_extreme_resize_values(api: CodeNovaClient) -> None:
    with api.ws_connect("/ws/terminal?id=21") as ws:
        for cols, rows in ((0, 0), (-10, -5), (9999, 9999)):
            ws.send_json({"type": "resize", "cols": cols, "rows": rows})
        ws.send_json({"type": "data", "data": 'echo STILL_ALIVE""_21\r'})
        _pty_wait_for(ws, "STILL_ALIVE_21", timeout=8.0)


@pytest.mark.tier2
@pytest.mark.feature("F6")
def test_t2_f06_03_ws_terminal_malformed_json_and_unknown_type(api: CodeNovaClient) -> None:
    with api.ws_connect("/ws/terminal?id=22") as ws:
        ws.send_text("{broken")
        ws.send_json({"type": "unknown_op", "x": 1})
        ws.send_json({"type": "data", "data": 'echo RECOVERED""_22\r'})
        _pty_wait_for(ws, "RECOVERED_22", timeout=8.0)


@pytest.mark.tier2
@pytest.mark.feature("F6")
def test_t2_f06_04_ws_terminal_utf8_vietnamese_roundtrip(api: CodeNovaClient) -> None:
    phrase = "Xin chào CodeNova đăâêôơư"
    with api.ws_connect("/ws/terminal?id=23") as ws:
        ws.send_json({"type": "data", "data": 'echo "Xin chào ""CodeNova đăâêôơư"\r'})
        out = _pty_wait_for(ws, phrase, timeout=8.0)
        assert phrase in out


@pytest.mark.tier2
@pytest.mark.feature("F6")
def test_t2_f06_05_ws_terminal_disconnect_reaps_child_process(api: CodeNovaClient) -> None:
    ws = api.ws_connect("/ws/terminal?id=24")
    ws.send_json({"type": "data", "data": 'sleep 120 & echo "BG_P""ID=$!"\r'})
    out, m = _pty_wait_for_regex(ws, r"BG_PID=(\d+)\r?\n", timeout=8.0)
    assert m, f"Could not extract BG_PID from {out!r}"
    bg_pid = int(m.group(1))
    ws.send_json({"type": "data", "data": 'echo "SHELL_P""ID=$$"\r'})
    out2, ms = _pty_wait_for_regex(ws, r"SHELL_PID=(\d+)\r?\n", timeout=8.0)
    assert ms, f"Could not extract SHELL_PID from {out2!r}"
    shell_pid = int(ms.group(1))
    # Drop raw TCP socket without WS Close handshake.
    ws.abrupt_close()
    assert wait_pid_dead(shell_pid, timeout=6.0), f"Orphan PTY shell PID {shell_pid} lingered after disconnect"
    assert wait_pid_dead(bg_pid, timeout=6.0), f"Orphan PTY child PID {bg_pid} lingered after disconnect"


@pytest.mark.tier2
@pytest.mark.feature("F6")
def test_t2_f06_06_ws_terminal_high_output_burst(api: CodeNovaClient) -> None:
    with api.ws_connect("/ws/terminal?id=25") as ws:
        ws.send_json({"type": "data", "data": "seq 1 3000\r"})
        out, _ = _pty_wait_for_regex(ws, r"(?:\r|\n)3000\r?\n", timeout=15.0)
        assert len(out) >= 10000, f"Truncated burst output: got {len(out)} bytes"
        ws.send_json({"type": "data", "data": 'echo BURST""_DONE\r'})
        _pty_wait_for(ws, "BURST_DONE", timeout=6.0)


# ===========================================================================
# F7: Settings & Persistence (6 tests)
# ===========================================================================


@pytest.mark.tier2
@pytest.mark.feature("F7")
def test_t2_f07_01_corrupt_settings_json_startup_recovery(
    server_factory, workspace: Path, config_dir: Path
) -> None:
    (config_dir / "settings.json").write_text("{corrupt json", encoding="utf-8")
    srv = server_factory(ws=workspace, cfg=config_dir)
    assert srv.unauth_client().get("/api/health", auth="none").status == 200
    r = srv.client().get("/api/settings")
    assert r.status == 200
    defaults = r.json()
    for k in EXPECTED_SETTINGS_KEYS:
        assert k in defaults


@pytest.mark.tier2
@pytest.mark.feature("F7")
def test_t2_f07_02_invalid_settings_values_rejected_or_bounded(api: CodeNovaClient) -> None:
    api.put("/api/settings", {"fontSize": 14, "tabSize": 4, "theme": "dark"})
    for bad in (
        {"fontSize": -10},
        {"fontSize": 999},
        {"tabSize": 0},
        {"tabSize": "four"},
        {"theme": "nonexistent_theme_xyz"},
    ):
        r = api.put("/api/settings", bad)
        assert_error_envelope(r, (400,))
    cur = api.get("/api/settings").json()
    assert cur["fontSize"] == 14 and cur["tabSize"] == 4 and cur["theme"] == "dark"


@pytest.mark.tier2
@pytest.mark.feature("F7")
def test_t2_f07_03_missing_settings_file_returns_defaults(api: CodeNovaClient, config_dir: Path) -> None:
    sf = config_dir / "settings.json"
    if sf.exists():
        sf.unlink()
    r = api.get("/api/settings")
    assert r.status == 200
    data = r.json()
    for k in EXPECTED_SETTINGS_KEYS:
        assert k in data


@pytest.mark.tier2
@pytest.mark.feature("F7")
def test_t2_f07_04_compiler_setting_shell_metacharacters_no_exec(
    api: CodeNovaClient, workspace: Path, tmp_path: Path
) -> None:
    marker = tmp_path / "pwn_settings_compiler"
    _write_file(workspace, "main.cpp", "int main() { return 0; }\n")
    api.put("/api/settings", {"compiler": f"g++;touch {marker}"})
    r = api.post("/api/cpp/build", {"activeFile": "main.cpp"}, timeout=20.0)
    assert r.status in (200, 400, 404), f"Unexpected status {r.status}: {r.text}"
    if r.status == 200:
        assert r.json().get("success") is False, f"Expected build failure for injected compiler string: {r.json()}"
    assert not marker.exists(), "Shell injection occurred via settings.compiler!"


@pytest.mark.tier2
@pytest.mark.feature("F7")
def test_t2_f07_05_wrong_json_body_type_returns_400(api: CodeNovaClient, config_dir: Path) -> None:
    api.put("/api/settings", {"fontSize": 15})
    r1 = api.request("PUT", "/api/settings", raw_body=b"not json", headers={"Content-Type": "application/json"})
    assert r1.status in (400, 415, 422)
    r2 = api.put("/api/settings", [1, 2, 3])
    assert r2.status in (400, 422)
    assert json.loads((config_dir / "settings.json").read_text(encoding="utf-8"))["fontSize"] == 15


@pytest.mark.tier2
@pytest.mark.feature("F7")
def test_t2_f07_06_rapid_sequential_puts_atomic_valid_json(api: CodeNovaClient, config_dir: Path) -> None:
    def _send(size: int) -> int:
        return api.put("/api/settings", {"fontSize": size}).status

    with ThreadPoolExecutor(max_workers=4) as pool:
        statuses = list(pool.map(_send, [12, 13, 14, 15, 16, 17, 18, 19, 20, 21]))
    assert all(s == 200 for s in statuses), f"Non-200 status during rapid settings PUTs: {statuses}"
    parsed = json.loads((config_dir / "settings.json").read_text(encoding="utf-8"))
    assert 12 <= parsed["fontSize"] <= 21


# ===========================================================================
# F8: C++20/23 & Multi-Language Syntax Highlighting (6 tests)
# ===========================================================================


@pytest.mark.tier2
@pytest.mark.feature("F8")
def test_t2_f08_01_unterminated_block_comment_and_raw_string(
    page_factory, server: CodeNovaServer, workspace: Path
) -> None:
    _write_file(workspace, "unterm.cpp", "int a = 1;\n/* unclosed comment\nauto s = R\"tag(still open\n")
    session = page_factory(server)
    page = session.page
    open_explorer_file(page, "unterm.cpp")
    page.wait_for_timeout(300)
    assert "unclosed comment" in get_editor_text(page)
    session.assert_no_errors()


@pytest.mark.tier2
@pytest.mark.feature("F8")
def test_t2_f08_02_cpp_preprocessor_continuations_and_escaped_quotes(
    page_factory, server: CodeNovaServer, workspace: Path
) -> None:
    code = (
        "#define FOO(x) \\\n"
        "  bar(x)\n"
        "char q1 = '\\'';\n"
        "char q2 = '\\\\';\n"
        "const char* s = \"a\\\"b\\\\\";\n"
    )
    _write_file(workspace, "esc.cpp", code)
    session = page_factory(server)
    page = session.page
    open_explorer_file(page, "esc.cpp")
    parity = measure_overlay_parity(page)
    assert parity["ok"] and not parity["diffs"]
    session.assert_no_errors()


@pytest.mark.tier2
@pytest.mark.feature("F8")
def test_t2_f08_03_cpp23_numeric_literals_and_digit_separators(
    page_factory, server: CodeNovaServer, workspace: Path
) -> None:
    code = (
        "auto a = 0xDEAD'BEEF;\n"
        "auto b = 0b1010'0101;\n"
        "auto c = 1'000'000ULL;\n"
        "auto d = 3.14e-5f;\n"
        "auto e = 0x1.fp3;\n"
    )
    _write_file(workspace, "nums.cpp", code)
    session = page_factory(server)
    page = session.page
    open_explorer_file(page, "nums.cpp")
    text = page.locator("pre code, pre").first.inner_text()
    assert "DEAD'BEEF" in text and "1'000'000ULL" in text, f"Missing numeric literals in rendered text: {text!r}"
    assert page.locator("pre code span").count() >= 2, "Expected highlighted <span> tokens for numeric literals"
    assert not measure_overlay_parity(page)["diffs"]
    session.assert_no_errors()


@pytest.mark.tier2
@pytest.mark.feature("F8")
def test_t2_f08_04_unknown_and_no_extension_plaintext_fallback(
    api: CodeNovaClient, page_factory, server: CodeNovaServer, workspace: Path
) -> None:
    _write_file(workspace, "NOTES", "plain file without ext\n")
    _write_file(workspace, "data.unknownext", "unknown extension content\n")
    for rel in ("NOTES", "data.unknownext"):
        r = api.get("/api/fs/read", query={"path": rel})
        assert r.status == 200
        lang = str(r.json().get("language", "")).lower()
        assert lang in ("plaintext", "text", "plain", ""), f"Unexpected fallback language: {lang!r}"
    session = page_factory(server)
    open_explorer_file(session.page, "NOTES")
    open_explorer_file(session.page, "data.unknownext")
    session.assert_no_errors()


@pytest.mark.tier2
@pytest.mark.feature("F8")
def test_t2_f08_05_xss_html_js_source_never_executed(
    page_factory, server: CodeNovaServer, workspace: Path
) -> None:
    payload = '<script>window.__hl_xss=1;</script><img src=x onerror="window.__hl_xss=2">\n'
    _write_file(workspace, "xss.html", payload)
    session = page_factory(server)
    page = session.page
    open_explorer_file(page, "xss.html")
    page.wait_for_timeout(300)
    assert page.evaluate("() => window.__hl_xss") is None, "HTML highlighter executed script payload!"
    assert "<script>window.__hl_xss=1;</script>" in get_editor_text(page)
    session.assert_no_errors()


@pytest.mark.tier2
@pytest.mark.feature("F8")
def test_t2_f08_06_long_single_line_no_ui_freeze(
    page_factory, server: CodeNovaServer, workspace: Path
) -> None:
    _write_file(workspace, "minified.js", "const x=" + "+".join(["1"] * 5000) + ";\n")
    session = page_factory(server)
    page = session.page
    t0 = time.monotonic()
    open_explorer_file(page, "minified.js")
    get_editor_textarea(page).wait_for(state="visible", timeout=5000)
    elapsed = time.monotonic() - t0
    assert elapsed <= 5.0, f"10k-char line took {elapsed:.2f}s to render"
    assert len(get_editor_text(page)) >= 10000
    session.assert_no_errors()


# ===========================================================================
# F9: C++ Toolchain Doctor, codenova.json & Project Templates (6 tests)
# ===========================================================================


@pytest.mark.tier2
@pytest.mark.feature("F9")
def test_t2_f09_01_malformed_codenova_json_handled_cleanly(api: CodeNovaClient, workspace: Path) -> None:
    _write_file(workspace, "codenova.json", "{bad json")
    _write_file(workspace, "main.cpp", "int main() { return 0; }\n")
    r_cfg = api.get("/api/cpp/config")
    assert r_cfg.status in (200, 400), f"Malformed codenova.json returned {r_cfg.status}: {r_cfg.text}"
    if r_cfg.status == 400:
        assert_error_envelope(r_cfg, (400,))
    r_build = api.post("/api/cpp/build", {"activeFile": "main.cpp"})
    assert r_build.status in (200, 400), f"Build panicked on bad codenova.json: {r_build.status} {r_build.text}"


@pytest.mark.tier2
@pytest.mark.feature("F9")
def test_t2_f09_02_cpp_config_path_traversal_rejected(api: CodeNovaClient, workspace: Path) -> None:
    base = {
        "version": 1,
        "language": "cpp",
        "compiler": "auto",
        "std": "c++20",
        "flags": [],
        "includeDirs": ["include"],
        "sources": ["auto"],
        "links": [],
        "output": f".codenova/build/app{exe_suffix()}",
        "args": [],
        "cwd": ".",
    }
    for bad_patch in (
        {"output": "../../escape"},
        {"cwd": "/etc"},
        {"includeDirs": ["../../include"]},
    ):
        cfg = dict(base, **bad_patch)
        r = api.put("/api/cpp/config", cfg)
        assert_error_envelope(r, (400, 403))
    assert not (workspace.parent / "escape").exists()


@pytest.mark.tier2
@pytest.mark.feature("F9")
def test_t2_f09_03_new_cpp_invalid_template_rejected(api: CodeNovaClient, tmp_path: Path) -> None:
    parent = tmp_path / "p"
    parent.mkdir()
    for bad_tpl in ("nonexistent", ""):
        r = api.post("/api/workspace/new-cpp", {"parentDir": str(parent), "name": "proj", "template": bad_tpl})
        assert_error_envelope(r, (400,))
    assert not (parent / "proj").exists()


@pytest.mark.tier2
@pytest.mark.feature("F9")
def test_t2_f09_04_new_cpp_traversal_and_existing_dir_rejected(api: CodeNovaClient, tmp_path: Path) -> None:
    parent = tmp_path / "base"
    parent.mkdir()
    existing = parent / "already"
    existing.mkdir()
    (existing / "keep.txt").write_text("KEEP", encoding="utf-8")

    for bad_name in ("../evil", "a/../../evil"):
        r = api.post("/api/workspace/new-cpp", {"parentDir": str(parent), "name": bad_name, "template": "hello"})
        assert_error_envelope(r, (400, 403))
    assert not (tmp_path / "evil").exists()

    r_ex = api.post("/api/workspace/new-cpp", {"parentDir": str(parent), "name": "already", "template": "hello"})
    assert_error_envelope(r_ex, (400, 409))
    assert (existing / "keep.txt").read_text(encoding="utf-8") == "KEEP"


@pytest.mark.tier2
@pytest.mark.feature("F9")
def test_t2_f09_05_new_cpp_shell_metachar_name_safe(api: CodeNovaClient, tmp_path: Path) -> None:
    parent = tmp_path / "meta"
    parent.mkdir()
    marker = tmp_path / "pwn_new_cpp"
    r = api.post(
        "/api/workspace/new-cpp",
        {"parentDir": str(parent), "name": f"proj;touch {marker}", "template": "hello"},
    )
    assert r.status in (200, 201, 400, 403)
    assert not marker.exists(), "Shell injection occurred via new-cpp name!"


@pytest.mark.tier2
@pytest.mark.feature("F9")
def test_t2_f09_06_doctor_missing_compiler_restricted_path(
    installed_app: InstalledApp, server_factory, workspace: Path, config_dir: Path, tmp_path: Path
) -> None:
    empty_bin = tmp_path / "empty_bin"
    build_restricted_path_dir(empty_bin, include_only=("sh", "bash", "env", "true", "false"))
    env = installed_app.env.make_env(path_override=str(empty_bin))

    r_cli = subprocess.run([str(installed_app.binary), "--doctor"], env=env, text=True, capture_output=True, timeout=20)
    assert r_cli.returncode == 0, r_cli.stderr

    srv = server_factory(ws=workspace, cfg=config_dir, env=env)
    doc = srv.client().get("/api/doctor").json()
    assert doc["status"] == "missing_compiler", f"Expected missing_compiler, got {doc}"
    assert doc["compilers"] == []


# ===========================================================================
# F10: C++ Build, Run, Stdin/Args & Stop Control (6 tests)
# ===========================================================================


@pytest.mark.tier2
@pytest.mark.feature("F10")
def test_t2_f10_01_syntax_error_build_fails_cleanly(api: CodeNovaClient, workspace: Path) -> None:
    _write_file(workspace, "bad.cpp", "int main() { return ; }\n")
    build = _build_cpp(api, "bad.cpp")
    assert build["success"] is False and build["exitCode"] != 0
    assert any(d.get("severity") == "error" for d in build["diagnostics"])


@pytest.mark.tier2
@pytest.mark.feature("F10")
def test_t2_f10_02_infinite_loop_timeout_and_killpg_reaps_subchild(api: CodeNovaClient, workspace: Path) -> None:
    _write_file(
        workspace,
        "fork_loop.cpp",
        (
            "#include <iostream>\n#include <unistd.h>\n"
            "int main() {\n"
            "  pid_t child = fork();\n"
            "  if (child == 0) { execl(\"/bin/sleep\", \"sleep\", \"60\", nullptr); _exit(1); }\n"
            "  std::cout << \"CHILD_PID=\" << child << std::endl;\n"
            "  while (true) { sleep(1); }\n"
            "}\n"
        ),
    )
    build = _build_cpp(api, "fork_loop.cpp")
    assert build["success"] is True, build
    t0 = time.monotonic()
    r = api.post(
        "/api/cpp/run",
        {"binaryPath": build["binaryPath"], "sync": True, "timeoutMs": 1500},
        timeout=15.0,
    )
    elapsed = time.monotonic() - t0
    assert r.status == 200
    data = r.json()
    assert data["timedOut"] is True, f"Expected timedOut=True, got {data}"
    assert elapsed <= 6.0, f"Timeout kill took too long: {elapsed:.2f}s"
    m = re.search(r"CHILD_PID=(\d+)", data.get("stdout", ""))
    assert m, f"Expected CHILD_PID in stdout: {data}"
    child_pid = int(m.group(1))
    assert wait_pid_dead(child_pid, timeout=3.0), f"killpg failed to reap forked child PID {child_pid}!"


@pytest.mark.tier2
@pytest.mark.feature("F10")
def test_t2_f10_03_shell_metacharacters_in_filename_and_args_safe(
    api: CodeNovaClient, workspace: Path, tmp_path: Path
) -> None:
    m1 = tmp_path / "m1"
    m2 = tmp_path / "m2"
    m3 = tmp_path / "m3"
    m4 = tmp_path / "m4"
    fname = f"a;touch {m1.name}.cpp"
    _write_file(
        workspace,
        fname,
        "#include <iostream>\nint main(int argc,char** argv){for(int i=1;i<argc;++i)std::cout<<argv[i]<<'\\n';return 0;}\n",
    )
    build = _build_cpp(api, fname)
    assert build["success"] is True, build
    args = [f"$(touch {m2})", f";touch {m3}", f"`touch {m4}`"]
    run = api.post("/api/cpp/run", {"binaryPath": build["binaryPath"], "args": args, "sync": True, "timeoutMs": 5000}).json()
    assert run["exitCode"] == 0
    for a in args:
        assert a in run["stdout"], f"Literal arg {a!r} missing from stdout: {run['stdout']!r}"
    for m in (workspace / f"{m1.name}.cpp", workspace / m1.name, m1, m2, m3, m4):
        assert not m.exists(), f"Shell injection marker created: {m}"


@pytest.mark.tier2
@pytest.mark.feature("F10")
def test_t2_f10_04_run_binary_path_traversal_rejected(api: CodeNovaClient) -> None:
    for bad in ("/bin/echo", "../../../../bin/ls"):
        r = api.post("/api/cpp/run", {"binaryPath": bad, "args": ["pwn"], "sync": True})
        assert_error_envelope(r, (400, 403))


@pytest.mark.tier2
@pytest.mark.feature("F10")
def test_t2_f10_05_run_and_build_missing_target_errors(api: CodeNovaClient) -> None:
    assert_error_envelope(api.post("/api/cpp/build", {"activeFile": "missing.cpp"}), (400, 404))
    assert_error_envelope(api.post("/api/cpp/run", {"binaryPath": "nonexistent_bin", "sync": True}), (400, 404))


@pytest.mark.tier2
@pytest.mark.feature("F10")
def test_t2_f10_06_stop_unknown_job_id_idempotent(api: CodeNovaClient) -> None:
    r = api.post("/api/cpp/stop", {"jobId": "no-such-job-999"})
    assert r.status == 200
    assert r.json() == {"ok": True, "stopped": 0}


# ===========================================================================
# F11: Compiler Diagnostics, Problems Panel, Format & Symbol Outline (6 tests)
# ===========================================================================


@pytest.mark.tier2
@pytest.mark.feature("F11")
def test_t2_f11_01_template_error_chain_and_nocol_diagnostic(api: CodeNovaClient, workspace: Path) -> None:
    _write_file(
        workspace,
        "tmpl.cpp",
        (
            "template <typename T> void boom(T x) { x.no_such_method(); }\n"
            "extern void missing_linker_sym();\n"
            "int main() { boom(123); missing_linker_sym(); return 0; }\n"
        ),
    )
    b1 = _build_cpp(api, "tmpl.cpp")
    assert b1["success"] is False and b1["diagnostics"]

    _write_file(
        workspace,
        "linkerr.cpp",
        "extern void missing_linker_sym();\nint main() { missing_linker_sym(); return 0; }\n",
    )
    b2 = _build_cpp(api, "linkerr.cpp")
    assert b2["success"] is False
    assert "undefined reference" in (b2.get("stderr", "") + json.dumps(b2.get("diagnostics", []))).lower()


@pytest.mark.tier2
@pytest.mark.feature("F11")
def test_t2_f11_02_format_broken_syntax_does_not_corrupt_source(api: CodeNovaClient) -> None:
    broken = "int main( {{{"
    r = api.post("/api/cpp/format", {"path": "broken.cpp", "content": broken})
    assert r.status in (200, 400)
    if r.status == 200:
        data = r.json()
        assert isinstance(data.get("formatted"), str) and "main" in data["formatted"]


@pytest.mark.tier2
@pytest.mark.feature("F11")
def test_t2_f11_03_format_when_clang_format_absent_graceful(
    installed_app: InstalledApp, server_factory, workspace: Path, config_dir: Path, tmp_path: Path
) -> None:
    rbin = tmp_path / "no_cf_bin"
    build_restricted_path_dir(rbin, exclude_prefixes=("clang-format",))
    srv = server_factory(ws=workspace, cfg=config_dir, env=installed_app.env.make_env(path_override=str(rbin)))
    r = srv.client().post("/api/cpp/format", {"path": "a.cpp", "content": "int   main(){}"})
    assert r.status == 200
    d = r.json()
    assert d["available"] is False


@pytest.mark.tier2
@pytest.mark.feature("F11")
def test_t2_f11_04_symbols_empty_missing_and_traversal(api: CodeNovaClient, workspace: Path) -> None:
    _write_file(workspace, "empty.cpp", "")
    r_empty = api.get("/api/cpp/symbols", query={"path": "empty.cpp"})
    assert r_empty.status == 200 and r_empty.json()["symbols"] == []
    assert_error_envelope(api.get("/api/cpp/symbols", query={"path": "missing.cpp"}), (404,))
    assert_error_envelope(api.get("/api/cpp/symbols", query={"path": "../secret.cpp"}), (400, 403))


@pytest.mark.tier2
@pytest.mark.feature("F11")
def test_t2_f11_05_lint_missing_file_and_absent_linter(
    installed_app: InstalledApp, server_factory, workspace: Path, config_dir: Path, tmp_path: Path
) -> None:
    rbin = tmp_path / "no_lint_bin"
    build_restricted_path_dir(rbin, exclude_prefixes=("clang-tidy", "cppcheck"))
    srv = server_factory(ws=workspace, cfg=config_dir, env=installed_app.env.make_env(path_override=str(rbin)))
    cli = srv.client()
    assert_error_envelope(cli.post("/api/cpp/lint", {"path": "missing.cpp"}), (400, 404))
    _write_file(workspace, "ok.cpp", "int main() { return 0; }\n")
    r = cli.post("/api/cpp/lint", {"path": "ok.cpp"})
    assert r.status == 200
    d = r.json()
    assert d["available"] is False and d["diagnostics"] == []


@pytest.mark.tier2
@pytest.mark.feature("F11")
def test_t2_f11_06_ui_clear_problems_after_fix_and_error_bounds(
    page_factory, server: CodeNovaServer, workspace: Path
) -> None:
    _write_file(workspace, "fixme.cpp", "int main() {\n  int x = \"err\";\n  return 0;\n}\n")
    session = page_factory(server)
    page = session.page
    open_explorer_file(page, "fixme.cpp")
    page.keyboard.press("Control+Shift+B")
    switch_bottom_tab(page, "Problems")
    prob = page.get_by_role("list", name=re.compile(r"Problems", re.IGNORECASE)).first
    poll_until(lambda: "error" in prob.inner_text().lower() or "fixme.cpp" in prob.inner_text(), timeout=15.0, desc="problem appears")

    set_editor_text(page, "int main() {\n  int x = 0;\n  return x;\n}\n")
    page.keyboard.press("Control+S")
    poll_until(lambda: "int x = 0;" in (workspace / "fixme.cpp").read_text(encoding="utf-8"), timeout=4.0, desc="fix saved")
    page.keyboard.press("Control+Shift+B")
    out_panel = page.locator('#output-log, [aria-label="Output"]').first
    poll_until(lambda: re.search(r"succeeded|exit\s*0", out_panel.inner_text(), re.IGNORECASE), timeout=15.0, desc="rebuild succeeded")
    switch_bottom_tab(page, "Problems")
    prob = page.get_by_role("list", name=re.compile(r"Problems", re.IGNORECASE)).first
    poll_until(lambda: "fixme.cpp" not in prob.inner_text(), timeout=15.0, desc="problems cleared after fix")
    session.assert_no_errors()


# ===========================================================================
# F12: clangd LSP C++ Intelligence (6 tests)
# ===========================================================================


@pytest.mark.tier2
@pytest.mark.feature("F12")
def test_t2_f12_01_graceful_fallback_without_clangd_in_path(
    installed_app: InstalledApp, server_factory, workspace: Path, config_dir: Path, tmp_path: Path
) -> None:
    rbin = tmp_path / "no_clangd_bin"
    build_restricted_path_dir(rbin, exclude_prefixes=("clangd",))
    _write_file(workspace, "fb.cpp", "int helperFn() { return 1; }\nint main() { return hel\n}\n")
    srv = server_factory(ws=workspace, cfg=config_dir, env=installed_app.env.make_env(path_override=str(rbin)))
    cli = srv.client()

    st = cli.get("/api/lsp/status").json()
    assert st["available"] is False and st["running"] is False

    comp = cli.post("/api/lsp/completion", {"path": "fb.cpp", "line": 2, "col": 24}).json()
    assert comp["source"] == "symbols" and isinstance(comp["items"], list)
    assert cli.post("/api/lsp/hover", {"path": "fb.cpp", "line": 1, "col": 6}).json()["available"] is False
    assert cli.post("/api/lsp/definition", {"path": "fb.cpp", "line": 1, "col": 6}).json()["available"] is False
    diag = cli.post("/api/lsp/diagnostics", {"path": "fb.cpp", "content": "int main() { bad }\n"}).json()
    assert diag["source"] == "none"


@pytest.mark.tier2
@pytest.mark.feature("F12")
def test_t2_f12_02_invalid_zero_negative_and_oob_line_col(api: CodeNovaClient, workspace: Path) -> None:
    _write_file(workspace, "bounds.cpp", "int main() { return 0; }\n")
    for line, col in ((0, 0), (-1, 1), (99999, 99999)):
        for ep in ("/api/lsp/completion", "/api/lsp/hover", "/api/lsp/definition"):
            r = api.post(ep, {"path": "bounds.cpp", "line": line, "col": col})
            assert r.status in (200, 400), f"{ep} ({line},{col}) returned {r.status}: {r.text}"
            if r.status == 400:
                assert_error_envelope(r, (400,))


@pytest.mark.tier2
@pytest.mark.feature("F12")
def test_t2_f12_03_lsp_path_traversal_rejected(api: CodeNovaClient) -> None:
    for bad in ("../../etc/passwd", "/etc/passwd"):
        assert_error_envelope(api.post("/api/lsp/completion", {"path": bad, "line": 1, "col": 1}), (400, 403))
        assert_error_envelope(api.post("/api/lsp/hover", {"path": bad, "line": 1, "col": 1}), (400, 403))
        assert_error_envelope(api.post("/api/lsp/definition", {"path": bad, "line": 1, "col": 1}), (400, 403))
        assert_error_envelope(api.post("/api/lsp/diagnostics", {"path": bad, "content": ""}), (400, 403))


@pytest.mark.tier2
@pytest.mark.feature("F12")
def test_t2_f12_04_existing_compile_commands_json_not_overwritten(api: CodeNovaClient, workspace: Path) -> None:
    _write_file(workspace, "cc.cpp", "int main() { return 0; }\n")
    sentinel = json.dumps(
        [{"directory": str(workspace), "command": "g++ -std=c++20 -DCNOVA_SENTINEL=1 cc.cpp", "file": "cc.cpp"}],
        indent=2,
    )
    cc_path = _write_file(workspace, "compile_commands.json", sentinel)
    api.post("/api/lsp/completion", {"path": "cc.cpp", "line": 1, "col": 5})
    api.post("/api/lsp/diagnostics", {"path": "cc.cpp", "content": "int main() { return 0; }\n"})
    assert cc_path.read_text(encoding="utf-8") == sentinel, "Existing compile_commands.json was overwritten!"


@pytest.mark.tier2
@pytest.mark.feature("F12")
def test_t2_f12_05_lsp_unsaved_broken_utf8_vietnamese_content(api: CodeNovaClient, workspace: Path) -> None:
    _write_file(workspace, "u.cpp", "int main() { return 0; }\n")
    unsaved = "// Chào tiếng Việt — lỗi cú pháp ở đây\nint main() { int x = ; return x; }\n"
    r1 = api.post("/api/lsp/diagnostics", {"path": "u.cpp", "content": unsaved}, timeout=20.0)
    r2 = api.post("/api/lsp/completion", {"path": "u.cpp", "line": 2, "col": 22, "content": unsaved}, timeout=20.0)
    assert r1.status == 200 and r2.status == 200
    assert (workspace / "u.cpp").read_text(encoding="utf-8") == "int main() { return 0; }\n"


@pytest.mark.tier2
@pytest.mark.feature("F12")
def test_t2_f12_06_rapid_concurrent_lsp_requests_no_leak_deadlock(
    server: CodeNovaServer, api: CodeNovaClient, workspace: Path
) -> None:
    _write_file(workspace, "conc.cpp", "int foo() { return 42; }\nint main() { return foo(); }\n")

    def _hit(i: int) -> int:
        ep = "/api/lsp/completion" if i % 2 == 0 else "/api/lsp/hover"
        return api.post(ep, {"path": "conc.cpp", "line": 2, "col": 22}, timeout=20.0).status

    with ThreadPoolExecutor(max_workers=4) as pool:
        results = list(pool.map(_hit, range(8)))
    assert all(s == 200 for s in results), f"Concurrent LSP failures: {results}"
    clangd_pids = count_matching_child_pids(server.pid, "clangd")
    assert len(clangd_pids) <= 1, f"Multiple clangd processes spawned for one workspace: {clangd_pids}"


# ===========================================================================
# F13: GDB/MI2 C++ Debugger Panel (6 tests)
# ===========================================================================


@pytest.mark.tier2
@pytest.mark.feature("F13")
def test_t2_f13_01_debug_start_missing_binary_or_gdb_absent(
    installed_app: InstalledApp, server_factory, api: CodeNovaClient, workspace: Path, config_dir: Path, tmp_path: Path
) -> None:
    assert_error_envelope(api.post("/api/debug/start", {"binaryPath": "nope_dbg_bin"}), (400, 404))

    rbin = tmp_path / "no_gdb_bin"
    build_restricted_path_dir(rbin, exclude_regexes=(r"^gdb(?:-\d+(?:\.\d+)*|tui|-add-index|-multiarch)?$",))
    _write_file(workspace, "d.cpp", "int main(){return 0;}\n")
    srv = server_factory(ws=workspace, cfg=config_dir, env=installed_app.env.make_env(path_override=str(rbin)))
    cli = srv.client()
    b = _build_cpp(cli, "d.cpp")
    assert b["success"] is True
    r = cli.post("/api/debug/start", {"binaryPath": b["binaryPath"]})
    assert_error_envelope(r, (400, 404, 503))
    assert cli.get("/api/health", auth="none").status == 200


@pytest.mark.tier2
@pytest.mark.feature("F13")
def test_t2_f13_02_debug_control_when_idle_rejected_cleanly(api: CodeNovaClient) -> None:
    assert api.get("/api/debug/state").json()["status"] == "idle"
    for action in ("next", "step", "finish", "continue", "pause", "bogus"):
        r = api.post("/api/debug/control", {"action": action})
        assert_error_envelope(r, (400, 409))


@pytest.mark.tier2
@pytest.mark.feature("F13")
def test_t2_f13_03_debug_breakpoint_invalid_line_and_traversal(api: CodeNovaClient) -> None:
    for body in (
        {"file": "main.cpp", "line": 0, "enabled": True},
        {"file": "main.cpp", "line": -3, "enabled": True},
        {"file": "../evil.cpp", "line": 1, "enabled": True},
        {"file": "/etc/passwd", "line": 1, "enabled": True},
    ):
        assert_error_envelope(api.post("/api/debug/breakpoint", body), (400, 403))


@pytest.mark.tier2
@pytest.mark.feature("F13")
def test_t2_f13_04_debug_eval_mi_and_shell_injection_blocked(
    api: CodeNovaClient, workspace: Path, tmp_path: Path
) -> None:
    marker = tmp_path / "gdb_pwn_marker"
    _write_file(workspace, "ev.cpp", "int main() {\n  int val = 42;\n  return val - 42;\n}\n")
    b = _build_cpp(api, "ev.cpp")
    assert b["success"] is True
    try:
        api.post(
            "/api/debug/start",
            {"binaryPath": b["binaryPath"], "sourceFile": "ev.cpp", "breakpoints": [{"file": "ev.cpp", "line": 3}]},
        )
        _poll_debug_state(api, timeout=10.0, desc="stopped at ev.cpp:3")
        for bad_expr in (
            f"shell touch {marker}",
            "1\n-gdb-exit\n",
            f'system("touch {marker}")',
        ):
            r = api.post("/api/debug/eval", {"expr": bad_expr})
            assert r.status in (200, 400, 403)
            assert api.get("/api/debug/state").json()["status"] == "stopped", (
                f"Debug session did not remain stopped after eval({bad_expr!r})"
            )
        assert not marker.exists(), "Shell injection occurred via /api/debug/eval!"
        assert api.get("/api/health", auth="none").status == 200
    finally:
        api.post("/api/debug/control", {"action": "stop"})


@pytest.mark.tier2
@pytest.mark.feature("F13")
def test_t2_f13_05_debug_target_crash_sigsegv_handled(api: CodeNovaClient, workspace: Path) -> None:
    _write_file(workspace, "segv.cpp", "int main() { volatile int* p = nullptr; return *p; }\n")
    b = _build_cpp(api, "segv.cpp")
    assert b["success"] is True
    try:
        api.post("/api/debug/start", {"binaryPath": b["binaryPath"], "sourceFile": "segv.cpp"})
        sig_re = re.compile(r"\b(?:sigsegv|signal[-_ ]?received|signal)\b|segmentation fault", re.IGNORECASE)
        state = _poll_debug_state(
            api,
            lambda s: sig_re.search(json.dumps(s)) is not None,
            statuses=("stopped", "idle"),
            timeout=10.0,
            desc="SIGSEGV captured by debugger",
        )
        assert sig_re.search(json.dumps(state)) is not None
        assert api.get("/api/health", auth="none").status == 200
    finally:
        api.post("/api/debug/control", {"action": "stop"})


@pytest.mark.tier2
@pytest.mark.feature("F13")
def test_t2_f13_06_debug_stop_reaps_gdb_and_target_no_orphans(
    server: CodeNovaServer, api: CodeNovaClient, workspace: Path
) -> None:
    _write_file(workspace, "loopdbg.cpp", "#include <unistd.h>\nint main(){ while(true) sleep(1); }\n")
    b = _build_cpp(api, "loopdbg.cpp")
    assert b["success"] is True
    api.post("/api/debug/start", {"binaryPath": b["binaryPath"], "sourceFile": "loopdbg.cpp"})
    poll_until(lambda: count_matching_child_pids(server.pid, "gdb"), timeout=6.0, desc="gdb spawned")
    r_stop = api.post("/api/debug/control", {"action": "stop"})
    assert r_stop.status == 200
    poll_until(lambda: api.get("/api/debug/state").json()["status"] == "idle", timeout=6.0, desc="debug idle")
    poll_until(lambda: not count_matching_child_pids(server.pid, "gdb"), timeout=5.0, desc="gdb reaped")
    poll_until(lambda: not count_matching_child_pids(server.pid, "loopdbg"), timeout=5.0, desc="debug target reaped")


# ===========================================================================
# F14: Self-Extracting Rust Setup Binary, GUI Wizard, Upgrade & Uninstaller (6 tests)
# ===========================================================================


@pytest.mark.tier2
@pytest.mark.feature("F14")
def test_t2_f14_01_corrupt_payload_byte_exit_3_zero_extract(isolated_env: IsolatedEnv, tmp_path: Path) -> None:
    src = get_installer_path()
    bad = write_corrupted_installer(src, tmp_path / "corrupt_byte.run", flip_payload_offset=16)
    env = isolated_env.make_env()

    r_ver = run_installer(bad, ["--verify"], env)
    assert r_ver.returncode == 3, f"Expected exit 3 on corrupt byte --verify, got {r_ver.returncode}: {r_ver.stderr}"
    r_inst = run_installer(bad, ["--silent", "--no-launch", "--prefix", str(isolated_env.prefix)], env)
    assert r_inst.returncode == 3, f"Expected exit 3 on corrupt byte install, got {r_inst.returncode}: {r_inst.stderr}"
    assert not isolated_env.prefix.exists(), "Corrupt installer must not extract any files!"


@pytest.mark.tier2
@pytest.mark.feature("F14")
def test_t2_f14_02_corrupt_magic_bytes_exit_3_zero_extract(isolated_env: IsolatedEnv, tmp_path: Path) -> None:
    src = get_installer_path()
    bad = write_corrupted_installer(src, tmp_path / "corrupt_magic.run", magic=b"CNVAINSX")
    env = isolated_env.make_env()

    assert run_installer(bad, ["--verify"], env).returncode == 3
    assert run_installer(bad, ["--silent", "--no-launch", "--prefix", str(isolated_env.prefix)], env).returncode == 3
    assert not isolated_env.prefix.exists()


@pytest.mark.tier2
@pytest.mark.feature("F14")
def test_t2_f14_03_corrupt_payload_size_and_truncated_file_exit_3(
    isolated_env: IsolatedEnv, tmp_path: Path
) -> None:
    src = get_installer_path()
    meta = parse_installer_trailer(src)
    env = isolated_env.make_env()

    bad_zero = write_corrupted_installer(src, tmp_path / "size_zero.run", payload_size=0)
    bad_huge = write_corrupted_installer(src, tmp_path / "size_huge.run", payload_size=meta["file_size"] * 2)
    bad_trunc = write_corrupted_installer(src, tmp_path / "trunc.run", truncate_bytes=100)

    for bad in (bad_zero, bad_huge, bad_trunc):
        r = run_installer(bad, ["--silent", "--no-launch", "--prefix", str(isolated_env.prefix)], env)
        assert r.returncode == 3, f"{bad.name}: expected exit 3, got {r.returncode}: {r.stderr}"
        assert not isolated_env.prefix.exists(), f"{bad.name} extracted files despite corruption!"


@pytest.mark.tier2
@pytest.mark.feature("F14")
def test_t2_f14_04_invalid_cli_flags_exit_2(isolated_env: IsolatedEnv) -> None:
    src = get_installer_path()
    env = isolated_env.make_env()
    for args in (["--definitely-invalid"], ["--prefix"], ["--extract-only"]):
        r = run_installer(src, args, env)
        assert r.returncode == 2, f"{args}: expected exit 2, got {r.returncode}: {r.stderr}"
        assert (r.stderr + r.stdout).strip() != ""


@pytest.mark.tier2
@pytest.mark.feature("F14")
def test_t2_f14_05_unwritable_prefix_exit_4(isolated_env: IsolatedEnv, tmp_path: Path) -> None:
    src = get_installer_path()
    env = isolated_env.make_env()

    # Using a regular file as parent forces ENOTDIR even when running as root.
    blocker_file = tmp_path / "not_a_dir"
    blocker_file.write_text("file", encoding="utf-8")
    r1 = run_installer(src, ["--silent", "--no-launch", "--prefix", str(blocker_file / "sub")], env)
    assert r1.returncode == 4, f"Expected exit 4 for regular-file/sub prefix, got {r1.returncode}: {r1.stderr}"

    if os.geteuid() != 0:
        ro_parent = tmp_path / "readonly_parent"
        ro_parent.mkdir()
        ro_parent.chmod(0o555)
        try:
            r2 = run_installer(src, ["--silent", "--no-launch", "--prefix", str(ro_parent / "sub")], env)
            assert r2.returncode == 4, f"Expected exit 4 for chmod 0555 prefix, got {r2.returncode}: {r2.stderr}"
        finally:
            ro_parent.chmod(0o755)


@pytest.mark.tier2
@pytest.mark.feature("F14")
def test_t2_f14_06_uninstall_missing_exit_1_purge_config_and_cli_cancel_exit_5(
    isolated_env: IsolatedEnv, tmp_path: Path
) -> None:
    src = get_installer_path()
    env = isolated_env.make_env()

    r_miss = run_installer(src, ["--uninstall", "--prefix", str(tmp_path / "never_installed")], env)
    assert r_miss.returncode == 1, f"Expected exit 1 on missing uninstall target, got {r_miss.returncode}"

    # Cancel interactive --cli wizard via 'n' and EOF.
    r_cancel = run_installer(src, ["--cli", "--prefix", str(isolated_env.prefix)], env, stdin_data="n\n")
    assert r_cancel.returncode == 5, f"Expected exit 5 on cancelled --cli, got {r_cancel.returncode}"
    assert not isolated_env.prefix.exists()

    r_eof = run_installer(src, ["--cli", "--prefix", str(isolated_env.prefix)], env, stdin_data="")
    assert r_eof.returncode == 5, f"Expected exit 5 on EOF --cli, got {r_eof.returncode}"
    assert not isolated_env.prefix.exists()

    # --no-desktop --no-bin-link leaves HOME/.local/bin & applications empty.
    r_min = run_installer(
        src,
        ["--silent", "--no-launch", "--no-desktop", "--no-bin-link", "--prefix", str(isolated_env.prefix)],
        env,
        timeout=120,
    )
    assert r_min.returncode == 0, r_min.stderr
    assert not isolated_env.bin_link.exists()
    assert not isolated_env.desktop_file.exists()

    isolated_env.config_dir.mkdir(parents=True, exist_ok=True)
    cfg_file = isolated_env.config_dir / "settings.json"
    cfg_file.write_text('{"theme":"light"}', encoding="utf-8")

    r_purge = run_installer(src, ["--uninstall", "--purge-config", "--prefix", str(isolated_env.prefix)], env)
    assert r_purge.returncode == 0, r_purge.stderr
    assert not isolated_env.config_dir.exists()


# ===========================================================================
# F15: CLI Launcher, Desktop Window & Loopback Security (6 tests)
# ===========================================================================


@pytest.mark.tier2
@pytest.mark.feature("F15")
def test_t2_f15_01_all_protected_endpoints_401_without_auth(server: CodeNovaServer) -> None:
    unauth = server.unauth_client()
    gets = (
        "/api/doctor",
        "/api/workspace",
        "/api/fs/tree?path=.",
        "/api/fs/read?path=a.cpp",
        "/api/fs/search?q=x",
        "/api/cpp/config",
        "/api/cpp/symbols?path=a.cpp",
        "/api/lsp/status",
        "/api/settings",
        "/api/debug/state",
    )
    for path in gets:
        r = unauth.get(path, auth="none", origin=None)
        assert_error_envelope(r, (401,))

    posts = (
        ("PUT", "/api/fs/write", {"path": "a.cpp", "content": "x"}),
        ("POST", "/api/cpp/build", {}),
        ("POST", "/api/cpp/run", {"sync": True}),
    )
    for method, path, body in posts:
        r = unauth.request(method, path, json_body=body, auth="none", origin=f"http://127.0.0.1:{server.port}")
        assert_error_envelope(r, (401,))

    for ws_path in ("/ws/events", "/ws/terminal?id=1"):
        with pytest.raises(WebSocketHandshakeError) as exc:
            unauth.ws_connect(ws_path, use_cookie=False)
        assert exc.value.status_code == 401


@pytest.mark.tier2
@pytest.mark.feature("F15")
def test_t2_f15_02_wrong_token_rejected_403_401(server: CodeNovaServer) -> None:
    unauth = server.unauth_client()
    r_sess = unauth.get("/api/auth/session", query={"token": "wrong_token_123"}, auth="none", origin=None)
    assert r_sess.status == 403, f"Expected 403 on bad session token, got {r_sess.status}"
    assert not r_sess.headers_all("Set-Cookie")

    r_root = unauth.get("/", query={"token": "wrong_token_123"}, auth="none", origin=None)
    assert r_root.status in (401, 403) and not r_root.headers_all("Set-Cookie")

    r_hdr = unauth.get("/api/workspace", auth="none", headers={"X-CodeNova-Token": "wrong_token_123"})
    assert_error_envelope(r_hdr, (401, 403))

    with pytest.raises(WebSocketHandshakeError) as exc:
        unauth.ws_connect("/ws/events", use_cookie=False, token_query="wrong_token_123")
    assert exc.value.status_code in (401, 403)


@pytest.mark.tier2
@pytest.mark.feature("F15")
def test_t2_f15_03_bad_host_header_dns_rebinding_403(api: CodeNovaClient, server: CodeNovaServer) -> None:
    r1 = api.get("/api/workspace", host_header="evil.example:12345")
    assert_error_envelope(r1, (403,))
    r2 = api.post("/api/fs/create", {"path": "x.txt", "type": "file", "content": ""}, host_header="evil.example:12345")
    assert_error_envelope(r2, (403,))
    with pytest.raises(WebSocketHandshakeError) as exc:
        api.ws_connect("/ws/events", host="evil.example:12345")
    assert exc.value.status_code == 403

    r_local = api.get("/api/workspace", host_header=f"localhost:{server.port}")
    assert r_local.status == 200


@pytest.mark.tier2
@pytest.mark.feature("F15")
def test_t2_f15_04_bad_origin_header_csrf_403(api: CodeNovaClient) -> None:
    evil = "https://evil.example"
    assert_error_envelope(api.post("/api/fs/create", {"path": "csrf.txt", "type": "file"}, origin=evil), (403,))
    assert_error_envelope(api.put("/api/fs/write", {"path": "csrf.txt", "content": "x"}, origin=evil), (403,))
    assert_error_envelope(api.delete("/api/fs/delete", query={"path": "csrf.txt"}, origin=evil), (403,))
    for ws_path in ("/ws/events", "/ws/terminal?id=1"):
        with pytest.raises(WebSocketHandshakeError) as exc:
            api.ws_connect(ws_path, origin=evil)
        assert exc.value.status_code == 403


@pytest.mark.tier2
@pytest.mark.feature("F15")
def test_t2_f15_05_error_json_envelope_shape(api: CodeNovaClient, server: CodeNovaServer, workspace: Path) -> None:
    assert_error_envelope(api.get("/api/fs/search", query={"q": "[bad", "regex": 1}), (400,))
    assert_error_envelope(server.unauth_client().get("/api/workspace", auth="none"), (401,))
    assert_error_envelope(api.post("/api/fs/create", {"path": "x.txt", "type": "file"}, origin="https://evil.example"), (403,))
    assert_error_envelope(api.get("/api/fs/read", query={"path": "missing_404.cpp"}), (404,))

    f = _write_file(workspace, "env409.cpp", "v1\n")
    m1 = api.get("/api/fs/read", query={"path": "env409.cpp"}).json()["mtime"]
    f.write_text("v2\n", encoding="utf-8")
    st = f.stat()
    os.utime(f, (st.st_atime, st.st_mtime + 3.0))
    assert_error_envelope(api.put("/api/fs/write", {"path": "env409.cpp", "content": "v3\n", "expectedMtime": m1}), (409,))


@pytest.mark.tier2
@pytest.mark.feature("F15")
def test_t2_f15_06_bind_loopback_only_and_cli_bad_args(
    installed_app: InstalledApp, server: CodeNovaServer, tmp_path: Path
) -> None:
    assert server.proc is not None
    addrs = server_bound_addresses(server.proc.pid)
    assert addrs, f"No LISTEN TCP sockets found in /proc for PID {server.proc.pid}"
    for ip, port in addrs:
        assert is_loopback_ip(ip), f"Server bound to non-loopback address {ip}:{port}!"
        assert ip not in ("0.0.0.0", "::", "::ffff:0.0.0.0")

    env = installed_app.env.make_env()
    for bad_args in (
        ["--unknown-flag"],
        ["--port", "notanumber"],
        ["--port", str(server.port), "--no-browser", "--no-auto-exit"],
        ["--workspace", str(tmp_path / "does-not-exist-xyz"), "--no-browser", "--no-auto-exit"],
    ):
        r = subprocess.run([str(installed_app.binary), *bad_args], env=env, text=True, capture_output=True, timeout=10)
        assert r.returncode != 0, f"Expected non-zero exit for {bad_args}, got 0"
        assert r.stderr.strip() != "", f"Expected stderr message for {bad_args}"
