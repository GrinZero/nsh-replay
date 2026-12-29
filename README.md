# nsh-replay

**English** · [简体中文](README.zh-CN.md)

Structured, privacy-first session replay for native [NSH](https://github.com/longbridge/nsh) apps (Protocol v2.0) with compact `.nshrec.zst` archives and a 100% offline single-file HTML player.

When a user reports *"I tapped Send and nothing happened"*, `nsh-replay` turns a redacted local recording into deterministic UI playback—showing the last verified tap, smooth pointer/scroll trails, concurrent request marks, collapsible UI tree state, and honest evidence boundaries (**Engine Committed**, **Platform Applied**, **Display Unknown**, and **Evidence Gap**).

## Native Window vs. Offline Replay

Real macOS AppKit capture (`nsh-platform-macos` + QuickJS TSX) replayed deterministically in [`nsh-replay.html`](nsh-replay.html) with zero network requests:

| Real macOS Native NSH Window | 100% Offline Single-File Replay |
| :---: | :---: |
| ![Real macOS Native NSH Window](artifacts/06-real-macos-main.png) | ![Offline Replay of macOS Capture](artifacts/09-replay-real-main.png) |

| Collapsible Tree Outline & Offscreen Filter (Light) | Smooth Virtual Cursor & Scroll Swipe Trails (Dark) |
| :---: | :---: |
| ![Tree Outline and Offscreen Filter](artifacts/13-tree-outline-light.png) | ![Virtual Cursor and Scroll Swipe Trails](artifacts/14-trails-dark.png) |

## Quick Start

Requires stable **Rust** (Edition 2024) and **Node.js 22+**.

```sh
# 1. Generate redacted demo traces (.nshrec.json + .nshrec.zst) from real nsh-core::Core
cargo run -p nsh-replay-demo

# 2. Open the zero-network single-file player (import any .nshrec.zst or .nshrec.json)
open nsh-replay.html

# 3. (Optional, macOS) Launch the real native NSH Demo App with opt-in observer patch
./scripts/run-macos-demo.sh
```

Convert any `.nshrec.json` file to a verified `.nshrec.zst` archive (`NSHR` magic + protocol version + IEEE CRC32 + Zstd payload):

```sh
cargo run -p nsh-replay-demo -- --convert real-macos-demo.nshrec.json real-macos-demo.nshrec.zst
```

Inside [`nsh-replay.html`](nsh-replay.html), use **导出独立 HTML** (Export Standalone HTML) in the top bar to package the currently loaded redacted session into a standalone `.replay.html` file that anyone can double-click and inspect offline.

## Benchmarks (Compression, Seek & 5-Minute Release Stress)

Measured on **Apple M2 Max · macOS 26.6.2 · rustc 1.99.1 · Node.js v24.14.0** (`--release`, Zstd level 3):

### Archive Compression & Random Seek

Reproduce with `cargo run --release -p nsh-replay-demo` and `node --test web/tests/engine.test.mjs`:

| Session | Events | Pretty JSON | Compact JSON | `.nshrec.zst` (JSON+Zstd) | Ratio vs. Pretty | Rust Enc / Dec | Browser JS Decode | MsgPack+Zstd (ref) |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `demo` (headless `nsh-core`) | 63 | 59,478 B | 28,416 B | **4,806 B** | **12.38×** (-91.9%) | 0.54 ms / 1.29 ms | ~2.6 ms | 4,629 B (12.85×) |
| `real-macos-demo` (AppKit) | 40 | 221,757 B | 96,461 B | **8,855 B** | **25.04×** (-96.0%) | 0.53 ms / 2.30 ms | ~2.1 ms | 8,203 B (27.03×) |

- **Format choice**: JSON+Zstd achieves ~96% of MessagePack+Zstd compression while keeping zero-dependency native `JSON.parse` inside the offline browser player (with vendored pure-JS RFC 8878 Zstd decompression, ~24 KiB, 0 CDN calls).
- **Random Seek accuracy & speed**: 100/100 deterministic random seeks match forward playback identically with **p50 = 0.015 ms**, **p95 = 0.027 ms**, **max = 0.157 ms** (checkpoint-indexed replay).

### 5-Minute Release Stress Benchmark

Reproduce with `cargo run --release -p nsh-replay-demo --bin nsh-replay-bench` (memory measured via a custom Rust `#[global_allocator]` tracking exact live and peak heap delta above the pre-recorder baseline):

#### 1. Hot-Path Batch Recording (`ObservingMountSink` Synchronous Redaction + Enqueue)

| Workload | Batches / Size | p50 | p95 | p99 | max | Budget |
| :--- | :--- | ---: | ---: | ---: | ---: | :--- |
| Streaming small batches | 2,000 batches (5–7 items/batch, avg 5.7) | **0.003 ms** (2.8 µs) | **0.004 ms** (4.4 µs) | **0.007 ms** (7.0 µs) | 0.023 ms (22.8 µs) | `p95 <= 0.500 ms` (**PASS**) |
| 500-node mount burst | 30 rounds (500 created nodes / 2,169 items) | **0.747 ms** | **1.524 ms** | — | 3.274 ms | 0 gaps |

#### 2. Continuous 5-Minute High-Pressure Session

Simulates **360 s** of logical time (10 Hz streaming `nsh-core` commits + 30 Hz continuous scroll + 15 Hz pointer trails + periodic taps/inputs/marks/viewport toggles + 15 s checkpoints) feeding the default **5-minute / 16 MiB** ring buffer (`queue_capacity = 512`), retaining a full **299.98 s** sliding window:

| Metric | Measured (`--release`) | Notes / Budget |
| :--- | :--- | :--- |
| Session counts | **3,673** committed batches · **19,469** retained events | 24 checkpoints emitted (20 retained, **4** ring-evicted), **0** unexpected `gap`s, 0 privacy leaks |
| Recording steady resident heap | **12.41 MiB** (recording peak: 12.48 MiB) | Exact Rust heap delta; budget `<= 16.00 MiB` (**PASS**, reduced from 18.89 MiB via enum boxing & `VecDeque` ring) |
| Export transient peak heap | **12.58 MiB** (`finish()` + `.nshrec.zst` encode) | Reduced **-75.4%** from 51.09 MiB via zero-copy `into_trace()` + streaming CRC32/Zstd |
| Export size (5-min window) | Compact JSON **9.80 MiB** (10,271,903 B) → `.nshrec.zst` **452.92 KiB** (463,788 B) | **22.15×** compression (**-95.5%**) at Zstd level 3 |
| Export & decode latency | Compact JSON 17.93 ms · `.nshrec.zst` encode **23.80 ms** · decode + validate **109.95 ms** | `finish()` checksums + trace assembly: 98.25 ms |

> **Honest benchmark boundary**: These figures come from an **offline synthetic high-frequency workload** driven by real `nsh_core::Core` + `ObservingMountSink` + `ManualClock` on desktop Apple Silicon. They verify recorder hot-path cost, ring-buffer memory ceiling, eviction, and archive codec throughput—not end-to-end native iOS/macOS rendering `FrameTime` or GPU compositing latency.

## Privacy & Three-State Evidence Guarantees

| Guarantee | Behavior in Protocol v2.0 |
| :--- | :--- |
| **Default-deny text redaction** | Strict precedence `MaskSubtree > MaskText > SafeStatic`. Raw text is redacted synchronously before crossing into the writer thread; only exact allowlisted static UI labels survive. |
| **Zero-plaintext inputs** | Native `Input` records `{ len, composing, secure }` only—never raw keystrokes, values, or placeholders. |
| **Zero fine coords in `MaskSubtree`** | Inner child nodes are stripped; continuous `pointer` trail samples inside `MaskSubtree` are dropped completely; discrete taps snap to the outer container center (`masked: true`). |
| **Static enum business marks** | Business marks only accept compile-time enum pairs (`namespace + code + request?`). Arbitrary free text or business JSON is forbidden. |
| **Honest three-state evidence** | Separately attests **Engine Committed** (`commit`), **Platform Applied** (`applied`), and **On-Screen Display Unknown**. On bounded-queue overflow, writes an explicit `gap` and halts delta inference instead of silently recovering from corrupted state. |
| **100% offline player CSP** | Enforces `default-src 'none'; connect-src 'none'`, renders exclusively via `textContent`, and validates CRC32, bounds, cycles, and truncation on import. |

## Host Integration & Minimal macOS Patch

- **Zero-invasion default (`nsh-engine`)**: Wrap any `MountSink` with `ObservingMountSink<S>`—**0 lines changed** in `nsh-core` or `nsh-engine` (pinned to `longbridge/nsh` `6a83ed73f`, NSH `0.11.1`). See [`patches/nsh-mount-observer.patch.md`](patches/nsh-mount-observer.patch.md) for direct `Core` integration.
- **Opt-in macOS platform hooks**: [`patches/nsh-macos-observer.patch`](patches/nsh-macos-observer.patch) adds a disabled-by-default `PlatformObserver` trait across 5 files in `nsh-platform-macos` (single relaxed atomic guard when off) to capture `on_commit`, `on_applied`, `on_tap`, `on_pointer_move`, `on_pointer_scroll`, `on_scroll`, `on_viewport`, and pre-redacted `on_input_state`.

## Caveats

- v2.0 records structured UI geometry, styles, scroll offsets, throttled pointer trails, and redacted text—not raw pixels, GPU shaders, WebView DOMs, or video frames (rendered as explicit redacted placeholders).
- Platform confirmation proves the UI thread applied a `MountBatch`; physical display compositing remains explicitly reported as *Unknown*.
- Standalone `.nshrec.zst` browser decoding currently supports the default `JSON + Zstd` container encoding (`encoding = 1`); `MessagePack + Zstd` (`encoding = 2`) is supported by the Rust crates for size/speed benchmarking.

## Contributing

Repository layout, test suites, CI consistency rules, and macOS patch maintenance live in [`CONTRIBUTING.md`](CONTRIBUTING.md).

## License

Licensed under the [MIT License](LICENSE) — Copyright (c) 2026 GrinZero.
Canonical repository: [https://github.com/GrinZero/nsh-replay](https://github.com/GrinZero/nsh-replay).
