#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/../.." && pwd)"

TIER="all"
TIER_SET=0
INSTALLER_EXPLICIT=0
INSTALLER_PATH="${CODENOVA_SETUP_RUN:-${REPO_ROOT}/dist/codenova-1.0.0-linux-x86_64-setup.run}"
COLLECT_ONLY=0
PYTEST_ARGS=()

usage() {
  cat >&2 <<'EOF'
Usage: tests/e2e/run_e2e.sh [options] [-- <extra pytest args>]

Options:
  --tier 1|2|3|4|all|windows   Select test tier to run (default: all; 'all' = Linux tiers 1-4)
  --installer <path>           Path to CodeNova installer (.run on Linux, .exe for --tier windows)
                               (default: dist/codenova-1.0.0-linux-x86_64-setup.run)
  --collect-only, --co         Collect tests without executing (allowed before installer exists)
  -k <expr>                    Forward pytest -k expression
  -m <expr>                    Forward pytest -m marker expression
  -x                           Stop on first failure
  -v, -vv                      Verbose output
  -q                           Quiet output
  -s                           Disable stdout/stderr capture
  --tb <style>                 Forward pytest --tb style
  --maxfail <N>                Forward pytest --maxfail limit
  --durations <N>              Forward pytest --durations
  --lf, --ff                   Forward pytest rerun flags
  -h, --help                   Show this help message and exit 0
EOF
}

require_arg() {
  local flag="$1"
  local remaining="$2"
  if [ "$remaining" -lt 2 ]; then
    echo "ERROR: Option ${flag} requires a value." >&2
    usage
    exit 2
  fi
}

canonicalize_path() {
  local raw="$1"
  if [ -z "$raw" ]; then
    return 0
  fi
  case "$(uname -s)" in
    MINGW*|MSYS*|CYGWIN*)
      if command -v cygpath >/dev/null 2>&1; then
        cygpath -m -- "$raw"
        return 0
      fi
      ;;
  esac
  if [ -e "$raw" ] && command -v realpath >/dev/null 2>&1; then
    realpath -- "$raw"
  elif command -v realpath >/dev/null 2>&1 && realpath -m -- "$raw" >/dev/null 2>&1; then
    realpath -m -- "$raw"
  else
    local dir base
    dir="$(dirname -- "$raw")"
    base="$(basename -- "$raw")"
    if [ -d "$dir" ]; then
      printf '%s/%s\n' "$(cd -- "$dir" && pwd -P)" "$base"
    elif [[ "$raw" = /* ]]; then
      printf '%s\n' "$raw"
    else
      printf '%s/%s\n' "$(pwd -P)" "$raw"
    fi
  fi
}

while [ "$#" -gt 0 ]; do
  case "$1" in
    --tier)
      require_arg "$1" "$#"
      if [ "$TIER_SET" -eq 1 ]; then
        echo "ERROR: Duplicate --tier option (already set to '${TIER}', got '$2')." >&2
        usage
        exit 2
      fi
      TIER="$2"
      TIER_SET=1
      shift 2
      ;;
    --tier=*)
      if [ "$TIER_SET" -eq 1 ]; then
        echo "ERROR: Duplicate --tier option (already set to '${TIER}', got '${1#*=}')." >&2
        usage
        exit 2
      fi
      TIER="${1#*=}"
      TIER_SET=1
      shift
      ;;
    --installer)
      require_arg "$1" "$#"
      INSTALLER_PATH="$2"
      INSTALLER_EXPLICIT=1
      shift 2
      ;;
    --installer=*)
      INSTALLER_PATH="${1#*=}"
      INSTALLER_EXPLICIT=1
      shift
      ;;
    --collect-only|--co)
      COLLECT_ONLY=1
      PYTEST_ARGS+=("$1")
      shift
      ;;
    -k|-m|--tb|--maxfail|--durations|-r)
      require_arg "$1" "$#"
      PYTEST_ARGS+=("$1" "$2")
      shift 2
      ;;
    -k=*|-m=*|--tb=*|--maxfail=*|--durations=*)
      PYTEST_ARGS+=("$1")
      shift
      ;;
    -x|-v|-vv|-q|-s|--lf|--ff|--showlocals)
      PYTEST_ARGS+=("$1")
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    --)
      shift
      for extra in "$@"; do
        if [ "$extra" = "--collect-only" ] || [ "$extra" = "--co" ]; then
          COLLECT_ONLY=1
        fi
        PYTEST_ARGS+=("$extra")
      done
      break
      ;;
    *)
      echo "ERROR: Unknown option: $1" >&2
      usage
      exit 2
      ;;
  esac
done

case "$TIER" in
  1)
    TEST_TARGETS=("${SCRIPT_DIR}/test_tier1_features.py")
    ;;
  2)
    TEST_TARGETS=("${SCRIPT_DIR}/test_tier2_boundaries.py")
    ;;
  3)
    TEST_TARGETS=("${SCRIPT_DIR}/test_tier3_combinations.py")
    ;;
  4)
    TEST_TARGETS=("${SCRIPT_DIR}/test_tier4_scenarios.py")
    ;;
  all)
    TEST_TARGETS=(
      "${SCRIPT_DIR}/test_tier1_features.py"
      "${SCRIPT_DIR}/test_tier2_boundaries.py"
      "${SCRIPT_DIR}/test_tier3_combinations.py"
      "${SCRIPT_DIR}/test_tier4_scenarios.py"
    )
    ;;
  windows)
    if [ "$INSTALLER_EXPLICIT" -eq 0 ] && [ -z "${CODENOVA_WIN_SETUP_EXE:-}" ]; then
      INSTALLER_PATH="${REPO_ROOT}/dist/CodeNova-1.0.0-win-x64-setup.exe"
    elif [ "$INSTALLER_EXPLICIT" -eq 0 ] && [ -n "${CODENOVA_WIN_SETUP_EXE:-}" ]; then
      INSTALLER_PATH="${CODENOVA_WIN_SETUP_EXE}"
    fi
    if [ "$COLLECT_ONLY" -eq 1 ]; then
      export CODENOVA_COLLECT_WINDOWS=1
    fi
    TEST_TARGETS=("${SCRIPT_DIR}/test_windows_smoke.py")
    ;;
  *)
    echo "ERROR: Invalid --tier value '${TIER}'. Expected one of: 1, 2, 3, 4, all, windows." >&2
    usage
    exit 2
    ;;
esac

if [ -n "$INSTALLER_PATH" ]; then
  INSTALLER_PATH="$(canonicalize_path "$INSTALLER_PATH")"
fi
if [ "$TIER" = "windows" ]; then
  export CODENOVA_WIN_SETUP_EXE="$INSTALLER_PATH"
fi

if [ "$COLLECT_ONLY" -eq 0 ] && [ "$TIER" = "windows" ]; then
  case "$(uname -s)" in
    MINGW*|MSYS*|CYGWIN*|Windows_NT) ;;
    *)
      echo "ERROR: --tier windows requires a Windows runner (e.g. GitHub Actions windows-latest)." >&2
      echo "Use --tier windows --collect-only on Linux to verify syntax/collection only." >&2
      exit 1
      ;;
  esac
fi

if [ "$COLLECT_ONLY" -eq 0 ]; then
  if [ ! -f "$INSTALLER_PATH" ]; then
    echo "ERROR: Installer not found: ${INSTALLER_PATH}" >&2
    echo "Build it first (e.g. ./scripts/package.sh) or pass --installer <path>, or use --collect-only." >&2
    exit 1
  fi
  if [ "$TIER" != "windows" ] && [ ! -x "$INSTALLER_PATH" ]; then
    echo "ERROR: Installer is not executable: ${INSTALLER_PATH}" >&2
    echo "Run 'chmod +x \"${INSTALLER_PATH}\"' or rebuild the .run package." >&2
    exit 1
  fi
fi

export CODENOVA_SETUP_RUN="$INSTALLER_PATH"
export PYTHONDONTWRITEBYTECODE=1

# 1. Pick the Python interpreter. Linux tiers require playwright, PIL, and Xlib;
#    the Windows smoke tier only requires pytest + stdlib so Git Bash on windows-latest works.
E2E_PYTHON=""
if [ -n "${CODENOVA_E2E_PYTHON:-}" ]; then
  _cand="$CODENOVA_E2E_PYTHON"
  if [[ "$_cand" != */* ]]; then
    _cand="$(command -v "$_cand" 2>/dev/null || true)"
  fi
  if [ -z "$_cand" ] || [ ! -x "$_cand" ]; then
    echo "ERROR: CODENOVA_E2E_PYTHON='${CODENOVA_E2E_PYTHON}' is not executable or not found." >&2
    exit 1
  fi
  if [ "$TIER" != "windows" ]; then
    if ! "$_cand" -c "import playwright, PIL, Xlib" >/dev/null 2>&1; then
      echo "ERROR: CODENOVA_E2E_PYTHON='${CODENOVA_E2E_PYTHON}' cannot import required packages (playwright, PIL, Xlib)." >&2
      exit 1
    fi
  fi
  E2E_PYTHON="$_cand"
elif [ "$TIER" = "windows" ]; then
  for cand in \
    "$(command -v python3 2>/dev/null || true)" \
    "$(command -v python 2>/dev/null || true)" \
    "/opt/pyenv/versions/3.12.16/bin/python3" \
    "/opt/pyenv/shims/python3" \
    "/usr/bin/python3"
  do
    [ -n "$cand" ] && [ -x "$cand" ] || continue
    E2E_PYTHON="$cand"
    break
  done
else
  for cand in \
    "/opt/pyenv/versions/3.12.16/bin/python3" \
    "$(command -v python3 2>/dev/null || true)" \
    "/opt/pyenv/shims/python3" \
    "/usr/bin/python3"
  do
    [ -n "$cand" ] && [ -x "$cand" ] || continue
    if "$cand" -c "import playwright, PIL, Xlib" >/dev/null 2>&1; then
      E2E_PYTHON="$cand"
      break
    fi
  done
fi

if [ -z "$E2E_PYTHON" ]; then
  if [ "$TIER" = "windows" ]; then
    echo "ERROR: No Python interpreter found for --tier windows." >&2
  else
    echo "ERROR: No Python interpreter found with playwright, PIL, and Xlib." >&2
  fi
  exit 1
fi

# 2. If pytest is not directly importable in E2E_PYTHON, append pure-Python
#    pytest site-packages from pipx (only when Python major.minor matches).
if ! "$E2E_PYTHON" -c "import pytest" >/dev/null 2>&1; then
  PY_MM="$("$E2E_PYTHON" -c 'import sys; print(f"{sys.version_info[0]}.{sys.version_info[1]}")')"
  PYTEST_BIN="$(command -v pytest 2>/dev/null || true)"
  [ -z "$PYTEST_BIN" ] && [ -x /opt/pipx/bin/pytest ] && PYTEST_BIN=/opt/pipx/bin/pytest
  PYTEST_SITE=""
  if [ -n "$PYTEST_BIN" ]; then
    FIRST_LINE="$(head -n 1 "$PYTEST_BIN" | tr -d '\0\r')"
    PYTEST_PY_CMD=()
    if [[ "$FIRST_LINE" == '#!'* ]]; then
      PYTEST_SHEBANG="$(printf '%s' "$FIRST_LINE" | sed 's/^#![[:space:]]*//')"
      if [ -x "$PYTEST_SHEBANG" ]; then
        PYTEST_PY_CMD=("$PYTEST_SHEBANG")
      elif [ -n "$PYTEST_SHEBANG" ]; then
        _shebang_parts=()
        read -r -a _shebang_parts <<< "$PYTEST_SHEBANG" || true
        if [ "${#_shebang_parts[@]}" -gt 0 ]; then
          _sb_bin="${_shebang_parts[0]}"
          if [ "$(basename -- "$_sb_bin")" = "env" ] && [ "${#_shebang_parts[@]}" -ge 2 ]; then
            _idx=1
            while [ "$_idx" -lt "${#_shebang_parts[@]}" ] && [[ "${_shebang_parts[$_idx]}" == -* ]]; do
              _idx=$((_idx + 1))
            done
            if [ "$_idx" -lt "${#_shebang_parts[@]}" ]; then
              _resolved_interp="$(command -v "${_shebang_parts[$_idx]}" 2>/dev/null || true)"
              if [ -n "$_resolved_interp" ] && [ -x "$_resolved_interp" ]; then
                PYTEST_PY_CMD=("$_resolved_interp")
              fi
            fi
          elif [ -x "$_sb_bin" ]; then
            PYTEST_PY_CMD=("$_sb_bin")
          fi
        fi
      fi
    fi
    if [ "${#PYTEST_PY_CMD[@]}" -gt 0 ]; then
      PT_MM="$("${PYTEST_PY_CMD[@]}" -c 'import sys; print(f"{sys.version_info[0]}.{sys.version_info[1]}")' 2>/dev/null || true)"
      if [ "$PT_MM" = "$PY_MM" ]; then
        PYTEST_SITE="$("${PYTEST_PY_CMD[@]}" -c 'import pytest, pathlib; print(pathlib.Path(pytest.__file__).resolve().parent.parent)' 2>/dev/null || true)"
      fi
    fi
  fi
  if [ -z "$PYTEST_SITE" ] && [ -d "/opt/pipx/venvs/pytest/lib/python${PY_MM}/site-packages" ]; then
    PYTEST_SITE="/opt/pipx/venvs/pytest/lib/python${PY_MM}/site-packages"
  fi
  if [ -n "$PYTEST_SITE" ] && [ -d "$PYTEST_SITE" ]; then
    export PYTHONPATH="${PYTHONPATH:+${PYTHONPATH}:}${PYTEST_SITE}"
  fi
fi

# 3. Verify required packages are importable together before launching pytest.
if [ "$TIER" != "windows" ]; then
  "$E2E_PYTHON" -c "import pytest, playwright, PIL, Xlib"
else
  "$E2E_PYTHON" -c "import pytest"
fi

# 4. Preserve Playwright browser cache when tests isolate HOME / XDG_CACHE_HOME.
if [ -z "${PLAYWRIGHT_BROWSERS_PATH:-}" ] && [ -d /opt/ms-playwright ]; then
  export PLAYWRIGHT_BROWSERS_PATH=/opt/ms-playwright
fi

# 5. Export resolved Chrome path (optional override via CODENOVA_E2E_CHROME).
if [ -z "${CODENOVA_E2E_CHROME:-}" ] && command -v google-chrome >/dev/null 2>&1; then
  export CODENOVA_E2E_CHROME="$(command -v google-chrome)"
fi

# 6. Run pytest with a disposable cache directory so zero clutter enters the repo.
CACHE_DIR="$(mktemp -d "${TMPDIR:-/tmp}/codenova_e2e_cache.XXXXXX")"
trap 'rm -rf "$CACHE_DIR"' EXIT

"$E2E_PYTHON" -m pytest \
  -o "cache_dir=${CACHE_DIR}" \
  --confcutdir="${SCRIPT_DIR}" \
  "${TEST_TARGETS[@]}" \
  "${PYTEST_ARGS[@]}"
