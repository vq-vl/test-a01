# CodeNova Architecture

CodeNova is a **Windows-first, cross-platform C++ IDE** built as a Rust Cargo workspace with an embedded, zero-CDN HTML5/CSS3/ES6 workbench UI. Instead of shipping Electron or downloading WebView2, the local loopback backend opens a dedicated Chromium app-mode window (`msedge.exe --app=`, `chrome.exe --app=`, or `brave.exe --app=`) when available, with OS URL-handler fallback.

---

## High-Level System Diagram

```text
┌─────────────────────────────────────────────────────────────────────────┐
│  Windows Primary Installer: CodeNova-1.0.0-win-x64-setup.exe (NSIS)    │
│    • Per-user install (%LOCALAPPDATA%\Programs\CodeNova, no Admin)     │
│    • Bundled offline w64devkit v2.12.1 (g++, gdb, cmake, ninja, bash)  │
│    • Starter C++ templates + COPYING.MinGW-w64-runtime.txt             │
│    • Shortcuts, HKCU Uninstall key, Uninstall.exe                      │
├─────────────────────────────────────────────────────────────────────────┤
│  Linux Companion Installer: codenova-1.0.0-linux-x86_64-setup.run/.deb │
│    • Rust ELF stub + payload.tar.gz + 64-byte SHA-256 EOF trailer      │
└────────────────────────────────────┬────────────────────────────────────┘
                                     ▼
┌─────────────────────────────────────────────────────────────────────────┐
│  codenova.exe / codenova (crates/app-server)                            │
│    • axum 0.8 + tokio 1.55 loopback HTTP/1.1 & WebSocket (127.0.0.1)   │
│    • rust-embed 8.14 static asset bundle (ui/ baked in, zero CDN)      │
│    • CSPRNG token -> HttpOnly SameSite=Strict cookie + Host/Origin     │
│    • Browser launcher (Edge/Chrome/Brave --app= or rundll32 / xdg-open)│
└────────────────────────────────────┬────────────────────────────────────┘
                                     ▼
┌─────────────────────────────────────────────────────────────────────────┐
│  crates/ide-core (OS-abstracted IDE services)                           │
│    • workspace_service   – FS CRUD, tree listing, regex/plain search   │
│    • cpp_toolchain       – bundled w64devkit/bin first, then PATH      │
│    • diagnostics_parser  – GCC/Clang parser (Win C:\... + POSIX paths) │
│    • runner_service      – argv build/run, .exe output, timeout/stop   │
│    • pty_service         – portable-pty 0.9.0 (ConPTY / POSIX PTY)     │
│    • settings_service    – %APPDATA%\CodeNova / ~/.config/codenova     │
│    • cpp_symbols         – fast outline & fallback completion          │
│    • clangd_client       – clangd stdio JSON-RPC LSP (optional)        │
│    • gdb_session         – gdb --interpreter=mi2                       │
└────────────────────────────────────┬────────────────────────────────────┘
                                     ▼
┌─────────────────────────────────────────────────────────────────────────┐
│  crates/common (shared cross-platform primitives)                       │
│    • version, crypto (getrandom/sha2/constant-time eq), error          │
│    • fs_safe (\\?\ verbatim stripping, traversal/symlink/UNC guards)   │
│    • process (Win Job Object + taskkill / Unix process_group + killpg) │
│    • archive (tar.gz pack/extract w/ traversal & bomb defenses)        │
│    • trailer (64B EOF trailer read/verify/write for Linux .run)        │
│    • schemas (CppProjectConfig, InstallManifest, Settings, ToolInfo)   │
└─────────────────────────────────────────────────────────────────────────┘
```

---

## Cargo Workspace Structure

Active workspace members in `Cargo.toml`:

| Crate | Path | Responsibility |
|---|---|---|
| `codenova-common` | `crates/common/` | Cross-platform constants, SHA-256 & CSPRNG (`getrandom`), `\\?\`-safe path confinement, Job Object / `killpg` process control, hardened `tar.gz` archiving, 64-byte self-extractor trailer, and `serde` schemas. |
| `codenova-ide-core` | `crates/ide-core/` | Reusable IDE engine: workspace explorer/search, toolchain doctor, compiler diagnostics parser, C++ builder/runner, PTY manager (`portable-pty`), settings persistence, symbol outline, `clangd` LSP client, and GDB/MI2 debugger support. |
| `codenova-app-server` | `crates/app-server/` | `codenova` CLI binary, `axum` loopback server, session/Host/Origin security middleware, `rust-embed` UI server, WebSocket bridges (`/ws/events`, `/ws/terminal`), and desktop app-mode browser launcher. |
| `codenova-packer` | `crates/packer/` | Builds Linux `.run` self-extracting bundles by appending a `tar.gz` payload and 64-byte SHA-256 trailer (`CNVAINS1`) to the `codenova-setup` ELF stub. |
| `codenova-uninstaller` | `crates/uninstaller/` | `codenova-uninstall` binary and library removing manifest-recorded files, symlinks, desktop entries, and empty directories (preserving user config unless `--purge-config`). |
| `codenova-setup` | `crates/setup-installer/` | Self-extracting Linux `.run` installer stub verifying SHA-256 before extraction, supporting silent/CLI/GUI (`zenity`/`kdialog`/`wish`) modes, upgrades, and uninstall delegation. |

---

## Offline Workbench UI (`ui/`)

All frontend assets live under `ui/` and are embedded directly into `codenova` / `codenova.exe` at compile time via `rust-embed`:

- Pure offline HTML5, CSS3, and ES6 modules — **zero Node.js/npm runtime, zero external CDN requests**.
- VSCode-inspired workbench layout with Dark+ and Light+ themes, original SVG/ICO branding (`packaging/icons/`), collapsible Activity Bar & Sidebar, Tab Bar, Breadcrumbs, resizable Bottom Panel, and Status Bar.
- **Pixel-locked overlay code editor** (`<textarea>` aligned over syntax-highlighted `<pre><code>`) preserving native clipboard, selection, undo/redo, and IME composition (including Vietnamese).
- Dedicated highlighters for C++20/23 (`highlight_cpp.js`) and common languages (`highlight_other.js`: C, Python, JSON, Markdown, Makefile/CMake, Shell, HTML, CSS, JS).

---

## Key Subsystems

### 1. Security Model
- **Loopback only**: server binds strictly to `127.0.0.1` (default `--port 0` ephemeral port).
- **Session auth**: 256-bit CSPRNG launch token exchanged via `GET /?token=<tok>` or `GET /api/auth/session?token=<tok>` into an `HttpOnly; SameSite=Strict` cookie (`codenova_session`), or sent via `X-CodeNova-Token`. Comparisons use constant-time equality.
- **Host & Origin validation**: mutating HTTP routes and WebSocket upgrades validate `Host` (`127.0.0.1:<port>` or `localhost:<port>`) and `Origin` (returning `401` / `403` on mismatch).
- **No shell execution**: compilers, formatters, `clangd`, `gdb`, and browser fallbacks are spawned strictly via argv arrays (`Command::new`), never via `cmd.exe /c` or `/bin/sh -c`.
- **Workspace path confinement (`fs_safe`)**: strips/normalizes `\\?\` verbatim prefixes, normalizes `/` and `\`, blocks `..`, NUL bytes, drive-letter/UNC/ADS escapes, reserved DOS names, and symlink escapes; enforces case-insensitive root comparisons on Windows.

### 2. Toolchain Discovery & Execution
- `cpp_toolchain::bundled_toolchain_dirs()` searches relative to the running executable in priority order:
  1. `<exe_dir>/w64devkit/bin`
  2. `<exe_dir>/../w64devkit/bin`
  3. `<exe_dir>/resources/w64devkit/bin`
  Only after checking bundled directories does it scan system `PATH`.
- Default build output is `.codenova/build/app.exe` on Windows and `.codenova/build/app` on Unix.
- Child process-tree termination uses Windows `CREATE_NEW_PROCESS_GROUP` + Job Object (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` / `TerminateJobObject`, with `taskkill /T /F /PID` fallback) and Unix `process_group(0)` + `killpg`.

### 3. Integrated Terminal (ConPTY / POSIX PTY)
- Built on `portable-pty 0.9.0` streamed as JSON frames over `/ws/terminal?id=<n>`.
- Default shell selection (`pty_service::default_shell_path()`):
  - **Windows (ConPTY)**: bundled `w64devkit/bin/bash.exe` → `powershell.exe` → `cmd.exe`.
  - **Linux/Unix (POSIX PTY)**: `$SHELL` → `/bin/bash` → `/bin/sh`.

### 4. Browser Launcher
- `crates/app-server/src/browser_launcher.rs` detects Chromium-family browsers (`msedge.exe`, `chrome.exe`, `brave.exe` on Windows; Chrome/Chromium/Brave/Edge on Linux) and opens `--app=<url>`.
- Fallback without a supported Chromium browser uses `rundll32.exe url.dll,FileProtocolHandler <url>` on Windows and `xdg-open <url>` on Linux (both invoked via argv, never a shell).

### 5. Language Intelligence (`clangd` LSP) & Debugging (`gdb` MI2)
- `clangd` runs over stdio JSON-RPC (with automatic `compile_flags.txt` generation when no `compile_commands.json` exists). When `clangd` is unavailable, CodeNova degrades gracefully to `cpp_symbols` outline/fallback completion and GCC/Clang build diagnostics.
- Debugger integration speaks `gdb --interpreter=mi2` for breakpoints, stepping, call stacks, locals, and expression evaluation, tearing down child processes cleanly on stop/exit.

---

## REST & WebSocket Overview

Core routes wired in `crates/app-server/src/lib.rs`:

- **Health/Auth/Meta**: `GET /`, `GET /api/health`, `GET /api/auth/session`, `POST /api/heartbeat`, `GET /api/doctor`, `GET|PUT /api/settings`
- **Workspace/FS**: `GET /api/workspace`, `POST /api/workspace/open`, `POST /api/workspace/new-cpp`, `GET /api/fs/tree`, `GET /api/fs/read`, `PUT /api/fs/write`, `POST /api/fs/create`, `POST /api/fs/rename`, `DELETE /api/fs/delete`, `GET /api/fs/search`
- **C++ Build/Run/Format**: `GET|PUT /api/cpp/config`, `POST /api/cpp/build`, `POST /api/cpp/run`, `POST /api/cpp/stop`, `POST /api/cpp/format`
- **WebSockets**: `GET /ws/events`, `GET /ws/terminal`
- **LSP & Debugger endpoints**: `/api/cpp/symbols`, `/api/cpp/lint`, `/api/lsp/*` (`status`, `completion`, `hover`, `definition`, `diagnostics`), `/api/debug/*` (`start`, `breakpoint`, `control`, `state`, `eval`)

---

## Packaging Formats

### Windows Primary — NSIS Installer (`packaging/windows/`)
- Zero third-party NSIS DLL plugins (uses built-in `MUI2.nsh`, `LogicLib.nsh`, `FileFunc.nsh`).
- Strictly per-user (`RequestExecutionLevel user`, `$LOCALAPPDATA\Programs\CodeNova`, `HKCU` uninstall registration via `${UNINSTALL_REGISTRY_KEY}`).
- Uses `SetCompressor /FINAL lzma` **without `/SOLID`** so `SetCompress off` stores `w64devkit-x64-2.12.1.7z.exe` (66.3 MiB, Authenticode-signed, SHA-256 `4b83a2d99084cd47a63d7845cfcf6cb21423a2b941ef59f7b17d152d82e3333a`) verbatim.
- Strips trailing slash(es) from `$INSTDIR` before passing `-o"$R0" -y` to the 7-Zip SFX, verifies `$INSTDIR\w64devkit\bin\g++.exe`, ships `COPYING.MinGW-w64-runtime.txt` in both `w64devkit\` and `THIRD_PARTY_NOTICES\`, and supports synchronous silent uninstall via `Uninstall.exe /S _?=$INSTDIR`.
- Note: `w64devkit`'s bundled 7-Zip SFX is compiled as GUI `SFXWin` (`-mwindows`), so it shows a 7-Zip extraction progress dialog even during NSIS `/S` installs.

### Linux Companion — 64-Byte EOF Trailer Format (`crates/common/src/trailer.rs`)
```text
[Rust ELF stub][payload.tar.gz][payload_size: u64 LE (8B)][sha256: raw (32B)][version: ASCII NUL-padded (16B)][magic: "CNVAINS1" (8B)]
```
SHA-256 covers payload bytes `[stub_end, stub_end + payload_size)`. Magic, bounds, and digest are verified **before** any directory or file is created. Companion `.deb` metadata templates live in `packaging/codenova.desktop.in` and `packaging/deb/control.in`.

---

## Configuration Storage

| Platform | Default Settings Directory | Override Flag |
|---|---|---|
| Windows | `%APPDATA%\CodeNova` (fallback `%LOCALAPPDATA%\CodeNova`) | `--config-dir <dir>` |
| Linux/Unix | `$XDG_CONFIG_HOME/codenova` (fallback `~/.config/codenova`) | `--config-dir <dir>` |
