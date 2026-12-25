# CodeNova

**CodeNova** is a lightweight, offline-first, **Windows-first cross-platform C++ IDE** written in **Rust** with a VSCode-inspired workbench UI (zero Electron, zero Node.js/npm runtime, zero CDN dependencies).

> **Tiếng Việt (Hướng dẫn nhanh)**: **CodeNova** là trình soạn thảo / IDE C++ viết bằng **Rust**, ưu tiên **Windows** (`CodeNova-1.0.0-win-x64-setup.exe`). File cài đặt Windows đi kèm sẵn bộ công cụ **w64devkit v2.12.1** (`g++`, `gdb`, `cmake`, `ninja`, `make`, `bash`) để bạn cài xong là viết, biên dịch và chạy C++ offline ngay — không cần quyền Admin, không cần Internet. Linux (`.run` / `.deb`) được duy trì song song để kiểm thử tự động và làm việc trên Ubuntu.

---

## Windows Primary Setup (`CodeNova-1.0.0-win-x64-setup.exe`)

- **Installer**: NSIS per-user setup (`%LOCALAPPDATA%\Programs\CodeNova`, no Administrator rights required)
- **Bundled offline toolchain**: [`skeeto/w64devkit` v2.12.1](https://github.com/skeeto/w64devkit/releases/tag/v2.12.1) (`w64devkit-x64-2.12.1.7z.exe`, 66.3 MiB, SHA-256 `4b83a2d99084cd47a63d7845cfcf6cb21423a2b941ef59f7b17d152d82e3333a`) + `COPYING.MinGW-w64-runtime.txt`
- **Desktop window**: launches built-in **Microsoft Edge**, Chrome, or Brave in `--app=` mode (zero WebView2 download)
- **Static CRT**: release builds target `x86_64-pc-windows-msvc` with `-C target-feature=+crt-static` (no `VCRUNTIME140.dll` redistributable required)
- **Silent install / uninstall**:
  ```powershell
  .\CodeNova-1.0.0-win-x64-setup.exe /S /D=C:\CodeNova
  C:\CodeNova\Uninstall.exe /S _?=C:\CodeNova
  ```

## Linux Companion Setup (`.run` / `.deb`)

- **Self-extracting `.run`**: Rust ELF stub + `tar.gz` + 64-byte SHA-256 EOF trailer (`CNVAINS1`)
  ```bash
  chmod +x codenova-1.0.0-linux-x86_64-setup.run
  ./codenova-1.0.0-linux-x86_64-setup.run --verify
  ./codenova-1.0.0-linux-x86_64-setup.run
  ```
- **Debian / Ubuntu `.deb`**:
  ```bash
  sudo apt install ./codenova_1.0.0_amd64.deb
  ```

---

## Features (F1–F15)

| ID | Feature | Summary |
|---|---|---|
| F1 | Workbench Layout & Themes | Activity Bar, collapsible Sidebar, Tab Bar, Breadcrumbs, Editor, resizable Bottom Panel, Status Bar, Dark+ & Light+ themes, original SVG/ICO icons |
| F2 | File Explorer & Workspace CRUD | Tree view, open folder, create/rename/delete/refresh with canonical Windows `\\?\`-safe and POSIX path confinement |
| F3 | Multi-Tab Overlay Code Editor | Dirty tracking, reopen closed tab, undo/redo, line numbers, bracket match/auto-pairs, UTF-8 + Vietnamese IME composition, minimap toggle |
| F4 | Find, Replace, Go-to-Line & Search | In-file Find/Replace (case/regex), Go-to-Line, workspace-wide search with jump-to-location |
| F5 | Command Palette & Quick Open | `Ctrl+Shift+P` searchable commands, `Ctrl+P` fuzzy quick open, Keyboard Shortcuts modal |
| F6 | Integrated PTY Terminal | `portable-pty 0.9.0` (ConPTY `w64devkit bash`/`powershell`/`cmd` on Windows; POSIX PTY on Linux) over `/ws/terminal` |
| F7 | Settings & Persistence | `%APPDATA%\CodeNova\settings.json` / `~/.config/codenova/settings.json` |
| F8 | Multi-Language Syntax Highlighting | Deep C++20/23 highlighter + C, Python, JSON, Markdown, Make/CMake, Shell, HTML/CSS/JS |
| F9 | Toolchain Doctor & Templates | Detects bundled `w64devkit/bin` first, runs compile+run sanity check, `codenova.json`, starter templates (`cpp-hello`, `cpp-multifile`, `cpp-algo`) |
| F10 | C++ Build, Run, Stdin/Args & Stop | Argv-only builds/runs (no shell), `.exe` suffix on Windows, live Output streaming, process-tree termination (Job Object / `killpg`) |
| F11 | Diagnostics, Problems & Format | GCC/Clang parser (Windows `C:\...` + POSIX paths), Problems panel, gutter icons, `clang-format`, symbol outline |
| F12 | `clangd` LSP Intelligence | Stdio JSON-RPC (`compile_flags.txt` auto-gen): live diagnostics, autocomplete, hover, go-to-definition (`F12`), graceful fallback |
| F13 | GDB/MI2 Debugger | `gdb --interpreter=mi2` breakpoints, stepping, call stack, locals, expression evaluation |
| F14 | Setup Installers | Primary Windows NSIS + offline `w64devkit` v2.12.1; companion Linux `.run` + `.deb` + `SHA256SUMS.txt` |
| F15 | CLI Launcher & Loopback Security | `--version`, `--help`, `--doctor`, `--json`, `--no-browser`, `--no-auto-exit`, `--port`, `--ready-file`, `--workspace`, `--config-dir` |

---

## Keyboard Shortcuts

| Shortcut | Action |
|---|---|
| `Ctrl+Shift+P` / `Ctrl+P` | Command Palette / Quick Open |
| `Ctrl+S` / `Ctrl+W` / `Ctrl+Shift+T` | Save / Close Tab / Reopen Closed Tab |
| `Ctrl+B` / `Ctrl+J` / `` Ctrl+` `` | Toggle Sidebar / Bottom Panel / Terminal |
| `Ctrl+F` / `Ctrl+H` / `Ctrl+G` | Find / Replace / Go to Line |
| `Ctrl+Shift+O` / `Ctrl+Space` | Symbol Outline / Code Completion |
| `Ctrl+/` / `Alt+Up\|Down` / `Shift+Alt+Down` | Comment / Move Line / Duplicate Line |
| `Shift+Alt+F` | Format Document (`clang-format`) |
| `Ctrl+Shift+B` / `F5` / `Ctrl+F5` / `Shift+F5` | Build / Build & Run / Run / Stop |
| `F12` / `Ctrl+,` / `Escape` | Go to Definition / Settings / Close Modal |

---

## Security Model

- Binds strictly to `127.0.0.1` (default ephemeral port `--port 0`).
- 256-bit CSPRNG launch token exchanged into an `HttpOnly; SameSite=Strict` cookie (or `X-CodeNova-Token` header) with constant-time comparison.
- Strict `Host` and `Origin` checks on mutating HTTP requests and WebSocket upgrades (`401`/`403`).
- Canonical path confinement (`crates/common/src/fs_safe.rs`) strips `\\?\` verbatim prefixes and rejects `..`, NUL, drive/UNC/ADS, reserved DOS names, and symlink escapes.
- Compilers, formatters, LSP, debugger, and browser fallback run via argv arrays — never through a command shell.

---

## Build from Source

```bash
# Linux native build, test & lint
./scripts/build.sh
cargo test --workspace
cargo clippy --workspace --all-targets

# Windows NSIS installer cross-compile from Linux (dry-run checks prerequisites)
./packaging/windows/build_win.sh --dry-run
./packaging/windows/build_win.sh --target msvc   # preferred: cargo-xwin + +crt-static
./packaging/windows/build_win.sh --target gnu    # fallback: mingw-w64

# Linux companion packages (.run, .deb, and SHA256SUMS.txt)
./scripts/package.sh
```

CI builds & native Windows smoke tests run via [`.github/workflows/release.yml`](.github/workflows/release.yml) on `windows-latest` and `ubuntu-24.04`.

---

## Honest Verification Scope Matrix

This repository tracks verification honestly by execution environment (no fabricated results):

| Environment | Scope | Status |
|---|---|---|
| **Linux native host (`ubuntu-24.04`)** | Cargo workspace build (`rust-embed` UI), `clangd-18`, `gdb` MI2, `fmt`/`clippy`, unit/integration tests, Linux `.run`/`.deb` packaging & opaque-box E2E suite (Tiers 1–4) | **Verified** — `94/94` Rust workspace tests passing, `205/205` E2E tests passing on `.run` (plus `5/5` `test_t4_03` and `7/7` Tier 4 re-verification after `saveTab()` fix) |
| **Linux→Windows cross-compile (static checks)** | `x86_64-pc-windows-msvc` (`+crt-static`) `codenova.exe` + NSIS `CodeNova-1.0.0-win-x64-setup.exe` bundling `w64devkit` v2.12.1 + `COPYING.MinGW-w64-runtime.txt` | **Built & statically verified** (`file`, `llvm-readobj --coff-imports` with zero `VCRUNTIME140`/`MSVCP140` imports, `7z`/SHA-256, NSIS CRC); **runtime not executed on Linux** |
| **GitHub Actions `windows-latest` CI** | Native `x86_64-pc-windows-msvc` (`+crt-static`), NSIS packaging (`w64devkit` v2.12.1), install → `--version` → `--doctor` → C++20 build/run → `test_windows_smoke.py` → uninstall | Workflow authored in `.github/workflows/release.yml`; **not yet executed on GitHub Actions** |
| **Wine (`wine64` on Ubuntu 24.04)** | Windows executable emulation | **Not executed** (Ubuntu 24.04 `wine64` lacks `wine32:i386` needed for `x86-unicode` NSIS installers, and cannot test ConPTY or Edge `--app=`) |
| **Physical Windows 10/11 hardware** | GUI wizard UX, Defender/SmartScreen, real Edge `--app=`, ConPTY interactive use | **Not tested** in this Linux sandbox environment |

---

## Documentation

- [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) — workspace crates, security model, PTY/LSP/debugger design, and installer formats
- [`docs/USER_GUIDE.md`](docs/USER_GUIDE.md) — installation, first C++ program, templates, CLI options, shortcuts, and uninstall
- [`PROJECT.md`](PROJECT.md) — full feature inventory, API/WS contracts, and milestone tracker

## Third-Party Redistribution Notice

The Windows setup installer bundles [`skeeto/w64devkit`](https://github.com/skeeto/w64devkit) v2.12.1 and includes its `COPYING.MinGW-w64-runtime.txt` license notice (which covers MinGW-w64 runtime and `winpthreads`).