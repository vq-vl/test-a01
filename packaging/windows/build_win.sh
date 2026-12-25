#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)"
REPO_ROOT="$(cd -- "${SCRIPT_DIR}/../.." && pwd -P)"

APP_VERSION="${CODENOVA_VERSION:-1.0.0}"
WIN_TARGET="${WIN_TARGET:-msvc}"
DRY_RUN=0
SKIP_BUILD=0

W64DEVKIT_VERSION="2.12.1"
W64DEVKIT_ASSET="w64devkit-x64-${W64DEVKIT_VERSION}.7z.exe"
W64DEVKIT_URL="https://github.com/skeeto/w64devkit/releases/download/v${W64DEVKIT_VERSION}/${W64DEVKIT_ASSET}"
W64DEVKIT_SHA256="4b83a2d99084cd47a63d7845cfcf6cb21423a2b941ef59f7b17d152d82e3333a"

CACHE_BASE="${CODENOVA_CACHE_DIR:-${HOME}/.cache/codenova}"
CACHE_DIR="${CACHE_BASE}/w64devkit"
SFX_PATH="${CACHE_DIR}/${W64DEVKIT_ASSET}"
COPYING_PATH="${CACHE_DIR}/COPYING.MinGW-w64-runtime.txt"

ICON_PATH="${REPO_ROOT}/packaging/icons/codenova.ico"
TEMPLATES_DIR="${REPO_ROOT}/templates"
NSI_SCRIPT="${SCRIPT_DIR}/installer.nsi"
DIST_DIR="${REPO_ROOT}/dist"

usage() {
    cat <<'EOF'
Usage: packaging/windows/build_win.sh [options]

Build CodeNova Windows x86_64 NSIS setup installer bundling offline w64devkit v2.12.1.

Options:
  --target msvc|gnu   Cross-compile target (default: msvc via cargo-xwin + +crt-static;
                      can also be set with WIN_TARGET=msvc|gnu)
  --version <ver>     Installer version string (default: 1.0.0)
  --skip-build        Reuse existing target/<triple>/release/codenova.exe
  --dry-run           Check prerequisites and print planned commands without building or downloading
  -h, --help          Show this help message

Environment:
  WIN_TARGET          Same as --target (msvc or gnu)
  CODENOVA_CACHE_DIR  External cache root for w64devkit (default: $HOME/.cache/codenova)
  CODENOVA_VERSION    Same as --version
EOF
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --target)
            if [[ $# -lt 2 ]]; then
                echo "error: --target requires 'msvc' or 'gnu'" >&2
                exit 2
            fi
            WIN_TARGET="$2"
            shift 2
            ;;
        --target=*)
            WIN_TARGET="${1#*=}"
            shift
            ;;
        --version)
            if [[ $# -lt 2 ]]; then
                echo "error: --version requires a value" >&2
                exit 2
            fi
            APP_VERSION="$2"
            shift 2
            ;;
        --version=*)
            APP_VERSION="${1#*=}"
            shift
            ;;
        --skip-build)
            SKIP_BUILD=1
            shift
            ;;
        --dry-run)
            DRY_RUN=1
            shift
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            echo "error: unknown option: $1" >&2
            usage >&2
            exit 2
            ;;
    esac
done

case "${WIN_TARGET}" in
    msvc)
        RUST_TRIPLE="x86_64-pc-windows-msvc"
        ;;
    gnu)
        RUST_TRIPLE="x86_64-pc-windows-gnu"
        ;;
    *)
        echo "error: invalid --target '${WIN_TARGET}' (expected 'msvc' or 'gnu')" >&2
        exit 2
        ;;
esac

if [[ ! "${APP_VERSION}" =~ ^[0-9]+(\.[0-9]+){2}([-+][0-9A-Za-z.-]+)?$ ]]; then
    echo "error: invalid --version '${APP_VERSION}' (expected semver like 1.0.0)" >&2
    exit 2
fi
CORE_VER="${APP_VERSION%%[-+]*}"
VI_VERSION="${CORE_VER}.0"

APP_EXE="${REPO_ROOT}/target/${RUST_TRIPLE}/release/codenova.exe"
OUT_FILE="${DIST_DIR}/CodeNova-${APP_VERSION}-win-x64-setup.exe"
OUT_SHA="${OUT_FILE}.sha256"

# Defensively bootstrap system Rust toolchain paths when run in minimal environments.
if [[ -z "${CARGO_HOME:-}" && -d "/opt/cargo" && ( -z "${HOME:-}" || ! -x "${HOME}/.cargo/bin/cargo" ) ]]; then
    export CARGO_HOME="/opt/cargo"
fi
if [[ -z "${RUSTUP_HOME:-}" && -d "/opt/rustup" && ( -z "${HOME:-}" || ! -f "${HOME}/.rustup/settings.toml" ) ]]; then
    export RUSTUP_HOME="/opt/rustup"
fi
if [[ -n "${CARGO_HOME:-}" && -d "${CARGO_HOME}/bin" ]]; then
    case ":${PATH:-}:" in
        *:"${CARGO_HOME}/bin":*) ;;
        *) export PATH="${CARGO_HOME}/bin${PATH:+:${PATH}}" ;;
    esac
fi

find_7z() {
    for cand in 7z 7zz 7za; do
        if command -v "${cand}" >/dev/null 2>&1; then
            command -v "${cand}"
            return 0
        fi
    done
    return 1
}

find_readobj() {
    for cand in llvm-readobj llvm-readobj-18 llvm-readobj-19 llvm-readobj-20; do
        if command -v "${cand}" >/dev/null 2>&1; then
            printf 'llvm:%s\n' "$(command -v "${cand}")"
            return 0
        fi
    done
    for cand in x86_64-w64-mingw32-objdump objdump; do
        if command -v "${cand}" >/dev/null 2>&1; then
            printf 'objdump:%s\n' "$(command -v "${cand}")"
            return 0
        fi
    done
    return 1
}

sha256_check_file() {
    local file="$1"
    local expected="$2"
    local actual=""
    if command -v sha256sum >/dev/null 2>&1; then
        actual="$(sha256sum -- "${file}" | awk '{print tolower($1)}')"
    elif command -v shasum >/dev/null 2>&1; then
        actual="$(shasum -a 256 -- "${file}" | awk '{print tolower($1)}')"
    else
        echo "error: neither sha256sum nor shasum found to verify ${file}" >&2
        return 1
    fi
    if [[ "${actual}" != "${expected}" ]]; then
        echo "error: SHA-256 mismatch for ${file}" >&2
        echo "  expected: ${expected}" >&2
        echo "  actual:   ${actual}" >&2
        return 1
    fi
}

check_prereqs() {
    local missing=()

    if ! command -v makensis >/dev/null 2>&1; then
        missing+=("makensis (install: sudo apt install --no-install-recommends nsis)")
    fi
    if ! find_7z >/dev/null; then
        missing+=("7z/7zz/7za (install: sudo apt install --no-install-recommends 7zip)")
    fi
    if ! command -v curl >/dev/null 2>&1 && ! command -v wget >/dev/null 2>&1; then
        missing+=("curl or wget (needed to fetch ${W64DEVKIT_ASSET})")
    fi
    if ! command -v sha256sum >/dev/null 2>&1 && ! command -v shasum >/dev/null 2>&1; then
        missing+=("sha256sum or shasum")
    fi

    if [[ "${SKIP_BUILD}" -eq 0 ]]; then
        if ! command -v cargo >/dev/null 2>&1; then
            missing+=("cargo")
        fi
        if command -v rustup >/dev/null 2>&1; then
            if ! rustup target list --installed | grep -qx "${RUST_TRIPLE}"; then
                missing+=("rustup target ${RUST_TRIPLE} (run: rustup target add ${RUST_TRIPLE})")
            fi
        fi

        if [[ "${WIN_TARGET}" == "msvc" ]]; then
            if ! command -v cargo-xwin >/dev/null 2>&1 && ! (command -v cargo >/dev/null 2>&1 && cargo xwin --version >/dev/null 2>&1); then
                missing+=("cargo-xwin (install: cargo install --locked cargo-xwin)")
            fi
            if ! command -v clang-cl >/dev/null 2>&1; then
                if command -v clang-cl-18 >/dev/null 2>&1; then
                    missing+=("clang-cl on PATH (found clang-cl-18; e.g. symlink /usr/local/bin/clang-cl -> $(command -v clang-cl-18))")
                else
                    missing+=("clang-cl (install: sudo apt install --no-install-recommends clang)")
                fi
            fi
            if ! command -v lld-link >/dev/null 2>&1 && ! command -v lld >/dev/null 2>&1 && ! command -v lld-18 >/dev/null 2>&1; then
                missing+=("lld / lld-link (install: sudo apt install --no-install-recommends lld)")
            fi
            if ! command -v llvm-lib >/dev/null 2>&1 && ! command -v llvm-ar >/dev/null 2>&1 && ! command -v llvm-ar-18 >/dev/null 2>&1; then
                missing+=("llvm tools (install: sudo apt install --no-install-recommends llvm)")
            fi
        else
            if ! command -v x86_64-w64-mingw32-gcc >/dev/null 2>&1; then
                missing+=("x86_64-w64-mingw32-gcc (install: sudo apt install --no-install-recommends gcc-mingw-w64-x86-64-win32)")
            fi
            if ! command -v x86_64-w64-mingw32-dlltool >/dev/null 2>&1; then
                missing+=("x86_64-w64-mingw32-dlltool (required by windows-sys raw-dylib; install gcc-mingw-w64-x86-64-win32)")
            fi
        fi
    fi

    if [[ ! -f "${ICON_PATH}" ]]; then
        missing+=("icon file missing: ${ICON_PATH}")
    fi
    if [[ ! -d "${TEMPLATES_DIR}" ]]; then
        missing+=("templates dir missing: ${TEMPLATES_DIR}")
    fi
    if [[ ! -f "${NSI_SCRIPT}" ]]; then
        missing+=("NSIS script missing: ${NSI_SCRIPT}")
    fi

    if [[ "${#missing[@]}" -gt 0 ]]; then
        echo "Missing prerequisites for Windows packaging (target=${WIN_TARGET} / ${RUST_TRIPLE}):" >&2
        for item in "${missing[@]}"; do
            echo "  - ${item}" >&2
        done
        return 1
    fi
    return 0
}

print_plan() {
    cat <<EOF
[plan] Target:        ${WIN_TARGET} (${RUST_TRIPLE})
[plan] Version:       ${APP_VERSION} (VIProductVersion ${VI_VERSION})
[plan] Cache dir:     ${CACHE_DIR}
[plan] w64devkit SFX: ${SFX_PATH}
[plan]   URL:         ${W64DEVKIT_URL}
[plan]   SHA-256:     ${W64DEVKIT_SHA256}
[plan] App binary:    ${APP_EXE}
[plan] Output setup:  ${OUT_FILE}
EOF
    if [[ "${SKIP_BUILD}" -eq 0 ]]; then
        if [[ "${WIN_TARGET}" == "msvc" ]]; then
            echo "[plan] Build command: RUSTFLAGS='-C target-feature=+crt-static' cargo xwin build --release --locked --target ${RUST_TRIPLE} --bin codenova"
        else
            echo "[plan] Build command: cargo build --release --locked --target ${RUST_TRIPLE} --bin codenova"
        fi
    else
        echo "[plan] Build step:    skipped (--skip-build)"
    fi
    echo "[plan] PE verify:     check PE32+ x86-64 and zero VCRUNTIME140.dll import (msvc)"
    echo "[plan] License step:  7z e -y -o'${CACHE_DIR}' '${SFX_PATH}' 'w64devkit/COPYING.MinGW-w64-runtime.txt'"
    echo "[plan] NSIS command:  makensis -V3 -DAPP_VERSION='${APP_VERSION}' -DAPP_VI_VERSION='${VI_VERSION}' -DAPP_EXE='${APP_EXE}' -DW64DEVKIT_SFX='${SFX_PATH}' -DICON_PATH='${ICON_PATH}' -DTEMPLATES_DIR='${TEMPLATES_DIR}' -DCOPYING_FILE='${COPYING_PATH}' -DOUT_FILE='${OUT_FILE}' '${NSI_SCRIPT}'"
}

if [[ "${DRY_RUN}" -eq 1 ]]; then
    print_plan
    if check_prereqs; then
        echo "[dry-run] All prerequisites are available."
        exit 0
    else
        echo "[dry-run] One or more prerequisites are missing (see above)."
        exit 0
    fi
fi

check_prereqs

SEVENZ_BIN="$(find_7z)"

# 1. Cross-compile Windows binary.
if [[ "${SKIP_BUILD}" -eq 0 ]]; then
    if [[ "${WIN_TARGET}" == "msvc" ]]; then
        echo "==> Building ${RUST_TRIPLE} via cargo-xwin with static CRT (+crt-static)..."
        (
            cd -- "${REPO_ROOT}"
            RUSTFLAGS="-C target-feature=+crt-static" \
                cargo xwin build --release --locked --target "${RUST_TRIPLE}" --bin codenova
        )
    else
        echo "==> Building ${RUST_TRIPLE} via MinGW-w64..."
        (
            cd -- "${REPO_ROOT}"
            cargo build --release --locked --target "${RUST_TRIPLE}" --bin codenova
        )
    fi
fi

if [[ ! -f "${APP_EXE}" ]]; then
    echo "error: expected Windows executable not found: ${APP_EXE}" >&2
    exit 1
fi

# 2. Verify PE32+ x86-64 architecture and static CRT (no VCRUNTIME140.dll import on msvc).
echo "==> Verifying PE32+ binary: ${APP_EXE}"
if command -v file >/dev/null 2>&1; then
    FILE_DESC="$(file -- "${APP_EXE}")"
    echo "    ${FILE_DESC}"
    if [[ "${FILE_DESC}" != *"PE32+"* || "${FILE_DESC}" != *"x86-64"* ]]; then
        echo "error: ${APP_EXE} is not a PE32+ x86-64 Windows executable" >&2
        exit 1
    fi
else
    echo "    warning: 'file' command not found; skipping file-magic architecture check" >&2
fi

if INSPECTOR="$(find_readobj)"; then
    INSPECTOR_KIND="${INSPECTOR%%:*}"
    INSPECTOR_BIN="${INSPECTOR#*:}"
    if [[ "${INSPECTOR_KIND}" == "llvm" ]]; then
        IMPORTS_OUT="$("${INSPECTOR_BIN}" --coff-imports "${APP_EXE}")"
    else
        IMPORTS_OUT="$("${INSPECTOR_BIN}" -p "${APP_EXE}")"
    fi

    if [[ "${WIN_TARGET}" == "msvc" ]]; then
        if grep -iqE 'vcruntime140(_1)?\.dll|msvcp140\.dll' <<< "${IMPORTS_OUT}"; then
            echo "error: ${APP_EXE} unexpectedly imports dynamic MSVC runtime DLL(s) (expected +crt-static):" >&2
            grep -iE 'vcruntime140(_1)?\.dll|msvcp140\.dll' <<< "${IMPORTS_OUT}" >&2
            exit 1
        fi
        echo "    OK: no VCRUNTIME140/MSVCP140 dynamic CRT imports detected."
    fi
else
    echo "    warning: neither llvm-readobj nor objdump found; skipping PE import inspection" >&2
    if [[ "${WIN_TARGET}" == "msvc" ]]; then
        echo "error: PE import inspection tool is required to confirm zero VCRUNTIME140.dll import for msvc builds" >&2
        exit 1
    fi
fi

# 3. Fetch and SHA-256-verify offline w64devkit SFX outside the repository tree.
mkdir -p -- "${CACHE_DIR}"
NEED_DOWNLOAD=1
if [[ -f "${SFX_PATH}" ]]; then
    if sha256_check_file "${SFX_PATH}" "${W64DEVKIT_SHA256}" 2>/dev/null; then
        echo "==> Reusing verified cached ${SFX_PATH}"
        NEED_DOWNLOAD=0
    else
        echo "==> Cached ${SFX_PATH} failed SHA-256 check; re-downloading..."
        rm -f -- "${SFX_PATH}"
    fi
fi

if [[ "${NEED_DOWNLOAD}" -eq 1 ]]; then
    echo "==> Downloading ${W64DEVKIT_URL}..."
    TMP_SFX="${SFX_PATH}.part"
    rm -f -- "${TMP_SFX}"
    if command -v curl >/dev/null 2>&1; then
        curl -fL --retry 3 --output "${TMP_SFX}" "${W64DEVKIT_URL}"
    else
        wget -O "${TMP_SFX}" "${W64DEVKIT_URL}"
    fi
    sha256_check_file "${TMP_SFX}" "${W64DEVKIT_SHA256}"
    mv -f -- "${TMP_SFX}" "${SFX_PATH}"
fi

# 4. Extract COPYING.MinGW-w64-runtime.txt (includes winpthreads COPYING).
echo "==> Extracting COPYING.MinGW-w64-runtime.txt via ${SEVENZ_BIN}..."
rm -f -- "${COPYING_PATH}"
"${SEVENZ_BIN}" e -y -o"${CACHE_DIR}" "${SFX_PATH}" "w64devkit/COPYING.MinGW-w64-runtime.txt" >/dev/null
if [[ ! -s "${COPYING_PATH}" ]]; then
    echo "error: failed to extract ${COPYING_PATH} from ${SFX_PATH}" >&2
    exit 1
fi

# 5. Build NSIS setup installer with absolute /D... paths.
mkdir -p -- "${DIST_DIR}"
rm -f -- "${OUT_FILE}" "${OUT_SHA}"

echo "==> Running makensis -> ${OUT_FILE}"
makensis -V3 \
    "-DAPP_VERSION=${APP_VERSION}" \
    "-DAPP_VI_VERSION=${VI_VERSION}" \
    "-DAPP_EXE=${APP_EXE}" \
    "-DW64DEVKIT_SFX=${SFX_PATH}" \
    "-DICON_PATH=${ICON_PATH}" \
    "-DTEMPLATES_DIR=${TEMPLATES_DIR%/}" \
    "-DCOPYING_FILE=${COPYING_PATH}" \
    "-DOUT_FILE=${OUT_FILE}" \
    "${NSI_SCRIPT}"

if [[ ! -s "${OUT_FILE}" ]]; then
    echo "error: makensis finished without producing ${OUT_FILE}" >&2
    exit 1
fi

if command -v sha256sum >/dev/null 2>&1; then
    HASH_LINE="$(cd -- "${DIST_DIR}" && sha256sum -- "$(basename -- "${OUT_FILE}")")"
else
    HASH_LINE="$(cd -- "${DIST_DIR}" && shasum -a 256 -- "$(basename -- "${OUT_FILE}")")"
fi
printf '%s\n' "${HASH_LINE}" > "${OUT_SHA}"
echo "==> Built: ${OUT_FILE}"
echo "==> SHA256: ${HASH_LINE}"
