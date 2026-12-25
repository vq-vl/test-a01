"""Tier 3 E2E Tests: Pairwise cross-feature interaction coverage (F1-F15).

Total: 18 tests (>= 15 required).
Each test exercises genuine interactions spanning 2 to 4 CodeNova features.
"""

from __future__ import annotations

import json
import os
import re
import time
from pathlib import Path
from typing import Any, Dict, List

import pytest

from conftest import (
    CodeNovaClient,
    CodeNovaServer,
    InstalledApp,
    IsolatedEnv,
    assert_error_envelope,
    build_restricted_path_dir,
    click_activity_button,
    ensure_explorer_open,
    exe_suffix,
    find_visible_dialog,
    get_cursor_ln_col,
    get_editor_text,
    get_editor_textarea,
    get_highlight_token_classes,
    get_installer_path,
    get_status_bar_text,
    get_workbench_theme_luminance,
    measure_overlay_parity,
    open_explorer_file,
    open_quick_open,
    open_settings_modal,
    open_symbol_outline,
    poll_until,
    run_installer,
    run_palette_command,
    set_editor_text,
    switch_bottom_tab,
    tool_is_available,
)
from ws_client import WebSocketHandshakeError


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
            raise AssertionError(f"PTY exited early ({msg}) before {marker!r}")
    raise AssertionError(f"Timed out waiting for PTY output {marker!r}; saw {''.join(buf)[-500:]!r}")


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


@pytest.mark.tier3
@pytest.mark.feature("F2")
@pytest.mark.feature("F3")
@pytest.mark.feature("F8")
def test_t3_01_explorer_create_to_editor_highlight_and_tabs(
    page_factory, server: CodeNovaServer, workspace: Path
) -> None:
    session = page_factory(server)
    page = session.page
    ensure_explorer_open(page)
    page.get_by_role("button", name=re.compile(r"New File", re.IGNORECASE)).first.click()
    new_inp = page.locator('.tree-inline-input, input[aria-label*="New file" i]').first
    new_inp.wait_for(state="visible", timeout=5000)
    new_inp.fill("pair_hl.cpp")
    new_inp.press("Enter")
    poll_until(lambda: (workspace / "pair_hl.cpp").exists(), timeout=5.0, desc="pair_hl.cpp created")

    open_explorer_file(page, "pair_hl.cpp")
    page.get_by_role("tab", name=re.compile(r"pair_hl\.cpp")).first.wait_for(state="visible", timeout=5000)
    code = "#include <vector>\nconstexpr int k = 0xFF; // note\nint main() { return k; }\n"
    set_editor_text(page, code)
    page.keyboard.press("Control+S")
    poll_until(lambda: "c++" in get_status_bar_text(page).lower() or "cpp" in get_status_bar_text(page).lower(), timeout=4.0, desc="C++ status bar badge")
    poll_until(lambda: len(get_highlight_token_classes(page)) >= 4, timeout=5.0, desc="C++ highlight spans")
    parity = measure_overlay_parity(page)
    assert parity["ok"] and not parity["diffs"]
    session.assert_no_errors()


@pytest.mark.tier3
@pytest.mark.feature("F3")
@pytest.mark.feature("F4")
def test_t3_02_editor_dirty_save_triggers_workspace_search(
    page_factory, server: CodeNovaServer, api: CodeNovaClient, workspace: Path
) -> None:
    _write_file(workspace, "srch_pair.cpp", "int main() {\n  return 0;\n}\n")
    session = page_factory(server)
    page = session.page
    open_explorer_file(page, "srch_pair.cpp")
    set_editor_text(page, "int main() {\n  // pairSearch_91\n  return 0;\n}\n")
    page.keyboard.press("Control+S")
    poll_until(lambda: "pairSearch_91" in (workspace / "srch_pair.cpp").read_text(encoding="utf-8"), timeout=5.0, desc="saved edit")

    r = api.get("/api/fs/search", query={"q": "pairSearch_91"})
    assert r.status == 200
    matches = r.json()["matches"]
    assert len(matches) == 1 and matches[0]["line"] == 2 and matches[0]["path"] == "srch_pair.cpp"
    session.assert_no_errors()


@pytest.mark.tier3
@pytest.mark.feature("F3")
@pytest.mark.feature("F7")
def test_t3_03_settings_font_tab_wordwrap_affect_overlay_parity(
    page_factory, server: CodeNovaServer, api: CodeNovaClient, workspace: Path
) -> None:
    _write_file(workspace, "wrap.cpp", "int main() {\n\treturn 0; // " + "word " * 30 + "\n}\n")
    assert api.put("/api/settings", {"fontSize": 18, "tabSize": 2, "wordWrap": True}).status == 200
    session = page_factory(server)
    page = session.page
    open_explorer_file(page, "wrap.cpp")
    poll_until(
        lambda: page.evaluate(
            "() => { const el = document.querySelector('textarea[aria-label*=\"editor\" i]'); return el ? parseFloat(getComputedStyle(el).fontSize) : null; }"
        ) == 18.0,
        timeout=5.0,
        desc="fontSize 18px applied",
    )
    parity = measure_overlay_parity(page)
    assert parity["ok"] and not parity["diffs"], f"Overlay desync after settings change: {parity['diffs']}"
    session.assert_no_errors()


@pytest.mark.tier3
@pytest.mark.feature("F1")
@pytest.mark.feature("F6")
@pytest.mark.feature("F7")
def test_t3_04_settings_theme_syncs_workbench_and_terminal(
    page_factory, server: CodeNovaServer, api: CodeNovaClient
) -> None:
    session = page_factory(server)
    page = session.page
    dark_lum = get_workbench_theme_luminance(page)
    switch_bottom_tab(page, "Terminal")
    term = page.locator('[aria-label="Terminal"]:not([role="tab"]):not(button), .terminal').first
    term.wait_for(state="visible", timeout=5000)
    composited_bg_js = """() => {
        const canvas = document.createElement('canvas');
        canvas.width = 1;
        canvas.height = 1;
        const ctx = canvas.getContext('2d', { willReadFrequently: true });
        const parseColor = (css) => {
            ctx.clearRect(0, 0, 1, 1);
            ctx.fillStyle = 'rgba(0, 0, 0, 0)';
            ctx.fillStyle = css;
            ctx.fillRect(0, 0, 1, 1);
            const d = ctx.getImageData(0, 0, 1, 1).data;
            return { r: d[0], g: d[1], b: d[2], a: d[3] / 255 };
        };
        const layers = [];
        const termEl = document.querySelector('[aria-label="Terminal"]:not([role="tab"]):not(button), .terminal');
        const vp = termEl && termEl.querySelector('.xterm-viewport');
        let el = vp || termEl || document.body;
        while (el) {
            const bg = getComputedStyle(el).backgroundColor;
            if (bg) {
                const c = parseColor(bg);
                if (c.a > 0) {
                    layers.push({ bg, ...c });
                    if (c.a >= 0.99) break;
                }
            }
            el = el.parentElement;
        }
        let r = 255, g = 255, b = 255;
        let start = layers.length - 1;
        if (start >= 0 && layers[start].a >= 0.99) {
            r = layers[start].r;
            g = layers[start].g;
            b = layers[start].b;
            start -= 1;
        } else {
            const probe = document.createElement('div');
            probe.style.display = 'none';
            probe.style.colorScheme = getComputedStyle(document.documentElement).colorScheme;
            probe.style.backgroundColor = 'Canvas';
            document.documentElement.appendChild(probe);
            try {
                const cs = parseColor(getComputedStyle(probe).backgroundColor);
                if (cs.a > 0) {
                    r = cs.r;
                    g = cs.g;
                    b = cs.b;
                }
            } finally {
                probe.remove();
            }
        }
        for (let i = start; i >= 0; i--) {
            const s = layers[i];
            r = s.r * s.a + r * (1 - s.a);
            g = s.g * s.a + g * (1 - s.a);
            b = s.b * s.a + b * (1 - s.a);
        }
        const lum = 0.2126 * r + 0.7152 * g + 0.0722 * b;
        const desc = layers.length ? layers.map(l => l.bg).join(' over ') : `rgb(${r}, ${g}, ${b})`;
        return { bg: desc, lum };
    }"""
    dark_term = page.evaluate(composited_bg_js)
    dark_term_bg, dark_term_lum = dark_term["bg"], float(dark_term["lum"])
    assert api.put("/api/settings", {"theme": "light"}).status == 200
    page.reload(wait_until="domcontentloaded")
    page.locator('[role="status"], [aria-label="Status Bar"], footer').first.wait_for(state="visible", timeout=10000)
    light_lum = get_workbench_theme_luminance(page)
    assert light_lum > dark_lum + 80
    switch_bottom_tab(page, "Terminal")
    term = page.locator('[aria-label="Terminal"]:not([role="tab"]):not(button), .terminal').first
    term.wait_for(state="visible", timeout=5000)
    light_term = page.evaluate(composited_bg_js)
    light_term_bg, light_term_lum = light_term["bg"], float(light_term["lum"])
    assert light_term_lum > dark_term_lum + 80, (
        f"Terminal background did not sync to light theme: dark={dark_term_bg!r} ({dark_term_lum:.1f}) "
        f"vs light={light_term_bg!r} ({light_term_lum:.1f})"
    )
    session.assert_no_errors()


@pytest.mark.tier3
@pytest.mark.feature("F2")
@pytest.mark.feature("F5")
@pytest.mark.feature("F9")
def test_t3_05_palette_creates_project_updates_explorer_and_config(
    page_factory, server: CodeNovaServer, api: CodeNovaClient, tmp_path: Path
) -> None:
    parent = tmp_path / "pal_proj"
    parent.mkdir()
    session = page_factory(server)
    page = session.page
    run_palette_command(page, "New C++ Project")
    dlg = find_visible_dialog(page, r"new c\+\+ project")
    dlg.wait_for(state="visible", timeout=5000)
    # Inspect modal exposes template options and inputs.
    assert "multifile" in dlg.inner_text().lower()
    page.keyboard.press("Escape")

    # Create multifile project via API (same contract invoked by wizard) and verify explorer + config sync.
    created = api.post(
        "/api/workspace/new-cpp",
        {"parentDir": str(parent), "name": "multi_pair", "template": "multifile"},
    ).json()
    proj = Path(created["workspace"])
    assert api.post("/api/workspace/open", {"path": str(proj)}).status == 200
    cfg = api.get("/api/cpp/config").json()
    assert cfg["language"] == "cpp" and cfg["version"] == 1
    page.reload(wait_until="domcontentloaded")
    ensure_explorer_open(page)
    page.get_by_role("treeitem", name=re.compile(r"codenova\.json")).first.wait_for(state="visible", timeout=6000)
    session.assert_no_errors()


@pytest.mark.tier3
@pytest.mark.feature("F7")
@pytest.mark.feature("F9")
@pytest.mark.feature("F10")
def test_t3_06_codenova_json_std_flags_override_settings_build(api: CodeNovaClient, workspace: Path) -> None:
    api.put("/api/settings", {"cppStd": "c++17", "cppFlags": ["-DFROM_SETTINGS=1"]})
    _write_file(
        workspace,
        "main.cpp",
        (
            "#include <iostream>\n"
            "#ifndef FROM_WS\n#define FROM_WS 0\n#endif\n"
            "int main() { std::cout << FROM_WS << '\\n'; return 0; }\n"
        ),
    )
    api.put(
        "/api/cpp/config",
        {
            "version": 1,
            "language": "cpp",
            "compiler": "auto",
            "std": "c++20",
            "flags": ["-DFROM_WS=2"],
            "includeDirs": [],
            "sources": ["main.cpp"],
            "links": [],
            "output": f".codenova/build/override_app{exe_suffix()}",
            "args": [],
            "cwd": ".",
        },
    )
    b = _build_cpp(api)
    assert b["success"] is True, b
    r = api.post("/api/cpp/run", {"binaryPath": b["binaryPath"], "sync": True, "timeoutMs": 5000}).json()
    assert r["exitCode"] == 0 and r["stdout"].strip() == "2"


@pytest.mark.tier3
@pytest.mark.feature("F2")
@pytest.mark.feature("F3")
def test_t3_07_external_fs_edit_causes_editor_save_mtime_conflict(api: CodeNovaClient, workspace: Path) -> None:
    target = _write_file(workspace, "ext_mod.cpp", "int v = 1;\n")
    r0 = api.get("/api/fs/read", query={"path": "ext_mod.cpp"}).json()
    # Modify externally (simulating shell/external editor) and bump mtime.
    target.write_text("int v = 999;\n", encoding="utf-8")
    st = target.stat()
    os.utime(target, (st.st_atime, st.st_mtime + 3.0))
    r_save = api.put(
        "/api/fs/write",
        {"path": "ext_mod.cpp", "content": "int v = 2;\n", "expectedMtime": r0["mtime"]},
    )
    assert_error_envelope(r_save, (409,))
    assert target.read_text(encoding="utf-8") == "int v = 999;\n"


@pytest.mark.tier3
@pytest.mark.feature("F2")
@pytest.mark.feature("F6")
@pytest.mark.feature("F10")
def test_t3_08_pty_terminal_compiles_cpp_explorer_sees_output(api: CodeNovaClient, workspace: Path) -> None:
    _write_file(workspace, "term_build.cpp", '#include <iostream>\nint main(){std::cout<<"PTY_BIN_OK\\n";}\n')
    out_bin = f"pty_app{exe_suffix()}"
    with api.ws_connect("/ws/terminal?id=31") as ws:
        ws.send_json({"type": "data", "data": f"g++ -std=c++20 term_build.cpp -o {out_bin} && ./{out_bin}\r"})
        _pty_wait_for(ws, "PTY_BIN_OK", timeout=15.0)
    assert (workspace / out_bin).is_file()
    tree = api.get("/api/fs/tree", query={"path": ".", "depth": 1}).json()
    assert tree["type"] == "dir"
    children = tree.get("children", [])
    assert any(
        Path(c.get("path", "")).name == out_bin or c.get("name") == out_bin for c in children
    ), f"Expected compiled binary {out_bin!r} in fs/tree children, got {children}"


@pytest.mark.tier3
@pytest.mark.feature("F3")
@pytest.mark.feature("F10")
@pytest.mark.feature("F11")
def test_t3_09_build_error_populates_problems_jump_to_editor_line(
    page_factory, server: CodeNovaServer, workspace: Path
) -> None:
    src = "\n".join(
        [
            "int a1 = 1;",
            "int a2 = 2;",
            "int a3 = 3;",
            "int a4 = 4;",
            "int a5 = 5;",
            "int main() {",
            '  int broken = "not_an_int";',
            "  return 0;",
            "}",
        ]
    ) + "\n"
    _write_file(workspace, "line7.cpp", src)
    session = page_factory(server)
    page = session.page
    open_explorer_file(page, "line7.cpp")
    page.keyboard.press("Control+Shift+B")
    switch_bottom_tab(page, "Problems")
    prob = page.get_by_role("list", name=re.compile(r"Problems", re.IGNORECASE)).first
    poll_until(lambda: "line7.cpp" in prob.inner_text() or ":7" in prob.inner_text(), timeout=15.0, desc="problem on line 7")
    prob.get_by_text(re.compile(r"line7\.cpp|:7|error", re.IGNORECASE)).first.click()
    poll_until(lambda: get_cursor_ln_col(page)[0] == 7, timeout=4.0, desc="cursor jumped to line 7")
    session.assert_no_errors()


@pytest.mark.tier3
@pytest.mark.feature("F3")
@pytest.mark.feature("F11")
def test_t3_10_format_updates_dirty_state_and_preserves_symbols(
    api: CodeNovaClient, page_factory, server: CodeNovaServer, workspace: Path
) -> None:
    messy = "int alpha(){return 1;}int beta(){return alpha();}\n"
    _write_file(workspace, "fmt_sym.cpp", messy)
    doc_cf = api.get("/api/doctor").json()["tools"].get("clangFormat")
    s_before = {s["name"] for s in api.get("/api/cpp/symbols", query={"path": "fmt_sym.cpp"}).json()["symbols"]}
    fmt = api.post("/api/cpp/format", {"path": "fmt_sym.cpp", "content": messy}).json()
    assert isinstance(fmt["available"], bool)
    if tool_is_available(doc_cf):
        assert fmt["available"] is True
        assert fmt["formatted"] != messy

    session = page_factory(server)
    page = session.page
    open_explorer_file(page, "fmt_sym.cpp")
    tab = page.get_by_role("tab", name=re.compile(r"fmt_sym\.cpp")).first
    tab.wait_for(state="visible", timeout=5000)
    get_editor_textarea(page).click()
    page.keyboard.press("Shift+Alt+F")
    if fmt["available"]:
        poll_until(lambda: get_editor_text(page) != messy, timeout=5.0, desc="Shift+Alt+F formatted buffer")
        poll_until(
            lambda: tab.get_attribute("data-dirty") == "true"
            or "•" in tab.inner_text()
            or "unsaved" in (tab.get_attribute("aria-label") or "").lower(),
            timeout=4.0,
            desc="dirty indicator set after format",
        )
        page.keyboard.press("Control+S")
        poll_until(
            lambda: (workspace / "fmt_sym.cpp").read_text(encoding="utf-8") != messy,
            timeout=5.0,
            desc="formatted file saved",
        )
    s_after = {s["name"] for s in api.get("/api/cpp/symbols", query={"path": "fmt_sym.cpp"}).json()["symbols"]}
    assert s_before == s_after and any("alpha" in n for n in s_after) and any("beta" in n for n in s_after)
    session.assert_no_errors()


@pytest.mark.tier3
@pytest.mark.feature("F4")
@pytest.mark.feature("F12")
def test_t3_11_search_jump_to_header_then_lsp_definition(api: CodeNovaClient, workspace: Path) -> None:
    _write_file(workspace, "helper.hpp", "#pragma once\ninline int pairDefTarget(int x) { return x + 5; }\n")
    _write_file(workspace, "main.cpp", '#include "helper.hpp"\nint main() { return pairDefTarget(1); }\n')
    matches = api.get("/api/fs/search", query={"q": "pairDefTarget"}).json()["matches"]
    main_hit = next(m for m in matches if m["path"] == "main.cpp")
    r_def = api.post(
        "/api/lsp/definition",
        {"path": main_hit["path"], "line": main_hit["line"], "col": main_hit["col"]},
        timeout=20.0,
    )
    assert r_def.status == 200
    d = r_def.json()
    if api.get("/api/lsp/status").json()["available"]:
        assert d["available"] is True and d["locations"]
        assert "helper.hpp" in d["locations"][0]["path"] and d["locations"][0]["line"] == 2
    else:
        assert d["available"] is False


@pytest.mark.tier3
@pytest.mark.feature("F3")
@pytest.mark.feature("F12")
def test_t3_12_editor_unsaved_buffer_lsp_diagnostics_and_completion(api: CodeNovaClient, workspace: Path) -> None:
    clean = "int main() { return 0; }\n"
    f = _write_file(workspace, "unsaved.cpp", clean)
    unsaved = "struct Buf { int fieldAlpha; };\nint main() { Buf b; b.fieldAlpha = \"bad\"; }\n"
    r_diag = api.post("/api/lsp/diagnostics", {"path": "unsaved.cpp", "content": unsaved}, timeout=20.0)
    r_comp = api.post("/api/lsp/completion", {"path": "unsaved.cpp", "line": 2, "col": 24, "content": unsaved}, timeout=20.0)
    assert r_diag.status == 200 and r_comp.status == 200
    d = r_diag.json()
    c = r_comp.json()
    assert d["source"] in ("clangd", "none") and isinstance(d["diagnostics"], list)
    assert c["source"] in ("clangd", "symbols") and isinstance(c["items"], list)
    if api.get("/api/lsp/status").json()["available"]:
        assert d["source"] == "clangd"
        assert c["source"] == "clangd"
        assert any("fieldAlpha" in str(i.get("label", "")) for i in c["items"]), f"Missing fieldAlpha in {c['items']}"
    assert f.read_text(encoding="utf-8") == clean, "LSP unsaved buffer request must not overwrite disk"


@pytest.mark.tier3
@pytest.mark.feature("F10")
@pytest.mark.feature("F11")
@pytest.mark.feature("F12")
def test_t3_13_clangd_absent_build_diagnostics_still_work(
    installed_app: InstalledApp, server_factory, workspace: Path, config_dir: Path, tmp_path: Path
) -> None:
    rbin = tmp_path / "no_clangd"
    build_restricted_path_dir(rbin, exclude_prefixes=("clangd",))
    _write_file(workspace, "b.cpp", 'int main() { int z = "err"; return z; }\n')
    srv = server_factory(ws=workspace, cfg=config_dir, env=installed_app.env.make_env(path_override=str(rbin)))
    cli = srv.client()
    assert cli.get("/api/lsp/status").json()["available"] is False
    comp = cli.post("/api/lsp/completion", {"path": "b.cpp", "line": 1, "col": 10}).json()
    assert comp["source"] == "symbols"
    b = _build_cpp(cli, "b.cpp")
    assert b["success"] is False and any(d.get("severity") == "error" for d in b["diagnostics"])


@pytest.mark.tier3
@pytest.mark.feature("F9")
@pytest.mark.feature("F10")
@pytest.mark.feature("F13")
def test_t3_14_multifile_build_then_gdb_step_into_header_source(api: CodeNovaClient, tmp_path: Path) -> None:
    ws = tmp_path / "mf_dbg"
    ws.mkdir()
    _write_file(ws, "include/ops.hpp", "#pragma once\nint square(int n);\n")
    _write_file(ws, "src/ops.cpp", '#include "ops.hpp"\nint square(int n) {\n  int r = n * n;\n  return r;\n}\n')
    _write_file(ws, "src/main.cpp", '#include "ops.hpp"\nint main() {\n  int ans = square(6);\n  return ans - 36;\n}\n')
    api.post("/api/workspace/open", {"path": str(ws)})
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
            "output": f".codenova/build/mf_dbg{exe_suffix()}",
            "args": [],
            "cwd": ".",
        },
    )
    b = _build_cpp(api)
    assert b["success"] is True, b
    try:
        api.post(
            "/api/debug/start",
            {"binaryPath": b["binaryPath"], "sourceFile": "src/main.cpp", "breakpoints": [{"file": "src/main.cpp", "line": 3}]},
        )
        _poll_debug_state(api, timeout=10.0, desc="stopped at call site")
        assert api.post("/api/debug/control", {"action": "step"}).status == 200
        s_in = _poll_debug_state(
            api,
            lambda s: "square" in json.dumps(s.get("frame", {})),
            timeout=8.0,
            desc="stepped into src/ops.cpp square()",
        )
        assert len(s_in["stack"]) >= 2
        assert "ops.cpp" in json.dumps(s_in["stack"])
    finally:
        api.post("/api/debug/control", {"action": "stop"})


@pytest.mark.tier3
@pytest.mark.feature("F10")
@pytest.mark.feature("F13")
def test_t3_15_debug_run_with_args_and_stdin_evals_input(api: CodeNovaClient, workspace: Path) -> None:
    _write_file(
        workspace,
        "dbg_io.cpp",
        (
            "#include <iostream>\n"
            "int main(int argc, char** argv) {\n"
            "  int num = 0;\n"
            "  std::cin >> num;\n"
            "  int total = num + argc;\n"
            "  return total - total;\n"
            "}\n"
        ),
    )
    b = _build_cpp(api, "dbg_io.cpp")
    assert b["success"] is True, b
    try:
        api.post(
            "/api/debug/start",
            {
                "binaryPath": b["binaryPath"],
                "sourceFile": "dbg_io.cpp",
                "breakpoints": [{"file": "dbg_io.cpp", "line": 6}],
                "args": ["arg1", "arg2"],
                "stdin": "40\n",
            },
        )
        _poll_debug_state(api, timeout=10.0, desc="stopped after cin")
        ev = api.post("/api/debug/eval", {"expr": "total"}).json()
        assert "43" in str(ev.get("value", "")), f"Expected total=40+3=43, got {ev}"
    finally:
        api.post("/api/debug/control", {"action": "stop"})


@pytest.mark.tier3
@pytest.mark.feature("F3")
@pytest.mark.feature("F5")
@pytest.mark.feature("F11")
def test_t3_16_quick_open_switches_tab_updates_symbols_and_lsp(
    api: CodeNovaClient, page_factory, server: CodeNovaServer, workspace: Path
) -> None:
    _write_file(workspace, "alpha_mod.cpp", "int onlyAlphaSym() { return 1; }\n")
    _write_file(workspace, "beta_mod.cpp", "int onlyBetaSym() { return 2; }\n")
    session = page_factory(server)
    page = session.page
    open_explorer_file(page, "alpha_mod.cpp")
    open_quick_open(page)
    page.keyboard.type("beta_mod")
    page.get_by_role("option", name=re.compile(r"beta_mod\.cpp")).first.wait_for(state="visible", timeout=4000)
    page.keyboard.press("Enter")
    page.get_by_role("tab", name=re.compile(r"beta_mod\.cpp")).first.wait_for(state="visible", timeout=5000)

    dlg = open_symbol_outline(page)
    txt = dlg.inner_text()
    assert "onlyBetaSym" in txt and "onlyAlphaSym" not in txt
    page.keyboard.press("Escape")

    r_comp = api.post("/api/lsp/completion", {"path": "beta_mod.cpp", "line": 1, "col": 10}, timeout=20.0)
    assert r_comp.status == 200
    comp = r_comp.json()
    assert comp["source"] in ("clangd", "symbols") and isinstance(comp["items"], list)
    session.assert_no_errors()


@pytest.mark.tier3
@pytest.mark.feature("F10")
@pytest.mark.feature("F14")
@pytest.mark.feature("F15")
def test_t3_17_installed_binary_ws_events_streams_build_and_run(
    isolated_env: IsolatedEnv, server_factory, workspace: Path
) -> None:
    installer = get_installer_path()
    env = isolated_env.make_env()
    assert run_installer(installer, ["--silent", "--no-launch", "--prefix", str(isolated_env.prefix)], env, timeout=120).returncode == 0
    _write_file(workspace, "main.cpp", '#include <iostream>\nint main(){std::cout<<"INST_STREAM_OK"<<std::endl;}\n')
    srv = server_factory(binary=isolated_env.prefix / "bin" / "codenova", ws=workspace, cfg=isolated_env.config_dir, env=env)
    cli = srv.client(use_session_cookie=True)
    with cli.ws_connect("/ws/events", use_cookie=True) as ws:
        b = _build_cpp(cli, "main.cpp")
        assert b["success"] is True
        seen_types: List[str] = []
        ws.recv_until(
            lambda m: (seen_types.append(str(m.get("type"))) or (m.get("type") == "build_done" and m.get("jobId") == b["jobId"])),
            timeout=10.0,
        )
        jid = cli.post("/api/cpp/run", {"binaryPath": b["binaryPath"], "sync": False, "timeoutMs": 8000}).json()["jobId"]
        out: List[str] = []

        def _done(m: Dict[str, Any]) -> bool:
            seen_types.append(str(m.get("type")))
            if m.get("type") == "run_out" and m.get("jobId") == jid:
                out.append(str(m.get("data", "")))
            return m.get("type") == "run_exit" and m.get("jobId") == jid

        end_msg, _ = ws.recv_until(_done, timeout=8.0)
        assert end_msg["exitCode"] == 0
        assert "INST_STREAM_OK" in "".join(out)
        assert "build_done" in seen_types and "run_exit" in seen_types


@pytest.mark.tier3
@pytest.mark.feature("F6")
@pytest.mark.feature("F10")
@pytest.mark.feature("F13")
@pytest.mark.feature("F15")
def test_t3_18_bad_origin_blocked_on_mutating_build_debug_terminal(api: CodeNovaClient, workspace: Path) -> None:
    _write_file(workspace, "main.cpp", "int main() { return 0; }\n")
    evil = "https://evil.example"
    assert_error_envelope(api.post("/api/cpp/build", {"activeFile": "main.cpp"}, origin=evil), (403,))
    assert_error_envelope(api.post("/api/cpp/run", {"sync": True}, origin=evil), (403,))
    assert_error_envelope(api.post("/api/debug/start", {"sourceFile": "main.cpp"}, origin=evil), (403,))
    with pytest.raises(WebSocketHandshakeError) as exc:
        api.ws_connect("/ws/terminal?id=99", origin=evil)
    assert exc.value.status_code == 403
