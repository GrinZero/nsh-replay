use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

/// Sensitivity level ordered by strict precedence:
/// `MaskSubtree > MaskText > SafeStatic`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrivacyLevel {
    SafeStatic = 0,
    MaskText = 1,
    MaskSubtree = 2,
}

impl Default for PrivacyLevel {
    fn default() -> Self {
        // Default-deny: everything is masked unless explicitly marked SafeStatic.
        Self::MaskText
    }
}

impl PrivacyLevel {
    /// Inherited privacy level always takes the stricter policy between parent and child.
    pub fn inherit(parent: PrivacyLevel, own: PrivacyLevel) -> PrivacyLevel {
        parent.max(own)
    }

    /// Parses standard component marker conventions from `test_id` / `native_id`.
    /// Never uses raw NodeId allowlists.
    pub fn from_marker(marker: &str) -> Option<PrivacyLevel> {
        let lower = marker.trim().to_ascii_lowercase();
        if lower.contains("nsh-replay:mask-subtree")
            || lower.contains("replay-mask-subtree")
            || lower.starts_with("sensitive:")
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrivacyRule {
    pub marker_prefix: String,
    pub level: PrivacyLevel,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrivacyPolicySummary {
    pub default_level: PrivacyLevel,
    pub precedence: String,
    pub input_redaction: String,
    pub sensitive_tap_redaction: String,
    pub safe_static_label_count: usize,
}

#[derive(Debug, Clone)]
pub struct PrivacyPolicy {
    pub default_level: PrivacyLevel,
    pub rules: Vec<PrivacyRule>,
    pub safe_static_labels: BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RedactedText {
    pub display: String,
    pub masked: bool,
    pub char_len: usize,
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
        }
    }
}

impl PrivacyPolicy {
    pub fn with_safe_static_label(mut self, label: impl Into<String>) -> Self {
        self.safe_static_labels.insert(label.into());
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

    /// Redacts text BEFORE crossing thread boundaries.
    /// Raw text never enters the recording queue unless both:
    /// 1) effective privacy level is `SafeStatic`, and
    /// 2) the exact text exists in the static UI label allowlist.
    pub fn redact_text(&self, raw: &str, effective_level: PrivacyLevel) -> RedactedText {
        let char_len = raw.chars().count();
        if effective_level == PrivacyLevel::SafeStatic && self.safe_static_labels.contains(raw) {
            return RedactedText {
                display: raw.to_string(),
                masked: false,
                char_len,
            };
        }
        let display = match effective_level {
            PrivacyLevel::MaskSubtree => "[REDACTED SUBTREE]".to_string(),
            PrivacyLevel::MaskText | PrivacyLevel::SafeStatic => {
                if char_len == 0 {
                    String::new()
                } else {
                    // Buckets keep approximate visual width without leaking content.
                    format!("[MASKED · {char_len} chars]")
                }
            }
        };
        RedactedText {
            display,
            masked: true,
            char_len,
        }
    }

    pub fn summary(&self) -> PrivacyPolicySummary {
        PrivacyPolicySummary {
            default_level: self.default_level,
            precedence: "MaskSubtree > MaskText > SafeStatic".to_string(),
            input_redaction: "len+composing+secure only (zero plaintext)".to_string(),
            sensitive_tap_redaction: "strip inner target & fine coords inside MaskSubtree"
                .to_string(),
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
        // Strip fine tap coordinates inside sensitive subtrees: snap to container center.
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
