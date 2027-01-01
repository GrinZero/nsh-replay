# Contributing to `nsh-replay`

Thank you for contributing to `GrinZero/nsh-replay` (`v0.0.3`)! This project follows a **0-Patch architecture** (using binary container `format_version = 3`) — all crates, SDKs, CLI tools, and the offline player build and pass CI with **zero modifications to upstream `longbridge/nsh`**.

## Repository Layout

```text
crates/
  nsh-replay-protocol/   # Binary container format_version = 3 schema, SpatialPrivacyIndex, validator, NSHR Zstd container, v2 read-only upgrade, L3 trace importer
  nsh-replay-recorder/   # Multi-surface dynamic start/stop recorder + pluggable PlatformProbe (Noop / macOS AppKit / iOS UIKit / Windows MTA UIA slot)
  nsh-replay-nshm/       # Zero-patch NodeRef(pub NodeId) -> u32 native module bridge contract
  nsh-replay-demo/       # CLI (`import-trace`, `convert`, `validate`, demo generator) + honest A/B/C benchmark (`nsh-replay-bench`)
packages/
  nsh-replay/            # Cross-platform L1 TSX SDK (`SurfaceObserverRootProps`, `useReplayTarget`, `wrapScroll`, `wrapInput`, `wrapPress`)
examples/
  zero-patch-chat/       # Zero-patch TSX integration example
docs/
  WINDOWS_ADAPTER_CONTRACT.md  # Windows MTA on-demand IUIAutomation adapter handoff spec
web/
  src/                   # Pure offline player sources (`engine.mjs`, `zstd.mjs`, `app.mjs`, `styles.css`, `template.html`)
  tests/                 # Node engine tests (`engine.test.mjs`) & headless Chromium smoke (`browser.smoke.mjs`)
  build.mjs              # Single-file bundler producing `nsh-replay.html`
```

## Local Git Hooks

Enable the tracked pre-commit hook once per clone to catch Rust formatting drift and personal absolute paths before committing:

```sh
git config core.hooksPath .githooks
```

## Verification Checklist Before Pushing

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
node --test packages/nsh-replay/tests/*.test.mjs
node --test web/tests/engine.test.mjs
node web/build.mjs && git diff --exit-code nsh-replay.html
if git grep -nE '(/[U]sers/|/home/[a-zA-Z0-9._-]+/)' -- ':!.github/workflows/ci.yml' ':!.githooks/pre-commit'; then
  echo "ERROR: Personal absolute path detected in tracked files."
  exit 1
fi
```

To run the headless Chromium visual smoke test (generates updated screenshots under `artifacts/`):

```sh
node web/tests/browser.smoke.mjs
```

## Hard Privacy & Hygiene Rules

1. **Zero password-length leakage**: Never emit `charLen` (not even `0`) for `secure`, `masked`, `imeComposing`, or `MaskSubtree` inputs. Differential tests must prove short and long passwords produce byte-identical output.
2. **Zero host patches**: Never add upstream NSH source patches or `.nsh-vendor` scripts to the main branch.
3. **Zero personal paths**: Never commit personal home-directory absolute paths. CI enforces this via `git grep`.
4. **Zero network requests in `nsh-replay.html`**: Keep `default-src 'none'; connect-src 'none'` intact.
