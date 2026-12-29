use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs::File;
use std::io::Write;
use std::mem::size_of;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

use crossbeam_channel::{Receiver, Sender, TrySendError, bounded};
use nsh_replay_protocol::{
    ActivationAction, BaseEventV3, ContainerError, CoverageReport, DEFAULT_ZSTD_LEVEL,
    EventPayloadV3, EventSource, EventV3, EvidenceLevel, Fnv1a64Writer, GapCode, InputMirrorState,
    IntegrityReport, IntegrityStatus, MarkCode, MarkNamespace, MirrorNodeV3, ModalMirrorState,
    MultiSurfaceMirrorReducer, NativeProbeNodeSnapshot, NodeRefId, NodeStyle, PROTOCOL_MAJOR,
    PROTOCOL_MINOR, PROTOCOL_VERSION, PlaceholderInfo, PointerEventsMode, PointerPhase,
    PrivacyLevel, PrivacyPolicy, RedactedTextPayload, SegmentChecksum, SpatialPrivacyIndex,
    SurfaceAction, SurfaceDescriptor, SurfaceKind, SurfaceMirrorState, TargetResolution, TimeKind,
    TimeRange, TouchPhase, TraceFileV3, ViewKindTag, ViewportState, default_mark_dictionary,
    default_role_dictionary, default_test_id_dictionary, encode_nshrec_zst, format_checksum,
};
use thiserror::Error;

use crate::clock::{ReplayClock, SystemMonotonicClock};

const SCROLL_COALESCE_INTERVAL_US: u64 = 33_333; // max 30 Hz for intermediate scroll samples
const POINTER_COALESCE_INTERVAL_US: u64 = 33_333; // max 30 Hz for continuous pointer trails

#[derive(Debug, Error)]
pub enum RecorderError {
    #[error("recorder writer thread already stopped")]
    AlreadyStopped,
    #[error("failed to export trace: {0}")]
    Io(#[from] std::io::Error),
    #[error("failed to serialize trace: {0}")]
    Serialize(#[from] serde_json::Error),
    #[error("failed to encode compressed container: {0}")]
    Container(#[from] ContainerError),
    #[error("writer thread panicked")]
    WriterPanicked,
}

/// Controls standby state retention when recording is disabled (`active == false`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StandbyMode {
    /// Retains lightweight safe node metadata & layouts while stopped so runtime `start()`
    /// immediately synthesizes a complete initial `Keyframe` without remounting.
    RegistryReady,
    /// Retains nothing while stopped; runtime `start()` emits a partial `Keyframe` until
    /// nodes re-report layout or an on-demand native probe runs.
    Dormant,
}

#[derive(Debug, Clone)]
pub struct RecorderConfig {
    pub session_id: String,
    pub app_version: String,
    pub platform: String,
    pub title: String,
    pub initial_surfaces: Vec<SurfaceDescriptor>,
    pub start_active: bool,
    pub standby_mode: StandbyMode,
    pub queue_capacity: usize,
    pub keyframe_interval_us: u64,
    pub keyframe_event_interval: u64,
    pub max_duration_us: u64,
    pub max_memory_bytes: usize,
    pub privacy_policy: PrivacyPolicy,
}

impl Default for RecorderConfig {
    fn default() -> Self {
        Self {
            session_id: "sess_nsh_replay_v3_0001".to_string(),
            app_version: "super-looi 0.10.0".to_string(),
            platform: "Cross-Platform 0-Patch (macOS / iOS / Windows)".to_string(),
            title: "NSH Replay Multi-Surface Diagnostic Session".to_string(),
            initial_surfaces: vec![SurfaceDescriptor {
                surface_id: 1,
                window_instance: 1,
                space_id: 1,
                root: 0,
                kind: SurfaceKind::MainWindow,
                label_code: "main_window".to_string(),
                viewport: ViewportState::default(),
            }],
            start_active: true,
            standby_mode: StandbyMode::RegistryReady,
            queue_capacity: 512,
            keyframe_interval_us: 15_000_000,
            keyframe_event_interval: 500,
            max_duration_us: 300_000_000,
            max_memory_bytes: 16 * 1024 * 1024,
            privacy_policy: PrivacyPolicy::default(),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct RecorderStats {
    pub active: bool,
    pub current_epoch: u32,
    pub surface_count: usize,
    pub dropped_scroll_events: u64,
    pub dropped_pointer_events: u64,
    pub suppressed_sensitive_input_updates: u64,
}

/// Safe, pre-redacted node registration submitted from L1 TSX / `NodeRef` bridge.
#[derive(Debug, Clone)]
pub struct NodeRegistration {
    pub surface_id: u32,
    pub node_id: u32,
    pub generation: u32,
    pub parent: Option<u32>,
    pub view_kind: ViewKindTag,
    pub role_code: Option<String>,
    pub raw_test_id: Option<String>,
    pub own_privacy: Option<PrivacyLevel>,
    pub frame: [f32; 4],
    pub style: NodeStyle,
    pub raw_text: Option<String>,
    pub text_style: Option<Box<nsh_replay_protocol::TextStyleMeta>>,
    pub scroll_content: Option<[f32; 2]>,
    pub modal: Option<ModalMirrorState>,
    pub placeholder: Option<PlaceholderInfo>,
    pub pointer_events: PointerEventsMode,
}

#[derive(Debug, Clone)]
struct LiveNodeEntry {
    node_id: u32,
    generation: u32,
    parent: Option<u32>,
    view_kind: ViewKindTag,
    role_code: Option<String>,
    test_id_code: Option<String>,
    own_privacy: PrivacyLevel,
    effective_privacy: PrivacyLevel,
    frame: [f32; 4],
    style: NodeStyle,
    text: Option<RedactedTextPayload>,
    scroll_content: Option<[f32; 2]>,
    scroll_offset: [f32; 2],
    modal: Option<ModalMirrorState>,
    placeholder: Option<PlaceholderInfo>,
    pointer_events: PointerEventsMode,
    input_state: Option<InputMirrorState>,
}

struct LiveRegistry {
    surfaces: BTreeMap<u32, SurfaceDescriptor>,
    nodes: BTreeMap<u32, BTreeMap<u32, LiveNodeEntry>>,
    privacy_index: SpatialPrivacyIndex,
    /// Tracks `(surface_id, epoch, node_id)` for which an idempotent redacted input marker
    /// has already been emitted — preventing password length inference via keystroke cadence!
    emitted_redacted_inputs: BTreeSet<(u32, u32, u32)>,
}

impl LiveRegistry {
    fn new(initial_surfaces: &[SurfaceDescriptor]) -> Self {
        let mut surfaces = BTreeMap::new();
        let mut nodes = BTreeMap::new();
        for desc in initial_surfaces {
            surfaces.insert(desc.surface_id, desc.clone());
            nodes.insert(desc.surface_id, BTreeMap::new());
        }
        Self {
            surfaces,
            nodes,
            privacy_index: SpatialPrivacyIndex::new(),
            emitted_redacted_inputs: BTreeSet::new(),
        }
    }

    fn build_surface_keyframe(&self, surface_id: u32, epoch: u32) -> Option<SurfaceMirrorState> {
        let desc = self.surfaces.get(&surface_id)?;
        let mut state = SurfaceMirrorState::new(desc, epoch);
        if let Some(node_map) = self.nodes.get(&surface_id) {
            for entry in node_map.values() {
                if self
                    .privacy_index
                    .is_masked_subtree_interior(surface_id, epoch, entry.node_id)
                {
                    continue;
                }
                state.next_gen = state.next_gen.max(entry.generation + 1);
                state.nodes.insert(
                    entry.node_id,
                    MirrorNodeV3 {
                        id: entry.node_id,
                        generation: entry.generation,
                        kind: entry.view_kind,
                        privacy: entry.effective_privacy,
                        role_code: entry.role_code.clone(),
                        test_id_code: entry.test_id_code.clone(),
                        parent: entry.parent,
                        children: Vec::new(),
                        frame: entry.frame,
                        style: entry.style.clone(),
                        pointer_events: entry.pointer_events,
                        text: entry.text.as_ref().map(|t| t.display.clone()),
                        text_masked: entry.text.as_ref().is_some_and(|t| t.masked),
                        text_char_len: entry.text.as_ref().and_then(|t| t.char_len),
                        text_style: entry.text.as_ref().and_then(|t| t.style.as_deref().cloned()),
                        input_state: entry.input_state.clone(),
                        scroll_content: entry.scroll_content,
                        scroll_offset: entry.scroll_offset,
                        modal_state: entry.modal.clone(),
                        placeholder: entry.placeholder.clone(),
                        created_seq: 0,
                        last_change_seq: 0,
                    },
                );
                if !state.tree_order.contains(&entry.node_id) {
                    state.tree_order.push(entry.node_id);
                }
            }
            // Reconstruct children vectors consistently.
            let parent_links: Vec<(u32, u32)> = state
                .nodes
                .values()
                .filter_map(|n| n.parent.map(|p| (p, n.id)))
                .collect();
            for (p, c) in parent_links {
                if let Some(pnode) = state.nodes.get_mut(&p)
                    && !pnode.children.contains(&c) {
                        pnode.children.push(c);
                    }
            }
        }
        Some(state)
    }

    /// Re-indexes all live nodes into `SpatialPrivacyIndex` for a newly opened `epoch`.
    fn reindex_for_epoch(&mut self, epoch: u32) {
        self.privacy_index.clear_all();
        self.emitted_redacted_inputs.clear();
        let sids: Vec<u32> = self.nodes.keys().copied().collect();
        for sid in sids {
            if let Some(map) = self.nodes.get_mut(&sid) {
                type ReindexRow = (u32, Option<u32>, PrivacyLevel, [f32; 4], [f32; 2]);
                let items: Vec<ReindexRow> = map
                    .values()
                    .map(|e| (e.node_id, e.parent, e.own_privacy, e.frame, e.scroll_offset))
                    .collect();
                for (nid, parent, own_priv, frame, scroll) in items {
                    let eff = self
                        .privacy_index
                        .upsert_node(sid, epoch, nid, parent, own_priv, frame);
                    self.privacy_index
                        .update_scroll_offset(sid, epoch, nid, scroll);
                    if let Some(entry) = map.get_mut(&nid) {
                        entry.effective_privacy = eff;
                    }
                }
            }
        }
    }
}

#[allow(clippy::large_enum_variant)]
#[derive(Debug)]
enum WriterCommand {
    RegisterSurface(SurfaceDescriptor),
    Event {
        surface_id: u32,
        window_instance: u32,
        space_id: u32,
        epoch: u32,
        t_us: u64,
        source: EventSource,
        evidence: EvidenceLevel,
        payload: EventPayloadV3,
        placeholders: BTreeMap<String, u32>,
    },
    ForceGap {
        surface_id: u32,
        window_instance: u32,
        space_id: u32,
        epoch: u32,
        t_us: u64,
        reason: GapCode,
        lost: u32,
    },
    Snapshot {
        reply: Sender<TraceFileV3>,
    },
    Discard,
    Stop {
        reply: Sender<TraceFileV3>,
    },
}

struct WriterState {
    config: RecorderConfig,
    surfaces: BTreeMap<u32, SurfaceDescriptor>,
    reducer: MultiSurfaceMirrorReducer,
    events: VecDeque<EventV3>,
    event_bytes: VecDeque<usize>,
    keyframe_indices: VecDeque<usize>,
    seq: u64,
    last_logical_t_us: u64,
    last_keyframe_t_us: BTreeMap<u32, u64>,
    events_since_keyframe: BTreeMap<u32, u64>,
    sources_present: BTreeSet<EventSource>,
    gap_count: u32,
    lost_ops: u64,
    evicted_keyframes: u32,
    approx_bytes: usize,
    placeholders: BTreeMap<String, u32>,
    stop_reason: Option<String>,
    overflow_flag: Arc<AtomicBool>,
    overflow_lost_ops: Arc<AtomicU64>,
}

impl WriterState {
    fn new(
        config: RecorderConfig,
        overflow_flag: Arc<AtomicBool>,
        overflow_lost_ops: Arc<AtomicU64>,
    ) -> Self {
        let mut surfaces = BTreeMap::new();
        for desc in &config.initial_surfaces {
            surfaces.insert(desc.surface_id, desc.clone());
        }
        let reducer = MultiSurfaceMirrorReducer::from_descriptors(&surfaces, 1);
        Self {
            config,
            surfaces,
            reducer,
            events: VecDeque::new(),
            event_bytes: VecDeque::new(),
            keyframe_indices: VecDeque::new(),
            seq: 0,
            last_logical_t_us: 0,
            last_keyframe_t_us: BTreeMap::new(),
            events_since_keyframe: BTreeMap::new(),
            sources_present: BTreeSet::new(),
            gap_count: 0,
            lost_ops: 0,
            evicted_keyframes: 0,
            approx_bytes: 0,
            placeholders: BTreeMap::new(),
            stop_reason: None,
            overflow_flag,
            overflow_lost_ops,
        }
    }

    fn push_event(&mut self, ev: EventV3) {
        let est = ev.approx_heap_bytes();
        self.approx_bytes += est;
        self.event_bytes.push_back(est);
        if matches!(ev.payload, EventPayloadV3::Keyframe { .. }) {
            self.keyframe_indices.push_back(self.events.len());
        }
        self.events.push_back(ev);
    }

    #[inline]
    fn estimated_resident_bytes(&self) -> usize {
        let slack_slots = self
            .events
            .capacity()
            .saturating_sub(self.events.len())
            * (size_of::<EventV3>() + size_of::<usize>());
        self.approx_bytes + slack_slots + self.reducer.approx_heap_bytes()
    }

    fn flush_reserved_overflow_gap(&mut self, surface_id: u32, epoch: u32, t_us: u64) {
        if self.overflow_flag.swap(false, Ordering::SeqCst) {
            let lost = self.overflow_lost_ops.swap(0, Ordering::SeqCst);
            self.emit_gap(
                surface_id,
                1,
                1,
                epoch,
                t_us,
                GapCode::Overflow,
                lost.max(1) as u32,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_gap(
        &mut self,
        surface_id: u32,
        window_instance: u32,
        space_id: u32,
        epoch: u32,
        t_us: u64,
        reason: GapCode,
        lost: u32,
    ) {
        self.gap_count += 1;
        self.lost_ops += lost as u64;
        self.seq += 1;
        let logical_t = self.last_logical_t_us.max(t_us);
        self.last_logical_t_us = logical_t;
        let ev = EventV3 {
            base: BaseEventV3 {
                seq: self.seq,
                surface_id,
                epoch,
                window_instance,
                space_id,
                source: EventSource::TsxL1,
                evidence: EvidenceLevel::Observed,
                time_kind: TimeKind::Monotonic,
                t_us: Some(logical_t),
                ordinal: None,
            },
            payload: EventPayloadV3::Gap { reason, lost },
        };
        self.reducer.apply_event(&ev);
        self.push_event(ev);
    }

    fn maybe_emit_periodic_keyframe(
        &mut self,
        surface_id: u32,
        window_instance: u32,
        space_id: u32,
        epoch: u32,
        logical_t: u64,
    ) {
        if self.reducer.is_surface_corrupted(surface_id) {
            return;
        }
        let last_t = self.last_keyframe_t_us.get(&surface_id).copied();
        let ev_count = self.events_since_keyframe.get(&surface_id).copied().unwrap_or(0);
        let due_first = last_t.is_none();
        let due_time = last_t.is_some_and(|t| {
            logical_t.saturating_sub(t) >= self.config.keyframe_interval_us
        });
        let due_events = ev_count >= self.config.keyframe_event_interval;
        if !(due_first || due_time || due_events) {
            return;
        }

        let Some(surf_state) = self.reducer.surface(surface_id).cloned() else {
            return;
        };
        let state_bytes = surf_state.approx_heap_bytes();
        if state_bytes > self.config.max_memory_bytes {
            self.stop_reason = Some(format!(
                "single keyframe ({state_bytes} bytes) exceeded budget ({} bytes)",
                self.config.max_memory_bytes
            ));
            self.emit_gap(
                surface_id,
                window_instance,
                space_id,
                epoch,
                logical_t,
                GapCode::UnsupportedStructure,
                1,
            );
            return;
        }

        let through_seq = self.seq;
        self.seq += 1;
        let kf = EventV3 {
            base: BaseEventV3 {
                seq: self.seq,
                surface_id,
                epoch,
                window_instance,
                space_id,
                source: EventSource::TsxL1,
                evidence: EvidenceLevel::Observed,
                time_kind: TimeKind::Monotonic,
                t_us: Some(logical_t),
                ordinal: None,
            },
            payload: EventPayloadV3::Keyframe {
                state: Box::new(surf_state),
                through_seq,
                partial: false,
                missing_reasons: Vec::new(),
            },
        };
        self.push_event(kf);
        self.last_keyframe_t_us.insert(surface_id, logical_t);
        self.events_since_keyframe.insert(surface_id, 0);
        self.enforce_ring_budget(logical_t);
    }

    fn enforce_ring_budget(&mut self, now_t_us: u64) {
        let mut evicted_any = false;
        while self.keyframe_indices.len() >= 2 {
            let oldest_t = self
                .events
                .front()
                .and_then(|e| e.base.t_us)
                .unwrap_or(now_t_us);
            let over_time = now_t_us.saturating_sub(oldest_t) > self.config.max_duration_us;
            let over_mem = self.estimated_resident_bytes() > self.config.max_memory_bytes;
            if !over_time && !over_mem {
                break;
            }
            let next_kf_idx = self.keyframe_indices[1];
            if next_kf_idx == 0 || next_kf_idx >= self.events.len() {
                break;
            }
            let mut freed = 0usize;
            for _ in 0..next_kf_idx {
                self.events.pop_front();
                freed += self.event_bytes.pop_front().unwrap_or(0);
            }
            self.approx_bytes = self.approx_bytes.saturating_sub(freed);
            self.keyframe_indices.pop_front();
            for idx in &mut self.keyframe_indices {
                *idx -= next_kf_idx;
            }
            self.evicted_keyframes += 1;
            evicted_any = true;
        }
        if evicted_any {
            let target_cap = self.events.len().saturating_add(1024);
            if self.events.capacity() > target_cap.saturating_mul(2) {
                self.events.shrink_to(target_cap);
                self.event_bytes.shrink_to(target_cap);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_event(
        &mut self,
        surface_id: u32,
        window_instance: u32,
        space_id: u32,
        epoch: u32,
        t_us: u64,
        source: EventSource,
        evidence: EvidenceLevel,
        mut payload: EventPayloadV3,
        placeholders: BTreeMap<String, u32>,
    ) {
        self.flush_reserved_overflow_gap(surface_id, epoch, t_us);

        if self.stop_reason.is_some() {
            return;
        }

        for (k, v) in placeholders {
            *self.placeholders.entry(k).or_insert(0) += v;
        }

        self.sources_present.insert(source);
        let logical_t = self.last_logical_t_us.max(t_us);
        self.last_logical_t_us = logical_t;

        let is_explicit_keyframe = matches!(payload, EventPayloadV3::Keyframe { .. });
        if let EventPayloadV3::Keyframe { through_seq, .. } = &mut payload {
            *through_seq = self.seq;
        }

        self.seq += 1;
        let ev = EventV3 {
            base: BaseEventV3 {
                seq: self.seq,
                surface_id,
                epoch,
                window_instance,
                space_id,
                source,
                evidence,
                time_kind: TimeKind::Monotonic,
                t_us: Some(logical_t),
                ordinal: None,
            },
            payload,
        };
        self.reducer.apply_event(&ev);
        self.push_event(ev);

        if is_explicit_keyframe {
            self.last_keyframe_t_us.insert(surface_id, logical_t);
            self.events_since_keyframe.insert(surface_id, 0);
        } else {
            *self.events_since_keyframe.entry(surface_id).or_insert(0) += 1;
            self.maybe_emit_periodic_keyframe(
                surface_id,
                window_instance,
                space_id,
                epoch,
                logical_t,
            );
        }

        self.enforce_ring_budget(logical_t);
    }

    fn snapshot_trace(&self) -> TraceFileV3 {
        let events: Vec<EventV3> = self.events.iter().cloned().collect();
        self.finalize_trace(events)
    }

    fn into_trace(mut self) -> TraceFileV3 {
        self.event_bytes.clear();
        self.event_bytes.shrink_to_fit();
        self.keyframe_indices.clear();
        self.keyframe_indices.shrink_to_fit();
        let events: Vec<EventV3> = std::mem::take(&mut self.events).into();
        self.finalize_trace(events)
    }

    fn finalize_trace(&self, events: Vec<EventV3>) -> TraceFileV3 {
        let start_us = events.first().and_then(|e| e.base.t_us).unwrap_or(0);
        let end_us = events.last().and_then(|e| e.base.t_us).unwrap_or(start_us);
        let duration_us = end_us.saturating_sub(start_us);

        let mut full_buf = std::io::BufWriter::with_capacity(16 * 1024, Fnv1a64Writer::new());
        let _ = serde_json::to_writer(&mut full_buf, &events);
        let full_hasher = full_buf.into_inner().unwrap_or_default();
        let events_checksum = format_checksum(full_hasher.finish());

        let mut segment_checksums = Vec::with_capacity(events.len().div_ceil(64));
        let mut seg_buf = std::io::BufWriter::with_capacity(16 * 1024, Fnv1a64Writer::new());
        for chunk in events.chunks(64) {
            if chunk.is_empty() {
                continue;
            }
            seg_buf.get_mut().reset();
            let _ = serde_json::to_writer(&mut seg_buf, chunk);
            let _ = seg_buf.flush();
            let seg_hasher = seg_buf.get_ref();
            segment_checksums.push(SegmentChecksum {
                start_seq: chunk.first().unwrap().base.seq,
                end_seq: chunk.last().unwrap().base.seq,
                event_count: chunk.len(),
                byte_len: seg_hasher.bytes_written(),
                fnv1a64: format_checksum(seg_hasher.finish()),
            });
        }

        let status = if self.gap_count > 0 {
            IntegrityStatus::PartialGap
        } else {
            IntegrityStatus::Complete
        };

        let sources_present = if self.sources_present.is_empty() {
            vec![EventSource::TsxL1]
        } else {
            self.sources_present.iter().copied().collect()
        };

        TraceFileV3 {
            version: PROTOCOL_VERSION.to_string(),
            major: PROTOCOL_MAJOR,
            minor: PROTOCOL_MINOR,
            session_id: self.config.session_id.clone(),
            app_version: self.config.app_version.clone(),
            platform: self.config.platform.clone(),
            title: self.config.title.clone(),
            legacy_v2_converted: false,
            surfaces: self.surfaces.clone(),
            time_range: TimeRange {
                start_us,
                end_us,
                duration_us,
            },
            privacy_policy: self.config.privacy_policy.summary(),
            mark_dictionary: default_mark_dictionary(),
            role_dictionary: default_role_dictionary(),
            test_id_dictionary: default_test_id_dictionary(),
            coverage: CoverageReport {
                sources_present,
                supported_events: vec![
                    "surface_lifecycle",
                    "register_node",
                    "update_node",
                    "unregister_node",
                    "viewport_insets",
                    "scroll",
                    "touch",
                    "activation",
                    "pointer",
                    "input_state",
                    "mark",
                    "native_snapshot",
                    "keyframe",
                    "gap",
                ]
                .into_iter()
                .map(String::from)
                .collect(),
                placeholder_kinds: self.placeholders.clone(),
                skipped_items: 0,
                notes: vec![
                    "0-Patch architecture (nsh-replay v0.1.3, format_version = 3): zero host NSH source patches required.".to_string(),
                    "Production format_version = 3 does not fabricate unavailable engine MountBatch commit-to-apply latency.".to_string(),
                    "All L1/L2 coordinates and sensitive inputs pass through per-(surface_id, epoch) redaction before crossing threads.".to_string(),
                ],
            },
            integrity: IntegrityReport {
                status,
                gap_count: self.gap_count,
                lost_ops: self.lost_ops,
                evicted_keyframes: self.evicted_keyframes,
                event_count: events.len(),
                events_checksum,
                segment_checksums,
                stop_reason: self.stop_reason.clone(),
            },
            events,
        }
    }
}

/// Zero-patch multi-surface session recorder (`format_version = 3`) with dynamic start/stop, unified per-surface
/// spatial privacy redaction, zero password length leakage, and bounded Flight Recorder ring.
pub struct SessionRecorderV3 {
    clock: Arc<dyn ReplayClock>,
    policy: PrivacyPolicy,
    standby_mode: StandbyMode,
    registry: Mutex<LiveRegistry>,
    tx: Sender<WriterCommand>,
    writer_handle: Mutex<Option<JoinHandle<()>>>,
    active: AtomicBool,
    epoch: AtomicU32,
    next_snapshot_id: AtomicU64,
    last_scroll_t_us: Mutex<BTreeMap<(u32, u32), u64>>,
    dropped_scroll_events: AtomicU64,
    last_pointer_t_us: Mutex<BTreeMap<u32, u64>>,
    dropped_pointer_events: AtomicU64,
    suppressed_sensitive_input_updates: AtomicU64,
    overflow_flag: Arc<AtomicBool>,
    overflow_lost_ops: Arc<AtomicU64>,
}

impl SessionRecorderV3 {
    pub fn start(config: RecorderConfig) -> Arc<Self> {
        Self::start_with_clock(config, Arc::new(SystemMonotonicClock::new()))
    }

    pub fn start_with_clock(config: RecorderConfig, clock: Arc<dyn ReplayClock>) -> Arc<Self> {
        let cap = config.queue_capacity.max(1);
        let (tx, rx) = bounded::<WriterCommand>(cap);
        let policy = config.privacy_policy.clone();
        let standby_mode = config.standby_mode;
        let start_active = config.start_active;
        let initial_surfaces = config.initial_surfaces.clone();
        let overflow_flag = Arc::new(AtomicBool::new(false));
        let overflow_lost_ops = Arc::new(AtomicU64::new(0));

        let writer_overflow_flag = Arc::clone(&overflow_flag);
        let writer_overflow_lost = Arc::clone(&overflow_lost_ops);
        let handle = thread::Builder::new()
            .name("nsh-replay-v3-writer".to_string())
            .spawn(move || {
                writer_loop(config, rx, writer_overflow_flag, writer_overflow_lost);
            })
            .expect("spawn nsh-replay-v3-writer thread");

        let recorder = Arc::new(Self {
            clock,
            policy,
            standby_mode,
            registry: Mutex::new(LiveRegistry::new(&initial_surfaces)),
            tx,
            writer_handle: Mutex::new(Some(handle)),
            active: AtomicBool::new(start_active),
            epoch: AtomicU32::new(1),
            next_snapshot_id: AtomicU64::new(1),
            last_scroll_t_us: Mutex::new(BTreeMap::new()),
            dropped_scroll_events: AtomicU64::new(0),
            last_pointer_t_us: Mutex::new(BTreeMap::new()),
            dropped_pointer_events: AtomicU64::new(0),
            suppressed_sensitive_input_updates: AtomicU64::new(0),
            overflow_flag,
            overflow_lost_ops,
        });

        if start_active {
            recorder.emit_initial_keyframes_for_epoch(1, false, Vec::new());
        }

        recorder
    }

    #[inline]
    pub fn is_active(&self) -> bool {
        self.active.load(Ordering::Relaxed)
    }

    pub fn current_epoch(&self) -> u32 {
        self.epoch.load(Ordering::SeqCst)
    }

    /// Dynamically starts (or restarts) recording at ANY point during app execution:
    /// - Increments `epoch` across all active surfaces.
    /// - Re-indexes spatial privacy bounds for the fresh epoch.
    /// - Immediately synthesizes a self-contained initial `Keyframe` per active surface from
    ///   the live `NodeRegistry` (no remounting or `needs_tree_order` required!).
    pub fn start_capture(&self) -> u32 {
        let next_epoch = self.epoch.fetch_add(1, Ordering::SeqCst) + 1;
        let mut missing_reasons = Vec::new();
        let partial = if self.standby_mode == StandbyMode::Dormant {
            missing_reasons.push("dormant_standby_no_pre_start_registry".to_string());
            true
        } else {
            missing_reasons.push("pre_start_interaction_history_unavailable".to_string());
            false
        };

        if let Ok(mut reg) = self.registry.lock() {
            reg.reindex_for_epoch(next_epoch);
        }
        self.active.store(true, Ordering::SeqCst);
        self.emit_initial_keyframes_for_epoch(next_epoch, partial, missing_reasons);
        next_epoch
    }

    /// Dynamically stops recording immediately (zero further queue writes).
    pub fn stop_capture(&self) {
        self.active.store(false, Ordering::SeqCst);
    }

    fn emit_initial_keyframes_for_epoch(
        &self,
        epoch: u32,
        partial: bool,
        missing_reasons: Vec<String>,
    ) {
        let t_us = self.clock.now_us();
        let keyframes: Vec<(SurfaceDescriptor, SurfaceMirrorState)> = {
            let Ok(reg) = self.registry.lock() else {
                return;
            };
            reg.surfaces
                .values()
                .filter_map(|desc| {
                    reg.build_surface_keyframe(desc.surface_id, epoch)
                        .map(|kf| (desc.clone(), kf))
                })
                .collect()
        };

        for (desc, kf_state) in keyframes {
            let cmd = WriterCommand::Event {
                surface_id: desc.surface_id,
                window_instance: desc.window_instance,
                space_id: desc.space_id,
                epoch,
                t_us,
                source: EventSource::TsxL1,
                evidence: if partial {
                    EvidenceLevel::Partial
                } else {
                    EvidenceLevel::Observed
                },
                payload: EventPayloadV3::Keyframe {
                    state: Box::new(kf_state),
                    through_seq: 0,
                    partial,
                    missing_reasons: missing_reasons.clone(),
                },
                placeholders: BTreeMap::new(),
            };
            self.enqueue_structural(cmd, 1);
        }
    }

    fn surface_routing(&self, surface_id: u32) -> (u32, u32) {
        if let Ok(reg) = self.registry.lock()
            && let Some(desc) = reg.surfaces.get(&surface_id) {
                return (desc.window_instance, desc.space_id);
            }
        (1, 1)
    }

    fn enqueue_structural(&self, cmd: WriterCommand, op_weight: u64) -> bool {
        match self.tx.try_send(cmd) {
            Ok(()) => true,
            Err(TrySendError::Full(_)) => {
                self.overflow_lost_ops
                    .fetch_add(op_weight.max(1), Ordering::SeqCst);
                self.overflow_flag.store(true, Ordering::SeqCst);
                false
            }
            Err(TrySendError::Disconnected(_)) => false,
        }
    }

    /// Registers a new surface (e.g. main window, floating panel, popup, modal).
    pub fn register_surface(&self, desc: SurfaceDescriptor) {
        let sid = desc.surface_id;
        let win = desc.window_instance;
        let space = desc.space_id;
        if let Ok(mut reg) = self.registry.lock() {
            reg.surfaces.insert(sid, desc.clone());
            reg.nodes.entry(sid).or_default();
        }
        let _ = self.tx.try_send(WriterCommand::RegisterSurface(desc.clone()));
        if !self.is_active() {
            return;
        }
        let cmd = WriterCommand::Event {
            surface_id: sid,
            window_instance: win,
            space_id: space,
            epoch: self.current_epoch(),
            t_us: self.clock.now_us(),
            source: EventSource::TsxL1,
            evidence: EvidenceLevel::Observed,
            payload: EventPayloadV3::SurfaceLifecycle {
                action: SurfaceAction::Open,
                surface_kind: desc.kind,
                label_code: desc.label_code,
                viewport: desc.viewport,
            },
            placeholders: BTreeMap::new(),
        };
        self.enqueue_structural(cmd, 1);
    }

    /// Closes a surface, revoking stale node associations and spatial privacy entries.
    pub fn close_surface(&self, surface_id: u32) {
        let desc = {
            let Ok(mut reg) = self.registry.lock() else {
                return;
            };
            reg.nodes.remove(&surface_id);
            reg.privacy_index.clear_surface(surface_id);
            reg.emitted_redacted_inputs
                .retain(|&(sid, _, _)| sid != surface_id);
            reg.surfaces.get(&surface_id).cloned()
        };
        if !self.is_active() {
            return;
        }
        if let Some(d) = desc {
            let cmd = WriterCommand::Event {
                surface_id,
                window_instance: d.window_instance,
                space_id: d.space_id,
                epoch: self.current_epoch(),
                t_us: self.clock.now_us(),
                source: EventSource::TsxL1,
                evidence: EvidenceLevel::Observed,
                payload: EventPayloadV3::SurfaceLifecycle {
                    action: SurfaceAction::Close,
                    surface_kind: d.kind,
                    label_code: d.label_code,
                    viewport: d.viewport,
                },
                placeholders: BTreeMap::new(),
            };
            self.enqueue_structural(cmd, 1);
        }
    }

    /// Registers a UI node from L1 TSX (`useReplayTarget` / `NodeRef` bridge).
    /// Redacts text, testID allowlist, and `MaskSubtree` interiors BEFORE crossing threads!
    pub fn register_node(&self, node: NodeRegistration) -> bool {
        let active = self.is_active();
        if !active && self.standby_mode == StandbyMode::Dormant {
            return false;
        }

        let epoch = self.current_epoch();
        let own_privacy = node.own_privacy.unwrap_or_else(|| {
            self.policy
                .resolve_marker(node.raw_test_id.as_deref().or(node.role_code.as_deref()))
        });
        let test_id_code = self
            .policy
            .allowlist_test_id(node.raw_test_id.as_deref());

        let (effective_privacy, is_masked_interior, win, space) = {
            let Ok(mut reg) = self.registry.lock() else {
                return false;
            };
            let eff = reg.privacy_index.upsert_node(
                node.surface_id,
                epoch,
                node.node_id,
                node.parent,
                own_privacy,
                node.frame,
            );
            let interior = reg
                .privacy_index
                .is_masked_subtree_interior(node.surface_id, epoch, node.node_id);

            let redacted_text = node.raw_text.as_deref().map(|raw| {
                let r = self.policy.redact_text(raw, eff);
                RedactedTextPayload {
                    display: r.display,
                    masked: r.masked,
                    char_len: r.char_len,
                    style: node.text_style.clone(),
                }
            });

            let entry = LiveNodeEntry {
                node_id: node.node_id,
                generation: node.generation,
                parent: node.parent,
                view_kind: node.view_kind,
                role_code: node.role_code.clone(),
                test_id_code: test_id_code.clone(),
                own_privacy,
                effective_privacy: eff,
                frame: node.frame,
                style: node.style.clone(),
                text: redacted_text,
                scroll_content: node.scroll_content,
                scroll_offset: [0.0, 0.0],
                modal: node.modal.clone(),
                placeholder: node.placeholder.clone(),
                pointer_events: node.pointer_events,
                input_state: None,
            };
            reg.nodes
                .entry(node.surface_id)
                .or_default()
                .insert(node.node_id, entry);
            let (w, s) = reg
                .surfaces
                .get(&node.surface_id)
                .map(|d| (d.window_instance, d.space_id))
                .unwrap_or((1, 1));
            (eff, interior, w, s)
        };

        if !active || is_masked_interior {
            return false;
        }

        let redacted_text = node.raw_text.as_deref().map(|raw| {
            let r = self.policy.redact_text(raw, effective_privacy);
            RedactedTextPayload {
                display: r.display,
                masked: r.masked,
                char_len: r.char_len,
                style: node.text_style,
            }
        });

        let mut placeholders = BTreeMap::new();
        if let Some(ph) = &node.placeholder {
            *placeholders.entry(ph.control.clone()).or_insert(0) += 1;
        }

        let cmd = WriterCommand::Event {
            surface_id: node.surface_id,
            window_instance: win,
            space_id: space,
            epoch,
            t_us: self.clock.now_us(),
            source: EventSource::TsxL1,
            evidence: EvidenceLevel::Observed,
            payload: EventPayloadV3::RegisterNode {
                node_id: node.node_id,
                generation: node.generation,
                parent: node.parent,
                view_kind: node.view_kind,
                role_code: node.role_code,
                test_id_code,
                privacy: effective_privacy,
                frame: node.frame,
                style: node.style,
                text: redacted_text,
                scroll_content: node.scroll_content,
                modal: node.modal,
                placeholder: node.placeholder,
                pointer_events: node.pointer_events,
            },
            placeholders,
        };
        self.enqueue_structural(cmd, 1)
    }

    /// Updates a node's layout/style/text through the unified per-surface spatial privacy index.
    #[allow(clippy::too_many_arguments)]
    pub fn update_node(
        &self,
        surface_id: u32,
        node_id: u32,
        generation: u32,
        frame: Option<[f32; 4]>,
        style: Option<NodeStyle>,
        raw_text: Option<&str>,
        scroll_content: Option<[f32; 2]>,
        modal: Option<ModalMirrorState>,
    ) -> bool {
        let active = self.is_active();
        if !active && self.standby_mode == StandbyMode::Dormant {
            return false;
        }

        let epoch = self.current_epoch();
        let (eff_privacy, is_interior, redacted_text, win, space) = {
            let Ok(mut reg) = self.registry.lock() else {
                return false;
            };
            if let Some(f) = frame {
                reg.privacy_index.update_frame(surface_id, epoch, node_id, f);
            }
            let eff = reg
                .privacy_index
                .effective_privacy(surface_id, epoch, node_id);
            let interior = reg
                .privacy_index
                .is_masked_subtree_interior(surface_id, epoch, node_id);
            let rtext = raw_text.map(|raw| {
                let r = self.policy.redact_text(raw, eff);
                RedactedTextPayload {
                    display: r.display,
                    masked: r.masked,
                    char_len: r.char_len,
                    style: None,
                }
            });
            if let Some(entry) = reg
                .nodes
                .get_mut(&surface_id)
                .and_then(|m| m.get_mut(&node_id))
            {
                if let Some(f) = frame {
                    entry.frame = f;
                }
                if let Some(s) = &style {
                    entry.style = s.clone();
                }
                if let Some(t) = &rtext {
                    entry.text = Some(t.clone());
                }
                if let Some(sc) = scroll_content {
                    entry.scroll_content = Some(sc);
                }
                if let Some(m) = &modal {
                    entry.modal = Some(m.clone());
                }
            }
            let (w, s) = reg
                .surfaces
                .get(&surface_id)
                .map(|d| (d.window_instance, d.space_id))
                .unwrap_or((1, 1));
            (eff, interior, rtext, w, s)
        };

        if !active || is_interior {
            return false;
        }

        let cmd = WriterCommand::Event {
            surface_id,
            window_instance: win,
            space_id: space,
            epoch,
            t_us: self.clock.now_us(),
            source: EventSource::TsxL1,
            evidence: EvidenceLevel::Observed,
            payload: EventPayloadV3::UpdateNode {
                node_id,
                generation,
                parent: None,
                frame,
                style,
                text: redacted_text,
                scroll_content,
                modal,
                privacy: Some(eff_privacy),
                pointer_events: None,
            },
            placeholders: BTreeMap::new(),
        };
        self.enqueue_structural(cmd, 1)
    }

    pub fn unregister_node(&self, surface_id: u32, node_id: u32, generation: u32) {
        let epoch = self.current_epoch();
        let (win, space) = {
            let Ok(mut reg) = self.registry.lock() else {
                return;
            };
            if let Some(map) = reg.nodes.get_mut(&surface_id) {
                map.remove(&node_id);
            }
            reg.privacy_index.remove_node(surface_id, epoch, node_id);
            reg.emitted_redacted_inputs
                .remove(&(surface_id, epoch, node_id));
            reg.surfaces
                .get(&surface_id)
                .map(|d| (d.window_instance, d.space_id))
                .unwrap_or((1, 1))
        };
        if !self.is_active() {
            return;
        }
        let cmd = WriterCommand::Event {
            surface_id,
            window_instance: win,
            space_id: space,
            epoch,
            t_us: self.clock.now_us(),
            source: EventSource::TsxL1,
            evidence: EvidenceLevel::Observed,
            payload: EventPayloadV3::UnregisterNode {
                node_id,
                generation,
            },
            placeholders: BTreeMap::new(),
        };
        self.enqueue_structural(cmd, 1);
    }

    /// Records a touch event on `surface_id`, passing strictly through the per-`(surface_id, epoch)`
    /// spatial privacy index BEFORE crossing threads.
    #[allow(clippy::too_many_arguments)]
    pub fn record_touch(
        &self,
        surface_id: u32,
        phase: TouchPhase,
        pointer_id: u32,
        x: f32,
        y: f32,
        local: Option<[f32; 2]>,
        target: Option<NodeRefId>,
        resolution: TargetResolution,
    ) {
        if !self.is_active() || !x.is_finite() || !y.is_finite() {
            return;
        }
        let epoch = self.current_epoch();
        let (rx, ry, rtarget, masked, win, space) = {
            let Ok(reg) = self.registry.lock() else {
                return;
            };
            let (rx, ry, rtid, masked) =
                reg.privacy_index
                    .redact_tap(surface_id, epoch, x, y, target.map(|t| t.node_id));
            let rtarget = rtid.map(|nid| NodeRefId {
                node_id: nid,
                generation: target
                    .filter(|t| t.node_id == nid)
                    .map(|t| t.generation)
                    .unwrap_or(1),
            });
            let (w, s) = reg
                .surfaces
                .get(&surface_id)
                .map(|d| (d.window_instance, d.space_id))
                .unwrap_or((1, 1));
            (rx, ry, rtarget, masked, w, s)
        };

        let final_resolution = if masked {
            TargetResolution::MaskedContainer
        } else {
            resolution
        };

        let cmd = WriterCommand::Event {
            surface_id,
            window_instance: win,
            space_id: space,
            epoch,
            t_us: self.clock.now_us(),
            source: EventSource::TsxL1,
            evidence: match final_resolution {
                TargetResolution::NodeRefExact | TargetResolution::MaskedContainer => {
                    EvidenceLevel::Observed
                }
                TargetResolution::GeometryHeuristic => EvidenceLevel::Inferred,
                TargetResolution::NativeProbe => EvidenceLevel::Observed,
                TargetResolution::Unknown => EvidenceLevel::Unknown,
            },
            payload: EventPayloadV3::Touch {
                phase,
                pointer_id,
                x: rx,
                y: ry,
                local: if masked { None } else { local },
                target: rtarget,
                target_resolution: final_resolution,
                masked,
            },
            placeholders: BTreeMap::new(),
        };
        let _ = self.tx.try_send(cmd);
    }

    /// Records a business/control activation (`onPress`, `onSubmit`, or suppressed reason).
    pub fn record_activation(
        &self,
        surface_id: u32,
        handler_node: NodeRefId,
        target_node: Option<NodeRefId>,
        action: ActivationAction,
        suppressed_reason: Option<String>,
    ) {
        if !self.is_active() {
            return;
        }
        let (win, space) = self.surface_routing(surface_id);
        let cmd = WriterCommand::Event {
            surface_id,
            window_instance: win,
            space_id: space,
            epoch: self.current_epoch(),
            t_us: self.clock.now_us(),
            source: EventSource::TsxL1,
            evidence: EvidenceLevel::Observed,
            payload: EventPayloadV3::Activation {
                handler_node,
                target_node,
                action,
                suppressed_reason,
            },
            placeholders: BTreeMap::new(),
        };
        let _ = self.tx.try_send(cmd);
    }

    /// Records a throttled pointer / swipe trail sample through the spatial privacy index.
    pub fn record_pointer(
        &self,
        surface_id: u32,
        phase: PointerPhase,
        x: f32,
        y: f32,
        target: Option<NodeRefId>,
    ) -> bool {
        if !self.is_active() || !x.is_finite() || !y.is_finite() {
            return false;
        }
        let t_us = self.clock.now_us();
        let is_continuous = matches!(phase, PointerPhase::Move | PointerPhase::Scroll);
        if is_continuous {
            if let Ok(mut map) = self.last_pointer_t_us.lock() {
                if let Some(&prev) = map.get(&surface_id)
                    && t_us.saturating_sub(prev) < POINTER_COALESCE_INTERVAL_US {
                        self.dropped_pointer_events.fetch_add(1, Ordering::Relaxed);
                        return false;
                    }
                map.insert(surface_id, t_us);
            }
        } else if let Ok(mut map) = self.last_pointer_t_us.lock() {
            map.insert(surface_id, t_us);
        }

        let epoch = self.current_epoch();
        let (redacted, win, space) = {
            let Ok(reg) = self.registry.lock() else {
                return false;
            };
            let res = reg.privacy_index.redact_pointer(
                surface_id,
                epoch,
                x,
                y,
                is_continuous,
                target.map(|t| t.node_id),
            );
            let (w, s) = reg
                .surfaces
                .get(&surface_id)
                .map(|d| (d.window_instance, d.space_id))
                .unwrap_or((1, 1));
            (res, w, s)
        };

        let Some((rx, ry, rtid, masked)) = redacted else {
            self.dropped_pointer_events.fetch_add(1, Ordering::Relaxed);
            return false;
        };

        let cmd = WriterCommand::Event {
            surface_id,
            window_instance: win,
            space_id: space,
            epoch,
            t_us,
            source: EventSource::TsxL1,
            evidence: EvidenceLevel::Observed,
            payload: EventPayloadV3::Pointer {
                phase,
                x: rx,
                y: ry,
                target: rtid.map(|nid| NodeRefId {
                    node_id: nid,
                    generation: target
                        .filter(|t| t.node_id == nid)
                        .map(|t| t.generation)
                        .unwrap_or(1),
                }),
                masked,
            },
            placeholders: BTreeMap::new(),
        };
        match self.tx.try_send(cmd) {
            Ok(()) => true,
            Err(_) => {
                self.dropped_pointer_events.fetch_add(1, Ordering::Relaxed);
                false
            }
        }
    }

    /// Records input state with ZERO password length & keystroke cadence leakage.
    ///
    /// - `raw_len_fn` is NEVER called when `is_secure || is_masked || is_ime_composing` or
    ///   when the node is inside `MaskSubtree` or has a sensitive marker.
    /// - For any redacted/secure/IME input, emits at most ONE idempotent `{ redacted: true }`
    ///   marker per `(surface_id, epoch, node_id)` so typing 1 char vs 64 chars emits
    ///   byte-for-byte identical output!
    #[allow(clippy::too_many_arguments)]
    pub fn record_input_state<F>(
        &self,
        surface_id: u32,
        node_id: u32,
        generation: u32,
        is_secure: bool,
        is_masked: bool,
        is_ime_composing: bool,
        marker: Option<&str>,
        raw_len_fn: F,
    ) -> bool
    where
        F: FnOnce() -> Option<u32>,
    {
        if !self.is_active() {
            return false;
        }
        let epoch = self.current_epoch();
        let (eff_privacy, win, space) = {
            let Ok(reg) = self.registry.lock() else {
                return false;
            };
            let eff = reg
                .privacy_index
                .effective_privacy(surface_id, epoch, node_id);
            let (w, s) = reg
                .surfaces
                .get(&surface_id)
                .map(|d| (d.window_instance, d.space_id))
                .unwrap_or((1, 1));
            (eff, w, s)
        };

        let redacted = self.policy.redact_input_lazy(
            is_secure,
            is_masked,
            is_ime_composing,
            eff_privacy,
            marker,
            raw_len_fn,
        );

        let should_emit = {
            let Ok(mut reg) = self.registry.lock() else {
                return false;
            };
            if let Some(entry) = reg
                .nodes
                .get_mut(&surface_id)
                .and_then(|m| m.get_mut(&node_id))
            {
                entry.input_state = Some(InputMirrorState {
                    redacted: redacted.redacted,
                    secure: redacted.secure,
                    ime_composing: redacted.ime_composing,
                    char_len: redacted.char_len,
                    state_bucket: redacted.state_bucket,
                });
            }
            if redacted.redacted || redacted.secure || redacted.ime_composing {
                reg.emitted_redacted_inputs
                    .insert((surface_id, epoch, node_id))
            } else {
                true
            }
        };

        if !should_emit {
            self.suppressed_sensitive_input_updates
                .fetch_add(1, Ordering::Relaxed);
            return false;
        }

        let cmd = WriterCommand::Event {
            surface_id,
            window_instance: win,
            space_id: space,
            epoch,
            t_us: self.clock.now_us(),
            source: EventSource::TsxL1,
            evidence: EvidenceLevel::Observed,
            payload: EventPayloadV3::InputState {
                node_id,
                generation,
                redacted: redacted.redacted,
                secure: redacted.secure,
                ime_composing: redacted.ime_composing,
                char_len: redacted.char_len,
                state_bucket: redacted.state_bucket,
            },
            placeholders: BTreeMap::new(),
        };
        let _ = self.tx.try_send(cmd);
        true
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record_scroll(
        &self,
        surface_id: u32,
        node_id: u32,
        generation: u32,
        offset: [f32; 2],
        size: Option<[f32; 2]>,
        content_size: Option<[f32; 2]>,
        zoom_scale: f32,
        is_final: bool,
    ) {
        let active = self.is_active();
        let epoch = self.current_epoch();

        let (win, space) = {
            let Ok(mut reg) = self.registry.lock() else {
                return;
            };
            reg.privacy_index
                .update_scroll_offset(surface_id, epoch, node_id, offset);
            if let Some(entry) = reg
                .nodes
                .get_mut(&surface_id)
                .and_then(|m| m.get_mut(&node_id))
            {
                entry.scroll_offset = offset;
                if let Some(cs) = content_size {
                    entry.scroll_content = Some(cs);
                }
            }
            reg.surfaces
                .get(&surface_id)
                .map(|d| (d.window_instance, d.space_id))
                .unwrap_or((1, 1))
        };

        if !active {
            return;
        }

        let t_us = self.clock.now_us();
        if !is_final {
            if let Ok(mut map) = self.last_scroll_t_us.lock() {
                if let Some(&prev) = map.get(&(surface_id, node_id))
                    && t_us.saturating_sub(prev) < SCROLL_COALESCE_INTERVAL_US {
                        self.dropped_scroll_events.fetch_add(1, Ordering::Relaxed);
                        return;
                    }
                map.insert((surface_id, node_id), t_us);
            }
        } else if let Ok(mut map) = self.last_scroll_t_us.lock() {
            map.insert((surface_id, node_id), t_us);
        }

        let cmd = WriterCommand::Event {
            surface_id,
            window_instance: win,
            space_id: space,
            epoch,
            t_us,
            source: EventSource::TsxL1,
            evidence: EvidenceLevel::Observed,
            payload: EventPayloadV3::Scroll {
                node_id,
                generation,
                offset,
                size,
                content_size,
                zoom_scale,
                is_final,
            },
            placeholders: BTreeMap::new(),
        };
        if let Err(TrySendError::Full(_)) = self.tx.try_send(cmd) {
            self.dropped_scroll_events.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub fn record_viewport_insets(&self, surface_id: u32, viewport: ViewportState) {
        let (win, space) = {
            let Ok(mut reg) = self.registry.lock() else {
                return;
            };
            if let Some(desc) = reg.surfaces.get_mut(&surface_id) {
                desc.viewport = viewport.clone();
                (desc.window_instance, desc.space_id)
            } else {
                (1, 1)
            }
        };
        if !self.is_active() {
            return;
        }
        let cmd = WriterCommand::Event {
            surface_id,
            window_instance: win,
            space_id: space,
            epoch: self.current_epoch(),
            t_us: self.clock.now_us(),
            source: EventSource::TsxL1,
            evidence: EvidenceLevel::Observed,
            payload: EventPayloadV3::ViewportInsets { viewport },
            placeholders: BTreeMap::new(),
        };
        let _ = self.tx.try_send(cmd);
    }

    pub fn record_mark(
        &self,
        surface_id: u32,
        namespace: MarkNamespace,
        code: MarkCode,
        request: Option<u32>,
    ) {
        if !self.is_active() {
            return;
        }
        let (win, space) = self.surface_routing(surface_id);
        let cmd = WriterCommand::Event {
            surface_id,
            window_instance: win,
            space_id: space,
            epoch: self.current_epoch(),
            t_us: self.clock.now_us(),
            source: EventSource::TsxL1,
            evidence: EvidenceLevel::Observed,
            payload: EventPayloadV3::Mark {
                namespace,
                code,
                request,
            },
            placeholders: BTreeMap::new(),
        };
        let _ = self.tx.try_send(cmd);
    }

    /// Ingests an already-redacted on-demand L2 native snapshot.
    /// Rejects stale `epoch` responses automatically!
    pub fn record_native_snapshot(
        &self,
        surface_id: u32,
        epoch: u32,
        viewport: ViewportState,
        nodes: Vec<NativeProbeNodeSnapshot>,
        partial: bool,
        partial_reason: Option<String>,
    ) -> bool {
        if !self.is_active() || epoch != self.current_epoch() {
            return false;
        }
        let (win, space) = self.surface_routing(surface_id);
        let snapshot_id = self.next_snapshot_id.fetch_add(1, Ordering::SeqCst);
        let now_us = self.clock.now_us();
        let cmd = WriterCommand::Event {
            surface_id,
            window_instance: win,
            space_id: space,
            epoch,
            t_us: now_us,
            source: EventSource::NativeProbeL2,
            evidence: if partial {
                EvidenceLevel::Partial
            } else {
                EvidenceLevel::Observed
            },
            payload: EventPayloadV3::NativeSnapshot {
                snapshot_id,
                captured_at_us: Some(now_us),
                partial,
                partial_reason,
                viewport,
                nodes,
            },
            placeholders: BTreeMap::new(),
        };
        self.enqueue_structural(cmd, 1)
    }

    pub fn record_gap(&self, surface_id: u32, reason: GapCode, lost: u32) {
        if !self.is_active() {
            return;
        }
        let (win, space) = self.surface_routing(surface_id);
        let _ = self.tx.try_send(WriterCommand::ForceGap {
            surface_id,
            window_instance: win,
            space_id: space,
            epoch: self.current_epoch(),
            t_us: self.clock.now_us(),
            reason,
            lost,
        });
    }

    pub fn discard(&self) {
        self.active.store(false, Ordering::SeqCst);
        let _ = self.tx.send(WriterCommand::Discard);
    }

    pub fn stats(&self) -> RecorderStats {
        let surface_count = self
            .registry
            .lock()
            .map(|r| r.surfaces.len())
            .unwrap_or(0);
        RecorderStats {
            active: self.is_active(),
            current_epoch: self.current_epoch(),
            surface_count,
            dropped_scroll_events: self.dropped_scroll_events.load(Ordering::Relaxed),
            dropped_pointer_events: self.dropped_pointer_events.load(Ordering::Relaxed),
            suppressed_sensitive_input_updates: self
                .suppressed_sensitive_input_updates
                .load(Ordering::Relaxed),
        }
    }

    pub fn snapshot(&self) -> Result<TraceFileV3, RecorderError> {
        let (reply_tx, reply_rx) = bounded(1);
        self.tx
            .send(WriterCommand::Snapshot { reply: reply_tx })
            .map_err(|_| RecorderError::AlreadyStopped)?;
        reply_rx.recv().map_err(|_| RecorderError::WriterPanicked)
    }

    pub fn finish(&self) -> Result<TraceFileV3, RecorderError> {
        self.active.store(false, Ordering::SeqCst);
        let (reply_tx, reply_rx) = bounded(1);
        self.tx
            .send(WriterCommand::Stop { reply: reply_tx })
            .map_err(|_| RecorderError::AlreadyStopped)?;
        let trace = reply_rx.recv().map_err(|_| RecorderError::WriterPanicked)?;
        if let Ok(mut guard) = self.writer_handle.lock()
            && let Some(handle) = guard.take() {
                let _ = handle.join();
            }
        Ok(trace)
    }

    pub fn export_atomic_json(
        trace: &TraceFileV3,
        dest: impl AsRef<Path>,
    ) -> Result<(), RecorderError> {
        let dest = dest.as_ref();
        let tmp = dest.with_extension("nshrec.json.tmp");
        let bytes = serde_json::to_vec_pretty(trace)?;
        let mut f = File::create(&tmp)?;
        f.write_all(&bytes)?;
        f.sync_all()?;
        std::fs::rename(tmp, dest)?;
        Ok(())
    }

    pub fn export_atomic_zst(
        trace: &TraceFileV3,
        dest: impl AsRef<Path>,
    ) -> Result<usize, RecorderError> {
        let dest = dest.as_ref();
        let tmp = dest.with_extension("nshrec.zst.tmp");
        let bytes = encode_nshrec_zst(trace, DEFAULT_ZSTD_LEVEL)?;
        let len = bytes.len();
        let mut f = File::create(&tmp)?;
        f.write_all(&bytes)?;
        f.sync_all()?;
        std::fs::rename(tmp, dest)?;
        Ok(len)
    }
}

fn writer_loop(
    config: RecorderConfig,
    rx: Receiver<WriterCommand>,
    overflow_flag: Arc<AtomicBool>,
    overflow_lost_ops: Arc<AtomicU64>,
) {
    let mut state = WriterState::new(config, overflow_flag, overflow_lost_ops);
    while let Ok(cmd) = rx.recv() {
        match cmd {
            WriterCommand::RegisterSurface(desc) => {
                state.surfaces.insert(desc.surface_id, desc);
            }
            WriterCommand::Event {
                surface_id,
                window_instance,
                space_id,
                epoch,
                t_us,
                source,
                evidence,
                payload,
                placeholders,
            } => {
                state.handle_event(
                    surface_id,
                    window_instance,
                    space_id,
                    epoch,
                    t_us,
                    source,
                    evidence,
                    payload,
                    placeholders,
                );
            }
            WriterCommand::ForceGap {
                surface_id,
                window_instance,
                space_id,
                epoch,
                t_us,
                reason,
                lost,
            } => {
                state.emit_gap(
                    surface_id,
                    window_instance,
                    space_id,
                    epoch,
                    t_us,
                    reason,
                    lost,
                );
            }
            WriterCommand::Snapshot { reply } => {
                let _ = reply.send(state.snapshot_trace());
            }
            WriterCommand::Discard => {
                state.events.clear();
                state.event_bytes.clear();
                state.keyframe_indices.clear();
                state.approx_bytes = 0;
                state.placeholders.clear();
                state.gap_count = 0;
                state.lost_ops = 0;
                state.evicted_keyframes = 0;
                state.stop_reason = None;
                state.last_keyframe_t_us.clear();
                state.events_since_keyframe.clear();
                state.reducer = MultiSurfaceMirrorReducer::from_descriptors(&state.surfaces, 1);
            }
            WriterCommand::Stop { reply } => {
                let trace = state.into_trace();
                let _ = reply.send(trace);
                break;
            }
        }
    }
}
