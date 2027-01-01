# AGENTS.md

Repository verification commands and coding conventions for `GrinZero/nsh-replay`.
All commands below match `.github/workflows/ci.yml` and `CONTRIBUTING.md`.

## Local Verification Commands

### 1. Rust Workspace Checks (Linux, macOS, Windows)

Run on every change before pushing:

```sh
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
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
if git grep -nE '(/U[s]ers/|/h[o]me/[a-zA-Z0-9._-]+/)' -- ':!.github/workflows/ci.yml'; then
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

## Hard Privacy & Architecture Rules

1. **Zero password-length leakage**: Never emit `charLen` (not even `0`) for `secure`, `masked`, `imeComposing`, or `MaskSubtree` inputs.
2. **Zero host patches**: Never add upstream NSH source patches or `.nsh-vendor` scripts to the repository.
3. **Zero personal paths**: Never commit personal home-directory absolute paths.
4. **Zero network requests in `nsh-replay.html`**: Keep `default-src 'none'; connect-src 'none'` intact.
