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

## Compression & Seek Benchmarks

Measured on Apple Silicon (`cargo run --release -p nsh-replay-demo`, Zstd level 3, and `node --test web/tests/engine.test.mjs`):

| Session | Events | Pretty JSON | Compact JSON | `.nshrec.zst` (JSON+Zstd) | Ratio vs. Pretty | Rust Enc / Dec | Browser JS Decode | MsgPack+Zstd (ref) |
| :--- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `demo` (headless `nsh-core`) | 63 | 59,478 B | 28,416 B | **4,801 B** | **12.39×** (-91.9%) | 0.76 ms / 2.17 ms | ~2.6 ms | 4,631 B (12.84×) |
| `real-macos-demo` (AppKit) | 40 | 221,757 B | 96,461 B | **8,843 B** | **25.08×** (-96.0%) | 0.78 ms / 3.40 ms | ~2.1 ms | 8,210 B (27.01×) |

- **Format choice**: JSON+Zstd achieves ~96% of MessagePack+Zstd compression while keeping zero-dependency native `JSON.parse` inside the offline browser player (with vendored pure-JS RFC 8878 Zstd decompression, ~24 KiB, 0 CDN calls).
- **Random Seek accuracy & speed**: 100/100 deterministic random seeks match forward playback identically with **p50 = 0.016 ms**, **p95 = 0.028 ms**, **max = 0.115 ms** (checkpoint-indexed replay).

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

**TBD** — Open-source license (e.g. Apache-2.0 / MIT / AGPL-3.0) and canonical public repository ownership are pending maintainer sign-off prior to public release.
