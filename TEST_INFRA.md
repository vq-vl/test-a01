# CodeNova E2E Test Infrastructure (`TEST_INFRA.md`)

This document describes the opaque-box End-to-End (E2E) test suite for **CodeNova** (`tests/e2e/`). Every test is derived strictly from [`ORIGINAL_REQUEST.md`](.agents/teamwork/ORIGINAL_REQUEST.md) and [`PROJECT.md`](PROJECT.md) § Interface Contracts — zero Rust crate internals or UI implementation details are imported or mocked.

---

## 1. Platform Priority & Dual Verification Matrix

Following the `"ưu tiên window"` requirement update (`ORIGINAL_REQUEST.md`), CodeNova maintains a **Windows-first** deliverable priority paired with full local **Linux x86_64** opaque-box verification on this Ubuntu 24.04.5 host.

### 1.1 Primary Target: Windows x86_64 NSIS Installer (`CodeNova-1.0.0-win-x64-setup.exe`)
- **Test module**: [`tests/e2e/test_windows_smoke.py`](tests/e2e/test_windows_smoke.py) (**9 smoke tests**, marked `@pytest.mark.windows`)
- **Execution environment**: Native Windows x86_64 runner (e.g., GitHub Actions `windows-latest`). Automatically excluded from Linux `--tier all` collection via `conftest.py` `collect_ignore` so Linux runs report **0 skipped**.
- **Contract verification scope**:
  - **Silent NSIS install (`test_win_01`, `test_win_08`)**: Uses raw unquoted `shell=False` command line (`"<installer>" /S /D=<tmp_dir>`, no `list2cmdline` quoting) with isolated `USERPROFILE`, `LOCALAPPDATA`, `APPDATA`, `TEMP`, `TMP`, and `XDG_CONFIG_HOME` removed (`test_win_08` tests a folder name with spaces: `CodeNova App`).
  - **Bundled offline toolchain (`test_win_01`)**: Confirms `codenova.exe`, `Uninstall.exe`, `g++.exe` (path containing `w64devkit`; target archive spec: `w64devkit` v2.12.1, `66.3 MB`, SHA-256 `4b83a2d99084cd47a63d7845cfcf6cb21423a2b941ef59f7b17d152d82e3333a`), and `COPYING.MinGW-w64-runtime.txt` exist inside `<install_dir>`.
  - **CLI & Toolchain Doctor (`test_win_02`)**: Verifies `codenova.exe --version` (`CodeNova 1.0.0`) and `codenova.exe --doctor --json` (`status: "ok"`, bundled `w64devkit` `g++.exe` verified **first** among `g++.exe` entries with `smokeTestOk: true`, all 8 `tools` keys present).
  - **Auth, Loopback & WS Security (`test_win_03`)**: Verifies minimal unauthenticated `/api/health`, `401` unauthenticated API, `403` bad token / `Host` / `Origin` on HTTP and WebSocket upgrades, and `/ws/events` cookie `ping` → `pong`.
  - **Compiled `.exe` build/run (`test_win_04`)**: Builds C++20 source producing a `.exe` binary (`binaryPath` ends with `.exe`), verifies CLI `args` + `stdin` execution, exit code `0`, and `timedOut: false`.
  - **Process-tree timeout termination (`test_win_07`)**: Compiles and runs a Win32 `CreateProcessW` self-re-exec parent + subchild (`timeoutMs: 2500`), asserting both `timedOut: true` and subchild PID termination (`OpenProcess`/`GetExitCodeProcess`) verifying Windows Job Object / tree-kill.
  - **Windows path confinement (`test_win_05`)**: Rejects backslash traversal (`..\..\outside.txt`, `..\outside.txt`), percent-encoded `%2e%2e%5c`, verbatim prefix (`\\?\C:\Windows\System32\drivers\etc\hosts`), UNC escape (`\\server\share\secret.txt`), drive paths (`C:\Windows\win.ini`), and NUL bytes with `400`/`403` error envelopes.
  - **Default `%APPDATA%\CodeNova` & browser detection (`test_win_06`)**: Verifies default `%APPDATA%\CodeNova\settings.json` resolution **without `--config-dir`** (exact PascalCase directory casing and non-duplication under `%LOCALAPPDATA%\CodeNova`), explicit `--config-dir` isolation override, and `/api/doctor` `browsers` entry-shape validation with host-anchored `msedge`/`chrome`/`brave` detection.
  - **ConPTY `/ws/terminal` (`test_win_09`)**: Opens `/ws/terminal?id=1`, sends shell-agnostic expansion probe (`echo %OS% $((31400+159)) $PSVersionTable.PSEdition`, ANSI-stripped, zero command-echo false-pass) covering `cmd.exe`, `powershell.exe`, and `w64devkit` POSIX `sh`/`bash`, tests `resize` (`120x36`) with shell-appropriate dimension check + post-resize expansion probe (`echo $((60000+421)) %WINDIR%`), and asserts `exit 7` → `{"type":"exit","code":7}`.
  - **Silent uninstall (`test_win_08`)**: Runs raw unquoted `shell=False` `Uninstall.exe /S _?=<install_dir>` against `CodeNova App` (spaced path), confirming both `codenova.exe` and bundled `w64devkit` (`g++.exe`) are removed while preserving `%APPDATA%\CodeNova\settings.json`, with retry-tolerant temp cleanup (note: NSIS intentionally leaves `Uninstall.exe` in place under `_?=`).
- **Honest verification matrix**:
  1. **Ubuntu 24.04.5 host**: `py_compile` + `./tests/e2e/run_e2e.sh --tier windows --collect-only -q` only (**9 collected, 0 executed**).
  2. **Wine (`wine64 9.0~repack`)**: **Not installed** and unsuitable as a full verification target (split `wine64`/`wine32` lacks `i386` `wine32` for `x86-unicode` NSIS, lacks real ConPTY / `msedge.exe --app=`, GUI `SFXWin`).
  3. **GitHub Actions `windows-latest` (`windows-2025-vs2026`)**: Genuine native execution target. Note **NSIS is NOT preinstalled** on `windows-2025-vs2026` (install via `choco install nsis --no-progress -y` or pin `windows-2022`), while Edge `159` and Chrome `159` **are** preinstalled.
  4. **Physical Windows 10/11 hardware**: Unverified until manually executed on desktop hardware.

### 1.2 Secondary / Companion Target: Linux x86_64 (`codenova-1.0.0-linux-x86_64-setup.run`)
- **Deliverables tested**: `dist/codenova-1.0.0-linux-x86_64-setup.run`, `dist/codenova_1.0.0_amd64.deb`, `dist/SHA256SUMS.txt`.
- **Test modules**: 4 Linux tiers (**205 total tests**, **0 skipped** on Linux):
  - `tests/e2e/test_tier1_features.py` — **90 tests** (6 per feature F1–F15)
  - `tests/e2e/test_tier2_boundaries.py` — **90 tests** (6 per feature F1–F15)
  - `tests/e2e/test_tier3_combinations.py` — **18 tests** (pairwise cross-feature)
  - `tests/e2e/test_tier4_scenarios.py` — **7 tests** (realistic end-to-end user scenarios, including Xvfb X11 GUI setup wizard and Chrome `--app=` smoke)
- **Full isolation invariant**: Never touches real user `$HOME` (`/home/antigravity`). Every installer and server fixture creates isolated temp `HOME`, `XDG_CONFIG_HOME`, `XDG_DATA_HOME`, `XDG_CACHE_HOME`, `TMPDIR`, `--prefix`, and `--config-dir`.

---

## 2. Test Philosophy & Anti-Cheating Guarantees

1. **Strictly Opaque-Box**: Interacts exclusively through the packaged `.run`/`.exe` installer, `codenova` CLI, HTTP REST API, WebSocket endpoints, filesystem artifacts, Playwright headless Chrome DOM, and Xvfb X11 windows.
2. **Real Dependencies**: Uses real `g++`/`clang++`, real `portable-pty` `/bin/bash` PTYs, real `gdb --interpreter=mi2`, real `clang-format` / `clangd` (when installed, with isolated restricted-`PATH` tests verifying graceful fallback when absent).
3. **Zero Dummy/Cheated Tests**: Zero `assert True`, zero empty `pass` bodies, zero unconditional `pytest.skip`/`xfail`, zero mocked backend servers in E2E test files.
4. **Zero Repo Clutter**: `run_e2e.sh` exports `PYTHONDONTWRITEBYTECODE=1` and runs pytest with a disposable `-o cache_dir=<mktemp_dir>` cleaned up on `EXIT`.
5. **Guaranteed Teardown**: Every `CodeNovaServer` spawns in its own process group (`start_new_session=True` on POSIX) and is terminated (`SIGTERM` → `SIGKILL` `killpg` + `/proc/<pid>` death wait) in fixture teardown.

---

## 3. Split Python 3.12 Runtime & Invocation

This Ubuntu 24.04.5 host splits Python test dependencies across two Python 3.12 environments:
- `/opt/pyenv/versions/3.12.16/bin/python3` owns `playwright 1.65.2`, `pillow 13.0.0`, `python-xlib 0.33`, and their C extensions (`greenlet`, `cffi`, `cryptography`).
- `/opt/pipx/venvs/pytest/lib/python3.12/site-packages` owns pure-Python `pytest 9.2.0` (zero `.so` files, zero package overlap).

[`tests/e2e/run_e2e.sh`](tests/e2e/run_e2e.sh) handles this automatically:
1. Dynamically discovers the Python interpreter owning `playwright`, `PIL`, and `Xlib`.
2. Appends matching `major.minor` pipx `pytest` `site-packages` to `PYTHONPATH` when needed.
3. Verifies `import pytest, playwright, PIL, Xlib` before launching pytest.
4. Preserves/exports `PLAYWRIGHT_BROWSERS_PATH=/opt/ms-playwright` (so Playwright Chromium remains accessible under isolated `HOME`).
5. Exports `CODENOVA_E2E_CHROME` pointing at `/usr/bin/google-chrome` (Google Chrome `158.0.8127.36`).
6. Uses `PYTHONDONTWRITEBYTECODE=1` and a temporary `-o cache_dir=...` deleted on exit.

### Common Invocations
```bash
# Collect all 205 Linux E2E tests (safe before installer is built)
./tests/e2e/run_e2e.sh --tier all --collect-only -q

# Run individual Linux tiers
./tests/e2e/run_e2e.sh --tier 1
./tests/e2e/run_e2e.sh --tier 2
./tests/e2e/run_e2e.sh --tier 3
./tests/e2e/run_e2e.sh --tier 4

# Run complete Linux suite against a specific .run installer
./tests/e2e/run_e2e.sh --tier all --installer dist/codenova-1.0.0-linux-x86_64-setup.run

# Check Windows smoke test collection on Linux (does NOT execute Windows .exe)
./tests/e2e/run_e2e.sh --tier windows --collect-only -q  # 9 tests collected, 0 executed

# Run Windows smoke suite natively on Windows runner (GitHub Actions windows-latest PowerShell)
$env:CODENOVA_WIN_SETUP_EXE = "dist\CodeNova-1.0.0-win-x64-setup.exe"
python -m pytest tests/e2e/test_windows_smoke.py -m windows -v -o cache_dir=$env:TEMP\codenova_e2e_cache
# Note: run_e2e.sh also skips playwright/PIL/Xlib checks when --tier windows (Git Bash compatible).
```

Invalid `--tier` values or missing flag values exit with status `2`. Missing installer files (when not using `--collect-only`) exit non-zero cleanly.

---

## 4. Verified Host Environment Findings

### Present Tools
- Compilers/build: `g++` 13.3.0 (C++20 verified), `clang++` 18.1.3, `cmake` 3.28.3, `make` 4.3, `ninja` 1.11.1, `pkg-config` 1.8.1
- Debug/format/lint: `gdb` 15.1 (MI2 verified — emits debuginfod `~` console prompts; tests poll with deadlines and ignore `~` noise), `clang-format` 18.1.3, `clang-tidy` 18.1.3, `cppcheck` 2.13.0
- Browser & X11: `google-chrome` 158.0.8127.36, Playwright `chromium-1255` (`159.0.8154.6` in `/opt/ms-playwright`), `xvfb-run` / `Xvfb` (`2:21.1.12`), `xdotool` (`3.20160805.1`), `python-xlib` 0.33, `Pillow` 13.0.0
- Packaging & OS: `dpkg-deb` 1.22.6, `tar` 1.35, `gzip` 1.12, `sha256sum` 9.4, `/dev/ptmx` + `/dev/pts`, `ss`, `lsof`, `ps`, `pkill`, `setsid`

### Absent Tools (Do Not Depend On)
- `xprop`, `xwininfo`, `xwd`, `import` (ImageMagick), `scrot`, `wmctrl`, `xsel` — X11 GUI inspection uses **`python-xlib` + `Pillow`** (`get_x11_top_windows`, `capture_x11_image`, `image_is_non_blank`) and `xdotool`.
- `update-desktop-database` — `.desktop` validation parses the generated file directly.
- `clangd` / `clangd-18` — **expected absent prior to M4**. F12 tests dynamically verify the documented branch (`available: true` → real LSP; `available: false` → graceful fallback to `symbols`/`none`) without skipping.
- Third-party Python HTTP/WS clients (`requests`, `websockets`, `aiohttp`, `numpy`) — `conftest.py` uses stdlib `http.client` and `ws_client.py` implements pure-stdlib RFC 6455 WebSockets.

---

## 5. Suite Architecture & Feature Mapping

| File | Scope | Count | Minimum Gate |
|---|---|---|---|
| `tests/e2e/ws_client.py` | Pure-stdlib RFC 6455 WebSocket client (`Host`/`Origin`/`Cookie`/`?token=`, SHA-1 accept check, `WebSocketHandshakeError`, 4B masking, `<126`/`126`/`127` lengths, fragmentation, auto-pong, `abrupt_close()`) | helper | — |
| `tests/e2e/conftest.py` | Isolated env/installer helpers, `CodeNovaServer`, `CodeNovaClient`, restricted-`PATH` builder, 64B trailer parser/corruptor, `/proc` socket & child inspection, X11/Pillow helpers, Playwright/ARIA helpers | helper | — |
| `tests/e2e/run_e2e.sh` | Split Python 3.12 runner, `--tier 1\|2\|3\|4\|all\|windows`, `--installer`, temp cache cleanup | runner | — |
| `tests/e2e/test_tier1_features.py` | Happy-path tests (6 × F1–F15) | **90** | ≥ 75 |
| `tests/e2e/test_tier2_boundaries.py` | Boundary, corner, negative & security tests (6 × F1–F15) | **90** | ≥ 75 |
| `tests/e2e/test_tier3_combinations.py` | Pairwise cross-feature interaction tests | **18** | ≥ 15 |
| `tests/e2e/test_tier4_scenarios.py` | Realistic multi-feature E2E workflows (incl. Xvfb X11 wizard & Chrome `--app=`) | **7** | ≥ 7 |
| **Linux Total (`--tier all`)** | **Opaque-box suite vs `.run` installer** | **205** | **≥ 172** |
| `tests/e2e/test_windows_smoke.py` | Windows NSIS (spaced `/D=` & `_?=`) + `w64devkit` v2.12.1 + auth/`/ws/events` + `.exe` build/run + UNC/`\\?\`/backslash confinement + default `%APPDATA%\CodeNova` & browsers + subchild tree-kill + ConPTY `/ws/terminal` + uninstall | **9** | CI (`windows-latest`) |

### Feature Coverage (F1–F15)
| Feature | Name | Tier 1 | Tier 2 | Tier 3 Refs | Tier 4 Refs | Win Refs |
|---|---|---:|---:|---|---|---|
| F1 | Workbench Layout & Themes | 6 | 6 | `t3_04` | `t4_07` | — |
| F2 | File Explorer CRUD & Workspace Management | 6 | 6 | `t3_01`, `t3_05`, `t3_07`, `t3_08` | — | `win_05` |
| F3 | Multi-Tab Overlay Code Editor & Dirty Tracking | 6 | 6 | `t3_01`, `t3_02`, `t3_03`, `t3_07`, `t3_09`, `t3_10`, `t3_12`, `t3_16` | `t4_02` | — |
| F4 | Find/Replace, Go-to-Line & Workspace Search | 6 | 6 | `t3_02`, `t3_11` | `t4_02` | — |
| F5 | Command Palette, Quick Open & Shortcuts | 6 | 6 | `t3_05`, `t3_16` | — | — |
| F6 | Integrated Real PTY Terminal | 6 | 6 | `t3_04`, `t3_08`, `t3_18` | `t4_07` | `win_09` |
| F7 | Settings & Persistence | 6 | 6 | `t3_03`, `t3_04`, `t3_06` | — | `win_06` |
| F8 | C++20/23 & Multi-Language Syntax Highlighting | 6 | 6 | `t3_01` | — | — |
| F9 | C++ Toolchain Doctor, `codenova.json` & Templates | 6 | 6 | `t3_05`, `t3_06`, `t3_14` | `t4_02`, `t4_03` | `win_01`, `win_02`, `win_06` |
| F10 | C++ Build, Run, Stdin/Args & Stop Control | 6 | 6 | `t3_06`, `t3_08`, `t3_09`, `t3_13`, `t3_14`, `t3_15`, `t3_17`, `t3_18` | `t4_01`, `t4_02`, `t4_03`, `t4_04`, `t4_05` | `win_04`, `win_07` |
| F11 | Compiler Diagnostics, Problems, Format & Symbols | 6 | 6 | `t3_09`, `t3_10`, `t3_13`, `t3_16` | `t4_03` | — |
| F12 | `clangd` LSP C++ Intelligence | 6 | 6 | `t3_11`, `t3_12`, `t3_13` | `t4_04` | — |
| F13 | GDB/MI2 C++ Debugger Panel | 6 | 6 | `t3_14`, `t3_15`, `t3_18` | `t4_05` | — |
| F14 | Self-Extracting Setup, GUI Wizard, Upgrade & Uninstall | 6 | 6 | `t3_17` | `t4_01`, `t4_06`, `t4_07` | `win_01`, `win_08` |
| F15 | CLI Launcher, Desktop Window & Loopback Security | 6 | 6 | `t3_17`, `t3_18` | `t4_01`, `t4_07` | `win_02`, `win_03`, `win_06` |

### Tier 4 Realistic Scenarios
1. `test_t4_01_fresh_install_starter_cpp_build_run` — Fresh `.run --silent` install → verify manifest/symlink/desktop/icon → launch starter `cpp-hello` → UI Build (`Ctrl+Shift+B`) & Run (`F5`).
2. `test_t4_02_competitive_algo_stdin_vietnamese_utf8` — Create `algo` project → edit Vietnamese UTF-8 comments & solver → save → search Vietnamese token → build → sync & async WS stdin test cases.
3. `test_t4_03_multifile_project_error_fix_rebuild_loop` — Create `multifile` project → clean build → inject compile error → WS `build_done(false)` & Problems panel click-to-jump → fix → rebuild & run.
4. `test_t4_04_clangd_lsp_intelligence_and_absent_fallback` — Multi-file LSP status/completion/hover/definition (1-based) on default `PATH`, then second isolated server without `clangd` verifying graceful fallback + working GCC build.
5. `test_t4_05_gdb_mi2_breakpoint_locals_step_eval_teardown` — Build factorial `-g` → breakpoint inside helper → stack/locals (`acc=120`) → `eval("acc * 2")==240` → `finish` → `continue` → verify zero lingering `gdb`.
6. `test_t4_06_corrupt_reject_retry_upgrade_preserve_uninstall` — Flip payload byte (exit `3`, zero extraction) → install → customize settings & user workspace → upgrade preserves both → uninstall preserves settings → reinstall + `--purge-config` deletes config dir.
7. `test_t4_07_offline_zero_cdn_ui_and_xvfb_x11_gui_smoke` — Offline Playwright (abort non-loopback) + theme toggle + PTY command (`echo NOVA""_E2E && uname -s`), then isolated Xvfb X11 GUI setup wizard capture (bounded `BadMatch`/`BadDrawable` + non-blank Pillow retry) and desktop Chrome `--app=` window smoke.

---

## 6. Interface Contracts Checklist

- **CLI (`codenova`)**: `<dir>`, `<file>`, `--version` (`CodeNova 1.0.0`), `--help`, `--doctor [--json]`, `--no-browser`, `--no-auto-exit`, `--port <N>`, `--ready-file <path>`, `--workspace <dir>`, `--config-dir <dir>`.
- **Auth & Loopback**: Strictly `127.0.0.1` (`0100007F` in `/proc/net/tcp`), 256-bit CSPRNG token, `HttpOnly; SameSite=Strict` `codenova_session` cookie or `X-CodeNova-Token`, constant-time compare, `Host` & `Origin` checks (`403`), unauthenticated `401`, minimal unauthenticated `GET /api/health`, standard error envelope `{"error":"...","code":"..."}`.
- **HTTP REST (33 `/api/*` method+route contracts across 31 paths + `GET /?token=` = 34 HTTP contracts)**: health, auth/session, doctor, workspace (`get`/`open`/`new-cpp`), fs (`tree`/`read`/`write`/`create`/`rename`/`delete`/`search`), cpp (`config` GET/PUT, `build`/`run`/`stop`/`format`/`symbols`/`lint`), lsp (`status`/`completion`/`hover`/`definition`/`diagnostics` — **1-based `line` & `col`**), settings (GET/PUT), debug (`start`/`breakpoint`/`control`/`state`/`eval`).
- **WebSockets (2 routes)**: `/ws/events` (`ping`/`pong`/`run_stdin`/`build_out`/`build_done`/`run_out`/`run_exit`/`lsp_diagnostics`/`debug_event`) and `/ws/terminal?id=<n>` (`data`/`resize`/`exit`).
- **64-Byte Binary Trailer (EOF-64..EOF)**: `<Q payload_size (8B) | sha256 (32B) | ASCII NUL-padded version (16B) | b"CNVAINS1" (8B)>`. SHA-256 verified over `[stub_end, stub_end + payload_size)` **before** extracting any file.
- **Installer Exit Codes**: `0` success, `1` missing target/generic error, `2` invalid CLI args, `3` integrity/SHA-256 failure, `4` permission/disk/extraction error (`<regular_file>/sub` forces `ENOTDIR` even as root), `5` cancelled by user.
- **Schemas**: `codenova.json` (11 keys; OS-aware `output`: `.codenova/build/app.exe` on Windows vs `.codenova/build/app` on Linux) and `<prefix>/share/codenova/manifest.json` (SHA-256 checked per installed file).

---

## 7. Key Ambiguity Mitigations

- `GET /api/doctor` `tools[k]` accepts `null`, version string, or `ToolInfo` dict (`available`/`path`/`version`); unavailable sentinel strings (e.g. `"missing"`, `"none"`, `"unavailable"`) evaluate to unavailable.
- `GET /api/doctor` `browsers` entries accept non-empty `str` or `dict` (`name`/`path`); `test_win_06` anchors non-empty `msedge`/`chrome`/`brave` assertions against host-installed browsers (no `pytest.skip`).
- `mtime` values from `/api/fs/read` are echoed verbatim; `409` conflict tests bump disk mtime by `+3.0s`.
- `GET /api/fs/read` on `.bin` accepts `400`/`415`; `POST /api/workspace/new-cpp` is followed by explicit `POST /api/workspace/open`.
- `POST /api/cpp/build` `command` accepts either `str` or `list[str]`.
- `GET /api/fs/search?q=` accepts `400` or `200 {"matches":[]}` (never `500`).
- XML namespace URIs (`http://www.w3.org/2000/svg`, `http://www.w3.org/1999/xlink`) do not trigger active sink patterns in `assert_no_external_urls`, while external CDN/network URLs and sinks are strictly rejected without any neighboring-text exemption window.
- Restricted-`PATH` tests construct temp symlink directories using `build_restricted_path_dir` (`exclude_prefixes` for `clangd`, `clang-format`, `clang-tidy`, `cppcheck`; `exclude_regexes` for `gdb`/`gdb-<ver>`/`gdbtui`/`gdb-add-index`/`gdb-multiarch` while preserving `gdbus`; `exclude_versioned` is also available in `conftest.py`) without mutating host packages.
- `test_win_09` handles `cmd.exe` (`Columns: 120`), `powershell.exe` (`DIM=120x36`), and `w64devkit` POSIX `sh`/`bash` (`36 120` or `NO_STTY`); `test_win_08` expects `Uninstall.exe` to remain in place under NSIS `_?=`.

---

## 8. Recommended Accessible UI Selectors / ARIA Contract Hooks (for M3 / M4)

Because `ui/` is implemented independently in M3/M4, exposing these semantic roles, accessible names, and keyboard shortcuts guarantees seamless opaque-box E2E alignment without proprietary test-only hooks:

| UI Region / Control | Role | Accessible Name (`aria-label` / text) | Shortcut |
|---|---|---|---|
| Activity Bar | `navigation` | `Activity Bar` | — |
| Activity icons | `button` / `tab` | `Explorer`, `Search`, `Debug`, `Settings`, `Doctor` | — |
| Sidebar container | `complementary` | `Sidebar` | `Ctrl+B` |
| File Explorer tree | `tree` / `treeitem` | `File Explorer` (item = filename) | — |
| Explorer actions | `button` | `New File`, `New Folder`, `Refresh`, `Open Folder`, `New C++ Project` | — |
| Editor tab bar | `tablist` / `tab` | `Open Editors` (label = filename, `aria-selected`, `data-dirty="true"` or `•`) | `Ctrl+Shift+T` |
| Close tab button | `button` | `Close <filename>` | `Ctrl+W` |
| Code editor input | `textbox` | `Code Editor` (`<textarea>` paired with `<pre><code>` overlay sibling) | `Tab`, `Shift+Tab`, `Ctrl+/`, `Ctrl+Z`, `Ctrl+Y`, `Alt+Up/Down`, `Shift+Alt+Down`, `Ctrl+Space`, `F12` |
| Editor highlight layer | `aria-hidden="true"` | `<pre><code>` with semantic `<span>` classes | — |
| Editor minimap | `region` / `canvas` | `Minimap` | Command Palette |
| Bottom Panel container | `region` | `Bottom Panel` | `Ctrl+J` |
| Bottom Panel tabs | `tablist` / `tab` | `Terminal`, `Output`, `Problems`, `Run I/O`, `Debug` (`aria-selected`) | — |
| Terminal controls | `button` | `New Terminal`, `Clear Terminal`, `Kill Terminal` | — |
| Build/Run/Debug toolbar | `button` | `Build`, `Run`, `Build & Run`, `Stop`, `Format`, `Start Debug` | `Ctrl+Shift+B`, `Ctrl+F5`, `F5`, `Shift+Alt+F` |
| Run I/O inputs | `textbox` | `Program Arguments`, `Standard Input` | — |
| Problems list | `list` / `listitem` | `Problems` (`file`, `line:col`, severity, message) | — |
| Status Bar | `status` / `contentinfo` | `Status Bar` (`Ln X, Col Y`, language name, error/warning counts) | — |
| Find / Replace widget | `dialog` + `textbox` | `Find`, `Replace`, `Match Case`, `Use Regular Expression`, `Previous Match`, `Next Match`, `Replace All` | `Ctrl+F`, `Ctrl+H` |
| Go-to-Line dialog | `dialog` + `textbox` | `Go to Line` | `Ctrl+G` |
| Sidebar Search | `search` + `textbox` | `Search Workspace` | — |
| Command Palette | `dialog` / `combobox` + `listbox` | `Command Palette` | `Ctrl+Shift+P` |
| Quick Open | `dialog` / `combobox` + `listbox` | `Quick Open` | `Ctrl+P` |
| Symbol Outline | `dialog` / `listbox` | `Symbol Outline` | `Ctrl+Shift+O` |
| Modals | `dialog` | `Settings`, `Doctor`, `New C++ Project`, `Keyboard Shortcuts`, `Confirm Delete`, `Unsaved Changes` | `Escape` |
| Debug panel | `region` + `button` | `Call Stack`, `Local Variables`, `Debug Console`, `Evaluate`, `Continue`, `Step Over`, `Step Into`, `Step Out`, `Stop Debug` | — |
