# Agent Guidelines for `nsh-replay`

This repository implements the **0-Patch** `nsh-replay` (`v0.0.3`, binary container `format_version = 3`) workspace across Rust crates (`crates/`), the L1 TSX SDK (`packages/nsh-replay/`), and the pure offline single-file HTML player (`web/` -> `nsh-replay.html`).

## Git Hooks

Configure the tracked Git hooks once per local clone so `.githooks/pre-commit` automatically checks Rust formatting (when `.rs` files are staged) and personal absolute path hygiene before every commit:

```sh
git config core.hooksPath .githooks
```

Do not bypass hooks (`--no-verify`) or weaken CI/hook checks.

## Local CI Verification Commands

Before committing or opening a pull request, run the full set of checks enforced by the `verify` job in `.github/workflows/ci.yml`:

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

If `cargo fmt --all -- --check` reports formatting drift, fix it with:

```sh
cargo fmt --all
```

## Repository Guardrails

- **0-Patch architecture**: Never add upstream `longbridge/nsh` source patches or `.nsh-vendor` scripts.
- **Zero password-length leakage**: Never emit `charLen` (not even `0`) for `secure`, `masked`, `imeComposing`, or `MaskSubtree` inputs.
- **Zero personal paths**: Never commit local home-directory absolute paths.
- **Offline player bundle**: Whenever `web/src/` changes, rebuild `nsh-replay.html` via `node web/build.mjs` and keep `default-src 'none'; connect-src 'none'` intact.
- **Zero extra runtime toolchains**: Keep hooks and CI checks zero-dependency (POSIX `sh`, Rust toolchain, Node.js 22+).
