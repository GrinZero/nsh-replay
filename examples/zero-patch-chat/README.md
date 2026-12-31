# Zero-Patch Chat Example (`nsh-replay` v0.0.3)

This example demonstrates integrating `nsh-replay` v0.0.3 (binary container `format_version = 3`) into an upstream NSH app with **0 lines patched in `longbridge/nsh`** and **no `.nsh-vendor` setup scripts**.

## What It Demonstrates

1. **Disabled-state zero capture overhead**: `SurfaceObserverRootProps(replay, 1)` sets `testID="nsh-surface:1"` and leaves `onTouchStartCapture === undefined` while recording is off.
2. **Dynamic runtime start/stop**: Toggling `replay.start()` / `replay.stop()` mid-session increments `epoch` and immediately synthesizes a self-contained initial `Keyframe`.
3. **Optional zero-patch `NodeRef` bridge**: When the host registers `crates/nsh-replay-nshm`'s 6-line `ReplayIds::identify(view: NodeRef) -> u32` module, `useReplayTarget` resolves numeric `event.target` to exact `(surface_id, node_id, generation)` bindings; without it, the SDK falls back to pure-TSX geometry heuristics.
4. **Zero password-length leakage**: `wrapInput(..., { secure: true, masked: true })` short-circuits before reading `value.length` and emits only an idempotent `{ redacted: true }` marker.
5. **Safe insets calculation**: `computeEffectiveBottomInset(safeAreaBottom, keyboardOverlap)` computes `Math.max(safe, kb)` without double-subtracting.
