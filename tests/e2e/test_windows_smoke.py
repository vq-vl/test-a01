"""Windows x86_64 NSIS Installer & w64devkit Smoke Test Suite.

Target runner: Native Windows x86_64 (e.g. GitHub Actions `windows-latest`).
Ignored automatically during Linux Tier 1-4 runs via `conftest.py` `collect_ignore`
(override with `CODENOVA_COLLECT_WINDOWS=1` or `./tests/e2e/run_e2e.sh --tier windows --collect-only`).

Verifies (9 smoke tests):
- Silent NSIS install with raw unquoted `/S /D=<dir>` (including spaces) inside isolated temp dirs
- Bundled offline `w64devkit` v2.12.1 (`w64devkit/bin/g++.exe`) and `COPYING.MinGW-w64-runtime.txt`
- `codenova.exe --version`, `--doctor --json` (bundled `w64devkit` `g++.exe` preferred first + `smokeTestOk`)
- Loopback `/api/health`, `401`/`403` auth/Host/Origin HTTP+WS security, `/ws/events` ping->pong
- Real C++20 build & run producing `.exe` binary with args & stdin
- Windows backslash / `\\\\?\\` / drive-letter / UNC / `%2e%2e%5c` / NUL confinement
- Default `%APPDATA%\\CodeNova` persistence (without `--config-dir`) + `--config-dir` override + browser metadata
- Win32 `CreateProcessW` subchild process-tree timeout termination (Job Object / kill tree)
- ConPTY `/ws/terminal` echo (ANSI-stripped, split-marker), resize, and exit code 7
- Silent NSIS uninstall with raw unquoted `Uninstall.exe /S _?=<dir>` (spaced dir) removing `codenova.exe` and `w64devkit` while preserving `%APPDATA%\\CodeNova\\settings.json`
"""

from __future__ import annotations

import ctypes
import dataclasses
import json
import os
import re
import shutil
import subprocess
import tempfile
import time
from pathlib import Path
from typing import Any, Dict, List, Optional, Tuple

import pytest

from conftest import (
    DEFAULT_WIN_INSTALLER,
    EXPECTED_DOCTOR_TOOLS,
    EXPECTED_VERSION,
    CodeNovaServer,
    assert_error_envelope,
    poll_until,
)
from ws_client import WebSocketHandshakeError


@dataclasses.dataclass
class WinIsolatedEnv:
    root: Path
    userprofile: Path
    localappdata: Path
    appdata: Path
    temp_dir: Path
    install_dir: Path
    config_dir: Path

    def make_env(self) -> Dict[str, str]:
        env = dict(os.environ)
        env["USERPROFILE"] = str(self.userprofile)
        env["HOME"] = str(self.userprofile)
        env["LOCALAPPDATA"] = str(self.localappdata)
        env["APPDATA"] = str(self.appdata)
        env["TEMP"] = str(self.temp_dir)
        env["TMP"] = str(self.temp_dir)
        env.pop("XDG_CONFIG_HOME", None)
        return env


def _make_win_env(base: Path, *, install_dir_name: str = "CodeNova") -> WinIsolatedEnv:
    root = base.resolve()
    up = root / "user"
    local = up / "AppData" / "Local"
    roaming = up / "AppData" / "Roaming"
    tmp = root / "temp"
    inst = root / install_dir_name
    cfg = roaming / "CodeNova"
    for p in (up, local, roaming, tmp):
        p.mkdir(parents=True, exist_ok=True)
    return WinIsolatedEnv(
        root=root,
        userprofile=up,
        localappdata=local,
        appdata=roaming,
        temp_dir=tmp,
        install_dir=inst,
        config_dir=cfg,
    )


def _get_win_installer() -> Path:
    raw = os.environ.get("CODENOVA_WIN_SETUP_EXE") or os.environ.get("CODENOVA_SETUP_RUN")
    return Path(raw).resolve() if raw else DEFAULT_WIN_INSTALLER


def _build_nsis_install_cmdline(installer: Path, install_dir: Path) -> str:
    # NSIS requires /D=<dir> as the LAST parameter and UNQUOTED even when <dir>
    # contains spaces. Strip trailing slashes so nothing escapes or confuses NSIS.
    inst_str = str(install_dir).rstrip("\\/")
    return f'"{installer}" /S /D={inst_str}'


def _build_nsis_uninstall_cmdline(uninstall_exe: Path, install_dir: Path) -> str:
    # NSIS requires _?=<dir> as the LAST parameter and UNQUOTED so Uninstall.exe
    # runs synchronously in-place without self-copying to %TEMP%.
    inst_str = str(install_dir).rstrip("\\/")
    return f'"{uninstall_exe}" /S _?={inst_str}'


def _run_nsis_silent_install(installer: Path, install_dir: Path, env: Dict[str, str]) -> subprocess.CompletedProcess[str]:
    cmdline = _build_nsis_install_cmdline(installer, install_dir)
    return subprocess.run(cmdline, shell=False, env=env, text=True, capture_output=True, timeout=180)


def _run_nsis_silent_uninstall(uninstall_exe: Path, install_dir: Path, env: Dict[str, str]) -> subprocess.CompletedProcess[str]:
    cmdline = _build_nsis_uninstall_cmdline(uninstall_exe, install_dir)
    return subprocess.run(cmdline, shell=False, env=env, text=True, capture_output=True, timeout=120)


_ANSI_CUR_FWD_RE = re.compile(r"\x1b\[\d*C")
_ANSI_STRIP_RE = re.compile(r"\x1b(?:\[[0-?]*[ -/]*[@-~]|\][^\x07\x1b]*(?:\x07|\x1b\\)|[()*+][0-9A-Za-z]|[@-Z\\-_])")


def _strip_ansi(text: str) -> str:
    # ConPTY may emit CSI cursor-forward (\x1b[1C) in place of spaces; preserve word separation.
    return _ANSI_STRIP_RE.sub("", _ANSI_CUR_FWD_RE.sub(" ", text))


def _pty_wait_for_regex(ws: Any, pattern: re.Pattern[str], *, timeout: float = 12.0) -> Tuple[str, re.Match[str]]:
    deadline = time.monotonic() + timeout
    buf: List[str] = []
    while time.monotonic() < deadline:
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            break
        try:
            msg = ws.recv_json(timeout=remaining)
        except TimeoutError:
            break
        if msg.get("type") == "data":
            buf.append(str(msg.get("data", "")))
            clean = _strip_ansi("".join(buf))
            m = pattern.search(clean)
            if m:
                return clean, m
        elif msg.get("type") == "exit":
            raise AssertionError(
                f"ConPTY exited early ({msg}) before matching {pattern.pattern!r}; "
                f"saw {_strip_ansi(''.join(buf))[-600:]!r}"
            )
    raise AssertionError(
        f"Timed out waiting for ConPTY regex {pattern.pattern!r}; "
        f"saw {_strip_ansi(''.join(buf))[-600:]!r}; raw={''.join(buf)[-600:]!r}"
    )


def _browser_entry_text(entry: Any) -> str:
    if isinstance(entry, str):
        return entry
    if isinstance(entry, dict):
        parts = [v for k in ("name", "path") if isinstance((v := entry.get(k)), str) and v.strip()]
        return " ".join(parts)
    return ""


def _is_valid_browser_entry(entry: Any) -> bool:
    if isinstance(entry, str):
        return bool(entry.strip())
    if isinstance(entry, dict):
        vals = [entry.get(k) for k in ("name", "path")]
        return all(v is None or isinstance(v, str) for v in vals) and any(
            isinstance(v, str) and bool(v.strip()) for v in vals
        )
    return False


def _host_supported_windows_browsers(env: Dict[str, str]) -> List[str]:
    found: List[str] = []
    for exe in ("msedge.exe", "chrome.exe", "brave.exe"):
        hit = shutil.which(exe, path=env.get("PATH"))
        if hit:
            found.append(hit)
    rel_paths = (
        Path("Microsoft") / "Edge" / "Application" / "msedge.exe",
        Path("Google") / "Chrome" / "Application" / "chrome.exe",
        Path("BraveSoftware") / "Brave-Browser" / "Application" / "brave.exe",
    )
    for root_env in ("ProgramFiles(x86)", "ProgramFiles"):
        root = os.environ.get(root_env)
        if not root:
            continue
        for rel in rel_paths:
            cand = Path(root) / rel
            if cand.is_file():
                found.append(str(cand))
    return found


def _win_pid_alive(pid: int) -> bool:
    PROCESS_QUERY_LIMITED_INFORMATION = 0x1000
    STILL_ACTIVE = 259
    ERROR_ACCESS_DENIED = 5
    k32 = ctypes.WinDLL("kernel32", use_last_error=True)
    k32.OpenProcess.argtypes = [ctypes.c_uint32, ctypes.c_int, ctypes.c_uint32]
    k32.OpenProcess.restype = ctypes.c_void_p
    k32.GetExitCodeProcess.argtypes = [ctypes.c_void_p, ctypes.POINTER(ctypes.c_uint32)]
    k32.GetExitCodeProcess.restype = ctypes.c_uint32
    k32.CloseHandle.argtypes = [ctypes.c_void_p]
    k32.CloseHandle.restype = ctypes.c_uint32
    handle = k32.OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, False, int(pid))
    if not handle:
        return ctypes.get_last_error() == ERROR_ACCESS_DENIED
    try:
        code = ctypes.c_uint32(0)
        if not k32.GetExitCodeProcess(handle, ctypes.byref(code)):
            return True
        return code.value == STILL_ACTIVE
    finally:
        k32.CloseHandle(handle)


def _win_force_kill_pid(pid: int) -> None:
    subprocess.run(
        ["taskkill", "/T", "/F", "/PID", str(pid)],
        capture_output=True,
        text=True,
        timeout=10,
        check=False,
    )


def _rmtree_with_retry(path: Path, *, timeout: float = 5.0) -> None:
    deadline = time.monotonic() + timeout
    while path.exists() and time.monotonic() < deadline:
        try:
            shutil.rmtree(path)
            return
        except OSError:
            time.sleep(0.2)
    shutil.rmtree(path, ignore_errors=True)


def _find_bundled_file(root: Path, filename: str) -> Optional[Path]:
    for cand in root.rglob(filename):
        if cand.is_file():
            return cand
    return None


@pytest.fixture(scope="module")
def win_installed_env(tmp_path_factory: pytest.TempPathFactory) -> WinIsolatedEnv:
    installer = _get_win_installer()
    assert installer.is_file(), f"Windows NSIS installer not found: {installer}"
    wenv = _make_win_env(tmp_path_factory.mktemp("codenova_win_install"))
    proc = _run_nsis_silent_install(installer, wenv.install_dir, wenv.make_env())
    assert proc.returncode == 0, f"NSIS silent install failed (rc={proc.returncode}): {proc.stdout}\n{proc.stderr}"
    return wenv


@pytest.mark.windows
def test_win_01_silent_install_and_bundled_w64devkit(win_installed_env: WinIsolatedEnv) -> None:
    inst = win_installed_env.install_dir
    codenova_exe = _find_bundled_file(inst, "codenova.exe")
    uninstall_exe = _find_bundled_file(inst, "Uninstall.exe")
    gpp_exe = _find_bundled_file(inst, "g++.exe")
    mingw_license = _find_bundled_file(inst, "COPYING.MinGW-w64-runtime.txt")

    assert codenova_exe is not None, f"codenova.exe missing under {inst}"
    assert uninstall_exe is not None, f"Uninstall.exe missing under {inst}"
    assert gpp_exe is not None, f"Bundled w64devkit/bin/g++.exe missing under {inst}"
    assert "w64devkit" in str(gpp_exe).lower(), f"Expected g++.exe under w64devkit/, got {gpp_exe}"
    assert mingw_license is not None, f"COPYING.MinGW-w64-runtime.txt missing under {inst}"


@pytest.mark.windows
def test_win_02_cli_version_and_doctor_detects_bundled_gpp(win_installed_env: WinIsolatedEnv) -> None:
    codenova_exe = _find_bundled_file(win_installed_env.install_dir, "codenova.exe")
    assert codenova_exe is not None
    env = win_installed_env.make_env()

    r_ver = subprocess.run([str(codenova_exe), "--version"], env=env, text=True, capture_output=True, timeout=15)
    assert r_ver.returncode == 0
    assert r_ver.stdout.strip() == f"CodeNova {EXPECTED_VERSION}"

    r_doc = subprocess.run(
        [str(codenova_exe), "--doctor", "--json"],
        env=env,
        text=True,
        capture_output=True,
        timeout=30,
    )
    assert r_doc.returncode == 0, r_doc.stderr
    doc = json.loads(r_doc.stdout)
    assert doc["status"] == "ok", f"Expected bundled compiler status='ok', got {doc}"
    assert isinstance(doc["compilers"], list) and len(doc["compilers"]) >= 1
    gpp_entries = [c for c in doc["compilers"] if "g++.exe" in str(c.get("path", "")).lower()]
    assert gpp_entries, f"No g++.exe detected in doctor report: {doc['compilers']}"
    first_gpp_path = str(gpp_entries[0].get("path", "")).lower()
    assert "w64devkit" in first_gpp_path, f"Expected bundled w64devkit g++.exe first, got {gpp_entries}"
    assert gpp_entries[0].get("smokeTestOk") is True, f"Bundled g++.exe smoke test failed: {gpp_entries[0]}"
    for key in EXPECTED_DOCTOR_TOOLS:
        assert key in doc["tools"], f"Missing tools.{key} in Windows doctor report"


@pytest.mark.windows
def test_win_03_server_health_auth_and_ws_ping(win_installed_env: WinIsolatedEnv, tmp_path: Path) -> None:
    codenova_exe = _find_bundled_file(win_installed_env.install_dir, "codenova.exe")
    assert codenova_exe is not None
    ws = tmp_path / "ws_auth"
    ws.mkdir()
    with CodeNovaServer(codenova_exe, workspace=ws, config_dir=win_installed_env.config_dir, env=win_installed_env.make_env()) as srv:
        unauth = srv.unauth_client()
        r_health = unauth.get("/api/health", auth="none", origin=None)
        assert r_health.status == 200
        assert r_health.json()["version"] == EXPECTED_VERSION
        assert r_health.json()["authRequired"] is True
        assert_error_envelope(unauth.get("/api/workspace", auth="none"), (401,))

        r_sess = unauth.get("/api/auth/session", query={"token": "bad"}, auth="none", origin=None)
        assert r_sess.status == 403
        cli = srv.client(use_session_cookie=True)
        assert_error_envelope(cli.get("/api/workspace", host_header="evil.example:12345"), (403,))
        assert_error_envelope(cli.post("/api/fs/create", {"path": "x.txt", "type": "file"}, origin="https://evil.example"), (403,))
        with pytest.raises(WebSocketHandshakeError) as exc:
            cli.ws_connect("/ws/events", origin="https://evil.example")
        assert exc.value.status_code == 403

        with cli.ws_connect("/ws/events", use_cookie=True) as ws_conn:
            ws_conn.send_json({"type": "ping"})
            pong, _ = ws_conn.recv_until(lambda m: m.get("type") == "pong", timeout=5.0)
            assert pong["type"] == "pong"


@pytest.mark.windows
def test_win_04_cpp_build_and_run_exe_with_args_stdin(win_installed_env: WinIsolatedEnv, tmp_path: Path) -> None:
    codenova_exe = _find_bundled_file(win_installed_env.install_dir, "codenova.exe")
    assert codenova_exe is not None
    ws = tmp_path / "ws_cpp"
    ws.mkdir()
    (ws / "main.cpp").write_text(
        (
            "#include <iostream>\n#include <string>\n"
            "int main(int argc, char** argv) {\n"
            "  std::string line; std::getline(std::cin, line);\n"
            "  std::cout << \"WIN_OK:\" << (argc > 1 ? argv[1] : \"none\") << \":\" << line << '\\n';\n"
            "  return 0;\n"
            "}\n"
        ),
        encoding="utf-8",
    )
    with CodeNovaServer(codenova_exe, workspace=ws, config_dir=win_installed_env.config_dir, env=win_installed_env.make_env()) as srv:
        cli = srv.client()
        b_resp = cli.post("/api/cpp/build", {"activeFile": "main.cpp"}, timeout=60.0)
        assert b_resp.status == 200, b_resp.text
        build = b_resp.json()
        assert build["success"] is True and build["exitCode"] == 0, build
        assert str(build["binaryPath"]).lower().endswith(".exe"), f"Expected .exe binary on Windows, got {build['binaryPath']!r}"

        r_resp = cli.post(
            "/api/cpp/run",
            {"binaryPath": build["binaryPath"], "args": ["nova_arg"], "stdin": "win_stdin\n", "sync": True, "timeoutMs": 5000},
        )
        assert r_resp.status == 200
        run = r_resp.json()
        assert run["exitCode"] == 0 and run["timedOut"] is False
        assert "WIN_OK:nova_arg:win_stdin" in run["stdout"]


@pytest.mark.windows
def test_win_05_windows_path_confinement_and_traversal_blocked(win_installed_env: WinIsolatedEnv, tmp_path: Path) -> None:
    codenova_exe = _find_bundled_file(win_installed_env.install_dir, "codenova.exe")
    assert codenova_exe is not None
    ws = tmp_path / "ws_sec"
    ws.mkdir()
    outside = tmp_path / "outside_win_secret.txt"
    outside.write_text("WIN_TOP_SECRET", encoding="utf-8")

    with CodeNovaServer(codenova_exe, workspace=ws, config_dir=win_installed_env.config_dir, env=win_installed_env.make_env()) as srv:
        cli = srv.client()
        bad_paths = (
            r"..\..\outside_win_secret.txt",
            r"..\outside_win_secret.txt",
            r"\\?\C:\Windows\System32\drivers\etc\hosts",
            r"\\server\share\secret.txt",
            r"C:\Windows\win.ini",
            "main.cpp\x00.txt",
        )
        for bad in bad_paths:
            r_read = cli.get("/api/fs/read", query={"path": bad})
            assert_error_envelope(r_read, (400, 403))
            assert "WIN_TOP_SECRET" not in r_read.text
            r_write = cli.put("/api/fs/write", {"path": bad, "content": "pwn"})
            assert_error_envelope(r_write, (400, 403))

        r_enc = cli.request("GET", raw_path="/api/fs/read?path=%2e%2e%5coutside_win_secret.txt")
        assert_error_envelope(r_enc, (400, 403))
        assert outside.read_text(encoding="utf-8") == "WIN_TOP_SECRET"


@pytest.mark.windows
def test_win_06_default_appdata_settings_and_browser_detection(
    win_installed_env: WinIsolatedEnv, tmp_path: Path
) -> None:
    codenova_exe = _find_bundled_file(win_installed_env.install_dir, "codenova.exe")
    assert codenova_exe is not None
    ws = tmp_path / "ws_cfg"
    ws.mkdir()
    wenv_default = _make_win_env(tmp_path / "default_cfg")
    env = wenv_default.make_env()

    with CodeNovaServer(codenova_exe, workspace=ws, config_dir=None, env=env) as s1:
        c1 = s1.client()
        assert c1.put("/api/settings", {"theme": "light", "fontSize": 17, "tabSize": 2}).status == 200
        doc = c1.get("/api/doctor").json()
        browsers = doc.get("browsers")
        assert isinstance(browsers, list), f"Expected browsers list, got {browsers!r}"
        for entry in browsers:
            assert _is_valid_browser_entry(entry), f"Invalid /api/doctor browsers entry shape: {entry!r}"
        host_browsers = _host_supported_windows_browsers(env)
        if host_browsers:
            assert len(browsers) >= 1, (
                f"Host has supported browsers {host_browsers}, but /api/doctor returned browsers=[]"
            )
            assert any(
                re.search(r"msedge|edge|chrome|brave", _browser_entry_text(b), re.IGNORECASE)
                for b in browsers
            ), f"Expected msedge/chrome/brave entry in /api/doctor browsers, got {browsers!r}"

    with CodeNovaServer(codenova_exe, workspace=ws, config_dir=None, env=env) as s2:
        got = s2.client().get("/api/settings").json()
        assert got["theme"] == "light" and got["fontSize"] == 17 and got["tabSize"] == 2
        expected_cfg_file = wenv_default.appdata / "CodeNova" / "settings.json"
        assert expected_cfg_file.is_file(), f"Default %APPDATA%\\CodeNova\\settings.json missing: {expected_cfg_file}"
        matched_dirs = [p.name for p in wenv_default.appdata.iterdir() if p.name.lower() == "codenova"]
        assert matched_dirs == ["CodeNova"], f"Expected exact 'CodeNova' casing under %APPDATA%, got {matched_dirs}"
        assert not (wenv_default.localappdata / "CodeNova" / "settings.json").exists(), (
            "Expected %APPDATA%\\CodeNova to take priority over %LOCALAPPDATA%\\CodeNova"
        )

    override_cfg = tmp_path / "cfg_override"
    with CodeNovaServer(codenova_exe, workspace=ws, config_dir=override_cfg, env=env) as s3:
        assert s3.client().put("/api/settings", {"fontSize": 19}).status == 200
        assert (override_cfg / "settings.json").is_file()
        assert json.loads((wenv_default.appdata / "CodeNova" / "settings.json").read_text(encoding="utf-8"))["fontSize"] == 17


@pytest.mark.windows
def test_win_07_process_tree_timeout_termination(win_installed_env: WinIsolatedEnv, tmp_path: Path) -> None:
    codenova_exe = _find_bundled_file(win_installed_env.install_dir, "codenova.exe")
    assert codenova_exe is not None
    ws = tmp_path / "ws_timeout"
    ws.mkdir()
    (ws / "tree_spin.cpp").write_text(
        (
            "#include <windows.h>\n"
            "#include <fstream>\n"
            "#include <iostream>\n"
            "#include <string>\n"
            "int main(int argc, char** argv) {\n"
            "  if (argc > 1 && std::string(argv[1]) == \"--child\") {\n"
            "    while (true) Sleep(100);\n"
            "    return 0;\n"
            "  }\n"
            "  wchar_t self_path[MAX_PATH];\n"
            "  DWORD n = GetModuleFileNameW(NULL, self_path, MAX_PATH);\n"
            "  if (n == 0 || n >= MAX_PATH) return 2;\n"
            "  std::wstring cmdline = L\"\\\"\" + std::wstring(self_path, n) + L\"\\\" --child\";\n"
            "  STARTUPINFOW si{};\n"
            "  si.cb = sizeof(si);\n"
            "  PROCESS_INFORMATION pi{};\n"
            "  if (!CreateProcessW(self_path, cmdline.data(), NULL, NULL, FALSE, 0, NULL, NULL, &si, &pi)) {\n"
            "    return 3;\n"
            "  }\n"
            "  if (argc > 1) {\n"
            "    std::ofstream out(argv[1], std::ios::trunc);\n"
            "    out << pi.dwProcessId << std::flush;\n"
            "  }\n"
            "  std::cout << \"TREE_READY:\" << pi.dwProcessId << std::endl;\n"
            "  WaitForSingleObject(pi.hProcess, INFINITE);\n"
            "  CloseHandle(pi.hThread);\n"
            "  CloseHandle(pi.hProcess);\n"
            "  return 0;\n"
            "}\n"
        ),
        encoding="utf-8",
    )

    with CodeNovaServer(codenova_exe, workspace=ws, config_dir=win_installed_env.config_dir, env=win_installed_env.make_env()) as srv:
        cli = srv.client()
        b = cli.post("/api/cpp/build", {"activeFile": "tree_spin.cpp"}, timeout=60.0).json()
        assert b["success"] is True, b
        pid_file = ws / "child.pid"
        t0 = time.monotonic()
        r = cli.post(
            "/api/cpp/run",
            {"binaryPath": b["binaryPath"], "args": [str(pid_file)], "sync": True, "timeoutMs": 2500},
            timeout=20.0,
        )
        elapsed = time.monotonic() - t0
        assert r.status == 200
        data = r.json()
        assert data["timedOut"] is True and elapsed <= 10.0, f"Unexpected timeout behavior: {data}, elapsed={elapsed:.2f}s"
        assert pid_file.is_file(), f"Parent did not write subchild PID file {pid_file}; stdout={data.get('stdout')!r}"
        child_pid = int(pid_file.read_text(encoding="utf-8").strip())
        assert child_pid > 0
        try:
            poll_until(
                lambda: not _win_pid_alive(child_pid),
                timeout=5.0,
                desc=f"subchild PID {child_pid} killed with parent",
            )
        finally:
            if _win_pid_alive(child_pid):
                _win_force_kill_pid(child_pid)


@pytest.mark.windows
def test_win_08_silent_uninstall_preserves_settings() -> None:
    installer = _get_win_installer()
    assert installer.is_file(), f"Windows NSIS installer not found: {installer}"
    td = Path(tempfile.mkdtemp(prefix="codenova_win_uninst_"))
    try:
        # Space in folder name directly regression-tests unquoted NSIS /D= and _?=.
        wenv = _make_win_env(td, install_dir_name="CodeNova App")
        env = wenv.make_env()
        proc = _run_nsis_silent_install(installer, wenv.install_dir, env)
        assert proc.returncode == 0, f"Install failed: {proc.stderr}"

        uninstall_exe = _find_bundled_file(wenv.install_dir, "Uninstall.exe")
        assert uninstall_exe is not None
        wenv.config_dir.mkdir(parents=True, exist_ok=True)
        settings = wenv.config_dir / "settings.json"
        custom_bytes = b'{"theme":"light","fontSize":18}'
        settings.write_bytes(custom_bytes)

        r_un = _run_nsis_silent_uninstall(uninstall_exe, wenv.install_dir, env)
        assert r_un.returncode == 0, f"Silent uninstall failed: {r_un.stderr}"
        poll_until(
            lambda: (
                _find_bundled_file(wenv.install_dir, "codenova.exe") is None
                and _find_bundled_file(wenv.install_dir, "g++.exe") is None
            ),
            timeout=15.0,
            desc="codenova.exe and bundled w64devkit g++.exe removed",
        )
        assert settings.read_bytes() == custom_bytes, "Uninstall must preserve user settings.json by default"
    finally:
        _rmtree_with_retry(td, timeout=5.0)


@pytest.mark.windows
def test_win_09_conpty_ws_terminal_echo_and_exit(win_installed_env: WinIsolatedEnv, tmp_path: Path) -> None:
    codenova_exe = _find_bundled_file(win_installed_env.install_dir, "codenova.exe")
    assert codenova_exe is not None
    ws = tmp_path / "ws_conpty"
    ws.mkdir()

    # Probe works across cmd.exe, powershell.exe (5.1 / pwsh 7), and w64devkit sh/bash.
    # None of "Windows_NT", "31559", "Desktop", "Core", "60421", or "C:\Windows" appear in input echo.
    probe_cmd = "echo %OS% $((31400+159)) $PSVersionTable.PSEdition"
    probe_re = re.compile(r"(?:Windows_NT|31559\s*(?:Desktop|Core|\.PSEdition))")
    resize_cmd = "echo $((60000+421)) %WINDIR%"
    resize_re = re.compile(r"(?:60421|[A-Za-z]:\\+Windows)", re.IGNORECASE)

    with CodeNovaServer(
        codenova_exe,
        workspace=ws,
        config_dir=win_installed_env.config_dir,
        env=win_installed_env.make_env(),
    ) as srv:
        cli = srv.client(use_session_cookie=True)
        with cli.ws_connect("/ws/terminal?id=1", use_cookie=True) as ws_conn:
            ws_conn.send_json({"type": "data", "data": f"{probe_cmd}\r"})
            _, m_probe = _pty_wait_for_regex(ws_conn, probe_re, timeout=12.0)
            matched = m_probe.group(0)
            if "Windows_NT" in matched:
                shell_kind = "cmd"
            elif "Desktop" in matched or "Core" in matched:
                shell_kind = "powershell"
            else:
                shell_kind = "posix"

            ws_conn.send_json({"type": "resize", "cols": 120, "rows": 36})
            time.sleep(0.3)
            if shell_kind == "cmd":
                ws_conn.send_json({"type": "data", "data": "mode con\r"})
                _pty_wait_for_regex(ws_conn, re.compile(r"Columns:\s*120", re.IGNORECASE), timeout=8.0)
            elif shell_kind == "powershell":
                ws_conn.send_json(
                    {
                        "type": "data",
                        "data": 'Write-Host ("DIM=" + $Host.UI.RawUI.WindowSize.Width + "x" + $Host.UI.RawUI.WindowSize.Height)\r',
                    }
                )
                _pty_wait_for_regex(ws_conn, re.compile(r"DIM=120x36"), timeout=8.0)
            else:
                ws_conn.send_json({"type": "data", "data": 'stty size 2>/dev/null || echo "NO_""STTY"\r'})
                _pty_wait_for_regex(ws_conn, re.compile(r"(?:36 120|NO_STTY)"), timeout=8.0)

            ws_conn.send_json({"type": "data", "data": f"{resize_cmd}\r"})
            _pty_wait_for_regex(ws_conn, resize_re, timeout=8.0)

            ws_conn.send_json({"type": "data", "data": "exit 7\r"})
            exit_msg, _ = ws_conn.recv_until(lambda m: m.get("type") == "exit", timeout=10.0)
            assert exit_msg.get("type") == "exit" and exit_msg.get("code") == 7, (
                f"Expected exit code 7 from {shell_kind} ConPTY shell, got {exit_msg}"
            )
