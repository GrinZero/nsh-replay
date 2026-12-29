use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::privacy::{PrivacyLevel, PrivacyPolicy};
use crate::schema::{
    BaseEventV3, CoverageReport, EventPayloadV3, EventSource, EventV3, EvidenceLevel,
    Fnv1a64Writer, GapCode, Insets, IntegrityReport, IntegrityStatus, MarkCode, MarkDictEntry,
    MarkNamespace, NodeRefId, OpV3, PROTOCOL_MAJOR, PROTOCOL_MINOR, PROTOCOL_VERSION,
    PointerPhase, SegmentChecksum, SurfaceDescriptor, SurfaceKind, TargetResolution, TextStyleMeta,
    TimeKind, TimeRange, TouchPhase, TraceFileV3, ViewKindTag, ViewportState,
    default_mark_dictionary, default_role_dictionary, default_test_id_dictionary,
    deserialize_u32_map, format_checksum,
};
use crate::validate::{ImportLimits, ValidationError};

pub const LEGACY_V2_MAJOR: u32 = 2;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LegacyViewportV2 {
    pub w: f32,
    pub h: f32,
    pub inset: [f32; 4],
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LegacyPrivacySummaryV2 {
    pub default_level: PrivacyLevel,
    pub precedence: String,
    pub input_redaction: String,
    pub sensitive_tap_redaction: String,
    pub safe_static_label_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct LegacyCoverageV2 {
    pub supported_ops: Vec<String>,
    pub placeholder_kinds: BTreeMap<String, u32>,
    pub skipped_items: u64,
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LegacyIntegrityV2 {
    pub status: IntegrityStatus,
    pub gap_count: u32,
    pub lost_ops: u64,
    #[serde(default)]
    pub committed_batches: u64,
    #[serde(default)]
    pub applied_batches: u64,
    #[serde(default)]
    pub evicted_checkpoints: u32,
    pub event_count: usize,
    pub events_checksum: String,
    #[serde(default)]
    pub segment_checksums: Vec<SegmentChecksum>,
    pub stop_reason: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LegacyBaseEventV2 {
    pub seq: u64,
    pub t_us: u64,
    pub surface: u32,
    pub epoch: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LegacyEventV2 {
    #[serde(flatten)]
    pub base: LegacyBaseEventV2,
    #[serde(flatten)]
    pub payload: LegacyEventPayloadV2,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LegacyEventPayloadV2 {
    Commit {
        batch: u64,
        ops: Vec<LegacyOpV2>,
        skipped: u32,
    },
    Applied {
        batches: Vec<u64>,
    },
    Tap {
        x: f32,
        y: f32,
        #[serde(default)]
        target: Option<u32>,
        #[serde(default)]
        masked: bool,
    },
    Pointer {
        x: f32,
        y: f32,
        phase: PointerPhase,
        #[serde(default)]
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
        #[serde(default)]
        request: Option<u32>,
    },
    Checkpoint {
        state: serde_json::Value,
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
pub enum LegacyOpV2 {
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
        #[serde(default)]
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
        #[serde(default)]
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
        #[serde(default)]
        extent: Option<[f32; 4]>,
    },
    TreeOrder {
        order: Vec<u32>,
    },
    Style {
        id: u32,
        #[serde(default)]
        bg: Option<String>,
        radius: f32,
        opacity: f32,
        overflow_hidden: bool,
        #[serde(default)]
        hidden: bool,
        #[serde(default)]
        border_color: Option<String>,
        #[serde(default)]
        border_width: f32,
    },
    Text {
        id: u32,
        display: String,
        masked: bool,
        #[serde(default)]
        char_len: usize,
        #[serde(default)]
        style: Option<Box<TextStyleMeta>>,
    },
    Input {
        id: u32,
        #[serde(default)]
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
    pub viewport: LegacyViewportV2,
    pub time_range: TimeRange,
    pub privacy_policy: LegacyPrivacySummaryV2,
    pub mark_dictionary: Vec<MarkDictEntry>,
    pub coverage: LegacyCoverageV2,
    pub integrity: LegacyIntegrityV2,
    pub events: Vec<LegacyEventV2>,
}

fn legacy_inset_to_v3(raw: [f32; 4]) -> Insets {
    // Legacy v2 packed keyboard overlap directly into inset[2].
    // Convert honestly: treat bottom > 44pt as keyboard overlap, <= 44pt as safe_area bottom.
    let (safe_bottom, kb_bottom) = if raw[2] > 44.0 {
        (34.0_f32.min(raw[2]), raw[2])
    } else {
        (raw[2], 0.0)
    };
    Insets {
        safe_area: [raw[0], raw[1], safe_bottom, raw[3]],
        keyboard: [0.0, 0.0, kb_bottom, 0.0],
    }
}

/// Safely upgrades a verified legacy v2 trace into a read-only `.nshr` v3.0 trace.
///
/// Security redaction applied during upgrade:
/// - Verifies legacy event count & structure first.
/// - Strips ALL input character lengths (`char_len = None`) and forces `redacted = true`
///   for secure, composing, or masked inputs.
/// - Strips `char_len` from masked text and discards raw legacy checkpoint blobs (avoiding
///   re-importing stale unredacted checkpoint snapshots).
/// - Marks `legacy_v2_converted = true`, `source = LegacyV2`, `evidence = LegacyV2`.
pub fn upgrade_v2_to_v3(
    v2: &TraceFileV2,
    limits: ImportLimits,
) -> Result<TraceFileV3, ValidationError> {
    if v2.major != LEGACY_V2_MAJOR {
        return Err(ValidationError::UnsupportedMajorVersion {
            found: v2.major,
            expected: PROTOCOL_MAJOR,
        });
    }
    if v2.integrity.event_count != v2.events.len() {
        return Err(ValidationError::EventCountMismatch {
            expected: v2.integrity.event_count,
            actual: v2.events.len(),
        });
    }

    let policy = PrivacyPolicy::default();
    let initial_viewport = ViewportState {
        w: v2.viewport.w,
        h: v2.viewport.h,
        insets: legacy_inset_to_v3(v2.viewport.inset),
        scale_factor: 1.0,
    };

    let surface_desc = SurfaceDescriptor {
        surface_id: v2.surface_id,
        window_instance: 1,
        space_id: 1,
        root: v2.root,
        kind: SurfaceKind::MainWindow,
        label_code: "legacy_v2_surface".to_string(),
        viewport: initial_viewport.clone(),
    };

    let mut surfaces = BTreeMap::new();
    surfaces.insert(v2.surface_id, surface_desc);

    let mut events_v3: Vec<EventV3> = Vec::with_capacity(v2.events.len());
    let mut seq_counter = 0u64;
    let mut batch_ordinal = 0u64;
    let mut gap_count = 0u32;
    let mut active_nodes: BTreeSet<u32> = BTreeSet::new();
    active_nodes.insert(v2.root);

    for ev in &v2.events {
        let base_for = |seq: u64| BaseEventV3 {
            seq,
            surface_id: ev.base.surface,
            epoch: ev.base.epoch.max(1),
            window_instance: 1,
            space_id: 1,
            source: EventSource::LegacyV2,
            evidence: EvidenceLevel::LegacyV2,
            time_kind: TimeKind::Monotonic,
            t_us: Some(ev.base.t_us),
            ordinal: None,
        };

        match &ev.payload {
            LegacyEventPayloadV2::Commit { ops, skipped, .. } => {
                let mut converted_ops = Vec::with_capacity(ops.len());
                for op in ops {
                    match op {
                        LegacyOpV2::Create {
                            id,
                            kind,
                            privacy,
                            generation,
                        } => {
                            active_nodes.insert(*id);
                            if active_nodes.len() > limits.max_nodes {
                                return Err(ValidationError::NodeCountExceeded {
                                    actual: active_nodes.len(),
                                    limit: limits.max_nodes,
                                    seq: ev.base.seq,
                                });
                            }
                            converted_ops.push(OpV3::Create {
                                id: *id,
                                kind: *kind,
                                privacy: *privacy,
                                generation: *generation,
                                test_id_code: None,
                            });
                        }
                        LegacyOpV2::Insert {
                            parent,
                            child,
                            before,
                        } => {
                            converted_ops.push(OpV3::Insert {
                                parent: *parent,
                                child: *child,
                                before: *before,
                            });
                        }
                        LegacyOpV2::Remove { id } => {
                            converted_ops.push(OpV3::Remove { id: *id });
                        }
                        LegacyOpV2::Delete { id } => {
                            active_nodes.remove(id);
                            converted_ops.push(OpV3::Delete { id: *id });
                        }
                        LegacyOpV2::Frame { id, x, y, w, h } => {
                            converted_ops.push(OpV3::Frame {
                                id: *id,
                                x: *x,
                                y: *y,
                                w: *w,
                                h: *h,
                            });
                        }
                        LegacyOpV2::Style {
                            id,
                            bg,
                            radius,
                            opacity,
                            overflow_hidden,
                            hidden,
                            border_color,
                            border_width,
                        } => {
                            converted_ops.push(OpV3::Style {
                                id: *id,
                                bg: bg.clone(),
                                radius: *radius,
                                opacity: *opacity,
                                overflow_hidden: *overflow_hidden,
                                hidden: *hidden,
                                border_color: border_color.clone(),
                                border_width: *border_width,
                            });
                        }
                        LegacyOpV2::Text {
                            id,
                            display,
                            masked,
                            style,
                            ..
                        } => {
                            // Strip char_len and normalize masked display to avoid leaking length.
                            let safe_display = if *masked {
                                "[MASKED]".to_string()
                            } else {
                                display.clone()
                            };
                            converted_ops.push(OpV3::Text {
                                id: *id,
                                display: safe_display,
                                masked: *masked,
                                char_len: None,
                                style: style.clone(),
                            });
                        }
                        LegacyOpV2::Input {
                            id,
                            composing,
                            secure,
                            ..
                        } => {
                            // Strip legacy `len` completely on upgrade!
                            converted_ops.push(OpV3::Input {
                                id: *id,
                                redacted: true,
                                secure: *secure,
                                ime_composing: *composing,
                                char_len: None,
                            });
                        }
                        LegacyOpV2::ScrollContent { id, w, h } => {
                            converted_ops.push(OpV3::ScrollContent {
                                id: *id,
                                w: *w,
                                h: *h,
                            });
                        }
                        LegacyOpV2::Modal {
                            id,
                            presented,
                            animation,
                            presentation,
                        } => {
                            converted_ops.push(OpV3::Modal {
                                id: *id,
                                presented: *presented,
                                animation: animation.clone(),
                                presentation: presentation.clone(),
                            });
                        }
                        LegacyOpV2::Placeholder {
                            id,
                            control,
                            reason,
                        } => {
                            converted_ops.push(OpV3::Placeholder {
                                id: *id,
                                control: control.clone(),
                                reason: reason.clone(),
                            });
                        }
                        LegacyOpV2::TreeOrder { order } => {
                            converted_ops.push(OpV3::TreeOrder {
                                order: order.clone(),
                            });
                        }
                        LegacyOpV2::FrameFrom { .. }
                        | LegacyOpV2::FrameContent { .. }
                        | LegacyOpV2::Overflow { .. } => {}
                    }
                }
                batch_ordinal += 1;
                seq_counter += 1;
                events_v3.push(EventV3 {
                    base: base_for(seq_counter),
                    payload: EventPayloadV3::TraceBatch {
                        step_verb: "legacy_commit".to_string(),
                        batch_ordinal,
                        ops: converted_ops,
                        skipped: *skipped,
                    },
                });
            }
            LegacyEventPayloadV2::Applied { .. } | LegacyEventPayloadV2::Checkpoint { .. } => {
                // Legacy v2 Applied latency & raw checkpoints are not carried over into v3 shares.
            }
            LegacyEventPayloadV2::Tap {
                x,
                y,
                target,
                masked,
            } => {
                seq_counter += 1;
                events_v3.push(EventV3 {
                    base: base_for(seq_counter),
                    payload: EventPayloadV3::Touch {
                        phase: TouchPhase::Start,
                        pointer_id: 1,
                        x: *x,
                        y: *y,
                        local: None,
                        target: target.map(|id| NodeRefId {
                            node_id: id,
                            generation: 0,
                        }),
                        target_resolution: if *masked {
                            TargetResolution::MaskedContainer
                        } else {
                            TargetResolution::Unknown
                        },
                        masked: *masked,
                    },
                });
            }
            LegacyEventPayloadV2::Pointer {
                x,
                y,
                phase,
                target,
                masked,
            } => {
                seq_counter += 1;
                events_v3.push(EventV3 {
                    base: base_for(seq_counter),
                    payload: EventPayloadV3::Pointer {
                        phase: *phase,
                        x: *x,
                        y: *y,
                        target: target.map(|id| NodeRefId {
                            node_id: id,
                            generation: 0,
                        }),
                        masked: *masked,
                    },
                });
            }
            LegacyEventPayloadV2::Scroll {
                id,
                x,
                y,
                is_final,
            } => {
                seq_counter += 1;
                events_v3.push(EventV3 {
                    base: base_for(seq_counter),
                    payload: EventPayloadV3::Scroll {
                        node_id: *id,
                        generation: 0,
                        offset: [*x, *y],
                        size: None,
                        content_size: None,
                        zoom_scale: 1.0,
                        is_final: *is_final,
                    },
                });
            }
            LegacyEventPayloadV2::Viewport { w, h, inset } => {
                seq_counter += 1;
                events_v3.push(EventV3 {
                    base: base_for(seq_counter),
                    payload: EventPayloadV3::ViewportInsets {
                        viewport: ViewportState {
                            w: *w,
                            h: *h,
                            insets: legacy_inset_to_v3(*inset),
                            scale_factor: 1.0,
                        },
                    },
                });
            }
            LegacyEventPayloadV2::Mark {
                namespace,
                code,
                request,
            } => {
                seq_counter += 1;
                events_v3.push(EventV3 {
                    base: base_for(seq_counter),
                    payload: EventPayloadV3::Mark {
                        namespace: *namespace,
                        code: *code,
                        request: *request,
                    },
                });
            }
            LegacyEventPayloadV2::Gap { reason, lost } => {
                gap_count += 1;
                seq_counter += 1;
                events_v3.push(EventV3 {
                    base: base_for(seq_counter),
                    payload: EventPayloadV3::Gap {
                        reason: *reason,
                        lost: *lost,
                    },
                });
            }
        }
    }

    // Recompute v3 integrity checksums cleanly over converted events.
    let mut full_buf = std::io::BufWriter::with_capacity(16 * 1024, Fnv1a64Writer::new());
    serde_json::to_writer(&mut full_buf, &events_v3)
        .map_err(|e| ValidationError::TruncatedOrInvalidJson(e.to_string()))?;
    let full_hasher = full_buf
        .into_inner()
        .map_err(|e| ValidationError::TruncatedOrInvalidJson(e.to_string()))?;
    let events_checksum = format_checksum(full_hasher.finish());

    let mut segment_checksums = Vec::with_capacity(events_v3.len().div_ceil(64));
    let mut seg_buf = std::io::BufWriter::with_capacity(16 * 1024, Fnv1a64Writer::new());
    for chunk in events_v3.chunks(64) {
        if chunk.is_empty() {
            continue;
        }
        seg_buf.get_mut().reset();
        let _ = serde_json::to_writer(&mut seg_buf, chunk);
        let _ = std::io::Write::flush(&mut seg_buf);
        let seg_hasher = seg_buf.get_ref();
        segment_checksums.push(SegmentChecksum {
            start_seq: chunk.first().unwrap().base.seq,
            end_seq: chunk.last().unwrap().base.seq,
            event_count: chunk.len(),
            byte_len: seg_hasher.bytes_written(),
            fnv1a64: format_checksum(seg_hasher.finish()),
        });
    }

    let status = if gap_count > 0 {
        IntegrityStatus::PartialGap
    } else {
        IntegrityStatus::Complete
    };

    Ok(TraceFileV3 {
        version: PROTOCOL_VERSION.to_string(),
        major: PROTOCOL_MAJOR,
        minor: PROTOCOL_MINOR,
        session_id: v2.session_id.clone(),
        app_version: v2.app_version.clone(),
        platform: v2.platform.clone(),
        title: format!("[Legacy v2] {}", v2.title),
        legacy_v2_converted: true,
        surfaces,
        time_range: v2.time_range.clone(),
        privacy_policy: policy.summary(),
        mark_dictionary: if v2.mark_dictionary.is_empty() {
            default_mark_dictionary()
        } else {
            v2.mark_dictionary.clone()
        },
        role_dictionary: default_role_dictionary(),
        test_id_dictionary: default_test_id_dictionary(),
        coverage: CoverageReport {
            sources_present: vec![EventSource::LegacyV2],
            supported_events: vec![
                "trace_batch".to_string(),
                "touch".to_string(),
                "pointer".to_string(),
                "scroll".to_string(),
                "viewport_insets".to_string(),
                "mark".to_string(),
                "gap".to_string(),
            ],
            placeholder_kinds: v2.coverage.placeholder_kinds.clone(),
            skipped_items: v2.coverage.skipped_items,
            notes: vec![
                "Converted read-only from legacy Protocol v2.0 archive.".to_string(),
                "Legacy input character lengths, masked text lengths, and v2 checkpoints were stripped on load.".to_string(),
            ],
        },
        integrity: IntegrityReport {
            status,
            gap_count,
            lost_ops: v2.integrity.lost_ops,
            evicted_keyframes: v2.integrity.evicted_checkpoints,
            event_count: events_v3.len(),
            events_checksum,
            segment_checksums,
            stop_reason: v2.integrity.stop_reason.clone(),
        },
        events: events_v3,
    })
}

/// Helper to keep unused `deserialize_u32_map` referenced cleanly if needed.
#[allow(dead_code)]
fn _keep_import() {
    let _ = deserialize_u32_map::<serde_json::Value, serde_json::Value>;
}
