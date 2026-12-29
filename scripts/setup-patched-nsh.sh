#!/usr/bin/env bash
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
VENDOR_DIR="${REPO_ROOT}/.nsh-vendor/nsh"
PATCH_FILE="${REPO_ROOT}/patches/nsh-macos-observer.patch"
NSH_REV="6a83ed73fcc82f3be54057e7eb786f47c81637b2"
NSH_REMOTE="${NSH_REMOTE:-https://github.com/longbridge/nsh.git}"

mkdir -p "$(dirname "${VENDOR_DIR}")"

if [[ ! -d "${VENDOR_DIR}/.git" ]]; then
  echo "[setup-patched-nsh] Preparing isolated checkout at ${VENDOR_DIR} (rev ${NSH_REV})..."
  LOCAL_SRC=""
  for candidate in "${NSH_LOCAL_MIRROR:-}" "/Users/bugyaluwang/project/nsh"; do
    if [[ -n "${candidate}" && -d "${candidate}/.git" ]]; then
      if git -C "${candidate}" cat-file -e "${NSH_REV}^{commit}" 2>/dev/null; then
        LOCAL_SRC="${candidate}"
        break
      fi
    fi
  done

  if [[ -n "${LOCAL_SRC}" ]]; then
    # Read-only clone from local mirror; never mutates LOCAL_SRC.
    git clone --no-checkout --quiet "${LOCAL_SRC}" "${VENDOR_DIR}"
    git -C "${VENDOR_DIR}" remote set-url origin "${NSH_REMOTE}"
  else
    git init --quiet "${VENDOR_DIR}"
    git -C "${VENDOR_DIR}" remote add origin "${NSH_REMOTE}"
    git -C "${VENDOR_DIR}" fetch --depth 1 origin "${NSH_REV}"
  fi
fi

# Ensure exact base commit and clean working tree inside .nsh-vendor/nsh
if ! git -C "${VENDOR_DIR}" cat-file -e "${NSH_REV}^{commit}" 2>/dev/null; then
  git -C "${VENDOR_DIR}" fetch --depth 1 origin "${NSH_REV}"
fi

git -C "${VENDOR_DIR}" checkout --detach --force --quiet "${NSH_REV}"
git -C "${VENDOR_DIR}" reset --hard --quiet "${NSH_REV}"
git -C "${VENDOR_DIR}" clean -fd --quiet

if [[ -s "${PATCH_FILE}" ]]; then
  echo "[setup-patched-nsh] Applying ${PATCH_FILE}..."
  git -C "${VENDOR_DIR}" apply --check "${PATCH_FILE}"
  git -C "${VENDOR_DIR}" apply "${PATCH_FILE}"
  echo "[setup-patched-nsh] Patch applied cleanly:"
  git -C "${VENDOR_DIR}" diff --stat
else
  echo "[setup-patched-nsh] Clean base checkout ready (no patch file applied yet)."
fi
