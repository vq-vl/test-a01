#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)"
REPO_ROOT="$(cd -- "${SCRIPT_DIR}/.." && pwd -P)"
cd -- "${REPO_ROOT}"

# Bootstrap system Rust toolchain when invoked from minimal environments.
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

APP_VERSION="${CODENOVA_VERSION:-$(awk -F'"' '/^version[[:space:]]*=/ {print $2; exit}' "${REPO_ROOT}/Cargo.toml")}"
if [[ -z "${APP_VERSION}" ]]; then
    echo "error: failed to detect workspace version from Cargo.toml" >&2
    exit 1
fi

SKIP_BUILD=0
SKIP_SMOKE=0
while [[ $# -gt 0 ]]; do
    case "$1" in
        --skip-build) SKIP_BUILD=1; shift ;;
        --skip-smoke) SKIP_SMOKE=1; shift ;;
        --version)
            [[ $# -ge 2 ]] || { echo "error: --version requires a value" >&2; exit 2; }
            APP_VERSION="$2"
            shift 2
            ;;
        -h|--help)
            cat <<'EOF'
Usage: scripts/package.sh [--skip-build] [--skip-smoke] [--version <ver>]

Builds Linux companion deliverables:
  dist/codenova-<ver>-linux-x86_64-setup.run
  dist/codenova_<ver>_amd64.deb
  dist/SHA256SUMS.txt (covers all installers present in dist/)
EOF
            exit 0
            ;;
        *)
            echo "error: unknown option: $1" >&2
            exit 2
            ;;
    esac
done

if [[ "${SKIP_BUILD}" -eq 0 ]]; then
    echo "==> Building release workspace binaries..."
    cargo build --release --workspace
fi

APP_BIN="${REPO_ROOT}/target/release/codenova"
UNINST_BIN="${REPO_ROOT}/target/release/codenova-uninstall"
SETUP_STUB="${REPO_ROOT}/target/release/codenova-setup"
PACKER_BIN="${REPO_ROOT}/target/release/codenova-packer"

for req in "${APP_BIN}" "${UNINST_BIN}" "${SETUP_STUB}" "${PACKER_BIN}"; do
    if [[ ! -x "${req}" ]]; then
        echo "error: required release binary missing or not executable: ${req}" >&2
        exit 1
    fi
done

STAGE_ROOT="$(mktemp -d "${TMPDIR:-/tmp}/codenova-pkg.XXXXXX")"
cleanup() {
    rm -rf -- "${STAGE_ROOT}"
}
trap cleanup EXIT

DIST_DIR="${REPO_ROOT}/dist"
mkdir -p -- "${DIST_DIR}"

RUN_OUT="${DIST_DIR}/codenova-${APP_VERSION}-linux-x86_64-setup.run"
DEB_OUT="${DIST_DIR}/codenova_${APP_VERSION}_amd64.deb"

# 1. Stage .run payload.
echo "==> Staging Linux .run payload..."
PAYLOAD_DIR="${STAGE_ROOT}/payload"
mkdir -p -- \
    "${PAYLOAD_DIR}/bin" \
    "${PAYLOAD_DIR}/share/codenova/templates" \
    "${PAYLOAD_DIR}/share/codenova/icons" \
    "${PAYLOAD_DIR}/share/codenova/doc"

install -m 0755 "${APP_BIN}" "${PAYLOAD_DIR}/bin/codenova"
install -m 0755 "${UNINST_BIN}" "${PAYLOAD_DIR}/bin/codenova-uninstall"
cp -R -- "${REPO_ROOT}/templates/." "${PAYLOAD_DIR}/share/codenova/templates/"
install -m 0644 "${REPO_ROOT}/packaging/icons/codenova.svg" "${PAYLOAD_DIR}/share/codenova/icons/codenova.svg"
install -m 0644 "${REPO_ROOT}/packaging/icons/codenova.ico" "${PAYLOAD_DIR}/share/codenova/icons/codenova.ico"
install -m 0644 "${REPO_ROOT}/packaging/codenova.desktop.in" "${PAYLOAD_DIR}/share/codenova/codenova.desktop.in"
install -m 0644 "${REPO_ROOT}/README.md" "${PAYLOAD_DIR}/share/codenova/doc/README.md"
install -m 0644 "${REPO_ROOT}/docs/ARCHITECTURE.md" "${PAYLOAD_DIR}/share/codenova/doc/ARCHITECTURE.md"
install -m 0644 "${REPO_ROOT}/docs/USER_GUIDE.md" "${PAYLOAD_DIR}/share/codenova/doc/USER_GUIDE.md"

echo "==> Packing ${RUN_OUT}..."
"${PACKER_BIN}" \
    --stub "${SETUP_STUB}" \
    --src-dir "${PAYLOAD_DIR}" \
    --version "${APP_VERSION}" \
    --out "${RUN_OUT}"
chmod 0755 "${RUN_OUT}"

# 2. Stage and build companion .deb package.
echo "==> Staging Debian package..."
DEB_DIR="${STAGE_ROOT}/deb"
mkdir -p -- \
    "${DEB_DIR}/DEBIAN" \
    "${DEB_DIR}/usr/bin" \
    "${DEB_DIR}/usr/share/codenova/templates" \
    "${DEB_DIR}/usr/share/codenova/icons" \
    "${DEB_DIR}/usr/share/codenova/doc" \
    "${DEB_DIR}/usr/share/applications" \
    "${DEB_DIR}/usr/share/icons/hicolor/scalable/apps"

install -m 0755 "${APP_BIN}" "${DEB_DIR}/usr/bin/codenova"
install -m 0755 "${UNINST_BIN}" "${DEB_DIR}/usr/bin/codenova-uninstall"
cp -R -- "${REPO_ROOT}/templates/." "${DEB_DIR}/usr/share/codenova/templates/"
install -m 0644 "${REPO_ROOT}/packaging/icons/codenova.svg" "${DEB_DIR}/usr/share/codenova/icons/codenova.svg"
install -m 0644 "${REPO_ROOT}/packaging/icons/codenova.ico" "${DEB_DIR}/usr/share/codenova/icons/codenova.ico"
install -m 0644 "${REPO_ROOT}/packaging/icons/codenova.svg" "${DEB_DIR}/usr/share/icons/hicolor/scalable/apps/codenova.svg"
install -m 0644 "${REPO_ROOT}/README.md" "${DEB_DIR}/usr/share/codenova/doc/README.md"
install -m 0644 "${REPO_ROOT}/docs/ARCHITECTURE.md" "${DEB_DIR}/usr/share/codenova/doc/ARCHITECTURE.md"
install -m 0644 "${REPO_ROOT}/docs/USER_GUIDE.md" "${DEB_DIR}/usr/share/codenova/doc/USER_GUIDE.md"

DEB_ICON="/usr/share/icons/hicolor/scalable/apps/codenova.svg"
sed \
    -e "s|@VERSION@|${APP_VERSION}|g" \
    -e "s|@PREFIX@|/usr|g" \
    -e "s|@EXEC@|/usr/bin/codenova|g" \
    -e "s|@ICON@|${DEB_ICON}|g" \
    "${REPO_ROOT}/packaging/codenova.desktop.in" > "${DEB_DIR}/usr/share/applications/codenova.desktop"
chmod 0644 "${DEB_DIR}/usr/share/applications/codenova.desktop"

INSTALLED_SIZE="$(du -sk "${DEB_DIR}/usr" | awk '{print $1}')"
sed \
    -e "s|@VERSION@|${APP_VERSION}|g" \
    -e "s|@INSTALLED_SIZE@|${INSTALLED_SIZE}|g" \
    -e "s|@PREFIX@|/usr|g" \
    -e "s|@EXEC@|/usr/bin/codenova|g" \
    -e "s|@ICON@|${DEB_ICON}|g" \
    "${REPO_ROOT}/packaging/deb/control.in" > "${DEB_DIR}/DEBIAN/control"
chmod 0644 "${DEB_DIR}/DEBIAN/control"

echo "==> Building ${DEB_OUT}..."
rm -f -- "${DEB_OUT}"
dpkg-deb --build --root-owner-group "${DEB_DIR}" "${DEB_OUT}"

# 3. Smoke-test Linux .run and .deb artifacts.
if [[ "${SKIP_SMOKE}" -eq 0 ]]; then
    echo "==> Smoke-testing .run installer..."
    SMOKE_HOME="${STAGE_ROOT}/smoke_home"
    SMOKE_CFG="${STAGE_ROOT}/smoke_cfg"
    SMOKE_PREFIX="${STAGE_ROOT}/smoke_prefix"
    mkdir -p -- "${SMOKE_HOME}" "${SMOKE_CFG}"

    env HOME="${SMOKE_HOME}" XDG_CONFIG_HOME="${SMOKE_CFG}" "${RUN_OUT}" --verify
    env HOME="${SMOKE_HOME}" XDG_CONFIG_HOME="${SMOKE_CFG}" "${RUN_OUT}" \
        --silent --prefix "${SMOKE_PREFIX}" --no-desktop --no-bin-link --no-launch
    "${SMOKE_PREFIX}/bin/codenova" --version
    "${SMOKE_PREFIX}/bin/codenova" --doctor --json >/dev/null
    echo "    OK: installed --version and --doctor --json succeeded."

    # Idempotent reinstall.
    env HOME="${SMOKE_HOME}" XDG_CONFIG_HOME="${SMOKE_CFG}" "${RUN_OUT}" \
        --silent --prefix "${SMOKE_PREFIX}" --no-desktop --no-bin-link --no-launch
    echo "    OK: idempotent reinstall succeeded."

    # Tampered copy MUST exit 3.
    TAMPERED="${STAGE_ROOT}/tampered.run"
    cp -- "${RUN_OUT}" "${TAMPERED}"
    python3 - "${TAMPERED}" <<'PY'
import sys
p = sys.argv[1]
with open(p, "r+b") as f:
    f.seek(-100, 2)
    b = f.read(1)
    f.seek(-100, 2)
    f.write(bytes([b[0] ^ 0xFF]))
PY
    chmod 0755 "${TAMPERED}"
    set +e
    env HOME="${SMOKE_HOME}" XDG_CONFIG_HOME="${SMOKE_CFG}" "${TAMPERED}" --verify >/dev/null 2>&1
    TAMPER_RC=$?
    set -e
    if [[ "${TAMPER_RC}" -ne 3 ]]; then
        echo "error: tampered .run --verify exited with ${TAMPER_RC}, expected 3" >&2
        exit 1
    fi
    echo "    OK: tampered .run --verify exited 3."

    env HOME="${SMOKE_HOME}" XDG_CONFIG_HOME="${SMOKE_CFG}" "${RUN_OUT}" \
        --uninstall --prefix "${SMOKE_PREFIX}"
    if [[ -e "${SMOKE_PREFIX}/bin/codenova" ]]; then
        echo "error: codenova binary still present after --uninstall" >&2
        exit 1
    fi
    echo "    OK: --uninstall removed installed files cleanly."

    echo "==> Smoke-testing .deb metadata and contents..."
    dpkg-deb -I "${DEB_OUT}"
    DEB_LIST="$(dpkg-deb -c "${DEB_OUT}")"
    printf '%s\n' "${DEB_LIST}" | head -n 40
    if printf '%s\n' "${DEB_LIST}" | grep -iqE 'vscode|vscodium|code-server|node_modules'; then
        echo "error: forbidden artifact name detected inside .deb" >&2
        exit 1
    fi
    echo "    OK: .deb metadata and listing verified."
fi

# 4. Write dist/SHA256SUMS.txt covering all installers currently in dist/.
echo "==> Updating ${DIST_DIR}/SHA256SUMS.txt..."
(
    cd -- "${DIST_DIR}"
    SUM_FILES=()
    for f in *.exe *.run *.deb; do
        if [[ -f "${f}" ]]; then
            SUM_FILES+=("${f}")
        fi
    done
    if [[ "${#SUM_FILES[@]}" -eq 0 ]]; then
        echo "error: no installer artifacts found in ${DIST_DIR}" >&2
        exit 1
    fi
    sha256sum -- "${SUM_FILES[@]}" > SHA256SUMS.txt
    sha256sum -c SHA256SUMS.txt
)

echo "==> Packaging complete."
