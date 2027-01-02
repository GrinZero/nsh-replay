use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

/// Sensitivity level ordered by strict precedence:
/// `MaskSubtree > MaskText > SafeStatic`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[derive(Default)]
pub enum PrivacyLevel {
    SafeStatic = 0,
    #[default]
    MaskText = 1,
    MaskSubtree = 2,
}


impl PrivacyLevel {
    /// Inherited privacy level always takes the stricter policy between parent and child.
    pub fn inherit(parent: PrivacyLevel, own: PrivacyLevel) -> PrivacyLevel {
        parent.max(own)
    }

    /// Parses standard component marker conventions from static `test_id` / `role` markers.
    /// Never uses raw NodeId allowlists.
    pub fn from_marker(marker: &str) -> Option<PrivacyLevel> {
        let lower = marker.trim().to_ascii_lowercase();
        if lower.contains("nsh-replay:mask-subtree")
            || lower.contains("replay-mask-subtree")
            || lower.starts_with("sensitive:")
            || lower.contains("password")
            || lower.contains("passcode")
            || lower.contains("secret")
            || lower.contains("otp")
            || lower.contains("pin")
            || lower.contains("vault")
        {
            Some(PrivacyLevel::MaskSubtree)
        } else if lower.contains("nsh-replay:safe-static") || lower.contains("replay-safe-static") {
            Some(PrivacyLevel::SafeStatic)
        } else if lower.contains("nsh-replay:mask-text") || lower.contains("replay-mask-text") {
            Some(PrivacyLevel::MaskText)
        } else {
            None
        }
    }
}

/// Coarse non-sensitive input occupancy bucket (only emitted when explicitly opted in for
/// non-sensitive inputs; ALWAYS `None` for secure/masked/IME/MaskSubtree inputs).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InputStateBucket {
    Empty,
    NonEmpty,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrivacyRule {
    pub marker_prefix: String,
    pub level: PrivacyLevel,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrivacyPolicySummary {
    pub policy_version: String,
    pub default_level: PrivacyLevel,
    pub precedence: String,
    pub boundary_statement: String,
    pub input_redaction: String,
    pub sensitive_tap_redaction: String,
    pub safe_static_label_count: usize,
}

#[derive(Debug, Clone)]
pub struct PrivacyPolicy {
    pub default_level: PrivacyLevel,
    pub rules: Vec<PrivacyRule>,
    pub safe_static_labels: BTreeSet<String>,
    pub allowed_test_ids: BTreeSet<String>,
    /// Even for non-sensitive inputs, default is `false` (char_len stays `None`).
    pub allow_non_sensitive_input_len: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RedactedText {
    pub display: String,
    pub masked: bool,
    /// Optional character length: ALWAYS `None` for masked/sensitive/trace-imported text.
    pub char_len: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RedactedInput {
    pub redacted: bool,
    pub secure: bool,
    pub ime_composing: bool,
    /// ALWAYS `None` when `redacted == true`, `secure == true`, `ime_composing == true`,
    /// or `allow_non_sensitive_input_len == false`. Never replaced with `Some(0)`.
    pub char_len: Option<u32>,
    pub state_bucket: Option<InputStateBucket>,
}

impl Default for PrivacyPolicy {
    fn default() -> Self {
        let labels = [
            "Super-LOOI",
            "Super-LOOI Chat",
            "Online",
            "Agent",
            "Agent #1",
            "Agent #2",
            "User",
            "发送",
            "Send",
            "标记问题",
            "Mark Issue",
            "Thinking...",
            "Streaming...",
            "Done",
            "Private Vault",
            "Sensitive Card",
            "输入消息...",
            "New messages below",
            "Floating Inspector",
            "Diagnostics",
            "Close",
            "OK",
            "Cancel",
        ]
        .into_iter()
        .map(String::from)
        .collect();

        let allowed_test_ids = [
            "chat-root",
            "chat-scroll",
            "chat-composer",
            "chat-input",
            "send-btn",
            "bookmark-btn",
            "transparent-overlay",
            "floating-panel",
            "floating-close-btn",
            "floating-status",
            "password-input",
            "vault-card",
            "latest-reply",
            "nsh-replay:mask-subtree",
            "nsh-replay:mask-text",
            "nsh-replay:safe-static",
        ]
        .into_iter()
        .map(String::from)
        .collect();

        Self {
            default_level: PrivacyLevel::MaskText,
            rules: vec![
                PrivacyRule {
                    marker_prefix: "nsh-replay:mask-subtree".to_string(),
                    level: PrivacyLevel::MaskSubtree,
                },
                PrivacyRule {
                    marker_prefix: "nsh-replay:mask-text".to_string(),
                    level: PrivacyLevel::MaskText,
                },
                PrivacyRule {
                    marker_prefix: "nsh-replay:safe-static".to_string(),
                    level: PrivacyLevel::SafeStatic,
                },
            ],
            safe_static_labels: labels,
            allowed_test_ids,
            allow_non_sensitive_input_len: false,
        }
    }
}

impl PrivacyPolicy {
    pub fn with_safe_static_label(mut self, label: impl Into<String>) -> Self {
        self.safe_static_labels.insert(label.into());
        self
    }

    pub fn with_allowed_test_id(mut self, test_id: impl Into<String>) -> Self {
        self.allowed_test_ids.insert(test_id.into());
        self
    }

    pub fn resolve_marker(&self, marker: Option<&str>) -> PrivacyLevel {
        let Some(marker) = marker else {
            return self.default_level;
        };
        if let Some(level) = PrivacyLevel::from_marker(marker) {
            return level;
        }
        let mut best: Option<PrivacyLevel> = None;
        for rule in &self.rules {
            if marker.starts_with(&rule.marker_prefix) {
                best = Some(match best {
                    Some(prev) => prev.max(rule.level),
                    None => rule.level,
                });
            }
        }
        best.unwrap_or(self.default_level)
    }

    /// Exact compile-time allowlist matching for static `testID` / AX identifier values.
    /// Dynamic IDs, user strings, and hashes are rejected (`None`).
    pub fn allowlist_test_id(&self, raw: Option<&str>) -> Option<String> {
        let raw = raw?.trim();
        if raw.starts_with("nsh-surface:") {
            return None;
        }
        if self.allowed_test_ids.contains(raw) {
            Some(raw.to_string())
        } else {
            None
        }
    }

    /// Redacts text BEFORE crossing thread boundaries.
    /// Raw text never enters the recording queue unless both:
    /// 1) effective privacy level is `SafeStatic`, and
    /// 2) the exact text exists in the static UI label allowlist.
    ///
    /// For masked or sensitive text, `char_len` is ALWAYS `None` (zero length leakage).
    pub fn redact_text(&self, raw: &str, effective_level: PrivacyLevel) -> RedactedText {
        if effective_level == PrivacyLevel::SafeStatic && self.safe_static_labels.contains(raw) {
            return RedactedText {
                display: raw.to_string(),
                masked: false,
                char_len: None,
            };
        }
        let display = match effective_level {
            PrivacyLevel::MaskSubtree => "[REDACTED SUBTREE]".to_string(),
            PrivacyLevel::MaskText | PrivacyLevel::SafeStatic => "[MASKED]".to_string(),
        };
        RedactedText {
            display,
            masked: true,
            char_len: None,
        }
    }

    /// Redacts input state BEFORE reading or forwarding character length.
    ///
    /// Security invariant (Zero Password Length Leakage):
    /// Whenever `is_secure || is_masked || is_ime_composing || effective_level == MaskSubtree`
    /// (or sensitive marker), we short-circuit BEFORE inspecting `raw_len_fn`, returning
    /// `{ redacted: true, secure, ime_composing, char_len: None, state_bucket: None }`.
    /// Even outside `MaskSubtree`, secure/password inputs NEVER leak `char_len` (not even `Some(0)`).
    pub fn redact_input_lazy<F>(
        &self,
        is_secure: bool,
        is_masked: bool,
        is_ime_composing: bool,
        effective_level: PrivacyLevel,
        marker: Option<&str>,
        raw_len_fn: F,
    ) -> RedactedInput
    where
        F: FnOnce() -> Option<u32>,
    {
        let marker_sensitive = marker
            .and_then(PrivacyLevel::from_marker)
            .is_some_and(|lvl| lvl == PrivacyLevel::MaskSubtree);

        if is_secure
            || is_masked
            || is_ime_composing
            || effective_level == PrivacyLevel::MaskSubtree
            || marker_sensitive
        {
            // Short-circuit BEFORE calling raw_len_fn!
            return RedactedInput {
                redacted: true,
                secure: is_secure || is_masked,
                ime_composing: is_ime_composing,
                char_len: None,
                state_bucket: None,
            };
        }

        if !self.allow_non_sensitive_input_len {
            return RedactedInput {
                redacted: true,
                secure: false,
                ime_composing: false,
                char_len: None,
                state_bucket: None,
            };
        }

        let len = raw_len_fn();
        let bucket = len.map(|n| {
            if n == 0 {
                InputStateBucket::Empty
            } else {
                InputStateBucket::NonEmpty
            }
        });
        RedactedInput {
            redacted: false,
            secure: false,
            ime_composing: false,
            char_len: len,
            state_bucket: bucket,
        }
    }

    pub fn summary(&self) -> PrivacyPolicySummary {
        PrivacyPolicySummary {
            policy_version: "3.0".to_string(),
            default_level: self.default_level,
            precedence: "MaskSubtree > MaskText > SafeStatic".to_string(),
            boundary_statement: "Production SDK L1/L2 performs structured redaction at capture ingress (ring buffer and exported files never contain user plaintext or arbitrary free strings). Dev L3 import-trace receives raw test stdout containing plaintext and strips it at the first parse layer before emitting redacted v3 output.".to_string(),
            input_redaction: "char_len omitted (None) by default; secure/masked/IME/MaskSubtree inputs short-circuit to { redacted: true } with zero length, delta, count, or keystroke cadence.".to_string(),
            sensitive_tap_redaction: "per-(surface_id, epoch) spatial privacy index snaps discrete taps inside MaskSubtree to container center with masked=true and drops continuous trails & inner targets.".to_string(),
            safe_static_label_count: self.safe_static_labels.len(),
        }
    }
}

/// Redacts tap coordinates when targeting a `MaskSubtree` node.
/// Returns `(x, y, target, masked)`.
pub fn redact_tap_coords(
    x: f32,
    y: f32,
    target: Option<u32>,
    mask_subtree_root: Option<(u32, [f32; 4])>,
) -> (f32, f32, Option<u32>, bool) {
    if let Some((root_id, screen_box)) = mask_subtree_root {
        let cx = (screen_box[0] + screen_box[2] * 0.5).round();
        let cy = (screen_box[1] + screen_box[3] * 0.5).round();
        (cx, cy, Some(root_id), true)
    } else {
        (x, y, target, false)
    }
}

/// Redacts pointer trail coordinates under the `MaskSubtree` privacy boundary.
/// - For fine continuous samples (`is_continuous == true`, i.e. `Move` / `Scroll`), returns `None`
///   inside any `MaskSubtree` so zero fine trajectory coordinates ever leave the caller thread.
/// - For discrete press/release (`Down` / `Up`), snaps to the outer container center with `masked = true`.
pub fn redact_pointer_coords(
    x: f32,
    y: f32,
    target: Option<u32>,
    is_continuous: bool,
    mask_subtree_root: Option<(u32, [f32; 4])>,
) -> Option<(f32, f32, Option<u32>, bool)> {
    if let Some((root_id, screen_box)) = mask_subtree_root {
        if is_continuous {
            return None;
        }
        let cx = (screen_box[0] + screen_box[2] * 0.5).round();
        let cy = (screen_box[1] + screen_box[3] * 0.5).round();
        Some((cx, cy, Some(root_id), true))
    } else {
        Some((x, y, target, false))
    }
}

/// Input record for batch reindexing a `(surface_id, epoch)` in `SpatialPrivacyIndex`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BatchPrivacyNode {
    pub node_id: u32,
    pub parent: Option<u32>,
    pub own_privacy: PrivacyLevel,
    pub frame: [f32; 4],
    pub scroll_offset: [f32; 2],
}

#[derive(Debug, Clone)]
struct IndexedNode {
    parent: Option<u32>,
    own_privacy: PrivacyLevel,
    effective_privacy: PrivacyLevel,
    frame: [f32; 4],
    scroll_offset: [f32; 2],
}

#[derive(Debug, Default, Clone)]
struct SurfaceIndex {
    nodes: BTreeMap<u32, IndexedNode>,
    /// Reverse adjacency map: `parent_id -> child_ids`.
    /// Invariant: for every `c` in `nodes` with `c.parent == Some(p)`, `c` appears
    /// exactly once in `children[p]`, and no empty child vectors are retained.
    children: BTreeMap<u32, Vec<u32>>,
}

impl SurfaceIndex {
    fn attach_child(&mut self, parent_id: u32, child_id: u32) {
        self.children.entry(parent_id).or_default().push(child_id);
    }

    fn detach_child(&mut self, parent_id: u32, child_id: u32) {
        if let Some(list) = self.children.get_mut(&parent_id) {
            if let Some(pos) = list.iter().position(|&id| id == child_id) {
                list.swap_remove(pos);
            }
            if list.is_empty() {
                self.children.remove(&parent_id);
            }
        }
    }
}

/// Per-`(surface_id, epoch)` spatial privacy index.
///
/// Guarantees that EVERY L1/L2 structural update, tap, touch, and pointer event goes through
/// the exact same privacy boundary check before crossing threads—preventing cross-surface
/// pollution and closing bypass paths.
#[derive(Debug, Default, Clone)]
pub struct SpatialPrivacyIndex {
    surfaces: BTreeMap<(u32, u32), SurfaceIndex>,
    #[cfg(test)]
    propagation_steps: usize,
}

impl SpatialPrivacyIndex {
    pub fn new() -> Self {
        Self::default()
    }

    #[cfg(test)]
    pub(crate) fn propagation_steps(&self) -> usize {
        self.propagation_steps
    }

    #[cfg(test)]
    pub(crate) fn reset_propagation_steps(&mut self) {
        self.propagation_steps = 0;
    }

    pub fn clear_surface_epoch(&mut self, surface_id: u32, epoch: u32) {
        self.surfaces.remove(&(surface_id, epoch));
    }

    pub fn clear_surface(&mut self, surface_id: u32) {
        self.surfaces.retain(|&(sid, _), _| sid != surface_id);
    }

    pub fn clear_all(&mut self) {
        self.surfaces.clear();
    }

    /// Registers or updates a node's parent, privacy, and local frame inside `(surface_id, epoch)`.
    /// Returns the inherited effective `PrivacyLevel` for this node.
    pub fn upsert_node(
        &mut self,
        surface_id: u32,
        epoch: u32,
        node_id: u32,
        parent: Option<u32>,
        own_privacy: PrivacyLevel,
        frame: [f32; 4],
    ) -> PrivacyLevel {
        let surface = self.surfaces.entry((surface_id, epoch)).or_default();

        let (existed, old_parent, old_effective, scroll_offset) =
            if let Some(prev) = surface.nodes.get(&node_id) {
                (
                    true,
                    prev.parent,
                    Some(prev.effective_privacy),
                    prev.scroll_offset,
                )
            } else {
                (false, None, None, [0.0, 0.0])
            };

        if existed {
            if old_parent != parent {
                if let Some(old_pid) = old_parent {
                    surface.detach_child(old_pid, node_id);
                }
                if let Some(new_pid) = parent {
                    surface.attach_child(new_pid, node_id);
                }
            }
        } else if let Some(new_pid) = parent {
            surface.attach_child(new_pid, node_id);
        }

        let has_children = surface.children.contains_key(&node_id);

        // Compute effective privacy.
        // Fast path (acyclic leaf or newly mounted node without self-loop): O(1) parent lookup.
        // Cycle-safe path (existing node with children, or self-loop): zero-allocation Floyd walk
        // so downgrades inside a parent cycle cannot remain stuck on stale cached values.
        let mut steps = 0usize;
        let effective = if has_children && (existed || parent == Some(node_id)) && parent.is_some()
        {
            // Temporarily insert with updated parent & own_privacy so the ancestor walk sees
            // the new topology and own_privacy.
            surface.nodes.insert(
                node_id,
                IndexedNode {
                    parent,
                    own_privacy,
                    effective_privacy: own_privacy,
                    frame,
                    scroll_offset,
                },
            );
            let (eff, walk_steps) = compute_effective_privacy_from_ancestors(&surface.nodes, node_id);
            steps += walk_steps;
            if let Some(n) = surface.nodes.get_mut(&node_id) {
                n.effective_privacy = eff;
            }
            eff
        } else {
            let parent_privacy = parent
                .filter(|&pid| pid != node_id)
                .and_then(|pid| surface.nodes.get(&pid))
                .map(|n| n.effective_privacy)
                .unwrap_or(PrivacyLevel::SafeStatic);
            let eff = PrivacyLevel::inherit(parent_privacy, own_privacy);
            surface.nodes.insert(
                node_id,
                IndexedNode {
                    parent,
                    own_privacy,
                    effective_privacy: eff,
                    frame,
                    scroll_offset,
                },
            );
            eff
        };

        let needs_propagate = has_children
            && match old_effective {
                Some(prev_eff) => prev_eff != effective,
                None => effective != PrivacyLevel::SafeStatic,
            };

        if needs_propagate {
            steps += propagate_descendants(surface, node_id, effective);
        }

        #[cfg(test)]
        {
            self.propagation_steps += steps;
        }
        #[cfg(not(test))]
        let _ = steps;

        effective
    }

    /// Replaces all indexed nodes for `(surface_id, epoch)` in a single `O(M)` pass,
    /// building the reverse `children` adjacency map and propagating `effective_privacy`
    /// across all trees and cycles without per-node `BTreeSet` allocations.
    pub fn reindex_surface_epoch<I>(&mut self, surface_id: u32, epoch: u32, nodes: I)
    where
        I: IntoIterator<Item = BatchPrivacyNode>,
    {
        let mut surface = SurfaceIndex::default();
        for item in nodes {
            surface.nodes.insert(
                item.node_id,
                IndexedNode {
                    parent: item.parent,
                    own_privacy: item.own_privacy,
                    effective_privacy: item.own_privacy,
                    frame: item.frame,
                    scroll_offset: item.scroll_offset,
                },
            );
        }

        if surface.nodes.is_empty() {
            self.surfaces.remove(&(surface_id, epoch));
            return;
        }

        let mut stack: Vec<(u32, PrivacyLevel)> = Vec::new();
        let mut resolved_count = 0usize;
        let mut steps = 0usize;

        for (&nid, node) in &surface.nodes {
            if let Some(pid) = node.parent {
                surface.children.entry(pid).or_default().push(nid);
                if !surface.nodes.contains_key(&pid) {
                    stack.push((nid, node.own_privacy));
                    resolved_count += 1;
                    steps += 1;
                }
            } else {
                stack.push((nid, node.own_privacy));
                resolved_count += 1;
                steps += 1;
            }
        }

        // Phase 1: Iterative top-down propagation from all roots (completes in O(M) for all trees).
        while let Some((pid, parent_eff)) = stack.pop() {
            let Some(child_ids) = surface.children.get(&pid) else {
                continue;
            };
            for &cid in child_ids {
                if let Some(child) = surface.nodes.get_mut(&cid) {
                    let eff = PrivacyLevel::inherit(parent_eff, child.own_privacy);
                    child.effective_privacy = eff;
                    resolved_count += 1;
                    steps += 1;
                    stack.push((cid, eff));
                }
            }
        }

        // Phase 2: Only entered if parent cycles exist (unresolved components remain).
        if resolved_count < surface.nodes.len() {
            steps += resolve_cyclic_surface_in_linear_time(&mut surface.nodes);
        }

        self.surfaces.insert((surface_id, epoch), surface);

        #[cfg(test)]
        {
            self.propagation_steps += steps;
        }
        #[cfg(not(test))]
        let _ = steps;
    }

    pub fn update_frame(&mut self, surface_id: u32, epoch: u32, node_id: u32, frame: [f32; 4]) {
        if let Some(node) = self
            .surfaces
            .get_mut(&(surface_id, epoch))
            .and_then(|s| s.nodes.get_mut(&node_id))
        {
            node.frame = frame;
        }
    }

    pub fn update_scroll_offset(
        &mut self,
        surface_id: u32,
        epoch: u32,
        node_id: u32,
        scroll_offset: [f32; 2],
    ) {
        if let Some(node) = self
            .surfaces
            .get_mut(&(surface_id, epoch))
            .and_then(|s| s.nodes.get_mut(&node_id))
        {
            node.scroll_offset = scroll_offset;
        }
    }

    pub fn remove_node(&mut self, surface_id: u32, epoch: u32, node_id: u32) {
        let Some(surface) = self.surfaces.get_mut(&(surface_id, epoch)) else {
            return;
        };
        let Some(removed) = surface.nodes.remove(&node_id) else {
            return;
        };
        if let Some(old_pid) = removed.parent {
            surface.detach_child(old_pid, node_id);
        }
        let steps = if surface.children.contains_key(&node_id) {
            propagate_descendants(surface, node_id, PrivacyLevel::SafeStatic)
        } else {
            0
        };
        #[cfg(test)]
        {
            self.propagation_steps += steps;
        }
        #[cfg(not(test))]
        let _ = steps;
    }

    pub fn effective_privacy(&self, surface_id: u32, epoch: u32, node_id: u32) -> PrivacyLevel {
        self.surfaces
            .get(&(surface_id, epoch))
            .and_then(|s| s.nodes.get(&node_id))
            .map(|n| n.effective_privacy)
            .unwrap_or(PrivacyLevel::MaskText)
    }

    /// Returns `true` if `node_id` is strictly an interior descendant of a `MaskSubtree` root
    /// (i.e. its parent already has `effective_privacy == MaskSubtree`).
    pub fn is_masked_subtree_interior(&self, surface_id: u32, epoch: u32, node_id: u32) -> bool {
        let Some(surface) = self.surfaces.get(&(surface_id, epoch)) else {
            return false;
        };
        let Some(node) = surface.nodes.get(&node_id) else {
            return false;
        };
        node.parent
            .and_then(|pid| surface.nodes.get(&pid))
            .is_some_and(|p| p.effective_privacy == PrivacyLevel::MaskSubtree)
    }

    /// Checks whether a point `(x, y)` or target node falls inside a `MaskSubtree` on
    /// `(surface_id, epoch)`. Returns `Some((mask_root_id, screen_box))` if masked.
    pub fn find_mask_subtree_hit(
        &self,
        surface_id: u32,
        epoch: u32,
        x: f32,
        y: f32,
        target: Option<u32>,
    ) -> Option<(u32, [f32; 4])> {
        let map = &self.surfaces.get(&(surface_id, epoch))?.nodes;

        // 1. Target-ancestor check (handles cases where coordinates are relative or shifted).
        if let Some(mut cur) = target {
            let mut visited = BTreeSet::new();
            let mut outermost_mask_root: Option<u32> = None;
            while visited.insert(cur) {
                let Some(node) = map.get(&cur) else {
                    break;
                };
                if node.effective_privacy == PrivacyLevel::MaskSubtree {
                    outermost_mask_root = Some(cur);
                }
                match node.parent {
                    Some(p) => cur = p,
                    None => break,
                }
            }
            if let Some(root_id) = outermost_mask_root {
                let rect = self.screen_rect(map, root_id)?;
                return Some((root_id, rect));
            }
        }

        // 2. Spatial AABB check across all outermost MaskSubtree roots in this surface+epoch.
        for (&nid, node) in map {
            if node.effective_privacy != PrivacyLevel::MaskSubtree {
                continue;
            }
            let parent_also_masked = node
                .parent
                .and_then(|pid| map.get(&pid))
                .is_some_and(|p| p.effective_privacy == PrivacyLevel::MaskSubtree);
            if parent_also_masked {
                continue;
            }
            if let Some(rect) = self.screen_rect(map, nid)
                && rect[2] > 0.0
                    && rect[3] > 0.0
                    && x >= rect[0]
                    && x <= rect[0] + rect[2]
                    && y >= rect[1]
                    && y <= rect[1] + rect[3]
                {
                    return Some((nid, rect));
                }
        }
        None
    }

    pub fn redact_tap(
        &self,
        surface_id: u32,
        epoch: u32,
        x: f32,
        y: f32,
        target: Option<u32>,
    ) -> (f32, f32, Option<u32>, bool) {
        let mask_hit = self.find_mask_subtree_hit(surface_id, epoch, x, y, target);
        redact_tap_coords(x, y, target, mask_hit)
    }

    pub fn redact_pointer(
        &self,
        surface_id: u32,
        epoch: u32,
        x: f32,
        y: f32,
        is_continuous: bool,
        target: Option<u32>,
    ) -> Option<(f32, f32, Option<u32>, bool)> {
        let mask_hit = self.find_mask_subtree_hit(surface_id, epoch, x, y, target);
        redact_pointer_coords(x, y, target, is_continuous, mask_hit)
    }

    fn screen_rect(&self, map: &BTreeMap<u32, IndexedNode>, node_id: u32) -> Option<[f32; 4]> {
        let node = map.get(&node_id)?;
        let mut x = node.frame[0];
        let mut y = node.frame[1];
        let w = node.frame[2];
        let h = node.frame[3];
        let mut cur = node.parent;
        let mut visited = BTreeSet::new();
        visited.insert(node_id);
        while let Some(pid) = cur {
            if !visited.insert(pid) {
                break;
            }
            if let Some(pnode) = map.get(&pid) {
                x += pnode.frame[0] - pnode.scroll_offset[0];
                y += pnode.frame[1] - pnode.scroll_offset[1];
                cur = pnode.parent;
            } else {
                break;
            }
        }
        Some([x, y, w, h])
    }
}

/// Zero-allocation cycle-safe ancestor walk using Floyd's tortoise-and-hare algorithm.
/// Computes the exact maximum `own_privacy` across all ancestors reachable from `start_id`.
fn compute_effective_privacy_from_ancestors(
    nodes: &BTreeMap<u32, IndexedNode>,
    start_id: u32,
) -> (PrivacyLevel, usize) {
    let Some(start) = nodes.get(&start_id) else {
        return (PrivacyLevel::SafeStatic, 0);
    };
    let mut eff = start.own_privacy;
    let mut steps = 1usize;
    if eff == PrivacyLevel::MaskSubtree {
        return (eff, steps);
    }
    let mut slow = start.parent;
    let mut fast = start.parent;
    while let Some(fid) = fast {
        let Some(fnode) = nodes.get(&fid) else {
            break;
        };
        eff = PrivacyLevel::inherit(eff, fnode.own_privacy);
        steps += 1;
        if eff == PrivacyLevel::MaskSubtree {
            return (eff, steps);
        }
        fast = fnode.parent;
        if let Some(fid2) = fast {
            let Some(fnode2) = nodes.get(&fid2) else {
                break;
            };
            eff = PrivacyLevel::inherit(eff, fnode2.own_privacy);
            steps += 1;
            if eff == PrivacyLevel::MaskSubtree {
                return (eff, steps);
            }
            fast = fnode2.parent;
        }
        slow = slow.and_then(|sid| nodes.get(&sid)).and_then(|n| n.parent);
        if slow.is_some() && slow == fast {
            break;
        }
    }
    (eff, steps)
}

/// Iteratively propagates `effective_privacy` downward from `start_id`, pruning any child
/// whose `effective_privacy` did not change and guarding against parent cycles.
fn propagate_descendants(
    surface: &mut SurfaceIndex,
    start_id: u32,
    start_effective: PrivacyLevel,
) -> usize {
    let Some(initial_children) = surface.children.get(&start_id) else {
        return 0;
    };
    if initial_children.is_empty() {
        return 0;
    }

    let mut steps = 0usize;
    let mut stack: Vec<(u32, PrivacyLevel)> = Vec::new();

    for &cid in initial_children {
        if cid == start_id {
            continue;
        }
        steps += 1;
        if let Some(child) = surface.nodes.get_mut(&cid) {
            let new_eff = PrivacyLevel::inherit(start_effective, child.own_privacy);
            if new_eff != child.effective_privacy {
                child.effective_privacy = new_eff;
                stack.push((cid, new_eff));
            }
        }
    }

    while let Some((pid, parent_eff)) = stack.pop() {
        let Some(child_ids) = surface.children.get(&pid) else {
            continue;
        };
        for &cid in child_ids {
            if cid == start_id {
                continue;
            }
            steps += 1;
            if let Some(child) = surface.nodes.get_mut(&cid) {
                let new_eff = PrivacyLevel::inherit(parent_eff, child.own_privacy);
                if new_eff != child.effective_privacy {
                    child.effective_privacy = new_eff;
                    stack.push((cid, new_eff));
                }
            }
        }
    }

    steps
}

/// Linear-time 3-color parent-pointer resolver used only when a batch-reindexed surface
/// contains parent cycles.
fn resolve_cyclic_surface_in_linear_time(nodes: &mut BTreeMap<u32, IndexedNode>) -> usize {
    // 0 = unvisited, 1 = on current path, 2 = resolved
    let mut state: BTreeMap<u32, u8> = BTreeMap::new();
    let mut path: Vec<u32> = Vec::new();
    let ids: Vec<u32> = nodes.keys().copied().collect();
    let mut steps = 0usize;

    for id in ids {
        if state.get(&id).copied().unwrap_or(0) == 2 {
            continue;
        }
        path.clear();
        let mut cur = Some(id);
        let mut base_eff = PrivacyLevel::SafeStatic;

        while let Some(nid) = cur {
            let st = state.get(&nid).copied().unwrap_or(0);
            if st == 2 {
                if let Some(n) = nodes.get(&nid) {
                    base_eff = n.effective_privacy;
                }
                break;
            }
            if st == 1 {
                if let Some(cycle_pos) = path.iter().position(|&x| x == nid) {
                    let mut cycle_eff = PrivacyLevel::SafeStatic;
                    for &cid in &path[cycle_pos..] {
                        if let Some(n) = nodes.get(&cid) {
                            cycle_eff = PrivacyLevel::inherit(cycle_eff, n.own_privacy);
                        }
                    }
                    for &cid in &path[cycle_pos..] {
                        if let Some(n) = nodes.get_mut(&cid) {
                            n.effective_privacy = cycle_eff;
                        }
                        state.insert(cid, 2);
                    }
                    path.truncate(cycle_pos);
                    base_eff = cycle_eff;
                }
                break;
            }
            if let Some(n) = nodes.get(&nid) {
                state.insert(nid, 1);
                path.push(nid);
                steps += 1;
                cur = n.parent;
            } else {
                break;
            }
        }

        let mut eff = base_eff;
        for &nid in path.iter().rev() {
            if let Some(n) = nodes.get_mut(&nid) {
                eff = PrivacyLevel::inherit(eff, n.own_privacy);
                n.effective_privacy = eff;
            }
            state.insert(nid, 2);
        }
    }

    steps
}
