# CodeNova C++20 Algorithms Starter

Competitive programming / graph algorithms C++20 starter featuring fast I/O, **Dijkstra shortest paths**, and **BFS hop distances**.

## Files
- `main.cpp` — Reads an undirected weighted graph (`n m start` followed by `m` lines of `u v w`) from standard input. When run with empty stdin, it executes a built-in 5-node demo graph so `F5` works immediately.
- `sample_input.txt` — Example 6-node graph input to paste into CodeNova's **Run I/O → Standard Input** box or redirect on the command line.
- `codenova.json` — Build configuration (`c++20`, `-Wall -Wextra -O2 -g`). Compiled output defaults to `.codenova/build/app.exe` on Windows and `.codenova/build/app` on Linux.

## Build & Run
- In CodeNova: press `Ctrl+Shift+B` to build or `F5` to build and run.
- Command line:
  ```bash
  g++ -std=c++20 -Wall -Wextra -O2 main.cpp -o app
  ./app < sample_input.txt
  ```
