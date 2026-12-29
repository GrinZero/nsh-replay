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

#[derive(Debug, Clone)]
struct IndexedNode {
    parent: Option<u32>,
    own_privacy: PrivacyLevel,
    effective_privacy: PrivacyLevel,
    frame: [f32; 4],
    scroll_offset: [f32; 2],
}

/// Per-`(surface_id, epoch)` spatial privacy index.
///
/// Guarantees that EVERY L1/L2 structural update, tap, touch, and pointer event goes through
/// the exact same privacy boundary check before crossing threads—preventing cross-surface
/// pollution and closing bypass paths.
#[derive(Debug, Default, Clone)]
pub struct SpatialPrivacyIndex {
    surfaces: BTreeMap<(u32, u32), BTreeMap<u32, IndexedNode>>,
}

impl SpatialPrivacyIndex {
    pub fn new() -> Self {
        Self::default()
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
        let map = self.surfaces.entry((surface_id, epoch)).or_default();
        let parent_privacy = parent
            .and_then(|pid| map.get(&pid))
            .map(|n| n.effective_privacy)
            .unwrap_or(PrivacyLevel::SafeStatic);
        let effective = PrivacyLevel::inherit(parent_privacy, own_privacy);
        let scroll_offset = map
            .get(&node_id)
            .map(|n| n.scroll_offset)
            .unwrap_or([0.0, 0.0]);
        map.insert(
            node_id,
            IndexedNode {
                parent,
                own_privacy,
                effective_privacy: effective,
                frame,
                scroll_offset,
            },
        );
        self.propagate_effective_privacy(surface_id, epoch);
        self.surfaces
            .get(&(surface_id, epoch))
            .and_then(|m| m.get(&node_id))
            .map(|n| n.effective_privacy)
            .unwrap_or(effective)
    }

    pub fn update_frame(&mut self, surface_id: u32, epoch: u32, node_id: u32, frame: [f32; 4]) {
        if let Some(node) = self
            .surfaces
            .get_mut(&(surface_id, epoch))
            .and_then(|m| m.get_mut(&node_id))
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
            .and_then(|m| m.get_mut(&node_id))
        {
            node.scroll_offset = scroll_offset;
        }
    }

    pub fn remove_node(&mut self, surface_id: u32, epoch: u32, node_id: u32) {
        if let Some(map) = self.surfaces.get_mut(&(surface_id, epoch)) {
            map.remove(&node_id);
        }
    }

    pub fn effective_privacy(&self, surface_id: u32, epoch: u32, node_id: u32) -> PrivacyLevel {
        self.surfaces
            .get(&(surface_id, epoch))
            .and_then(|m| m.get(&node_id))
            .map(|n| n.effective_privacy)
            .unwrap_or(PrivacyLevel::MaskText)
    }

    /// Returns `true` if `node_id` is strictly an interior descendant of a `MaskSubtree` root
    /// (i.e. its parent already has `effective_privacy == MaskSubtree`).
    pub fn is_masked_subtree_interior(&self, surface_id: u32, epoch: u32, node_id: u32) -> bool {
        let Some(map) = self.surfaces.get(&(surface_id, epoch)) else {
            return false;
        };
        let Some(node) = map.get(&node_id) else {
            return false;
        };
        node.parent
            .and_then(|pid| map.get(&pid))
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
        let map = self.surfaces.get(&(surface_id, epoch))?;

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

    fn propagate_effective_privacy(&mut self, surface_id: u32, epoch: u32) {
        let Some(map) = self.surfaces.get_mut(&(surface_id, epoch)) else {
            return;
        };
        let ids: Vec<u32> = map.keys().copied().collect();
        for id in ids {
            let mut effective = PrivacyLevel::SafeStatic;
            let mut cur = Some(id);
            let mut visited = BTreeSet::new();
            while let Some(nid) = cur {
                if !visited.insert(nid) {
                    break;
                }
                if let Some(n) = map.get(&nid) {
                    effective = PrivacyLevel::inherit(effective, n.own_privacy);
                    cur = n.parent;
                } else {
                    break;
                }
            }
            if let Some(n) = map.get_mut(&id) {
                n.effective_privacy = effective;
            }
        }
    }
}
