# CodeNova User Guide

This guide covers installing, running, and developing C++ projects with **CodeNova**.

---

## 1. Installation

### Windows (Primary — Offline Toolchain Included)
1. Download `CodeNova-1.0.0-win-x64-setup.exe` (and optional `.sha256` checksum).
2. Run the setup wizard. No administrator privileges or internet access are required:
   - Default install directory: `%LOCALAPPDATA%\Programs\CodeNova`
   - Includes offline **w64devkit v2.12.1** (`g++`, `gcc`, `gdb`, `cmake`, `ninja`, `make`, `bash`) and `COPYING.MinGW-w64-runtime.txt`
   - Creates Start Menu and Desktop shortcuts and registers an entry in **Installed apps / Add or Remove Programs** (per-user `HKCU`)
3. Optionally check **Launch CodeNova** on the Finish page.

**Silent install / automation (Windows):**
```powershell
# /D= MUST be the final parameter and unquoted even when the path contains spaces.
.\CodeNova-1.0.0-win-x64-setup.exe /S /D=C:\Tools\CodeNova
```
> Note: `w64devkit`'s bundled 7-Zip SFX (`SFXWin`) may display a brief extraction progress dialog during `/S` silent installs.

### Linux (Companion)
- **Self-extracting `.run` installer**:
  ```bash
  chmod +x codenova-1.0.0-linux-x86_64-setup.run
  ./codenova-1.0.0-linux-x86_64-setup.run --verify
  ./codenova-1.0.0-linux-x86_64-setup.run
  ```
  Silent install:
  ```bash
  ./codenova-1.0.0-linux-x86_64-setup.run --silent --prefix "$HOME/.local/share/codenova"
  ```
- **Debian / Ubuntu `.deb`**:
  ```bash
  sudo apt install ./codenova_1.0.0_amd64.deb
  ```
  Recommended Linux packages for full C++ tooling: `g++`, `gdb`, `clangd`, `clang-format`, `cmake`, `ninja-build`, and Chromium/Chrome.

---

## 2. Your First C++ Program

1. Launch **CodeNova** from the Start Menu / Desktop shortcut (or run `codenova` in a terminal).
2. Open the Command Palette (`Ctrl+Shift+P`) or Welcome screen and choose **New C++ Project**.
3. Pick a parent folder, project name, and template:
   - **`hello`** (`templates/cpp-hello`) — single-file C++20 starter (`main.cpp`, `codenova.json`).
   - **`multifile`** (`templates/cpp-multifile`) — multi-file project with `include/greeter.hpp`, `src/greeter.cpp`, `src/main.cpp`, `CMakeLists.txt`, and `codenova.json`.
   - **`algo`** (`templates/cpp-algo`) — competitive programming / algorithm starter (`main.cpp`, `sample_input.txt`, `codenova.json`).
4. Press **`F5`** to build and run, or **`Ctrl+Shift+B`** to build only.

You can also open any folder containing a `.cpp` file directly without creating `codenova.json` first:
```bash
codenova path/to/project
codenova path/to/main.cpp
```

---

## 3. Project Configuration (`codenova.json`)

Place a `codenova.json` file at the workspace root to customize builds:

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
- `"compiler": "auto"` prefers bundled `w64devkit/bin/g++.exe` on Windows, then checks `PATH`.
- On Linux/Unix, default `"output"` is `.codenova/build/app`.
- `"sources": ["auto"]` automatically gathers C++ source files (or builds the active `.cpp` file in single-file workflows).

---

## 4. Building, Running, Stdin & Arguments

- **Build**: `Ctrl+Shift+B` (or toolbar **Build** button) — invokes the compiler directly via argv (no shell) and streams output to the **Output** panel.
- **Build & Run**: `F5` — compiles and runs the executable.
- **Run Without Rebuilding**: `Ctrl+F5`.
- **Stop**: `Shift+F5` — terminates the entire process tree (Job Object / `taskkill` on Windows, `killpg` on Unix).
- **Program Arguments & Stdin**: enter command-line arguments and stdin input in the **Run I/O** panel before running.

---

## 5. Diagnostics, Problems Panel & Formatting

- Compiler errors and warnings (`file:line:col: error|warning|note`, including Windows `C:\...` paths) are parsed into the **Problems** tab, Status Bar error/warning counts, editor gutter markers, and inline underlines. Click any entry to jump directly to its line and column.
- **Format Document**: `Shift+Alt+F` runs `clang-format` when available.
- **Symbol Outline**: `Ctrl+Shift+O` jumps to functions, classes, and symbols in the active file.

---

## 6. `clangd` LSP Intelligence

When `clangd` is installed (or available on `PATH`), CodeNova automatically uses it over stdio JSON-RPC (generating `compile_flags.txt` when no `compile_commands.json` is present) for:
- Live diagnostics
- Autocomplete (`Ctrl+Space`)
- Hover documentation
- Go to Definition (`F12`)

If `clangd` is not installed, CodeNova falls back cleanly to built-in symbol outline/completion and GCC/Clang build diagnostics.

---

## 7. GDB Debugger

The Debug view integrates with `gdb --interpreter=mi2` (bundled `gdb.exe` inside `w64devkit` on Windows, `gdb` on Linux):
- Toggle breakpoints in the editor gutter
- Start Debug, Continue, Step Over, Step Into, Finish, and Stop
- Inspect Call Stack and Local Variables
- Evaluate expressions in the Debug Console

---

## 8. Integrated Terminal

Press `` Ctrl+` `` (or click the **Terminal** tab in the bottom panel) to open an interactive PTY terminal:
- **Windows (ConPTY)**: uses bundled `w64devkit\bin\bash.exe` first, then `powershell.exe`, then `cmd.exe`.
- **Linux (POSIX PTY)**: uses `$SHELL`, `/bin/bash`, or `/bin/sh`.
- Supports ANSI colors, resizing, `Ctrl+C`, and multiple shell sessions.

---

## 9. Settings & Persistence

Open Settings with **`Ctrl+,`** (or via the Command Palette). Settings are persisted automatically to:
- **Windows**: `%APPDATA%\CodeNova\settings.json` (fallback `%LOCALAPPDATA%\CodeNova\settings.json`)
- **Linux**: `$XDG_CONFIG_HOME/codenova/settings.json` (fallback `~/.config/codenova/settings.json`)

Use `--config-dir <dir>` to isolate settings for separate profiles or automated tests. Configurable options include theme (`Dark+` / `Light+`), font size, tab size, word wrap, minimap, auto-save, compiler, C++ standard, flags, and recent workspaces.

---

## 10. Command-Line Options (`codenova`)

```text
codenova [OPTIONS] [dir|file]

OPTIONS:
    --workspace <dir>     Initial workspace directory
    --config-dir <dir>    Override config directory (%APPDATA%\CodeNova / ~/.config/codenova)
    --port <N>            TCP port on 127.0.0.1 (0 = ephemeral OS-assigned)
    --ready-file <path>   Atomically write server readiness JSON once listening
    --no-browser          Run HTTP/WS server without opening a browser window
    --no-auto-exit        Disable idle browser-heartbeat auto-shutdown
    --doctor              Print C++ toolchain detection report and exit
    --json                Output --doctor report as JSON
    --version, -V         Print version and exit
    --help, -h            Print this help message and exit
```

Use `--` before a filename that begins with `-`.

---

## 11. Keyboard Shortcuts

| Shortcut | Action |
|---|---|
| `Ctrl+Shift+P` | Open Command Palette |
| `Ctrl+P` | Quick Open File |
| `Ctrl+S` | Save Active File |
| `Ctrl+W` | Close Active Tab |
| `Ctrl+Shift+T` | Reopen Closed Tab |
| `Ctrl+B` | Toggle Sidebar |
| `Ctrl+J` | Toggle Bottom Panel |
| `` Ctrl+` `` | Toggle / Focus Terminal |
| `Ctrl+F` / `Ctrl+H` | Find / Replace in File |
| `Ctrl+G` | Go to Line |
| `Ctrl+Shift+O` | Go to Symbol Outline |
| `Ctrl+Space` | Trigger Code Completion |
| `Ctrl+/` | Toggle Line Comment |
| `Alt+Up` / `Alt+Down` | Move Line Up / Down |
| `Shift+Alt+Down` | Duplicate Line |
| `Shift+Alt+F` | Format Document (`clang-format`) |
| `Ctrl+Shift+B` | Build C++ Project |
| `F5` | Build & Run |
| `Ctrl+F5` | Run Without Rebuilding |
| `Shift+F5` | Stop Running Process |
| `F12` | Go to Definition (`clangd`) |
| `Ctrl+,` | Open Settings |
| `Escape` | Close Modal / Popup |

---

## 12. Uninstalling

### Windows
- Open **Settings → Apps → Installed apps**, find **CodeNova**, and click **Uninstall**; or run `"%LOCALAPPDATA%\Programs\CodeNova\Uninstall.exe"`.
- Silent synchronous uninstall for scripts/CI:
  ```powershell
  C:\Tools\CodeNova\Uninstall.exe /S _?=C:\Tools\CodeNova
  ```
- User preferences in `%APPDATA%\CodeNova` are preserved by default.

### Linux
- For `.run` installs:
  ```bash
  ./codenova-1.0.0-linux-x86_64-setup.run --uninstall --prefix "$HOME/.local/share/codenova"
  ```
  (Add `--purge-config` to also remove configuration files.)
- For `.deb` installs:
  ```bash
  sudo apt remove codenova
  ```
