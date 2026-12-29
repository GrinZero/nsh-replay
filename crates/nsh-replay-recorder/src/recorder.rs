use std::collections::{BTreeMap, VecDeque};
use std::fs::File;
use std::io::Write;
use std::mem::size_of;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

use crossbeam_channel::{Receiver, Sender, TrySendError, bounded};
use nsh_core::{MountBatch, ROOT_ID};
use nsh_replay_protocol::{
    BaseEvent, ContainerError, CoverageReport, DEFAULT_ZSTD_LEVEL, EventPayload, EventV2,
    Fnv1a64Writer, GapCode, IntegrityReport, IntegrityStatus, MarkCode, MarkNamespace,
    MirrorReducer, Op, PROTOCOL_MAJOR, PROTOCOL_MINOR, PROTOCOL_VERSION, PointerPhase,
    PrivacyPolicy, SegmentChecksum, TimeRange, TraceFileV2, ViewportState, default_mark_dictionary,
    encode_nshrec_zst, schema::format_checksum,
};
use thiserror::Error;

use crate::adapter::MountTranslator;
use crate::clock::{ReplayClock, SystemMonotonicClock};

const SCROLL_COALESCE_INTERVAL_US: u64 = 33_333; // max 30 Hz for intermediate scroll samples
const POINTER_COALESCE_INTERVAL_US: u64 = 33_333; // max 30 Hz for continuous pointer trail samples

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

#[derive(Debug, Clone)]
pub struct RecorderConfig {
    pub session_id: String,
    pub surface_id: u32,
    pub app_version: String,
    pub platform: String,
    pub title: String,
    pub initial_viewport: ViewportState,
    pub queue_capacity: usize,
    pub checkpoint_interval_us: u64,
    pub checkpoint_batch_interval: u64,
    pub max_duration_us: u64,
    pub max_memory_bytes: usize,
    pub privacy_policy: PrivacyPolicy,
}

impl Default for RecorderConfig {
    fn default() -> Self {
        Self {
            session_id: "sess_anon_v2_0001".to_string(),
            surface_id: 1,
            app_version: "super-looi 0.9.4-beta (412)".to_string(),
            platform: "iOS 18.2 (iPhone 16 Pro · 390×844 pt)".to_string(),
            title: "Super-LOOI Chat Diagnostic Session".to_string(),
            initial_viewport: ViewportState::default(),
            queue_capacity: 512,
            checkpoint_interval_us: 15_000_000, // 15 seconds
            checkpoint_batch_interval: 500,
            max_duration_us: 300_000_000, // 5 minutes
            max_memory_bytes: 16 * 1024 * 1024, // 16 MiB
            privacy_policy: PrivacyPolicy::default(),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct RecorderStats {
    pub committed_batches: u64,
    pub applied_batches: u64,
    pub dropped_scroll_events: u64,
    pub gap_count: u32,
    pub lost_ops: u64,
    pub evicted_checkpoints: u32,
    pub active: bool,
}

#[derive(Debug)]
enum WriterCommand {
    Event {
        t_us: u64,
        epoch: u32,
        payload: EventPayload,
        placeholders: BTreeMap<String, u32>,
    },
    ForceGap {
        t_us: u64,
        epoch: u32,
        reason: GapCode,
        lost: u32,
    },
    Snapshot {
        reply: Sender<TraceFileV2>,
    },
    Discard,
    Stop {
        reply: Sender<TraceFileV2>,
    },
}

struct WriterState {
    config: RecorderConfig,
    reducer: MirrorReducer,
    events: VecDeque<EventV2>,
    event_bytes: VecDeque<usize>,
    checkpoint_indices: VecDeque<usize>,
    seq: u64,
    last_logical_t_us: u64,
    last_checkpoint_t_us: u64,
    batches_since_checkpoint: u64,
    first_batch_checkpointed: bool,
    corrupted_since_gap: bool,
    gap_count: u32,
    lost_ops: u64,
    committed_batches: u64,
    applied_batches: u64,
    skipped_items: u64,
    evicted_checkpoints: u32,
    approx_bytes: usize,
    placeholders: BTreeMap<String, u32>,
    stop_reason: Option<String>,
    overflow_flag: Arc<AtomicBool>,
    overflow_lost_ops: Arc<AtomicU64>,
    current_epoch: u32,
}

impl WriterState {
    fn new(
        config: RecorderConfig,
        overflow_flag: Arc<AtomicBool>,
        overflow_lost_ops: Arc<AtomicU64>,
    ) -> Self {
        let reducer = MirrorReducer::new(ROOT_ID, 1, config.initial_viewport.clone());
        Self {
            config,
            reducer,
            events: VecDeque::new(),
            event_bytes: VecDeque::new(),
            checkpoint_indices: VecDeque::new(),
            seq: 0,
            last_logical_t_us: 0,
            last_checkpoint_t_us: 0,
            batches_since_checkpoint: 0,
            first_batch_checkpointed: false,
            corrupted_since_gap: false,
            gap_count: 0,
            lost_ops: 0,
            committed_batches: 0,
            applied_batches: 0,
            skipped_items: 0,
            evicted_checkpoints: 0,
            approx_bytes: 0,
            placeholders: BTreeMap::new(),
            stop_reason: None,
            overflow_flag,
            overflow_lost_ops,
            current_epoch: 1,
        }
    }

    fn flush_reserved_overflow_gap(&mut self, t_us: u64, epoch: u32) {
        if self.overflow_flag.swap(false, Ordering::SeqCst) {
            let lost = self.overflow_lost_ops.swap(0, Ordering::SeqCst);
            self.emit_gap(t_us, epoch, GapCode::Overflow, lost.max(1) as u32);
        }
    }

    fn emit_gap(&mut self, t_us: u64, epoch: u32, reason: GapCode, lost: u32) {
        self.corrupted_since_gap = true;
        self.gap_count += 1;
        self.lost_ops += lost as u64;
        self.seq += 1;
        let logical_t = self.last_logical_t_us.max(t_us);
        self.last_logical_t_us = logical_t;
        let ev = EventV2 {
            base: BaseEvent {
                seq: self.seq,
                t_us: logical_t,
                surface: self.config.surface_id,
                epoch,
            },
            payload: EventPayload::Gap { reason, lost },
        };
        self.reducer.apply_event(&ev);
        self.push_event(ev);
    }

    fn push_event(&mut self, ev: EventV2) {
        let est = ev.approx_heap_bytes();
        self.approx_bytes += est;
        self.event_bytes.push_back(est);
        self.events.push_back(ev);
    }

    #[inline]
    fn estimated_resident_bytes(&self) -> usize {
        let slack_slots = self
            .events
            .capacity()
            .saturating_sub(self.events.len())
            * (size_of::<EventV2>() + size_of::<usize>());
        self.approx_bytes + slack_slots + self.reducer.state().approx_heap_bytes()
    }

    fn maybe_emit_checkpoint(&mut self, logical_t: u64, epoch: u32) {
        if self.corrupted_since_gap || self.reducer.is_corrupted() {
            // Never emit a recovery checkpoint from a corrupted mirror!
            return;
        }
        let due_first = !self.first_batch_checkpointed && self.committed_batches >= 1;
        let due_time = self.first_batch_checkpointed
            && logical_t.saturating_sub(self.last_checkpoint_t_us)
                >= self.config.checkpoint_interval_us;
        let due_batches = self.first_batch_checkpointed
            && self.batches_since_checkpoint >= self.config.checkpoint_batch_interval;

        if !(due_first || due_time || due_batches) {
            return;
        }

        let state_bytes = self.reducer.state().approx_heap_bytes();
        if state_bytes > self.config.max_memory_bytes {
            self.stop_reason = Some(format!(
                "single checkpoint ({state_bytes} bytes) exceeded budget ({} bytes)",
                self.config.max_memory_bytes
            ));
            self.emit_gap(logical_t, epoch, GapCode::UnsupportedStructure, 1);
            return;
        }

        let state = Box::new(self.reducer.state().clone());
        let through_seq = self.seq;
        self.seq += 1;
        let cp = EventV2 {
            base: BaseEvent {
                seq: self.seq,
                t_us: logical_t,
                surface: self.config.surface_id,
                epoch,
            },
            payload: EventPayload::Checkpoint { state, through_seq },
        };
        let idx = self.events.len();
        self.push_event(cp);
        self.checkpoint_indices.push_back(idx);
        self.first_batch_checkpointed = true;
        self.last_checkpoint_t_us = logical_t;
        self.batches_since_checkpoint = 0;

        self.enforce_ring_budget(logical_t);
    }

    fn enforce_ring_budget(&mut self, now_t_us: u64) {
        // Evict whole checkpoint intervals so the remaining head always starts from
        // a self-contained checkpoint when trimming by 5-minute window or 16 MiB memory cap.
        let mut evicted_any = false;
        while self.checkpoint_indices.len() >= 2 {
            let oldest_t = self.events.front().map(|e| e.base.t_us).unwrap_or(now_t_us);
            let over_time = now_t_us.saturating_sub(oldest_t) > self.config.max_duration_us;
            let over_mem = self.estimated_resident_bytes() > self.config.max_memory_bytes;
            if !over_time && !over_mem {
                break;
            }
            let next_cp_idx = self.checkpoint_indices[1];
            if next_cp_idx == 0 || next_cp_idx >= self.events.len() {
                break;
            }
            let mut freed = 0usize;
            for _ in 0..next_cp_idx {
                self.events.pop_front();
                freed += self.event_bytes.pop_front().unwrap_or(0);
            }
            self.approx_bytes = self.approx_bytes.saturating_sub(freed);
            self.checkpoint_indices.pop_front();
            for idx in &mut self.checkpoint_indices {
                *idx -= next_cp_idx;
            }
            self.evicted_checkpoints += 1;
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

    fn handle_event(
        &mut self,
        t_us: u64,
        epoch: u32,
        payload: EventPayload,
        placeholders: BTreeMap<String, u32>,
    ) {
        self.flush_reserved_overflow_gap(t_us, epoch);

        if self.stop_reason.is_some() {
            return;
        }

        if epoch > self.current_epoch {
            // Fresh trusted epoch resets corruption so a remounted surface can record cleanly.
            self.current_epoch = epoch;
            self.corrupted_since_gap = false;
            self.first_batch_checkpointed = false;
            self.batches_since_checkpoint = 0;
        }

        for (k, v) in placeholders {
            *self.placeholders.entry(k).or_insert(0) += v;
        }

        let logical_t = self.last_logical_t_us.max(t_us);
        self.last_logical_t_us = logical_t;

        // If a structural gap has occurred in this epoch, refuse to apply further Commit deltas
        // onto a corrupted mirror. We still allow Marks/Viewport/Gap metadata to be logged, or
        // stop mutating mirror.
        match &payload {
            EventPayload::Commit { skipped, ops, .. } => {
                if self.corrupted_since_gap {
                    self.lost_ops += ops.len() as u64;
                    return;
                }
                self.committed_batches += 1;
                self.batches_since_checkpoint += 1;
                self.skipped_items += *skipped as u64;
            }
            EventPayload::Applied { batches } => {
                if !self.corrupted_since_gap {
                    self.applied_batches += batches.len() as u64;
                }
            }
            _ => {}
        }

        let is_commit = matches!(payload, EventPayload::Commit { .. });

        self.seq += 1;
        let ev = EventV2 {
            base: BaseEvent {
                seq: self.seq,
                t_us: logical_t,
                surface: self.config.surface_id,
                epoch,
            },
            payload,
        };
        self.reducer.apply_event(&ev);
        self.push_event(ev);

        if is_commit {
            self.maybe_emit_checkpoint(logical_t, epoch);
        }
        self.enforce_ring_budget(logical_t);
    }

    fn snapshot_trace(&self) -> TraceFileV2 {
        let events: Vec<EventV2> = self.events.iter().cloned().collect();
        self.finalize_trace(events)
    }

    fn into_trace(mut self) -> TraceFileV2 {
        self.event_bytes.clear();
        self.event_bytes.shrink_to_fit();
        self.checkpoint_indices.clear();
        self.checkpoint_indices.shrink_to_fit();
        let events: Vec<EventV2> = std::mem::take(&mut self.events).into();
        self.finalize_trace(events)
    }

    fn finalize_trace(&self, events: Vec<EventV2>) -> TraceFileV2 {
        let start_us = events.first().map(|e| e.base.t_us).unwrap_or(0);
        let end_us = events.last().map(|e| e.base.t_us).unwrap_or(start_us);
        let duration_us = end_us.saturating_sub(start_us);

        // Zero-allocation streaming FNV-1a64 checksum across the full event stream (16 KiB buffered).
        let mut full_buf = std::io::BufWriter::with_capacity(16 * 1024, Fnv1a64Writer::new());
        let _ = serde_json::to_writer(&mut full_buf, &events);
        let full_hasher = full_buf.into_inner().unwrap_or_default();
        let events_checksum = format_checksum(full_hasher.finish());

        // Build per-segment checksums (every 64 events) reusing a single small stack/heap buffer.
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

        TraceFileV2 {
            version: PROTOCOL_VERSION.to_string(),
            major: PROTOCOL_MAJOR,
            minor: PROTOCOL_MINOR,
            session_id: self.config.session_id.clone(),
            surface_id: self.config.surface_id,
            root: ROOT_ID,
            app_version: self.config.app_version.clone(),
            platform: self.config.platform.clone(),
            title: self.config.title.clone(),
            viewport: self.config.initial_viewport.clone(),
            time_range: TimeRange {
                start_us,
                end_us,
                duration_us,
            },
            privacy_policy: self.config.privacy_policy.summary(),
            mark_dictionary: default_mark_dictionary(),
            coverage: CoverageReport {
                supported_ops: vec![
                    "create",
                    "insert",
                    "remove",
                    "delete",
                    "frame",
                    "frame_from",
                    "frame_content",
                    "overflow",
                    "tree_order",
                    "style",
                    "text",
                    "input",
                    "scroll_content",
                    "modal",
                    "placeholder",
                ]
                .into_iter()
                .map(String::from)
                .collect(),
                placeholder_kinds: self.placeholders.clone(),
                skipped_items: self.skipped_items,
                notes: vec![
                    "ScrollBy items are not accumulated; absolute platform scroll offsets are authoritative."
                        .to_string(),
                    "GPU shaders, images, WebViews, and MaskSubtree interiors are redacted to placeholders."
                        .to_string(),
                    "Screen compositing completion is unknown; only engine commit and platform applied are attested."
                        .to_string(),
                ],
            },
            integrity: IntegrityReport {
                status,
                gap_count: self.gap_count,
                lost_ops: self.lost_ops,
                committed_batches: self.committed_batches,
                applied_batches: self.applied_batches,
                evicted_checkpoints: self.evicted_checkpoints,
                event_count: events.len(),
                events_checksum,
                segment_checksums,
                stop_reason: self.stop_reason.clone(),
            },
            events,
        }
    }
}

/// Thread-safe handle to a single-surface v2 session recording backed by a bounded queue
/// and a dedicated writer thread.
pub struct SessionRecorder {
    clock: Arc<dyn ReplayClock>,
    translator: Mutex<MountTranslator>,
    tx: Sender<WriterCommand>,
    writer_handle: Mutex<Option<JoinHandle<()>>>,
    active: AtomicBool,
    epoch: AtomicU32,
    next_batch_id: AtomicU64,
    last_scroll_t_us: Mutex<BTreeMap<u32, u64>>,
    dropped_scroll_events: AtomicU64,
    last_pointer_t_us: Mutex<Option<u64>>,
    dropped_pointer_events: AtomicU64,
    overflow_flag: Arc<AtomicBool>,
    overflow_lost_ops: Arc<AtomicU64>,
}

impl SessionRecorder {
    pub fn start(config: RecorderConfig) -> Arc<Self> {
        Self::start_with_clock(config, Arc::new(SystemMonotonicClock::new()))
    }

    pub fn start_with_clock(config: RecorderConfig, clock: Arc<dyn ReplayClock>) -> Arc<Self> {
        let cap = config.queue_capacity.max(1);
        let (tx, rx) = bounded::<WriterCommand>(cap);
        let policy = config.privacy_policy.clone();
        let overflow_flag = Arc::new(AtomicBool::new(false));
        let overflow_lost_ops = Arc::new(AtomicU64::new(0));

        let writer_overflow_flag = Arc::clone(&overflow_flag);
        let writer_overflow_lost = Arc::clone(&overflow_lost_ops);
        let handle = thread::Builder::new()
            .name("nsh-replay-writer".to_string())
            .spawn(move || {
                writer_loop(config, rx, writer_overflow_flag, writer_overflow_lost);
            })
            .expect("spawn nsh-replay-writer thread");

        Arc::new(Self {
            clock,
            translator: Mutex::new(MountTranslator::new(policy)),
            tx,
            writer_handle: Mutex::new(Some(handle)),
            active: AtomicBool::new(true),
            epoch: AtomicU32::new(1),
            next_batch_id: AtomicU64::new(1),
            last_scroll_t_us: Mutex::new(BTreeMap::new()),
            dropped_scroll_events: AtomicU64::new(0),
            last_pointer_t_us: Mutex::new(None),
            dropped_pointer_events: AtomicU64::new(0),
            overflow_flag,
            overflow_lost_ops,
        })
    }

    pub fn is_active(&self) -> bool {
        self.active.load(Ordering::SeqCst)
    }

    /// Starts a new epoch (e.g. after remounting the target surface).
    pub fn begin_new_epoch(&self) -> u32 {
        let next = self.epoch.fetch_add(1, Ordering::SeqCst) + 1;
        if let Ok(mut tr) = self.translator.lock() {
            tr.reset_for_new_epoch();
        }
        next
    }

    /// Stops recording (e.g. app backgrounded or user ended session) without auto-resuming.
    pub fn pause_or_stop_capture(&self) {
        self.active.store(false, Ordering::SeqCst);
    }

    /// Resumes recording after a manual pause in interactive diagnostic hosts.
    pub fn resume_capture(&self) {
        self.active.store(true, Ordering::SeqCst);
    }

    /// Returns the number of batches assigned so far (monotonic counter).
    pub fn assigned_batch_count(&self) -> u64 {
        self.next_batch_id.load(Ordering::Relaxed).saturating_sub(1)
    }

    /// Discards all buffered recording data (PRD R01 / A07).
    pub fn discard(&self) {
        self.active.store(false, Ordering::SeqCst);
        let _ = self.tx.send(WriterCommand::Discard);
    }

    /// Records a real `nsh_core::MountBatch`. Redaction runs BEFORE enqueuing across threads.
    /// Non-blocking: on bounded queue full, marks structural overflow gap instead of blocking UI/Core.
    pub fn record_mount_batch(&self, batch: &MountBatch) -> Option<u64> {
        if !self.is_active() || batch.items.is_empty() {
            return None;
        }
        let t_us = self.clock.now_us();
        let epoch = self.epoch.load(Ordering::SeqCst);

        let (ops, skipped, placeholders) = {
            let mut tr = self.translator.lock().ok()?;
            tr.translate_batch(batch)
        };

        if ops.is_empty() && skipped == 0 {
            return None;
        }

        let batch_id = self.next_batch_id.fetch_add(1, Ordering::SeqCst);
        let ops_len = ops.len() as u64;
        let cmd = WriterCommand::Event {
            t_us,
            epoch,
            payload: EventPayload::Commit {
                batch: batch_id,
                ops,
                skipped,
            },
            placeholders,
        };

        match self.tx.try_send(cmd) {
            Ok(()) => Some(batch_id),
            Err(TrySendError::Full(_)) => {
                // Structural batches MUST NOT be silently dropped: raise reserved overflow gap flag.
                self.overflow_lost_ops.fetch_add(ops_len.max(1), Ordering::SeqCst);
                self.overflow_flag.store(true, Ordering::SeqCst);
                None
            }
            Err(TrySendError::Disconnected(_)) => None,
        }
    }

    /// Records already-redacted synthetic ops (e.g. `frame_from` or unit tests).
    pub fn record_commit_ops(&self, ops: Vec<Op>, skipped: u32) -> Option<u64> {
        if !self.is_active() || ops.is_empty() {
            return None;
        }
        let t_us = self.clock.now_us();
        let epoch = self.epoch.load(Ordering::SeqCst);
        let batch_id = self.next_batch_id.fetch_add(1, Ordering::SeqCst);
        let ops_len = ops.len() as u64;
        let cmd = WriterCommand::Event {
            t_us,
            epoch,
            payload: EventPayload::Commit {
                batch: batch_id,
                ops,
                skipped,
            },
            placeholders: BTreeMap::new(),
        };
        match self.tx.try_send(cmd) {
            Ok(()) => Some(batch_id),
            Err(TrySendError::Full(_)) => {
                self.overflow_lost_ops.fetch_add(ops_len.max(1), Ordering::SeqCst);
                self.overflow_flag.store(true, Ordering::SeqCst);
                None
            }
            Err(TrySendError::Disconnected(_)) => None,
        }
    }

    /// Records platform confirmation that `batches` finished applying on the UI thread.
    pub fn record_applied(&self, batches: &[u64]) {
        if !self.is_active() || batches.is_empty() {
            return;
        }
        let cmd = WriterCommand::Event {
            t_us: self.clock.now_us(),
            epoch: self.epoch.load(Ordering::SeqCst),
            payload: EventPayload::Applied {
                batches: batches.to_vec(),
            },
            placeholders: BTreeMap::new(),
        };
        let _ = self.tx.try_send(cmd);
    }

    /// Records a platform tap; sensitive subtrees automatically strip inner target & fine coords
    /// before crossing threads.
    pub fn record_tap(&self, x: f32, y: f32, target: Option<u32>) {
        if !self.is_active() {
            return;
        }
        let (rx, ry, rtarget, masked) = match self.translator.lock() {
            Ok(tr) => tr.redact_tap(x, y, target),
            Err(_) => (x, y, target, false),
        };
        let cmd = WriterCommand::Event {
            t_us: self.clock.now_us(),
            epoch: self.epoch.load(Ordering::SeqCst),
            payload: EventPayload::Tap {
                x: rx,
                y: ry,
                target: rtarget,
                masked,
            },
            placeholders: BTreeMap::new(),
        };
        let _ = self.tx.try_send(cmd);
    }

    /// Records a throttled pointer / swipe trail sample.
    /// - Continuous `Move`/`Scroll` samples are throttled to <= 30 Hz.
    /// - Strictly enforces `MaskSubtree` privacy boundary BEFORE crossing threads: continuous
    ///   samples inside any `MaskSubtree` are dropped (zero fine coordinate leakage).
    pub fn record_pointer(
        &self,
        x: f32,
        y: f32,
        phase: PointerPhase,
        target: Option<u32>,
    ) -> bool {
        if !self.is_active() || !x.is_finite() || !y.is_finite() {
            return false;
        }
        let t_us = self.clock.now_us();
        let is_continuous = matches!(phase, PointerPhase::Move | PointerPhase::Scroll);
        if is_continuous {
            if let Ok(mut last) = self.last_pointer_t_us.lock() {
                if let Some(prev) = *last {
                    if t_us.saturating_sub(prev) < POINTER_COALESCE_INTERVAL_US {
                        self.dropped_pointer_events.fetch_add(1, Ordering::Relaxed);
                        return false;
                    }
                }
                *last = Some(t_us);
            }
        } else if let Ok(mut last) = self.last_pointer_t_us.lock() {
            *last = Some(t_us);
        }

        let redacted = match self.translator.lock() {
            Ok(tr) => tr.redact_pointer(x, y, phase, target),
            Err(_) => Some((x, y, target, false)),
        };
        let Some((rx, ry, rtarget, masked)) = redacted else {
            self.dropped_pointer_events.fetch_add(1, Ordering::Relaxed);
            return false;
        };

        let cmd = WriterCommand::Event {
            t_us,
            epoch: self.epoch.load(Ordering::SeqCst),
            payload: EventPayload::Pointer {
                x: rx,
                y: ry,
                phase,
                target: rtarget,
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

    /// Records an absolute platform scroll offset. Intermediate updates are coalesced to <= 30 Hz;
    /// final settled updates (`is_final == true`) are always recorded.
    pub fn record_scroll(&self, id: u32, x: f32, y: f32, is_final: bool) {
        if !self.is_active() {
            return;
        }
        let t_us = self.clock.now_us();
        if !is_final {
            if let Ok(mut map) = self.last_scroll_t_us.lock() {
                if let Some(&prev) = map.get(&id) {
                    if t_us.saturating_sub(prev) < SCROLL_COALESCE_INTERVAL_US {
                        self.dropped_scroll_events.fetch_add(1, Ordering::Relaxed);
                        return;
                    }
                }
                map.insert(id, t_us);
            }
        } else if let Ok(mut map) = self.last_scroll_t_us.lock() {
            map.insert(id, t_us);
        }

        if let Ok(mut tr) = self.translator.lock() {
            tr.update_scroll_offset(id, x, y);
        }

        let cmd = WriterCommand::Event {
            t_us,
            epoch: self.epoch.load(Ordering::SeqCst),
            payload: EventPayload::Scroll { id, x, y, is_final },
            placeholders: BTreeMap::new(),
        };
        if let Err(TrySendError::Full(_)) = self.tx.try_send(cmd) {
            // Intermediate scroll can be dropped under backpressure; final scroll counts as lost.
            self.dropped_scroll_events.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Records viewport resize or safe-area / keyboard inset changes.
    pub fn record_viewport(&self, w: f32, h: f32, inset: [f32; 4]) {
        if !self.is_active() {
            return;
        }
        let cmd = WriterCommand::Event {
            t_us: self.clock.now_us(),
            epoch: self.epoch.load(Ordering::SeqCst),
            payload: EventPayload::Viewport { w, h, inset },
            placeholders: BTreeMap::new(),
        };
        let _ = self.tx.try_send(cmd);
    }

    /// Records a compile-time enum business mark (zero arbitrary free text or business JSON).
    pub fn record_mark(&self, namespace: MarkNamespace, code: MarkCode, request: Option<u32>) {
        if !self.is_active() {
            return;
        }
        let cmd = WriterCommand::Event {
            t_us: self.clock.now_us(),
            epoch: self.epoch.load(Ordering::SeqCst),
            payload: EventPayload::Mark {
                namespace,
                code,
                request,
            },
            placeholders: BTreeMap::new(),
        };
        let _ = self.tx.try_send(cmd);
    }

    /// Records sanitized input length & IME composing state directly (zero plaintext).
    pub fn record_input_state(&self, id: u32, raw_text: &str, composing: bool, secure: bool) -> Option<u64> {
        self.record_input_state_len(id, raw_text.chars().count(), composing, secure)
    }

    /// Records pre-redacted input length & IME composing state without ever accepting raw text.
    pub fn record_input_state_len(
        &self,
        id: u32,
        char_len: usize,
        composing: bool,
        secure: bool,
    ) -> Option<u64> {
        if !self.is_active() {
            return None;
        }
        if let Ok(tr) = self.translator.lock() {
            if tr.is_inside_masked_subtree(id) {
                return None;
            }
        }
        self.record_commit_ops(
            vec![Op::Input {
                id,
                len: char_len,
                composing,
                secure,
            }],
            0,
        )
    }

    /// Explicitly injects a gap (used for diagnostics, backpressure tests, or missing batch).
    pub fn record_gap(&self, reason: GapCode, lost: u32) {
        if !self.is_active() {
            return;
        }
        let _ = self.tx.send(WriterCommand::ForceGap {
            t_us: self.clock.now_us(),
            epoch: self.epoch.load(Ordering::SeqCst),
            reason,
            lost,
        });
    }

    /// Takes a consistent preview snapshot (reads the exact same redacted stream as export).
    pub fn preview_snapshot(&self) -> Result<TraceFileV2, RecorderError> {
        let (reply_tx, reply_rx) = bounded(1);
        self.tx
            .send(WriterCommand::Snapshot { reply: reply_tx })
            .map_err(|_| RecorderError::AlreadyStopped)?;
        reply_rx.recv().map_err(|_| RecorderError::WriterPanicked)
    }

    /// Stops the writer thread, flushes queued events, and returns the finalized `TraceFileV2`.
    pub fn finish(&self) -> Result<TraceFileV2, RecorderError> {
        self.active.store(false, Ordering::SeqCst);
        let (reply_tx, reply_rx) = bounded(1);
        self.tx
            .send(WriterCommand::Stop { reply: reply_tx })
            .map_err(|_| RecorderError::AlreadyStopped)?;
        let trace = reply_rx.recv().map_err(|_| RecorderError::WriterPanicked)?;
        if let Ok(mut guard) = self.writer_handle.lock() {
            if let Some(h) = guard.take() {
                let _ = h.join();
            }
        }
        Ok(trace)
    }

    /// Exports a `TraceFileV2` atomically using a sibling temp file + fsync + rename.
    pub fn export_atomic(trace: &TraceFileV2, target_path: &Path) -> Result<(), RecorderError> {
        let json_bytes = serde_json::to_vec_pretty(trace)?;
        Self::write_bytes_atomic(&json_bytes, target_path)
    }

    /// Exports a `TraceFileV2` into the compact `.nshrec.zst` binary container (`NSHR` + CRC32 + Zstd)
    /// atomically using a sibling temp file + fsync + rename. Returns written byte length.
    pub fn export_zst_atomic(trace: &TraceFileV2, target_path: &Path) -> Result<usize, RecorderError> {
        Self::export_zst_atomic_with_level(trace, target_path, DEFAULT_ZSTD_LEVEL)
    }

    pub fn export_zst_atomic_with_level(
        trace: &TraceFileV2,
        target_path: &Path,
        level: i32,
    ) -> Result<usize, RecorderError> {
        let bytes = encode_nshrec_zst(trace, level)?;
        Self::write_bytes_atomic(&bytes, target_path)?;
        Ok(bytes.len())
    }

    fn write_bytes_atomic(bytes: &[u8], target_path: &Path) -> Result<(), RecorderError> {
        if let Some(parent) = target_path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let file_name = target_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("trace.nshrec.json");
        let tmp_path =
            target_path.with_file_name(format!(".{file_name}.{}.tmp", std::process::id()));
        {
            let mut f = File::create(&tmp_path)?;
            f.write_all(bytes)?;
            f.sync_all()?;
        }
        std::fs::rename(&tmp_path, target_path)?;
        Ok(())
    }

    pub fn dropped_scroll_events(&self) -> u64 {
        self.dropped_scroll_events.load(Ordering::Relaxed)
    }

    pub fn dropped_pointer_events(&self) -> u64 {
        self.dropped_pointer_events.load(Ordering::Relaxed)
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
            WriterCommand::Event {
                t_us,
                epoch,
                payload,
                placeholders,
            } => {
                state.handle_event(t_us, epoch, payload, placeholders);
            }
            WriterCommand::ForceGap {
                t_us,
                epoch,
                reason,
                lost,
            } => {
                state.emit_gap(t_us, epoch, reason, lost);
            }
            WriterCommand::Snapshot { reply } => {
                let t = state.last_logical_t_us;
                let ep = state.current_epoch;
                state.flush_reserved_overflow_gap(t, ep);
                let _ = reply.send(state.snapshot_trace());
            }
            WriterCommand::Discard => {
                let cfg = state.config.clone();
                let of = Arc::clone(&state.overflow_flag);
                let ol = Arc::clone(&state.overflow_lost_ops);
                state = WriterState::new(cfg, of, ol);
            }
            WriterCommand::Stop { reply } => {
                let t = state.last_logical_t_us;
                let ep = state.current_epoch;
                state.flush_reserved_overflow_gap(t, ep);
                let _ = reply.send(state.into_trace());
                break;
            }
        }
    }
}
