# CodeNova C++20 Hello World

A minimal single-file C++20 starter project ready to build, run, and debug offline in **CodeNova**.

## Files
- `main.cpp` — Entry point printing a greeting (accepts an optional name CLI argument) and summing a `std::vector<int>`.
- `codenova.json` — Build configuration (`c++20`, `-Wall -Wextra -g`). Compiled output defaults to `.codenova/build/app.exe` on Windows and `.codenova/build/app` on Linux.

## Build & Run
- In CodeNova: press `Ctrl+Shift+B` to build, `F5` to build and run, or `Ctrl+F5` to run.
- Command line:
  ```bash
  g++ -std=c++20 -Wall -Wextra -g main.cpp -o app
  ./app
  ```
