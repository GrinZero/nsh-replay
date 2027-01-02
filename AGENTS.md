# Agent Guidelines for `nsh-replay`

This repository implements the **0-Patch** `nsh-replay` (`v0.0.3`, binary container `format_version = 3`) workspace across Rust crates (`crates/`), the L1 TSX SDK (`packages/nsh-replay/`), and the pure offline single-file HTML player (`web/` -> `nsh-replay.html`).
All verification commands below match `.github/workflows/ci.yml` and `CONTRIBUTING.md`.

## Git Hooks

Configure the tracked Git hooks once per local clone so `.githooks/pre-commit` automatically checks Rust formatting (when `.rs` files are staged) and personal absolute path hygiene before every commit:

```sh
git config core.hooksPath .githooks
```

Do not bypass hooks (`--no-verify`) or weaken CI/hook checks.

## Local Verification Commands

### 1. Rust Workspace Checks (Linux, macOS, Windows)

Run on every change before pushing:

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

If `cargo fmt --all -- --check` reports formatting drift, fix it with:

```sh
cargo fmt --all
```

### 2. Windows-Only UIA Feature Checks

When modifying Windows probe code (`crates/nsh-replay-recorder/src/probe/windows.rs`) or running on a Windows host (see `docs/WINDOWS_ADAPTER_CONTRACT.md`):

```sh
cargo clippy --workspace --all-targets --features nsh-replay-recorder/windows-uia -- -D warnings
cargo test --workspace --features nsh-replay-recorder/windows-uia
```

Keep default Cargo builds free of Windows SDK dependencies so Linux and macOS builds stay unconditional.

### 3. Node SDK, Offline Engine & Bundle Consistency

```sh
node --test packages/nsh-replay/tests/*.test.mjs
node --test web/tests/engine.test.mjs
node web/build.mjs && git diff --exit-code nsh-replay.html
```

### 4. Repository Hygiene Check (No Personal Absolute Paths)

```sh
if git grep -nE '(/U[s]ers/|/h[o]me/[a-zA-Z0-9._-]+/)' -- ':!.github/workflows/ci.yml' ':!.githooks/pre-commit'; then
  echo "ERROR: Personal absolute path detected in tracked files."
  exit 1
fi
```

### 5. Headless Chromium Browser Smoke Test

Verify offline player CSP (`default-src 'none'`), zero external network requests, password redaction, Zstd import, and standalone HTML export:

```sh
node web/tests/browser.smoke.mjs
```

Optional environment variables:

- `PLAYWRIGHT_CHROMIUM_EXECUTABLE_PATH`: override the Chromium binary path (checked before platform Playwright cache directories and Playwright's managed Chromium binary).
- `NSH_REPLAY_ARTIFACTS_DIR`: write smoke screenshots to a custom directory (for example `NSH_REPLAY_ARTIFACTS_DIR=/tmp/nsh-replay-smoke node web/tests/browser.smoke.mjs`) instead of overwriting tracked files under `artifacts/`. When `CI` is set, screenshots default to a temporary directory automatically.

If `playwright-core` is not installed in `node_modules/`, install it temporarily without modifying tracked files:

```sh
npm install --no-save --no-package-lock playwright-core
./node_modules/.bin/playwright-core install chromium
```

## Repository Guardrails

- **0-Patch architecture**: Never add upstream `longbridge/nsh` source patches or `.nsh-vendor` scripts.
- **Zero password-length leakage**: Never emit `charLen` (not even `0`) for `secure`, `masked`, `imeComposing`, or `MaskSubtree` inputs.
- **Zero personal paths**: Never commit local home-directory absolute paths.
- **Offline player bundle**: Whenever `web/src/` changes, rebuild `nsh-replay.html` via `node web/build.mjs` and keep `default-src 'none'; connect-src 'none'` intact (zero network requests).
- **Zero extra runtime toolchains**: Keep hooks and CI checks zero-dependency (POSIX `sh`, Rust toolchain, Node.js 22+).
