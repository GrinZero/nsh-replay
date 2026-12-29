#!/usr/bin/env bash
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
VENDOR_DIR="${REPO_ROOT}/.nsh-vendor/nsh"
DEMO_MANIFEST="${REPO_ROOT}/examples/macos-demo/Cargo.toml"

if [[ ! -d "${VENDOR_DIR}/.git" ]] || ! grep -q "PlatformObserver" "${VENDOR_DIR}/crates/nsh-platform-macos/src/surface.rs" 2>/dev/null; then
  "${REPO_ROOT}/scripts/setup-patched-nsh.sh"
fi

export NSH_REPLAY_EXPORT_PATH="${NSH_REPLAY_EXPORT_PATH:-${REPO_ROOT}/real-macos-demo.nshrec.json}"
echo "[run-macos-demo] Export path: ${NSH_REPLAY_EXPORT_PATH}"
echo "[run-macos-demo] Building & launching real macOS NSH Demo App..."

exec cargo run --manifest-path "${DEMO_MANIFEST}" "$@"
