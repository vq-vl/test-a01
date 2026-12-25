#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)"
REPO_ROOT="$(cd -- "${SCRIPT_DIR}/.." && pwd -P)"
cd -- "${REPO_ROOT}"

# Defensively bootstrap system Rust toolchain when invoked from minimal environments
# (e.g. env -i), because /opt/cargo/env alone does not export CARGO_HOME/RUSTUP_HOME.
if [[ -z "${CARGO_HOME:-}" && -d "/opt/cargo" && ( -z "${HOME:-}" || ! -f "${HOME}/.cargo/bin/cargo" || ! -x "${HOME}/.cargo/bin/cargo" ) ]]; then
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
elif [[ -n "${HOME:-}" && -d "${HOME}/.cargo/bin" ]]; then
    case ":${PATH:-}:" in
        *:"${HOME}/.cargo/bin":*) ;;
        *) export PATH="${HOME}/.cargo/bin${PATH:+:${PATH}}" ;;
    esac
fi

CARGO_BIN="$(command -v cargo || true)"
if [[ -z "${CARGO_BIN}" || ! -f "${CARGO_BIN}" || ! -x "${CARGO_BIN}" ]]; then
    echo "error: cargo not found on PATH (PATH=${PATH:-})" >&2
    exit 1
fi

exec "${CARGO_BIN}" build --release --workspace "$@"
