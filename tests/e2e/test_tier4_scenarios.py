"""Tier 4 E2E Tests: Realistic end-to-end user scenarios (7 scenarios >= 7 required).

Exercises full installed lifecycle workflows:
1. Fresh .run install -> launch -> starter cpp-hello -> UI build & run
2. Competitive programming algo template -> Vietnamese UTF-8 -> search -> sync/async stdin
3. Multi-file project -> introduce compile error -> Problems jump -> fix -> rebuild & run
4. clangd LSP live intelligence (when present) + graceful absent-clangd fallback
5. GDB/MI2 debug session: breakpoint, stack/locals, step, eval, clean process teardown
6. Corrupt installer rejection (exit 3) -> install -> upgrade preserving settings -> uninstall/purge
7. Offline zero-CDN UI + PTY terminal + Xvfb X11 GUI setup wizard & Chrome --app= smoke
"""

from __future__ import annotations

import json
import os
import re
import shutil
import subprocess
import time
from pathlib import Path
from typing import Any, Dict, List

import pytest

from conftest import (
    EXPECTED_VERSION,
    CodeNovaClient,
    CodeNovaServer,
    InstalledApp,
    IsolatedEnv,
    build_restricted_path_dir,
    capture_x11_image,
    click_activity_button,
    count_matching_child_pids,
    exe_suffix,
    find_installed_svg_icon,
    find_installed_templates,
    get_cursor_ln_col,
    get_editor_text,
    get_installer_path,
    get_status_bar_text,
    get_workbench_theme_luminance,
    get_x11_top_windows,
    image_is_non_blank,
    kill_process_group,
    open_explorer_file,
    poll_until,
    run_installer,
    run_palette_command,
    set_editor_text,
    switch_bottom_tab,
    wait_pid_dead,
    write_corrupted_installer,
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


def _find_free_display() -> str:
    used = {p.name for p in Path("/tmp/.X11-unix").iterdir()} if Path("/tmp/.X11-unix").is_dir() else set()
    for num in range(110, 190):
        if f"X{num}" not in used:
            return f":{num}"
    raise RuntimeError("No free X11 display number found")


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


@pytest.mark.tier4
@pytest.mark.feature("F14")
@pytest.mark.feature("F15")
@pytest.mark.feature("F10")
def test_t4_01_fresh_install_starter_cpp_build_run(
    isolated_env: IsolatedEnv, server_factory, page_factory, tmp_path: Path
) -> None:
    installer = get_installer_path()
    env = isolated_env.make_env()
    proc = run_installer(installer, ["--silent", "--no-launch", "--prefix", str(isolated_env.prefix)], env, timeout=120)
    assert proc.returncode == 0, f"Install failed: {proc.stdout}\n{proc.stderr}"

    manifest = json.loads((isolated_env.prefix / "share" / "codenova" / "manifest.json").read_text(encoding="utf-8"))
    assert manifest["app"] == "codenova" and manifest["version"] == EXPECTED_VERSION
    assert isolated_env.bin_link.is_symlink()
    assert isolated_env.desktop_file.is_file()
    assert find_installed_svg_icon(isolated_env.prefix) is not None
    templates = find_installed_templates(isolated_env.prefix)
    assert templates, "Bundled cpp-hello template missing from install prefix"

    ws = tmp_path / "starter_ws"
    shutil.copytree(templates[0], ws)
    srv = server_factory(
        binary=isolated_env.prefix / "bin" / "codenova",
        ws=ws,
        cfg=isolated_env.config_dir,
        env=env,
    )
    session = page_factory(srv)
    page = session.page
    cpp_file = next(ws.rglob("*.cpp"))
    open_explorer_file(page, cpp_file.name)
    poll_until(lambda: "c++" in get_status_bar_text(page).lower() or "cpp" in get_status_bar_text(page).lower(), timeout=5.0, desc="C++ status badge")
    cpp_src = cpp_file.read_text(encoding="utf-8")
    m_greet = re.search(r'(?:<<|printf\s*\(|puts\s*\()\s*"([^"\\]*(?:\\.[^"\\]*)*)"', cpp_src)
    greeting = (
        m_greet.group(1).replace("\\n", "").replace("\\r", "").strip()
        if m_greet and m_greet.group(1).replace("\\n", "").replace("\\r", "").strip()
        else "hello"
    )
    page.keyboard.press("Control+Shift+B")
    switch_bottom_tab(page, "Output")
    out_box = page.locator('[aria-label="Output"], [aria-label="Bottom Panel"], .panel, #bottom-panel').first
    poll_until(lambda: re.search(r"success|built|succeeded|exit\s*0", out_box.inner_text(), re.IGNORECASE), timeout=20.0, desc="starter build ok")
    pre_run_text = out_box.inner_text()
    page.keyboard.press("F5")

    def _saw_greeting() -> bool:
        cur = out_box.inner_text()
        if cur == pre_run_text:
            return False
        delta = cur[len(pre_run_text) :] if cur.startswith(pre_run_text) else cur
        return greeting.lower() in delta.lower() or "hello" in delta.lower()

    poll_until(_saw_greeting, timeout=20.0, desc=f"starter run greeting {greeting!r} in Output panel")
    session.assert_no_errors()


@pytest.mark.tier4
@pytest.mark.feature("F3")
@pytest.mark.feature("F4")
@pytest.mark.feature("F9")
@pytest.mark.feature("F10")
def test_t4_02_competitive_algo_stdin_vietnamese_utf8(
    api: CodeNovaClient, page_factory, server: CodeNovaServer, tmp_path: Path
) -> None:
    parent = tmp_path / "cp_parent"
    parent.mkdir()
    created = api.post("/api/workspace/new-cpp", {"parentDir": str(parent), "name": "algo_cp", "template": "algo"}).json()
    ws = Path(created["workspace"])
    api.post("/api/workspace/open", {"path": str(ws)})
    solver_rel = next(f for f in created["files"] if f.endswith(".cpp"))

    algo_code = (
        "// Tìm đường đi ngắn nhất — đồ thị có trọng số\n"
        "#include <algorithm>\n"
        "#include <iostream>\n"
        "#include <vector>\n"
        "int main() {\n"
        "  int n = 0;\n"
        "  if (!(std::cin >> n)) return 0;\n"
        "  std::vector<int> a(n);\n"
        "  long long sum = 0;\n"
        "  for (int i = 0; i < n; ++i) { std::cin >> a[i]; sum += a[i]; }\n"
        "  std::sort(a.begin(), a.end());\n"
        "  std::cout << \"SUM=\" << sum << \" MIN=\" << a.front() << \" MAX=\" << a.back() << std::endl;\n"
        "  return 0;\n"
        "}\n"
    )
    session = page_factory(server)
    page = session.page
    open_explorer_file(page, solver_rel)
    set_editor_text(page, algo_code)
    page.keyboard.press("Control+S")
    poll_until(lambda: (ws / solver_rel).read_text(encoding="utf-8") == algo_code, timeout=6.0, desc="Vietnamese algo saved")

    click_activity_button(page, "Search")
    sbox = page.get_by_role("textbox", name=re.compile(r"Search Workspace|Search", re.IGNORECASE)).first
    sbox.fill("đường đi ngắn nhất")
    sbox.press("Enter")
    page.get_by_text(re.compile(r"đường đi ngắn nhất")).first.wait_for(state="visible", timeout=5000)

    b = _build_cpp(api, solver_rel)
    assert b["success"] is True, b
    r_sync = api.post(
        "/api/cpp/run",
        {"binaryPath": b["binaryPath"], "stdin": "4\n10 2 8 5\n", "sync": True, "timeoutMs": 5000},
    ).json()
    assert r_sync["exitCode"] == 0 and r_sync["timedOut"] is False
    assert "SUM=25 MIN=2 MAX=10" in r_sync["stdout"]

    with api.ws_connect("/ws/events") as ws_ev:
        jid = api.post("/api/cpp/run", {"binaryPath": b["binaryPath"], "sync": False, "timeoutMs": 8000}).json()["jobId"]
        ws_ev.send_json({"type": "run_stdin", "jobId": jid, "data": "3\n7 1 4\n"})
        chunks: List[str] = []

        def _done(m: Dict[str, Any]) -> bool:
            if m.get("type") == "run_out" and m.get("jobId") == jid:
                chunks.append(str(m.get("data", "")))
            return m.get("type") == "run_exit" and m.get("jobId") == jid

        end_msg, _ = ws_ev.recv_until(_done, timeout=8.0)
        assert end_msg["exitCode"] == 0 and end_msg["timedOut"] is False
        assert "SUM=12 MIN=1 MAX=7" in "".join(chunks)
    session.assert_no_errors()


@pytest.mark.tier4
@pytest.mark.feature("F9")
@pytest.mark.feature("F10")
@pytest.mark.feature("F11")
def test_t4_03_multifile_project_error_fix_rebuild_loop(
    api: CodeNovaClient, page_factory, server: CodeNovaServer, tmp_path: Path
) -> None:
    parent = tmp_path / "mf_loop"
    parent.mkdir()
    created = api.post("/api/workspace/new-cpp", {"parentDir": str(parent), "name": "mf_fix", "template": "multifile"}).json()
    ws = Path(created["workspace"])
    api.post("/api/workspace/open", {"path": str(ws)})
    b0 = _build_cpp(api)
    assert b0["success"] is True, b0

    cpp_files = sorted(f for f in created["files"] if f.endswith(".cpp"))
    impl_rel = next((f for f in cpp_files if "main" not in Path(f).name.lower()), cpp_files[0])
    original_impl = (ws / impl_rel).read_text(encoding="utf-8")
    broken_impl = original_impl + "\nint broken_err_fn() { int unused = 1; return \"boom\"; }\n"
    err_line = next(i for i, ln in enumerate(broken_impl.splitlines(), 1) if "broken_err_fn" in ln)
    _write_file(ws, impl_rel, broken_impl)

    session = page_factory(server)
    page = session.page
    with api.ws_connect("/ws/events") as ws_ev:
        b_fail = _build_cpp(api)
        assert b_fail["success"] is False and b_fail["exitCode"] != 0
        ws_ev.recv_until(lambda m: m.get("type") == "build_done" and m.get("success") is False, timeout=6.0)

    open_explorer_file(page, impl_rel)
    page.keyboard.press("Control+Shift+B")
    switch_bottom_tab(page, "Problems")
    prob = page.get_by_role("list", name=re.compile(r"Problems", re.IGNORECASE)).first
    poll_until(lambda: Path(impl_rel).name in prob.inner_text() or "error" in prob.inner_text().lower(), timeout=15.0, desc="Problems lists error")
    prob.get_by_text(re.compile(re.escape(Path(impl_rel).name), re.IGNORECASE)).first.click()
    poll_until(
        lambda: get_cursor_ln_col(page)[0] == err_line,
        timeout=4.0,
        desc=f"cursor jumped to exact error line {err_line}",
    )

    set_editor_text(page, original_impl)
    page.keyboard.press("Control+S")
    poll_until(lambda: (ws / impl_rel).read_text(encoding="utf-8") == original_impl, timeout=5.0, desc="fixed impl saved")
    page.keyboard.press("Control+Shift+B")
    out_panel = page.locator('#output-log, [aria-label="Output"]').first
    poll_until(lambda: re.search(r"succeeded|exit\s*0", out_panel.inner_text(), re.IGNORECASE), timeout=20.0, desc="rebuild succeeded")
    switch_bottom_tab(page, "Problems")
    prob = page.get_by_role("list", name=re.compile(r"Problems", re.IGNORECASE)).first
    poll_until(lambda: "broken_err_fn" not in prob.inner_text(), timeout=20.0, desc="Problems cleared after rebuild")

    b_ok = _build_cpp(api)
    assert b_ok["success"] is True and b_ok["exitCode"] == 0
    r_ok = api.post("/api/cpp/run", {"binaryPath": b_ok["binaryPath"], "sync": True, "timeoutMs": 5000}).json()
    assert r_ok["exitCode"] == 0 and r_ok["stdout"].strip() != ""
    session.assert_no_errors()


@pytest.mark.tier4
@pytest.mark.feature("F12")
@pytest.mark.feature("F10")
def test_t4_04_clangd_lsp_intelligence_and_absent_fallback(
    installed_app: InstalledApp, server_factory, tmp_path: Path
) -> None:
    ws = tmp_path / "lsp_scen"
    ws.mkdir()
    _write_file(ws, "include/calc.hpp", "#pragma once\nint calcTriple(int x);\n")
    _write_file(ws, "src/calc.cpp", '#include "calc.hpp"\nint calcTriple(int x) { return x * 3; }\n')
    _write_file(ws, "src/main.cpp", '#include "calc.hpp"\nint main() { return calcTriple(4) - 12; }\n')

    # Phase A: default PATH (uses clangd when installed on host, graceful fallback if absent).
    s_default = server_factory(ws=ws, cfg=tmp_path / "cfg_a")
    c_default = s_default.client()
    st_a = c_default.get("/api/lsp/status").json()
    r_comp_a = c_default.post("/api/lsp/completion", {"path": "src/main.cpp", "line": 2, "col": 25}, timeout=20.0).json()
    r_hov_a = c_default.post("/api/lsp/hover", {"path": "src/main.cpp", "line": 2, "col": 24}, timeout=20.0).json()
    r_def_a = c_default.post("/api/lsp/definition", {"path": "src/main.cpp", "line": 2, "col": 24}, timeout=20.0).json()
    assert r_comp_a["source"] in ("clangd", "symbols")
    if st_a["available"]:
        assert (ws / "compile_flags.txt").is_file() or (ws / "compile_commands.json").is_file()
        assert r_hov_a["available"] is True and r_def_a["available"] is True
        assert any("calc" in loc["path"] for loc in r_def_a["locations"])
    else:
        assert r_hov_a["available"] is False and r_def_a["available"] is False
    s_default.stop()

    # Phase B: restricted PATH omitting clangd — MUST degrade cleanly while builds still work.
    rbin = tmp_path / "no_clangd_t4"
    build_restricted_path_dir(rbin, exclude_prefixes=("clangd",))
    s_no_lsp = server_factory(ws=ws, cfg=tmp_path / "cfg_b", env=installed_app.env.make_env(path_override=str(rbin)))
    c_no_lsp = s_no_lsp.client()
    assert c_no_lsp.get("/api/lsp/status").json()["available"] is False
    assert c_no_lsp.post("/api/lsp/completion", {"path": "src/main.cpp", "line": 2, "col": 25}).json()["source"] == "symbols"
    assert c_no_lsp.post("/api/lsp/hover", {"path": "src/main.cpp", "line": 2, "col": 24}).json()["available"] is False
    assert c_no_lsp.post("/api/lsp/definition", {"path": "src/main.cpp", "line": 2, "col": 24}).json()["available"] is False
    assert c_no_lsp.post("/api/lsp/diagnostics", {"path": "src/main.cpp", "content": "int main(){bad}"}).json()["source"] == "none"

    c_no_lsp.put(
        "/api/cpp/config",
        {
            "version": 1,
            "language": "cpp",
            "compiler": "auto",
            "std": "c++20",
            "flags": ["-Wall"],
            "includeDirs": ["include"],
            "sources": ["auto"],
            "links": [],
            "output": f".codenova/build/t4_lsp_app{exe_suffix()}",
            "args": [],
            "cwd": ".",
        },
    )
    b = _build_cpp(c_no_lsp)
    assert b["success"] is True, b


@pytest.mark.tier4
@pytest.mark.feature("F13")
@pytest.mark.feature("F10")
def test_t4_05_gdb_mi2_breakpoint_locals_step_eval_teardown(
    server: CodeNovaServer, api: CodeNovaClient, workspace: Path
) -> None:
    src = (
        "#include <iostream>\n"
        "int factorial(int n) {\n"
        "  int acc = 1;\n"
        "  for (int i = 2; i <= n; ++i) {\n"
        "    acc *= i;\n"
        "  }\n"
        "  return acc;\n"
        "}\n"
        "int main() {\n"
        "  int val = factorial(5);\n"
        "  std::cout << val << std::endl;\n"
        "  return 0;\n"
        "}\n"
    )
    _write_file(workspace, "fact.cpp", src)
    b = _build_cpp(api, "fact.cpp")
    assert b["success"] is True, b

    try:
        with api.ws_connect("/ws/events") as ws_ev:
            r_start = api.post(
                "/api/debug/start",
                {"binaryPath": b["binaryPath"], "sourceFile": "fact.cpp", "breakpoints": [{"file": "fact.cpp", "line": 7}]},
            )
            assert r_start.status == 200
            ws_ev.recv_until(lambda m: m.get("type") == "debug_event" and m.get("event") == "stopped", timeout=10.0)
            st = _poll_debug_state(api, timeout=8.0, desc="GDB stopped inside factorial()")
            assert len(st["stack"]) >= 2
            assert "120" in json.dumps(st["locals"]), f"Expected acc=120 in locals: {st['locals']}"
            ev = api.post("/api/debug/eval", {"expr": "acc * 2"}).json()
            assert "240" in str(ev.get("value", "")), f"Expected eval('acc * 2')==240, got {ev}"
            api.post("/api/debug/control", {"action": "finish"})
            _poll_debug_state(
                api,
                lambda s: "main" in json.dumps(s.get("frame", {})),
                timeout=8.0,
                desc="returned to main()",
            )
            api.post("/api/debug/control", {"action": "continue"})
            ws_ev.recv_until(lambda m: m.get("type") == "debug_event" and m.get("event") == "exited", timeout=8.0)
    finally:
        api.post("/api/debug/control", {"action": "stop"})

    poll_until(lambda: api.get("/api/debug/state").json()["status"] == "idle", timeout=6.0, desc="debug idle")
    poll_until(lambda: not count_matching_child_pids(server.pid, "gdb"), timeout=5.0, desc="no lingering gdb")


@pytest.mark.tier4
@pytest.mark.feature("F14")
def test_t4_06_corrupt_reject_retry_upgrade_preserve_uninstall(
    isolated_env: IsolatedEnv, tmp_path: Path
) -> None:
    src = get_installer_path()
    env = isolated_env.make_env()
    corrupt = write_corrupted_installer(src, tmp_path / "corrupt_t4.run", flip_payload_offset=32)

    assert run_installer(corrupt, ["--verify"], env).returncode == 3
    assert run_installer(corrupt, ["--silent", "--no-launch", "--prefix", str(isolated_env.prefix)], env).returncode == 3
    assert not isolated_env.prefix.exists()

    assert run_installer(src, ["--silent", "--no-launch", "--prefix", str(isolated_env.prefix)], env, timeout=120).returncode == 0
    isolated_env.config_dir.mkdir(parents=True, exist_ok=True)
    settings_path = isolated_env.config_dir / "settings.json"
    custom = json.dumps({"fontSize": 17, "theme": "light"}, sort_keys=True).encode("utf-8")
    settings_path.write_bytes(custom)
    user_ws = isolated_env.home / "my_project" / "main.cpp"
    user_ws.parent.mkdir(parents=True)
    user_ws.write_text("int keep_me = 1;\n", encoding="utf-8")

    # Idempotent upgrade preserves settings and user workspace byte-for-byte.
    assert run_installer(src, ["--silent", "--no-launch", "--prefix", str(isolated_env.prefix)], env, timeout=120).returncode == 0
    assert (isolated_env.prefix / "share" / "codenova" / "manifest.json").is_file()
    assert settings_path.read_bytes() == custom
    assert user_ws.read_text(encoding="utf-8") == "int keep_me = 1;\n"

    # Uninstall preserves settings; reinstall + --purge-config removes config dir too.
    assert subprocess.run([str(isolated_env.prefix / "bin" / "codenova-uninstall")], env=env, timeout=60).returncode == 0
    assert not (isolated_env.prefix / "bin" / "codenova").exists()
    assert settings_path.read_bytes() == custom

    assert run_installer(src, ["--silent", "--no-launch", "--prefix", str(isolated_env.prefix)], env, timeout=120).returncode == 0
    assert run_installer(src, ["--uninstall", "--purge-config", "--prefix", str(isolated_env.prefix)], env, timeout=60).returncode == 0
    assert not isolated_env.config_dir.exists()
    assert user_ws.read_text(encoding="utf-8") == "int keep_me = 1;\n"


@pytest.mark.tier4
@pytest.mark.feature("F1")
@pytest.mark.feature("F6")
@pytest.mark.feature("F14")
@pytest.mark.feature("F15")
def test_t4_07_offline_zero_cdn_ui_and_xvfb_x11_gui_smoke(
    isolated_env: IsolatedEnv, server_factory, page_factory, tmp_path: Path
) -> None:
    installer = get_installer_path()
    base_env = isolated_env.make_env()
    assert run_installer(installer, ["--silent", "--no-launch", "--prefix", str(isolated_env.prefix)], base_env, timeout=120).returncode == 0

    # Part 1: Offline Playwright check + Theme + Settings persistence + PTY Terminal.
    ws = tmp_path / "t4_offline_ws"
    ws.mkdir()
    s1 = server_factory(binary=isolated_env.prefix / "bin" / "codenova", ws=ws, cfg=isolated_env.config_dir, env=base_env)
    session = page_factory(s1, block_external=True)
    page = session.page
    assert session.external_requests == []
    dark_lum = get_workbench_theme_luminance(page)
    run_palette_command(page, "Toggle Theme")
    poll_until(lambda: get_workbench_theme_luminance(page) > dark_lum + 80, timeout=5.0, desc="theme switched to light")

    switch_bottom_tab(page, "Terminal")
    term = page.locator('[aria-label="Terminal"]:not([role="tab"]):not(button), .terminal').first
    term.wait_for(state="visible", timeout=5000)
    term.click()
    page.keyboard.type('echo NOVA""_E2E && uname -s')
    page.keyboard.press("Enter")
    poll_until(lambda: "NOVA_E2E" in term.inner_text() and "Linux" in term.inner_text(), timeout=8.0, desc="PTY terminal echo")
    session.assert_no_errors()
    s1.stop()

    # Part 2: X11 GUI setup wizard smoke under isolated Xvfb (uses python-xlib + Pillow, no xprop/xwininfo/xwd/import).
    display_num = _find_free_display()
    xvfb = subprocess.Popen(
        ["Xvfb", display_num, "-screen", "0", "1280x800x24", "-ac"],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        start_new_session=True,
    )
    try:
        poll_until(
            lambda: Path(f"/tmp/.X11-unix/X{display_num[1:]}").exists(),
            timeout=5.0,
            desc=f"Xvfb socket {display_num}",
        )
        x_env = isolated_env.make_env(strip_display=True, extra={"DISPLAY": display_num})
        gui_prefix = tmp_path / "gui_prefix"

        before_wins = set(get_x11_top_windows(display_num).keys())
        wizard = subprocess.Popen(
            [str(installer), "--gui", "--prefix", str(gui_prefix)],
            env=x_env,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            start_new_session=True,
        )
        try:
            from Xlib import error as xerror

            def _capture_painted_wizard():
                for wid, (_, _, w, h) in get_x11_top_windows(display_num).items():
                    if wid in before_wins or w < 100 or h < 80:
                        continue
                    try:
                        cand_img = capture_x11_image(display_num, wid)
                    except (xerror.BadMatch, xerror.BadDrawable):
                        continue
                    if image_is_non_blank(cand_img):
                        return cand_img
                return None

            img = poll_until(
                _capture_painted_wizard,
                timeout=10.0,
                desc="non-blank painted installer GUI X11 window",
            )
            assert img is not None, "Captured X11 setup wizard window was completely blank"
        finally:
            kill_process_group(wizard)

        # Part 3: Desktop Chrome --app= launch (WITHOUT --no-browser) under isolated Xvfb.
        # Use a short TMPDIR because Linux AF_UNIX sun_path caps at 108 bytes and Chrome creates
        # com.google.Chrome.XXXXXX/SingletonSocket inside TMPDIR.
        import shutil
        import tempfile

        before_app_wins = set(get_x11_top_windows(display_num).keys())
        rf = tmp_path / "app_ready.json"
        short_tmp = tempfile.mkdtemp(prefix="cn_")
        chrome_env = dict(x_env)
        chrome_env["TMPDIR"] = short_tmp
        app_proc = subprocess.Popen(
            [
                str(isolated_env.prefix / "bin" / "codenova"),
                "--workspace",
                str(ws),
                "--config-dir",
                str(isolated_env.config_dir),
                "--no-auto-exit",
                "--port",
                "0",
                "--ready-file",
                str(rf),
            ],
            env=chrome_env,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            start_new_session=True,
        )
        try:
            poll_until(lambda: rf.is_file(), timeout=12.0, desc="desktop codenova ready file")
            poll_until(
                lambda: any(
                    wid not in before_app_wins and w >= 200 and h >= 150
                    for wid, (_, _, w, h) in get_x11_top_windows(display_num).items()
                ),
                timeout=15.0,
                desc="desktop Chrome --app= window visible",
            )
            ready = json.loads(rf.read_text(encoding="utf-8"))
            assert ready["version"] == EXPECTED_VERSION
        finally:
            kill_process_group(app_proc)
            assert wait_pid_dead(app_proc.pid, timeout=5.0)
            shutil.rmtree(short_tmp, ignore_errors=True)
    finally:
        kill_process_group(xvfb)
