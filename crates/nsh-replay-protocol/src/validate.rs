use std::collections::{BTreeMap, BTreeSet};

use thiserror::Error;

use crate::legacy_v2::{LEGACY_V2_MAJOR, TraceFileV2, upgrade_v2_to_v3};
use crate::schema::{
    EventPayloadV3, Fnv1a64Writer, NodeStyle, OpV3, PROTOCOL_MAJOR, SurfaceMirrorState,
    TraceFileV3, ViewportState, format_checksum,
};

#[derive(Debug, Clone, Copy)]
pub struct ImportLimits {
    pub max_file_bytes: usize,
    pub max_nodes: usize,
    pub max_tree_depth: usize,
    pub max_coord_abs: f32,
}

impl Default for ImportLimits {
    fn default() -> Self {
        Self {
            max_file_bytes: 32 * 1024 * 1024,
            max_nodes: 20_000,
            max_tree_depth: 128,
            max_coord_abs: 100_000.0,
        }
    }
}

#[derive(Debug, Error)]
pub enum ValidationError {
    #[error("file exceeds size limit ({actual} > {limit} bytes)")]
    FileTooLarge { actual: usize, limit: usize },
    #[error("JSON parse error (possibly truncated): {0}")]
    TruncatedOrInvalidJson(String),
    #[error("unsupported protocol major version {found} (expected {expected})")]
    UnsupportedMajorVersion { found: u32, expected: u32 },
    #[error("non-monotonic seq at index {index}: prev={prev}, curr={curr}")]
    NonMonotonicSeq { index: usize, prev: u64, curr: u64 },
    #[error("duplicate active node ({surface_id}, {id}) at seq {seq}")]
    DuplicateActiveNode {
        surface_id: u32,
        id: u32,
        seq: u64,
    },
    #[error("cross-surface or unknown parent {parent} for child {child} on surface {surface_id} at seq {seq}")]
    InvalidParentReference {
        surface_id: u32,
        parent: u32,
        child: u32,
        seq: u64,
    },
    #[error("node count exceeded limit ({actual} > {limit}) at seq {seq}")]
    NodeCountExceeded {
        actual: usize,
        limit: usize,
        seq: u64,
    },
    #[error("cycle detected involving node {id} on surface {surface_id} at seq {seq}")]
    CycleDetected {
        surface_id: u32,
        id: u32,
        seq: u64,
    },
    #[error("tree depth exceeded limit ({depth} > {limit}) at seq {seq}")]
    TreeDepthExceeded {
        depth: usize,
        limit: usize,
        seq: u64,
    },
    #[error("out-of-bounds or non-finite coordinate ({value}) at seq {seq}")]
    OutOfBoundsCoord { value: f32, seq: u64 },
    #[error("invalid color format '{color}' at seq {seq}")]
    InvalidColor { color: String, seq: u64 },
    #[error("privacy invariant violation: sensitive/redacted input leaked char_len or bucket at seq {seq}")]
    SensitiveInputLengthLeak { seq: u64 },
    #[error("event count mismatch: header={expected}, actual={actual} (file truncated)")]
    EventCountMismatch { expected: usize, actual: usize },
    #[error("checksum mismatch: expected={expected}, actual={actual} (file truncated or tampered)")]
    ChecksumMismatch { expected: String, actual: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidationReport {
    pub event_count: usize,
    pub surface_count: usize,
    pub max_nodes_seen: usize,
    pub max_depth_seen: usize,
    pub gap_count: usize,
    pub upgraded_from_v2: bool,
}

fn check_coord(v: f32, limit: f32, seq: u64) -> Result<(), ValidationError> {
    if !v.is_finite() || v.abs() > limit {
        return Err(ValidationError::OutOfBoundsCoord { value: v, seq });
    }
    Ok(())
}

fn check_viewport(vp: &ViewportState, limit: f32, seq: u64) -> Result<(), ValidationError> {
    check_coord(vp.w, limit, seq)?;
    check_coord(vp.h, limit, seq)?;
    check_coord(vp.scale_factor, limit, seq)?;
    for &v in &vp.insets.safe_area {
        check_coord(v, limit, seq)?;
    }
    for &v in &vp.insets.keyboard {
        check_coord(v, limit, seq)?;
    }
    Ok(())
}

fn check_color(c: &str, seq: u64) -> Result<(), ValidationError> {
    let bytes = c.as_bytes();
    let ok = (bytes.len() == 9 || bytes.len() == 7)
        && bytes[0] == b'#'
        && bytes[1..].iter().all(|b| b.is_ascii_hexdigit());
    if !ok {
        return Err(ValidationError::InvalidColor {
            color: c.to_string(),
            seq,
        });
    }
    Ok(())
}

fn check_style(style: &NodeStyle, limit: f32, seq: u64) -> Result<(), ValidationError> {
    if let Some(bg) = &style.bg {
        check_color(bg, seq)?;
    }
    if let Some(bc) = &style.border_color {
        check_color(bc, seq)?;
    }
    check_coord(style.radius, limit, seq)?;
    check_coord(style.border_width, limit, seq)?;
    if !style.opacity.is_finite() || style.opacity < 0.0 || style.opacity > 1.0 {
        return Err(ValidationError::OutOfBoundsCoord {
            value: style.opacity,
            seq,
        });
    }
    Ok(())
}

fn validate_tree_structure(
    surface_id: u32,
    parents: &BTreeMap<u32, Option<u32>>,
    max_depth: usize,
    seq: u64,
) -> Result<usize, ValidationError> {
    let mut deepest = 0usize;
    for &id in parents.keys() {
        let mut cursor = Some(id);
        let mut depth = 0usize;
        let mut visited = BTreeSet::new();
        while let Some(curr) = cursor {
            if !visited.insert(curr) {
                return Err(ValidationError::CycleDetected {
                    surface_id,
                    id: curr,
                    seq,
                });
            }
            depth += 1;
            if depth > max_depth {
                return Err(ValidationError::TreeDepthExceeded {
                    depth,
                    limit: max_depth,
                    seq,
                });
            }
            cursor = parents.get(&curr).copied().flatten();
        }
        deepest = deepest.max(depth);
    }
    Ok(deepest)
}

fn validate_surface_mirror_state(
    state: &SurfaceMirrorState,
    limits: ImportLimits,
    seq: u64,
) -> Result<usize, ValidationError> {
    if state.nodes.len() > limits.max_nodes {
        return Err(ValidationError::NodeCountExceeded {
            actual: state.nodes.len(),
            limit: limits.max_nodes,
            seq,
        });
    }
    check_viewport(&state.viewport, limits.max_coord_abs, seq)?;
    let mut parents = BTreeMap::new();
    for (&id, node) in &state.nodes {
        for &c in &node.frame {
            check_coord(c, limits.max_coord_abs, seq)?;
        }
        check_style(&node.style, limits.max_coord_abs, seq)?;
        if let Some(inp) = &node.input_state
            && (inp.redacted || inp.secure || inp.ime_composing)
                && (inp.char_len.is_some() || inp.state_bucket.is_some())
            {
                return Err(ValidationError::SensitiveInputLengthLeak { seq });
            }
        parents.insert(id, node.parent);
    }
    validate_tree_structure(state.surface_id, &parents, limits.max_tree_depth, seq)
}

/// Parses and validates JSON trace bytes. Supports `.nshr` v3.0 natively and safely upgrades
/// legacy v2.0 traces read-only (stripping sensitive input lengths).
pub fn validate_trace_bytes(
    bytes: &[u8],
    limits: ImportLimits,
) -> Result<(TraceFileV3, ValidationReport), ValidationError> {
    if bytes.len() > limits.max_file_bytes {
        return Err(ValidationError::FileTooLarge {
            actual: bytes.len(),
            limit: limits.max_file_bytes,
        });
    }

    #[derive(serde::Deserialize)]
    struct MajorPeek {
        major: u32,
    }
    let peek: MajorPeek = serde_json::from_slice(bytes)
        .map_err(|e| ValidationError::TruncatedOrInvalidJson(e.to_string()))?;

    if peek.major == LEGACY_V2_MAJOR {
        let v2: TraceFileV2 = serde_json::from_slice(bytes)
            .map_err(|e| ValidationError::TruncatedOrInvalidJson(e.to_string()))?;
        let v3 = upgrade_v2_to_v3(&v2, limits)?;
        let mut report = validate_trace_file(&v3, limits)?;
        report.upgraded_from_v2 = true;
        return Ok((v3, report));
    }

    if peek.major != PROTOCOL_MAJOR {
        return Err(ValidationError::UnsupportedMajorVersion {
            found: peek.major,
            expected: PROTOCOL_MAJOR,
        });
    }

    let trace: TraceFileV3 = serde_json::from_slice(bytes)
        .map_err(|e| ValidationError::TruncatedOrInvalidJson(e.to_string()))?;
    let report = validate_trace_file(&trace, limits)?;
    Ok((trace, report))
}

pub fn validate_trace_file(
    trace: &TraceFileV3,
    limits: ImportLimits,
) -> Result<ValidationReport, ValidationError> {
    if trace.major != PROTOCOL_MAJOR {
        return Err(ValidationError::UnsupportedMajorVersion {
            found: trace.major,
            expected: PROTOCOL_MAJOR,
        });
    }

    if trace.integrity.event_count != trace.events.len() {
        return Err(ValidationError::EventCountMismatch {
            expected: trace.integrity.event_count,
            actual: trace.events.len(),
        });
    }

    let mut hasher_buf = std::io::BufWriter::with_capacity(16 * 1024, Fnv1a64Writer::new());
    serde_json::to_writer(&mut hasher_buf, &trace.events)
        .map_err(|e| ValidationError::TruncatedOrInvalidJson(e.to_string()))?;
    let hasher = hasher_buf
        .into_inner()
        .map_err(|e| ValidationError::TruncatedOrInvalidJson(e.to_string()))?;
    let actual_checksum = format_checksum(hasher.finish());
    if actual_checksum != trace.integrity.events_checksum {
        return Err(ValidationError::ChecksumMismatch {
            expected: trace.integrity.events_checksum.clone(),
            actual: actual_checksum,
        });
    }

    type SurfaceTopologyState = (u32, u32, BTreeMap<u32, Option<u32>>);
    // Per-surface partitioned topology state: surface_id -> (active_epoch, root_id, parents map)
    let mut surface_states: BTreeMap<u32, SurfaceTopologyState> = BTreeMap::new();
    for (&sid, desc) in &trace.surfaces {
        check_viewport(&desc.viewport, limits.max_coord_abs, 0)?;
        let mut parents = BTreeMap::new();
        parents.insert(desc.root, None);
        surface_states.insert(sid, (0, desc.root, parents));
    }

    let mut prev_seq = 0u64;
    let mut max_nodes_seen = surface_states.len().max(1);
    let mut max_depth_seen = 1usize;
    let mut gap_count = 0usize;

    for (idx, ev) in trace.events.iter().enumerate() {
        let seq = ev.base.seq;
        let sid = ev.base.surface_id;
        if idx > 0 && seq <= prev_seq {
            return Err(ValidationError::NonMonotonicSeq {
                index: idx,
                prev: prev_seq,
                curr: seq,
            });
        }
        prev_seq = seq;

        let entry = surface_states.entry(sid).or_insert_with(|| {
            let mut p = BTreeMap::new();
            p.insert(0, None);
            (0, 0, p)
        });

        if ev.base.epoch > entry.0 {
            entry.0 = ev.base.epoch;
            entry.2.clear();
            entry.2.insert(entry.1, None);
        }

        match &ev.payload {
            EventPayloadV3::SurfaceLifecycle { viewport, .. } => {
                check_viewport(viewport, limits.max_coord_abs, seq)?;
            }
            EventPayloadV3::RegisterNode {
                node_id,
                parent,
                frame,
                style,
                ..
            } => {
                for &v in frame {
                    check_coord(v, limits.max_coord_abs, seq)?;
                }
                check_style(style, limits.max_coord_abs, seq)?;
                if let Some(pid) = parent {
                    if pid == node_id {
                        return Err(ValidationError::CycleDetected {
                            surface_id: sid,
                            id: *node_id,
                            seq,
                        });
                    }
                    if !entry.2.contains_key(pid) {
                        return Err(ValidationError::InvalidParentReference {
                            surface_id: sid,
                            parent: *pid,
                            child: *node_id,
                            seq,
                        });
                    }
                }
                entry.2.insert(*node_id, *parent);
                let total_nodes: usize = surface_states.values().map(|s| s.2.len()).sum();
                if total_nodes > limits.max_nodes {
                    return Err(ValidationError::NodeCountExceeded {
                        actual: total_nodes,
                        limit: limits.max_nodes,
                        seq,
                    });
                }
                max_nodes_seen = max_nodes_seen.max(total_nodes);
                let depth = validate_tree_structure(
                    sid,
                    &surface_states[&sid].2,
                    limits.max_tree_depth,
                    seq,
                )?;
                max_depth_seen = max_depth_seen.max(depth);
            }
            EventPayloadV3::UpdateNode {
                node_id,
                parent,
                frame,
                style,
                scroll_content,
                ..
            } => {
                if let Some(f) = frame {
                    for &v in f {
                        check_coord(v, limits.max_coord_abs, seq)?;
                    }
                }
                if let Some(s) = style {
                    check_style(s, limits.max_coord_abs, seq)?;
                }
                if let Some(sc) = scroll_content {
                    check_coord(sc[0], limits.max_coord_abs, seq)?;
                    check_coord(sc[1], limits.max_coord_abs, seq)?;
                }
                if let Some(new_p_opt) = parent {
                    if let Some(pid) = new_p_opt {
                        if pid == node_id {
                            return Err(ValidationError::CycleDetected {
                                surface_id: sid,
                                id: *node_id,
                                seq,
                            });
                        }
                        if !entry.2.contains_key(pid) {
                            return Err(ValidationError::InvalidParentReference {
                                surface_id: sid,
                                parent: *pid,
                                child: *node_id,
                                seq,
                            });
                        }
                    }
                    entry.2.insert(*node_id, *new_p_opt);
                    let depth = validate_tree_structure(
                        sid,
                        &surface_states[&sid].2,
                        limits.max_tree_depth,
                        seq,
                    )?;
                    max_depth_seen = max_depth_seen.max(depth);
                }
            }
            EventPayloadV3::UnregisterNode { node_id, .. } => {
                entry.2.remove(node_id);
                for p in entry.2.values_mut() {
                    if *p == Some(*node_id) {
                        *p = None;
                    }
                }
            }
            EventPayloadV3::ViewportInsets { viewport } => {
                check_viewport(viewport, limits.max_coord_abs, seq)?;
            }
            EventPayloadV3::Scroll {
                offset,
                size,
                content_size,
                zoom_scale,
                ..
            } => {
                check_coord(offset[0], limits.max_coord_abs, seq)?;
                check_coord(offset[1], limits.max_coord_abs, seq)?;
                check_coord(*zoom_scale, limits.max_coord_abs, seq)?;
                if let Some(sz) = size {
                    check_coord(sz[0], limits.max_coord_abs, seq)?;
                    check_coord(sz[1], limits.max_coord_abs, seq)?;
                }
                if let Some(cs) = content_size {
                    check_coord(cs[0], limits.max_coord_abs, seq)?;
                    check_coord(cs[1], limits.max_coord_abs, seq)?;
                }
            }
            EventPayloadV3::Touch { x, y, local, .. } => {
                check_coord(*x, limits.max_coord_abs, seq)?;
                check_coord(*y, limits.max_coord_abs, seq)?;
                if let Some(l) = local {
                    check_coord(l[0], limits.max_coord_abs, seq)?;
                    check_coord(l[1], limits.max_coord_abs, seq)?;
                }
            }
            EventPayloadV3::Pointer { x, y, .. } => {
                check_coord(*x, limits.max_coord_abs, seq)?;
                check_coord(*y, limits.max_coord_abs, seq)?;
            }
            EventPayloadV3::InputState {
                redacted,
                secure,
                ime_composing,
                char_len,
                state_bucket,
                ..
            } => {
                if (*redacted || *secure || *ime_composing)
                    && (char_len.is_some() || state_bucket.is_some())
                {
                    return Err(ValidationError::SensitiveInputLengthLeak { seq });
                }
            }
            EventPayloadV3::NativeSnapshot {
                viewport, nodes, ..
            } => {
                check_viewport(viewport, limits.max_coord_abs, seq)?;
                if nodes.len() > limits.max_nodes {
                    return Err(ValidationError::NodeCountExceeded {
                        actual: nodes.len(),
                        limit: limits.max_nodes,
                        seq,
                    });
                }
                for n in nodes {
                    for &c in &n.frame {
                        check_coord(c, limits.max_coord_abs, seq)?;
                    }
                    if !n.alpha.is_finite() || n.alpha < 0.0 || n.alpha > 1.0 {
                        return Err(ValidationError::OutOfBoundsCoord {
                            value: n.alpha,
                            seq,
                        });
                    }
                }
            }
            EventPayloadV3::TraceBatch { ops, .. } => {
                let mut topology_changed = false;
                for op in ops {
                    match op {
                        OpV3::Create { id, .. } => {
                            topology_changed = true;
                            if entry.2.contains_key(id) && *id != entry.1 {
                                return Err(ValidationError::DuplicateActiveNode {
                                    surface_id: sid,
                                    id: *id,
                                    seq,
                                });
                            }
                            entry.2.insert(*id, None);
                            let total_nodes: usize = entry.2.len();
                            if total_nodes > limits.max_nodes {
                                return Err(ValidationError::NodeCountExceeded {
                                    actual: total_nodes,
                                    limit: limits.max_nodes,
                                    seq,
                                });
                            }
                            max_nodes_seen = max_nodes_seen.max(total_nodes);
                        }
                        OpV3::Insert { parent, child, .. } => {
                            topology_changed = true;
                            if parent == child {
                                return Err(ValidationError::CycleDetected {
                                    surface_id: sid,
                                    id: *child,
                                    seq,
                                });
                            }
                            entry.2.insert(*child, Some(*parent));
                        }
                        OpV3::Remove { id } => {
                            topology_changed = true;
                            if let Some(p) = entry.2.get_mut(id) {
                                *p = None;
                            }
                        }
                        OpV3::Delete { id } => {
                            topology_changed = true;
                            entry.2.remove(id);
                            for p in entry.2.values_mut() {
                                if *p == Some(*id) {
                                    *p = None;
                                }
                            }
                        }
                        OpV3::Frame { x, y, w, h, .. } => {
                            for &v in &[*x, *y, *w, *h] {
                                check_coord(v, limits.max_coord_abs, seq)?;
                            }
                        }
                        OpV3::Style {
                            bg,
                            radius,
                            opacity,
                            border_color,
                            border_width,
                            ..
                        } => {
                            if let Some(c) = bg {
                                check_color(c, seq)?;
                            }
                            if let Some(c) = border_color {
                                check_color(c, seq)?;
                            }
                            check_coord(*radius, limits.max_coord_abs, seq)?;
                            check_coord(*border_width, limits.max_coord_abs, seq)?;
                            if !opacity.is_finite() || *opacity < 0.0 || *opacity > 1.0 {
                                return Err(ValidationError::OutOfBoundsCoord {
                                    value: *opacity,
                                    seq,
                                });
                            }
                        }
                        OpV3::Input {
                            redacted,
                            secure,
                            ime_composing,
                            char_len,
                            ..
                        } => {
                            if (*redacted || *secure || *ime_composing) && char_len.is_some() {
                                return Err(ValidationError::SensitiveInputLengthLeak { seq });
                            }
                        }
                        OpV3::ScrollContent { w, h, .. } => {
                            check_coord(*w, limits.max_coord_abs, seq)?;
                            check_coord(*h, limits.max_coord_abs, seq)?;
                        }
                        OpV3::Text { style, .. } => {
                            if let Some(ts) = style {
                                if let Some(c) = &ts.color {
                                    check_color(c, seq)?;
                                }
                                if let Some(fs) = ts.font_size {
                                    check_coord(fs, limits.max_coord_abs, seq)?;
                                }
                                if let Some(lh) = ts.line_height {
                                    check_coord(lh, limits.max_coord_abs, seq)?;
                                }
                            }
                        }
                        OpV3::Modal { .. } | OpV3::Placeholder { .. } | OpV3::TreeOrder { .. } => {}
                    }
                }
                if topology_changed {
                    let depth = validate_tree_structure(
                        sid,
                        &entry.2,
                        limits.max_tree_depth,
                        seq,
                    )?;
                    max_depth_seen = max_depth_seen.max(depth);
                }
            }
            EventPayloadV3::Keyframe { state, .. } => {
                let d = validate_surface_mirror_state(state, limits, seq)?;
                max_depth_seen = max_depth_seen.max(d);
                entry.2 = state.nodes.iter().map(|(&id, n)| (id, n.parent)).collect();
                max_nodes_seen = max_nodes_seen.max(entry.2.len());
            }
            EventPayloadV3::Gap { .. } => {
                gap_count += 1;
            }
            EventPayloadV3::Activation { .. } | EventPayloadV3::Mark { .. } => {}
        }
    }

    Ok(ValidationReport {
        event_count: trace.events.len(),
        surface_count: surface_states.len(),
        max_nodes_seen,
        max_depth_seen,
        gap_count,
        upgraded_from_v2: trace.legacy_v2_converted,
    })
}
