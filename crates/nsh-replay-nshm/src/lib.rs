//! Zero-Patch NSH Native Module (`nshm`) Bridge for `nsh-replay`.
//!
//! # Why this exists (0-Patch breakthrough)
//! In upstream NSH (`0.11.1+`), pure TSX `onTouchStartCapture` receives numeric `event.target`,
//! while `onLayout` and JS `ViewRef` do not expose numeric `NodeId` directly.
//! However, `nsh_core::element::NodeRef(pub NodeId)` (`nsh-core/src/element/value.rs:929`)
//! is an official public `#[module]` FFI parameter type used by built-in modules
//! (`nsh-core/src/runtime/accessibility.rs` & `nsh-extra/src/share/js.rs`).
//!
//! Inside an NSH host app, register this 6-line native module with **0 lines changed in NSH**:
//! ```rust,ignore
//! use nsh_core::{element::NodeRef, prelude::*};
//!
//! #[module]
//! pub struct ReplayIds;
//!
//! #[module]
//! impl ReplayIds {
//!     pub fn identify(view: NodeRef) -> u32 {
//!         view.0
//!     }
//! }
//!
//! #[native_module("nsh-replay/native")]
//! fn native(registry: &mut Registry) {
//!     registry.module::<ReplayIds>();
//! }
//! ```
//!
//! This crate provides the exact portable Rust contract (`NodeRefHandle`, `ReplayNodeBridge`)
//! and unit-tested `(surface_id, node_id) -> TargetBinding` lookup table shared between the
//! native module and `SessionRecorderV3`.

use std::collections::BTreeMap;
use std::sync::Mutex;

use nsh_replay_protocol::{NodeRefId, PrivacyLevel, TargetResolution};

/// Public `NodeId` wrapper matching upstream `nsh_core::element::NodeRef(pub u32)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(transparent)]
pub struct NodeRefHandle(pub u32);

/// Zero-patch synchronous identity function mirroring `ReplayIds::identify(view: NodeRef) -> u32`.
#[inline]
pub const fn identify(view: NodeRefHandle) -> u32 {
    view.0
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetBinding {
    pub surface_id: u32,
    pub node_id: u32,
    pub generation: u32,
    pub role_code: Option<String>,
    pub test_id_code: Option<String>,
    pub privacy: PrivacyLevel,
}

/// Thread-safe `(surface_id, node_id)` lookup table populated when TSX components mount and
/// invoke `ReplayIds.identify(ref.node ?? ref)`.
#[derive(Debug, Default)]
pub struct ReplayNodeBridge {
    bindings: Mutex<BTreeMap<(u32, u32), TargetBinding>>,
}

impl ReplayNodeBridge {
    pub fn new() -> Self {
        Self::default()
    }

    /// Binds a live `NodeRefHandle` on `surface_id`, incrementing `generation` on rebind (e.g. `List` recycling).
    pub fn bind(
        &self,
        surface_id: u32,
        view: NodeRefHandle,
        role_code: Option<String>,
        test_id_code: Option<String>,
        privacy: PrivacyLevel,
    ) -> TargetBinding {
        let node_id = identify(view);
        let mut guard = self.bindings.lock().expect("ReplayNodeBridge lock");
        let next_gen = guard
            .get(&(surface_id, node_id))
            .map(|b| b.generation.saturating_add(1))
            .unwrap_or(1);
        let binding = TargetBinding {
            surface_id,
            node_id,
            generation: next_gen,
            role_code,
            test_id_code,
            privacy,
        };
        guard.insert((surface_id, node_id), binding.clone());
        binding
    }

    pub fn unbind(&self, surface_id: u32, node_id: u32) {
        if let Ok(mut guard) = self.bindings.lock() {
            guard.remove(&(surface_id, node_id));
        }
    }

    pub fn clear_surface(&self, surface_id: u32) {
        if let Ok(mut guard) = self.bindings.lock() {
            guard.retain(|&(sid, _), _| sid != surface_id);
        }
    }

    /// Resolves a numeric `event.target` captured by `onTouchStartCapture` on `surface_id`.
    /// Unregistered anonymous child nodes honestly resolve as `TargetResolution::Unknown`.
    pub fn resolve_touch_target(
        &self,
        surface_id: u32,
        raw_target_node_id: u32,
    ) -> (Option<NodeRefId>, TargetResolution, Option<TargetBinding>) {
        let Ok(guard) = self.bindings.lock() else {
            return (None, TargetResolution::Unknown, None);
        };
        if let Some(binding) = guard.get(&(surface_id, raw_target_node_id)).cloned() {
            (
                Some(NodeRefId {
                    node_id: binding.node_id,
                    generation: binding.generation,
                }),
                TargetResolution::NodeRefExact,
                Some(binding),
            )
        } else {
            (
                Some(NodeRefId {
                    node_id: raw_target_node_id,
                    generation: 0,
                }),
                TargetResolution::Unknown,
                None,
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identify_and_multi_surface_node_ref_binding() {
        let bridge = ReplayNodeBridge::new();

        // Same numeric NodeId 4 on two different surfaces stay strictly isolated!
        let b1 = bridge.bind(
            1,
            NodeRefHandle(4),
            Some("button".to_string()),
            Some("send-btn".to_string()),
            PrivacyLevel::SafeStatic,
        );
        let b2 = bridge.bind(
            2,
            NodeRefHandle(4),
            Some("overlay".to_string()),
            Some("transparent-overlay".to_string()),
            PrivacyLevel::MaskText,
        );
        assert_eq!(identify(NodeRefHandle(4)), 4);
        assert_eq!(b1.generation, 1);
        assert_eq!(b2.generation, 1);

        // Rebind on List recycling increments generation cleanly
        let b1_rebound = bridge.bind(
            1,
            NodeRefHandle(4),
            Some("button".to_string()),
            Some("send-btn".to_string()),
            PrivacyLevel::SafeStatic,
        );
        assert_eq!(b1_rebound.generation, 2);

        let (ref1, res1, bind1) = bridge.resolve_touch_target(1, 4);
        assert_eq!(res1, TargetResolution::NodeRefExact);
        assert_eq!(ref1.unwrap().generation, 2);
        assert_eq!(bind1.unwrap().test_id_code.as_deref(), Some("send-btn"));

        let (ref2, res2, bind2) = bridge.resolve_touch_target(2, 4);
        assert_eq!(res2, TargetResolution::NodeRefExact);
        assert_eq!(ref2.unwrap().generation, 1);
        assert_eq!(
            bind2.unwrap().test_id_code.as_deref(),
            Some("transparent-overlay")
        );

        // Unregistered child node honestly reports Unknown!
        let (ref_unknown, res_unknown, bind_unknown) = bridge.resolve_touch_target(1, 999);
        assert_eq!(res_unknown, TargetResolution::Unknown);
        assert_eq!(ref_unknown.unwrap().node_id, 999);
        assert!(bind_unknown.is_none());

        // Closing surface 2 does not disturb surface 1
        bridge.clear_surface(2);
        assert_eq!(
            bridge.resolve_touch_target(2, 4).1,
            TargetResolution::Unknown
        );
        assert_eq!(
            bridge.resolve_touch_target(1, 4).1,
            TargetResolution::NodeRefExact
        );
    }
}
