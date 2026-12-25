"""Shared fixtures, isolated environment helpers, HTTP/WS clients, and UI utilities
for the opaque-box CodeNova E2E test suite.

Design invariants:
- Strictly opaque-box: never imports Rust crate internals or assumes ui/ source structure.
- Zero mutation of real user $HOME: every installer/server launch runs inside isolated temp dirs.
- Zero third-party HTTP/WS deps: uses Python stdlib http.client/socket + ws_client.py.
- Collection-safe: `pytest --collect-only` succeeds before the .run installer is built.
"""

from __future__ import annotations

import dataclasses
import hashlib
import http.client
import json
import os
import re
import shutil
import signal
import socket
import struct
import subprocess
import sys
import tempfile
import time
from pathlib import Path
from typing import Any, Callable, Dict, Iterable, List, Optional, Sequence, Tuple
from urllib.parse import urlencode, urlsplit

import pytest

from ws_client import WebSocketClient, connect as ws_connect

# Skip collecting Windows-only NSIS smoke tests during standard Linux runs so
# Linux Tier 1-4 stays cleanly at 0 skipped while Windows runners execute them natively.
if sys.platform != "win32" and os.environ.get("CODENOVA_COLLECT_WINDOWS") != "1":
    collect_ignore = ["test_windows_smoke.py"]

REPO_ROOT = Path(__file__).resolve().parents[2]
DEFAULT_INSTALLER = REPO_ROOT / "dist" / "codenova-1.0.0-linux-x86_64-setup.run"
DEFAULT_WIN_INSTALLER = REPO_ROOT / "dist" / "CodeNova-1.0.0-win-x64-setup.exe"
DEFAULT_DEB = REPO_ROOT / "dist" / "codenova_1.0.0_amd64.deb"
DEFAULT_SHA256SUMS = REPO_ROOT / "dist" / "SHA256SUMS.txt"

TRAILER_SIZE = 64
TRAILER_MAGIC = b"CNVAINS1"
EXPECTED_VERSION = "1.0.0"


def exe_suffix() -> str:
    """Return platform executable suffix ('.exe' on Windows, '' on POSIX)."""
    return ".exe" if sys.platform == "win32" else ""


def expected_binary_name(stem: str) -> str:
    """Return platform binary filename for a given stem."""
    return f"{stem}{exe_suffix()}"

EXPECTED_DOCTOR_TOOLS = (
    "clangd",
    "gdb",
    "clangFormat",
    "clangTidy",
    "cppcheck",
    "cmake",
    "make",
    "ninja",
)

EXPECTED_SETTINGS_KEYS = (
    "theme",
    "fontSize",
    "tabSize",
    "wordWrap",
    "minimap",
    "autoSave",
    "compiler",
    "cppStd",
    "cppFlags",
    "recentWorkspaces",
)

EXPECTED_CODENOVA_CONFIG_KEYS = (
    "version",
    "language",
    "compiler",
    "std",
    "flags",
    "includeDirs",
    "sources",
    "links",
    "output",
    "args",
    "cwd",
)

# XML namespace URIs permitted inside inline SVGs (not network requests).
ALLOWED_XML_NS_PREFIXES = (
    "http://www.w3.org/2000/svg",
    "http://www.w3.org/1999/xlink",
    "http://www.w3.org/XML/1998/namespace",
    "http://www.w3.org/1998/Math/MathML",
)

EXTERNAL_URL_PATTERNS = (
    re.compile(r"""<script\b[^>]*\bsrc\s*=\s*["'`]?(?P<url>(?:https?:)?//[^\s"'`<>)]+)""", re.IGNORECASE),
    re.compile(r"""<link\b[^>]*\bhref\s*=\s*["'`]?(?P<url>(?:https?:)?//[^\s"'`<>)]+)""", re.IGNORECASE),
    re.compile(r"""<img\b[^>]*\bsrc\s*=\s*["'`]?(?P<url>(?:https?:)?//[^\s"'`<>)]+)""", re.IGNORECASE),
    re.compile(r"""<image\b[^>]*\b(?:xlink:)?href\s*=\s*["'`]?(?P<url>(?:https?:)?//[^\s"'`<>)]+)""", re.IGNORECASE),
    re.compile(r"""<iframe\b[^>]*\bsrc\s*=\s*["'`]?(?P<url>(?:https?:)?//[^\s"'`<>)]+)""", re.IGNORECASE),
    re.compile(r"""@import\s+(?:url\(\s*)?["'`]?(?P<url>(?:https?:)?//[^\s"'`<>)]+)""", re.IGNORECASE),
    re.compile(r"""\burl\(\s*["'`]?(?P<url>(?:https?:)?//(?=[A-Za-z0-9\[$])[^\s"'`<>)]+)""", re.IGNORECASE),
    re.compile(r"""\bfetch\(\s*["'`](?P<url>(?:https?:)?//[^\s"'`<>)]+)""", re.IGNORECASE),
    re.compile(r"""\bnew\s+WebSocket\(\s*["'`](?P<url>(?:wss?:|https?:)?//[^\s"'`<>)]+)""", re.IGNORECASE),
    re.compile(r"""\bnew\s+EventSource\(\s*["'`](?P<url>(?:https?:)?//[^\s"'`<>)]+)""", re.IGNORECASE),
    re.compile(r"""\b(?:import|export)\s+(?:\{[^}]*\}|[\w*,\s{}]+?)\s+from\s*["'`](?P<url>(?:https?:)?//[^\s"'`<>)]+)""", re.IGNORECASE),
    re.compile(r"""\bimport\s*\(\s*["'`](?P<url>(?:https?:)?//[^\s"'`<>)]+)""", re.IGNORECASE),
    re.compile(r"""\bimport\s+["'`](?P<url>(?:https?:)?//[^\s"'`<>)]+)""", re.IGNORECASE),
    re.compile(r"""\.open\s*\(\s*["'`][A-Za-z]+["'`]\s*,\s*["'`](?P<url>(?:https?:)?//[^\s"'`<>)]+)""", re.IGNORECASE),
    re.compile(r"""\bfonts\.googleapis\.com\b""", re.IGNORECASE),
    re.compile(r"""\bfonts\.gstatic\.com\b""", re.IGNORECASE),
    re.compile(r"""\b(?:cdn\.jsdelivr\.net|unpkg\.com|cdnjs\.cloudflare\.com)\b""", re.IGNORECASE),
    re.compile(r"""https?://cdn\.""", re.IGNORECASE),
)

# ---------------------------------------------------------------------------
# Pytest hooks & markers
# ---------------------------------------------------------------------------


def pytest_configure(config: pytest.Config) -> None:
    config.addinivalue_line("markers", "tier1: Happy-path feature E2E tests (F1-F15)")
    config.addinivalue_line("markers", "tier2: Boundary, corner, negative, and security E2E tests")
    config.addinivalue_line("markers", "tier3: Pairwise cross-feature interaction E2E tests")
    config.addinivalue_line("markers", "tier4: Realistic multi-feature E2E scenarios")
    config.addinivalue_line("markers", "windows: Windows x86_64 NSIS installer and w64devkit smoke tests")
    config.addinivalue_line("markers", "feature(id): CodeNova feature ID (F1-F15)")


# ---------------------------------------------------------------------------
# Isolated environment & installer helpers
# ---------------------------------------------------------------------------


@dataclasses.dataclass
class IsolatedEnv:
    root: Path
    home: Path
    xdg_config: Path
    xdg_data: Path
    xdg_cache: Path
    tmpdir: Path
    prefix: Path
    config_dir: Path

    @property
    def bin_link(self) -> Path:
        return self.home / ".local" / "bin" / "codenova"

    @property
    def desktop_file(self) -> Path:
        return self.home / ".local" / "share" / "applications" / "codenova.desktop"

    def make_env(
        self,
        *,
        extra: Optional[Dict[str, str]] = None,
        path_override: Optional[str] = None,
        strip_display: bool = False,
    ) -> Dict[str, str]:
        env: Dict[str, str] = {}
        # Inherit safe system variables without touching real $HOME/XDG dirs.
        for key in ("PATH", "TERM", "LANG", "LC_ALL", "USER", "LOGNAME", "SHELL", "DISPLAY", "XAUTHORITY"):
            if key in os.environ:
                env[key] = os.environ[key]
        env["HOME"] = str(self.home)
        env["XDG_CONFIG_HOME"] = str(self.xdg_config)
        env["XDG_DATA_HOME"] = str(self.xdg_data)
        env["XDG_CACHE_HOME"] = str(self.xdg_cache)
        env["TMPDIR"] = str(self.tmpdir)
        env.setdefault("LANG", "en_US.UTF-8")
        env.setdefault("LC_ALL", "en_US.UTF-8")
        env.setdefault("SHELL", "/bin/bash")

        if "PLAYWRIGHT_BROWSERS_PATH" in os.environ:
            env["PLAYWRIGHT_BROWSERS_PATH"] = os.environ["PLAYWRIGHT_BROWSERS_PATH"]
        elif Path("/opt/ms-playwright").is_dir():
            env["PLAYWRIGHT_BROWSERS_PATH"] = "/opt/ms-playwright"

        if "CODENOVA_E2E_CHROME" in os.environ:
            env["CODENOVA_E2E_CHROME"] = os.environ["CODENOVA_E2E_CHROME"]

        if path_override is not None:
            env["PATH"] = path_override
        if strip_display:
            env.pop("DISPLAY", None)
            env.pop("XAUTHORITY", None)
        if extra:
            env.update(extra)
        return env


def create_isolated_env(base_dir: Path) -> IsolatedEnv:
    root = Path(base_dir).resolve()
    home = root / "home"
    xdg_config = root / "xdg_config"
    xdg_data = root / "xdg_data"
    xdg_cache = root / "xdg_cache"
    tmpdir = root / "tmp"
    prefix = root / "prefix"
    config_dir = xdg_config / "codenova"
    for p in (home, xdg_config, xdg_data, xdg_cache, tmpdir):
        p.mkdir(parents=True, exist_ok=True)
    return IsolatedEnv(
        root=root,
        home=home,
        xdg_config=xdg_config,
        xdg_data=xdg_data,
        xdg_cache=xdg_cache,
        tmpdir=tmpdir,
        prefix=prefix,
        config_dir=config_dir,
    )


@dataclasses.dataclass
class InstalledApp:
    env: IsolatedEnv
    prefix: Path
    binary: Path
    uninstaller: Path
    manifest_path: Path
    installer_path: Path


def get_installer_path() -> Path:
    raw = os.environ.get("CODENOVA_SETUP_RUN")
    return Path(raw).resolve() if raw else DEFAULT_INSTALLER


def get_dist_dir() -> Path:
    inst = get_installer_path()
    return inst.parent if inst.parent.exists() else DEFAULT_INSTALLER.parent


def run_installer(
    installer_path: Path,
    args: Sequence[str],
    env: Dict[str, str],
    *,
    stdin_data: Optional[str] = None,
    timeout: float = 60.0,
) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        [str(installer_path), *args],
        env=env,
        input=stdin_data,
        text=True,
        capture_output=True,
        timeout=timeout,
    )


def file_sha256_hex(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as fh:
        while True:
            chunk = fh.read(65536)
            if not chunk:
                break
            h.update(chunk)
    return h.hexdigest()


def parse_installer_trailer(path: Path) -> Dict[str, Any]:
    file_size = path.stat().st_size
    if file_size < TRAILER_SIZE:
        raise ValueError(f"Installer file too small ({file_size}B) for 64-byte trailer")
    with path.open("rb") as fh:
        fh.seek(file_size - TRAILER_SIZE)
        trailer = fh.read(TRAILER_SIZE)
    (payload_size,) = struct.unpack("<Q", trailer[0:8])
    sha256_bytes = trailer[8:40]
    version_raw = trailer[40:56]
    magic = trailer[56:64]
    version = version_raw.split(b"\x00", 1)[0].decode("ascii", errors="replace")
    stub_end = file_size - TRAILER_SIZE - payload_size
    return {
        "file_size": file_size,
        "payload_size": payload_size,
        "stub_end": stub_end,
        "sha256_bytes": sha256_bytes,
        "sha256_hex": sha256_bytes.hex(),
        "version_raw": version_raw,
        "version": version,
        "magic": magic,
    }


def write_corrupted_installer(
    src: Path,
    dst: Path,
    *,
    flip_payload_offset: Optional[int] = None,
    magic: Optional[bytes] = None,
    payload_size: Optional[int] = None,
    truncate_bytes: Optional[int] = None,
    version: Optional[bytes] = None,
) -> Path:
    meta = parse_installer_trailer(src)
    data = bytearray(src.read_bytes())
    trailer_start = len(data) - TRAILER_SIZE

    if flip_payload_offset is not None:
        if meta["stub_end"] < 0 or meta["payload_size"] <= 0:
            raise ValueError(
                f"Source installer has invalid trailer bounds: "
                f"stub_end={meta['stub_end']}, payload_size={meta['payload_size']}"
            )
        pos = meta["stub_end"] + flip_payload_offset
        if not (0 <= pos < trailer_start and meta["stub_end"] <= pos < meta["stub_end"] + meta["payload_size"]):
            raise ValueError(
                f"flip_payload_offset={flip_payload_offset} out of payload bounds: pos={pos} "
                f"(valid range [{meta['stub_end']}, {min(trailer_start, meta['stub_end'] + meta['payload_size'])}))"
            )
        data[pos] ^= 0xFF

    if payload_size is not None:
        data[trailer_start : trailer_start + 8] = struct.pack("<Q", payload_size)
    if version is not None:
        padded = version[:16].ljust(16, b"\x00")
        data[trailer_start + 40 : trailer_start + 56] = padded
    if magic is not None:
        if len(magic) != 8:
            raise ValueError("magic must be exactly 8 bytes")
        data[trailer_start + 56 : trailer_start + 64] = magic

    if truncate_bytes is not None:
        if truncate_bytes < 0:
            raise ValueError(f"truncate_bytes must be >= 0, got {truncate_bytes}")
        data = data[: max(0, len(data) - truncate_bytes)]

    dst.parent.mkdir(parents=True, exist_ok=True)
    dst.write_bytes(data)
    dst.chmod(0o755)
    return dst


def build_restricted_path_dir(
    dst_dir: Path,
    *,
    exclude_names: Iterable[str] = (),
    exclude_prefixes: Iterable[str] = (),
    exclude_versioned: Iterable[str] = (),
    exclude_regexes: Iterable[str | re.Pattern[str]] = (),
    include_only: Optional[Iterable[str]] = None,
) -> Path:
    """Create a temp bin/ directory of symlinks without modifying host packages or PATH.

    Matching rules:
    - `exclude_names`: exact binary names only (does NOT match versioned siblings like
      `clangd-18` or `clang-format-18`).
    - `exclude_versioned`: excludes `<base>` and `<base>-<ver>` (e.g. `clangd`, `clangd-18`,
      `gdb`, `gdb-15`) without stripping unrelated prefix siblings such as `gdbus`.
    - `exclude_prefixes`: raw prefix match (note: `("gdb",)` also removes `gdbus`; prefer
      `exclude_versioned` or `exclude_regexes` when unrelated prefix siblings exist).
    - `exclude_regexes`: arbitrary regex patterns matched with `re.search` (anchor with `^...$`).
    """
    dst_dir.mkdir(parents=True, exist_ok=True)
    excl = set(exclude_names)
    excl_pref = tuple(exclude_prefixes)
    excl_rx = [
        re.compile(rf"^{re.escape(base)}(?:-\d+(?:\.\d+)*)?$")
        for base in exclude_versioned
    ]
    excl_rx.extend(
        p if isinstance(p, re.Pattern) else re.compile(p)
        for p in exclude_regexes
    )
    inc = set(include_only) if include_only is not None else None

    for src_root in (Path("/usr/bin"), Path("/bin")):
        if not src_root.is_dir():
            continue
        for entry in src_root.iterdir():
            name = entry.name
            if (
                name in excl
                or (excl_pref and any(name.startswith(p) for p in excl_pref))
                or (excl_rx and any(rx.search(name) for rx in excl_rx))
            ):
                continue
            if inc is not None and name not in inc:
                continue
            link = dst_dir / name
            if link.exists() or link.is_symlink():
                continue
            if not (entry.is_file() or entry.is_symlink()):
                continue
            if not os.access(entry, os.X_OK):
                continue
            try:
                link.symlink_to(entry)
            except OSError:
                continue
    return dst_dir


def find_installed_svg_icon(prefix: Path) -> Optional[Path]:
    for cand in prefix.rglob("*.svg"):
        if "codenova" in cand.name.lower():
            return cand
    svgs = list(prefix.rglob("*.svg"))
    return svgs[0] if svgs else None


def find_installed_templates(prefix: Path) -> List[Path]:
    found: List[Path] = []
    for p in prefix.rglob("cpp-hello"):
        if p.is_dir():
            found.append(p)
    return found


# ---------------------------------------------------------------------------
# Process, port, and socket inspection helpers
# ---------------------------------------------------------------------------


def pid_exists(pid: int) -> bool:
    if sys.platform == "win32":
        import ctypes

        PROCESS_QUERY_LIMITED_INFORMATION = 0x1000
        STILL_ACTIVE = 259
        ERROR_ACCESS_DENIED = 5
        kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
        kernel32.OpenProcess.argtypes = [ctypes.c_uint32, ctypes.c_int, ctypes.c_uint32]
        kernel32.OpenProcess.restype = ctypes.c_void_p
        kernel32.GetExitCodeProcess.argtypes = [ctypes.c_void_p, ctypes.POINTER(ctypes.c_uint32)]
        kernel32.GetExitCodeProcess.restype = ctypes.c_uint32
        kernel32.CloseHandle.argtypes = [ctypes.c_void_p]
        kernel32.CloseHandle.restype = ctypes.c_uint32
        handle = kernel32.OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, False, int(pid))
        if not handle:
            return ctypes.get_last_error() == ERROR_ACCESS_DENIED
        try:
            exit_code = ctypes.c_uint32(0)
            if not kernel32.GetExitCodeProcess(handle, ctypes.byref(exit_code)):
                return False
            return exit_code.value == STILL_ACTIVE
        finally:
            kernel32.CloseHandle(handle)
    return Path(f"/proc/{pid}").exists()


def pid_is_zombie(pid: int) -> bool:
    if sys.platform == "win32":
        return False
    stat_path = Path(f"/proc/{pid}/stat")
    try:
        raw = stat_path.read_text(encoding="ascii", errors="replace")
    except OSError:
        return False
    rparen = raw.rfind(")")
    if rparen == -1:
        return False
    rest = raw[rparen + 2 :].split()
    return bool(rest) and rest[0] == "Z"


def pid_alive(pid: int) -> bool:
    return pid_exists(pid) and not pid_is_zombie(pid)


def wait_pid_dead(
    pid: int,
    timeout: float = 5.0,
    *,
    proc: Optional[subprocess.Popen[Any]] = None,
) -> bool:
    deadline = time.monotonic() + timeout
    if sys.platform == "win32" and proc is not None:
        while time.monotonic() < deadline:
            if proc.poll() is not None:
                return True
            time.sleep(0.05)
        return proc.poll() is not None
    while time.monotonic() < deadline:
        if not pid_alive(pid):
            return True
        time.sleep(0.05)
    return not pid_alive(pid)


def _win32_taskkill_tree(pid: int, *, force: bool = False) -> None:
    cmd = ["taskkill", "/T", "/PID", str(pid)]
    if force:
        cmd.insert(1, "/F")
    try:
        subprocess.run(
            cmd,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            timeout=5.0,
            check=False,
        )
    except (OSError, subprocess.SubprocessError):
        pass


def kill_process_group(proc: subprocess.Popen[Any], grace_s: float = 3.0) -> None:
    if proc.poll() is None:
        if sys.platform == "win32":
            _win32_taskkill_tree(proc.pid, force=False)
        elif hasattr(os, "killpg") and hasattr(os, "getpgid"):
            try:
                pgid = os.getpgid(proc.pid)
                os.killpg(pgid, signal.SIGTERM)
            except (ProcessLookupError, PermissionError):
                pass
        else:
            try:
                proc.terminate()
            except OSError:
                pass
        deadline = time.monotonic() + grace_s
        while proc.poll() is None and time.monotonic() < deadline:
            time.sleep(0.05)
        if proc.poll() is None:
            if sys.platform == "win32":
                _win32_taskkill_tree(proc.pid, force=True)
                if proc.poll() is None:
                    try:
                        proc.kill()
                    except OSError:
                        pass
            elif hasattr(os, "killpg") and hasattr(os, "getpgid"):
                try:
                    pgid = os.getpgid(proc.pid)
                    os.killpg(pgid, signal.SIGKILL)
                except (ProcessLookupError, PermissionError):
                    pass
            else:
                try:
                    proc.kill()
                except OSError:
                    pass
    try:
        proc.wait(timeout=3.0)
    except subprocess.TimeoutExpired:
        pass
    # Also ensure no child group lingers even if parent exited early (POSIX).
    if sys.platform != "win32" and hasattr(os, "killpg"):
        try:
            os.killpg(proc.pid, signal.SIGKILL)
        except (ProcessLookupError, PermissionError):
            pass


def find_free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return int(s.getsockname()[1])


def _decode_ipv4_hex(hex_ip: str) -> str:
    raw = bytes.fromhex(hex_ip)
    return socket.inet_ntoa(raw[::-1])


def _decode_ipv6_hex(hex_ip: str) -> str:
    # /proc/net/tcp6 stores 4 little-endian 32-bit words.
    words = [bytes.fromhex(hex_ip[i : i + 8])[::-1] for i in range(0, 32, 8)]
    return socket.inet_ntop(socket.AF_INET6, b"".join(words))


def server_bound_addresses(pid: int) -> List[Tuple[str, int]]:
    """Return [(ip, port), ...] of TCP LISTEN sockets owned by `pid` via /proc."""
    inodes: set[str] = set()
    fd_dir = Path(f"/proc/{pid}/fd")
    if fd_dir.is_dir():
        for entry in fd_dir.iterdir():
            try:
                target = os.readlink(entry)
            except OSError:
                continue
            if target.startswith("socket:[") and target.endswith("]"):
                inodes.add(target[8:-1])

    bound: List[Tuple[str, int]] = []
    for table, is_v6 in ((Path("/proc/net/tcp"), False), (Path("/proc/net/tcp6"), True)):
        if not table.is_file():
            continue
        for line in table.read_text(encoding="ascii", errors="replace").splitlines()[1:]:
            parts = line.split()
            if len(parts) < 10:
                continue
            state = parts[3]
            inode = parts[9]
            if state != "0A" or inode not in inodes:
                continue
            ip_hex, port_hex = parts[1].split(":")
            ip = _decode_ipv6_hex(ip_hex) if is_v6 else _decode_ipv4_hex(ip_hex)
            bound.append((ip, int(port_hex, 16)))
    return bound


def is_loopback_ip(ip: str) -> bool:
    """Return True iff `ip` is strictly loopback (`127.0.0.1`, `::1`, or `::ffff:127.0.0.1`)."""
    return ip in ("127.0.0.1", "::1", "::ffff:127.0.0.1")


def count_matching_child_pids(root_pid: int, name_substring: str) -> List[int]:
    """Return descendant PIDs of `root_pid` whose comm/cmdline matches `name_substring`."""
    children_map: Dict[int, List[int]] = {}
    info_map: Dict[int, str] = {}
    for entry in Path("/proc").iterdir():
        if not entry.name.isdigit():
            continue
        p = int(entry.name)
        try:
            stat = (entry / "stat").read_text(encoding="ascii", errors="replace")
            rparen = stat.rfind(")")
            ppid = int(stat[rparen + 2 :].split()[1])
            cmdline = (entry / "cmdline").read_bytes().replace(b"\x00", b" ").decode("utf-8", errors="replace")
            comm = (entry / "comm").read_text(encoding="utf-8", errors="replace").strip()
        except (OSError, ValueError, IndexError):
            continue
        children_map.setdefault(ppid, []).append(p)
        info_map[p] = f"{comm} {cmdline}"

    matched: List[int] = []
    stack = list(children_map.get(root_pid, []))
    seen: set[int] = set()
    while stack:
        cur = stack.pop()
        if cur in seen:
            continue
        seen.add(cur)
        if pid_alive(cur) and name_substring in info_map.get(cur, ""):
            matched.append(cur)
        stack.extend(children_map.get(cur, []))
    return matched


# ---------------------------------------------------------------------------
# Polling & contract helpers
# ---------------------------------------------------------------------------


def poll_until(
    predicate: Callable[[], Any],
    *,
    timeout: float = 10.0,
    interval: float = 0.05,
    desc: str = "condition",
) -> Any:
    deadline = time.monotonic() + timeout
    last_err: Optional[BaseException] = None
    while time.monotonic() < deadline:
        try:
            val = predicate()
            if val:
                return val
        except AssertionError as exc:
            last_err = exc
        time.sleep(interval)
    if last_err is not None:
        raise AssertionError(f"Timed out after {timeout:.1f}s waiting for {desc}: {last_err}") from last_err
    raise AssertionError(f"Timed out after {timeout:.1f}s waiting for {desc}")


def assert_error_envelope(resp: "HTTPResponse", expected_statuses: Iterable[int]) -> Dict[str, Any]:
    allowed = tuple(expected_statuses)
    assert resp.status in allowed, (
        f"Expected HTTP status in {allowed}, got {resp.status} with body {resp.text[:400]!r}"
    )
    data = resp.json()
    assert isinstance(data, dict), f"Expected JSON error object, got {type(data).__name__}: {data!r}"
    assert isinstance(data.get("error"), str) and data["error"].strip(), (
        f"Missing non-empty 'error' string in error envelope: {data!r}"
    )
    assert isinstance(data.get("code"), str) and data["code"].strip(), (
        f"Missing non-empty 'code' string in error envelope: {data!r}"
    )
    return data


def assert_no_external_urls(text: str, *, context: str = "asset") -> None:
    """Assert `text` contains no external HTTP/WS/protocol-relative resource or network sinks.

    Never applies a neighboring-text XML namespace window; inline SVG `xmlns` and
    `createElementNS` declarations do not match active sink patterns.
    """
    for pat in EXTERNAL_URL_PATTERNS:
        for m in pat.finditer(text):
            url = m.groupdict().get("url")
            if url:
                after_scheme = url.split("//", 1)[1] if "//" in url else url
                if after_scheme.startswith("${"):
                    continue
            snippet = text[max(0, m.start() - 20) : m.end() + 60]
            raise AssertionError(
                f"External URL/CDN pattern {pat.pattern!r} found in {context}: {snippet!r}"
            )


_UNAVAILABLE_TOOL_STRINGS = frozenset(
    {"", "missing", "none", "null", "false", "0", "unavailable", "not found", "absent", "n/a"}
)


def tool_is_available(tool_val: Any) -> bool:
    if tool_val is None or tool_val is False:
        return False
    if isinstance(tool_val, str):
        return tool_val.strip().lower() not in _UNAVAILABLE_TOOL_STRINGS
    if isinstance(tool_val, dict):
        if "available" in tool_val:
            avail = tool_val["available"]
            if isinstance(avail, str):
                return avail.strip().lower() not in _UNAVAILABLE_TOOL_STRINGS
            return bool(avail)
        if tool_val.get("path"):
            return tool_is_available(tool_val["path"])
        if tool_val.get("version"):
            return tool_is_available(tool_val["version"])
        return False
    return bool(tool_val)


def extract_command_str(cmd: Any) -> str:
    if isinstance(cmd, str):
        return cmd
    if isinstance(cmd, list):
        return " ".join(str(x) for x in cmd)
    return str(cmd)


def is_loopback_url(url: str, expected_port: Optional[int] = None) -> bool:
    if url.startswith(("data:", "blob:", "about:")):
        return True
    parts = urlsplit(url)
    if parts.scheme not in ("http", "https", "ws", "wss"):
        return False
    if parts.hostname not in ("127.0.0.1", "localhost", "::1"):
        return False
    try:
        port = parts.port
    except ValueError:
        return False
    if expected_port is not None:
        effective_port = port if port is not None else (443 if parts.scheme in ("https", "wss") else 80)
        if effective_port != expected_port:
            return False
    return True


# ---------------------------------------------------------------------------
# Pure-stdlib HTTP/WS client (supports raw Host, Origin, unnormalized paths)
# ---------------------------------------------------------------------------


@dataclasses.dataclass
class HTTPResponse:
    status: int
    reason: str
    headers: List[Tuple[str, str]]
    body: bytes

    @property
    def text(self) -> str:
        return self.body.decode("utf-8", errors="replace")

    def header(self, name: str) -> Optional[str]:
        low = name.lower()
        for k, v in self.headers:
            if k.lower() == low:
                return v
        return None

    def headers_all(self, name: str) -> List[str]:
        low = name.lower()
        return [v for k, v in self.headers if k.lower() == low]

    def json(self) -> Any:
        try:
            return json.loads(self.body.decode("utf-8"))
        except Exception as exc:
            raise AssertionError(
                f"Expected JSON body (HTTP {self.status}), got: {self.text[:400]!r}"
            ) from exc


def _format_host_port(host: str, port: int) -> str:
    if ":" in host and not host.startswith("["):
        return f"[{host}]:{port}"
    return f"{host}:{port}"


class CodeNovaClient:
    """Stdlib HTTP + WebSocket client preserving exact Host, Origin, and raw path bytes."""

    def __init__(
        self,
        port: int,
        token: Optional[str] = None,
        *,
        host: str = "127.0.0.1",
        cookie: Optional[str] = None,
    ) -> None:
        self.host = host
        self.port = port
        self.token = token
        self.cookie = cookie

    @property
    def base_url(self) -> str:
        return f"http://{_format_host_port(self.host, self.port)}"

    @property
    def ws_base_url(self) -> str:
        return f"ws://{_format_host_port(self.host, self.port)}"

    def authenticate_via_session(self, token: Optional[str] = None) -> HTTPResponse:
        tok = self.token if token is None else token
        resp = self.request(
            "GET",
            "/api/auth/session",
            query={"token": tok or ""},
            auth="none",
            origin=None,
        )
        new_cookie: Optional[str] = None
        if resp.status in (200, 302):
            for set_cookie in resp.headers_all("Set-Cookie"):
                pair = set_cookie.split(";", 1)[0].strip()
                if pair.startswith("codenova_session=") and pair.split("=", 1)[1]:
                    new_cookie = pair
                    break
        self.cookie = new_cookie
        return resp

    def request(
        self,
        method: str,
        path: str = "/",
        *,
        query: Optional[Dict[str, Any]] = None,
        raw_path: Optional[str] = None,
        json_body: Any = None,
        raw_body: Optional[bytes] = None,
        headers: Optional[Dict[str, str]] = None,
        auth: str = "auto",
        origin: Any = "auto",
        host_header: Optional[str] = None,
        timeout: float = 20.0,
    ) -> HTTPResponse:
        if raw_path is not None:
            target = raw_path
        elif query:
            sep = "&" if "?" in path else "?"
            target = f"{path}{sep}{urlencode(query, doseq=True)}"
        else:
            target = path

        body: Optional[bytes] = None
        content_type: Optional[str] = None
        if raw_body is not None:
            body = raw_body
        elif json_body is not None:
            body = json.dumps(json_body).encode("utf-8")
            content_type = "application/json"

        hdrs: Dict[str, str] = {}
        hdr_keys: Dict[str, str] = {}

        def set_hdr(k: str, v: str) -> None:
            low = k.lower()
            hdrs[low] = v
            hdr_keys[low] = k

        set_hdr("Host", host_header if host_header is not None else _format_host_port(self.host, self.port))
        set_hdr("Connection", "close")
        if content_type is not None:
            set_hdr("Content-Type", content_type)
        if body is not None:
            set_hdr("Content-Length", str(len(body)))

        if auth == "auto":
            if self.cookie:
                set_hdr("Cookie", self.cookie)
            elif self.token:
                set_hdr("X-CodeNova-Token", self.token)
        elif auth == "cookie":
            if self.cookie:
                set_hdr("Cookie", self.cookie)
        elif auth == "header":
            if self.token:
                set_hdr("X-CodeNova-Token", self.token)
        elif auth == "none":
            pass
        else:
            raise ValueError(f"Unknown auth mode: {auth!r}")

        if origin == "auto":
            if method.upper() in ("POST", "PUT", "DELETE", "PATCH"):
                set_hdr("Origin", f"http://{_format_host_port(self.host, self.port)}")
        elif origin is not None:
            set_hdr("Origin", str(origin))

        if headers:
            for k, v in headers.items():
                set_hdr(k, v)

        conn = http.client.HTTPConnection(self.host, self.port, timeout=timeout)
        try:
            conn.putrequest(method.upper(), target, skip_host=True, skip_accept_encoding=True)
            for low, val in hdrs.items():
                conn.putheader(hdr_keys[low], val)
            conn.endheaders(body)
            resp = conn.getresponse()
            resp_body = resp.read()
            resp_headers = list(resp.getheaders())
            return HTTPResponse(
                status=resp.status,
                reason=resp.reason,
                headers=resp_headers,
                body=resp_body,
            )
        finally:
            conn.close()

    def get(self, path: str, **kwargs: Any) -> HTTPResponse:
        return self.request("GET", path, **kwargs)

    def post(self, path: str, json_body: Any = None, **kwargs: Any) -> HTTPResponse:
        return self.request("POST", path, json_body=json_body, **kwargs)

    def put(self, path: str, json_body: Any = None, **kwargs: Any) -> HTTPResponse:
        return self.request("PUT", path, json_body=json_body, **kwargs)

    def delete(self, path: str, **kwargs: Any) -> HTTPResponse:
        return self.request("DELETE", path, **kwargs)

    def ws_connect(
        self,
        path: str = "/ws/events",
        *,
        token_query: Optional[str] = None,
        use_cookie: bool = True,
        use_token_query: bool = False,
        origin: Any = "auto",
        host: Optional[str] = None,
        headers: Optional[Dict[str, str]] = None,
        timeout: float = 10.0,
    ) -> WebSocketClient:
        url = f"{self.ws_base_url}{path}"
        if token_query is not None:
            sep = "&" if "?" in url else "?"
            url = f"{url}{sep}{urlencode({'token': token_query})}"
        elif use_token_query and self.token:
            sep = "&" if "?" in url else "?"
            url = f"{url}{sep}{urlencode({'token': self.token})}"

        cookie_val = self.cookie if use_cookie else None
        if origin == "auto":
            origin_val: Optional[str] = f"http://{_format_host_port(self.host, self.port)}"
        else:
            origin_val = origin

        return ws_connect(
            url,
            host=host,
            origin=origin_val,
            cookie=cookie_val,
            headers=headers,
            timeout=timeout,
        )


# ---------------------------------------------------------------------------
# CodeNova server lifecycle manager
# ---------------------------------------------------------------------------


class CodeNovaServer:
    """Context manager managing a real installed `codenova` subprocess."""

    def __init__(
        self,
        binary: Path,
        *,
        workspace: Optional[Path] = None,
        config_dir: Optional[Path] = None,
        env: Optional[Dict[str, str]] = None,
        port: int = 0,
        no_browser: bool = True,
        no_auto_exit: bool = True,
        ready_file: Optional[Path] = None,
        extra_args: Sequence[str] = (),
        target_arg: Optional[Path] = None,
        pass_workspace_flag: bool = True,
        startup_timeout: float = 15.0,
    ) -> None:
        self.binary = Path(binary)
        self.workspace = Path(workspace) if workspace is not None else None
        self.config_dir = Path(config_dir) if config_dir is not None else None
        self.env = dict(env) if env is not None else None
        self.requested_port = port
        self.no_browser = no_browser
        self.no_auto_exit = no_auto_exit
        self.extra_args = list(extra_args)
        self.target_arg = Path(target_arg) if target_arg is not None else None
        self.pass_workspace_flag = pass_workspace_flag
        self.startup_timeout = startup_timeout

        self._temp_dir = Path(tempfile.mkdtemp(prefix="codenova_srv_"))
        self.ready_file = Path(ready_file) if ready_file is not None else (self._temp_dir / "ready.json")
        self._stdout_path = self._temp_dir / "stdout.log"
        self._stderr_path = self._temp_dir / "stderr.log"
        self._stdout_fh: Any = None
        self._stderr_fh: Any = None

        self.proc: Optional[subprocess.Popen[Any]] = None
        self.ready_data: Dict[str, Any] = {}
        self.port: int = 0
        self.pid: int = 0
        self.token: str = ""
        self.base_url: str = ""
        self.url: str = ""
        self.version: str = ""

    @property
    def ws_base_url(self) -> str:
        return f"ws://127.0.0.1:{self.port}"

    def stdout_text(self) -> str:
        return self._stdout_path.read_text(encoding="utf-8", errors="replace") if self._stdout_path.exists() else ""

    def stderr_text(self) -> str:
        return self._stderr_path.read_text(encoding="utf-8", errors="replace") if self._stderr_path.exists() else ""

    def start(self) -> "CodeNovaServer":
        if self.ready_file.exists():
            self.ready_file.unlink()
        self.ready_file.parent.mkdir(parents=True, exist_ok=True)

        cmd = [str(self.binary)]
        if self.no_browser:
            cmd.append("--no-browser")
        if self.no_auto_exit:
            cmd.append("--no-auto-exit")
        cmd.extend(["--port", str(self.requested_port)])
        cmd.extend(["--ready-file", str(self.ready_file)])
        if self.config_dir is not None:
            self.config_dir.mkdir(parents=True, exist_ok=True)
            cmd.extend(["--config-dir", str(self.config_dir)])
        if self.workspace is not None and self.pass_workspace_flag:
            self.workspace.mkdir(parents=True, exist_ok=True)
            cmd.extend(["--workspace", str(self.workspace)])
        cmd.extend(self.extra_args)
        if self.target_arg is not None:
            cmd.append(str(self.target_arg))

        try:
            self._stdout_fh = self._stdout_path.open("w+", encoding="utf-8")
            self._stderr_fh = self._stderr_path.open("w+", encoding="utf-8")
            popen_kwargs: Dict[str, Any] = {
                "env": self.env,
                "stdout": self._stdout_fh,
                "stderr": self._stderr_fh,
            }
            if sys.platform == "win32":
                popen_kwargs["creationflags"] = getattr(subprocess, "CREATE_NEW_PROCESS_GROUP", 0x00000200)
            else:
                popen_kwargs["start_new_session"] = True
            self.proc = subprocess.Popen(cmd, **popen_kwargs)

            deadline = time.monotonic() + self.startup_timeout
            last_err = ""
            while time.monotonic() < deadline:
                rc = self.proc.poll()
                if rc is not None:
                    stdout, stderr = self.stdout_text(), self.stderr_text()
                    raise RuntimeError(
                        f"CodeNova exited early with rc={rc}\n"
                        f"cmd={cmd}\nstdout={stdout}\nstderr={stderr}"
                    )
                if self.ready_file.is_file():
                    try:
                        data = json.loads(self.ready_file.read_text(encoding="utf-8"))
                        if isinstance(data, dict) and data.get("port") and data.get("token"):
                            self.ready_data = data
                            self.port = int(data["port"])
                            self.pid = int(data.get("pid", self.proc.pid))
                            self.token = str(data["token"])
                            self.base_url = str(data.get("baseUrl", f"http://127.0.0.1:{self.port}"))
                            self.url = str(data.get("url", f"{self.base_url}/?token={self.token}"))
                            self.version = str(data.get("version", ""))
                            break
                    except (OSError, ValueError) as exc:
                        last_err = str(exc)
                time.sleep(0.05)
            else:
                stdout, stderr = self.stdout_text(), self.stderr_text()
                raise RuntimeError(
                    f"Timed out waiting for ready file {self.ready_file} (last_err={last_err})\n"
                    f"stdout={stdout}\nstderr={stderr}"
                )

            # Wait until /api/health returns 200.
            health_deadline = time.monotonic() + max(3.0, self.startup_timeout / 2)
            unauth = self.unauth_client()
            last_health_status: Optional[int] = None
            last_health_body = ""
            last_health_err = ""
            while time.monotonic() < health_deadline:
                rc = self.proc.poll()
                if rc is not None:
                    stdout, stderr = self.stdout_text(), self.stderr_text()
                    raise RuntimeError(
                        f"CodeNova exited with rc={rc} before /api/health became ready on port {self.port}\n"
                        f"cmd={cmd}\nstdout={stdout}\nstderr={stderr}"
                    )
                try:
                    r = unauth.get("/api/health", auth="none", timeout=2.0)
                    last_health_status = r.status
                    last_health_body = r.text[:500]
                    if r.status == 200:
                        return self
                except (OSError, http.client.HTTPException) as exc:
                    last_health_err = repr(exc)
                time.sleep(0.05)
            stdout, stderr = self.stdout_text(), self.stderr_text()
            raise RuntimeError(
                f"CodeNova /api/health did not become ready on port {self.port} "
                f"(last_status={last_health_status}, last_body={last_health_body!r}, last_err={last_health_err})\n"
                f"cmd={cmd}\nstdout={stdout}\nstderr={stderr}"
            )
        except BaseException:
            self.stop()
            raise

    def client(self, *, use_session_cookie: bool = True) -> CodeNovaClient:
        cli = CodeNovaClient(self.port, self.token)
        if use_session_cookie:
            resp = cli.authenticate_via_session()
            assert resp.status in (302, 200) and cli.cookie, (
                f"Failed to exchange launch token for session cookie: HTTP {resp.status} {resp.text!r}"
            )
        return cli

    def unauth_client(self) -> CodeNovaClient:
        return CodeNovaClient(self.port, token=None)

    def stop(self) -> None:
        proc = self.proc
        self.proc = None
        if proc is not None:
            kill_process_group(proc)
            wait_pid_dead(proc.pid, timeout=5.0, proc=proc)
        for fh in (self._stdout_fh, self._stderr_fh):
            if fh is not None:
                try:
                    fh.close()
                except OSError:
                    pass
        self._stdout_fh = None
        self._stderr_fh = None
        shutil.rmtree(self._temp_dir, ignore_errors=True)

    def __enter__(self) -> "CodeNovaServer":
        return self.start()

    def __exit__(self, exc_type: Any, exc: Any, tb: Any) -> None:
        self.stop()


# ---------------------------------------------------------------------------
# X11 / Xvfb inspection helpers (uses python-xlib + Pillow; no xprop/xwininfo/xwd)
# ---------------------------------------------------------------------------


def get_x11_top_windows(display_name: str) -> Dict[int, Tuple[int, int, int, int]]:
    """Return {window_id: (x, y, width, height)} for viewable top-level X11 windows."""
    from Xlib import X, display

    dpy = display.Display(display_name)
    try:
        root = dpy.screen().root
        result: Dict[int, Tuple[int, int, int, int]] = {}
        for child in root.query_tree().children:
            try:
                attrs = child.get_attributes()
                geom = child.get_geometry()
            except Exception:
                continue
            if attrs.map_state == X.IsViewable and geom.width > 0 and geom.height > 0:
                result[int(child.id)] = (int(geom.x), int(geom.y), int(geom.width), int(geom.height))
        return result
    finally:
        dpy.close()


def capture_x11_image(display_name: str, win_id: Optional[int] = None) -> Any:
    """Capture an X11 window (or root screen) into a Pillow RGB Image.

    Callers polling newly mapped windows MUST wrap calls (and `image_is_non_blank`)
    in a bounded retry (e.g. `poll_until`) catching `(Xlib.error.BadMatch, Xlib.error.BadDrawable)`
    because X11 raises `BadMatch` while a window is unmapped, resizing, partially offscreen,
    or replaced between `get_x11_top_windows()` and `get_image()`, and a newly mapped window
    may capture blank before its first paint frame.
    """
    from PIL import Image
    from Xlib import X, display

    dpy = display.Display(display_name)
    try:
        drawable = dpy.create_resource_object("window", win_id) if win_id is not None else dpy.screen().root
        geom = drawable.get_geometry()
        raw = drawable.get_image(0, 0, geom.width, geom.height, X.ZPixmap, 0xFFFFFFFF)
        return Image.frombytes("RGB", (geom.width, geom.height), raw.data, "raw", "BGRX")
    finally:
        dpy.close()


def image_is_non_blank(img: Any) -> bool:
    """Return True if the captured image contains more than one distinct color."""
    extrema = img.convert("RGB").getextrema()
    return any(lo != hi for lo, hi in extrema)


# ---------------------------------------------------------------------------
# Playwright / Accessible UI helpers (resilient ARIA/role/label/shortcut hooks)
# ---------------------------------------------------------------------------


def chrome_executable_path() -> Optional[str]:
    env_chrome = os.environ.get("CODENOVA_E2E_CHROME")
    if env_chrome and os.path.isfile(env_chrome) and os.access(env_chrome, os.X_OK):
        return env_chrome
    return shutil.which("google-chrome") or shutil.which("chromium") or shutil.which("chromium-browser")


@dataclasses.dataclass
class PageSession:
    page: Any
    context: Any
    server: CodeNovaServer
    console_errors: List[str]
    page_errors: List[str]
    requests: List[str]
    external_requests: List[str]

    def clear_errors(self) -> None:
        self.console_errors.clear()
        self.page_errors.clear()

    def assert_no_errors(self) -> None:
        assert not self.page_errors, f"Unexpected page errors: {self.page_errors!r}"
        assert not self.console_errors, f"Unexpected console errors: {self.console_errors!r}"


def parse_rgb_luminance(css_color: str) -> float:
    nums = [float(x) for x in re.findall(r"[\d.]+", css_color)]
    if len(nums) < 3:
        raise AssertionError(f"Could not parse RGB color from {css_color!r}")
    r, g, b = nums[0], nums[1], nums[2]
    return 0.2126 * r + 0.7152 * g + 0.0722 * b


def is_locator_visible(loc: Any, timeout: int = 300) -> bool:
    try:
        if loc.count() == 0:
            return False
        return bool(loc.first.is_visible(timeout=timeout))
    except Exception:
        return False


def wait_for_workbench_ready(page: Any, timeout: int = 15000) -> None:
    page.locator(
        '[role="status"], [aria-label="Status Bar"], [aria-label="Activity Bar"], footer, textarea'
    ).first.wait_for(state="visible", timeout=timeout)


def get_editor_textarea(page: Any) -> Any:
    candidates = (
        page.get_by_role("textbox", name=re.compile(r"code editor", re.IGNORECASE)),
        page.locator("textarea[aria-label*='editor' i]"),
        page.locator(".editor textarea, #editor textarea, textarea"),
    )
    for loc in candidates:
        if loc.count() > 0:
            return loc.first
    return page.locator("textarea").first


def get_editor_highlight_pre(page: Any) -> Any:
    candidates = (
        page.locator("pre:has(code)").first,
        page.locator("[aria-hidden='true'] pre").first,
        page.locator("pre").first,
    )
    for loc in candidates:
        if loc.count() > 0:
            return loc
    return page.locator("pre").first


def get_editor_text(page: Any) -> str:
    return str(get_editor_textarea(page).input_value())


def set_editor_text(page: Any, content: str) -> None:
    ta = get_editor_textarea(page)
    ta.click()
    ta.fill(content)


def measure_overlay_parity(page: Any) -> Dict[str, Any]:
    ta = get_editor_textarea(page)
    pre = get_editor_highlight_pre(page)
    ta.wait_for(state="visible", timeout=10000)
    pre.wait_for(state="visible", timeout=10000)
    return page.evaluate(
        """() => {
            const ta = document.querySelector('textarea[aria-label*="editor" i]') || document.querySelector('textarea');
            const pre = document.querySelector('pre code')?.parentElement || document.querySelector('pre');
            if (!ta || !pre) return { ok: false, error: 'Missing textarea or pre overlay' };
            const sTa = getComputedStyle(ta);
            const sPre = getComputedStyle(pre);
            const props = [
                'fontFamily', 'fontSize', 'lineHeight', 'letterSpacing', 'tabSize',
                'paddingTop', 'paddingRight', 'paddingBottom', 'paddingLeft',
                'whiteSpace', 'overflowWrap'
            ];
            const diffs = {};
            for (const p of props) {
                if (sTa[p] !== sPre[p]) diffs[p] = { textarea: sTa[p], pre: sPre[p] };
            }
            return {
                ok: true,
                diffs,
                scrollTopTa: ta.scrollTop,
                scrollTopPre: pre.scrollTop,
                scrollLeftTa: ta.scrollLeft,
                scrollLeftPre: pre.scrollLeft,
                taRect: ta.getBoundingClientRect().toJSON(),
                preRect: pre.getBoundingClientRect().toJSON(),
            };
        }"""
    )


def get_highlight_token_classes(page: Any) -> List[str]:
    return page.evaluate(
        """() => {
            const code = document.querySelector('pre code') || document.querySelector('pre');
            if (!code) return [];
            const classes = new Set();
            for (const el of code.querySelectorAll('span[class]')) {
                for (const c of el.classList) {
                    if (c.trim()) classes.add(c.trim());
                }
            }
            return Array.from(classes).sort();
        }"""
    )


def get_status_bar(page: Any) -> Any:
    for loc in (
        page.get_by_role("status"),
        page.locator('[aria-label="Status Bar"]'),
        page.get_by_role("contentinfo"),
    ):
        if loc.count() > 0:
            return loc.first
    return page.locator("footer").first


def get_status_bar_text(page: Any) -> str:
    return str(get_status_bar(page).inner_text())


def get_cursor_ln_col(page: Any) -> Tuple[int, int]:
    text = get_status_bar_text(page)
    m = re.search(r"Ln\s+(\d+)\s*,\s*Col\s+(\d+)", text)
    assert m, f"Could not find 'Ln X, Col Y' in Status Bar text: {text!r}"
    return int(m.group(1)), int(m.group(2))


def get_workbench_theme_luminance(page: Any) -> float:
    return float(
        page.evaluate(
            """() => {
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
                const root =
                    document.querySelector('.workbench') ||
                    document.querySelector('main') ||
                    document.querySelector('#app, #root') ||
                    document.body;
                let el = root;
                while (el) {
                    const bg = getComputedStyle(el).backgroundColor;
                    if (bg) {
                        const c = parseColor(bg);
                        if (c.a > 0) {
                            layers.push(c);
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
                return 0.2126 * r + 0.7152 * g + 0.0722 * b;
            }"""
        )
    )


def find_visible_dialog(page: Any, name_re: Optional[str] = None) -> Any:
    if name_re:
        by_name = page.get_by_role("dialog", name=re.compile(name_re, re.IGNORECASE))
        if is_locator_visible(by_name):
            return by_name.first
    return page.get_by_role("dialog").last


def close_overlays_with_escape(page: Any, count: int = 3) -> None:
    for _ in range(count):
        page.keyboard.press("Escape")


def _wait_for_overlay_dialog(page: Any, *, allow_combobox: bool = True, timeout: int = 5000) -> Any:
    dialog_loc = page.locator("role=dialog >> visible=true")
    listbox_loc = page.locator('[role="listbox"]:visible')
    wait_loc = dialog_loc.or_(listbox_loc)
    if allow_combobox:
        wait_loc = wait_loc.or_(page.locator('[role="combobox"]:visible'))
    wait_loc.first.wait_for(state="visible", timeout=timeout)
    if dialog_loc.count() > 0:
        return dialog_loc.last
    if listbox_loc.count() > 0:
        return listbox_loc.last
    return page.locator('[role="combobox"]:visible').last


def open_command_palette(page: Any) -> Any:
    page.keyboard.press("Control+Shift+P")
    return _wait_for_overlay_dialog(page, allow_combobox=True, timeout=5000)


def run_palette_command(page: Any, query: str, *, option_timeout: int = 1000) -> None:
    open_command_palette(page)
    page.keyboard.type(query)
    options = page.get_by_role("option")
    matched = page.get_by_role("option", name=re.compile(re.escape(query), re.IGNORECASE))
    try:
        matched.first.wait_for(state="visible", timeout=option_timeout)
        matched.first.click()
        return
    except Exception:
        pass
    if is_locator_visible(options, timeout=500):
        options.first.click()
    else:
        page.keyboard.press("Enter")


def open_quick_open(page: Any) -> Any:
    page.keyboard.press("Control+P")
    return _wait_for_overlay_dialog(page, allow_combobox=True, timeout=5000)


def open_symbol_outline(page: Any) -> Any:
    page.keyboard.press("Control+Shift+O")
    return _wait_for_overlay_dialog(page, allow_combobox=False, timeout=5000)


def click_activity_button(page: Any, name_re: str) -> None:
    for role in ("button", "tab"):
        loc = page.get_by_role(role, name=re.compile(name_re, re.IGNORECASE))
        if is_locator_visible(loc, timeout=800):
            loc.first.click()
            return
    page.locator(f'button[aria-label*="{name_re}" i], [title*="{name_re}" i]').first.click()


def open_settings_modal(page: Any) -> Any:
    for role in ("button", "tab"):
        loc = page.get_by_role(role, name=re.compile(r"^Settings$", re.IGNORECASE))
        if is_locator_visible(loc, timeout=600):
            loc.first.click()
            break
    else:
        run_palette_command(page, "Settings")
    dlg = find_visible_dialog(page, r"settings")
    dlg.wait_for(state="visible", timeout=5000)
    return dlg


def ensure_explorer_open(page: Any, timeout: int = 5000) -> None:
    tree = page.locator('#explorer-tree, [role="tree"]').first
    if is_locator_visible(tree, timeout=600):
        return
    explorer_view = page.locator('#view-explorer, [aria-label="Explorer View"]').first
    if not is_locator_visible(explorer_view, timeout=300):
        click_activity_button(page, "Explorer")
    tree.wait_for(state="visible", timeout=timeout)


def switch_bottom_tab(page: Any, tab_name: str) -> Any:
    escaped = re.escape(tab_name).replace("/", r"\/")
    tab = page.get_by_role("tab", name=tab_name, exact=True)
    if not is_locator_visible(tab, timeout=600):
        tab = page.get_by_role("tab", name=re.compile(f"^{escaped}$", re.IGNORECASE))
    if not is_locator_visible(tab, timeout=600):
        tab = page.get_by_role("tab", name=re.compile(escaped, re.IGNORECASE))
    tab.first.click()
    return tab.first


def open_explorer_file(page: Any, filename: str) -> None:
    normalized = filename.replace("\\", "/")
    parts = [p for p in normalized.split("/") if p and p != "."]
    target_name = parts[-1] if parts else filename
    parent_parts = parts[:-1]

    item_exact = page.get_by_role("treeitem", name=re.compile(rf"^\s*{re.escape(target_name)}\s*$"))
    item_sub = page.get_by_role("treeitem", name=re.compile(re.escape(target_name)))

    def _target_visible(timeout: int = 250) -> bool:
        return is_locator_visible(item_exact, timeout=timeout) or is_locator_visible(item_sub, timeout=timeout)

    ensure_explorer_open(page, timeout=5000)
    # Wait briefly for initial async workspace tree load so root items render before expanding folders.
    if not _target_visible(timeout=2000):
        any_item = page.locator('[role="treeitem"]').first
        try:
            any_item.wait_for(state="visible", timeout=3000)
        except Exception:
            pass
    if not _target_visible(timeout=500):
        if parent_parts:
            for part in parent_parts:
                dir_item = page.locator('[role="treeitem"][aria-expanded="false"]').filter(
                    has_text=re.compile(rf"\b{re.escape(part)}\b")
                )
                if is_locator_visible(dir_item, timeout=1500):
                    dir_item.first.click()
                    page.wait_for_timeout(200)
        else:
            tried: set[str] = set()
            for _ in range(20):
                if _target_visible(timeout=200):
                    break
                collapsed = page.locator('[role="treeitem"][aria-expanded="false"]')
                count = collapsed.count()
                clicked_one = False
                for idx in range(count):
                    cand = collapsed.nth(idx)
                    if not is_locator_visible(cand, timeout=200):
                        continue
                    label = cand.inner_text().strip()
                    if label in tried:
                        continue
                    tried.add(label)
                    cand.click()
                    clicked_one = True
                    page.wait_for_timeout(120)
                    break
                if not clicked_one:
                    break

    if is_locator_visible(item_exact, timeout=400):
        item_exact.first.click()
    else:
        item_sub.first.click()

    # Wait for async /api/fs/read and tab:activated handler to complete.
    target_esc = re.escape(target_name).replace("/", r"\/")
    active_tab = page.locator('[role="tab"][aria-selected="true"]').filter(
        has_text=re.compile(target_esc)
    ).first
    try:
        active_tab.wait_for(state="visible", timeout=5000)
        page.locator('#editor-textarea, textarea[aria-label*="editor" i]').first.wait_for(
            state="visible", timeout=5000
        )
    except Exception:
        pass


# ---------------------------------------------------------------------------
# Core Pytest Fixtures
# ---------------------------------------------------------------------------


@pytest.fixture(scope="session")
def installed_app(tmp_path_factory: pytest.TempPathFactory) -> InstalledApp:
    """Install CodeNova once per session from CODENOVA_SETUP_RUN into an isolated temp HOME/prefix."""
    installer = get_installer_path()
    if not installer.is_file():
        raise FileNotFoundError(
            f"CodeNova installer not found at {installer}. Build it first or pass --installer <path>."
        )
    base = tmp_path_factory.mktemp("codenova_session_install")
    env_obj = create_isolated_env(base)
    proc = run_installer(
        installer,
        ["--silent", "--no-launch", "--prefix", str(env_obj.prefix)],
        env_obj.make_env(),
        timeout=120.0,
    )
    assert proc.returncode == 0, (
        f"Session install failed (rc={proc.returncode}):\nstdout={proc.stdout}\nstderr={proc.stderr}"
    )
    binary = env_obj.prefix / "bin" / "codenova"
    uninstaller = env_obj.prefix / "bin" / "codenova-uninstall"
    manifest_path = env_obj.prefix / "share" / "codenova" / "manifest.json"
    assert binary.is_file(), f"Installed binary missing: {binary}"
    assert uninstaller.is_file(), f"Installed uninstaller missing: {uninstaller}"
    assert manifest_path.is_file(), f"Install manifest missing: {manifest_path}"
    return InstalledApp(
        env=env_obj,
        prefix=env_obj.prefix,
        binary=binary,
        uninstaller=uninstaller,
        manifest_path=manifest_path,
        installer_path=installer,
    )


@pytest.fixture
def isolated_env(tmp_path: Path) -> IsolatedEnv:
    """Fresh isolated temp HOME/XDG/prefix per test (for installer/upgrade/uninstall tests)."""
    return create_isolated_env(tmp_path / "iso")


@pytest.fixture
def workspace(tmp_path: Path) -> Path:
    ws = tmp_path / "workspace"
    ws.mkdir(parents=True, exist_ok=True)
    return ws


@pytest.fixture
def config_dir(tmp_path: Path) -> Path:
    cfg = tmp_path / "config"
    cfg.mkdir(parents=True, exist_ok=True)
    return cfg


@pytest.fixture
def server_factory(installed_app: InstalledApp, tmp_path: Path):
    """Spawn and track one or more CodeNovaServer instances, guaranteeing clean teardown."""
    started: List[CodeNovaServer] = []

    def _spawn(
        *,
        binary: Optional[Path] = None,
        ws: Optional[Path] = None,
        cfg: Optional[Path] = None,
        env: Optional[Dict[str, str]] = None,
        port: int = 0,
        no_browser: bool = True,
        no_auto_exit: bool = True,
        ready_file: Optional[Path] = None,
        extra_args: Sequence[str] = (),
        target_arg: Optional[Path] = None,
        pass_workspace_flag: bool = True,
        startup_timeout: float = 15.0,
    ) -> CodeNovaServer:
        eff_env = installed_app.env.make_env() if env is None else dict(env)
        eff_ws = ws
        if eff_ws is None and pass_workspace_flag:
            eff_ws = tmp_path / f"ws_{len(started)}"
            eff_ws.mkdir(parents=True, exist_ok=True)
        eff_cfg = cfg
        if eff_cfg is None:
            eff_cfg = tmp_path / f"cfg_{len(started)}"
            eff_cfg.mkdir(parents=True, exist_ok=True)
        srv = CodeNovaServer(
            binary or installed_app.binary,
            workspace=eff_ws,
            config_dir=eff_cfg,
            env=eff_env,
            port=port,
            no_browser=no_browser,
            no_auto_exit=no_auto_exit,
            ready_file=ready_file,
            extra_args=extra_args,
            target_arg=target_arg,
            pass_workspace_flag=pass_workspace_flag,
            startup_timeout=startup_timeout,
        )
        srv.start()
        started.append(srv)
        return srv

    try:
        yield _spawn
    finally:
        for srv in reversed(started):
            srv.stop()


@pytest.fixture
def server(server_factory, workspace: Path, config_dir: Path) -> CodeNovaServer:
    return server_factory(ws=workspace, cfg=config_dir)


@pytest.fixture
def api(server: CodeNovaServer) -> CodeNovaClient:
    return server.client(use_session_cookie=True)


@pytest.fixture(scope="session")
def playwright_browser():
    """Session-scoped headless Chrome/Chromium browser using pre-installed binaries."""
    from playwright.sync_api import sync_playwright

    pw = sync_playwright().start()
    exec_path = chrome_executable_path()
    launch_kwargs: Dict[str, Any] = {
        "headless": True,
        "args": ["--no-sandbox", "--disable-dev-shm-usage", "--disable-gpu"],
    }
    if exec_path:
        launch_kwargs["executable_path"] = exec_path
    browser = pw.chromium.launch(**launch_kwargs)
    try:
        yield browser
    finally:
        browser.close()
        pw.stop()


@pytest.fixture
def page_factory(playwright_browser):
    """Create isolated BrowserContexts per test with network/console tracking."""
    contexts: List[Any] = []

    def _open(
        srv: CodeNovaServer,
        *,
        viewport: Tuple[int, int] = (1280, 800),
        authenticate: bool = True,
        block_external: bool = False,
        wait_ready: bool = True,
    ) -> PageSession:
        context = playwright_browser.new_context(viewport={"width": viewport[0], "height": viewport[1]})
        contexts.append(context)
        page = context.new_page()

        console_errors: List[str] = []
        page_errors: List[str] = []
        requests: List[str] = []
        external_requests: List[str] = []

        page.on("pageerror", lambda err: page_errors.append(str(err)))
        page.on(
            "console",
            lambda msg: console_errors.append(msg.text) if msg.type == "error" else None,
        )

        def _on_request(req: Any) -> None:
            url = req.url
            requests.append(url)
            if not is_loopback_url(url, srv.port):
                external_requests.append(url)

        page.on("request", _on_request)

        if block_external:
            def _route_guard(route: Any) -> None:
                url = route.request.url
                if is_loopback_url(url, srv.port):
                    route.continue_()
                else:
                    external_requests.append(url)
                    route.abort("blockedbyclient")

            page.route("**/*", _route_guard)

        target_url = srv.url if authenticate else f"{srv.base_url}/"
        page.goto(target_url, wait_until="domcontentloaded", timeout=15000)
        if authenticate and wait_ready:
            wait_for_workbench_ready(page)

        return PageSession(
            page=page,
            context=context,
            server=srv,
            console_errors=console_errors,
            page_errors=page_errors,
            requests=requests,
            external_requests=external_requests,
        )

    try:
        yield _open
    finally:
        for ctx in reversed(contexts):
            try:
                ctx.close()
            except Exception:
                pass


@pytest.fixture
def ui(page_factory, server: CodeNovaServer) -> PageSession:
    return page_factory(server)
