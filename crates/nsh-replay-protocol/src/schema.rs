use std::collections::BTreeMap;
use std::fmt;
use std::io;
use std::mem::size_of;

use serde::{Deserialize, Deserializer, Serialize, de};

use crate::privacy::{InputStateBucket, PrivacyLevel, PrivacyPolicySummary};

pub const PROTOCOL_MAJOR: u32 = 3;
pub const PROTOCOL_MINOR: u32 = 0;
pub const PROTOCOL_VERSION: &str = "3.0";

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

/// Partitioned node key isolating nodes across surfaces, epochs, IDs, and reuse generations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeKey {
    pub surface_id: u32,
    pub epoch: u32,
    pub node_id: u32,
    pub generation: u32,
}

/// Compact node reference carried inside events already scoped by `(surface_id, epoch)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeRefId {
    pub node_id: u32,
    #[serde(default)]
    pub generation: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventSource {
    /// Cross-platform TSX L1 capture (+ optional zero-patch `NodeRef` bridge).
    TsxL1,
    /// On-demand read-only native platform probe (AppKit / UIKit / Windows MTA UIA).
    NativeProbeL2,
    /// Development / CI offline `nsh test --trace` redacted import.
    TraceModelL3,
    /// Read-only converted legacy v2 recording.
    LegacyV2,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceLevel {
    /// Directly observed event or exact `NodeRef` mapping.
    Observed,
    /// Heuristically inferred (e.g. geometry match without `NodeRef`).
    Inferred,
    /// Explicitly unknown / unattested (e.g. anonymous target or GPU compositing).
    Unknown,
    /// Partial snapshot (hit node/time budget or incomplete mount state).
    Partial,
    /// Logical model output from `nsh test --trace` (not on-screen proof).
    TraceModel,
    /// Legacy v2 read-only conversion.
    LegacyV2,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimeKind {
    Monotonic,
    Ordinal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SurfaceKind {
    MainWindow,
    Popup,
    Modal,
    FloatingPanel,
    TraceVirtual,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SurfaceAction {
    Open,
    Resize,
    Focus,
    Blur,
    Close,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetResolution {
    /// Exact `(surface_id, node_id)` resolved via public `NodeRef(pub NodeId)` bridge.
    NodeRefExact,
    /// Candidate inferred from TSX geometry/closure without native bridge.
    GeometryHeuristic,
    /// Resolved from on-demand native probe snapshot.
    NativeProbe,
    /// Target could not be verified (unregistered anonymous child or redacted).
    Unknown,
    /// Redacted to outer `MaskSubtree` container.
    MaskedContainer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TouchPhase {
    Start,
    Move,
    End,
    Cancel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActivationAction {
    Press,
    LongPress,
    Submit,
    Focus,
    Suppressed,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PointerEventsMode {
    #[default]
    Auto,
    None,
    BoxNone,
    BoxOnly,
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
    Overlay,
    Button,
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
    ProbeTimeout,
    TraceParseIsolation,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MarkDictEntry {
    pub namespace: MarkNamespace,
    pub code: MarkCode,
    pub label: String,
    pub category: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StaticDictEntry {
    pub code: String,
    pub label: String,
    pub category: String,
}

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

pub fn default_role_dictionary() -> Vec<StaticDictEntry> {
    vec![
        StaticDictEntry {
            code: "surface_root".to_string(),
            label: "Surface Root".to_string(),
            category: "container".to_string(),
        },
        StaticDictEntry {
            code: "button".to_string(),
            label: "Button".to_string(),
            category: "interactive".to_string(),
        },
        StaticDictEntry {
            code: "scroll_list".to_string(),
            label: "Scroll List".to_string(),
            category: "scroll".to_string(),
        },
        StaticDictEntry {
            code: "text_input".to_string(),
            label: "Text Input".to_string(),
            category: "input".to_string(),
        },
        StaticDictEntry {
            code: "password_input".to_string(),
            label: "Secure Password Input".to_string(),
            category: "sensitive".to_string(),
        },
        StaticDictEntry {
            code: "overlay".to_string(),
            label: "Overlay / Backdrop".to_string(),
            category: "overlay".to_string(),
        },
        StaticDictEntry {
            code: "message_anchor".to_string(),
            label: "Message Anchor".to_string(),
            category: "chat".to_string(),
        },
        StaticDictEntry {
            code: "sensitive_vault".to_string(),
            label: "Sensitive Subtree".to_string(),
            category: "sensitive".to_string(),
        },
    ]
}

pub fn default_test_id_dictionary() -> Vec<StaticDictEntry> {
    vec![
        StaticDictEntry {
            code: "chat-scroll".to_string(),
            label: "Chat Message List".to_string(),
            category: "scroll".to_string(),
        },
        StaticDictEntry {
            code: "send-btn".to_string(),
            label: "Send Button".to_string(),
            category: "interactive".to_string(),
        },
        StaticDictEntry {
            code: "transparent-overlay".to_string(),
            label: "Transparent Overlay".to_string(),
            category: "overlay".to_string(),
        },
        StaticDictEntry {
            code: "chat-input".to_string(),
            label: "Chat Composer Input".to_string(),
            category: "input".to_string(),
        },
        StaticDictEntry {
            code: "password-input".to_string(),
            label: "Password Field".to_string(),
            category: "sensitive".to_string(),
        },
        StaticDictEntry {
            code: "vault-card".to_string(),
            label: "Private Vault Card".to_string(),
            category: "sensitive".to_string(),
        },
        StaticDictEntry {
            code: "latest-reply".to_string(),
            label: "Latest Agent Reply Anchor".to_string(),
            category: "chat".to_string(),
        },
        StaticDictEntry {
            code: "floating-panel".to_string(),
            label: "Floating Inspector Panel".to_string(),
            category: "window".to_string(),
        },
    ]
}

/// Explicit separated safe-area and keyboard insets in logical Points `[top, right, bottom, left]`.
///
/// Important: in NSH mobile/desktop layouts, `keyboard[2]` already overlaps the bottom safe area,
/// so `effective_bottom()` MUST use `safe_area[2].max(keyboard[2])` — NEVER sum them!
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Insets {
    pub safe_area: [f32; 4],
    pub keyboard: [f32; 4],
}

impl Insets {
    pub fn effective_bottom(&self) -> f32 {
        self.safe_area[2].max(self.keyboard[2])
    }

    pub fn effective_top(&self) -> f32 {
        self.safe_area[0].max(self.keyboard[0])
    }

    pub fn effective_left(&self) -> f32 {
        self.safe_area[3].max(self.keyboard[3])
    }

    pub fn effective_right(&self) -> f32 {
        self.safe_area[1].max(self.keyboard[1])
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ViewportState {
    pub w: f32,
    pub h: f32,
    pub insets: Insets,
    #[serde(default = "default_scale_factor")]
    pub scale_factor: f32,
}

fn default_scale_factor() -> f32 {
    1.0
}

impl Default for ViewportState {
    fn default() -> Self {
        Self {
            w: 390.0,
            h: 844.0,
            insets: Insets::default(),
            scale_factor: 1.0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SurfaceDescriptor {
    pub surface_id: u32,
    pub window_instance: u32,
    pub space_id: u32,
    pub root: u32,
    pub kind: SurfaceKind,
    pub label_code: String,
    pub viewport: ViewportState,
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
    pub sources_present: Vec<EventSource>,
    pub supported_events: Vec<String>,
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
    pub evicted_keyframes: u32,
    pub event_count: usize,
    pub events_checksum: String,
    pub segment_checksums: Vec<SegmentChecksum>,
    pub stop_reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TraceFileV3 {
    pub version: String,
    pub major: u32,
    pub minor: u32,
    pub session_id: String,
    pub app_version: String,
    pub platform: String,
    pub title: String,
    #[serde(default)]
    pub legacy_v2_converted: bool,
    #[serde(deserialize_with = "deserialize_u32_map")]
    pub surfaces: BTreeMap<u32, SurfaceDescriptor>,
    pub time_range: TimeRange,
    pub privacy_policy: PrivacyPolicySummary,
    pub mark_dictionary: Vec<MarkDictEntry>,
    #[serde(default)]
    pub role_dictionary: Vec<StaticDictEntry>,
    #[serde(default)]
    pub test_id_dictionary: Vec<StaticDictEntry>,
    pub coverage: CoverageReport,
    pub integrity: IntegrityReport,
    pub events: Vec<EventV3>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BaseEventV3 {
    pub seq: u64,
    pub surface_id: u32,
    pub epoch: u32,
    pub window_instance: u32,
    pub space_id: u32,
    pub source: EventSource,
    pub evidence: EvidenceLevel,
    pub time_kind: TimeKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub t_us: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ordinal: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EventV3 {
    #[serde(flatten)]
    pub base: BaseEventV3,
    #[serde(flatten)]
    pub payload: EventPayloadV3,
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
#[serde(rename_all = "camelCase")]
pub struct RedactedTextPayload {
    pub display: String,
    pub masked: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub char_len: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<Box<TextStyleMeta>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeProbeNodeSnapshot {
    pub native_local_id: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_native_id: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linked_node_id: Option<u32>,
    pub kind: ViewKindTag,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub test_id_code: Option<String>,
    pub privacy: PrivacyLevel,
    /// Top-left origin logical Points `[x, y, w, h]`.
    pub frame: [f32; 4],
    pub hidden: bool,
    pub alpha: f32,
    pub clips_to_bounds: bool,
    pub z_order: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EventPayloadV3 {
    SurfaceLifecycle {
        action: SurfaceAction,
        surface_kind: SurfaceKind,
        label_code: String,
        viewport: ViewportState,
    },
    RegisterNode {
        node_id: u32,
        #[serde(default)]
        generation: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        parent: Option<u32>,
        view_kind: ViewKindTag,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        role_code: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        test_id_code: Option<String>,
        privacy: PrivacyLevel,
        frame: [f32; 4],
        #[serde(default)]
        style: NodeStyle,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<RedactedTextPayload>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scroll_content: Option<[f32; 2]>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        modal: Option<ModalMirrorState>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        placeholder: Option<PlaceholderInfo>,
        #[serde(default)]
        pointer_events: PointerEventsMode,
    },
    UpdateNode {
        node_id: u32,
        #[serde(default)]
        generation: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        parent: Option<Option<u32>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        frame: Option<[f32; 4]>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        style: Option<NodeStyle>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<RedactedTextPayload>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scroll_content: Option<[f32; 2]>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        modal: Option<ModalMirrorState>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        privacy: Option<PrivacyLevel>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pointer_events: Option<PointerEventsMode>,
    },
    UnregisterNode {
        node_id: u32,
        #[serde(default)]
        generation: u32,
    },
    ViewportInsets {
        viewport: ViewportState,
    },
    Scroll {
        node_id: u32,
        #[serde(default)]
        generation: u32,
        offset: [f32; 2],
        #[serde(default, skip_serializing_if = "Option::is_none")]
        size: Option<[f32; 2]>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        content_size: Option<[f32; 2]>,
        #[serde(default = "default_scale_factor")]
        zoom_scale: f32,
        #[serde(rename = "final")]
        is_final: bool,
    },
    Touch {
        phase: TouchPhase,
        pointer_id: u32,
        x: f32,
        y: f32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        local: Option<[f32; 2]>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target: Option<NodeRefId>,
        target_resolution: TargetResolution,
        #[serde(default)]
        masked: bool,
    },
    Activation {
        handler_node: NodeRefId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target_node: Option<NodeRefId>,
        action: ActivationAction,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        suppressed_reason: Option<String>,
    },
    Pointer {
        phase: PointerPhase,
        x: f32,
        y: f32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target: Option<NodeRefId>,
        #[serde(default)]
        masked: bool,
    },
    InputState {
        node_id: u32,
        #[serde(default)]
        generation: u32,
        redacted: bool,
        #[serde(default)]
        secure: bool,
        #[serde(default)]
        ime_composing: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        char_len: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        state_bucket: Option<InputStateBucket>,
    },
    Mark {
        namespace: MarkNamespace,
        code: MarkCode,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request: Option<u32>,
    },
    NativeSnapshot {
        snapshot_id: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        captured_at_us: Option<u64>,
        partial: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        partial_reason: Option<String>,
        viewport: ViewportState,
        nodes: Vec<NativeProbeNodeSnapshot>,
    },
    TraceBatch {
        step_verb: String,
        batch_ordinal: u64,
        ops: Vec<OpV3>,
        skipped: u32,
    },
    Keyframe {
        state: Box<SurfaceMirrorState>,
        #[serde(rename = "throughSeq")]
        through_seq: u64,
        #[serde(default)]
        partial: bool,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        missing_reasons: Vec<String>,
    },
    Gap {
        reason: GapCode,
        lost: u32,
    },
}

/// Redacted structural operations used by L3 `import-trace` and legacy v2 read-only upgrades.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum OpV3 {
    Create {
        id: u32,
        kind: ViewKindTag,
        privacy: PrivacyLevel,
        #[serde(default, rename = "gen")]
        generation: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        test_id_code: Option<String>,
    },
    Insert {
        parent: u32,
        child: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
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
    Style {
        id: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bg: Option<String>,
        radius: f32,
        opacity: f32,
        overflow_hidden: bool,
        #[serde(default)]
        hidden: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        border_color: Option<String>,
        #[serde(default)]
        border_width: f32,
    },
    Text {
        id: u32,
        display: String,
        masked: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        char_len: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        style: Option<Box<TextStyleMeta>>,
    },
    Input {
        id: u32,
        redacted: bool,
        secure: bool,
        ime_composing: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        char_len: Option<u32>,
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
    TreeOrder {
        order: Vec<u32>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NodeStyle {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bg: Option<String>,
    #[serde(default)]
    pub radius: f32,
    #[serde(default = "default_opacity")]
    pub opacity: f32,
    #[serde(default)]
    pub overflow_hidden: bool,
    #[serde(default)]
    pub hidden: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub border_color: Option<String>,
    #[serde(default)]
    pub border_width: f32,
}

fn default_opacity() -> f32 {
    1.0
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InputMirrorState {
    pub redacted: bool,
    pub secure: bool,
    pub ime_composing: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub char_len: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state_bucket: Option<InputStateBucket>,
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MirrorNodeV3 {
    pub id: u32,
    #[serde(rename = "gen")]
    pub generation: u32,
    pub kind: ViewKindTag,
    pub privacy: PrivacyLevel,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub test_id_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<u32>,
    pub children: Vec<u32>,
    pub frame: [f32; 4],
    pub style: NodeStyle,
    #[serde(default)]
    pub pointer_events: PointerEventsMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default)]
    pub text_masked: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_char_len: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_style: Option<TextStyleMeta>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_state: Option<InputMirrorState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scroll_content: Option<[f32; 2]>,
    #[serde(default)]
    pub scroll_offset: [f32; 2],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modal_state: Option<ModalMirrorState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<PlaceholderInfo>,
    pub created_seq: u64,
    pub last_change_seq: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeSnapshotState {
    pub snapshot_id: u64,
    pub seq: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub captured_at_us: Option<u64>,
    pub partial: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partial_reason: Option<String>,
    pub nodes: Vec<NativeProbeNodeSnapshot>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TouchDiagnosticState {
    pub seq: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub t_us: Option<u64>,
    pub x: f32,
    pub y: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<NodeRefId>,
    pub target_resolution: TargetResolution,
    pub masked: bool,
    pub activated_handler: Option<NodeRefId>,
    pub suppressed_reason: Option<String>,
}

pub(crate) fn deserialize_u32_map<'de, D, V>(deserializer: D) -> Result<BTreeMap<u32, V>, D::Error>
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
                    f.write_str("a u32 or decimal string id")
                }
                fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
                    u32::try_from(v)
                        .map(U32Key)
                        .map_err(|_| E::custom(format!("id out of u32 range: {v}")))
                }
                fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
                    u32::try_from(v)
                        .map(U32Key)
                        .map_err(|_| E::custom(format!("id out of u32 range: {v}")))
                }
                fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
                    v.parse::<u32>()
                        .map(U32Key)
                        .map_err(|_| E::custom(format!("invalid u32 id '{v}'")))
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
pub struct SurfaceMirrorState {
    pub surface_id: u32,
    pub window_instance: u32,
    pub space_id: u32,
    pub root: u32,
    pub epoch: u32,
    pub viewport: ViewportState,
    #[serde(deserialize_with = "deserialize_u32_map")]
    pub nodes: BTreeMap<u32, MirrorNodeV3>,
    #[serde(default)]
    pub tree_order: Vec<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_snapshot: Option<NativeSnapshotState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_touch: Option<TouchDiagnosticState>,
    pub next_gen: u32,
    pub corrupted: bool,
}

impl SurfaceMirrorState {
    pub fn new(desc: &SurfaceDescriptor, epoch: u32) -> Self {
        let mut nodes = BTreeMap::new();
        nodes.insert(
            desc.root,
            MirrorNodeV3 {
                id: desc.root,
                generation: 1,
                kind: ViewKindTag::Root,
                privacy: PrivacyLevel::MaskText,
                role_code: Some("surface_root".to_string()),
                test_id_code: None,
                parent: None,
                children: Vec::new(),
                frame: [0.0, 0.0, desc.viewport.w, desc.viewport.h],
                style: NodeStyle::default(),
                pointer_events: PointerEventsMode::Auto,
                text: None,
                text_masked: false,
                text_char_len: None,
                text_style: None,
                input_state: None,
                scroll_content: None,
                scroll_offset: [0.0, 0.0],
                modal_state: None,
                placeholder: None,
                created_seq: 0,
                last_change_seq: 0,
            },
        );
        Self {
            surface_id: desc.surface_id,
            window_instance: desc.window_instance,
            space_id: desc.space_id,
            root: desc.root,
            epoch,
            viewport: desc.viewport.clone(),
            nodes,
            tree_order: vec![desc.root],
            native_snapshot: None,
            last_touch: None,
            next_gen: 2,
            corrupted: false,
        }
    }

    pub fn approx_heap_bytes(&self) -> usize {
        let mut total = size_of::<SurfaceMirrorState>()
            + self.tree_order.capacity() * size_of::<u32>()
            + self.nodes.len() * (size_of::<u32>() + size_of::<MirrorNodeV3>() + 64);
        for node in self.nodes.values() {
            total += node.children.capacity() * size_of::<u32>();
            if let Some(s) = &node.role_code {
                total += s.capacity();
            }
            if let Some(s) = &node.test_id_code {
                total += s.capacity();
            }
            if let Some(s) = &node.style.bg {
                total += s.capacity();
            }
            if let Some(s) = &node.style.border_color {
                total += s.capacity();
            }
            if let Some(s) = &node.text {
                total += s.capacity();
            }
        }
        if let Some(snap) = &self.native_snapshot {
            total += snap.nodes.capacity() * size_of::<NativeProbeNodeSnapshot>();
        }
        total
    }
}

impl EventV3 {
    pub fn approx_heap_bytes(&self) -> usize {
        let extra = match &self.payload {
            EventPayloadV3::Keyframe {
                state,
                missing_reasons,
                ..
            } => {
                state.approx_heap_bytes()
                    + missing_reasons
                        .iter()
                        .map(|s| size_of::<String>() + s.capacity())
                        .sum::<usize>()
            }
            EventPayloadV3::NativeSnapshot { nodes, .. } => {
                nodes.capacity() * size_of::<NativeProbeNodeSnapshot>()
            }
            EventPayloadV3::TraceBatch { ops, step_verb, .. } => {
                step_verb.capacity() + ops.capacity() * size_of::<OpV3>()
            }
            _ => 0,
        };
        size_of::<EventV3>() + extra
    }
}
