use std::collections::BTreeMap;
use std::fmt;
use std::io;
use std::mem::size_of;

use serde::{Deserialize, Deserializer, Serialize, de};

use crate::privacy::{PrivacyLevel, PrivacyPolicySummary};

pub const PROTOCOL_MAJOR: u32 = 2;
pub const PROTOCOL_MINOR: u32 = 0;
pub const PROTOCOL_VERSION: &str = "2.0";

/// Stable 64-bit FNV-1a checksum used for segment and payload truncation detection.
pub fn compute_fnv1a64(bytes: &[u8]) -> u64 {
    let mut hasher = Fnv1a64Writer::new();
    let _ = io::Write::write_all(&mut hasher, bytes);
    hasher.finish()
}

/// Zero-allocation streaming `std::io::Write` sink that computes FNV-1a64 and byte count on the fly.
#[derive(Debug, Clone)]
pub struct Fnv1a64Writer {
    hash: u64,
    bytes_written: usize,
}

impl Fnv1a64Writer {
    pub const fn new() -> Self {
        Self {
            hash: 0xcbf2_9ce4_8422_2325,
            bytes_written: 0,
        }
    }

    pub const fn finish(&self) -> u64 {
        self.hash
    }

    pub const fn bytes_written(&self) -> usize {
        self.bytes_written
    }

    pub fn reset(&mut self) {
        self.hash = 0xcbf2_9ce4_8422_2325;
        self.bytes_written = 0;
    }
}

impl Default for Fnv1a64Writer {
    fn default() -> Self {
        Self::new()
    }
}

impl io::Write for Fnv1a64Writer {
    #[inline]
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut h = self.hash;
        for &b in buf {
            h ^= b as u64;
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        self.hash = h;
        self.bytes_written += buf.len();
        Ok(buf.len())
    }

    #[inline]
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub fn format_checksum(hash: u64) -> String {
    format!("{hash:016x}")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ViewKindTag {
    Root,
    View,
    Text,
    Image,
    Scroll,
    Input,
    Stack,
    Screen,
    Modal,
    HeaderItem,
    InputAccessory,
    Canvas,
    WebView,
    Native,
    Video,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MarkNamespace {
    Chat,
    Agent,
    Qa,
    System,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MarkCode {
    Send,
    RequestStart,
    FirstOutput,
    Finish,
    Error,
    Bookmark,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GapCode {
    Overflow,
    Truncated,
    MissingBatch,
    UnsupportedStructure,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MarkDictEntry {
    pub namespace: MarkNamespace,
    pub code: MarkCode,
    pub label: String,
    pub category: String,
}

/// Compile-time static dictionary of allowed business marks.
/// Arbitrary free text or business JSON is forbidden by protocol v2.
pub fn default_mark_dictionary() -> Vec<MarkDictEntry> {
    vec![
        MarkDictEntry {
            namespace: MarkNamespace::Chat,
            code: MarkCode::Send,
            label: "User Send".to_string(),
            category: "interaction".to_string(),
        },
        MarkDictEntry {
            namespace: MarkNamespace::Agent,
            code: MarkCode::RequestStart,
            label: "Agent Request Start".to_string(),
            category: "agent".to_string(),
        },
        MarkDictEntry {
            namespace: MarkNamespace::Agent,
            code: MarkCode::FirstOutput,
            label: "Agent First Output".to_string(),
            category: "agent".to_string(),
        },
        MarkDictEntry {
            namespace: MarkNamespace::Agent,
            code: MarkCode::Finish,
            label: "Agent Finish".to_string(),
            category: "agent".to_string(),
        },
        MarkDictEntry {
            namespace: MarkNamespace::Agent,
            code: MarkCode::Error,
            label: "Agent Error".to_string(),
            category: "error".to_string(),
        },
        MarkDictEntry {
            namespace: MarkNamespace::Qa,
            code: MarkCode::Bookmark,
            label: "Issue Bookmark".to_string(),
            category: "bookmark".to_string(),
        },
        MarkDictEntry {
            namespace: MarkNamespace::System,
            code: MarkCode::Error,
            label: "System Warning".to_string(),
            category: "system".to_string(),
        },
    ]
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ViewportState {
    pub w: f32,
    pub h: f32,
    /// [top, right, bottom, left] logical points; bottom carries keyboard inset.
    pub inset: [f32; 4],
}

impl Default for ViewportState {
    fn default() -> Self {
        Self {
            w: 390.0,
            h: 844.0,
            inset: [0.0, 0.0, 0.0, 0.0],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct TimeRange {
    pub start_us: u64,
    pub end_us: u64,
    pub duration_us: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct CoverageReport {
    pub supported_ops: Vec<String>,
    pub placeholder_kinds: BTreeMap<String, u32>,
    pub skipped_items: u64,
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IntegrityStatus {
    Complete,
    PartialGap,
    Truncated,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SegmentChecksum {
    pub start_seq: u64,
    pub end_seq: u64,
    pub event_count: usize,
    pub byte_len: usize,
    pub fnv1a64: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IntegrityReport {
    pub status: IntegrityStatus,
    pub gap_count: u32,
    pub lost_ops: u64,
    pub committed_batches: u64,
    pub applied_batches: u64,
    pub evicted_checkpoints: u32,
    pub event_count: usize,
    pub events_checksum: String,
    pub segment_checksums: Vec<SegmentChecksum>,
    pub stop_reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TraceFileV2 {
    pub version: String,
    pub major: u32,
    pub minor: u32,
    pub session_id: String,
    pub surface_id: u32,
    pub root: u32,
    pub app_version: String,
    pub platform: String,
    pub title: String,
    pub viewport: ViewportState,
    pub time_range: TimeRange,
    pub privacy_policy: PrivacyPolicySummary,
    pub mark_dictionary: Vec<MarkDictEntry>,
    pub coverage: CoverageReport,
    pub integrity: IntegrityReport,
    pub events: Vec<EventV2>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BaseEvent {
    pub seq: u64,
    pub t_us: u64,
    pub surface: u32,
    pub epoch: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EventV2 {
    #[serde(flatten)]
    pub base: BaseEvent,
    #[serde(flatten)]
    pub payload: EventPayload,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PointerPhase {
    Move,
    Down,
    Up,
    Scroll,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EventPayload {
    Commit {
        batch: u64,
        ops: Vec<Op>,
        skipped: u32,
    },
    Applied {
        batches: Vec<u64>,
    },
    Tap {
        x: f32,
        y: f32,
        #[serde(skip_serializing_if = "Option::is_none")]
        target: Option<u32>,
        #[serde(default)]
        masked: bool,
    },
    Pointer {
        x: f32,
        y: f32,
        phase: PointerPhase,
        #[serde(skip_serializing_if = "Option::is_none")]
        target: Option<u32>,
        #[serde(default)]
        masked: bool,
    },
    Scroll {
        id: u32,
        x: f32,
        y: f32,
        #[serde(rename = "final")]
        is_final: bool,
    },
    Viewport {
        w: f32,
        h: f32,
        inset: [f32; 4],
    },
    Mark {
        namespace: MarkNamespace,
        code: MarkCode,
        #[serde(skip_serializing_if = "Option::is_none")]
        request: Option<u32>,
    },
    Checkpoint {
        state: Box<MirrorState>,
        #[serde(rename = "throughSeq")]
        through_seq: u64,
    },
    Gap {
        reason: GapCode,
        lost: u32,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Op {
    Create {
        id: u32,
        kind: ViewKindTag,
        privacy: PrivacyLevel,
        #[serde(default, rename = "gen")]
        generation: u32,
    },
    Insert {
        parent: u32,
        child: u32,
        #[serde(skip_serializing_if = "Option::is_none")]
        before: Option<u32>,
    },
    Remove {
        id: u32,
    },
    Delete {
        id: u32,
    },
    Frame {
        id: u32,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
    },
    FrameFrom {
        id: u32,
        from: u32,
        rates: [f32; 4],
        #[serde(skip_serializing_if = "Option::is_none")]
        side: Option<String>,
    },
    FrameContent {
        id: u32,
        resize: String,
        w: f32,
        h: f32,
    },
    Overflow {
        id: u32,
        #[serde(skip_serializing_if = "Option::is_none")]
        extent: Option<[f32; 4]>,
    },
    TreeOrder {
        order: Vec<u32>,
    },
    Style {
        id: u32,
        #[serde(skip_serializing_if = "Option::is_none")]
        bg: Option<String>,
        radius: f32,
        opacity: f32,
        overflow_hidden: bool,
        #[serde(default)]
        hidden: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        border_color: Option<String>,
        #[serde(default)]
        border_width: f32,
    },
    Text {
        id: u32,
        display: String,
        masked: bool,
        char_len: usize,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        style: Option<Box<TextStyleMeta>>,
    },
    Input {
        id: u32,
        len: usize,
        composing: bool,
        secure: bool,
    },
    ScrollContent {
        id: u32,
        w: f32,
        h: f32,
    },
    Modal {
        id: u32,
        presented: bool,
        animation: String,
        presentation: String,
    },
    Placeholder {
        id: u32,
        control: String,
        reason: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeStyle {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bg: Option<String>,
    pub radius: f32,
    pub opacity: f32,
    pub overflow_hidden: bool,
    pub hidden: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub border_color: Option<String>,
    pub border_width: f32,
}

impl Default for NodeStyle {
    fn default() -> Self {
        Self {
            bg: None,
            radius: 0.0,
            opacity: 1.0,
            overflow_hidden: false,
            hidden: false,
            border_color: None,
            border_width: 0.0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct TextStyleMeta {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_size: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_weight: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_height: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_align: Option<String>,
    #[serde(default)]
    pub no_wrap: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MirrorNode {
    pub id: u32,
    #[serde(rename = "gen")]
    pub generation: u32,
    pub kind: ViewKindTag,
    pub privacy: PrivacyLevel,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<u32>,
    pub children: Vec<u32>,
    pub frame: [f32; 4],
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frame_from: Option<FrameFromState>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frame_content: Option<FrameContentState>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub overflow_extent: Option<[f32; 4]>,
    pub style: NodeStyle,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default)]
    pub text_masked: bool,
    #[serde(default)]
    pub text_char_len: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_style: Option<TextStyleMeta>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_state: Option<InputMirrorState>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scroll_content: Option<[f32; 2]>,
    #[serde(default)]
    pub scroll_offset: [f32; 2],
    #[serde(skip_serializing_if = "Option::is_none")]
    pub modal_state: Option<ModalMirrorState>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<PlaceholderInfo>,
    pub created_seq: u64,
    pub last_change_seq: u64,
    pub last_change_batch: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FrameFromState {
    pub from: u32,
    pub rates: [f32; 4],
    #[serde(skip_serializing_if = "Option::is_none")]
    pub side: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FrameContentState {
    pub resize: String,
    pub w: f32,
    pub h: f32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InputMirrorState {
    pub len: usize,
    pub composing: bool,
    pub secure: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModalMirrorState {
    pub presented: bool,
    pub animation: String,
    pub presentation: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaceholderInfo {
    pub control: String,
    pub reason: String,
}

fn deserialize_u32_map<'de, D, V>(deserializer: D) -> Result<BTreeMap<u32, V>, D::Error>
where
    D: Deserializer<'de>,
    V: Deserialize<'de>,
{
    #[derive(Eq, Ord, PartialEq, PartialOrd)]
    struct U32Key(u32);
    impl<'de> Deserialize<'de> for U32Key {
        fn deserialize<D2>(deserializer: D2) -> Result<Self, D2::Error>
        where
            D2: Deserializer<'de>,
        {
            struct U32KeyVisitor;
            impl<'de> de::Visitor<'de> for U32KeyVisitor {
                type Value = U32Key;
                fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                    f.write_str("a u32 or decimal string node id")
                }
                fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
                    u32::try_from(v)
                        .map(U32Key)
                        .map_err(|_| E::custom(format!("node id out of u32 range: {v}")))
                }
                fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
                    u32::try_from(v)
                        .map(U32Key)
                        .map_err(|_| E::custom(format!("node id out of u32 range: {v}")))
                }
                fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
                    v.parse::<u32>()
                        .map(U32Key)
                        .map_err(|_| E::custom(format!("invalid u32 node id '{v}'")))
                }
            }
            deserializer.deserialize_any(U32KeyVisitor)
        }
    }

    let raw = BTreeMap::<U32Key, V>::deserialize(deserializer)?;
    Ok(raw.into_iter().map(|(k, v)| (k.0, v)).collect())
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MirrorState {
    pub root: u32,
    pub epoch: u32,
    pub viewport: ViewportState,
    #[serde(deserialize_with = "deserialize_u32_map")]
    pub nodes: BTreeMap<u32, MirrorNode>,
    pub tree_order: Vec<u32>,
    pub unapplied_batches: Vec<u64>,
    pub applied_batches: Vec<u64>,
    pub next_gen: u32,
    pub corrupted: bool,
}

impl MirrorState {
    pub fn new(root: u32, epoch: u32, viewport: ViewportState) -> Self {
        let mut nodes = BTreeMap::new();
        nodes.insert(
            root,
            MirrorNode {
                id: root,
                generation: 0,
                kind: ViewKindTag::Root,
                privacy: PrivacyLevel::MaskText,
                parent: None,
                children: Vec::new(),
                frame: [0.0, 0.0, viewport.w, viewport.h],
                frame_from: None,
                frame_content: None,
                overflow_extent: None,
                style: NodeStyle::default(),
                text: None,
                text_masked: false,
                text_char_len: 0,
                text_style: None,
                input_state: None,
                scroll_content: None,
                scroll_offset: [0.0, 0.0],
                modal_state: None,
                placeholder: None,
                created_seq: 0,
                last_change_seq: 0,
                last_change_batch: None,
            },
        );
        Self {
            root,
            epoch,
            viewport,
            nodes,
            tree_order: vec![root],
            unapplied_batches: Vec::new(),
            applied_batches: Vec::new(),
            next_gen: 1,
            corrupted: false,
        }
    }

    /// Fast, allocation-free estimate of heap memory retained by this `MirrorState`.
    pub fn approx_heap_bytes(&self) -> usize {
        let mut total = size_of::<MirrorState>()
            + self.tree_order.capacity() * size_of::<u32>()
            + self.unapplied_batches.capacity() * size_of::<u64>()
            + self.applied_batches.capacity() * size_of::<u64>();
        // BTreeMap node overhead (~64 bytes per entry + key/value)
        total += self.nodes.len() * (size_of::<u32>() + size_of::<MirrorNode>() + 64);
        for node in self.nodes.values() {
            total += node.children.capacity() * size_of::<u32>();
            if let Some(bg) = &node.style.bg {
                total += bg.capacity();
            }
            if let Some(bc) = &node.style.border_color {
                total += bc.capacity();
            }
            if let Some(t) = &node.text {
                total += t.capacity();
            }
            if let Some(ts) = &node.text_style {
                if let Some(c) = &ts.color {
                    total += c.capacity();
                }
                if let Some(a) = &ts.text_align {
                    total += a.capacity();
                }
            }
            if let Some(ff) = &node.frame_from {
                if let Some(s) = &ff.side {
                    total += s.capacity();
                }
            }
            if let Some(fc) = &node.frame_content {
                total += fc.resize.capacity();
            }
            if let Some(m) = &node.modal_state {
                total += m.animation.capacity() + m.presentation.capacity();
            }
            if let Some(p) = &node.placeholder {
                total += p.control.capacity() + p.reason.capacity();
            }
        }
        total
    }
}

impl Op {
    /// Fast, allocation-free estimate of heap bytes owned by this `Op` beyond its inline slot.
    pub fn approx_extra_heap_bytes(&self) -> usize {
        match self {
            Op::TreeOrder { order } => order.capacity() * size_of::<u32>(),
            Op::FrameFrom { side, .. } => side.as_ref().map_or(0, String::capacity),
            Op::FrameContent { resize, .. } => resize.capacity(),
            Op::Style {
                bg, border_color, ..
            } => {
                bg.as_ref().map_or(0, String::capacity)
                    + border_color.as_ref().map_or(0, String::capacity)
            }
            Op::Text { display, style, .. } => {
                display.capacity()
                    + style.as_ref().map_or(0, |ts| {
                        size_of::<TextStyleMeta>()
                            + ts.color.as_ref().map_or(0, String::capacity)
                            + ts.text_align.as_ref().map_or(0, String::capacity)
                    })
            }
            Op::Modal {
                animation,
                presentation,
                ..
            } => animation.capacity() + presentation.capacity(),
            Op::Placeholder {
                control, reason, ..
            } => control.capacity() + reason.capacity(),
            _ => 0,
        }
    }
}

impl EventV2 {
    /// Fast, allocation-free estimate of total Rust memory (inline slot + owned heap) for this event.
    pub fn approx_heap_bytes(&self) -> usize {
        let extra = match &self.payload {
            EventPayload::Commit { ops, .. } => {
                ops.capacity() * size_of::<Op>()
                    + ops.iter().map(Op::approx_extra_heap_bytes).sum::<usize>()
            }
            EventPayload::Applied { batches } => batches.capacity() * size_of::<u64>(),
            EventPayload::Checkpoint { state, .. } => state.approx_heap_bytes(),
            _ => 0,
        };
        size_of::<EventV2>() + extra
    }
}
