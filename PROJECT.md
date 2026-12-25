# Project: CodeNova — Rust VSCode-like C++ IDE with Self-Extracting Setup Installer

> **Goal**: Build a genuine, code-first, **Rust** VSCode-like desktop code editor with first-class C++ support (`CodeNova`), with **Windows x86_64 NSIS Setup Installer (`dist/CodeNova-1.0.0-win-x64-setup.exe`, bundling offline `w64devkit` v2.12.1 + `COPYING.MinGW-w64-runtime.txt`) as the PRIMARY deliverable**, and **Linux x86_64** (`dist/codenova-1.0.0-linux-x86_64-setup.run` + `dist/codenova_1.0.0_amd64.deb`) as the **secondary/companion deliverable** (for native Ubuntu E2E verification), plus `dist/SHA256SUMS.txt`. Ready to download, install, run, and write/compile/run/debug C++ immediately offline!
>
> **Source of truth**: `/home/antigravity/vq-vl/test-a01/.agents/teamwork/ORIGINAL_REQUEST.md` (includes `"viết app bằng rust"`, `"ưu tiên window"`, and reference dossier `/home/antigravity/.gemini/jetski/brain/v1/default/jetski_remote_agents_3p_devbox/e995c4e1-8950-4ec7-bd54-9414b645b022/reference_docs_rust_ide.md`).
>
> **Target platform decision (Windows-FIRST Cross-Platform)**:
> - **Primary deliverable — Windows x86_64**: `dist/CodeNova-1.0.0-win-x64-setup.exe` (NSIS installer, `currentUser` `%LOCALAPPDATA%\Programs\CodeNova` or selectable dir, desktop/Start Menu shortcuts, `Uninstall.exe`, `${UNINSTALL_REGISTRY_KEY}`, bundling **`w64devkit` v2.12.1** offline GCC 16.2+ / GDB 18.1+ / Make / CMake / Ninja / `make2compdb` / bash + `COPYING.MinGW-w64-runtime.txt` so users can compile & run C++ immediately with ZERO internet!). Built via **both**: (a) Linux cross-compile (`x86_64-pc-windows-gnu` or `cargo-xwin` + `makensis`) **and** (b) **GitHub Actions `windows-latest`** workflow (`.github/workflows/release.yml`) which builds & runs native Windows install/compile/smoke tests! Always report honestly what was verified natively (Ubuntu host / GitHub Actions `windows-latest` / Wine) vs unverified on physical Windows hardware.
> - **Secondary/companion deliverable — Linux x86_64**: `dist/codenova-1.0.0-linux-x86_64-setup.run` (Rust self-extracting ELF stub + `tar.gz` + 64B SHA-256 footer) + `dist/codenova_1.0.0_amd64.deb`, enabling full 172+ opaque-box E2E verification natively on this Ubuntu 24.04.5 host.
> - **Why Option R2 (Windows-first Rust Cargo workspace + offline UI + `--app=` Edge/Chrome)**: On Windows 10/11, **`msedge.exe --app=` ships built-in** — zero WebView2 bootstrapper download, zero 127 MB WebView2 offline blob, zero WebKitGTK crashes, zero `winit` X11 IME bugs, zero FUSE2 AppImage failures! Same compiled `codenova.exe` / `codenova` binary shares 100% of `crates/ide-core` and `ui/` across Windows & Linux (and preserves a clean path to wrap with Tauri v2 later if desired).
>
> **Branding & anti-cheating invariant**: Original brand **`CodeNova`** (command `codenova` / `codenova.exe`, config `%APPDATA%\CodeNova` / `~/.config/codenova`, original SVG/ICO logo). ZERO Microsoft VSCode / VSCodium / code-server / Theia binaries. ZERO Node.js/npm/CDN runtime dependencies. ZERO dummy/mocked handlers — every button, REST/WS route, compiler build, `clangd` LSP request, `portable-pty` terminal (ConPTY on Windows / POSIX PTY on Linux), GDB/MI2 debugger session, and installer step must be genuinely implemented.

---

## Architecture

**Option R2 — Windows-First Cross-Platform Rust Cargo Workspace (`axum` + `tokio` + `rust-embed` + `portable-pty` + `clangd` LSP + `gdb` MI2) + Offline HTML5/CSS3/ES6 JS Workbench UI + NSIS Windows Setup (w/ `w64devkit`) & Rust Linux Self-Extractor**:

```
┌──────────────────────────────────────────────────────────────────────────────┐
│  PRIMARY: CodeNova-1.0.0-win-x64-setup.exe (NSIS x86-unicode Installer)      │
│   ├── Selectable dir (%LOCALAPPDATA%\Programs\CodeNova, no Admin required)   │
│   ├── Desktop + Start Menu shortcuts, PATH helper, Uninstall.exe             │
│   ├── Bundled offline w64devkit v2.12.1 (g++, gdb, cmake, ninja, bash)       │
│   │   + COPYING.MinGW-w64-runtime.txt + starter cpp-hello workspace          │
│   └── Uses ${UNINSTALL_REGISTRY_KEY}, MUI2 wizard, silent /S /D=<dir> mode   │
├──────────────────────────────────────────────────────────────────────────────┤
│  COMPANION: codenova-1.0.0-linux-x86_64-setup.run (Rust ELF + tar.gz + 64B)  │
│   └── Pure Rust SHA-256 verify, GUI/CLI wizard, --silent/--verify/--uninstall│
└────────────────────────────────────┬─────────────────────────────────────────┘
                                     ▼
┌──────────────────────────────────────────────────────────────────────────────┐
│  codenova.exe / codenova (Cross-Platform Rust Native Binary)                 │
│   ├── crates/app-server (axum 0.8 + tokio 1.55 + rust-embed 8.14)            │
│   │     ├── CLI Launcher (Win: msedge/chrome/brave --app= or cmd start;      │
│   │     │                 Linux: chrome/chromium/brave/edge --app=/xdg-open) │
│   │     ├── Embedded Static UI (ui/ compiled into binary, ZERO CDN)          │
│   │     └── Loopback HTTP/1.1 + WebSocket (127.0.0.1 only): CSPRNG token ->  │
│   │         HttpOnly SameSite=Strict cookie, Host & Origin checks, heartbeat │
│   ├── crates/ide-core (Windows-first OS abstractions + reusable crate)       │
│   │     ├── workspace_service   (canonical \\?\-safe FS CRUD, search)        │
│   │     ├── cpp_toolchain       (prefers bundled w64devkit/bin first!)       │
│   │     ├── diagnostics_parser  (GCC/Clang Windows C:\... & POSIX paths)     │
│   │     ├── runner_service      (argv build/run, .exe suffix, Job Obj/killpg)│
│   │     ├── pty_service         (portable-pty 0.9.0: ConPTY / POSIX PTY)     │
│   │     ├── settings_service    (%APPDATA%\CodeNova / ~/.config/codenova)    │
│   │     ├── cpp_symbols         (fast symbol outline & fallback completion)  │
│   │     ├── clangd_client       (real clangd JSON-RPC stdio LSP, optional)   │
│   │     └── gdb_session         (real gdb --interpreter=mi2 session)         │
│   └── crates/common (version, getrandom/sha2, \\?\ fs_safe, Job/pg process,  │
│                      cross-platform archive, trailer, serde schemas)         │
└────────────────────────────────────┬─────────────────────────────────────────┘
                                     ▼
┌──────────────────────────────────────────────────────────────────────────────┐
│  VSCode-like Workbench UI (ui/: pure offline HTML5/CSS3/ES6 JS)              │
│   ├── Dark+ & Light+ themes, original SVG icons, resizable splitters         │
│   ├── Activity Bar, Explorer, Search, Debug view, Tab Bar, Breadcrumbs       │
│   ├── Custom Overlay Code Editor (<textarea> over <pre><code>): pixel-locked │
│   │     font/metrics/scroll -> native clipboard, selection & Vietnamese IME  │
│   ├── Highlighters: C++20/23 (deep) + C/Py/JSON/MD/Make/CMake/Sh/HTML/CSS/JS │
│   ├── Bottom Panel: Integrated PTY Terminal, Output, Problems, Run I/O, Debug│
│   └── Command Palette (Ctrl+Shift+P), Quick Open (Ctrl+P), Settings, Doctor  │
└──────────────────────────────────────────────────────────────────────────────┘
```

### Key Rust Crates (verified on `crates.io`, `rustc 1.100.0`)
- `common`: `serde`, `serde_json`, `sha2` (`0.11`), `flate2` (`1.1`), `tar` (`0.4`), `getrandom` (cross-platform: `BCryptGenRandom` on Windows / `getrandom` on Linux), `thiserror`; target-gated `[target.'cfg(unix)'.dependencies]` (`libc`) and `[target.'cfg(windows)'.dependencies]` (`windows-sys` with `Win32_System_JobObjects`, `Win32_System_Threading`, `Win32_Foundation`)
- `ide-core`: `tokio`, `portable-pty` (`0.9.0` — ConPTY on Windows, POSIX PTY on Linux), `regex`, `walkdir`, `serde`/`serde_json`
- `app-server`: `axum` (`0.8.9`, feature `ws`), `tokio` (`1.55`), `tower-http`, `rust-embed` (`8.14`), `mime_guess`, `tracing`
- `setup-installer` / `uninstaller` / `packer`: reuses `codenova-common`; Linux GUI wizard falls back cleanly to CLI if no `$DISPLAY`

### Shared Security & Windows-First Cross-Platform Invariants
1. Bind server strictly to `127.0.0.1` (default `--port 0` ephemeral). Require 256-bit CSPRNG launch token exchanged via `GET /api/auth/session?token=<tok>` (or `GET /?token=<tok>`) into `HttpOnly; SameSite=Strict` cookie (or `X-CodeNova-Token` header). Validate `Host` (`127.0.0.1:<port>` or `localhost:<port>`) and `Origin` on all mutating HTTP requests and WebSocket upgrades (`401`/`403`). Constant-time token comparison.
2. **Windows-first path safety (`fs_safe`)**: Strip/normalize `\\?\` verbatim prefixes, treat both `/` and `\` as separators, reject drive-letter/UNC escapes and `..`/NUL/symlink escapes on ALL platforms, compare drive/root prefixes case-insensitively on `#[cfg(windows)]`. Return normalized forward-slash relative paths over the REST API!
3. Never pass user filenames, compiler args, formatter, `clangd`, or `gdb` commands through `cmd.exe /c` or `/bin/sh -c` — always use `std::process::Command` / `tokio::process::Command` argv arrays.
4. **Cross-platform process-tree kill (`process`)**: Unix uses `process_group(0)` + `killpg`; Windows uses `CREATE_NEW_PROCESS_GROUP` + Job Object (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` + `TerminateJobObject`) with `taskkill /T /F /PID` fallback so Stop/timeout kills entire process trees cleanly on both OSes.
5. **Bundled toolchain priority (`cpp_toolchain`)**: Check `<exe_dir>/../w64devkit/bin`, `<exe_dir>/w64devkit/bin`, `<exe_dir>/resources/w64devkit/bin` **before** system `PATH` for `g++.exe`, `gcc.exe`, `gdb.exe`, `make.exe`, `cmake.exe`, `ninja.exe`, `clang++.exe`, `clangd.exe`, `clang-format.exe`. Default compiled output: `.codenova/build/app.exe` on Windows, `.codenova/build/app` on Unix. Handle Windows drive-letter compiler diagnostics (`C:\dir\main.cpp:12:5: error: ...` — don't split on the drive colon!).
6. **Config dirs**: `%APPDATA%\CodeNova` (fallback `%LOCALAPPDATA%\CodeNova`) on Windows, `$XDG_CONFIG_HOME/codenova` (fallback `~/.config/codenova`) on Linux; `--config-dir <dir>` overrides on both.
7. **Default shell in `portable-pty`**: Prefer bundled `w64devkit/bin/bash.exe` or `powershell.exe` / `cmd.exe` on Windows; `$SHELL` / `/bin/bash` on Linux.
8. Zero external URLs / CDN calls in UI or runtime. `rust-embed` bakes `ui/` into the binary at compile time.
9. `clangd` LSP is gracefully optional at runtime (auto-generates `compile_flags.txt` when no `compile_commands.json` exists; falls back cleanly to `cpp_symbols` + GCC/Clang build diagnostics when absent).
10. Overlay editor invariant: `<textarea>` and `<pre><code>` share identical `font-family`, `font-size`, `line-height`, `letter-spacing`, `tab-size`, `padding`, `white-space`, `overflow-wrap`, and pixel-locked `scrollTop`/`scrollLeft`.

---

## Feature Inventory

Every feature maps to an owning milestone and is tested in the opaque-box E2E suite (minimum: 5× Tier 1 + 5× Tier 2 per feature, pairwise Tier 3, ≥7 Tier 4 scenarios).

| # | Feature ID | Feature Name | Description | Milestone | Source |
|---|------------|--------------|-------------|-----------|--------|
| 1 | F1 | Workbench Layout & Themes | VSCode-style Activity Bar, collapsible Sidebar, Tab Bar, Breadcrumbs, Editor area, resizable Bottom Panel, Status Bar, Dark+ & Light+ themes, Welcome tab, original SVG icons, responsive down to 900×600. | M3 | Survey 3 (IDE-01, IDE-12) |
| 2 | F2 | File Explorer CRUD & Workspace Management | Tree view (dirs first, ignore `.git`/binary), expand/collapse, open folder, new file/folder, rename, delete (confirm), refresh, canonical Windows `\\?\`-safe & POSIX path confinement + symlink guard. | M2, M3 | Survey 3 (IDE-02) |
| 3 | F3 | Multi-Tab Overlay Code Editor & Dirty Tracking | Multiple tabs, dirty dot, close/confirm/reopen (`Ctrl+Shift+T`), session restore, line numbers, active line, indent/Shift+Tab (2/4 spaces), smart Enter indent, undo/redo, UTF-8 + Vietnamese IME composition, live `Ln X, Col Y`, bracket match/auto-pairs, `Ctrl+/`, `Alt+Up/Down`, `Shift+Alt+Down`, minimap toggle. | M3 | Survey 3 (IDE-03..05, IDE-13) |
| 4 | F4 | Find/Replace, Go-to-Line & Workspace Search | In-file Find (`Ctrl+F`), Replace (`Ctrl+H`) with case/regex toggles and prev/next match highlight; Go-to-Line (`Ctrl+G`); Sidebar Search across workspace files with match counts, previews, and click-to-jump line/col. | M2, M3 | Survey 3 (IDE-06, IDE-07) |
| 5 | F5 | Command Palette, Quick Open & Shortcuts | `Ctrl+Shift+P` searchable command list (Build, Run, Debug, Theme, Format, New File/Project, Toggle Sidebar/Panel/Minimap, Doctor, Shortcuts); `Ctrl+P` fuzzy quick open; keyboard shortcuts cheat sheet. | M3 | Survey 3 (IDE-08) |
| 6 | F6 | Integrated Real PTY Terminal | `portable-pty 0.9.0` (ConPTY `w64devkit bash`/`powershell`/`cmd` on Win; POSIX `/bin/bash` on Linux) streamed over `/ws/terminal`; interactive stdin, Ctrl+C/EOF, ANSI SGR color rendering, resize, clear, new/kill shell session. | M2, M3 | Survey 3 (IDE-09) |
| 7 | F7 | Settings & Persistence | Settings UI modal + `%APPDATA%\CodeNova\settings.json` / `~/.config/codenova/settings.json` persisting theme, fontSize, tabSize, wordWrap, minimap, autoSave, compiler, cppStd, cppFlags, recentWorkspaces. | M2, M3 | Survey 3 (IDE-11) |
| 8 | F8 | C++20/23 & Multi-Language Syntax Highlighting | Deep C++ tokenizer (keywords, primitive/STL types, preprocessor, strings/raw strings/chars, comments, hex/bin/sep numbers, functions, namespaces) + C, Python, JSON, Markdown, Makefile/CMake, Shell, HTML/CSS/JS; auto-detected by extension and shown in Status Bar. | M3 | Survey 3 (IDE-14, CPP-01) |
| 9 | F9 | C++ Toolchain Doctor, `codenova.json` & Project Templates | Detect bundled `w64devkit/bin` first, then system PATH (`g++`, `clang++`, `clangd`, `gdb`, `clang-format`, `clang-tidy`, `cppcheck`, `cmake`, `make`, `ninja`); real compile+run sanity check; Doctor CLI/API/modal; `codenova.json` config; starter `cpp-hello` + `New C++ Project` wizard (`hello`/`multifile`/`algo`). | M2, M4 | Survey 3 (CPP-02, CPP-04, CPP-07) |
| 10 | F10 | C++ Build, Run, Stdin/Args & Stop Control | Toolbar buttons + `Ctrl+Shift+B` (Build), `F5` (Build & Run), `Ctrl+F5` (Run), Stop (Job Object / `killpg`); `.exe` suffix on Win; single `.cpp` zero-config & multi-file project builds; argv safety (no shell); live Output panel stream, duration, exit code; stdin & argv inputs. | M2, M4 | Survey 3 (CPP-03, CPP-05) |
| 11 | F11 | Compiler Diagnostics, Problems Panel, Format & Symbol Outline | GCC/Clang `file:line:col: error|warning|note` parser (handles Windows `C:\...` drive colons + multiline notes!), Problems tab + Status Bar counts + gutter icons + inline squigglies + click-to-jump; `Shift+Alt+F` `clang-format`; `Ctrl+Shift+O` symbol outline & fallback `Ctrl+Space` completion; optional `/api/cpp/lint`. | M2, M4 | Survey 3 (CPP-06, CPP-08, CPP-09, CPP-11 opt) |
| 12 | F12 | `clangd` LSP C++ Intelligence | Real `clangd` stdio JSON-RPC integration (auto `compile_flags.txt` when no `compile_commands.json`): live diagnostics, autocomplete, hover docs, go-to-definition (`F12`); gracefully degrades when `clangd` is unavailable. | M4 | Reference Dossier §4 |
| 13 | F13 | GDB/MI2 C++ Debugger Panel | Real `gdb --interpreter=mi2` session: gutter breakpoints, Start Debug, Continue, Step Over, Step Into, Finish, Stop, Call Stack, Local Variables table, Eval/Debug Console; clean child teardown on stop/exit. | M4 | Survey 3 (CPP-10) |
| 14 | F14 | Setup Installers (Primary: Win NSIS + `w64devkit`; Companion: Linux `.run`/`.deb`) | **Primary**: `dist/CodeNova-1.0.0-win-x64-setup.exe` (NSIS `x86-unicode`, MUI2 wizard, silent `/S /D=...`, `%LOCALAPPDATA%\Programs\CodeNova`, shortcuts, `${UNINSTALL_REGISTRY_KEY}`, `Uninstall.exe`, bundled offline **`w64devkit` v2.12.1** + `COPYING.MinGW-w64-runtime.txt` + starter workspace). **Companion**: `dist/codenova-1.0.0-linux-x86_64-setup.run` (Rust ELF stub + `tar.gz` + 64B SHA-256 footer, `--verify`, GUI/CLI wizard, `--silent`/`--prefix`/`--install-deps`/`--uninstall`, idempotent upgrade, `codenova-uninstall`) + `dist/codenova_1.0.0_amd64.deb` + `dist/SHA256SUMS.txt`. | M5 | User Update `"ưu tiên window"` + Survey 3 |
| 15 | F15 | CLI Launcher, Desktop Window & Loopback Security | `codenova [dir|file]`, `--version`, `--help`, `--doctor`, `--no-browser`, `--no-auto-exit`, `--port`, `--ready-file`, `--workspace`, `--config-dir`; auto-detect Edge/Chrome/Brave `--app=` window (`cmd start` / `xdg-open` fallback); 256-bit CSPRNG token, `HttpOnly; SameSite=Strict` cookie, Host/Origin validation, heartbeat auto-exit. | M2, M3 | Survey 3 (CLI-01..03) |

*Feature Inventory cross-check*: 15 / 15 features assigned to milestones (M2, M3, M4, M5). Zero unassigned features.
*Explicit non-goals*: No VSCode/VSCodium/Theia binaries, no Marketplace extension host, no Remote-SSH/Dev Containers/Git merge tool, no macOS `.dmg`.

---

## Milestones

| # | Name | Scope & Owned Files | Dependencies | Status |
|---|------|---------------------|-------------|--------|
| M1 | Foundation, Repo Hygiene & Windows-First Rust Common Core | `.gitignore`, `Cargo.toml`, `Cargo.lock`, `rustfmt.toml`, `scripts/build.sh`, `crates/common/**` (cross-platform `version`, `crypto`/`getrandom`, `\\?\`-safe `fs_safe`, Job Object/`killpg` `process`, Windows-safe `archive`, `trailer`, `schemas`, unit tests) | none | DONE (45/45 tests, `m1_iter5_auditor_1` CLEAN; `REV-5-1` folded into M2) |
| M2 | Cross-Platform `ide-core` & `axum` Loopback Server | `crates/ide-core/**` (core: `workspace_service`, `cpp_toolchain` w/ `w64devkit/bin` priority, Windows drive-letter `diagnostics_parser`, `runner_service` w/ `.exe`, `pty_service` via `portable-pty 0.9.0`, `settings_service` w/ `%APPDATA%`/`$XDG_CONFIG_HOME`), `crates/app-server/**` (HTTP/WS, auth/Host/Origin, API router, minimal fallback HTML, `cli_args`, server `main.rs`, `browser_launcher.rs`), `tests/fixtures/*`, `Cargo.toml` wiring, `REV-5-1` fix in `crates/common/src/archive.rs` | M1 | DONE (69/69 tests pass, release `codenova` 7.4M, clippy/fmt 0; Win paths static-checked) |
| M3 | VSCode-like Workbench UI, `rust-embed` & Cross-Platform Launcher | `ui/**`, `crates/app-server/src/static_assets.rs` (`rust-embed 8.14`), `crates/app-server/src/browser_launcher.rs` (Win Edge/Chrome/Brave `--app=` + `cmd start`; Linux Chrome/Chromium/Brave/Edge `--app=` + `xdg-open`), `packaging/icons/{codenova.svg,codenova.ico}`, `templates/cpp-hello/*` | M2 (UI/icons/templates disjoint) | DONE (20 JS, 5 CSS, 6-frame ICO, `rust-embed` live in `codenova` 9.1M) |
| M4 | Deep C++ Workflows: `clangd` LSP, GDB/MI2 & Templates | Install `clangd-18` (7 apt pkgs) for live testing; `crates/ide-core/src/{cpp_symbols,clangd_client,gdb_session}.rs`; API routes & UI updates (`ui/js/{editor,build,problems,palette,debug,lsp,settings,explorer,app}.js`, `ui/styles/*`); `templates/{cpp-multifile,cpp-algo}/*` | M3 | DONE (80/80 tests pass incl. live `clangd-18` & `gdb`, clippy/fmt 0; Win paths static-checked) |
| M5 | Windows NSIS Setup (`w64devkit`), Linux `.run`/`.deb`, Docs & Win CI | `packaging/windows/{installer.nsi,hooks.nsh,build_win.sh}`, `.github/workflows/release.yml` (builds & smoke-tests real Windows installer on `windows-latest` + Linux `.run`/`.deb`), `crates/{setup-installer,uninstaller,packer}/**`, `packaging/{codenova.desktop.in,deb/control.in}`, `scripts/package.sh`, `docs/{ARCHITECTURE.md,USER_GUIDE.md}`, `README.md`, `dist/*` (gitignored), cross-compile Windows `codenova.exe` + `CodeNova-1.0.0-win-x64-setup.exe` locally if toolchain works! | M4 | DONE (Win `.exe` 71.6MB `NSIS-3 Unicode`+`w64devkit`+`+crt-static` 0 warn, Linux `.run` 4.7MB, `.deb` 2.4MB, 92/92 tests) |
| E2E | E2E Testing Track (Opaque-Box, Parallel) | `TEST_INFRA.md`, `TEST_READY.md`, `tests/e2e/{conftest.py,ws_client.py,run_e2e.sh,test_tier1_features.py,test_tier2_boundaries.py,test_tier3_combinations.py,test_tier4_scenarios.py}` (≥75 T1 + ≥75 T2 + ≥15 T3 + ≥7 T4 = ≥172 Linux tests against `.run` + `test_windows_smoke.py` for Windows NSIS `windows-latest` CI!) | none (contracts in PROJECT.md) | DONE (`TEST_READY.md` published; **205/205 Linux passed**, 9 Win collected) |
| M6 | Final Milestone: E2E Tiers 1–4 + Tier 5 Hardening, Windows CI & Release | Phase 1: Pass 100% Tiers 1–4 sequentially on Linux host. Phase 2: Tier 5 white-box adversarial hardening (`tests/e2e/test_tier5_adversarial.py` + fixes). Phase 3: Repo hygiene, push source + `.github/workflows/release.yml`, trigger/verify Windows CI build if token allows, verify local `dist/` Windows + Linux deliverables & checksums, publish GitHub Release `v1.0.0` (with honest native-vs-CI-vs-Wine verification matrix!). | M5, E2E | DONE (`205/205` E2E, `m6_auditor_1` `CLEAN`, `saveTab` race fixed + `5/5` `t4_03` + `7/7` T4 + `94/94` Rust; `dist/` ready locally; git push/Win CI pending user/Sentinel) |

*Parallelism plan*: Dispatch **M1** and **E2E** concurrently right away! M2 starts after M1 passes gate, M3 after M2, M4 after M3, M5 after M4, M6 after both M5 and E2E (`TEST_READY.md`) are done.

---

## Interface Contracts

### 1. CLI Contract (`codenova`)
- `codenova` — open default/recent workspace or Welcome view
- `codenova <dir>` — open folder as workspace
- `codenova <file>` — open parent folder (or current workspace) and open `<file>`
- `codenova --version` — print `CodeNova 1.0.0` and exit `0`
- `codenova --help` — print usage and exit `0`
- `codenova --doctor` — print toolchain detection report (text or `--json`) and exit `0`
- `codenova --no-browser` — run HTTP/WS server without opening GUI window
- `codenova --no-auto-exit` — disable browser-heartbeat auto-shutdown (for headless/E2E)
- `codenova --port <N>` — TCP port on `127.0.0.1` (`0` = ephemeral OS-assigned)
- `codenova --ready-file <path>` — atomically write `{"url":"http://127.0.0.1:<port>/?token=<tok>","baseUrl":"http://127.0.0.1:<port>","port":<port>,"pid":<pid>,"token":"<tok>","version":"1.0.0"}` once listening
- `codenova --workspace <dir>` — initial workspace directory
- `codenova --config-dir <dir>` — override `~/.config/codenova` (E2E isolation)

### 2. HTTP REST API Contract (`http://127.0.0.1:<port>`)
- Auth: `HttpOnly; SameSite=Strict` cookie (`codenova_session`) obtained via `GET /api/auth/session?token=<tok>` (302 → `/`), OR header `X-CodeNova-Token: <tok>`. Also visiting `GET /?token=<tok>` sets the cookie and redirects (302) to `/` so tokens aren't stuck in URL bar! Unauthorized → `401`. Bad `Host` or `Origin` → `403`.
- Error JSON shape: `{"error": "<msg>", "code": "<SHORT_CODE>"}` with appropriate HTTP status (`400`, `401`, `403`, `404`, `409`, `500`).
- Endpoints:
  - `GET /api/health` (unauthenticated, minimal): `{"version":"1.0.0","pid":<int>,"authRequired":true}`
  - `GET /api/auth/session?token=<tok>`: constant-time verify, sets cookie, redirects to `/` (`403` on bad token)
  - `GET /api/doctor`: `{"compilers":[{"name","path","version","smokeTestOk"}],"tools":{"clangd","gdb","clangFormat","clangTidy","cppcheck","cmake","make","ninja"},"browsers":[...],"status":"ok"|"missing_compiler"}`
  - `GET /api/workspace`: `{"workspace":"<abs>","name":"<base>","recent":[...],"hasConfig":<bool>}`
  - `POST /api/workspace/open` `{"path":"<abs>"}` → `{"workspace","tree","config"}`
  - `POST /api/workspace/new-cpp` `{"parentDir":"<abs>","name":"<str>","template":"hello"|"multifile"|"algo"}` → `{"workspace","files":[...]}`
  - `GET /api/fs/tree?path=.&depth=2` → `{"name","path","type":"dir"|"file","size","mtime","children":[...]}`
  - `GET /api/fs/read?path=<rel>` → `{"path","content","encoding":"utf-8","size","mtime","language"}`
  - `PUT /api/fs/write` `{"path","content","expectedMtime"?}` → `{"ok":true,"mtime","size"}` (`409` on mtime conflict)
  - `POST /api/fs/create` `{"path","type":"file"|"dir","content"?}` → `{"ok":true,"path"}`
  - `POST /api/fs/rename` `{"from","to"}` → `{"ok":true,"path"}`
  - `DELETE /api/fs/delete?path=<rel>` → `{"ok":true}`
  - `GET /api/fs/search?q=<str>&caseSensitive=0|1&regex=0|1&maxResults=200` → `{"matches":[{"path","line","col","preview"}]}`
  - `GET /api/cpp/config` / `PUT /api/cpp/config` → reads/writes `<ws>/codenova.json`
  - `POST /api/cpp/build` `{"activeFile"?}` → `{"jobId","command","success","exitCode","durationMs","stdout","stderr","binaryPath","diagnostics":[{"file","line","col","endCol"?,"severity","message","code"?}]}`
  - `POST /api/cpp/run` `{"binaryPath"?,"args"?:[...],"stdin"?,"timeoutMs"?,"sync"?:bool}` → `{"jobId", ("exitCode","stdout","stderr","durationMs","timedOut" if sync)}`
  - `POST /api/cpp/stop` `{"jobId"?}` → `{"ok":true,"stopped":<int>}`
  - `POST /api/cpp/format` `{"path"?,"content"}` → `{"formatted","available":<bool>,"message"?}`
  - `GET /api/cpp/symbols?path=<rel>` → `{"symbols":[{"name","kind","line","col","scope"?}]}`
  - `POST /api/cpp/lint` `{"path"?}` → `{"available":<bool>,"tool","diagnostics":[...]}`
  - `GET /api/lsp/status` → `{"available":<bool>,"running":<bool>,"binary"?,"version"?,"root"?}`
  - `POST /api/lsp/completion` `{"path","line","col","content"?}` → `{"source":"clangd"|"symbols","items":[{"label","kind","detail"?,"insertText"?}]}` (0-based or clearly documented 1-based — standardize **1-based `line` & `col`** in REST API matching editor UI!)
  - `POST /api/lsp/hover` `{"path","line","col","content"?}` → `{"available":<bool>,"source","contents"?}`
  - `POST /api/lsp/definition` `{"path","line","col","content"?}` → `{"available":<bool>,"locations":[{"path","line","col"}]}`
  - `POST /api/lsp/diagnostics` `{"path","content"}` → `{"source":"clangd"|"none","diagnostics":[{"file","line","col","severity","message"}]}`
  - `GET /api/settings` / `PUT /api/settings` → reads/writes `<config-dir>/settings.json`
  - `POST /api/debug/start` `{"binaryPath"?,"sourceFile"?,"breakpoints"?:[{"file","line"}],"args"?:[...],"stdin"?}` → `{"sessionId","status"}`
  - `POST /api/debug/breakpoint` `{"file","line","enabled":<bool>}` → `{"breakpoints":[...]}`
  - `POST /api/debug/control` `{"action":"continue"|"next"|"step"|"finish"|"pause"|"stop"}` → `{"ok":true,"status"}`
  - `GET /api/debug/state` → `{"status":"idle"|"running"|"stopped","frame"?,"stack":[...],"locals":[...],"breakpoints":[...]}`
  - `POST /api/debug/eval` `{"expr":"<str>"}` → `{"value","type"?,"error"?}`

### 3. WebSocket Contracts (`ws://127.0.0.1:<port>`)
- Auth via cookie or `?token=<tok>` (constant-time) + strict `Host`/`Origin` check.
- `/ws/events`: JSON messages:
  - Client→Server: `{"type":"ping"}`, `{"type":"run_stdin","jobId","data"}`
  - Server→Client: `{"type":"pong"}`, `{"type":"build_out"|"build_err"|"run_out"|"run_err","jobId","data"}`, `{"type":"build_done","jobId","success","exitCode","diagnostics":[...]}`, `{"type":"run_exit","jobId","exitCode","durationMs","timedOut"}`, `{"type":"lsp_diagnostics","path","diagnostics":[...]}`, `{"type":"debug_event","event":"stopped"|"running"|"exited"|"output",...}`
- `/ws/terminal?id=<n>`: JSON messages:
  - Client→Server: `{"type":"data","data":"..."}`, `{"type":"resize","cols":<int>,"rows":<int>}`
  - Server→Client: `{"type":"data","data":"..."}`, `{"type":"exit","code":<int>}`

### 4. Self-Extractor Binary Trailer Format (64 bytes at EOF)
`[Rust ELF installer stub][payload.tar.gz][payload_size: uint64 LE (8B)][sha256: raw bytes (32B)][version: ASCII NUL-padded (16B)][magic: "CNVAINS1" (8B)]`
- SHA-256 covers payload bytes `[stub_end, stub_end + payload_size)`.
- Must verify magic, bounds (`payload_size > 0 && stub_end >= 0`), and SHA-256 **before** creating any file or directory.

### 5. Installer CLI & Exit Codes (`codenova-1.0.0-linux-x86_64-setup.run`)
- Flags: `--silent` / `--yes`, `--cli`, `--gui`, `--prefix <dir>` (default `$HOME/.local/share/codenova`), `--no-desktop`, `--no-bin-link`, `--no-launch`, `--install-deps`, `--verify`, `--extract-only <dir>`, `--dry-run`, `--uninstall`, `--purge-config`, `--version`, `--help`.
- Exit codes: `0` success, `1` generic error/missing target, `2` invalid CLI args, `3` integrity/SHA-256 failure, `4` permission/disk/extraction error, `5` cancelled by user.

### 6. `codenova.json` Workspace Config Schema
```json
{
  "version": 1,
  "language": "cpp",
  "compiler": "auto",
  "std": "c++20",
  "flags": ["-Wall", "-Wextra", "-g"],
  "includeDirs": ["include"],
  "sources": ["auto"],
  "links": [],
  "output": ".codenova/build/app.exe",
  "args": [],
  "cwd": "."
}
```
*(On Linux/Unix, default `output` is `.codenova/build/app`; on Windows, `.codenova/build/app.exe`.)*

### 7. `manifest.json` Install Manifest Schema (`<prefix>/share/codenova/manifest.json`)
```json
{
  "app": "codenova",
  "version": "1.0.0",
  "prefix": "/home/user/.local/share/codenova",
  "installedAt": "2026-12-24T00:00:00Z",
  "files": [{"path": "bin/codenova", "sha256": "...", "mode": "0755"}],
  "symlinks": ["/home/user/.local/bin/codenova"],
  "desktopFiles": ["/home/user/.local/share/applications/codenova.desktop"],
  "toolchainDetected": {"g++": "13.3.0", "clangd": "18.1.3", "gdb": "15.1", "chrome": "158.0.8127.36"}
}
```

### 8. Common Rust Crate Interfaces (`crates/common` — M1, Windows-First Cross-Platform)
- `version`: `CODENOVA_NAME`, `CODENOVA_VERSION` (`"1.0.0"`), `CODENOVA_MAGIC` (`b"CNVAINS1"`), `TRAILER_SIZE` (`64`)
- `crypto`: `sha256_bytes(&[u8]) -> [u8; 32]`, `sha256_hex(&[u8]) -> String`, `sha256_file(&Path) -> Result<[u8; 32]>`, `random_token_hex(usize) -> Result<String>` (`getrandom`, cross-platform!), `constant_time_eq(&[u8], &[u8]) -> bool`
- `fs_safe`: `resolve_contained_path(root: &Path, rel: &str) -> Result<PathBuf>` (handles `\\?\` verbatim prefixes, `/` & `\`, drive-letter/UNC/ADS escapes, case-insensitive drive/root on `#[cfg(windows)]`, blocks `..`, NUL, symlink escapes; allows non-existent leaf inside valid parent), `atomic_write_file(path: &Path, bytes: &[u8], mode: Option<u32>) -> Result<()>` (mode gated `#[cfg(unix)]`), `is_probably_binary(&[u8]) -> bool`, `ensure_dir(&Path) -> Result<()>`
- `process`: `ProcessOptions`, `ProcessOutput`, `run_command(argv: &[String], opts: &ProcessOptions) -> Result<ProcessOutput>` (NO shell; Unix `process_group(0)` + `killpg`; Windows `CREATE_NEW_PROCESS_GROUP` + Job Object `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` / `TerminateJobObject` + `taskkill /T /F /PID` fallback), `kill_process_group(pgid: i32, signal: i32)`
- `archive`: `create_tar_gz(src_dir: &Path, out_path: &Path) -> Result<u64>`, `extract_tar_gz_reader<R: Read>(reader: R, dst_dir: &Path, max_total_bytes: u64) -> Result<Vec<ExtractedFile>>` (rejects absolute paths, Windows drive/backslash traversal, `..`, symlink/hardlink escapes, devices/FIFOs, decompression bombs!)
- `trailer`: `InstallerTrailer`, `read_and_verify_trailer(path: &Path) -> Result<(InstallerTrailer, u64)>`, `write_installer_bundle(stub: &Path, payload: &Path, version: &str, out: &Path) -> Result<InstallerTrailer>`
- `schemas`: `CppProjectConfig` (w/ OS-aware `default_cpp_output_path()`), `InstallManifest`, `ManifestFile`, `Settings`, `ToolInfo`, `CompilerInfo` (including optional `w64devkit` metadata fields)

---

## Code Layout

> `.agents/teamwork/` holds **metadata only** — never source code, tests, data files, or build outputs.

```text
/home/antigravity/vq-vl/test-a01/
├── .gitignore
├── Cargo.toml
├── Cargo.lock
├── rustfmt.toml
├── README.md
├── PROJECT.md
├── TEST_INFRA.md                     # E2E Testing Track
├── TEST_READY.md                     # E2E Testing Track completion signal
├── .github/workflows/release.yml     # M5 (PRIMARY: windows-latest NSIS + w64devkit; Linux .run/.deb)
├── crates/
│   ├── common/                       # M1 (Windows-first cross-platform)
│   ├── ide-core/                     # M2 (+ cpp_symbols, clangd_client, gdb_session in M4)
│   ├── app-server/                   # M2 (+ rust-embed & Win/Linux browser_launcher in M3)
│   ├── setup-installer/              # M5 (Linux self-extractor companion)
│   ├── uninstaller/                  # M5 (Linux uninstaller companion)
│   └── packer/                       # M5 (Linux trailer packer)
├── ui/                               # M3/M4 (pure offline HTML5/CSS3/ES6 JS)
│   ├── index.html
│   ├── styles/ {tokens,workbench,editor,panels,modals}.css
│   └── js/ {app,api,state,editor,highlight_cpp,highlight_other,explorer,search,tabs,terminal,build,problems,palette,settings,debug,lsp,shortcuts,icons,resizer,utils}.js
├── templates/
│   ├── cpp-hello/                    # M3
│   ├── cpp-multifile/                # M4
│   └── cpp-algo/                     # M4
├── packaging/
│   ├── codenova.desktop.in           # M5
│   ├── deb/control.in                # M5
│   ├── icons/ {codenova.svg, codenova.ico}  # M3
│   └── windows/ {installer.nsi, hooks.nsh, build_win.sh}  # M5 (PRIMARY NSIS + w64devkit v2.12.1)
├── scripts/
│   ├── build.sh                      # cargo build --release
│   └── package.sh                    # builds dist/CodeNova-1.0.0-win-x64-setup.exe (if cross tools), .run, .deb, SHA256SUMS.txt
├── tests/
│   ├── fixtures/                     # M2 C++ fixtures
│   └── e2e/                          # E2E Testing Track (+ test_windows_smoke.py + M6 Tier 5)
├── docs/ {ARCHITECTURE.md, USER_GUIDE.md}  # M5
├── target/                           # Gitignored Cargo build dir
└── dist/                             # Gitignored deliverables (Win .exe, Linux .run/.deb, SHA256SUMS.txt)
```

---

## Build, Test & Package Commands

- Build (Linux host): `./scripts/build.sh` (`cargo build --release --workspace`)
- Unit & Rust integration tests: `cargo test --workspace`
- Lint: `cargo clippy --workspace --all-targets`
- Windows packaging (native CI on `windows-latest` or Linux cross-compile): `./packaging/windows/build_win.sh` → `dist/CodeNova-1.0.0-win-x64-setup.exe`
- Linux packaging: `./scripts/package.sh` → `dist/codenova-1.0.0-linux-x86_64-setup.run`, `dist/codenova_1.0.0_amd64.deb`, `dist/SHA256SUMS.txt`
- E2E tests (Linux companion): `./tests/e2e/run_e2e.sh`
- E2E smoke test (Windows primary, run on `windows-latest` CI / Windows): `./tests/e2e/run_e2e.sh --tier windows` (or `pytest tests/e2e/test_windows_smoke.py`)
