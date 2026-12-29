# nsh-replay

**English** · [简体中文](README.zh-CN.md)

**Zero-Patch**, privacy-first, multi-surface session replay for native [NSH](https://github.com/longbridge/nsh) apps (**v0.1.3**, binary container `format_version = 3`) with compact `.nshrec.zst` archives, an L3 `nsh test --trace` redacting importer, and a 100% offline single-file HTML player.

`nsh-replay` v0.1.3 requires **0 lines patched in `longbridge/nsh`** and **no vendored engine setup scripts**. When a user reports *"I tapped Send and nothing happened"* or *"the streaming reply disappeared behind the keyboard"*, `nsh-replay` turns redacted local events into deterministic multi-window playback with transparent-overlay click-swallow diagnostics, explicit safe-area/keyboard occlusion lines, and honest source/evidence badges (**TSX L1**, **Native Probe L2**, **Dev Trace L3**, and read-only **Legacy v2**).

## 0-Patch Offline Player Preview

Rendered directly in headless Chromium from [`nsh-replay.html`](nsh-replay.html) with `default-src 'none'; connect-src 'none'` (0 external requests):

| Overlay Click-Swallow (L1+L2) · Keyboard Insets · Password Zero-Length | Multi-Surface Switcher (`Surface #2` Isolated Floating Panel) |
| :---: | :---: |
| ![Overlay Click-Swallow and Keyboard Occlusion](artifacts/v3-01-light-swallow-keyboard.png) | ![Multi-Surface Isolation Surface #2](artifacts/v3-02-surface2-floating.png) |

| Scroll Swipe Trail & Native Probe Z-Order (Dark) | Tree Outline & Offscreen Filter (Light) |
| :---: | :---: |
| ![Dark Mode Scroll Trail and Native Probe](artifacts/v3-03-dark-trails-scroll.png) | ![Tree Outline and Offscreen Filter](artifacts/v3-04-tree-offscreen.png) |

## Three-Layer 0-Patch Architecture

1. **L1 Cross-Platform TSX SDK (`packages/nsh-replay`) + Optional Zero-Patch `NodeRef` Bridge (`crates/nsh-replay-nshm`)**:
   - `SurfaceObserverRootProps` wraps `AppWindow`, `Popup`, and `Modal` roots with deterministic `testID="nsh-surface:<surfaceId>"`. When `enabled === false`, `onTouchStartCapture` is explicitly `undefined` (zero cross-bridge capture dispatch).
   - Optional 6-line native module (`nsh-replay-nshm`) wraps upstream NSH's public `NodeRef(pub NodeId)` FFI (`identify(view: NodeRef) -> u32`) to resolve numeric `event.target` to exact `(surface_id, node_id, generation)` bindings, gracefully falling back to pure-TSX geometry heuristics when absent.
   - Composition-safe `wrapScroll`, `wrapPress`, and `wrapInput` (short-circuits `secure`/`masked`/`imeComposing` before reading `value.length`, emitting only an idempotent `{ redacted: true }` marker).
   - Explicit `computeEffectiveBottomInset(safeAreaBottom, keyboardOverlap) = Math.max(safeAreaBottom, keyboardOverlap)` — never double-subtracts.

2. **L2 Pluggable On-Demand Read-Only `PlatformProbe` (`crates/nsh-replay-recorder/src/probe`)**:
   - Non-blocking, single-flight per `surface_id`, timeout-budgeted, `epoch`-verified, and redacted in-place before enqueuing. Zero persistent accessibility/UIA listeners.
   - **Default (`NoopPlatformProbe`)**: Zero platform dependencies — compiles cleanly out of the box on Linux CI, macOS, and Windows.
   - **macOS (`AppKitProbe`)**: Read-only `NSView` tree traversal matching `"nsh-surface:<id>"`, flipped logical Points conversion, skipping `NSSecureTextField` / `MaskSubtree` interiors.
   - **iOS (`UiKitProbe` contract + geometry helpers)**: `V.convertRect(V.bounds, toView: R) - R.bounds.origin` alignment (immune to keyboard pan), container+editor merging for `UITextField`/`UITextView`, `isSecureTextEntry` zero-length interception.
   - **Windows (`windows-uia` feature slot)**: Dedicated background `COINIT_MULTITHREADED` MTA thread on-demand `IUIAutomation` snapshot (create -> snapshot -> immediate `Drop` so `UiaClientsAreListening()` stays `false`). See [`docs/WINDOWS_ADAPTER_CONTRACT.md`](docs/WINDOWS_ADAPTER_CONTRACT.md) for the complete Windows adapter contract.

3. **L3 Dev / CI `nsh test --trace` Redacting Importer (`import-trace`)**:
   - Strictly parses real `nsh test --trace` output (`── <step>: <N> items` + 3-space indented items), stripping raw step arguments, `Text` strings/lengths, and `InputValue` plaintext/edit counts at the first parse layer before emitting `.nshr` (`format_version = 3`) files marked `source = trace_model_l3` / `evidence = trace_model`.

## Quick Start

Requires stable **Rust** (Edition 2024) and **Node.js 22+**.

```sh
# 1. Run full workspace tests & clippy (zero upstream NSH dependencies!)
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

# 2. Run L1 TSX SDK & Offline Replay Engine tests
node --test packages/nsh-replay/tests/*.test.mjs
node --test web/tests/engine.test.mjs

# 3. Generate multi-surface & Dev Trace L3 demos (.nshrec.json + .nshrec.zst, format_version = 3)
cargo run -p nsh-replay-demo

# 4. Import and redact an `nsh test --trace` stream into a format_version = 3 archive
cargo run -p nsh-replay-demo -- import-trace --target ios --nsh-rev 0.11.1 --input trace.txt --output failure.nshrec.zst

# 5. Open the 100% offline single-file player (supports format_version = 3, legacy v2 read-only, and local .trace files)
open nsh-replay.html
```

See [`examples/zero-patch-chat/`](examples/zero-patch-chat/) for a complete zero-patch TSX integration example.

## Honest Privacy & Protocol Guarantees

> **Versioning note**: Project `nsh-replay` `v0.1.3` uses the binary container `format_version = 3` (`.nshr` / `.nshrec.zst`, with read-only compatibility for legacy `format_version = 2`).

| Guarantee | Behavior in `v0.1.3` (`format_version = 3`) |
| :--- | :--- |
| **Honest privacy boundary** | **Production SDK (L1/L2)** performs structured redaction at capture ingress—ring buffers and exported files never contain user plaintext or arbitrary free strings. **Dev L3 (`import-trace`)** receives raw test stdout containing plaintext and strips it at the first parse layer before emitting redacted `format_version = 3` output. |
| **Zero password-length leakage** | `char_len: Option<u32>` defaults to `None` (omitted from JSON; **never** replaced with `0`). Secure/masked/IME/`MaskSubtree` inputs short-circuit before reading length and suppress per-keystroke cadence, verified by differential tests proving 1-char vs 64-char passwords emit byte-identical output. |
| **Multi-surface isolation** | Every node, layout, touch, scroll, inset, native snapshot, spatial privacy index entry, and `Keyframe` is partitioned by `(surface_id, epoch, node_id, generation)`. Cross-surface parent references are rejected at validation. |
| **Dynamic runtime start/stop** | No startup-only `needs_tree_order`. Toggling `start_capture()` at any time increments `epoch` and immediately synthesizes a self-contained initial `Keyframe` from live safe metadata, backed by a bounded Flight Recorder ring buffer. |
| **Honest evidence levels** | Production `format_version = 3` never fabricates unavailable engine `MountBatch` commit-to-apply latency. Every event carries explicit `source` (`tsx_l1`, `native_probe_l2`, `trace_model_l3`, `legacy_v2`) and `evidence` (`observed`, `inferred`, `unknown`, `partial`, `trace_model`, `legacy_v2`). |

## Honest Three-State A / B / C Benchmarks

Measured on **Apple Silicon macOS · Rust Edition 2024 `--release`** via `cargo run --release -p nsh-replay-demo --bin nsh-replay-bench` (10 rounds × 1,000 ticks = 10,000 ticks per group; exact Rust heap delta tracked via a custom `#[global_allocator]`):

### 1. Identical-Workload A / B / C Comparison

| Group | p50 (µs) | p95 (µs) | p99 (µs) | Mean (µs) | Δ vs Group A (p50 / p95 / mean) | Δ Heap (KiB) |
| :--- | ---: | ---: | ---: | ---: | :--- | ---: |
| **A · No-SDK Baseline** | 0.042 | 0.084 | 0.125 | 0.062 | baseline | 78.1 |
| **B1 · SDK Off (Dormant)** | 0.084 | 0.125 | 0.166 | 0.113 | `+0.042 / +0.041 / +0.051 µs` | 87.3 |
| **B2 · SDK Off (RegistryReady)** | 0.208 | 0.250 | 0.292 | 0.203 | `+0.166 / +0.166 / +0.141 µs` | 78.1 |
| **C1 · Recording Active (L1)** | 0.334 | 0.625 | 0.875 | 0.383 | `+0.292 / +0.541 / +0.320 µs` | 6,275.2 |
| **C2 · Recording Active (L1+L2)** | 0.209 | 0.458 | 0.708 | 0.275 | `+0.167 / +0.374 / +0.213 µs` | 6,345.1 |

### 2. Continuous 5-Minute Flight Recorder Ring & Archive Codec (Group C3)

Simulates **360 s** of logical time feeding the default **5-minute / 16 MiB** ring buffer (`queue_capacity = 512`), retaining a **299.90 s** sliding window:

| Metric | Measured (`--release`) | Budget / Notes |
| :--- | :--- | :--- |
| Retained events / evictions | **9,029** events · **5** evicted keyframes · **0** gaps | 299.90 s sliding window, 0 canary leaks |
| Steady / Peak / Export heap delta | **6.74 MiB** steady · **6.77 MiB** peak · **6.82 MiB** export peak | Budget `<= 16.00 MiB` (**PASS**) |
| Archive compression (Zstd L3) | Compact JSON **2,432.79 KiB** → `.nshrec.zst` **87.57 KiB** | **27.78×** compression (`-96.4%`) |
| Export & decode latency | `finish()` 15.53 ms · Zstd encode **4.80 ms** · decode+validate **18.56 ms** | Random seek (100×, 2 surfaces): p50 **0.015 ms**, p95 **0.050 ms** |

> **Honest benchmark boundary**: These figures measure the Rust recorder hot-path, standby registry, spatial privacy index, ring eviction, and archive codec under a deterministic synthetic workload on desktop Apple Silicon. Real-device GPU/UI FrameTime and platform-specific `AppKit`/`UIKit`/`Windows MTA UIA` probe costs must be measured separately on target devices with OS frame profilers.

## Contributing & License

- Repository layout, testing, and Windows adapter handoff: [`CONTRIBUTING.md`](CONTRIBUTING.md) & [`docs/WINDOWS_ADAPTER_CONTRACT.md`](docs/WINDOWS_ADAPTER_CONTRACT.md).
- Licensed under the [MIT License](LICENSE) — Copyright (c) 2026 GrinZero.
