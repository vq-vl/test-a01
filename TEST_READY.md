# CodeNova E2E Test Suite Ready (`TEST_READY.md`)

**Status**: **PASS — 205 / 205 Linux opaque-box E2E tests passing (0 failed, 0 skipped)** against `dist/codenova-1.0.0-linux-x86_64-setup.run`, plus **94 / 94 Rust workspace tests passing** (`cargo fmt --all -- --check` and `cargo clippy --workspace --all-targets -- -D warnings` clean).

---

## Verified Suite Counts & Results

| Suite / Tier | Test File | Count | Result |
|---|---|---:|---|
| Tier 1 — Feature Happy Paths (F1–F15, 6 each) | `tests/e2e/test_tier1_features.py` | **90** | **90 passed, 0 failed, 0 skipped** |
| Tier 2 — Boundaries, Negative & Security (F1–F15, 6 each) | `tests/e2e/test_tier2_boundaries.py` | **90** | **90 passed, 0 failed, 0 skipped** |
| Tier 3 — Pairwise Cross-Feature Combinations | `tests/e2e/test_tier3_combinations.py` | **18** | **18 passed, 0 failed, 0 skipped** |
| Tier 4 — Realistic End-to-End Scenarios (incl. Xvfb `wish` GUI wizard & Chrome `--app=`) | `tests/e2e/test_tier4_scenarios.py` | **7** | **7 passed, 0 failed, 0 skipped** |
| **Linux Total (`--tier all`)** | **`./tests/e2e/run_e2e.sh --tier all`** | **205** | **205 passed, 0 failed, 0 skipped (`347.62s`)** |
| Windows Smoke (CI `windows-latest` target) | `tests/e2e/test_windows_smoke.py` | **9** | 9 collected on Linux (`--tier windows --collect-only -q`); **not executed on Windows/Wine** |

---

## Runner Commands (matching `PROJECT.md`)

```bash
# Full Linux companion opaque-box suite (205 tests)
./tests/e2e/run_e2e.sh --tier all --installer dist/codenova-1.0.0-linux-x86_64-setup.run

# Default Linux invocation
./tests/e2e/run_e2e.sh

# Individual tiers
./tests/e2e/run_e2e.sh --tier 1
./tests/e2e/run_e2e.sh --tier 2
./tests/e2e/run_e2e.sh --tier 3
./tests/e2e/run_e2e.sh --tier 4

# Windows smoke collection check on Linux (does not execute Windows .exe)
./tests/e2e/run_e2e.sh --tier windows --collect-only -q

# Windows smoke execution on native Windows runner (GitHub Actions windows-latest)
$env:CODENOVA_WIN_SETUP_EXE = "dist\CodeNova-1.0.0-win-x64-setup.exe"
python -m pytest tests/e2e/test_windows_smoke.py -m windows -v -o cache_dir=$env:TEMP\codenova_e2e_cache
```

---

## Final Verified Deliverables (`dist/`)

| File | Size (bytes) | SHA-256 (`dist/SHA256SUMS.txt`) |
|---|---:|---|
| `dist/CodeNova-1.0.0-win-x64-setup.exe` | `71654185` | `3bcfb2b5d5c34ca67571a3af7bb4d37410bd758a519f347e6d65e67550643a36` |
| `dist/codenova-1.0.0-linux-x86_64-setup.run` | `4666547` | `ccb53e1596c22199803d95dcfd161e90dd63ea6dd825e715e13c79df3917b51a` |
| `dist/codenova_1.0.0_amd64.deb` | `2452866` | `83b60d4550dc806ee940bac1b62f78f2cbc3b2a61def54cff32f1adc4757bb63` |

Checksum verification: `(cd dist && sha256sum -c SHA256SUMS.txt)` → `OK` on all 3 artifacts.

---

## Verification Scope Notes

- **Linux x86_64 (Ubuntu 24.04.5 host)**: Full 205-test opaque-box suite executed against freshly installed `dist/codenova-1.0.0-linux-x86_64-setup.run` (`m6_e2e_worker_1`: `205 passed in 347.62s`), using real `g++ 13.3.0`, `clang++ 18.1.3`, `clangd 18.1.3`, `gdb 15.1` (MI2), `clang-format 18.1.3`, `portable-pty` `/bin/bash`, Playwright Chromium, Tcl/Tk (`wish`) Xvfb GUI setup wizard, and Google Chrome `--app=` window under Xvfb. Following the `m6_auditor_1` (`CLEAN`) audit, `ui/js/tabs.js` (`saveTab()` coalescing fix) and `README.md`/`docs/ARCHITECTURE.md` prose were updated and both platforms rebuilt (`savePromise` verified embedded in both `codenova` and `codenova.exe`); post-polish checks re-ran `cargo test --workspace` (`94/94`), 7 Node `saveTab()` concurrency edge cases, `test_t4_03` (`5/5` consecutive passes), and `--tier 4` (`7/7` in `25.83s`). Tiers 1–3 (`198` tests) were not re-run after the `ui/js/tabs.js` edit.
- **Windows x86_64 (`CodeNova-1.0.0-win-x64-setup.exe`)**: Rebuilt from the exact same final source tree via `x86_64-pc-windows-msvc` + cached `xwin` sysroot + `lld-link` (`-C target-feature=+crt-static`, zero `VCRUNTIME140`/`MSVCP140` imports, PE32+ x86-64) and `MakeNSIS v3.09-4` (CRC `0x189A568A`) bundling verified offline `w64devkit v2.12.1` + `COPYING.MinGW-w64-runtime.txt`. **Not executed on Windows 10/11 hardware, GitHub Actions `windows-latest`, or Wine** on this Linux host; native Windows verification runs via `.github/workflows/release.yml` using `tests/e2e/test_windows_smoke.py`.
