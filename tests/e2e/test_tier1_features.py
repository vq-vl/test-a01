"""Tier 1 E2E Tests: Happy-path coverage for all 15 CodeNova features (F1-F15).

Total: 90 tests (6 per feature, >= 75 required).
Every test exercises real installed binaries, real HTTP/WS routes, real compilers/PTY/GDB,
or real Playwright + Chrome UI interactions inside isolated temp directories.
"""

from __future__ import annotations

import hashlib
import json
import os
import re
import shutil
import stat
import subprocess
import time
from pathlib import Path
from typing import Any, Dict, List

import pytest

from conftest import (
    EXPECTED_CODENOVA_CONFIG_KEYS,
    EXPECTED_DOCTOR_TOOLS,
    EXPECTED_SETTINGS_KEYS,
    EXPECTED_VERSION,
    TRAILER_MAGIC,
    CodeNovaClient,
    CodeNovaServer,
    InstalledApp,
    IsolatedEnv,
    click_activity_button,
    ensure_explorer_open,
    exe_suffix,
    extract_command_str,
    file_sha256_hex,
    find_free_port,
    find_installed_svg_icon,
    find_installed_templates,
    find_visible_dialog,
    get_cursor_ln_col,
    get_dist_dir,
    get_editor_text,
    get_editor_textarea,
    get_highlight_token_classes,
    get_installer_path,
    get_status_bar,
    get_status_bar_text,
    get_workbench_theme_luminance,
    is_locator_visible,
    is_loopback_url,
    measure_overlay_parity,
    open_command_palette,
    open_explorer_file,
    open_quick_open,
    open_settings_modal,
    open_symbol_outline,
    parse_installer_trailer,
    poll_until,
    run_installer,
    run_palette_command,
    set_editor_text,
    switch_bottom_tab,
    tool_is_available,
    wait_pid_dead,
)


def _write_file(ws: Path, rel: str, content: str) -> Path:
    path = ws / rel
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(content, encoding="utf-8")
    return path


def _build_cpp(api: CodeNovaClient, active_file: str | None = None) -> Dict[str, Any]:
    body: Dict[str, Any] = {}
    if active_file is not None:
        body["activeFile"] = active_file
    resp = api.post("/api/cpp/build", body, timeout=45.0)
    assert resp.status == 200, f"Build HTTP {resp.status}: {resp.text}"
    return resp.json()


def _create_cpp_project(api: CodeNovaClient, parent: Path, name: str, template: str) -> Dict[str, Any]:
    resp = api.post(
        "/api/workspace/new-cpp",
        {"parentDir": str(parent), "name": name, "template": template},
        timeout=20.0,
    )
    assert resp.status in (200, 201), f"new-cpp failed ({resp.status}): {resp.text}"
    data = resp.json()
    assert data.get("workspace") and isinstance(data.get("files"), list) and data["files"]
    return data


def _open_workspace(api: CodeNovaClient, ws: Path) -> Dict[str, Any]:
    resp = api.post("/api/workspace/open", {"path": str(ws)})
    assert resp.status == 200, f"workspace/open failed ({resp.status}): {resp.text}"
    return resp.json()


def _flatten_tree_paths(node: Dict[str, Any]) -> List[str]:
    paths: List[str] = []
    if node.get("path"):
        paths.append(str(node["path"]))
    for child in node.get("children") or []:
        paths.extend(_flatten_tree_paths(child))
    return paths


def _pty_wait_for(ws, marker: str, timeout: float = 10.0) -> str:
    deadline = time.monotonic() + timeout
    buf: List[str] = []
    while time.monotonic() < deadline:
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            break
        msg = ws.recv_json(timeout=remaining)
        if msg.get("type") == "data":
            buf.append(str(msg.get("data", "")))
            joined = "".join(buf)
            if marker in joined:
                return joined
        elif msg.get("type") == "exit":
            raise AssertionError(f"PTY exited early ({msg}) before seeing {marker!r}; saw {''.join(buf)!r}")
    raise AssertionError(f"Timed out waiting for PTY output {marker!r}; saw {''.join(buf)[-600:]!r}")


# ===========================================================================
# F1: Workbench Layout & Themes (6 tests)
# ===========================================================================


@pytest.mark.tier1
@pytest.mark.feature("F1")
def test_t1_f01_01_initial_workbench_layout(ui) -> None:
    page = ui.page
    title = page.title()
    assert "CodeNova" in title, f"Expected CodeNova in title, got {title!r}"

    # Verify core workbench chrome regions have visible non-zero bounding boxes.
    regions = {
        "activity_bar": page.locator('[aria-label="Activity Bar"], nav'),
        "sidebar": page.locator('[aria-label="Sidebar"], [role="complementary"], aside'),
        "bottom_panel": page.locator('[aria-label="Bottom Panel"], [role="tablist"]'),
        "status_bar": get_status_bar(page),
    }
    for name, loc in regions.items():
        loc.first.wait_for(state="visible", timeout=8000)
        box = loc.first.bounding_box()
        assert box and box["width"] > 0 and box["height"] > 0, f"Region {name} has zero box: {box}"

    # Original SVG logo present and zero VSCode/VSCodium branding strings.
    svg_count = page.locator("svg, img[src$='.svg']").count()
    assert svg_count >= 1, "Expected at least one original SVG logo/icon in workbench"
    body_text = page.locator("body").inner_text()
    for forbidden in ("Visual Studio Code", "VSCodium", "code-server", "Eclipse Theia"):
        assert forbidden.lower() not in body_text.lower(), f"Forbidden branding text found: {forbidden}"
    ui.assert_no_errors()


@pytest.mark.tier1
@pytest.mark.feature("F1")
def test_t1_f01_02_dark_light_theme_toggle(ui) -> None:
    page = ui.page
    dark_lum = get_workbench_theme_luminance(page)
    assert dark_lum < 120, f"Expected dark default theme luminance < 120, got {dark_lum}"

    run_palette_command(page, "Toggle Theme")
    poll_until(
        lambda: get_workbench_theme_luminance(page) > dark_lum + 80,
        timeout=5.0,
        desc="workbench theme switching to Light+",
    )
    light_lum = get_workbench_theme_luminance(page)
    assert light_lum > 150, f"Expected light theme luminance > 150, got {light_lum}"

    run_palette_command(page, "Toggle Theme")
    poll_until(
        lambda: get_workbench_theme_luminance(page) < light_lum - 80,
        timeout=5.0,
        desc="workbench theme toggling back to Dark+",
    )
    ui.assert_no_errors()


@pytest.mark.tier1
@pytest.mark.feature("F1")
def test_t1_f01_03_collapse_expand_sidebar_and_panel(ui) -> None:
    page = ui.page
    sidebar = page.locator('[aria-label="Sidebar"], [role="complementary"], aside').first
    sidebar.wait_for(state="visible", timeout=5000)
    box_open = sidebar.bounding_box()
    assert box_open and box_open["width"] > 40

    page.keyboard.press("Control+B")
    poll_until(
        lambda: (not sidebar.is_visible()) or ((sidebar.bounding_box() or {}).get("width", 0) < 10),
        timeout=4.0,
        desc="sidebar collapse",
    )
    page.keyboard.press("Control+B")
    poll_until(
        lambda: sidebar.is_visible() and ((sidebar.bounding_box() or {}).get("width", 0) > 40),
        timeout=4.0,
        desc="sidebar expand",
    )

    bottom = page.locator('[aria-label="Bottom Panel"], [role="region"][aria-label*="Panel" i]').first
    bottom.wait_for(state="attached", timeout=5000)
    initial_vis = bottom.is_visible()
    page.keyboard.press("Control+J")
    time.sleep(0.2)
    if bottom.is_visible() == initial_vis:
        run_palette_command(page, "Toggle Panel")
    poll_until(lambda: bottom.is_visible() != initial_vis, timeout=4.0, desc="bottom panel toggle")
    run_palette_command(page, "Toggle Panel")
    poll_until(lambda: bottom.is_visible() == initial_vis, timeout=4.0, desc="bottom panel restore")
    ui.assert_no_errors()


@pytest.mark.tier1
@pytest.mark.feature("F1")
def test_t1_f01_04_bottom_panel_tab_switching(ui) -> None:
    page = ui.page
    for tab_name in ("Terminal", "Output", "Problems", "Run I/O", "Debug"):
        tab = switch_bottom_tab(page, tab_name)
        selected = tab.get_attribute("aria-selected")
        assert selected == "true", f"Tab {tab_name!r} did not set aria-selected='true' (got {selected!r})"
    ui.assert_no_errors()


@pytest.mark.tier1
@pytest.mark.feature("F1")
def test_t1_f01_05_welcome_tab_and_offline_zero_cdn(ui) -> None:
    page = ui.page
    assert ui.external_requests == [], f"Unexpected external requests on load: {ui.external_requests!r}"
    assert all(is_loopback_url(u, ui.server.port) for u in ui.requests)
    body = page.locator("body").inner_text()
    assert re.search(r"Open Folder|New C\+\+ Project|Welcome", body, re.IGNORECASE), (
        f"Welcome actions not visible on fresh launch: {body[:400]!r}"
    )
    ui.assert_no_errors()


@pytest.mark.tier1
@pytest.mark.feature("F1")
def test_t1_f01_06_responsive_900x600_layout(ui) -> None:
    page = ui.page
    page.set_viewport_size({"width": 900, "height": 600})
    page.wait_for_timeout(150)
    overflow = page.evaluate("() => document.documentElement.scrollWidth - document.documentElement.clientWidth")
    assert overflow <= 2, f"Horizontal overflow at 900x600: {overflow}px"
    sb = get_status_bar(page).bounding_box()
    assert sb and sb["y"] + sb["height"] <= 602, f"Status bar outside 900x600 viewport: {sb}"
    ui.assert_no_errors()


# ===========================================================================
# F2: File Explorer CRUD & Workspace Management (6 tests)
# ===========================================================================


@pytest.mark.tier1
@pytest.mark.feature("F2")
def test_t1_f02_01_workspace_get_and_open(api: CodeNovaClient, workspace: Path, tmp_path: Path) -> None:
    r1 = api.get("/api/workspace")
    assert r1.status == 200
    d1 = r1.json()
    assert Path(d1["workspace"]).resolve() == workspace.resolve()
    assert d1["name"] == workspace.name
    assert isinstance(d1["recent"], list)
    assert isinstance(d1["hasConfig"], bool)

    ws2 = tmp_path / "workspace_two"
    ws2.mkdir()
    _write_file(ws2, "hello.cpp", "int main() { return 0; }\n")
    d2 = _open_workspace(api, ws2)
    assert Path(d2["workspace"]).resolve() == ws2.resolve()
    assert "tree" in d2 and "config" in d2

    r3 = api.get("/api/workspace")
    assert r3.status == 200
    d3 = r3.json()
    assert Path(d3["workspace"]).resolve() == ws2.resolve()
    recent_resolved = [Path(p).resolve() for p in d3["recent"]]
    assert workspace.resolve() in recent_resolved


@pytest.mark.tier1
@pytest.mark.feature("F2")
def test_t1_f02_02_fs_tree_dirs_first_and_depth(api: CodeNovaClient, workspace: Path) -> None:
    _write_file(workspace, "a_dir/sub/deep.cpp", "int d = 1;\n")
    (workspace / "z_dir").mkdir()
    _write_file(workspace, "alpha.cpp", "int a = 0;\n")
    _write_file(workspace, ".git/config", "[core]\n")

    r1 = api.get("/api/fs/tree", query={"path": ".", "depth": 1})
    assert r1.status == 200
    tree1 = r1.json()
    children = tree1.get("children") or []
    names = [c["name"] for c in children]
    assert ".git" not in names, f".git should be ignored in fs/tree, got {names}"
    assert "a_dir" in names and "z_dir" in names and "alpha.cpp" in names
    types = [c["type"] for c in children]
    first_file = types.index("file")
    assert all(t == "file" for t in types[first_file:]), f"Directories must precede files: {list(zip(names, types))}"
    flat1 = _flatten_tree_paths(tree1)
    assert not any("deep.cpp" in p for p in flat1), f"depth=1 leaked deep.cpp: {flat1}"

    r3 = api.get("/api/fs/tree", query={"path": ".", "depth": 3})
    assert r3.status == 200
    flat3 = _flatten_tree_paths(r3.json())
    assert any("deep.cpp" in p for p in flat3), f"depth=3 missed deep.cpp: {flat3}"


@pytest.mark.tier1
@pytest.mark.feature("F2")
def test_t1_f02_03_fs_create_file_and_dir(api: CodeNovaClient, workspace: Path) -> None:
    r_dir = api.post("/api/fs/create", {"path": "src/core", "type": "dir"})
    assert r_dir.status in (200, 201), r_dir.text
    assert r_dir.json().get("ok") is True
    assert (workspace / "src" / "core").is_dir()

    content = "// tiện ích lõi\nint add(int a, int b) { return a + b; }\n"
    r_file = api.post("/api/fs/create", {"path": "src/core/util.cpp", "type": "file", "content": content})
    assert r_file.status in (200, 201), r_file.text
    d_file = r_file.json()
    assert d_file.get("ok") is True
    assert "util.cpp" in str(d_file.get("path", ""))
    assert (workspace / "src" / "core" / "util.cpp").read_text(encoding="utf-8") == content


@pytest.mark.tier1
@pytest.mark.feature("F2")
def test_t1_f02_04_fs_read_write_with_mtime(api: CodeNovaClient, workspace: Path) -> None:
    initial = "#include <iostream>\nint main() { return 0; }\n"
    _write_file(workspace, "main.cpp", initial)

    r_read = api.get("/api/fs/read", query={"path": "main.cpp"})
    assert r_read.status == 200
    d_read = r_read.json()
    assert d_read["content"] == initial
    assert d_read["encoding"] == "utf-8"
    assert d_read["size"] == len(initial.encode("utf-8"))
    assert "mtime" in d_read and d_read["mtime"] is not None
    assert "cpp" in str(d_read["language"]).lower() or "c++" in str(d_read["language"]).lower()

    updated = "#include <iostream>\nint main() { std::cout << 42 << '\\n'; return 0; }\n"
    r_write = api.put("/api/fs/write", {"path": "main.cpp", "content": updated, "expectedMtime": d_read["mtime"]})
    assert r_write.status == 200, r_write.text
    d_write = r_write.json()
    assert d_write.get("ok") is True
    assert d_write["size"] == len(updated.encode("utf-8"))
    assert d_write["mtime"] is not None
    assert (workspace / "main.cpp").read_text(encoding="utf-8") == updated


@pytest.mark.tier1
@pytest.mark.feature("F2")
def test_t1_f02_05_fs_rename_and_delete(api: CodeNovaClient, workspace: Path) -> None:
    _write_file(workspace, "old.cpp", "int x = 1;\n")
    (workspace / "old_dir").mkdir()

    r1 = api.post("/api/fs/rename", {"from": "old.cpp", "to": "new.cpp"})
    assert r1.status == 200 and r1.json().get("ok") is True
    assert not (workspace / "old.cpp").exists()
    assert (workspace / "new.cpp").read_text(encoding="utf-8") == "int x = 1;\n"

    r2 = api.post("/api/fs/rename", {"from": "old_dir", "to": "new_dir"})
    assert r2.status == 200 and r2.json().get("ok") is True
    assert not (workspace / "old_dir").exists() and (workspace / "new_dir").is_dir()

    r3 = api.delete("/api/fs/delete", query={"path": "new.cpp"})
    assert r3.status == 200 and r3.json().get("ok") is True
    assert not (workspace / "new.cpp").exists()

    r4 = api.delete("/api/fs/delete", query={"path": "new_dir"})
    assert r4.status == 200 and r4.json().get("ok") is True
    assert not (workspace / "new_dir").exists()


@pytest.mark.tier1
@pytest.mark.feature("F2")
def test_t1_f02_06_explorer_ui_crud_and_expand(page_factory, server: CodeNovaServer, workspace: Path) -> None:
    _write_file(workspace, "src/nested.cpp", "int nested() { return 1; }\n")
    session = page_factory(server)
    page = session.page

    ensure_explorer_open(page)
    src_item = page.get_by_role("treeitem", name=re.compile(r"\bsrc\b"))
    src_item.first.wait_for(state="visible", timeout=5000)
    src_item.first.click()
    page.get_by_role("treeitem", name=re.compile(r"nested\.cpp")).first.wait_for(state="visible", timeout=5000)

    # Create a new file via Explorer toolbar (btn-new-file creates at workspace root).
    page.get_by_role("button", name=re.compile(r"New File", re.IGNORECASE)).first.click()
    new_inp = page.locator('.tree-inline-input, input[aria-label*="New file" i]').first
    new_inp.wait_for(state="visible", timeout=5000)
    new_inp.fill("created_ui.cpp")
    new_inp.press("Enter")
    created_path = workspace / "created_ui.cpp"
    poll_until(lambda: created_path.exists(), timeout=5.0, desc="created_ui.cpp on disk")

    open_explorer_file(page, "created_ui.cpp")
    page.get_by_role("tab", name=re.compile(r"created_ui\.cpp")).first.wait_for(state="visible", timeout=5000)

    # Refresh explorer and confirm persistence.
    page.get_by_role("button", name=re.compile(r"Refresh", re.IGNORECASE)).first.click()
    page.get_by_role("treeitem", name=re.compile(r"created_ui\.cpp")).first.wait_for(state="visible", timeout=5000)

    # Trigger delete with confirmation dialog (via context menu or Delete key).
    item = page.get_by_role("treeitem", name=re.compile(r"created_ui\.cpp")).first
    item.click(button="right")
    del_btn = page.get_by_role("menuitem", name=re.compile(r"Delete", re.IGNORECASE))
    if is_locator_visible(del_btn, timeout=1000):
        del_btn.first.click()
    else:
        item.click()
        page.keyboard.press("Delete")
    confirm = find_visible_dialog(page, r"confirm|delete")
    confirm.get_by_role("button", name=re.compile(r"Delete|Confirm|OK|Yes", re.IGNORECASE)).first.click()
    poll_until(lambda: not created_path.exists(), timeout=5.0, desc="created_ui.cpp deleted")
    session.assert_no_errors()


# ===========================================================================
# F3: Multi-Tab Overlay Code Editor & Dirty Tracking (6 tests)
# ===========================================================================


@pytest.mark.tier1
@pytest.mark.feature("F3")
def test_t1_f03_01_multi_tab_open_switch_close_reopen(page_factory, server: CodeNovaServer, workspace: Path) -> None:
    _write_file(workspace, "a.cpp", "// FILE_A_CONTENT\nint a() { return 1; }\n")
    _write_file(workspace, "b.cpp", "// FILE_B_CONTENT\nint b() { return 2; }\n")
    _write_file(workspace, "c.h", "// FILE_C_HEADER\n#pragma once\n")
    session = page_factory(server)
    page = session.page

    for fname in ("a.cpp", "b.cpp", "c.h"):
        open_explorer_file(page, fname)
        page.get_by_role("tab", name=re.compile(re.escape(fname))).first.wait_for(state="visible", timeout=5000)

    page.get_by_role("tab", name=re.compile(r"a\.cpp")).first.click()
    assert "FILE_A_CONTENT" in get_editor_text(page)
    page.get_by_role("tab", name=re.compile(r"b\.cpp")).first.click()
    assert "FILE_B_CONTENT" in get_editor_text(page)

    close_btn = page.get_by_role("button", name=re.compile(r"Close b\.cpp", re.IGNORECASE))
    if is_locator_visible(close_btn, timeout=800):
        close_btn.first.click()
    else:
        page.keyboard.press("Control+W")
    poll_until(lambda: page.get_by_role("tab", name=re.compile(r"b\.cpp")).count() == 0, timeout=4.0, desc="tab closed")

    page.keyboard.press("Control+Shift+T")
    page.get_by_role("tab", name=re.compile(r"b\.cpp")).first.wait_for(state="visible", timeout=5000)
    assert "FILE_B_CONTENT" in get_editor_text(page)
    session.assert_no_errors()


@pytest.mark.tier1
@pytest.mark.feature("F3")
def test_t1_f03_02_dirty_indicator_save_and_session_restore(page_factory, server: CodeNovaServer, workspace: Path) -> None:
    _write_file(workspace, "main.cpp", "int main() { return 0; }\n")
    session = page_factory(server)
    page = session.page

    open_explorer_file(page, "main.cpp")
    set_editor_text(page, "int main() { return 99; }\n")

    tab = page.get_by_role("tab", name=re.compile(r"main\.cpp")).first
    poll_until(
        lambda: tab.get_attribute("data-dirty") == "true" or "•" in tab.inner_text() or "unsaved" in (tab.get_attribute("aria-label") or "").lower(),
        timeout=4.0,
        desc="dirty indicator visible",
    )

    page.keyboard.press("Control+S")
    poll_until(
        lambda: "return 99;" in (workspace / "main.cpp").read_text(encoding="utf-8"),
        timeout=5.0,
        desc="saved content on disk",
    )
    poll_until(
        lambda: tab.get_attribute("data-dirty") != "true" and "•" not in tab.inner_text(),
        timeout=4.0,
        desc="dirty indicator cleared",
    )

    page.reload(wait_until="domcontentloaded")
    page.get_by_role("tab", name=re.compile(r"main\.cpp")).first.wait_for(state="visible", timeout=8000)
    assert "return 99;" in get_editor_text(page)
    session.assert_no_errors()


@pytest.mark.tier1
@pytest.mark.feature("F3")
def test_t1_f03_03_overlay_editor_css_metric_parity(page_factory, server: CodeNovaServer, workspace: Path) -> None:
    lines = [f"// Line {i:03d}: " + ("constexpr int value_" + str(i) + " = " + str(i * 10) + "; ") * 3 for i in range(1, 160)]
    _write_file(workspace, "parity.cpp", "\n".join(lines) + "\n")
    session = page_factory(server)
    page = session.page

    open_explorer_file(page, "parity.cpp")
    get_editor_textarea(page).wait_for(state="visible", timeout=5000)

    metrics = measure_overlay_parity(page)
    assert metrics["ok"], metrics.get("error")
    assert not metrics["diffs"], f"Overlay CSS metric mismatch between <textarea> and <pre>: {metrics['diffs']}"

    scrolled = page.evaluate(
        """() => {
            const ta = document.querySelector('textarea[aria-label*="editor" i]');
            ta.scrollTop = 600;
            ta.scrollLeft = 180;
            ta.dispatchEvent(new Event('scroll', { bubbles: true }));
            return new Promise(resolve => requestAnimationFrame(() => {
                const pre = document.querySelector('pre code')?.parentElement || document.querySelector('pre');
                resolve({
                    taTop: ta.scrollTop, preTop: pre.scrollTop,
                    taLeft: ta.scrollLeft, preLeft: pre.scrollLeft
                });
            }));
        }"""
    )
    assert abs(scrolled["taTop"] - scrolled["preTop"]) <= 1.0, f"Vertical scroll desync: {scrolled}"
    assert abs(scrolled["taLeft"] - scrolled["preLeft"]) <= 1.0, f"Horizontal scroll desync: {scrolled}"
    session.assert_no_errors()


@pytest.mark.tier1
@pytest.mark.feature("F3")
def test_t1_f03_04_indent_smart_enter_autopairs_and_line_ops(page_factory, server: CodeNovaServer, workspace: Path) -> None:
    _write_file(workspace, "ops.cpp", "")
    session = page_factory(server)
    page = session.page

    open_explorer_file(page, "ops.cpp")
    ta = get_editor_textarea(page)
    ta.click()
    page.keyboard.type("int main() {")
    # Smart enter after opening brace should indent next line.
    page.keyboard.press("Enter")
    page.keyboard.type("return 0;")
    after_enter = get_editor_text(page)
    assert "return 0;" in after_enter
    lines = after_enter.splitlines()
    assert len(lines) >= 2 and lines[1].startswith((" ", "\t")), f"Expected smart indent after '{{': {after_enter!r}"

    # Auto-pair test.
    page.keyboard.press("End")
    page.keyboard.press("Enter")
    page.keyboard.type("(")
    assert "()" in get_editor_text(page), f"Expected auto-paired '()': {get_editor_text(page)!r}"

    # Comment toggle (Ctrl+/).
    page.keyboard.press("Control+/")
    assert "//" in get_editor_text(page), f"Expected '//' after Ctrl+/: {get_editor_text(page)!r}"

    # Duplicate line (Shift+Alt+Down) and move line (Alt+Up).
    before_dup = len(get_editor_text(page).splitlines())
    page.keyboard.press("Shift+Alt+ArrowDown")
    after_dup = len(get_editor_text(page).splitlines())
    assert after_dup == before_dup + 1, f"Expected line duplication {before_dup}->{before_dup+1}, got {after_dup}"

    ta.fill("line_one\nline_two\n")
    ta.evaluate("el => { el.selectionStart = el.selectionEnd = el.value.indexOf('line_two'); el.focus(); }")
    page.keyboard.press("Alt+ArrowUp")
    moved = get_editor_text(page).splitlines()
    assert moved[0] == "line_two" and moved[1] == "line_one", f"Alt+Up did not swap lines: {moved}"

    # Tab indent and Shift+Tab outdent.
    ta.fill("indent_me")
    ta.evaluate("el => { el.selectionStart = el.selectionEnd = 0; el.focus(); }")
    page.keyboard.press("Tab")
    indented = get_editor_text(page)
    assert indented.startswith((" ", "\t")) and "indent_me" in indented, f"Tab did not indent: {indented!r}"
    page.keyboard.press("Shift+Tab")
    outdented = get_editor_text(page)
    assert outdented == "indent_me", f"Shift+Tab did not outdent: {outdented!r}"
    session.assert_no_errors()


@pytest.mark.tier1
@pytest.mark.feature("F3")
def test_t1_f03_05_undo_redo_cursor_status_and_minimap(page_factory, server: CodeNovaServer, workspace: Path) -> None:
    _write_file(workspace, "undo.cpp", "int x = 1;\n")
    session = page_factory(server)
    page = session.page

    open_explorer_file(page, "undo.cpp")
    ta = get_editor_textarea(page)
    ta.click()
    page.keyboard.press("Control+End")
    page.keyboard.type("int y = 2;")
    ln, col = get_cursor_ln_col(page)
    assert ln >= 2 and col >= 10, f"Unexpected cursor after typing: Ln {ln}, Col {col}"

    page.keyboard.press("Control+Z")
    poll_until(lambda: "int y = 2;" not in get_editor_text(page), timeout=4.0, desc="undo removed typed text")
    page.keyboard.press("Control+Y")
    poll_until(lambda: "int y = 2;" in get_editor_text(page), timeout=4.0, desc="redo restored typed text")

    minimap = page.locator('[aria-label="Minimap"], .minimap, canvas.minimap').first
    minimap.wait_for(state="attached", timeout=5000)
    before_vis = minimap.is_visible()
    run_palette_command(page, "Toggle Minimap")
    poll_until(lambda: minimap.is_visible() != before_vis, timeout=4.0, desc="minimap toggle")
    session.assert_no_errors()


@pytest.mark.tier1
@pytest.mark.feature("F3")
def test_t1_f03_06_utf8_and_vietnamese_ime_composition(page_factory, server: CodeNovaServer, workspace: Path) -> None:
    _write_file(workspace, "vn.cpp", "")
    session = page_factory(server)
    page = session.page

    open_explorer_file(page, "vn.cpp")
    sample = "// Xin chào thế giới — lập trình C++\nint main() { return 0; }\n"
    ta = get_editor_textarea(page)
    ta.click()
    # Dispatch authentic IME composition events before committing text.
    page.evaluate(
        """(text) => {
            const el = document.querySelector('textarea[aria-label*="editor" i]');
            el.focus();
            el.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true, data: '' }));
            el.dispatchEvent(new CompositionEvent('compositionupdate', { bubbles: true, data: 'Xin chao' }));
            el.value = text;
            el.dispatchEvent(new CompositionEvent('compositionend', { bubbles: true, data: text }));
            el.dispatchEvent(new Event('input', { bubbles: true }));
        }""",
        sample,
    )
    page.keyboard.press("Control+S")
    poll_until(lambda: (workspace / "vn.cpp").read_text(encoding="utf-8") == sample, timeout=5.0, desc="UTF-8 saved")
    page.reload(wait_until="domcontentloaded")
    open_explorer_file(page, "vn.cpp")
    assert get_editor_text(page) == sample
    session.assert_no_errors()


# ===========================================================================
# F4: Find/Replace, Go-to-Line & Workspace Search (6 tests)
# ===========================================================================


@pytest.mark.tier1
@pytest.mark.feature("F4")
def test_t1_f04_01_api_workspace_search_plain(api: CodeNovaClient, workspace: Path) -> None:
    _write_file(workspace, "f1.cpp", "int a = 1;\nint novaToken42 = 10;\n")
    _write_file(workspace, "f2.cpp", "void f() { /* novaToken42 */ }\n")
    _write_file(workspace, "sub/f3.hpp", "constexpr int k = 0; // novaToken42\n")

    resp = api.get(
        "/api/fs/search",
        query={"q": "novaToken42", "caseSensitive": 0, "regex": 0, "maxResults": 200},
    )
    assert resp.status == 200
    matches = resp.json()["matches"]
    assert len(matches) == 3, f"Expected 3 matches, got {matches}"
    for m in matches:
        assert m["line"] >= 1 and m["col"] >= 1
        assert "novaToken42" in m["preview"]
        assert m["path"]


@pytest.mark.tier1
@pytest.mark.feature("F4")
def test_t1_f04_02_api_workspace_search_case_sensitive(api: CodeNovaClient, workspace: Path) -> None:
    _write_file(workspace, "cases.cpp", "int NovaVar = 1;\nint novavar = 2;\n")

    r_cs = api.get("/api/fs/search", query={"q": "NovaVar", "caseSensitive": 1, "regex": 0})
    assert r_cs.status == 200
    m_cs = r_cs.json()["matches"]
    assert len(m_cs) == 1 and m_cs[0]["line"] == 1

    r_ci = api.get("/api/fs/search", query={"q": "NovaVar", "caseSensitive": 0, "regex": 0})
    assert r_ci.status == 200
    assert len(r_ci.json()["matches"]) == 2


@pytest.mark.tier1
@pytest.mark.feature("F4")
def test_t1_f04_03_api_workspace_search_regex(api: CodeNovaClient, workspace: Path) -> None:
    _write_file(workspace, "rx.cpp", "int func_10();\nint func_ab();\nint func_20();\n")
    resp = api.get("/api/fs/search", query={"q": r"func_\d+", "caseSensitive": 0, "regex": 1})
    assert resp.status == 200
    matches = resp.json()["matches"]
    assert [m["line"] for m in matches] == [1, 3], f"Unexpected regex matches: {matches}"
    assert all(m["col"] == 5 for m in matches), f"Expected 1-based col=5: {matches}"


@pytest.mark.tier1
@pytest.mark.feature("F4")
def test_t1_f04_04_ui_find_and_replace_in_file(page_factory, server: CodeNovaServer, workspace: Path) -> None:
    _write_file(workspace, "find.cpp", "int alpha = 1;\nint ALPHA = 2;\nint alpha2 = alpha;\n")
    session = page_factory(server)
    page = session.page

    open_explorer_file(page, "find.cpp")
    page.keyboard.press("Control+F")
    find_input = page.get_by_role("textbox", name=re.compile(r"^Find", re.IGNORECASE)).first
    find_input.wait_for(state="visible", timeout=5000)
    find_input.fill("alpha")
    page.get_by_role("button", name=re.compile(r"Next Match", re.IGNORECASE)).first.click()

    page.keyboard.press("Control+H")
    repl_input = page.get_by_role("textbox", name=re.compile(r"^Replace", re.IGNORECASE)).first
    repl_input.wait_for(state="visible", timeout=5000)
    find_region = page.locator('#find-widget, [aria-label="Find and Replace"]').first
    case_ctrl = find_region.get_by_role("button", name=re.compile(r"Match Case", re.IGNORECASE)).first
    if not is_locator_visible(case_ctrl, timeout=1500):
        case_ctrl = page.locator(
            'button[aria-label*="Match Case" i], '
            '[role="button"][aria-label*="Match Case" i], '
            '[role="checkbox"][aria-label*="Match Case" i], '
            '[role="switch"][aria-label*="Match Case" i], '
            'button:has-text("Match Case")'
        ).first
    case_ctrl.wait_for(state="visible", timeout=5000)
    role = (case_ctrl.get_attribute("role") or "").lower()
    if role in ("checkbox", "switch"):
        if case_ctrl.get_attribute("aria-checked") != "true":
            case_ctrl.click()
    elif case_ctrl.get_attribute("aria-pressed") != "true":
        case_ctrl.click()
    repl_input.fill("beta")
    page.get_by_role("button", name=re.compile(r"Replace All", re.IGNORECASE)).first.click()

    page.keyboard.press("Control+S")
    poll_until(lambda: "beta" in (workspace / "find.cpp").read_text(encoding="utf-8"), timeout=5.0, desc="replace saved")
    saved = (workspace / "find.cpp").read_text(encoding="utf-8")
    assert "beta" in saved and "ALPHA" in saved and "alpha" not in saved, f"Unexpected case-sensitive replace result: {saved!r}"
    session.assert_no_errors()


@pytest.mark.tier1
@pytest.mark.feature("F4")
def test_t1_f04_05_ui_goto_line(page_factory, server: CodeNovaServer, workspace: Path) -> None:
    _write_file(workspace, "fifty.cpp", "\n".join(f"int v{i} = {i};" for i in range(1, 51)) + "\n")
    session = page_factory(server)
    page = session.page

    open_explorer_file(page, "fifty.cpp")
    page.keyboard.press("Control+G")
    dlg = find_visible_dialog(page, r"go to line")
    dlg.wait_for(state="visible", timeout=5000)
    page.keyboard.type("37")
    page.keyboard.press("Enter")
    poll_until(lambda: get_cursor_ln_col(page)[0] == 37, timeout=4.0, desc="cursor jumped to line 37")
    session.assert_no_errors()


@pytest.mark.tier1
@pytest.mark.feature("F4")
def test_t1_f04_06_ui_sidebar_search_click_to_jump(page_factory, server: CodeNovaServer, workspace: Path) -> None:
    _write_file(workspace, "first.cpp", "// home\n")
    target_lines = [f"int dummy_{i} = {i};" for i in range(1, 12)] + ["int targetJumpSymbol = 123;"]
    _write_file(workspace, "second.cpp", "\n".join(target_lines) + "\n")
    session = page_factory(server)
    page = session.page

    open_explorer_file(page, "first.cpp")
    click_activity_button(page, "Search")
    box = page.get_by_role("textbox", name=re.compile(r"Search Workspace|Search", re.IGNORECASE)).first
    box.wait_for(state="visible", timeout=5000)
    box.fill("targetJumpSymbol")
    box.press("Enter")

    hit = page.get_by_text(re.compile(r"targetJumpSymbol")).first
    hit.wait_for(state="visible", timeout=5000)
    hit.click()
    page.get_by_role("tab", name=re.compile(r"second\.cpp")).first.wait_for(state="visible", timeout=5000)
    poll_until(lambda: get_cursor_ln_col(page)[0] == 12, timeout=4.0, desc="search click jumped to line 12")
    session.assert_no_errors()


# ===========================================================================
# F5: Command Palette, Quick Open & Shortcuts (6 tests)
# ===========================================================================


@pytest.mark.tier1
@pytest.mark.feature("F5")
def test_t1_f05_01_command_palette_open_filter_and_theme(ui) -> None:
    page = ui.page
    before = get_workbench_theme_luminance(page)
    open_command_palette(page)
    page.keyboard.type("Theme")
    page.get_by_role("option", name=re.compile(r"Theme", re.IGNORECASE)).first.wait_for(state="visible", timeout=4000)
    page.keyboard.press("Enter")
    poll_until(lambda: abs(get_workbench_theme_luminance(page) - before) > 80, timeout=5.0, desc="theme changed")
    ui.assert_no_errors()


@pytest.mark.tier1
@pytest.mark.feature("F5")
def test_t1_f05_02_command_palette_lists_core_ide_commands(ui) -> None:
    page = ui.page
    dlg = open_command_palette(page)
    text = dlg.inner_text()
    required_keywords = ("Build", "Run", "Debug", "Format", "Doctor", "Sidebar", "Panel", "Minimap", "Theme", "Shortcut")
    missing = [kw for kw in required_keywords if kw.lower() not in text.lower()]
    assert not missing, f"Command Palette missing expected commands {missing}; saw:\n{text[:800]}"
    page.keyboard.press("Escape")
    ui.assert_no_errors()


@pytest.mark.tier1
@pytest.mark.feature("F5")
def test_t1_f05_03_quick_open_fuzzy_file_switch(page_factory, server: CodeNovaServer, workspace: Path) -> None:
    _write_file(workspace, "src/alpha_solver.cpp", "// ALPHA_SOLVER_FILE\nint solve() { return 1; }\n")
    _write_file(workspace, "include/beta_helper.hpp", "#pragma once\n")
    session = page_factory(server)
    page = session.page

    open_quick_open(page)
    page.keyboard.type("alsol")
    page.get_by_role("option", name=re.compile(r"alpha_solver\.cpp")).first.wait_for(state="visible", timeout=4000)
    page.keyboard.press("Enter")
    page.get_by_role("tab", name=re.compile(r"alpha_solver\.cpp")).first.wait_for(state="visible", timeout=5000)
    assert "ALPHA_SOLVER_FILE" in get_editor_text(page)
    session.assert_no_errors()


@pytest.mark.tier1
@pytest.mark.feature("F5")
def test_t1_f05_04_shortcuts_cheat_sheet_modal(ui) -> None:
    page = ui.page
    run_palette_command(page, "Shortcuts")
    dlg = find_visible_dialog(page, r"shortcut")
    dlg.wait_for(state="visible", timeout=5000)
    text = dlg.inner_text()
    for binding in ("Ctrl+Shift+P", "Ctrl+P", "Ctrl+F", "Ctrl+Shift+B", "F5", "F12", "Shift+Alt+F"):
        assert binding.lower() in text.lower(), f"Shortcuts modal missing {binding!r}"
    page.keyboard.press("Escape")
    ui.assert_no_errors()


@pytest.mark.tier1
@pytest.mark.feature("F5")
def test_t1_f05_05_palette_executes_toggle_layout_commands(
    page_factory, server: CodeNovaServer, workspace: Path
) -> None:
    _write_file(workspace, "minimap.cpp", "int main() {\n  return 0;\n}\n")
    session = page_factory(server)
    page = session.page
    open_explorer_file(page, "minimap.cpp")
    sidebar = page.locator('[aria-label="Sidebar"], [role="complementary"], aside').first
    was_vis = sidebar.is_visible()
    run_palette_command(page, "Toggle Sidebar")
    poll_until(lambda: sidebar.is_visible() != was_vis, timeout=4.0, desc="palette Toggle Sidebar")
    run_palette_command(page, "Toggle Sidebar")
    poll_until(lambda: sidebar.is_visible() == was_vis, timeout=4.0, desc="palette restore Sidebar")

    panel = page.locator('[aria-label="Bottom Panel"], [role="region"][aria-label*="Panel" i]').first
    panel.wait_for(state="attached", timeout=5000)
    panel_vis = panel.is_visible()
    run_palette_command(page, "Toggle Panel")
    poll_until(lambda: panel.is_visible() != panel_vis, timeout=4.0, desc="palette Toggle Panel")
    run_palette_command(page, "Toggle Panel")
    poll_until(lambda: panel.is_visible() == panel_vis, timeout=4.0, desc="palette restore Panel")

    minimap = page.locator('[aria-label="Minimap"], .minimap, canvas.minimap').first
    minimap.wait_for(state="attached", timeout=5000)
    mm_vis = minimap.is_visible()
    run_palette_command(page, "Toggle Minimap")
    poll_until(lambda: minimap.is_visible() != mm_vis, timeout=4.0, desc="palette Toggle Minimap")
    run_palette_command(page, "Toggle Minimap")
    poll_until(lambda: minimap.is_visible() == mm_vis, timeout=4.0, desc="palette restore Minimap")
    session.assert_no_errors()


@pytest.mark.tier1
@pytest.mark.feature("F5")
def test_t1_f05_06_palette_executes_doctor_modal(ui, api: CodeNovaClient) -> None:
    doc = api.get("/api/doctor").json()
    page = ui.page
    run_palette_command(page, "Doctor")
    dlg = find_visible_dialog(page, r"doctor|toolchain")
    dlg.wait_for(state="visible", timeout=5000)
    poll_until(
        lambda: "checking c++ toolchain" not in dlg.inner_text().lower(),
        timeout=10.0,
        desc="Doctor modal finished loading",
    )
    text = dlg.inner_text()
    if doc.get("compilers"):
        assert "g++" in text or "clang++" in text, f"Doctor modal missing compilers: {text[:400]}"
    assert "clangd" in text.lower() or "gdb" in text.lower()
    page.keyboard.press("Escape")
    ui.assert_no_errors()


# ===========================================================================
# F6: Integrated Real PTY Terminal (6 tests)
# ===========================================================================


@pytest.mark.tier1
@pytest.mark.feature("F6")
def test_t1_f06_01_ws_terminal_connect_and_echo_command(api: CodeNovaClient) -> None:
    with api.ws_connect("/ws/terminal?id=1") as ws:
        ws.send_json({"type": "data", "data": 'echo CNVA_PTY""_OK_99\r'})
        out = _pty_wait_for(ws, "CNVA_PTY_OK_99")
        assert "CNVA_PTY_OK_99" in out


@pytest.mark.tier1
@pytest.mark.feature("F6")
def test_t1_f06_02_ws_terminal_cwd_is_workspace(api: CodeNovaClient, workspace: Path) -> None:
    with api.ws_connect("/ws/terminal?id=2") as ws:
        ws.send_json({"type": "data", "data": "pwd\r"})
        out = _pty_wait_for(ws, str(workspace.resolve()))
        assert str(workspace.resolve()) in out


@pytest.mark.tier1
@pytest.mark.feature("F6")
def test_t1_f06_03_ws_terminal_ansi_sgr_colors(api: CodeNovaClient, ui) -> None:
    with api.ws_connect("/ws/terminal?id=3") as ws:
        ws.send_json({"type": "data", "data": "printf '\\033[3''2mGREEN''_OK\\033[0m\\n'\r"})
        out = _pty_wait_for(ws, "GREEN_OK")
        assert re.search(r"\x1b\[[0-9;]*32mGREEN_OK", out), f"Expected ANSI SGR 32m before GREEN_OK, got {out!r}"

    page = ui.page
    switch_bottom_tab(page, "Terminal")
    term = page.locator('[aria-label="Terminal"]:not([role="tab"]):not(button), .terminal').first
    term.wait_for(state="visible", timeout=5000)
    term.click()
    page.keyboard.type("printf '\\033[3''2mUI_GREEN''_OK\\033[0m\\n'")
    page.keyboard.press("Enter")
    poll_until(lambda: "UI_GREEN_OK" in term.inner_text(), timeout=8.0, desc="ANSI output in terminal UI")
    rendered = term.inner_text()
    assert "[32m" not in rendered, f"Raw ANSI escape sequence leaked into rendered terminal text: {rendered!r}"
    assert "\x1b" not in rendered, f"Raw ESC byte leaked into rendered terminal text: {rendered!r}"
    ui.assert_no_errors()


@pytest.mark.tier1
@pytest.mark.feature("F6")
def test_t1_f06_04_ws_terminal_resize_updates_pty_dims(api: CodeNovaClient) -> None:
    with api.ws_connect("/ws/terminal?id=4") as ws:
        ws.send_json({"type": "resize", "cols": 132, "rows": 42})
        time.sleep(0.15)
        ws.send_json({"type": "data", "data": "stty size\r"})
        out = _pty_wait_for(ws, "42 132")
        assert "42 132" in out


@pytest.mark.tier1
@pytest.mark.feature("F6")
def test_t1_f06_05_ws_terminal_ctrl_c_and_eof_exit(api: CodeNovaClient) -> None:
    with api.ws_connect("/ws/terminal?id=5") as ws:
        ws.send_json({"type": "data", "data": "sleep 30\r"})
        time.sleep(0.3)
        ws.send_json({"type": "data", "data": "\u0003"})
        time.sleep(0.2)
        ws.send_json({"type": "data", "data": 'echo AFTER""_INT\r'})
        _pty_wait_for(ws, "AFTER_INT", timeout=6.0)

        ws.send_json({"type": "data", "data": "exit 7\r"})
        msg, _ = ws.recv_until(lambda m: m.get("type") == "exit", timeout=6.0)
        assert msg["code"] == 7, f"Expected exit code 7, got {msg}"


@pytest.mark.tier1
@pytest.mark.feature("F6")
def test_t1_f06_06_ui_terminal_new_clear_kill_sessions(ui) -> None:
    page = ui.page
    switch_bottom_tab(page, "Terminal")
    term = page.locator('[aria-label="Terminal"]:not([role="tab"]):not(button), .terminal').first
    term.wait_for(state="visible", timeout=5000)
    term.click()
    page.keyboard.type('echo FIRST_TERM""_MARK')
    page.keyboard.press("Enter")
    poll_until(lambda: "FIRST_TERM_MARK" in term.inner_text(), timeout=8.0, desc="terminal output")

    page.get_by_role("button", name=re.compile(r"Clear Terminal", re.IGNORECASE)).first.click()
    poll_until(lambda: "FIRST_TERM_MARK" not in term.inner_text(), timeout=4.0, desc="terminal cleared")

    term_tabs = (
        page.locator(
            '[aria-label="Terminal"] [role="tab"]:not([role="tablist"][aria-label="Bottom Panel"] [role="tab"]):not([aria-label="Bottom Panel"] > [role="tab"]), '
            '.terminal-tabs [role="tab"], .terminal-tab, '
            '[aria-label*="Terminal" i][role="tab"]:not([aria-label="Terminal" i])'
        )
        .or_(page.get_by_role("tab", name=re.compile(r"^Terminal\s+\d+", re.IGNORECASE)))
        .filter(visible=True)
    )
    term_panes = page.locator("[data-terminal-id]")

    def _count_terminals() -> int:
        tab_count = term_tabs.count()
        return tab_count if tab_count > 0 else term_panes.count()

    before_count = _count_terminals()
    assert before_count >= 1, f"Expected at least 1 active terminal before New Terminal, got {before_count}"
    page.get_by_role("button", name=re.compile(r"New Terminal", re.IGNORECASE)).first.click()
    poll_until(lambda: _count_terminals() == before_count + 1, timeout=5.0, desc="new terminal tab opened")
    page.get_by_role("button", name=re.compile(r"Kill Terminal", re.IGNORECASE)).first.click()
    poll_until(lambda: _count_terminals() == before_count, timeout=5.0, desc="terminal tab killed")
    ui.assert_no_errors()


# ===========================================================================
# F7: Settings & Persistence (6 tests)
# ===========================================================================


@pytest.mark.tier1
@pytest.mark.feature("F7")
def test_t1_f07_01_settings_get_defaults_and_put_persists_file(api: CodeNovaClient, config_dir: Path) -> None:
    r_get = api.get("/api/settings")
    assert r_get.status == 200
    defaults = r_get.json()
    for key in EXPECTED_SETTINGS_KEYS:
        assert key in defaults, f"Missing settings key {key!r} in {defaults}"

    updated = {
        "theme": "light",
        "fontSize": 16,
        "tabSize": 2,
        "wordWrap": True,
        "minimap": False,
    }
    r_put = api.put("/api/settings", updated)
    assert r_put.status == 200
    saved = r_put.json()
    for k, v in updated.items():
        assert saved[k] == v

    on_disk = json.loads((config_dir / "settings.json").read_text(encoding="utf-8"))
    for k, v in updated.items():
        assert on_disk[k] == v


@pytest.mark.tier1
@pytest.mark.feature("F7")
def test_t1_f07_02_settings_persist_across_server_restart(
    server_factory, workspace: Path, config_dir: Path
) -> None:
    s1 = server_factory(ws=workspace, cfg=config_dir)
    c1 = s1.client()
    r = c1.put("/api/settings", {"theme": "light", "fontSize": 19, "tabSize": 8, "minimap": False})
    assert r.status == 200
    s1.stop()

    s2 = server_factory(ws=workspace, cfg=config_dir)
    c2 = s2.client()
    persisted = c2.get("/api/settings").json()
    assert persisted["theme"] == "light"
    assert persisted["fontSize"] == 19
    assert persisted["tabSize"] == 8
    assert persisted["minimap"] is False


@pytest.mark.tier1
@pytest.mark.feature("F7")
def test_t1_f07_03_ui_settings_modal_applies_immediately(page_factory, server: CodeNovaServer, workspace: Path) -> None:
    _write_file(workspace, "set.cpp", "int main() {\n\treturn 0;\n}\n")
    session = page_factory(server)
    page = session.page
    open_explorer_file(page, "set.cpp")

    dlg = open_settings_modal(page)
    font_inp = dlg.get_by_label(re.compile(r"font\s*size", re.IGNORECASE)).first
    font_inp.wait_for(state="visible", timeout=5000)
    font_inp.fill("18")
    tab_inp = dlg.get_by_label(re.compile(r"tab\s*size", re.IGNORECASE)).first
    tab_inp.wait_for(state="visible", timeout=5000)
    tab_inp.fill("2")
    save_btn = dlg.get_by_role("button", name=re.compile(r"Save|Apply", re.IGNORECASE)).first
    save_btn.wait_for(state="visible", timeout=5000)
    save_btn.click()

    poll_until(
        lambda: page.evaluate(
            "() => { const el = document.querySelector('textarea[aria-label*=\"editor\" i]'); return el ? parseFloat(getComputedStyle(el).fontSize) : null; }"
        ) == 18.0,
        timeout=5.0,
        desc="editor fontSize updated to 18px",
    )
    tab_size = page.evaluate(
        "() => { const el = document.querySelector('textarea[aria-label*=\"editor\" i]'); return el ? getComputedStyle(el).tabSize : ''; }"
    )
    assert str(tab_size).startswith("2"), f"Expected tab-size 2, got {tab_size!r}"
    session.assert_no_errors()


@pytest.mark.tier1
@pytest.mark.feature("F7")
def test_t1_f07_04_autosave_setting_persists_and_writes_disk(
    page_factory, server: CodeNovaServer, api: CodeNovaClient, workspace: Path
) -> None:
    _write_file(workspace, "auto.cpp", "int x = 1;\n")
    assert api.put("/api/settings", {"autoSave": True}).status == 200
    session = page_factory(server)
    page = session.page

    open_explorer_file(page, "auto.cpp")
    set_editor_text(page, "int x = 4242;\n")
    poll_until(
        lambda: "4242" in (workspace / "auto.cpp").read_text(encoding="utf-8"),
        timeout=6.0,
        desc="autoSave wrote edit to disk without Ctrl+S",
    )
    session.assert_no_errors()


@pytest.mark.tier1
@pytest.mark.feature("F7")
def test_t1_f07_05_cpp_settings_persist_and_influence_build(api: CodeNovaClient, workspace: Path) -> None:
    _write_file(
        workspace,
        "main.cpp",
        "#include <iostream>\nint main() { std::cout << CNOVA_TEST_FLAG << '\\n'; return 0; }\n",
    )
    r = api.put("/api/settings", {"cppStd": "c++20", "cppFlags": ["-DCNOVA_TEST_FLAG=77"]})
    assert r.status == 200

    build = _build_cpp(api, "main.cpp")
    assert build["success"] is True and build["exitCode"] == 0, build
    run_resp = api.post("/api/cpp/run", {"binaryPath": build["binaryPath"], "sync": True, "timeoutMs": 5000})
    assert run_resp.status == 200
    run = run_resp.json()
    assert run["exitCode"] == 0 and run["stdout"].strip() == "77"


@pytest.mark.tier1
@pytest.mark.feature("F7")
def test_t1_f07_06_recent_workspaces_recorded_and_persisted(server_factory, tmp_path: Path) -> None:
    cfg = tmp_path / "cfg"
    ws_a = tmp_path / "ws_a"
    ws_b = tmp_path / "ws_b"
    ws_a.mkdir()
    ws_b.mkdir()

    s1 = server_factory(ws=ws_a, cfg=cfg)
    c1 = s1.client()
    _open_workspace(c1, ws_b)
    s1.stop()

    s2 = server_factory(ws=ws_b, cfg=cfg)
    c2 = s2.client()
    recent_settings = {Path(p).resolve() for p in c2.get("/api/settings").json()["recentWorkspaces"]}
    recent_ws = {Path(p).resolve() for p in c2.get("/api/workspace").json()["recent"]}
    assert {ws_a.resolve(), ws_b.resolve()}.issubset(recent_settings)
    assert {ws_a.resolve(), ws_b.resolve()}.issubset(recent_ws)


# ===========================================================================
# F8: C++20/23 & Multi-Language Syntax Highlighting (6 tests)
# ===========================================================================


@pytest.mark.tier1
@pytest.mark.feature("F8")
def test_t1_f08_01_cpp20_23_deep_highlighting_tokens(page_factory, server: CodeNovaServer, workspace: Path) -> None:
    code = (
        "#include <vector>\n"
        "#include <string>\n"
        "namespace demo {\n"
        "// line comment\n"
        "/* block comment */\n"
        "constexpr auto fn = []() { return 0xFF + 0b1010 + 1'000'000; };\n"
        "std::string s = R\"(raw text)\";\n"
        "char ch = 'a';\n"
        "}\n"
    )
    _write_file(workspace, "modern.cpp", code)
    session = page_factory(server)
    page = session.page
    open_explorer_file(page, "modern.cpp")
    poll_until(lambda: len(get_highlight_token_classes(page)) >= 5, timeout=5.0, desc="C++20/23 highlight token classes")
    classes = get_highlight_token_classes(page)
    assert len(classes) >= 5, f"Expected >= 5 distinct C++ token classes, got {classes}"
    session.assert_no_errors()


@pytest.mark.tier1
@pytest.mark.feature("F8")
def test_t1_f08_02_c_and_python_highlighting(page_factory, server: CodeNovaServer, workspace: Path) -> None:
    _write_file(workspace, "sample.c", "#include <stdio.h>\n/* c */\nint main(void) { return 42; }\n")
    _write_file(workspace, "script.py", "# py comment\ndef greet(name):\n    return 'hi ' + str(123)\n")
    session = page_factory(server)
    page = session.page

    open_explorer_file(page, "sample.c")
    poll_until(lambda: re.search(r"\bC\b", get_status_bar_text(page)) is not None, timeout=4.0, desc="C language badge")
    assert len(get_highlight_token_classes(page)) >= 3

    open_explorer_file(page, "script.py")
    poll_until(lambda: "python" in get_status_bar_text(page).lower(), timeout=4.0, desc="Python language badge")
    assert len(get_highlight_token_classes(page)) >= 3
    session.assert_no_errors()


@pytest.mark.tier1
@pytest.mark.feature("F8")
def test_t1_f08_03_json_and_markdown_highlighting(page_factory, server: CodeNovaServer, workspace: Path) -> None:
    _write_file(workspace, "data.json", '{"name": "CodeNova", "count": 42, "ok": true}\n')
    _write_file(workspace, "NOTES.md", "# Title\n\nSome `code` and [link](README.md)\n")
    session = page_factory(server)
    page = session.page

    open_explorer_file(page, "data.json")
    poll_until(lambda: "json" in get_status_bar_text(page).lower(), timeout=4.0, desc="JSON language badge")
    assert len(get_highlight_token_classes(page)) >= 2

    open_explorer_file(page, "NOTES.md")
    poll_until(lambda: "markdown" in get_status_bar_text(page).lower(), timeout=4.0, desc="Markdown language badge")
    assert len(get_highlight_token_classes(page)) >= 2
    session.assert_no_errors()


@pytest.mark.tier1
@pytest.mark.feature("F8")
def test_t1_f08_04_makefile_cmake_and_shell_highlighting(page_factory, server: CodeNovaServer, workspace: Path) -> None:
    _write_file(workspace, "Makefile", "all:\n\tg++ -std=c++20 main.cpp -o app\n")
    _write_file(workspace, "CMakeLists.txt", "cmake_minimum_required(VERSION 3.20)\nproject(Nova)\n")
    _write_file(workspace, "build.sh", "#!/usr/bin/env bash\necho 'building'\n")
    session = page_factory(server)
    page = session.page

    for fname, label in (("Makefile", "make"), ("CMakeLists.txt", "cmake"), ("build.sh", "shell")):
        open_explorer_file(page, fname)
        poll_until(
            lambda l=label: l in (sb := get_status_bar_text(page).lower())
            or (l == "shell" and ("bash" in sb or re.search(r"\bsh\b", sb) is not None)),
            timeout=4.0,
            desc=f"{fname} badge",
        )
        assert len(get_highlight_token_classes(page)) >= 1
    session.assert_no_errors()


@pytest.mark.tier1
@pytest.mark.feature("F8")
def test_t1_f08_05_html_css_js_highlighting(page_factory, server: CodeNovaServer, workspace: Path) -> None:
    _write_file(workspace, "index.html", "<!doctype html><html><body><h1>Hi</h1></body></html>\n")
    _write_file(workspace, "style.css", "body { color: #fff; font-size: 14px; }\n")
    _write_file(workspace, "app.js", "const answer = 42; // comment\nfunction go() { return 'ok'; }\n")
    session = page_factory(server)
    page = session.page

    for fname, label in (("index.html", "html"), ("style.css", "css"), ("app.js", "javascript")):
        open_explorer_file(page, fname)
        poll_until(lambda l=label: l in get_status_bar_text(page).lower() or (l == "javascript" and "js" in get_status_bar_text(page).lower()), timeout=4.0, desc=f"{fname} badge")
        assert len(get_highlight_token_classes(page)) >= 2
    session.assert_no_errors()


@pytest.mark.tier1
@pytest.mark.feature("F8")
def test_t1_f08_06_api_read_language_autodetect_all_extensions(api: CodeNovaClient, workspace: Path) -> None:
    cases = {
        "a.cpp": ("cpp", "c++"),
        "a.hpp": ("cpp", "c++"),
        "a.c": ("c",),
        "a.py": ("python", "py"),
        "a.json": ("json",),
        "a.md": ("markdown", "md"),
        "Makefile": ("make", "makefile"),
        "CMakeLists.txt": ("cmake",),
        "a.sh": ("shell", "bash", "sh"),
        "a.html": ("html",),
        "a.css": ("css",),
        "a.js": ("javascript", "js"),
    }
    for rel, allowed in cases.items():
        _write_file(workspace, rel, "x\n")
        resp = api.get("/api/fs/read", query={"path": rel})
        assert resp.status == 200, f"read {rel} failed: {resp.text}"
        lang = str(resp.json().get("language", "")).lower()
        assert any(a == lang or a in lang for a in allowed), f"{rel}: got language={lang!r}, expected one of {allowed}"


# ===========================================================================
# F9: C++ Toolchain Doctor, codenova.json & Project Templates (6 tests)
# ===========================================================================


@pytest.mark.tier1
@pytest.mark.feature("F9")
def test_t1_f09_01_api_doctor_full_schema_and_smoketest(api: CodeNovaClient) -> None:
    resp = api.get("/api/doctor")
    assert resp.status == 200
    doc = resp.json()
    assert doc["status"] == "ok", f"Expected status='ok' with g++ installed, got {doc}"
    assert isinstance(doc["compilers"], list) and len(doc["compilers"]) >= 1
    assert any(c.get("smokeTestOk") is True and c.get("name") and c.get("path") and c.get("version") for c in doc["compilers"])
    tools = doc["tools"]
    assert isinstance(tools, dict)
    for key in EXPECTED_DOCTOR_TOOLS:
        assert key in tools, f"Missing tools.{key} in /api/doctor: {tools}"
    assert isinstance(doc["browsers"], list)


@pytest.mark.tier1
@pytest.mark.feature("F9")
def test_t1_f09_02_cli_doctor_text_and_json(installed_app: InstalledApp) -> None:
    env = installed_app.env.make_env()
    r_txt = subprocess.run([str(installed_app.binary), "--doctor"], env=env, text=True, capture_output=True, timeout=30)
    assert r_txt.returncode == 0, r_txt.stderr
    assert re.search(r"g\+\+|clang\+\+|compiler|toolchain", r_txt.stdout, re.IGNORECASE)

    r_json = subprocess.run([str(installed_app.binary), "--doctor", "--json"], env=env, text=True, capture_output=True, timeout=30)
    assert r_json.returncode == 0, r_json.stderr
    data = json.loads(r_json.stdout)
    assert "compilers" in data and "tools" in data and "status" in data
    for key in EXPECTED_DOCTOR_TOOLS:
        assert key in data["tools"]


@pytest.mark.tier1
@pytest.mark.feature("F9")
def test_t1_f09_03_cpp_config_codenova_json_roundtrip(api: CodeNovaClient, workspace: Path) -> None:
    cfg = {
        "version": 1,
        "language": "cpp",
        "compiler": "auto",
        "std": "c++20",
        "flags": ["-Wall", "-Wextra", "-g"],
        "includeDirs": ["include"],
        "sources": ["auto"],
        "links": [],
        "output": f".codenova/build/app{exe_suffix()}",
        "args": ["--sample"],
        "cwd": ".",
    }
    r_put = api.put("/api/cpp/config", cfg)
    assert r_put.status == 200, r_put.text
    on_disk = json.loads((workspace / "codenova.json").read_text(encoding="utf-8"))
    for k in EXPECTED_CODENOVA_CONFIG_KEYS:
        assert on_disk[k] == cfg[k], f"Mismatch for {k}: disk={on_disk.get(k)!r} vs {cfg[k]!r}"

    r_get = api.get("/api/cpp/config")
    assert r_get.status == 200
    got = r_get.json()
    for k in EXPECTED_CODENOVA_CONFIG_KEYS:
        assert got[k] == cfg[k]


@pytest.mark.tier1
@pytest.mark.feature("F9")
def test_t1_f09_04_new_cpp_template_hello(api: CodeNovaClient, tmp_path: Path) -> None:
    parent = tmp_path / "projects"
    parent.mkdir()
    created = _create_cpp_project(api, parent, "my_hello", "hello")
    proj_dir = Path(created["workspace"])
    assert (proj_dir / "codenova.json").is_file()
    assert any(p.endswith(".cpp") for p in created["files"])

    _open_workspace(api, proj_dir)
    build = _build_cpp(api)
    assert build["success"] is True and build["exitCode"] == 0, build
    run = api.post("/api/cpp/run", {"binaryPath": build["binaryPath"], "sync": True, "timeoutMs": 5000}).json()
    assert run["exitCode"] == 0 and run["stdout"].strip() != ""


@pytest.mark.tier1
@pytest.mark.feature("F9")
def test_t1_f09_05_new_cpp_template_multifile(api: CodeNovaClient, tmp_path: Path) -> None:
    parent = tmp_path / "projects"
    parent.mkdir()
    created = _create_cpp_project(api, parent, "my_multi", "multifile")
    proj_dir = Path(created["workspace"])
    assert (proj_dir / "codenova.json").is_file()
    cpp_files = [f for f in created["files"] if f.endswith(".cpp")]
    hdr_files = [f for f in created["files"] if f.endswith((".h", ".hpp"))]
    assert len(cpp_files) >= 2 and len(hdr_files) >= 1, f"Expected multi-file template, got {created['files']}"

    _open_workspace(api, proj_dir)
    build = _build_cpp(api)
    assert build["success"] is True and build["exitCode"] == 0, build
    run = api.post("/api/cpp/run", {"binaryPath": build["binaryPath"], "sync": True, "timeoutMs": 5000}).json()
    assert run["exitCode"] == 0 and run["stdout"].strip() != ""


@pytest.mark.tier1
@pytest.mark.feature("F9")
def test_t1_f09_06_new_cpp_template_algo_and_ui_wizard(
    api: CodeNovaClient, page_factory, server: CodeNovaServer, tmp_path: Path
) -> None:
    parent = tmp_path / "algo_parent"
    parent.mkdir()
    created = _create_cpp_project(api, parent, "my_algo", "algo")
    proj_dir = Path(created["workspace"])
    assert (proj_dir / "codenova.json").is_file()
    _open_workspace(api, proj_dir)
    build = _build_cpp(api)
    assert build["success"] is True and build["exitCode"] == 0, build
    run = api.post(
        "/api/cpp/run",
        {"binaryPath": build["binaryPath"], "stdin": "3\n1 2 3\n", "sync": True, "timeoutMs": 5000},
    ).json()
    assert run["exitCode"] == 0

    # Also verify UI New C++ Project wizard modal exposes templates.
    session = page_factory(server)
    page = session.page
    run_palette_command(page, "New C++ Project")
    dlg = find_visible_dialog(page, r"new c\+\+ project")
    dlg.wait_for(state="visible", timeout=5000)
    text = dlg.inner_text().lower()
    assert "hello" in text and "multifile" in text and "algo" in text
    page.keyboard.press("Escape")
    session.assert_no_errors()


# ===========================================================================
# F10: C++ Build, Run, Stdin/Args & Stop Control (6 tests)
# ===========================================================================


@pytest.mark.tier1
@pytest.mark.feature("F10")
def test_t1_f10_01_single_cpp_zero_config_build(api: CodeNovaClient, workspace: Path) -> None:
    _write_file(workspace, "main.cpp", "#include <iostream>\nint main(){ std::cout << \"ZERO_CFG\\n\"; }\n")
    assert not (workspace / "codenova.json").exists()
    build = _build_cpp(api)
    assert build["jobId"]
    assert extract_command_str(build["command"]).strip() != ""
    assert build["success"] is True and build["exitCode"] == 0
    assert build["durationMs"] >= 0
    bin_path = Path(build["binaryPath"])
    if not bin_path.is_absolute():
        bin_path = workspace / bin_path
    assert bin_path.is_file() and os.access(bin_path, os.X_OK)
    errs = [d for d in build["diagnostics"] if d.get("severity") == "error"]
    assert errs == []


@pytest.mark.tier1
@pytest.mark.feature("F10")
def test_t1_f10_02_multifile_build_with_codenova_json(api: CodeNovaClient, workspace: Path) -> None:
    _write_file(workspace, "include/math_util.hpp", "#pragma once\nint mul(int a, int b);\n")
    _write_file(workspace, "src/math_util.cpp", "#include \"math_util.hpp\"\nint mul(int a, int b) { return a * b; }\n")
    _write_file(
        workspace,
        "src/main.cpp",
        "#include <iostream>\n#include \"math_util.hpp\"\nint main(){ std::cout << mul(6, 7) << '\\n'; }\n",
    )
    api.put(
        "/api/cpp/config",
        {
            "version": 1,
            "language": "cpp",
            "compiler": "auto",
            "std": "c++20",
            "flags": ["-Wall", "-Wextra", "-g"],
            "includeDirs": ["include"],
            "sources": ["auto"],
            "links": [],
            "output": f".codenova/build/app{exe_suffix()}",
            "args": [],
            "cwd": ".",
        },
    )
    build = _build_cpp(api)
    assert build["success"] is True and build["exitCode"] == 0, build
    run = api.post("/api/cpp/run", {"binaryPath": build["binaryPath"], "sync": True, "timeoutMs": 5000}).json()
    assert run["exitCode"] == 0 and run["stdout"].strip() == "42"


@pytest.mark.tier1
@pytest.mark.feature("F10")
def test_t1_f10_03_run_sync_with_args_and_stdin(api: CodeNovaClient, workspace: Path) -> None:
    _write_file(
        workspace,
        "echo_io.cpp",
        (
            "#include <iostream>\n#include <string>\n"
            "int main(int argc, char** argv) {\n"
            "  for (int i = 1; i < argc; ++i) std::cout << \"ARG:\" << argv[i] << '\\n';\n"
            "  std::string line; std::getline(std::cin, line);\n"
            "  std::cout << \"IN:\" << line << '\\n';\n"
            "  return 0;\n"
            "}\n"
        ),
    )
    build = _build_cpp(api, "echo_io.cpp")
    assert build["success"] is True
    resp = api.post(
        "/api/cpp/run",
        {
            "binaryPath": build["binaryPath"],
            "args": ["foo", "bar baz"],
            "stdin": "hello stdin\n",
            "timeoutMs": 5000,
            "sync": True,
        },
    )
    assert resp.status == 200
    data = resp.json()
    assert data["exitCode"] == 0 and data["timedOut"] is False and data["durationMs"] >= 0
    assert "ARG:foo" in data["stdout"]
    assert "ARG:bar baz" in data["stdout"]
    assert "IN:hello stdin" in data["stdout"]


@pytest.mark.tier1
@pytest.mark.feature("F10")
def test_t1_f10_04_run_async_ws_stream_and_live_stdin(api: CodeNovaClient, workspace: Path) -> None:
    _write_file(
        workspace,
        "interactive.cpp",
        (
            "#include <iostream>\n#include <string>\n"
            "int main() {\n"
            "  std::string s; std::getline(std::cin, s);\n"
            "  std::cout << \"GOT:\" << s << std::endl;\n"
            "  return 0;\n"
            "}\n"
        ),
    )
    build = _build_cpp(api, "interactive.cpp")
    assert build["success"] is True
    with api.ws_connect("/ws/events") as ws:
        run = api.post("/api/cpp/run", {"binaryPath": build["binaryPath"], "sync": False, "timeoutMs": 8000}).json()
        jid = run["jobId"]
        ws.send_json({"type": "run_stdin", "jobId": jid, "data": "live_input\n"})
        out_chunks: List[str] = []

        def _done(m: Dict[str, Any]) -> bool:
            if m.get("type") == "run_out" and m.get("jobId") == jid:
                out_chunks.append(str(m.get("data", "")))
            return m.get("type") == "run_exit" and m.get("jobId") == jid

        exit_msg, _ = ws.recv_until(_done, timeout=8.0)
        assert exit_msg["exitCode"] == 0 and exit_msg["timedOut"] is False
        assert "GOT:live_input" in "".join(out_chunks)


@pytest.mark.tier1
@pytest.mark.feature("F10")
def test_t1_f10_05_stop_running_job_via_api(api: CodeNovaClient, workspace: Path) -> None:
    _write_file(
        workspace,
        "sleeper.cpp",
        "#include <iostream>\n#include <unistd.h>\nint main(){ std::cout << getpid() << std::endl; sleep(60); }\n",
    )
    build = _build_cpp(api, "sleeper.cpp")
    assert build["success"] is True
    with api.ws_connect("/ws/events") as ws:
        jid = api.post("/api/cpp/run", {"binaryPath": build["binaryPath"], "sync": False, "timeoutMs": 60000}).json()["jobId"]
        out_buf: List[str] = []

        def _got_pid(m: Dict[str, Any]) -> bool:
            if m.get("type") == "run_out" and m.get("jobId") == jid:
                out_buf.append(str(m.get("data", "")))
                return re.search(r"(\d+)\s*\r?\n", "".join(out_buf)) is not None
            return False

        ws.recv_until(_got_pid, timeout=5.0)
        m_pid = re.search(r"(\d+)\s*\r?\n", "".join(out_buf))
        assert m_pid, f"Failed to parse child PID from {''.join(out_buf)!r}"
        child_pid = int(m_pid.group(1))
        stop_resp = api.post("/api/cpp/stop", {"jobId": jid})
        assert stop_resp.status == 200
        sdata = stop_resp.json()
        assert sdata["ok"] is True and sdata["stopped"] >= 1
        ws.recv_until(lambda m: m.get("type") == "run_exit" and m.get("jobId") == jid, timeout=4.0)
        assert wait_pid_dead(child_pid, timeout=3.0), f"Stopped job PID {child_pid} still alive"


@pytest.mark.tier1
@pytest.mark.feature("F10")
def test_t1_f10_06_ui_build_run_stdin_args_and_output_panel(
    page_factory, server: CodeNovaServer, workspace: Path
) -> None:
    _write_file(
        workspace,
        "ui_run.cpp",
        (
            "#include <iostream>\n#include <string>\n"
            "int main(int argc, char** argv) {\n"
            "  std::string s; std::getline(std::cin, s);\n"
            "  std::cout << \"UI_OK:\" << (argc > 1 ? argv[1] : \"none\") << \":\" << s << std::endl;\n"
            "  return 0;\n"
            "}\n"
        ),
    )
    session = page_factory(server)
    page = session.page
    open_explorer_file(page, "ui_run.cpp")

    switch_bottom_tab(page, "Run I/O")
    args_box = page.get_by_role("textbox", name=re.compile(r"Program Arguments|Arguments", re.IGNORECASE)).first
    args_box.wait_for(state="visible", timeout=5000)
    args_box.fill("arg77")
    stdin_box = page.get_by_role("textbox", name=re.compile(r"Standard Input|Stdin", re.IGNORECASE)).first
    stdin_box.wait_for(state="visible", timeout=5000)
    stdin_box.fill("hello_ui\n")

    page.keyboard.press("Control+Shift+B")
    switch_bottom_tab(page, "Output")
    out_panel = page.locator('[aria-label="Output"], [aria-label="Bottom Panel"], .panel, #bottom-panel').first
    poll_until(lambda: re.search(r"success|built|exit\s*0|succeeded", out_panel.inner_text(), re.IGNORECASE), timeout=20.0, desc="build success in output")

    page.keyboard.press("Control+F5")
    poll_until(lambda: "UI_OK:arg77:hello_ui" in out_panel.inner_text(), timeout=15.0, desc="run output with arg77 + stdin visible")

    # Change args before F5 so the second run cannot pass on stale Output panel text.
    switch_bottom_tab(page, "Run I/O")
    args_box.wait_for(state="visible", timeout=5000)
    args_box.fill("arg88")
    switch_bottom_tab(page, "Output")
    page.keyboard.press("F5")
    poll_until(lambda: "UI_OK:arg88:hello_ui" in out_panel.inner_text(), timeout=20.0, desc="build & run output with arg88 + stdin visible")
    session.assert_no_errors()


# ===========================================================================
# F11: Compiler Diagnostics, Problems Panel, Format & Symbol Outline (6 tests)
# ===========================================================================


@pytest.mark.tier1
@pytest.mark.feature("F11")
def test_t1_f11_01_build_parses_gcc_errors_and_ws_build_done(api: CodeNovaClient, workspace: Path) -> None:
    _write_file(workspace, "broken.cpp", "int main() {\n  int x = \"oops\";\n  return x;\n}\n")
    with api.ws_connect("/ws/events") as ws:
        build = _build_cpp(api, "broken.cpp")
        assert build["success"] is False and build["exitCode"] != 0
        errs = [d for d in build["diagnostics"] if d.get("severity") == "error"]
        assert errs, f"Expected parsed error diagnostics, got {build}"
        first = errs[0]
        assert "broken.cpp" in first["file"]
        assert first["line"] == 2 and first["col"] >= 1
        assert first["message"].strip() != ""
        done_msg, _ = ws.recv_until(
            lambda m: m.get("type") == "build_done" and m.get("jobId") == build["jobId"], timeout=5.0
        )
        assert done_msg["success"] is False and done_msg["exitCode"] == build["exitCode"]


@pytest.mark.tier1
@pytest.mark.feature("F11")
def test_t1_f11_02_build_parses_warnings_and_multiline_notes(api: CodeNovaClient, workspace: Path) -> None:
    _write_file(
        workspace,
        "notes.cpp",
        (
            "void foo(int x);\n"
            "void foo(double x, int y);\n"
            "int main() {\n"
            "  int unused_var = 5;\n"
            "  foo(\"bad\");\n"
            "  return 0;\n"
            "}\n"
        ),
    )
    build = _build_cpp(api, "notes.cpp")
    assert build["success"] is False
    severities = {d.get("severity") for d in build["diagnostics"]}
    assert "error" in severities and "warning" in severities, f"Diagnostics missing error/warning: {build['diagnostics']}"
    assert "note" in severities, f"Expected candidate overload 'note' diagnostics: {build['diagnostics']}"


@pytest.mark.tier1
@pytest.mark.feature("F11")
def test_t1_f11_03_cpp_format_via_clang_format(api: CodeNovaClient) -> None:
    messy = "int   main(){int x=1;if(x){return   0;}return 1;}"
    resp = api.post("/api/cpp/format", {"path": "main.cpp", "content": messy})
    assert resp.status == 200
    data = resp.json()
    assert isinstance(data["available"], bool)
    if shutil.which("clang-format"):
        assert data["available"] is True
        assert data["formatted"] != messy and "\n" in data["formatted"]
    else:
        assert data["available"] is False


@pytest.mark.tier1
@pytest.mark.feature("F11")
def test_t1_f11_04_cpp_symbols_outline_api(api: CodeNovaClient, workspace: Path) -> None:
    _write_file(
        workspace,
        "sym.cpp",
        (
            "namespace math {\n"
            "struct Vec {\n"
            "  int length() const { return 3; }\n"
            "};\n"
            "int helper(int a) { return a + 1; }\n"
            "}\n"
            "int main() { return math::helper(1); }\n"
        ),
    )
    resp = api.get("/api/cpp/symbols", query={"path": "sym.cpp"})
    assert resp.status == 200
    symbols = resp.json()["symbols"]
    names = {s["name"] for s in symbols}
    for expected in ("math", "Vec", "length", "helper", "main"):
        assert any(expected in n for n in names), f"Missing symbol {expected!r} in {symbols}"
    for s in symbols:
        assert s["line"] >= 1 and s["col"] >= 1 and s["kind"]


@pytest.mark.tier1
@pytest.mark.feature("F11")
def test_t1_f11_05_cpp_lint_api_contract(api: CodeNovaClient, workspace: Path) -> None:
    _write_file(workspace, "lint.cpp", "int main() { int a = 1; return 0; }\n")
    resp = api.post("/api/cpp/lint", {"path": "lint.cpp"}, timeout=30.0)
    assert resp.status == 200
    data = resp.json()
    assert isinstance(data["available"], bool)
    assert isinstance(data["diagnostics"], list)
    if data["available"]:
        assert data.get("tool")
    else:
        assert data.get("tool") in (None, "", "none")


@pytest.mark.tier1
@pytest.mark.feature("F11")
def test_t1_f11_06_ui_problems_gutter_jump_outline_and_format(
    api: CodeNovaClient, page_factory, server: CodeNovaServer, workspace: Path
) -> None:
    original_prob = "int helper(){return 1;}\nint main(){\n  int x = \"err\";\n  return helper();\n}\n"
    _write_file(workspace, "prob.cpp", original_prob)
    has_cf = tool_is_available(api.get("/api/doctor").json()["tools"].get("clangFormat"))
    session = page_factory(server)
    page = session.page
    open_explorer_file(page, "prob.cpp")
    page.keyboard.press("Control+Shift+B")

    switch_bottom_tab(page, "Problems")
    prob_list = page.get_by_role("list", name=re.compile(r"Problems", re.IGNORECASE)).first
    poll_until(lambda: "prob.cpp" in prob_list.inner_text() or "error" in prob_list.inner_text().lower(), timeout=15.0, desc="Problems entry")
    prob_item = prob_list.get_by_text(re.compile(r"prob\.cpp|:3|error", re.IGNORECASE)).first
    prob_item.click()
    poll_until(lambda: get_cursor_ln_col(page)[0] == 3, timeout=4.0, desc="clicked problem jumped to line 3")

    dlg = open_symbol_outline(page)
    outline_txt = dlg.inner_text()
    assert "main" in outline_txt and "helper" in outline_txt, f"Expected both main and helper in outline: {outline_txt!r}"
    page.keyboard.press("Escape")

    get_editor_textarea(page).click()
    page.keyboard.press("Shift+Alt+F")
    if has_cf:
        poll_until(lambda: get_editor_text(page) != original_prob, timeout=5.0, desc="Shift+Alt+F formatted prob.cpp")
        page.keyboard.press("Control+S")
        poll_until(
            lambda: (workspace / "prob.cpp").read_text(encoding="utf-8") != original_prob,
            timeout=5.0,
            desc="formatted prob.cpp saved",
        )
    else:
        page.wait_for_timeout(300)
    session.assert_no_errors()


# ===========================================================================
# F12: clangd LSP C++ Intelligence (6 tests)
# ===========================================================================


@pytest.mark.tier1
@pytest.mark.feature("F12")
def test_t1_f12_01_lsp_status_schema(api: CodeNovaClient) -> None:
    resp = api.get("/api/lsp/status")
    assert resp.status == 200
    status = resp.json()
    assert isinstance(status["available"], bool)
    assert isinstance(status["running"], bool)
    if shutil.which("clangd") or shutil.which("clangd-18"):
        assert status["available"] is True
    else:
        assert status["available"] is False


@pytest.mark.tier1
@pytest.mark.feature("F12")
def test_t1_f12_02_auto_generates_compile_flags_txt(api: CodeNovaClient, workspace: Path) -> None:
    _write_file(workspace, "main.cpp", "int main() { return 0; }\n")
    status = api.get("/api/lsp/status").json()
    api.post("/api/lsp/diagnostics", {"path": "main.cpp", "content": "int main() { return 0; }\n"}, timeout=20.0)
    if status["available"]:
        flags = workspace / "compile_flags.txt"
        poll_until(lambda: flags.is_file(), timeout=8.0, desc="compile_flags.txt auto-generated")
        assert "-std=" in flags.read_text(encoding="utf-8")
    else:
        # Without clangd, graceful no-op must leave workspace clean and server healthy.
        assert api.get("/api/health", auth="none").status == 200


@pytest.mark.tier1
@pytest.mark.feature("F12")
def test_t1_f12_03_lsp_completion_1based_line_col(api: CodeNovaClient, workspace: Path) -> None:
    src = "struct Point { int alphaX; int betaY; };\nint main() {\n  Point p;\n  p.\n}\n"
    _write_file(workspace, "comp.cpp", src)
    resp = api.post(
        "/api/lsp/completion",
        {"path": "comp.cpp", "line": 4, "col": 5, "content": src},
        timeout=20.0,
    )
    assert resp.status == 200
    data = resp.json()
    assert data["source"] in ("clangd", "symbols")
    assert isinstance(data["items"], list)
    labels = {item["label"] for item in data["items"]}
    if data["source"] == "clangd":
        assert "alphaX" in labels and "betaY" in labels, f"clangd completion missing fields: {labels}"
    else:
        assert all("label" in it and "kind" in it for it in data["items"])


@pytest.mark.tier1
@pytest.mark.feature("F12")
def test_t1_f12_04_lsp_hover_1based_line_col(api: CodeNovaClient, workspace: Path) -> None:
    src = "int computeSum(int a, int b) { return a + b; }\nint main() { return computeSum(1, 2); }\n"
    _write_file(workspace, "hov.cpp", src)
    resp = api.post(
        "/api/lsp/hover",
        {"path": "hov.cpp", "line": 2, "col": 22, "content": src},
        timeout=20.0,
    )
    assert resp.status == 200
    data = resp.json()
    assert isinstance(data["available"], bool)
    assert "source" in data
    if api.get("/api/lsp/status").json()["available"]:
        assert data["available"] is True
        assert "int" in str(data.get("contents", "")).lower()
    else:
        assert data["available"] is False


@pytest.mark.tier1
@pytest.mark.feature("F12")
def test_t1_f12_05_lsp_definition_1based_line_col(api: CodeNovaClient, workspace: Path) -> None:
    src = "int helperDef(int n) { return n * 2; }\nint main() { return helperDef(5); }\n"
    _write_file(workspace, "def.cpp", src)
    resp = api.post(
        "/api/lsp/definition",
        {"path": "def.cpp", "line": 2, "col": 22, "content": src},
        timeout=20.0,
    )
    assert resp.status == 200
    data = resp.json()
    assert isinstance(data["available"], bool)
    assert isinstance(data["locations"], list)
    if api.get("/api/lsp/status").json()["available"]:
        assert data["available"] is True and len(data["locations"]) >= 1
        loc = data["locations"][0]
        assert "def.cpp" in loc["path"] and loc["line"] == 1 and loc["col"] >= 1
    else:
        assert data["available"] is False


@pytest.mark.tier1
@pytest.mark.feature("F12")
def test_t1_f12_06_lsp_diagnostics_and_ui_f12_ctrl_space(
    api: CodeNovaClient, page_factory, server: CodeNovaServer, workspace: Path
) -> None:
    broken = "int helper(int x) { return x; }\nint main() { int a = \"bad\"; return helper(1); }\n"
    _write_file(workspace, "lsp_d.cpp", broken)
    status = api.get("/api/lsp/status").json()
    with api.ws_connect("/ws/events") as ws:
        resp = api.post("/api/lsp/diagnostics", {"path": "lsp_d.cpp", "content": broken}, timeout=20.0)
        assert resp.status == 200
        data = resp.json()
        assert data["source"] in ("clangd", "none")
        assert isinstance(data["diagnostics"], list)
        if status["available"]:
            assert data["source"] == "clangd"
            ws.recv_until(lambda m: m.get("type") == "lsp_diagnostics", timeout=8.0)

    session = page_factory(server)
    page = session.page
    open_explorer_file(page, "lsp_d.cpp")
    ta = get_editor_textarea(page)
    ta.click()
    comp_offset = broken.index("helper(1)") + 3
    ta.evaluate("(el, offset) => { el.selectionStart = el.selectionEnd = offset; el.focus(); }", comp_offset)
    page.keyboard.press("Control+Space")
    if status["available"]:
        page.locator('[role="listbox"]:visible, .completion-popup:visible, .suggest-widget:visible').first.wait_for(
            state="visible", timeout=5000
        )
    else:
        page.wait_for_timeout(200)
    page.keyboard.press("Escape")

    def_offset = broken.index("helper(1)") + 2
    ta.evaluate("(el, offset) => { el.selectionStart = el.selectionEnd = offset; el.focus(); }", def_offset)
    page.keyboard.press("F12")
    if status["available"]:
        poll_until(lambda: get_cursor_ln_col(page)[0] == 1, timeout=5.0, desc="F12 jumped to helper definition line 1")
    else:
        page.wait_for_timeout(200)
    session.assert_no_errors()


# ===========================================================================
# F13: GDB/MI2 C++ Debugger Panel (6 tests)
# ===========================================================================


def _build_debug_sample(api: CodeNovaClient, workspace: Path) -> Dict[str, Any]:
    src = (
        "#include <iostream>\n"
        "int compute(int x, int y) {\n"
        "  int sum = x + y;\n"
        "  int doubled = sum * 2;\n"
        "  return doubled;\n"
        "}\n"
        "int main() {\n"
        "  int res = compute(3, 4);\n"
        "  std::cout << res << std::endl;\n"
        "  return 0;\n"
        "}\n"
    )
    _write_file(workspace, "dbg.cpp", src)
    build = _build_cpp(api, "dbg.cpp")
    assert build["success"] is True, build
    return build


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


@pytest.mark.tier1
@pytest.mark.feature("F13")
def test_t1_f13_01_debug_start_and_set_breakpoint(api: CodeNovaClient, workspace: Path) -> None:
    build = _build_debug_sample(api, workspace)
    try:
        r_bp = api.post("/api/debug/breakpoint", {"file": "dbg.cpp", "line": 4, "enabled": True})
        assert r_bp.status == 200
        bps = r_bp.json()["breakpoints"]
        assert any(int(b.get("line", -1)) == 4 for b in bps)

        r_start = api.post(
            "/api/debug/start",
            {"binaryPath": build["binaryPath"], "sourceFile": "dbg.cpp", "breakpoints": [{"file": "dbg.cpp", "line": 4}]},
            timeout=15.0,
        )
        assert r_start.status == 200, r_start.text
        data = r_start.json()
        assert data["sessionId"] and data["status"] in ("running", "stopped")
    finally:
        api.post("/api/debug/control", {"action": "stop"})


@pytest.mark.tier1
@pytest.mark.feature("F13")
def test_t1_f13_02_debug_stops_at_breakpoint_stack_and_locals(api: CodeNovaClient, workspace: Path) -> None:
    build = _build_debug_sample(api, workspace)
    try:
        with api.ws_connect("/ws/events") as ws:
            r_start = api.post(
                "/api/debug/start",
                {"binaryPath": build["binaryPath"], "sourceFile": "dbg.cpp", "breakpoints": [{"file": "dbg.cpp", "line": 4}]},
            )
            assert r_start.status == 200
            ws.recv_until(lambda m: m.get("type") == "debug_event" and m.get("event") == "stopped", timeout=10.0)
            state = _poll_debug_state(api, timeout=8.0, desc="debugger stopped at breakpoint")
            assert len(state["stack"]) >= 2, f"Expected >=2 stack frames, got {state['stack']}"
            locals_blob = json.dumps(state["locals"])
            assert "sum" in locals_blob and "7" in locals_blob, f"Expected local sum=7 in {state['locals']}"
    finally:
        api.post("/api/debug/control", {"action": "stop"})


@pytest.mark.tier1
@pytest.mark.feature("F13")
def test_t1_f13_03_debug_step_over_next(api: CodeNovaClient, workspace: Path) -> None:
    build = _build_debug_sample(api, workspace)
    try:
        api.post(
            "/api/debug/start",
            {"binaryPath": build["binaryPath"], "sourceFile": "dbg.cpp", "breakpoints": [{"file": "dbg.cpp", "line": 3}]},
        )
        s0 = _poll_debug_state(api, timeout=10.0, desc="initial breakpoint stop")
        line0 = int((s0.get("frame") or {}).get("line", 0))
        r = api.post("/api/debug/control", {"action": "next"})
        assert r.status == 200 and r.json()["ok"] is True
        s1 = _poll_debug_state(
            api,
            lambda s: int((s.get("frame") or {}).get("line", 0)) > line0,
            timeout=8.0,
            desc="step over advanced line",
        )
        assert "compute" in json.dumps(s1.get("frame", {}))
    finally:
        api.post("/api/debug/control", {"action": "stop"})


@pytest.mark.tier1
@pytest.mark.feature("F13")
def test_t1_f13_04_debug_step_into_and_finish(api: CodeNovaClient, workspace: Path) -> None:
    build = _build_debug_sample(api, workspace)
    try:
        api.post(
            "/api/debug/start",
            {"binaryPath": build["binaryPath"], "sourceFile": "dbg.cpp", "breakpoints": [{"file": "dbg.cpp", "line": 8}]},
        )
        _poll_debug_state(api, timeout=10.0, desc="stop in main at call site")
        assert api.post("/api/debug/control", {"action": "step"}).status == 200
        s_in = _poll_debug_state(
            api,
            lambda s: "compute" in json.dumps(s.get("frame", {})),
            timeout=8.0,
            desc="stepped into compute",
        )
        assert len(s_in["stack"]) >= 2

        assert api.post("/api/debug/control", {"action": "finish"}).status == 200
        _poll_debug_state(
            api,
            lambda s: "main" in json.dumps(s.get("frame", {})),
            timeout=8.0,
            desc="finished back to main",
        )
    finally:
        api.post("/api/debug/control", {"action": "stop"})


@pytest.mark.tier1
@pytest.mark.feature("F13")
def test_t1_f13_05_debug_eval_expression_and_continue_exit(api: CodeNovaClient, workspace: Path) -> None:
    build = _build_debug_sample(api, workspace)
    try:
        with api.ws_connect("/ws/events") as ws:
            api.post(
                "/api/debug/start",
                {"binaryPath": build["binaryPath"], "sourceFile": "dbg.cpp", "breakpoints": [{"file": "dbg.cpp", "line": 4}]},
            )
            _poll_debug_state(api, timeout=10.0, desc="stopped in compute")
            ev = api.post("/api/debug/eval", {"expr": "x + y"}).json()
            assert "7" in str(ev.get("value", "")), f"Expected eval('x + y') == 7, got {ev}"
            assert api.post("/api/debug/control", {"action": "continue"}).status == 200
            ws.recv_until(lambda m: m.get("type") == "debug_event" and m.get("event") == "exited", timeout=8.0)
            poll_until(lambda: api.get("/api/debug/state").json().get("status") == "idle", timeout=6.0, desc="debug idle")
    finally:
        api.post("/api/debug/control", {"action": "stop"})


@pytest.mark.tier1
@pytest.mark.feature("F13")
def test_t1_f13_06_ui_debug_panel_gutter_bp_and_controls(
    api: CodeNovaClient, page_factory, server: CodeNovaServer, workspace: Path
) -> None:
    _write_file(
        workspace,
        "ui_dbg.cpp",
        "int add(int a, int b) {\n  int c = a + b;\n  return c;\n}\nint main() { return add(2, 5); }\n",
    )
    session = page_factory(server)
    page = session.page
    open_explorer_file(page, "ui_dbg.cpp")
    click_activity_button(page, "Debug")
    switch_bottom_tab(page, "Debug")

    gutter_line = page.locator(
        '[aria-label*="gutter" i] [data-line="2"], .gutter-line[data-line="2"], '
        '.line-number[data-line="2"], .line-number:text-is("2")'
    ).first
    gutter_line.wait_for(state="visible", timeout=5000)
    gutter_line.click()

    start_btn = page.get_by_role("button", name=re.compile(r"Start Debug", re.IGNORECASE)).first
    stop_btn = page.get_by_role("button", name=re.compile(r"Stop Debug", re.IGNORECASE)).first
    start_btn.wait_for(state="visible", timeout=5000)
    try:
        start_btn.click()
        page.get_by_text(re.compile(r"Call Stack", re.IGNORECASE)).first.wait_for(state="visible", timeout=8000)
        page.get_by_text(re.compile(r"Local Variables", re.IGNORECASE)).first.wait_for(state="visible", timeout=8000)
    finally:
        if is_locator_visible(stop_btn, timeout=1000):
            stop_btn.click()
        api.post("/api/debug/control", {"action": "stop"})
    session.assert_no_errors()


# ===========================================================================
# F14: Self-Extracting Rust Setup Binary, GUI Wizard, Upgrade & Uninstaller (6 tests)
# ===========================================================================


@pytest.mark.tier1
@pytest.mark.feature("F14")
def test_t1_f14_01_binary_trailer_64b_and_sha256sums() -> None:
    installer = get_installer_path()
    assert installer.is_file(), f"Missing installer: {installer}"
    meta = parse_installer_trailer(installer)
    assert meta["magic"] == TRAILER_MAGIC, f"Bad trailer magic: {meta['magic']!r}"
    assert meta["version"] == EXPECTED_VERSION, f"Bad trailer version: {meta['version']!r}"
    assert 0 < meta["payload_size"] < meta["file_size"] - 64
    assert meta["stub_end"] > 0

    h = hashlib.sha256()
    with installer.open("rb") as fh:
        fh.seek(meta["stub_end"])
        rem = meta["payload_size"]
        while rem > 0:
            chunk = fh.read(min(65536, rem))
            assert chunk, "Unexpected EOF reading installer payload"
            h.update(chunk)
            rem -= len(chunk)
    assert h.digest() == meta["sha256_bytes"], "Trailer SHA-256 does not match payload bytes"

    dist = get_dist_dir()
    sums_file = dist / "SHA256SUMS.txt"
    deb_file = dist / f"codenova_{EXPECTED_VERSION}_amd64.deb"
    assert sums_file.is_file(), f"Missing {sums_file}"
    sums: Dict[str, str] = {}
    for line in sums_file.read_text(encoding="utf-8").splitlines():
        parts = line.split()
        if len(parts) >= 2:
            sums[Path(parts[-1]).name] = parts[0]
    assert sums.get(installer.name) == file_sha256_hex(installer)
    assert sums.get(deb_file.name) == file_sha256_hex(deb_file)


@pytest.mark.tier1
@pytest.mark.feature("F14")
def test_t1_f14_02_installer_verify_version_help(isolated_env: IsolatedEnv) -> None:
    installer = get_installer_path()
    env = isolated_env.make_env()

    r_ver = run_installer(installer, ["--version"], env)
    assert r_ver.returncode == 0
    assert EXPECTED_VERSION in (r_ver.stdout + r_ver.stderr)

    r_help = run_installer(installer, ["--help"], env)
    assert r_help.returncode == 0
    help_txt = r_help.stdout + r_help.stderr
    for flag in ("--silent", "--prefix", "--uninstall", "--verify"):
        assert flag in help_txt, f"Installer --help missing {flag!r}"

    r_verify = run_installer(installer, ["--verify"], env)
    assert r_verify.returncode == 0, r_verify.stderr
    assert not isolated_env.prefix.exists(), "--verify must not create install prefix"


@pytest.mark.tier1
@pytest.mark.feature("F14")
def test_t1_f14_03_silent_install_layout_manifest_and_desktop(isolated_env: IsolatedEnv) -> None:
    installer = get_installer_path()
    env = isolated_env.make_env()
    proc = run_installer(installer, ["--silent", "--no-launch", "--prefix", str(isolated_env.prefix)], env, timeout=120)
    assert proc.returncode == 0, f"Install failed: {proc.stdout}\n{proc.stderr}"

    bin_path = isolated_env.prefix / "bin" / "codenova"
    uninst_path = isolated_env.prefix / "bin" / "codenova-uninstall"
    manifest_path = isolated_env.prefix / "share" / "codenova" / "manifest.json"
    assert bin_path.is_file() and (stat.S_IMODE(bin_path.stat().st_mode) & 0o111)
    assert uninst_path.is_file() and (stat.S_IMODE(uninst_path.stat().st_mode) & 0o111)
    assert manifest_path.is_file()

    manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    assert manifest["app"] == "codenova"
    assert manifest["version"] == EXPECTED_VERSION
    assert Path(manifest["prefix"]).resolve() == isolated_env.prefix.resolve()
    assert manifest["installedAt"]
    assert isinstance(manifest["files"], list) and manifest["files"]
    for entry in manifest["files"]:
        fpath = isolated_env.prefix / entry["path"]
        assert fpath.is_file(), f"Manifest listed missing file: {fpath}"
        assert file_sha256_hex(fpath) == entry["sha256"], f"SHA-256 mismatch for {fpath}"
    assert isinstance(manifest["symlinks"], list)
    assert isinstance(manifest["desktopFiles"], list)
    assert isinstance(manifest["toolchainDetected"], dict)

    assert isolated_env.bin_link.is_symlink()
    ver_check = subprocess.run([str(isolated_env.bin_link), "--version"], env=env, text=True, capture_output=True, timeout=10)
    assert ver_check.returncode == 0 and EXPECTED_VERSION in ver_check.stdout

    assert isolated_env.desktop_file.is_file()
    desktop_txt = isolated_env.desktop_file.read_text(encoding="utf-8")
    assert "Name=CodeNova" in desktop_txt
    assert "Exec=" in desktop_txt and "Icon=" in desktop_txt
    assert find_installed_svg_icon(isolated_env.prefix) is not None
    assert find_installed_templates(isolated_env.prefix), "Expected starter cpp-hello template in prefix"


@pytest.mark.tier1
@pytest.mark.feature("F14")
def test_t1_f14_04_extract_only_and_dry_run(isolated_env: IsolatedEnv) -> None:
    installer = get_installer_path()
    env = isolated_env.make_env()

    p1 = isolated_env.root / "dry_prefix"
    r_dry = run_installer(installer, ["--dry-run", "--prefix", str(p1)], env)
    assert r_dry.returncode == 0, r_dry.stderr
    assert not p1.exists(), "--dry-run must not create prefix directory"

    p2 = isolated_env.root / "extract_dir"
    r_ext = run_installer(installer, ["--extract-only", str(p2)], env, timeout=120)
    assert r_ext.returncode == 0, r_ext.stderr
    assert (p2 / "bin" / "codenova").is_file() or any(f.is_file() for f in p2.rglob("codenova"))
    assert not isolated_env.bin_link.exists()
    assert not isolated_env.desktop_file.exists()


@pytest.mark.tier1
@pytest.mark.feature("F14")
def test_t1_f14_05_idempotent_upgrade_preserves_settings_and_uninstall(isolated_env: IsolatedEnv) -> None:
    installer = get_installer_path()
    env = isolated_env.make_env()
    assert run_installer(installer, ["--silent", "--no-launch", "--prefix", str(isolated_env.prefix)], env, timeout=120).returncode == 0

    isolated_env.config_dir.mkdir(parents=True, exist_ok=True)
    settings_file = isolated_env.config_dir / "settings.json"
    custom_bytes = json.dumps({"theme": "light", "fontSize": 17}, sort_keys=True).encode("utf-8")
    settings_file.write_bytes(custom_bytes)

    r_upg = run_installer(installer, ["--silent", "--no-launch", "--prefix", str(isolated_env.prefix)], env, timeout=120)
    assert r_upg.returncode == 0, r_upg.stderr
    assert settings_file.read_bytes() == custom_bytes

    r_un = subprocess.run([str(isolated_env.prefix / "bin" / "codenova-uninstall")], env=env, text=True, capture_output=True, timeout=60)
    assert r_un.returncode == 0, r_un.stderr
    assert not (isolated_env.prefix / "bin" / "codenova").exists()
    assert not isolated_env.bin_link.exists()
    assert not isolated_env.desktop_file.exists()
    assert settings_file.read_bytes() == custom_bytes

    # Reinstall and confirm installer --uninstall also works cleanly.
    assert run_installer(installer, ["--silent", "--no-launch", "--prefix", str(isolated_env.prefix)], env, timeout=120).returncode == 0
    r_un2 = run_installer(installer, ["--uninstall", "--prefix", str(isolated_env.prefix)], env, timeout=60)
    assert r_un2.returncode == 0, r_un2.stderr
    assert not (isolated_env.prefix / "bin" / "codenova").exists()
    assert settings_file.read_bytes() == custom_bytes


@pytest.mark.tier1
@pytest.mark.feature("F14")
def test_t1_f14_06_companion_deb_metadata_and_contents(tmp_path: Path) -> None:
    deb = get_dist_dir() / f"codenova_{EXPECTED_VERSION}_amd64.deb"
    assert deb.is_file(), f"Missing companion deb: {deb}"

    r_info = subprocess.run(["dpkg-deb", "-I", str(deb)], text=True, capture_output=True, timeout=30)
    assert r_info.returncode == 0, r_info.stderr
    assert "Package: codenova" in r_info.stdout
    assert f"Version: {EXPECTED_VERSION}" in r_info.stdout
    assert "Architecture: amd64" in r_info.stdout

    r_list = subprocess.run(["dpkg-deb", "-c", str(deb)], text=True, capture_output=True, timeout=30)
    assert r_list.returncode == 0, r_list.stderr
    listing = r_list.stdout
    assert "codenova" in listing
    assert ".desktop" in listing
    assert ".svg" in listing
    for forbidden in ("vscode", "vscodium", "code-server", "node_modules"):
        assert forbidden not in listing.lower(), f"Forbidden artifact in .deb: {forbidden}"

    ext = tmp_path / "deb_extract"
    ext.mkdir()
    assert subprocess.run(["dpkg-deb", "-x", str(deb), str(ext)], timeout=30).returncode == 0
    assert any(p.name == "codenova" and os.access(p, os.X_OK) for p in ext.rglob("codenova"))


# ===========================================================================
# F15: CLI Launcher, Desktop Window & Loopback Security (6 tests)
# ===========================================================================


@pytest.mark.tier1
@pytest.mark.feature("F15")
def test_t1_f15_01_cli_version_and_help(installed_app: InstalledApp) -> None:
    env = installed_app.env.make_env()
    r_ver = subprocess.run([str(installed_app.binary), "--version"], env=env, text=True, capture_output=True, timeout=10)
    assert r_ver.returncode == 0
    assert r_ver.stdout.strip() == f"CodeNova {EXPECTED_VERSION}", f"Unexpected --version output: {r_ver.stdout!r}"

    r_help = subprocess.run([str(installed_app.binary), "--help"], env=env, text=True, capture_output=True, timeout=10)
    assert r_help.returncode == 0
    for flag in ("--version", "--help", "--doctor", "--no-browser", "--no-auto-exit", "--port", "--ready-file", "--workspace", "--config-dir"):
        assert flag in (r_help.stdout + r_help.stderr), f"codenova --help missing {flag!r}"


@pytest.mark.tier1
@pytest.mark.feature("F15")
def test_t1_f15_02_cli_dir_file_and_ready_file_schema(server_factory, tmp_path: Path) -> None:
    ws = tmp_path / "cli_ws"
    ws.mkdir()
    cpp = _write_file(ws, "opened.cpp", "int main() { return 0; }\n")
    rf1 = tmp_path / "ready1.json"
    cfg = tmp_path / "cfg"

    s_dir = server_factory(ws=ws, cfg=cfg, ready_file=rf1, pass_workspace_flag=False, target_arg=ws)
    data = json.loads(rf1.read_text(encoding="utf-8"))
    for key in ("url", "baseUrl", "port", "pid", "token", "version"):
        assert key in data, f"Missing ready-file key {key!r}: {data}"
    assert isinstance(data["port"], int) and data["port"] > 0
    assert len(data["token"]) >= 64 and re.fullmatch(r"[0-9a-fA-F]+", data["token"])
    assert data["version"] == EXPECTED_VERSION
    assert data["baseUrl"] == f"http://127.0.0.1:{data['port']}"
    assert data["url"] == f"{data['baseUrl']}/?token={data['token']}"
    assert Path(s_dir.client().get("/api/workspace").json()["workspace"]).resolve() == ws.resolve()
    s_dir.stop()

    rf2 = tmp_path / "ready2.json"
    s_file = server_factory(ws=ws, cfg=cfg, ready_file=rf2, pass_workspace_flag=False, target_arg=cpp)
    assert Path(s_file.client().get("/api/workspace").json()["workspace"]).resolve() == ws.resolve()
    s_file.stop()


@pytest.mark.tier1
@pytest.mark.feature("F15")
def test_t1_f15_03_health_unauthenticated_minimal(server: CodeNovaServer, workspace: Path) -> None:
    resp = server.unauth_client().get("/api/health", auth="none", origin=None)
    assert resp.status == 200
    data = resp.json()
    assert data["version"] == EXPECTED_VERSION
    assert isinstance(data["pid"], int) and data["pid"] > 0
    assert data["authRequired"] is True
    raw = resp.text
    assert str(workspace) not in raw and server.token not in raw


@pytest.mark.tier1
@pytest.mark.feature("F15")
def test_t1_f15_04_auth_session_cookie_and_root_redirect(server: CodeNovaServer) -> None:
    cli = server.unauth_client()
    r1 = cli.get("/api/auth/session", query={"token": server.token}, auth="none", origin=None)
    assert r1.status == 302
    assert r1.header("Location") == "/"
    sess_hdr1 = next(
        (h for h in r1.headers_all("Set-Cookie") if h.strip().startswith("codenova_session=")),
        "",
    )
    assert sess_hdr1 and "httponly" in sess_hdr1.lower() and "samesite=strict" in sess_hdr1.lower()

    r2 = cli.get("/", query={"token": server.token}, auth="none", origin=None)
    assert r2.status == 302
    assert r2.header("Location") == "/"
    sess_hdr2 = next(
        (h for h in r2.headers_all("Set-Cookie") if h.strip().startswith("codenova_session=")),
        "",
    )
    assert sess_hdr2 and "httponly" in sess_hdr2.lower() and "samesite=strict" in sess_hdr2.lower()

    authed = server.client(use_session_cookie=True)
    assert authed.get("/api/workspace", auth="cookie").status == 200


@pytest.mark.tier1
@pytest.mark.feature("F15")
def test_t1_f15_05_header_token_auth_and_ws_events_ping_pong(server_factory, workspace: Path, config_dir: Path) -> None:
    s1 = server_factory(ws=workspace, cfg=config_dir)
    s2 = server_factory(ws=workspace, cfg=config_dir)
    assert s1.token != s2.token, "Separate launches must generate distinct CSPRNG tokens"

    hdr_client = s1.client(use_session_cookie=False)
    assert hdr_client.get("/api/workspace", auth="header").status == 200

    cookie_client = s1.client(use_session_cookie=True)
    with cookie_client.ws_connect("/ws/events", use_cookie=True) as ws1:
        ws1.send_json({"type": "ping"})
        pong1, _ = ws1.recv_until(lambda m: m.get("type") == "pong", timeout=5.0)
        assert pong1["type"] == "pong"

    with hdr_client.ws_connect("/ws/events", use_cookie=False, use_token_query=True) as ws2:
        ws2.send_json({"type": "ping"})
        pong2, _ = ws2.recv_until(lambda m: m.get("type") == "pong", timeout=5.0)
        assert pong2["type"] == "pong"


@pytest.mark.tier1
@pytest.mark.feature("F15")
def test_t1_f15_06_explicit_port_and_clean_shutdown(server_factory, workspace: Path, config_dir: Path) -> None:
    port = find_free_port()
    srv = server_factory(ws=workspace, cfg=config_dir, port=port)
    pid = srv.pid
    assert srv.port == port
    assert srv.unauth_client().get("/api/health", auth="none").status == 200
    srv.stop()
    assert wait_pid_dead(pid, timeout=5.0), f"Server PID {pid} did not terminate cleanly"
    # Verify port can be re-bound immediately after clean shutdown.
    import socket

    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        s.bind(("127.0.0.1", port))
