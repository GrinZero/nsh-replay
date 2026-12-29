# Windows `PlatformProbe` Adapter Contract (`nsh-replay` 0-Patch v3.0)

This specification defines the exact handoff contract for implementing the Windows L2 on-demand `IUIAutomation` probe (`crates/nsh-replay-recorder/src/probe/windows.rs`, gated by `#[cfg(all(target_os = "windows", feature = "windows-uia"))]`) so the Windows implementation integrates cleanly into `GrinZero/nsh-replay` with zero upstream NSH source patches.

## 1. Crate & Slot Location

- **Trait & Driver**: [`crates/nsh-replay-recorder/src/probe/mod.rs`](../crates/nsh-replay-recorder/src/probe/mod.rs) (`PlatformProbe`, `ProbeDriver`, `ProbeRequest`, `ProbeBudget`, `SurfaceSnapshot`, `ProbeNode`, `ProbeHit`, `ProbeError`)
- **Windows Module Slot**: [`crates/nsh-replay-recorder/src/probe/windows.rs`](../crates/nsh-replay-recorder/src/probe/windows.rs) (`WindowsUiaProbe`, `physical_px_rect_to_logical_points`, `parse_uia_surface_automation_id`)
- **Cargo Feature**: `windows-uia` in `crates/nsh-replay-recorder/Cargo.toml` (keep default builds zero-Windows-SDK so Linux/macOS CI compiles unconditionally; add Windows crates under `[target.'cfg(target_os = "windows")'.dependencies]`).

## 2. Five Mandatory Windows UIA Redlines

1. **NEVER invoke `IUIAutomation` on the UI main thread (guaranteed deadlock)**:
   - Every `WindowsUiaProbe::request_snapshot` and `probe_hit` call MUST execute inside a dedicated background worker thread initialized with `CoInitializeEx(None, COINIT_MULTITHREADED)` (MTA).
   - Never run `IUIAutomation` on an STA UI thread handling `WM_GETOBJECT`.
   - Enforce `req.budget.timeout_ms` (recommended `200..500 ms`); if exceeded, stop traversal cleanly and return `partial = true` or `Err(ProbeError::Timeout)`.

2. **NEVER hold persistent UIA listeners or long-lived `IUIAutomation` instances**:
   - Create the `IUIAutomation` COM client **inside** the on-demand snapshot call, collect the bounded `Vec<ProbeNode>` snapshot, and **immediately `Drop` the client + `CoUninitialize()`** before returning.
   - When idle or recording is OFF (`enabled === false`), `UiaClientsAreListening()` MUST remain `false` so NSH Windows incurs zero extra UIA tree-diff cost.

3. **Window validity & first-frame rAF guard + deterministic surface matching**:
   - Activate probing only after the surface root has rendered at least one frame.
   - Before traversing any `HWND` belonging to the current process (`EnumWindows` filtered by `GetWindowThreadProcessId == GetCurrentProcessId()`), verify `IsWindow(hwnd) && IsWindowVisible(hwnd) && !IsIconic(hwnd)`.
   - Match the target `SurfaceId` using `req.root_marker` (`"nsh-surface:<surface_id>"`) against UIA `AutomationId` (`UIA_AutomationIdPropertyId`). If no owned visible window matches, return `Err(ProbeError::SurfaceNotFound(req.root_marker))`.

4. **Mixed-DPI coordinate normalization to top-left logical Points**:
   - Query the window client origin in screen physical pixels (`ClientToScreen(hwnd, &mut POINT { x: 0, y: 0 })`) and per-monitor scale factor (`GetDpiForWindow(hwnd) as f32 / 96.0`).
   - Convert every UIA `BoundingRectangle` (`[left, top, right, bottom]` physical pixels) via `windows::physical_px_rect_to_logical_points(screen_ltrb_px, client_origin_px, scale_factor)` so every `ProbeNode.frame` is top-left logical Points matching NSH TSX `pageX/pageY`.

5. **Zero plaintext and zero password-length reads**:
   - NEVER query `ValuePattern.CurrentValue`, `TextPattern`, `Name` (unless strictly static role), or character length on any UIA element.
   - Query `UIA_IsPasswordPropertyId` first: if `true` (or if `AutomationId` matches a sensitive marker), set `ProbeNode.is_secure_input = true`, **do NOT descend into children**, and let `ProbeDriver::redact_probe_snapshot` enforce `PrivacyLevel::MaskSubtree`.
   - Note: Transparent `<View>` overlays without semantics may be flattened out of Windows UIA. For click-swallow diagnostics on Windows, rely primarily on L1 `onTouchStartCapture` + `NodeRef` (`nsh-replay-nshm`), using UIA `ElementFromPoint` in `probe_hit` as a modal/top-level HWND fallback.

## 3. Capabilities Declaration

```rust
ProbeCapabilities {
    read_only_tree: true,
    hit_test: true,          // ElementFromPoint modal/HWND fallback
    insets: false,           // Reported by L1 TSX viewport/windowSize
    scroll_state: false,     // Reported by L1 TSX wrapScroll
    runs_on_main_thread: false,
    background_mta_only: true,
}
```

## 4. Acceptance Verification Checklist (on Windows Host)

- [ ] `cargo test --workspace` passes on Windows with default features (`NoopPlatformProbe`).
- [ ] `cargo test --workspace --features nsh-replay-recorder/windows-uia` passes on Windows.
- [ ] Idle check: `UiaClientsAreListening()` returns `false` before `start_capture()` and returns `false` again after each on-demand snapshot completes.
- [ ] Mixed-DPI check (100% + 150% / 200% monitors): `ProbeNode.frame` aligns within `±1 pt` of L1 TSX `measure()` / `pageX/pageY`.
- [ ] Password check: `UIA_IsPasswordPropertyId == true` produces `is_secure_input = true`, zero child nodes, and byte-identical redacted output for 1-char vs 32-char passwords.
- [ ] Stale epoch check: `ProbeDriver` discards delayed snapshots whose `epoch != recorder.current_epoch()`.
- [ ] No deadlock under 100 rapid sequential snapshot calls while UI thread is actively animating.
