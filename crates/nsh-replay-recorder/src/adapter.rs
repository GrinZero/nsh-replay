use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use nsh_core::{Color, MountBatch, MountItem, NodeId, Points, ROOT_ID, TextAlign, ViewKind};
use nsh_engine::MountSink;
use nsh_replay_protocol::{
    Op, PointerPhase, PrivacyLevel, PrivacyPolicy, TextStyleMeta, ViewKindTag,
    redact_pointer_coords, redact_tap_coords,
};

use crate::recorder::SessionRecorder;

#[inline]
fn color_to_hex(color: Color) -> Option<String> {
    if color.is_transparent() {
        return None;
    }
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let v = color.0;
    let buf = [
        b'#',
        HEX[((v >> 28) & 0xF) as usize],
        HEX[((v >> 24) & 0xF) as usize],
        HEX[((v >> 20) & 0xF) as usize],
        HEX[((v >> 16) & 0xF) as usize],
        HEX[((v >> 12) & 0xF) as usize],
        HEX[((v >> 8) & 0xF) as usize],
        HEX[((v >> 4) & 0xF) as usize],
        HEX[(v & 0xF) as usize],
    ];
    // SAFETY: `buf` consists exclusively of ASCII `#` and uppercase hex digits.
    Some(unsafe { String::from_utf8_unchecked(buf.to_vec()) })
}

fn map_view_kind(kind: ViewKind) -> ViewKindTag {
    match kind {
        ViewKind::View => ViewKindTag::View,
        ViewKind::Text => ViewKindTag::Text,
        ViewKind::Image => ViewKindTag::Image,
        ViewKind::Scroll => ViewKindTag::Scroll,
        ViewKind::Input => ViewKindTag::Input,
        ViewKind::Stack => ViewKindTag::Stack,
        ViewKind::Screen => ViewKindTag::Screen,
        ViewKind::Modal => ViewKindTag::Modal,
        ViewKind::HeaderItem => ViewKindTag::HeaderItem,
        ViewKind::InputAccessory => ViewKindTag::InputAccessory,
        ViewKind::Canvas => ViewKindTag::Canvas,
        ViewKind::WebView => ViewKindTag::WebView,
        ViewKind::Native => ViewKindTag::Native,
        ViewKind::Video => ViewKindTag::Video,
    }
}

#[derive(Debug, Clone)]
struct NodePrivacyEntry {
    own_level: PrivacyLevel,
    parent: Option<u32>,
    frame: [f32; 4],
    scroll_offset: [f32; 2],
    secure_input: bool,
    redacted_placeholder_emitted: bool,
}

impl Default for NodePrivacyEntry {
    fn default() -> Self {
        Self {
            own_level: PrivacyLevel::MaskText,
            parent: None,
            frame: [0.0; 4],
            scroll_offset: [0.0; 2],
            secure_input: false,
            redacted_placeholder_emitted: false,
        }
    }
}

/// Runs synchronously on the caller (Core/Engine) side BEFORE crossing thread boundaries.
/// Enforces privacy allowlist redaction (`MaskSubtree > MaskText > SafeStatic`) and strips
/// inner nodes of `MaskSubtree` containers so raw user content never enters the channel.
#[derive(Debug)]
pub struct MountTranslator {
    policy: PrivacyPolicy,
    nodes: HashMap<u32, NodePrivacyEntry>,
    mask_subtree_roots: Vec<u32>,
    next_gen: u32,
}

impl MountTranslator {
    pub fn new(policy: PrivacyPolicy) -> Self {
        let mut nodes = HashMap::new();
        let mut mask_subtree_roots = Vec::new();
        if policy.default_level == PrivacyLevel::MaskSubtree {
            mask_subtree_roots.push(ROOT_ID);
        }
        nodes.insert(
            ROOT_ID,
            NodePrivacyEntry {
                own_level: policy.default_level,
                parent: None,
                frame: [0.0; 4],
                scroll_offset: [0.0; 2],
                secure_input: false,
                redacted_placeholder_emitted: false,
            },
        );
        Self {
            policy,
            nodes,
            mask_subtree_roots,
            next_gen: 1,
        }
    }

    pub fn policy(&self) -> &PrivacyPolicy {
        &self.policy
    }

    pub fn reset_for_new_epoch(&mut self) {
        self.nodes.clear();
        self.mask_subtree_roots.clear();
        if self.policy.default_level == PrivacyLevel::MaskSubtree {
            self.mask_subtree_roots.push(ROOT_ID);
        }
        self.nodes.insert(
            ROOT_ID,
            NodePrivacyEntry {
                own_level: self.policy.default_level,
                parent: None,
                frame: [0.0; 4],
                scroll_offset: [0.0; 2],
                secure_input: false,
                redacted_placeholder_emitted: false,
            },
        );
    }

    pub fn update_scroll_offset(&mut self, id: u32, x: f32, y: f32) {
        if let Some(entry) = self.nodes.get_mut(&id) {
            entry.scroll_offset = [x, y];
        }
    }

    #[inline]
    fn track_mask_subtree_root(&mut self, id: u32) {
        if !self.mask_subtree_roots.contains(&id) {
            self.mask_subtree_roots.push(id);
        }
    }

    /// Returns the nearest ancestor (excluding `id` itself) that has `MaskSubtree`, if any.
    #[inline]
    fn masked_subtree_ancestor(&self, id: u32) -> Option<u32> {
        if self.mask_subtree_roots.is_empty() {
            return None;
        }
        let mut cursor = self.nodes.get(&id).and_then(|e| e.parent);
        let mut hops = 0;
        while let Some(curr) = cursor {
            if hops > 128 {
                break;
            }
            hops += 1;
            if let Some(entry) = self.nodes.get(&curr) {
                if entry.own_level == PrivacyLevel::MaskSubtree {
                    return Some(curr);
                }
                cursor = entry.parent;
            } else {
                break;
            }
        }
        None
    }

    /// Effective privacy level of a node (inherits from ancestors with `MaskSubtree > MaskText > SafeStatic`).
    pub fn effective_privacy(&self, id: u32) -> PrivacyLevel {
        let own = self
            .nodes
            .get(&id)
            .map(|e| e.own_level)
            .unwrap_or(self.policy.default_level);
        if own == PrivacyLevel::MaskSubtree {
            return PrivacyLevel::MaskSubtree;
        }
        if self.masked_subtree_ancestor(id).is_some() {
            return PrivacyLevel::MaskSubtree;
        }
        own
    }

    fn screen_box(&self, id: u32) -> Option<[f32; 4]> {
        let entry = self.nodes.get(&id)?;
        let mut x = entry.frame[0];
        let mut y = entry.frame[1];
        let w = entry.frame[2];
        let h = entry.frame[3];
        let mut cursor = entry.parent;
        let mut hops = 0;
        while let Some(pid) = cursor {
            if hops > 128 {
                break;
            }
            hops += 1;
            let Some(p) = self.nodes.get(&pid) else {
                break;
            };
            x += p.frame[0] - p.scroll_offset[0];
            y += p.frame[1] - p.scroll_offset[1];
            cursor = p.parent;
        }
        Some([x, y, w, h])
    }

    fn find_mask_subtree_hit(&self, x: f32, y: f32, target: Option<u32>) -> Option<(u32, [f32; 4])> {
        if self.mask_subtree_roots.is_empty() {
            return None;
        }
        if let Some(tid) = target {
            if let Some(anc) = self.masked_subtree_ancestor(tid) {
                if let Some(b) = self.screen_box(anc) {
                    return Some((anc, b));
                }
            }
            if let Some(entry) = self.nodes.get(&tid) {
                if entry.own_level == PrivacyLevel::MaskSubtree {
                    if let Some(b) = self.screen_box(tid) {
                        return Some((tid, b));
                    }
                }
            }
        }

        // Only scan tracked MaskSubtree roots rather than the entire node table.
        for &id in &self.mask_subtree_roots {
            if let Some(b) = self.screen_box(id) {
                if x >= b[0] && x <= b[0] + b[2] && y >= b[1] && y <= b[1] + b[3] {
                    return Some((id, b));
                }
            }
        }
        None
    }

    /// Checks whether a tap hits a `MaskSubtree` node (by target NodeId or bounding box)
    /// and strips inner target + fine coordinates before enqueueing.
    pub fn redact_tap(&self, x: f32, y: f32, target: Option<u32>) -> (f32, f32, Option<u32>, bool) {
        let hit = self.find_mask_subtree_hit(x, y, target);
        redact_tap_coords(x, y, target, hit)
    }

    /// Redacts pointer samples before crossing threads:
    /// - Continuous `Move` / `Scroll` inside any `MaskSubtree` returns `None` (dropped completely).
    /// - Discrete `Down` / `Up` snaps to outer container center with `masked = true`.
    pub fn redact_pointer(
        &self,
        x: f32,
        y: f32,
        phase: PointerPhase,
        target: Option<u32>,
    ) -> Option<(f32, f32, Option<u32>, bool)> {
        let hit = self.find_mask_subtree_hit(x, y, target);
        let is_continuous = matches!(phase, PointerPhase::Move | PointerPhase::Scroll);
        redact_pointer_coords(x, y, target, is_continuous, hit)
    }

    /// Translates and redacts a real `nsh_core::MountBatch` into protocol v2 `Op`s.
    /// Returns `(ops, skipped_count, placeholder_counts)`.
    pub fn translate_batch(
        &mut self,
        batch: &MountBatch,
    ) -> (Vec<Op>, u32, BTreeMap<String, u32>) {
        // First pass: capture privacy markers (`ViewProps.test_id` / `native_id`) and parent links
        // so that items in the same batch (e.g. Create -> Insert -> ViewProps -> Text) inherit
        // `MaskSubtree` / `SafeStatic` accurately before redaction.
        let mut newly_masked: Vec<u32> = Vec::new();
        for item in &batch.items {
            match item {
                MountItem::Create { id, .. } => {
                    let default_level = self.policy.default_level;
                    self.nodes.entry(*id).or_insert_with(|| NodePrivacyEntry {
                        own_level: default_level,
                        ..Default::default()
                    });
                    if default_level == PrivacyLevel::MaskSubtree {
                        self.track_mask_subtree_root(*id);
                    }
                }
                MountItem::Insert { parent, child, .. } => {
                    self.nodes.entry(*child).or_default().parent = Some(*parent);
                }
                MountItem::ViewProps { id, props } => {
                    let marker = props
                        .test_id
                        .as_deref()
                        .or(props.native_id.as_deref());
                    let level = self.policy.resolve_marker(marker);
                    let escalated = {
                        let entry = self.nodes.entry(*id).or_default();
                        // Escalation is sticky for MaskSubtree; explicit SafeStatic allowed if not masked.
                        if entry.own_level != PrivacyLevel::MaskSubtree {
                            entry.own_level = level;
                            level == PrivacyLevel::MaskSubtree
                        } else {
                            false
                        }
                    };
                    if escalated {
                        self.track_mask_subtree_root(*id);
                        newly_masked.push(*id);
                    }
                }
                MountItem::Input { id, config } => {
                    let entry = self.nodes.entry(*id).or_default();
                    entry.secure_input = config.secure;
                }
                _ => {}
            }
        }

        let mut ops = Vec::with_capacity(batch.items.len());
        let mut skipped = 0u32;
        let mut placeholders: BTreeMap<String, u32> = BTreeMap::new();

        for item in &batch.items {
            match item {
                MountItem::TreeOrder(order) => {
                    let filtered: Vec<u32> = order
                        .iter()
                        .copied()
                        .filter(|&id| self.masked_subtree_ancestor(id).is_none())
                        .collect();
                    ops.push(Op::TreeOrder { order: filtered });
                }
                MountItem::Create { id, kind } => {
                    if self.masked_subtree_ancestor(*id).is_some() {
                        skipped += 1;
                        continue;
                    }
                    let privacy = self.effective_privacy(*id);
                    let generation = self.next_gen;
                    self.next_gen += 1;
                    let mapped_kind = map_view_kind(*kind);
                    ops.push(Op::Create {
                        id: *id,
                        kind: mapped_kind,
                        privacy,
                        generation,
                    });
                    if privacy == PrivacyLevel::MaskSubtree {
                        if let Some(e) = self.nodes.get_mut(id) {
                            e.redacted_placeholder_emitted = true;
                        }
                        *placeholders.entry("mask_subtree".to_string()).or_insert(0) += 1;
                        ops.push(Op::Placeholder {
                            id: *id,
                            control: "sensitive_subtree".to_string(),
                            reason: "MaskSubtree policy stripped inner hierarchy and fine taps"
                                .to_string(),
                        });
                    } else if matches!(
                        mapped_kind,
                        ViewKindTag::Image
                            | ViewKindTag::Canvas
                            | ViewKindTag::WebView
                            | ViewKindTag::Native
                            | ViewKindTag::Video
                    ) {
                        let control = format!("{mapped_kind:?}").to_ascii_lowercase();
                        *placeholders.entry(control.clone()).or_insert(0) += 1;
                        ops.push(Op::Placeholder {
                            id: *id,
                            control,
                            reason: "Media/native content redacted and rendered as placeholder in v2"
                                .to_string(),
                        });
                    }
                }
                MountItem::Insert {
                    parent,
                    child,
                    before,
                } => {
                    if self.masked_subtree_ancestor(*child).is_some() {
                        skipped += 1;
                        continue;
                    }
                    let safe_before =
                        before.filter(|&b| self.masked_subtree_ancestor(b).is_none());
                    ops.push(Op::Insert {
                        parent: *parent,
                        child: *child,
                        before: safe_before,
                    });
                }
                MountItem::Remove { id } => {
                    if self.masked_subtree_ancestor(*id).is_some() {
                        skipped += 1;
                        continue;
                    }
                    if let Some(entry) = self.nodes.get_mut(id) {
                        entry.parent = None;
                    }
                    ops.push(Op::Remove { id: *id });
                }
                MountItem::Delete { id } => {
                    let inside_masked = self.masked_subtree_ancestor(*id).is_some();
                    if let Some(removed) = self.nodes.remove(id) {
                        if removed.own_level == PrivacyLevel::MaskSubtree {
                            self.mask_subtree_roots.retain(|&m| m != *id);
                        }
                    }
                    if inside_masked {
                        skipped += 1;
                        continue;
                    }
                    ops.push(Op::Delete { id: *id });
                }
                MountItem::Frame { id, frame } => {
                    let f = [
                        frame.origin.x.0,
                        frame.origin.y.0,
                        frame.size.width.0,
                        frame.size.height.0,
                    ];
                    if let Some(entry) = self.nodes.get_mut(id) {
                        entry.frame = f;
                    }
                    if self.masked_subtree_ancestor(*id).is_some() {
                        skipped += 1;
                        continue;
                    }
                    ops.push(Op::Frame {
                        id: *id,
                        x: f[0],
                        y: f[1],
                        w: f[2],
                        h: f[3],
                    });
                }
                MountItem::FrameFrom { id, from, by } => {
                    if self.masked_subtree_ancestor(*id).is_some() {
                        skipped += 1;
                        continue;
                    }
                    ops.push(Op::FrameFrom {
                        id: *id,
                        from: *from,
                        rates: by.rates,
                        side: by.side.map(|s| format!("{s:?}").to_ascii_lowercase()),
                    });
                }
                MountItem::FrameContent { id, resize, size } => {
                    if self.masked_subtree_ancestor(*id).is_some() {
                        skipped += 1;
                        continue;
                    }
                    ops.push(Op::FrameContent {
                        id: *id,
                        resize: format!("{resize:?}").to_ascii_lowercase(),
                        w: size.width.0,
                        h: size.height.0,
                    });
                }
                MountItem::Overflow { id, extent } => {
                    if self.masked_subtree_ancestor(*id).is_some() {
                        skipped += 1;
                        continue;
                    }
                    ops.push(Op::Overflow {
                        id: *id,
                        extent: extent.map(|b| {
                            [
                                b.origin.x.0,
                                b.origin.y.0,
                                b.size.width.0,
                                b.size.height.0,
                            ]
                        }),
                    });
                }
                MountItem::ViewStyle { id, style } => {
                    if self.masked_subtree_ancestor(*id).is_some() {
                        skipped += 1;
                        continue;
                    }
                    let border_width = style
                        .borders
                        .widths
                        .top
                        .0
                        .max(style.borders.widths.bottom.0)
                        .max(style.borders.widths.left.0)
                        .max(style.borders.widths.right.0);
                    let border_color = if border_width > 0.0 {
                        color_to_hex(style.borders.colors[0])
                            .or_else(|| color_to_hex(style.borders.colors[2]))
                            .or_else(|| color_to_hex(style.borders.colors[1]))
                            .or_else(|| color_to_hex(style.borders.colors[3]))
                    } else {
                        None
                    };
                    ops.push(Op::Style {
                        id: *id,
                        bg: color_to_hex(style.background_color),
                        radius: style.border_radius.0,
                        opacity: style.opacity.clamp(0.0, 1.0),
                        overflow_hidden: style.overflow_hidden,
                        hidden: style.hidden,
                        border_color,
                        border_width,
                    });
                }
                MountItem::Text { id, text, .. } => {
                    if self.masked_subtree_ancestor(*id).is_some() {
                        skipped += 1;
                        continue;
                    }
                    let level = self.effective_privacy(*id);
                    let redacted = self.policy.redact_text(&text.text, level);
                    let first_style = text
                        .spans
                        .first()
                        .map(|s| &s.style)
                        .or(text.paragraph_strut.as_ref());
                    let text_align = match text.align {
                        TextAlign::Center => Some("center".to_string()),
                        TextAlign::Right => Some("right".to_string()),
                        TextAlign::Left | TextAlign::Auto => Some("left".to_string()),
                        TextAlign::Justify => Some("justify".to_string()),
                    };
                    let style = first_style.map(|s| TextStyleMeta {
                        color: color_to_hex(s.color),
                        font_size: (s.font_size.0 > 0.0).then_some(s.font_size.0),
                        font_weight: (s.font_weight > 0).then_some(s.font_weight),
                        line_height: (s.line_height.0 > 0.0).then_some(s.line_height.0),
                        text_align: text_align.clone(),
                        no_wrap: text.no_wrap,
                    });
                    ops.push(Op::Text {
                        id: *id,
                        display: redacted.display,
                        masked: redacted.masked,
                        char_len: redacted.char_len,
                        style: style.map(Box::new),
                    });
                }
                MountItem::Input { id, config } => {
                    if self.masked_subtree_ancestor(*id).is_some() {
                        skipped += 1;
                        continue;
                    }
                    // Never record placeholder or input strings; only length + composing + secure.
                    ops.push(Op::Input {
                        id: *id,
                        len: 0,
                        composing: false,
                        secure: config.secure,
                    });
                }
                MountItem::InputValue { id, text, .. } => {
                    if self.masked_subtree_ancestor(*id).is_some() {
                        skipped += 1;
                        continue;
                    }
                    let secure = self
                        .nodes
                        .get(id)
                        .map(|e| e.secure_input)
                        .unwrap_or(false);
                    // Zero plaintext: strictly record character count only.
                    ops.push(Op::Input {
                        id: *id,
                        len: text.chars().count(),
                        composing: false,
                        secure,
                    });
                }
                MountItem::InputContent { .. } => {
                    // Input inner content box is layout detail; skip without exposing text.
                    skipped += 1;
                }
                MountItem::ScrollContent { id, size } => {
                    if self.masked_subtree_ancestor(*id).is_some() {
                        skipped += 1;
                        continue;
                    }
                    ops.push(Op::ScrollContent {
                        id: *id,
                        w: size.width.0,
                        h: size.height.0,
                    });
                }
                MountItem::ModalConfig { id, config } => {
                    if self.masked_subtree_ancestor(*id).is_some() {
                        skipped += 1;
                        continue;
                    }
                    ops.push(Op::Modal {
                        id: *id,
                        presented: true,
                        animation: format!("{:?}", config.animation),
                        presentation: format!("{:?}", config.presentation),
                    });
                }
                MountItem::Image { id, .. } => {
                    if self.masked_subtree_ancestor(*id).is_some() {
                        skipped += 1;
                        continue;
                    }
                    // Never record image URL or binary source.
                    *placeholders.entry("image".to_string()).or_insert(0) += 1;
                    ops.push(Op::Placeholder {
                        id: *id,
                        control: "image".to_string(),
                        reason: "Image source URL redacted by privacy policy".to_string(),
                    });
                }
                MountItem::Canvas { id, .. } => {
                    if self.masked_subtree_ancestor(*id).is_some() {
                        skipped += 1;
                        continue;
                    }
                    *placeholders.entry("canvas".to_string()).or_insert(0) += 1;
                    ops.push(Op::Placeholder {
                        id: *id,
                        control: "canvas".to_string(),
                        reason: "Canvas drawing commands not captured in v2".to_string(),
                    });
                }
                MountItem::NativeProps { id, .. } => {
                    if self.masked_subtree_ancestor(*id).is_some() {
                        skipped += 1;
                        continue;
                    }
                    *placeholders.entry("native_control".to_string()).or_insert(0) += 1;
                    ops.push(Op::Placeholder {
                        id: *id,
                        control: "webview_or_video".to_string(),
                        reason: "WebView/Video URLs and native payloads redacted".to_string(),
                    });
                }
                MountItem::Component { id, .. } => {
                    if self.masked_subtree_ancestor(*id).is_some() {
                        skipped += 1;
                        continue;
                    }
                    *placeholders.entry("native_component".to_string()).or_insert(0) += 1;
                    ops.push(Op::Placeholder {
                        id: *id,
                        control: "native_component".to_string(),
                        reason: "Registered native component rendered as placeholder".to_string(),
                    });
                }
                MountItem::Shader { id, .. } | MountItem::GpuView { id, .. } => {
                    if self.masked_subtree_ancestor(*id).is_some() {
                        skipped += 1;
                        continue;
                    }
                    *placeholders.entry("gpu_shader".to_string()).or_insert(0) += 1;
                    ops.push(Op::Placeholder {
                        id: *id,
                        control: "gpu_shader".to_string(),
                        reason: "GPU/Shader pixels excluded in v2".to_string(),
                    });
                }
                // ScrollBy is intentionally NOT accumulated into scroll offset (platform absolute
                // scroll events are the single source of truth to prevent double counting).
                MountItem::ScrollBy { .. }
                | MountItem::ViewProps { .. }
                | MountItem::AccessibilityLabel { .. }
                | MountItem::Events { .. }
                | MountItem::TrackStates { .. }
                | MountItem::ProjectStates { .. }
                | MountItem::ScrollConfig { .. }
                | MountItem::ScrollBehavior { .. }
                | MountItem::StickyCells { .. }
                | MountItem::Refreshing { .. }
                | MountItem::LayoutDirection { .. }
                | MountItem::Appearance { .. }
                | MountItem::Keymap(_)
                | MountItem::ShaderTransition { .. }
                | MountItem::NavShader { .. }
                | MountItem::ShaderInput { .. }
                | MountItem::AnimationBindings { .. }
                | MountItem::Gestures { .. }
                | MountItem::LayoutAnimation(_)
                | MountItem::Animation(_)
                | MountItem::ScreenConfig { .. }
                | MountItem::ComponentPropSlots { .. }
                | MountItem::ComponentProps { .. }
                | MountItem::Command { .. } => {
                    skipped += 1;
                }
            }
        }

        // Ensure any node that became MaskSubtree via ViewProps in this batch has its placeholder
        // emitted if Create happened earlier (avoids scanning the entire node map on every batch).
        for id in newly_masked {
            if let Some(entry) = self.nodes.get_mut(&id) {
                if entry.own_level == PrivacyLevel::MaskSubtree
                    && !entry.redacted_placeholder_emitted
                {
                    entry.redacted_placeholder_emitted = true;
                    *placeholders.entry("mask_subtree".to_string()).or_insert(0) += 1;
                    ops.push(Op::Placeholder {
                        id,
                        control: "sensitive_subtree".to_string(),
                        reason: "MaskSubtree policy stripped inner hierarchy and fine taps"
                            .to_string(),
                    });
                }
            }
        }

        (ops, skipped, placeholders)
    }

    pub fn node_exists(&self, id: NodeId) -> bool {
        self.nodes.contains_key(&id)
    }

    pub fn is_inside_masked_subtree(&self, id: NodeId) -> bool {
        self.masked_subtree_ancestor(id).is_some()
            || self
                .nodes
                .get(&id)
                .is_some_and(|e| e.own_level == PrivacyLevel::MaskSubtree)
    }
}

/// A no-op `MountSink` useful for headless testing and scripted real-Core demos.
#[derive(Debug, Default)]
pub struct NoopMountSink {
    pub received_batches: Mutex<usize>,
}

impl MountSink for NoopMountSink {
    fn submit(&self, _batch: MountBatch) {
        if let Ok(mut guard) = self.received_batches.lock() {
            *guard += 1;
        }
    }

    fn needs_tree_order(&self) -> bool {
        true
    }
}

/// Zero-invasion decorator wrapping any `nsh_engine::MountSink`.
/// Captures every `MountBatch` at the engine-to-platform boundary without modifying `nsh-core`.
pub struct ObservingMountSink<S: MountSink> {
    inner: S,
    recorder: Arc<SessionRecorder>,
    auto_record_applied: bool,
}

impl<S: MountSink> ObservingMountSink<S> {
    pub fn new(inner: S, recorder: Arc<SessionRecorder>) -> Self {
        Self {
            inner,
            recorder,
            auto_record_applied: false,
        }
    }

    /// When enabled (e.g. synchronous headless sinks), immediately records a platform `applied`
    /// confirmation right after `inner.submit(batch)` returns. In real async UI hosts, leave
    /// this `false` and call `recorder.record_applied(&[batch_id])` from the platform UI thread.
    pub fn with_auto_applied(mut self, auto: bool) -> Self {
        self.auto_record_applied = auto;
        self
    }

    pub fn inner(&self) -> &S {
        &self.inner
    }

    /// Observes and forwards a batch, returning the assigned batch ID (if recorded).
    pub fn submit_observed(&self, batch: MountBatch) -> Option<u64> {
        let batch_id = if !batch.items.is_empty() {
            self.recorder.record_mount_batch(&batch)
        } else {
            None
        };
        self.inner.submit(batch);
        if self.auto_record_applied {
            if let Some(bid) = batch_id {
                self.recorder.record_applied(&[bid]);
            }
        }
        batch_id
    }
}

impl<S: MountSink> MountSink for ObservingMountSink<S> {
    fn submit(&self, batch: MountBatch) {
        let _ = self.submit_observed(batch);
    }

    fn needs_content_height(&self) -> bool {
        self.inner.needs_content_height()
    }

    fn submit_with_content_height(&self, batch: MountBatch, content_height: Option<Points>) {
        let batch_id = if !batch.items.is_empty() {
            self.recorder.record_mount_batch(&batch)
        } else {
            None
        };
        self.inner.submit_with_content_height(batch, content_height);
        if self.auto_record_applied {
            if let Some(bid) = batch_id {
                self.recorder.record_applied(&[bid]);
            }
        }
    }

    fn needs_tree_order(&self) -> bool {
        true
    }

    fn needs_projected_states(&self) -> bool {
        self.inner.needs_projected_states()
    }
}
