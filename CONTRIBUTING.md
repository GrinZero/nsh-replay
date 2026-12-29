# Contributing to nsh-replay

Thanks for your interest in contributing to [`GrinZero/nsh-replay`](https://github.com/GrinZero/nsh-replay) (MIT License)! This guide covers local development, repository layout, test verification, and maintaining the optional macOS observer patch.

## Prerequisites

- **Rust** (stable toolchain, Edition 2024)
- **Node.js 22+** (uses built-in `node:test`; no `npm install` needed to build or run engine tests)
- **Playwright Chromium** (optional, only for running `web/tests/browser.smoke.mjs`)

## Repository Layout

```text
nsh-replay/
├── Cargo.toml
├── crates/
│   ├── nsh-replay-protocol/   # v2.0 schema, NSHR .nshrec.zst container, privacy policy, deterministic mirror & validator
│   ├── nsh-replay-recorder/   # ObservingMountSink, bounded writer thread, gap/checkpoint/ring eviction, atomic JSON & Zstd export
│   └── nsh-replay-demo/       # Real nsh-core::Core demo generator, .nshrec.zst converter & nsh-replay-bench stress CLI
├── examples/
│   └── macos-demo/            # Real macOS native AppKit + QuickJS TSX demo app
├── patches/
│   ├── nsh-macos-observer.patch     # Minimal opt-in PlatformObserver patch for nsh-platform-macos (5 files)
│   └── nsh-mount-observer.patch.md  # Design reference for Core-level read-only observer integration
├── scripts/
│   ├── setup-patched-nsh.sh   # Isolated checkout of longbridge/nsh@6a83ed73f into .nsh-vendor/ + patch apply
│   └── run-macos-demo.sh      # One-command macOS native demo launcher
├── web/
│   ├── src/                   # zstd.mjs (vendored fzstd + NSHR parser), engine.mjs, app.mjs, styles.css, template.html
│   ├── build.mjs              # Single-file offline player builder -> nsh-replay.html
│   └── tests/                 # engine.test.mjs (Node) & browser.smoke.mjs (Playwright Chromium)
├── demo.nshrec.json / .zst    # Headless real nsh-core::Core diagnostic session
├── real-macos-demo.nshrec.json / .zst  # Real macOS AppKit capture session
├── nsh-replay.html            # Built 100% offline single-file player
└── artifacts/                 # Visual verification screenshots
```

## Local Verification Loop

Run these commands before opening a pull request:

```sh
# 1. Rust protocol, container, privacy, ring-buffer, and recorder tests
cargo test --workspace

# 2. Regenerate demo traces and verify JSON vs Zstd benchmarks
cargo run -p nsh-replay-demo

# 2b. (Optional) Run the 5-minute release stress benchmark (hot path, heap delta, ring eviction, Zstd)
cargo run --release -p nsh-replay-demo --bin nsh-replay-bench

# 3. Rebuild the 100% offline single-file player
node web/build.mjs

# 4. Run Node engine, Zstd, trail, tree-outline, export, and 100x random seek tests
node --test web/tests/engine.test.mjs

# 5. (Optional, requires Chromium) End-to-end browser verification & zero-network audit
node web/tests/browser.smoke.mjs
```

Always commit the rebuilt `nsh-replay.html` when changing files under `web/src/`. CI checks `node web/build.mjs && git diff --exit-code nsh-replay.html`.

## Maintaining the macOS Observer Patch

`scripts/setup-patched-nsh.sh` checks out the pinned `longbridge/nsh` commit (`6a83ed73fcc82f3be54057e7eb786f47c81637b2`) into `.nsh-vendor/nsh` (gitignored) and applies `patches/nsh-macos-observer.patch`.

To edit the patch cleanly:

1. Run `./scripts/setup-patched-nsh.sh` (set `NSH_LOCAL_MIRROR=/path/to/local/nsh` to clone from a local mirror offline).
2. Make minimal edits inside `.nsh-vendor/nsh`.
3. Export the patch: `git -C .nsh-vendor/nsh diff > patches/nsh-macos-observer.patch`.
4. Verify clean re-application and compilation:
   ```sh
   ./scripts/setup-patched-nsh.sh
   cargo check --manifest-path examples/macos-demo/Cargo.toml
   ```

## Non-Negotiable Invariants

Every change must preserve these guarantees:

1. **Pre-channel privacy redaction**: Raw user text, input values, media URLs, and fine coordinates inside `MaskSubtree` must never cross into the recorder writer thread or trace files.
2. **Honest three-state evidence**: Distinguish *Engine Committed*, *Platform Applied*, and *On-Screen Display Unknown*. Never infer or silently recover UI state after a structural `gap`.
3. **100% offline player**: `nsh-replay.html` and exported `.replay.html` bundles must maintain strict CSP (`default-src 'none'; connect-src 'none'`), zero external CDN/network requests, and `textContent`-only DOM rendering.
4. **No local personal paths**: Never commit machine-specific home directory paths or secrets.
