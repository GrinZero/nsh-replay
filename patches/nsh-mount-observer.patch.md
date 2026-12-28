# NSH Host Mount Observer Patch Design (Read-Only Reference)

> **Target Upstream Baseline**: `longbridge/nsh` (`upstream/main` `6a83ed73f` / local checkout `1a0f0f66d`)  
> **Scope**: Zero-invasion `ObservingMountSink<S: MountSink>` already works with **zero changes** to `nsh-core` or `nsh-engine`. This patch is only required if a standard host prefers registering an optional read-only observer directly on `nsh-engine::Engine` or `nsh-core::Core::commit` rather than wrapping its `MountSink`.

## 1. Preferred Path (Zero Upstream Changes)

In `nsh-engine/src/lib.rs`, every settled UI turn exits `State::submit_mount` into the host's `dyn MountSink`:

```rust
let sink = ObservingMountSink::new(platform_mount_sink, recorder.clone());
// Pass `sink` to `nsh_engine::Engine::spawn(...)`.
```

Benefits:
- **0 lines changed** in `nsh-core` / `nsh-engine`.
- Automatically enables `MountSink::needs_tree_order() -> true` when recording is attached.
- Captures both `submit` and `submit_with_content_height`.
- Platform UI thread pairs each batch ID with `recorder.record_applied(&[batch_id])` after UIKit/Android applies the batch.

## 2. Optional Minimal Read-Only Observer Patch (For Hosts Without Custom MountSink Wrapping)

If a host constructs `nsh_core::Core` directly (outside `nsh-engine`) or wants an explicit lifetime-scoped observer handle on `Core`, the minimal read-only patch is ~22 lines across `crates/nsh-core/src/core/mod.rs`:

```diff
diff --git a/crates/nsh-core/src/core/mod.rs b/crates/nsh-core/src/core/mod.rs
--- a/crates/nsh-core/src/core/mod.rs
+++ b/crates/nsh-core/src/core/mod.rs
@@ -1576,6 +1576,12 @@ pub struct WorkCounts {
     pub mount_items: u64,
 }
 
+/// Read-only observer invoked with each non-empty `MountBatch` right before
+/// `Core::commit` returns it to the host.
+pub trait MountObserver: Send + 'static {
+    fn on_commit(&self, batch: &MountBatch);
+}
+
 pub struct Core<M: TextEngine> {
     // ... existing fields ...
+    mount_observer: Option<std::sync::Arc<dyn MountObserver>>,
 }
 
 impl<M: TextEngine> Core<M> {
+    /// Registers a single active observer. Returns `Err` if one is already attached.
+    pub fn attach_mount_observer(
+        &mut self,
+        observer: std::sync::Arc<dyn MountObserver>,
+    ) -> Result<(), &'static str> {
+        if self.mount_observer.is_some() {
+            return Err("mount observer already attached");
+        }
+        self.mount_observer = Some(observer);
+        Ok(())
+    }
+
+    /// Detaches the active mount observer.
+    pub fn detach_mount_observer(&mut self) {
+        self.mount_observer = None;
+    }
+
     pub fn commit(&mut self) -> Option<MountBatch> {
         let batch = self.commit_items();
         if let Some(batch) = &batch {
             self.work.commits += 1;
             self.work.mount_items += batch.items.len() as u64;
+            if let Some(obs) = &self.mount_observer {
+                obs.on_commit(batch);
+            }
         }
         batch
     }
 }
```

## 3. Host Verification Checklist (Before Production Integration)

1. Confirm all UI mutations flow through `State::submit_mount` (no side-channel `commit_items` bypass).
2. Confirm batch IDs ride on the dispatch envelope to the UI thread; merged batches carry all source IDs, split batches emit `applied` only after the final slice finishes.
3. Confirm native scroll views report absolute offsets (coalesced <= 30 Hz, forced on settle) and do not double-apply `MountItem::ScrollBy`.
4. Confirm `MaskSubtree` component markers are set via `testID` / `nativeID` (e.g. `nsh-replay:mask-subtree`) on password, token, and private vault containers.
