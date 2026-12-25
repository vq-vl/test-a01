# CodeNova C++20 Multi-File Project

Starter multi-file C++20 workspace demonstrating header/source separation, namespaces, `include/` directories, and optional CMake support.

## Structure
- `include/greeter.hpp` — Public declarations in namespace `codenova_demo`.
- `src/greeter.cpp` — Implementation of `make_greeting` and `add_numbers`.
- `src/main.cpp` — Application entry point.
- `CMakeLists.txt` — Optional CMake 3.20+ build script.
- `codenova.json` — CodeNova build configuration (`includeDirs: ["include"]`, `sources: ["auto"]`).

## Build & Run
- In CodeNova: press `Ctrl+Shift+B` to build or `F5` to build and run.
  Compiled output defaults to `.codenova/build/app.exe` on Windows and `.codenova/build/app` on Linux.
- Command line:
  ```bash
  g++ -std=c++20 -Wall -Wextra -g -Iinclude src/main.cpp src/greeter.cpp -o app
  ./app
  ```
- Or with CMake:
  ```bash
  cmake -S . -B build
  cmake --build build
  ```
